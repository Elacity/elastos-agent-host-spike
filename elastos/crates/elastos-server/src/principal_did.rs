//! The public identity of a person, apart from this computer's.
//!
//! It is the identity of the person's Profile, so it is the same on every Home
//! they use. [`bound`] looks it up when a session starts, is refreshed, or gets
//! its Profile, and the stored session keeps it. Everything else reads it from
//! that session: launch tokens, app launches, requests and grants.
//!
//! No Profile, or one that cannot be read, means none. The computer's identity
//! never takes its place, not even when a Profile claims it.

use std::path::Path;

use elastos_common::command_set;
use elastos_common::localhost::{canonicalize_resource_uri, PERSON_IDENTITY_URI};
use elastos_compute::providers::screen::words::Service;
use elastos_runtime::auth::AuthSessionGrantV1;
use elastos_runtime::capability::{Action, ResourceId};

use crate::auth::{PrincipalKind, ResolvedPrincipalRoot};
use crate::collaboration_profile_authority as profile;

/// The person's identity, or `None` for a local device session and for a
/// person without a Profile.
pub(crate) fn of_person(dir: &Path, principal_id: &str) -> anyhow::Result<Option<String>> {
    let root = ResolvedPrincipalRoot::resolve(dir, dir, principal_id)?;
    if root.kind() != Some(PrincipalKind::Human) {
        return Ok(None);
    }
    let found = profile::load_profile_authority(dir, root.principal_id(), root.localhost_root())?;
    let Some(did) = found.map(|person| person.document().profile_did.clone()) else {
        return Ok(None);
    };
    elastos_common::parse_did_shape(&did)?;
    crate::crypto::decode_did_key(&did)?;
    anyhow::ensure!(
        profile::load_existing_device_did(dir)?.as_deref() != Some(did.as_str()),
        "the Profile names this computer's identity"
    );
    Ok(Some(did))
}

/// `grant` with the identity its person has now. `dir` holds the sign-in file.
/// While Home is locked nobody can read a Profile, so the session keeps what
/// it had.
pub(crate) fn bound(dir: &Path, grant: AuthSessionGrantV1) -> AuthSessionGrantV1 {
    match of_person(dir, &grant.principal_id) {
        Ok(did) => grant.with_principal_did(did),
        #[cfg(unix)]
        Err(error) if error.is::<crate::home_key_custody::HomeLockedError>() => grant,
        Err(error) => {
            tracing::warn!("this person's identity is not available: {error:#}");
            grant.with_principal_did(None)
        }
    }
}

/// Binds a stored session to the identity its person has now.
pub(crate) fn bind(dir: &Path, grant: AuthSessionGrantV1) -> anyhow::Result<AuthSessionGrantV1> {
    let before = grant.principal_did.clone();
    let grant = bound(dir, grant);
    if grant.principal_did != before {
        crate::auth::renew_session_grant(dir, grant.clone())?;
    }
    Ok(grant)
}

/// The same for the session with this id, when it is still active.
pub(crate) fn bind_active(dir: &Path, session_id: &str) -> anyhow::Result<AuthSessionGrantV1> {
    let grant = crate::auth::load_active_session_grant(dir, session_id, crate::auth::now_ts())?;
    bind(dir, grant)
}

/// One person's Profile, in work that Home does for everybody on it. A damaged
/// one skips that person only. While Home is locked nobody's can be read, and
/// that stays an error.
pub(crate) fn or_skip_person<T>(
    person: &str,
    found: anyhow::Result<Option<T>>,
) -> anyhow::Result<Option<T>> {
    match found {
        #[cfg(unix)]
        Err(error) if error.is::<crate::home_key_custody::HomeLockedError>() => Err(error),
        Err(error) => {
            tracing::warn!(principal_id = %person, "skipped, their Profile cannot be read: {error:#}");
            Ok(None)
        }
        found => found,
    }
}

/// Whether `resource` is the right to know who the person is, in the
/// `localhost://` or the older `elastos://` spelling.
pub(crate) fn is_the_question(resource: &str) -> bool {
    canonicalize_resource_uri(resource) == PERSON_IDENTITY_URI
}

/// The rights that are only about the person an app runs for, each with the one
/// thing an app may ask to do with it. That person answers for them, and nobody
/// else. A new right belongs to the administrators until somebody puts it here
/// on purpose.
const ONLY_ABOUT_THE_PERSON: [(&str, Action); 5] = [
    (PERSON_IDENTITY_URI, Action::Read),
    (MESSAGING_SEND, Action::Message),
    (MESSAGING_NEXT_EVENT, Action::Message),
    (MESSAGING_SHOWN, Action::Message),
    (MESSAGING_CHOOSE, Action::Message),
];

/// To send messages to a person's contacts in their name, and to receive the
/// messages that their contacts send.
pub(crate) const MESSAGING_SEND: &str = "elastos://messaging/inbox/send";
pub(crate) const MESSAGING_NEXT_EVENT: &str = "elastos://messaging/inbox/next_event";
/// To tell a sender that this person was shown their message.
pub(crate) const MESSAGING_SHOWN: &str = "elastos://messaging/inbox/shown";
/// Under this name an app waits while the person chooses one of their contacts.
/// The answer is that contact. No app gets a right with this name.
pub(crate) const MESSAGING_CHOOSE: &str = "elastos://messaging/people/choose";

/// The rights of `elastos:carrier/call`: to ask the apps of a person's contacts
/// in their name, and to answer what those ask. Each is for one service.
const CONNECTIONS: &str = "elastos://connections/";

pub(crate) fn right_to_ask(service: &str) -> String {
    format!("{CONNECTIONS}ask/{service}")
}

pub(crate) fn right_to_answer(service: &str) -> String {
    format!("{CONNECTIONS}answer/{service}")
}

/// People read this name on a card, so it cannot look like anything else.
pub(crate) fn is_service_name(name: &str) -> bool {
    let inner =
        |byte: u8| byte.is_ascii_lowercase() || byte.is_ascii_digit() || b".-".contains(&byte);
    (1..=64).contains(&name.len())
        && name.bytes().all(inner)
        && !name.starts_with(['.', '-'])
        && !name.ends_with(['.', '-'])
        && !name.contains("..")
}

/// One of the two rights, and its service. Only its one spelling counts.
pub(crate) enum ConnectionRight<'a> {
    Ask(&'a str),
    Answer(&'a str),
}

pub(crate) fn connection_right(resource: &str) -> Option<ConnectionRight<'_>> {
    let (part, service) = resource.strip_prefix(CONNECTIONS)?.split_once('/')?;
    let right = match part {
        "ask" => ConnectionRight::Ask(service),
        "answer" => ConnectionRight::Answer(service),
        _ => return None,
    };
    is_service_name(service).then_some(right)
}

/// What a right between two people's apps lets an app do, for the person who
/// gives it or takes it back.
pub(crate) fn connection_words(resource: &str) -> Option<String> {
    Some(match connection_right(resource)? {
        ConnectionRight::Ask(service) => {
            format!("ask apps of your contacts for \u{201c}{service}\u{201d} as you")
        }
        ConnectionRight::Answer(service) => {
            format!("answer when apps of your contacts ask for \u{201c}{service}\u{201d}")
        }
    })
}

/// Whether this names a connection in any spelling, or several.
pub(crate) fn is_about_connections(resource: &str) -> bool {
    let schemes = ["localhost://", "elastos://"];
    let rest = schemes
        .iter()
        .find_map(|scheme| resource.strip_prefix(scheme));
    let mut parts = rest.unwrap_or(resource).split('/');
    parts
        .find(|part| !matches!(part.trim(), "" | "."))
        .is_some_and(|name| name.trim().eq_ignore_ascii_case("connections"))
}

/// Whether a grant for `asked` would answer the right `name`. The same function
/// that checks a grant decides it, for `asked` as the app wrote it and in its
/// other scheme, against both schemes of the name. So a star, a dot or a spare
/// slash hides nothing, wherever it stands.
pub(crate) fn covers(asked: &str, name: &str) -> bool {
    let schemes = |uri: &str| {
        let rest = ["localhost://", "elastos://"]
            .into_iter()
            .find_map(|scheme| uri.strip_prefix(scheme))
            .unwrap_or(uri);
        [format!("localhost://{rest}"), format!("elastos://{rest}")].map(ResourceId::new)
    };
    let asked = schemes(asked);
    schemes(name)
        .iter()
        .any(|name| asked.iter().any(|asked| name.matches(asked)))
}

/// The right on that list that a grant for `asked` would answer.
pub(crate) fn only_about_the_person(asked: &str) -> Option<(&str, Action)> {
    if is_about_connections(asked) {
        // Any other spelling than the one is not its own name.
        let exact = connection_right(asked).map_or(CONNECTIONS, |_| asked);
        return Some((exact, Action::Message));
    }
    ONLY_ABOUT_THE_PERSON
        .into_iter()
        .find(|(name, _)| covers(asked, name))
}

/// The service of Home that a grant for `asked` would answer, if any. A star
/// over everything is about files and answers for no service: the door compares
/// what the person allowed with the exact name of the service.
pub(crate) fn home_service(asked: &str) -> Option<Service> {
    let named = ["localhost://", "elastos://"]
        .into_iter()
        .find_map(|scheme| asked.strip_prefix(scheme))
        .unwrap_or(asked)
        .split('/')
        .find(|part| !matches!(*part, "" | "."));
    if named != Some("home") {
        return None;
    }
    Service::ALL
        .into_iter()
        .find(|service| covers(asked, &service.resource()))
}

/// The services that an app of Home's own release has from the start, because it
/// is the place where Home shows them. Opening the app is the person's yes. No
/// other app gets a service without a question.
pub(crate) fn services_from_the_start(release_app: &str) -> &'static [Service] {
    match release_app {
        "assistant" => &[Service::Assistant, Service::Inbox, Service::Settings],
        "inbox" => &[Service::Inbox],
        "library" => &[Service::Library],
        "marketplace" => &[Service::Catalog],
        "people" => &[Service::Contacts, Service::Profile],
        "system" => &[Service::Settings],
        "wallet" | "wallet-walletconnect" => &[Service::Wallet],
        _ => &[],
    }
}

/// The saved record that an app of Home's own release has from the start: the
/// conversations are Assistant's own, as they were its page's. Every other app
/// asks the person for them.
pub(crate) fn record_from_the_start(release_app: &str) -> Option<&'static str> {
    (release_app == "assistant").then_some(crate::provider_resource::ASSISTANT_WORKSPACE)
}

/// The service of Home that only the Wallet of its own release and its
/// WalletConnect app are answered by.
pub(crate) fn is_wallet_service(resource: &str) -> bool {
    let name = elastos_compute::providers::screen::words::Service::Wallet.resource();
    canonicalize_resource_uri(resource) == canonicalize_resource_uri(&name)
}

/// Takes the wallet service out of the ceiling of every app that is not one of
/// Home's own wallet apps.
pub(crate) fn wallet_only_own(
    ceiling: &mut Vec<elastos_common::AuthorityBound>,
    name: &str,
    own: bool,
) {
    if !own || !services_from_the_start(name).contains(&Service::Wallet) {
        ceiling.retain(|bound| !is_wallet_service(&bound.resource));
    }
}

/// The app of Home's own release that a wallet operation belongs to.
#[cfg(unix)]
pub(crate) fn wallet_app_of(operation: &str) -> &'static str {
    match operation.starts_with("phone-") {
        true => "wallet-walletconnect",
        false => "wallet",
    }
}

/// The app of Home's own release that this call of the wallet service belongs to.
#[cfg(unix)]
pub(crate) fn wallet_app_for(call: &crate::api::home_door::HomeCall) -> &'static str {
    match call {
        crate::api::home_door::HomeCall::Service(call) => wallet_app_of(&call.operation),
        _ => "wallet",
    }
}

/// The name of a person's own folder below `localhost://Users/`. It also names
/// a person who has no Profile.
pub(crate) fn folder_of(dir: Option<&Path>, principal_id: &str) -> Option<String> {
    let root = crate::auth::principal_stored_localhost_root(dir, principal_id).ok()?;
    root.strip_prefix("localhost://Users/").map(str::to_owned)
}

/// Whose an app's request is to see and to answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Belongs<'a> {
    /// To the person whose app asks.
    Asker,
    /// To the person whose folder this is, by the folder's name.
    Folder(&'a str),
    /// To nobody: it reaches into the folders of more than one person.
    Nobody,
    /// To the administrators of this Home.
    Home,
}

/// Decides that for `asked`. The files of a person are theirs alone, also when
/// the app that asks for them was opened by somebody else. In Assistant and in
/// Library an app acts for the person who opened it, so they answer for that.
pub(crate) fn belongs(asked: &str) -> Belongs<'_> {
    if only_about_the_person(asked).is_some() || command_set::is_about_people(asked) {
        return Belongs::Asker;
    }
    let mut parts = ["localhost://", "elastos://"]
        .into_iter()
        .find_map(|scheme| asked.strip_prefix(scheme))
        .unwrap_or(asked)
        .split('/')
        .filter(|part| !matches!(*part, "" | "."));
    match parts.next() {
        Some("Users") => {}
        // One of Home's own services, as this person has it. See the list in
        // docs/UI_V03.md.
        Some("assistant" | "object" | "home") => return Belongs::Asker,
        _ => return Belongs::Home,
    }
    match parts.next() {
        // A session that runs for nobody has no such folder.
        Some("self") if parts.all(|part| part != "..") => Belongs::Asker,
        Some(folder) if !matches!(folder, "*" | "..") && parts.all(|part| part != "..") => {
            Belongs::Folder(folder)
        }
        _ => Belongs::Nobody,
    }
}

/// Whether `text` has an address in it that belongs to somebody other than the
/// person whose folder is `own`. An address that names nobody, such as `self`,
/// counts as somebody else's, because nobody can say whose it was.
pub(crate) fn tells_of_somebody_else(text: &str, own: Option<&str>) -> bool {
    text.match_indices("localhost://").any(|(at, _)| {
        // A name may have spaces. The folder ends at the first slash after it.
        match belongs(&text[at..]) {
            Belongs::Home => false,
            Belongs::Folder(folder) => own != Some(folder),
            Belongs::Asker | Belongs::Nobody => true,
        }
    })
}

/// Why an app cannot ask for this. A request that reaches into the folders of
/// several people has nobody who could answer it for all of them. A right on
/// that list has one name and one action, so that the person always reads it as
/// what it is. The question is put to them, so there has to be somebody with an
/// identity.
pub(crate) fn why_it_cannot_ask(
    resource: &str,
    action: Action,
    did: Option<&str>,
) -> Option<&'static str> {
    if belongs(resource) == Belongs::Nobody {
        return Some("an app can ask for the folder of one person only, not for several at once");
    }
    if let Some(service) = home_service(resource) {
        // The person reads which service it is and what the app may do there.
        let exact = resource == service.resource();
        if !exact || !matches!(action, Action::Read | Action::Write) {
            return Some("a service of Home is asked for by its exact name, to read or to write");
        }
        if !service.needs_a_right() {
            return Some(
                "this service belongs to one app of Home, and no other app can ask for it",
            );
        }
        return None;
    }
    let exact = match command_set::is_about_people(resource) {
        true => command_set::Reach::named(resource).is_some() && action == Action::Message,
        false => {
            let (name, only) = only_about_the_person(resource)?;
            canonicalize_resource_uri(resource) == name && action == only
        }
    };
    if !exact {
        return Some("a right that is only about the person is asked by its exact name and action");
    }
    did.is_none()
        .then_some("this app runs for nobody with a public identity")
}

/// An agent is told its own identity and never the person's. It cannot ask for
/// what is only about a person, so no yes can give it that by mistake.
pub(crate) fn why_an_agent_cannot_ask(
    principal: Option<&str>,
    resource: &str,
) -> Option<&'static str> {
    let agent = principal.is_some_and(|id| crate::auth::validate_agent_id(id).is_ok());
    if agent && home_service(resource).is_some() {
        return Some("an agent cannot ask for one of Home's services");
    }
    let about_a_person =
        only_about_the_person(resource).is_some() || command_set::is_about_people(resource);
    (agent && about_a_person).then_some(match is_the_question(resource) {
        true => "an agent knows its own identity and cannot ask for the person's",
        false => "an agent cannot ask for what is only about a person",
    })
}

/// Every other way to write "who are you?" that a grant would still answer.
#[cfg(test)]
pub(crate) fn odd_spellings() -> Vec<String> {
    odd_spellings_of(["people", "self", "identity"])
}

/// Every other way to write a right that a grant would still answer:
/// spare slashes and dots at every place, and a star after every part. The
/// function that checks a grant says which of them count.
#[cfg(test)]
fn odd_spellings_of(parts: [&str; 3]) -> Vec<String> {
    let name = parts.join("/");
    let mut found = std::collections::BTreeSet::new();
    for scheme in ["localhost://", "elastos://"] {
        for kept in 0..=parts.len() {
            let mut written = parts[..kept].to_vec();
            if kept < parts.len() {
                written.push("*");
            }
            for spare in ["", ".", "./.", "/"] {
                for at in 0..=written.len() {
                    let mut odd = written.clone();
                    odd.insert(at, spare);
                    found.insert(format!("{scheme}{}", odd.join("/")));
                }
            }
            found.insert(format!("{scheme}{}", written.join("/")));
        }
    }
    found
        .into_iter()
        .filter(|odd| {
            let exact = ["localhost://", "elastos://"].map(|scheme| format!("{scheme}{name}"));
            covers(odd, &exact[0]) && !exact.contains(odd)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::PERSON_IDENTITY_URI;
    use super::{covers, odd_spellings, odd_spellings_of, why_it_cannot_ask, Action};

    #[test]
    fn a_text_with_an_address_of_somebody_else_is_found() {
        use super::tells_of_somebody_else as tells;
        let anna = Some("anna");
        assert!(!tells(
            "Storage access failed — read localhost://Users/anna/a b.txt",
            anna
        ));
        assert!(!tells("Runtime started (3.0.0)", anna));
        assert!(!tells("denied localhost://ElastOS/System/x", anna));
        for text in [
            "Storage access failed — read localhost://Users/ben/my diary.txt",
            "denied localhost://Users/anna/x and localhost://Users/ben/y",
            "denied localhost://Users/self/x",
            "denied localhost://Users/anna/../ben/x",
            "denied localhost://Users/*",
            "denied localhost://Users/annabel/x",
        ] {
            assert!(tells(text, anna), "{text}");
        }
        assert!(tells("denied localhost://Users/anna/x", None));
    }

    #[test]
    fn a_persons_messages_have_one_name_and_one_action_each() {
        let person = Some("did:key:person");
        for verb in ["send", "next_event"] {
            let exact = format!("elastos://messaging/inbox/{verb}");
            assert_eq!(why_it_cannot_ask(&exact, Action::Message, person), None);
            let nobody = why_it_cannot_ask(&exact, Action::Message, None).unwrap();
            assert!(nobody.contains("nobody"), "{nobody}");
            for other in [Action::Read, Action::Write, Action::Execute, Action::Admin] {
                assert!(why_it_cannot_ask(&exact, other, person).is_some());
            }
            let mut odd = odd_spellings_of(["messaging", "inbox", verb]);
            // A blockchain or another person is never named with this word.
            odd.push(format!("localhost://messaging/inbox/{verb}"));
            for named in [
                "elastos://messaging/*".to_string(),
                "elastos://messaging/inbox/*".to_string(),
                format!("elastos://messaging/inbox/{verb}/"),
                format!("elastos://messaging/./inbox/{verb}"),
                format!("localhost://messaging//inbox/{verb}"),
            ] {
                assert!(odd.contains(&named), "{named} is not covered");
            }
            for odd in odd {
                let refused = why_it_cannot_ask(&odd, Action::Message, person)
                    .unwrap_or_else(|| panic!("{odd} is let through"));
                assert!(refused.contains("exact name"), "{odd}: {refused}");
            }
        }
    }

    /// The rights of the command set, while it is on: one name for one service
    /// and one person, `message` as the only action, and only for somebody who
    /// has a public identity. Off, the same names say nothing.
    #[cfg(unix)]
    #[test]
    fn a_right_to_reach_somebody_has_one_name_and_one_action() {
        use super::{belongs, command_set, why_an_agent_cannot_ask, Belongs};
        use crate::collaboration_direct_messages::commands::tests::alone;
        let name = "a_right_to_reach_somebody_has_one_name_and_one_action";
        if !alone(module_path!(), name) {
            return;
        }
        let person = Some("did:key:person");
        let agent = Some("agent:v2:0123456789abcdef0123456789abcdef");
        let exact = [
            "elastos://voicecall:self",
            "elastos://email:did:key:z6MkAnn",
            "elastos://streaming:did:key:z6MkAnn",
        ];
        for uri in exact {
            assert!(belongs(uri) == Belongs::Home, "{uri}");
            assert_eq!(why_an_agent_cannot_ask(agent, uri), None);
        }
        command_set::turn_on();
        for uri in exact {
            assert!(belongs(uri) == Belongs::Asker, "{uri}");
            assert_eq!(why_it_cannot_ask(uri, Action::Message, person), None);
            assert!(why_it_cannot_ask(uri, Action::Message, None).is_some());
            assert!(why_it_cannot_ask(uri, Action::Read, person).is_some());
            assert!(why_an_agent_cannot_ask(agent, uri).is_some());
            assert_eq!(why_an_agent_cannot_ask(Some("person:a"), uri), None);
        }
        for odd in [
            "elastos://voicecall:*",
            "elastos://voicecall:did:key:*",
            "elastos://VoiceCall:self",
            "elastos://./voicecall:self",
            "localhost://voicecall:self",
        ] {
            let why = why_it_cannot_ask(odd, Action::Message, person);
            assert!(why.is_some(), "{odd}");
        }
    }

    #[test]
    fn a_right_between_two_peoples_apps_is_for_one_service_by_its_one_name() {
        use super::{connection_right, connection_words, only_about_the_person};
        let person = Some("did:key:person");
        for part in ["ask", "answer"] {
            let exact = format!("elastos://connections/{part}/chess.example");
            assert_eq!(why_it_cannot_ask(&exact, Action::Message, person), None);
            let nobody = why_it_cannot_ask(&exact, Action::Message, None).unwrap();
            assert!(nobody.contains("nobody"), "{nobody}");
            assert!(why_it_cannot_ask(&exact, Action::Read, person).is_some());
            let words = connection_words(&exact).unwrap();
            assert!(words.contains("your contacts") && words.contains("chess.example"));
            for odd in [
                format!("localhost://connections/{part}/chess.example"),
                format!("elastos://connections/{part}/*"),
                format!("elastos://connections/{part}/chess.example/"),
                format!("elastos://connections//{part}/chess.example"),
                format!("elastos://./connections/{part}/chess.example"),
                format!("elastos://Connections/{part}/chess.example"),
                format!("elastos://connections/{part}/Chess"),
                format!("elastos://connections/{part}/a b"),
                format!("elastos://connections/{part}/-a"),
                format!("elastos://connections/{part}/a..b"),
                format!("elastos://connections/{part}/{}", "a".repeat(65)),
                format!("elastos://connections/{part}/"),
            ] {
                assert!(connection_right(&odd).is_none(), "{odd}");
                assert_eq!(connection_words(&odd), None, "{odd}");
                let refused = why_it_cannot_ask(&odd, Action::Message, person)
                    .unwrap_or_else(|| panic!("{odd} is let through"));
                assert!(refused.contains("exact name"), "{odd}: {refused}");
            }
        }
        for all in ["elastos://connections/*", "elastos://connections"] {
            assert!(
                why_it_cannot_ask(all, Action::Message, person).is_some(),
                "{all}"
            );
        }
        assert!(only_about_the_person("elastos://connectionsx/ask/a").is_none());
    }

    #[test]
    fn the_question_has_one_name_and_one_action() {
        let person = Some("did:key:person");
        for exact in [
            "localhost://people/self/identity",
            "elastos://people/self/identity",
        ] {
            assert_eq!(why_it_cannot_ask(exact, Action::Read, person), None);
            let nobody = why_it_cannot_ask(exact, Action::Read, None).unwrap();
            assert!(nobody.contains("nobody"), "{nobody}");
            for other in [Action::Write, Action::Execute, Action::Admin] {
                let refused = why_it_cannot_ask(exact, other, person).unwrap();
                assert!(refused.contains("exact name and action"), "{other}");
            }
        }
        let odd = odd_spellings();
        for named in [
            "elastos:///people/self/identity",
            "elastos://./people/*",
            "localhost://people/self/identity/",
        ] {
            assert!(odd.iter().any(|it| it == named), "{named} is not covered");
        }
        // A star over everything is about files and answers for no service.
        for all in ["elastos://*", "elastos:///*", "localhost://./*"] {
            assert!(!covers(all, PERSON_IDENTITY_URI), "{all}");
        }
        for odd in odd {
            for did in [person, None] {
                let refused = why_it_cannot_ask(&odd, Action::Read, did)
                    .unwrap_or_else(|| panic!("{odd} is let through"));
                assert!(refused.contains("exact name"), "{odd}: {refused}");
            }
        }
        for several in ["localhost://Users/*", "elastos://Users//./*"] {
            for did in [person, None] {
                let refused = why_it_cannot_ask(several, Action::Read, did).unwrap();
                assert!(refused.contains("one person only"), "{several}: {refused}");
            }
        }
        for unrelated in [
            "localhost://people/self/identity/more",
            "localhost://Users/a11ce/Documents/*",
            "elastos://people",
            "elastos://content/*",
            "localhost://Users/self/Documents/*",
        ] {
            let free = why_it_cannot_ask(unrelated, Action::Read, None);
            assert_eq!(free, None, "{unrelated}");
        }
    }

    /// A service of Home is about the person who opened the app. They read
    /// which one it is, so it is asked for by its own name, for one of two
    /// things, and never by an agent.
    #[test]
    fn a_service_of_home_is_asked_for_by_its_own_name() {
        use super::{belongs, home_service, why_an_agent_cannot_ask, Belongs, Service};
        use elastos_common::localhost::{canonical_resource_name, HOME_SERVICE_NAMES};
        assert_eq!(Service::ALL.map(Service::name), HOME_SERVICE_NAMES);
        for service in Service::ALL {
            let exact = service.resource();
            assert_eq!(exact, format!("elastos://home/{}", service.name()));
            // Home's bridge brings every name to its one spelling first.
            assert_eq!(canonical_resource_name(&exact).unwrap(), exact);
            assert_eq!(home_service(&exact), Some(service));
            assert!(matches!(belongs(&exact), Belongs::Asker), "{exact}");
            for action in [Action::Read, Action::Write] {
                let refused = why_it_cannot_ask(&exact, action, None);
                match service.needs_a_right() {
                    true => assert_eq!(refused, None, "{exact}"),
                    // Nobody can give it, so nobody is asked.
                    false => assert!(refused.unwrap().contains("belongs to one app"), "{exact}"),
                }
            }
            for other in [Action::Execute, Action::Admin, Action::Delete] {
                assert!(why_it_cannot_ask(&exact, other, None).is_some());
            }
            for odd in [
                format!("{exact}/"),
                exact.replace("home/", "home//"),
                exact.replace("home/", "./home/"),
                exact.replace("elastos://", "localhost://"),
            ] {
                if home_service(&odd).is_some() {
                    let refused = why_it_cannot_ask(&odd, Action::Read, None);
                    assert!(refused.unwrap().contains("exact name"), "{odd}");
                }
            }
            let agent = "agent:v2:0123456789abcdef0123456789abcdef";
            assert!(why_an_agent_cannot_ask(Some(agent), &exact).is_some());
            assert!(why_an_agent_cannot_ask(Some("person:a"), &exact).is_none());
        }
        for several in [
            "elastos://home/*",
            "elastos://home/./*",
            "elastos://./home//*",
        ] {
            assert!(why_it_cannot_ask(several, Action::Read, None).is_some());
        }
        // Everything is not a service: the door asks for the exact name.
        for all in [
            "elastos://*",
            "elastos:///*",
            "elastos://./*",
            "localhost://*",
        ] {
            assert_eq!(home_service(all), None, "{all}");
        }
        for other in ["elastos://homes/contacts", "elastos://home/contacts/ann"] {
            assert_eq!(home_service(other), None, "{other}");
        }
    }
}
