//! The larger screen of an app, for the process that serves Home's pages.
//!
//! A caller holds a session that `POST /api/auth/attach` gave for one person
//! and one app (scope `screen`). It reaches the runs of that app for that
//! person and nothing else.

use std::sync::Arc;

use axum::body::{Body, Bytes};
use axum::extract::{DefaultBodyLimit, Query};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use elastos_compute::providers::screen::words::{Picture, Refused, Why, MAX_FILES, MAX_PART};
use elastos_compute::providers::screen::{AppScreen, PageSays, Place, Upload};
use elastos_runtime::session::SessionRegistry;
use serde::Deserialize;
use serde_json::json;

use super::handlers::attach::{AttachShells, ScreenViewer};
use crate::runtime::Runtime;

/// What a page may say at once: a whole text of an editor, in JSON.
pub(crate) const SAY_LIMIT: usize = 2 * 1024 * 1024 + 64 * 1024;
const SMALL_LIMIT: usize = 64 * 1024;
/// How many windows one question for news stands for: those of a desktop, and
/// the apps beside them.
pub(crate) const MOST_NEWS: usize = elastos_home_desk::MAX_WINDOWS + elastos_home_desk::MAX_PANELS;
pub(crate) const NEWS_LIMIT: usize = 256 * 1024;
/// How long an app may still save after the person closed its first window.
pub(super) const TIME_TO_SAVE: std::time::Duration = std::time::Duration::from_secs(20);

pub(crate) fn routes(
    runtime: Arc<Runtime>,
    sessions: Arc<SessionRegistry>,
    shells: AttachShells,
) -> Router {
    let small = || DefaultBodyLimit::max(SMALL_LIMIT);
    Router::new()
        .route("/api/residents/screen/view", get(view))
        .route(
            "/api/residents/screen/news",
            post(news).layer(DefaultBodyLimit::max(NEWS_LIMIT)),
        )
        .route(
            "/api/residents/screen/say",
            post(say).layer(DefaultBodyLimit::max(SAY_LIMIT)),
        )
        .route("/api/residents/screen/picture", get(picture))
        .route("/api/residents/screen/upload", post(upload).layer(small()))
        .route(
            "/api/residents/screen/part",
            post(part).layer(DefaultBodyLimit::max(MAX_PART)),
        )
        .route("/api/residents/screen/give", post(give).layer(small()))
        .route("/api/residents/screen/browse", get(browse))
        .route("/api/residents/screen/answer", post(answer).layer(small()))
        .route("/api/residents/screen/download", get(download))
        .route("/api/residents/screen/media", get(media))
        .layer(axum::middleware::from_fn_with_state(
            runtime.clone(),
            super::server::refuse_frames_while_home_is_locked,
        ))
        .layer(Extension(runtime))
        .layer(Extension(sessions))
        .layer(Extension(shells))
}

fn status_of(why: Why) -> StatusCode {
    match why {
        Why::Denied => StatusCode::FORBIDDEN,
        Why::NotFound => StatusCode::NOT_FOUND,
        Why::Invalid => StatusCode::BAD_REQUEST,
        Why::Unavailable => StatusCode::SERVICE_UNAVAILABLE,
        Why::Timeout => StatusCode::GATEWAY_TIMEOUT,
        Why::Conflict => StatusCode::CONFLICT,
        Why::Internal => StatusCode::INTERNAL_SERVER_ERROR,
    }
}

fn refusal(why: Refused) -> Response {
    let said = Json(json!({ "why": why.why, "said": why.said }));
    (status_of(why.why), said).into_response()
}

/// The app is not running any more. The page says so and offers to open it.
fn stopped() -> Response {
    (StatusCode::GONE, Json(json!({ "why": "stopped" }))).into_response()
}

#[derive(Deserialize)]
struct Run {
    run: String,
}

/// The screen of the run a request names, for the person and the app of its
/// session.
struct Shown {
    viewer: ScreenViewer,
    screen: Arc<AppScreen>,
}

async fn viewer(
    sessions: &SessionRegistry,
    shells: &AttachShells,
    headers: &HeaderMap,
) -> Option<ScreenViewer> {
    let token = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    viewer_of(sessions, shells, token.strip_prefix("Bearer ")?).await
}

async fn viewer_of(
    sessions: &SessionRegistry,
    shells: &AttachShells,
    token: &str,
) -> Option<ScreenViewer> {
    if sessions.validate_token(token).await.is_none() {
        shells.forget(token);
        return None;
    }
    shells.screen_viewer(token)
}

type Parts = (
    Extension<Arc<Runtime>>,
    Extension<Arc<SessionRegistry>>,
    Extension<AttachShells>,
);

async fn shown(parts: &Parts, headers: &HeaderMap, run: &str) -> Result<Shown, Response> {
    let (_, Extension(sessions), Extension(shells)) = parts;
    let viewer = viewer(sessions, shells, headers).await;
    let viewer = viewer.ok_or_else(|| StatusCode::UNAUTHORIZED.into_response())?;
    shown_to(parts, viewer, run).await
}

async fn shown_to(parts: &Parts, viewer: ScreenViewer, run: &str) -> Result<Shown, Response> {
    let Extension(runtime) = &parts.0;
    // What a person who signed out handed over is gone before anything is shown.
    let (host, guests) = (runtime.host_state(), runtime.component_guests());
    runtime
        .shared_files()
        .end_signed_out(run, Some(host.as_ref()), guests.as_deref())
        .await;
    match runtime
        .app_screen(run, &viewer.app, &viewer.principal)
        .await
    {
        Some(screen) => {
            if screen.has_visible_window() {
                runtime.look_now(run);
            }
            Ok(Shown { viewer, screen })
        }
        None => Err(stopped()),
    }
}

#[derive(Deserialize)]
struct ViewQuery {
    run: String,
    #[serde(default)]
    window: u32,
    #[serde(default)]
    after: u64,
    /// Answer at once, also when nothing is new.
    #[serde(default)]
    now: bool,
}

async fn view(parts: Parts, headers: HeaderMap, Query(query): Query<ViewQuery>) -> Response {
    let shown = match shown(&parts, &headers, &query.run).await {
        Ok(shown) => shown,
        Err(refusal) => return refusal,
    };
    let wait = match query.now {
        true => std::time::Duration::ZERO,
        false => elastos_compute::providers::screen::LONGEST_LOOK,
    };
    let Some(mut view) = shown
        .screen
        .look_window(query.window, query.after, wait, Some(&shown.viewer.sign_in))
        .await
    else {
        return stopped();
    };
    mark_asked_elsewhere(&mut view, |number| {
        shown
            .screen
            .is_asked_elsewhere(number, &shown.viewer.sign_in)
    });
    // A sign-out during the wait ends this look before anything is shown.
    let (Extension(_), Extension(sessions), Extension(shells)) = &parts;
    if viewer(sessions, shells, &headers).await.as_ref() != Some(&shown.viewer) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    if !parts.0.show_opening(&query.run) {
        return stopped();
    }
    let fresh = [(header::CACHE_CONTROL, "no-store")];
    (fresh, Json(view)).into_response()
}

/// A person has the app open in two sign-ins, and Home asked in the other. A view
/// with nothing new about questions stays without a word about them: what the page
/// knows still stands.
fn mark_asked_elsewhere(view: &mut serde_json::Value, elsewhere: impl Fn(u64) -> bool) {
    let questions = view.get_mut("questions");
    let questions = questions.and_then(serde_json::Value::as_array_mut);
    for question in questions.into_iter().flatten() {
        if question["number"].as_u64().is_some_and(&elsewhere) {
            question["elsewhere"] = json!(true);
        }
    }
}

/// What the page of one window has seen, with the session of its own app.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Seen {
    session: String,
    run: String,
    after: u64,
}

/// Which of these runs have something that their page has not seen, by their
/// places in the list. One question waits for all windows of Home's page, for a
/// browser has only a few lines to one address. It says nothing of what is new:
/// for that each page looks. One that may not look any more is in the list too,
/// and hears why when it does.
async fn news(parts: Parts, Json(seen): Json<Vec<Seen>>) -> Response {
    if seen.is_empty() || seen.len() > MOST_NEWS {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let (_, Extension(sessions), Extension(shells)) = &parts;
    let mut screens = Vec::with_capacity(seen.len());
    for each in &seen {
        let viewer = viewer_of(sessions, shells, &each.session).await;
        let shown = match viewer {
            Some(viewer) => shown_to(&parts, viewer, &each.run).await.ok(),
            None => None,
        };
        screens.push(shown);
    }
    if screens.iter().all(Option::is_some) {
        let looks = screens.iter().flatten().zip(&seen);
        let looks = looks.map(|(shown, each)| Box::pin(shown.screen.newer(each.after)));
        let longest = elastos_compute::providers::screen::LONGEST_LOOK;
        let first = futures_util::future::select_all(looks);
        // Nothing new for all this time is an answer as well.
        let _ = tokio::time::timeout(longest, first).await;
    }
    let mut newer = Vec::new();
    for (at, (shown, each)) in screens.iter().zip(&seen).enumerate() {
        let still = match shown {
            Some(shown) => {
                viewer_of(sessions, shells, &each.session).await.as_ref() == Some(&shown.viewer)
                    && !shown.screen.is_newer(each.after)
            }
            None => false,
        };
        if !still {
            newer.push(at);
        }
    }
    let fresh = [(header::CACHE_CONTROL, "no-store")];
    (fresh, Json(json!({ "newer": newer }))).into_response()
}

async fn say(parts: Parts, headers: HeaderMap, Query(query): Query<Run>, body: Bytes) -> Response {
    let shown = match shown(&parts, &headers, &query.run).await {
        Ok(shown) => shown,
        Err(refusal) => return refusal,
    };
    let Extension(runtime) = parts.0;
    say_to(runtime, shown, body).await
}

async fn say_to(runtime: Arc<Runtime>, shown: Shown, body: Bytes) -> Response {
    let Ok(says) = serde_json::from_slice::<Vec<PageSays>>(&body) else {
        return refusal(Refused::invalid("Home does not take this from its page"));
    };
    let leaves = says.iter().any(PageSays::leaves);
    let visible = shown.screen.has_visible_window();
    // Counted before the app hears of the close: who joins after it came back.
    let joins = runtime.opening_joins(&shown.screen.who().run);
    let answers = shown
        .screen
        .hear_in(&shown.viewer.sign_in, says)
        .into_iter();
    if !visible && shown.screen.has_visible_window() {
        runtime.look_now(&shown.screen.who().run);
    }
    if leaves {
        let screen = shown.screen;
        // A game can be reopened as soon as its window disappears. Wait for
        // its final turn and stop, even if the caller goes away meanwhile.
        let game = shown.viewer.app == "gba-emulator";
        let closing = tokio::spawn(async move {
            end_when_left(&runtime, &screen, game, joins, TIME_TO_SAVE).await
        });
        if game && !matches!(closing.await, Ok(true)) {
            return refusal(Refused::unavailable(say!(
                "server.home_could_not_close_the_game"
            )));
        }
    }
    let answers: Vec<_> = answers
        .map(|answer| match answer {
            Ok(done) => json!({ "ok": done }),
            Err(why) => json!({ "refused": { "why": why.why, "said": why.said } }),
        })
        .collect();
    Json(answers).into_response()
}

/// Ends an app whose first window its person closed, once it has saved. `false`
/// when it goes on. `joins` is how many launches had joined it by then: one that
/// came later has a window that is about to show this run.
pub(crate) async fn end_when_left(
    runtime: &Runtime,
    screen: &AppScreen,
    game: bool,
    mut joins: u64,
    limit: std::time::Duration,
) -> bool {
    let run = &screen.who().run;
    loop {
        let done = match game {
            true => screen.confirmed_close(limit).await,
            false => screen.is_left(limit).await,
        };
        if !done {
            return false;
        }
        let Err(now) = runtime.close_opening(run, joins) else {
            break;
        };
        joins = now;
        // A window that never comes does not keep the app for ever.
        if !game {
            tokio::time::sleep(limit).await;
        }
    }
    if let Err(error) = runtime.stop_capsule_with_reason(run, "closed").await {
        tracing::warn!(%error, %run, "an app stays after its window was closed");
        return false;
    }
    true
}

#[derive(Deserialize)]
struct PictureQuery {
    run: String,
    #[serde(flatten)]
    name: PictureName,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum PictureName {
    Own(String),
    File(String),
    Home(String),
}

/// A picture that the screen shows now, and no other. The bytes are checked
/// again: a browser makes room for what a picture says it is.
async fn picture(parts: Parts, headers: HeaderMap, Query(query): Query<PictureQuery>) -> Response {
    use elastos_compute::providers::screen::words::{check_picture_bytes, picture_type};
    let shown = match shown(&parts, &headers, &query.run).await {
        Ok(shown) => shown,
        Err(refusal) => return refusal,
    };
    let name = match &query.name {
        PictureName::Own(name) => Picture::Own(name.clone()),
        PictureName::File(grant) => Picture::File(grant.clone()),
        PictureName::Home(name) => Picture::Home(name.clone()),
    };
    if !shown.screen.shows_picture(&name) {
        return refusal(Refused::not_found("this picture is not on the screen"));
    }
    let bytes = match &name {
        Picture::Own(name) => shown
            .screen
            .picture(name)
            .map(|(_, bytes)| bytes)
            .ok_or_else(|| Refused::not_found("this picture is not here yet")),
        Picture::File(grant) => shown.screen.file_picture(grant).await,
        // The process that owns the Home has it, and asked only whether it is
        // on the screen.
        Picture::Home(_) => return StatusCode::NO_CONTENT.into_response(),
    };
    let checked = bytes.and_then(|bytes| {
        let kind = picture_type(&bytes).unwrap_or_default();
        check_picture_bytes(kind, &bytes).map_err(Refused::invalid)?;
        Ok((kind, bytes))
    });
    match checked {
        Ok((kind, bytes)) => {
            let headers = [
                (header::CONTENT_TYPE, kind),
                (header::CACHE_CONTROL, "no-store"),
                (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            ];
            (headers, bytes).into_response()
        }
        Err(why) => refusal(why),
    }
}

async fn upload(
    parts: Parts,
    headers: HeaderMap,
    Query(query): Query<Run>,
    Json(upload): Json<Upload>,
) -> Response {
    let shown = match shown(&parts, &headers, &query.run).await {
        Ok(shown) => shown,
        Err(refusal) => return refusal,
    };
    match shown.screen.begin_upload(upload).await {
        Ok(file) => Json(json!({ "file": file })).into_response(),
        Err(why) => refusal(why),
    }
}

#[derive(Deserialize)]
struct PartQuery {
    run: String,
    file: String,
    from: u64,
    /// The person thought better of it.
    #[serde(default)]
    drop: bool,
}

async fn part(
    parts: Parts,
    headers: HeaderMap,
    Query(query): Query<PartQuery>,
    body: Bytes,
) -> Response {
    let shown = match shown(&parts, &headers, &query.run).await {
        Ok(shown) => shown,
        Err(refusal) => return refusal,
    };
    if query.drop {
        shown.screen.drop_upload(&query.file);
        return Json(json!({})).into_response();
    }
    let put =
        tokio::task::block_in_place(|| shown.screen.put_upload(&query.file, query.from, &body));
    match put {
        Ok(()) => Json(json!({})).into_response(),
        Err(why) => refusal(why),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Given {
    window: u32,
    /// The revision that the page had drawn when the person began to choose.
    #[serde(default)]
    seen: u64,
    /// The file button, or what the files were dropped on.
    id: String,
    #[serde(default)]
    row: Option<String>,
    /// Files that came from the device, whole.
    #[serde(default)]
    uploads: Vec<String>,
    /// Files of the person's Library, as `browse` names them.
    #[serde(default)]
    library: Vec<String>,
}

/// The person gives these files to the app: that is the permission, for each
/// of them and for this run.
async fn give(
    parts: Parts,
    headers: HeaderMap,
    Query(query): Query<Run>,
    Json(given): Json<Given>,
) -> Response {
    let shown = match shown(&parts, &headers, &query.run).await {
        Ok(shown) => shown,
        Err(refusal) => return refusal,
    };
    if given.library.len() + given.uploads.len() > MAX_FILES {
        let why = format!("at most {MAX_FILES} files at once");
        return refusal(Refused::invalid(why));
    }
    let runtime = &parts.0;
    let mut held = Vec::new();
    for chosen in &given.library {
        let place = (given.window, given.id.as_str());
        let handed = runtime
            .hand_over_chosen_file(&shown.screen, &shown.viewer.sign_in, place, chosen)
            .await;
        match handed {
            Ok(file) => held.push(file),
            Err(why) => {
                runtime.take_back_files(shown.screen.who(), &held).await;
                shown
                    .screen
                    .files_refused(given.window, &given.id, &why.said);
                return refusal(why);
            }
        }
    }
    let answer = shown.screen.in_page(&shown.viewer.sign_in, || {
        shown.screen.give_files(
            (given.window, given.seen),
            &given.id,
            given.row,
            &given.uploads,
            held.clone(),
        )
    });
    match answer {
        Ok(()) => Json(json!({})).into_response(),
        Err(why) => {
            runtime.take_back_files(shown.screen.who(), &held).await;
            refusal(why)
        }
    }
}

#[derive(Deserialize)]
struct BrowseQuery {
    run: String,
    #[serde(default)]
    directory: String,
    #[serde(default)]
    start: u16,
}

/// The person's own Library, for Home's own list. The app never sees it.
async fn browse(parts: Parts, headers: HeaderMap, Query(query): Query<BrowseQuery>) -> Response {
    let shown = match shown(&parts, &headers, &query.run).await {
        Ok(shown) => shown,
        Err(refusal) => return refusal,
    };
    let person = &shown.viewer.principal;
    match parts
        .0
        .browse_library(person, &query.directory, query.start)
    {
        Ok(entries) => Json(entries).into_response(),
        Err(why) => refusal(Refused::unavailable(why)),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum Said {
    /// To Home's own question. Without `consent` it is a no.
    Question {
        number: u64,
        #[serde(default)]
        consent: Option<serde_json::Value>,
    },
    /// Where a save goes. Without a place it is cancelled.
    Place {
        save: u64,
        #[serde(default)]
        place: Option<Place>,
    },
}

async fn answer(
    parts: Parts,
    headers: HeaderMap,
    Query(query): Query<Run>,
    Json(said): Json<Said>,
) -> Response {
    let shown = match shown(&parts, &headers, &query.run).await {
        Ok(shown) => shown,
        Err(refusal) => return refusal,
    };
    let answered = match said {
        Said::Question { number, consent } => {
            let consent = consent.filter(serde_json::Value::is_object);
            shown.screen.answer(number, consent, &shown.viewer.sign_in)
        }
        Said::Place { save, place } => {
            // The page names a folder as Home's list named it.
            let place = place.map(|mut place| {
                let person = &shown.viewer.principal;
                place.folder = parts.0.library_folder(person, &place.folder)?;
                Ok(place)
            });
            match place.transpose() {
                Ok(place) => shown.screen.place(save, place),
                Err(why) => Err(why),
            }
        }
    };
    match answered {
        Ok(()) => Json(json!({})).into_response(),
        Err(why) => refusal(why),
    }
}

#[derive(Deserialize)]
struct DownloadQuery {
    run: String,
    save: u64,
    from: u64,
}

async fn download(
    parts: Parts,
    headers: HeaderMap,
    Query(query): Query<DownloadQuery>,
) -> Response {
    let shown = match shown(&parts, &headers, &query.run).await {
        Ok(shown) => shown,
        Err(refusal) => return refusal,
    };
    let part = tokio::task::block_in_place(|| shown.screen.download(query.save, query.from));
    match part {
        Ok(part) => {
            let kind = [(header::CONTENT_TYPE, "application/octet-stream")];
            (kind, part).into_response()
        }
        Err(why) => refusal(why),
    }
}

#[derive(Deserialize)]
struct MediaQuery {
    run: String,
    window: u32,
    id: String,
}

/// The pictures and the sound of one surface, one after the other, for as long
/// as the page listens. Each stands behind its length in four bytes.
async fn media(parts: Parts, headers: HeaderMap, Query(query): Query<MediaQuery>) -> Response {
    let shown = match shown(&parts, &headers, &query.run).await {
        Ok(shown) => shown,
        Err(refusal) => return refusal,
    };
    let (Extension(_), Extension(sessions), Extension(shells)) = parts;
    let state = (shown, sessions, shells, headers, query, true);
    let stream = futures_util::stream::unfold(state, |state| async move {
        let (shown, sessions, shells, headers, query, first) = state;
        let next = shown.screen.next_media(query.window, &query.id, first);
        let next = next.await?;
        // An empty one comes every 25 seconds: is the person still signed in?
        if next.is_empty() && viewer(&sessions, &shells, &headers).await.is_none() {
            return None;
        }
        let mut framed = Vec::with_capacity(4 + next.len());
        framed.extend((next.len() as u32).to_be_bytes());
        framed.extend(next);
        let state = (shown, sessions, shells, headers, query, false);
        Some((Ok::<_, std::convert::Infallible>(framed), state))
    });
    let headers = [
        (header::CONTENT_TYPE, "application/octet-stream"),
        (header::CACHE_CONTROL, "no-store"),
    ];
    (headers, Body::from_stream(stream)).into_response()
}

#[tokio::test]
async fn app4_game_close_waits_and_refuses_if_the_screen_stops_during_save() {
    use elastos_compute::providers::screen::{BareHome, Who};

    let (runtime, _dir) = crate::runtime::tests::test_runtime().await;
    let viewer = ScreenViewer {
        app: "gba-emulator".into(),
        principal: "player".into(),
        sign_in: "session".into(),
    };
    let who = Who {
        run: "game".into(),
        person: Some(viewer.principal.clone()),
        sign_in: None,
    };
    let screen = AppScreen::new(who, Arc::new(BareHome));
    let shown = Shown {
        viewer,
        screen: screen.clone(),
    };
    let body = Bytes::from_static(br#"[{"did":{"window":0,"what":"window_closed"}}]"#);
    let closing = say_to(Arc::new(runtime), shown, body);
    tokio::pin!(closing);
    let early = tokio::time::timeout(std::time::Duration::from_millis(10), &mut closing).await;
    assert!(early.is_err(), "the game still has its final turn");
    screen.close();
    assert_eq!(closing.await.status(), StatusCode::SERVICE_UNAVAILABLE);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_view_says_only_what_is_new_about_questions() {
        let marked = |mut view| {
            mark_asked_elsewhere(&mut view, |number| number == 2);
            view
        };
        let quiet = json!({ "revision": 7, "windows": [] });
        assert_eq!(marked(quiet.clone()), quiet);
        let none = json!({ "questions": [] });
        assert_eq!(marked(none.clone()), none);
        let two = json!({ "questions": [{ "number": 1 }, { "number": 2 }] });
        let shown = json!({ "questions": [{ "number": 1 }, { "number": 2, "elsewhere": true }] });
        assert_eq!(marked(two), shown);
    }
}
