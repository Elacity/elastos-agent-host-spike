//! The apps that have a browser tab of their own, and what Home and such a tab
//! tell each other (`capsules/home/browser/home-tab.js`, `tab-client.js`).
//!
//! A launch makes an opening: one app, one item, one person. The link of the tab
//! has nothing but the name of the opening, which nobody can guess. The tab uses
//! that name where another page has its launch token, so neither the address nor
//! the history of the browser holds a right, a file or a purchase. Home keeps
//! the openings in memory: after a restart a tab says that the item has to be
//! opened again.
use super::*;
use base64::Engine as _;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Instant;

/// Nothing else opens in a tab.
const APPS: [&str; 5] = [
    CREATOR_CAPSULE_ID,
    CUSTODY_CAPSULE_ID,
    PLAYER,
    READER,
    crate::file_viewer::FILE_VIEWER_APP,
];
const PLAYER: &str = "elacity-player";
const READER: &str = "elacity-reader";
pub(super) const PATH: &str = "/api/apps/home/tab";
/// No launch token starts like this: they are base64 of a JSON object.
const PREFIX: &str = "tab-";
/// A link that nobody followed.
const PENDING: Duration = Duration::from_secs(15 * 60);
/// A tab that is loaded again comes back sooner than this.
const LEFT: Duration = Duration::from_secs(20);
/// A phone keeps a tab in the background silent for hours. After the life of a
/// launch nothing of it is left to go on with.
const SILENT: Duration = Duration::from_secs(HOME_LAUNCH_TOKEN_TTL_SECS);
/// What a tab asks of Home waits so long for the person.
const ASKED: Duration = Duration::from_secs(5 * 60);
/// Home itself says with this which opening a request came from.
const FROM: &str = "x-elastos-tab-opening";
const TOKEN: &str = "x-elastos-home-token";
/// The one thing that a tab still has to do when it has ended.
const CLOSES: &str = "/api/provider/object/close_viewer";
const MOST_OPENINGS: usize = 128;
const MOST_ASKS: usize = 4;
/// The body of a passkey question is the largest thing that a tab sends.
const MOST_BYTES: usize = 128 * 1024;
const MOST_WORDS: usize = 200;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Status {
    Pending,
    Ready,
    Failed,
    Ended,
}

/// What the tab wants from Home's page, which asks the person there.
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(tag = "operation", deny_unknown_fields)]
enum Wish {
    /// Home's sheet for a web address.
    #[serde(rename = "home:open-external")]
    Link { url: String },
    /// Home's sheet for a copy in another program. The file is the opened one.
    #[serde(rename = "home:open-outside")]
    Outside {},
    #[serde(rename = "home:passkey")]
    Passkey { step: String, request: Value },
    /// Home's page for the Recovery Kit.
    #[serde(rename = "home:recovery")]
    Recovery {},
    /// What came of the work, in the app that has it. The tab stays.
    #[serde(rename = "home:reveal")]
    Reveal { to: Value },
    /// Text for the clipboard, with what it is.
    #[serde(rename = "home:copy")]
    Copy { purpose: String, text: String },
}

struct Ask {
    id: String,
    wish: Wish,
    at: Instant,
    /// Home's answer, until the tab has it.
    answer: Option<Value>,
}

struct Opening {
    data_dir: std::path::PathBuf,
    app: String,
    title: String,
    source: String,
    start: Value,
    token: String,
    launch_id: String,
    person: String,
    session: String,
    /// The one purchase of Player and Reader.
    mint: Option<String>,
    /// The version of the file that Viewer opened.
    revision: Option<String>,
    status: Status,
    acknowledged: bool,
    choice: Option<Value>,
    visit: String,
    /// When the link was made, or the tab was heard last.
    at: Instant,
    left: Option<Instant>,
    asks: Vec<Ask>,
    /// What came in the place of this one, with the answer that Home got.
    next: Option<(String, Value)>,
}

static OPENINGS: Mutex<Option<HashMap<String, Opening>>> = Mutex::new(None);

fn openings() -> MutexGuard<'static, Option<HashMap<String, Opening>>> {
    let mut held = OPENINGS.lock().unwrap_or_else(PoisonError::into_inner);
    held.get_or_insert_with(HashMap::new);
    held
}

fn name() -> String {
    let bytes = rand::random::<[u8; 32]>();
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

impl Opening {
    fn new(app: &str, title: &str, start: Value, mint: Option<String>) -> Self {
        Self {
            data_dir: Default::default(),
            app: app.to_string(),
            title: title.to_string(),
            source: String::new(),
            start,
            token: String::new(),
            launch_id: String::new(),
            person: String::new(),
            session: String::new(),
            mint,
            revision: None,
            status: Status::Pending,
            acknowledged: false,
            choice: None,
            visit: String::new(),
            at: Instant::now(),
            left: None,
            asks: Vec::new(),
            next: None,
        }
    }

    /// Follows the clock: who left and did not come back has closed the tab.
    fn tick(&mut self, now: Instant) {
        let over = match self.status {
            Status::Pending if self.visit.is_empty() => now.duration_since(self.at) > PENDING,
            Status::Pending | Status::Ready => {
                let gone = |left: Instant| now.duration_since(left) > LEFT;
                self.left.is_some_and(gone) || now.duration_since(self.at) > SILENT
            }
            Status::Failed | Status::Ended => false,
        };
        if over {
            self.end();
        }
        // An answer waits for a tab in the background as long as its question.
        self.asks.retain(|ask| now.duration_since(ask.at) <= ASKED);
    }

    fn end(&mut self) {
        self.status = Status::Ended;
        self.asks.clear();
    }

    fn is_open(&self) -> bool {
        matches!(self.status, Status::Pending | Status::Ready)
    }

    fn said(&self, id: &str) -> Value {
        json!({ "opening": id, "status": self.status, "acknowledged": self.acknowledged })
    }
}

/// Whether this app opens in a tab. The resolved program decides, never a name
/// that a page made up.
pub(in crate::api) fn is_tab_app(app: &str) -> bool {
    APPS.contains(&app)
}

/// Whether this launch of Player or Reader names no purchase.
pub(super) fn shows_nothing(app: &str, query: &BTreeMap<String, String>) -> bool {
    [PLAYER, READER].contains(&app) && mint_of(app, query).is_none()
}

/// Purchases are opened by number. The two viewers of them have one, or nothing
/// to show.
fn mint_of(app: &str, query: &BTreeMap<String, String>) -> Option<String> {
    let mint = query
        .get("mint_id")
        .filter(|_| [PLAYER, READER].contains(&app))?;
    let digit = |byte: u8| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte);
    (mint.len() == 64 && mint.bytes().all(digit)).then(|| mint.clone())
}

/// What the app starts with. Nothing else of the launch reaches the tab.
fn start_of(app: &str, title: &str, query: &BTreeMap<String, String>) -> Option<Value> {
    match app {
        PLAYER | READER => mint_of(app, query).map(|mint| json!({ "mint_id": mint })),
        // The address of the file stays here. The tab asks for "the file".
        crate::file_viewer::FILE_VIEWER_APP => Some(json!({ "file": title })),
        CREATOR_CAPSULE_ID => {
            let names = ["library_uri", "library_name", "library_revision"];
            let named = names.map(|name| (name, query.get(name).filter(|it| !it.is_empty())));
            // Creator lists one version of one file, or starts empty.
            Some(match named.iter().all(|(_, value)| value.is_some()) {
                true => named
                    .into_iter()
                    .map(|(name, value)| (name, json!(value)))
                    .collect(),
                false => json!({}),
            })
        }
        CUSTODY_CAPSULE_ID => Some(json!({})),
        _ => None,
    }
}

/// A launch that has just been granted.
pub(super) struct Launched<'a> {
    pub(super) app: &'a str,
    pub(super) title: &'a str,
    pub(super) source: &'a str,
    pub(super) query: &'a BTreeMap<String, String>,
    pub(super) revision: Option<String>,
    pub(super) token: &'a str,
    pub(super) grant: &'a RequiredHomeLaunchToken,
}

/// Keeps what this launch is for, and gives the name for a tab. `None` for an
/// app that has a window, and for a viewer without something to show.
pub(super) fn open(data_dir: &std::path::Path, launched: Launched<'_>) -> Option<String> {
    let Launched { app, query, .. } = launched;
    let title: String = launched.title.chars().take(MOST_WORDS).collect();
    let start = is_tab_app(app).then(|| start_of(app, &title, query))??;
    let source: String = launched.source.chars().take(MOST_WORDS).collect();
    let id = format!("{PREFIX}{}", name());
    let opening = Opening {
        data_dir: data_dir.to_path_buf(),
        source,
        token: launched.token.to_string(),
        launch_id: launched.grant.launch_id.clone(),
        person: launched.grant.context.principal_id().to_string(),
        session: launched.grant.context.session_id().to_string(),
        revision: launched.revision,
        ..Opening::new(app, &title, start, mint_of(app, query))
    };
    let mut held = openings();
    let all = held.as_mut()?;
    keep(all, id.clone(), opening);
    Some(id)
}

/// Room for one more in this Home: those that ended go first, then the oldest
/// link that nobody has followed. A tab that a person has open stays longest.
fn keep(all: &mut HashMap<String, Opening>, id: String, opening: Opening) {
    let now = Instant::now();
    let mut of_home = Vec::new();
    for (id, it) in all
        .iter_mut()
        .filter(|(_, it)| it.data_dir == opening.data_dir)
    {
        it.tick(now);
        of_home.push(((it.is_open(), it.acknowledged, it.at), id.clone()));
    }
    if of_home.len() >= MOST_OPENINGS {
        if let Some((_, oldest)) = of_home.into_iter().min() {
            all.remove(&oldest);
        }
    }
    all.insert(id, opening);
}

/// The launch token that the name of an opening stands for, while its tab may
/// ask Home for something. A film or a book that is given back is no question.
fn token_of(data_dir: &std::path::Path, id: &str, gives_back: bool) -> Option<String> {
    let mut held = openings();
    let opening = held.as_mut()?.get_mut(id)?;
    opening.tick(Instant::now());
    let here = opening.data_dir == data_dir && (opening.is_open() || gives_back);
    here.then(|| opening.token.clone())
}

/// Whose request this is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Stands {
    /// Of no tab.
    No,
    Open,
    Ended,
}

/// Puts the launch in the place of the name that a tab sent, and notes the name.
/// Nobody else can write that note.
pub(super) fn step_in(data_dir: &std::path::Path, path: &str, headers: &mut HeaderMap) -> Stands {
    headers.remove(FROM);
    let named = headers.get(TOKEN).filter(|value| {
        let one = headers.get_all(TOKEN).iter().count() == 1;
        one && value.as_bytes().starts_with(PREFIX.as_bytes())
    });
    let Some(id) = named.cloned() else {
        return Stands::No;
    };
    headers.remove(TOKEN);
    let token = id
        .to_str()
        .ok()
        .and_then(|id| token_of(data_dir, id, path == CLOSES));
    let Some(token) = token.and_then(|token| HeaderValue::from_str(&token).ok()) else {
        return Stands::Ended;
    };
    headers.insert(TOKEN, token);
    headers.insert(FROM, id);
    Stands::Open
}

/// The purchase that this launch may open, read and close. A launch of Player or
/// Reader that names none, or of a Home that has started again since, has none.
pub(super) fn mint_of_launch(launch_id: &str) -> Option<String> {
    let held = openings();
    let its = held
        .as_ref()?
        .values()
        .find(|it| it.launch_id == launch_id)?;
    its.mint.clone()
}

/// The version of the file that the tab of this request opened.
pub(in crate::api) fn revision_in_tab(
    data_dir: &std::path::Path,
    headers: &HeaderMap,
) -> Option<String> {
    let id = headers.get(FROM)?.to_str().ok()?;
    let held = openings();
    let its = held.as_ref()?.get(id)?;
    (its.data_dir == data_dir).then(|| its.revision.clone())?
}

/// The launch names the purchase. A test that makes the token itself has no
/// launch: it stands for one of the purchase that the test asks for now, so the
/// checks behind this one are tried too.
#[cfg(test)]
pub(super) fn note_mint_for_test(token: &str, mint: &str) {
    let payload = gateway_home_token::decode_home_launch_token_payload_for_test(token);
    let launch_id = payload["launch_id"].as_str().unwrap().to_string();
    let query = BTreeMap::from([("mint_id".to_string(), mint.to_string())]);
    if mint_of(PLAYER, &query).is_some() {
        let mut held = openings();
        let all = held.as_mut().unwrap();
        all.retain(|_, it| it.launch_id != launch_id);
        let opening = Opening {
            data_dir: launch_id.clone().into(),
            launch_id,
            ..Opening::new(PLAYER, "Item", json!({}), mint_of(PLAYER, &query))
        };
        keep(all, name(), opening);
    }
}

/// The launch of the tab whose person is asked for exactly this step now, for
/// Home's own page. The tab never sees that page, and that page never sees the
/// launch.
pub(super) fn token_for_step(
    data_dir: &std::path::Path,
    person: &HomeLaunchTokenContext,
    id: &str,
    step: &str,
    request: &Value,
) -> Option<String> {
    let wish = Wish::Passkey {
        step: step.to_string(),
        request: request.clone(),
    };
    token_for(data_dir, person, id, &wish)
}

/// The same for the web address that this tab asks Home to open now.
pub(super) fn token_for_link(
    data_dir: &std::path::Path,
    person: &HomeLaunchTokenContext,
    id: &str,
    url: &str,
) -> Option<String> {
    let url = url.to_string();
    token_for(data_dir, person, id, &Wish::Link { url })
}

fn token_for(
    data_dir: &std::path::Path,
    person: &HomeLaunchTokenContext,
    id: &str,
    wish: &Wish,
) -> Option<String> {
    let mut held = openings();
    let opening = held.as_mut()?.get_mut(id)?;
    opening.tick(Instant::now());
    let wanted = |ask: &Ask| ask.answer.is_none() && ask.wish == *wish;
    let asked = opening.belongs_to(data_dir, person)
        && opening.is_open()
        && opening.asks.iter().any(wanted);
    asked.then(|| opening.token.clone())
}

impl Opening {
    fn belongs_to(&self, data_dir: &std::path::Path, person: &HomeLaunchTokenContext) -> bool {
        self.data_dir == data_dir
            && self.person == person.principal_id()
            && self.session == person.session_id()
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Said {
    opening: String,
    action: String,
    visit: Option<String>,
    choice: Option<Value>,
    /// The fields of a wish stand beside the action.
    operation: Option<String>,
    url: Option<String>,
    step: Option<String>,
    request: Option<Value>,
    purpose: Option<String>,
    text: Option<String>,
    to: Option<Value>,
    /// Home answers this question of the tab.
    ask: Option<String>,
    ok: Option<bool>,
    result: Option<Value>,
}

type Refusal = (StatusCode, &'static str);

fn refuse(status: StatusCode, why: &'static str) -> Refusal {
    (status, why)
}

/// `POST /api/apps/home/tab`. A tab has no origin of its own and names itself
/// with its opening; everything else comes from Home's page, with its session.
pub(super) async fn home_tab(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let answer = |refused: Refusal| {
        let body = Json(json!({ "error": refused.1 }));
        (refused.0, [("cache-control", "no-store")], body).into_response()
    };
    if body.len() > MOST_BYTES {
        return answer(refuse(StatusCode::PAYLOAD_TOO_LARGE, "too large"));
    }
    let Ok(said) = serde_json::from_slice::<Said>(&body) else {
        return answer(refuse(
            StatusCode::BAD_REQUEST,
            "not a question about a tab",
        ));
    };
    let from_tab = headers.get("origin").is_some_and(|it| it == "null");
    let told = match from_tab {
        true => from_the_tab(&state, &headers, said).await,
        false => from_home(&state, &headers, said),
    };
    match told {
        Ok(told) => ([("cache-control", "no-store")], Json(told)).into_response(),
        Err(refused) => answer(refused),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Copied {
    opening: String,
    ask: String,
}

/// `GET /api/apps/home/tab/copy`: the bytes of the file that this tab of Viewer
/// shows, for Home's own sheet, while the person is asked there.
pub(super) async fn home_tab_copy(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Query(asked): Query<Copied>,
) -> Response {
    let refused = || StatusCode::FORBIDDEN.into_response();
    let Ok(person) = require_home_token_context(&state.data_dir, &headers) else {
        return refused();
    };
    let token = {
        let mut held = openings();
        let all = held.get_or_insert_with(HashMap::new);
        if let Some(it) = all.get_mut(&asked.opening) {
            it.tick(Instant::now());
        }
        let its = all.get(&asked.opening).filter(|it| {
            let waits = |ask: &Ask| ask.id == asked.ask && ask.answer.is_none();
            let outside = |ask: &Ask| ask.wish == Wish::Outside {} && waits(ask);
            it.belongs_to(&state.data_dir, &person) && it.is_open() && it.asks.iter().any(outside)
        });
        its.map(|it| it.token.clone())
    };
    let Some(token) = token.and_then(|token| HeaderValue::from_str(&token).ok()) else {
        return refused();
    };
    // The same request as the tab makes, with the version that it shows.
    let mut of_tab = HeaderMap::new();
    if let Some(host) = headers.get("host") {
        of_tab.insert("host", host.clone());
    }
    of_tab.insert("origin", HeaderValue::from_static("null"));
    of_tab.insert(TOKEN, token);
    if let Ok(id) = HeaderValue::from_str(&asked.opening) {
        of_tab.insert(FROM, id);
    }
    let viewer = Path(crate::file_viewer::FILE_VIEWER_APP.to_string());
    crate::api::viewer_gateway::viewer_opened_file_content(State(state), viewer, of_tab).await
}

/// An opening that is unknown here has ended, whoever asks: a link of yesterday
/// says so and nothing else.
fn ended(id: &str) -> Value {
    json!({ "opening": id, "status": Status::Ended, "acknowledged": false })
}

fn from_home(state: &GatewayState, headers: &HeaderMap, said: Said) -> Result<Value, Refusal> {
    let forbidden = refuse(StatusCode::FORBIDDEN, "only Home's page asks this");
    let person = require_home_token_context(&state.data_dir, headers).map_err(|_| forbidden)?;
    let mut held = openings();
    let all = held.get_or_insert_with(HashMap::new);
    let now = Instant::now();
    let Some(opening) = all
        .get_mut(&said.opening)
        .filter(|it| it.belongs_to(&state.data_dir, &person))
    else {
        return Ok(ended(&said.opening));
    };
    opening.tick(now);
    match said.action.as_str() {
        "status" => {
            let mut told = opening.said(&said.opening);
            if opening.status == Status::Ended {
                if let Some(choice) = &opening.choice {
                    told["choice"] = choice.clone();
                }
            }
            let waits = opening.asks.iter().filter(|ask| ask.answer.is_none());
            let asks: Vec<_> = waits
                .map(|ask| json!({ "id": ask.id, "wish": ask.wish }))
                .collect();
            if !asks.is_empty() {
                told["asks"] = json!(asks);
            }
            Ok(told)
        }
        "cancel" => {
            let mut id = said.opening.clone();
            // A lost answer can have left Home with the name of the one before.
            for _ in 0..MOST_OPENINGS {
                let Some(opening) = all.get_mut(&id) else {
                    break;
                };
                opening.end();
                opening.choice = None;
                match &opening.next {
                    Some((next, _)) => id = next.clone(),
                    None => break,
                }
            }
            Ok(ended(&said.opening))
        }
        "retry" => {
            let again = matches!(opening.status, Status::Pending | Status::Failed);
            if !again || opening.acknowledged {
                let mut told = opening.said(&said.opening);
                if let Some((_, next)) = &opening.next {
                    told["next"] = next.clone();
                }
                return Ok(told);
            }
            let next = format!("{PREFIX}{}", name());
            let answer = json!({
                "destination": "tab", "target": opening.app, "title": opening.title,
                "opening": next,
            });
            opening.end();
            opening.next = Some((next.clone(), answer.clone()));
            let mut told = opening.said(&said.opening);
            told["next"] = answer;
            let fresh = Opening {
                data_dir: opening.data_dir.clone(),
                source: opening.source.clone(),
                token: opening.token.clone(),
                launch_id: opening.launch_id.clone(),
                person: opening.person.clone(),
                session: opening.session.clone(),
                revision: opening.revision.clone(),
                ..Opening::new(
                    &opening.app,
                    &opening.title,
                    opening.start.clone(),
                    opening.mint.clone(),
                )
            };
            keep(all, next, fresh);
            Ok(told)
        }
        "answer" => {
            let waits = opening
                .asks
                .iter_mut()
                .find(|ask| ask.answer.is_none() && said.ask.as_deref() == Some(ask.id.as_str()));
            // The person is late, or answered in another tab of Home.
            let Some(ask) = waits else {
                return Err(refuse(StatusCode::CONFLICT, "nobody waits for this answer"));
            };
            let mut answer = json!({ "ask": ask.id, "ok": said.ok == Some(true) });
            if let Some(result) = said.result.filter(|_| said.ok == Some(true)) {
                answer["result"] = result;
            }
            ask.answer = Some(answer);
            Ok(opening.said(&said.opening))
        }
        _ => Err(refuse(StatusCode::BAD_REQUEST, "Home does not know this")),
    }
}

async fn from_the_tab(
    state: &GatewayState,
    headers: &HeaderMap,
    said: Said,
) -> Result<Value, Refusal> {
    let forbidden = refuse(StatusCode::FORBIDDEN, "open the item again from Home");
    let Some(token) = token_of(&state.data_dir, &said.opening, false) else {
        return Ok(ended(&said.opening));
    };
    // The front door noted who asks. Nobody speaks for another tab.
    if headers
        .get(FROM)
        .is_none_or(|from| from != said.opening.as_str())
    {
        return Err(forbidden);
    }
    // Signed out, or somebody else at the keyboard.
    require_carried_home_launch_token(&state.data_dir, &token, &APPS).map_err(|_| forbidden)?;
    #[cfg(unix)]
    if crate::home_key_custody::apps_locked(&state.data_dir) {
        return Err(refuse(StatusCode::LOCKED, "Home is locked"));
    }
    if said.action == "request" {
        still_the_same(state, headers, &said.opening).await?;
    }
    let mut held = openings();
    let opening = held.as_mut().and_then(|all| all.get_mut(&said.opening));
    match opening {
        Some(opening) => said_by_the_tab(opening, said),
        None => Ok(ended(&said.opening)),
    }
}

/// What the tab does to its opening. Home can have ended it since the front door
/// and the look at the file, and what has ended stays so.
fn said_by_the_tab(opening: &mut Opening, said: Said) -> Result<Value, Refusal> {
    opening.tick(Instant::now());
    if !opening.is_open() {
        return Ok(ended(&said.opening));
    }
    if said.action == "start" {
        // The same item for a tab that is loaded again. The page of before, or
        // a second tab with the same link, has no say any more.
        opening.visit = name();
        opening.left = None;
        opening.at = Instant::now();
        let mut told = opening.said(&said.opening);
        told["target"] = json!(opening.app);
        told["start"] = opening.start.clone();
        told["source"] = json!(opening.source);
        told["visit"] = json!(opening.visit);
        return Ok(told);
    }
    opening.at = Instant::now();
    if opening.visit.is_empty() || said.visit.as_deref() != Some(opening.visit.as_str()) {
        // A page with a draft stays when the item went on in a second tab.
        let mut told = ended(&said.opening);
        let went = if opening.left.is_some() {
            "left"
        } else {
            "open"
        };
        told["elsewhere"] = json!(went);
        return Ok(told);
    }
    match said.action.as_str() {
        "status" => opening.left = None,
        "ready" => {
            opening.status = Status::Ready;
            opening.acknowledged = true;
        }
        // A tab that was there and is loaded again can still come back.
        "failed" if opening.acknowledged => {}
        "failed" => opening.status = Status::Failed,
        "leave" => opening.left = Some(Instant::now()),
        "done" => {
            let choice = said.choice.as_ref().and_then(choice_of);
            opening.choice = Some(choice.ok_or_else(|| {
                refuse(StatusCode::BAD_REQUEST, "Home does not know this way back")
            })?);
            opening.end();
        }
        "request" => {
            let unknown = refuse(StatusCode::BAD_REQUEST, "Home does not know this wish");
            let wish = wish_of(&said, &opening.app).ok_or(unknown)?;
            if opening.status != Status::Ready || opening.asks.len() >= MOST_ASKS {
                return Err(refuse(StatusCode::TOO_MANY_REQUESTS, "one after the other"));
            }
            // Pressed twice, it is one question.
            let waits = |ask: &&Ask| ask.answer.is_none() && ask.wish == wish;
            let id = match opening.asks.iter().find(waits) {
                Some(ask) => ask.id.clone(),
                None => {
                    let id = name();
                    opening.asks.push(Ask {
                        id: id.clone(),
                        wish,
                        at: Instant::now(),
                        answer: None,
                    });
                    id
                }
            };
            let mut told = opening.said(&said.opening);
            told["ask"] = json!(id);
            return Ok(told);
        }
        "take_back" => {
            let its = |ask: &Ask| said.ask.as_deref() == Some(ask.id.as_str());
            opening.asks.retain(|ask| !its(ask));
        }
        _ => return Err(refuse(StatusCode::BAD_REQUEST, "Home does not know this")),
    }
    let mut told = opening.said(&said.opening);
    if said.action == "status" {
        // Each answer once.
        let answers: Vec<_> = opening
            .asks
            .iter_mut()
            .filter_map(|ask| ask.answer.take())
            .collect();
        let taken = |ask: &Ask| answers.iter().any(|it| it["ask"] == ask.id.as_str());
        opening.asks.retain(|ask| !taken(ask));
        if !answers.is_empty() {
            told["answers"] = json!(answers);
        }
    }
    Ok(told)
}

/// "done", or where Home should lead instead: an app, with short texts for what
/// to show there.
fn choice_of(choice: &Value) -> Option<Value> {
    if choice == "done" {
        return Some(choice.clone());
    }
    let named = choice.as_object()?;
    let plain = |(key, value): (&String, &Value)| {
        let short = |text: &str| !text.is_empty() && text.len() <= 4096;
        let known = ["target", "uri", "listing_uri", "notification_id", "section"];
        known.contains(&key.as_str()) && value.as_str().is_some_and(short)
    };
    let there = ["library", "marketplace", "inbox", "system"];
    let target = named.get("target").and_then(Value::as_str)?;
    (there.contains(&target) && named.iter().all(plain)).then(|| choice.clone())
}

/// A wish that this app may have.
fn wish_of(said: &Said, app: &str) -> Option<Wish> {
    let mut wish = serde_json::Map::new();
    wish.insert("operation".into(), json!(said.operation.as_ref()?));
    for (name, value) in [
        ("url", &said.url),
        ("step", &said.step),
        ("purpose", &said.purpose),
        ("text", &said.text),
    ] {
        if let Some(value) = value {
            wish.insert(name.into(), json!(value));
        }
    }
    for (name, value) in [("request", &said.request), ("to", &said.to)] {
        if let Some(value) = value {
            wish.insert(name.into(), value.clone());
        }
    }
    let wish: Wish = serde_json::from_value(Value::Object(wish)).ok()?;
    let may = match &wish {
        Wish::Link { url } => {
            let web = url::Url::parse(url).is_ok_and(|it| ["http", "https"].contains(&it.scheme()));
            app == crate::file_viewer::FILE_VIEWER_APP && web && url.len() <= 4096
        }
        Wish::Outside {} => app == crate::file_viewer::FILE_VIEWER_APP,
        Wish::Passkey { step, request } => {
            [CREATOR_CAPSULE_ID, CUSTODY_CAPSULE_ID].contains(&app)
                && !step.is_empty()
                && step.len() <= 128
                && request.is_object()
        }
        Wish::Recovery {} => app == CREATOR_CAPSULE_ID,
        Wish::Reveal { to } => {
            app == CREATOR_CAPSULE_ID && to.is_object() && choice_of(to).is_some()
        }
        Wish::Copy { purpose, text } => {
            app == CUSTODY_CAPSULE_ID && purpose.len() <= MOST_WORDS && !text.is_empty()
        }
    };
    may.then_some(wish)
}

/// What Viewer hands on is the version that it shows.
async fn still_the_same(
    state: &GatewayState,
    headers: &HeaderMap,
    id: &str,
) -> Result<(), Refusal> {
    let viewer = {
        let mut held = openings();
        let opening = held.as_mut().and_then(|all| all.get_mut(id));
        opening.is_some_and(|it| it.app == crate::file_viewer::FILE_VIEWER_APP)
    };
    if !viewer {
        return Ok(());
    }
    let status = crate::api::viewer_gateway::opened_file_is_there(state, headers).await;
    match status {
        StatusCode::OK => Ok(()),
        StatusCode::CONFLICT => Err(refuse(status, "the file has changed")),
        status => Err(refuse(status, "the file is not there")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opened(visit: &str) -> Opening {
        Opening {
            visit: visit.to_string(),
            ..Opening::new(CREATOR_CAPSULE_ID, "Creator", json!({}), None)
        }
    }

    #[test]
    fn a_link_nobody_follows_and_a_tab_that_is_closed_end_and_one_in_the_background_does_not() {
        let start = Instant::now();
        let after = |span: Duration| start + span + Duration::from_secs(1);
        let mut link = opened("");
        link.tick(after(PENDING - Duration::from_secs(2)));
        assert_eq!(link.status, Status::Pending);
        link.tick(after(PENDING));
        assert_eq!(link.status, Status::Ended);

        // A phone stops a tab in the background for hours.
        let mut tab = opened("v");
        tab.status = Status::Ready;
        tab.tick(after(Duration::from_secs(8 * 3600)));
        assert_eq!(tab.status, Status::Ready);
        // Loaded again it is back in time; closed it is not.
        let mut silent = opened("v");
        silent.status = Status::Ready;
        silent.tick(after(SILENT));
        assert_eq!(silent.status, Status::Ended);
        tab.left = Some(start);
        tab.tick(start + Duration::from_secs(5));
        assert_eq!(tab.status, Status::Ready);
        tab.tick(after(LEFT));
        assert_eq!(tab.status, Status::Ended);
    }

    #[test]
    fn a_question_of_a_tab_waits_for_a_while_and_ends_with_the_tab() {
        let start = Instant::now();
        let mut tab = opened("v");
        tab.status = Status::Ready;
        let ask = || Ask {
            id: "a".into(),
            wish: Wish::Recovery {},
            at: start,
            answer: None,
        };
        tab.asks.push(ask());
        tab.tick(start + ASKED);
        assert_eq!(tab.asks.len(), 1);
        tab.tick(start + ASKED + Duration::from_secs(1));
        assert!(tab.asks.is_empty());
        tab.asks.push(ask());
        tab.end();
        assert!(tab.asks.is_empty());
    }

    #[test]
    fn many_links_take_no_tab_away() {
        let mut all = HashMap::new();
        let mut used = opened("v");
        (used.status, used.acknowledged) = (Status::Ready, true);
        keep(&mut all, "used".into(), used);
        for number in 0..2 * MOST_OPENINGS {
            keep(&mut all, number.to_string(), opened(""));
        }
        assert_eq!(all.len(), MOST_OPENINGS);
        assert!(all.contains_key("used"));
        assert!(all.contains_key(&(2 * MOST_OPENINGS - 1).to_string()));
        assert!(!all.contains_key("0"));
    }

    #[test]
    fn a_tab_starts_with_its_item_and_with_nothing_else() {
        let query = |pairs: &[(&str, &str)]| {
            let pairs = pairs.iter();
            pairs
                .map(|(key, value)| (key.to_string(), value.to_string()))
                .collect()
        };
        let mint = "ab".repeat(32);
        let paid = query(&[
            ("mint_id", &mint),
            ("uri", "localhost://Users/a/b"),
            ("home_origin", "x"),
        ]);
        for viewer in [PLAYER, READER] {
            assert_eq!(
                start_of(viewer, "", &paid),
                Some(json!({ "mint_id": mint }))
            );
            // Nothing chosen, or something that is no purchase.
            for bad in ["", "AB", &"AB".repeat(32), &"a".repeat(63)] {
                assert_eq!(
                    start_of(viewer, "", &query(&[("mint_id", bad)])),
                    None,
                    "{bad}"
                );
            }
        }
        let file = [
            ("library_uri", "localhost://Users/a/b"),
            ("library_name", "b"),
            ("library_revision", "r1"),
        ];
        let all = start_of(CREATOR_CAPSULE_ID, "", &query(&file)).unwrap();
        assert_eq!(
            all,
            json!({"library_uri": "localhost://Users/a/b", "library_name": "b", "library_revision": "r1"})
        );
        // Without its version it is no choice, and Creator starts empty.
        assert_eq!(
            start_of(CREATOR_CAPSULE_ID, "", &query(&file[..2])),
            Some(json!({}))
        );
        let named = start_of(crate::file_viewer::FILE_VIEWER_APP, "Rent.pdf", &paid);
        assert_eq!(named, Some(json!({ "file": "Rent.pdf" })));
        assert_eq!(start_of(CUSTODY_CAPSULE_ID, "", &paid), Some(json!({})));
        assert_eq!(start_of("library", "", &paid), None);
    }

    #[test]
    fn what_home_has_ended_meanwhile_stays_ended_whatever_the_tab_says() {
        let said = |action: &str, more: Value| {
            let mut said = json!({"opening": "tab-1", "action": action, "visit": "v"});
            let more = more.as_object().unwrap().clone();
            said.as_object_mut().unwrap().extend(more);
            serde_json::from_value::<Said>(said).unwrap()
        };
        for status in [Status::Ended, Status::Failed] {
            for (action, more) in [
                ("start", json!({})),
                ("ready", json!({})),
                ("failed", json!({})),
                ("leave", json!({})),
                ("done", json!({"choice": "done"})),
                ("request", json!({"operation": "home:recovery"})),
                ("status", json!({})),
            ] {
                let mut opening = Opening::new(CREATOR_CAPSULE_ID, "Creator", json!({}), None);
                opening.visit = "v".into();
                opening.status = status;
                let told = said_by_the_tab(&mut opening, said(action, more)).ok();
                assert_eq!(told, Some(ended("tab-1")), "{action}");
                assert_eq!((opening.status, opening.visit.as_str()), (status, "v"));
                assert!(opening.choice.is_none() && opening.asks.is_empty());
            }
        }
        // The same words of a tab that is there count.
        let mut opening = Opening::new(CREATOR_CAPSULE_ID, "Creator", json!({}), None);
        opening.visit = "v".into();
        let told = said_by_the_tab(&mut opening, said("ready", json!({}))).ok();
        assert_eq!(told.unwrap()["status"], "ready");
    }

    #[test]
    fn each_app_may_ask_home_for_its_own_things_only() {
        let said = |more: Value| {
            let mut said = json!({"opening": "tab-1", "action": "request"});
            let more = more.as_object().unwrap().clone();
            said.as_object_mut().unwrap().extend(more);
            serde_json::from_value::<Said>(said).unwrap()
        };
        let wishes = [
            (
                json!({"operation": "home:open-external", "url": "https://example.org/a"}),
                vec![APPS[4]],
            ),
            (json!({"operation": "home:open-outside"}), vec![APPS[4]]),
            (
                json!({"operation": "home:passkey", "step": "pool_install", "request": {}}),
                vec![APPS[0], APPS[1]],
            ),
            (json!({"operation": "home:recovery"}), vec![APPS[0]]),
            (
                json!({"operation": "home:reveal", "to": {"target": "inbox"}}),
                vec![APPS[0]],
            ),
            (
                json!({"operation": "home:copy", "purpose": "Card", "text": "abc"}),
                vec![APPS[1]],
            ),
        ];
        for (wish, may) in &wishes {
            for app in APPS {
                let has = wish_of(&said(wish.clone()), app).is_some();
                assert_eq!(has, may.contains(&app), "{app} {wish}");
            }
        }
        for bad in [
            json!({"operation": "home:open-external", "url": "javascript:alert(1)"}),
            json!({"operation": "home:open-external"}),
            json!({"operation": "home:open-outside", "url": "https://example.org"}),
            json!({"operation": "home:launch"}),
            json!({"operation": "home:reveal", "to": {"target": "browser"}}),
            json!({"operation": "home:reveal", "to": "done"}),
            json!({}),
        ] {
            for app in APPS {
                assert!(wish_of(&said(bad.clone()), app).is_none(), "{app} {bad}");
            }
        }
        for (choice, known) in [
            (json!("done"), true),
            (
                json!({"target": "library", "uri": "localhost://Users/a/b"}),
                true,
            ),
            (json!({"target": "browser"}), false),
            (json!({"target": "library", "query": {}}), false),
            (json!("elsewhere"), false),
        ] {
            assert_eq!(choice_of(&choice).is_some(), known, "{choice}");
        }
    }
}
