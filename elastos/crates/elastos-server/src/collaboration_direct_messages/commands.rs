//! The command set for people (`elastos:commands@0.1`) in this Home. A first
//! version for review, switched off unless `config.toml` says
//! `command_set = true`. `docs/COMMAND_SET.md` says what it is.
//!
//! The switchboard is `elastos-commands`. This file gives it what only Home
//! has: who is a verified contact, the key that proves this Home, and the
//! modules the owner chose. Contacts are the same as for messages, looked up in
//! the same way, so nobody else can reach a person or be reached.

use super::app_inbox::{verified_device, Asker};
use super::*;
use crate::config_file::COMMAND_SET_FOLDER;
use elastos_commands::{Caller, Limits, Module, People, SameComputer, Switchboard};
use elastos_common::command_set::{
    self, Command, CommandError, MediaCall, Outcome, Reach, Refusal, Service, Whom,
};
use serde_json::{json, Value};
use std::future::Future;
use std::sync::Weak;
use std::time::Duration;

const DOMAIN: &str = "elastos.commands.home-proof.v1";
const PROOF: &str = "elastos.commands.home-proof/v1";
/// A table in `config.toml`: the module for each service. A service without a
/// line has the stand-in, which is the only module there is so far.
const MODULES: &str = "command_set_modules";
const STAND_IN: &str = "same-computer";

/// What an app asks, with the right it asks with.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CommandCall {
    pub(crate) reach: Reach,
    pub(crate) asked: Asked,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Asked {
    Command(Command),
    Media(MediaCall),
}

impl CommandCall {
    /// Whether the answer can come long after the call.
    pub(crate) fn waits(&self) -> bool {
        matches!(
            self.asked,
            Asked::Command(Command::NextEvent { .. }) | Asked::Media(MediaCall::Next { .. })
        )
    }

    pub(crate) fn is_media(&self) -> bool {
        matches!(self.asked, Asked::Media(_))
    }

    pub(crate) fn attachments(&self) -> &[String] {
        match &self.asked {
            Asked::Command(command) => command.attachments(),
            Asked::Media(_) => &[],
        }
    }
}

/// An app asks to reach somebody by a number: `elastos://voicecall:1234-5678`.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct NumberCall {
    pub(crate) service: Service,
    pub(crate) number: String,
}

/// For a number before a command. The stand-in needs up to 5 s after it, and
/// Home gives the whole command 9 s.
const LOOK_UP: Duration = Duration::from_secs(3);
/// The number was passed on since the person said yes.
const SOMEBODY_ELSE: &str = "this number leads to somebody else now, ask for them";
const NO_NUMBERS: &str = "nobody can be reached by a number on this Home";

fn said(answer: Result<Outcome, Refusal>) -> Value {
    match answer {
        Ok(outcome) => json!({"status": "ok", "data": outcome}),
        Err(Refusal { error, words }) => {
            json!({"status": "error", "code": error.code(), "message": words})
        }
    }
}

pub(crate) fn refused(error: CommandError, words: &str) -> Value {
    said(Err(Refusal::new(error, words)))
}

/// The commands of one Home. The message service keeps them, so they end with
/// it.
pub(crate) struct HomeCommands {
    board: Switchboard,
    direct: Weak<DirectServiceInner>,
}

type Homes = Mutex<BTreeMap<PathBuf, Weak<HomeCommands>>>;
/// The Homes of this process that offer the command set.
static HOMES: Homes = Mutex::new(BTreeMap::new());

fn home_key(data_dir: &Path) -> PathBuf {
    std::fs::canonicalize(data_dir).unwrap_or_else(|_| data_dir.to_path_buf())
}

fn all() -> std::sync::MutexGuard<'static, BTreeMap<PathBuf, Weak<HomeCommands>>> {
    HOMES.lock().unwrap_or_else(|error| error.into_inner())
}

fn of(data_dir: &Path) -> Option<Arc<HomeCommands>> {
    let key = home_key(data_dir);
    let found = all().get(&key).cloned();
    found?.upgrade()
}

/// What Home knows about its people, for the switchboard and its modules.
struct Contacts(Weak<DirectServiceInner>);

impl Contacts {
    fn service(&self) -> Option<CollaborationDirectMessageService> {
        let inner = self.0.upgrade()?;
        Some(CollaborationDirectMessageService { inner })
    }

    /// The device that `other` has now, as `me` knows it. The passkey behind
    /// `me` is looked up again, as for a message.
    fn device_of(&self, me: &str, other: &str) -> Option<String> {
        let context = self.service()?.context(me, now_ts()).ok()?;
        verified_device(&context, other).ok()
    }
}

/// What a Home signs for one of its people: a record that names them, so that the
/// keeper of its keys sees whom the question is about.
fn proof(person: &str, words: &[u8]) -> Vec<u8> {
    let words = hex::encode(words);
    serde_json::json!({ "schema": PROOF, "person": person, "words": words })
        .to_string()
        .into_bytes()
}

impl People for Contacts {
    fn know_each_other(&self, me: &str, other: &str) -> bool {
        self.device_of(me, other).is_some()
    }

    fn sign(&self, me: &str, words: &[u8]) -> Option<String> {
        let service = self.service()?;
        service.context(me, now_ts()).ok()?;
        let key = service.inner.signing_key.on_behalf_of(me);
        let signed = sign_in_domain(&key, DOMAIN, &proof(me, words));
        signed.ok().map(|(signature, _)| signature)
    }

    fn signed_by(&self, me: &str, other: &str, words: &[u8], signature: &str) -> bool {
        self.device_of(me, other).is_some_and(|device| {
            let bytes = proof(other, words);
            crate::crypto::verify_domain_separated_signature(&device, DOMAIN, &bytes, signature)
                .is_ok()
        })
    }
}

impl CollaborationDirectMessageService {
    /// Offers the command set to the apps of this Home, if its owner turned it
    /// on.
    pub(crate) fn start_commands(&self, data_dir: &Path) -> anyhow::Result<()> {
        if !command_set::is_on() {
            return Ok(());
        }
        let config = crate::config_file::read(data_dir)?;
        let folder = match config.get(COMMAND_SET_FOLDER) {
            Some(folder) => folder
                .as_str()
                .map(PathBuf::from)
                .with_context(|| format!("{COMMAND_SET_FOLDER} must be the name of a folder"))?,
            None => SameComputer::usual_folder(),
        };
        let people: Arc<dyn People> = Arc::new(Contacts(Arc::downgrade(&self.inner)));
        let stand_in: Arc<dyn Module> = Arc::new(SameComputer::new(folder, people.clone()));
        let chosen = config.get(MODULES).and_then(toml::Value::as_table);
        let module_for = |service: Service| {
            let name = chosen.and_then(|chosen| chosen.get(service.name()));
            match name.map(|name| name.as_str().unwrap_or_default()) {
                None | Some(STAND_IN) => Some((service, stand_in.clone())),
                Some(other) => {
                    let service = service.name();
                    tracing::warn!(service, module = other, "this Home has no such module");
                    None
                }
            }
        };
        let modules = Service::ALL.into_iter().filter_map(module_for).collect();
        let commands = Arc::new(HomeCommands {
            board: Switchboard::new(people, modules, Limits::default()),
            direct: Arc::downgrade(&self.inner),
        });
        all().insert(home_key(data_dir), Arc::downgrade(&commands));
        let _ = self.inner.commands.set(commands);
        let here: Vec<String> = {
            let contexts = self.inner.contexts.lock();
            let contexts = contexts.map_err(|_| anyhow::anyhow!("the people are not available"))?;
            contexts.keys().cloned().collect()
        };
        for person in here {
            self.person_here(&person);
        }
        tracing::info!("this Home offers the command set for people, a first version");
        Ok(())
    }

    /// Contacts can reach this person by commands from now on.
    pub(super) fn person_here(&self, person: &str) {
        if let Some(commands) = self.inner.commands.get() {
            commands.board.person_here(person);
        }
    }

    pub(super) fn person_away(&self, person: &str) {
        if let Some(commands) = self.inner.commands.get() {
            commands.board.person_away(person);
        }
    }

    /// The removal of this contact is recorded, by either of the two. Their
    /// calls and streams end with it.
    pub(crate) fn contact_removed(&self, person: &str, other: &str) {
        if let Some(commands) = self.inner.commands.get() {
            commands.board.parted(person, other);
        }
    }

    /// This Home stops: its calls end, and nobody of it can be reached.
    pub(crate) async fn stop_commands(&self) {
        if let Some(commands) = self.inner.commands.get() {
            commands.board.stop().await;
        }
    }
}

impl HomeCommands {
    fn service(&self) -> Option<CollaborationDirectMessageService> {
        let inner = self.direct.upgrade()?;
        Some(CollaborationDirectMessageService { inner })
    }

    /// The Profile of the person an app runs for. A command looks the person's
    /// passkey up again. A frame belongs to a session that a command opened.
    fn person(&self, principal_id: Option<&str>, look_up: bool) -> Option<String> {
        let service = self.service()?;
        if look_up {
            let context = service.context_for_principal(principal_id)?;
            return Some(context.profile.document().profile_did.clone());
        }
        let contexts = service.inner.contexts.lock().ok()?;
        let mut contexts = contexts.iter();
        let found = contexts
            .find(|(_, context)| Some(context.contact_store.principal_id()) == principal_id)?;
        Some(found.0.clone())
    }
}

impl HomeCommands {
    /// The contact whom an app names by a number. `None`: it is no number, or
    /// numbers are off.
    async fn by_number(&self, asker: &Asker<'_>, to: &str) -> Result<Option<String>, Refusal> {
        if !command_set::reads_like_a_number(to) {
            return Ok(None);
        }
        let direct = self.service();
        let context = direct
            .as_ref()
            .and_then(|direct| direct.context_for_principal(asker.person));
        let Some((direct, context)) = direct.as_ref().zip(context) else {
            return Err(CommandError::CarrierOffline.into());
        };
        let found = direct.contact_by_number(&context, asker.app, to, LOOK_UP);
        found
            .await
            .map_err(|(code, words)| Refusal::new(CommandError::of_code(code), words))
    }

    /// A command names its person by a number at most. The number is looked up
    /// for each one, and has to lead to the person whom the right is for.
    async fn with_a_person(
        &self,
        asker: &Asker<'_>,
        reach: &Reach,
        mut command: Command,
    ) -> Result<Command, Refusal> {
        if let Some(to) = command.person_mut() {
            if let Some(person) = self.by_number(asker, to).await? {
                if reach.whom != Whom::Person(person.clone()) {
                    return Err(Refusal::new(CommandError::Rejected, SOMEBODY_ELSE));
                }
                *to = person;
            }
        }
        Ok(command)
    }
}

/// Which right an app asks for by a number: the name of the one for the person
/// who has it now. It gives nothing yet, the person is asked for that right.
pub(crate) async fn right_by_number(
    data_dir: &Path,
    asker: &Asker<'_>,
    call: &NumberCall,
    over: impl Fn() -> bool,
) -> Value {
    let Some(commands) = of(data_dir) else {
        return said(Err(CommandError::CarrierOffline.into()));
    };
    let service = call.service;
    let found = until(over, commands.by_number(asker, &call.number)).await;
    match found {
        Some(Ok(Some(person))) => {
            let whom = Whom::Person(person);
            json!({"status": "ok", "data": Reach { service, whom }.uri()})
        }
        Some(Ok(None)) => refused(CommandError::Rejected, NO_NUMBERS),
        Some(Err(why)) => said(Err(why)),
        None => refused(CommandError::CarrierOffline, STOPPING),
    }
}

const STOPPING: &str = "this app is stopping";

/// What `asked` brings, unless the app ends before.
async fn until<T>(over: impl Fn() -> bool, asked: impl Future<Output = T>) -> Option<T> {
    let ended = async {
        while !over() {
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    };
    tokio::select! {
        biased;
        answer = asked => Some(answer),
        () = ended => None,
    }
}

/// One call of an app, as the person it was opened for. Ends when the app does.
pub(crate) async fn answer(
    data_dir: &Path,
    asker: &Asker<'_>,
    call: &CommandCall,
    over: impl Fn() -> bool,
) -> Value {
    let Some(commands) = of(data_dir) else {
        return said(Err(CommandError::CarrierOffline.into()));
    };
    let Some(person) = commands.person(asker.person, !call.is_media()) else {
        return refused(
            CommandError::CarrierOffline,
            "this person cannot be reached now",
        );
    };
    let who = Caller {
        person,
        app: asker.app.to_string(),
        launch: asker.launch.to_string(),
    };
    let (board, reach) = (&commands.board, &call.reach);
    let asked = async {
        match call.asked.clone() {
            Asked::Command(command) => {
                let command = commands.with_a_person(asker, reach, command).await?;
                board.command(&who, reach, command).await
            }
            Asked::Media(call) => board.media(&who, reach, call).await,
        }
    };
    match until(over, asked).await {
        Some(answer) => said(answer),
        None => refused(CommandError::CarrierOffline, STOPPING),
    }
}

/// This launch of an app has ended, was signed out, or lost its record. Its
/// calls and streams end with it.
pub(crate) fn launch_ended(launch: &str) {
    each_board(|board| board.launch_ended(launch));
}

/// This launch lost its right to `resource`. Its calls and streams under that
/// right end with it.
pub(crate) fn right_ended(launch: &str, resource: &str) {
    if let Some(right) = Reach::named(resource) {
        each_board(|board| board.right_ended(launch, &right));
    }
}

fn each_board(tell: impl Fn(&Switchboard)) {
    if !command_set::is_on() {
        return;
    }
    let homes: Vec<_> = all().values().filter_map(Weak::upgrade).collect();
    for home in homes {
        tell(&home.board);
    }
}

/// What Inbox says about a request for `resource`: a person decides by it whom
/// an app may reach. `None` when it is no right of the command set.
pub(crate) fn request_sentence(
    data_dir: &Path,
    principal_id: &str,
    app: &str,
    resource: &str,
) -> Option<String> {
    if !command_set::is_on() {
        return None;
    }
    let Reach { service, whom } = Reach::named(resource)?;
    let Whom::Person(person) = whom else {
        return Some(match service {
            Service::Messaging => {
                format!(
                    say!("server.app_wants_to_receive_the_messages_that_your"),
                    app = app
                )
            }
            Service::Email => format!(
                say!("server.app_wants_to_receive_the_email_that_your"),
                app = app
            ),
            Service::Voicecall => {
                format!(
                    say!("server.app_wants_to_ring_when_a_contact_calls_you"),
                    app = app
                )
            }
            Service::Videocall => {
                format!(
                    say!("server.app_wants_to_ring_when_a_contact_video_calls"),
                    app = app
                )
            }
            Service::Streaming => format!(
                say!("server.app_wants_to_stream_to_all_your_contacts"),
                app = app
            ),
        });
    };
    // A contact chooses their own name, so it stands in quotes.
    let name = contact_name(data_dir, principal_id, &person);
    let name = match name {
        Some(name) => format!("{name:?}"),
        None => "a person who is not one of your contacts".to_string(),
    };
    Some(match service {
        Service::Messaging => format!(
            say!("server.app_wants_to_write_messages_to_name_as_you"),
            app = app,
            name = name
        ),
        Service::Email => format!(
            say!("server.app_wants_to_write_email_to_name_as_you"),
            app = app,
            name = name
        ),
        Service::Voicecall => format!(
            say!("server.app_wants_to_call_name_as_you"),
            app = app,
            name = name
        ),
        Service::Videocall => format!(
            say!("server.app_wants_to_video_call_name_as_you"),
            app = app,
            name = name
        ),
        Service::Streaming => format!(
            say!("server.app_wants_to_receive_the_streams_of_name"),
            app = app,
            name = name
        ),
    })
}

fn contact_name(data_dir: &Path, principal_id: &str, person: &str) -> Option<String> {
    let service = of(data_dir)?.service()?;
    let context = service.context_for_principal(Some(principal_id))?;
    let known = context.contact_store.snapshot().ok()?;
    let mut contacts = known.contacts().iter();
    let contact = contacts.find(|contact| contact.remote_profile_did() == person)?;
    Some(contact.remote_display_name().to_string())
}

#[cfg(test)]
pub(crate) mod tests;
