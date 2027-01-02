//! Contacts by ID: who somebody is, asking them, and confirming the new key of
//! a contact. People and Chat both come here.
use super::gateway_home_system::*;
use super::*;

/// `POST /api/apps/people/contacts/request`, and `/look` before it: add
/// someone by the DID they shared, or by their number. Response `{status,
/// message}`; see `contact_request_answer`. For a number `/look` also names the
/// `person`, and a request says that name again.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PeopleContactRequestCreate {
    profile_id: String,
    #[serde(default)]
    person: Option<String>,
}

/// The ID a person hands out: after an exchange of their key it names the new
/// one.
pub(super) fn own_shared_id(
    profile: &crate::collaboration_profile_authority::VerifiedCollaborationProfileDocument,
) -> String {
    crate::identity_renewal::shared_id(
        &profile.document().profile_did,
        profile.signed_envelope().signer_did(),
    )
}

/// The identity in an ID that somebody pasted, and the key it names, if any. A
/// key that is none makes the whole ID invalid. An ID that names its own first
/// key says no more than the ID alone.
pub(super) fn read_profile_id(profile_id: &str) -> anyhow::Result<(String, Option<String>)> {
    let (did, key) = crate::identity_renewal::read_shared_id(profile_id);
    if (key.as_deref()).is_some_and(|key| crate::crypto::decode_did_key(key).is_err()) {
        return Err(
            crate::collaboration_discovery_runtime::ProfileContactRequestRefusal::InvalidProfileId
                .into(),
        );
    }
    let key = key.filter(|key| *key != did);
    Ok((did, key))
}

pub(super) async fn people_contact_request_create(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Json(body): Json<PeopleContactRequestCreate>,
) -> Response {
    match people_page_context(&state, &headers) {
        Ok(context) => {
            let saw = body.person.as_deref();
            people_contact_request_for(&state, context, &body.profile_id, saw).await
        }
        Err(err) => home_error_response(err),
    }
}

pub(super) async fn people_contact_request_for(
    state: &GatewayState,
    context: HomeLaunchTokenContext,
    profile_id: &str,
    saw: Option<&str>,
) -> Response {
    let (service, authority) = match people_contact_authority(state, &context).await {
        Ok(ready) => ready,
        Err(response) => return response,
    };
    let id = match person_to_ask(state, &context, profile_id, saw).await {
        Ok(id) => id,
        Err(why) => return (StatusCode::CONFLICT, why).into_response(),
    };
    let (recipient, key) = match read_profile_id(&id) {
        Ok(read) => read,
        Err(refusal) => return room_service_error_response(refusal),
    };
    let community_names = community_member_names_or_none(state).await;
    send_profile_contact_request_response(
        &service,
        state,
        &community_names,
        &context,
        &authority,
        (&recipient, key.as_deref()),
    )
    .await
}

pub(super) async fn people_contact_look(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Json(body): Json<PeopleContactRequestCreate>,
) -> Response {
    match people_page_context(&state, &headers) {
        Ok(context) => people_contact_look_for(&state, &context, &body.profile_id).await,
        Err(err) => home_error_response(err),
    }
}

/// The ID that somebody typed, or the one that a typed number leads to when the
/// owner turned numbers on, with what the number says of that person.
pub(super) async fn person_meant(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
    typed: &str,
) -> Result<
    (
        String,
        Option<crate::collaboration_direct_messages::numbers::Whose>,
    ),
    &'static str,
> {
    let typed = typed.trim();
    let Some(people) = state.collaboration_discovery_service.as_ref() else {
        return Ok((typed.to_string(), None));
    };
    let numbers = people.direct_message_service();
    let whose = numbers.person_of_number(&state.data_dir, context.principal_id(), typed);
    match whose.await.transpose()? {
        None => Ok((typed.to_string(), None)),
        Some(whose) => Ok((whose.person.clone(), Some(whose))),
    }
}

/// [`person_meant`] for a request, which goes only to the one whom the person
/// saw behind a number.
pub(super) async fn person_to_ask(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
    typed: &str,
    saw: Option<&str>,
) -> Result<String, &'static str> {
    match person_meant(state, context, typed).await? {
        (_, Some(whose)) => whose.whom_to_ask(saw),
        (id, None) => Ok(id),
    }
}

/// What to say of a person who is here by their number: the name that they give
/// themselves when Home has none, and what speaks against the number.
pub(super) fn by_number(
    whose: &crate::collaboration_direct_messages::numbers::Whose,
    name: Option<&str>,
) -> String {
    let number = &whose.number;
    let mut said = match (name, whose.name.as_deref()) {
        (Some(name), _) => format!(
            say!("server.number_is_the_number_of_name"),
            number = number,
            name = name
        ),
        (None, Some(name)) => {
            format!(
                say!("server.number_belongs_to_somebody_who_calls"),
                number = number,
                name = name
            )
        }
        (None, None) => format!(
            say!("server.number_belongs_to_somebody_whom_your_home"),
            number = number
        ),
    };
    if let Some(near) = &whose.near {
        let other = &near.number;
        said += " ";
        said += &match &near.name {
            Some(name) => format!(
                say!("server.take_care_it_is_nearly_other_the_number_of"),
                other = other,
                name = name
            ),
            None => format!(
                say!("server.take_care_it_is_nearly_other_the_number_of_2"),
                other = other
            ),
        };
    }
    said
}

/// Who a DID belongs to, as far as this Home knows, before a request is sent:
/// `{status, message}`. It meets the checks and refusals of a request by DID,
/// writes nothing about that DID and tells nobody of it. `status` is `new`
/// when a request may go out, else as in `contact_request_answer`. The end of
/// the DID is there to compare, because anyone can call themselves by any name.
/// So is the end of a key that the ID names: anyone can put a key of their own
/// before somebody else's DID. Somebody whom this Home knows with another key is
/// `new` too, so that their new key is taken down and a wrong one put right.
pub(super) async fn people_contact_look_for(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
    profile_id: &str,
) -> Response {
    let (service, authority) = match people_contact_authority(state, context).await {
        Ok(ready) => ready,
        Err(response) => return response,
    };
    let (id, whose) = match person_meant(state, context, profile_id).await {
        Ok(meant) => meant,
        Err(why) => return (StatusCode::CONFLICT, why).into_response(),
    };
    let (did, key) = match read_profile_id(&id) {
        Ok(read) => read,
        Err(refusal) => return room_service_error_response(refusal),
    };
    let (did, key) = (did.as_str(), key.as_deref());
    let community_names = community_member_names_or_none(state).await;
    let now = now_ts();
    let found = service
        .look_up_profile_contact(
            authority.store.as_ref(),
            did,
            &seen_device_dids(state, now),
            &authority.profile,
            now,
        )
        .await;
    let answer = found.and_then(|found| {
        let read = authority.store.read_only_snapshot()?;
        let person = Pasted {
            did,
            key,
            found,
            whose: whose.as_ref(),
        };
        who_that_is(&state.data_dir, &read, person, &community_names, now)
    });
    answer.unwrap_or_else(room_service_error_response)
}

/// An ID that somebody pasted, and what stands between that person and this one.
pub(super) struct Pasted<'a> {
    pub(super) did: &'a str,
    /// The key that the ID names, if any.
    pub(super) key: Option<&'a str>,
    pub(super) found: Option<crate::collaboration_discovery_runtime::ProfileContactRequestOutcome>,
    /// What a number said of them, when it was a number that led to this ID.
    pub(super) whose: Option<&'a crate::collaboration_direct_messages::numbers::Whose>,
}

/// What a person reads about a pasted ID before a request goes out. It only
/// looks at what this Home has.
pub(super) fn who_that_is(
    data_dir: &std::path::Path,
    read: &crate::collaboration_contact_store::CollaborationContactReadSnapshot<'_>,
    Pasted {
        did,
        key,
        mut found,
        whose,
    }: Pasted<'_>,
    community_names: &std::collections::HashMap<String, String>,
    now: u64,
) -> anyhow::Result<Response> {
    use crate::collaboration_discovery_runtime::ProfileContactRequestOutcome as Outcome;
    let (mut expected, mut seen) = (true, true);
    let answerable = can_be_answered(read, found.as_ref())?;
    let asked_with_it = asked_with_key(read, found.as_ref(), key);
    if let Some(key) = key {
        let asked_in = match &found {
            Some(Outcome::PendingFromThem { request_hash }) => Some(request_hash.as_str()),
            _ => None,
        };
        expected = read.expects_identity_key(did, key, asked_in);
        seen = crate::known_identity_keys::has_seen(data_dir, did, key)?;
    }
    let name = read.display_name_for(did, now)?;
    let name = name.or_else(|| community_names.get(did).cloned());
    // What stands between this Home and them, with another key than this one.
    let with_another_key = match found {
        Some(Outcome::OwnProfile) => None,
        _ if expected => None,
        _ => found.take(),
    };
    let message = match (&found, name) {
        (Some(Outcome::AlreadyRequested), Some(name)) => {
            format!(say!("server.you_already_sent_name_a_request"), name = name)
        }
        (Some(Outcome::AlreadyRequested), None) => {
            say!("server.you_already_sent_them_a_request").to_string()
        }
        (Some(Outcome::OnHold), name) if key.is_some() => waits_for_handed_key(name.as_deref()),
        (Some(_), name) if !answerable => request_key_refused(name.as_deref(), key, asked_with_it),
        (Some(outcome), name) => return Ok(contact_request_answer(outcome, name.as_deref())),
        (None, name) => {
            let end = |did: &str| did[did.len() - 6..].to_string();
            let known = name.as_deref();
            let who = match name {
                _ if with_another_key.is_some() => match with_another_key {
                    Some(Outcome::AlreadyContact { .. }) => with_name(
                        known,
                        |name| {
                            format!(
                                say!("server.name_is_a_contact_with_another_key"),
                                name = name
                            )
                        },
                        say!("server.they_are_a_contact_with_another_key"),
                    ),
                    Some(Outcome::OnHold) => with_name(
                        known,
                        |name| {
                            format!(
                                say!("server.name_is_on_hold_until_their_new_key"),
                                name = name
                            )
                        },
                        say!("server.this_contact_is_on_hold_until_their_new_key"),
                    ),
                    Some(Outcome::PendingFromThem { .. }) if asked_with_it => {
                        asked_with_this_key(known)
                    }
                    Some(Outcome::PendingFromThem { .. }) => with_name(
                        known,
                        |name| {
                            format!(say!("server.name_asked_but_not_with_this_key"), name = name)
                        },
                        say!("server.they_asked_but_not_with_this_key"),
                    ),
                    _ => with_name(
                        known,
                        |name| {
                            format!(
                                say!("server.you_asked_name_but_not_with_this_key"),
                                name = name
                            )
                        },
                        say!("server.you_asked_them_but_not_with_this_key"),
                    ),
                },
                name if whose.is_some() => {
                    whose.map_or_else(String::new, |whose| by_number(whose, name.as_deref()))
                }
                Some(name) if !seen => {
                    format!(
                        say!("server.this_is_name_s_id_but_with_a_key_that_your"),
                        name = name
                    )
                }
                Some(name) => format!(say!("server.this_is_name"), name = name),
                None => say!("server.your_home_does_not_know_this_person_yet").to_string(),
            };
            match key {
                None => format!(
                    say!("server.who_their_id_ends_in_end_if_that_is_right"),
                    who = who,
                    end = end(did)
                ),
                Some(key) => format!(
                    say!("server.who_their_id_and_the_key_in_it_end_in"),
                    who = who,
                    end = end(did),
                    key_end = end(key)
                ),
            }
        }
    };
    let status = found.map_or("new", |outcome| outcome.status());
    let mut answer = serde_json::json!({ "status": status, "message": message });
    if let Some(whose) = whose {
        answer["person"] = whose.id.clone().into();
    }
    Ok(Json(answer).into_response())
}

/// Somebody asked the contact and types the digits that the contact's Home
/// shows. From then on only the key with these digits counts for them.
pub(super) async fn people_contact_confirm_for(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
    contact_id: &str,
    digits: &str,
) -> Response {
    let (service, authority) = match people_contact_authority(state, context).await {
        Ok(ready) => ready,
        Err(response) => return response,
    };
    let typed = authority.store.snapshot().and_then(|snapshot| {
        let contact = snapshot
            .on_hold()
            .iter()
            .find(|contact| home_people_contact_id(contact.remote_profile_did()) == contact_id)
            .ok_or_else(|| {
                crate::identity_renewal::RenewalRefusal::new(say!(
                    "server.this_contact_does_not_wait_for_a_new_key"
                ))
            })?;
        let typed =
            authority
                .store
                .type_identity_digits(contact.remote_profile_did(), digits, now_ts())?;
        Ok((contact.remote_display_name().to_string(), typed))
    });
    let (name, typed) = match typed {
        Ok(typed) => typed,
        Err(error) => {
            return match error.downcast_ref::<crate::identity_renewal::RenewalRefusal>() {
                Some(refusal) => (StatusCode::CONFLICT, refusal.to_string()).into_response(),
                None => room_service_error_response(error),
            }
        }
    };
    if let Err(err) =
        service.wake_registered_sync(authority.store.as_ref(), &authority.profile, now_ts())
    {
        tracing::debug!(error = %format!("{err:#}"), "contacts are looked at in their turn");
    }
    use crate::collaboration_contact_store::TypedDigits;
    let message = match typed {
        TypedDigits::Fit => {
            format!(
                say!("server.that_is_name_s_key_you_can_write_to_each"),
                name = name
            )
        }
        TypedDigits::NotSeenYet => format!(
            say!("server.no_key_with_these_digits_has_come_yet_compare"),
            name = name
        ),
    };
    Json(serde_json::json!({ "status": "ok", "message": message })).into_response()
}

/// What contacts by DID need on this Home, for the person who asks from People.
async fn people_contact_authority(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
) -> Result<
    (
        crate::collaboration_discovery_runtime::CollaborationDiscoveryService,
        ConfiguredContactAuthority,
    ),
    Response,
> {
    let Some(service) = state.collaboration_discovery_service.clone() else {
        return Err((
            StatusCode::CONFLICT,
            say!("server.contacts_are_unavailable_on_this_home"),
        )
            .into_response());
    };
    let data_dir = state.data_dir.clone();
    let authority = match tokio::task::spawn_blocking({
        let context = context.clone();
        let service = service.clone();
        move || load_configured_contact_authority_for_context(&data_dir, &context, Some(&service))
    })
    .await
    {
        Ok(Ok(Some(authority))) => authority,
        Ok(Ok(None)) => {
            return Err(room_service_error_response(profile_required_error(
                PROFILE_REQUIRED_PEOPLE_CONTACTS_MESSAGE,
            )))
        }
        Ok(Err(err)) => return Err(room_service_error_response(err)),
        Err(err) => return Err(room_service_join_error_response(err)),
    };
    Ok((service, authority))
}

/// Community names for presentation only: an unreadable source leaves the
/// name unknown and never blocks the action.
pub(super) async fn community_member_names_or_none(
    state: &GatewayState,
) -> std::collections::HashMap<String, String> {
    match super::gateway_room::community_member_names(state, now_ts()).await {
        Ok(names) => names,
        Err(err) => {
            tracing::warn!(error = %format!("{err:#}"), "Community names are unavailable");
            std::collections::HashMap::new()
        }
    }
}

/// The device DIDs of other Homes that Community showed here. None of them is a
/// person. The device check only adds a
/// refusal; an unreadable Community store must not block a request by DID.
pub(super) fn seen_device_dids(state: &GatewayState, now: u64) -> Vec<String> {
    let mut seen = Vec::new();
    if let Some(port) = state.collaboration_presence_product_port.as_ref() {
        match port.seen_device_dids(now) {
            Ok(dids) => seen.extend(dids),
            Err(err) => {
                tracing::warn!(error = %format!("{err:#}"), "contact request could not read Community presence")
            }
        }
    }
    if let Some(port) = state.collaboration_chat_product_port.as_ref() {
        match port.community_device_dids(now) {
            Ok(dids) => seen.extend(dids),
            Err(err) => {
                tracing::warn!(error = %format!("{err:#}"), "contact request could not read Community posts")
            }
        }
    }
    seen
}

/// Queues a request by Profile DID and answers with `contact_request_answer`.
/// A refusal is a 400 or 409 whose body is the refusal's text, and never
/// echoes the DID. The device DIDs this Home knows from Community, presence
/// and signed posts, are refused like a contact's device DID. With the key that
/// an ID names, no other key counts for that DID here from then on.
pub(super) async fn send_profile_contact_request_response(
    service: &crate::collaboration_discovery_runtime::CollaborationDiscoveryService,
    state: &GatewayState,
    community_names: &std::collections::HashMap<String, String>,
    context: &HomeLaunchTokenContext,
    authority: &ConfiguredContactAuthority,
    (recipient_profile_did, key_did): (&str, Option<&str>),
) -> Response {
    let pressed_at = now_ts();
    // A Community node that refuses requests by DID is known before anything
    // is queued, so the first request is refused like the later ones.
    service
        .check_profile_relay_support(authority.store.as_ref(), &authority.profile, pressed_at)
        .await;
    send_checked_contact_request(
        service,
        state,
        community_names,
        context,
        authority,
        (recipient_profile_did, key_did),
        pressed_at,
    )
    .await
}

/// Chat checks support before choosing between the listing and the address.
/// Use the time before that wait for the request and the current time for sync.
pub(super) async fn send_checked_contact_request(
    service: &crate::collaboration_discovery_runtime::CollaborationDiscoveryService,
    state: &GatewayState,
    community_names: &std::collections::HashMap<String, String>,
    context: &HomeLaunchTokenContext,
    authority: &ConfiguredContactAuthority,
    (recipient_profile_did, key_did): (&str, Option<&str>),
    pressed_at: u64,
) -> Response {
    let now = now_ts();
    let seen_device_dids = seen_device_dids(state, now);
    let outcome = match service
        .send_profile_contact_request_to_key(
            authority.store.as_ref(),
            (recipient_profile_did, key_did),
            &seen_device_dids,
            &authority.profile,
            pressed_at,
        )
        .await
    {
        Ok(outcome) => outcome,
        Err(err) => return room_service_error_response(err),
    };
    if let Err(err) = register_configured_contact_sync_for_context(service, context, authority, now)
        .and_then(|()| {
            service.wake_registered_sync(authority.store.as_ref(), &authority.profile, now)
        })
    {
        return room_service_error_response(err);
    }
    // The signed name this Home holds: its contact store first, then the
    // Community names Chat shows.
    use crate::collaboration_discovery_runtime::ProfileContactRequestOutcome as Outcome;
    let read = if outcome == Outcome::OwnProfile {
        Ok((None, true, false))
    } else {
        authority.store.read_only_snapshot().and_then(|read| {
            let answerable = can_be_answered(&read, Some(&outcome))?;
            let asked_with_it = asked_with_key(&read, Some(&outcome), key_did);
            let name = read.display_name_for(recipient_profile_did, now)?;
            Ok((name, answerable, asked_with_it))
        })
    };
    let (name, answerable, asked_with_it) = match read {
        Ok(read) => read,
        Err(err) => return room_service_error_response(err),
    };
    let name = name.or_else(|| community_names.get(recipient_profile_did).cloned());
    let name = name.as_deref();
    let message = match (&outcome, key_did) {
        (Outcome::OnHold, Some(_)) => waits_for_handed_key(name),
        _ if !answerable => request_key_refused(name, key_did, asked_with_it),
        _ => return contact_request_answer(&outcome, name),
    };
    Json(serde_json::json!({ "status": outcome.status(), "message": message })).into_response()
}

/// Whether Inbox can accept what waits there. It refuses a request whose key
/// does not count here, so nobody is sent there to accept it.
fn can_be_answered(
    read: &crate::collaboration_contact_store::CollaborationContactReadSnapshot<'_>,
    outcome: Option<&crate::collaboration_discovery_runtime::ProfileContactRequestOutcome>,
) -> anyhow::Result<bool> {
    use crate::collaboration_discovery_runtime::ProfileContactRequestOutcome as Outcome;
    match outcome {
        Some(Outcome::PendingFromThem { request_hash }) => read.request_key_counts(request_hash),
        _ => Ok(true),
    }
}

/// Whether their request, which waits in Inbox, came with the `key` in the ID
/// that somebody pasted.
fn asked_with_key(
    read: &crate::collaboration_contact_store::CollaborationContactReadSnapshot<'_>,
    outcome: Option<&crate::collaboration_discovery_runtime::ProfileContactRequestOutcome>,
    key: Option<&str>,
) -> bool {
    use crate::collaboration_discovery_runtime::ProfileContactRequestOutcome as Outcome;
    match (outcome, key) {
        (Some(Outcome::PendingFromThem { request_hash }), Some(key)) => {
            read.request_names_identity_key(request_hash, key)
        }
        _ => false,
    }
}

/// Their request came with the key in the pasted ID, and this Home goes by
/// another one.
fn asked_with_this_key(name: Option<&str>) -> String {
    with_name(
        name,
        |name| {
            format!(
                say!("server.name_asked_with_this_key_your_home_knows_another"),
                name = name
            )
        },
        say!("server.they_asked_with_this_key_your_home_knows_another"),
    )
}

/// A sentence about somebody, whole in each form: words that are put together
/// from pieces cannot be said again in another language.
fn with_name(name: Option<&str>, with: impl Fn(&str) -> String, without: &str) -> String {
    name.map_or_else(|| without.to_string(), with)
}

/// Their request waits in Inbox, but its key does not count here. `key` is the
/// one in the ID that somebody pasted, if any; `asked_with_it` says whether the
/// request came with it.
fn request_key_refused(name: Option<&str>, key: Option<&str>, asked_with_it: bool) -> String {
    if asked_with_it {
        let asked = asked_with_this_key(name);
        return format!(
            say!("server.asked_if_it_is_this_one_decline_that_request"),
            asked = asked
        );
    }
    match key {
        Some(_) => with_name(
            name,
            |name| {
                format!(
                    say!("server.name_asked_not_with_this_key_decline_that"),
                    name = name
                )
            },
            say!("server.they_asked_not_with_this_key_decline_that"),
        ),
        None => with_name(
            name,
            |name| {
                format!(
                    say!("server.name_asked_not_with_the_known_key_call_them"),
                    name = name
                )
            },
            say!("server.they_asked_not_with_the_known_key_call_them"),
        ),
    }
}

/// A contact on hold whose new key came with the ID they handed over.
fn waits_for_handed_key(name: Option<&str>) -> String {
    with_name(
        name,
        |name| {
            format!(
                say!("server.home_waits_for_this_key_until_names_home_shows_it"),
                name = name
            )
        },
        say!("server.home_waits_for_this_key_until_their_home_shows_it"),
    )
}

/// The answer to a contact request from People or a Chat card:
/// `{status, message}`. `status` is `requested`, `already_requested`,
/// `already_contact`, `on_hold`, `pending_from_them` or `own_profile`; `message` is the
/// text a person sees, naming them by the signed name this Home holds, if any.
pub(super) fn contact_request_answer(
    outcome: &crate::collaboration_discovery_runtime::ProfileContactRequestOutcome,
    display_name: Option<&str>,
) -> Response {
    use crate::collaboration_discovery_runtime::ProfileContactRequestOutcome as Outcome;
    let message = match (outcome, display_name) {
        // A pending request is one fact; who sees it when is not something
        // to act on.
        (Outcome::Requested | Outcome::AlreadyRequested, _) => {
            say!("server.request_sent").to_string()
        }
        (Outcome::AlreadyContact { .. }, Some(name)) => {
            format!(say!("server.name_is_already_a_contact"), name = name)
        }
        (Outcome::AlreadyContact { .. }, None) => {
            say!("server.theyre_already_a_contact").to_string()
        }
        (Outcome::OnHold, name) => with_name(
            name,
            |name| {
                format!(
                    say!("server.name_has_a_new_key_open_them_in_people_to"),
                    name = name
                )
            },
            say!("server.this_contact_has_a_new_key_open_them_in_people"),
        ),
        (Outcome::PendingFromThem { .. }, Some(name)) => {
            format!(
                say!("server.name_already_asked_to_connect_open_inbox_to"),
                name = name
            )
        }
        (Outcome::PendingFromThem { .. }, None) => {
            say!("server.they_already_asked_to_connect_open_inbox_to").to_string()
        }
        (Outcome::OwnProfile, _) => say!("server.thats_your_own_id").to_string(),
    };
    Json(serde_json::json!({
        "status": outcome.status(),
        "message": message,
    }))
    .into_response()
}

/// `POST /api/apps/chat-room/contacts/profile-id {participant_ref}` →
/// `{profile_id}`: the DID of a person Chat lists, released only when
/// someone asks to copy it from that person's card.
pub(super) async fn chat_room_contact_profile_id(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Json(body): Json<ChatRoomContactRequestBody>,
) -> Response {
    if let Err(err) =
        require_home_launch_token_context(&state.data_dir, &headers, CHAT_ROOM_CAPSULE_ID)
    {
        return room_service_error_response(err);
    }
    chat_contact_profile_id_for(&state, &body.participant_ref).await
}

pub(super) async fn chat_contact_profile_id_for(
    state: &GatewayState,
    participant_ref: &str,
) -> Response {
    match resolve_participant_ref(state, participant_ref).await {
        Ok(Some(profile_id)) => {
            match crate::known_identity_keys::shared_id(&state.data_dir, &profile_id) {
                Ok(profile_id) => {
                    Json(serde_json::json!({ "profile_id": profile_id })).into_response()
                }
                Err(err) => room_service_error_response(err),
            }
        }
        Ok(None) => (StatusCode::CONFLICT, PARTICIPANT_NOT_LISTED).into_response(),
        Err(err) => room_service_error_response(err),
    }
}
