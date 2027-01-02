//! Home's page and its sealed desktop view.
//!
//! The page tells the view what happened and reads the scene that the view
//! shows. Both go through the same attach shell as the screens of apps, for the
//! person whose session this is. Home checks both against the closed interface
//! (`elastos-home-desk`): here, and again in the Runtime.
use super::gateway_home_system::{
    drop_frame_shell, frame_coords, frame_shell, home_frame_binding_refusal,
};
use super::*;
use crate::api::routes::{DESK_APP_HEADER, DESK_REVISION_HEADER};

#[derive(Deserialize)]
pub(super) struct DeskQuery {
    app: String,
    /// Only for a read. A turn has the page in itself.
    #[serde(default)]
    page: String,
    #[serde(default)]
    after: u64,
}

/// The one gate of both routes: this person's Home token and its sign-in.
fn person(
    state: &GatewayState,
    headers: &HeaderMap,
) -> Result<(HomeLaunchTokenContext, String), Box<Response>> {
    let (context, token) = gateway_home_token::require_frame_launch(&state.data_dir, headers)
        .map_err(|err| Box::new(home_error_response(err)))?;
    match home_frame_binding_refusal(&state.data_dir, &context) {
        Some(reason) => Err(Box::new((StatusCode::FORBIDDEN, reason).into_response())),
        None => Ok((context, token)),
    }
}

fn unavailable() -> Response {
    let why = "the app Runtime is unavailable";
    (StatusCode::SERVICE_UNAVAILABLE, why).into_response()
}

/// The newest scene after `after`: 200 with the scene and its number, 204 when
/// there is no other one yet, 404 when this person has no such view.
pub(super) async fn home_desk_scene(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Query(query): Query<DeskQuery>,
) -> Response {
    let (context, token) = match person(&state, &headers) {
        Ok(person) => person,
        Err(refusal) => return *refusal,
    };
    let answer = ask(&state, &context, &token, |client, url| {
        client
            .get(url)
            .query(&[("app", &query.app), ("page", &query.page)])
            .query(&[("after", query.after)])
    })
    .await;
    // The read waits. Whoever signed out or was removed meanwhile gets none.
    if let Err(refusal) = person(&state, &headers) {
        return *refusal;
    }
    answer
}

/// One turn for the view. 204 when it is on its way.
pub(super) async fn home_desk_tell(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Query(query): Query<DeskQuery>,
    request: axum::extract::Request,
) -> Response {
    let (context, token) = match person(&state, &headers) {
        Ok(person) => person,
        Err(refusal) => return *refusal,
    };
    let limit = elastos_home_desk::MAX_TURN;
    let Ok(turn) = axum::body::to_bytes(request.into_body(), limit).await else {
        return StatusCode::PAYLOAD_TOO_LARGE.into_response();
    };
    if let Err(why) = elastos_home_desk::Turn::decode(&turn) {
        return (StatusCode::BAD_REQUEST, why).into_response();
    }
    ask(&state, &context, &token, |client, url| {
        client
            .post(url)
            .header(DESK_APP_HEADER, &query.app)
            .body(turn.clone())
    })
    .await
}

/// Asks the managed Runtime as this person. A refused shell is made once more:
/// the Runtime refuses it before it reads anything, so nothing happens twice.
async fn ask(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
    token: &str,
    request: impl Fn(&reqwest::Client, String) -> reqwest::RequestBuilder,
) -> Response {
    let Some(coords) = frame_coords(&state.data_dir) else {
        return unavailable();
    };
    let url = format!(
        "{}/api/residents/desk",
        coords.api_url.trim_end_matches('/')
    );
    for _ in 0..2 {
        let Some((client, shell)) =
            frame_shell(&coords.api_url, &coords.attach_secret, context, token).await
        else {
            return unavailable();
        };
        let sent = request(&client, url.clone()).bearer_auth(shell).send();
        let Ok(response) = sent.await else {
            return unavailable();
        };
        let status = response.status();
        if status != StatusCode::UNAUTHORIZED {
            return pass_on(response).await;
        }
        let principal = context.principal_id();
        drop_frame_shell(&coords.api_url, &coords.attach_secret, principal).await;
    }
    unavailable()
}

async fn pass_on(mut response: reqwest::Response) -> Response {
    let status = response.status();
    let revision = response.headers().get(DESK_REVISION_HEADER).cloned();
    let mut bytes = Vec::new();
    while let Ok(Some(part)) = response.chunk().await {
        if bytes.len() + part.len() > elastos_home_desk::MAX_SCENE {
            return unavailable();
        }
        bytes.extend_from_slice(&part);
    }
    let mut headers = HeaderMap::new();
    headers.insert(
        axum::http::header::CACHE_CONTROL,
        HeaderValue::from_static("no-store"),
    );
    if let (StatusCode::OK, Some(revision)) = (status, revision) {
        // What the page draws is checked in this process as well.
        if elastos_home_desk::Scene::decode(&bytes).is_err() {
            return unavailable();
        }
        headers.insert(DESK_REVISION_HEADER, revision);
        headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    }
    (status, headers, bytes).into_response()
}
