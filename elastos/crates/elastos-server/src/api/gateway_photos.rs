//! Photos of a person's Library: by month, with small pictures, one large.
//!
//! [`answer`] and [`picture`] have the face of Home's other services, so an app
//! that Home draws and the page of today ask the same questions. The page gets
//! many small pictures in one answer ([`bundle`]).
//!
//! What a person sees here is theirs alone, and nothing of it stays in a
//! browser: every answer forbids to keep it.

use super::gateway_guest_saves::is_visitor;
use super::*;
use crate::library::photos::{self, Refused};
use axum::extract::RawQuery;
use serde_json::{json, Value};
use std::collections::HashSet;
use std::sync::Mutex;

/// What an operation needs: the right to read, or the right to change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Read,
    Change,
}

/// The closed list.
pub(super) const KINDS: &[(&str, Kind)] = &[
    ("photo-months", Kind::Read),
    ("photos", Kind::Read),
    ("photo-place", Kind::Read),
    ("turn-photo", Kind::Change),
];

/// The first word is the one that an app gets; the text is for a person.
#[derive(Debug)]
pub(super) struct Refusal {
    pub(super) kind: &'static str,
    pub(super) text: String,
}

impl Refusal {
    fn new(kind: &'static str, text: impl Into<String>) -> Self {
        Self {
            kind,
            text: text.into(),
        }
    }
}

impl From<anyhow::Error> for Refusal {
    fn from(error: anyhow::Error) -> Self {
        if let Some(refused) = error.downcast_ref::<Refused>() {
            let kind = match refused {
                Refused::NotFound => "not-found",
                Refused::Changed => "conflict",
                Refused::CannotTurn => "invalid",
                Refused::NoReader => "unavailable",
            };
            return Self::new(kind, refused.to_string());
        }
        if error.is::<crate::home_key_custody::HomeLockedError>() {
            return Self::new(
                "denied",
                say!("server.home_is_locked_unlock_it_to_see_your_photos"),
            );
        }
        if error.to_string().contains("revision precondition") {
            return Self::new(
                "conflict",
                say!("server.this_photo_changed_meanwhile_look_at_it_again"),
            );
        }
        tracing::warn!(error = %format!("{error:#}"), "photos cannot be shown");
        Self::new(
            "unavailable",
            say!("server.home_cannot_show_your_photos_right_now_try"),
        )
    }
}

impl IntoResponse for Refusal {
    fn into_response(self) -> Response {
        let status = match self.kind {
            "denied" => StatusCode::FORBIDDEN,
            "not-found" => StatusCode::NOT_FOUND,
            "conflict" => StatusCode::CONFLICT,
            "invalid" => StatusCode::BAD_REQUEST,
            _ => StatusCode::SERVICE_UNAVAILABLE,
        };
        let body = json!({"status": "error", "code": self.kind, "message": self.text});
        (status, Json(body)).into_response()
    }
}

fn number(params: &Value, name: &str) -> Option<u64> {
    params[name].as_u64()
}

fn photo_id(params: &Value) -> Result<&str, Refusal> {
    let id = params["id"].as_str().map(str::trim);
    id.filter(|id| !id.is_empty() && id.len() <= 4096)
        .ok_or_else(|| Refusal::new("invalid", "this operation needs \"id\", a photo"))
}

/// One operation for the person of `context`.
pub(super) async fn answer(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
    operation: &str,
    params: &Value,
) -> Result<Value, Refusal> {
    let known = KINDS.iter().find(|known| known.0 == operation);
    let (_, kind) = known.ok_or_else(|| {
        Refusal::new(
            "not-found",
            format!("library has no operation {operation:?}"),
        )
    })?;
    // A visitor saves no files here, so there are no photos to make pictures of.
    if is_visitor(&state.data_dir, context.principal_id()) {
        return match kind {
            Kind::Read => Ok(
                json!({"at": 0, "made": 0, "total": 0, "waiting": 0, "looked": true,
                "can_draw": true, "months": [], "photos": []}),
            ),
            Kind::Change => Err(Refusal::new("denied", super::gateway_guest_saves::REFUSED)),
        };
    }
    let (dir, person) = (state.data_dir.as_path(), context.principal_id());
    match operation {
        "photo-months" => {
            let since = number(params, "at").zip(number(params, "made"));
            Ok(photos::months(dir, person, since).await?)
        }
        "photos" => {
            let (from, most) = (number(params, "from"), number(params, "max"));
            let most = most.unwrap_or(200) as usize;
            let at = number(params, "at");
            let part = photos::part(dir, person, at, from.unwrap_or(0) as usize, most).await?;
            Ok(part.0)
        }
        "photo-place" => {
            let (at, place) = photos::place_in_order(dir, person, photo_id(params)?).await?;
            Ok(json!({ "at": at, "place": place }))
        }
        _ => {
            let quarters = number(params, "quarters").unwrap_or(1);
            let quarters = u8::try_from(quarters)
                .ok()
                .filter(|quarters| (1..4).contains(quarters));
            let quarters =
                quarters.ok_or_else(|| Refusal::new("invalid", "\"quarters\" is 1, 2 or 3"))?;
            let photo = photos::turn(dir, person, photo_id(params)?, quarters).await?;
            Ok(json!({ "photo": photo }))
        }
    }
}

/// A name may say which state of the photo it is for, `<mark>;<id>`. Another
/// state is then another name, and nobody goes on showing the old picture.
fn without_mark(name: &str) -> &str {
    match name.split_once(';') {
        Some((mark, id)) if mark.bytes().all(|it| it.is_ascii_alphanumeric()) => id,
        _ => name,
    }
}

/// The bytes of a picture that an answer named: `photo:` and the id of a photo
/// for the small one, `photo-large:` for one that fills a window.
pub(super) async fn picture(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
    name: &str,
) -> Result<(String, Vec<u8>), Refusal> {
    let gone = || Refusal::from(anyhow::Error::from(Refused::NotFound));
    if is_visitor(&state.data_dir, context.principal_id()) {
        return Err(gone());
    }
    let (dir, person) = (state.data_dir.as_path(), context.principal_id());
    if let Some(id) = name.strip_prefix("photo-large:").map(without_mark) {
        return Ok(photos::large(dir, person, id).await?);
    }
    let id = name.strip_prefix("photo:").map(without_mark);
    let id = id.ok_or_else(gone)?;
    let (_, pictures) = photos::named(dir, person, vec![id.to_string()]).await?;
    let small = pictures.into_iter().next().flatten().ok_or_else(gone)?;
    Ok(("image/jpeg".to_string(), small.to_vec()))
}

/// Many photos in one answer: the length of a JSON object in four bytes, the
/// object, and then the small pictures one after the other. Each photo of the
/// object has the length of its picture as `bytes`, 0 when there is none yet.
fn bundle(mut part: Value, pictures: &photos::Pictures) -> Vec<u8> {
    let rows = part["photos"].as_array_mut().into_iter().flatten();
    for (row, picture) in rows.zip(pictures) {
        row["bytes"] = picture.as_ref().map_or(0, |picture| picture.len()).into();
    }
    let head = part.to_string();
    let mut bundle = (head.len() as u32).to_be_bytes().to_vec();
    bundle.extend(head.into_bytes());
    for picture in pictures.iter().flatten() {
        bundle.extend_from_slice(picture);
    }
    bundle
}

fn bytes_answer(media_type: &str, bytes: Vec<u8>) -> Response {
    let media_type = HeaderValue::from_str(media_type)
        .unwrap_or_else(|_| HeaderValue::from_static("application/octet-stream"));
    private(([(CONTENT_TYPE, media_type)], bytes).into_response())
}

/// No browser keeps this on its disk, and none takes it for another kind.
fn private(mut answer: Response) -> Response {
    let headers = answer.headers_mut();
    headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(
        axum::http::header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    answer
}

/// Who asks, from the page of Library. The first question of a sign-in is
/// noted; a line for each picture would push everything else out of the notes.
fn person(
    state: &GatewayState,
    headers: &HeaderMap,
) -> Result<HomeLaunchTokenContext, Box<Response>> {
    let refuse = |error| Box::new(gateway_provider_error_response("object", error));
    let apps = &[LIBRARY_CAPSULE_ID];
    let context = require_home_launch_token_for_any_context(&state.data_dir, headers, apps)
        .map_err(refuse)?;
    static NOTED: std::sync::LazyLock<Mutex<HashSet<String>>> =
        std::sync::LazyLock::new(Default::default);
    let mut noted = NOTED.lock().unwrap_or_else(|error| error.into_inner());
    if noted.contains(context.session_id()) {
        return Ok(context);
    }
    note(state, &context, "completed", "Library showed photos").map_err(refuse)?;
    if noted.len() > 4096 {
        noted.clear();
    }
    noted.insert(context.session_id().to_string());
    Ok(context)
}

fn note(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
    result: &'static str,
    reason: &'static str,
) -> anyhow::Result<()> {
    let event_type = match result {
        "requested" => "object.provider.requested",
        "completed" => "object.provider.completed",
        _ => "object.provider.failed",
    };
    let request_id = format!("object:photos:{}", now_ts());
    let input = ProviderEffectAuditInput {
        capsule_id: LIBRARY_CAPSULE_ID,
        event_type,
        principal_id: context.principal_id(),
        session_id: context.session_id(),
        request_id: &request_id,
        result,
        reason,
    };
    append_provider_effect_audit(&state.data_dir, input)
        .map_err(|error| anyhow::anyhow!("object provider audit failed: {error}"))
}

/// The numbers of a question in an address. Anything else in it is left out.
fn numbers(query: Option<&str>) -> Value {
    let mut params = json!({});
    for (name, value) in form_urlencoded::parse(query.unwrap_or_default().as_bytes()) {
        if let Ok(number) = value.parse::<u64>() {
            params[name.as_ref()] = number.into();
        }
    }
    params
}

/// One word of a question in an address, empty when it is not there.
fn word(query: Option<&str>, wanted: &str) -> String {
    let mut words = form_urlencoded::parse(query.unwrap_or_default().as_bytes());
    let found = words.find(|(name, _)| name == wanted);
    found.map(|(_, word)| word.into_owned()).unwrap_or_default()
}

pub(super) async fn photo_months(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
) -> Response {
    let context = match person(&state, &headers) {
        Ok(context) => context,
        Err(refused) => return *refused,
    };
    let params = numbers(query.as_deref());
    match answer(&state, &context, "photo-months", &params).await {
        Ok(months) => private(Json(months).into_response()),
        Err(refusal) => refusal.into_response(),
    }
}

pub(super) async fn photo_part(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
) -> Response {
    let context = match person(&state, &headers) {
        Ok(context) => context,
        Err(refused) => return *refused,
    };
    let query = query.unwrap_or_default();
    let ids: Vec<String> = form_urlencoded::parse(query.as_bytes())
        .filter(|(name, _)| name == "id")
        .map(|(_, id)| id.into_owned())
        .collect();
    let params = numbers(Some(&query));
    if is_visitor(&state.data_dir, context.principal_id()) {
        return bytes_answer(
            "application/octet-stream",
            bundle(json!({"photos": []}), &Vec::new()),
        );
    }
    let (dir, person) = (state.data_dir.as_path(), context.principal_id());
    let part = if ids.is_empty() {
        let (from, most) = (number(&params, "from"), number(&params, "max"));
        let (from, most) = (from.unwrap_or(0) as usize, most.unwrap_or(100) as usize);
        photos::part(dir, person, number(&params, "at"), from, most).await
    } else {
        photos::named(dir, person, ids).await
    };
    match part {
        Ok((part, pictures)) => bytes_answer("application/octet-stream", bundle(part, &pictures)),
        Err(error) => Refusal::from(error).into_response(),
    }
}

pub(super) async fn photo_picture(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
) -> Response {
    let context = match person(&state, &headers) {
        Ok(context) => context,
        Err(refused) => return *refused,
    };
    let name = word(query.as_deref(), "name");
    match picture(&state, &context, &name).await {
        Ok((media_type, bytes)) => bytes_answer(&media_type, bytes),
        Err(refusal) => refusal.into_response(),
    }
}

pub(super) async fn photo_place(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
) -> Response {
    let context = match person(&state, &headers) {
        Ok(context) => context,
        Err(refused) => return *refused,
    };
    let params = json!({ "id": word(query.as_deref(), "id") });
    match answer(&state, &context, "photo-place", &params).await {
        Ok(place) => private(Json(place).into_response()),
        Err(refusal) => refusal.into_response(),
    }
}

pub(super) async fn photo_turn(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Json(params): Json<Value>,
) -> Response {
    let context = match person(&state, &headers) {
        Ok(context) => context,
        Err(refused) => return *refused,
    };
    if let Err(error) = note(
        &state,
        &context,
        "requested",
        "Library asked to turn a photo",
    ) {
        return gateway_provider_error_response("object", error);
    }
    let turned = answer(&state, &context, "turn-photo", &params).await;
    let (result, reason) = match &turned {
        Ok(_) => ("completed", "Library turned a photo"),
        Err(_) => ("failed", "Library did not turn a photo"),
    };
    if let Err(error) = note(&state, &context, result, reason) {
        return gateway_provider_error_response("object", error);
    }
    match turned {
        Ok(photo) => private(Json(photo).into_response()),
        Err(refusal) => refusal.into_response(),
    }
}

#[cfg(test)]
#[path = "gateway_photos/tests.rs"]
mod tests;
