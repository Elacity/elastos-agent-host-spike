//! The larger screen of an app, for Home's page, which draws it. The part of the
//! page for that window holds the launch token of that one app; this door checks
//! it on every request and passes the request on to the process that runs apps,
//! with a session for that person and that app.

use super::*;
use crate::api::handlers::attach::ScreenViewer;
use axum::body::Body;
use axum::http::Method;
use std::sync::Mutex;

use elastos_compute::providers::screen::words::{check_picture_bytes, picture_type, MAX_PART};

/// What a page may ask for, with the largest body and how long it may take.
/// Anything else is not passed on.
const PARTS: &[(&str, Method, usize, u64)] = &[
    ("view", Method::GET, 0, 30),
    (
        "say",
        Method::POST,
        crate::api::screen_routes::SAY_LIMIT,
        10,
    ),
    ("picture", Method::GET, 0, 30),
    ("upload", Method::POST, 64 * 1024, 10),
    ("part", Method::POST, MAX_PART, 60),
    ("give", Method::POST, 64 * 1024, 60),
    ("browse", Method::GET, 0, 10),
    ("answer", Method::POST, 64 * 1024, 10),
    ("download", Method::GET, 0, 60),
    // Goes on for as long as the page listens.
    ("media", Method::GET, 0, 24 * 60 * 60),
];

/// Sessions of screens with the process that runs apps, by the launch token
/// that each was given for.
#[derive(Default)]
struct ScreenSessions {
    /// The process they are with. A new one knows none of them.
    of: String,
    held: Vec<(String, String)>,
}

fn sessions() -> &'static Mutex<ScreenSessions> {
    static SESSIONS: OnceLock<Mutex<ScreenSessions>> = OnceLock::new();
    SESSIONS.get_or_init(Mutex::default)
}

/// A look that waits for news holds one of the few connections, often six, that
/// a browser has to one address. So many may wait for one sign-in beside the
/// window that the person works in. A further one gets its answer at once, and
/// its page asks again a little later.
const LOOKS_THAT_WAIT: usize = 3;

/// One look that waits, counted for its sign-in.
struct Waits(String);

impl Waits {
    fn all() -> std::sync::MutexGuard<'static, BTreeMap<String, usize>> {
        static ALL: Mutex<BTreeMap<String, usize>> = Mutex::new(BTreeMap::new());
        ALL.lock().unwrap_or_else(|error| error.into_inner())
    }

    fn begin(sign_in: &str) -> Option<Self> {
        let mut all = Self::all();
        let many = all.entry(sign_in.to_owned()).or_default();
        if *many >= LOOKS_THAT_WAIT {
            return None;
        }
        *many += 1;
        Some(Self(sign_in.to_owned()))
    }
}

impl Drop for Waits {
    fn drop(&mut self) {
        let mut all = Self::all();
        if let Some(many) = all.get_mut(&self.0) {
            *many -= 1;
            if *many == 0 {
                all.remove(&self.0);
            }
        }
    }
}

/// What to ask the app for this look, and its place among those that wait. The
/// page says `front` for the window that has the focus.
fn may_wait(query: &str, sign_in: &str) -> (String, Option<Waits>) {
    let says = |pair: &str| query.split('&').any(|it| it == pair);
    if says("now=true") || says("front=true") {
        return (query.to_owned(), None);
    }
    if let Some(waits) = Waits::begin(sign_in) {
        return (query.to_owned(), Some(waits));
    }
    let rest = query.split('&').filter(|it| !it.starts_with("now="));
    (rest.chain(["now=true"]).collect::<Vec<_>>().join("&"), None)
}

fn client() -> &'static reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        crate::tls_provider::reqwest_loopback_client_builder()
            .connect_timeout(std::time::Duration::from_secs(2))
            .build()
            .expect("local screen client")
    })
}

#[derive(Deserialize)]
struct AttachAnswer {
    token: String,
}

/// The session for this launch, from before or new.
async fn session_for(
    coords: &crate::runtime_control::RuntimeCoords,
    launch: &str,
    app: &str,
) -> Option<String> {
    let of = format!("{}\n{}", coords.api_url, coords.attach_secret);
    {
        let mut sessions = sessions().lock().expect("screen sessions");
        if sessions.of != of {
            sessions.of.clone_from(&of);
            sessions.held.clear();
        }
        let known = sessions.held.iter().find(|(token, _)| token == launch);
        if let Some((_, session)) = known {
            return Some(session.clone());
        }
    }
    let answer = client()
        .post(format!("{}/api/auth/attach", coords.api_url))
        .timeout(std::time::Duration::from_secs(5))
        .json(&serde_json::json!({
            "secret": coords.attach_secret, "scope": "screen", "home_token": launch, "app": app,
        }))
        .send()
        .await
        .ok()?
        .error_for_status()
        .ok()?;
    let session = answer.json::<AttachAnswer>().await.ok()?.token;
    let mut sessions = sessions().lock().expect("screen sessions");
    if sessions.of == of {
        if sessions.held.len() >= crate::api::handlers::attach::SCREEN_SESSION_CAP {
            sessions.held.remove(0);
        }
        sessions.held.push((launch.to_owned(), session.clone()));
    }
    Some(session)
}

fn forget(launch: &str) {
    let mut sessions = sessions().lock().expect("screen sessions");
    sessions.held.retain(|(token, _)| token != launch);
}

/// Whose screen this page shows: the launch token of exactly this app.
fn screen_of(
    state: &GatewayState,
    headers: &HeaderMap,
    app: &str,
) -> Result<(ScreenViewer, String), Box<Response>> {
    let refused = |error| Box::new(home_error_response(error));
    gateway_home_token::require_drawn_app_launch_context(&state.data_dir, headers, app)
        .map_err(refused)?;
    let token = headers.get("x-elastos-home-token");
    let token = token.and_then(|token| token.to_str().ok());
    let token = token.ok_or_else(|| Box::new(StatusCode::UNAUTHORIZED.into_response()))?;
    let viewer =
        gateway_home_token::verify_screen_launch(&state.data_dir, token, app).map_err(refused)?;
    Ok((viewer, token.to_owned()))
}

fn unavailable() -> Response {
    let said = serde_json::json!({ "why": "unavailable", "said": say!("server.the_app_cannot_be_reached") });
    (StatusCode::SERVICE_UNAVAILABLE, Json(said)).into_response()
}

pub(super) async fn screen(
    State(state): State<GatewayState>,
    axum::extract::Path((app, part)): axum::extract::Path<(String, String)>,
    request: axum::extract::Request,
) -> Response {
    let known = PARTS
        .iter()
        .find(|(name, method, ..)| *name == part && method == request.method());
    let Some((name, method, limit, seconds)) = known else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let (parts, body) = request.into_parts();
    let (viewer, launch) = match screen_of(&state, &parts.headers, &app) {
        Ok(found) => found,
        Err(refusal) => return *refusal,
    };
    #[cfg(unix)]
    gateway_walletconnect::phone::service::reached(&state, &app, &viewer.principal, &parts.headers);
    // The body is read only now that the caller is known.
    let Ok(body) = axum::body::to_bytes(body, *limit).await else {
        return StatusCode::PAYLOAD_TOO_LARGE.into_response();
    };
    if *name == "answer"
        && !is_a_no(&body)
        && gateway_guest_saves::from_a_visitor(&state.data_dir, &parts.headers)
    {
        return gateway_guest_saves::refusal();
    }
    let Some(coords) = gateway_home_system::frame_coords(&state.data_dir) else {
        return unavailable();
    };
    let query = parts.uri.query().unwrap_or_default();
    // The place is free again when the page has its answer or went away.
    let (query, _waits) = match *name {
        "view" => may_wait(query, &viewer.sign_in),
        _ => (query.to_owned(), None),
    };
    let query = query.as_str();
    let url = format!(
        "{}/api/residents/screen/{name}?{query}",
        coords.api_url.trim_end_matches('/')
    );
    let yes = match *name {
        "say" => yes_to_extract(&app, query, &body),
        _ => None,
    };
    // Only a session that is not known any more is asked for again: a lost
    // answer can follow something that was done.
    let told = async {
        for _ in 0..2 {
            let Some(session) = session_for(&coords, &launch, &app).await else {
                return unavailable();
            };
            let answer = client()
                .request(method.clone(), &url)
                .timeout(std::time::Duration::from_secs(*seconds))
                .bearer_auth(session)
                .header("content-type", "application/json")
                .body(body.clone())
                .send()
                .await;
            let Ok(answer) = answer else {
                return unavailable();
            };
            if answer.status() == StatusCode::UNAUTHORIZED {
                forget(&launch);
                continue;
            }
            // Signed out while this waited: nothing of the app goes out any more.
            if let Err(refusal) = screen_of(&state, &parts.headers, &app) {
                return *refusal;
            }
            if *name == "picture" && answer.status() == StatusCode::NO_CONTENT {
                return home_picture(&state, &parts.headers, &app, query).await;
            }
            if *name == "media" {
                let (home, headers) = (state.clone(), parts.headers.clone());
                let still = move || {
                    !crate::shared_files::home_is_locked(&home.data_dir)
                        && screen_of(&home, &headers, &app).is_ok()
                };
                let (told, said) = passed_on(answer).into_parts();
                let goes_on = while_seen(said.into_data_stream(), still);
                return Response::from_parts(told, Body::from_stream(goes_on));
            }
            return passed_on(answer);
        }
        unavailable()
    };
    let looks = (*name == "view")
        .then(|| window_that_is_seen(query))
        .flatten();
    let answer = match (yes, looks) {
        (Some(yes), _) => noting_yes(&state.data_dir, &viewer.principal, yes, told).await,
        (None, Some(seen)) => while_they_look(&state, &viewer.principal, vec![seen], told).await,
        (None, None) => told.await,
    };
    #[cfg(unix)]
    if *name == "view"
        && parts.uri.path() == format!("/api/apps/{CHAT_ROOM_CAPSULE_ID}/screen/view")
    {
        return with_files_of_chat(&state, &parts.headers, query, answer).await;
    }
    answer
}

/// The file that a notice of Chat opens in Library.
#[cfg(unix)]
fn file_of_chat(notice: &serde_json::Value) -> Option<String> {
    let open = &notice["open_app"];
    let start = open["start"].as_object()?;
    let opens =
        open["app"] == LIBRARY_CAPSULE_ID && start.len() == 2 && start.get("action")? == "open";
    let id = start.get("objectUri")?.as_str().filter(|_| opens)?;
    let fits = id.starts_with("localhost://")
        && id.len() <= 2048
        && id == id.trim()
        && !id.chars().any(char::is_control);
    fits.then(|| id.to_owned())
}

/// Every window of an app at its largest, 8 of 512 KiB (`MAX_WINDOWS` and
/// `MAX_SCREEN_BYTES` of elastos-frame-rules), and 1 MiB for what stands beside them.
#[cfg(unix)]
const MOST_OF_A_VIEW: usize = (8 * 512 + 1024) * 1024;

/// Asks for each file which app shows it. Chat's window waits for this, so all
/// of them have two seconds together. The press on a file that nobody answered
/// for by then opens Library at that file.
#[cfg(unix)]
async fn say_who_shows<Shows: std::future::Future<Output = Option<serde_json::Value>>>(
    files: Vec<(String, &mut serde_json::Value)>,
    who_shows: impl Fn(String) -> Shows,
) {
    let asked = async {
        for (id, notice) in files {
            if let Some(shows) = who_shows(id).await {
                notice["home_opens"] = shows;
            }
        }
    };
    if tokio::time::timeout(std::time::Duration::from_secs(2), asked)
        .await
        .is_err()
    {
        tracing::warn!("Library did not say in time which app shows a file of Chat");
    }
}

/// A press on Open in Chat keeps a file in Library and opens it there. The
/// press is used up by then, so Home says beside that notice which app shows
/// the file, as Library's own Open would. Only for the Chat of this release.
#[cfg(unix)]
async fn with_files_of_chat(
    state: &GatewayState,
    headers: &HeaderMap,
    query: &str,
    answer: Response,
) -> Response {
    use super::gateway_library_service::{self as library, Answer, Hand};
    use serde_json::{json, Value};
    if answer.status() != StatusCode::OK {
        return answer;
    }
    let (parts, body) = answer.into_parts();
    let Ok(body) = axum::body::to_bytes(body, MOST_OF_A_VIEW).await else {
        return unavailable();
    };
    let asks = body.windows(10).any(|bytes| bytes == b"\"open_app\"");
    let view = asks.then(|| serde_json::from_slice::<Value>(&body).ok());
    let mut view = view.flatten().unwrap_or_default();
    let notices = view.get_mut("notices").and_then(Value::as_array_mut);
    let files: Vec<_> = notices
        .into_iter()
        .flatten()
        .filter_map(|notice| Some((file_of_chat(notice)?, notice)))
        .collect();
    if files.is_empty() || crate::home_key_custody::apps_locked(&state.data_dir) {
        return Response::from_parts(parts, Body::from(body));
    }
    let chat = CHAT_ROOM_CAPSULE_ID;
    let drawn =
        gateway_home_token::require_drawn_app_launch_context(&state.data_dir, headers, chat);
    let context = match drawn {
        Ok(context) => context,
        Err(error) => return home_error_response(error),
    };
    let mut pairs = form_urlencoded::parse(query.as_bytes());
    let run = pairs.find_map(|(key, value)| (key == "run").then_some(value));
    let own = run.is_some_and(|run| {
        super::super::home_door::goes_on(&state.data_dir, &run, (chat, None), &context)
    });
    if !own {
        return Response::from_parts(parts, Body::from(body));
    }
    let context = &context;
    let who_shows = |id: String| async move {
        let shown = library::answer(state, context, "show", json!({ "id": id }), &|| false);
        match shown.await {
            Ok(Answer::Hand(Hand::Show { target, query }))
                if target != LIBRARY_CAPSULE_ID
                    && query["objectUri"] == id.as_str()
                    && query.to_string().len() <= 8 * 1024 =>
            {
                Some(json!({ "library": id, "viewer": target, "start": query }))
            }
            Ok(Answer::Hand(Hand::Play { name, media_type }))
                if name.len() <= 512 && media_type.len() <= 512 =>
            {
                Some(json!({ "library": id, "name": name, "media_type": media_type }))
            }
            _ => None,
        }
    };
    say_who_shows(files, who_shows).await;
    // Signed out while Home looked for the files.
    if let Err(refusal) = screen_of(state, headers, chat) {
        return *refusal;
    }
    Response::from_parts(parts, Body::from(view.to_string()))
}

/// Whether this answer only closes what Home asked: no consent, and no place
/// for a file. Anything that cannot be read is none.
fn is_a_no(body: &[u8]) -> bool {
    let said: serde_json::Value = serde_json::from_slice(body).unwrap_or_default();
    let none = |of: &str, what: &str| said[of].is_object() && said[of][what].is_null();
    none("question", "consent") || none("place", "place")
}

/// The run whose window this look is for, when the page says that the person
/// can see it, and whether it is the one in front of them.
fn window_that_is_seen(query: &str) -> Option<(String, bool)> {
    let value = |name: &str| {
        let mut pairs = form_urlencoded::parse(query.as_bytes());
        pairs.find_map(|(key, value)| (key == name).then(|| value.into_owned()))
    };
    let says = |name: &str| value(name).as_deref() == Some("true");
    let run = value("run").filter(|_| says("looks"))?;
    Some((run, says("in_front")))
}

/// Where among what the page says the person agrees to the dialog of Archive
/// that copies files out, and in which window: the run that this page shows.
fn yes_to_extract(app: &str, query: &str, body: &[u8]) -> Option<(String, usize)> {
    #[cfg(unix)]
    {
        use super::super::opened_archives::{ARCHIVE_APP, EXTRACT_ACTION};
        if app != ARCHIVE_APP {
            return None;
        }
        let says: Vec<serde_json::Value> = serde_json::from_slice(body).ok()?;
        let is_yes = |said: &serde_json::Value| said["did"]["what"]["confirmed"] == EXTRACT_ACTION;
        let at = says.iter().position(is_yes)?;
        let mut pairs = form_urlencoded::parse(query.as_bytes());
        let (_, window) = pairs.find(|(key, _)| key == "run")?;
        Some((window.into_owned(), at))
    }
    #[cfg(not(unix))]
    {
        let _ = (app, query, body);
        None
    }
}

/// Home notes that yes before the app hears of it, and forgets it when the
/// app's screen did not take it. Each one counts once, in that window.
async fn noting_yes(
    data_dir: &std::path::Path,
    person: &str,
    (window, at): (String, usize),
    told: impl std::future::Future<Output = Response>,
) -> Response {
    #[cfg(unix)]
    {
        use super::super::home_door::with_archives;
        with_archives(data_dir, |archives| archives.confirm(person, &window));
        let (parts, body) = told.await.into_parts();
        let answers = axum::body::to_bytes(body, MAX_PART).await;
        let answers = answers.unwrap_or_default();
        let said = serde_json::from_slice::<serde_json::Value>(&answers).unwrap_or_default();
        if !parts.status.is_success() || said[at].get("ok").is_none() {
            with_archives(data_dir, |archives| archives.take_back(person, &window));
        }
        Response::from_parts(parts, Body::from(answers))
    }
    #[cfg(not(unix))]
    {
        let _ = (data_dir, person, window, at);
        told.await
    }
}

/// Tells one run of an app that this service of Home has something new. `launch`
/// is a launch of that app for the person who opened it.
pub(super) async fn service_changed(state: &GatewayState, launch: &str, run: &str, app: &str) {
    service_changed_of(state, launch, run, app, app).await;
}

/// As `service_changed`, for a service with another name than the app.
pub(super) async fn service_changed_of(
    state: &GatewayState,
    launch: &str,
    run: &str,
    app: &str,
    service: &str,
) {
    // The app looks by itself too, only later.
    let what = serde_json::json!({ "changed": { "service": service } });
    tell(state, launch, run, app, what).await;
}

/// Home says this one thing to a run of an app. `launch` is a launch of that
/// app for the person who opened it.
async fn tell(
    state: &GatewayState,
    launch: &str,
    run: &str,
    app: &str,
    what: serde_json::Value,
) -> Option<reqwest::Response> {
    let coords = gateway_home_system::frame_coords(&state.data_dir)?;
    let url = format!(
        "{}/api/residents/screen/say",
        coords.api_url.trim_end_matches('/')
    );
    let mut timeout = std::time::Duration::from_secs(5);
    if app == "gba-emulator" && what["did"]["window"] == 0 && what["did"]["what"] == "window_closed"
    {
        // The game saves before Runtime stops it and answers Home.
        timeout += crate::api::screen_routes::TIME_TO_SAVE;
    }
    for _ in 0..2 {
        let session = session_for(&coords, launch, app).await?;
        let told = client()
            .post(&url)
            .query(&[("run", run)])
            .timeout(timeout)
            .bearer_auth(session)
            .json(&[&what])
            .send()
            .await;
        match told {
            Ok(answer) if answer.status() == StatusCode::UNAUTHORIZED => forget(launch),
            told => return told.ok(),
        }
    }
    None
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Closed {
    app: String,
    app_token: String,
    run: String,
    window: u32,
}

/// The person closed a window of an app. The page of that window is gone, so
/// Home's own page says it, and an app that has something to save hears it. The
/// launch in the body says whose app it is: one that this same sign-in opened.
pub(super) async fn window_closed(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Ok(closed) = serde_json::from_slice::<Closed>(&body) else {
        return (StatusCode::BAD_REQUEST, "Home did not understand this").into_response();
    };
    let Closed { app, app_token, .. } = &closed;
    let home = match require_home_token_context(&state.data_dir, &headers) {
        Ok(home) => home,
        Err(refusal) => return home_error_response(refusal),
    };
    let opened = gateway_home_token::verify_screen_window(&state.data_dir, app_token, app);
    let its_own = opened.ok().filter(|(viewer, _)| {
        (viewer.principal.as_str(), viewer.sign_in.as_str())
            == (home.principal_id(), home.session_id())
    });
    let Some((_, launch_id)) = its_own else {
        return (StatusCode::FORBIDDEN, "this app is not open here").into_response();
    };
    if app == SYSTEM_CAPSULE_ID && closed.window == 0 {
        let page = system_window_closed(&state.data_dir, &home, &launch_id).await;
        if page && closed.run.is_empty() {
            return Json(serde_json::json!([{ "ok": null }])).into_response();
        }
    }
    let what = serde_json::json!({ "did": { "window": closed.window, "what": "window_closed" } });
    match tell(&state, app_token, &closed.run, app, what).await {
        Some(answer) => passed_on(answer),
        None => unavailable(),
    }
}

/// What a window of Home's own page has seen, and the launch of its app.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SeenWindow {
    app: String,
    app_token: String,
    run: String,
    after: u64,
    /// The person can see this window now.
    #[serde(default)]
    looks: bool,
    /// It is the one in front of them.
    #[serde(default)]
    in_front: bool,
}

/// The runs that the person has in front of them in none of these windows. An app
/// can have several, and one of them is enough.
#[cfg(unix)]
fn not_in_front(windows: &[SeenWindow]) -> Vec<&str> {
    let in_front = |run: &str| {
        let mut its = windows.iter().filter(|window| window.run == run);
        its.any(|window| window.looks && window.in_front)
    };
    let runs = windows.iter().map(|window| window.run.as_str());
    runs.filter(|run| !in_front(run)).collect()
}

/// Notes that this person looks at these runs for as long as `waits` takes, and
/// which one is in front of them. The page ends its question when that changes.
async fn while_they_look<T>(
    state: &GatewayState,
    person: &str,
    runs: Vec<(String, bool)>,
    waits: impl std::future::Future<Output = T>,
) -> T {
    #[cfg(unix)]
    {
        let looks = async {
            loop {
                for (run, in_front) in &runs {
                    super::super::home_door::looked_at(&state.data_dir, person, run, *in_front);
                }
                tokio::time::sleep(std::time::Duration::from_secs(2)).await;
            }
        };
        tokio::select! {
            biased;
            () = looks => unreachable!("it looks until the answer is there"),
            answer = waits => answer,
        }
    }
    #[cfg(not(unix))]
    {
        let _ = (state, person, runs);
        waits.await
    }
}

#[derive(Deserialize)]
struct Newer {
    newer: Vec<usize>,
}

/// One question for the news of all windows in Home's own page. A look that
/// waits holds one of the few connections of a browser, and with one for each
/// window none is left for what the person does. The answer names places in the
/// list and nothing of an app; each window then looks through its own door.
pub(super) async fn screen_news(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let waits = serde_json::from_slice::<Vec<SeenWindow>>(&body).unwrap_or_default();
    if waits.is_empty() || waits.len() > crate::api::screen_routes::MOST_NEWS {
        return (StatusCode::BAD_REQUEST, "Home did not understand this").into_response();
    }
    let home = match require_home_token_context(&state.data_dir, &headers) {
        Ok(home) => home,
        Err(refusal) => return home_error_response(refusal),
    };
    let Some(coords) = gateway_home_system::frame_coords(&state.data_dir) else {
        return unavailable();
    };
    let named = |newer: Vec<usize>| {
        let fresh = [(axum::http::header::CACHE_CONTROL, "no-store")];
        (fresh, Json(serde_json::json!({ "newer": newer }))).into_response()
    };
    let mut seen = Vec::with_capacity(waits.len());
    let mut apart = Vec::new();
    for (at, each) in waits.iter().enumerate() {
        // Only an app that this same sign-in opened.
        let opened =
            gateway_home_token::verify_screen_launch(&state.data_dir, &each.app_token, &each.app);
        let its_own = opened.is_ok_and(|viewer| {
            (viewer.principal.as_str(), viewer.sign_in.as_str())
                == (home.principal_id(), home.session_id())
        });
        let session = match its_own {
            true => session_for(&coords, &each.app_token, &each.app).await,
            false => None,
        };
        match session {
            Some(session) => seen.push(serde_json::json!({
                "session": session, "run": each.run, "after": each.after,
            })),
            None => apart.push(at),
        }
    }
    // Such a window looks by itself, and its own door says why it may not.
    if !apart.is_empty() {
        return named(apart);
    }
    let url = format!(
        "{}/api/residents/screen/news",
        coords.api_url.trim_end_matches('/')
    );
    let answer = client()
        .post(url)
        .timeout(std::time::Duration::from_secs(30))
        .json(&seen)
        .send();
    #[cfg(unix)]
    super::super::home_door::turned_away(
        &state.data_dir,
        home.principal_id(),
        &not_in_front(&waits),
    );
    let looks = waits.iter().filter(|window| window.looks);
    let looks = looks.map(|window| (window.run.clone(), window.in_front));
    let looks = looks.collect();
    let answer = while_they_look(&state, home.principal_id(), looks, answer).await;
    let Ok(answer) = answer else {
        return unavailable();
    };
    // Signed out while this waited: Home's page hears that, and no news.
    if let Err(refusal) = require_home_token_context(&state.data_dir, &headers) {
        return home_error_response(refusal);
    }
    if !answer.status().is_success() {
        return passed_on(answer);
    }
    match answer.json::<Newer>().await {
        Ok(Newer { newer }) => named(newer),
        Err(_) => unavailable(),
    }
}

/// How soon a stream that goes on for hours hears that the person signed out,
/// that their right ended or that Home was locked.
const STILL_SEEN: std::time::Duration = std::time::Duration::from_secs(1);

/// The pictures and the sound of an app go out only while the person may see it.
/// They come without a pause, so it is no use to look between two of them only.
fn while_seen<T>(
    stream: impl futures_util::Stream<Item = T> + Send + 'static,
    still: impl Fn() -> bool + Send + 'static,
) -> impl futures_util::Stream<Item = T> + Send + 'static {
    use futures_util::StreamExt as _;
    let state = (Box::pin(stream), tokio::time::interval(STILL_SEEN), still);
    futures_util::stream::unfold(state, |(mut stream, mut looks, still)| async move {
        loop {
            tokio::select! {
                biased;
                _ = looks.tick() => {
                    if !still() {
                        return None;
                    }
                }
                next = stream.next() => return next.map(|part| (part, (stream, looks, still))),
            }
        }
    })
}

fn passed_on(answer: reqwest::Response) -> Response {
    let status = answer.status();
    let kind = answer.headers().get(CONTENT_TYPE).cloned();
    let mut response = Body::from_stream(answer.bytes_stream()).into_response();
    *response.status_mut() = status;
    let headers = response.headers_mut();
    if let Some(kind) = kind {
        headers.insert(CONTENT_TYPE, kind);
    }
    headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(
        "x-content-type-options",
        HeaderValue::from_static("nosniff"),
    );
    response
}

/// A picture that one of Home's services named. The process that runs the app
/// said that its screen shows it now.
pub(super) async fn home_picture(
    state: &GatewayState,
    headers: &HeaderMap,
    app: &str,
    query: &str,
) -> Response {
    let gone = || StatusCode::NOT_FOUND.into_response();
    let mut pairs = form_urlencoded::parse(query.as_bytes());
    let Some((_, name)) = pairs.find(|(key, _)| key == "home") else {
        return gone();
    };
    let drawn = gateway_home_token::require_drawn_app_launch_context(&state.data_dir, headers, app);
    let context = match drawn {
        Ok(context) => context,
        Err(error) => return home_error_response(error),
    };
    #[cfg(unix)]
    {
        let Some(services) = super::super::home_door::services_of(&state.data_dir) else {
            return gone();
        };
        use gateway_walletconnect::phone::service as phone;
        let bytes = if phone::is_picture(&name) {
            phone::picture(state, &context, app, query, &name).await
        } else {
            services.picture(&context, &name).await.ok()
        };
        let Some(bytes) = bytes else {
            return gone();
        };
        let kind = picture_type(&bytes).unwrap_or_default();
        if check_picture_bytes(kind, &bytes).is_err() {
            return gone();
        }
        let headers = [
            (CONTENT_TYPE, HeaderValue::from_static(kind)),
            // It is this person's, and stays in no browser when Home is locked.
            (CACHE_CONTROL, HeaderValue::from_static("no-store")),
            (
                axum::http::header::X_CONTENT_TYPE_OPTIONS,
                HeaderValue::from_static("nosniff"),
            ),
        ];
        (headers, bytes).into_response()
    }
    #[cfg(not(unix))]
    {
        let _ = (
            name,
            context,
            picture_type(&[]),
            check_picture_bytes("", &[]),
        );
        gone()
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::api::opened_archives::tests::{home, WINDOW};
    use serde_json::{json, Value};

    /// A window that can be seen is not yet the one in front, and a page that
    /// does not say so says no.
    #[test]
    fn a_look_says_whether_the_window_is_seen_and_whether_it_is_in_front() {
        let run = |in_front| Some(("a".to_string(), in_front));
        for (query, seen) in [
            ("run=a&looks=true&in_front=true", run(true)),
            ("run=a&looks=true", run(false)),
            ("run=a&looks=true&front=true", run(false)),
            ("run=a&in_front=true", None),
        ] {
            assert_eq!(window_that_is_seen(query), seen, "{query}");
        }
        let window = |more: Value| {
            let mut window = json!({"app": "kit", "app_token": "t", "run": "a", "after": 1});
            let more = more.as_object().unwrap().clone();
            window.as_object_mut().unwrap().extend(more);
            serde_json::from_value::<SeenWindow>(window).unwrap()
        };
        let beside = || window(json!({"looks": true}));
        assert!(beside().looks && !beside().in_front);
        let both = || window(json!({"looks": true, "in_front": true}));
        assert!(both().looks && both().in_front);

        // The person writes in the second window of the app: it is in front.
        assert_eq!(not_in_front(&[beside(), both()]), Vec::<&str>::new());
        let other = window(json!({"run": "b", "looks": true, "in_front": true}));
        assert_eq!(not_in_front(&[beside(), other]), ["a"]);
        let unseen = window(json!({"in_front": true}));
        assert_eq!(not_in_front(&[unseen]), ["a"]);
    }

    /// A browser with many windows keeps connections for a press and for the
    /// next window. The one with the focus always hears the news at once.
    #[test]
    fn only_some_looks_of_one_sign_in_wait() {
        let look = "run=a&after=7&now=false";
        let at_once = "run=a&after=7&now=true";
        let mut waiting: Vec<_> = (0..LOOKS_THAT_WAIT)
            .map(|_| may_wait(look, "sign-in:many"))
            .collect();
        for (query, waits) in &waiting {
            assert!(query == look && waits.is_some(), "{query}");
        }
        let one_more = || may_wait(look, "sign-in:many").0;
        assert_eq!(one_more(), at_once);
        assert_eq!(one_more(), at_once, "an answer at once takes no place");
        let front = format!("{look}&front=true");
        assert_eq!(may_wait(&front, "sign-in:many").0, front);
        assert_eq!(may_wait(at_once, "sign-in:other").0, at_once);
        assert_eq!(may_wait(look, "sign-in:other").0, look);
        waiting.pop();
        assert_eq!(one_more(), look, "its place is free again");
        drop(waiting);
        assert!(!Waits::all().contains_key("sign-in:many"));
    }

    /// Pictures that come without a pause end within a second after the person may
    /// not see them any more, and so does a stream in which nothing comes.
    #[tokio::test(start_paused = true)]
    async fn moving_pictures_end_with_the_right_to_see_them() {
        use futures_util::StreamExt as _;
        use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
        use std::time::Duration;
        for pause in [Duration::from_millis(20), Duration::from_secs(3600)] {
            let seen = Arc::new(AtomicBool::new(true));
            let still = Arc::clone(&seen);
            let pictures = futures_util::stream::unfold((), move |()| async move {
                tokio::time::sleep(pause).await;
                Some(((), ()))
            });
            let shown = while_seen(pictures, move || still.load(SeqCst));
            let mut shown = std::pin::pin!(shown);
            let two_seconds = Duration::from_secs(2);
            let some = tokio::time::timeout(two_seconds, async {
                loop {
                    assert!(
                        shown.next().await.is_some(),
                        "it ended for a person who may see it"
                    );
                }
            });
            assert!(some.await.is_err());
            seen.store(false, SeqCst);
            let ends = async { while shown.next().await.is_some() {} };
            let ended = tokio::time::timeout(two_seconds, ends).await;
            assert!(
                ended.is_ok(),
                "somebody who may not see it still gets pictures"
            );
        }
    }

    /// Library that does not answer keeps Chat's window waiting for a moment, not
    /// for good, and the file before it still opens in its own app.
    #[cfg(unix)]
    #[tokio::test(start_paused = true)]
    async fn chat_is_drawn_also_when_library_does_not_answer() {
        use serde_json::{json, Value};
        let mut notices = [json!({}), json!({}), json!({})];
        let files = ["one", "stuck", "three"].map(String::from);
        let files = files.into_iter().zip(&mut notices).collect();
        let who_shows = |id: String| async move {
            if id == "stuck" {
                std::future::pending::<()>().await;
            }
            Some(Value::from(id))
        };
        let limit = std::time::Duration::from_secs(5);
        let drawn = tokio::time::timeout(limit, super::say_who_shows(files, who_shows)).await;
        assert!(drawn.is_ok(), "Chat waits for Library");
        assert_eq!(
            notices,
            [json!({"home_opens": "one"}), json!({}), json!({})]
        );
    }

    /// The yes is the one that the person gives to that dialog of that app, and
    /// only when the app's screen took it.
    #[tokio::test]
    async fn home_notes_the_yes_to_the_dialog_that_copies_out_and_no_other() {
        let (_temp, reader, uri) = home().await;
        reader.open(&uri);
        let list = json!({ "from": 0, "revision": "" });
        let list = reader.ask(&uri, "archive_entries", list).await;
        let copy = json!({
            "items": [], "everything": true, "folder": "documents", "inside": "",
            "same_name": "keep_both", "revision": list["data"]["revision"],
        });
        let looked = json!({ "did": { "window": 0, "what": { "typed": ["search", "a"] } } });
        let says =
            |id: &str| json!([looked, { "did": { "window": 0, "what": { "confirmed": id } } }]);
        // Whether the person can copy after the page of this window said this and
        // got that.
        let copies_after =
            async |(app, page): (&str, &str), says: Value, status: StatusCode, answers: Value| {
                let told = async { (status, Json(answers.clone())).into_response() };
                let person = reader.context.principal_id();
                if let Some(yes) = yes_to_extract(app, page, says.to_string().as_bytes()) {
                    let answer = noting_yes(&reader.dir, person, yes, told).await;
                    assert_eq!(answer.status(), status);
                    let body = axum::body::to_bytes(answer.into_body(), MAX_PART).await;
                    let body: Value = serde_json::from_slice(&body.unwrap()).unwrap();
                    assert_eq!(body, answers, "the page hears what the app's screen said");
                }
                let copied = reader.copy(&uri, copy.clone()).await;
                if copied["status"] == "ok" {
                    return true;
                }
                assert_eq!(copied["code"], "not_confirmed", "{copied}");
                false
            };
        let here = format!("run={WINDOW}");
        let copies = async |app: &str, says: Value, status: StatusCode, answers: Value| {
            copies_after((app, &here), says, status, answers).await
        };
        use StatusCode as Is;
        let archive = crate::api::opened_archives::ARCHIVE_APP;
        let extract = "archive.extract";
        let took = json!([{ "ok": {} }, { "ok": {} }]);
        let late = json!([{ "ok": {} }, { "refused": { "why": "conflict", "said": "too late" } }]);
        assert!(!copies(archive, says(extract), Is::OK, late).await);
        for status in [Is::GONE, Is::SERVICE_UNAVAILABLE] {
            assert!(!copies(archive, says(extract), status, took.clone()).await);
        }
        assert!(!copies(archive, says(extract), Is::OK, json!({})).await);
        assert!(!copies(archive, says("chooser"), Is::OK, took.clone()).await);
        assert!(!copies(archive, json!([looked]), Is::OK, took.clone()).await);
        assert!(!copies("notes-demo", says(extract), Is::OK, took.clone()).await);
        for page in ["run=another-window", ""] {
            assert!(!copies_after((archive, page), says(extract), Is::OK, took.clone()).await);
        }
        assert!(copies(archive, says(extract), Is::OK, took.clone()).await);
        // One yes is for one copy.
        assert!(!copies(archive, json!([looked]), Is::OK, took).await);
    }
}
