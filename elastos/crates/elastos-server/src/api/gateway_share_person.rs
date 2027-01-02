//! Home's side of "Share with one person".
//!
//! The person presses a face in Home's own sheet. The file goes to that
//! contact as a message, and only that contact's Home gets it from this one.
//! An app can ask Home to open the sheet and nothing more: every route here
//! takes the authority of Home, never the token of an app.
//!
//! The functions without `State` are for a service of Home that answers a
//! sealed app. They ask for the person whom the caller has checked.

use super::*;
use crate::collaboration_contact_store::CollaborationAcceptedContact;
use crate::collaboration_direct_messages::{
    DirectApiError, DirectDeliveryStatus, DirectSendAuthority, DirectSendIntent,
};
use crate::library::person_share::{self, FileToShare, PersonShare, SharedFile};
use crate::object_store::LibraryContext;
use serde_json::{json, Value};

const SCHEMA: &str = "elastos.home.share-file/v1";
/// The most a person writes beside a file, in characters.
const MOST_NOTE: usize = 2_000;
const NO_NAME_YET: &str = say!("server.choose_your_name_in_people_first_then_you_can");
const NOT_CONNECTED: &str = say!("server.this_home_is_not_connected_you_can_share_when_it_is");
const NOT_READY: &str = say!("server.sharing_isnt_available_right_now_try_again_2");

/// Why Home did not do it, in words for the person.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::api) struct ShareRefusal {
    pub code: String,
    pub said: String,
}

impl ShareRefusal {
    fn new(code: &str, said: impl Into<String>) -> Self {
        let (code, said) = (code.to_string(), said.into());
        Self { code, said }
    }

    fn status(&self) -> StatusCode {
        match self.code.as_str() {
            "too_large" => StatusCode::PAYLOAD_TOO_LARGE,
            "stale_revision" | "withdrawn" | "too_many_shares" | "no_profile" | "for_everybody" => {
                StatusCode::CONFLICT
            }
            "not_found" | "not_a_contact" => StatusCode::NOT_FOUND,
            "unavailable" => StatusCode::SERVICE_UNAVAILABLE,
            "failed" | "not_sent" => StatusCode::INTERNAL_SERVER_ERROR,
            _ => StatusCode::BAD_REQUEST,
        }
    }
}

impl From<anyhow::Error> for ShareRefusal {
    fn from(error: anyhow::Error) -> Self {
        let Some(refusal) = crate::library::find_library_refusal(&error) else {
            tracing::warn!("share with one person: {error:#}");
            return Self::new("failed", say!("server.home_could_not_do_this_try_again"));
        };
        let said = match (refusal.code, refusal.reason) {
            ("too_large", _) => say!("server.this_file_is_too_large_to_share_files_up_to_8"),
            ("empty_file", _) => say!("server.empty_files_cant_be_shared"),
            ("stale_revision", _) => {
                say!("server.this_file_changed_a_moment_ago_look_at_it_and")
            }
            ("not_found", _) => say!("server.this_file_is_no_longer_in_your_library"),
            ("withdrawn", _) => say!("server.you_stopped_sharing_this_file_in_the_meantime"),
            ("too_many_shares", _) => {
                say!("server.you_share_very_many_files_with_single_people")
            }
            ("for_everybody", _) => {
                say!("server.this_home_gives_its_files_to_everybody_so_it")
            }
            ("unavailable", _) => NOT_READY,
            ("unsupported", Some("folder")) => say!("server.folders_cant_be_shared"),
            ("unsupported", Some("protected")) => say!("server.protected_files_cant_be_shared"),
            _ => say!("server.this_file_cant_be_shared_from_here"),
        };
        Self::new(refusal.code, said)
    }
}

/// What a person sends, as Home's sheet gives it.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::api) struct ShareWithPerson {
    pub request_id: String,
    pub uri: String,
    #[serde(default)]
    pub revision: Option<String>,
    /// The `id` of a contact from the list of people.
    pub person: String,
    #[serde(default)]
    pub note: String,
}

/// The contacts of the person who is signed in, and what a message needs.
struct Sender {
    context: HomeLaunchTokenContext,
    service: crate::collaboration_discovery_runtime::CollaborationDiscoveryService,
    authority: gateway_home_system::ConfiguredContactAuthority,
    contacts: Vec<CollaborationAcceptedContact>,
}

impl Sender {
    async fn load(
        state: &GatewayState,
        context: &HomeLaunchTokenContext,
    ) -> Result<Self, ShareRefusal> {
        let Some(service) = state.collaboration_discovery_service.clone() else {
            return Err(ShareRefusal::new("unavailable", NOT_CONNECTED));
        };
        let (data_dir, context) = (state.data_dir.clone(), context.clone());
        let loaded = tokio::task::spawn_blocking(move || {
            let authority = gateway_home_system::load_configured_contact_authority_for_context(
                &data_dir,
                &context,
                Some(&service),
            )?;
            let Some(authority) = authority else {
                return Ok(None);
            };
            let contacts = authority.store.snapshot()?.contacts().to_vec();
            anyhow::Ok(Some(Self {
                context,
                service,
                authority,
                contacts,
            }))
        });
        let loaded = loaded.await.map_err(anyhow::Error::from)??;
        // Nobody has contacts before they have a name.
        loaded.ok_or_else(|| ShareRefusal::new("no_profile", NO_NAME_YET))
    }

    /// The contacts, or why Home cannot name any. Who has a file is shown
    /// either way, so that a person can always take it back.
    async fn contacts(
        state: &GatewayState,
        context: &HomeLaunchTokenContext,
    ) -> Result<Vec<CollaborationAcceptedContact>, ShareRefusal> {
        Self::load(state, context)
            .await
            .map(|sender| sender.contacts)
    }

    fn contact(&self, person: &str) -> Option<&CollaborationAcceptedContact> {
        // An app names a contact by the id that Home gives it.
        (self.contacts.iter()).find(|contact| {
            let did = contact.remote_profile_did();
            did == person || gateway_home_runtime::home_people_contact_id(did) == person
        })
    }

    /// Sends one text to this contact. A message that Home has kept goes on
    /// its way later, so it counts as sent.
    async fn send(
        &self,
        contact: &CollaborationAcceptedContact,
        request_id: &str,
        text: &str,
    ) -> Result<DirectDeliveryStatus, DirectApiError> {
        let now = now_ts();
        let messages = self.service.direct_message_service();
        let authority = DirectSendAuthority {
            contact_store: self.authority.store.clone(),
            profile: self.authority.profile.clone(),
            session_id: self.context.session_id(),
            proof_binding_id: self.context.proof_binding_id(),
            grant_id: self.context.grant_id(),
            authority_app: HOME_CAPSULE_ID,
        };
        let intent = DirectSendIntent {
            request_id,
            conversation_id: contact.conversation_id(),
            text,
            retry_existing: false,
            now,
        };
        let sent = messages.send_text_authorized(authority, intent).await;
        let Err(error) = sent else {
            return sent;
        };
        let kept = messages.newest_message_summaries(
            self.authority.store.as_ref(),
            &self.authority.profile,
            contact.conversation_id(),
            0,
            now,
        );
        let kept = kept.unwrap_or_default().into_iter().any(|message| {
            message.request_id.as_deref() == Some(request_id) && message.text == text
        });
        match kept {
            true => Ok(DirectDeliveryStatus::Pending),
            false => Err(error),
        }
    }
}

fn library<'a>(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
) -> Result<LibraryContext<'a>, ShareRefusal> {
    Ok(LibraryContext::existing(
        &state.data_dir,
        context.principal_id(),
    )?)
}

/// The people to choose from, by name. A name that two of them have comes with
/// the end of the public ID, so that nobody takes one for the other.
fn people(contacts: &[CollaborationAcceptedContact]) -> Vec<Value> {
    let mut people: Vec<_> = contacts.iter().collect();
    people.sort_by_key(|contact| {
        let name = contact.remote_display_name().to_lowercase();
        (name, contact.remote_profile_did().to_string())
    });
    let named = |name: &str| {
        let same = |contact: &&CollaborationAcceptedContact| {
            contact.remote_display_name().trim().to_lowercase() == name.trim().to_lowercase()
        };
        contacts.iter().filter(same).count()
    };
    let one = |contact: &CollaborationAcceptedContact| {
        let (id, name) = (contact.remote_profile_did(), contact.remote_display_name());
        let told_apart = match (contact.remote_handle(), named(name) > 1) {
            (_, true) => Some(format!("…{}", &id[id.len().saturating_sub(6)..])),
            (Some(handle), false) => Some(handle.to_string()),
            (None, false) => None,
        };
        json!({ "id": id, "name": name, "mark": told_apart })
    };
    people.into_iter().map(one).collect()
}

/// Who can open one file, one line for each person: the name as it is now, and
/// what they have.
fn access(
    shares: &[PersonShare],
    contacts: Option<&[CollaborationAcceptedContact]>,
    revision: Option<&str>,
) -> Vec<Value> {
    let mut seen = std::collections::BTreeSet::new();
    let first = shares.iter().filter(|share| seen.insert(&share.person));
    first
        .map(|share| {
            let contact = contacts.map(|contacts| {
                (contacts.iter()).find(|contact| contact.remote_profile_did() == share.person)
            });
            let now = contact.flatten().map(|it| it.remote_display_name());
            json!({
                "id": share.person,
                "name": now.unwrap_or(&share.person_name),
                "since": share.shared_at,
                // The newest share comes first, so this is about the newest version.
                "earlier_version": revision.is_some_and(|revision| revision != share.revision),
                // Somebody who is no contact any more gets nothing from here.
                "contact": contact.map(|contact| contact.is_some()),
            })
        })
        .collect()
}

fn all_contacts(contacts: Option<&[CollaborationAcceptedContact]>) -> Value {
    json!({ "contacts": contacts.unwrap_or_default().len() })
}

/// What Home's sheet shows of one file: the file, the people to choose from,
/// and who can open it now.
pub(in crate::api) async fn look(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
    uri: &str,
) -> Result<Value, ShareRefusal> {
    let contacts = Sender::contacts(state, context).await;
    let known = contacts.as_deref().ok();
    let (data_dir, principal) = (state.data_dir.clone(), context.principal_id().to_string());
    let asked = uri.to_string();
    let read = tokio::task::spawn_blocking(move || {
        let library = LibraryContext::existing(&data_dir, &principal)?;
        let asked = person_share::object_uri(&library, &asked)?;
        let file = person_share::file_to_share(&data_dir, &library, &asked);
        let shares = person_share::of_file(&data_dir, &library, &asked)?;
        let everyone = crate::library::shared_with_contacts(&data_dir, &library, &asked);
        anyhow::Ok((file, shares, everyone))
    });
    let (file, shares, everyone) = read.await.map_err(anyhow::Error::from)??;
    let revision = file.as_ref().ok().map(|file| file.revision.clone());
    let access = access(&shares, known, revision.as_deref());
    let mut answer = json!({
        "schema": SCHEMA,
        "people": people(known.unwrap_or_default()),
        "access": access,
        "everyone": everyone.then(|| all_contacts(known)),
    });
    match file {
        Ok(FileToShare {
            uri,
            name,
            size_bytes,
            mime,
            revision,
        }) => {
            answer["file"] = json!({
                "uri": uri, "name": name, "size_bytes": size_bytes, "mime": mime,
                "revision": revision,
            });
            if let Err(nobody) = &contacts {
                answer["cannot"] = json!(nobody.said);
            }
        }
        // It cannot be shared, but what was shared before still ends here.
        Err(error) => {
            let refusal = ShareRefusal::from(error);
            if shares.is_empty() && !everyone {
                return Err(refusal);
            }
            let name = uri.rsplit('/').next().unwrap_or_default();
            answer["file"] = json!({ "uri": uri, "name": name });
            answer["cannot"] = json!(refusal.said);
        }
    }
    Ok(answer)
}

/// Shares one file with one contact and sends it as a message.
pub(in crate::api) async fn send(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
    asked: ShareWithPerson,
) -> Result<Value, ShareRefusal> {
    let note = asked.note.trim();
    let request_ok = (8..=80).contains(&asked.request_id.len())
        && (asked.request_id.bytes())
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-');
    if !request_ok || note.chars().count() > MOST_NOTE {
        return Err(ShareRefusal::new(
            "invalid_request",
            say!("server.your_message_is_too_long_send_it_in_chat"),
        ));
    }
    let Some(registry) = state.provider_registry.clone() else {
        return Err(ShareRefusal::new("unavailable", NOT_READY));
    };
    let sender = Sender::load(state, context).await?;
    let Some(contact) = sender.contact(&asked.person).cloned() else {
        return Err(ShareRefusal::new(
            "not_a_contact",
            say!("server.this_person_is_not_one_of_your_contacts_any"),
        ));
    };
    let library = library(state, context)?;
    let new = person_share::NewShare {
        request_id: &asked.request_id,
        uri: &asked.uri,
        if_revision: asked.revision.as_deref(),
        person: contact.remote_profile_did(),
        person_name: contact.remote_display_name(),
    };
    let (share, made) = person_share::share(&state.data_dir, &registry, &library, new).await?;
    // The right is there before the message: whoever reads it can open the file.
    let (post, _) = gateway_room::file_post(&share.name, share.size_bytes, &share.cid);
    let request_id = format!("share:{}:file", asked.request_id);
    let arrived = match sender.send(&contact, &request_id, &post).await {
        Ok(status) => status == DirectDeliveryStatus::ReceiptSettled,
        Err(error) => {
            tracing::warn!(%error, "share with one person: the message was not kept");
            // Without the message nobody would know of it, so nobody can open it.
            let said = if made {
                person_share::undo(&state.data_dir, &registry, &library, &share).await?;
                say!("server.home_could_not_send_this_file_so_it_is_not")
            } else {
                say!("server.home_could_not_send_this_file_try_again")
            };
            return Err(ShareRefusal::new("not_sent", said));
        }
    };
    let note_sent = match note {
        "" => Value::Null,
        note => {
            let request_id = format!("share:{}:note", asked.request_id);
            json!(sender.send(&contact, &request_id, note).await.is_ok())
        }
    };
    Ok(json!({
        "schema": SCHEMA,
        "name": contact.remote_display_name(),
        "conversation": contact.conversation_id(),
        "arrived": arrived,
        "note_sent": note_sent,
    }))
}

/// Takes one file back from one person, or (`person` is `None`) from all
/// contacts, for whom it was shared as a whole.
pub(in crate::api) async fn stop(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
    uri: &str,
    person: Option<&str>,
) -> Result<(), ShareRefusal> {
    let Some(registry) = state.provider_registry.clone() else {
        return Err(ShareRefusal::new("unavailable", NOT_READY));
    };
    let library = library(state, context)?;
    let uri = &person_share::object_uri(&library, uri)?;
    match person {
        Some(person) => {
            person_share::stop(&state.data_dir, &registry, &library, uri, person).await?;
        }
        None => {
            crate::library::stop_sharing_one_with_contacts(
                &state.data_dir,
                registry,
                &library,
                uri,
            )
            .await?;
        }
    }
    Ok(())
}

/// Every file of this person that somebody else can open, and who that is.
pub(in crate::api) async fn everything(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
) -> Result<Value, ShareRefusal> {
    let contacts = Sender::contacts(state, context).await;
    let known = contacts.as_deref().ok();
    let (data_dir, principal) = (state.data_dir.clone(), context.principal_id().to_string());
    let read = tokio::task::spawn_blocking(move || {
        let library = LibraryContext::existing(&data_dir, &principal)?;
        person_share::everything_shared(&data_dir, &library)
    });
    let files = read.await.map_err(anyhow::Error::from)??;
    let line = |file: &SharedFile| {
        json!({
            "uri": file.uri, "name": file.name, "size_bytes": file.size_bytes,
            "here": file.here, "since": file.shared_at,
            "everyone": file.for_all_contacts.then(|| all_contacts(known)),
            "access": access(&file.people, known, None),
        })
    };
    let files: Vec<_> = files.iter().map(line).collect();
    Ok(json!({ "schema": SCHEMA, "files": files }))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ShareLookRequest {
    uri: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ShareStopRequest {
    uri: String,
    /// Left out: all contacts.
    #[serde(default)]
    person: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ShareListRequest {}

fn answered(done: Result<Value, ShareRefusal>) -> Response {
    match done {
        Ok(answer) => Json(answer).into_response(),
        Err(refusal) => {
            let body = json!({ "status": "error", "code": refusal.code, "message": refusal.said });
            (refusal.status(), Json(body)).into_response()
        }
    }
}

fn not_home(error: anyhow::Error) -> Response {
    (StatusCode::FORBIDDEN, error.to_string()).into_response()
}

pub(super) async fn home_share_file_look(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Json(asked): Json<ShareLookRequest>,
) -> Response {
    match require_home_token_context(&state.data_dir, &headers) {
        Ok(home) => answered(look(&state, &home, &asked.uri).await),
        Err(error) => not_home(error),
    }
}

pub(super) async fn home_share_file_send(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Json(asked): Json<ShareWithPerson>,
) -> Response {
    match require_home_token_context(&state.data_dir, &headers) {
        // Boxed: storing the copy makes this future large.
        Ok(home) => answered(Box::pin(send(&state, &home, asked)).await),
        Err(error) => not_home(error),
    }
}

pub(super) async fn home_share_file_stop(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Json(asked): Json<ShareStopRequest>,
) -> Response {
    let home = match require_home_token_context(&state.data_dir, &headers) {
        Ok(home) => home,
        Err(error) => return not_home(error),
    };
    let person = asked.person.as_deref();
    let stopped = Box::pin(stop(&state, &home, &asked.uri, person)).await;
    answered(stopped.map(|()| json!({ "schema": SCHEMA, "stopped": true })))
}

pub(super) async fn home_share_file_list(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Json(ShareListRequest {}): Json<ShareListRequest>,
) -> Response {
    match require_home_token_context(&state.data_dir, &headers) {
        Ok(home) => answered(everything(&state, &home).await),
        Err(error) => not_home(error),
    }
}
