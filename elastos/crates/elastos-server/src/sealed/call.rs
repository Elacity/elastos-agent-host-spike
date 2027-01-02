//! A call from one person to another, sealed for the one it is meant for.
//!
//! The service that makes the call says who is meant ([`meant_for`]). Where the
//! call would leave this Home, the whole of it becomes a letter to that person:
//! which service, which operation, and every word. The other Home opens it with
//! that person's key, does what it says as if it had come unsealed, with the
//! same checks of who may send it, and seals the answer.

use std::collections::BTreeMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};

use serde_json::{json, Value};

use super::letter::{self, AnswerKey, Letter};
use super::NotForThisKey;
use crate::collaboration_contact_store::CollaborationContactStore;
use crate::collaboration_direct_messages as direct;
use crate::collaboration_profile_updates as profile;
use crate::collaboration_transport::SHARED_PROVIDER;
use crate::custody_surface as custody;
use custody::TARGET_COLLABORATION_CUSTODY as CUSTODY;
use direct::DIRECT_MESSAGE_PROVIDER_SCHEME as DIRECT;
use profile::PROFILE_UPDATE_PROVIDER_SCHEME as PROFILE;

/// The service another Home asks to open a sealed call, and its one operation.
pub(crate) const TARGET: &str = "sealed";
pub(crate) const OP: &str = "call";
pub(crate) const PURPOSE: &str = "call";

/// The services whose calls go from one person to another. No other call can
/// be inside a letter.
const FOR_A_PERSON: [&str; 3] = [DIRECT, PROFILE, CUSTODY];

/// The calls that only bring something, by service and operation. What they
/// are answered with is a receipt or a yes, and holds nothing that was said.
const DELIVERIES: [(&str, &str); 11] = [
    (DIRECT, direct::DIRECT_MESSAGE_PROVIDER_OP),
    (DIRECT, direct::DIRECT_REVOCATION_PROVIDER_OP),
    (DIRECT, direct::app_inbox::APP_DELIVER_OP),
    (DIRECT, direct::app_inbox::APP_READ_OP),
    (DIRECT, direct::app_inbox::APP_SHOWN_OP),
    (DIRECT, direct::receive::ABLE_OP),
    (DIRECT, direct::receive::FILE_PART_OP),
    (PROFILE, profile::PROFILE_UPDATE_PROVIDER_OP),
    (PROFILE, profile::RENEWAL_KEY_OP),
    (CUSTODY, custody::OP_COLLABORATION_CUSTODY_DELIVER),
    (SHARED_PROVIDER, "deliver"),
];

pub(crate) fn is_for_a_person(target: &str) -> bool {
    FOR_A_PERSON.contains(&target)
}

pub(crate) fn is_a_delivery(target: &str, operation: &str) -> bool {
    DELIVERIES.contains(&(target, operation))
}

tokio::task_local! {
    static PERSON: String;
}

/// Makes a call and says which person it is meant for, by their ID.
pub(crate) async fn meant_for<F: Future>(person_did: &str, call: F) -> F::Output {
    PERSON.scope(person_did.to_string(), call).await
}

/// The person that a signed message between two people is addressed to.
pub(crate) fn addressee(envelope: &[u8]) -> anyhow::Result<String> {
    let message: elastos_common::collaboration_protocol::SignedCollaborationMessage =
        serde_json::from_slice(envelope)?;
    Ok(message.payload.recipient.id)
}

/// Seals `message` for the person the running call is meant for, with the key
/// that `home` knows as theirs now: it differs from their ID after an exchange.
pub(crate) fn seal(home: &Path, message: &Value) -> anyhow::Result<(Value, AnswerKey)> {
    let person = PERSON
        .try_with(Clone::clone)
        .map_err(|_| anyhow::anyhow!("the call names no person to seal it for"))?;
    let key = crate::known_identity_keys::current_key(home, &person)?;
    let key = crate::crypto::decode_did_key(&key)?;
    let (letter, answer) = letter::seal(&key, PURPOSE, &serde_json::to_vec(message)?)?;
    let request = json!({
        "op": OP,
        "to": person,
        "letter": letter,
        "_runtime_invocation": {
            "schema": "elastos.provider.invocation/v1",
            "source": TARGET,
            "target": TARGET,
            "op": OP,
            "capability": format!("provider:{TARGET}->{TARGET}:{OP}"),
            "transport": "carrier-provider-plane",
            "transfer": "json",
            "carrier": null,
        },
    });
    Ok((request, answer))
}

/// What the other Home answered to a sealed call.
pub(crate) fn open_answer(reply: &Value, key: &AnswerKey) -> Result<Value, NotForThisKey> {
    let sealed = reply["answer"].as_str().ok_or(NotForThisKey)?;
    serde_json::from_slice(&key.open(sealed)?).map_err(|_| NotForThisKey)
}

/// Where a person of this Home keeps their key.
#[derive(Clone)]
struct Person {
    data_root: PathBuf,
    principal_id: String,
    localhost_root: String,
}

/// The people of this process's Homes who receive, by Home and ID. It grows
/// with the Profiles of this Home alone.
static PEOPLE: LazyLock<Mutex<BTreeMap<(PathBuf, String), Person>>> = LazyLock::new(Mutex::default);

/// This person receives here from now on. Whether they still may is asked for
/// every call, by the service that the call is for.
pub(crate) fn receives(store: &CollaborationContactStore) {
    let person = Person {
        data_root: store.data_root().to_path_buf(),
        principal_id: store.principal_id().to_string(),
        localhost_root: store.localhost_root().to_string(),
    };
    let home = crate::auth_state_files::home_key(store.data_root());
    let did = store.local_profile_did().to_string();
    let mut people = PEOPLE.lock().unwrap_or_else(|error| error.into_inner());
    people.insert((home, did), person);
}

/// Opens a letter for a person of the Home `home`. Nobody of that name and a
/// letter for somebody else look the same from outside.
pub(super) fn open_for(
    home: &Path,
    person_did: &str,
    purpose: &str,
    letter: &Letter,
) -> Result<(Vec<u8>, AnswerKey), NotForThisKey> {
    let place = (
        crate::auth_state_files::home_key(home),
        person_did.to_string(),
    );
    let person = PEOPLE
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .get(&place)
        .cloned()
        .ok_or(NotForThisKey)?;
    crate::collaboration_profile_authority::with_profile_key(
        &person.data_root,
        &person.principal_id,
        &person.localhost_root,
        |key| letter::open_as(key, purpose, letter),
    )
    .and_then(|opened| opened)
    .map_err(|error| {
        tracing::debug!(%error, "the key of the person a letter is for could not be read");
        NotForThisKey
    })?
}

/// Opens a call that another Home sealed for a person here.
pub(crate) fn open(home: &Path, request: &Value) -> Result<(Value, AnswerKey), NotForThisKey> {
    let person = request["to"].as_str().ok_or(NotForThisKey)?;
    let letter: Letter =
        serde_json::from_value(request["letter"].clone()).map_err(|_| NotForThisKey)?;
    let (message, answer) = open_for(home, person, PURPOSE, &letter)?;
    let message: Value = serde_json::from_slice(&message).map_err(|_| NotForThisKey)?;
    let target = message["target"].as_str().unwrap_or_default();
    if message["op"] != "provider_invoke" || !is_for_a_person(target) {
        return Err(NotForThisKey);
    }
    Ok((message, answer))
}
