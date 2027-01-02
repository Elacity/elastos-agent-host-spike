//! Home's services `contacts` and `profile`, for the apps that a person allowed
//! them. docs/UI_V03.md has the list of operations, what goes in and what comes
//! out.
//!
//! An answer comes from the same functions that Home's own routes use, so there
//! is one way to change a contact. No answer has a place, a token, a device or
//! the reason why something of Home itself did not work; that stays in its log.

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::{json, Value};

use super::gateway_home_runtime::home_people_contact_id;
use super::gateway_home_system as home;
use super::gateway_people_contacts as people;
use super::{GatewayState, HomeLaunchTokenContext, HomePeopleContactSummary};
use crate::collaboration_contact_store::{BlockRefusal, ContactStoreWrite};
use elastos_compute::providers::screen::words::{self, Kind, Refused, Service, Why};
use elastos_compute::providers::screen::Answered;

/// Rows of one answer, as many as an app may ask for at once.
const PART: usize = 200;
const ANSWER_MAX: usize = 1024 * 1024;
/// A name that somebody looks for.
const FIND_MAX: usize = 200;

type Answer = Answered<Value>;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Show {
    /// Everybody but the blocked.
    #[default]
    Everybody,
    Contacts,
    Blocked,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Part {
    show: Show,
    find: String,
    from: usize,
    max: Option<usize>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Nothing {}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Id {
    id: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Digits {
    id: String,
    digits: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Whom {
    id: String,
    /// Whom `who` named behind a number.
    #[serde(default)]
    person: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Name {
    name: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct On {
    on: bool,
}

fn read<T: DeserializeOwned>(operation: &str, params: Value) -> Answered<T> {
    let params = Some(params).filter(Value::is_object).unwrap_or_default();
    serde_json::from_value(params).map_err(|_| {
        let text = format!(
            say!("server.the_app_asked_for_operation_in_a_way_that"),
            operation = operation
        );
        Refused::new(Why::Invalid, text)
    })
}

/// One call of an app. `own` is Home's own People app: it alone sees requests,
/// ended contacts and blocked people, and it alone may block.
pub(in crate::api) async fn answer(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
    own: bool,
    service: Service,
    operation: &str,
    params: Value,
) -> Answer {
    // The list of operations is Home's one list for every service.
    let kind = words::operation(service, operation)?;
    if kind == Kind::Change && !state.keeps_reads(context) {
        return Err(Refused::new(
            Why::Denied,
            say!("server.guests_cannot_save_on_this_home"),
        ));
    }
    match (service, operation) {
        (Service::Contacts, "list") => {
            let part = read::<Part>(operation, params)?;
            contacts(&found(state, context).await?, &part, own)
        }
        (Service::Contacts, "nearby") => {
            let part = read::<Part>(operation, params)?;
            nearby(&found(state, context).await?, &part)
        }
        (Service::Contacts, "who") => who(state, context, read::<Id>(operation, params)?.id).await,
        (Service::Contacts, "add") => add(state, context, read::<Whom>(operation, params)?).await,
        (Service::Contacts, "ask") => {
            let id = read::<Id>(operation, params)?.id;
            let asked = home::people_discovery_request_for(state, context, &id).await;
            settled(asked, NOT_SENT).await?;
            Ok(json!({ "status": "requested", "message": say!("server.request_sent") }))
        }
        (Service::Contacts, "remove") => {
            let id = read::<Id>(operation, params)?.id;
            let removed = home::people_contact_remove_for(state, context.clone(), &id).await;
            settled(removed, NOT_DONE).await?;
            Ok(json!({ "message": say!("server.removed_from_people") }))
        }
        // Whoever may type them ends the hold on a contact, so an app of another
        // publisher may not.
        (Service::Contacts, "confirm") if !own => {
            let text = say!("server.only_homes_own_people_app_can_use_this");
            Err(Refused::new(Why::Denied, text))
        }
        (Service::Contacts, "confirm") => {
            let Digits { id, digits } = read(operation, params)?;
            let typed = people::people_contact_confirm_for(state, context, &id, &digits).await;
            let typed = settled(typed, NOT_DONE).await?;
            Ok(json!({ "message": plain(typed["message"].as_str().unwrap_or_default()) }))
        }
        (Service::Contacts, "refresh") => {
            read::<Nothing>(operation, params)?;
            let looked = home::people_discovery_refresh_for(state, context).await;
            settled(looked, NOT_DONE).await?;
            Ok(json!({ "message": "" }))
        }
        (Service::Contacts, "block" | "unblock") if !own => {
            let text = say!("server.only_homes_own_people_app_can_block_somebody");
            Err(Refused::new(Why::Denied, text))
        }
        (Service::Contacts, "block") => {
            block(state, context, read::<Id>(operation, params)?.id, true).await
        }
        (Service::Contacts, "unblock") => {
            block(state, context, read::<Id>(operation, params)?.id, false).await
        }
        (Service::Profile, "read") => {
            read::<Nothing>(operation, params)?;
            let mut answer = profile(&found(state, context).await?);
            if own {
                // Whether somebody finds this person without an invite.
                let shown = super::people_app::shown_in_community(state, context);
                answer["public"]["in_community"] = json!(shown);
                // Without this part a number means nothing here.
                if let Some(own) = super::people_app::own_number(state, context, true) {
                    answer["number"] = json!({ "known": own.known, "own": own.number });
                }
            }
            Ok(answer)
        }
        (Service::Profile, "rename") => {
            rename(state, context, read::<Name>(operation, params)?.name).await
        }
        (Service::Profile, "public") => {
            let on = read::<On>(operation, params)?.on;
            let changed = home::people_discovery_update_for(state, context, on).await;
            let now = settled(changed, NOT_DONE).await?;
            Ok(json!({
                "on": now["enabled"],
                "status": now["status"],
                "message": now["status_message"],
            }))
        }
        _ => Err(Refused::not_found(NOT_DONE)),
    }
}

const NOT_SENT: &str = say!("server.could_not_send_the_request_try_again");
const NOT_DONE: &str = say!("server.could_not_complete_that_try_again");
const NOT_SAVED: &str = say!("server.could_not_save_your_profile_try_again");
const NOT_READ: &str = say!("server.people_could_not_load_try_again");
const NOT_BLOCKED: &str = say!("server.this_person_is_not_blocked");
const NO_PROFILE: &str = say!("server.create_your_profile_first");
const GONE: &str = say!("server.this_person_is_no_longer_here_look_again");
/// Too long, empty, with a slash, or a word that Home uses itself.
const ANOTHER_NAME: &str = say!("server.choose_another_name_a_short_one_of_your_own");

async fn found(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
) -> Answered<home::PeopleFound> {
    home::people_for(state, context.clone())
        .await
        .map_err(|error| {
            tracing::warn!("People could not be read: {error:#}");
            Refused::new(Why::Unavailable, NOT_READ)
        })
}

/// What a route of Home answered, or its refusal in words for the person.
pub(super) async fn settled(response: Response, instead: &str) -> Answer {
    let status = response.status();
    let body = axum::body::to_bytes(response.into_body(), ANSWER_MAX).await;
    let body = body.unwrap_or_default();
    let json: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    if status.is_success() {
        return Ok(json);
    }
    let said = |field: &str| json[field].as_str().unwrap_or_default().trim().to_string();
    let words = [
        said("error"),
        said("message"),
        String::from_utf8_lossy(&body).trim().to_string(),
    ];
    let words = words
        .into_iter()
        .find(|words| !words.is_empty())
        .unwrap_or_default();
    // A refusal that is meant for the person says so by its status. Others
    // describe Home's own parts and stay in its log.
    let kind = match status.as_u16() {
        400 => Why::Invalid,
        409 => Why::Conflict,
        429 => Why::Unavailable,
        _ => {
            tracing::warn!(%status, "People could not make a change");
            return Err(Refused::new(Why::Unavailable, instead));
        }
    };
    match words.is_empty() || technical(&words) {
        true => Err(Refused::new(kind, instead)),
        false => Err(Refused::new(kind, plain(&words))),
    }
}

pub(super) fn technical(words: &str) -> bool {
    let words = words.to_lowercase();
    [
        "schema",
        "projection",
        "provider",
        "capability",
        "launch token",
        "carrier",
        "network",
    ]
    .iter()
    .any(|word| words.contains(word))
}

/// People calls it an ID.
pub(super) fn plain(words: &str) -> String {
    words
        .replace("a DID", "an ID")
        .replace("DID", "ID")
        .replace("A ID", "An ID")
}

fn name_of(shown: &Value) -> String {
    use sha2::{Digest as _, Sha256};
    hex::encode(Sha256::digest(shown.to_string().as_bytes()))
}

/// The part of `all` that was asked for.
fn part(all: Vec<Value>, asked: &Part) -> Answered<Vec<Value>> {
    let max = asked.max.unwrap_or(PART);
    if max > PART {
        let text = format!(
            say!("server.home_gives_at_most_part_people_at_once"),
            PART = PART
        );
        return Err(Refused::new(Why::Invalid, text));
    }
    if asked.find.len() > FIND_MAX {
        return Err(Refused::new(
            Why::Invalid,
            say!("server.this_name_is_too_long_to_look_for"),
        ));
    }
    Ok(all.into_iter().skip(asked.from).take(max).collect())
}

/// Whether a person is meant by the part of a name that somebody typed.
fn named(find: &str, name: &str, handle: Option<&str>) -> bool {
    let plain = crate::letter_forms::for_order;
    let find = plain(find.trim().trim_start_matches('@'));
    find.is_empty()
        || plain(name).contains(&find)
        || handle.is_some_and(|handle| plain(handle).contains(&find))
}

/// Contacts first, then who waits, then what ended.
fn rank(contact: &HomePeopleContactSummary) -> u8 {
    match contact.relationship.as_str() {
        "connected" | "conversation" => 0,
        // One who waits for the digits still is a contact.
        "requested" | "on_hold" => 1,
        _ => 2,
    }
}

/// A row that has no name and is no request is damaged, and is not shown.
fn rows(found: &home::PeopleFound, asked: &Part, own: bool) -> Vec<Value> {
    let from = match own && asked.show == Show::Blocked {
        true => &found.people.blocked,
        false => &found.people.contacts,
    };
    let mut shown: Vec<&HomePeopleContactSummary> = from
        .iter()
        .filter(|contact| {
            let known = !contact.display_name.trim().is_empty()
                || matches!(contact.relationship.as_str(), "requested" | "blocked");
            let every = own && asked.show != Show::Contacts;
            let wanted = every || contact.relationship == "connected";
            known && wanted && contact.remote_profile_did.is_some()
        })
        .filter(|contact| {
            named(
                &asked.find,
                &contact.display_name,
                contact.handle.as_deref(),
            )
        })
        .collect();
    shown.sort_by_cached_key(|contact| {
        let name = crate::letter_forms::for_order(&contact.display_name);
        (rank(contact), name, contact.contact_id.clone())
    });
    let row = |contact: &HomePeopleContactSummary| {
        let public_id = contact.remote_profile_did.as_ref();
        let mut row = json!({
            "id": contact.contact_id,
            "public_id": public_id.map(|did| found.shared_ids.get(did).unwrap_or(did)),
            "name": contact.display_name.trim(),
            "status": contact.relationship,
            "can_message": contact.can_message,
        });
        if let Some(handle) = &contact.handle {
            row["handle"] = json!(handle);
        }
        if let Some(online) = contact.reachable.filter(|_| rank(contact) == 0) {
            row["online"] = json!(online);
        }
        let conversation = contact.conversation_id.as_ref();
        if let Some(conversation) = conversation.filter(|_| contact.can_message) {
            row["conversation"] = json!(conversation);
        }
        if own {
            row["at"] = json!(contact.added_at.saturating_mul(1000));
            if let Some(note) = contact.delivery_detail {
                row["note"] = json!(plain(note));
            }
        }
        row
    };
    shown.into_iter().map(row).collect()
}

fn asking(found: &home::PeopleFound) -> Vec<Value> {
    let row = |request: &home::PeopleAsking| {
        json!({
            "id": request.request_hash,
            "name": request.name,
            "handle": request.handle,
            "at": request.created_at.saturating_mul(1000),
        })
    };
    found.asking.iter().map(row).collect()
}

fn visible(found: &home::PeopleFound, find: &str) -> Vec<Value> {
    let mut shown: Vec<_> = found
        .discovery
        .discovered_peers
        .iter()
        .filter(|person| !person.display_name.trim().is_empty())
        .filter(|person| named(find, &person.display_name, person.handle.as_deref()))
        .collect();
    // Whoever can be added first.
    shown.sort_by_cached_key(|person| {
        let name = crate::letter_forms::for_order(&person.display_name);
        (
            person.status != "visible",
            name,
            person.advertisement_id.clone(),
        )
    });
    let row = |person: &home::HomePeopleDiscoveryPeerSummary| {
        json!({
            "id": person.advertisement_id,
            "name": person.display_name.trim(),
            "handle": person.handle,
            "status": person.status,
            "last_seen_at": person.last_seen_at,
        })
    };
    shown.into_iter().map(row).collect()
}

fn contacts(found: &home::PeopleFound, asked: &Part, own: bool) -> Answer {
    let whole = Part {
        show: asked.show,
        ..Part::default()
    };
    let total = rows(found, &whole, own).len();
    let matching = rows(found, asked, own);
    let count = matching.len();
    let everybody_near = visible(found, "");
    let mut answer = json!({
        "total": total,
        "found": count,
        "contacts": part(matching, asked)?,
        "nearby": everybody_near.iter().take(PART).collect::<Vec<_>>(),
        "requests": found.asking.len(),
    });
    // The name of the whole list, not of this part of it.
    let mut named = json!([total, count, rows(found, asked, own)]);
    if own {
        answer["asking"] = json!(asking(found));
        let blocked = Part {
            show: Show::Blocked,
            ..Part::default()
        };
        answer["blocked"] = json!(rows(found, &blocked, true).len());
        let connected = Part {
            show: Show::Contacts,
            ..Part::default()
        };
        answer["connected"] = json!(rows(found, &connected, true).len());
        named = json!([named, answer["asking"], answer["blocked"]]);
    }
    answer["at"] = json!(name_of(&named));
    Ok(answer)
}

fn nearby(found: &home::PeopleFound, asked: &Part) -> Answer {
    let total = visible(found, "").len();
    let matching = visible(found, &asked.find);
    Ok(json!({
        "at": name_of(&json!([total, matching])),
        "total": total,
        "found": matching.len(),
        "nearby": part(matching, asked)?,
    }))
}

fn profile(found: &home::PeopleFound) -> Value {
    let ready = found.identity.profile_readiness.as_ref();
    let profile = found.identity.profile.as_ref();
    let name = profile.map_or("", |profile| profile.display_name.trim());
    let state = match ready.map(|ready| ready.status) {
        Some("ready") if !name.is_empty() => "ready",
        Some("setup_required") => "new",
        _ => "unavailable",
    };
    let public = &found.discovery;
    let mut answer = json!({
        "state": state,
        "name": name,
        "public": {
            "can": public.configured && public.status != "community_left",
            "on": public.enabled,
            "status": public.status,
            "message": public.status_message,
            "reachable": public.configured,
        },
    });
    if let Some(id) = &found.profile_id {
        answer["id"] = json!(id);
    }
    if let Some(suggested) = &found.identity.profile_setup_display_name {
        answer["suggested"] = json!(suggested);
    }
    answer
}

async fn rename(state: &GatewayState, context: &HomeLaunchTokenContext, name: String) -> Answer {
    let name = name.trim().to_string();
    if crate::collaboration_profile_authority::clean_profile_display_name(&name).is_err() {
        return Err(Refused::new(Why::Invalid, ANOTHER_NAME));
    }
    let had = home::profile_to_open_home(&state.data_dir, context).is_some();
    let saved = tokio::task::spawn_blocking({
        let (state, context, name) = (state.clone(), context.clone(), name.clone());
        move || home::people_profile_update_for(&state, context, &name)
    });
    let saved = saved.await.map_err(|error| {
        tracing::warn!("a Profile was not saved: {error}");
        Refused::new(Why::Unavailable, NOT_SAVED)
    })?;
    settled(saved, NOT_SAVED).await?;
    let message = [say!("server.profile_created"), say!("server.profile_saved")][usize::from(had)];
    Ok(json!({ "name": name, "message": message }))
}

async fn add(state: &GatewayState, context: &HomeLaunchTokenContext, whom: Whom) -> Answer {
    let id = people::person_to_ask(state, context, &whom.id, whom.person.as_deref()).await;
    let id = id.map_err(|why| Refused::new(Why::Conflict, why))?;
    let asked = people::people_contact_request_for(state, context.clone(), &id, None).await;
    let asked = settled(asked, NOT_SENT).await?;
    // The request stands. A name is only shown beside it.
    let (did, _) = crate::identity_renewal::read_shared_id(&id);
    let now = found(state, context).await.ok();
    let name = now
        .iter()
        .flat_map(|found| &found.people.contacts)
        .find(|contact| contact.remote_profile_did.as_deref() == Some(did.as_str()))
        .map(|contact| contact.display_name.clone());
    Ok(json!({
        "status": asked["status"],
        "name": name.unwrap_or_default(),
        "message": plain(asked["message"].as_str().unwrap_or_default()),
    }))
}

type Whose = Option<crate::collaboration_direct_messages::numbers::Whose>;

/// Who a public ID belongs to, as far as this Home knows. It meets the refusals
/// of a request, writes nothing and asks no other Home, except about a number.
/// The end of the ID is there to compare, because anybody can take any name.
async fn who(state: &GatewayState, context: &HomeLaunchTokenContext, id: String) -> Answer {
    let meant = people::person_meant(state, context, &id).await;
    let (id, whose) = meant.map_err(|why| Refused::new(Why::Conflict, why))?;
    let person = whose.as_ref().map(|whose| whose.id.clone());
    let names = people::community_member_names_or_none(state).await;
    let found = tokio::task::spawn_blocking({
        let (state, context) = (state.clone(), context.clone());
        move || who_now(&state, &context, (&id, whose), &names)
    });
    match found.await {
        Ok(Ok(response)) => {
            let said = settled(response, NOT_READ).await?;
            let message = plain(said["message"].as_str().unwrap_or_default());
            let mut answer = json!({ "status": said["status"], "message": message });
            if let Some(person) = person {
                answer["person"] = json!(person);
            }
            Ok(answer)
        }
        Ok(Err(error)) => {
            tracing::warn!("an ID could not be looked up: {error:#}");
            Err(Refused::new(Why::Unavailable, NOT_READ))
        }
        Err(error) => {
            tracing::warn!("an ID could not be looked up: {error}");
            Err(Refused::new(Why::Unavailable, NOT_READ))
        }
    }
}

fn who_now(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
    (id, whose): (&str, Whose),
    names: &std::collections::HashMap<String, String>,
) -> anyhow::Result<Response> {
    use crate::collaboration_contact_store::CollaborationContactRelationship as Between;
    use crate::collaboration_discovery_runtime::ProfileContactRequestOutcome as Outcome;
    use crate::collaboration_discovery_runtime::ProfileContactRequestRefusal as Not;
    let service = state.collaboration_discovery_service.as_ref();
    let authority =
        home::load_configured_contact_authority_for_context(&state.data_dir, context, service)?;
    let Some(authority) = authority else {
        return Ok((StatusCode::CONFLICT, NO_PROFILE).into_response());
    };
    let refused = |why: Not| Ok(super::room_service_error_response(why.into()));
    let (did, key) = match people::read_profile_id(id) {
        Ok(read) => read,
        Err(refusal) => return Ok(super::room_service_error_response(refusal)),
    };
    let did = did.as_str();
    if !did.starts_with("did:key:z") || crate::crypto::decode_did_key(did).is_err() {
        return refused(Not::InvalidProfileId);
    }
    let read = authority.store.read_only_snapshot()?;
    if did == authority.store.local_device_did() {
        return refused(Not::OwnDeviceId);
    }
    let now = crate::auth::now_ts();
    if is_a_computer(state, &read, did, now) {
        return refused(Not::OtherHomeDeviceId);
    }
    let found = match read.relationship_with(did, now)? {
        Between::OwnProfile => Some(Outcome::OwnProfile),
        Between::Contact { conversation_id } => Some(Outcome::AlreadyContact { conversation_id }),
        Between::OnHold { .. } => Some(Outcome::OnHold),
        Between::PendingFromThem { request_hash } => {
            Some(Outcome::PendingFromThem { request_hash })
        }
        Between::Blocked => return refused(Not::Blocked),
        Between::Requested => Some(Outcome::AlreadyRequested),
        Between::None | Between::Removed { .. } | Between::Declined => None,
    };
    if found.is_none() {
        if let Err(reason) = read.new_request_time(did, now) {
            return refused(reason);
        }
    }
    let person = people::Pasted {
        did,
        key: key.as_deref(),
        found,
        whose: whose.as_ref(),
    };
    people::who_that_is(&state.data_dir, &read, person, names, now)
}

/// Whom an id from `list`, `nearby` or `asking`, or a public ID means, and what
/// they are called here.
struct Meant {
    profile_did: String,
    name: String,
    handle: Option<String>,
}

/// Blocks somebody, or ends that.
async fn block(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
    id: String,
    on: bool,
) -> Answer {
    let names = people::community_member_names_or_none(state).await;
    let changed = tokio::task::spawn_blocking({
        let (state, context) = (state.clone(), context.clone());
        // An ID that names a key of theirs means the same person.
        move || {
            let (id, _) = crate::identity_renewal::read_shared_id(&id);
            block_now(&state, &context, &id, on, &names)
        }
    });
    let changed = match changed.await {
        Ok(changed) => changed,
        Err(error) => Err(anyhow::anyhow!(error)),
    };
    if on {
        super::gateway_model_service::end_open_runs(&state.data_dir).await;
    }
    match changed {
        Ok(answer) => answer,
        Err(error) => match error.downcast_ref::<BlockRefusal>() {
            Some(refused) => Err(Refused::new(Why::Invalid, refused.to_string())),
            None => {
                tracing::warn!("a block could not be changed: {error:#}");
                Err(Refused::new(Why::Unavailable, NOT_DONE))
            }
        },
    }
}

fn block_now(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
    id: &str,
    on: bool,
    names: &std::collections::HashMap<String, String>,
) -> anyhow::Result<Answer> {
    let service = state.collaboration_discovery_service.as_ref();
    let authority =
        home::load_configured_contact_authority_for_context(&state.data_dir, context, service)?;
    let (Some(authority), Some(service)) = (authority, service) else {
        return Ok(Err(Refused::new(Why::Conflict, NO_PROFILE)));
    };
    let now = crate::auth::now_ts();
    let store = &authority.store;
    if !on {
        let called = {
            let read = store.read_only_snapshot()?;
            let person = read
                .blocked_people()
                .find(|person| is_named(&person.profile_did, id));
            person.cloned()
        };
        let Some(person) = called else {
            return Ok(Err(Refused::new(Why::NotFound, NOT_BLOCKED)));
        };
        return Ok(match store.unblock_person(&person.profile_did)? {
            ContactStoreWrite::Recorded => {
                Ok(json!({ "message": said(say!("server.you_unblocked"), &person.display_name) }))
            }
            ContactStoreWrite::Replayed | ContactStoreWrite::OnHold => {
                Err(Refused::new(Why::NotFound, NOT_BLOCKED))
            }
        });
    }
    let Some(meant) = meant((state, service), &authority, id, names, now)? else {
        return Ok(Err(Refused::new(Why::NotFound, GONE)));
    };
    store.block_person(
        &meant.profile_did,
        &meant.name,
        meant.handle.as_deref(),
        now,
    )?;
    Ok(Ok(
        json!({ "message": said(say!("server.you_blocked"), &meant.name) }),
    ))
}

fn said(what: &str, name: &str) -> String {
    match name.trim() {
        "" => format!(say!("server.what_this_person"), what = what),
        name => format!("{what} {name}."),
    }
}

/// Whether `id` is this person's public ID or Home's name for them as a contact.
fn is_named(profile_did: &str, id: &str) -> bool {
    profile_did == id || home_people_contact_id(profile_did) == id
}

/// Whether this is the ID of a computer that this Home has met, in contacts or
/// in Community. Nobody gives it to somebody as their own.
fn is_a_computer(
    state: &GatewayState,
    read: &crate::collaboration_contact_store::CollaborationContactReadSnapshot<'_>,
    id: &str,
    now: u64,
) -> bool {
    let seen = people::seen_device_dids(state, now);
    seen.iter().any(|did| did == id) || read.known_device_dids().contains(id)
}

fn meant(
    (state, service): (
        &GatewayState,
        &crate::collaboration_discovery_runtime::CollaborationDiscoveryService,
    ),
    authority: &home::ConfiguredContactAuthority,
    id: &str,
    names: &std::collections::HashMap<String, String>,
    now: u64,
) -> anyhow::Result<Option<Meant>> {
    let read = authority.store.read_only_snapshot()?;
    let asking = read.pending_incoming_requests(now)?;
    if let Some(request) = asking.iter().find(|request| request.request_hash() == id) {
        return Ok(Some(Meant {
            profile_did: request.requester_profile_did().to_string(),
            name: request.display_name().to_string(),
            handle: request.handle().map(str::to_string),
        }));
    }
    let status = service.read_only_status_from_snapshot(&read, &authority.profile, now)?;
    let listed = |person: &&crate::collaboration_discovery_runtime::DiscoveryVisiblePerson| {
        person.advertisement_id() == id || person.profile_did() == id
    };
    if let Some(person) = status.visible_people().iter().find(listed) {
        return Ok(Some(Meant {
            profile_did: person.profile_did().to_string(),
            name: person.display_name().to_string(),
            handle: person.handle().map(str::to_string),
        }));
    }
    let known = read.relationships(now)?;
    let id = match known.keys().find(|did| is_named(did, id)) {
        Some(did) => did.as_str(),
        None if id.starts_with("did:key:z") => id,
        None => return Ok(None),
    };
    // A computer is not somebody: its ID would block nobody.
    if is_a_computer(state, &read, id, now) {
        return Err(BlockRefusal::NotAnId.into());
    }
    let name = read.display_name_for(id, now)?;
    Ok(Some(Meant {
        profile_did: id.to_string(),
        name: name.or_else(|| names.get(id).cloned()).unwrap_or_default(),
        handle: None,
    }))
}

#[cfg(test)]
#[path = "gateway_people_service/tests.rs"]
mod tests;

#[test]
fn method_examples_contact_services() {
    use crate::api::method_examples::check;
    for (id, op) in [("people.summary", "list"), ("presence.read", "nearby")] {
        check("_next/people", id, |v| read::<Part>(op, v).is_ok());
    }
    for (id, op) in [("contacts.remove", "remove"), ("contacts.block", "block")] {
        check("_next/people", id, |v| read::<Id>(op, v).is_ok());
    }
    check("_next/people", "profile.update", |v| {
        read::<Name>("rename", v).is_ok()
    });
}
