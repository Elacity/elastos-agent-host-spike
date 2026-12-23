use super::*;

use std::collections::{HashMap, VecDeque};
use std::io;
#[cfg(unix)]
use std::io::{Read, Write};
#[cfg(unix)]
use std::process::Stdio;
#[cfg(unix)]
use std::sync::atomic::AtomicBool;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex as StdMutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[cfg(unix)]
use anyhow::Context;
#[cfg(unix)]
use rand::RngCore;
use tokio::process::Child;
#[cfg(unix)]
use tokio::process::Command;
#[cfg(unix)]
use tokio::sync::Notify;
use tokio::sync::{broadcast, watch, Mutex};

#[cfg(unix)]
use std::fs::File;
#[cfg(unix)]
use std::os::fd::{AsRawFd, FromRawFd};
#[cfg(unix)]
use tokio::io::unix::AsyncFd;

const HOME_CLI_CAPSULE_ID: &str = "home-cli";
const HOME_TERMINAL_CONTRACT_SCHEMA: &str = "elastos.home-cli.terminal-contract/v1";
const HOME_TERMINAL_START_SCHEMA: &str = "elastos.home-cli.terminal-start/v1";
const HOME_TERMINAL_SESSION_SCHEMA: &str = "elastos.home-cli.terminal-session/v1";
const HOME_TERMINAL_RESIZE_SCHEMA: &str = "elastos.home-cli.terminal-resize/v1";
const HOME_TERMINAL_CLOSE_SCHEMA: &str = "elastos.home-cli.terminal-close/v1";
const HOME_TERMINAL_EVENT_SCHEMA: &str = "elastos.home-cli.terminal-event/v1";
const HOME_TERMINAL_HOST_INTENT_SCHEMA: &str = "elastos.home.terminal-host-intent/v1";
const HOME_TERMINAL_INTENT_SCHEMA: &str = "elastos.home-cli.terminal-intent/v1";
const HOME_TERMINAL_EVENT_KEEPALIVE_SECS: u64 = 15;
const HOME_TERMINAL_POLICY_CHECK_INTERVAL_SECS: u64 = 1;
const HOME_TERMINAL_EVENT_DISCONNECT_GRACE_SECS: u64 = 3;
const HOME_TERMINAL_PENDING_ATTACH_TIMEOUT_SECS: u64 = 20;
#[cfg(unix)]
const HOME_TERMINAL_EXIT_AUTH_GRACE_MS: u64 = 2_000;
const HOME_TERMINAL_REPLAY_RETENTION_SECS: u64 = 30;
#[cfg(unix)]
const HOME_TERMINAL_MAX_ACTIVE_SESSIONS: usize = 8;
#[cfg(unix)]
const HOME_TERMINAL_MAX_SESSIONS_PER_PRINCIPAL: usize = 4;
#[cfg(unix)]
const HOME_TERMINAL_MAX_SESSIONS_PER_AUTH_SESSION: usize = 1;
const HOME_TERMINAL_REPLAY_MAX_EVENTS: usize = 64;
const HOME_TERMINAL_REPLAY_MAX_BYTES: usize = 64 * 1024;
const HOME_TERMINAL_ARCHIVED_REPLAY_MAX_SESSIONS: usize = 8;
const HOME_TERMINAL_ARCHIVED_REPLAY_MAX_BYTES: usize = HOME_TERMINAL_REPLAY_MAX_BYTES * 8;
const HOME_TERMINAL_INBOX_REVIEW_ACTION_PREFIX: &str = "inbox-review-notification:";
pub(super) const HOME_TERMINAL_INPUT_MAX_BYTES: usize = 16 * 1024;
pub(super) const HOME_TERMINAL_INTENT_MAX_BYTES: usize = 8 * 1024;
#[cfg(unix)]
const HOME_TERMINAL_PROGRAM_ENV: &str = "ELASTOS_HOME_CLI_TERMINAL_PROGRAM";
#[cfg(unix)]
const HOME_TERMINAL_ARGS_ENV: &str = "ELASTOS_HOME_CLI_TERMINAL_ARGS_JSON";
const HOME_TERMINAL_DEFAULT_COLS: u16 = 100;
const HOME_TERMINAL_DEFAULT_ROWS: u16 = 32;
const HOME_TERMINAL_MIN_COLS: u16 = 40;
const HOME_TERMINAL_MIN_ROWS: u16 = 12;
const HOME_TERMINAL_MAX_COLS: u16 = 180;
const HOME_TERMINAL_MAX_ROWS: u16 = 80;

static HOME_TERMINAL_SESSIONS: OnceLock<Mutex<HashMap<String, Arc<HomeTerminalSession>>>> =
    OnceLock::new();
static HOME_TERMINAL_ARCHIVED_REPLAYS: OnceLock<StdMutex<HomeTerminalArchivedReplayStore>> =
    OnceLock::new();

// Runtime owns this setting outside the app storage roots. The host CLI owns
// changes to developer_mode; the gateway reads the value for each request.
pub(super) fn home_terminal_policy_allows(data_dir: &FsPath) -> bool {
    let developer_mode = std::fs::read_to_string(data_dir.join("config.toml"))
        .ok()
        .and_then(|contents| contents.parse::<toml::Table>().ok())
        .and_then(|config| config.get("developer_mode").and_then(toml::Value::as_bool))
        .unwrap_or(false);
    developer_mode
        && !crate::auth::guest_registration_enabled(&home_launch_auth_data_dir(data_dir))
            .unwrap_or(true)
}

pub(super) async fn home_cli_terminal_access(
    State(data_dir): State<PathBuf>,
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    if request
        .uri()
        .path()
        .starts_with("/api/apps/home-cli/terminal/")
    {
        if !home_terminal_policy_allows(&data_dir) {
            // Another setting would not help here, so the person reads the real reason.
            return match home_terminal_needs_no_passphrase(&data_dir).await {
                true => home_terminal_policy_refusal(),
                false => (StatusCode::FORBIDDEN, HOME_HAS_A_PASSPHRASE).into_response(),
            };
        }
        // `elastos home` runs as the host user, so a guest's token reaches no
        // terminal route, the contract and preflight included (#405).
        if let Ok(context) = require_home_launch_token_for_any_context(
            &data_dir,
            request.headers(),
            &[HOME_CLI_CAPSULE_ID],
        ) {
            if !acts_for_host(&data_dir, context.proof_binding_id()) {
                return home_terminal_guest_refusal();
            }
        }
    }
    next.run(request).await
}

const HOME_HAS_A_PASSPHRASE: &str = "This Home has a passphrase, so its terminal does not start.";

/// Home's own terminal is `elastos home`, which starts nothing on a Home with a
/// passphrase. A terminal program that the host set is not Home.
async fn home_terminal_needs_no_passphrase(data_dir: &FsPath) -> bool {
    #[cfg(unix)]
    if !home_terminal_command().is_ok_and(|command| command.os_shell) {
        let dir = data_dir.to_path_buf();
        let has = move || crate::home_key_custody::has_passphrase(&dir);
        return !tokio::task::spawn_blocking(has).await.unwrap_or(true);
    }
    let _ = data_dir;
    true
}

fn home_terminal_policy_refusal() -> Response {
    (
        StatusCode::FORBIDDEN,
        "Web terminal requires host developer mode and closed guest registration.",
    )
        .into_response()
}

fn home_terminal_guest_refusal() -> Response {
    (
        StatusCode::FORBIDDEN,
        "Only an admin can use the web terminal.",
    )
        .into_response()
}

/// A running terminal stays open only while the policy allows it, its Home is
/// open and its principal still acts for the host; a demoted admin loses it.
fn home_terminal_session_allowed(data_dir: &FsPath, session: &HomeTerminalSession) -> bool {
    #[cfg(unix)]
    if crate::home_key_custody::apps_locked(data_dir) {
        return false;
    }
    home_terminal_policy_allows(data_dir)
        && acts_for_host(data_dir, session.proof_binding_id.as_deref())
}

#[derive(Debug, Deserialize)]
pub(super) struct HomeTerminalStreamQuery {
    ticket: Option<String>,
}

pub(super) async fn admitted_terminal_ticket(path: &str, query: Option<&str>) -> bool {
    let Some(path) = path.strip_prefix("/api/apps/home-cli/terminal/sessions/") else {
        return false;
    };
    let Some((session_id, operation)) = path.split_once('/') else {
        return false;
    };
    if !matches!(operation, "events" | "input") {
        return false;
    }
    let mut tickets = url::form_urlencoded::parse(query.unwrap_or("").as_bytes())
        .filter(|(key, _)| key == "ticket");
    let Some((_, ticket)) = tickets.next() else {
        return false;
    };
    if tickets.next().is_some() {
        return false;
    }
    if let Some(session) = home_terminal_session(session_id).await {
        return ticket.as_ref()
            == if operation == "events" {
                session.stream_ticket.as_str()
            } else {
                session.input_ticket.as_str()
            };
    }
    operation == "events"
        && archived_home_terminal_replay(session_id, Some(&ticket), None, now_unix_ms()).is_some()
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct HomeTerminalResizeRequest {
    schema: Option<String>,
    cols: Option<u16>,
    rows: Option<u16>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct HomeTerminalHostIntentRequest {
    schema: Option<String>,
    action: Option<String>,
    target: Option<String>,
    action_id: Option<String>,
    source: Option<String>,
    contact_id: Option<String>,
    query: Option<serde_json::Value>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct HomeTerminalStartRequest {
    schema: Option<String>,
    cols: Option<u16>,
    rows: Option<u16>,
}

#[derive(Debug, Clone, Copy)]
struct HomeTerminalSize {
    cols: u16,
    rows: u16,
}

#[derive(Debug, Clone, Serialize)]
struct HomeTerminalContract {
    schema: String,
    renderer_contract: String,
    transport: String,
    transport_scope: String,
    pty: String,
    protocol: String,
    start: HomeTerminalEndpoint,
    events: HomeTerminalEndpoint,
    input: HomeTerminalEndpoint,
    resize: HomeTerminalEndpoint,
    intent: HomeTerminalEndpoint,
    close: HomeTerminalEndpoint,
    authority: String,
    process: String,
}

#[derive(Debug, Clone, Serialize)]
struct HomeTerminalEndpoint {
    method: &'static str,
    route: &'static str,
    auth: &'static str,
}

#[cfg(unix)]
#[derive(Clone)]
struct HomeTerminalCommand {
    program: String,
    args: Vec<String>,
    label: String,
    os_shell: bool,
}

struct HomeTerminalSession {
    #[cfg(unix)]
    _runtime_executable: Option<crate::setup::verified_executable::VerifiedExecutable>,
    session_id: String,
    stream_ticket: String,
    input_ticket: String,
    principal_id: String,
    auth_session_id: String,
    proof_binding_id: Option<String>,
    grant_id: String,
    child_pid: Option<u32>,
    created_at_ms: u64,
    input: Mutex<Option<HomeTerminalInput>>,
    input_closed: watch::Sender<bool>,
    child: Mutex<Child>,
    events: broadcast::Sender<HomeTerminalBroadcastEvent>,
    replay: StdMutex<HomeTerminalReplayLog>,
    event_stream_generation: AtomicU64,
    input_stream_generation: AtomicU64,
    #[cfg(unix)]
    pty_reader_drained: AtomicBool,
    #[cfg(unix)]
    pty_reader_drained_notify: Notify,
}

enum HomeTerminalInput {
    #[cfg(unix)]
    Pty(AsyncFd<File>),
    #[cfg(windows)]
    Unsupported,
}

#[cfg(unix)]
#[derive(Debug, Clone, Copy)]
struct HomeTerminalSessionLimits {
    total: usize,
    per_principal: usize,
    per_auth_session: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct HomeTerminalSessionLifecycle {
    session_id: String,
    principal_id: String,
    auth_session_id: String,
    grant_id: String,
    created_at_ms: u64,
    event_stream_generation: u64,
}

#[cfg(unix)]
#[derive(Debug, Clone, PartialEq, Eq)]
struct HomeTerminalStartPlan {
    stale_session_ids: Vec<String>,
    replaced_session_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct HomeTerminalCapacityError {
    message: String,
}

struct HomeTerminalCleanupTarget {
    session: Arc<HomeTerminalSession>,
    message: &'static str,
}

enum HomeTerminalStartError {
    PolicyRefused,
    GuestRefused,
    /// It would be `elastos home`, which starts nothing on this Home.
    #[cfg(unix)]
    HomeHasPassphrase,
    Capacity(HomeTerminalCapacityError),
    #[cfg(unix)]
    ExecutableRefused(anyhow::Error),
    Runtime(anyhow::Error),
}

impl From<anyhow::Error> for HomeTerminalStartError {
    fn from(err: anyhow::Error) -> Self {
        Self::Runtime(err)
    }
}

#[derive(Debug, Clone, Serialize)]
struct HomeTerminalEvent {
    schema: &'static str,
    session_id: String,
    stream: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    data: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    exit_code: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    message: Option<String>,
}

#[derive(Debug, Clone)]
struct HomeTerminalBroadcastEvent {
    id: u64,
    payload: HomeTerminalEvent,
}

#[derive(Debug, Clone)]
struct HomeTerminalReplayEntry {
    id: u64,
    payload: HomeTerminalEvent,
    bytes: usize,
}

#[derive(Default)]
struct HomeTerminalReplayLog {
    next_event_id: u64,
    events: VecDeque<HomeTerminalReplayEntry>,
    total_bytes: usize,
}

struct HomeTerminalArchivedReplay {
    stream_ticket: String,
    expires_at_ms: u64,
    replay: VecDeque<HomeTerminalReplayEntry>,
    total_bytes: usize,
}

#[derive(Default)]
struct HomeTerminalArchivedReplayStore {
    replays: HashMap<String, HomeTerminalArchivedReplay>,
    insertion_order: VecDeque<String>,
    total_bytes: usize,
}

impl HomeTerminalArchivedReplayStore {
    fn insert(&mut self, session_id: String, replay: HomeTerminalArchivedReplay, now_ms: u64) {
        self.retain_unexpired(now_ms);
        self.remove(&session_id);
        self.total_bytes = self.total_bytes.saturating_add(replay.total_bytes);
        self.insertion_order.push_back(session_id.clone());
        self.replays.insert(session_id, replay);
        while self.replays.len() > HOME_TERMINAL_ARCHIVED_REPLAY_MAX_SESSIONS
            || self.total_bytes > HOME_TERMINAL_ARCHIVED_REPLAY_MAX_BYTES
        {
            let Some(oldest_session_id) = self.insertion_order.pop_front() else {
                break;
            };
            if let Some(removed) = self.replays.remove(&oldest_session_id) {
                self.total_bytes = self.total_bytes.saturating_sub(removed.total_bytes);
            }
        }
    }

    fn retain_unexpired(&mut self, now_ms: u64) {
        self.insertion_order.retain(|session_id| {
            let keep = self
                .replays
                .get(session_id)
                .is_some_and(|replay| replay.expires_at_ms >= now_ms);
            if !keep {
                if let Some(removed) = self.replays.remove(session_id) {
                    self.total_bytes = self.total_bytes.saturating_sub(removed.total_bytes);
                }
            }
            keep
        });
    }

    fn remove(&mut self, session_id: &str) -> Option<HomeTerminalArchivedReplay> {
        self.insertion_order.retain(|entry| entry != session_id);
        let removed = self.replays.remove(session_id)?;
        self.total_bytes = self.total_bytes.saturating_sub(removed.total_bytes);
        Some(removed)
    }
}

#[derive(Debug, Clone, Serialize, PartialEq)]
struct HomeTerminalAuthorizedIntent {
    schema: &'static str,
    action: String,
    target: String,
    action_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    source: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    contact_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    query: Option<serde_json::Value>,
}

pub(super) async fn home_cli_terminal_contract() -> Response {
    Json(HomeTerminalContract {
        schema: HOME_TERMINAL_CONTRACT_SCHEMA.to_string(),
        renderer_contract: "capsule-local xterm.js terminal over a Runtime-owned byte-stream contract".to_string(),
        transport: "runtime_pty_stream".to_string(),
        transport_scope: "local_runtime_adapter".to_string(),
        pty: "Runtime-owned PTY; xterm sends input bytes and renders PTY output without direct host process authority".to_string(),
        protocol: "SSE PTY output + WebSocket input + HTTP resize".to_string(),
        start: HomeTerminalEndpoint {
            method: "POST",
            route: "/api/apps/home-cli/terminal/sessions",
            auth: "home-cli launch token header",
        },
        events: HomeTerminalEndpoint {
            method: "GET",
            route: "/api/apps/home-cli/terminal/sessions/:session_id/events?ticket=...",
            auth: "session stream ticket",
        },
        input: HomeTerminalEndpoint {
            method: "GET",
            route: "/api/apps/home-cli/terminal/sessions/:session_id/input?ticket=...",
            auth: "session input ticket",
        },
        resize: HomeTerminalEndpoint {
            method: "POST",
            route: "/api/apps/home-cli/terminal/sessions/:session_id/resize",
            auth: "same home-cli launch token context that created the session",
        },
        intent: HomeTerminalEndpoint {
            method: "POST",
            route: "/api/apps/home-cli/terminal/sessions/:session_id/intent",
            auth: "same home-cli launch token context that created the session",
        },
        close: HomeTerminalEndpoint {
            method: "POST",
            route: "/api/apps/home-cli/terminal/sessions/:session_id/close",
            auth: "same home-cli launch token context that created the session",
        },
        authority: "Runtime owns the process, stream ticket, input gate, and lifecycle; the capsule only renders bytes and sends typed input.".to_string(),
        process: "elastos home".to_string(),
    })
    .into_response()
}

pub(super) async fn home_cli_terminal_start(
    State(state): State<GatewayState>,
    Extension(gateway_api_url): Extension<TrustedGatewayApiUrl>,
    headers: HeaderMap,
    start: Option<Json<HomeTerminalStartRequest>>,
) -> Response {
    // Body extraction can wait while the host operator changes the policy.
    if !home_terminal_policy_allows(&state.data_dir) {
        return home_terminal_policy_refusal();
    }
    let context = match require_home_launch_token_for_any_context(
        &state.data_dir,
        &headers,
        &[HOME_CLI_CAPSULE_ID],
    ) {
        Ok(context) => context,
        Err(err) => return home_error_response(err),
    };
    if !acts_for_host(&state.data_dir, context.proof_binding_id()) {
        return home_terminal_guest_refusal();
    }
    let size = match terminal_start_size(start.map(|Json(start)| start)) {
        Ok(size) => size,
        Err(response) => return response,
    };
    match start_home_terminal_session(
        context,
        size,
        Some(gateway_api_url.0.to_string()),
        &state.data_dir,
    )
    .await
    {
        Ok(session) => {
            spawn_home_terminal_policy_watchdog(session.session_id.clone(), state.data_dir);
            Json(serde_json::json!({
            "schema": HOME_TERMINAL_SESSION_SCHEMA,
            "session_id": session.session_id,
            "transport": "runtime_pty_stream",
            "transport_scope": "local_runtime_adapter",
            "pty": true,
            "renderer_contract": "capsule-local xterm.js terminal over a Runtime-owned byte-stream contract",
            "dimensions": {
                "cols": size.cols,
                "rows": size.rows
            },
            "stream": {
                "schema": "elastos.runtime.stream/v1",
                "events_url": format!("/api/apps/home-cli/terminal/sessions/{}/events?ticket={}", session.session_id, session.stream_ticket),
                "input_socket_url": format!("/api/apps/home-cli/terminal/sessions/{}/input?ticket={}", session.session_id, session.input_ticket),
                "resize_url": format!("/api/apps/home-cli/terminal/sessions/{}/resize", session.session_id),
                "intent_url": format!("/api/apps/home-cli/terminal/sessions/{}/intent", session.session_id),
                "close_url": format!("/api/apps/home-cli/terminal/sessions/{}/close", session.session_id),
                "resize_schema": HOME_TERMINAL_RESIZE_SCHEMA,
                "intent_schema": HOME_TERMINAL_INTENT_SCHEMA,
                "event_schema": HOME_TERMINAL_EVENT_SCHEMA
            },
            "process": {
                "label": "elastos home",
                "argv": ["elastos", "home"],
                "mode": "tui"
            },
            "authority": {
                "app": HOME_CLI_CAPSULE_ID,
                "principal_id": session.principal_id
            }
        }))
            .into_response()
        }
        Err(HomeTerminalStartError::PolicyRefused) => home_terminal_policy_refusal(),
        Err(HomeTerminalStartError::GuestRefused) => home_terminal_guest_refusal(),
        #[cfg(unix)]
        Err(HomeTerminalStartError::HomeHasPassphrase) => {
            (StatusCode::CONFLICT, HOME_HAS_A_PASSPHRASE).into_response()
        }
        Err(HomeTerminalStartError::Capacity(err)) => home_terminal_capacity_response(err),
        #[cfg(unix)]
        Err(HomeTerminalStartError::ExecutableRefused(error)) => {
            tracing::warn!(%error, "Home terminal executable refused");
            (
                StatusCode::FORBIDDEN,
                format!("Terminal start refused: {error}"),
            )
                .into_response()
        }
        Err(HomeTerminalStartError::Runtime(err)) => home_error_response(err),
    }
}

pub(super) async fn home_cli_terminal_events(
    Path(session_id): Path<String>,
    headers: HeaderMap,
    Query(query): Query<HomeTerminalStreamQuery>,
) -> Response {
    cleanup_stale_home_terminal_sessions(now_unix_ms()).await;
    cleanup_expired_home_terminal_archived_replays(now_unix_ms());
    let last_event_id = home_terminal_last_event_id(&headers);
    let session = match home_terminal_session(&session_id).await {
        Some(session) => session,
        None => {
            return archived_home_terminal_events_response(
                &session_id,
                query.ticket.as_deref(),
                last_event_id,
                now_unix_ms(),
            )
            .unwrap_or_else(|| {
                (StatusCode::NOT_FOUND, "terminal session not found").into_response()
            });
        }
    };
    if query.ticket.as_deref() != Some(session.stream_ticket.as_str()) {
        return (StatusCode::FORBIDDEN, "invalid terminal stream ticket").into_response();
    }
    let receiver = session.events.subscribe();
    let replay = home_terminal_replay_after(&session, last_event_id);
    let generation = session
        .event_stream_generation
        .fetch_add(1, Ordering::AcqRel)
        + 1;
    let state = HomeTerminalEventStreamState {
        receiver,
        replay,
        last_delivered_event_id: last_event_id.unwrap_or(0),
        _guard: HomeTerminalEventStreamGuard {
            session_id: session_id.clone(),
            generation,
        },
    };
    let stream = futures_lite::stream::unfold(state, |mut state| async move {
        if let Some(event) = next_home_terminal_stream_event(
            &mut state.replay,
            &mut state.last_delivered_event_id,
            &mut state.receiver,
        )
        .await
        {
            return Some((
                Ok::<SseEvent, Infallible>(home_terminal_sse_event(event)),
                state,
            ));
        }
        None
    });

    home_terminal_sse_response(
        Sse::new(stream)
            .keep_alive(
                KeepAlive::new()
                    .interval(Duration::from_secs(HOME_TERMINAL_EVENT_KEEPALIVE_SECS))
                    .text("keepalive"),
            )
            .into_response(),
    )
}

pub(super) async fn home_cli_terminal_input_socket(
    State(state): State<GatewayState>,
    Path(session_id): Path<String>,
    Query(query): Query<HomeTerminalStreamQuery>,
    socket: WebSocketUpgrade,
) -> Response {
    cleanup_stale_home_terminal_sessions(now_unix_ms()).await;
    let session = match home_terminal_session(&session_id).await {
        Some(session) => session,
        None => return (StatusCode::NOT_FOUND, "terminal session not found").into_response(),
    };
    if !home_terminal_input_ticket_matches(query.ticket.as_deref(), &session.input_ticket) {
        return (StatusCode::FORBIDDEN, "invalid terminal input ticket").into_response();
    }
    let generation = session
        .input_stream_generation
        .fetch_add(1, Ordering::AcqRel)
        + 1;
    socket.on_upgrade(move |socket| async move {
        let dir = state.data_dir;
        tokio::select! {
            () = home_terminal_input_socket(socket, session, generation, dir.clone()) => {}
            () = super::gateway_frontdoor::home_locked(&dir) => {}
        }
    })
}

pub(super) fn home_terminal_input_ticket_matches(presented: Option<&str>, expected: &str) -> bool {
    presented == Some(expected)
}

async fn home_terminal_input_socket(
    mut socket: WebSocket,
    session: Arc<HomeTerminalSession>,
    generation: u64,
    data_dir: PathBuf,
) {
    while let Some(Ok(message)) = socket.recv().await {
        if !home_terminal_session_allowed(&data_dir, &session) {
            close_home_terminal_session(&session.session_id, "terminal access disabled").await;
            break;
        }
        if session.input_stream_generation.load(Ordering::Acquire) != generation {
            break;
        }
        let data = match message {
            WebSocketMessage::Text(data) => data.into_bytes(),
            WebSocketMessage::Binary(data) => data,
            WebSocketMessage::Close(_) => break,
            WebSocketMessage::Ping(_) | WebSocketMessage::Pong(_) => continue,
        };
        if data.is_empty() {
            continue;
        }
        if data.len() > HOME_TERMINAL_INPUT_MAX_BYTES {
            break;
        }
        let mut input = session.input.lock().await;
        if !home_terminal_session_allowed(&data_dir, &session) {
            drop(input);
            close_home_terminal_session(&session.session_id, "terminal access disabled").await;
            break;
        }
        let Some(input) = input.as_mut() else {
            break;
        };
        if input.write_all(&data, &session.input_closed).await.is_err() {
            break;
        }
    }
}

pub(super) async fn home_cli_terminal_resize(
    State(state): State<GatewayState>,
    Path(session_id): Path<String>,
    headers: HeaderMap,
    Json(resize): Json<HomeTerminalResizeRequest>,
) -> Response {
    if !home_terminal_policy_allows(&state.data_dir) {
        return home_terminal_policy_refusal();
    }
    if let Some(schema) = resize.schema.as_deref() {
        if schema != HOME_TERMINAL_RESIZE_SCHEMA {
            return (
                StatusCode::BAD_REQUEST,
                "unsupported terminal resize schema",
            )
                .into_response();
        }
    }
    cleanup_stale_home_terminal_sessions(now_unix_ms()).await;
    let context = match require_home_launch_token_for_any_context(
        &state.data_dir,
        &headers,
        &[HOME_CLI_CAPSULE_ID],
    ) {
        Ok(context) => context,
        Err(err) => return home_error_response(err),
    };
    let session = match authorized_terminal_session(&session_id, &context).await {
        Ok(session) => session,
        Err(response) => return response,
    };
    let size = terminal_size_from_parts(resize.cols, resize.rows);
    let mut input_handle = session.input.lock().await;
    let Some(input_handle) = input_handle.as_mut() else {
        return (StatusCode::GONE, "terminal input is closed").into_response();
    };
    if let Err(err) = input_handle.resize(size) {
        return home_error_response(anyhow::anyhow!("terminal resize failed: {err}"));
    }
    Json(serde_json::json!({
        "schema": HOME_TERMINAL_RESIZE_SCHEMA,
        "session_id": session_id,
        "dimensions": {
            "cols": size.cols,
            "rows": size.rows
        }
    }))
    .into_response()
}

pub(super) async fn home_cli_terminal_intent(
    State(state): State<GatewayState>,
    Path(session_id): Path<String>,
    headers: HeaderMap,
    Json(intent): Json<HomeTerminalHostIntentRequest>,
) -> Response {
    if !home_terminal_policy_allows(&state.data_dir) {
        return home_terminal_policy_refusal();
    }
    cleanup_stale_home_terminal_sessions(now_unix_ms()).await;
    let context = match require_home_launch_token_for_any_context(
        &state.data_dir,
        &headers,
        &[HOME_CLI_CAPSULE_ID],
    ) {
        Ok(context) => context,
        Err(err) => return home_error_response(err),
    };
    let session = match authorized_terminal_session(&session_id, &context).await {
        Ok(session) => session,
        Err(response) => return response,
    };
    let intent = match authorize_home_terminal_host_intent(intent) {
        Ok(intent) => intent,
        Err(message) => return (StatusCode::BAD_REQUEST, message).into_response(),
    };
    Json(serde_json::json!({
        "schema": HOME_TERMINAL_INTENT_SCHEMA,
        "session_id": session.session_id,
        "intent": intent,
    }))
    .into_response()
}

pub(super) async fn home_cli_terminal_close(
    State(state): State<GatewayState>,
    Path(session_id): Path<String>,
    headers: HeaderMap,
) -> Response {
    cleanup_stale_home_terminal_sessions(now_unix_ms()).await;
    let context = match require_home_launch_token_for_any_context(
        &state.data_dir,
        &headers,
        &[HOME_CLI_CAPSULE_ID],
    ) {
        Ok(context) => context,
        Err(err) => return home_error_response(err),
    };
    let session = match authorized_terminal_session(&session_id, &context).await {
        Ok(session) => session,
        Err(response) => return response,
    };
    close_home_terminal_session(&session.session_id, "closed by Home CLI").await;
    Json(serde_json::json!({
        "schema": HOME_TERMINAL_CLOSE_SCHEMA,
        "session_id": session_id,
        "status": "closed"
    }))
    .into_response()
}

#[cfg(not(unix))]
async fn start_home_terminal_session(
    _context: HomeLaunchTokenContext,
    _size: HomeTerminalSize,
    _gateway_api_url: Option<String>,
    _data_dir: &FsPath,
) -> Result<Arc<HomeTerminalSession>, HomeTerminalStartError> {
    Err(HomeTerminalStartError::Runtime(anyhow::anyhow!(
        "Runtime PTY terminal is not supported on this platform"
    )))
}

#[cfg(unix)]
async fn start_home_terminal_session(
    context: HomeLaunchTokenContext,
    size: HomeTerminalSize,
    gateway_api_url: Option<String>,
    data_dir: &FsPath,
) -> Result<Arc<HomeTerminalSession>, HomeTerminalStartError> {
    let cleanup = prepare_home_terminal_start(&context, now_unix_ms())
        .await
        .map_err(HomeTerminalStartError::Capacity)?;
    close_home_terminal_cleanup_targets(cleanup).await;

    let command_spec = home_terminal_command()?;
    if !home_terminal_needs_no_passphrase(data_dir).await {
        return Err(HomeTerminalStartError::HomeHasPassphrase);
    }
    let pty = open_home_terminal_pty(size)?;
    let runtime = if command_spec.os_shell {
        None
    } else {
        Some(
            crate::binaries::checked_running_runtime(data_dir)
                .and_then(|runtime| runtime.prepare())
                .map_err(HomeTerminalStartError::ExecutableRefused)?,
        )
    };
    let program = runtime
        .as_ref()
        .map(|runtime| runtime.exec_path())
        .unwrap_or_else(|| FsPath::new(&command_spec.program));
    let mut command = Command::new(program);
    command
        .args(&command_spec.args)
        .stdin(Stdio::from(pty.slave_stdin))
        .stdout(Stdio::from(pty.slave_stdout))
        .stderr(Stdio::from(pty.slave_stderr))
        .kill_on_drop(true)
        .env("ELASTOS_HOME_TERMINAL", "1")
        .env("ELASTOS_HOME_TUI", "1")
        .env(crate::runtime_control::GATEWAY_OWNED_HOME_TERMINAL_ENV, "1")
        .env("ELASTOS_TERM_COLS", size.cols.to_string())
        .env("ELASTOS_TERM_ROWS", size.rows.to_string())
        .env("ELASTOS_QUIET_RUNTIME_NOTICES", "1")
        .env("TERM", "xterm-256color")
        .env("COLORTERM", "truecolor");
    for (key, value) in home_terminal_authority_env(&context) {
        command.env(key, value);
    }
    if let Some(gateway_api_url) = gateway_api_url {
        command.env(HOME_CLI_GATEWAY_API_URL_ENV, gateway_api_url);
    }
    unsafe {
        command.pre_exec(|| {
            if libc::setsid() == -1 {
                return Err(io::Error::last_os_error());
            }
            if libc::ioctl(libc::STDIN_FILENO, libc::TIOCSCTTY as _, 0) == -1 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }

    if let Some(runtime) = &runtime {
        runtime.attach_tokio(&mut command, false)?;
    } else {
        attach_home_terminal_shell(program, &mut command)
            .map_err(HomeTerminalStartError::ExecutableRefused)?;
    }

    // Session planning and cleanup can yield. Check again at the process gate,
    // with no asynchronous operation between this check and spawn.
    if !home_terminal_policy_allows(data_dir) {
        return Err(HomeTerminalStartError::PolicyRefused);
    }
    if !acts_for_host(data_dir, context.proof_binding_id()) {
        return Err(HomeTerminalStartError::GuestRefused);
    }
    let child = command.spawn().map_err(|error| {
        if command_spec.os_shell && error.raw_os_error() == Some(libc::ESTALE) {
            HomeTerminalStartError::ExecutableRefused(anyhow::anyhow!(
                "checked terminal shell changed before execution"
            ))
        } else {
            HomeTerminalStartError::Runtime(anyhow::Error::new(error).context(format!(
                "failed to start terminal process {}",
                command_spec.label
            )))
        }
    })?;
    let child_pid = child.id();
    let (events, _receiver) = broadcast::channel(256);
    let session = Arc::new(HomeTerminalSession {
        _runtime_executable: runtime,
        session_id: format!("term-{}", random_hex_token()),
        stream_ticket: format!("ticket-{}", random_hex_token()),
        input_ticket: format!("input-{}", random_hex_token()),
        principal_id: context.principal_id().to_string(),
        auth_session_id: context.session_id().to_string(),
        proof_binding_id: context.proof_binding_id().map(ToString::to_string),
        grant_id: context.grant_id().to_string(),
        child_pid,
        created_at_ms: now_unix_ms(),
        input: Mutex::new(Some(pty.input)),
        input_closed: watch::channel(false).0,
        child: Mutex::new(child),
        events,
        replay: StdMutex::new(HomeTerminalReplayLog::default()),
        event_stream_generation: AtomicU64::new(0),
        input_stream_generation: AtomicU64::new(0),
        pty_reader_drained: AtomicBool::new(false),
        pty_reader_drained_notify: Notify::new(),
    });
    insert_home_terminal_session(session.clone()).await;
    spawn_home_terminal_pty_reader(session.clone(), pty.reader);
    spawn_home_terminal_waiter(session.clone());
    spawn_home_terminal_attach_watchdog(session.clone());
    emit_home_terminal_event(
        &session,
        HomeTerminalEvent {
            schema: HOME_TERMINAL_EVENT_SCHEMA,
            session_id: session.session_id.clone(),
            stream: "lifecycle",
            data: None,
            exit_code: None,
            message: Some("started".to_string()),
        },
    );
    Ok(session)
}

#[cfg(unix)]
struct HomeTerminalPty {
    input: HomeTerminalInput,
    reader: AsyncFd<File>,
    slave_stdin: File,
    slave_stdout: File,
    slave_stderr: File,
}

#[cfg(unix)]
fn open_home_terminal_pty(size: HomeTerminalSize) -> anyhow::Result<HomeTerminalPty> {
    let mut master_fd: libc::c_int = -1;
    let mut slave_fd: libc::c_int = -1;
    let mut winsize = libc::winsize {
        ws_row: size.rows,
        ws_col: size.cols,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    let winsize_ptr = &raw mut winsize;
    let rc = unsafe {
        libc::openpty(
            &mut master_fd,
            &mut slave_fd,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            winsize_ptr,
        )
    };
    if rc != 0 {
        return Err(io::Error::last_os_error()).context("open Runtime Home terminal PTY");
    }

    let master = unsafe { File::from_raw_fd(master_fd) };
    let slave = unsafe { File::from_raw_fd(slave_fd) };
    // Runtime owns both original descriptors. Unrelated child processes must
    // not retain a slave and prevent terminal cleanup from releasing a write.
    for fd in [master_fd, slave_fd] {
        let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
        if flags == -1 || unsafe { libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC) } == -1
        {
            return Err(io::Error::last_os_error()).context("set PTY close-on-exec");
        }
        let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
        if flags == -1 {
            return Err(io::Error::last_os_error()).context("verify PTY close-on-exec");
        }
        if flags & libc::FD_CLOEXEC == 0 {
            return Err(io::Error::other("PTY close-on-exec flag was not retained").into());
        }
    }
    let flags = unsafe { libc::fcntl(master_fd, libc::F_GETFL) };
    if flags == -1
        || unsafe { libc::fcntl(master_fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } == -1
    {
        return Err(io::Error::last_os_error()).context("set PTY master nonblocking");
    }
    Ok(HomeTerminalPty {
        input: HomeTerminalInput::Pty(AsyncFd::new(
            master.try_clone().context("clone PTY master for input")?,
        )?),
        reader: AsyncFd::new(master)?,
        slave_stdin: slave.try_clone().context("clone PTY slave for stdin")?,
        slave_stdout: slave.try_clone().context("clone PTY slave for stdout")?,
        slave_stderr: slave,
    })
}

impl HomeTerminalInput {
    async fn write_all(&mut self, data: &[u8], closed: &watch::Sender<bool>) -> io::Result<()> {
        match self {
            #[cfg(windows)]
            HomeTerminalInput::Unsupported => {
                let _ = (data, closed);
                Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    "Home terminal input is unsupported on Windows",
                ))
            }
            #[cfg(unix)]
            HomeTerminalInput::Pty(file) => {
                let mut data = data;
                let mut closed = closed.subscribe();
                while !data.is_empty() {
                    let mut ready = tokio::select! {
                        biased;
                        _ = closed.wait_for(|closed| *closed) => {
                            return Err(io::Error::new(io::ErrorKind::BrokenPipe, "terminal input closed"));
                        }
                        ready = file.writable() => ready?,
                    };
                    match ready.try_io(|file| file.get_ref().write(data)) {
                        Ok(Ok(0)) => return Err(io::ErrorKind::WriteZero.into()),
                        Ok(Ok(written)) => data = &data[written..],
                        Ok(Err(err)) if err.kind() == io::ErrorKind::Interrupted => continue,
                        Ok(Err(err)) => return Err(err),
                        Err(_) => continue,
                    }
                }
                Ok(())
            }
        }
    }

    fn resize(&mut self, size: HomeTerminalSize) -> io::Result<()> {
        match self {
            #[cfg(windows)]
            HomeTerminalInput::Unsupported => {
                let _ = size;
                Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    "Home terminal resize is unsupported on Windows",
                ))
            }
            #[cfg(unix)]
            HomeTerminalInput::Pty(file) => {
                let winsize = libc::winsize {
                    ws_row: size.rows,
                    ws_col: size.cols,
                    ws_xpixel: 0,
                    ws_ypixel: 0,
                };
                let rc = unsafe { libc::ioctl(file.as_raw_fd(), libc::TIOCSWINSZ, &winsize) };
                if rc == 0 {
                    Ok(())
                } else {
                    Err(io::Error::last_os_error())
                }
            }
        }
    }
}

#[allow(clippy::result_large_err)]
fn terminal_start_size(
    start: Option<HomeTerminalStartRequest>,
) -> Result<HomeTerminalSize, Response> {
    let Some(start) = start else {
        return Ok(HomeTerminalSize {
            cols: HOME_TERMINAL_DEFAULT_COLS,
            rows: HOME_TERMINAL_DEFAULT_ROWS,
        });
    };
    if let Some(schema) = start.schema.as_deref() {
        if schema != HOME_TERMINAL_START_SCHEMA {
            return Err(
                (StatusCode::BAD_REQUEST, "unsupported terminal start schema").into_response(),
            );
        }
    }
    Ok(terminal_size_from_parts(start.cols, start.rows))
}

fn terminal_size_from_parts(cols: Option<u16>, rows: Option<u16>) -> HomeTerminalSize {
    HomeTerminalSize {
        cols: cols
            .unwrap_or(HOME_TERMINAL_DEFAULT_COLS)
            .clamp(HOME_TERMINAL_MIN_COLS, HOME_TERMINAL_MAX_COLS),
        rows: rows
            .unwrap_or(HOME_TERMINAL_DEFAULT_ROWS)
            .clamp(HOME_TERMINAL_MIN_ROWS, HOME_TERMINAL_MAX_ROWS),
    }
}

#[cfg(unix)]
fn home_terminal_command() -> anyhow::Result<HomeTerminalCommand> {
    if let Ok(program) = std::env::var(HOME_TERMINAL_PROGRAM_ENV) {
        let program = program.trim().to_string();
        if program.is_empty() {
            anyhow::bail!("{HOME_TERMINAL_PROGRAM_ENV} is empty");
        }
        let args = match std::env::var(HOME_TERMINAL_ARGS_ENV) {
            Ok(raw) if !raw.trim().is_empty() => serde_json::from_str::<Vec<String>>(&raw)
                .with_context(|| format!("parse {HOME_TERMINAL_ARGS_ENV}"))?,
            _ => Vec::new(),
        };
        return Ok(HomeTerminalCommand {
            os_shell: true,
            label: "OS-owned terminal shell".to_string(),
            program,
            args,
        });
    }
    let program = std::env::current_exe()
        .context("resolve current elastos binary for Home terminal")?
        .to_string_lossy()
        .to_string();
    Ok(HomeTerminalCommand {
        program,
        args: vec!["home".to_string()],
        label: "elastos home".to_string(),
        os_shell: false,
    })
}

// The CTO admits OS-owned shells independently of packaged release signatures.
#[cfg(unix)]
fn checked_home_terminal_shell(program: &FsPath) -> anyhow::Result<(PathBuf, File, libc::stat)> {
    let shells = std::fs::read_to_string("/etc/shells")?;
    checked_home_terminal_shell_from_list(program, &shells)
}

#[cfg(unix)]
fn shell_owner_protected(uid: u32, mode: u32, symlink: bool) -> bool {
    uid == 0 && (symlink || mode & 0o022 == 0)
}

#[cfg(unix)]
fn shell_metadata_allowed(
    uid: u32,
    mode: u32,
    is_file: bool,
    is_dir: bool,
    directory: bool,
) -> bool {
    shell_owner_protected(uid, mode, false) && if directory { is_dir } else { is_file }
}

#[cfg(target_os = "linux")]
fn shell_mode_u32(mode: libc::mode_t) -> u32 {
    mode
}

#[cfg(all(unix, not(target_os = "linux")))]
fn shell_mode_u32(mode: libc::mode_t) -> u32 {
    u32::from(mode)
}

#[cfg(unix)]
fn opened_shell_stat_allowed(stat: &libc::stat) -> bool {
    let file_type = stat.st_mode & libc::S_IFMT;
    shell_metadata_allowed(
        stat.st_uid,
        shell_mode_u32(stat.st_mode),
        file_type == libc::S_IFREG,
        file_type == libc::S_IFDIR,
        false,
    )
}

#[cfg(unix)]
fn home_terminal_shell_stat(file: &File) -> io::Result<libc::stat> {
    let mut checked: libc::stat = unsafe { std::mem::zeroed() };
    if unsafe { libc::fstat(file.as_raw_fd(), &mut checked) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(checked)
}

// A symlink target is joined to the link's parent. `..` and `.` in that path are
// removed before the walk, and every component that remains is checked below.
// A root-owned alias cannot grant trust to a path through /tmp.
#[cfg(unix)]
fn normalized_shell_path(path: &FsPath) -> anyhow::Result<PathBuf> {
    use std::path::Component;
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::RootDir => normalized.push(component.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                anyhow::ensure!(
                    normalized.pop(),
                    "terminal shell path must use normal components"
                );
            }
            Component::Normal(name) => normalized.push(name),
            Component::Prefix(_) => {
                anyhow::bail!("terminal shell path must use normal components");
            }
        }
    }
    anyhow::ensure!(
        normalized.is_absolute(),
        "terminal shell path must use normal components"
    );
    Ok(normalized)
}

#[cfg(unix)]
fn resolve_home_terminal_shell(
    path: &FsPath,
    directory: bool,
    depth: usize,
) -> anyhow::Result<PathBuf> {
    use std::os::unix::fs::MetadataExt;
    anyhow::ensure!(
        depth < 64,
        "terminal shell symlink resolution limit exceeded"
    );
    let path = normalized_shell_path(path)?;
    let resolved = match path.parent() {
        Some(parent) => resolve_home_terminal_shell(parent, true, depth + 1)?.join(
            path.file_name()
                .context("terminal shell path must use normal components")?,
        ),
        None => path.to_path_buf(),
    };
    let metadata = std::fs::symlink_metadata(&resolved)?;
    if metadata.file_type().is_symlink() {
        anyhow::ensure!(
            shell_owner_protected(metadata.uid(), metadata.mode(), true),
            "terminal shell link must be root-owned"
        );
        let target = std::fs::read_link(&resolved)?;
        return resolve_home_terminal_shell(
            &resolved.parent().context("shell link parent")?.join(target),
            directory,
            depth + 1,
        );
    }
    anyhow::ensure!(shell_metadata_allowed(metadata.uid(), metadata.mode(), metadata.is_file(),
        metadata.is_dir(), directory), "terminal shell and parents must be root-owned and protected with regular file and directory types");
    Ok(resolved)
}

#[cfg(unix)]
fn checked_home_terminal_shell_from_list(
    program: &FsPath,
    shells: &str,
) -> anyhow::Result<(PathBuf, File, libc::stat)> {
    use std::os::unix::fs::OpenOptionsExt;
    anyhow::ensure!(
        program.is_absolute(),
        "terminal shell path must be absolute"
    );
    let real = resolve_home_terminal_shell(program, false, 0)?;
    anyhow::ensure!(
        shells.lines().any(|line| {
            let entry = line.trim();
            entry == program.as_os_str() || entry == real.as_os_str()
        }),
        "selected or resolved terminal shell must be listed in /etc/shells"
    );
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(&real)?;
    let checked = home_terminal_shell_stat(&file)?;
    anyhow::ensure!(
        opened_shell_stat_allowed(&checked),
        "opened terminal shell must be root-owned and protected regular file"
    );
    Ok((real, file, checked))
}

#[cfg(unix)]
fn attach_home_terminal_shell(program: &FsPath, command: &mut Command) -> anyhow::Result<()> {
    let (real, file, checked) = checked_home_terminal_shell(program)?;
    attach_home_terminal_shell_identity(&real, file, checked, command)
}

#[cfg(unix)]
fn shell_stat_matches(observed: &libc::stat, checked: &libc::stat) -> bool {
    observed.st_dev == checked.st_dev
        && observed.st_ino == checked.st_ino
        && observed.st_size == checked.st_size
        && observed.st_uid == checked.st_uid
        && observed.st_mode == checked.st_mode
        && observed.st_mtime == checked.st_mtime
        && observed.st_mtime_nsec == checked.st_mtime_nsec
        && observed.st_ctime == checked.st_ctime
        && observed.st_ctime_nsec == checked.st_ctime_nsec
}

#[cfg(unix)]
fn attach_home_terminal_shell_identity(
    real: &FsPath,
    file: File,
    checked: libc::stat,
    command: &mut Command,
) -> anyhow::Result<()> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    // `checked` is the admission fstat. pre_exec compares the held descriptor
    // with it and does not take a second sample in this process.
    let real = CString::new(real.as_os_str().as_bytes())?;
    let cmd = command.as_std();
    let argv: Vec<CString> = std::iter::once(cmd.get_program())
        .chain(cmd.get_args())
        .map(|arg| CString::new(arg.as_bytes()))
        .collect::<Result<_, _>>()?;
    let mut env: std::collections::BTreeMap<_, _> = std::env::vars_os().collect();
    for (key, value) in cmd.get_envs() {
        if let Some(value) = value {
            env.insert(key.to_os_string(), value.to_os_string());
        } else {
            env.remove(key);
        }
    }
    let env: Vec<CString> = env
        .into_iter()
        .map(|(key, value)| {
            let mut bytes = key.as_bytes().to_vec();
            bytes.push(b'=');
            bytes.extend_from_slice(value.as_bytes());
            CString::new(bytes)
        })
        .collect::<Result<_, _>>()?;
    let argv_ptrs: Vec<usize> = argv
        .iter()
        .map(|s| s.as_ptr() as usize)
        .chain([0])
        .collect();
    let env_ptrs: Vec<usize> = env.iter().map(|s| s.as_ptr() as usize).chain([0]).collect();
    unsafe {
        command.pre_exec(move || {
            let fd = file.as_raw_fd();
            let mut held: libc::stat = std::mem::zeroed();
            if libc::fstat(fd, &mut held) != 0 || !shell_stat_matches(&held, &checked) {
                return Err(io::Error::from_raw_os_error(libc::ESTALE));
            }
            #[cfg(not(target_os = "linux"))]
            {
                let mut named: libc::stat = std::mem::zeroed();
                if libc::lstat(real.as_ptr(), &mut named) != 0
                    || !shell_stat_matches(&named, &checked)
                {
                    return Err(io::Error::from_raw_os_error(libc::ESTALE));
                }
                libc::execve(
                    real.as_ptr(),
                    argv_ptrs.as_ptr().cast(),
                    env_ptrs.as_ptr().cast(),
                );
            }
            #[cfg(target_os = "linux")]
            {
                // A script interpreter reopens this held descriptor after exec.
                if libc::fcntl(fd, libc::F_SETFD, 0) < 0 {
                    return Err(io::Error::last_os_error());
                }
                libc::fexecve(fd, argv_ptrs.as_ptr().cast(), env_ptrs.as_ptr().cast());
            }
            let _keep_alive = (&file, &argv, &env, &real);
            Err(io::Error::last_os_error())
        });
    }
    Ok(())
}

#[cfg(unix)]
fn spawn_home_terminal_pty_reader(session: Arc<HomeTerminalSession>, reader: AsyncFd<File>) {
    tokio::spawn(async move {
        let mut buffer = [0u8; 4096];
        let mut decoder = HomeTerminalUtf8Decoder::default();
        loop {
            let read = match reader.readable().await {
                Ok(mut ready) => match ready.try_io(|reader| reader.get_ref().read(&mut buffer)) {
                    Ok(read) => read,
                    Err(_) => continue,
                },
                Err(err) => Err(err),
            };
            match read {
                Ok(0) => {
                    if let Some(data) = decoder.flush_lossy() {
                        send_home_terminal_stdout(&session, data);
                    }
                    break;
                }
                Ok(n) => {
                    if let Some(data) = decoder.push(&buffer[..n]) {
                        send_home_terminal_stdout(&session, data);
                    }
                }
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                Err(err) => {
                    emit_home_terminal_event(
                        &session,
                        HomeTerminalEvent {
                            schema: HOME_TERMINAL_EVENT_SCHEMA,
                            session_id: session.session_id.clone(),
                            stream: "error",
                            data: None,
                            exit_code: None,
                            message: Some(format!("PTY read failed: {err}")),
                        },
                    );
                    break;
                }
            }
        }
        mark_home_terminal_pty_reader_drained(&session);
    });
}

#[cfg(unix)]
fn mark_home_terminal_pty_reader_drained(session: &HomeTerminalSession) {
    session.pty_reader_drained.store(true, Ordering::SeqCst);
    session.pty_reader_drained_notify.notify_waiters();
}

#[cfg(unix)]
#[derive(Default)]
struct HomeTerminalUtf8Decoder {
    pending: Vec<u8>,
}

#[cfg(unix)]
impl HomeTerminalUtf8Decoder {
    fn push(&mut self, bytes: &[u8]) -> Option<String> {
        self.pending.extend_from_slice(bytes);
        let mut output = String::new();

        loop {
            match std::str::from_utf8(&self.pending) {
                Ok(text) => {
                    output.push_str(text);
                    self.pending.clear();
                    break;
                }
                Err(err) => {
                    let valid_up_to = err.valid_up_to();
                    if valid_up_to > 0 {
                        let valid = std::str::from_utf8(&self.pending[..valid_up_to])
                            .expect("valid_up_to marks a valid UTF-8 prefix")
                            .to_string();
                        output.push_str(&valid);
                        self.pending.drain(..valid_up_to);
                        continue;
                    }

                    let Some(invalid_len) = err.error_len() else {
                        break;
                    };
                    output.push_str(&String::from_utf8_lossy(&self.pending[..invalid_len]));
                    self.pending.drain(..invalid_len);
                }
            }
        }

        (!output.is_empty()).then_some(output)
    }

    fn flush_lossy(&mut self) -> Option<String> {
        if self.pending.is_empty() {
            return None;
        }
        let output = String::from_utf8_lossy(&self.pending).to_string();
        self.pending.clear();
        Some(output)
    }
}

#[cfg(unix)]
fn send_home_terminal_stdout(session: &HomeTerminalSession, data: String) {
    emit_home_terminal_event(
        session,
        HomeTerminalEvent {
            schema: HOME_TERMINAL_EVENT_SCHEMA,
            session_id: session.session_id.clone(),
            stream: "stdout",
            data: Some(data),
            exit_code: None,
            message: None,
        },
    );
}

#[cfg(unix)]
fn spawn_home_terminal_waiter(session: Arc<HomeTerminalSession>) {
    tokio::spawn(async move {
        let status = session.child.lock().await.wait().await;
        session.input_closed.send_replace(true);
        {
            let mut input_handle = session.input.lock().await;
            input_handle.take();
        }
        wait_home_terminal_pty_reader_drained(&session).await;
        let (exit_code, message) = match status {
            Ok(status) => (status.code(), "exited".to_string()),
            Err(err) => (None, format!("wait failed: {err}")),
        };
        emit_home_terminal_event(
            &session,
            HomeTerminalEvent {
                schema: HOME_TERMINAL_EVENT_SCHEMA,
                session_id: session.session_id.clone(),
                stream: "lifecycle",
                data: None,
                exit_code,
                message: Some(message),
            },
        );
        tokio::time::sleep(Duration::from_millis(HOME_TERMINAL_EXIT_AUTH_GRACE_MS)).await;
        if let Some(removed) = remove_home_terminal_session(&session.session_id).await {
            store_archived_home_terminal_replay(&removed, now_unix_ms());
        }
    });
}

fn spawn_home_terminal_policy_watchdog(session_id: String, data_dir: PathBuf) {
    let mut closings = crate::home_key_custody::CLOSINGS.subscribe();
    tokio::spawn(async move {
        loop {
            // A lock ends the terminal at once.
            let _ = tokio::time::timeout(
                Duration::from_secs(HOME_TERMINAL_POLICY_CHECK_INTERVAL_SECS),
                closings.changed(),
            )
            .await;
            let Some(session) = home_terminal_session(&session_id).await else {
                break;
            };
            if !home_terminal_session_allowed(&data_dir, &session) {
                close_home_terminal_session(&session_id, "terminal access disabled").await;
                break;
            }
        }
    });
}

#[cfg(unix)]
async fn wait_home_terminal_pty_reader_drained(session: &HomeTerminalSession) {
    if session.pty_reader_drained.load(Ordering::SeqCst) {
        return;
    }
    let notified = session.pty_reader_drained_notify.notified();
    tokio::pin!(notified);
    tokio::select! {
        _ = &mut notified => {}
        _ = tokio::time::sleep(Duration::from_millis(250)) => {}
    }
}

#[cfg(unix)]
fn spawn_home_terminal_attach_watchdog(session: Arc<HomeTerminalSession>) {
    let session_id = session.session_id.clone();
    let created_at_ms = session.created_at_ms;
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(
            HOME_TERMINAL_PENDING_ATTACH_TIMEOUT_SECS,
        ))
        .await;
        let Some(session) = home_terminal_session(&session_id).await else {
            return;
        };
        let lifecycle = home_terminal_session_lifecycle(&session);
        if lifecycle.created_at_ms == created_at_ms
            && home_terminal_session_is_stale(&lifecycle, now_unix_ms())
        {
            close_home_terminal_session(&session_id, "closed stale unattached terminal session")
                .await;
        }
    });
}

struct HomeTerminalEventStreamState {
    receiver: broadcast::Receiver<HomeTerminalBroadcastEvent>,
    replay: VecDeque<HomeTerminalBroadcastEvent>,
    last_delivered_event_id: u64,
    _guard: HomeTerminalEventStreamGuard,
}

struct HomeTerminalEventStreamGuard {
    session_id: String,
    generation: u64,
}

impl Drop for HomeTerminalEventStreamGuard {
    fn drop(&mut self) {
        let session_id = self.session_id.clone();
        let generation = self.generation;
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(
                HOME_TERMINAL_EVENT_DISCONNECT_GRACE_SECS,
            ))
            .await;
            let Some(session) = home_terminal_session(&session_id).await else {
                return;
            };
            if session.event_stream_generation.load(Ordering::Acquire) == generation {
                close_home_terminal_session(&session_id, "closed after terminal stream disconnect")
                    .await;
            }
        });
    }
}

#[cfg(unix)]
async fn prepare_home_terminal_start(
    context: &HomeLaunchTokenContext,
    now_ms: u64,
) -> Result<Vec<HomeTerminalCleanupTarget>, HomeTerminalCapacityError> {
    let mut sessions = home_terminal_sessions().lock().await;
    let lifecycles = sessions
        .values()
        .map(|session| home_terminal_session_lifecycle(session))
        .collect::<Vec<_>>();
    let plan =
        home_terminal_start_plan(&lifecycles, context, now_ms, home_terminal_session_limits())?;
    let mut cleanup = Vec::new();
    for session_id in plan.stale_session_ids {
        if let Some(session) = sessions.remove(&session_id) {
            cleanup.push(HomeTerminalCleanupTarget {
                session,
                message: "closed stale unattached terminal session",
            });
        }
    }
    for session_id in plan.replaced_session_ids {
        if let Some(session) = sessions.remove(&session_id) {
            cleanup.push(HomeTerminalCleanupTarget {
                session,
                message: "closed by replacement terminal session",
            });
        }
    }
    Ok(cleanup)
}

async fn cleanup_stale_home_terminal_sessions(now_ms: u64) {
    let mut sessions = home_terminal_sessions().lock().await;
    let stale_session_ids = sessions
        .values()
        .map(|session| home_terminal_session_lifecycle(session))
        .filter(|session| home_terminal_session_is_stale(session, now_ms))
        .map(|session| session.session_id)
        .collect::<Vec<_>>();
    let cleanup = stale_session_ids
        .into_iter()
        .filter_map(|session_id| {
            sessions
                .remove(&session_id)
                .map(|session| HomeTerminalCleanupTarget {
                    session,
                    message: "closed stale unattached terminal session",
                })
        })
        .collect::<Vec<_>>();
    drop(sessions);
    close_home_terminal_cleanup_targets(cleanup).await;
}

pub(super) async fn shutdown_home_terminal_sessions() {
    let sessions = home_terminal_sessions()
        .lock()
        .await
        .drain()
        .map(|(_, session)| session)
        .collect::<Vec<_>>();
    for session in sessions {
        close_home_terminal_session_handle(session.clone(), "gateway stopped").await;
        let _ = session.child.lock().await.wait().await;
    }
}

async fn close_home_terminal_cleanup_targets(targets: Vec<HomeTerminalCleanupTarget>) {
    for target in targets {
        close_home_terminal_session_handle(target.session, target.message).await;
    }
}

#[cfg(unix)]
fn home_terminal_session_limits() -> HomeTerminalSessionLimits {
    HomeTerminalSessionLimits {
        total: HOME_TERMINAL_MAX_ACTIVE_SESSIONS,
        per_principal: HOME_TERMINAL_MAX_SESSIONS_PER_PRINCIPAL,
        per_auth_session: HOME_TERMINAL_MAX_SESSIONS_PER_AUTH_SESSION,
    }
}

#[cfg(unix)]
fn home_terminal_start_plan(
    sessions: &[HomeTerminalSessionLifecycle],
    context: &HomeLaunchTokenContext,
    now_ms: u64,
    limits: HomeTerminalSessionLimits,
) -> Result<HomeTerminalStartPlan, HomeTerminalCapacityError> {
    let stale_session_ids = sessions
        .iter()
        .filter(|session| home_terminal_session_is_stale(session, now_ms))
        .map(|session| session.session_id.clone())
        .collect::<Vec<_>>();
    let replaced_session_ids = sessions
        .iter()
        .filter(|session| !stale_session_ids.contains(&session.session_id))
        .filter(|session| home_terminal_session_matches_context(session, context))
        .map(|session| session.session_id.clone())
        .collect::<Vec<_>>();
    let active = sessions
        .iter()
        .filter(|session| !stale_session_ids.contains(&session.session_id))
        .filter(|session| !replaced_session_ids.contains(&session.session_id))
        .collect::<Vec<_>>();

    if active.len() >= limits.total {
        return Err(HomeTerminalCapacityError {
            message: format!(
                "Home CLI terminal capacity unavailable: {}/{} Runtime PTY sessions are active",
                active.len(),
                limits.total
            ),
        });
    }

    let principal_count = active
        .iter()
        .filter(|session| session.principal_id == context.principal_id())
        .count();
    if principal_count >= limits.per_principal {
        return Err(HomeTerminalCapacityError {
            message: format!(
                "Home CLI terminal principal limit reached: {principal_count}/{} Runtime PTY sessions are active for this principal",
                limits.per_principal
            ),
        });
    }

    let auth_session_count = active
        .iter()
        .filter(|session| {
            session.principal_id == context.principal_id()
                && session.auth_session_id == context.session_id()
        })
        .count();
    if auth_session_count >= limits.per_auth_session {
        return Err(HomeTerminalCapacityError {
            message: format!(
                "Home CLI terminal session limit reached: {auth_session_count}/{} Runtime PTY sessions are active for this Home session",
                limits.per_auth_session
            ),
        });
    }

    Ok(HomeTerminalStartPlan {
        stale_session_ids,
        replaced_session_ids,
    })
}

fn home_terminal_session_is_stale(session: &HomeTerminalSessionLifecycle, now_ms: u64) -> bool {
    session.event_stream_generation == 0
        && now_ms.saturating_sub(session.created_at_ms)
            >= HOME_TERMINAL_PENDING_ATTACH_TIMEOUT_SECS * 1_000
}

fn home_terminal_session_matches_context(
    session: &HomeTerminalSessionLifecycle,
    context: &HomeLaunchTokenContext,
) -> bool {
    session.principal_id == context.principal_id()
        && session.auth_session_id == context.session_id()
        && session.grant_id == context.grant_id()
}

fn home_terminal_session_lifecycle(session: &HomeTerminalSession) -> HomeTerminalSessionLifecycle {
    HomeTerminalSessionLifecycle {
        session_id: session.session_id.clone(),
        principal_id: session.principal_id.clone(),
        auth_session_id: session.auth_session_id.clone(),
        grant_id: session.grant_id.clone(),
        created_at_ms: session.created_at_ms,
        event_stream_generation: session.event_stream_generation.load(Ordering::Acquire),
    }
}

fn home_terminal_capacity_response(err: HomeTerminalCapacityError) -> Response {
    (StatusCode::TOO_MANY_REQUESTS, err.message).into_response()
}

async fn authorized_terminal_session(
    session_id: &str,
    context: &HomeLaunchTokenContext,
) -> Result<Arc<HomeTerminalSession>, Response> {
    let Some(session) = home_terminal_session(session_id).await else {
        return Err((StatusCode::NOT_FOUND, "terminal session not found").into_response());
    };
    let lifecycle = home_terminal_session_lifecycle(&session);
    if !home_terminal_session_matches_context(&lifecycle, context) {
        return Err((
            StatusCode::FORBIDDEN,
            "terminal session belongs to another launch context",
        )
            .into_response());
    }
    Ok(session)
}

fn home_terminal_sessions() -> &'static Mutex<HashMap<String, Arc<HomeTerminalSession>>> {
    HOME_TERMINAL_SESSIONS.get_or_init(|| Mutex::new(HashMap::new()))
}

#[cfg(unix)]
async fn insert_home_terminal_session(session: Arc<HomeTerminalSession>) {
    home_terminal_sessions()
        .lock()
        .await
        .insert(session.session_id.clone(), session);
}

async fn home_terminal_session(session_id: &str) -> Option<Arc<HomeTerminalSession>> {
    home_terminal_sessions()
        .lock()
        .await
        .get(session_id)
        .cloned()
}

#[cfg(unix)]
#[cfg(test)]
pub(super) async fn home_terminal_process_id(session_id: &str) -> Option<u32> {
    home_terminal_session(session_id).await?.child_pid
}

async fn close_home_terminal_session(session_id: &str, message: &str) -> Option<()> {
    let session = remove_home_terminal_session(session_id).await?;
    close_home_terminal_session_handle(session, message).await;
    Some(())
}

async fn close_home_terminal_session_handle(session: Arc<HomeTerminalSession>, message: &str) {
    let session_id = session.session_id.clone();
    // Runtime cancels pending input before waiting for its owner. Slave closure
    // alone can leave a master write blocked on Linux.
    session.input_closed.send_replace(true);
    kill_home_terminal_process(session.child_pid);
    {
        let mut input_handle = session.input.lock().await;
        input_handle.take();
    }
    emit_home_terminal_event(
        &session,
        HomeTerminalEvent {
            schema: HOME_TERMINAL_EVENT_SCHEMA,
            session_id,
            stream: "lifecycle",
            data: None,
            exit_code: None,
            message: Some(message.to_string()),
        },
    );
    store_archived_home_terminal_replay(&session, now_unix_ms());
}

fn home_terminal_last_event_id(headers: &HeaderMap) -> Option<u64> {
    headers
        .get("last-event-id")
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .and_then(|value| value.parse::<u64>().ok())
}

fn emit_home_terminal_event(session: &HomeTerminalSession, payload: HomeTerminalEvent) {
    emit_home_terminal_broadcast_event(&session.replay, &session.events, payload);
}

fn emit_home_terminal_broadcast_event(
    replay: &StdMutex<HomeTerminalReplayLog>,
    events: &broadcast::Sender<HomeTerminalBroadcastEvent>,
    payload: HomeTerminalEvent,
) {
    let mut replay = replay.lock().unwrap_or_else(|poison| poison.into_inner());
    replay.next_event_id = replay.next_event_id.saturating_add(1);
    let event = HomeTerminalBroadcastEvent {
        id: replay.next_event_id,
        payload,
    };
    record_home_terminal_replay(&mut replay, &event);
    let _ = events.send(event);
}

fn record_home_terminal_replay(
    replay: &mut HomeTerminalReplayLog,
    event: &HomeTerminalBroadcastEvent,
) {
    let bytes = estimated_home_terminal_event_bytes(&event.payload);
    replay.events.push_back(HomeTerminalReplayEntry {
        id: event.id,
        payload: event.payload.clone(),
        bytes,
    });
    replay.total_bytes = replay.total_bytes.saturating_add(bytes);
    while replay.events.len() > HOME_TERMINAL_REPLAY_MAX_EVENTS
        || replay.total_bytes > HOME_TERMINAL_REPLAY_MAX_BYTES
    {
        let Some(removed) = replay.events.pop_front() else {
            break;
        };
        replay.total_bytes = replay.total_bytes.saturating_sub(removed.bytes);
    }
}

fn home_terminal_replay_after(
    session: &HomeTerminalSession,
    last_event_id: Option<u64>,
) -> VecDeque<HomeTerminalBroadcastEvent> {
    let replay = session
        .replay
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    replay
        .events
        .iter()
        .filter(|entry| entry.id > last_event_id.unwrap_or(0))
        .map(|entry| HomeTerminalBroadcastEvent {
            id: entry.id,
            payload: entry.payload.clone(),
        })
        .collect()
}

fn archived_home_terminal_events_response(
    session_id: &str,
    ticket: Option<&str>,
    last_event_id: Option<u64>,
    now_ms: u64,
) -> Option<Response> {
    let replay = archived_home_terminal_replay(session_id, ticket, last_event_id, now_ms)?;
    let stream = futures_lite::stream::iter(
        replay
            .into_iter()
            .map(|event| Ok::<SseEvent, Infallible>(home_terminal_sse_event(event))),
    );
    Some(home_terminal_sse_response(Sse::new(stream).into_response()))
}

fn archived_home_terminal_replay(
    session_id: &str,
    ticket: Option<&str>,
    last_event_id: Option<u64>,
    now_ms: u64,
) -> Option<VecDeque<HomeTerminalBroadcastEvent>> {
    let mut archived = home_terminal_archived_replays()
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    archived.retain_unexpired(now_ms);
    let replay = archived.replays.get(session_id)?;
    if replay.expires_at_ms < now_ms || ticket != Some(replay.stream_ticket.as_str()) {
        return None;
    }
    Some(
        replay
            .replay
            .iter()
            .filter(|entry| entry.id > last_event_id.unwrap_or(0))
            .map(|entry| HomeTerminalBroadcastEvent {
                id: entry.id,
                payload: entry.payload.clone(),
            })
            .collect(),
    )
}

fn store_archived_home_terminal_replay(session: &HomeTerminalSession, now_ms: u64) {
    let replay = {
        let replay = session
            .replay
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        replay.events.clone()
    };
    if replay.is_empty() {
        return;
    }
    home_terminal_archived_replays()
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .insert(
            session.session_id.clone(),
            HomeTerminalArchivedReplay {
                stream_ticket: session.stream_ticket.clone(),
                expires_at_ms: now_ms
                    .saturating_add(HOME_TERMINAL_REPLAY_RETENTION_SECS.saturating_mul(1_000)),
                total_bytes: replay.iter().map(|entry| entry.bytes).sum(),
                replay,
            },
            now_ms,
        );
}

fn cleanup_expired_home_terminal_archived_replays(now_ms: u64) {
    home_terminal_archived_replays()
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .retain_unexpired(now_ms);
}

fn home_terminal_archived_replays() -> &'static StdMutex<HomeTerminalArchivedReplayStore> {
    HOME_TERMINAL_ARCHIVED_REPLAYS
        .get_or_init(|| StdMutex::new(HomeTerminalArchivedReplayStore::default()))
}

fn estimated_home_terminal_event_bytes(event: &HomeTerminalEvent) -> usize {
    event.data.as_ref().map_or(0, String::len)
        + event.message.as_ref().map_or(0, String::len)
        + event.session_id.len()
        + event.stream.len()
        + 64
}

async fn next_home_terminal_stream_event(
    replay: &mut VecDeque<HomeTerminalBroadcastEvent>,
    last_delivered_event_id: &mut u64,
    receiver: &mut broadcast::Receiver<HomeTerminalBroadcastEvent>,
) -> Option<HomeTerminalBroadcastEvent> {
    if let Some(event) = replay.pop_front() {
        *last_delivered_event_id = (*last_delivered_event_id).max(event.id);
        return Some(event);
    }
    loop {
        match receiver.recv().await {
            Ok(event) => {
                if event.id <= *last_delivered_event_id {
                    continue;
                }
                *last_delivered_event_id = event.id;
                return Some(event);
            }
            Err(broadcast::error::RecvError::Lagged(_)) => continue,
            Err(broadcast::error::RecvError::Closed) => return None,
        }
    }
}

fn home_terminal_sse_event(event: HomeTerminalBroadcastEvent) -> SseEvent {
    let data = serde_json::to_string(&event.payload).unwrap_or_else(|err| {
        serde_json::json!({
            "schema": HOME_TERMINAL_EVENT_SCHEMA,
            "stream": "error",
            "message": err.to_string()
        })
        .to_string()
    });
    SseEvent::default()
        .id(event.id.to_string())
        .event("terminal")
        .data(data)
}

fn home_terminal_sse_response(mut response: Response) -> Response {
    let headers = response.headers_mut();
    headers.insert(
        axum::http::header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("no-cache, no-transform"),
    );
    headers.insert(
        axum::http::HeaderName::from_static("x-accel-buffering"),
        axum::http::HeaderValue::from_static("no"),
    );
    response
}

fn kill_home_terminal_process(child_pid: Option<u32>) {
    let Some(_pid) = child_pid else {
        return;
    };
    #[cfg(unix)]
    unsafe {
        let pid = _pid as i32;
        let _ = libc::kill(-pid, libc::SIGKILL);
        let _ = libc::kill(pid, libc::SIGKILL);
    }
}

async fn remove_home_terminal_session(session_id: &str) -> Option<Arc<HomeTerminalSession>> {
    home_terminal_sessions().lock().await.remove(session_id)
}

#[cfg(unix)]
fn random_hex_token() -> String {
    let mut bytes = [0u8; 16];
    rand::thread_rng().fill_bytes(&mut bytes);
    hex::encode(bytes)
}

#[cfg(unix)]
fn home_terminal_authority_env(context: &HomeLaunchTokenContext) -> Vec<(&'static str, String)> {
    let mut env = vec![
        (
            HOME_CLI_AUTH_CONTEXT_PRINCIPAL_ID_ENV,
            context.principal_id().to_string(),
        ),
        (
            HOME_CLI_AUTH_CONTEXT_SESSION_ID_ENV,
            context.session_id().to_string(),
        ),
        (
            HOME_CLI_AUTH_CONTEXT_GRANT_ID_ENV,
            context.grant_id().to_string(),
        ),
    ];
    if let Some(proof_binding_id) = context.proof_binding_id().map(ToString::to_string) {
        env.push((HOME_CLI_AUTH_CONTEXT_PROOF_BINDING_ID_ENV, proof_binding_id));
    }
    env
}

fn authorize_home_terminal_host_intent(
    intent: HomeTerminalHostIntentRequest,
) -> Result<HomeTerminalAuthorizedIntent, &'static str> {
    if intent.schema.as_deref() != Some(HOME_TERMINAL_HOST_INTENT_SCHEMA) {
        return Err("unsupported terminal host intent schema");
    }
    let action = required_intent_text(intent.action.as_deref(), "terminal host intent action")?;
    let target = required_intent_text(intent.target.as_deref(), "terminal host intent target")?;
    let action_id = required_intent_text(
        intent.action_id.as_deref(),
        "terminal host intent action_id",
    )?;

    if action == "sign-out" {
        if target != "home" || action_id != "auth-sign-out" {
            return Err("unauthorized terminal sign-out intent");
        }
        return Ok(HomeTerminalAuthorizedIntent {
            schema: HOME_TERMINAL_HOST_INTENT_SCHEMA,
            action,
            target,
            action_id,
            source: None,
            contact_id: None,
            query: None,
        });
    }

    if action == "active-shell" {
        if target != "home-gui" || action_id != "shell-switch:home-gui" {
            return Err("unauthorized terminal shell intent");
        }
        return Ok(HomeTerminalAuthorizedIntent {
            schema: HOME_TERMINAL_HOST_INTENT_SCHEMA,
            action,
            target,
            action_id,
            source: None,
            contact_id: None,
            query: None,
        });
    }

    let switch_shell_open_target = action == "switch-shell-open-target";
    if action != "open-target" && !switch_shell_open_target {
        return Err("unsupported terminal host intent action");
    }
    if target == HOME_CLI_CAPSULE_ID || target == "home-gui" {
        return Err("unauthorized terminal open target");
    }

    if let Some(expected_target) = action_id.strip_prefix("open-gui:").map(str::trim) {
        if expected_target.is_empty() || expected_target != target {
            return Err("terminal open target does not match action_id");
        }
        if intent.query.is_some() {
            return Err("terminal open target query is not authorized");
        }
        return Ok(HomeTerminalAuthorizedIntent {
            schema: HOME_TERMINAL_HOST_INTENT_SCHEMA,
            action,
            target,
            action_id,
            source: None,
            contact_id: None,
            query: None,
        });
    }

    if let Some(notification_id) = action_id
        .strip_prefix(HOME_TERMINAL_INBOX_REVIEW_ACTION_PREFIX)
        .map(str::trim)
    {
        let notification_id = notification_id.to_string();
        if target != "inbox" {
            return Err("terminal Inbox handoff target does not match action_id");
        }
        if notification_id.is_empty() {
            return Err("terminal Inbox handoff is missing a notification id");
        }
        if intent.query.is_some() {
            return Err("terminal Inbox handoff query is not authorized");
        }
        if intent.source.is_some() || intent.contact_id.is_some() {
            return Err("terminal Inbox handoff has unsupported fields");
        }
        return Ok(HomeTerminalAuthorizedIntent {
            schema: HOME_TERMINAL_HOST_INTENT_SCHEMA,
            action,
            target,
            action_id,
            source: None,
            contact_id: None,
            query: Some(serde_json::json!({
                "notification_id": notification_id
            })),
        });
    }

    if let Some(expected_contact_id) = action_id.strip_prefix("people-message:").map(str::trim) {
        if expected_contact_id.is_empty() {
            return Err("terminal people action is missing a contact id");
        }
        let source = optional_intent_text(intent.source.as_deref());
        if source.as_deref() != Some("people-contact") {
            return Err("terminal people action has an unsupported source");
        }
        let contact_id =
            required_intent_text(intent.contact_id.as_deref(), "terminal people contact id")?;
        if contact_id != expected_contact_id {
            return Err("terminal people contact does not match action_id");
        }
        if !switch_shell_open_target || target != "chat-room" {
            return Err("terminal people action must open Chat on the Desktop");
        }
        let conversation_id = terminal_people_conversation_id(intent.query.as_ref())?;
        return Ok(HomeTerminalAuthorizedIntent {
            schema: HOME_TERMINAL_HOST_INTENT_SCHEMA,
            action,
            target,
            action_id,
            source,
            contact_id: Some(contact_id),
            query: Some(serde_json::json!({ "conversation_id": conversation_id })),
        });
    }

    Err("unauthorized terminal host intent")
}

fn required_intent_text(
    value: Option<&str>,
    field_name: &'static str,
) -> Result<String, &'static str> {
    optional_intent_text(value).ok_or(field_name)
}

fn optional_intent_text(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(ToString::to_string)
}

/// The only query a People hand-off may carry: one bounded direct
/// conversation id, the same `conversation_id` People sends to Chat.
fn terminal_people_conversation_id(
    query: Option<&serde_json::Value>,
) -> Result<String, &'static str> {
    let query = query
        .and_then(serde_json::Value::as_object)
        .filter(|query| query.len() == 1)
        .ok_or("terminal people query must name only a conversation")?;
    let conversation_id = query
        .get("conversation_id")
        .and_then(serde_json::Value::as_str)
        .filter(|id| {
            !id.is_empty()
                && id.len() <= 256
                && id
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b":._-".contains(&byte))
        })
        .ok_or("terminal people conversation id is invalid")?;
    Ok(conversation_id.to_string())
}

fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(u128::from(u64::MAX)) as u64
}

#[cfg(unix)]
#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    #[cfg(unix)]
    async fn test_home_cli_terminal_pty_descriptors_are_close_on_exec() {
        let pty = open_home_terminal_pty(HomeTerminalSize {
            cols: 100,
            rows: 32,
        })
        .unwrap();
        let HomeTerminalInput::Pty(input) = &pty.input;
        for fd in [
            pty.reader.as_raw_fd(),
            input.as_raw_fd(),
            pty.slave_stdin.as_raw_fd(),
            pty.slave_stdout.as_raw_fd(),
            pty.slave_stderr.as_raw_fd(),
        ] {
            let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
            assert_ne!(flags, -1);
            assert_ne!(flags & libc::FD_CLOEXEC, 0);
        }
    }

    #[tokio::test]
    #[cfg(unix)]
    async fn test_home_cli_terminal_fixture_cleanup_kills_child_on_panic() {
        let pty = test_raw_terminal_pty();
        let mut child = Command::new("/bin/sleep")
            .arg("30")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let mut cleanup = TestBlockedPtyCleanup {
            child_pid: child.id(),
            writer: None,
        };
        let closed = watch::channel(false).0;
        let mut writer = tokio::spawn(async move {
            let mut input = pty.input;
            input
                .write_all(&vec![b'x'; HOME_TERMINAL_INPUT_MAX_BYTES * 32], &closed)
                .await
        });
        cleanup.writer = Some(writer.abort_handle());
        assert!(
            tokio::time::timeout(Duration::from_millis(100), &mut writer)
                .await
                .is_err()
        );
        let panic = std::panic::catch_unwind(|| {
            let _cleanup = cleanup;
            panic!("exercise terminal fixture assertion cleanup");
        });
        assert!(panic.is_err());
        assert!(tokio::time::timeout(Duration::from_secs(2), writer)
            .await
            .expect("panic cleanup must release the blocked fixture writer")
            .unwrap_err()
            .is_cancelled());
        let status = tokio::time::timeout(Duration::from_secs(2), child.wait())
            .await
            .expect("panic cleanup must terminate and reap the fixture child")
            .unwrap();
        use std::os::unix::process::ExitStatusExt;
        assert_eq!(status.signal(), Some(libc::SIGKILL));
    }

    #[cfg(unix)]
    fn test_raw_terminal_pty() -> HomeTerminalPty {
        let pty = open_home_terminal_pty(HomeTerminalSize {
            cols: 100,
            rows: 32,
        })
        .unwrap();
        unsafe {
            let mut termios = std::mem::zeroed();
            assert_eq!(
                libc::tcgetattr(pty.slave_stdin.as_raw_fd(), &mut termios),
                0
            );
            libc::cfmakeraw(&mut termios);
            assert_eq!(
                libc::tcsetattr(pty.slave_stdin.as_raw_fd(), libc::TCSANOW, &termios),
                0
            );
        }
        pty
    }

    #[tokio::test]
    #[cfg(unix)]
    async fn test_home_cli_terminal_policy_revocation_releases_blocked_pty_input() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("config.toml"), "developer_mode = true\n").unwrap();
        let pty = test_raw_terminal_pty();
        let mut command = Command::new("/bin/sleep");
        command
            .arg("30")
            .stdin(Stdio::from(pty.slave_stdin))
            .stdout(Stdio::from(pty.slave_stdout))
            .stderr(Stdio::from(pty.slave_stderr))
            .kill_on_drop(true);
        unsafe {
            command.pre_exec(|| {
                if libc::setsid() == -1 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let child = command.spawn().unwrap();
        drop(command);
        let session = test_terminal_session(child, Some(pty.input));
        let mut cleanup = TestBlockedPtyCleanup {
            child_pid: session.child_pid,
            writer: None,
        };
        insert_home_terminal_session(session.clone()).await;
        let writing_session = session.clone();
        let completed_writes = Arc::new(AtomicU64::new(0));
        let progress = completed_writes.clone();
        let (locked_tx, locked_rx) = tokio::sync::oneshot::channel();
        let writer = tokio::spawn(async move {
            let mut input = writing_session.input.lock().await;
            let input = input.as_mut().unwrap();
            locked_tx.send(()).unwrap();
            // A finite flood reaches backpressure without relying on an I/O
            // error to stop generating new writes after the slave closes.
            for _ in 0..32 {
                if input
                    .write_all(
                        &[b'x'; HOME_TERMINAL_INPUT_MAX_BYTES],
                        &writing_session.input_closed,
                    )
                    .await
                    .is_err()
                {
                    break;
                }
                progress.fetch_add(1, Ordering::SeqCst);
            }
        });
        cleanup.writer = Some(writer.abort_handle());
        tokio::time::timeout(Duration::from_secs(2), locked_rx)
            .await
            .expect("writer must acquire the input lock")
            .unwrap();
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                let before = completed_writes.load(Ordering::SeqCst);
                tokio::time::sleep(Duration::from_millis(100)).await;
                if completed_writes.load(Ordering::SeqCst) == before {
                    break;
                }
            }
        })
        .await
        .expect("raw PTY input must reach backpressure");
        assert!(session.input.try_lock().is_err());
        assert!(!writer.is_finished());
        std::fs::write(dir.path().join("config.toml"), "developer_mode = false\n").unwrap();
        spawn_home_terminal_policy_watchdog(session.session_id.clone(), dir.path().to_path_buf());
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                // Release the child lock on each poll so cleanup can use it.
                if session.child.lock().await.try_wait().unwrap().is_some() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("policy revocation must terminate the child despite a blocked write");
        cleanup.child_pid = None;
        tokio::time::timeout(Duration::from_secs(2), writer)
            .await
            .expect("policy revocation must cancel the blocked PTY writer")
            .unwrap();
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if session.input.lock().await.is_none() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("policy revocation must close input after the blocked writer releases it");
        test_cleanup_terminal_artifacts(&session.session_id).await;
        drop(pty.reader);
    }

    #[tokio::test]
    #[cfg(unix)]
    async fn a_lock_ends_an_open_terminal() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("config.toml"), "developer_mode = true\n").unwrap();
        elastos_identity::load_or_create_did(dir.path()).unwrap();
        crate::auth::archive_custody::unlock_fixture(dir.path());
        let mut command = Command::new("/bin/sleep");
        command
            .arg("30")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0)
            .kill_on_drop(true);
        let session = test_terminal_session(command.spawn().unwrap(), None);
        let mut cleanup = TestBlockedPtyCleanup {
            child_pid: session.child_pid,
            writer: None,
        };
        insert_home_terminal_session(session.clone()).await;
        assert!(home_terminal_session_allowed(dir.path(), &session));
        spawn_home_terminal_policy_watchdog(session.session_id.clone(), dir.path().to_path_buf());
        crate::HomeKeyVault::lock(dir.path());
        assert!(!home_terminal_session_allowed(dir.path(), &session));
        tokio::time::timeout(Duration::from_secs(10), async {
            while session.child.lock().await.try_wait().unwrap().is_none() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("a lock must end the terminal's program");
        cleanup.child_pid = None;
        assert!(home_terminal_session(&session.session_id).await.is_none());
    }

    #[tokio::test]
    #[cfg(unix)]
    async fn test_home_cli_terminal_nonblocking_reader_waits_for_output_and_drains() {
        let mut pty = test_raw_terminal_pty();
        let child = Command::new("/usr/bin/true")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let session = test_terminal_session(child, Some(pty.input));
        session.pty_reader_drained.store(false, Ordering::SeqCst);
        let mut events = session.events.subscribe();
        spawn_home_terminal_pty_reader(session.clone(), pty.reader);
        assert!(
            tokio::time::timeout(Duration::from_millis(20), events.recv())
                .await
                .is_err()
        );
        assert!(!session.pty_reader_drained.load(Ordering::SeqCst));
        pty.slave_stdout.write_all(b"terminal output").unwrap();
        let event = tokio::time::timeout(Duration::from_secs(2), events.recv())
            .await
            .expect("reader must resume when output arrives")
            .unwrap();
        assert_eq!(event.payload.stream, "stdout");
        assert_eq!(event.payload.data.as_deref(), Some("terminal output"));
        drop(pty.slave_stdin);
        drop(pty.slave_stdout);
        drop(pty.slave_stderr);
        tokio::time::timeout(Duration::from_secs(2), async {
            while !session.pty_reader_drained.load(Ordering::SeqCst) {
                session.pty_reader_drained_notify.notified().await;
            }
        })
        .await
        .expect("reader must drain when the slave closes");
        session.child.lock().await.wait().await.unwrap();
    }

    #[cfg(unix)]
    struct TestBlockedPtyCleanup {
        child_pid: Option<u32>,
        writer: Option<tokio::task::AbortHandle>,
    }

    #[cfg(unix)]
    impl Drop for TestBlockedPtyCleanup {
        fn drop(&mut self) {
            // This runs during assertion unwinding, before Tokio shuts down.
            // Input uses cancellable async I/O, so abort releases its descriptor.
            // The guard also terminates the fixture's owned child on failure.
            kill_home_terminal_process(self.child_pid);
            if let Some(writer) = &self.writer {
                writer.abort();
            }
        }
    }

    #[test]
    fn terminal_utf8_decoder_keeps_split_multibyte_text_intact() {
        let mut decoder = HomeTerminalUtf8Decoder::default();

        assert_eq!(decoder.push(b"Home \xe2"), Some("Home ".to_string()));
        assert_eq!(decoder.push(b"\x80\xa2 ready"), Some("• ready".to_string()));
        assert_eq!(decoder.flush_lossy(), None);
    }

    #[test]
    fn terminal_utf8_decoder_flushes_incomplete_tail_lossily() {
        let mut decoder = HomeTerminalUtf8Decoder::default();

        assert_eq!(decoder.push(b"\xe2"), None);
        assert_eq!(decoder.flush_lossy(), Some("�".to_string()));
    }

    #[test]
    fn terminal_authority_env_preserves_home_launch_context() {
        let mut context = test_home_terminal_context("principal-a", "session-a", "grant-a");
        context.proof_binding_id = Some("proof:passkey:test".to_string());

        let env = home_terminal_authority_env(&context);

        assert!(env.contains(&(
            HOME_CLI_AUTH_CONTEXT_PRINCIPAL_ID_ENV,
            "principal-a".to_string()
        )));
        assert!(env.contains(&(
            HOME_CLI_AUTH_CONTEXT_SESSION_ID_ENV,
            "session-a".to_string()
        )));
        assert!(env.contains(&(HOME_CLI_AUTH_CONTEXT_GRANT_ID_ENV, "grant-a".to_string())));
        assert!(env.contains(&(
            HOME_CLI_AUTH_CONTEXT_PROOF_BINDING_ID_ENV,
            "proof:passkey:test".to_string()
        )));
    }

    #[test]
    fn terminal_host_intent_authorizes_only_explicit_home_actions() {
        let open =
            authorize_home_terminal_host_intent(test_terminal_host_intent(serde_json::json!({
                "schema": HOME_TERMINAL_HOST_INTENT_SCHEMA,
                "action": "switch-shell-open-target",
                "action_id": "open-gui:browser",
                "target": "browser"
            })))
            .expect("explicit open-gui action should be authorized");
        assert_eq!(open.action, "switch-shell-open-target");
        assert_eq!(open.action_id, "open-gui:browser");
        assert_eq!(open.target, "browser");
        assert!(open.query.is_none());

        let shell =
            authorize_home_terminal_host_intent(test_terminal_host_intent(serde_json::json!({
                "schema": HOME_TERMINAL_HOST_INTENT_SCHEMA,
                "action": "active-shell",
                "action_id": "shell-switch:home-gui",
                "target": "home-gui"
            })))
            .expect("explicit shell-switch action should be authorized");
        assert_eq!(shell.action, "active-shell");
        assert_eq!(shell.target, "home-gui");

        let sign_out =
            authorize_home_terminal_host_intent(test_terminal_host_intent(serde_json::json!({
                "schema": HOME_TERMINAL_HOST_INTENT_SCHEMA,
                "action": "sign-out",
                "action_id": "auth-sign-out",
                "target": "home"
            })))
            .expect("explicit sign-out action should be authorized");
        assert_eq!(sign_out.action, "sign-out");
        assert_eq!(sign_out.action_id, "auth-sign-out");
        assert_eq!(sign_out.target, "home");

        let people =
            authorize_home_terminal_host_intent(test_terminal_host_intent(serde_json::json!({
                "schema": HOME_TERMINAL_HOST_INTENT_SCHEMA,
                "action": "switch-shell-open-target",
                "action_id": "people-message:contact-alice",
                "target": "chat-room",
                "source": "people-contact",
                "contact_id": "contact-alice",
                "query": { "conversation_id": "direct:sha256:abc" }
            })))
            .expect("people contact conversation should be authorized");
        assert_eq!(people.action_id, "people-message:contact-alice");
        assert_eq!(people.source.as_deref(), Some("people-contact"));
        assert_eq!(people.contact_id.as_deref(), Some("contact-alice"));
        assert_eq!(
            people.query,
            Some(serde_json::json!({ "conversation_id": "direct:sha256:abc" }))
        );

        let inbox =
            authorize_home_terminal_host_intent(test_terminal_host_intent(serde_json::json!({
                "schema": HOME_TERMINAL_HOST_INTENT_SCHEMA,
                "action": "switch-shell-open-target",
                "action_id": "inbox-review-notification:wallet-approval-request:wallet-approval:test",
                "target": "inbox"
            })))
            .expect("Inbox review handoff should be authorized");
        assert_eq!(inbox.action, "switch-shell-open-target");
        assert_eq!(
            inbox.query,
            Some(serde_json::json!({
                "notification_id": "wallet-approval-request:wallet-approval:test"
            }))
        );
    }

    #[test]
    fn terminal_host_intent_accepts_captured_inbox_handoff_payload() {
        let captured = r#"{
            "schema":"elastos.home.terminal-host-intent/v1",
            "action":"switch-shell-open-target",
            "action_id":"inbox-review-notification:wallet-approval-request:wallet-approval:test",
            "target":"inbox"
        }"#;
        let authorized = authorize_home_terminal_host_intent(
            serde_json::from_str(captured).expect("captured payload should deserialize"),
        )
        .expect("gateway should accept the captured Home CLI Inbox handoff payload");
        assert_eq!(authorized.action, "switch-shell-open-target");
        assert_eq!(authorized.target, "inbox");
        assert_eq!(
            authorized.query,
            Some(serde_json::json!({
                "notification_id": "wallet-approval-request:wallet-approval:test"
            }))
        );
    }

    #[test]
    fn terminal_host_intent_rejects_implicit_or_mismatched_launches() {
        let cases = [
            serde_json::json!({
                "schema": HOME_TERMINAL_HOST_INTENT_SCHEMA,
                "action": "open-target",
                "target": "browser"
            }),
            serde_json::json!({
                "schema": HOME_TERMINAL_HOST_INTENT_SCHEMA,
                "action": "open-target",
                "action_id": "capsule-browser",
                "target": "browser"
            }),
            serde_json::json!({
                "schema": HOME_TERMINAL_HOST_INTENT_SCHEMA,
                "action": "switch-shell-open-target",
                "action_id": "open-gui:wallet",
                "target": "browser"
            }),
            serde_json::json!({
                "schema": HOME_TERMINAL_HOST_INTENT_SCHEMA,
                "action": "switch-shell-open-target",
                "action_id": "open-gui:home-cli",
                "target": "home-cli"
            }),
            serde_json::json!({
                "schema": HOME_TERMINAL_HOST_INTENT_SCHEMA,
                "action": "active-shell",
                "action_id": "shell-switch:browser",
                "target": "browser"
            }),
            serde_json::json!({
                "schema": HOME_TERMINAL_HOST_INTENT_SCHEMA,
                "action": "sign-out",
                "action_id": "auth-sign-out",
                "target": "browser"
            }),
            serde_json::json!({
                "schema": HOME_TERMINAL_HOST_INTENT_SCHEMA,
                "action_id": "people-message:contact-alice",
                "source": "people-contact",
                "contact_id": "contact-alice",
                "action": "switch-shell-open-target",
                "target": "wallet",
                "query": { "conversation_id": "direct:sha256:abc" }
            }),
            serde_json::json!({
                "schema": HOME_TERMINAL_HOST_INTENT_SCHEMA,
                "action_id": "people-message:contact-alice",
                "source": "people-contact",
                "contact_id": "contact-alice",
                "action": "open-target",
                "target": "chat-room",
                "query": { "conversation_id": "direct:sha256:abc" }
            }),
            serde_json::json!({
                "schema": HOME_TERMINAL_HOST_INTENT_SCHEMA,
                "action_id": "people-message:contact-alice",
                "source": "people-contact",
                "contact_id": "contact-alice",
                "action": "switch-shell-open-target",
                "target": "chat-room",
                "query": { "conversation_id": "direct:sha256:abc", "debug": "1" }
            }),
            serde_json::json!({
                "schema": HOME_TERMINAL_HOST_INTENT_SCHEMA,
                "action_id": "people-message:contact-alice",
                "source": "people-contact",
                "contact_id": "contact-alice",
                "action": "switch-shell-open-target",
                "target": "chat-room",
                "query": { "conversation_id": "../x?y" }
            }),
            serde_json::json!({
                "schema": HOME_TERMINAL_HOST_INTENT_SCHEMA,
                "action_id": "people-message:contact-alice",
                "source": "people-contact",
                "contact_id": "contact-alice",
                "action": "switch-shell-open-target",
                "target": "chat-room",
                "query": {}
            }),
            serde_json::json!({
                "schema": HOME_TERMINAL_HOST_INTENT_SCHEMA,
                "action": "switch-shell-open-target",
                "action_id": "open-gui:browser",
                "target": "browser",
                "query": { "debug": "1" }
            }),
            serde_json::json!({
                "schema": HOME_TERMINAL_HOST_INTENT_SCHEMA,
                "action": "switch-shell-open-target",
                "action_id": "inbox-review-notification:wallet-approval-request:wallet-approval:test",
                "target": "wallet"
            }),
            serde_json::json!({
                "schema": HOME_TERMINAL_HOST_INTENT_SCHEMA,
                "action": "switch-shell-open-target",
                "action_id": "inbox-review-notification:wallet-approval-request:wallet-approval:test",
                "target": "inbox",
                "query": { "notification_id": "other" }
            }),
        ];

        for case in cases {
            assert!(
                authorize_home_terminal_host_intent(test_terminal_host_intent(case)).is_err(),
                "case should be rejected"
            );
        }
    }

    #[test]
    fn terminal_start_plan_replaces_existing_exact_launch_context() {
        let context = test_home_terminal_context("principal-a", "session-a", "grant-a");
        let sessions = vec![
            test_terminal_lifecycle("old", "principal-a", "session-a", "grant-a", 900, 1),
            test_terminal_lifecycle("other", "principal-a", "session-b", "grant-b", 950, 1),
        ];

        let plan = home_terminal_start_plan(
            &sessions,
            &context,
            1_000,
            HomeTerminalSessionLimits {
                total: 2,
                per_principal: 2,
                per_auth_session: 1,
            },
        )
        .expect("same launch context should be replaced before counting capacity");

        assert_eq!(plan.stale_session_ids, Vec::<String>::new());
        assert_eq!(plan.replaced_session_ids, vec!["old"]);
    }

    #[test]
    fn terminal_start_plan_reaps_stale_unattached_sessions_before_capacity() {
        let context = test_home_terminal_context("principal-a", "session-a", "grant-a");
        let old = 1_000;
        let now = old + HOME_TERMINAL_PENDING_ATTACH_TIMEOUT_SECS * 1_000;
        let sessions = vec![test_terminal_lifecycle(
            "stale",
            "principal-b",
            "session-b",
            "grant-b",
            old,
            0,
        )];

        let plan = home_terminal_start_plan(
            &sessions,
            &context,
            now,
            HomeTerminalSessionLimits {
                total: 1,
                per_principal: 1,
                per_auth_session: 1,
            },
        )
        .expect("stale pending session should not consume capacity");

        assert_eq!(plan.stale_session_ids, vec!["stale"]);
        assert_eq!(plan.replaced_session_ids, Vec::<String>::new());
    }

    #[test]
    fn terminal_start_plan_keeps_attached_sessions_in_capacity() {
        let context = test_home_terminal_context("principal-a", "session-a", "grant-a");
        let old = 1_000;
        let now = old + HOME_TERMINAL_PENDING_ATTACH_TIMEOUT_SECS * 1_000;
        let sessions = vec![test_terminal_lifecycle(
            "attached",
            "principal-b",
            "session-b",
            "grant-b",
            old,
            1,
        )];

        let err = home_terminal_start_plan(
            &sessions,
            &context,
            now,
            HomeTerminalSessionLimits {
                total: 1,
                per_principal: 1,
                per_auth_session: 1,
            },
        )
        .expect_err("attached session should still consume capacity");

        assert!(err.message.contains("capacity unavailable"));
    }

    #[test]
    fn terminal_start_plan_enforces_per_principal_limit() {
        let context = test_home_terminal_context("principal-a", "session-c", "grant-c");
        let sessions = vec![
            test_terminal_lifecycle("one", "principal-a", "session-a", "grant-a", 900, 1),
            test_terminal_lifecycle("two", "principal-a", "session-b", "grant-b", 950, 1),
        ];

        let err = home_terminal_start_plan(
            &sessions,
            &context,
            1_000,
            HomeTerminalSessionLimits {
                total: 8,
                per_principal: 2,
                per_auth_session: 2,
            },
        )
        .expect_err("principal limit should reject another terminal");

        assert!(err.message.contains("principal limit"));
    }

    #[test]
    fn terminal_start_plan_enforces_per_auth_session_limit() {
        let context = test_home_terminal_context("principal-a", "session-a", "grant-b");
        let sessions = vec![test_terminal_lifecycle(
            "one",
            "principal-a",
            "session-a",
            "grant-a",
            900,
            1,
        )];

        let err = home_terminal_start_plan(
            &sessions,
            &context,
            1_000,
            HomeTerminalSessionLimits {
                total: 8,
                per_principal: 8,
                per_auth_session: 1,
            },
        )
        .expect_err("auth session limit should reject another terminal");

        assert!(err.message.contains("session limit"));
    }

    #[test]
    fn terminal_session_context_match_requires_principal_session_and_grant() {
        let context = test_home_terminal_context("principal-a", "session-a", "grant-a");
        let session = test_terminal_lifecycle("term", "principal-a", "session-a", "grant-a", 0, 1);
        assert!(home_terminal_session_matches_context(&session, &context));

        for (principal, session_id, grant) in [
            ("principal-b", "session-a", "grant-a"),
            ("principal-a", "session-b", "grant-a"),
            ("principal-a", "session-a", "grant-b"),
        ] {
            let other = test_terminal_lifecycle("term", principal, session_id, grant, 0, 1);
            assert!(!home_terminal_session_matches_context(&other, &context));
        }
    }

    #[test]
    fn terminal_replay_log_stays_bounded() {
        let mut replay = HomeTerminalReplayLog::default();
        for index in 0..(HOME_TERMINAL_REPLAY_MAX_EVENTS + 8) {
            record_home_terminal_replay(
                &mut replay,
                &HomeTerminalBroadcastEvent {
                    id: index as u64 + 1,
                    payload: test_terminal_event("term", "stdout", Some("x".repeat(2_048)), None),
                },
            );
        }

        assert!(replay.events.len() <= HOME_TERMINAL_REPLAY_MAX_EVENTS);
        assert!(replay.total_bytes <= HOME_TERMINAL_REPLAY_MAX_BYTES);
    }

    #[test]
    fn archived_terminal_replay_store_stays_bounded_and_evicts_oldest() {
        let mut store = HomeTerminalArchivedReplayStore::default();
        let now_ms = 5_000;
        let entry_bytes = (HOME_TERMINAL_ARCHIVED_REPLAY_MAX_BYTES
            / HOME_TERMINAL_ARCHIVED_REPLAY_MAX_SESSIONS)
            .max(1);

        for index in 0..=HOME_TERMINAL_ARCHIVED_REPLAY_MAX_SESSIONS {
            let session_id = format!("archived-term-{index}");
            store.insert(
                session_id.clone(),
                HomeTerminalArchivedReplay {
                    stream_ticket: format!("ticket-{index}"),
                    expires_at_ms: now_ms
                        + HOME_TERMINAL_REPLAY_RETENTION_SECS.saturating_mul(1_000),
                    replay: VecDeque::from([HomeTerminalReplayEntry {
                        id: 1,
                        payload: test_terminal_event(
                            &session_id,
                            "stdout",
                            Some("x".repeat(entry_bytes.saturating_sub(64).max(1))),
                            None,
                        ),
                        bytes: entry_bytes,
                    }]),
                    total_bytes: entry_bytes,
                },
                now_ms,
            );
        }

        assert!(store.replays.len() <= HOME_TERMINAL_ARCHIVED_REPLAY_MAX_SESSIONS);
        assert!(store.total_bytes <= HOME_TERMINAL_ARCHIVED_REPLAY_MAX_BYTES);
        assert!(!store.replays.contains_key("archived-term-0"));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn terminal_replay_skips_duplicate_live_event_after_reconnect() {
        let replay = StdMutex::new(HomeTerminalReplayLog::default());
        let (events, _) = broadcast::channel(8);

        emit_home_terminal_broadcast_event(
            &replay,
            &events,
            test_terminal_event("term", "stdout", Some("first".to_string()), None),
        );
        let mut receiver = events.subscribe();
        emit_home_terminal_broadcast_event(
            &replay,
            &events,
            test_terminal_event("term", "stdout", Some("second".to_string()), None),
        );
        let mut replay_events = {
            let replay = replay.lock().unwrap_or_else(|poison| poison.into_inner());
            replay
                .events
                .iter()
                .filter(|entry| entry.id > 1)
                .map(|entry| HomeTerminalBroadcastEvent {
                    id: entry.id,
                    payload: entry.payload.clone(),
                })
                .collect::<VecDeque<_>>()
        };
        emit_home_terminal_broadcast_event(
            &replay,
            &events,
            test_terminal_event("term", "stdout", Some("third".to_string()), None),
        );

        let mut last_delivered_event_id = 1;
        let replayed = next_home_terminal_stream_event(
            &mut replay_events,
            &mut last_delivered_event_id,
            &mut receiver,
        )
        .await
        .expect("replayed terminal event");
        let live = next_home_terminal_stream_event(
            &mut replay_events,
            &mut last_delivered_event_id,
            &mut receiver,
        )
        .await
        .expect("next live terminal event");

        assert_eq!(replayed.id, 2);
        assert_eq!(replayed.payload.data.as_deref(), Some("second"));
        assert_eq!(live.id, 3);
        assert_eq!(live.payload.data.as_deref(), Some("third"));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn terminal_publish_order_stays_monotonic_under_concurrent_producers() {
        let replay = std::sync::Arc::new(StdMutex::new(HomeTerminalReplayLog::default()));
        let (events, _) = broadcast::channel(32);
        let mut receiver = events.subscribe();
        let gate = std::sync::Arc::new(std::sync::Barrier::new(9));
        let mut workers = Vec::new();
        for index in 0..8 {
            let replay = replay.clone();
            let events = events.clone();
            let gate = gate.clone();
            workers.push(std::thread::spawn(move || {
                gate.wait();
                emit_home_terminal_broadcast_event(
                    &replay,
                    &events,
                    test_terminal_event("term", "stdout", Some(format!("event-{index}")), None),
                );
            }));
        }
        gate.wait();
        for worker in workers {
            worker.join().expect("concurrent terminal event producer");
        }

        let mut ids = Vec::new();
        for _ in 0..8 {
            ids.push(receiver.recv().await.expect("terminal broadcast event").id);
        }
        let replay_ids = {
            let replay = replay.lock().unwrap_or_else(|poison| poison.into_inner());
            replay
                .events
                .iter()
                .map(|entry| entry.id)
                .collect::<Vec<_>>()
        };

        assert!(ids.windows(2).all(|pair| pair[0] < pair[1]));
        assert_eq!(ids, replay_ids);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn archived_terminal_replay_remains_available_after_live_session_grace() {
        let session = test_terminal_session_with_quick_exit()
            .await
            .expect("test terminal session");
        let session_id = session.session_id.clone();
        let stream_ticket = session.stream_ticket.clone();
        insert_home_terminal_session(session.clone()).await;

        emit_home_terminal_event(
            &session,
            test_terminal_event(&session_id, "lifecycle", None, Some("started".to_string())),
        );
        emit_home_terminal_event(
            &session,
            test_terminal_event(
                &session_id,
                "stdout",
                Some("fatal configuration mismatch".to_string()),
                None,
            ),
        );
        spawn_home_terminal_waiter(session.clone());

        let replay = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Some(replay) = archived_home_terminal_replay(
                    &session_id,
                    Some(stream_ticket.as_str()),
                    Some(1),
                    now_unix_ms(),
                ) {
                    break replay;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .expect("archived replay before timeout");

        assert!(home_terminal_session(&session_id).await.is_none());
        assert_eq!(replay.front().map(|event| event.id), Some(2));
        assert_eq!(
            replay
                .front()
                .and_then(|event| event.payload.data.as_deref()),
            Some("fatal configuration mismatch")
        );
        assert!(
            archived_home_terminal_replay(&session_id, Some("wrong"), None, now_unix_ms(),)
                .is_none()
        );
        assert!(archived_home_terminal_replay(
            &session_id,
            Some(stream_ticket.as_str()),
            None,
            now_unix_ms() + HOME_TERMINAL_REPLAY_RETENTION_SECS.saturating_mul(1_000) + 1,
        )
        .is_none());

        test_cleanup_terminal_artifacts(&session_id).await;
    }

    #[test]
    fn terminal_os_shell_predicates_are_independent() {
        assert!(shell_owner_protected(0, 0o777, true));
        assert!(!shell_owner_protected(1000, 0o777, true));
        assert!(shell_metadata_allowed(0, 0o755, true, false, false));
        assert!(shell_metadata_allowed(0, 0o755, false, true, true));
        for mode in [0o775, 0o757] {
            assert!(!shell_metadata_allowed(0, mode, true, false, false));
            assert!(!shell_metadata_allowed(0, mode, false, true, true));
        }
        assert!(!shell_metadata_allowed(1000, 0o755, true, false, false));
        assert!(!shell_metadata_allowed(0, 0o755, false, true, false));
        assert!(!shell_metadata_allowed(0, 0o755, true, false, true));
        assert!(resolve_home_terminal_shell(FsPath::new("/bin/sh"), false, 64).is_err());
        // /tmp is root-owned: this refusal isolates parent write permissions
        // from the fixture user's ownership on both macOS and Linux.
        assert!(resolve_home_terminal_shell(FsPath::new("/tmp"), true, 0).is_err());
        let real = std::fs::canonicalize("/bin/sh").unwrap();
        for listed in ["/bin/sh".to_string(), real.display().to_string()] {
            checked_home_terminal_shell_from_list(FsPath::new("/bin/sh"), &listed).unwrap();
        }
        assert!(checked_home_terminal_shell_from_list(FsPath::new("/bin/sh"), "").is_err());
    }

    #[tokio::test]
    async fn terminal_product_start_refuses_substituted_runtime_and_shell() {
        use super::super::gateway_tests::home_system::{EnvRestore, HOME_GATEWAY_TEST_ENV_LOCK};
        let _guard = HOME_GATEWAY_TEST_ENV_LOCK.lock().await;
        let fixture = tempfile::tempdir().unwrap();
        let marker = fixture.path().join("executed");
        let substitute = fixture.path().join("shell");
        std::fs::write(
            &substitute,
            format!("#!/bin/sh\ntouch '{}'\n", marker.display()),
        )
        .unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&substitute, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(
            fixture.path().join("config.toml"),
            "developer_mode = true\n",
        )
        .unwrap();
        let _args = EnvRestore::set(HOME_TERMINAL_ARGS_ENV, "[]".to_string());
        for shell in [false, true] {
            let _program =
                EnvRestore::set(HOME_TERMINAL_PROGRAM_ENV, substitute.display().to_string());
            if !shell {
                std::env::remove_var(HOME_TERMINAL_PROGRAM_ENV);
            }
            let spec = home_terminal_command().unwrap();
            assert_eq!(spec.os_shell, shell);
            let result = start_home_terminal_session(
                test_home_terminal_context("terminal-substitute", "substitute-session", "grant"),
                HomeTerminalSize {
                    cols: 100,
                    rows: 32,
                },
                None,
                fixture.path(),
            )
            .await;
            if let Ok(session) = &result {
                close_home_terminal_session(&session.session_id, "test cleanup").await;
            }
            assert!(matches!(
                result,
                Err(HomeTerminalStartError::ExecutableRefused(_))
            ));
            assert!(!marker.exists(), "substitute shell never runs");
        }
    }

    /// Home's own terminal is `elastos home`, which starts nothing on a Home
    /// with a passphrase. A terminal program of the host is not Home.
    #[tokio::test]
    async fn the_home_terminal_does_not_start_with_a_passphrase() {
        use super::super::gateway_tests::home_system::{EnvRestore, HOME_GATEWAY_TEST_ENV_LOCK};
        let _guard = HOME_GATEWAY_TEST_ENV_LOCK.lock().await;
        let home = tempfile::tempdir().unwrap();
        let start = || async {
            let size = HomeTerminalSize {
                cols: 100,
                rows: 32,
            };
            let context = test_home_terminal_context("terminal-phrase", "phrase-session", "grant");
            start_home_terminal_session(context, size, None, home.path()).await
        };
        let refused = |result| matches!(result, Err(HomeTerminalStartError::HomeHasPassphrase));
        let _program = EnvRestore::set(HOME_TERMINAL_PROGRAM_ENV, "/bin/sh".to_string());
        std::env::remove_var(HOME_TERMINAL_PROGRAM_ENV);
        assert!(!refused(start().await), "a Home without a passphrase");
        // Home is open, which is when a person opens this page. A locked one refuses too.
        crate::auth::archive_custody::unlock_fixture(home.path());
        assert!(!crate::home_key_custody::apps_locked(home.path()));
        assert!(refused(start().await), "an open Home with a passphrase");
        crate::HomeKeyVault::lock(home.path());
        assert!(refused(start().await), "a locked Home");
        std::env::set_var(HOME_TERMINAL_PROGRAM_ENV, "/bin/sh");
        assert!(!refused(start().await), "a program of the host");
    }

    #[tokio::test]
    async fn terminal_os_shell_admits_system_sh() {
        let mut command = Command::new("/bin/sh");
        command.args(["-c", "exit 0"]);
        attach_home_terminal_shell(FsPath::new("/bin/sh"), &mut command)
            .expect("OS-owned system shell admitted");
        assert!(command.status().await.expect("system shell runs").success());
    }

    #[tokio::test]
    async fn terminal_os_shell_refuses_substitutes_before_marker() {
        use std::os::unix::fs::PermissionsExt;
        let fixture = tempfile::tempdir().unwrap();
        let marker = fixture.path().join("executed");
        let substitute = fixture.path().join("shell");
        std::fs::write(
            &substitute,
            format!("#!/bin/sh\ntouch '{}'\n", marker.display()),
        )
        .unwrap();
        for mode in [0o700, 0o777] {
            std::fs::set_permissions(&substitute, std::fs::Permissions::from_mode(mode)).unwrap();
            let mut command = Command::new(&substitute);
            let admitted = attach_home_terminal_shell(&substitute, &mut command);
            if admitted.is_ok() {
                command.status().await.expect("substitute would run");
            }
            assert!(
                admitted.is_err(),
                "user-owned or writable substitute refused"
            );
            let listed = format!(
                "{}\n{}",
                substitute.display(),
                std::fs::canonicalize(&substitute).unwrap().display()
            );
            let refusal = checked_home_terminal_shell_from_list(&substitute, &listed)
                .expect_err("listing alone cannot admit a user-owned or writable shell");
            assert!(refusal.to_string().contains("root-owned and protected"));
            assert!(!marker.exists(), "refusal precedes shell effect");
        }
        assert!(checked_home_terminal_shell(FsPath::new("sh")).is_err());
        assert!(checked_home_terminal_shell(FsPath::new("/usr/bin/true")).is_err());
    }

    #[test]
    fn terminal_shell_relative_dotdot_symlink_resolves_against_its_parent() {
        use std::path::Component;
        let direct = resolve_home_terminal_shell(FsPath::new("/bin/sh"), false, 0).unwrap();
        let through_parent =
            resolve_home_terminal_shell(FsPath::new("/bin/../bin/sh"), false, 0).unwrap();
        assert_eq!(through_parent, direct);
        let writable_parent = resolve_home_terminal_shell(FsPath::new("/bin/../tmp"), true, 0)
            .expect_err("every component that remains is ownership-checked");
        let message = writable_parent.to_string();
        assert!(message.contains("root-owned and protected"), "{message}");
        assert!(!message.contains("normal components"), "{message}");
        assert!(resolve_home_terminal_shell(FsPath::new("/../bin/sh"), false, 0).is_err());
        assert!(resolve_home_terminal_shell(FsPath::new("/bin/.."), false, 0).is_err());
        let link = FsPath::new("/usr/bin/newaliases");
        if std::fs::read_link(link).ok().as_deref() == Some(FsPath::new("../sbin/sendmail")) {
            let resolved = resolve_home_terminal_shell(link, false, 0).unwrap();
            let expected =
                resolve_home_terminal_shell(FsPath::new("/usr/sbin/sendmail"), false, 0).unwrap();
            assert_eq!(resolved, expected);
            assert!(resolved
                .components()
                .all(|component| !matches!(component, Component::ParentDir)));
        }
    }

    #[tokio::test]
    async fn terminal_os_shell_changed_held_size_refuses_before_marker() {
        use std::io::Write;
        use std::os::unix::fs::MetadataExt;
        use std::os::unix::fs::PermissionsExt;
        let fixture = tempfile::tempdir().unwrap();
        let selected = fixture.path().join("shell");
        let marker = fixture.path().join("executed");
        let mut prepared = None;
        for _ in 0..5 {
            std::fs::copy("/bin/sh", &selected).unwrap();
            std::fs::set_permissions(&selected, std::fs::Permissions::from_mode(0o755)).unwrap();
            let held = File::open(&selected).unwrap();
            let before = held.metadata().unwrap();
            let checked = home_terminal_shell_stat(&held).unwrap();
            let mut command = Command::new(&selected);
            command.args(["-c", &format!("touch '{}'", marker.display())]);
            attach_home_terminal_shell_identity(&selected, held, checked, &mut command).unwrap();
            let mut appended = std::fs::OpenOptions::new()
                .append(true)
                .open(&selected)
                .unwrap();
            appended.write_all(b"changed").unwrap();
            appended
                .set_times(
                    std::fs::FileTimes::new()
                        .set_accessed(before.accessed().unwrap())
                        .set_modified(before.modified().unwrap()),
                )
                .unwrap();
            let after = appended.metadata().unwrap();
            let size_changed_only = after.len() > before.len()
                && after.mtime() == before.mtime()
                && after.ctime() == before.ctime()
                && after.uid() == before.uid()
                && after.mode() == before.mode();
            if size_changed_only {
                prepared = Some((command, before.len(), after.len()));
                break;
            }
            drop(command);
            drop(appended);
            std::fs::remove_file(&selected).unwrap();
        }
        let (mut command, before_len, after_len) =
            prepared.expect("held size changed inside the checked timestamp second");
        assert!(after_len > before_len, "held shell size changed");
        assert_eq!(
            command.status().await.unwrap_err().raw_os_error(),
            Some(libc::ESTALE)
        );
        assert!(!marker.exists(), "changed shell never runs");
    }

    async fn wait_for_ctime_tick(dir: &FsPath, baseline: &libc::stat) {
        let scratch = dir.join("ctime-tick");
        let baseline_ctime = (baseline.st_ctime, baseline.st_ctime_nsec);
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        loop {
            std::fs::write(&scratch, b"tick").unwrap();
            let observed = home_terminal_shell_stat(&File::open(&scratch).unwrap()).unwrap();
            std::fs::remove_file(&scratch).unwrap();
            if (observed.st_ctime, observed.st_ctime_nsec) > baseline_ctime {
                return;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "filesystem ctime clock did not advance within 2s"
            );
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    }

    #[tokio::test]
    async fn terminal_os_shell_identity_swap_refuses_before_marker() {
        let fixture = tempfile::tempdir().unwrap();
        let selected = fixture.path().join("shell");
        let marker = fixture.path().join("executed");
        std::fs::copy("/bin/sh", &selected).unwrap();
        let held = File::open(&selected).unwrap();
        let checked = home_terminal_shell_stat(&held).unwrap();
        let mut command = Command::new(&selected);
        command.args(["-c", "exit 0"]);
        attach_home_terminal_shell_identity(&selected, held, checked, &mut command).unwrap();
        let replacement = fixture.path().join("replacement");
        std::fs::write(
            &replacement,
            format!("#!/bin/sh\ntouch '{}'\n", marker.display()),
        )
        .unwrap();
        std::fs::set_permissions(
            &replacement,
            std::fs::metadata(&selected).unwrap().permissions(),
        )
        .unwrap();
        wait_for_ctime_tick(fixture.path(), &checked).await;
        std::fs::rename(replacement, &selected).unwrap();
        let result = command.status().await;
        assert_eq!(
            result
                .expect_err("identity swap refused at exec")
                .raw_os_error(),
            Some(libc::ESTALE)
        );
        assert!(!marker.exists(), "replacement shell never ran");
    }

    async fn assert_changed_checked_shell_stat_refuses_start(mutate: impl FnOnce(&mut libc::stat)) {
        use std::os::unix::fs::PermissionsExt;
        let fixture = tempfile::tempdir().unwrap();
        let selected = fixture.path().join("shell");
        let marker = fixture.path().join("executed");
        std::fs::copy("/bin/sh", &selected).unwrap();
        std::fs::set_permissions(&selected, std::fs::Permissions::from_mode(0o755)).unwrap();
        let held = File::open(&selected).unwrap();
        let mut checked = home_terminal_shell_stat(&held).unwrap();
        mutate(&mut checked);
        let mut command = Command::new(&selected);
        command.args(["-c", &format!("touch '{}'", marker.display())]);
        attach_home_terminal_shell_identity(&selected, held, checked, &mut command).unwrap();
        assert_eq!(
            command.status().await.unwrap_err().raw_os_error(),
            Some(libc::ESTALE)
        );
        assert!(!marker.exists(), "changed shell identity never runs");
    }

    #[tokio::test]
    async fn terminal_os_shell_changed_uid_refuses_before_marker() {
        assert_changed_checked_shell_stat_refuses_start(|stat| {
            stat.st_uid = stat.st_uid.wrapping_add(1);
        })
        .await;
    }

    #[tokio::test]
    async fn terminal_os_shell_changed_mode_refuses_before_marker() {
        assert_changed_checked_shell_stat_refuses_start(|stat| {
            stat.st_mode ^= libc::S_IXUSR;
        })
        .await;
    }

    #[tokio::test]
    async fn terminal_os_shell_changed_mtime_refuses_before_marker() {
        assert_changed_checked_shell_stat_refuses_start(|stat| {
            stat.st_mtime = stat.st_mtime.wrapping_add(1);
        })
        .await;
    }

    #[tokio::test]
    async fn terminal_os_shell_changed_ctime_refuses_before_marker() {
        assert_changed_checked_shell_stat_refuses_start(|stat| {
            stat.st_ctime = stat.st_ctime.wrapping_add(1);
        })
        .await;
    }

    #[tokio::test]
    async fn terminal_os_shell_changed_mtime_nsec_refuses_before_marker() {
        assert_changed_checked_shell_stat_refuses_start(|stat| {
            stat.st_mtime_nsec = stat.st_mtime_nsec.wrapping_add(1);
        })
        .await;
    }

    #[tokio::test]
    async fn terminal_os_shell_changed_ctime_nsec_refuses_before_marker() {
        assert_changed_checked_shell_stat_refuses_start(|stat| {
            stat.st_ctime_nsec = stat.st_ctime_nsec.wrapping_add(1);
        })
        .await;
    }

    #[derive(Clone, Copy)]
    enum IsolatedShellStat {
        Size,
        Dev,
        Ino,
    }

    fn shell_stat_same_owner_mode_and_times(left: &libc::stat, right: &libc::stat) -> bool {
        left.st_uid == right.st_uid
            && left.st_mode == right.st_mode
            && left.st_mtime == right.st_mtime
            && left.st_mtime_nsec == right.st_mtime_nsec
            && left.st_ctime == right.st_ctime
            && left.st_ctime_nsec == right.st_ctime_nsec
    }

    fn assert_observed_shell_stat_unchanged(before: &libc::stat, observed: &libc::stat) {
        assert_eq!(observed.st_dev, before.st_dev);
        assert_eq!(observed.st_ino, before.st_ino);
        assert_eq!(observed.st_size, before.st_size);
        assert!(shell_stat_same_owner_mode_and_times(observed, before));
    }

    fn assert_only_checked_shell_stat_field_differs(
        observed: &libc::stat,
        checked: &libc::stat,
        change: IsolatedShellStat,
    ) {
        assert!(shell_stat_same_owner_mode_and_times(observed, checked));
        match change {
            IsolatedShellStat::Size => {
                assert_ne!(observed.st_size, checked.st_size);
                assert_eq!(observed.st_dev, checked.st_dev);
                assert_eq!(observed.st_ino, checked.st_ino);
            }
            IsolatedShellStat::Dev => {
                assert_eq!(observed.st_size, checked.st_size);
                assert_ne!(observed.st_dev, checked.st_dev);
                assert_eq!(observed.st_ino, checked.st_ino);
            }
            IsolatedShellStat::Ino => {
                assert_eq!(observed.st_size, checked.st_size);
                assert_eq!(observed.st_dev, checked.st_dev);
                assert_ne!(observed.st_ino, checked.st_ino);
            }
        }
    }

    fn isolate_checked_shell_stat(stat: &mut libc::stat, change: IsolatedShellStat) {
        match change {
            IsolatedShellStat::Size => {
                stat.st_size = stat.st_size.wrapping_add(1);
            }
            IsolatedShellStat::Dev => {
                stat.st_dev = stat.st_dev.wrapping_add(1);
            }
            IsolatedShellStat::Ino => {
                stat.st_ino = stat.st_ino.wrapping_add(1);
            }
        }
    }

    async fn assert_isolated_shell_stat_refuses_start(change: IsolatedShellStat) {
        use std::os::unix::fs::PermissionsExt;
        let fixture = tempfile::tempdir().unwrap();
        let selected = fixture.path().join("shell");
        let marker = fixture.path().join("executed");
        std::fs::copy("/bin/sh", &selected).unwrap();
        std::fs::set_permissions(&selected, std::fs::Permissions::from_mode(0o755)).unwrap();
        let held = File::open(&selected).unwrap();
        let live = home_terminal_shell_stat(&held).unwrap();
        let mut checked = live;
        isolate_checked_shell_stat(&mut checked, change);
        let observed = home_terminal_shell_stat(&held).unwrap();
        assert_observed_shell_stat_unchanged(&live, &observed);
        assert_only_checked_shell_stat_field_differs(&observed, &checked, change);
        let mut command = Command::new(&selected);
        command.args(["-c", &format!("touch '{}'", marker.display())]);
        attach_home_terminal_shell_identity(&selected, held, checked, &mut command).unwrap();
        assert_eq!(
            command.status().await.unwrap_err().raw_os_error(),
            Some(libc::ESTALE)
        );
        assert!(!marker.exists(), "changed shell identity never runs");
    }

    #[tokio::test]
    async fn terminal_os_shell_changed_size_refuses_before_marker() {
        assert_isolated_shell_stat_refuses_start(IsolatedShellStat::Size).await;
    }

    #[tokio::test]
    async fn terminal_os_shell_changed_dev_refuses_before_marker() {
        assert_isolated_shell_stat_refuses_start(IsolatedShellStat::Dev).await;
    }

    #[tokio::test]
    async fn terminal_os_shell_changed_ino_refuses_before_marker() {
        assert_isolated_shell_stat_refuses_start(IsolatedShellStat::Ino).await;
    }

    const ESTALE_ROUTE_TEST: &str = concat!(
        "api::gateway::gateway_home_terminal::tests::",
        "terminal_os_shell_estale_is_forbidden_through_the_route"
    );

    const SHELL_STAT_INTERPOSER_C: &str = r#"
#if !defined(__APPLE__)
#define _GNU_SOURCE
#endif
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <unistd.h>
#if !defined(__APPLE__)
#include <dlfcn.h>
#endif

static pid_t p28_loaded_pid;

static int p28_selected(unsigned long long dev, unsigned long long ino) {
    const char *dev_text;
    const char *ino_text;
    const char *field;
    char *end;
    if (getpid() == p28_loaded_pid) {
        return 0;
    }
    dev_text = getenv("P28_R5_STAT_DEV");
    ino_text = getenv("P28_R5_STAT_INO");
    field = getenv("P28_R5_STAT_FIELD");
    if (dev_text == NULL || ino_text == NULL || field == NULL) {
        return 0;
    }
    if (strcmp(field, "size") != 0) {
        return 0;
    }
    end = NULL;
    if (strtoull(dev_text, &end, 10) != dev || end == dev_text || *end != '\0') {
        return 0;
    }
    end = NULL;
    if (strtoull(ino_text, &end, 10) != ino || end == ino_text || *end != '\0') {
        return 0;
    }
    return 1;
}

static void p28_apply(struct stat *st) {
    unsigned long long dev;
    unsigned long long ino;
    if (st == NULL) {
        return;
    }
    dev = (unsigned long long)st->st_dev;
    ino = (unsigned long long)st->st_ino;
    if (p28_selected(dev, ino)) {
        st->st_size += 1;
    }
}

#if defined(__APPLE__)
__attribute__((constructor)) static void p28_init(void) {
    p28_loaded_pid = getpid();
    setenv("P28_R5_INTERPOSE_LOADED", "1", 1);
}

static int p28_fstat(int fd, struct stat *st) {
    int rc = fstat(fd, st);
    if (rc == 0) {
        p28_apply(st);
    }
    return rc;
}

__attribute__((used)) static struct {
    const void *replacement;
    const void *replacee;
} p28_interpose_fstat __attribute__((section("__DATA,__interpose"))) = {
    (const void *)(unsigned long)&p28_fstat,
    (const void *)(unsigned long)&fstat,
};
#else
static int (*p28_real_fstat)(int, struct stat *);

__attribute__((constructor)) static void p28_init(void) {
    p28_loaded_pid = getpid();
    setenv("P28_R5_INTERPOSE_LOADED", "1", 1);
    p28_real_fstat = (int (*)(int, struct stat *))dlsym(RTLD_NEXT, "fstat");
}

int fstat(int fd, struct stat *st) {
    int rc = p28_real_fstat(fd, st);
    if (rc == 0) {
        p28_apply(st);
    }
    return rc;
}

#if defined(__GLIBC__)
static int (*p28_real_fstat64)(int, struct stat64 *);

__attribute__((constructor)) static void p28_init64(void) {
    p28_real_fstat64 = (int (*)(int, struct stat64 *))dlsym(RTLD_NEXT, "fstat64");
}

int fstat64(int fd, struct stat64 *st) {
    int rc = p28_real_fstat64(fd, st);
    unsigned long long dev;
    unsigned long long ino;
    if (rc != 0 || st == NULL) {
        return rc;
    }
    dev = (unsigned long long)st->st_dev;
    ino = (unsigned long long)st->st_ino;
    if (p28_selected(dev, ino)) {
        st->st_size += 1;
    }
    return rc;
}
#endif
#endif
"#;

    fn compile_shell_stat_interposer(dir: &std::path::Path) -> std::path::PathBuf {
        let source = dir.join("statmut.c");
        std::fs::write(&source, SHELL_STAT_INTERPOSER_C).unwrap();
        let library = dir.join(if cfg!(target_os = "macos") {
            "libstatmut.dylib"
        } else {
            "libstatmut.so"
        });
        let mut compiler = std::process::Command::new("cc");
        if cfg!(target_os = "macos") {
            compiler.arg("-dynamiclib");
        } else {
            compiler.args(["-shared", "-fPIC"]);
        }
        compiler.arg("-o").arg(&library).arg(&source);
        if !cfg!(target_os = "macos") {
            compiler.arg("-ldl");
        }
        let output = compiler.output().expect("cc compiles the fstat interposer");
        assert!(
            output.status.success(),
            "cc failed\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        library
    }

    fn assert_estale_route_in_interposed_child() {
        let fixture = tempfile::tempdir().unwrap();
        let library = compile_shell_stat_interposer(fixture.path());
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .arg("--exact")
            .arg(ESTALE_ROUTE_TEST)
            .arg("--color")
            .arg("never")
            .env("P28_R5_INTERPOSE", "1")
            .env("DYLD_INSERT_LIBRARIES", &library)
            .env("LD_PRELOAD", &library)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "route child failed\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }

    async fn assert_estale_route_response() {
        use super::super::gateway_tests::home_system::{EnvRestore, HOME_GATEWAY_TEST_ENV_LOCK};
        use tower::ServiceExt;
        let _guard = HOME_GATEWAY_TEST_ENV_LOCK.lock().await;
        assert_eq!(
            std::env::var("P28_R5_INTERPOSE_LOADED").ok().as_deref(),
            Some("1"),
            "fstat interposer did not load"
        );
        let fixture = tempfile::tempdir().unwrap();
        let marker = fixture.path().join("executed");
        std::fs::write(
            fixture.path().join("config.toml"),
            "developer_mode = true\n",
        )
        .unwrap();
        let shell = home_terminal_shell_stat(&File::open("/bin/sh").unwrap()).unwrap();
        let _dev = EnvRestore::set("P28_R5_STAT_DEV", shell.st_dev.to_string());
        let _ino = EnvRestore::set("P28_R5_STAT_INO", shell.st_ino.to_string());
        let _field = EnvRestore::set("P28_R5_STAT_FIELD", "size".to_string());
        let _program = EnvRestore::set(HOME_TERMINAL_PROGRAM_ENV, "/bin/sh".to_string());
        let _args = EnvRestore::set(
            HOME_TERMINAL_ARGS_ENV,
            serde_json::json!(["-c", format!("touch '{}'", marker.display())]).to_string(),
        );
        let token = super::super::gateway_home_token::issue_home_launch_token(
            fixture.path(),
            HOME_CLI_CAPSULE_ID,
        )
        .unwrap();
        let state = super::super::GatewayState {
            browser_internet: std::sync::Arc::new(super::super::BrowserInternetService::default()),
            walletconnect: Default::default(),
            carrier_endpoint: None,
            provider_registry: None,
            collaboration_chat_product_port: None,
            collaboration_presence_product_port: None,
            collaboration_discovery_service: None,
            identity_manager: std::sync::Arc::new(std::sync::OnceLock::new()),
            cache_dir: fixture.path().to_path_buf(),
            data_dir: fixture.path().to_path_buf(),
        };
        let response = super::super::gateway_router(state)
            .oneshot(
                axum::http::Request::builder()
                    .method("POST")
                    .uri("/api/apps/home-cli/terminal/sessions")
                    .header("host", "localhost")
                    .header("origin", "null")
                    .header("x-elastos-home-token", token)
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = response.status();
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let body = String::from_utf8(body.to_vec()).unwrap();
        assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
        assert_eq!(
            body,
            "Terminal start refused: checked terminal shell changed before execution"
        );
        assert!(!marker.exists(), "changed shell ran");
    }

    #[tokio::test]
    async fn terminal_os_shell_estale_is_forbidden_through_the_route() {
        if std::env::var_os("P28_R5_INTERPOSE").is_none() {
            assert_estale_route_in_interposed_child();
            return;
        }
        assert_estale_route_response().await;
    }

    fn test_home_terminal_context(
        principal_id: &str,
        session_id: &str,
        grant_id: &str,
    ) -> HomeLaunchTokenContext {
        HomeLaunchTokenContext::for_test(
            principal_id,
            session_id,
            None,
            grant_id,
            crate::auth::PrincipalKind::Human,
        )
    }

    fn test_terminal_lifecycle(
        session_id: &str,
        principal_id: &str,
        auth_session_id: &str,
        grant_id: &str,
        created_at_ms: u64,
        event_stream_generation: u64,
    ) -> HomeTerminalSessionLifecycle {
        HomeTerminalSessionLifecycle {
            session_id: session_id.to_string(),
            principal_id: principal_id.to_string(),
            auth_session_id: auth_session_id.to_string(),
            grant_id: grant_id.to_string(),
            created_at_ms,
            event_stream_generation,
        }
    }

    fn test_terminal_host_intent(value: serde_json::Value) -> HomeTerminalHostIntentRequest {
        serde_json::from_value(value).expect("test terminal host intent")
    }

    fn test_terminal_event(
        session_id: &str,
        stream: &'static str,
        data: Option<String>,
        message: Option<String>,
    ) -> HomeTerminalEvent {
        HomeTerminalEvent {
            schema: HOME_TERMINAL_EVENT_SCHEMA,
            session_id: session_id.to_string(),
            stream,
            data,
            exit_code: None,
            message,
        }
    }

    async fn test_cleanup_terminal_artifacts(session_id: &str) {
        let _ = remove_home_terminal_session(session_id).await;
        home_terminal_archived_replays()
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .remove(session_id);
    }

    async fn test_terminal_session_with_quick_exit() -> anyhow::Result<Arc<HomeTerminalSession>> {
        let child = Command::new(std::env::current_exe()?)
            .arg("--help")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()?;
        Ok(test_terminal_session(child, None))
    }

    fn test_terminal_session(
        child: Child,
        input: Option<HomeTerminalInput>,
    ) -> Arc<HomeTerminalSession> {
        let child_pid = child.id();
        let (events, _receiver) = broadcast::channel(32);
        Arc::new(HomeTerminalSession {
            _runtime_executable: None,
            session_id: format!("term-test-{}", random_hex_token()),
            stream_ticket: format!("ticket-test-{}", random_hex_token()),
            input_ticket: format!("input-test-{}", random_hex_token()),
            principal_id: "principal-test".to_string(),
            auth_session_id: "session-test".to_string(),
            proof_binding_id: None,
            grant_id: "grant-test".to_string(),
            child_pid,
            created_at_ms: now_unix_ms(),
            input: Mutex::new(input),
            input_closed: watch::channel(false).0,
            child: Mutex::new(child),
            events,
            replay: StdMutex::new(HomeTerminalReplayLog::default()),
            event_stream_generation: AtomicU64::new(0),
            input_stream_generation: AtomicU64::new(0),
            pty_reader_drained: AtomicBool::new(true),
            pty_reader_drained_notify: Notify::new(),
        })
    }
}
