//! Home and the people who are away: its last word to the open pages, and the
//! sleep of the computer it runs on. Design: `docs/HOME_AWAY.md`.
use super::*;
use crate::computer_sleep::{self, ComputerSleep};

/// Home's last word to the pages that are open, so that they can say why it is
/// silent. It is said once, before Home closes its connections.
#[derive(Clone)]
pub(super) struct LastWord(Arc<tokio::sync::watch::Sender<Option<&'static str>>>);

impl Default for LastWord {
    fn default() -> Self {
        Self(Arc::new(tokio::sync::watch::Sender::new(None)))
    }
}

impl LastWord {
    pub(super) fn say(&self, reason: &'static str) {
        self.0.send_replace(Some(reason));
    }

    /// Waits for it. A gateway without one never says it.
    pub(super) async fn heard(word: Option<&Self>) -> SseEvent {
        let Some(Self(word)) = word else {
            return std::future::pending().await;
        };
        let mut word = word.subscribe();
        let said = word.wait_for(Option::is_some).await;
        let Some(reason) = said.ok().and_then(|word| *word) else {
            return std::future::pending().await;
        };
        SseEvent::default().event("home-leaving").data(
            serde_json::json!({"schema": "elastos.home.leaving/v1", "reason": reason}).to_string(),
        )
    }
}

/// Home's page asks this every ten seconds while somebody looks at it, and only
/// then (`checkSignedHomeSession` in `home-shell-host.js`).
const LOOKED_AT: &str = "/api/auth/passkeys";

/// A signed-in look that came from another device keeps the computer awake.
/// Nobody else can: the answer says whether the asker is signed in.
pub(super) async fn note_looks_from_elsewhere(
    State((sleep, home)): State<(ComputerSleep, Arc<FsPath>)>,
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    let elsewhere = request.method() == axum::http::Method::GET
        && request.uri().path() == LOOKED_AT
        && request
            .headers()
            .get(axum::http::header::HOST)
            .and_then(|host| host.to_str().ok()?.parse().ok())
            .is_some_and(|host: axum::http::uri::Authority| {
                !computer_sleep::this_computer(host.host())
            });
    let response = next.run(request).await;
    if elsewhere && response.status() == StatusCode::OK {
        sleep.used_from_elsewhere(&home);
    }
    response
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Choice {
    on: bool,
}

/// The answer for everybody but the owner of this Home with a passkey.
fn refused(home: &FsPath, headers: &HeaderMap) -> Option<Response> {
    let owner = gateway_home_system_ai_provider::require_system_passkey_admin(home, headers)
        .is_ok_and(|context| context.root().kind() == Some(crate::auth::PrincipalKind::Human));
    let error = serde_json::json!({"error": "admin passkey required"});
    (!owner).then(|| (StatusCode::FORBIDDEN, Json(error)).into_response())
}

/// The sleep of this computer, for its owner in System. A gateway that no
/// person's Home runs has none.
pub(super) async fn read(
    State(state): State<GatewayState>,
    sleep: Option<Extension<ComputerSleep>>,
    headers: HeaderMap,
) -> Response {
    if let Some(refused) = refused(&state.data_dir, &headers) {
        return refused;
    }
    match sleep {
        Some(Extension(sleep)) => {
            // What System shows as switched on is so now.
            sleep.follow_the_choice(&state.data_dir).await;
            Json(sleep.view(&state.data_dir).await).into_response()
        }
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

/// The owner's switch. It works at once, without a new start of Home.
pub(super) async fn save(
    State(state): State<GatewayState>,
    sleep: Option<Extension<ComputerSleep>>,
    headers: HeaderMap,
    Json(choice): Json<Choice>,
) -> Response {
    if let Some(refused) = refused(&state.data_dir, &headers) {
        return refused;
    }
    let Some(Extension(sleep)) = sleep else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if let Err(error) = computer_sleep::choose(&state.data_dir, choice.on) {
        tracing::warn!("the choice for this computer's sleep cannot be saved: {error:#}");
        let error = say!("server.home_could_not_save_your_change_try_again");
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(serde_json::json!({ "error": error })),
        )
            .into_response();
    }
    sleep.follow_the_choice(&state.data_dir).await;
    Json(sleep.view(&state.data_dir).await).into_response()
}
