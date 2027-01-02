use super::*;

fn home_desktop_uri(context: &HomeLaunchTokenContext) -> String {
    format!("{}/Desktop", home_browser_localhost_root(context))
}

pub(super) fn standard_home_desktop_objects_summary() -> HomeDesktopObjectsSummary {
    HomeDesktopObjectsSummary {
        schema: HOME_DESKTOP_OBJECTS_SCHEMA.to_string(),
        uri: String::new(),
        objects: Vec::new(),
        stale: false,
        error: None,
    }
}

pub(super) async fn home_desktop_objects_summary(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
) -> HomeDesktopObjectsSummary {
    let uri = home_desktop_uri(context);
    let Some(registry) = state.provider_registry.as_ref() else {
        return HomeDesktopObjectsSummary {
            schema: HOME_DESKTOP_OBJECTS_SCHEMA.to_string(),
            uri,
            objects: Vec::new(),
            stale: true,
            error: Some("object provider registry unavailable".to_string()),
        };
    };
    let request = serde_json::json!({
        "op": "list",
        "principal_id": context.principal_id(),
        "uri": uri,
    });
    let answer = crate::library::ask_for_home(registry, &state.data_dir, &request).await;
    let response = match answer {
        Some(Ok(response)) => response,
        // Stale without an error: the page keeps what it shows and asks again.
        None => {
            return HomeDesktopObjectsSummary {
                schema: HOME_DESKTOP_OBJECTS_SCHEMA.to_string(),
                uri,
                objects: Vec::new(),
                stale: true,
                error: None,
            }
        }
        Some(Err(err)) => {
            return HomeDesktopObjectsSummary {
                schema: HOME_DESKTOP_OBJECTS_SCHEMA.to_string(),
                uri,
                objects: Vec::new(),
                stale: true,
                error: Some(format!("object provider failed to list Desktop: {err}")),
            }
        }
    };
    if response.get("status").and_then(serde_json::Value::as_str) != Some("ok") {
        return HomeDesktopObjectsSummary {
            schema: HOME_DESKTOP_OBJECTS_SCHEMA.to_string(),
            uri: request
                .get("uri")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default()
                .to_string(),
            objects: Vec::new(),
            stale: true,
            error: Some(
                response
                    .get("message")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("object provider failed to list Desktop")
                    .to_string(),
            ),
        };
    }
    let data = response.get("data").and_then(serde_json::Value::as_object);
    let mut objects = data
        .and_then(|data| data.get("objects"))
        .and_then(serde_json::Value::as_array)
        .cloned()
        .unwrap_or_default();
    let trash = home_trash_desktop_object(state, context).await;
    let stale = trash.is_none();
    objects.extend(trash.flatten());
    let uri = data
        .and_then(|data| data.get("uri"))
        .and_then(serde_json::Value::as_str)
        .unwrap_or_else(|| {
            request
                .get("uri")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("")
        })
        .to_string();
    HomeDesktopObjectsSummary {
        schema: HOME_DESKTOP_OBJECTS_SCHEMA.to_string(),
        uri,
        objects,
        stale,
        error: None,
    }
}

/// `None` when the file helper is at work on something longer.
async fn home_trash_desktop_object(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
) -> Option<Option<serde_json::Value>> {
    let Some(registry) = state.provider_registry.as_ref() else {
        return Some(None);
    };
    let request = serde_json::json!({
        "op": "roots",
        "principal_id": context.principal_id(),
    });
    let answer = crate::library::ask_for_home(registry, &state.data_dir, &request).await?;
    Some(answer.ok().as_ref().and_then(trash_desktop_object))
}

fn trash_desktop_object(response: &serde_json::Value) -> Option<serde_json::Value> {
    if response.get("status").and_then(serde_json::Value::as_str) != Some("ok") {
        return None;
    }
    let roots = response
        .get("data")
        .and_then(|data| data.get("roots"))
        .and_then(serde_json::Value::as_array)?;
    let trash = roots
        .iter()
        .find(|root| root.get("id").and_then(serde_json::Value::as_str) == Some("trash"))?;
    let uri = trash
        .get("uri")
        .and_then(serde_json::Value::as_str)
        .filter(|uri| !uri.trim().is_empty())?;
    let metadata = trash.get("metadata").and_then(serde_json::Value::as_object);
    let empty = metadata
        .and_then(|metadata| metadata.get("empty"))
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(true);
    let item_count = metadata
        .and_then(|metadata| metadata.get("item_count"))
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    Some(serde_json::json!({
        "uri": uri,
        "name": "Trash",
        "kind": "directory",
        "mime": "inode/directory",
        "capabilities": trash
            .get("capabilities")
            .cloned()
            .unwrap_or_else(|| serde_json::json!(["open", "list", "properties"])),
        "metadata": {
            "schema": HOME_SYSTEM_DESKTOP_OBJECT_SCHEMA,
            "system_kind": "trash",
            "empty": empty,
            "item_count": item_count,
            "provider_root": trash,
        },
    }))
}

/// What the Desktop was when the file helper last answered, by Home and person.
/// A helper that is at work is no change of the Desktop.
static DESKTOP_LAST_SEEN: std::sync::Mutex<BTreeMap<(PathBuf, String), DesktopSeen>> =
    std::sync::Mutex::new(BTreeMap::new());

/// While the log of the person's files stays the same, the helper is asked
/// again after this time.
const DESKTOP_ASK_ANYWAY: Duration = Duration::from_secs(30);

struct DesktopSeen {
    signature: Vec<String>,
    /// The state of the log before a whole answer, and when that answer came.
    whole: Option<(String, std::time::Instant)>,
}

#[cfg(all(test, unix))]
pub(in crate::api::gateway) fn age_desktop_seen(data_dir: &std::path::Path, principal_id: &str) {
    let who = (data_dir.to_path_buf(), principal_id.to_string());
    let mut seen = DESKTOP_LAST_SEEN.lock().unwrap();
    let (_, at) = seen.get_mut(&who).unwrap().whole.as_mut().unwrap();
    *at -= DESKTOP_ASK_ANYWAY;
}

pub(super) async fn home_desktop_events_signature(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
) -> Vec<String> {
    let last_seen = || {
        DESKTOP_LAST_SEEN
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    };
    let who = (state.data_dir.clone(), context.principal_id().to_string());
    let Some(registry) = state.provider_registry.as_ref() else {
        return Vec::new();
    };
    let root = home_browser_localhost_root(context);
    // Before the helper is asked, so that a change during the answer is seen next.
    let log = crate::library::library_event_log_state(&state.data_dir, &root);
    let helper = registry.has_provider("object").await
        || registry
            .sub_provider_schemes()
            .await
            .iter()
            .any(|scheme| scheme == "object");
    let stamp = format!("{root}:{helper}:{log}");
    if let Some(seen) = last_seen().get(&who) {
        if let Some((before, at)) = &seen.whole {
            if *before == stamp && at.elapsed() < DESKTOP_ASK_ANYWAY {
                return seen.signature.clone();
            }
        }
    }
    let asked = std::time::Instant::now();
    let mut whole = true;
    let mut signature = Vec::new();
    for uri in [home_desktop_uri(context), format!("{root}/.Trash")] {
        let request = serde_json::json!({
            "op": "events",
            "principal_id": context.principal_id(),
            "uri": uri,
            "limit": 32,
        });
        let answer = crate::library::ask_for_home(registry, &state.data_dir, &request).await;
        let response = match answer {
            Some(Ok(response)) => response,
            Some(Err(_)) => {
                whole = false;
                continue;
            }
            None => {
                let seen = last_seen();
                return seen
                    .get(&who)
                    .map(|seen| seen.signature.clone())
                    .unwrap_or_default();
            }
        };
        let Some(events) = response
            .get("data")
            .and_then(|data| data.get("events"))
            .and_then(serde_json::Value::as_array)
        else {
            whole = false;
            continue;
        };
        whole &= response["data"]["schema"] == "elastos.library.events/v1";
        signature.extend(events.iter().map(|event| {
            format!(
                "{}:{}:{}",
                event
                    .get("event_id")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default(),
                event
                    .get("op")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default(),
                event
                    .get("at")
                    .and_then(serde_json::Value::as_u64)
                    .unwrap_or_default()
            )
        }));
    }
    signature.sort();
    // Events without a log come from somewhere this state does not see.
    whole &= !log.is_empty() || signature.is_empty();
    let seen = DesktopSeen {
        signature: signature.clone(),
        whole: whole.then_some((stamp, asked)),
    };
    last_seen().insert(who, seen);
    signature
}
