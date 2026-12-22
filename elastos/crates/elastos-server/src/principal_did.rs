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

/// Whether `resource` is the right to know who the person is, in the
/// `localhost://` or the older `elastos://` spelling.
pub(crate) fn is_the_question(resource: &str) -> bool {
    use elastos_common::localhost::{canonicalize_resource_uri, PERSON_IDENTITY_URI};
    canonicalize_resource_uri(resource) == PERSON_IDENTITY_URI
}

/// Why that question cannot be asked: it is put to the person themself, so
/// there has to be one with an identity.
pub(crate) fn nobody_to_ask(resource: &str, did: Option<&str>) -> Option<&'static str> {
    (did.is_none() && is_the_question(resource))
        .then_some("this app runs for nobody with a public identity")
}
