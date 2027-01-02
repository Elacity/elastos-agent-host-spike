//! The closed list of calls that an app's Runtime may make to Home.
//!
//! An installed Home is two processes. The first one owns the person's
//! contacts and messages. It starts the second one, and apps run there. This
//! door lets the second process pass on an app's call when only the first one
//! can answer it. [`HomeCall`] is the whole list. A new entry must say which
//! right it needs, its limits and who answers it: matches without a default.
//!
//! The door is a private socket pair. The first process hands one end to the
//! child it starts, as its standard input. There is no address and no secret,
//! so nothing else can connect, and it ends with either process.
//!
//! The caller names a launch. The person, their sign-in sessions and the app
//! come from the record the first process kept when it opened that app, and
//! so does what the person allowed it. The record ends with the last of those
//! sessions, a Home lock, the app and either process.
//!
//! The apps of Home's own release have a record too. People shows a person's
//! contacts, Chat their messages, System how their Home is set up, and Sharing
//! what they share.
//! Opening one is the person's yes to what that app is for: its record starts
//! with the names it has (`rights_of_home_app`), without a question, and no
//! other record can get one.
//!
//! What Archive asks about a file needs no such record. What counts there is
//! the person's opening of the file, kept in [`super::opened_archives`].
//!
//! The first process trusts the second one to say which running app calls.

use std::collections::{BTreeMap, VecDeque};
use std::future::Future;
use std::io;
use std::os::fd::{AsFd, AsRawFd, OwnedFd};
use std::os::unix::net::UnixStream as StdStream;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use elastos_bundle_identity::LabCid;
use elastos_common::command_set;
use elastos_compute::providers::screen::words::{self, Kind, Service};
use elastos_runtime::capability::token::ResourceId;
use elastos_runtime::provider::ProviderRegistry;
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::UnixStream;
use tokio::sync::{mpsc, oneshot};

use super::chat_app::{self, ChatCall};
use super::gateway::{GatewayState, HomeLaunchTokenContext, PictureParts, SharingCall, SystemCall};
use super::opened_archives::{self, ArchiveAsk, OpenedArchives};
use super::people_app::{self, PeopleCall};
use crate::built_webspaces::AppCall as SpaceCall;
use crate::collaboration_direct_messages::app_calls::{self, ConnectionCall};
use crate::collaboration_direct_messages::app_inbox::{self, AppCall};
use crate::collaboration_direct_messages::commands::{self, CommandCall, NumberCall};
use crate::collaboration_discovery_runtime::CollaborationDiscoveryService;
use crate::outside_services::calls::{self as outside, ServiceCall as OutsideCall};
use crate::principal_did::{is_wallet_service, wallet_app_for};
use crate::provider_resource::{rights_of_home_app, SHARING_OFFERS, SYSTEM_HOME};
use futures_util::future::BoxFuture;

/// The largest call and the largest answer of a service are 1 MiB each, and a
/// part of a file is 1 MiB, which is 1.4 MiB in base64. A message has its own
/// limit of 32 KiB, which the inbox checks.
pub(super) const MAX_FRAME_BYTES: usize = 2 * 1024 * 1024;
const MAX_LAUNCHES: usize = 256;
const MAX_CARDS_PER_LAUNCH: usize = 32;
const MAX_OPEN_CALLS: usize = 256;
/// Fewer, because Home may still count a call that the child has the answer to.
const MAX_CALLS_OF_APPS: usize = 128;
const SENDS_PER_MINUTE: usize = 60;
/// Services that one app can wait for at the same time.
const MAX_SERVICES: usize = 8;
/// For all apps of one person together, so more copies send no more.
const PERSONS_SENDS_PER_MINUTE: usize = 120;
/// Questions of one app for the services of other makers, and how many of them
/// may be open at once. Each service answers them one after the other.
const QUESTIONS_PER_MINUTE: usize = 300;
const OPEN_QUESTIONS: usize = 4;
/// Over the 25 s that a service of another maker has, inside the app's own 30 s
/// deadline.
const QUESTION_TIMEOUT: Duration = Duration::from_secs(28);
const MINUTE: Duration = Duration::from_secs(60);
/// Over the 25 s wait of `next_event`, inside the app's own 30 s deadline.
const NEXT_EVENT_TIMEOUT: Duration = Duration::from_secs(28);
/// Over the 7.5 s of `send`, inside the app's own 10 s deadline.
const SEND_TIMEOUT: Duration = Duration::from_secs(9);
/// Over the 25 s that Home may wait for news about people or work on a change,
/// inside the app's own 30 s deadline.
const PEOPLE_TIMEOUT: Duration = Duration::from_secs(28);
/// The same for Chat, and for a file that comes from another Home: over the
/// 300 s that Home may wait for it.
const CHAT_TIMEOUT: Duration = Duration::from_secs(28);
const FILE_TIMEOUT: Duration = Duration::from_secs(305);
/// Parts of files that one launch may bring or fetch in a minute.
const PARTS_PER_MINUTE: usize = 600;
/// How long an app that Home is just opening waits for its record.
const RECORD_TIMEOUT: Duration = Duration::from_secs(10);
/// Home's page reads a shown app's screen every 2 s.
const LOOK_LASTS: Duration = Duration::from_secs(6);
/// For each launch. One press can be a change and a few looks at the list.
const SHARING_CALLS_PER_MINUTE: usize = 120;
/// For each launch: files in the WebSpaces that people build.
const SPACE_CALLS_PER_MINUTE: usize = 600;
/// Inside the app's own 30 s deadline. A request may have to reach another Home.
const SHARING_TIMEOUT: Duration = Duration::from_secs(28);
/// For each launch. A background picture of 5 MiB is 32 of these.
const SYSTEM_CALLS_PER_MINUTE: usize = 240;
/// Inside the app's own 30 s deadline.
const SYSTEM_TIMEOUT: Duration = Duration::from_secs(28);
/// Inside the 30 s of a service call.
const SERVICE_TIMEOUT: Duration = Duration::from_secs(29);
/// Library copies, packs and deletes file by file. An app waits for that as a
/// task; a call that is none ends after its own 30 s.
const LIBRARY_TIMEOUT: Duration = Duration::from_secs(words::TASK_SECONDS);
/// A balance or a price waits for a chain, for each of many addresses.
const WALLET_TIMEOUT: Duration = Duration::from_secs(120);
/// Home keeps a whole file with its last part.
const KEEP_TIMEOUT: Duration = Duration::from_secs(120);
const MESSAGING: &str = "elastos://messaging/";
const SEND_RESOURCE: &str = crate::principal_did::MESSAGING_SEND;
const NEXT_EVENT_RESOURCE: &str = crate::principal_did::MESSAGING_NEXT_EVENT;
const SHOWN_RESOURCE: &str = crate::principal_did::MESSAGING_SHOWN;
const CHOOSE_RESOURCE: &str = crate::principal_did::MESSAGING_CHOOSE;
/// For each launch: what an app asks about messages and people, beside sending
/// and waiting.
const MESSAGE_ASKS_PER_MINUTE: usize = 300;

/// Everything an app can have asked of Home.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum HomeCall {
    Message(AppCall),
    Connection(ConnectionCall),
    People(PeopleCall),
    Chat(ChatCall),
    Sharing(SharingCall),
    System(SystemCall),
    Archive(ArchiveAsk),
    /// A service that another maker published.
    Outside(OutsideCall),
    /// One of Home's own services, for an app with the larger screen.
    Service(ServiceCall),
    /// Whether this is an own app of Home that has the right to a service from
    /// the start, to read it or to change something there. For any other app a
    /// person is asked.
    FromTheStart(Service, ServiceKind),
    /// A part of a file that the person told Home to keep. Their choice in
    /// Home's own page is the permission; the app has no part in it.
    Keep(KeepPart),
    /// The command set, a first version. A Home without it answers none.
    Commands(CommandCall),
    /// Whom the command set reaches by a number, before the person is asked.
    Number(NumberCall),
    Space(SpaceCall),
}

/// What must be true before Home answers a call.
enum Right<'a> {
    /// The person allowed this launch this action on this resource.
    Allowed(String, &'static str),
    /// The same for a service of another maker. An app may ask for everything
    /// that one service offers, so the person may have allowed a pattern.
    Covered(String, String),
    /// The person allowed this launch to reach this one person, or to be
    /// reached, by this one service.
    Reach(&'a command_set::Reach),
    /// Any app that a person opened may ask this. It gets no right by the answer.
    Asks,
    /// Nobody can have allowed it.
    Never,
    /// It is Home's own app with this name.
    Own(&'static str),
    /// The person opened the file that is asked about.
    Opened(&'a ArchiveAsk),
    /// An own app that Home opens with the right to this resource and action.
    FromTheStart(String, &'static str),
    /// The person said yes in Home's own page, and the app has no part in it.
    Given,
}

/// The list of operations is in `elastos_frame_rules::v3::OPERATIONS`.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ServiceCall {
    pub(crate) step: ServiceStep,
    pub(crate) service: Service,
    pub(crate) operation: String,
    pub(crate) params: Value,
    /// What came with the person's yes to Home's own question.
    pub(crate) consent: Option<Value>,
    /// The sign-in that a question of Home and its yes belong to. No other one
    /// of the person answers for it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) sign_in: Option<String>,
}

impl ServiceCall {
    /// Whether this opens a file of Library that the app may save over.
    fn opens_to_change(&self) -> bool {
        (self.service, self.operation.as_str()) == (Service::Library, "open")
            && self.params["may_change"] == true
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ServiceKind {
    Read,
    Write,
}

impl ServiceKind {
    fn action(self) -> &'static str {
        match self {
            Self::Read => Kind::Read.action(),
            Self::Write => Kind::Change.action(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ServiceStep {
    /// What to ask the person first.
    Question,
    /// The operation itself. A long one answers what to ask for next.
    Do,
    /// What a long one has brought since. `params` say which and from where.
    More,
    /// Nobody waits for a long one any more.
    Stop,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct KeepPart {
    /// The same for every part of one file.
    pub(crate) file: String,
    pub(crate) from: u64,
    pub(crate) total: u64,
    pub(crate) media_type: String,
    pub(crate) place: KeepPlace,
    /// In base64.
    pub(crate) part: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum KeepPlace {
    New(elastos_compute::providers::screen::Place),
    Over {
        resource: String,
        revision: Option<String>,
    },
}

/// Says that nobody waits for a call any more: the app stopped it or ended.
pub(in crate::api) type Over<'a> = &'a (dyn Fn() -> bool + Send + Sync);

/// Who answers for Home's services in the first process.
pub(in crate::api) trait Services: Send + Sync {
    /// `asker` is the person who opened the app, and the app that asks.
    fn service<'a>(
        &'a self,
        asker: (&'a HomeLaunchTokenContext, &'a App, &'a str),
        call: &'a ServiceCall,
        over: Over<'a>,
    ) -> BoxFuture<'a, Value>;
    fn keep<'a>(
        &'a self,
        person: &'a HomeLaunchTokenContext,
        launch: &'a str,
        part: &'a KeepPart,
    ) -> BoxFuture<'a, Value>;
    /// The page of Home whose step with a passkey this is, while a question of
    /// Home for it stands in front of this person. The answer is its launch.
    fn step(
        &self,
        person: &HomeLaunchTokenContext,
        operation: &str,
        request: &Value,
    ) -> Option<String>;
    /// The bytes of a picture that an answer of a service named.
    fn picture<'a>(
        &'a self,
        person: &'a HomeLaunchTokenContext,
        name: &'a str,
    ) -> BoxFuture<'a, elastos_compute::providers::screen::Answered<Vec<u8>>>;
}

impl HomeCall {
    /// What a launch needs for this call. The call of a service may name an
    /// operation that is not there. For a service of another maker, the bundle
    /// that its owner approved says which action it is.
    fn right(&self, data_dir: &Path) -> Result<Right<'_>, Value> {
        Ok(match self {
            HomeCall::Message(AppCall::Send(_)) => Right::Allowed(SEND_RESOURCE.into(), "message"),
            // What became of a message is one of the events that this right brings.
            HomeCall::Message(AppCall::NextEvent(_) | AppCall::LookUp(_)) => {
                Right::Allowed(NEXT_EVENT_RESOURCE.into(), "message")
            }
            HomeCall::Connection(call) => Right::Allowed(call.right(), "message"),
            HomeCall::Message(AppCall::Shown(_)) => {
                Right::Allowed(SHOWN_RESOURCE.into(), "message")
            }
            // The name of the conversation, or the person's choice, is what lets
            // the app in. Neither gives it a right.
            HomeCall::Message(AppCall::Again(_) | AppCall::Chosen) => Right::Given,
            HomeCall::People(_) => Right::Own(people_app::NAME),
            HomeCall::Chat(_) => Right::Own(chat_app::NAME),
            HomeCall::Sharing(SharingCall::List(_)) => {
                Right::Allowed(SHARING_OFFERS.into(), "read")
            }
            HomeCall::Sharing(SharingCall::Change(_)) => {
                Right::Allowed(SHARING_OFFERS.into(), "write")
            }
            HomeCall::System(SystemCall::Look(_)) => Right::Allowed(SYSTEM_HOME.into(), "read"),
            HomeCall::System(SystemCall::Change(_)) => Right::Allowed(SYSTEM_HOME.into(), "write"),
            HomeCall::Archive(ask) => Right::Opened(ask),
            HomeCall::Outside(call) => {
                let action = outside::action(data_dir, &call.service, &call.operation);
                let action = action.map_err(|why| refused("unavailable", &why))?;
                Right::Covered(call.resource(), action.to_string())
            }
            HomeCall::Service(call) => {
                let kind = words::operation(call.service, &call.operation);
                let kind = kind.map_err(|why| refused("not_found", &why.said))?;
                // The service `browser` belongs to the Browser of this release: the
                // person answers in Inbox what it may do.
                if !call.service.needs_a_right() {
                    return Ok(Right::Own(call.service.name()));
                }
                Right::Allowed(call.service.resource(), kind.action())
            }
            HomeCall::FromTheStart(service, kind) => {
                Right::FromTheStart(service.resource(), kind.action())
            }
            HomeCall::Keep(_) => Right::Given,
            HomeCall::Commands(call) => Right::Reach(&call.reach),
            HomeCall::Number(_) => Right::Asks,
            HomeCall::Space(call) => match call.right() {
                Some((resource, action)) => {
                    Right::Covered(resource.to_string(), action.to_string())
                }
                None => Right::Never,
            },
        })
    }

    /// Whether the answer can come long after the call. What let the call in is
    /// then asked again before the app gets the answer.
    fn waits(&self) -> bool {
        match self {
            HomeCall::Message(AppCall::Send(_)) => false,
            HomeCall::Message(AppCall::NextEvent(_)) => true,
            HomeCall::Connection(ConnectionCall::Answer { .. }) => false,
            HomeCall::Connection(_) => true,
            HomeCall::Message(
                AppCall::LookUp(_) | AppCall::Shown(_) | AppCall::Again(_) | AppCall::Chosen,
            ) => false,
            HomeCall::People(call) => !call.changes(),
            HomeCall::Chat(call) => !call.changes(),
            HomeCall::Sharing(SharingCall::List(_)) => true,
            HomeCall::Sharing(SharingCall::Change(_)) => false,
            HomeCall::System(SystemCall::Look(_)) => true,
            HomeCall::System(SystemCall::Change(_)) => false,
            HomeCall::Archive(_) | HomeCall::Outside(_) => true,
            HomeCall::Service(call) => {
                let kind = words::operation(call.service, &call.operation);
                kind.is_ok_and(|kind| kind == Kind::Read)
            }
            HomeCall::FromTheStart(..) | HomeCall::Keep(_) => false,
            HomeCall::Commands(call) => call.waits(),
            HomeCall::Number(_) => false,
            HomeCall::Space(_) => false,
        }
    }

    /// Counts the call `id` against its launch, or refuses it.
    fn within_limits(
        &self,
        id: u64,
        launch: &mut Launch,
        persons_sends: &mut VecDeque<Instant>,
    ) -> Result<(), Value> {
        match self {
            HomeCall::Message(AppCall::Send(message)) => {
                for uri in &message.attachments {
                    if !elastos_common::localhost::is_webspace_object(uri) {
                        return Err(app_inbox::bad_attachment());
                    }
                    if !allows(launch, uri, "read") {
                        return Err(refused("denied", "this app may not read an attachment"));
                    }
                }
                if !(has_room(&mut launch.sends, SENDS_PER_MINUTE)
                    && has_room(persons_sends, PERSONS_SENDS_PER_MINUTE))
                {
                    return Err(refused("busy", "too many messages in one minute"));
                }
                launch.sends.push_back(Instant::now());
                persons_sends.push_back(Instant::now());
            }
            HomeCall::Message(AppCall::NextEvent(_)) => {
                if launch.waiting.is_some() {
                    return Err(refused("busy", "this app already waits for a message"));
                }
                launch.waiting = Some(id);
            }
            HomeCall::Connection(ConnectionCall::Ask { .. }) => {
                if !(has_room(&mut launch.sends, SENDS_PER_MINUTE)
                    && has_room(persons_sends, PERSONS_SENDS_PER_MINUTE))
                {
                    return Err(refused("unavailable", "too many questions in one minute"));
                }
                launch.sends.push_back(Instant::now());
                persons_sends.push_back(Instant::now());
            }
            // The app waits once for each service. A new wait ends the one before,
            // which the app may have given up without a word.
            HomeCall::Connection(ConnectionCall::Next { service }) => {
                let known = launch.answering.contains_key(service);
                if !known && launch.answering.len() >= MAX_SERVICES {
                    return Err(refused("unavailable", "this app answers too many services"));
                }
                launch.answering.insert(service.clone(), id);
            }
            HomeCall::Connection(ConnectionCall::Answer { .. }) => {}
            HomeCall::Message(ask) => {
                if matches!(ask, AppCall::Shown(_)) && !launch.is_in_front() {
                    return Err(refused("rejected", "nobody looks at this app now"));
                }
                if !has_room(&mut launch.message_asks, MESSAGE_ASKS_PER_MINUTE) {
                    return Err(refused("busy", "too many questions in one minute"));
                }
                launch.message_asks.push_back(Instant::now());
            }
            HomeCall::People(call) if call.changes() => launch.count_change()?,
            HomeCall::People(_) => {}
            HomeCall::Chat(call) if call.is_part() => {
                if !has_room(&mut launch.parts, PARTS_PER_MINUTE) {
                    return Err(refused(
                        "busy",
                        say!("server.too_many_files_at_once_wait_a_moment"),
                    ));
                }
                launch.parts.push_back(Instant::now());
            }
            HomeCall::Chat(call) if call.changes() => launch.count_change()?,
            HomeCall::Chat(_) => {}
            HomeCall::Sharing(_) => {
                if !has_room(&mut launch.sends, SHARING_CALLS_PER_MINUTE) {
                    return Err(refused("busy", "too many changes in one minute"));
                }
                launch.sends.push_back(Instant::now());
            }
            HomeCall::System(_) => {
                if !has_room(&mut launch.asks, SYSTEM_CALLS_PER_MINUTE) {
                    let later = say!("server.system_asked_home_too_often_try_again_in_a");
                    return Err(refused("busy", later));
                }
                launch.asks.push_back(Instant::now());
            }
            // One question about a file at a time, counted with the file.
            HomeCall::Archive(_) => {}
            HomeCall::Outside(_) => {
                if launch.questions.len() >= OPEN_QUESTIONS
                    || !has_room(&mut launch.asked, QUESTIONS_PER_MINUTE)
                {
                    return Err(refused(
                        "busy",
                        "this app asks its services too much at once",
                    ));
                }
                launch.asked.push_back(Instant::now());
                launch.questions.push(id);
            }
            HomeCall::Service(call) if call.step != ServiceStep::More => {
                if !has_room(&mut launch.calls, words::CALLS_PER_MINUTE * 2) {
                    return Err(refused("busy", "too many calls in one minute"));
                }
                launch.calls.push_back(Instant::now());
            }
            HomeCall::Service(_) | HomeCall::FromTheStart(..) | HomeCall::Keep(_) => {}
            // The switchboard counts what an app starts, and keeps one wait.
            HomeCall::Commands(call) => {
                for uri in call.attachments() {
                    if !allows(launch, uri, "read") {
                        return Err(refused("denied", "this app may not read an attachment"));
                    }
                }
            }
            // The question can go to another Home, as a message does.
            HomeCall::Number(_) => {
                if !has_room(&mut launch.sends, SENDS_PER_MINUTE) {
                    return Err(refused("busy", "too many numbers in one minute"));
                }
                launch.sends.push_back(Instant::now());
            }
            HomeCall::Space(_) => {
                if !has_room(&mut launch.space_calls, SPACE_CALLS_PER_MINUTE) {
                    return Err(refused("unavailable", "too many files in one minute"));
                }
                launch.space_calls.push_back(Instant::now());
            }
        }
        Ok(())
    }

    async fn answer(
        &self,
        data_dir: &Path,
        admitted: &Admitted,
        launch: &str,
        since: Instant,
        over: impl Fn() -> bool + Send + Sync,
        looks: impl Fn() -> bool,
    ) -> Value {
        match self {
            HomeCall::People(call) => {
                let Some(state) = &admitted.gateway else {
                    return refused(
                        "unavailable",
                        say!("server.people_is_not_available_on_this_home"),
                    );
                };
                people_app::answer(state, &admitted.context, call, since, over, looks).await
            }
            HomeCall::Chat(call) => {
                let Some(state) = &admitted.gateway else {
                    return refused(
                        "unavailable",
                        say!("server.chat_is_not_available_on_this_home"),
                    );
                };
                let ends = admitted.session_ends;
                chat_app::answer(state, &admitted.context, ends, call, since, over).await
            }
            HomeCall::Message(AppCall::Chosen) => {
                let person = admitted.context.principal_id();
                let chosen = with_home(data_dir, |home| {
                    home.launches.get_mut(launch)?.chosen.take()
                });
                let app = admitted.app.id();
                app_inbox::known_as(&admitted.registry, person, &app, chosen.flatten()).await
            }
            HomeCall::Message(call) => {
                let asker = app_inbox::Asker {
                    person: Some(admitted.context.principal_id()),
                    app: &admitted.app.id(),
                    launch,
                    since,
                };
                app_inbox::ask(&admitted.registry, &asker, call, over).await
            }
            HomeCall::Connection(call) => {
                let asker = app_inbox::Asker {
                    person: Some(admitted.context.principal_id()),
                    app: &admitted.app.id(),
                    launch,
                    since,
                };
                app_calls::ask(&admitted.registry, &asker, call, Some(admitted.id), over).await
            }
            HomeCall::Sharing(call) => {
                let (person, registry) = (&admitted.context, admitted.registry.clone());
                let contacts = admitted.contacts.clone();
                super::gateway::answer_sharing(data_dir, person, contacts, registry, call).await
            }
            HomeCall::System(call) => match &admitted.gateway {
                Some(gateway) => {
                    let (person, picture) = (&admitted.context, &admitted.picture);
                    // Without its type: with it, the compiler follows the call from
                    // an app's bridge through all of Home and gives up on Linux.
                    let answer: futures_util::future::BoxFuture<'_, Value> = Box::pin(
                        super::gateway::answer_system(gateway, person, picture, call, launch),
                    );
                    answer.await
                }
                None => refused("unavailable", say!("server.home_is_not_ready_try_again")),
            },
            HomeCall::Archive(ask) => {
                let (person, registry) = (&admitted.context, &admitted.registry);
                opened_archives::answer(data_dir, registry, person, launch, ask, over).await
            }
            HomeCall::Outside(call) => {
                let person = Some(admitted.context.principal_id());
                let asked = outside::ask(&admitted.registry, data_dir, person, call);
                let ended = async {
                    while !over() {
                        tokio::time::sleep(Duration::from_millis(250)).await;
                    }
                };
                tokio::select! {
                    answer = asked => answer,
                    () = ended => refused("stopped", "this app has ended"),
                }
            }
            HomeCall::Service(call) => match &admitted.services {
                Some(services) => {
                    let asker = (&admitted.context, &admitted.app, launch);
                    let mut answer = services.service(asker, call, &over).await;
                    if call.step == ServiceStep::Question && answer["data"].is_object() {
                        answer["data"]["sign_in"] = admitted.context.session_id().into();
                    }
                    answer
                }
                None => refused("unavailable", "this is not available on this Home"),
            },
            // What let the call in is the answer.
            HomeCall::FromTheStart(..) => json!({ "status": "ok" }),
            HomeCall::Keep(part) => match &admitted.services {
                Some(services) => services.keep(&admitted.context, launch, part).await,
                None => refused("unavailable", "this Home has no Library"),
            },
            HomeCall::Commands(call) => {
                let asker = app_inbox::Asker {
                    person: Some(admitted.context.principal_id()),
                    app: &admitted.app.id(),
                    launch,
                    since,
                };
                commands::answer(data_dir, &asker, call, over).await
            }
            HomeCall::Number(call) => {
                let asker = app_inbox::Asker {
                    person: Some(admitted.context.principal_id()),
                    app: &admitted.app.id(),
                    launch,
                    since,
                };
                commands::right_by_number(data_dir, &asker, call, over).await
            }
            HomeCall::Space(call) => {
                let person = admitted.context.principal_id();
                call.answer(&admitted.registry, person).await
            }
        }
    }

    /// What the app hears when Home had the call and gave no answer.
    fn no_answer(&self) -> Value {
        match self {
            HomeCall::Message(AppCall::Send(message)) => {
                app_inbox::may_have_arrived(&message.message_id)
            }
            HomeCall::Message(_) => refused("timeout", say!("server.home_gave_no_answer_in_time")),
            HomeCall::Connection(call) => call.no_answer(),
            HomeCall::People(call) => refused("timeout", call.no_answer()),
            HomeCall::Chat(call) => refused("timeout", call.no_answer()),
            HomeCall::Sharing(SharingCall::List(_)) => refused(
                "timeout",
                say!("server.home_gave_no_answer_in_time_try_again"),
            ),
            HomeCall::Sharing(SharingCall::Change(_)) => refused(
                "timeout",
                say!("server.home_gave_no_answer_in_time_look_at_the_list"),
            ),
            HomeCall::System(SystemCall::Look(_)) => refused(
                "timeout",
                say!("server.home_gave_no_answer_in_time_try_again"),
            ),
            HomeCall::System(SystemCall::Change(_)) => refused(
                "timeout",
                say!("server.home_gave_no_answer_in_time_look_again_to_see"),
            ),
            HomeCall::Archive(_) => refused(
                "working",
                say!("server.home_is_still_working_on_this_archive"),
            ),
            HomeCall::Commands(_) | HomeCall::Number(_) => {
                refused("unreachable", say!("server.home_gave_no_answer_in_time"))
            }
            HomeCall::Outside(_)
            | HomeCall::Service(_)
            | HomeCall::FromTheStart(..)
            | HomeCall::Keep(_) => refused("timeout", say!("server.home_gave_no_answer_in_time")),
            HomeCall::Space(call) if call.changes() => refused(
                "timeout",
                say!("server.home_gave_no_answer_in_time_look_whether_it"),
            ),
            HomeCall::Space(_) => refused(
                "timeout",
                say!("server.home_gave_no_answer_in_time_try_again"),
            ),
        }
    }

    fn timeout(&self) -> Duration {
        match self {
            HomeCall::Message(AppCall::NextEvent(_)) | HomeCall::Archive(_) => NEXT_EVENT_TIMEOUT,
            HomeCall::Connection(_) => NEXT_EVENT_TIMEOUT,
            HomeCall::Space(_) => SHARING_TIMEOUT,
            HomeCall::Message(_) => SEND_TIMEOUT,
            HomeCall::People(_) => PEOPLE_TIMEOUT,
            HomeCall::Chat(call) if call.takes_long() => FILE_TIMEOUT,
            HomeCall::Chat(_) => CHAT_TIMEOUT,
            HomeCall::Sharing(_) => SHARING_TIMEOUT,
            HomeCall::Commands(call) if call.waits() => NEXT_EVENT_TIMEOUT,
            HomeCall::Commands(_) | HomeCall::Number(_) => SEND_TIMEOUT,
            HomeCall::System(_) => SYSTEM_TIMEOUT,
            HomeCall::Outside(_) => QUESTION_TIMEOUT,
            HomeCall::Service(call) if call.service == words::Service::Library => LIBRARY_TIMEOUT,
            HomeCall::Service(call) if words::takes_long(call.service, &call.operation) => {
                if call.service == words::Service::Wallet {
                    return WALLET_TIMEOUT;
                }
                Duration::from_secs(words::TASK_SECONDS)
            }
            HomeCall::Service(_) | HomeCall::FromTheStart(..) => SERVICE_TIMEOUT,
            HomeCall::Keep(_) => KEEP_TIMEOUT,
        }
    }
}

/// What the second process may say.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum FromApps {
    Call {
        id: u64,
        launch: String,
        call: HomeCall,
    },
    /// The app no longer waits for this call.
    Cancel { id: u64 },
    /// Its person did something in the window of this sign-in, see `run_is_used`.
    Used { launch: String, session: String },
    /// This run gets a start of this sign-in, see `opens_in`.
    Opens { launch: String, session: String },
    /// This launch has ended.
    Ended { launch: String },
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Answer {
    id: u64,
    answer: Value,
}

fn has_room(sends: &mut VecDeque<Instant>, limit: usize) -> bool {
    while sends.front().is_some_and(|sent| sent.elapsed() >= MINUTE) {
        sends.pop_front();
    }
    sends.len() < limit
}

fn refused(code: &str, message: &str) -> Value {
    json!({"status": "error", "code": code, "message": message})
}

async fn read_frame<T: DeserializeOwned>(from: &mut OwnedReadHalf) -> io::Result<T> {
    let length = from.read_u32().await? as usize;
    if length > MAX_FRAME_BYTES {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut frame = vec![0; length];
    from.read_exact(&mut frame).await?;
    serde_json::from_slice(&frame).map_err(|_| io::ErrorKind::InvalidData.into())
}

fn frame(message: &impl Serialize) -> Option<Vec<u8>> {
    let body = serde_json::to_vec(message).ok()?;
    let length = u32::try_from(body.len()).ok()?;
    (body.len() <= MAX_FRAME_BYTES).then(|| [&length.to_be_bytes()[..], &body].concat())
}

/// One writer, so frames never mix. It ends when the other side is gone.
fn write_frames(mut to: OwnedWriteHalf) -> mpsc::Sender<Vec<u8>> {
    let (frames, mut waiting) = mpsc::channel::<Vec<u8>>(MAX_OPEN_CALLS);
    tokio::spawn(async move {
        while let Some(frame) = waiting.recv().await {
            if to.write_all(&frame).await.is_err() {
                break;
            }
        }
    });
    frames
}

// -- the first process ------------------------------------------------------

/// What Home opened.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::api) enum App {
    /// An installed app, by its bundle.
    Bundle(LabCid),
    /// An app of the installed release, by its name.
    Release(String),
}

impl App {
    /// Its name, while Home would still open it.
    fn accepted_name(&self, data_dir: &Path) -> Result<String, String> {
        match self {
            Self::Bundle(cid) => crate::runtime::accepted_bundle_name(data_dir, cid)
                .map_err(|refusal| refusal.to_string()),
            Self::Release(name) => super::gateway::release_app_title(data_dir, name)
                .ok_or_else(|| "this app is not installed".to_string()),
        }
    }

    fn id(&self) -> String {
        match self {
            Self::Bundle(cid) => cid.to_string(),
            Self::Release(name) => name.clone(),
        }
    }

    /// Whether this is Home's own app with this name. An installed app that
    /// has the same name is not.
    pub(in crate::api) fn is_own(&self, name: &str) -> bool {
        matches!(self, Self::Release(own) if own == name)
    }

    /// What it may do without a question: opening one of Home's own apps is the
    /// person's yes to the names that it has.
    fn rights_from_the_start(&self) -> Vec<(String, String)> {
        let names = match self {
            Self::Release(name) => rights_of_home_app(name),
            Self::Bundle(_) => Vec::new(),
        };
        let both = |name: String| ["read", "write"].map(|action| (name.clone(), action.into()));
        names.into_iter().flat_map(both).collect()
    }
}

struct Launch {
    context: HomeLaunchTokenContext,
    /// Other sign-ins of the same person that opened the running app too.
    joined: Vec<HomeLaunchTokenContext>,
    /// The sign-in in whose window they did something last.
    used_in: Option<String>,
    /// The sign-in that opens something in it at this moment, see `opens`.
    opening: Option<(u64, HomeLaunchTokenContext)>,
    /// How often it was told of a start while it ran.
    #[cfg(test)]
    starts: usize,
    app: App,
    app_name: String,
    /// When Home's page last read the screen of this app.
    looked: Option<Instant>,
    /// When it was last what the person had in front of them, and not only
    /// beside that.
    in_front: Option<Instant>,
    /// What this launch was allowed and still has.
    allowed: Vec<Given>,
    sends: VecDeque<Instant>,
    /// The parts of files that Chat brought or fetched in the last minute.
    parts: VecDeque<Instant>,
    /// What System asked in the last minute.
    asks: VecDeque<Instant>,
    /// The background picture that System is bringing, as far as it is here.
    picture: PictureParts,
    /// Its calls to Home's services in the last minute.
    calls: VecDeque<Instant>,
    space_calls: VecDeque<Instant>,
    /// The call that waits for this launch's next event.
    waiting: Option<u64>,
    /// Its other questions about messages in the last minute.
    message_asks: VecDeque<Instant>,
    /// The contact that the person chose for it and that it has not fetched.
    chosen: Option<String>,
    /// When it asked a service of another maker in the last minute, and the
    /// calls that are open.
    asked: VecDeque<Instant>,
    questions: Vec<u64>,
    /// The newest call that waits for a question, by its service.
    answering: BTreeMap<String, u64>,
    /// Raised when the record is retired or the right to read messages is
    /// taken back. Open calls end on it.
    retired: Arc<AtomicBool>,
    /// When its sign-in ends, as the last look at the files said.
    signed_in_until: u64,
}

impl Launch {
    /// Whether the person can see its screen, as Home's page says.
    fn is_looked_at(&self) -> bool {
        self.looked
            .is_some_and(|looked| looked.elapsed() < LOOK_LASTS)
    }

    /// Whether they have it in front of them.
    fn is_in_front(&self) -> bool {
        self.in_front
            .is_some_and(|looked| looked.elapsed() < LOOK_LASTS)
    }

    /// One more change that Home's own app makes for its person.
    fn count_change(&mut self) -> Result<(), Value> {
        if !has_room(&mut self.sends, SENDS_PER_MINUTE) {
            let words = say!("server.too_many_changes_in_one_minute_wait_a_moment");
            return Err(refused("busy", words));
        }
        self.sends.push_back(Instant::now());
        Ok(())
    }

    fn sign_ins(&self) -> impl Iterator<Item = &HomeLaunchTokenContext> {
        std::iter::once(&self.context).chain(&self.joined)
    }

    /// The name under which Home's pages open it.
    fn name(&self) -> &str {
        match &self.app {
            App::Release(name) => name,
            App::Bundle(_) => &self.app_name,
        }
    }

    /// Whether this person opened it in this sign-in, first or again.
    fn is_open_in(&self, person: &str, session: &str) -> bool {
        self.sign_ins()
            .any(|known| known.principal_id() == person && known.session_id() == session)
    }
}

/// A request as the person saw it. A later answer uses this, not a new list.
#[derive(Clone, PartialEq, Eq)]
pub(in crate::api) struct Card {
    launch: String,
    resource: String,
    action: String,
}

impl Card {
    /// Whether a right to this lets an app do all that `other` names.
    fn includes(&self, other: &Card) -> bool {
        self.action == other.action && crate::principal_did::covers(&self.resource, &other.resource)
    }
}

/// A right that somebody gave an app. The app has it until it ends or until
/// the right is taken back.
#[derive(Clone)]
pub(in crate::api) struct Given {
    /// The child's number for the request, and later for the grant.
    id: String,
    card: Card,
    giver: String,
    words: Words,
    /// It allows nothing here any more, and the apps' Runtime has not said yet
    /// that it is gone there too.
    leaving: bool,
}

impl Given {
    /// What an app of Home may do because it was opened. Nobody gave it, so it
    /// stands in no list and nobody takes it back there.
    fn from_the_start(launch: &str, app: &App) -> Vec<Self> {
        let right = |(resource, action)| Self {
            id: String::new(),
            card: Card {
                launch: launch.to_string(),
                resource,
                action,
            },
            giver: String::new(),
            words: Words::default(),
            leaving: false,
        };
        app.rights_from_the_start().into_iter().map(right).collect()
    }

    /// Whoever gave a right may take it back. What belongs to the Home may be
    /// taken back by every administrator, as each of them could give it.
    fn may_be_taken_by(&self, person: &str, admin: bool) -> bool {
        use crate::principal_did::{belongs, Belongs};
        !self.giver.is_empty()
            && (self.giver == person || (admin && belongs(&self.card.resource) == Belongs::Home))
    }

    fn is_for(&self, resource: &str, action: &str) -> bool {
        !self.leaving && self.card.resource == resource && self.card.action == action
    }
}

/// How System names an app and what it was allowed.
#[derive(Clone, Default)]
pub(in crate::api) struct Words {
    pub app: String,
    /// What the app can do with the right: "send messages to your contacts".
    pub does: String,
}

struct Home {
    registry: Arc<ProviderRegistry>,
    /// What Home's own routes work with: it answers about people, messages and
    /// System. A Home that was only tried out has none.
    gateway: Option<GatewayState>,
    /// Home's connection to its contacts, when it has one.
    contacts: Option<CollaborationDiscoveryService>,
    services: Option<Arc<dyn Services>>,
    /// The child that holds the other end now, and which start it is.
    child: Option<u32>,
    start: u64,
    /// Reads the child's end. Ending it closes the connection.
    serving: Option<tokio::task::AbortHandle>,
    launches: BTreeMap<String, Launch>,
    /// Launches Home has asked for and not recorded yet, and the ones that
    /// ended before that.
    launching: usize,
    ended_early: Vec<String>,
    /// Moves on when an app was recorded and when Home asked for one no more.
    recorded: tokio::sync::watch::Sender<u64>,
    /// Every send of a person's apps in the last minute.
    sends: BTreeMap<String, VecDeque<Instant>>,
    cards: BTreeMap<String, Card>,
    /// How often somebody was shown what waits while the Runtime of the apps
    /// did not say what they ask for.
    /// What people open in an app at this moment.
    openings: Vec<StartedNow>,
    looks_to_repeat: u64,
    /// What launches without a record were allowed. Inbox shows their requests
    /// too, so System has to show what became of them.
    others: BTreeMap<String, Vec<Given>>,
    /// What was taken back from a launch that still runs.
    taken: Vec<Card>,
    archives: OpenedArchives,
    /// Launches whose record ended. The app may still run, and nobody is shown
    /// what it asks for.
    closed: VecDeque<Closed>,
}

/// An app that was open, and for whom. What it gave Home to send can still wait.
struct Closed {
    launch: String,
    context: HomeLaunchTokenContext,
    app: App,
    app_name: String,
}

impl Home {
    /// Ends every record and the connection to the child of this start.
    fn shut(&mut self) {
        self.others.clear();
        self.retire(|_, _| true);
        self.child = None;
        if let Some(serving) = self.serving.take() {
            serving.abort();
        }
    }

    /// Only for a sign-in of its own person that opened this run.
    fn is_used(&mut self, launch: &str, session: &str) {
        if let Some(launch) = self.launches.get_mut(launch) {
            let own = launch.context.principal_id().to_owned();
            if launch.is_open_in(&own, session) {
                launch.used_in = Some(session.to_owned());
            }
        }
    }

    fn retire(&mut self, ends: impl Fn(&str, &Launch) -> bool) {
        self.launches.retain(|id, launch| {
            let ends = ends(id, launch);
            if ends {
                launch.retired.store(true, Ordering::Release);
                commands::launch_ended(id);
                if self.closed.len() >= MAX_LAUNCHES {
                    self.closed.pop_front();
                }
                self.closed.push_back(Closed {
                    launch: id.clone(),
                    context: launch.context.clone(),
                    app: launch.app.clone(),
                    app_name: launch.app_name.clone(),
                });
            }
            !ends
        });
        let launches = &self.launches;
        self.cards
            .retain(|_, card| launches.contains_key(&card.launch));
        let (others, closed) = (&self.others, &self.closed);
        self.taken.retain(|card| {
            launches.contains_key(&card.launch)
                || others.contains_key(&card.launch)
                || closed.iter().any(|it| it.launch == card.launch)
        });
    }

    /// Everything that was given to an app that runs now.
    fn given(&self) -> impl Iterator<Item = &Given> {
        let known = self.launches.values().flat_map(|launch| &launch.allowed);
        known.chain(self.others.values().flatten())
    }

    fn given_to(&mut self, launch: &str) -> Option<&mut Vec<Given>> {
        match self.launches.get_mut(launch) {
            Some(launch) => Some(&mut launch.allowed),
            None => self.others.get_mut(launch),
        }
    }

    /// The app of this launch, by name too, and for whom it was opened. Also after
    /// its record has ended.
    fn opened(&self, launch: &str) -> Option<(&HomeLaunchTokenContext, &App, &str)> {
        if let Some(it) = self.launches.get(launch) {
            return Some((&it.context, &it.app, &it.app_name));
        }
        let mut closed = self.closed.iter().rev();
        let it = closed.find(|it| it.launch == launch)?;
        Some((&it.context, &it.app, &it.app_name))
    }

    /// Whether the person still lets the app of `launch` do this, in any copy
    /// and version of it that they have open.
    fn still_allows(&self, launch: &str, card: &Card) -> bool {
        self.opened(launch).is_some_and(|(context, _, app_name)| {
            let mut launches = self.launches.values();
            launches.any(|it| {
                it.app_name == app_name
                    && it.context.root == context.root
                    && is_allowed(it, &card.resource, &card.action)
            })
        })
    }
}

fn homes() -> MutexGuard<'static, BTreeMap<PathBuf, Home>> {
    static HOMES: Mutex<BTreeMap<PathBuf, Home>> = Mutex::new(BTreeMap::new());
    HOMES.lock().unwrap_or_else(|error| error.into_inner())
}

fn home_key(data_dir: &Path) -> PathBuf {
    std::fs::canonicalize(data_dir).unwrap_or_else(|_| data_dir.to_path_buf())
}

fn with_home<T>(data_dir: &Path, act: impl FnOnce(&mut Home) -> T) -> Option<T> {
    homes().get_mut(&home_key(data_dir)).map(act)
}

/// This process owns the Home in `data_dir` and answers for its messages,
/// until the guard is dropped.
pub(crate) fn host(data_dir: &Path, registry: Arc<ProviderRegistry>) -> HostedHome {
    let key = home_key(data_dir);
    let home = Home {
        registry,
        gateway: None,
        contacts: None,
        services: None,
        child: None,
        start: 0,
        serving: None,
        launches: BTreeMap::new(),
        launching: 0,
        ended_early: Vec::new(),
        recorded: tokio::sync::watch::Sender::new(0),
        sends: BTreeMap::new(),
        cards: BTreeMap::new(),
        openings: Vec::new(),
        looks_to_repeat: 0,
        others: BTreeMap::new(),
        taken: Vec::new(),
        archives: OpenedArchives::default(),
        closed: VecDeque::new(),
    };
    homes().insert(key.clone(), home);
    HostedHome(key)
}

/// This Home has started, and `state` can answer about its people.
pub(in crate::api) fn answer_people(state: &GatewayState) {
    let state = state.clone();
    with_home(&state.data_dir.clone(), |home| home.gateway = Some(state));
}

/// Who answers for this Home's services from now on.
pub(in crate::api) fn serve_services(data_dir: &Path, services: Arc<dyn Services>) {
    with_home(data_dir, |home| home.services = Some(services));
}

/// Who answers for this Home's services, for a page that shows one of their
/// pictures.
pub(in crate::api) fn services_of(data_dir: &Path) -> Option<Arc<dyn Services>> {
    with_home(data_dir, |home| home.services.clone()).flatten()
}

pub(crate) struct HostedHome(PathBuf);

impl HostedHome {
    /// Sharing reaches the contacts of this Home over this connection.
    pub(crate) fn with_contacts(self, contacts: Option<CollaborationDiscoveryService>) -> Self {
        with_home(&self.0, |home| home.contacts = contacts);
        self
    }

    /// System is answered by Home's own routes, with this.
    pub(crate) fn with_gateway(self, gateway: Option<GatewayState>) -> Self {
        with_home(&self.0, |home| home.gateway = gateway);
        self
    }
}

impl Drop for HostedHome {
    fn drop(&mut self) {
        if let Some(mut home) = homes().remove(&self.0) {
            home.shut();
        }
    }
}

/// The child's end of a new door, or `None` when this process does not own
/// the Home. The caller makes it the child's standard input.
pub(crate) fn open(data_dir: &Path) -> io::Result<Option<Opening>> {
    if !homes().contains_key(&home_key(data_dir)) {
        return Ok(None);
    }
    let (ours, theirs) = StdStream::pair()?;
    ours.set_nonblocking(true)?;
    Ok(Some(Opening {
        // The name that Home has for the folder. A person's record is kept
        // under it, also when the folder lies behind a link.
        home: data_dir.to_path_buf(),
        ours,
        theirs: Some(theirs.into()),
    }))
}

pub(crate) struct Opening {
    home: PathBuf,
    ours: StdStream,
    theirs: Option<OwnedFd>,
}

impl Opening {
    pub(crate) fn childs_end(&mut self) -> std::process::Stdio {
        match self.theirs.take() {
            Some(end) => end.into(),
            None => std::process::Stdio::null(),
        }
    }

    /// Answers the child `pid` from now on. An earlier child's calls end.
    pub(crate) fn serve(self, pid: u32) -> io::Result<()> {
        let stream = UnixStream::from_std(self.ours)?;
        let key = self.home.clone();
        with_home(&key, |home| {
            home.shut();
            home.child = Some(pid);
            home.start += 1;
            let start = home.start;
            let serving = tokio::spawn(async move {
                answer_apps(&self.home, stream).await;
                with_home(&self.home, |home| {
                    if home.start == start {
                        home.shut();
                    }
                });
            });
            home.serving = Some(serving.abort_handle());
        });
        Ok(())
    }
}

/// Reads calls until the child is gone or says something that is not on the
/// closed list. A cancelled call ends by itself. An event it had already got
/// stays lent to its launch, which gets it again when it asks again.
async fn answer_apps(data_dir: &Path, stream: UnixStream) {
    let (mut from, to) = stream.into_split();
    let frames = write_frames(to);
    let mut open_calls: BTreeMap<u64, Arc<AtomicBool>> = BTreeMap::new();
    while let Ok(message) = read_frame::<FromApps>(&mut from).await {
        // A finished call has dropped its own copy of the flag.
        open_calls.retain(|_, cancelled| Arc::strong_count(cancelled) > 1);
        match message {
            FromApps::Call { id, launch, call } => {
                let frames = frames.clone();
                if open_calls.len() >= MAX_OPEN_CALLS || open_calls.contains_key(&id) {
                    break;
                }
                let cancelled = Arc::new(AtomicBool::new(false));
                open_calls.insert(id, cancelled.clone());
                let data_dir = data_dir.to_path_buf();
                tokio::spawn(async move {
                    let answer = answer_call(&data_dir, &launch, call, cancelled, id).await;
                    if let Some(frame) = frame(&Answer { id, answer }) {
                        let _ = frames.send(frame).await;
                    }
                });
            }
            FromApps::Cancel { id } => {
                if let Some(cancelled) = open_calls.remove(&id) {
                    cancelled.store(true, Ordering::Release);
                    end_wait(data_dir, id);
                }
            }
            FromApps::Used { launch, session } => {
                with_home(data_dir, |home| home.is_used(&launch, &session));
            }
            FromApps::Opens { launch, session } => {
                with_home(data_dir, |home| run_opens(home, &launch, &session));
            }
            FromApps::Ended { launch } => app_ended(data_dir, &launch),
        }
    }
    for cancelled in open_calls.into_values() {
        cancelled.store(true, Ordering::Release);
    }
    super::gateway::all_browser_apps_ended(data_dir);
}

/// This launch has ended, so its record does.
fn app_ended(data_dir: &Path, launch: &str) {
    close_chat(data_dir, launch);
    super::gateway::browser_app_ended(data_dir, launch);
    with_home(data_dir, |home| {
        let unknown = !home.launches.contains_key(launch);
        if home.launching > 0 && unknown && home.ended_early.len() < MAX_LAUNCHES {
            home.ended_early.push(launch.to_string());
        }
        home.others.remove(launch);
        home.retire(|id, _| id == launch);
    });
}

/// Chat was closed. What that ends for its person goes on by itself.
fn close_chat(data_dir: &Path, launch: &str) {
    let chat = with_home(data_dir, |home| {
        let launch = home.launches.get(launch)?;
        let chat = launch.app.is_own(chat_app::NAME);
        let state = home.gateway.clone().filter(|_| chat)?;
        Some((state, launch.context.clone()))
    });
    if let Some((state, context)) = chat.flatten() {
        tokio::spawn(async move { chat_app::closed(&state, &context).await });
    }
}

/// Home is asking the child to open an app. Until this is dropped, a request
/// from an app that Home does not know yet is not shown to anyone.
pub(in crate::api) struct Launching(PathBuf);

pub(in crate::api) fn launching(data_dir: &Path) -> Launching {
    with_home(data_dir, |home| home.launching += 1);
    Launching(data_dir.to_path_buf())
}

impl Drop for Launching {
    fn drop(&mut self) {
        with_home(&self.0, |home| {
            home.launching = home.launching.saturating_sub(1);
            home.recorded.send_modify(|count| *count += 1);
            if home.launching == 0 {
                home.ended_early.clear();
            }
        });
    }
}

/// Home's page read the screen of an app for the person who opened it, or waits
/// for its next one. It names the opening that it shows, or People by its name,
/// and says whether that is what they have in front of them.
pub(in crate::api) fn looked_at(data_dir: &Path, person: &str, app: &str, in_front: bool) {
    with_home(data_dir, |home| {
        for (id, launch) in &mut home.launches {
            let people = app == people_app::NAME && launch.app.is_own(people_app::NAME);
            let shown = people || app == id;
            if shown && launch.context.principal_id() == person {
                launch.looked = Some(Instant::now());
                if in_front {
                    launch.in_front = launch.looked;
                }
            }
        }
    });
}

/// The person of this run did something in its window in this sign-in, and the app
/// is about to hear of it. The app Runtime says so, as in `opens_in`.
pub(crate) fn run_is_used(launch: &str, session: &str) {
    if let Some(entrance) = ENTRANCE.get() {
        if let Some(entrance) = entrance {
            entrance.say_surely(&FromApps::Used {
                launch: launch.to_string(),
                session: session.to_string(),
            });
        }
        return;
    }
    for home in homes().values_mut() {
        home.is_used(launch, session);
    }
}

/// This person did something in a window of this run of `app`, in this sign-in.
/// The app works under it from now on, and what Home asks for it comes there.
pub(in crate::api) fn used_in(
    data_dir: &Path,
    person: &str,
    session: &str,
    (app, run): (&str, &str),
) {
    with_home(data_dir, |home| {
        let launch = home.launches.get_mut(run);
        let its = |it: &&mut Launch| it.is_open_in(person, session) && it.name() == app;
        if let Some(launch) = launch.filter(its) {
            launch.used_in = Some(session.to_owned());
        }
    });
}

/// Somebody opens something in this app. Where it runs for them already, it hears
/// of that before Home has the answer to the start. Which run hears it, the
/// app Runtime says first, see `opens_in`; until the answer is here, that run works in
/// their window. A Chat at the desk goes on as it was when the phone opens
/// one of its own.
pub(in crate::api) struct Opens<'a> {
    data_dir: &'a Path,
    number: u64,
}

struct StartedNow {
    number: u64,
    app: String,
    context: HomeLaunchTokenContext,
}

pub(in crate::api) fn opens<'a>(
    data_dir: &'a Path,
    app: &str,
    context: &HomeLaunchTokenContext,
) -> Opens<'a> {
    static LAST: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let number = LAST.fetch_add(1, Ordering::Relaxed);
    let opening = StartedNow {
        number,
        app: app.to_owned(),
        context: context.clone(),
    };
    with_home(data_dir, |home| home.openings.push(opening));
    Opens { data_dir, number }
}

/// The app Runtime hands a start of this sign-in to a run that goes on. It says so
/// first, on the line on which the calls of that run come after it.
pub(crate) fn opens_in(launch: &str, session: &str) {
    if let Some(entrance) = ENTRANCE.get() {
        if let Some(entrance) = entrance {
            entrance.say_surely(&FromApps::Opens {
                launch: launch.to_string(),
                session: session.to_string(),
            });
        }
        return;
    }
    for home in homes().values_mut() {
        run_opens(home, launch, session);
    }
}

/// Only for a start that Home itself is making for this app and this person.
fn run_opens(home: &mut Home, launch: &str, session: &str) {
    let Some(run) = home.launches.get_mut(launch) else {
        return;
    };
    let meant = |it: &&StartedNow| {
        let context = &it.context;
        it.app == run.name() && context.root == run.context.root && context.session_id() == session
    };
    if let Some(opening) = home.openings.iter().rev().find(meant) {
        run.opening = Some((opening.number, opening.context.clone()));
        #[cfg(test)]
        {
            run.starts += 1;
        }
    }
}

impl Drop for Opens<'_> {
    fn drop(&mut self) {
        with_home(self.data_dir, |home| {
            home.openings.retain(|it| it.number != self.number);
            for launch in home.launches.values_mut() {
                let mine = |(number, _): &mut (u64, _)| *number == self.number;
                launch.opening.take_if(mine);
            }
        });
    }
}

/// The sign-in of its person that used this run last, and how often the run
/// was told of a start.
#[cfg(test)]
pub(crate) fn used_for_test(data_dir: &Path, run: &str) -> (Option<String>, usize) {
    let of = |home: &mut Home| {
        let launch = &home.launches[run];
        (launch.used_in.clone(), launch.starts)
    };
    with_home(data_dir, of).unwrap()
}

/// The page shows all windows of these runs, and none of them is what this
/// person has in front of them any more. A message that comes now was not shown.
pub(in crate::api) fn turned_away(data_dir: &Path, person: &str, runs: &[&str]) {
    with_home(data_dir, |home| {
        for run in runs {
            let launch = home.launches.get_mut(*run);
            if let Some(launch) = launch.filter(|it| it.context.principal_id() == person) {
                launch.in_front = None;
            }
        }
    });
}

/// Remembers who opened an app. Only Home's own launch by bundle calls this,
/// after it checked the person, with the id the child answered.
pub(in crate::api) fn record_launch(
    data_dir: &Path,
    launch: &str,
    cid: &str,
    context: &HomeLaunchTokenContext,
) {
    match cid.parse::<LabCid>() {
        Ok(cid) => record_app(data_dir, launch, App::Bundle(cid), context),
        Err(_) => tracing::warn!("the bundle id is not valid; the app gets nothing of Home"),
    }
}

/// The same for an app of the installed release, which Home opens by its name.
/// Only the launch of the app in Home's own release calls this. Opening one of
/// Home's own apps is the person's yes to what is its alone.
pub(in crate::api) fn record_release_launch(
    data_dir: &Path,
    launch: &str,
    name: &str,
    context: &HomeLaunchTokenContext,
) {
    record_app(data_dir, launch, App::Release(name.to_owned()), context);
}

fn record_app(data_dir: &Path, launch: &str, app: App, context: &HomeLaunchTokenContext) {
    // Who joins a running app takes the place of the sign-ins that are over.
    let joins = |home: &mut Home| {
        let running = home.launches.get(launch);
        running.is_some_and(|running| running.sign_ins().all(|known| known != context))
    };
    if with_home(data_dir, joins) == Some(true) {
        retire_ended(data_dir);
    }
    let app_name = match app.accepted_name(data_dir) {
        Ok(name) if !launch.is_empty() => name,
        Ok(_) => return,
        Err(why) => {
            tracing::warn!(%why, "messages are not available to this app");
            return;
        }
    };
    record_named(data_dir, launch, app, app_name, context);
}

fn record_named(
    data_dir: &Path,
    launch: &str,
    app: App,
    app_name: String,
    context: &HomeLaunchTokenContext,
) {
    with_home(data_dir, |home| {
        // Opening a running app again answers its old id. The same person
        // keeps what they allowed, also from another window; anyone else
        // starts with nothing.
        if let Some(running) = home.launches.get_mut(launch) {
            if running.context.root == context.root && running.app == app {
                if !running.sign_ins().any(|known| known == context) {
                    let session = context.session_id();
                    running.joined.retain(|known| known.session_id() != session);
                    running.joined.push(context.clone());
                }
                return;
            }
            home.retire(|id, _| id == launch);
        }
        if home.ended_early.iter().any(|id| id == launch) {
            return;
        }
        if home.launches.len() >= MAX_LAUNCHES {
            tracing::warn!("messages are not available to this app: too many apps are open");
            return;
        }
        home.launches.insert(
            launch.to_string(),
            Launch {
                context: context.clone(),
                joined: Vec::new(),
                used_in: None,
                opening: None,
                #[cfg(test)]
                starts: 0,
                allowed: Given::from_the_start(launch, &app),
                app,
                app_name,
                looked: None,
                in_front: None,
                sends: VecDeque::new(),
                parts: VecDeque::new(),
                asks: VecDeque::new(),
                picture: PictureParts::default(),
                calls: VecDeque::new(),
                space_calls: VecDeque::new(),
                waiting: None,
                message_asks: VecDeque::new(),
                chosen: None,
                asked: VecDeque::new(),
                questions: Vec::new(),
                answering: BTreeMap::new(),
                retired: Arc::default(),
                signed_in_until: 0,
            },
        );
        home.recorded.send_modify(|count| *count += 1);
    });
}

mod cards;
pub(crate) use cards::*;

mod entrance;
pub use entrance::*;

#[cfg(test)]
pub(crate) use tests::{lets_here, open_here, question_door};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::gateway::gateway_tests::resident_launch::{
        approve, release_app, signed_in_owner, stage, stager,
    };
    use crate::api::gateway::gateway_tests::test_state;
    use crate::app_screens::RuntimeScreens;
    use elastos_compute::providers::screen::{ScreenHome, Who};
    use elastos_runtime::provider::{Provider, ProviderError, ResourceRequest, ResourceResponse};

    /// Takes every message, gives the one event it has, and notes each call.
    #[derive(Default)]
    struct Messages {
        calls: Mutex<Vec<Value>>,
        event: Mutex<Option<Value>>,
        /// What happens in Home while it takes a message over.
        meanwhile: Mutex<Option<Box<dyn FnOnce() + Send>>>,
        /// So many questions of Home itself get no answer.
        away: AtomicU64,
    }

    #[async_trait::async_trait]
    impl Provider for Messages {
        async fn handle(&self, _: ResourceRequest) -> Result<ResourceResponse, ProviderError> {
            Err(ProviderError::Provider("raw requests only".into()))
        }

        fn schemes(&self) -> Vec<&'static str> {
            vec!["elastos"]
        }

        fn name(&self) -> &'static str {
            "home-door-test"
        }

        async fn send_raw(&self, request: &Value) -> Result<Value, ProviderError> {
            self.calls.lock().unwrap().push(request.clone());
            let away = |left: u64| left.checked_sub(1);
            Ok(match request["op"].as_str() {
                Some("app_send") => {
                    let meanwhile = self.meanwhile.lock().unwrap().take();
                    if let Some(meanwhile) = meanwhile {
                        meanwhile();
                        // What withdraws the others is through before this one is there.
                        tokio::time::sleep(Duration::from_millis(100)).await;
                        self.calls
                            .lock()
                            .unwrap()
                            .push(json!({"body": "taken over"}));
                    }
                    json!({"status": "ok", "data": {"message_id": "m-1"}})
                }
                Some("app_asked")
                    if self
                        .away
                        .fetch_update(Ordering::AcqRel, Ordering::Acquire, away)
                        .is_ok() =>
                {
                    refused("offline", "not now")
                }
                Some("app_asked") => json!({"status": "ok", "data": request["body"]}),
                Some("app_next_call") => std::future::pending().await,
                _ => match self.event.lock().unwrap().take() {
                    Some(event) => json!({"status": "ok", "data": event}),
                    None => json!({"status": "empty"}),
                },
            })
        }
    }

    /// A Home with an owner, an approved publisher, one app of theirs that
    /// is open as `app-1`, and a door to a child. Its folder lies behind
    /// a link, as on a computer whose files are on another disk.
    struct Fixture {
        _root: tempfile::TempDir,
        dir: PathBuf,
        owner: HomeLaunchTokenContext,
        cid: String,
        messages: Arc<Messages>,
        child: Arc<Entrance>,
        _home: HostedHome,
    }

    impl Fixture {
        async fn new() -> Self {
            let root = tempfile::tempdir().unwrap();
            std::fs::create_dir_all(root.path().join("disk/home")).unwrap();
            std::os::unix::fs::symlink("disk", root.path().join("link")).unwrap();
            let dir = root.path().join("link/home");
            let mut owner = signed_in_owner(&dir);
            // The folder that their Home has on record for them.
            let id = owner.principal_id().to_string();
            owner.root = crate::auth::ResolvedPrincipalRoot::resolve(&dir, &dir, &id).unwrap();
            approve(&dir, true);
            let stager = stager(&dir).await;
            let cid = stage(&stager, &dir, "chat", true).await;
            let messages = Arc::new(Messages::default());
            let registry = Arc::new(ProviderRegistry::new());
            registry
                .register_sub_provider("collaboration-direct", messages.clone())
                .await
                .unwrap();
            let _home = host(&dir, registry);
            let child = Arc::new(child(&dir, 1));
            record_launch(&dir, "app-1", &cid, &owner);
            for name in ["people", "chat-room", "documents", "services", "system"] {
                release_app(&dir, name);
            }
            Self {
                _root: root,
                dir,
                owner,
                cid,
                messages,
                child,
                _home,
            }
        }

        fn dir(&self) -> &Path {
            &self.dir
        }

        /// Another sign-in of the same person.
        fn signs_in_on_a_phone(&self) -> HomeLaunchTokenContext {
            self.signs_in_as("phone")
        }

        fn signs_in_as(&self, device: &str) -> HomeLaunchTokenContext {
            let (session, id) = (format!("auth:{device}"), format!("grant:{device}"));
            let state = crate::auth::load_auth_state(self.dir()).unwrap();
            let laptop = self.owner.session_id();
            let mut sign_ins = state.sessions.into_iter().map(|stored| stored.grant);
            let mut grant = sign_ins.find(|g| g.session_id == laptop).unwrap();
            (grant.session_id, grant.grant_id) = (session.clone(), id.clone());
            crate::auth::store_session_grant(self.dir(), grant).unwrap();
            let mut again = self.owner.clone();
            (again.session_id, again.grant_id) = (session, id);
            again
        }

        fn show(&self, person: &str, id: &str, launch: &str, what: (&str, &str)) -> Shown {
            let (resource, action) = what;
            let request = Request {
                id,
                launch,
                resource,
                action,
            };
            show_card(self.dir(), person, &request)
        }

        /// The request of `launch`, taken for the person's answer.
        fn take(&self, person: &str, id: &str, launch: &str, what: (&str, &str)) -> Option<Given> {
            let (resource, action) = what;
            let request = Request {
                id,
                launch,
                resource,
                action,
            };
            let words = Words {
                app: String::new(),
                does: format!("{action} {resource}"),
            };
            take_card(self.dir(), person, &request, words)
        }

        /// The owner sees the request of `launch` and approves it.
        fn allow(&self, launch: &str, resource: &str, action: &str) {
            // Each question has a number of its own, as in the child.
            let id = match action {
                "write" => format!("{launch} {resource} write"),
                _ => format!("{launch} {resource}"),
            };
            let (person, what) = (self.owner.principal_id(), (resource, action));
            for _look in 0..2 {
                let shown = self.show(person, &id, launch, what);
                assert!(matches!(shown, Shown::Theirs(name) if name == "chat"));
            }
            allow(self.dir(), &self.take(person, &id, launch, what).unwrap());
        }

        /// What System shows this person of a launch: each right with whether
        /// it is unfinished.
        fn rights(&self, person: &str, admin: bool, launch: &str) -> Option<Vec<(String, bool)>> {
            let apps = rights_of(self.dir(), person, admin);
            let app = apps.into_iter().find(|app| app.launch == launch)?;
            let rights = app.rights.into_iter();
            Some(rights.map(|it| (it.id, it.unfinished)).collect())
        }

        /// The owner takes a right back, and the apps' Runtime confirms it.
        fn take_back(&self, launch: &str, id: &str) -> TakenBack {
            let taken = take_back(self.dir(), self.owner.principal_id(), false, launch, id);
            confirm_gone(self.dir(), &taken.grants);
            taken
        }

        /// An event arrives for the person's apps.
        fn arrives(&self) {
            home_has_news(&self.messages);
        }

        /// Whether `launch` of this Home may hold an event now.
        fn is_reader(&self, launch: &str) -> bool {
            let homes = homes();
            let home = &homes[&home_key(self.dir())];
            let reads = (NEXT_EVENT_RESOURCE, "message");
            let launch = home.launches.get(launch);
            launch.is_some_and(|launch| is_allowed(launch, reads.0, reads.1))
        }

        async fn send(&self, launch: &str) -> Value {
            self.child.ask(launch, message(&[])).await.unwrap()
        }

        /// The owner's folder is protected, as it is in every Home of a person.
        fn protects_the_folder(&self) {
            let id = self.owner.principal_id();
            crate::auth::store_test_principal_root_protection(self.dir(), id);
        }

        /// Whether Home would end what waits of the apps also after a start.
        fn has_noted_a_withdrawal(&self) -> bool {
            let folder = self.owner.root().localhost_root();
            let file = format!("{folder}/.AppData/ElastOS/Messages/app-withdrawn.json");
            let path = elastos_common::localhost::rooted_localhost_fs_path(self.dir(), &file);
            path.unwrap().is_file()
        }

        fn asked(&self) -> usize {
            self.messages.calls.lock().unwrap().len()
        }
    }

    fn childs_stream(data_dir: &Path, pid: u32) -> StdStream {
        let mut opening = open(data_dir).unwrap().unwrap();
        let end = StdStream::from(opening.theirs.take().unwrap());
        opening.serve(pid).unwrap();
        end
    }

    fn child(data_dir: &Path, pid: u32) -> Entrance {
        Entrance::new(childs_stream(data_dir, pid)).unwrap()
    }

    fn message(attachments: &[&str]) -> HomeCall {
        let message = json!({
            "message_id": "m-1", "to": "p", "body": "hi", "attachments": attachments,
        });
        HomeCall::Message(AppCall::Send(serde_json::from_value(message).unwrap()))
    }

    fn next_event() -> HomeCall {
        HomeCall::Message(AppCall::NextEvent(Default::default()))
    }

    fn code(answer: &Value) -> &str {
        answer["code"].as_str().unwrap_or("none")
    }

    /// A request's name is brought to its one spelling before it is stored,
    /// and this file compares the exact text. So every name written here must
    /// come through unchanged. The names are read from this file, so a new
    /// one is judged too: a missing entry in `ELASTOS_NETWORK_NAMES` turns it
    /// into a `localhost://` name and fails here.
    #[test]
    fn every_name_of_the_door_keeps_its_spelling() {
        let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/api/home_door.rs");
        let source = std::fs::read_to_string(file).unwrap();
        let (product, _) = source.split_once("\nmod tests {").unwrap();
        // The names of its rights stand beside the question whom they ask.
        let rights = include_str!("../principal_did.rs");
        let rights = rights
            .lines()
            .filter(|line| line.starts_with("pub(crate) const MESSAGING_"));
        let parts = [
            include_str!("home_door/cards.rs"),
            include_str!("home_door/entrance.rs"),
        ];
        let product = [product]
            .into_iter()
            .chain(parts)
            .chain(rights)
            .collect::<String>();
        let mut names: Vec<&str> = (product.split("\"elastos://").skip(1))
            .map(|rest| rest.split('"').next().unwrap())
            .collect();
        assert!(names.len() >= 3, "{names:?}");
        let shown = HomeCall::Message(AppCall::Shown("m-1".into()));
        let calls = [message(&[]), next_event(), shown];
        for call in &calls {
            let Ok(Right::Allowed(resource, _)) = call.right(Path::new("")) else {
                panic!("a message needs what its person allowed");
            };
            let name = resource.strip_prefix("elastos://").unwrap();
            assert!(names.contains(&name), "{resource} is not written here");
        }
        names.sort_unstable();
        let call = next_question("chess");
        let Ok(Right::Allowed(question, _)) = call.right(Path::new("")) else {
            panic!("a question needs what its person allowed");
        };
        names.push(question.strip_prefix("elastos://").unwrap());
        for name in names {
            let uri = format!("elastos://{name}");
            let kept = elastos_common::localhost::canonicalize_resource_uri(&uri);
            assert_eq!(kept, uri, "add this name to ELASTOS_NETWORK_NAMES");
        }
    }

    /// The owner with the folder that their choices are kept in.
    fn with_a_folder(home: &Fixture) -> HomeLaunchTokenContext {
        let owner = &home.owner;
        let dir = home.dir();
        HomeLaunchTokenContext::resolved(
            crate::auth::ResolvedPrincipalRoot::resolve(dir, dir, owner.principal_id()).unwrap(),
            owner.session_id().to_string(),
            owner.proof_binding_id().map(str::to_string),
            owner.grant_id().to_string(),
        )
    }

    fn sharing(operation: &str, request: Value) -> HomeCall {
        HomeCall::Sharing(SharingCall::read(operation, &request).unwrap())
    }

    /// Opening Sharing is the yes to its own two calls. An app from a bundle
    /// has neither, whatever it asks for, and no card can give it one.
    #[tokio::test]
    async fn only_the_sharing_app_reads_and_changes_what_its_person_shares() {
        let home = Fixture::new().await;
        let owner = with_a_folder(&home);
        record_release_launch(home.dir(), "sharing-1", "services", &owner);
        let name = elastos_common::localhost::canonicalize_resource_uri(SHARING_OFFERS);
        assert_eq!(name, SHARING_OFFERS);
        let list = || sharing("list", json!({}));
        let answer = home.child.ask("sharing-1", list()).await.unwrap();
        assert_eq!(answer["status"], "ok", "{answer}");
        assert_eq!(answer["data"]["people"], json!([]));

        std::fs::create_dir_all(home.dir().join("bin")).unwrap();
        std::fs::write(home.dir().join("bin/model-provider"), "").unwrap();
        let change = |selected: bool| {
            let offer = json!({"offer_id": "local:provider:model", "section": "mine",
                "selected": selected});
            sharing("change", offer)
        };
        let shared = async || {
            let answer = home.child.ask("sharing-1", list()).await.unwrap();
            let mine = answer["data"]["mine"].as_array().unwrap().clone();
            assert_eq!(mine.len(), 1, "{answer}");
            mine[0]["shared"].as_bool().unwrap()
        };
        assert!(!shared().await);
        let answer = home.child.ask("sharing-1", change(true)).await.unwrap();
        assert_eq!(answer["status"], "ok", "{answer}");
        assert!(shared().await);

        // The other app has messages allowed, and that is all it can have.
        home.allow("app-1", SEND_RESOURCE, "message");
        for (launch, call) in [
            ("app-1", list()),
            ("app-1", change(false)),
            ("app-9", list()),
            ("sharing-1", message(&[])),
            ("sharing-1", next_event()),
        ] {
            let answer = home.child.ask(launch, call).await.unwrap();
            assert_eq!(code(&answer), "denied", "{launch}");
        }
        let person = home.owner.principal_id();
        for resource in [
            SHARING_OFFERS,
            "elastos://services/offers",
            "localhost://services/*",
        ] {
            for action in ["read", "write"] {
                let shown = home.show(person, "r-1", "app-1", (resource, action));
                assert!(matches!(shown, Shown::Hidden), "{resource}");
            }
        }
        assert!(shared().await, "nobody else changed it");

        // It ends with the sign-in, like every other launch.
        retire_all(home.dir());
        let answer = home.child.ask("sharing-1", list()).await.unwrap();
        assert_eq!(code(&answer), "denied");
    }

    /// System has its own calls and those of Sharing. Sharing, an app from a
    /// bundle and a launch that nobody made have none of System's.
    #[tokio::test]
    async fn only_system_reads_and_changes_how_its_home_is_set_up() {
        let mut home = Fixture::new().await;
        let owner = with_a_folder(&home);
        let system = |operation: &str, request: Value| {
            HomeCall::System(SystemCall::read(operation, &request).unwrap())
        };
        let look = || system("look", json!({"home": null}));
        let contrast = |strength: u8| {
            system(
                "change",
                json!({"contrast": {"on": true, "strength": strength}}),
            )
        };
        record_release_launch(home.dir(), "system-1", "system", &owner);
        record_release_launch(home.dir(), "sharing-1", "services", &owner);
        // Until Home's routes are there, System hears that Home is not ready.
        let early = home.child.ask("system-1", look()).await.unwrap();
        assert_eq!(code(&early), "unavailable");
        let gateway = crate::api::gateway::gateway_tests::test_state(home.dir());
        home._home = home._home.with_gateway(Some(gateway));
        let seen = home.child.ask("system-1", look()).await.unwrap();
        assert_eq!(seen["data"]["you"]["role"], "admin", "{seen}");
        let saved = home.child.ask("system-1", contrast(30)).await.unwrap();
        assert_eq!(saved["data"]["strength"], 30, "{saved}");
        let list = home.child.ask("system-1", sharing("list", json!({}))).await;
        assert_eq!(list.unwrap()["status"], "ok");

        home.allow("app-1", SEND_RESOURCE, "message");
        for (launch, call) in [
            ("sharing-1", look()),
            ("sharing-1", contrast(10)),
            ("app-1", look()),
            ("app-1", contrast(10)),
            ("app-9", look()),
            ("system-1", next_event()),
        ] {
            let answer = home.child.ask(launch, call).await.unwrap();
            assert_eq!(code(&answer), "denied", "{launch}");
        }
        let person = home.owner.principal_id();
        for resource in [SYSTEM_HOME, "elastos://system/home", "localhost://system/*"] {
            for action in ["read", "write"] {
                let shown = home.show(person, "r-1", "app-1", (resource, action));
                assert!(matches!(shown, Shown::Hidden), "{resource}");
            }
        }
        let seen = home.child.ask("system-1", look()).await.unwrap();
        assert_eq!(
            seen["data"]["background"]["strength"], 30,
            "nobody else changed it"
        );
        retire_all(home.dir());
        let answer = home.child.ask("system-1", look()).await.unwrap();
        assert_eq!(code(&answer), "denied");
    }

    /// Sharing asks as soon as it runs. Home opened it and will hear its launch
    /// in a moment, so the call waits for that and for nothing else.
    #[tokio::test]
    async fn a_call_of_sharing_waits_while_home_is_opening_it() {
        let home = Fixture::new().await;
        let owner = with_a_folder(&home);
        let list = || sharing("list", json!({}));
        let opening = launching(home.dir());
        let asked = home.child.ask("sharing-2", list());
        let recorded = async {
            tokio::time::sleep(Duration::from_millis(200)).await;
            record_release_launch(home.dir(), "sharing-2", "services", &owner);
        };
        let (answer, ()) = tokio::join!(asked, recorded);
        assert_eq!(answer.unwrap()["status"], "ok");
        // The person signs in again and opens the app that still runs.
        retire_all(home.dir());
        let asked = home.child.ask("sharing-2", list());
        let recorded = async {
            tokio::time::sleep(Duration::from_millis(200)).await;
            record_release_launch(home.dir(), "sharing-2", "services", &owner);
        };
        let (answer, ()) = tokio::join!(asked, recorded);
        assert_eq!(answer.unwrap()["status"], "ok");
        drop(opening);
        let started = Instant::now();
        let answer = home.child.ask("sharing-3", list()).await.unwrap();
        assert_eq!(code(&answer), "denied");
        assert!(
            started.elapsed() < RECORD_TIMEOUT,
            "nothing is being opened"
        );
    }

    /// A service of another maker is asked only for what the person allowed this
    /// launch, by the action that its maker signed, and only so much at once.
    #[tokio::test]
    async fn a_service_is_asked_for_what_the_person_allowed_only() {
        use crate::outside_services::tests::Pretended;
        let home = Fixture::new().await;
        record_launch(home.dir(), "app-2", &home.cid, &home.owner);
        let registry = with_home(home.dir(), |home| home.registry.clone()).unwrap();
        let service = Pretended::new(home.dir(), &registry, home.owner.principal_id()).await;
        let (name, asked) = (service.name.clone(), service.asked.clone());
        let ask = async |launch: &str, operation: &str, question: Value| {
            let call = OutsideCall::new(&name, operation, question).unwrap();
            let answer = home.child.ask(launch, HomeCall::Outside(call)).await;
            answer.unwrap()
        };
        assert_eq!(code(&ask("app-1", "recall", json!({})).await), "denied");
        // The right action for another operation, and another action, are not enough.
        home.allow("app-1", &format!("localhost://{name}/remember"), "write");
        home.allow("app-1", &format!("localhost://{name}/recall"), "write");
        assert_eq!(code(&ask("app-1", "recall", json!({})).await), "denied");
        assert_eq!(asked.lock().unwrap().len(), 0);
        home.allow("app-1", &format!("localhost://{name}/*"), "read");
        let answer = ask("app-1", "recall", json!({"day": 1, "op": "shutdown"})).await;
        assert_eq!(answer, json!({"status": "ok", "data": {"n": 1}}));
        assert_eq!(asked.lock().unwrap()[0], json!({"day": 1, "op": "recall"}));
        for (launch, operation) in [("app-2", "recall"), ("app-1", "other"), ("app-1", "init")] {
            let answer = ask(launch, operation, json!({})).await;
            assert_ne!(answer["status"], "ok", "{launch} {operation}");
        }
        // Four questions wait for their answers, and a fifth is told so.
        service.wait.store(true, Ordering::Release);
        let waiting: Vec<_> = (0..OPEN_QUESTIONS)
            .map(|_| ask("app-1", "recall", json!({})))
            .collect();
        let fifth = async {
            let all_wait = async {
                while asked.lock().unwrap().len() < 1 + OPEN_QUESTIONS {
                    tokio::task::yield_now().await;
                }
            };
            let came = tokio::time::timeout(Duration::from_secs(60), all_wait).await;
            came.expect("a question did not get to the service");
            let answer = ask("app-1", "recall", json!({})).await;
            service.wait.store(false, Ordering::Release);
            answer
        };
        let (answers, fifth) = tokio::join!(futures_util::future::join_all(waiting), fifth);
        assert_eq!(code(&fifth), "busy");
        assert!(
            answers.iter().all(|answer| answer["status"] == "ok"),
            "{answers:?}"
        );
        assert_eq!(ask("app-1", "recall", json!({})).await["status"], "ok");
        // The owner takes the service away.
        crate::outside_services::remove(home.dir(), &name)
            .await
            .unwrap();
        assert_eq!(
            code(&ask("app-1", "recall", json!({})).await),
            "unavailable"
        );
    }

    /// Home's own Library has its folders from the start. No other app has
    /// anything, whatever its name is.
    #[tokio::test]
    async fn only_homes_own_library_has_a_right_from_the_start() {
        let library = App::Release("library".into()).rights_from_the_start();
        let name = Service::Library.resource();
        let both = ["read", "write"].map(|act| (name.clone(), act.to_string()));
        assert_eq!(library, both);
        let home = Fixture::new().await;
        let others = [
            App::Release("documents".into()),
            App::Bundle(home.cid.parse().unwrap()),
        ];
        for other in others {
            assert!(other.rights_from_the_start().is_empty());
        }
    }

    /// Nothing is allowed until the person approves it, and then only what
    /// the card named, for that launch. The person comes from the record.
    #[tokio::test]
    async fn a_launch_may_do_only_what_its_person_approved() {
        let home = Fixture::new().await;
        record_launch(home.dir(), "app-2", &home.cid, &home.owner);
        assert_eq!(code(&home.send("app-1").await), "denied");
        home.allow("app-1", NEXT_EVENT_RESOURCE, "message");
        assert_eq!(code(&home.send("app-1").await), "denied");
        home.allow("app-1", SEND_RESOURCE, "message");
        assert_eq!(home.asked(), 0);
        assert_eq!(home.send("app-1").await["data"]["message_id"], "m-1");
        for launch in ["app-2", "app-3", ""] {
            assert_eq!(code(&home.send(launch).await), "denied");
        }
        let asked = home.messages.calls.lock().unwrap();
        assert_eq!(asked.len(), 1);
        assert_eq!(asked[0]["principal_id"], home.owner.principal_id());
        assert_eq!(asked[0]["app"], home.cid);
        assert_eq!(asked[0]["launch"], "app-1");
    }

    /// Sending, receiving and telling that a message was shown are three
    /// rights. The last one counts only while its person looks at the app.
    #[tokio::test]
    async fn each_call_about_messages_needs_its_own_right() {
        let home = Fixture::new().await;
        let ask = async |call: AppCall| {
            let answer = home.child.ask("app-1", HomeCall::Message(call)).await;
            answer.unwrap()
        };
        let id = || "m-1".to_string();
        home.allow("app-1", SEND_RESOURCE, "message");
        assert_eq!(code(&ask(AppCall::LookUp(id())).await), "denied");
        assert_eq!(code(&ask(AppCall::Shown(id())).await), "denied");
        home.allow("app-1", NEXT_EVENT_RESOURCE, "message");
        assert_eq!(ask(AppCall::LookUp(id())).await["data"]["look_up"], "m-1");
        assert_eq!(code(&ask(AppCall::Shown(id())).await), "denied");
        home.allow("app-1", SHOWN_RESOURCE, "message");
        let asked = home.asked();
        let unseen = ask(AppCall::Shown(id())).await;
        assert_eq!(code(&unseen), "rejected");
        looked_at(home.dir(), "person:b", "app-1", true);
        assert_eq!(code(&ask(AppCall::Shown(id())).await), "rejected");
        // It can be seen beside another app, which is the one in front.
        looked_at(home.dir(), home.owner.principal_id(), "app-1", false);
        assert_eq!(code(&ask(AppCall::Shown(id())).await), "rejected");
        assert_eq!(home.asked(), asked, "a sender heard of it");
        looked_at(home.dir(), home.owner.principal_id(), "app-1", true);
        assert_eq!(ask(AppCall::Shown(id())).await["data"]["shown"], "m-1");
        // They turn to another app. Nobody else can say that for them.
        turned_away(home.dir(), "person:b", &["app-1"]);
        assert_eq!(ask(AppCall::Shown(id())).await["data"]["shown"], "m-1");
        turned_away(home.dir(), home.owner.principal_id(), &["app-1"]);
        assert_eq!(code(&ask(AppCall::Shown(id())).await), "rejected");
    }

    /// The person chose somebody for this one opening of the app. It fetches
    /// them once, and gets no right with that.
    #[tokio::test]
    async fn whom_a_person_chose_is_for_the_app_that_asked_and_once() {
        let home = Fixture::new().await;
        record_launch(home.dir(), "app-2", &home.cid, &home.owner);
        let ask = async |launch: &str, call: AppCall| {
            let answer = home.child.ask(launch, HomeCall::Message(call)).await;
            answer.unwrap()
        };
        let nobody = ask("app-1", AppCall::Chosen).await;
        assert_eq!(code(&nobody), "rejected");
        // The question stands in Home for the one who opened the app.
        let what = (CHOOSE_RESOURCE, "message");
        let owner = home.owner.principal_id();
        assert!(matches!(
            home.show("person:b", "q-1", "app-1", what),
            Shown::Hidden
        ));
        assert!(matches!(
            home.show(owner, "q-1", "app-1", what),
            Shown::Theirs(_)
        ));
        choose(home.dir(), "app-1", Some("did:key:friend".into()));
        assert_eq!(code(&ask("app-2", AppCall::Chosen).await), "rejected");
        let chosen = ask("app-1", AppCall::Chosen).await;
        assert_eq!(chosen["data"]["known_as"], "did:key:friend");
        assert_eq!(code(&ask("app-1", AppCall::Chosen).await), "rejected");
        assert_eq!(home.rights(owner, true, "app-1"), Some(Vec::new()));
        assert_eq!(code(&home.send("app-1").await), "denied");
        // A word that the app kept needs no right either, and an open app.
        let again = ask("app-1", AppCall::Again("word".into())).await;
        assert_eq!(again["data"]["again"], "word");
        let closed = ask("app-9", AppCall::Again("word".into())).await;
        assert_eq!(code(&closed), "denied");
        // It asks for them at its start, before Home wrote down who opened it.
        let opening = launching(home.dir());
        let child = home.child.clone();
        let early = tokio::spawn(async move {
            let again = HomeCall::Message(AppCall::Again("word".into()));
            child.ask("app-3", again).await.unwrap()
        });
        tokio::time::sleep(Duration::from_millis(100)).await;
        record_launch(home.dir(), "app-3", &home.cid, &home.owner);
        drop(opening);
        assert_eq!(early.await.unwrap()["data"]["again"], "word");
    }

    /// Taking the right to send back also ends what waits in Home. The other
    /// rights end nothing there.
    #[tokio::test]
    async fn taking_the_right_to_send_back_withdraws_what_waits() {
        let home = Fixture::new().await;
        for resource in [SEND_RESOURCE, NEXT_EVENT_RESOURCE] {
            home.allow("app-1", resource, "message");
        }
        let withdrawn = || {
            let calls = home.messages.calls.lock().unwrap();
            let asked = calls.iter().filter(|call| call["body"] == "withdraw");
            asked.map(|call| call["app"].clone()).collect::<Vec<_>>()
        };
        home.take_back("app-1", &format!("app-1 {NEXT_EVENT_RESOURCE}"));
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(withdrawn().is_empty());
        home.take_back("app-1", &format!("app-1 {SEND_RESOURCE}"));
        for _ in 0..200 {
            if !withdrawn().is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert_eq!(withdrawn(), [home.cid.as_str()]);
    }

    /// The page with all rights of an app ends the one to send as well.
    #[tokio::test]
    async fn the_right_to_send_ends_what_waits_wherever_it_is_taken_back() {
        let home = Fixture::new().await;
        home.protects_the_folder();
        for resource in [SEND_RESOURCE, NEXT_EVENT_RESOURCE] {
            home.allow("app-1", resource, "message");
        }
        take_right_back(home.dir(), "app-1", NEXT_EVENT_RESOURCE, "message");
        assert!(!home.has_noted_a_withdrawal());
        take_right_back(home.dir(), "app-1", SEND_RESOURCE, "message");
        assert!(home.has_noted_a_withdrawal());
        for _ in 0..200 {
            if home.asked() > 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let calls = home.messages.calls.lock().unwrap();
        let said: Vec<_> = calls.iter().map(|call| &call["body"]).collect();
        assert_eq!(said, ["withdraw"]);
    }

    /// A sign-in ends, and the app runs on without a record. The person signs in
    /// again and takes the right to send back on the page with all rights: what
    /// waits ends. A second press ends nothing that another copy sends with a
    /// newer right.
    #[tokio::test]
    async fn what_waits_ends_with_the_right_also_after_the_sign_in_of_its_app() {
        let home = Fixture::new().await;
        home.protects_the_folder();
        home.allow("app-1", SEND_RESOURCE, "message");
        assert_eq!(home.send("app-1").await["status"], "ok");
        with_home(home.dir(), |home| home.retire(|id, _| id == "app-1"));
        take_right_back(home.dir(), "app-1", NEXT_EVENT_RESOURCE, "message");
        assert!(!home.has_noted_a_withdrawal());
        let forget = || {
            let folder = home.owner.root().localhost_root();
            let file = format!("{folder}/.AppData/ElastOS/Messages/app-withdrawn.json");
            let file = elastos_common::localhost::rooted_localhost_fs_path(home.dir(), &file);
            std::fs::remove_file(file.unwrap()).unwrap();
        };
        let takes_back = || take_right_back(home.dir(), "app-1", SEND_RESOURCE, "message");
        takes_back();
        assert!(home.has_noted_a_withdrawal(), "what waits would go out");
        forget();
        record_launch(home.dir(), "app-2", &home.cid, &home.owner);
        home.allow("app-2", SEND_RESOURCE, "message");
        takes_back();
        assert!(!home.has_noted_a_withdrawal(), "it ends a newer message");
        home.take_back("app-2", &format!("app-2 {SEND_RESOURCE}"));
        assert!(home.has_noted_a_withdrawal());
    }

    /// The page with all rights ends an open wait for messages, as System does.
    #[tokio::test]
    async fn a_wait_for_messages_ends_with_the_right_wherever_it_is_taken_back() {
        let home = Fixture::new().await;
        for in_system in [true, false] {
            home.allow("app-1", NEXT_EVENT_RESOURCE, "message");
            let child = home.child.clone();
            let next = HomeCall::Message(AppCall::NextEvent(Default::default()));
            let asked = home.asked();
            let waits = tokio::spawn(async move { child.ask("app-1", next).await });
            while home.asked() == asked {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            match in_system {
                true => drop(home.take_back("app-1", &format!("app-1 {NEXT_EVENT_RESOURCE}"))),
                false => take_right_back(home.dir(), "app-1", NEXT_EVENT_RESOURCE, "message"),
            }
            let ended = tokio::time::timeout(Duration::from_secs(10), waits).await;
            let ended = ended.expect("it goes on waiting").unwrap().unwrap();
            assert_eq!(ended["message"], "this right was taken back", "{in_system}");
        }
    }

    /// An app that runs beside its Home comes through the same door as one of an
    /// installed Home. Its manifest and its grant are there each time, and they
    /// are not what decides.
    #[tokio::test]
    async fn an_app_beside_its_home_does_only_what_homes_record_allows() {
        use crate::resource_bridge::{
            handle_component_resource_request, tests::plan_wait_bridge_for_test,
        };
        let dir = tempfile::tempdir().unwrap();
        let person = owner_of(dir.path());
        let messages = Arc::new(Messages::default());
        let mut ctx = plan_wait_bridge_for_test(dir.path(), &person, "here-1", "here-1");
        ctx.provider_registry = Arc::new(ProviderRegistry::new());
        let registry = ctx.provider_registry.clone();
        let there = registry.register_sub_provider("collaboration-direct", messages.clone());
        there.await.unwrap();
        let ask = crate::principal_did::right_to_ask("chess.example");
        let calls = [
            (
                SEND_RESOURCE,
                "send",
                json!({"message_id": "m-1", "conversation": "c", "body": "hi", "attachments": []}),
            ),
            (NEXT_EVENT_RESOURCE, "next_event", json!({})),
            (NEXT_EVENT_RESOURCE, "look_up", json!({"message_id": "m-1"})),
            (
                &ask,
                "ask",
                json!({"to": "c", "service": "chess.example", "operation": "move", "body": ""}),
            ),
        ];
        let named = [SEND_RESOURCE, NEXT_EVENT_RESOURCE, &ask];
        ctx.manifest_capabilities = named.map(|name| name.to_string().into()).into();
        let says = async |(resource, operation, body): &(&str, &str, Value)| {
            home_has_news(&messages);
            let token = ctx.capability_manager.grant(
                &ctx.capsule_id,
                ResourceId::new(*resource),
                elastos_runtime::capability::Action::Message,
                Default::default(),
                None,
            );
            let token = crate::app_grant_id::id_for_app(&token).unwrap();
            let request = json!({
                "type": "resource_invoke", "uri": resource, "operation": operation,
                "body": body, "token": token,
            });
            let line = json!({"id": 1, "request": request}).to_string();
            let answer = handle_component_resource_request(&line, ctx.clone()).await;
            let result = answer.unwrap()["response"]["result"].clone();
            let word = result["code"].as_str().or(result["status"].as_str());
            word.unwrap_or_else(|| panic!("{result}")).to_string()
        };
        let all = async || {
            let mut said = Vec::new();
            for call in &calls {
                said.push(says(call).await);
            }
            said
        };
        let _door = host(dir.path(), registry.clone());
        assert_eq!(all().await, ["denied"; 4], "nobody opened it");
        open_here(dir.path(), &person, registry, ("here-1", "here"));
        assert_eq!(all().await, ["denied"; 4], "nobody allowed it that");
        assert!(messages.calls.lock().unwrap().is_empty());
        for name in named {
            lets_here(dir.path(), "here-1", name);
        }
        assert_eq!(all().await, ["ok"; 4]);
        for name in named {
            take_right_back(dir.path(), "here-1", name, "message");
        }
        assert_eq!(all().await, ["denied"; 4], "its person took it back");
        // The app has ended, and its record with it.
        launch_ended("here-1");
        assert!(!opened_by(dir.path(), "here-1", &person));
    }

    fn home_has_news(messages: &Messages) {
        let event = json!({"kind": "received", "message_id": "m-7"});
        *messages.event.lock().unwrap() = Some(event);
    }

    /// The apps' Runtime did not confirm, and the person takes the old right back
    /// again. What the app sends with a new one goes out. Without a new one
    /// nothing does.
    #[tokio::test]
    async fn a_right_taken_back_again_ends_nothing_of_a_new_one() {
        let home = Fixture::new().await;
        home.protects_the_folder();
        let owner = home.owner.principal_id();
        home.allow("app-1", SEND_RESOURCE, "message");
        let old = format!("app-1 {SEND_RESOURCE}");
        let folder = home.owner.root().localhost_root();
        let file = format!("{folder}/.AppData/ElastOS/Messages/app-withdrawn.json");
        let file = elastos_common::localhost::rooted_localhost_fs_path(home.dir(), &file);
        let takes_back = || {
            let taken = take_back(home.dir(), owner, false, "app-1", &old);
            assert_eq!(taken.grants, [old.as_str()]);
        };
        for again in [false, true] {
            takes_back();
            assert!(home.has_noted_a_withdrawal(), "{again}");
            // What waited has ended.
            std::fs::remove_file(file.as_ref().unwrap()).unwrap();
        }
        let send = (SEND_RESOURCE, "message");
        allow(home.dir(), &home.take(owner, "new", "app-1", send).unwrap());
        takes_back();
        assert!(!home.has_noted_a_withdrawal());
        assert_eq!(home.send("app-1").await["status"], "ok");
        let both = home.take_back("app-1", "new").grants;
        assert_eq!(both, [old.as_str(), "new"], "the old one is unfinished");
        assert!(home.has_noted_a_withdrawal());
    }

    /// Messages stand under the app's name and not under the copy that sent
    /// them. So an old right that is taken back again from one copy ends nothing
    /// while another copy, also of a newer version, has a new one.
    #[tokio::test]
    async fn a_right_taken_back_again_ends_nothing_of_another_copy() {
        let home = Fixture::new().await;
        home.protects_the_folder();
        let owner = home.owner.principal_id();
        let stager = stager(home.dir()).await;
        let newer = stage(&stager, home.dir(), "chat", false).await;
        assert_ne!(newer, home.cid);
        let mail = stage(&stager, home.dir(), "mail", true).await;
        let theirs = HomeLaunchTokenContext::for_test(
            "person:b",
            "session:b",
            None,
            "grant:b",
            crate::auth::PrincipalKind::Human,
        );
        let send = (SEND_RESOURCE, "message");
        let old = format!("app-1 {SEND_RESOURCE}");
        let folder = home.owner.root().localhost_root();
        let file = format!("{folder}/.AppData/ElastOS/Messages/app-withdrawn.json");
        let file = elastos_common::localhost::rooted_localhost_fs_path(home.dir(), &file).unwrap();
        // Whether what waits ends now.
        let ends = || {
            let noted = home.has_noted_a_withdrawal();
            if noted {
                std::fs::remove_file(&file).unwrap();
            }
            noted
        };
        let in_system = || {
            let taken = take_back(home.dir(), owner, false, "app-1", &old);
            assert_eq!(taken.grants, [old.as_str()]);
            ends()
        };
        let on_the_page = || {
            take_right_back(home.dir(), "app-1", SEND_RESOURCE, "message");
            ends()
        };
        home.allow("app-1", SEND_RESOURCE, "message");
        assert!(in_system());
        // Another person's copy is another app, whatever they allow it.
        record_launch(home.dir(), "app-0", &home.cid, &theirs);
        allow(
            home.dir(),
            &home.take("person:b", "theirs", "app-0", send).unwrap(),
        );
        assert!(in_system());
        // Neither does it count what this person allows an app with another name.
        record_launch(home.dir(), "mail", &mail, &home.owner);
        allow(home.dir(), &home.take(owner, "mail", "mail", send).unwrap());
        assert_eq!(home.send("mail").await["status"], "ok");
        assert!(in_system());
        assert!(on_the_page());
        home.allow("app-1", SEND_RESOURCE, "message");
        assert!(in_system());
        for app in [&home.cid, &newer] {
            record_launch(home.dir(), "app-2", app, &home.owner);
            allow(home.dir(), &home.take(owner, "new", "app-2", send).unwrap());
            assert!(!in_system(), "{app}");
            assert_eq!(home.send("app-2").await["status"], "ok");
            // The page with all rights of an app: once more, and a new one.
            assert!(!on_the_page(), "{app}");
            home.allow("app-1", SEND_RESOURCE, "message");
            assert!(on_the_page(), "{app}");
            assert!(!on_the_page(), "{app}");
            // The first time, and when nobody has a newer one, all of it ends.
            home.allow("app-1", SEND_RESOURCE, "message");
            take_back(home.dir(), owner, false, "app-1", &old);
            assert!(ends(), "{app}");
            with_home(home.dir(), |home| home.retire(|id, _| id == "app-2"));
            assert!(in_system(), "{app}");
        }
    }

    /// The person's word counts, also when Home cannot look just then.
    #[tokio::test]
    async fn what_waits_is_withdrawn_later_when_it_cannot_be_done_at_once() {
        let home = Fixture::new().await;
        home.protects_the_folder();
        home.allow("app-1", SEND_RESOURCE, "message");
        home.messages.away.store(1, Ordering::Release);
        assert!(!home.has_noted_a_withdrawal());
        home.take_back("app-1", &format!("app-1 {SEND_RESOURCE}"));
        assert!(home.has_noted_a_withdrawal());
        for _ in 0..1_000 {
            if home.asked() == 2 {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("Home asked {} times", home.asked());
    }

    /// A message that Home was taking over in that moment is withdrawn too.
    #[tokio::test]
    async fn a_message_that_comes_while_the_right_is_taken_back_is_withdrawn() {
        let home = Arc::new(Fixture::new().await);
        home.allow("app-1", SEND_RESOURCE, "message");
        let takes_back = {
            let (dir, person) = (
                home.dir().to_path_buf(),
                home.owner.principal_id().to_string(),
            );
            let here = tokio::runtime::Handle::current();
            move || {
                let _here = here.enter();
                let right = format!("app-1 {SEND_RESOURCE}");
                take_back(&dir, &person, true, "app-1", &right);
            }
        };
        *home.messages.meanwhile.lock().unwrap() = Some(Box::new(takes_back));
        home.send("app-1").await;
        for _ in 0..200 {
            if home.asked() > 3 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let calls = home.messages.calls.lock().unwrap();
        let said: Vec<_> = calls.iter().map(|call| call["body"].clone()).collect();
        assert_eq!(
            said[1..],
            [json!("withdraw"), json!("taken over"), json!("withdraw")]
        );
    }

    /// An app runs before its launch is answered, so its first call can come
    /// before Home knows who opened it. It waits for that, and no longer.
    #[tokio::test]
    async fn a_call_that_comes_early_waits_for_its_record() {
        let home = Fixture::new().await;
        let call = || {
            HomeCall::Service(ServiceCall {
                step: ServiceStep::Do,
                service: words::Service::Contacts,
                operation: "list".into(),
                params: json!({}),
                consent: None,
                sign_in: None,
            })
        };
        let opening = launching(home.dir());
        let child = home.child.clone();
        let asked = tokio::spawn(async move { child.ask("app-9", call()).await });
        let waits = || with_home(home.dir(), |home| home.recorded.receiver_count()).unwrap() > 0;
        while !waits() && !asked.is_finished() {
            tokio::task::yield_now().await;
        }
        assert!(!asked.is_finished());
        record_launch(home.dir(), "app-9", &home.cid, &home.owner);
        let answer = asked.await.unwrap().unwrap();
        assert_eq!(answer["message"], "the person did not allow this app that");
        // Nobody opens an app after this, so an unknown one is refused at once.
        drop(opening);
        let refused = home.child.ask("app-10", call()).await.unwrap();
        assert_eq!(refused["message"], "this app was not opened from Home");
    }

    /// A person's wallet belongs to Home's own Wallet alone, which gets nothing
    /// else by it. Everything else an app asks for is still a person's answer.
    #[tokio::test]
    async fn only_homes_own_wallet_has_its_right_from_the_start() {
        let home = Fixture::new().await;
        let wallet = "elastos://home/wallet";
        let has = |app: &App, resource: &str| {
            let rights = app.rights_from_the_start();
            rights.iter().any(|(own, _)| own == resource)
        };
        let own = App::Release("wallet".into());
        assert!(has(&own, wallet) && !has(&own, "elastos://home/library"));
        let installed = App::Bundle(home.cid.parse().unwrap());
        for other in [App::Release("purse".into()), installed] {
            assert!(!has(&other, wallet));
        }
        // A yes that is there all the same lets no other app in.
        home.allow("app-1", wallet, "read");
        let asked = home.child.ask("app-1", asks(Service::Wallet, "read"));
        assert_eq!(code(&asked.await.unwrap()), "denied");
    }

    /// A window that comes back shows the run it had: the same app, for the
    /// same person and sign-in, while Home knows the run.
    #[tokio::test]
    async fn a_run_goes_on_for_its_own_person_and_app() {
        let home = Fixture::new().await;
        let cid = Some(home.cid.as_str());
        let goes_on = |run: &str, app, context: &HomeLaunchTokenContext| {
            super::goes_on(home.dir(), run, app, context)
        };
        assert!(goes_on("app-1", ("chat", cid), &home.owner));
        assert!(!goes_on("app-2", ("chat", cid), &home.owner));
        for other in [("chat", None), ("chat", Some("bafy-other"))] {
            assert!(!goes_on("app-1", other, &home.owner), "{other:?}");
        }
        let person = |id: &str, session: &str| {
            HomeLaunchTokenContext::for_test(
                id,
                session,
                None,
                home.owner.grant_id(),
                crate::auth::PrincipalKind::Human,
            )
        };
        let (own, session) = (home.owner.principal_id(), home.owner.session_id());
        assert!(!goes_on(
            "app-1",
            ("chat", cid),
            &person("person:b", session)
        ));
        assert!(!goes_on(
            "app-1",
            ("chat", cid),
            &person(own, "another-sign-in")
        ));
        assert_eq!(open_apps(home.dir(), &home.owner), ["chat"]);
        assert!(open_apps(home.dir(), &person("person:b", session)).is_empty());

        // It hears a new start value only while its record stays: a person who
        // got a Profile since then opens the app anew.
        assert!(stays(home.dir(), "app-1", &home.owner));
        assert!(!stays(home.dir(), "app-2", &home.owner));
        let with_profile = home.owner.clone();
        let with_profile = with_profile.with_principal_did(Some("did:key:new".into()));
        assert!(goes_on("app-1", ("chat", cid), &with_profile));
        assert!(!stays(home.dir(), "app-1", &with_profile));
    }

    /// Each sign-in that opened the app has it open, and one that is over leaves
    /// its record. The app keeps what the person allowed it.
    #[tokio::test]
    async fn a_run_belongs_to_every_sign_in_that_opened_it() {
        let home = Fixture::new().await;
        home.allow("app-1", SEND_RESOURCE, "message");
        let cid = home.cid.as_str();
        let is_open = |context: &HomeLaunchTokenContext| {
            let goes_on = super::goes_on(home.dir(), "app-1", ("chat", Some(cid)), context);
            let named = open_apps(home.dir(), context) == ["chat"];
            assert!(goes_on == named && goes_on == stays(home.dir(), "app-1", context));
            goes_on
        };
        let ends = |context: &HomeLaunchTokenContext| {
            let now = crate::auth::now_ts();
            crate::auth::revoke_session_grant(home.dir(), context.session_id(), now).unwrap();
        };
        let sign_ins = || {
            let count = |home: &mut Home| home.launches["app-1"].sign_ins().count();
            with_home(home.dir(), count).unwrap()
        };
        let phone = home.signs_in_on_a_phone();
        let tablets = [1, 2, 3, 4, 5].map(|at| home.signs_in_as(&format!("tablet-{at}")));
        assert!(!is_open(&phone));
        record_launch(home.dir(), "app-1", cid, &phone);
        assert!(is_open(&home.owner) && is_open(&phone));
        ends(&home.owner);
        retire_ended(home.dir());
        assert!(!is_open(&home.owner) && is_open(&phone));
        // One sign-in after the other joins the app that runs on.
        let mut last = phone;
        for next in tablets {
            record_launch(home.dir(), "app-1", cid, &next);
            assert!(is_open(&next) && sign_ins() == 2, "{}", sign_ins());
            ends(&last);
            last = next;
        }
        // The same sign-in with a new name takes its own place.
        for name in ["did:key:one", "did:key:two"] {
            let named = last.clone().with_principal_did(Some(name.into()));
            record_launch(home.dir(), "app-1", cid, &named);
            assert!(stays(home.dir(), "app-1", &named) && sign_ins() <= 2);
        }
        assert_eq!(home.send("app-1").await["status"], "ok");
    }

    /// Another person sees no card for this app. A request that changes
    /// after it was shown is hidden, and an approval allows what was shown.
    #[tokio::test]
    async fn a_card_belongs_to_the_person_and_the_launch_it_was_shown_for() {
        let home = Fixture::new().await;
        let owner = home.owner.principal_id();
        let (send, next) = ((SEND_RESOURCE, "message"), (NEXT_EVENT_RESOURCE, "message"));
        let hidden = |shown| matches!(shown, Shown::Hidden);
        assert!(hidden(home.show("person:b", "r-1", "app-1", send)));
        assert!(!hidden(home.show(owner, "r-1", "app-1", next)));
        assert!(hidden(home.show(owner, "r-1", "app-1", send)));
        assert!(hidden(home.show("person:b", "r-1", "app-1", next)));
        // An answer is held to the same: only the owner, only as it was shown.
        // A refused one changes nothing, so asking twice does not help.
        for (person, what) in [("person:b", next), (owner, send), (owner, send)] {
            assert!(home.take(person, "r-1", "app-1", what).is_none());
        }
        let given = home.take(owner, "r-1", "app-1", next).unwrap();
        allow(home.dir(), &given);
        assert_eq!(code(&home.send("app-1").await), "denied");
        assert!(!hidden(home.show(owner, "r-2", "app-1", send)));
        assert_eq!(code(&home.send("app-1").await), "denied");
        assert_eq!(home.asked(), 0);
    }

    /// The child closes a request before Home hears that it was approved. A
    /// look at Inbox in between forgets the card, and the approval holds. When
    /// nobody knows whether it got there, it allows nothing and stays in view.
    #[tokio::test]
    async fn another_look_at_inbox_does_not_undo_an_approval() {
        let home = Fixture::new().await;
        let owner = home.owner.principal_id();
        home.show(owner, "r-1", "app-1", (SEND_RESOURCE, "message"));
        let given = home.take(owner, "r-1", "app-1", (SEND_RESOURCE, "message"));
        let given = given.unwrap();
        keep_cards(home.dir(), &[]);
        allow(home.dir(), &given);
        assert_eq!(home.send("app-1").await["status"], "ok");
        doubt(home.dir(), &given);
        assert_eq!(code(&home.send("app-1").await), "denied");
        let shown = |unfinished| Some(vec![("r-1".to_string(), unfinished)]);
        assert_eq!(home.rights(owner, false, "app-1"), shown(true));
        // The request is still open, and the person approves it again. It is
        // one right, in force, and it can be taken back at once.
        allow(home.dir(), &given);
        assert_eq!(home.rights(owner, false, "app-1"), shown(false));
        assert_eq!(home.send("app-1").await["status"], "ok");
        assert_eq!(home.take_back("app-1", "r-1").grants, ["r-1"]);
        assert_eq!(code(&home.send("app-1").await), "denied");
        assert_eq!(home.rights(owner, false, "app-1"), Some(vec![]));
    }

    /// The next call is refused, an open wait ends, and the app keeps what was
    /// not taken back. Another approval is a new one.
    #[tokio::test]
    async fn a_person_takes_one_right_back_from_a_running_app() {
        let home = Fixture::new().await;
        let owner = home.owner.principal_id();
        let send = (SEND_RESOURCE, "message");
        home.allow("app-1", SEND_RESOURCE, "message");
        home.allow("app-1", NEXT_EVENT_RESOURCE, "message");
        // The app asked twice to send. It is one right, by two grants.
        allow(
            home.dir(),
            &home.take(owner, "again", "app-1", send).unwrap(),
        );
        let first = format!("app-1 {SEND_RESOURCE}");
        let reads = format!("app-1 {NEXT_EVENT_RESOURCE}");
        let [sends, next] = [&first, &reads].map(|id| (id.clone(), false));
        let shown = home.rights(owner, false, "app-1").unwrap();
        assert_eq!(shown, [sends.clone(), next.clone()]);
        for (person, launch, right) in [
            ("person:b", "app-1", first.as_str()),
            (owner, "app-2", &first),
            (owner, "app-1", "no such right"),
        ] {
            for admin in [false, true] {
                let none = take_back(home.dir(), person, admin, launch, right);
                assert!(none.grants.is_empty(), "{person} {launch} {right}");
            }
        }
        assert_eq!(home.send("app-1").await["status"], "ok");

        let asks_again = Request {
            id: "new",
            launch: "app-1",
            resource: SEND_RESOURCE,
            action: "message",
        };
        assert!(!was_taken_back(home.dir(), &asks_again));
        let gone = take_back(home.dir(), owner, false, "app-1", &first);
        assert_eq!(gone.grants, [first.as_str(), "again"]);
        assert_eq!(gone.still, None);
        assert_eq!(code(&home.send("app-1").await), "denied");
        // The apps' Runtime did not confirm. System shows it, and the person
        // can try again. An approval in between is a right of its own.
        let unfinished = (first.clone(), true);
        let shown = home.rights(owner, false, "app-1").unwrap();
        assert_eq!(shown, [unfinished.clone(), next.clone()]);
        assert!(!was_taken_back(home.dir(), &asks_again), "not yet");
        allow(home.dir(), &home.take(owner, "new", "app-1", send).unwrap());
        let new = ("new".to_string(), false);
        let shown = home.rights(owner, false, "app-1").unwrap();
        assert_eq!(shown, [unfinished, next.clone(), new.clone()]);
        assert_eq!(home.send("app-1").await["status"], "ok");
        let more = home.take_back("app-1", &first);
        assert_eq!(more.grants, gone.grants);
        assert_eq!(more.still.unwrap(), format!("message {SEND_RESOURCE}"));
        let shown = home.rights(owner, false, "app-1").unwrap();
        assert_eq!(shown, [next.clone(), new]);
        assert!(home.take_back("app-1", &first).grants.is_empty());
        assert_eq!(home.take_back("app-1", "new").grants, ["new"]);
        assert!(was_taken_back(home.dir(), &asks_again));
        assert_eq!(code(&home.send("app-1").await), "denied");
        assert!(home.is_reader("app-1"), "the other right stays");

        let wait = wait_in(&home).await;
        assert_eq!(home.take_back("app-1", &reads).grants.len(), 1);
        let why = ended(wait).await.unwrap();
        assert_eq!(why, refused("denied", "this right was taken back"));
        assert!(!home.is_reader("app-1"));
        let again = home.child.ask("app-1", next_event()).await.unwrap();
        assert_eq!(code(&again), "denied");
        home.allow("app-1", SEND_RESOURCE, "message");
        assert!(!was_taken_back(home.dir(), &asks_again));
        assert_eq!(home.send("app-1").await["status"], "ok");
        assert_eq!(home.rights(owner, false, "app-1").unwrap(), [sends]);
    }

    /// Home reads files between its first look at a call and its place. A right
    /// that is taken back in between lets no message out and starts no wait,
    /// and a new approval can be used at once.
    #[tokio::test]
    async fn a_right_taken_back_while_home_reads_its_files_lets_no_call_in() {
        let home = Fixture::new().await;
        for (call, name) in [
            (message(&[]), SEND_RESOURCE),
            (next_event(), NEXT_EVENT_RESOURCE),
        ] {
            let enter = |sign_in| {
                let_in(
                    home.dir(),
                    7,
                    "app-1",
                    &call,
                    &AtomicBool::new(false),
                    sign_in,
                )
            };
            home.allow("app-1", name, "message");
            let looked = standing(home.dir(), "app-1", &call).unwrap();
            home.take_back("app-1", &format!("app-1 {name}"));
            let refusal = enter(looked.clone()).err().expect("the right is gone");
            assert_eq!(code(&refusal), "denied");
            home.allow("app-1", name, "message");
            assert!(enter(looked).is_ok(), "nothing keeps the place");
        }
    }

    /// Two copies of one app are open. A right that is taken back from one is
    /// gone from both, and a copy that is opened later, or after the apps'
    /// Runtime was started again, does not have it either.
    #[tokio::test]
    async fn a_right_that_is_taken_back_is_gone_from_every_copy() {
        let mut home = Fixture::new().await;
        let phone = home.signs_in_on_a_phone();
        record_launch(home.dir(), "app-2", &home.cid, &phone);
        record_launch(home.dir(), "app-2", &home.cid, &home.owner);
        for launch in ["app-1", "app-2"] {
            home.allow(launch, SEND_RESOURCE, "message");
            assert_eq!(home.send(launch).await["status"], "ok");
        }
        let id = |launch: &str| format!("{launch} {SEND_RESOURCE}");
        let taken = home.take_back("app-2", &id("app-2"));
        assert_eq!(taken.grants, [id("app-1"), id("app-2")]);
        // Opening it again from another window gives nothing back.
        record_launch(home.dir(), "app-1", &home.cid, &phone);
        record_launch(home.dir(), "app-3", &home.cid, &home.owner);
        for launch in ["app-1", "app-2", "app-3"] {
            assert_eq!(code(&home.send(launch).await), "denied", "{launch}");
        }
        home.child = Arc::new(child(home.dir(), 2));
        record_launch(home.dir(), "app-1", &home.cid, &home.owner);
        assert_eq!(code(&home.send("app-1").await), "denied");
        let owner = home.owner.principal_id();
        assert_eq!(home.rights(owner, false, "app-1"), Some(vec![]));
    }

    /// Whoever gave a right takes it back, and every administrator what belongs
    /// to the Home. Nobody else reads that the app has it. An app without a
    /// record of its opening is in System from its first approval to its end.
    #[tokio::test]
    async fn a_right_is_shown_to_who_may_take_it_back() {
        let home = Fixture::new().await;
        let owner = home.owner.principal_id();
        let photo = ("localhost://WebSpaces/Photos/a.png", "read");
        let file = ("localhost://Users/other-folder/a.md", "read");
        for (id, what) in [("photo", photo), ("file", file)] {
            for launch in ["app-1", "unknown"] {
                let id = format!("{launch} {id}");
                let given = home.take("person:b", &id, launch, what).unwrap();
                allow(home.dir(), &given);
            }
        }
        for launch in ["app-1", "unknown"] {
            let [photo, file] = ["photo", "file"].map(|id| (format!("{launch} {id}"), false));
            let opened = (launch == "app-1").then(Vec::new);
            assert_eq!(home.rights(owner, false, launch), opened, "{launch}");
            let admins = home.rights("person:c", true, launch).unwrap();
            assert_eq!(admins, std::slice::from_ref(&photo));
            let givers = home.rights("person:b", false, launch).unwrap();
            assert_eq!(givers, [photo.clone(), file.clone()]);
            let apps = rights_of(home.dir(), "person:b", false);
            let app = apps.iter().find(|app| app.launch == launch).unwrap();
            assert_eq!(app.opened_by_another, launch == "app-1");
            for (person, admin) in [(owner, true), ("person:c", true), (owner, false)] {
                let none = take_back(home.dir(), person, admin, launch, &file.0);
                assert!(none.grants.is_empty());
            }
            let taken = take_back(home.dir(), "person:c", true, launch, &photo.0);
            assert_eq!(taken.grants, [photo.0.as_str()]);
            confirm_gone(home.dir(), &taken.grants);
            let givers = home.rights("person:b", false, launch).unwrap();
            assert_eq!(givers, [file]);
        }
        let ended = FromApps::Ended {
            launch: "unknown".into(),
        };
        home.child.say(&ended).unwrap();
        // A call behind it on the same way is answered when it was read.
        home.send("app-1").await;
        assert_eq!(home.rights("person:b", true, "unknown"), None);
    }

    /// Another right that the app keeps can include the one that is gone. The
    /// person hears that, because the app goes on as before.
    #[tokio::test]
    async fn a_wider_right_that_stays_is_named() {
        let home = Fixture::new().await;
        for (resource, action) in [
            ("localhost://WebSpaces/Photos/a.png", "read"),
            ("localhost://WebSpaces/Photos/*", "write"),
            ("localhost://WebSpaces/*", "read"),
        ] {
            home.allow("app-1", resource, action);
        }
        let photo = "app-1 localhost://WebSpaces/Photos/a.png";
        let taken = home.take_back("app-1", photo);
        assert_eq!(taken.grants, [photo]);
        assert_eq!(taken.still.unwrap(), "read localhost://WebSpaces/*");
        let wide = home.take_back("app-1", "app-1 localhost://WebSpaces/*");
        assert_eq!(wide.still, None);
        assert!(wide.parts.is_empty(), "to write is another right");
    }

    /// The app keeps its rights to a part of what is gone. The person hears
    /// which, because the app goes on with those.
    #[tokio::test]
    async fn the_narrower_rights_that_stay_are_named() {
        let home = Fixture::new().await;
        record_launch(home.dir(), "app-2", &home.cid, &home.owner);
        let folder = "localhost://WebSpaces/Photos/*";
        let [a, b] = ["a", "b"].map(|name| format!("localhost://WebSpaces/Photos/{name}.png"));
        home.allow("app-1", SEND_RESOURCE, "message");
        for resource in [folder, &a, "localhost://WebSpaces/Notes/a.md"] {
            home.allow("app-1", resource, "read");
        }
        // The other copy of the app has one of them too.
        for resource in [&a, &b] {
            home.allow("app-2", resource, "read");
        }
        let taken = home.take_back("app-1", &format!("app-1 {folder}"));
        assert_eq!(taken.still, None);
        assert_eq!(taken.parts, [format!("read {a}"), format!("read {b}")]);
        let sends = async |attached: &str| home.child.ask("app-1", message(&[attached])).await;
        assert_eq!(sends(&a).await.unwrap()["status"], "ok");
        assert_eq!(code(&sends(&b).await.unwrap()), "denied");
        let last = home.take_back("app-1", &format!("app-1 {a}"));
        assert_eq!((last.still, last.parts), (None, vec![]));
        assert_eq!(code(&sends(&a).await.unwrap()), "denied");
    }

    /// Inbox calls a right taken back only when the app cannot do it now: not
    /// while another right of this very app includes it.
    #[tokio::test]
    async fn a_right_inside_another_one_is_not_called_taken_back() {
        let home = Fixture::new().await;
        record_launch(home.dir(), "app-2", &home.cid, &home.owner);
        let [photo, folder] = ["a.png", "*"].map(|it| format!("localhost://WebSpaces/Photos/{it}"));
        let id = |resource: &str| format!("app-1 {resource}");
        let asks_again = |launch: &str, resource: &str| {
            let request = Request {
                id: "new",
                launch,
                resource,
                action: "read",
            };
            was_taken_back(home.dir(), &request)
        };
        for launch in ["app-1", "app-2"] {
            home.allow(launch, &photo, "read");
        }
        home.allow("app-1", &folder, "read");
        home.allow("app-1", "localhost://WebSpaces/*", "write");
        let taken = home.take_back("app-1", &id(&photo));
        assert_eq!(taken.still.unwrap(), format!("read {folder}"));
        assert!(!asks_again("app-1", &photo), "the folder includes it");
        assert!(asks_again("app-2", &photo), "the other copy has no folder");
        home.take_back("app-1", &id(&folder));
        assert!(asks_again("app-1", &photo));
        // A right to a part does not let the app do the whole.
        home.allow("app-1", &photo, "read");
        assert!(!asks_again("app-1", &photo));
        assert!(asks_again("app-1", &folder));
    }

    /// One card never stands for sending and reading together.
    #[tokio::test]
    async fn a_pattern_over_messages_is_never_shown() {
        let home = Fixture::new().await;
        let owner = home.owner.principal_id();
        for what in [
            ("elastos://messaging/inbox/*", "message"),
            ("elastos://messaging/*", "message"),
            (SEND_RESOURCE, "admin"),
        ] {
            assert!(matches!(
                home.show(owner, "r-1", "app-1", what),
                Shown::Hidden
            ));
        }
        home.allow("app-1", "elastos://*", "message");
        assert_eq!(code(&home.send("app-1").await), "denied");
        // Nor does everything name a service of Home.
        serve_services(home.dir(), Arc::new(ForWhom));
        home.allow("app-1", "elastos://*", "read");
        let list = home.child.ask("app-1", asks(Service::Inbox, "list"));
        assert_eq!(code(&list.await.unwrap()), "denied");
    }

    /// The command set at the door, while it is on. The person sees one card
    /// for one service and one person, and the launch may do just that. A frame
    /// asks for the same right as a call, and both end with the launch.
    #[test]
    fn a_launch_reaches_only_whom_its_person_approved() {
        let name = "a_launch_reaches_only_whom_its_person_approved";
        if !commands::tests::alone(module_path!(), name) {
            return;
        }
        command_set::turn_on();
        let mut runtime = tokio::runtime::Builder::new_multi_thread();
        let runtime = runtime.enable_all().build().unwrap();
        runtime.block_on(async {
            let home = Fixture::new().await;
            let owner = home.owner.principal_id();
            let ann = "elastos://voicecall:did:key:z6MkAnn";
            let call = |resource: &str, asked: Value| {
                let reach = command_set::Reach::named(resource).unwrap();
                let call = json!({"reach": reach, "asked": asked});
                HomeCall::Commands(serde_json::from_value(call).unwrap())
            };
            let dial = json!({"command": {"dial": {
                "to": "did:key:z6MkAnn", "camera": false, "microphone": true,
            }}});
            let frame = json!({"media": {"next": {"session": "s"}}});
            let ask = async |launch: &str, resource: &str, asked: &Value| {
                let answer = home.child.ask(launch, call(resource, asked.clone()));
                code(&answer.await.unwrap()).to_string()
            };
            record_launch(home.dir(), "app-2", &home.cid, &home.owner);
            for asked in [&dial, &frame] {
                assert_eq!(ask("app-1", ann, asked).await, "denied");
            }
            // Whose number it is, any app of the person may ask before that. An
            // app that nobody opened may not, and nobody asks without an end.
            let number = async |launch: &str| {
                let call = json!({"service": "voicecall", "number": "1234-5678"});
                let call = HomeCall::Number(serde_json::from_value(call).unwrap());
                code(&home.child.ask(launch, call).await.unwrap()).to_string()
            };
            assert_eq!(number("app-1").await, "carrier-offline");
            assert_eq!(number("app-3").await, "denied");
            for _ in 1..SENDS_PER_MINUTE {
                number("app-1").await;
            }
            assert_eq!(number("app-1").await, "busy");
            let shown = |person: &str, id: &str, what| home.show(person, id, "app-1", what);
            for what in [
                ("elastos://voicecall:*", "message"),
                ("elastos://VOICECALL:self", "message"),
                (ann, "read"),
            ] {
                assert!(matches!(shown(owner, "r-1", what), Shown::Hidden));
            }
            let other = shown("person:b", "r-2", (ann, "message"));
            assert!(matches!(other, Shown::Hidden), "only who opened the app");
            home.allow("app-1", ann, "message");
            // Let in. This Home has nobody who could be reached.
            for asked in [&dial, &frame] {
                assert_eq!(ask("app-1", ann, asked).await, "carrier-offline");
                assert_eq!(ask("app-2", ann, asked).await, "denied");
                for other in [
                    "elastos://voicecall:did:key:z6MkBob",
                    "elastos://videocall:did:key:z6MkAnn",
                    "elastos://voicecall:self",
                ] {
                    assert_eq!(ask("app-1", other, asked).await, "denied", "{other}");
                }
            }
            let attach = json!({"command": {"send": {
                "to": "did:key:z6MkAnn", "subject": null, "body": "",
                "attachments": ["localhost://WebSpaces/Photos/a.png"],
            }}});
            assert_eq!(ask("app-1", ann, &attach).await, "denied");
            retire_all(home.dir());
            for asked in [&dial, &frame] {
                assert_eq!(ask("app-1", ann, asked).await, "denied", "locked");
            }
            assert_eq!(home.asked(), 0, "messages are another service");
        });
    }

    fn connection(call: Value) -> HomeCall {
        HomeCall::Connection(serde_json::from_value(call).unwrap())
    }

    fn next_question(service: &str) -> HomeCall {
        connection(json!({"next": {"service": service}}))
    }

    /// A child asking through the door of the same Home that receives peer calls.
    pub(crate) fn question_door(
        home: &crate::did_route_resolver::tests::contacts::Home,
        registry: Arc<ProviderRegistry>,
        launch: &'static str,
        service: &'static str,
    ) -> (
        HostedHome,
        impl Fn() -> tokio::task::JoinHandle<Option<Value>>,
    ) {
        let right = crate::principal_did::right_to_answer(service);
        let (hosted, child, _) = open_door(home, registry, launch, right);
        (hosted, move || {
            let child = child.clone();
            tokio::spawn(async move { child.ask(launch, next_question(service)).await })
        })
    }

    /// The same Home with one open app that has one right to `message`.
    fn open_door(
        home: &crate::did_route_resolver::tests::contacts::Home,
        registry: Arc<ProviderRegistry>,
        launch: &'static str,
        right: String,
    ) -> (HostedHome, Arc<Entrance>, HomeLaunchTokenContext) {
        use crate::collaboration_discovery_runtime::tests::store_home_session_grant_for_test;

        let dir = home.store.data_root();
        let grant =
            store_home_session_grant_for_test(dir, &home.identity, launch, crate::auth::now_ts());
        let owner = HomeLaunchTokenContext::for_test(
            home.store.principal_id(),
            grant.session_id,
            Some(home.identity.proof_binding_id.clone()),
            grant.grant_id,
            crate::auth::PrincipalKind::Human,
        );
        let hosted = host(dir, registry);
        let child = Arc::new(child(dir, 1));
        release_app(dir, "chat-room");
        record_release_launch(dir, launch, "chat-room", &owner);
        allow(dir, &yes("answer", launch, &right, owner.principal_id()));
        (hosted, child, owner)
    }

    fn yes(id: &str, launch: &str, resource: &str, giver: &str) -> Given {
        Given {
            id: id.into(),
            card: Card {
                launch: launch.into(),
                resource: resource.into(),
                action: "message".into(),
            },
            giver: giver.into(),
            words: Words::default(),
            leaving: false,
        }
    }

    /// The person lets an app do this that was opened in this Home.
    pub(crate) fn lets_here(dir: &Path, launch: &str, resource: &str) {
        allow(dir, &yes(resource, launch, resource, "person:a"));
    }

    /// The owner of this Home, by the principal ID.
    fn owner_of(dir: &Path) -> String {
        signed_in_owner(dir).principal_id().to_string()
    }

    /// This person opens an app of the release, by its name. It runs in the
    /// process of their Home.
    pub(crate) fn open_here(
        dir: &Path,
        person: &str,
        registry: Arc<ProviderRegistry>,
        (launch, app): (&str, &str),
    ) {
        let state = crate::auth::load_auth_state(dir).unwrap();
        let mut people = state.principals.into_iter();
        let known = people.find(|known| known.principal_id == person).unwrap();
        let proof = known.proof_binding_id;
        let now = crate::auth::now_ts();
        let grant = elastos_runtime::auth::AuthSessionGrantV1 {
            schema: elastos_runtime::auth::AuthSessionGrantV1::SCHEMA.into(),
            grant_id: format!("grant:{launch}"),
            session_id: format!("auth:{launch}"),
            principal_did: None,
            principal_id: person.into(),
            proof_binding_id: proof.clone(),
            issued_at: now,
            expires_at: now + 60 * 60,
            apps: vec!["home".into()],
        };
        let (session, id) = (grant.session_id.clone(), grant.grant_id.clone());
        crate::auth::store_session_grant(dir, grant).unwrap();
        let kind = crate::auth::PrincipalKind::Human;
        let owner = HomeLaunchTokenContext::for_test(person, session, Some(proof), id, kind);
        if !homes().contains_key(&home_key(dir)) {
            std::mem::forget(host(dir, registry));
        }
        release_app(dir, app);
        record_release_launch(dir, launch, app, &owner);
    }

    /// Ann's app at her door talks with Bob's.
    struct Call {
        _root: tempfile::TempDir,
        ann: crate::did_route_resolver::tests::contacts::Home,
        _bob: crate::did_route_resolver::tests::contacts::Home,
        _home: HostedHome,
        child: Arc<Entrance>,
        owner: HomeLaunchTokenContext,
        right: String,
        bobs: commands::tests::App,
        heard: u64,
    }

    const CALLS_ME: &str = "elastos://voicecall:self";

    impl Call {
        async fn new() -> Self {
            let (_root, ann, _bob) = commands::tests::two_that_can_talk().await;
            let right = format!("elastos://voicecall:{}", _bob.store.local_profile_did());
            let registry = Arc::new(ProviderRegistry::new());
            let (_home, child, owner) = open_door(&ann, registry, "app-1", right.clone());
            let bobs = commands::tests::App::open(&_bob, "b-1");
            Self {
                _root,
                ann,
                _bob,
                _home,
                child,
                owner,
                right,
                bobs,
                heard: 0,
            }
        }

        fn dir(&self) -> &Path {
            self.ann.store.data_root()
        }

        fn asks(&self, asked: Value) -> tokio::task::JoinHandle<Option<Value>> {
            let reach = command_set::Reach::named(&self.right).unwrap();
            let call = serde_json::from_value(json!({"reach": reach, "asked": asked})).unwrap();
            let child = self.child.clone();
            tokio::spawn(async move { child.ask("app-1", HomeCall::Commands(call)).await })
        }

        fn dials(&self) -> tokio::task::JoinHandle<Option<Value>> {
            let dial = commands::tests::dial(self._bob.store.local_profile_did());
            self.asks(json!({ "command": dial }))
        }

        /// Ann's app waits for a frame of this call.
        fn listens(&self, session: &str) -> tokio::task::JoinHandle<Option<Value>> {
            self.asks(json!({"media": {"next": {"session": session}}}))
        }

        async fn bob_says(&self, session: &str, position: u64) -> commands::tests::Heard {
            let token = self
                .bobs
                .grant(CALLS_ME, elastos_runtime::capability::Action::Message);
            let frame = commands::tests::sound(0xaa, position);
            let send = command_set::MediaCall::Send {
                session: session.into(),
                frame,
            };
            self.bobs.media_with(&token, CALLS_ME, &send).await
        }

        /// Ann calls, Bob takes it, and Ann hears him.
        async fn talks(&mut self) -> String {
            let said = self.dials().await.unwrap().unwrap();
            assert_eq!(said["status"], "ok", "{said}");
            let ring = self.bobs.hears(CALLS_ME, &mut self.heard).await;
            let command_set::Event::Ringing(ring) = ring else {
                panic!("{ring:?}");
            };
            let taken = commands::tests::answered(&ring.session);
            self.bobs.command(CALLS_ME, taken).await.unwrap();
            self.bob_says(&ring.session, 0).await.unwrap();
            let heard = self.listens(&ring.session).await.unwrap().unwrap();
            assert_eq!(heard["status"], "ok", "{heard}");
            ring.session
        }

        /// The sign-in of Ann's app ends at this time, by the files.
        fn sign_in_ends(&self, at: u64) {
            let state = crate::auth::load_auth_state(self.dir()).unwrap();
            let mut grants = state.sessions.into_iter().map(|stored| stored.grant);
            let id = self.owner.session_id();
            let mut grant = grants.find(|grant| grant.session_id == id).unwrap();
            grant.expires_at = at;
            crate::auth::store_session_grant(self.dir(), grant).unwrap();
        }

        async fn bob_hears_the_end(&mut self, session: &str) {
            let ended = self.bobs.hears(CALLS_ME, &mut self.heard).await;
            assert_eq!(ended, command_set::Event::Ended(session.into(), None));
        }

        /// The two ways of taking the right back: in System, and in the list of
        /// what everybody's apps may do.
        fn take_back(&self, in_system: bool) {
            if in_system {
                let person = self.owner.principal_id();
                let taken = take_back(self.dir(), person, false, "app-1", "answer");
                assert_eq!(taken.grants, ["answer"]);
            } else {
                take_right_back(self.dir(), "app-1", &self.right, "message");
            }
        }
    }

    /// The person takes back the right to call Bob while the two talk. The call
    /// ends for both, and what Bob said last does not come through.
    #[test]
    fn a_call_ends_with_the_right_to_it() {
        let name = "a_call_ends_with_the_right_to_it";
        if !commands::tests::alone(module_path!(), name) {
            return;
        }
        command_set::turn_on();
        commands::tests::in_a_runtime(async {
            for in_system in [true, false] {
                let mut call = Call::new().await;
                let session = call.talks().await;
                let waits = call.listens(&session);
                tokio::time::sleep(Duration::from_millis(200)).await;
                assert!(!waits.is_finished());
                call.take_back(in_system);
                let _ = call.bob_says(&session, 1).await;
                let heard = ended(waits).await.unwrap();
                assert_eq!(code(&heard), "denied", "{heard}");
                call.bob_hears_the_end(&session).await;
                let said = call.dials().await.unwrap().unwrap();
                assert_eq!(code(&said), "denied", "{said}");
            }
        });
    }

    /// The right is taken back while a call is on its way to the other person.
    /// It does not go on without anybody who could end it.
    #[test]
    fn a_call_that_is_on_its_way_ends_with_the_right_to_it() {
        let name = "a_call_that_is_on_its_way_ends_with_the_right_to_it";
        if !commands::tests::alone(module_path!(), name) {
            return;
        }
        command_set::turn_on();
        commands::tests::in_a_runtime(async {
            for in_system in [true, false] {
                let mut call = Call::new().await;
                let direct = call.ann.service.direct_message_service();
                let dials = {
                    let _held = commands::tests::hold_commands(&direct);
                    let dials = call.dials();
                    std::thread::sleep(Duration::from_millis(500));
                    call.take_back(in_system);
                    dials
                };
                let said = dials.await.unwrap().unwrap();
                let session = said["data"]["session"].as_str();
                let session = session.unwrap_or_else(|| panic!("{said}")).to_string();
                // Bob's Home hears of the end after the ring, so his answer fails
                // now or a moment later.
                tokio::time::sleep(Duration::from_secs(1)).await;
                let taken = commands::tests::answered(&session);
                let taken = call.bobs.command(CALLS_ME, taken).await;
                assert_eq!(taken, Err("rejected".into()));
                call.heard = 0;
            }
        });
    }

    /// Nobody tells the door that the time of a sign-in is over. The next frame
    /// finds it, in both directions, and the call ends.
    #[test]
    fn a_call_ends_with_the_time_of_the_sign_in() {
        let name = "a_call_ends_with_the_time_of_the_sign_in";
        if !commands::tests::alone(module_path!(), name) {
            return;
        }
        command_set::turn_on();
        commands::tests::in_a_runtime(async {
            for waits_for_it in [true, false] {
                let mut call = Call::new().await;
                let session = call.talks().await;
                let waits = waits_for_it.then(|| call.listens(&session));
                tokio::time::sleep(Duration::from_millis(200)).await;
                call.sign_in_ends(crate::auth::now_ts() - 1);
                // Until then the frames know when that is without the files.
                with_home(call.dir(), |home| {
                    let launch = home.launches.get_mut("app-1").unwrap();
                    assert!(launch.signed_in_until > crate::auth::now_ts());
                    launch.signed_in_until = crate::auth::now_ts() - 1;
                });
                call.bob_says(&session, 1).await.unwrap();
                let waits = waits.unwrap_or_else(|| call.listens(&session));
                let heard = ended(waits).await.unwrap();
                assert_eq!(code(&heard), "denied", "{heard}");
                call.bob_hears_the_end(&session).await;
            }
        });
    }

    /// The time runs out while the app waits for an event, and it asks nothing
    /// after that. The call ends for the other person all the same.
    #[test]
    fn a_call_ends_with_the_sign_in_while_its_app_waits_for_an_event() {
        let name = "a_call_ends_with_the_sign_in_while_its_app_waits_for_an_event";
        if !commands::tests::alone(module_path!(), name) {
            return;
        }
        command_set::turn_on();
        commands::tests::in_a_runtime(async {
            let mut call = Call::new().await;
            let session = call.talks().await;
            call.sign_in_ends(crate::auth::now_ts() + 5);
            let mut finished = 0;
            let said = loop {
                let next = json!({"command": {"next_event": {"finished": finished}}});
                let said = call.asks(next).await.unwrap().unwrap();
                match said["data"]["event"]["number"].as_u64() {
                    Some(number) => finished = number,
                    None => break said,
                }
            };
            assert_eq!(code(&said), "carrier-offline", "{said}");
            call.bob_hears_the_end(&session).await;
        });
    }

    /// The time runs out while a call is on its way. Nobody can end it later,
    /// so it ends with the launch.
    #[test]
    fn a_call_that_is_on_its_way_ends_with_the_sign_in() {
        let name = "a_call_that_is_on_its_way_ends_with_the_sign_in";
        if !commands::tests::alone(module_path!(), name) {
            return;
        }
        command_set::turn_on();
        commands::tests::in_a_runtime(async {
            let call = Call::new().await;
            call.sign_in_ends(crate::auth::now_ts() + 5);
            let direct = call.ann.service.direct_message_service();
            let dials = {
                let _held = commands::tests::hold_commands(&direct);
                let dials = call.dials();
                std::thread::sleep(Duration::from_secs(6));
                assert!(!dials.is_finished());
                dials
            };
            dials.await.unwrap().unwrap();
            let is_open = with_home(call.dir(), |home| home.launches.contains_key("app-1"));
            assert_eq!(is_open, Some(false));
        });
    }

    /// A right between two people's apps is for one service and one part of it.
    /// The question goes out as the person of the record.
    #[tokio::test]
    async fn an_app_asks_and_answers_only_for_the_service_that_its_person_named() {
        let home = Fixture::new().await;
        let owner = home.owner.principal_id();
        let ask = |service: &str| {
            connection(json!({"ask": {
                "to": "did:key:bob", "service": service, "operation": "move", "body": "ZTQ=",
            }}))
        };
        for what in [
            ("elastos://connections/*", "message"),
            ("elastos://connections/ask/*", "message"),
            ("elastos://connections/ask/Chess", "message"),
            ("elastos://connections/ask/chess", "admin"),
        ] {
            let shown = home.show(owner, "r-1", "app-1", what);
            assert!(matches!(shown, Shown::Hidden), "{what:?}");
        }
        let call = async |call| home.child.ask("app-1", call).await.unwrap();
        assert_eq!(code(&call(ask("chess")).await), "denied");
        home.allow("app-1", "elastos://connections/answer/chess", "message");
        assert_eq!(code(&call(ask("chess")).await), "denied");
        home.allow("app-1", "elastos://connections/ask/chess", "message");
        assert_eq!(code(&call(ask("go")).await), "denied");
        assert_eq!(code(&call(next_question("go")).await), "denied");
        assert_eq!(home.asked(), 0);
        *home.messages.event.lock().unwrap() = Some(json!({"done": "ZTU="}));
        assert_eq!(call(ask("chess")).await["data"]["done"], "ZTU=");
        let asked = home.messages.calls.lock().unwrap()[0].clone();
        assert_eq!(
            (&asked["op"], &asked["launch"]),
            (&"app_ask".into(), &"app-1".into())
        );
        assert_eq!(asked["principal_id"], owner);
    }

    /// An app that waits again has given up its last wait. A right that is taken
    /// back ends a wait at once, and only for its own service.
    #[tokio::test]
    async fn a_wait_for_a_question_ends_with_a_newer_one_and_with_its_right() {
        let home = Fixture::new().await;
        for service in ["chess", "go"] {
            let right = format!("elastos://connections/answer/{service}");
            home.allow("app-1", &right, "message");
        }
        let wait = |service: &'static str| {
            let child = home.child.clone();
            tokio::spawn(async move { child.ask("app-1", next_question(service)).await })
        };
        let waits = async |count: usize| {
            tokio::time::timeout(Duration::from_secs(5), async {
                while home.asked() < count {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            })
            .await
            .expect("each wait reaches the provider");
            assert_eq!(home.asked(), count);
        };
        let (first, go) = (wait("chess"), wait("go"));
        waits(2).await;
        let second = wait("chess");
        assert_eq!(code(&ended(first).await.unwrap()), "stopped");
        waits(3).await;
        assert!(!second.is_finished() && !go.is_finished());
        let right = "app-1 elastos://connections/answer/chess";
        assert_eq!(home.take_back("app-1", right).grants, [right]);
        let said = ended(second).await.unwrap();
        assert_eq!(code(&said), "denied");
        assert_eq!(said["message"], "this right was taken back");
        assert_eq!(home.asked(), 3);
        assert!(!go.is_finished(), "another service lost its wait");
        go.abort();
    }

    /// One app cannot crowd out the requests of another, and requests that
    /// are no longer open make room.
    #[tokio::test]
    async fn cards_are_bounded_for_each_launch() {
        let home = Fixture::new().await;
        record_launch(home.dir(), "app-2", &home.cid, &home.owner);
        let owner = home.owner.principal_id();
        let what = ("localhost://WebSpaces/Photos/a.png", "read");
        let shown =
            |id: &str, launch| matches!(home.show(owner, id, launch, what), Shown::Theirs(_));
        for index in 0..MAX_CARDS_PER_LAUNCH {
            assert!(shown(&format!("r-{index}"), "app-1"));
        }
        assert!(!shown("one more", "app-1"));
        assert!(shown("other", "app-2"));
        keep_cards(home.dir(), &["r-0"]);
        assert!(shown("one more", "app-1"));
    }

    /// Between the child's start of an app and Home's record of it, its
    /// request is shown to nobody, and an app that already ended gets no
    /// record.
    #[tokio::test]
    async fn an_app_is_unknown_to_everyone_until_home_recorded_it() {
        let home = Fixture::new().await;
        let owner = home.owner.principal_id();
        let send = (SEND_RESOURCE, "message");
        let before = home.show(owner, "r-1", "app-2", send);
        assert!(matches!(before, Shown::Unknown));
        let opening = launching(home.dir());
        let during = home.show(owner, "r-1", "app-2", send);
        assert!(matches!(during, Shown::Hidden));
        let launch = "app-2".to_string();
        home.child.say(&FromApps::Ended { launch }).unwrap();
        for _ in 0..200 {
            if with_home(home.dir(), |home| home.ended_early.len()) == Some(1) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        record_launch(home.dir(), "app-2", &home.cid, &home.owner);
        drop(opening);
        let after = home.show(owner, "r-1", "app-2", send);
        assert!(matches!(after, Shown::Unknown));
    }

    /// The person comes from the record, and what the app may open from what
    /// they allowed this launch. Without the owner's switch there is nothing.
    #[cfg(all(
        not(elastos_unsupported_os_check),
        any(target_arch = "x86_64", target_arch = "aarch64")
    ))]
    #[test]
    fn a_launch_opens_only_what_its_person_allowed_in_a_built_webspace() {
        use crate::built_webspaces::tests::{run, says_yes, Fixture as Club, ROOT};
        use elastos_webspace::May;
        run(async {
            let home = Fixture::new().await;
            let person = home.owner.principal_id();
            let club = Club::with_somebody(&says_yes(), person).await;
            club.give("ana", &["*"], &[May::Read, May::Add]);
            club.put("ana", "shelf/a.txt", "Ana's text").await.unwrap();
            let registry = with_home(home.dir(), |home| home.registry.clone()).unwrap();
            club.answer_in(&registry).await;
            let call = |op: &str, path: &str, body: Value| -> HomeCall {
                let path = format!("{ROOT}/{path}");
                serde_json::from_value(json!({"space": {"op": op, "path": path, "body": body}}))
                    .unwrap()
            };
            let read = |path: &str| call("read", path, json!({}));
            let ask = |call| ask_here(home.dir(), "app-1", call, || false);

            assert_eq!(code(&ask(read("shelf/a.txt")).await), "denied");
            home.allow("app-1", &format!("{ROOT}/shelf/*"), "read");
            // Allowed for the app, and its person has no key yet.
            let answer = ask(read("shelf/a.txt")).await;
            assert!(
                answer["message"].as_str().unwrap().contains("no key"),
                "{answer}"
            );
            club.give(person, &["shelf"], &[May::Read, May::Add]);
            let answer = ask(read("shelf/a.txt")).await;
            assert_eq!(answer["data"]["content"], json!(b"Ana's text"), "{answer}");
            for call in [
                read("talk/_all.txt"),
                read("shelf/../talk/_all.txt"),
                call("write", "shelf/b.txt", json!({"content": "x"})),
                call("delete", "shelf/a.txt", json!({})),
                call("end", "shelf/a.txt", json!({})),
            ] {
                assert_eq!(code(&ask(call).await), "denied");
            }
            home.allow("app-1", &format!("{ROOT}/shelf/*"), "write");
            let put = call("write", "shelf/b.txt", json!({"content": "x"}));
            assert_eq!(ask(put).await["status"], "ok");

            // This way the call goes through the real door, where it is off.
            let answer = home.child.ask("app-1", read("shelf/a.txt")).await.unwrap();
            assert_eq!(code(&answer), "not_built");
        });
    }

    /// An app can be faster than the answer to its launch. Its first call to a
    /// service waits for Home's record, and only while a launch goes on.
    #[tokio::test]
    async fn a_first_call_waits_until_home_recorded_its_launch() {
        let home = Fixture::new().await;
        wait_for_record(home.dir(), "app-2", || false).await;
        let opening = launching(home.dir());
        wait_for_record(home.dir(), "app-1", || false).await;
        let mut waits = Box::pin(wait_for_record(home.dir(), "app-2", || false));
        let mut fails = Box::pin(wait_for_record(home.dir(), "app-3", || false));
        tokio::select! {
            biased;
            () = &mut waits => panic!("the launch of app-2 is not recorded yet"),
            () = &mut fails => panic!("the launch of app-3 goes on"),
            () = std::future::ready(()) => {}
        }
        record_launch(home.dir(), "app-2", &home.cid, &home.owner);
        waits.await;
        drop(opening);
        fails.await;
    }

    /// The door opens no file. It passes a reference on only when this
    /// launch may read that object.
    #[tokio::test]
    async fn an_attachment_needs_this_launchs_own_read_right() {
        let home = Fixture::new().await;
        home.allow("app-1", SEND_RESOURCE, "message");
        home.allow("app-1", "localhost://WebSpaces/Photos/*", "read");
        home.allow("app-1", "localhost://WebSpaces/Notes/a.md", "write");
        let own = "localhost://WebSpaces/Photos/a.png";
        for (other, expected) in [
            ("localhost://WebSpaces/Notes/a.md", "denied"),
            ("localhost://WebSpaces/Photos/../Notes/a.md", "rejected"),
            ("localhost://Users/self/a", "rejected"),
        ] {
            let answer = home.child.ask("app-1", message(&[own, other])).await;
            assert_eq!(code(&answer.unwrap()), expected, "{other}");
        }
        assert_eq!(home.asked(), 0);
        let answer = home.child.ask("app-1", message(&[own])).await.unwrap();
        assert_eq!(answer["status"], "ok");
    }

    #[tokio::test]
    async fn each_launch_has_its_own_limits() {
        let home = Fixture::new().await;
        record_launch(home.dir(), "app-2", &home.cid, &home.owner);
        for launch in ["app-1", "app-2"] {
            home.allow(launch, SEND_RESOURCE, "message");
        }
        for _ in 0..SENDS_PER_MINUTE {
            assert_eq!(home.send("app-1").await["status"], "ok");
        }
        assert_eq!(code(&home.send("app-1").await), "busy");
        for _ in SENDS_PER_MINUTE..PERSONS_SENDS_PER_MINUTE {
            assert_eq!(home.send("app-2").await["status"], "ok");
        }
        record_launch(home.dir(), "app-3", &home.cid, &home.owner);
        home.allow("app-3", SEND_RESOURCE, "message");
        assert_eq!(code(&home.send("app-3").await), "busy");
    }

    /// A call over the size limit is not sent, and the door stays open.
    #[tokio::test]
    async fn a_call_has_a_size_limit() {
        let home = Fixture::new().await;
        home.allow("app-1", SEND_RESOURCE, "message");
        let body = "x".repeat(MAX_FRAME_BYTES);
        let large = json!({"message_id": "m-2", "to": "p", "body": body, "attachments": []});
        let large = HomeCall::Message(AppCall::Send(serde_json::from_value(large).unwrap()));
        assert!(home.child.ask("app-1", large).await.is_none());
        assert_eq!(home.send("app-1").await["status"], "ok");
    }

    /// Starts a wait and returns once Home really waits.
    async fn wait_in(home: &Fixture) -> tokio::task::JoinHandle<Option<Value>> {
        let before = home.asked();
        let child = home.child.clone();
        let wait = tokio::spawn(async move { child.ask("app-1", next_event()).await });
        while home.asked() == before {
            assert!(!wait.is_finished(), "the wait was refused");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        wait
    }

    /// A service whose work has no end while somebody waits for it.
    #[derive(Default)]
    struct Endless {
        begun: tokio::sync::Notify,
        stopped: tokio::sync::Notify,
    }

    impl Services for Endless {
        fn service<'a>(
            &'a self,
            _: (&'a HomeLaunchTokenContext, &'a App, &'a str),
            _: &'a ServiceCall,
            over: Over<'a>,
        ) -> BoxFuture<'a, Value> {
            Box::pin(async move {
                self.begun.notify_one();
                while !over() {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
                self.stopped.notify_one();
                json!({"status": "ok"})
            })
        }

        fn keep<'a>(
            &'a self,
            _: &'a HomeLaunchTokenContext,
            _: &'a str,
            _: &'a KeepPart,
        ) -> BoxFuture<'a, Value> {
            Box::pin(async { json!({}) })
        }

        fn step(&self, _: &HomeLaunchTokenContext, _: &str, _: &Value) -> Option<String> {
            None
        }

        fn picture<'a>(
            &'a self,
            _: &'a HomeLaunchTokenContext,
            _: &'a str,
        ) -> BoxFuture<'a, elastos_compute::providers::screen::Answered<Vec<u8>>> {
            Box::pin(async { Ok(Vec::new()) })
        }
    }

    /// A person who stops a long work stops it in Home, too.
    #[tokio::test]
    async fn a_stopped_call_to_a_service_is_told_to_stop() {
        let home = Fixture::new().await;
        let work = Arc::new(Endless::default());
        serve_services(home.dir(), work.clone());
        let library = words::Service::Library;
        home.allow("app-1", &library.resource(), "write");
        let trash = ServiceCall {
            step: ServiceStep::Do,
            service: library,
            operation: "trash".into(),
            params: json!({}),
            consent: None,
            sign_in: None,
        };
        let child = home.child.clone();
        let call = HomeCall::Service(trash);
        let asked = tokio::spawn(async move { child.ask("app-1", call).await });
        let soon = Duration::from_secs(5);
        let begun = tokio::time::timeout(soon, work.begun.notified());
        begun.await.expect("Home has the call");
        assert!(!asked.is_finished());
        asked.abort();
        let stopped = tokio::time::timeout(soon, work.stopped.notified());
        stopped.await.expect("Home stops with it");
    }

    /// The person takes back the right to read messages, in System or in the list
    /// of all rights. The wait for a message ends, and other work goes on.
    #[tokio::test]
    async fn the_right_to_read_messages_ends_the_wait_for_one_and_no_other_call() {
        for in_system in [true, false] {
            let home = Fixture::new().await;
            let work = Arc::new(Endless::default());
            serve_services(home.dir(), work.clone());
            let library = words::Service::Library;
            home.allow("app-1", &library.resource(), "write");
            home.allow("app-1", NEXT_EVENT_RESOURCE, "message");
            let call = HomeCall::Service(ServiceCall {
                step: ServiceStep::Do,
                service: library,
                operation: "trash".into(),
                params: json!({}),
                consent: None,
                sign_in: None,
            });
            let child = home.child.clone();
            let asked = tokio::spawn(async move { child.ask("app-1", call).await });
            work.begun.notified().await;
            let wait = wait_in(&home).await;
            if in_system {
                let right = format!("app-1 {NEXT_EVENT_RESOURCE}");
                assert_eq!(home.take_back("app-1", &right).grants, [right]);
            } else {
                take_right_back(home.dir(), "app-1", NEXT_EVENT_RESOURCE, "message");
            }
            let told = ended(wait).await.unwrap();
            assert_eq!(code(&told), "denied", "{in_system}: {told}");
            tokio::time::sleep(Duration::from_millis(600)).await;
            assert!(!asked.is_finished(), "{in_system}");
            asked.abort();
        }
    }

    async fn ended(wait: tokio::task::JoinHandle<Option<Value>>) -> Option<Value> {
        tokio::time::timeout(Duration::from_secs(5), wait)
            .await
            .expect("the wait ends at once")
            .unwrap()
    }

    /// Only one wait at a time. A cancelled one gives its place back.
    #[tokio::test]
    async fn a_cancelled_wait_makes_room_for_the_next() {
        let home = Fixture::new().await;
        home.allow("app-1", NEXT_EVENT_RESOURCE, "message");
        let wait = wait_in(&home).await;
        // Another call of the same app does not give the place away.
        home.allow("app-1", SEND_RESOURCE, "message");
        assert_eq!(home.send("app-1").await["status"], "ok");
        let second = home.child.ask("app-1", next_event()).await.unwrap();
        assert_eq!(code(&second), "busy");
        wait.abort();
        let _ = wait.await;
        wait_in(&home).await.abort();
    }

    /// The same for an app that runs beside its Home and stops while it waits.
    #[tokio::test]
    async fn a_wait_beside_home_that_stops_makes_room_for_the_next() {
        let home = Fixture::new().await;
        home.allow("app-1", NEXT_EVENT_RESOURCE, "message");
        let waits = || home.asked() > 0;
        let told = ask_here(home.dir(), "app-1", next_event(), waits).await;
        assert_eq!(code(&told), "stopped", "{told}");
        wait_in(&home).await.abort();
    }

    /// The app may ask again as soon as it has an event, and it says which one
    /// it had. Home takes the last one back only when the launch ends.
    #[tokio::test]
    async fn an_event_stays_with_its_launch_until_that_ends() {
        let home = Fixture::new().await;
        home.allow("app-1", NEXT_EVENT_RESOURCE, "message");
        for loan in 0..50 {
            home.arrives();
            let call = json!({"message": {"next_event": {"finished": loan}}});
            let call = serde_json::from_value(call).unwrap();
            let event = home.child.ask("app-1", call).await.unwrap();
            assert_eq!(event["data"]["message_id"], "m-7");
            let asked = home.messages.calls.lock().unwrap().pop().unwrap();
            assert_eq!(asked["body"]["finished"], loan);
            assert_eq!(asked["app"], home.cid);
            assert_eq!(asked["launch"], "app-1");
        }
        assert!(home.is_reader("app-1"));
        // Calls fill the way to Home and nothing is read. The end still gets
        // there, and then nobody is shown what the launch asked for.
        for _ in 0..2 * MAX_OPEN_CALLS {
            let cancel = FromApps::Cancel { id: u64::MAX };
            home.child.say(&cancel);
        }
        home.child.say_surely(&FromApps::Ended {
            launch: "app-1".to_string(),
        });
        for _ in 0..1000 {
            if !home.is_reader("app-1") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert!(!home.is_reader("app-1"));
        let shown = home.show(
            "person:b",
            "r-9",
            "app-1",
            ("localhost://Users/self/a", "read"),
        );
        assert!(matches!(shown, Shown::Hidden));
    }

    /// The way to Home is full. What must arrive waits in its order, a run waits
    /// there once however much its person does, and no call goes before that.
    #[tokio::test]
    async fn news_that_waits_for_room_keeps_its_order() {
        let (ours, theirs) = StdStream::pair().unwrap();
        let child = Entrance::new(ours).unwrap();
        let cancel = |id| FromApps::Cancel { id };
        let used = |launch: &str, session: &str| FromApps::Used {
            launch: launch.into(),
            session: session.into(),
        };
        while child.say(&cancel(0)).is_some() {}
        for _ in 0..1000 {
            child.say_surely(&used("app-1", "desk"));
            child.say_surely(&used("app-2", "desk"));
        }
        child.say_surely(&cancel(7));
        child.say_surely(&used("app-1", "phone"));
        child.say_surely(&cancel(8));
        assert_eq!(lock_late(&child.late).len(), 4);
        theirs.set_nonblocking(true).unwrap();
        let (mut from, _to) = UnixStream::from_std(theirs).unwrap().into_split();
        let mut came = Vec::new();
        while came.last() != Some(&json!({ "cancel": { "id": 9 } })) {
            let next = tokio::time::timeout(Duration::from_secs(5), read_frame::<Value>(&mut from));
            let next = next.await.expect("the next frame").unwrap();
            if next != json!({ "cancel": { "id": 0 } }) {
                came.push(next);
            }
            // A call that finds the way free again comes last.
            if came.len() < 5 && !lock_late(&child.late).is_empty() {
                assert!(child.say(&cancel(9)).is_none(), "nothing goes before them");
            } else if came.len() == 4 {
                child.say(&cancel(9)).unwrap();
            }
        }
        let expected = [
            used("app-2", "desk"),
            cancel(7),
            used("app-1", "phone"),
            cancel(8),
            cancel(9),
        ];
        assert_eq!(came, expected.map(|it| serde_json::to_value(it).unwrap()));
        // Also when there is room again before what waits has gone on.
        lock_late(&child.late).push_back((None, frame(&cancel(1)).unwrap()));
        assert!(child.say(&cancel(9)).is_none(), "nothing goes before it");
        lock_late(&child.late).clear();
        assert!(child.say(&cancel(9)).is_some());
        // Home is gone, and nothing waits for it any more.
        drop((from, _to));
        for _ in 0..1000 {
            child.say_surely(&cancel(1));
            if child.frames.is_closed() && lock_late(&child.late).is_empty() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("news waits for a Home that is gone");
    }

    /// One app that waits is enough for Home to see that the session of
    /// another one, which never asks again, has ended.
    #[tokio::test]
    async fn an_ended_session_holds_no_event() {
        let home = Fixture::new().await;
        home.allow("app-1", NEXT_EVENT_RESOURCE, "message");
        let now = crate::auth::now_ts();
        crate::auth::revoke_session_grant(home.dir(), home.owner.session_id(), now).unwrap();
        assert!(home.is_reader("app-1"));
        let _ = home.child.ask("app-2", next_event()).await.unwrap();
        assert!(!home.is_reader("app-1"));
    }

    /// Two sign-ins of one person opened Home's own app. Home works for it
    /// under one that has not ended.
    #[tokio::test]
    async fn a_call_is_answered_under_a_sign_in_that_still_stands() {
        let home = Fixture::new().await;
        let phone = home.signs_in_on_a_phone();
        for window in [&home.owner, &phone] {
            record_release_launch(home.dir(), "sharing-1", "services", window);
        }
        let asks = || {
            let call = sharing("list", json!({}));
            admit(home.dir(), 1, "sharing-1", &call, &AtomicBool::new(false))
        };
        for (ends, left) in [(&home.owner, Some(&phone)), (&phone, None)] {
            let now = crate::auth::now_ts();
            crate::auth::revoke_session_grant(home.dir(), ends.session_id(), now).unwrap();
            let under = asks().ok().map(|admitted| admitted.context);
            assert!(under.as_ref() == left, "{}", ends.session_id());
        }
    }

    /// The person opens something on the phone in an app that runs at the desk.
    /// The app can hear of it before Home has the answer to the start, so it works
    /// on the phone already then. A start that fails changes nothing.
    #[tokio::test]
    async fn an_app_works_where_something_is_opened_before_it_hears_of_it() {
        let home = Fixture::new().await;
        let (desk, phone) = (home.owner.clone(), home.signs_in_on_a_phone());
        let (app, runs) = ("system", ["settings-1", "settings-2"]);
        for run in runs {
            record_release_launch(home.dir(), run, app, &desk);
            let person = desk.principal_id();
            used_in(home.dir(), person, desk.session_id(), (app, run));
        }
        let works_in = |run: &str| {
            let call = HomeCall::Service(ServiceCall {
                step: ServiceStep::Do,
                service: Service::Settings,
                operation: "read".into(),
                params: json!({}),
                consent: None,
                sign_in: None,
            });
            let (context, _) = standing(home.dir(), run, &call).ok().unwrap();
            context.session_id().to_owned()
        };
        let both = || runs.map(works_in);
        let at = |it: &HomeLaunchTokenContext| it.session_id().to_owned();
        let other = HomeLaunchTokenContext::for_test(
            "person:local:other",
            "auth:other",
            None,
            "grant:other",
            crate::auth::PrincipalKind::Human,
        );
        for (app, person) in [("inbox", &phone), (app, &other)] {
            let _start = opens(home.dir(), app, person);
            opens_in(runs[0], person.session_id());
            assert_eq!(both(), [at(&desk), at(&desk)], "{app}");
        }
        opens_in(runs[0], phone.session_id());
        assert_eq!(both(), [at(&desk), at(&desk)], "nobody opens anything");
        let start = opens(home.dir(), app, &phone);
        assert_eq!(both(), [at(&desk), at(&desk)], "no run is meant yet");
        opens_in(runs[0], phone.session_id());
        assert_eq!(both(), [at(&phone), at(&desk)]);
        // Another start of the same person, in the other run, which fails.
        let second = opens(home.dir(), app, &phone);
        opens_in(runs[1], phone.session_id());
        assert_eq!(both(), [at(&phone), at(&phone)]);
        drop(second);
        assert_eq!(both(), [at(&phone), at(&desk)]);
        // The app Runtime tells where the person does something, and Home takes
        // only a sign-in that opened that run.
        for (session, stays) in [(at(&phone), at(&desk)), ("auth:other".into(), at(&desk))] {
            let launch = runs[1].to_string();
            home.child.say(&FromApps::Used { launch, session }).unwrap();
            tokio::time::sleep(Duration::from_millis(50)).await;
            assert_eq!(works_in(runs[1]), stays);
        }
        // It was the first run. The other one stays where it was, and only the
        // desk's sign-in keeps that open.
        record_release_launch(home.dir(), runs[0], app, &phone);
        let person = phone.principal_id();
        used_in(home.dir(), person, phone.session_id(), (app, runs[0]));
        drop(start);
        assert_eq!(both(), [at(&phone), at(&desk)]);
        let now = crate::auth::now_ts();
        crate::auth::revoke_session_grant(home.dir(), desk.session_id(), now).unwrap();
        retire_ended(home.dir());
        assert_eq!(works_in(runs[0]), at(&phone));
        let gone = with_home(home.dir(), |home| !home.launches.contains_key(runs[1]));
        assert_eq!(gone, Some(true));
    }

    /// A person has one app open in two sign-ins. It works and asks in the one in
    /// which they did something last. The yes counts for the sign-in that was asked,
    /// whatever they do in the other one meanwhile, and for no other one when
    /// that has ended. A window of both comes back to the app.
    #[tokio::test]
    async fn a_question_and_its_yes_are_of_the_sign_in_that_was_asked() {
        let home = Fixture::new().await;
        let (desk, phone) = (home.owner.clone(), home.signs_in_on_a_phone());
        let run = ("system", "settings-asked");
        for window in [&desk, &phone] {
            record_release_launch(home.dir(), run.1, run.0, window);
        }
        let under = |service, step, sign_in: Option<&HomeLaunchTokenContext>| {
            let call = HomeCall::Service(ServiceCall {
                step,
                service,
                operation: "guests".into(),
                params: json!({}),
                consent: None,
                sign_in: sign_in.map(|it| it.session_id().to_owned()),
            });
            standing(home.dir(), run.1, &call).map(|(context, _)| context)
        };
        let settings = |step, sign_in| under(Service::Settings, step, sign_in);
        let person = desk.principal_id();
        let screens = RuntimeScreens::new(std::sync::Weak::new(), home.dir().to_owned());
        let who = Who {
            person: Some(person.to_owned()),
            run: run.1.into(),
            sign_in: None,
        };
        for (window, other) in [(&desk, &phone), (&phone, &desk), (&desk, &phone)] {
            // The app took a press in this window. Where the app runs beside Home,
            // that goes over the line on which its calls come after it. A sign-in
            // that did not open the app changes nothing.
            used_in(home.dir(), person, window.session_id(), run);
            assert!(settings(ServiceStep::Question, None).as_ref() == Ok(window));
            screens.used_in(&who, other.session_id());
            assert!(settings(ServiceStep::Question, None).as_ref() == Ok(other));
            for session in [window.session_id(), "auth:elsewhere"] {
                let (launch, session) = (run.1.to_owned(), session.to_owned());
                home.child.say(&FromApps::Used { launch, session }).unwrap();
            }
            let _ = home.child.ask("nobody", next_event()).await.unwrap();
            assert!(settings(ServiceStep::Question, None).as_ref() == Ok(window));
            used_in(home.dir(), person, other.session_id(), run);
            used_in(home.dir(), person, window.session_id(), run);
            // Another app's run, a sign-in without the app, another person.
            used_in(home.dir(), person, other.session_id(), ("inbox", run.1));
            used_in(home.dir(), person, "auth:elsewhere", run);
            used_in(home.dir(), "person:other", other.session_id(), run);
            for step in [ServiceStep::Question, ServiceStep::Do] {
                assert!(settings(step, None).as_ref() == Ok(window));
            }
            for asked in [window, other] {
                for step in [ServiceStep::Question, ServiceStep::Do] {
                    assert!(settings(step, Some(asked)).as_ref() == Ok(asked));
                }
            }
            assert!(open_apps(home.dir(), window).contains(&"system".to_owned()));
            assert!(goes_on(home.dir(), run.1, ("system", None), window));
        }
        let now = crate::auth::now_ts();
        crate::auth::revoke_session_grant(home.dir(), desk.session_id(), now).unwrap();
        assert!(settings(ServiceStep::Question, None).as_ref() == Ok(&phone));
        assert!(settings(ServiceStep::Do, None).as_ref() == Ok(&phone));
        let refused = settings(ServiceStep::Do, Some(&desk)).err().unwrap();
        assert_eq!(code(&refused), "denied", "{refused}");
        // What the wallet did after their yes is not known, and is no "no".
        let call = |step| ServiceCall {
            step,
            service: Service::Wallet,
            operation: "send".into(),
            params: json!({}),
            consent: None,
            sign_in: None,
        };
        assert_eq!(code(&sign_in_ended(&call(ServiceStep::Do))), "timeout");
        assert_eq!(code(&sign_in_ended(&call(ServiceStep::Question))), "denied");
    }

    /// Two windows of one person opened the running app. It keeps what they
    /// allowed until the last of the two sign-ins ends. Anyone else who gets
    /// its id starts with nothing.
    #[tokio::test]
    async fn an_app_opened_in_another_window_keeps_what_its_person_allowed() {
        let home = Fixture::new().await;
        let (laptop, phone) = (home.owner.session_id(), home.signs_in_on_a_phone());
        home.allow("app-1", SEND_RESOURCE, "message");
        home.allow("app-1", NEXT_EVENT_RESOURCE, "message");
        let wait = wait_in(&home).await;
        for window in [&phone, &home.owner, &phone] {
            record_launch(home.dir(), "app-1", &home.cid, window);
        }
        assert_eq!(home.send("app-1").await["status"], "ok");
        home.arrives();
        assert_eq!(ended(wait).await.unwrap()["status"], "ok");
        for (session, stays) in [(laptop, true), ("auth:phone", false)] {
            let now = crate::auth::now_ts();
            crate::auth::revoke_session_grant(home.dir(), session, now).unwrap();
            retire_ended(home.dir());
            assert_eq!(home.is_reader("app-1"), stays, "{session}");
            assert_eq!(home.send("app-1").await["status"] == "ok", stays);
        }

        let home = Fixture::new().await;
        home.allow("app-1", NEXT_EVENT_RESOURCE, "message");
        let other = HomeLaunchTokenContext::for_test(
            "person:local:other",
            "auth:other",
            None,
            "grant:other",
            crate::auth::PrincipalKind::Human,
        );
        record_launch(home.dir(), "app-1", &home.cid, &other);
        assert!(!home.is_reader("app-1"));
    }

    /// The process that runs apps is gone, and with it every launch.
    #[tokio::test]
    async fn a_child_that_is_gone_holds_no_event() {
        let home = Fixture::new().await;
        let stream = childs_stream(home.dir(), 2);
        assert!(!home.is_reader("app-1"));
        record_launch(home.dir(), "app-1", &home.cid, &home.owner);
        home.allow("app-1", NEXT_EVENT_RESOURCE, "message");
        assert!(home.is_reader("app-1"));
        drop(stream);
        for _ in 0..1000 {
            if !home.is_reader("app-1") {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("the launch is still open");
    }

    /// Home took the call and is then gone or silent: the message may have
    /// arrived, and the app gets its ID. A call that Home never got is none.
    #[tokio::test]
    async fn a_door_that_breaks_during_a_send_names_the_message() {
        let home = Fixture::new().await;
        let (ours, theirs) = StdStream::pair().unwrap();
        let child = Arc::new(Entrance::new(ours).unwrap());
        theirs.set_nonblocking(true).unwrap();
        let (mut taken, kept) = UnixStream::from_std(theirs).unwrap().into_split();
        let asking = child.clone();
        let send = tokio::spawn(async move { asking.ask("app-1", message(&[])).await });
        let _: FromApps = read_frame(&mut taken).await.unwrap();
        drop((taken, kept));
        let answer = ended(send).await.unwrap();
        assert_eq!(answer, app_inbox::may_have_arrived("m-1"));
        assert!(child.ask("app-1", message(&[])).await.is_none());
        assert_eq!(home.asked(), 0);
    }

    /// Apps together have a limit, and reaching it does not shut the door.
    #[tokio::test]
    async fn too_many_calls_at_once_are_refused() {
        let home = Fixture::new().await;
        for id in 0..MAX_CALLS_OF_APPS as u64 {
            let (answer, _) = oneshot::channel();
            let id = u64::MAX - id;
            lock(&home.child.calls).as_mut().unwrap().insert(id, answer);
        }
        assert_eq!(code(&home.send("app-1").await), "busy");
        lock(&home.child.calls).as_mut().unwrap().clear();
        assert_eq!(code(&home.send("app-1").await), "denied");
    }

    /// A session that ended without a word to the door: the event that then
    /// arrives does not reach the app and stays for the next one.
    #[tokio::test]
    async fn an_event_after_the_session_ended_does_not_reach_the_app() {
        let home = Fixture::new().await;
        home.allow("app-1", NEXT_EVENT_RESOURCE, "message");
        let wait = wait_in(&home).await;
        let now = crate::auth::now_ts();
        crate::auth::revoke_session_grant(home.dir(), home.owner.session_id(), now).unwrap();
        home.arrives();
        assert_eq!(code(&ended(wait).await.unwrap()), "stopped");
        assert!(!home.is_reader("app-1"));
    }

    /// Sign-out, a Home lock and the end of the app each end a wait and the
    /// right to send. Opening the app again starts with nothing allowed.
    #[tokio::test]
    async fn every_way_to_end_a_launch_shuts_the_door() {
        let home = Fixture::new().await;
        let allow = || {
            record_launch(home.dir(), "app-1", &home.cid, &home.owner);
            home.allow("app-1", SEND_RESOURCE, "message");
            home.allow("app-1", NEXT_EVENT_RESOURCE, "message");
        };
        let ends: [(&str, &dyn Fn()); 4] = [
            ("app ended", &|| {
                let launch = "app-1".to_string();
                home.child.say(&FromApps::Ended { launch }).unwrap();
            }),
            ("Home locked", &|| retire_all(home.dir())),
            ("publisher refused", &|| {
                approve(home.dir(), false);
                retire_ended(home.dir());
            }),
            ("signed out", &|| {
                let now = crate::auth::now_ts();
                crate::auth::revoke_session_grant(home.dir(), home.owner.session_id(), now)
                    .unwrap();
                retire_ended(home.dir());
            }),
        ];
        for (what, end) in ends {
            allow();
            let wait = wait_in(&home).await;
            end();
            assert_eq!(code(&ended(wait).await.unwrap()), "stopped", "{what}");
            assert_eq!(code(&home.send("app-1").await), "denied", "{what}");
            approve(home.dir(), true);
            record_launch(home.dir(), "app-1", &home.cid, &home.owner);
            assert_eq!(code(&home.send("app-1").await), "denied", "{what}");
        }
    }

    /// A publisher the person no longer approves, and a withdrawn bundle.
    #[tokio::test]
    async fn an_app_that_home_no_longer_accepts_has_no_door() {
        let home = Fixture::new().await;
        home.allow("app-1", SEND_RESOURCE, "message");
        assert_eq!(home.send("app-1").await["status"], "ok");
        approve(home.dir(), false);
        assert_eq!(code(&home.send("app-1").await), "denied");
        approve(home.dir(), true);
        assert_eq!(code(&home.send("app-1").await), "denied");

        record_launch(home.dir(), "app-1", &home.cid, &home.owner);
        home.allow("app-1", SEND_RESOURCE, "message");
        assert_eq!(home.send("app-1").await["status"], "ok");
        let publisher = crate::bundle_admission::tests::key(139);
        let notice = crate::bundle_start_tests::withdrawal(&publisher, &home.cid);
        crate::bundle_revocation::record_revocations(home.dir(), &[notice]).unwrap();
        assert_eq!(code(&home.send("app-1").await), "denied");
        assert_eq!(home.asked(), 2);
    }

    fn people(params: Value) -> HomeCall {
        HomeCall::People(PeopleCall::read("summary", params).unwrap())
    }

    /// Contacts are for the app that Home opened as its own People app, and for
    /// the person who opened it. No approval gives them to another app.
    #[tokio::test]
    async fn only_homes_own_people_app_may_ask_about_people() {
        let home = Fixture::new().await;
        answer_people(&test_state(home.dir()));
        record_release_launch(home.dir(), "own-1", "people", &home.owner);
        record_release_launch(home.dir(), "own-2", "documents", &home.owner);
        let ask = |launch: &'static str| home.child.ask(launch, people(json!({})));
        let answer = ask("own-1").await.unwrap();
        assert_eq!(answer["status"], "ok", "{answer}");
        assert!(answer["data"]["contacts"]["rows"].is_array(), "{answer}");
        assert_eq!(answer["data"]["in_community"], false, "{answer}");
        for resource in ["localhost://people/app/*", "elastos://*"] {
            for action in ["read", "write"] {
                home.allow("app-1", resource, action);
            }
        }
        for launch in ["app-1", "own-2", "never-opened", ""] {
            assert_eq!(code(&ask(launch).await.unwrap()), "denied", "{launch}");
        }
        // Its record gives no right to messages.
        assert_eq!(code(&home.send("own-1").await), "denied");
        assert_eq!(home.asked(), 0);
        let now = crate::auth::now_ts();
        crate::auth::revoke_session_grant(home.dir(), home.owner.session_id(), now).unwrap();
        assert_eq!(code(&ask("own-1").await.unwrap()), "denied", "signed out");
        record_release_launch(home.dir(), "own-3", "people", &home.owner);
        retire_all(home.dir());
        assert_eq!(code(&ask("own-3").await.unwrap()), "denied", "locked");
    }

    /// Somebody who only visits this Home may look at People. Home gives their
    /// app no right to change it.
    #[cfg(not(elastos_unsupported_os_check))]
    #[test]
    fn a_visitors_people_app_gets_only_the_right_to_look() {
        use crate::enclave::bridge::{current, tests::with_guest};
        use crate::resource_bridge::{
            handle_component_resource_request, tests::plan_wait_bridge_for_test, ActivationStopFlag,
        };
        let pattern = crate::provider_resource::PEOPLE_APP_PATTERN;
        let ask = async |home: &Fixture, resource: &str, action: &str, visits: bool| {
            let person = home.owner.principal_id();
            let mut ctx = plan_wait_bridge_for_test(home.dir(), person, "own-1", "own-1");
            ctx.manifest_capabilities
                .push(elastos_common::AuthorityBound {
                    resource: resource.into(),
                    actions: None,
                });
            ctx.stop = Some(Arc::new(ActivationStopFlag {
                guest: current().filter(|_| visits),
                ..Default::default()
            }));
            let request =
                json!({"type": "request_capability", "resource": resource, "action": action});
            let line = json!({"id": 1, "request": request}).to_string();
            let reply = handle_component_resource_request(&line, ctx).await.unwrap();
            code(&reply["response"]).to_string()
        };
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        with_guest(|_| {
            rt.block_on(async {
                let home = Fixture::new().await;
                answer_people(&test_state(home.dir()));
                record_release_launch(home.dir(), "own-1", "people", &home.owner);
                let services = [Service::Contacts, Service::Profile].map(Service::resource);
                for own in [&services[0], &services[1], pattern] {
                    for action in ["read", "write"] {
                        assert_eq!(
                            ask(&home, own, action, false).await,
                            "none",
                            "{own} {action}"
                        );
                    }
                    assert_eq!(ask(&home, own, "read", true).await, "none", "{own}");
                    assert_eq!(ask(&home, own, "write", true).await, "denied", "{own}");
                }
            });
            Ok(())
        })
        .unwrap();
    }

    /// Opening Home's own People is the person's yes to the two services that it
    /// shows, for as long as their sign-in lasts. No other app has one without
    /// a question, and People has no other.
    #[tokio::test]
    async fn homes_own_people_has_its_two_services_from_the_start() {
        let home = Fixture::new().await;
        record_release_launch(home.dir(), "own-1", "people", &home.owner);
        record_release_launch(home.dir(), "own-2", "documents", &home.owner);
        let ask = |launch: &'static str, call| home.child.ask(launch, call);
        let read = |service: Service, operation: &str| {
            HomeCall::Service(ServiceCall {
                step: ServiceStep::Do,
                service,
                operation: operation.into(),
                params: json!({}),
                consent: None,
                sign_in: None,
            })
        };
        for service in Service::ALL {
            let own = matches!(service, Service::Contacts | Service::Profile);
            for kind in [ServiceKind::Read, ServiceKind::Write] {
                let call = || HomeCall::FromTheStart(service, kind);
                let answer = ask("own-1", call()).await.unwrap();
                let status = if own { "ok" } else { "error" };
                assert_eq!(answer["status"], status, "{service:?} {kind:?}: {answer}");
                // What a person allows an app later is no right from the start.
                home.allow("app-1", &service.resource(), kind.action());
                for launch in ["app-1", "own-2", "never-opened"] {
                    let answer = ask(launch, call()).await.unwrap();
                    assert_eq!(code(&answer), "denied", "{launch} {service:?} {kind:?}");
                }
            }
        }
        // This Home answers for no service, and says so to those who may ask.
        for (launch, service, operation, why) in [
            ("own-1", Service::Contacts, "list", "unavailable"),
            ("own-1", Service::Contacts, "block", "unavailable"),
            ("own-1", Service::Profile, "rename", "unavailable"),
            ("own-1", Service::Inbox, "list", "denied"),
            ("own-2", Service::Contacts, "list", "denied"),
            ("app-1", Service::Contacts, "list", "unavailable"),
        ] {
            let answer = ask(launch, read(service, operation)).await.unwrap();
            assert_eq!(code(&answer), why, "{launch} {operation}: {answer}");
        }
        let now = crate::auth::now_ts();
        crate::auth::revoke_session_grant(home.dir(), home.owner.session_id(), now).unwrap();
        let after = read(Service::Contacts, "list");
        assert_eq!(code(&ask("own-1", after).await.unwrap()), "denied");
    }

    fn chat(operation: &str, params: Value) -> HomeCall {
        HomeCall::Chat(ChatCall::read(operation, params).unwrap())
    }

    /// Messages are for the app that Home opened as its own Chat app, for the
    /// person who opened it, and only while their session lasts. People and
    /// Chat do not get what is the other's.
    #[tokio::test]
    async fn only_homes_own_chat_app_may_ask_for_messages() {
        let home = Fixture::new().await;
        answer_people(&test_state(home.dir()));
        // As in every launch, the person stands with the place of their records.
        // Without it Home cannot say that they never had a conversation.
        let person = home.owner.principal_id();
        let root = crate::auth::ResolvedPrincipalRoot::resolve(home.dir(), home.dir(), person);
        let owner = HomeLaunchTokenContext::resolved(
            root.unwrap(),
            home.owner.session_id().into(),
            home.owner.proof_binding_id().map(str::to_string),
            home.owner.grant_id().into(),
        );
        record_release_launch(home.dir(), "own-1", "chat-room", &owner);
        record_release_launch(home.dir(), "own-2", "people", &owner);
        let list = || chat("rows", json!({ "list": "chats", "block": 0 }));
        let ask = |launch: &'static str| home.child.ask(launch, list());
        let answer = ask("own-1").await.unwrap();
        assert_eq!(answer["status"], "ok", "{answer}");
        let chats = &answer["data"]["blocks"][0]["rows"];
        assert_eq!(chats[0]["id"], "community", "{answer}");
        for resource in ["localhost://chat/app/*", "localhost://*", "elastos://*"] {
            for action in ["read", "write", "message"] {
                home.allow("app-1", resource, action);
            }
        }
        for launch in ["app-1", "own-2", "never-opened", ""] {
            assert_eq!(code(&ask(launch).await.unwrap()), "denied", "{launch}");
        }
        let asks_people = home.child.ask("own-1", people(json!({}))).await;
        assert_eq!(code(&asks_people.unwrap()), "denied");
        // Its record gives no right to the messages of installed apps.
        assert_eq!(code(&home.send("own-1").await), "denied");
        let now = crate::auth::now_ts();
        crate::auth::revoke_session_grant(home.dir(), home.owner.session_id(), now).unwrap();
        assert_eq!(code(&ask("own-1").await.unwrap()), "denied", "signed out");
    }

    /// Changes and parts of files are counted apart, for each launch.
    #[tokio::test]
    async fn chat_has_its_own_limits_for_changes_and_for_files() {
        let home = Fixture::new().await;
        answer_people(&test_state(home.dir()));
        record_release_launch(home.dir(), "own-1", "chat-room", &home.owner);
        let over = |answer: Value| code(&answer).to_string();
        let empty = || {
            let message = json!({ "conversation": "community", "text": " ", "request": "r" });
            chat("send", message)
        };
        for _ in 0..SENDS_PER_MINUTE {
            let answer = home.child.ask("own-1", empty()).await.unwrap();
            assert_eq!(answer["message"], "Write something first.");
        }
        assert_eq!(
            over(home.child.ask("own-1", empty()).await.unwrap()),
            "busy"
        );
        with_home(home.dir(), |home| {
            let launch = home.launches.get_mut("own-1").unwrap();
            launch.parts = (1..PARTS_PER_MINUTE).map(|_| Instant::now()).collect();
        });
        let part = || {
            let part = json!({ "upload": "none", "from": 0, "data": "AA==" });
            home.child.ask("own-1", chat("file_part", part))
        };
        assert_ne!(over(part().await.unwrap()), "busy");
        assert_eq!(over(part().await.unwrap()), "busy");
    }

    /// A block of the longest messages and a part of a file go through.
    #[test]
    fn what_chat_brings_fits_through_the_door() {
        let text = "\n".repeat(8 * 1024);
        let block: Vec<Value> = (0..8)
            .map(|key| json!({ "key": key, "text": text, "who": "x".repeat(64), "at": u64::MAX }))
            .collect();
        let answer = json!({ "status": "ok", "data": { "blocks": [{ "rows": block }] } });
        assert!(frame(&Answer { id: 1, answer }).is_some());
        let data = "A".repeat(crate::room_service::ATTACHMENT_UPLOAD_CHUNK_BYTES / 2 * 4 / 3 + 4);
        let part = json!({ "upload": "x".repeat(32), "from": u64::MAX, "data": data });
        let call = FromApps::Call {
            id: 1,
            launch: "own".into(),
            call: chat("file_part", part),
        };
        assert!(frame(&call).is_some());
    }

    /// The app runs before its launch is answered, so its first call can come
    /// before Home knows who opened it.
    #[tokio::test]
    async fn an_own_app_that_asks_early_waits_for_its_record() {
        let home = Fixture::new().await;
        answer_people(&test_state(home.dir()));
        let opening = launching(home.dir());
        let child = home.child.clone();
        let asked = tokio::spawn(async move { child.ask("own-1", people(json!({}))).await });
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(!asked.is_finished());
        record_release_launch(home.dir(), "own-1", "people", &home.owner);
        drop(opening);
        assert_eq!(asked.await.unwrap().unwrap()["status"], "ok");
        // Nobody opens an app now, so an unknown one is refused at once.
        let since = Instant::now();
        let refused = home.child.ask("own-9", people(json!({}))).await.unwrap();
        assert_eq!(code(&refused), "denied");
        assert!(since.elapsed() < RECORD_TIMEOUT / 2);
    }

    /// This door is the only caller of the People answers, so a build without
    /// the door has none of them.
    #[test]
    fn the_people_answers_are_built_only_with_this_door() {
        let answers = "\n#[cfg(unix)]\n#[path = \"gateway_people_app.rs\"]\n";
        assert!(include_str!("gateway.rs").contains(answers));
        assert!(include_str!("mod.rs").contains("\n#[cfg(unix)]\npub mod home_door;\n"));
    }

    /// Home's page reads the screen of the shown app, for its own person.
    #[tokio::test]
    async fn a_look_counts_for_the_app_that_this_person_opened() {
        let home = Fixture::new().await;
        record_release_launch(home.dir(), "own-1", "people", &home.owner);
        let looked = |launch: &str| {
            with_home(home.dir(), |home| home.launches[launch].looked.is_some()).unwrap()
        };
        looked_at(home.dir(), "person:b", "people", true);
        looked_at(home.dir(), home.owner.principal_id(), "documents", true);
        looked_at(home.dir(), "person:b", "own-1", true);
        looked_at(home.dir(), "person:b", "app-1", true);
        assert!(!looked("own-1") && !looked("app-1"));
        looked_at(home.dir(), home.owner.principal_id(), "people", true);
        assert!(looked("own-1") && !looked("app-1"));
        // The page names the launch when it has it, and then only that one counts.
        record_release_launch(home.dir(), "own-2", "people", &home.owner);
        looked_at(home.dir(), home.owner.principal_id(), "own-3", true);
        looked_at(home.dir(), home.owner.principal_id(), "app-1", true);
        assert!(!looked("own-2") && looked("app-1"));
        looked_at(home.dir(), "person:b", "own-2", true);
        assert!(!looked("own-2"));
        looked_at(home.dir(), home.owner.principal_id(), "own-2", true);
        assert!(looked("own-2"));
    }

    /// An earlier child keeps its end of the old pair and gets nothing for
    /// it. A frame that is not on the list ends the door.
    #[tokio::test]
    async fn a_leftover_child_and_a_broken_one_are_shut_out() {
        let home = Fixture::new().await;
        home.allow("app-1", SEND_RESOURCE, "message");
        let second = child(home.dir(), 2);
        let forgotten = second.ask("app-1", message(&[])).await.unwrap();
        assert_eq!(code(&forgotten), "denied");
        record_launch(home.dir(), "app-1", &home.cid, &home.owner);
        home.allow("app-1", SEND_RESOURCE, "message");
        let answer = second.ask("app-1", message(&[])).await.unwrap();
        assert_eq!(answer["status"], "ok");
        let leftover = home.child.ask("app-1", message(&[])).await;
        let shut_out = |answer: &Option<Value>| match answer {
            None => true,
            Some(answer) => *answer == app_inbox::may_have_arrived("m-1"),
        };
        assert!(shut_out(&leftover), "{leftover:?}");
        for bad in [
            json!({"call": {"id": 9, "launch": "app-1", "call": {"message": {"next_event": {}}},
                "principal_id": "person:b"}}),
            json!({"call": {"id": 9, "launch": "app-1", "call": {"provider": {"op": "x"}}}}),
        ] {
            let third = child(home.dir(), 3);
            third.frames.send(frame(&bad).unwrap()).await.unwrap();
            let answer = third.ask("app-1", message(&[])).await;
            assert!(shut_out(&answer), "{bad}: {answer:?}");
        }
        assert_eq!(home.asked(), 1);
    }

    /// Answers every call of a service, and says for whom.
    struct ForWhom;

    impl Services for ForWhom {
        fn service<'a>(
            &'a self,
            (person, ..): (&'a HomeLaunchTokenContext, &'a App, &'a str),
            call: &'a ServiceCall,
            _: Over<'a>,
        ) -> BoxFuture<'a, Value> {
            let answer = json!({ "person": person.principal_id(), "operation": call.operation });
            Box::pin(async move { json!({ "status": "ok", "data": answer }) })
        }

        fn keep<'a>(
            &'a self,
            _: &'a HomeLaunchTokenContext,
            _: &'a str,
            _: &'a KeepPart,
        ) -> BoxFuture<'a, Value> {
            Box::pin(async { json!({ "status": "ok" }) })
        }

        fn step(&self, _: &HomeLaunchTokenContext, _: &str, _: &Value) -> Option<String> {
            None
        }

        fn picture<'a>(
            &'a self,
            _: &'a HomeLaunchTokenContext,
            _: &'a str,
        ) -> BoxFuture<'a, elastos_compute::providers::screen::Answered<Vec<u8>>> {
            Box::pin(async { Ok(Vec::new()) })
        }
    }

    fn asks(service: Service, operation: &str) -> HomeCall {
        HomeCall::Service(ServiceCall {
            step: ServiceStep::Do,
            service,
            operation: operation.into(),
            params: json!({}),
            consent: None,
            sign_in: None,
        })
    }

    /// Writes down an app of the release, without the files of one.
    fn open_release_app(home: &Fixture, launch: &str, name: &str) {
        let app = App::Release(name.to_owned());
        record_named(home.dir(), launch, app, name.to_owned(), &home.owner);
    }

    /// Home's own Inbox reads and answers the Inbox of the person who opened
    /// it, and has no other service. An app from a bundle asks for each one.
    #[tokio::test]
    async fn only_homes_own_inbox_has_its_service_from_the_start() {
        let home = Fixture::new().await;
        serve_services(home.dir(), Arc::new(ForWhom));
        open_release_app(&home, "own-1", "inbox");
        open_release_app(&home, "own-2", "library");
        let allowed = |launch: &str, service: Service, operation: &str| {
            let call = asks(service, operation);
            let Ok(Right::Allowed(name, action)) = call.right(home.dir()) else {
                panic!("{operation} is a call of a service");
            };
            with_home(home.dir(), |door| {
                is_allowed(&door.launches[launch], &name, action)
            })
            .unwrap()
        };
        for operation in ["list", "seen", "refuse"] {
            let has = |launch: &str| allowed(launch, Service::Inbox, operation);
            assert!(has("own-1"), "{operation}");
            assert!(!has("own-2") && !has("app-1"), "{operation}");
        }
        // Library has its own service from the start, and no app another's.
        for (launch, has) in [("own-1", false), ("own-2", true), ("app-1", false)] {
            assert_eq!(allowed(launch, Service::Library, "list"), has, "{launch}");
        }
        let refused = home.child.ask("app-1", asks(Service::Inbox, "list"));
        assert_eq!(code(&refused.await.unwrap()), "denied");
    }

    /// An app that reads a file from another Home waits as Sharing does.
    #[test]
    fn a_space_read_has_the_time_of_the_other_home() {
        assert_eq!(SHARING_TIMEOUT, Duration::from_secs(28));
        let read: HomeCall = serde_json::from_value(json!({
            "space": {
                "op": "read",
                "path": "localhost://WebSpaces/did/key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK/Plan.txt"
            }
        }))
        .unwrap();
        assert_eq!(read.timeout(), SHARING_TIMEOUT);
        let write: HomeCall = serde_json::from_value(json!({
            "space": {
                "op": "write",
                "path": "localhost://WebSpaces/club/notes.txt"
            }
        }))
        .unwrap();
        assert_eq!(write.timeout(), SHARING_TIMEOUT);
    }

    /// What a person allowed in Inbox can be a plan that runs for minutes.
    #[test]
    fn a_yes_in_inbox_has_the_time_of_a_task() {
        let time = |operation: &str| asks(Service::Inbox, operation).timeout();
        assert_eq!(time("answer"), Duration::from_secs(words::TASK_SECONDS));
        for operation in ["list", "seen", "dismiss", "refuse"] {
            assert_eq!(time(operation), SERVICE_TIMEOUT, "{operation}");
        }
    }

    /// Home's own Marketplace reads the catalog of the person who opened it, and
    /// has no other service. Installing and removing stay Home's own questions.
    #[tokio::test]
    async fn homes_own_marketplace_has_the_catalog_and_nothing_else() {
        let home = Fixture::new().await;
        serve_services(home.dir(), Arc::new(ForWhom));
        open_release_app(&home, "own-4", "marketplace");
        for service in Service::ALL {
            for action in ["read", "write"] {
                let has = with_home(home.dir(), |door| {
                    is_allowed(&door.launches["own-4"], &service.resource(), action)
                });
                assert_eq!(
                    has,
                    Some(service == Service::Catalog),
                    "{service:?} {action}"
                );
            }
        }
        let others = home.child.ask("app-1", asks(Service::Catalog, "installed"));
        assert_eq!(code(&others.await.unwrap()), "denied");
        for (operation, long) in [("install", true), ("item", true), ("installed", false)] {
            let limit = asks(Service::Catalog, operation).timeout();
            assert_eq!(limit > SERVICE_TIMEOUT, long, "{operation}");
        }
    }

    /// The app runs before its launch is answered, so its first call can come
    /// before Home knows who opened it. It waits for that, and not longer.
    #[tokio::test]
    async fn an_app_that_asks_early_waits_for_its_record() {
        let home = Fixture::new().await;
        serve_services(home.dir(), Arc::new(ForWhom));
        let opening = launching(home.dir());
        let child = home.child.clone();
        let early =
            tokio::spawn(async move { child.ask("app-2", asks(Service::Inbox, "list")).await });
        let waits = || with_home(home.dir(), |door| door.recorded.receiver_count()).unwrap() > 0;
        while !waits() && !early.is_finished() {
            tokio::task::yield_now().await;
        }
        assert!(
            !early.is_finished(),
            "the call was answered before Home knew the app"
        );
        // Another app is recorded, and that ends no wait.
        record_launch(home.dir(), "app-3", &home.cid, &home.owner);
        record_launch(home.dir(), "app-2", &home.cid, &home.owner);
        // It is known now, and has not been allowed the service.
        let answer = early.await.unwrap().unwrap();
        assert_eq!(answer["message"], "the person did not allow this app that");
        drop(opening);
        // Nobody opens an app now, so an unknown one is refused at once.
        let since = Instant::now();
        let unknown = home.child.ask("app-9", asks(Service::Inbox, "list"));
        assert_eq!(code(&unknown.await.unwrap()), "denied");
        assert!(since.elapsed() < RECORD_TIMEOUT / 2);
    }
}
