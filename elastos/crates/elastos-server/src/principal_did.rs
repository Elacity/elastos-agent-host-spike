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

use elastos_common::localhost::{canonicalize_resource_uri, PERSON_IDENTITY_URI};
use elastos_runtime::auth::AuthSessionGrantV1;
use elastos_runtime::capability::{Action, ResourceId};

use crate::auth::{PrincipalKind, ResolvedPrincipalRoot};
use crate::collaboration_profile_authority as profile;

/// The person's identity, or `None` for a local device session and for a
/// person without a Profile.
fn of_person(dir: &Path, principal_id: &str) -> anyhow::Result<Option<String>> {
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
const ONLY_ABOUT_THE_PERSON: [(&str, Action); 3] = [
    (PERSON_IDENTITY_URI, Action::Read),
    (MESSAGING_SEND, Action::Message),
    (MESSAGING_NEXT_EVENT, Action::Message),
];

/// To send messages to a person's contacts in their name, and to receive the
/// messages that their contacts send.
pub(crate) const MESSAGING_SEND: &str = "elastos://messaging/inbox/send";
pub(crate) const MESSAGING_NEXT_EVENT: &str = "elastos://messaging/inbox/next_event";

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
pub(crate) fn only_about_the_person(asked: &str) -> Option<(&'static str, Action)> {
    ONLY_ABOUT_THE_PERSON
        .into_iter()
        .find(|(name, _)| covers(asked, name))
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
    if only_about_the_person(asked).is_some() {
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
        Some("assistant" | "object") => return Belongs::Asker,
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
    let (name, only) = only_about_the_person(resource)?;
    if canonicalize_resource_uri(resource) != name || action != only {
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
    (agent && only_about_the_person(resource).is_some()).then_some(
        match is_the_question(resource) {
            true => "an agent knows its own identity and cannot ask for the person's",
            false => "an agent cannot ask for what is only about a person",
        },
    )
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
}
