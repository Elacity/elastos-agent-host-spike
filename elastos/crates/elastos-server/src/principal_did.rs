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

use elastos_runtime::auth::AuthSessionGrantV1;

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
    use elastos_common::localhost::{canonicalize_resource_uri, PERSON_IDENTITY_URI};
    canonicalize_resource_uri(resource) == PERSON_IDENTITY_URI
}

/// The rights that are only about the person an app runs for. That person
/// answers for them, and nobody else. A new right belongs to the
/// administrators until somebody puts it here on purpose.
/// BUS-2 adds its two, to send and to receive a person's messages.
const ONLY_ABOUT_THE_PERSON: [&str; 1] = [elastos_common::localhost::PERSON_IDENTITY_URI];

/// The right on that list that a grant for `asked` would answer. Every way to
/// write it counts, with a star, a dot or a spare slash too, because a grant
/// written like that answers it as well.
pub(crate) fn only_about_the_person(asked: &str) -> Option<&'static str> {
    use elastos_common::localhost::canonicalize_resource_uri as spelled;
    use elastos_runtime::capability::ResourceId;
    let asked = ResourceId::new(spelled(asked));
    ONLY_ABOUT_THE_PERSON
        .into_iter()
        .find(|name| ResourceId::new(spelled(name)).matches(&asked))
}

/// Why an app cannot ask for this. A right on that list has one name, so that
/// the person always reads it as what it is. The question is put to them, so
/// there has to be somebody with an identity.
pub(crate) fn why_it_cannot_ask(resource: &str, did: Option<&str>) -> Option<&'static str> {
    use elastos_common::localhost::canonicalize_resource_uri as spelled;
    let name = only_about_the_person(resource)?;
    if spelled(resource) != spelled(name) {
        return Some("a right that is only about the person is asked by its exact name");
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
    (agent && only_about_the_person(resource).is_some())
        .then_some("an agent knows its own identity and cannot ask for the person's")
}

/// The other ways to write "who are you?" that a grant would still answer.
#[cfg(test)]
pub(crate) const ODD_SPELLINGS: [&str; 7] = [
    "localhost://people/self/identity/",
    "localhost://people//self/identity",
    "localhost://people/./self/identity",
    "elastos://people/self/identity/",
    "localhost://people/self/*",
    "elastos://people/self/*",
    "localhost://people/*",
];

#[cfg(test)]
mod tests {
    use super::why_it_cannot_ask;

    #[test]
    fn the_question_has_one_name() {
        let person = Some("did:key:person");
        for exact in [
            "localhost://people/self/identity",
            "elastos://people/self/identity",
        ] {
            assert_eq!(why_it_cannot_ask(exact, person), None);
            assert!(why_it_cannot_ask(exact, None).unwrap().contains("nobody"));
        }
        for other in super::ODD_SPELLINGS {
            for did in [person, None] {
                let refused = why_it_cannot_ask(other, did).unwrap();
                assert!(refused.contains("exact name"), "{other}: {refused}");
            }
        }
        for unrelated in [
            "localhost://people/self/identity/more",
            "elastos://people",
            "elastos://content/*",
            "localhost://Users/self/Documents/*",
        ] {
            assert_eq!(why_it_cannot_ask(unrelated, None), None, "{unrelated}");
        }
    }
}
