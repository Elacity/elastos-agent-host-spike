//! System's Advanced part of Connection: a second connection beside the one
//! Home started with, which of the two carries messages, and which one the
//! last messages used. There only while the owner has switched it on.
use super::gateway_home_connection::refuse;
use super::*;
use crate::connection_lines::{self as lines, person_key, Became, Lines, Place, Refusal, Rule};
use crate::connection_module::{self, ChoiceRefusal};

const OPERATION: &str = "system.connections.second";

#[derive(Deserialize)]
#[serde(tag = "change", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Change {
    /// `null` goes back to one connection.
    Second {
        #[serde(deserialize_with = "Deserialize::deserialize")]
        connection: Option<String>,
        #[serde(default)]
        step_up_token: String,
    },
    /// `null` takes a rule away.
    Everything {
        #[serde(deserialize_with = "Deserialize::deserialize")]
        rule: Option<Rule>,
    },
    App {
        app: String,
        #[serde(deserialize_with = "Deserialize::deserialize")]
        rule: Option<Rule>,
    },
    /// `person` is the short name from this owner's own list.
    Person {
        person: String,
        #[serde(deserialize_with = "Deserialize::deserialize")]
        rule: Option<Rule>,
    },
}

#[derive(Serialize)]
struct Chooser {
    id: String,
    /// None for an app: the page knows how it calls apps.
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    rule: Option<Rule>,
}

#[derive(Serialize)]
struct Message {
    at: u64,
    app: String,
    /// None when the person is no contact any more.
    person: Option<String>,
    connection: Option<String>,
    instead_of: Option<String>,
    became: Became,
}

/// The signed-in owner, with their own Profile and the names of their
/// contacts. Another owner of this Home sees neither these names nor messages.
struct Asking {
    from: String,
    /// Profile and name.
    contacts: Vec<(String, String)>,
}

fn asking(state: &GatewayState, headers: &HeaderMap) -> Result<Option<Asking>, Box<Response>> {
    let home = &state.data_dir;
    let context = gateway_home_system_ai_provider::require_system_passkey_admin(home, headers)
        .ok()
        .filter(|c| c.root().kind() == Some(crate::auth::PrincipalKind::Human))
        .ok_or_else(|| Box::new(refuse(StatusCode::FORBIDDEN, "admin passkey required")))?;
    let service = state.collaboration_discovery_service.as_ref();
    let own =
        gateway_home_system::load_configured_contact_authority_for_context(home, &context, service)
            .and_then(|authority| {
                let Some(authority) = authority else {
                    return Ok(None);
                };
                let known = authority.store.snapshot()?;
                let named = known.contacts().iter().map(|contact| {
                    let name = contact.remote_display_name().to_string();
                    (contact.remote_profile_did().to_string(), name)
                });
                Ok(Some(Asking {
                    from: authority.store.local_profile_did().to_string(),
                    contacts: named.collect(),
                }))
            });
    // The owner can always go back to one connection, also without contacts.
    Ok(own.unwrap_or_else(|error| {
        tracing::warn!("the contacts cannot be listed beside the connections: {error:#}");
        None
    }))
}

fn shown(home: &FsPath, open: &Lines, asking: Option<&Asking>) -> Response {
    let modules = match connection_module::view(home) {
        Ok(view) => (view.supported, view.modules),
        Err(error) => {
            tracing::warn!("the connection modules cannot be listed: {error:#}");
            return refuse(
                StatusCode::SERVICE_UNAVAILABLE,
                say!("server.home_cannot_read_its_approved_modules"),
            );
        }
    };
    let now = open.now();
    let used = asking
        .map(|own| open.used_by(&own.from))
        .unwrap_or_default();
    let name_of = |to: &str| {
        let known = asking.and_then(|own| own.contacts.iter().find(|(did, _)| did == to));
        known.map(|(_, name)| name.clone())
    };
    // An app gets its line the first time it sends a message.
    let mut apps = vec![lines::CHAT.to_string()];
    let seen = used.iter().map(|used| &used.about.app);
    for app in now.settings.apps.keys().chain(seen) {
        if !apps.contains(app) {
            apps.push(app.clone());
        }
    }
    let apps = apps.into_iter().map(|id| Chooser {
        rule: now.settings.apps.get(&id).cloned(),
        name: None,
        id,
    });
    let people = asking.into_iter().flat_map(|own| {
        own.contacts.iter().map(|(did, name)| {
            let id = person_key(&own.from, did);
            Chooser {
                rule: now.settings.people.get(&id).cloned(),
                name: Some(name.clone()),
                id,
            }
        })
    });
    let messages = used.iter().map(|used| Message {
        at: used.at,
        app: used.about.app.clone(),
        person: name_of(&used.about.to),
        connection: used.connection.clone(),
        instead_of: used.instead_of.clone(),
        became: used.became,
    });
    Json(serde_json::json!({
        "supported": modules.0,
        "modules": modules.1,
        "first": now.first,
        "second": now.settings.second,
        "second_in_use": now.second_in_use,
        "problem": now.problem,
        "everything": now.settings.everything,
        "apps": apps.collect::<Vec<_>>(),
        "people": people.collect::<Vec<_>>(),
        "messages": messages.collect::<Vec<_>>(),
    }))
    .into_response()
}

fn open_lines(home: &FsPath) -> Result<std::sync::Arc<Lines>, Box<Response>> {
    lines::running(home).ok_or_else(|| {
        let why = say!("server.two_connections_at_once_are_switched_off_on");
        Box::new(refuse(StatusCode::NOT_FOUND, why))
    })
}

pub(super) async fn read(State(state): State<GatewayState>, headers: HeaderMap) -> Response {
    let asking = match asking(&state, &headers) {
        Ok(asking) => asking,
        Err(refusal) => return *refusal,
    };
    match open_lines(&state.data_dir) {
        Ok(open) => shown(&state.data_dir, &open, asking.as_ref()),
        Err(refusal) => *refusal,
    }
}

/// A second connection needs a fresh passkey, because Home then reaches other
/// Homes in one more way. The way back, and the choice between two that are
/// already allowed, need only the signed-in owner.
pub(super) async fn save(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Json(change): Json<Change>,
) -> Response {
    let home = state.data_dir.clone();
    let asking = match asking(&state, &headers) {
        Ok(asking) => asking,
        Err(refusal) => return *refusal,
    };
    let open = match open_lines(&home) {
        Ok(open) => open,
        Err(refusal) => return *refusal,
    };
    let changed = match change {
        Change::Second {
            connection,
            step_up_token,
        } => {
            let (lines, home) = (open.clone(), home.clone());
            // The change finishes even when the page goes away.
            let work = tokio::spawn(async move {
                let id = connection.as_deref();
                let confirmed = || {
                    require_home_launch_token_binding(&home, &headers, &[SYSTEM_CAPSULE_ID])
                        .is_ok_and(|launch| {
                            let intent = serde_json::json!({"connection": id});
                            let proof = &step_up_token;
                            consume_passkey_step_up_token(
                                &home, proof, &launch, 180, OPERATION, &intent,
                            )
                            .is_ok()
                        })
                };
                lines.choose_second(id, confirmed).await
            });
            work.await.unwrap_or_else(|error| Err(error.into()))
        }
        Change::Everything { rule } => open.choose_rule(Place::Everything, rule),
        Change::App { app, rule } if app.len() <= 128 && !app.is_empty() => {
            open.choose_rule(Place::App(app), rule)
        }
        Change::Person { person, rule }
            if asking.as_ref().is_some_and(|own| {
                let mut known = own.contacts.iter();
                known.any(|(did, _)| person_key(&own.from, did) == person)
            }) =>
        {
            open.choose_rule(Place::Person(person), rule)
        }
        _ => return refuse(StatusCode::CONFLICT, say!("server.choose_from_the_list")),
    };
    let Err(error) = changed else {
        return shown(&home, &open, asking.as_ref());
    };
    match (
        error.downcast_ref::<Refusal>(),
        error.downcast_ref::<ChoiceRefusal>(),
    ) {
        (Some(why @ Refusal::NotConfirmed), _) => refuse(StatusCode::FORBIDDEN, why),
        (Some(why), _) => refuse(StatusCode::CONFLICT, why),
        (_, Some(why)) => refuse(StatusCode::CONFLICT, why),
        _ => {
            tracing::warn!("the choice of connections cannot be saved: {error:#}");
            refuse(
                StatusCode::SERVICE_UNAVAILABLE,
                say!("server.home_could_not_save_the_choice_check_home"),
            )
        }
    }
}
