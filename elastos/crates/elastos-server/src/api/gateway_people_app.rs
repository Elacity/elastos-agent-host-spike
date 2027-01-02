//! What Home's own People app may ask, and Home's answers.
//!
//! The app runs apart, without contacts and keys. Its calls come through the
//! private door between Home's two processes, which knows who opened the app.
//! The answers come from the same functions that the `/api/apps/people` routes
//! use, so there is one way to change a contact.

use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::gateway_home_system as home;
use super::gateway_people_contacts as contacts;
use super::people_service;
use super::{GatewayState, HomeLaunchTokenContext};
use crate::collaboration_direct_messages::numbers::OwnNumber;

/// The name of the app in Home's release. No other app can be installed with it.
pub(crate) const NAME: &str = "people";
/// Contacts and public people in one answer. The app finds others by name.
const ROWS: usize = 200;
/// How long Home waits for something new before it says that nothing is.
const WAIT: Duration = Duration::from_secs(25);
const LOOK_AGAIN: Duration = Duration::from_secs(2);

/// The closed list. What a call may do is decided by who the app runs for, and
/// a field that is not listed here refuses the call.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum PeopleCall {
    /// Whether this is Home's own People app. Home asks it for the app's right.
    Opened {},
    /// The picture of now. With `seen`, the name of a picture that the app has,
    /// Home answers when there is another one, or after [`WAIT`].
    Summary {
        #[serde(default)]
        seen: Option<String>,
        /// Only contacts with this in their name.
        #[serde(default)]
        find: String,
        /// Whoever is blocked, in place of the contacts.
        #[serde(default)]
        blocked: bool,
    },
    Profile {
        name: String,
    },
    Public {
        enabled: bool,
    },
    Refresh {},
    /// Ask somebody who is public now.
    Request {
        visible: String,
    },
    /// Who has this ID, as far as Home knows. It sends and writes nothing.
    Look {
        id: String,
    },
    /// Ask somebody by their ID, or by their number. `person` is whom `Look`
    /// named behind the number.
    Add {
        id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        person: Option<String>,
    },
    Remove {
        contact: String,
    },
    /// Somebody who is blocked is so no more.
    Unblock {
        contact: String,
    },
    /// The digits of a contact who waits with a new key, as that person read
    /// them out.
    Confirm {
        contact: String,
        digits: String,
    },
}

impl PeopleCall {
    /// An app's operation with its parameters. The names are those that have a
    /// right in the list of the Bus, so Home reads no call that an app cannot
    /// make. The question about the app itself is Home's and not on that list.
    pub(crate) fn read(operation: &str, params: Value) -> Option<Self> {
        crate::provider_resource::provider_operation_action(NAME, operation)?;
        serde_json::from_value(json!({ operation: params })).ok()
    }

    pub(in crate::api) fn changes(&self) -> bool {
        !matches!(
            self,
            Self::Opened {} | Self::Summary { .. } | Self::Look { .. }
        )
    }

    /// What the app says when Home had this call and gave no answer in time.
    pub(in crate::api) fn no_answer(&self) -> &'static str {
        match self.changes() {
            true => say!("server.home_needs_longer_than_usual_look_here_again"),
            false => say!("server.home_did_not_answer_try_again"),
        }
    }
}

fn refused(code: &str, message: impl Into<String>) -> Value {
    json!({ "status": "error", "code": code, "message": message.into() })
}

/// `over` says that the app no longer waits, `looks` that a person has the app
/// in front of them. Home does not go through the contacts for nobody.
pub(in crate::api) async fn answer(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
    call: &PeopleCall,
    since: Instant,
    over: impl Fn() -> bool,
    looks: impl Fn() -> bool,
) -> Value {
    use elastos_compute::providers::screen::words::Service::{Contacts, Profile};
    let (service, operation, params) = match call {
        PeopleCall::Opened {} => return json!({ "status": "ok" }),
        PeopleCall::Summary {
            seen,
            find,
            blocked,
        } => {
            let asked = (find.as_str(), *blocked);
            return news(state, context, seen.as_deref(), asked, since, over, looks).await;
        }
        // The page's routes refuse a visitor's changes before they get here.
        _ if !state.keeps_reads(context) => {
            return refused("denied", say!("server.guests_cannot_save_on_this_home"));
        }
        PeopleCall::Look { id } => {
            let instead = say!("server.could_not_complete_that_try_again");
            let found = contacts::people_contact_look_for(state, context, id).await;
            return match people_service::settled(found, instead).await {
                Ok(said) => {
                    let message = said["message"].as_str().unwrap_or_default();
                    // `new` says that a request to this person may go out.
                    let mut data = json!({
                        "message": people_service::plain(message),
                        "new": said["status"] == "new",
                    });
                    if said["person"].is_string() {
                        data["person"] = said["person"].clone();
                    }
                    json!({ "status": "ok", "data": data })
                }
                Err(refusal) => refused_by(refusal),
            };
        }
        PeopleCall::Profile { name } => (Profile, "rename", json!({ "name": name })),
        PeopleCall::Public { enabled } => (Profile, "public", json!({ "on": enabled })),
        PeopleCall::Refresh {} => (Contacts, "refresh", json!({})),
        PeopleCall::Request { visible } => (Contacts, "ask", json!({ "id": visible })),
        PeopleCall::Add { id, person } => (Contacts, "add", json!({ "id": id, "person": person })),
        PeopleCall::Remove { contact } => (Contacts, "remove", json!({ "id": contact })),
        PeopleCall::Unblock { contact } => (Contacts, "unblock", json!({ "id": contact })),
        PeopleCall::Confirm { contact, digits } => {
            let params = json!({ "id": contact, "digits": digits });
            (Contacts, "confirm", params)
        }
    };
    match people_service::answer(state, context, true, service, operation, params).await {
        Ok(done) => {
            // The screen itself says whether Public is on.
            let told = operation != "public";
            let message = done["message"]
                .as_str()
                .filter(|_| told)
                .unwrap_or_default();
            json!({ "status": "ok", "data": { "message": message } })
        }
        Err(refusal) => refused_by(refusal),
    }
}

fn refused_by(refusal: elastos_compute::providers::screen::words::Refused) -> Value {
    use elastos_compute::providers::screen::words::Why;
    let code = match refusal.why {
        Why::Denied => "denied",
        Why::Invalid | Why::Conflict | Why::NotFound => "refused",
        Why::Unavailable | Why::Timeout | Why::Internal => "unavailable",
    };
    refused(code, refusal.said)
}

async fn news(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
    seen: Option<&str>,
    asked: (&str, bool),
    since: Instant,
    over: impl Fn() -> bool,
    looks: impl Fn() -> bool,
) -> Value {
    loop {
        if over() {
            return refused("stopped", say!("server.people_is_closing"));
        }
        if seen.is_none() || looks() {
            let picture = match home::people_for(state, context.clone()).await {
                Ok(found) => {
                    let numbers = own_number(state, context, seen.is_none());
                    let in_community = shown_in_community(state, context);
                    picture(found, asked, in_community, numbers)
                }
                Err(error) => {
                    tracing::warn!("People could not be read: {error:#}");
                    return refused(
                        "unavailable",
                        say!("server.people_could_not_load_try_again"),
                    );
                }
            };
            if seen != picture["seen"].as_str() {
                return json!({ "status": "ok", "data": picture });
            }
        }
        if since.elapsed() + LOOK_AGAIN > WAIT {
            return json!({ "status": "ok", "data": { "seen": seen } });
        }
        tokio::time::sleep(LOOK_AGAIN).await;
    }
}

/// Contacts, then requests that wait for an answer, then everybody a contact
/// ended with or never began with. Only the first are counted as contacts.
fn standing(contact: &super::HomePeopleContactSummary) -> u8 {
    match contact.relationship.as_str() {
        "connected" | "conversation" => 0,
        // One who waits for the digits still is a contact.
        "requested" | "on_hold" => 1,
        _ => 2,
    }
}

/// Where a row stands: by its standing, and there by name. One without a name
/// comes last.
fn place(contact: &super::HomePeopleContactSummary) -> (u8, bool, String) {
    let name = contact.display_name.trim();
    let order = crate::letter_forms::for_order(name);
    (standing(contact), name.is_empty(), order)
}

/// Everybody with `find` in their name, however its letters are written. Who has
/// just this name comes before those who have more in theirs.
fn with_name<'a>(
    all: &[&'a super::HomePeopleContactSummary],
    find: &str,
    called: impl Fn(&super::HomePeopleContactSummary) -> String,
) -> Vec<&'a super::HomePeopleContactSummary> {
    let plain =
        |text: &str| crate::letter_forms::composed(&text.trim().to_lowercase()).into_owned();
    let wanted = plain(find);
    let mut found = all.to_vec();
    if !wanted.is_empty() {
        found.retain(|contact| plain(&called(contact)).contains(&wanted));
        found.sort_by_cached_key(|contact| plain(&called(contact)) != wanted);
    }
    found
}

pub(super) fn shown_in_community(state: &GatewayState, context: &HomeLaunchTokenContext) -> bool {
    let presence = super::gateway_collaboration_presence::community_presence_state(state, context);
    matches!(presence, Some("always" | "while_open"))
}

/// `None` when a number means nothing here, else the one that this person has.
pub(super) fn own_number(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
    opened: bool,
) -> Option<OwnNumber> {
    let people = state.collaboration_discovery_service.as_ref()?;
    let numbers = people.direct_message_service();
    let person = context.principal_id();
    numbers.own_number(&state.data_dir, person, opened, Instant::now())
}

/// Another text when People shows another number, or should have Home ask for it
/// again. This asks nobody.
pub(super) async fn number_signature(state: &GatewayState, profile: &str) -> Option<String> {
    let people = state.collaboration_discovery_service.as_ref()?;
    let numbers = people.direct_message_service();
    let news = numbers.number_news(&state.data_dir, profile, Instant::now());
    let (own, due) = news.await?;
    let number = own.number.unwrap_or_default();
    Some(format!("number:{number}:{}:{due}", own.known))
}

/// What the app shows, under a name that changes with it.
fn picture(
    found: home::PeopleFound,
    (find, blocked): (&str, bool),
    in_community: bool,
    numbers: Option<OwnNumber>,
) -> Value {
    let ready = found.identity.profile_readiness.as_ref();
    let name = found
        .identity
        .profile
        .as_ref()
        .map(|profile| profile.display_name.trim());
    let state = match (ready.map(|ready| ready.status), name) {
        (Some("ready"), Some(name)) if !name.is_empty() => "ready",
        (Some("setup_required"), _) => "setup",
        _ => "unavailable",
    };
    // A row without a name is a request that waits for the other's Profile.
    // Anything else without one is damaged, and is not shown.
    let shown = |contact: &&super::HomePeopleContactSummary| {
        !contact.display_name.trim().is_empty() || contact.relationship == "requested"
    };
    let mut all: Vec<_> = match blocked {
        true => found.people.blocked.iter().collect(),
        false => found.people.contacts.iter().filter(shown).collect(),
    };
    all.sort_by_cached_key(|contact| place(contact));
    let connected = all.iter().filter(|contact| standing(contact) == 0);
    // Somebody can be blocked by their ID before Home has a name for them.
    let called = |contact: &super::HomePeopleContactSummary| {
        let name = contact.display_name.clone();
        match contact.remote_profile_did.as_deref() {
            Some(id) if blocked && name.trim().is_empty() => {
                format!("ID ending in {}", &id[id.len().saturating_sub(6)..])
            }
            _ => name,
        }
    };
    let matches = with_name(&all, find, called);
    let rows = matches.iter().take(ROWS).map(|contact| {
        let mut row = json!({
            "id": contact.contact_id,
            "name": called(contact),
            "relationship": contact.relationship,
            "reachable": contact.reachable,
            "undelivered": contact.delivery_detail.is_some(),
            "can_message": contact.can_message && contact.conversation_id.is_some(),
        });
        if contact.relationship == "connected" {
            if let Some(id) = &contact.remote_profile_did {
                // The one to hand on names the key they have now.
                row["public_id"] = json!(found.shared_ids.get(id).unwrap_or(id));
            }
        }
        row
    });
    let rows: Vec<_> = rows.collect();
    let waiting = |contact: &&super::HomePeopleContactSummary| {
        contact.relationship == "requested" && contact.delivery_detail.is_some()
    };
    let public = &found.discovery;
    let visible = public.discovered_peers.iter().take(ROWS).map(|person| {
        json!({ "id": person.advertisement_id, "name": person.display_name, "status": person.status })
    });
    let visible: Vec<_> = visible.collect();
    let mut picture = json!({
        "find": find.trim(),
        "id": found.profile_id.unwrap_or_default(),
        "requests": public.request_count,
        "in_community": in_community,
        "numbers": numbers.is_some(),
        "number_unknown": numbers.as_ref().is_some_and(|own| !own.known),
        "number": numbers.and_then(|own| own.number).unwrap_or_default(),
        "profile": {
            "state": state,
            "name": name.unwrap_or_default(),
            "suggested": found.identity.profile_setup_display_name.unwrap_or_default(),
        },
        "contacts": {
            "all": all.len(),
            "connected": connected.count(),
            "found": matches.len(),
            "undelivered": all.iter().any(waiting),
            "rows": rows,
        },
        "blocked": { "all": found.people.blocked.len(), "shown": blocked },
        "public": {
            "configured": public.configured,
            "enabled": public.enabled,
            "status": public.status,
            "message": public.status_message,
            "all": public.discovered_peers.len(),
            "rows": visible,
        },
    });
    let seen = {
        use sha2::{Digest as _, Sha256};
        hex::encode(Sha256::digest(picture.to_string().as_bytes()))
    };
    picture["seen"] = Value::String(seen);
    picture
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contacts_stand_by_name_and_the_ended_ones_last() {
        let contact = |name: &str, relationship: &str| super::super::HomePeopleContactSummary {
            contact_id: format!("contact:{name}"),
            remote_profile_did: None,
            added_at: 0,
            conversation_id: None,
            display_name: name.into(),
            handle: None,
            relationship: relationship.into(),
            can_message: false,
            device_label: None,
            profile_card: None,
            last_seen_at: None,
            reachable: None,
            delivery_detail: None,
        };
        let mut rows = [
            contact("", "requested"),
            contact("Ada", "removed"),
            contact("zoe", "connected"),
            contact("Ben", "declined"),
            contact("Eve", "conversation"),
            contact("Carl", "requested"),
            contact("E\u{301}mile", "connected"),
            contact("Anna", "connected"),
            contact("Dora", "removed_you"),
            contact("Bob", "connected"),
        ];
        rows.sort_by_cached_key(place);
        let names = rows.each_ref().map(|row| row.display_name.as_str());
        assert_eq!(
            names,
            [
                "Anna",
                "Bob",
                "E\u{301}mile",
                "Eve",
                "zoe",
                "Carl",
                "",
                "Ada",
                "Ben",
                "Dora"
            ]
        );
        assert_eq!(rows.iter().filter(|row| standing(row) == 0).count(), 5);

        // The whole name of one is a part of the others.
        let rows =
            ["Anna", "Joann", "Bob", "Ann", "Anne\u{301}"].map(|name| contact(name, "connected"));
        let all: Vec<_> = rows.iter().collect();
        let found = |find: &str| {
            let found = with_name(&all, find, |contact| contact.display_name.clone()).into_iter();
            found
                .map(|row| row.display_name.as_str())
                .collect::<Vec<_>>()
        };
        assert_eq!(found(" ann "), ["Ann", "Anna", "Joann", "Anne\u{301}"]);
        assert_eq!(found("ann\u{e9}"), ["Anne\u{301}"]);
        assert_eq!(found("").len(), all.len());
    }
}
