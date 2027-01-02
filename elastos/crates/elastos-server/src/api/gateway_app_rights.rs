//! What people allowed the apps that run now, and taking one of it back. The
//! app and its other rights stay.
use super::super::home_door;
use super::*;

#[derive(Serialize)]
struct RunningApp {
    launch: String,
    app: String,
    opened_by_another: bool,
    rights: Vec<AppRight>,
}

#[derive(Serialize)]
struct AppRight {
    id: String,
    /// What the app can do with it: "send messages to your contacts as you".
    does: String,
    /// Taken back, and the apps' Runtime has not said that it is gone. It can
    /// be asked again.
    unfinished: bool,
}

#[derive(Serialize)]
struct AppRights {
    apps: Vec<RunningApp>,
    /// After taking one back: the app can go on with it through this other
    /// right that it has.
    #[serde(skip_serializing_if = "Option::is_none")]
    still: Option<String>,
    /// Or the app can go on with a part of it, through these other rights.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    parts: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct OneRight {
    launch: String,
    right: String,
}

fn list(data_dir: &FsPath, person: &str, admin: bool, taken: home_door::TakenBack) -> Response {
    let rights = |shown: Vec<home_door::ShownRight>| {
        let right = |it: home_door::ShownRight| AppRight {
            id: it.id,
            does: it.does,
            unfinished: it.unfinished,
        };
        shown.into_iter().map(right).collect()
    };
    let apps = home_door::rights_of(data_dir, person, admin)
        .into_iter()
        .map(|open| RunningApp {
            launch: open.launch,
            app: open.app,
            opened_by_another: open.opened_by_another,
            rights: rights(open.rights),
        })
        .collect();
    let home_door::TakenBack { still, parts, .. } = taken;
    Json(AppRights { apps, still, parts }).into_response()
}

pub(super) async fn read(State(state): State<GatewayState>, headers: HeaderMap) -> Response {
    match require_home_launch_token_context(&state.data_dir, &headers, SYSTEM_CAPSULE_ID) {
        Ok(context) => {
            let admin = ensure_admin_context(&state.data_dir, &context).is_ok();
            list(
                &state.data_dir,
                context.principal_id(),
                admin,
                Default::default(),
            )
        }
        Err(error) => system_error_response(error),
    }
}

/// Taking a right away needs no passkey. Home's own record ends first, so
/// messages are refused from here on, whatever the apps' Runtime answers.
pub(super) async fn take_back(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Json(input): Json<OneRight>,
) -> Response {
    let context =
        match require_home_launch_token_context(&state.data_dir, &headers, SYSTEM_CAPSULE_ID) {
            Ok(context) => context,
            Err(error) => return system_error_response(error),
        };
    let person = context.principal_id();
    // Not while Inbox still gives an answer about the same right.
    let _one = gateway_inbox::grant_answer_gate().lock().await;
    let admin = ensure_admin_context(&state.data_dir, &context).is_ok();
    let taken = home_door::take_back(&state.data_dir, person, admin, &input.launch, &input.right);
    if taken.grants.is_empty() {
        return (
            StatusCode::NOT_FOUND,
            say!("server.the_app_no_longer_has_that_right"),
        )
            .into_response();
    }
    if let Err(error) = gateway_inbox::withdraw_app_grants(&state.data_dir, &taken.grants).await {
        tracing::warn!(%error, "a right was taken back in Home only");
        return (
            StatusCode::BAD_GATEWAY,
            say!("server.home_could_not_finish_try_again"),
        )
            .into_response();
    }
    home_door::confirm_gone(&state.data_dir, &taken.grants);
    list(&state.data_dir, person, admin, taken)
}
