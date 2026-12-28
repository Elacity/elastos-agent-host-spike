//! What Home's own People app may ask, and Home's answers.
//!
//! The app runs apart, without contacts and keys. Its calls come through the
//! private door between Home's two processes, which knows who opened the app.
//! The answers come from the same functions that the `/api/apps/people` routes
//! use, so there is one way to change a contact.

use std::time::{Duration, Instant};

use axum::response::Response;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::gateway_home_system as home;
use super::{GatewayState, HomeLaunchTokenContext};

/// The name of the app in Home's release. No other app can be installed with it.
pub(crate) const NAME: &str = "people";
/// Contacts and public people in one answer. The app finds others by name.
const ROWS: usize = 200;
/// How long Home waits for something new before it says that nothing is.
const WAIT: Duration = Duration::from_secs(25);
const LOOK_AGAIN: Duration = Duration::from_secs(2);
const ANSWER_MAX: usize = 1024 * 1024;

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
    /// Ask somebody by their ID.
    Add {
        id: String,
    },
    Remove {
        contact: String,
    },
}

impl PeopleCall {
    /// An app's operation with its parameters. The question about the app
    /// itself is Home's and no operation.
    pub(crate) fn read(operation: &str, params: Value) -> Option<Self> {
        let call = serde_json::from_value(json!({ operation: params })).ok()?;
        (!matches!(call, Self::Opened {})).then_some(call)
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
            true => "Home needs longer than usual. Look here again before you repeat this.",
            false => "Home did not answer. Try again.",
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
    let (response, done) = match call {
        PeopleCall::Opened {} => return json!({ "status": "ok" }),
        PeopleCall::Summary { seen, find } => {
            return news(state, context, seen.as_deref(), find, since, over, looks).await;
        }
        // The page's routes refuse a visitor's changes before they get here.
        _ if !state.keeps_reads(context) => {
            return refused("denied", "Guests cannot save on this Home.");
        }
        PeopleCall::Profile { name } => {
            if crate::collaboration_profile_authority::clean_profile_display_name(name).is_err() {
                return refused("refused", ANOTHER_NAME);
            }
            let had = home::profile_to_open_home(&state.data_dir, context).is_some();
            let (state, context, name) = (state.clone(), context.clone(), name.clone());
            let saved = tokio::task::spawn_blocking(move || {
                home::people_profile_update_for(&state, context, &name)
            });
            let Ok(response) = saved.await else {
                return refused("unavailable", PROFILE_NOT_SAVED);
            };
            (
                response,
                ["Profile created.", "Profile saved."][usize::from(had)],
            )
        }
        PeopleCall::Public { enabled } => {
            let changed = home::people_discovery_update_for(state, context, *enabled).await;
            (changed, "")
        }
        PeopleCall::Refresh {} => (home::people_discovery_refresh_for(state, context).await, ""),
        PeopleCall::Request { visible } => {
            let asked = home::people_discovery_request_for(state, context, visible).await;
            (asked, "Request sent.")
        }
        PeopleCall::Look { id } => {
            let found = home::people_contact_look_for(state, context, id).await;
            (found, "")
        }
        PeopleCall::Add { id } => {
            let asked = home::people_contact_request_for(state, context.clone(), id).await;
            (asked, "")
        }
        PeopleCall::Remove { contact } => {
            let removed = home::people_contact_remove_for(state, context.clone(), contact).await;
            (removed, "Removed from People.")
        }
    };
    told(call, response, done).await
}

const PROFILE_NOT_SAVED: &str = "Could not save your Profile. Try again.";
/// Too long, empty, with a slash, or a word that Home uses itself.
const ANOTHER_NAME: &str = "Choose another name: a short one of your own, without a slash.";

/// A page's response as the app hears it.
async fn told(call: &PeopleCall, response: Response, done: &str) -> Value {
    let status = response.status();
    let body = axum::body::to_bytes(response.into_body(), ANSWER_MAX).await;
    let body = body.unwrap_or_default();
    let json: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let said = |field: &str| json[field].as_str().unwrap_or_default().trim().to_string();
    if status.is_success() {
        let message = match done {
            "" if matches!(call, PeopleCall::Add { .. } | PeopleCall::Look { .. }) => {
                plain(&said("message"))
            }
            done => done.to_string(),
        };
        // `new` says that a request to this person may go out.
        let data = match call {
            PeopleCall::Look { .. } => {
                json!({ "message": message, "new": said("status") == "new" })
            }
            _ => json!({ "message": message }),
        };
        return json!({ "status": "ok", "data": data });
    }
    let words = [
        said("error"),
        said("message"),
        String::from_utf8_lossy(&body).trim().to_string(),
    ];
    let words = words
        .into_iter()
        .find(|words| !words.is_empty())
        .unwrap_or_default();
    let instead = match call {
        PeopleCall::Profile { .. } => PROFILE_NOT_SAVED,
        PeopleCall::Add { .. } | PeopleCall::Request { .. } => {
            "Could not send the request. Try again."
        }
        _ => "Could not complete that. Try again.",
    };
    // A refusal that is meant for the person says so by its status. Others
    // describe Home's own parts and stay in its log.
    let for_the_person = matches!(status.as_u16(), 400 | 409 | 429) && !words.is_empty();
    match for_the_person && !technical(&words) {
        true => refused("refused", plain(&words)),
        false => {
            tracing::warn!(%status, "People could not make a change");
            refused("unavailable", instead)
        }
    }
}

fn technical(words: &str) -> bool {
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
fn plain(words: &str) -> String {
    words
        .replace("a DID", "an ID")
        .replace("DID", "ID")
        .replace("A ID", "An ID")
}

async fn news(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
    seen: Option<&str>,
    find: &str,
    since: Instant,
    over: impl Fn() -> bool,
    looks: impl Fn() -> bool,
) -> Value {
    loop {
        if over() {
            return refused("stopped", "People is closing.");
        }
        if seen.is_none() || looks() {
            let picture = match home::people_for(state, context.clone()).await {
                Ok(found) => picture(found, find, shown_in_community(state, context)),
                Err(error) => {
                    tracing::warn!("People could not be read: {error:#}");
                    return refused("unavailable", "People could not load. Try again.");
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
        "requested" => 1,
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
) -> Vec<&'a super::HomePeopleContactSummary> {
    let plain =
        |text: &str| crate::letter_forms::composed(&text.trim().to_lowercase()).into_owned();
    let wanted = plain(find);
    let mut found = all.to_vec();
    if !wanted.is_empty() {
        found.retain(|contact| plain(&contact.display_name).contains(&wanted));
        found.sort_by_cached_key(|contact| plain(&contact.display_name) != wanted);
    }
    found
}

fn shown_in_community(state: &GatewayState, context: &HomeLaunchTokenContext) -> bool {
    let presence = super::gateway_collaboration_presence::community_presence_state(state, context);
    matches!(presence, Some("always" | "while_open"))
}

/// What the app shows, under a name that changes with it.
fn picture(found: home::PeopleFound, find: &str, in_community: bool) -> Value {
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
    let mut all: Vec<_> = found.people.contacts.iter().filter(shown).collect();
    all.sort_by_cached_key(|contact| place(contact));
    let connected = all.iter().filter(|contact| standing(contact) == 0);
    let matches = with_name(&all, find);
    let rows = matches.iter().take(ROWS).map(|contact| {
        json!({
            "id": contact.contact_id,
            "name": contact.display_name,
            "relationship": contact.relationship,
            "reachable": contact.reachable,
            "undelivered": contact.delivery_detail.is_some(),
            "can_message": contact.can_message && contact.conversation_id.is_some(),
        })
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
            let found = with_name(&all, find).into_iter();
            found
                .map(|row| row.display_name.as_str())
                .collect::<Vec<_>>()
        };
        assert_eq!(found(" ann "), ["Ann", "Anna", "Joann", "Anne\u{301}"]);
        assert_eq!(found("ann\u{e9}"), ["Anne\u{301}"]);
        assert_eq!(found("").len(), all.len());
    }
}
