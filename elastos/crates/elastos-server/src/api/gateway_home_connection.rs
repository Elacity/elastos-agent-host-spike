//! System's Connection section: the owner sees the approved connection modules
//! and chooses the one that the next start of Home uses.
use super::*;
use crate::connection_addresses::{Question, Refusal};
use crate::connection_module::{self, ChoiceRefusal};
use crate::connection_pass::{Look, PassRefusal};

const OPERATION: &str = "system.connection.set";

pub(super) fn routes() -> Router<GatewayState> {
    let limit = || DefaultBodyLimit::max(16 * 1024);
    Router::new()
        .route(
            "/api/apps/system/connection",
            get(read).post(save).layer(limit()),
        )
        .route(
            "/api/apps/system/connection/remove",
            post(remove).layer(limit()),
        )
        .route(
            "/api/apps/system/connection/addresses",
            get(addresses).post(change_addresses).layer(limit()),
        )
        .route(
            "/api/apps/system/connection/addresses/forget",
            post(forget_addresses).layer(limit()),
        )
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Change {
    /// `null` is the built-in connection.
    #[serde(deserialize_with = "Deserialize::deserialize")]
    bundle_cid: Option<String>,
    #[serde(default)]
    step_up_token: String,
}

pub(super) fn refuse(status: StatusCode, why: impl ToString) -> Response {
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
                say!("server.home_cannot_read_its_approved_modules"),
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
            say!("server.this_version_of_home_does_not_connect_to"),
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
async fn remove(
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
        Err(error) if error.is::<ChoiceRefusal>() => refuse(
            StatusCode::CONFLICT,
            say!("server.this_module_is_not_on_this_home"),
        ),
        Err(error) => {
            tracing::warn!("the connection module cannot be removed: {error:#}");
            refuse(
                StatusCode::SERVICE_UNAVAILABLE,
                say!("server.home_could_not_remove_the_module_try_again"),
            )
        }
    }
}

/// A module needs a fresh passkey. The way back to the built-in connection
/// needs only the signed-in owner in System, so that it is always open.
async fn save(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Json(change): Json<Change>,
) -> Response {
    let home = &state.data_dir;
    if !owner(home, &headers) {
        return refuse(StatusCode::FORBIDDEN, "admin passkey required");
    }
    let cid = change.bundle_cid.as_deref();
    let mut look = Look::NoPass;
    if let Some(cid) = cid {
        // The choice needs a kept yes. An older one counts when Home learns
        // nothing new now.
        let ask = super::gateway_inbox::module_chains(&state);
        look = crate::connection_pass::look_again(&ask, home, cid).await;
    }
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
            // An older no is not what Home found out now.
            Some(ChoiceRefusal::Pass(_)) if look == Look::Unknown => {
                refuse(StatusCode::CONFLICT, PassRefusal::Unchecked)
            }
            Some(why) => refuse(StatusCode::CONFLICT, why),
            None => {
                tracing::warn!("the connection choice cannot be saved: {error:#}");
                refuse(
                    StatusCode::SERVICE_UNAVAILABLE,
                    say!("server.home_could_not_save_the_choice_check_home"),
                )
            }
        },
    }
}

/// The addresses that the module in use needs, and a change of them. A line to
/// another Home carries sealed packets only and makes nobody a contact, so the
/// signed-in owner is enough.
async fn addresses(State(state): State<GatewayState>, headers: HeaderMap) -> Response {
    ask(&state.data_dir, &headers, Question::List {}).await
}

async fn change_addresses(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Json(question): Json<Question>,
) -> Response {
    ask(&state.data_dir, &headers, question).await
}

/// The way out when a module's addresses cannot be read: an empty list. The
/// unreadable file stays on this computer under another name.
async fn forget_addresses(State(state): State<GatewayState>, headers: HeaderMap) -> Response {
    let home = &state.data_dir;
    if !owner(home, &headers) {
        return refuse(StatusCode::FORBIDDEN, "admin passkey required");
    }
    match connection_module::set_notes_aside(home) {
        Ok(()) => shown(home),
        Err(why) if why.is::<ChoiceRefusal>() => refuse(StatusCode::CONFLICT, why),
        Err(error) => {
            tracing::warn!("the addresses cannot be set aside: {error:#}");
            refuse(
                StatusCode::SERVICE_UNAVAILABLE,
                say!("server.home_could_not_save_the_change_check_home"),
            )
        }
    }
}

async fn ask(home: &FsPath, headers: &HeaderMap, question: Question) -> Response {
    if !owner(home, headers) {
        return refuse(StatusCode::FORBIDDEN, "admin passkey required");
    }
    let home = home.to_path_buf();
    let asked = tokio::task::spawn_blocking(move || connection_module::ask(&home, &question));
    match asked.await.unwrap_or(Err(Refusal::NoAnswer)) {
        Ok(shown) => Json(shown).into_response(),
        Err(why @ Refusal::NoAnswer) => refuse(StatusCode::SERVICE_UNAVAILABLE, why),
        Err(why) => refuse(StatusCode::CONFLICT, why),
    }
}
