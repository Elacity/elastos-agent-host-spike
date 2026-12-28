//! System's Connection section: the owner sees the approved connection modules
//! and chooses the one that the next start of Home uses.
use super::*;
use crate::connection_module::{self, ChoiceRefusal};

const OPERATION: &str = "system.connection.set";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Change {
    /// `null` is the built-in connection.
    #[serde(deserialize_with = "Deserialize::deserialize")]
    bundle_cid: Option<String>,
    #[serde(default)]
    step_up_token: String,
}

fn refuse(status: StatusCode, why: impl ToString) -> Response {
    (status, Json(serde_json::json!({"error": why.to_string()}))).into_response()
}

fn owner(home: &FsPath, headers: &HeaderMap) -> bool {
    gateway_home_system_ai_provider::require_system_passkey_admin(home, headers)
        .is_ok_and(|c| c.root().kind() == Some(crate::auth::PrincipalKind::Human))
}

fn shown(home: &FsPath) -> Response {
    match connection_module::view(home) {
        Ok(view) => Json(view).into_response(),
        Err(error) => {
            tracing::warn!("the connection modules cannot be listed: {error:#}");
            refuse(
                StatusCode::SERVICE_UNAVAILABLE,
                "Home cannot read its approved modules.",
            )
        }
    }
}

pub(super) async fn read(State(state): State<GatewayState>, headers: HeaderMap) -> Response {
    if !owner(&state.data_dir, &headers) {
        return refuse(StatusCode::FORBIDDEN, "admin passkey required");
    }
    // System hides the whole section then: there is no other Home to reach.
    if crate::release_left_out::leaves_out(&state.data_dir, crate::release_left_out::PEOPLE) {
        return refuse(
            StatusCode::NOT_FOUND,
            "This version of Home does not connect to other people's Homes.",
        );
    }
    shown(&state.data_dir)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Removal {
    bundle_cid: String,
}

/// Remove an approved module, its files and its approval. The one in use
/// stops at once. This only takes away, so the signed-in owner is enough.
pub(super) async fn remove(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Json(gone): Json<Removal>,
) -> Response {
    if !owner(&state.data_dir, &headers) {
        return refuse(StatusCode::FORBIDDEN, "admin passkey required");
    }
    // The task finishes even when the page goes away.
    let home = state.data_dir.clone();
    let removed = tokio::spawn(async move {
        let modules = crate::provider_install::carrier_library_grants(&home)?;
        let known = modules.iter().any(|(cid, _)| *cid == gone.bundle_cid);
        anyhow::ensure!(known, ChoiceRefusal::NotApproved);
        crate::provider_install::uninstall_provider_bundle(&home, &gone.bundle_cid).await
    });
    match removed.await.unwrap_or_else(|error| Err(error.into())) {
        Ok(()) => shown(&state.data_dir),
        Err(error) if error.is::<ChoiceRefusal>() => {
            refuse(StatusCode::CONFLICT, "This module is not on this Home.")
        }
        Err(error) => {
            tracing::warn!("the connection module cannot be removed: {error:#}");
            refuse(
                StatusCode::SERVICE_UNAVAILABLE,
                "Home could not remove the module. Try again.",
            )
        }
    }
}

/// A module needs a fresh passkey. The way back to the built-in connection
/// needs only the signed-in owner in System, so that it is always open.
pub(super) async fn save(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Json(change): Json<Change>,
) -> Response {
    let home = &state.data_dir;
    if !owner(home, &headers) {
        return refuse(StatusCode::FORBIDDEN, "admin passkey required");
    }
    let cid = change.bundle_cid.as_deref();
    let confirmed = || {
        cid.is_none()
            || require_home_launch_token_binding(home, &headers, &[SYSTEM_CAPSULE_ID]).is_ok_and(
                |launch| {
                    let intent = serde_json::json!({"bundle_cid": cid});
                    let proof = &change.step_up_token;
                    consume_passkey_step_up_token(home, proof, &launch, 180, OPERATION, &intent)
                        .is_ok()
                },
            )
    };
    match connection_module::choose(home, cid, confirmed) {
        Ok(()) => shown(home),
        Err(error) => match error.downcast_ref::<ChoiceRefusal>() {
            Some(why @ ChoiceRefusal::NotConfirmed) => refuse(StatusCode::FORBIDDEN, why),
            Some(why) => refuse(StatusCode::CONFLICT, why),
            None => {
                tracing::warn!("the connection choice cannot be saved: {error:#}");
                refuse(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "Home could not save the choice. Check Home storage and try again.",
                )
            }
        },
    }
}
