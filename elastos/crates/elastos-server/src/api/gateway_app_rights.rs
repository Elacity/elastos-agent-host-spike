//! What a person allowed their running apps, and taking it back. An app is on
//! the list when Home opened it by its bundle.
use super::*;

#[derive(Serialize)]
struct RunningApp {
    launch: String,
    app: String,
    rights: Vec<Right>,
}

#[derive(Serialize)]
struct Right {
    id: String,
    /// The words the person read when they approved it.
    sentence: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Withdrawal {
    launch: String,
    right: String,
}

fn list(data_dir: &FsPath, principal_id: &str) -> Response {
    let mut apps = Vec::new();
    for open in crate::api::home_door::rights_of(data_dir, principal_id) {
        let mut rights = Vec::new();
        for right in open.allowed {
            let sentence =
                gateway_inbox::app_right_sentence(&open.app, &right.resource, &right.action);
            rights.push(Right {
                id: right.id,
                sentence,
            });
        }
        apps.push(RunningApp {
            launch: open.launch,
            app: open.app,
            rights,
        });
    }
    Json(serde_json::json!({"apps": apps})).into_response()
}

pub(super) async fn read(State(state): State<GatewayState>, headers: HeaderMap) -> Response {
    match require_home_launch_token_context(&state.data_dir, &headers, SYSTEM_CAPSULE_ID) {
        Ok(context) => list(&state.data_dir, context.principal_id()),
        Err(error) => system_error_response(error),
    }
}

/// Taking a right away needs no passkey. Home's own record ends first, so
/// messages are refused from here on, whatever the apps' Runtime answers.
pub(super) async fn withdraw(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Json(input): Json<Withdrawal>,
) -> Response {
    let context =
        match require_home_launch_token_context(&state.data_dir, &headers, SYSTEM_CAPSULE_ID) {
            Ok(context) => context,
            Err(error) => return system_error_response(error),
        };
    let person = context.principal_id();
    let grants =
        crate::api::home_door::withdraw(&state.data_dir, person, &input.launch, &input.right);
    if grants.is_empty() {
        return (StatusCode::NOT_FOUND, "This app no longer has that right.").into_response();
    }
    if let Err(error) = gateway_inbox::withdraw_app_grants(&state.data_dir, &grants).await {
        tracing::warn!(%error, "a right was withdrawn in Home only");
        let partly = "Home took the right back for messages. The running app may still use it for other things until Home starts again.";
        return (StatusCode::BAD_GATEWAY, partly).into_response();
    }
    list(&state.data_dir, person)
}
