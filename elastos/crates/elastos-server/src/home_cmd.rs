#[cfg(test)]
use std::ffi::OsString;
use std::fs;
#[cfg(unix)]
use std::io;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::Context;
use serde::{Deserialize, Serialize};
use tokio::sync::watch;
use tokio::time::sleep;

use elastos_common::localhost::{ALL_ROOTS, DYNAMIC_ROOTS, FILE_BACKED_ROOTS};
use elastos_server::sources::{default_data_dir, load_trusted_sources};

use crate::runtime_control;

const LOBBY_VERSION: &str = env!("ELASTOS_VERSION");
const HOME_CLI_CAPSULE_NAME: &str = "home-cli";
const PEOPLE_CAPSULE_NAME: &str = "people";
const HOME_TERMINAL_HOST_INTENT_OSC_PREFIX: &str = "\x1b]777;elastos-home-intent=";
const HOME_TERMINAL_HOST_INTENT_OSC_SUFFIX: &str = "\x07";
const HOME_SESSION_ROOT: &str = "Local/SharedByLocalUsersAndBots/Home/sessions";
const COMMAND_GROUPS: &[(&str, &[&str])] = &[
    ("Home", &["home"]),
    (
        "Spaces",
        &["share", "open", "shares", "attest", "site", "webspace"],
    ),
    ("Operators", &["serve", "gateway", "capsule", "run"]),
    (
        "Trust",
        &[
            "source",
            "update",
            "publish-release",
            "verify",
            "sign-payload",
        ],
    ),
    ("Setup", &["setup", "keys", "config", "init", "emergency"]),
];

const COMPONENTS: &[(&str, &str)] = &[
    ("localhost-provider", "provider"),
    ("did-provider", "provider"),
    ("webspace-provider", "provider"),
    ("ipfs-provider", "provider"),
    ("site-provider", "provider"),
    ("tunnel-provider", "provider"),
    ("cloudflared", "external"),
    ("kubo", "external"),
    ("crosvm", "external"),
    ("vmlinux", "external"),
];

const PLATFORM_LAYERS: &[(&str, &str)] = &[
    ("Home", say!("cli.the_front_door_of_your_sovereign_local")),
    (
        "Apps",
        say!("cli.things_you_launch_from_home_such_as_chat_and"),
    ),
    ("ElastOS", say!("cli.the_trusted_local_host_that_runs_apps")),
    (
        say!("cli.connections"),
        say!("cli.the_network_between_elastos_homes_for_elastos"),
    ),
];

const SYSTEM_SERVICES: &[SystemServiceSpec] = &[
    SystemServiceSpec {
        name: say!("cli.local_world"),
        role: say!("cli.provides_rooted_localhost_spaces_such_as"),
        backing: &["localhost-provider"],
    },
    SystemServiceSpec {
        name: "Identity",
        role: say!("cli.provides_the_did_identity_of_this_home_and"),
        backing: &["did-provider"],
    },
    SystemServiceSpec {
        name: "WebSpaces",
        role: say!("cli.resolves_localhost_webspaces_into_dynamic"),
        backing: &["webspace-provider"],
    },
    SystemServiceSpec {
        name: say!("cli.content_exchange"),
        role: say!("cli.moves_shared_content_when_this_home_needs"),
        backing: &["ipfs-provider", "kubo"],
    },
    SystemServiceSpec {
        name: say!("cli.full_screen_apps"),
        role: say!("cli.supports_immersive_full_screen_app_capsules"),
        backing: &["crosvm", "vmlinux"],
    },
];

/// Core actions are built into the runtime binary. They are always visible.
const CORE_ACTIONS: &[ActionSpec] = &[
    ActionSpec {
        id: "identity-nickname-set",
        label: say!("cli.set_nickname"),
        description: say!("cli.set_the_did_backed_local_nickname_used_by"),
        args: &["identity", "nickname", "set"],
        core: true,
    },
    ActionSpec {
        id: "room-approve",
        label: say!("cli.approve_web_guest"),
        description: say!("cli.approve_the_next_pending_chat_join_request"),
        args: &[],
        core: false,
    },
    ActionSpec {
        id: "room-deny",
        label: say!("cli.deny_web_guest"),
        description: say!("cli.deny_the_next_pending_chat_join_request_from"),
        args: &[],
        core: false,
    },
    ActionSpec {
        id: "room-revoke-all",
        label: say!("cli.disconnect_browsers"),
        description: say!("cli.disconnect_all_active_web_guest_sessions_from"),
        args: &[],
        core: false,
    },
];

#[derive(Debug, Clone, Serialize, Deserialize)]
struct HomeSnapshot {
    version: String,
    user: String,
    nickname: Option<String>,
    did: Option<String>,
    session: HomeCliSessionStatus,
    data_dir: String,
    source: Option<SourceStatus>,
    runtime: RuntimeStatus,
    platform_layers: Vec<PlatformLayer>,
    system_services: Vec<SystemServiceStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    services: Option<serde_json::Value>,
    #[serde(default)]
    active_shell: serde_json::Value,
    #[serde(default)]
    targets: Vec<HomeTargetStatus>,
    #[serde(default)]
    room: RoomStatus,
    #[serde(default)]
    people: PeopleStatus,
    #[serde(default)]
    notifications: NotificationStatus,
    roots: Vec<RootStatus>,
    components: Vec<ComponentStatus>,
    cached_capsules: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    capsule_catalog: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    capsule_interfaces: Option<serde_json::Value>,
    command_groups: Vec<CommandGroup>,
    actions: Vec<ActionInfo>,
    #[serde(default)]
    notice: Option<String>,
    /// Set when the stored nickname exists but cannot be read. A storage error
    /// is not absence, so the summary names the failure instead of "not set".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    nickname_error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct HomeCliSessionStatus {
    mode: String,
    passkey_state: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct RoomStatus {
    #[serde(default)]
    room_slug: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    owner_did: Option<String>,
    #[serde(default)]
    current_key_epoch: u64,
    #[serde(default)]
    admin_count: usize,
    #[serde(default)]
    member_count: usize,
    #[serde(default)]
    active_member_count: usize,
    #[serde(default)]
    pending_invite_count: usize,
    #[serde(default)]
    allow_guest_invites: bool,
    #[serde(default)]
    allow_member_invites: bool,
    #[serde(default)]
    allow_members_to_host_guests: bool,
    #[serde(default)]
    local_runtime_did: Option<String>,
    #[serde(default)]
    local_runtime_role: Option<String>,
    #[serde(default)]
    canonical_hosted_guest_url: Option<String>,
    #[serde(default)]
    ephemeral_hosted_guest_url: Option<String>,
    #[serde(default)]
    browser_access_allowed: bool,
    #[serde(default)]
    browser_access_block_reason: Option<String>,
    #[serde(default)]
    pending_count: usize,
    #[serde(default)]
    active_session_count: usize,
    #[serde(default)]
    latest_request_name: Option<String>,
    #[serde(default)]
    latest_request_device: Option<String>,
    #[serde(default)]
    active_participants: Vec<RoomParticipantStatus>,
    #[serde(default)]
    pending_requests: Vec<RoomPendingRequestStatus>,
    #[serde(default)]
    active_sessions: Vec<RoomSessionStatus>,
    #[serde(default)]
    members: Vec<RoomMemberStatus>,
    #[serde(default)]
    pending_invites: Vec<RoomInviteStatus>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct RoomParticipantStatus {
    display_name: String,
    device_label: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct RoomPendingRequestStatus {
    request_id: String,
    display_name: String,
    device_label: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct RoomSessionStatus {
    session_id: String,
    display_name: String,
    device_label: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct RoomMemberStatus {
    member_did: String,
    role: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct RoomInviteStatus {
    invite_id: String,
    invited_did: String,
    role: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct PeopleStatus {
    #[serde(default)]
    schema: String,
    #[serde(default)]
    contact_count: usize,
    #[serde(default)]
    contacts: Vec<PeopleContactStatus>,
    #[serde(default)]
    service_offer_count: usize,
    #[serde(default)]
    service_offers: Vec<serde_json::Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct PeopleContactStatus {
    contact_id: String,
    #[serde(default)]
    display_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    handle: Option<String>,
    #[serde(default)]
    relationship: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    conversation_id: Option<String>,
    #[serde(default)]
    can_message: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    device_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    profile_card: Option<PeopleProfileCardStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_seen_at: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct PeopleProfileCardStatus {
    #[serde(default)]
    display_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    handle: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Default)]
struct HomeSummaryFactsProjection {
    #[serde(default)]
    runtime: Option<RuntimeStatus>,
    #[serde(default)]
    identity: Option<HomeIdentityProjection>,
    #[serde(default)]
    authority: Option<HomeAuthorityProjection>,
    #[serde(default)]
    active_shell: Option<serde_json::Value>,
    #[serde(default)]
    people: PeopleStatus,
    #[serde(default)]
    services: Option<serde_json::Value>,
    #[serde(default)]
    notifications: NotificationStatus,
    #[serde(default)]
    capsule_catalog: Option<serde_json::Value>,
    #[serde(default)]
    capsule_interfaces: Option<serde_json::Value>,
    #[serde(default)]
    targets: Vec<HomeTargetStatus>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct HomeIdentityProjection {
    #[serde(default)]
    profile_setup_display_name: Option<String>,
    #[serde(default)]
    profile: Option<HomeProfileProjection>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct HomeProfileProjection {
    #[serde(default)]
    display_name: String,
    #[serde(default)]
    handle: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct HomeAuthorityProjection {
    #[serde(default)]
    signed_in: bool,
    #[serde(default)]
    principal_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct HomeTargetStatus {
    target: String,
    title: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    route: String,
    #[serde(default)]
    attach_kind: String,
    #[serde(default)]
    role: String,
    #[serde(default)]
    target_kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    viewer: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    viewer_title: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct NotificationStatus {
    #[serde(default)]
    unread_count: usize,
    #[serde(default)]
    attention_count: usize,
    #[serde(default)]
    entries: Vec<NotificationEntryStatus>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct NotificationEntryStatus {
    id: String,
    source_app: String,
    kind: String,
    title: String,
    body: String,
    #[serde(default)]
    action_ref: Option<NotificationActionRefStatus>,
    #[serde(default)]
    read: bool,
    severity: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct NotificationActionRefStatus {
    app: String,
    action_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SourceStatus {
    name: String,
    channel: String,
    installed_version: String,
    gateway: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct RuntimeStatus {
    running: bool,
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    version: Option<String>,
    #[serde(default)]
    api_url: Option<String>,
    #[serde(default)]
    pid: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    peer_count: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    community: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ticket: Option<String>,
    #[serde(default)]
    running_capsules: Vec<String>,
    #[serde(default)]
    note: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PlatformLayer {
    name: String,
    role: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SystemServiceStatus {
    name: String,
    role: String,
    backing: String,
    state: String,
    ready: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct RootStatus {
    name: String,
    kind: String,
    uri: String,
    path: Option<String>,
    exists: bool,
    description: String,
    example: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ComponentStatus {
    name: String,
    kind: String,
    installed: bool,
    available: bool,
    source: String,
    installed_path: String,
    resolved_path: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CommandGroup {
    name: String,
    commands: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ActionInfo {
    id: String,
    label: String,
    description: String,
    command: String,
    ready: bool,
    reason: Option<String>,
}

#[derive(Clone, Copy)]
struct ActionSpec {
    id: &'static str,
    label: &'static str,
    description: &'static str,
    args: &'static [&'static str],
    /// Core actions are always visible. Extended actions are hidden when blocked.
    core: bool,
}

struct SystemServiceSpec {
    name: &'static str,
    role: &'static str,
    backing: &'static [&'static str],
}

#[derive(Debug, Clone)]
enum ActionReadiness {
    Ready,
    Blocked(String),
}

#[derive(Debug, Clone)]
struct HomeSession {
    uri_root: String,
    path: PathBuf,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct HomeIntent {
    action: String,
    #[serde(default)]
    invoke: Option<HomeInvokeIntent>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct HomeInvokeIntent {
    capsule: String,
    #[serde(rename = "interface")]
    interface_id: String,
    method: String,
    resource: String,
    #[serde(default)]
    input: serde_json::Value,
}

#[derive(Clone)]
struct SessionAccess {
    client: reqwest::Client,
    api_url: String,
    client_token: String,
}

struct SessionCleanup {
    path: PathBuf,
}

#[cfg(test)]
pub(crate) struct ScopedEnvVar {
    name: &'static str,
    previous: Option<OsString>,
}

struct LoggingSuppressionGuard {
    previous: bool,
}

#[derive(Debug, Clone, PartialEq)]
struct PeopleApiAction {
    path: String,
    body: serde_json::Value,
    success_message: &'static str,
}

impl Drop for SessionCleanup {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

#[cfg(test)]
impl ScopedEnvVar {
    pub(crate) fn set(name: &'static str, value: impl Into<OsString>) -> Self {
        let previous = std::env::var_os(name);
        let value: OsString = value.into();
        std::env::set_var(name, &value);
        Self { name, previous }
    }
}

#[cfg(test)]
impl Drop for ScopedEnvVar {
    fn drop(&mut self) {
        if let Some(value) = self.previous.take() {
            std::env::set_var(self.name, value);
        } else {
            std::env::remove_var(self.name);
        }
    }
}

impl LoggingSuppressionGuard {
    fn enter() -> Self {
        Self {
            previous: crate::set_logging_suppressed(true),
        }
    }
}

impl Drop for LoggingSuppressionGuard {
    fn drop(&mut self) {
        crate::set_logging_suppressed(self.previous);
    }
}

pub(crate) async fn run(status: bool, json: bool, cli_launch_token: bool) -> anyhow::Result<()> {
    if cli_launch_token {
        return elastos_server::api::gateway::run_exported_home_cli_launch_grant(
            &default_data_dir(),
        )
        .await;
    }
    let state = match status && !json {
        true => home_state_line(&default_data_dir()).await,
        false => String::new(),
    };
    let snapshot = gather_snapshot().await?;

    if json {
        let mut stdout = std::io::stdout().lock();
        let json = serde_json::to_string_pretty(&snapshot)?;
        if let Err(err) = writeln!(stdout, "{}", json) {
            if is_broken_pipe(&err) {
                return Ok(());
            }
            return Err(err.into());
        }
        return Ok(());
    }

    if status {
        let mut stdout = std::io::stdout().lock();
        let shown = writeln!(stdout, "{state}")
            .map_err(anyhow::Error::from)
            .and_then(|()| write_home_state_probe(&mut stdout, &snapshot));
        if let Err(err) = shown {
            if let Some(io_err) = err.downcast_ref::<std::io::Error>() {
                if is_broken_pipe(io_err) {
                    return Ok(());
                }
            }
            return Err(err);
        }
        return Ok(());
    }

    install_gateway_terminal_parent_watchdog();
    let data_dir = default_data_dir();
    let _logging_guard = LoggingSuppressionGuard::enter();
    runtime_control::use_terminal_home(&data_dir);
    let stay = |coords| {
        run_managed_dashboard(
            data_dir.clone(),
            coords,
            reqwest::RequestBuilder::send,
            dashboard_loop,
        )
    };
    let start = runtime_control::ensure_runtime_for_home(&data_dir);
    if !terminal_home(&data_dir, start, stay, window_closed()).await? {
        // The page can still wait for keys of a terminal that is gone.
        std::process::exit(0);
    }
    Ok(())
}

/// Resolves when the terminal window is closed or this process is asked to stop.
async fn window_closed() {
    #[cfg(unix)]
    if let Ok(mut stop) = elastos_server::stop_request::StopSignals::listen() {
        stop.recv().await;
        return;
    }
    std::future::pending().await
}

/// Home in a terminal, from its start until it is left. What this terminal
/// started for it ends with it. False when the window was closed meanwhile.
async fn terminal_home(
    data_dir: &Path,
    start: impl std::future::Future<Output = anyhow::Result<runtime_control::RuntimeCoords>>,
    stay: impl AsyncFnOnce(runtime_control::RuntimeCoords) -> anyhow::Result<()>,
    closed: impl std::future::Future<Output = ()>,
) -> anyhow::Result<bool> {
    let using = runtime_control::TerminalUse::begin(data_dir)?;
    tokio::pin!(closed);
    let coords = tokio::select! {
        coords = start => coords?,
        () = &mut closed => return Ok(false),
    };
    let left = tokio::select! {
        left = stay(coords.clone()) => left.map(|()| true),
        () = &mut closed => Ok(false),
    };
    let ended = using.end(data_dir, &coords).await;
    left.and_then(|open| ended.map(|()| open))
}

async fn run_managed_dashboard(
    data_dir: PathBuf,
    coords: runtime_control::RuntimeCoords,
    send: impl AsyncFnOnce(reqwest::RequestBuilder) -> reqwest::Result<reqwest::Response>,
    dashboard: impl AsyncFnOnce(
        PathBuf,
        runtime_control::RuntimeCoords,
        SessionAccess,
        HomeSession,
    ) -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    let client = elastos_server::tls_provider::reqwest_loopback_client_builder()
        .timeout(Duration::from_secs(5))
        .build()?;
    let shell = attach_status_shell_with(&client, &coords, send).await?;
    let session = create_session(&data_dir)?;
    let access = create_session_access(&client, &coords.api_url, &shell);
    let _cleanup = SessionCleanup {
        path: session.path.clone(),
    };
    dashboard(data_dir, coords, access, session).await
}

async fn dashboard_loop(
    data_dir: PathBuf,
    coords: runtime_control::RuntimeCoords,
    access: SessionAccess,
    session: HomeSession,
) -> anyhow::Result<()> {
    let mut notice = None;

    loop {
        let mut snapshot = gather_snapshot().await?;
        snapshot.notice = notice.take();
        write_snapshot(&access, &session, &snapshot).await?;
        clear_intent(&access, &session).await?;
        let updater_access = access.clone();
        let updater_session = session.clone();
        let updater_notice = snapshot.notice.clone();
        let (stop_tx, mut stop_rx) = watch::channel(false);
        let updater = tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = stop_rx.changed() => break,
                    _ = sleep(Duration::from_millis(300)) => {}
                }

                let mut next_snapshot = match gather_snapshot().await {
                    Ok(snapshot) => snapshot,
                    Err(_) => continue,
                };
                next_snapshot.notice = updater_notice.clone();
                let _ = write_snapshot(&updater_access, &updater_session, &next_snapshot).await;
            }
        });
        let capsule_result = run_home_capsule(&data_dir, &access, &session).await;
        let _ = stop_tx.send(true);
        let _ = updater.await;
        capsule_result?;

        let Some(intent) = read_intent(&access, &session).await? else {
            break Ok(());
        };

        match intent.action.as_str() {
            "quit" => {
                if gateway_owned_home_terminal()
                    && emit_gateway_home_terminal_host_intent("shell-switch:home-desk", &snapshot)?
                {
                    break Ok(());
                }
                break Ok(());
            }
            "refresh" => {
                notice = None;
            }
            "invoke" => {
                notice = Some(
                    match dispatch_home_cli_invoke_intent(&access, &data_dir, intent.invoke).await {
                        Ok(message) => message,
                        Err(err) => format!(say!("cli.invoke_failed_err"), err = err),
                    },
                );
            }
            action_id => {
                if emit_gateway_home_terminal_host_intent(action_id, &snapshot)? {
                    break Ok(());
                }
                notice = Some(match dispatch_action(action_id, &snapshot, &coords).await {
                    Ok(message) => {
                        let _ = elastos_server::notifications::mark_acted_for_action(
                            &default_data_dir(),
                            None,
                            action_id,
                        );
                        message
                    }
                    Err(err) => format!(say!("cli.action_failed_err"), err = err),
                });
            }
        }
    }
}

fn gateway_owned_home_terminal() -> bool {
    std::env::var_os(crate::runtime_control::GATEWAY_OWNED_HOME_TERMINAL_ENV).as_deref()
        == Some(std::ffi::OsStr::new("1"))
}

fn issue_capsule_launch_token(data_dir: &Path, app: &str) -> anyhow::Result<String> {
    if let Some(token) =
        elastos_server::api::gateway::issue_gateway_owned_home_cli_launch_token(data_dir, app)?
    {
        return Ok(token);
    }
    elastos_server::api::gateway::issue_local_runtime_home_launch_token(data_dir, app)
}

fn gateway_home_cli_api_url() -> Option<String> {
    if !gateway_owned_home_terminal() {
        return None;
    }
    std::env::var(elastos_server::api::gateway::HOME_CLI_GATEWAY_API_URL_ENV)
        .ok()
        .map(|value| value.trim().trim_end_matches('/').to_string())
        .filter(|value| !value.is_empty())
}

fn gather_active_shell_snapshot(data_dir: &Path) -> anyhow::Result<serde_json::Value> {
    if let Some(snapshot) =
        elastos_server::api::gateway::gateway_owned_home_cli_active_shell_snapshot(data_dir)?
    {
        return Ok(snapshot);
    }
    elastos_server::api::gateway::home_active_shell_snapshot(data_dir)
}

#[cfg(unix)]
fn install_gateway_terminal_parent_watchdog() {
    if !gateway_owned_home_terminal() {
        return;
    }
    let parent_pid = unsafe { libc::getppid() };
    if gateway_terminal_parent_lost(parent_pid, parent_pid) {
        std::process::exit(0);
    }
    std::thread::spawn(move || loop {
        std::thread::sleep(Duration::from_secs(1));
        let current_parent_pid = unsafe { libc::getppid() };
        if gateway_terminal_parent_lost(parent_pid, current_parent_pid)
            || gateway_terminal_parent_missing(parent_pid)
        {
            std::process::exit(0);
        }
    });
}

#[cfg(not(unix))]
fn install_gateway_terminal_parent_watchdog() {}

#[cfg(unix)]
fn gateway_terminal_parent_lost(
    original_parent_pid: libc::pid_t,
    current_parent_pid: libc::pid_t,
) -> bool {
    original_parent_pid <= 1 || current_parent_pid <= 1 || current_parent_pid != original_parent_pid
}

#[cfg(unix)]
fn gateway_terminal_parent_missing(parent_pid: libc::pid_t) -> bool {
    if parent_pid <= 1 {
        return true;
    }
    if unsafe { libc::kill(parent_pid, 0) } == 0 {
        return false;
    }
    io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
}

fn is_desktop_switch(action_id: &str) -> bool {
    matches!(
        action_id.strip_prefix("shell-switch:").map(str::trim),
        Some("home-desk" | "home-gui")
    )
}

fn terminal_desktop_target(snapshot: &HomeSnapshot) -> Option<&'static str> {
    let candidates = snapshot.active_shell["candidates"].as_array()?;
    ["home-desk", "home-gui"].into_iter().find(|name| {
        candidates
            .iter()
            .any(|candidate| candidate["name"] == *name && candidate["launchable"] == true)
    })
}

fn home_terminal_host_intent_for_action(
    action_id: &str,
    snapshot: &HomeSnapshot,
) -> Option<serde_json::Value> {
    if action_id == "auth-sign-out" {
        if snapshot.session.mode != "browser_pty" {
            return None;
        }
        return Some(serde_json::json!({
            "schema": "elastos.home.terminal-host-intent/v1",
            "action": "sign-out",
            "action_id": action_id,
            "target": "home",
        }));
    }

    if let Some(target) = action_id.strip_prefix("open-gui:").map(str::trim) {
        if target.is_empty() || target == HOME_CLI_CAPSULE_NAME {
            return None;
        }
        if !snapshot
            .actions
            .iter()
            .any(|action| action.ready && action.id == action_id)
        {
            return None;
        }
        return Some(serde_json::json!({
            "schema": "elastos.home.terminal-host-intent/v1",
            "action": "switch-shell-open-target",
            "action_id": action_id,
            "target": target,
        }));
    }

    if let Some(notification_id) = action_id
        .strip_prefix("inbox-review-notification:")
        .map(str::trim)
    {
        if notification_id.is_empty() || snapshot.session.mode != "browser_pty" {
            return None;
        }
        let inbox_target_available = snapshot
            .targets
            .iter()
            .any(|target| target.target == "inbox" && target.target_kind == "app");
        if !inbox_target_available || terminal_desktop_target(snapshot).is_none() {
            return None;
        }
        return Some(serde_json::json!({
            "schema": "elastos.home.terminal-host-intent/v1",
            "action": "switch-shell-open-target",
            "action_id": action_id,
            "target": "inbox",
        }));
    }

    if let Some(contact_id) = action_id.strip_prefix("people-message:").map(str::trim) {
        if snapshot.session.mode != "browser_pty" {
            return None;
        }
        let contact = snapshot
            .people
            .contacts
            .iter()
            .find(|contact| contact.contact_id == contact_id)?;
        let conversation_id = people_contact_conversation(contact)?;
        // home-cli.js forwards `switch-shell-open-target` to the Desktop, which
        // opens Chat at this direct conversation (the same query People sends).
        return Some(serde_json::json!({
            "schema": "elastos.home.terminal-host-intent/v1",
            "action": "switch-shell-open-target",
            "action_id": action_id,
            "target": "chat-room",
            "source": "people-contact",
            "contact_id": contact.contact_id,
            "query": { "conversation_id": conversation_id },
        }));
    }

    if !is_desktop_switch(action_id) {
        return None;
    }
    Some(serde_json::json!({
        "schema": "elastos.home.terminal-host-intent/v1",
        "action": "active-shell",
        "action_id": action_id,
        "target": terminal_desktop_target(snapshot).unwrap_or("home-desk"),
    }))
}

/// The direct Chat conversation of a contact that can be messaged.
fn people_contact_conversation(contact: &PeopleContactStatus) -> Option<&str> {
    if !contact.can_message {
        return None;
    }
    contact
        .conversation_id
        .as_deref()
        .map(str::trim)
        .filter(|id| !id.is_empty())
}

fn emit_gateway_home_terminal_host_intent(
    action_id: &str,
    snapshot: &HomeSnapshot,
) -> anyhow::Result<bool> {
    if !gateway_owned_home_terminal() {
        return Ok(false);
    }
    let Some(intent) = home_terminal_host_intent_for_action(action_id, snapshot) else {
        return Ok(false);
    };
    let payload = serde_json::to_string(&intent)?;
    print!(
        "{}{}{}",
        HOME_TERMINAL_HOST_INTENT_OSC_PREFIX, payload, HOME_TERMINAL_HOST_INTENT_OSC_SUFFIX
    );
    std::io::stdout().flush()?;
    Ok(true)
}

async fn dispatch_home_cli_invoke_intent(
    access: &SessionAccess,
    data_dir: &Path,
    invoke: Option<HomeInvokeIntent>,
) -> anyhow::Result<String> {
    let invoke = invoke.context("invoke intent missing payload")?;
    if invoke.resource.trim().is_empty() {
        anyhow::bail!("invoke intent is missing its Runtime resource binding");
    }
    let token = issue_capsule_launch_token(data_dir, &invoke.capsule)?;
    let request_id = home_cli_invoke_request_id();
    let principal = home_cli_invoke_principal(data_dir)?;
    let expected_binding = elastos_server::esp_binding::esp_request_binding(
        &request_id,
        &principal,
        &invoke.capsule,
        Some(&invoke.interface_id),
        &invoke.method,
        [invoke.resource.clone()],
        &invoke.input,
    );
    let api_url = gateway_home_cli_api_url().unwrap_or_else(|| access.api_url.clone());
    let url = format!(
        "{}/api/capsules/interfaces/invoke",
        api_url.trim_end_matches('/')
    );
    let response = access
        .client
        .post(url)
        .header("x-elastos-home-token", token)
        .json(&serde_json::json!({
            "request_id": request_id,
            "capsule": invoke.capsule,
            "interface": invoke.interface_id,
            "method": invoke.method,
            "input": invoke.input,
        }))
        .send()
        .await?;
    let status = response.status();
    let text = response.text().await.unwrap_or_default();
    let body = serde_json::from_str::<serde_json::Value>(&text).unwrap_or_else(|_| {
        serde_json::json!({
            "message": text,
        })
    });
    if !status.is_success() || body.get("status").and_then(|value| value.as_str()) == Some("error")
    {
        let message = body
            .get("message")
            .and_then(|value| value.as_str())
            .or_else(|| body.get("error").and_then(|value| value.as_str()))
            .unwrap_or(say!("cli.runtime_rejected_the_invoke_request"));
        let code = body
            .get("code")
            .and_then(|value| value.as_str())
            .unwrap_or(status.as_str());
        anyhow::bail!("{} {} {}: {}", invoke.capsule, invoke.method, code, message);
    }
    validate_home_cli_invoke_result(&body, &expected_binding)?;
    Ok(format_home_cli_invoke_notice(&body, &invoke))
}

fn home_cli_invoke_request_id() -> String {
    let mut bytes = [0u8; 16];
    rand::RngCore::fill_bytes(&mut rand::thread_rng(), &mut bytes);
    format!("home-cli-invoke-{}", hex::encode(bytes))
}

fn home_cli_invoke_principal(data_dir: &Path) -> anyhow::Result<String> {
    if gateway_owned_home_terminal() {
        return std::env::var(elastos_server::api::gateway::HOME_CLI_AUTH_CONTEXT_PRINCIPAL_ID_ENV)
            .map(|value| value.trim().to_string())
            .ok()
            .filter(|value| !value.is_empty())
            .context("browser Home CLI principal is unavailable");
    }
    let did = elastos_identity::runtime_did(data_dir)?;
    Ok(elastos_runtime::auth::PrincipalId::device_did(&did)
        .as_str()
        .to_string())
}

fn validate_home_cli_invoke_result(
    body: &serde_json::Value,
    expected: &elastos_server::esp_binding::EspRequestBinding,
) -> anyhow::Result<()> {
    if body.get("schema").and_then(serde_json::Value::as_str)
        != Some("elastos.capsules.invoke-result/v1")
        || body.get("status").and_then(serde_json::Value::as_str) != Some("ok")
    {
        anyhow::bail!(say!("cli.runtime_invoke_response_is_not_a_successful"));
    }
    let actual = body
        .get("request_binding")
        .cloned()
        .context(say!("cli.runtime_invoke_response_is_missing_its_exact"))?;
    let actual: elastos_server::esp_binding::EspRequestBinding = serde_json::from_value(actual)
        .context(say!("cli.runtime_invoke_response_has_an_invalid"))?;
    if &actual != expected
        || body.get("request_id").and_then(serde_json::Value::as_str)
            != Some(expected.request_id.as_str())
        || body.get("capsule").and_then(serde_json::Value::as_str)
            != Some(expected.capsule.as_str())
        || body.get("interface").and_then(serde_json::Value::as_str)
            != expected.interface.as_deref()
        || body.get("method").and_then(serde_json::Value::as_str) != Some(expected.method.as_str())
    {
        anyhow::bail!(say!("cli.runtime_invoke_response_does_not_match_the"));
    }
    if body.get("output").is_none() {
        anyhow::bail!(say!("cli.runtime_invoke_response_is_missing_its_bound"));
    }
    Ok(())
}

fn format_home_cli_invoke_notice(body: &serde_json::Value, invoke: &HomeInvokeIntent) -> String {
    let output = body.get("output").unwrap_or(&serde_json::Value::Null);
    let output_hint = output
        .get("target")
        .and_then(|value| value.as_str())
        .or_else(|| output.get("route").and_then(|value| value.as_str()))
        .map(|value| format!(" -> {value}"))
        .unwrap_or_default();
    format!(
        "invoke: Runtime confirmed {} {}{}",
        invoke.capsule, invoke.method, output_hint
    )
}

async fn gather_snapshot() -> anyhow::Result<HomeSnapshot> {
    let data_dir = default_data_dir();
    let gateway_owned = gateway_owned_home_terminal();
    let source = load_default_source(&data_dir)?;
    let local_runtime = gather_runtime_status(&data_dir).await;
    let home_summary_projection =
        gather_home_summary_projection(&data_dir, local_runtime.api_url.as_deref()).await?;
    gather_snapshot_from_parts(
        &data_dir,
        gateway_owned,
        source,
        local_runtime,
        home_summary_projection,
    )
    .await
}

async fn gather_snapshot_from_parts(
    data_dir: &Path,
    gateway_owned: bool,
    source: Option<SourceStatus>,
    local_runtime: RuntimeStatus,
    home_summary_projection: Option<HomeSummaryFactsProjection>,
) -> anyhow::Result<HomeSnapshot> {
    let session = gather_home_cli_session_status();
    let runtime = home_summary_projection
        .as_ref()
        .and_then(|projection| projection.runtime.clone())
        .unwrap_or(local_runtime);
    let capsule_catalog = home_summary_projection
        .as_ref()
        .and_then(|projection| projection.capsule_catalog.clone())
        .unwrap_or_else(|| elastos_server::api::gateway::capsule_catalog_snapshot(data_dir));
    let capsule_interfaces = if let Some(interfaces) = home_summary_projection
        .as_ref()
        .and_then(|projection| projection.capsule_interfaces.clone())
    {
        interfaces
    } else {
        gather_capsule_interface_snapshot(data_dir, runtime.api_url.as_deref()).await?
    };
    let people = home_summary_projection
        .as_ref()
        .map(|projection| projection.people.clone())
        .unwrap_or_default();
    if gateway_owned {
        require_gateway_owned_home_summary_authority(home_summary_projection.as_ref())?;
    }
    let active_shell = if gateway_owned {
        if let Some(active_shell) = home_summary_projection
            .as_ref()
            .and_then(|projection| projection.active_shell.clone())
        {
            active_shell
        } else {
            gather_active_shell_snapshot(data_dir)?
        }
    } else if let Some(active_shell) = home_summary_projection
        .as_ref()
        .and_then(|projection| projection.active_shell.clone())
    {
        active_shell
    } else {
        gather_active_shell_snapshot(data_dir)?
    };
    let room_summary = elastos_server::room_service::load_summary(data_dir).unwrap_or_default();
    let native_notification_summary = if home_summary_projection.is_some() {
        None
    } else {
        let _ = elastos_server::notifications::sync_room_notifications(data_dir, &room_summary);
        Some(elastos_server::notifications::load_summary(data_dir).unwrap_or_default())
    };
    let (nickname, nickname_error) = if gateway_owned {
        (
            required_projected_home_display_name(home_summary_projection.as_ref())?,
            None,
        )
    } else if let Some(display_name) = projected_home_display_name(home_summary_projection.as_ref())
    {
        (Some(display_name), None)
    } else {
        load_runtime_nickname(data_dir).await?
    };
    let did = if gateway_owned {
        Some(required_projected_home_identity(
            home_summary_projection.as_ref(),
        )?)
    } else {
        projected_home_identity(home_summary_projection.as_ref())
            .or_else(|| load_existing_did(data_dir))
    };
    let user = if gateway_owned {
        required_projected_home_user_label(home_summary_projection.as_ref())?
    } else {
        projected_home_user_label(home_summary_projection.as_ref()).unwrap_or_else(current_user)
    };

    let mut snapshot = HomeSnapshot {
        version: LOBBY_VERSION.to_string(),
        user,
        nickname,
        did,
        session,
        data_dir: data_dir.display().to_string(),
        source,
        runtime,
        platform_layers: gather_platform_layers(),
        system_services: Vec::new(),
        services: home_summary_projection
            .as_ref()
            .and_then(|projection| projection.services.clone())
            .or_else(|| {
                Some(elastos_server::api::gateway::home_services_snapshot(
                    data_dir,
                ))
            }),
        active_shell,
        targets: home_summary_projection
            .as_ref()
            .map(|projection| projection.targets.clone())
            .filter(|targets| !targets.is_empty())
            .unwrap_or_else(|| {
                serde_json::from_value(elastos_server::api::gateway::home_targets_snapshot(
                    data_dir,
                ))
                .unwrap_or_default()
            }),
        room: RoomStatus {
            room_slug: room_summary.room_slug,
            title: room_summary.room_control.title,
            owner_did: room_summary.room_control.owner_did,
            current_key_epoch: room_summary.room_control.current_key_epoch,
            admin_count: room_summary.room_control.admin_count,
            member_count: room_summary.room_control.member_count,
            active_member_count: room_summary.room_control.active_member_count,
            pending_invite_count: room_summary.room_control.pending_invites.len(),
            allow_guest_invites: room_summary.room_control.access_policy.allow_guest_invites,
            allow_member_invites: room_summary.room_control.access_policy.allow_member_invites,
            allow_members_to_host_guests: room_summary
                .room_control
                .access_policy
                .allow_members_to_host_guests,
            local_runtime_did: room_summary.local_runtime_did,
            local_runtime_role: room_summary.local_runtime_role.map(|role| {
                match role {
                    elastos_server::room_service::RoomRole::Owner => "owner",
                    elastos_server::room_service::RoomRole::Admin => "admin",
                    elastos_server::room_service::RoomRole::Member => "member",
                }
                .to_string()
            }),
            canonical_hosted_guest_url: room_summary.canonical_hosted_guest_url,
            ephemeral_hosted_guest_url: room_summary.ephemeral_hosted_guest_url,
            browser_access_allowed: room_summary.browser_access_allowed,
            browser_access_block_reason: room_summary.browser_access_block_reason,
            pending_count: room_summary.pending_count,
            active_session_count: room_summary.active_session_count,
            latest_request_name: room_summary.latest_request_name,
            latest_request_device: room_summary.latest_request_device,
            active_participants: room_summary
                .active_participants
                .into_iter()
                .map(|participant| RoomParticipantStatus {
                    display_name: participant.display_name,
                    device_label: participant.device_label,
                })
                .collect(),
            pending_requests: room_summary
                .pending_requests
                .into_iter()
                .map(|request| RoomPendingRequestStatus {
                    request_id: request.request_id,
                    display_name: request.display_name,
                    device_label: request.device_label,
                })
                .collect(),
            active_sessions: room_summary
                .active_sessions
                .into_iter()
                .map(|session| RoomSessionStatus {
                    session_id: session.session_id,
                    display_name: session.display_name,
                    device_label: session.device_label,
                })
                .collect(),
            members: room_summary
                .room_control
                .members
                .into_iter()
                .map(|member| RoomMemberStatus {
                    member_did: member.member_did,
                    role: match member.role {
                        elastos_server::room_service::RoomRole::Owner => "owner",
                        elastos_server::room_service::RoomRole::Admin => "admin",
                        elastos_server::room_service::RoomRole::Member => "member",
                    }
                    .to_string(),
                })
                .collect(),
            pending_invites: room_summary
                .room_control
                .pending_invites
                .into_iter()
                .map(|invite| RoomInviteStatus {
                    invite_id: invite.invite_id,
                    invited_did: invite.invited_did,
                    role: match invite.role {
                        elastos_server::room_service::RoomRole::Owner => "owner",
                        elastos_server::room_service::RoomRole::Admin => "admin",
                        elastos_server::room_service::RoomRole::Member => "member",
                    }
                    .to_string(),
                })
                .collect(),
        },
        people,
        notifications: home_summary_projection
            .as_ref()
            .map(|projection| projection.notifications.clone())
            .unwrap_or_else(|| {
                notification_status_from_summary(native_notification_summary.unwrap_or_default())
            }),
        roots: gather_roots(data_dir),
        components: gather_components(data_dir),
        cached_capsules: gather_cached_capsules(data_dir),
        capsule_catalog: Some(capsule_catalog),
        capsule_interfaces: Some(capsule_interfaces),
        command_groups: COMMAND_GROUPS
            .iter()
            .map(|(name, commands)| CommandGroup {
                name: (*name).to_string(),
                commands: commands.iter().map(|cmd| (*cmd).to_string()).collect(),
            })
            .collect(),
        actions: Vec::new(),
        notice: None,
        nickname_error,
    };

    snapshot.system_services = gather_system_services(&snapshot.components);
    snapshot.actions = CORE_ACTIONS
        .iter()
        .filter_map(|action| {
            let readiness = action_readiness(action.id, &snapshot);
            if !action.core && matches!(readiness, ActionReadiness::Blocked(_)) {
                return None;
            }
            Some(ActionInfo {
                id: action.id.to_string(),
                label: action.label.to_string(),
                description: action.description.to_string(),
                command: action_command(*action, &snapshot),
                ready: matches!(readiness, ActionReadiness::Ready),
                reason: match readiness {
                    ActionReadiness::Ready => None,
                    ActionReadiness::Blocked(reason) => Some(reason),
                },
            })
        })
        .collect();

    if let Some(catalog) = snapshot.capsule_catalog.as_ref() {
        snapshot.actions.extend(gather_capsule_actions(catalog));
    }
    snapshot.actions.extend(gather_room_actions(&snapshot));
    snapshot
        .actions
        .extend(gather_notification_host_actions(&snapshot));

    Ok(snapshot)
}

fn projected_home_display_name(projection: Option<&HomeSummaryFactsProjection>) -> Option<String> {
    projection
        .and_then(|projection| projection.identity.as_ref())
        .and_then(|identity| {
            identity
                .profile
                .as_ref()
                .map(|profile| profile.display_name.trim())
                .filter(|display_name| !display_name.is_empty())
                .map(str::to_string)
                .or_else(|| {
                    identity
                        .profile_setup_display_name
                        .as_deref()
                        .map(str::trim)
                        .filter(|display_name| !display_name.is_empty())
                        .map(str::to_string)
                })
        })
}

fn projected_home_identity(projection: Option<&HomeSummaryFactsProjection>) -> Option<String> {
    projection.and_then(|projection| {
        projection
            .identity
            .as_ref()
            .and_then(|identity| {
                identity
                    .profile
                    .as_ref()
                    .and_then(|profile| profile.handle.as_deref())
                    .map(str::trim)
                    .filter(|handle| !handle.is_empty())
                    .map(str::to_string)
            })
            .or_else(|| {
                projection
                    .authority
                    .as_ref()
                    .map(|authority| authority.principal_id.trim())
                    .filter(|principal_id| !principal_id.is_empty())
                    .map(str::to_string)
            })
    })
}

fn projected_home_user_label(projection: Option<&HomeSummaryFactsProjection>) -> Option<String> {
    projected_home_display_name(projection).or_else(|| {
        projection.and_then(|projection| {
            projection
                .authority
                .as_ref()
                .map(|authority| authority.principal_id.trim())
                .filter(|principal_id| !principal_id.is_empty())
                .map(str::to_string)
        })
    })
}

fn required_projected_home_display_name(
    projection: Option<&HomeSummaryFactsProjection>,
) -> anyhow::Result<Option<String>> {
    let Some(projection) = projection else {
        anyhow::bail!("gateway-owned Home CLI summary unavailable: missing Home summary facts");
    };
    if let Some(display_name) = projected_home_display_name(Some(projection)) {
        return Ok(Some(display_name));
    }
    if projection.identity.is_some() || projection.authority.is_some() {
        return Ok(None);
    }
    anyhow::bail!("gateway-owned Home CLI summary unavailable: missing identity projection");
}

fn required_projected_home_identity(
    projection: Option<&HomeSummaryFactsProjection>,
) -> anyhow::Result<String> {
    let Some(projection) = projection else {
        anyhow::bail!("gateway-owned Home CLI summary unavailable: missing Home summary facts");
    };
    projected_home_identity(Some(projection)).ok_or_else(|| {
        anyhow::anyhow!("gateway-owned Home CLI summary unavailable: missing identity projection")
    })
}

fn required_projected_home_user_label(
    projection: Option<&HomeSummaryFactsProjection>,
) -> anyhow::Result<String> {
    let Some(projection) = projection else {
        anyhow::bail!("gateway-owned Home CLI summary unavailable: missing Home summary facts");
    };
    projected_home_user_label(Some(projection)).ok_or_else(|| {
        anyhow::anyhow!("gateway-owned Home CLI summary unavailable: missing identity projection")
    })
}

fn require_gateway_owned_home_summary_authority(
    projection: Option<&HomeSummaryFactsProjection>,
) -> anyhow::Result<()> {
    let Some(projection) = projection else {
        anyhow::bail!("gateway-owned Home CLI summary unavailable: missing Home summary facts");
    };
    let expected_principal =
        std::env::var(elastos_server::api::gateway::HOME_CLI_AUTH_CONTEXT_PRINCIPAL_ID_ENV)
            .ok()
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
            .context("gateway-owned Home CLI summary unavailable: missing principal context")?;
    let actual_principal = projection
        .authority
        .as_ref()
        .filter(|authority| authority.signed_in)
        .map(|authority| authority.principal_id.trim())
        .filter(|principal_id| !principal_id.is_empty())
        .context("gateway-owned Home CLI summary unavailable: missing admitted authority")?;
    if actual_principal != expected_principal {
        anyhow::bail!("gateway-owned Home CLI summary unavailable: admitted principal mismatch");
    }
    Ok(())
}

fn notification_status_from_summary(
    summary: elastos_server::notifications::NotificationSummary,
) -> NotificationStatus {
    NotificationStatus {
        unread_count: summary.unread_count,
        attention_count: summary.attention_count,
        entries: summary
            .entries
            .into_iter()
            .map(|entry| NotificationEntryStatus {
                id: entry.id,
                source_app: entry.source_app,
                kind: entry.kind,
                title: entry.title,
                body: entry.body,
                action_ref: entry
                    .action_ref
                    .map(|action_ref| NotificationActionRefStatus {
                        app: action_ref.app,
                        action_id: action_ref.action_id,
                    }),
                read: entry.read,
                severity: match entry.severity {
                    elastos_server::notifications::NotificationSeverity::Info => "info",
                    elastos_server::notifications::NotificationSeverity::Attention => "attention",
                    elastos_server::notifications::NotificationSeverity::Critical => "critical",
                }
                .to_string(),
            })
            .collect(),
    }
}

fn gather_notification_host_actions(snapshot: &HomeSnapshot) -> Vec<ActionInfo> {
    let mut actions = Vec::new();
    for entry in &snapshot.notifications.entries {
        let Some(action_ref) = entry.action_ref.as_ref() else {
            continue;
        };
        let action_id = action_ref.action_id.trim();
        let Some(target) = action_id.strip_prefix("open-gui:").map(str::trim) else {
            continue;
        };
        if target.is_empty()
            || target == HOME_CLI_CAPSULE_NAME
            || snapshot.actions.iter().any(|action| action.id == action_id)
            || actions
                .iter()
                .any(|action: &ActionInfo| action.id == action_id)
        {
            continue;
        }
        let title = home_target_title(target);
        actions.push(ActionInfo {
            id: action_id.to_string(),
            label: format!(say!("cli.open_title"), title = title),
            description: format!(
                say!("cli.open_title_to_handle_this_trusted_home"),
                title = title
            ),
            command: format!("home: open {title}"),
            ready: true,
            reason: None,
        });
    }
    actions
}

fn home_target_title(target: &str) -> String {
    target
        .split(['-', '_'])
        .filter(|part| !part.is_empty())
        .map(|part| {
            let mut chars = part.chars();
            match chars.next() {
                Some(first) => first.to_uppercase().chain(chars).collect::<String>(),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn gather_home_cli_session_status() -> HomeCliSessionStatus {
    if gateway_owned_home_terminal() {
        let data_dir = default_data_dir();
        let passkey_state =
            if elastos_server::api::gateway::gateway_owned_home_cli_authority_available(&data_dir) {
                "launch-token authorized browser Home session"
            } else {
                "browser Home terminal missing launch authority"
            };
        HomeCliSessionStatus {
            mode: "browser_pty".to_string(),
            passkey_state: passkey_state.to_string(),
        }
    } else {
        HomeCliSessionStatus {
            mode: "native_terminal".to_string(),
            passkey_state: "local operator session; no browser passkey active".to_string(),
        }
    }
}

fn create_session(data_dir: &Path) -> anyhow::Result<HomeSession> {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    let id = format!("{}-{}", std::process::id(), stamp);
    let local_root = format!("{}/{}", HOME_SESSION_ROOT, id);
    let uri_root = format!("localhost://{}", local_root);
    let path = data_dir
        .join("Local")
        .join("Shared")
        .join("Home")
        .join("sessions")
        .join(&id);
    fs::create_dir_all(&path)?;

    Ok(HomeSession { uri_root, path })
}

fn create_session_access(client: &reqwest::Client, api_url: &str, shell: &str) -> SessionAccess {
    SessionAccess {
        client: client.clone(),
        api_url: api_url.into(),
        client_token: shell.into(),
    }
}

async fn write_snapshot(
    access: &SessionAccess,
    session: &HomeSession,
    snapshot: &HomeSnapshot,
) -> anyhow::Result<()> {
    // Runtime takes two megabytes in one request, and a byte is up to four there.
    const MOST: usize = 500_000;
    let mut data = serde_json::to_vec(snapshot)?;
    // It grows with the apps: 340,000 with those of a release. So the details go
    // first, then the list, and what this release leaves out is always said.
    if data.len() > MOST {
        let mut short = snapshot.clone();
        short.capsule_interfaces = None;
        data = serde_json::to_vec(&short)?;
        if data.len() > MOST {
            let all = short.capsule_catalog.take();
            short.capsule_catalog = all.map(|all| serde_json::json!({"policy": all["policy"]}));
            data = serde_json::to_vec(&short)?;
        }
    }
    write_localhost_file(
        access,
        &format!("{}/snapshot.json", session.uri_root.trim_end_matches('/')),
        data,
    )
    .await?;
    Ok(())
}

/// Consumes the renderer's intent by overwriting it with an empty file. The
/// session only holds read and write authority, so deleting would be refused.
async fn clear_intent(access: &SessionAccess, session: &HomeSession) -> anyhow::Result<()> {
    let path = format!("{}/intent.json", session.uri_root.trim_end_matches('/'));
    if !localhost_exists(access, &path).await? {
        return Ok(());
    }
    write_localhost_file(access, &path, Vec::new()).await
}

async fn read_intent(
    access: &SessionAccess,
    session: &HomeSession,
) -> anyhow::Result<Option<HomeIntent>> {
    let path = format!("{}/intent.json", session.uri_root.trim_end_matches('/'));
    if !localhost_exists(access, &path).await? {
        return Ok(None);
    }
    let data = read_localhost_file(access, &path).await?;
    if data.iter().all(u8::is_ascii_whitespace) {
        return Ok(None);
    }
    let intent: HomeIntent = serde_json::from_slice(&data)?;
    Ok(Some(intent))
}

// Keep the attach bearer in Home. The renderer can only read its snapshot
// and write its intent, even if it asks for another provider or path.
async fn run_home_capsule(
    data_dir: &Path,
    access: &SessionAccess,
    session: &HomeSession,
) -> anyhow::Result<()> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}", listener.local_addr()?);
    let token = hex::encode(rand::random::<[u8; 32]>());
    let app = renderer_router(access.clone(), session.uri_root.clone(), &token);
    let (dir, session) = (data_dir.to_owned(), session.clone());
    tokio::select! {
        result = async { axum::serve(listener, app).await } => result.context(say!("cli.home_renderer_connection_ended")),
        result = tokio::task::spawn_blocking(move || run_home_cli_renderer(&dir, &url, &token, &session)) => result?,
    }
}

fn renderer_router(access: SessionAccess, root: String, token: &str) -> axum::Router {
    use axum::{
        extract::{Path as Op, State},
        http::{HeaderMap, StatusCode},
        routing::post,
        Json, Router,
    };
    use serde_json::Value;
    type Bridge = (SessionAccess, String, String);
    async fn renderer_io(
        State((access, root, bearer)): State<Bridge>,
        Op(op): Op<String>,
        headers: HeaderMap,
        Json(body): Json<Value>,
    ) -> Result<Json<Value>, StatusCode> {
        if headers.get("authorization").and_then(|h| h.to_str().ok()) != Some(&bearer) {
            return Err(StatusCode::UNAUTHORIZED);
        }
        let path = match op.as_str() {
            "read" => format!("{root}/snapshot.json"),
            "write" => format!("{root}/intent.json"),
            _ => return Err(StatusCode::FORBIDDEN),
        };
        if body["path"] != path {
            return Err(StatusCode::FORBIDDEN);
        }
        // Read must not carry write fields. localhost-provider rejects them.
        let request = if op == "read" {
            serde_json::json!({
                "path": path,
                "encoding": "utf8",
            })
        } else {
            serde_json::json!({
                "path": path,
                "content": body["content"],
                "append": false,
            })
        };
        let (api, shell) = (&access.api_url, &access.client_token);
        provider_call(&access.client, api, shell, "localhost", &op, &request)
            .await
            .map(Json)
            .map_err(|_| StatusCode::BAD_GATEWAY)
    }
    Router::new()
        .route("/api/provider/localhost/:op", post(renderer_io))
        .with_state((access, root, format!("Bearer {token}")))
}

fn run_home_cli_renderer(
    data_dir: &Path,
    api_url: &str,
    client_token: &str,
    session: &HomeSession,
) -> anyhow::Result<()> {
    let renderer = resolve_home_cli_renderer_program(data_dir)?;
    let prepared =
        crate::setup::verify_installed_component_start(data_dir, HOME_CLI_CAPSULE_NAME, &renderer)?;
    let mut command = confined_home_cli_command(data_dir, &prepared)?;
    command
        .arg(&session.uri_root)
        .env("ELASTOS_API", api_url)
        .env("ELASTOS_TOKEN", client_token);
    let status = command
        .status()
        .with_context(|| format!("failed to start Home CLI renderer {}", renderer.display()))?;
    if !status.success() {
        anyhow::bail!(
            say!("cli.home_cli_renderer_exited_with_status"),
            status = status
        );
    }
    Ok(())
}

/// The renderer reads its session over the local API. It gets that, the
/// owner's terminal and no Home folder.
#[cfg(unix)]
fn confined_home_cli_command(
    data_dir: &Path,
    prepared: &crate::setup::verified_executable::VerifiedExecutable,
) -> anyhow::Result<Command> {
    use elastos_runtime::provider::{FencePlan, HelperGrants};
    let plan = FencePlan::helper(
        Some(data_dir),
        HelperGrants {
            loopback: true,
            terminal: controlling_terminal(),
            ..HelperGrants::default()
        },
    )
    .map_err(anyhow::Error::msg)?;
    let mut command = prepared.confined_command(plan)?;
    for name in [
        "TERM",
        "LANG",
        "LC_ALL",
        "LC_CTYPE",
        "COLORTERM",
        "NO_COLOR",
        "ELASTOS_HOME_TUI",
        "ELASTOS_TERM_COLS",
        "ELASTOS_TERM_ROWS",
    ] {
        if let Some(value) = std::env::var_os(name) {
            command.env(name, value);
        }
    }
    Ok(command)
}

#[cfg(windows)]
fn confined_home_cli_command(
    _data_dir: &Path,
    _prepared: &crate::setup::verified_executable::VerifiedExecutable,
) -> anyhow::Result<Command> {
    anyhow::bail!(say!("cli.home_cli_is_refused_windows_has_no_confined"))
}

/// The device behind this command's own standard input, when it is a terminal.
#[cfg(unix)]
fn controlling_terminal() -> Option<PathBuf> {
    use std::os::unix::ffi::OsStrExt;
    let mut name = [0 as libc::c_char; 1024];
    if unsafe { libc::ttyname_r(libc::STDIN_FILENO, name.as_mut_ptr(), name.len()) } != 0 {
        return None;
    }
    let name = unsafe { std::ffi::CStr::from_ptr(name.as_ptr()) };
    Some(PathBuf::from(std::ffi::OsStr::from_bytes(name.to_bytes())))
}

fn resolve_home_cli_renderer_program(data_dir: &Path) -> anyhow::Result<PathBuf> {
    let installed = data_dir
        .join("capsules")
        .join(HOME_CLI_CAPSULE_NAME)
        .join("bin")
        .join(HOME_CLI_CAPSULE_NAME);
    let metadata = fs::symlink_metadata(&installed).with_context(|| {
        format!(
            say!("cli.home_is_incomplete_run_the_installer_again_to"),
            installed = installed.display()
        )
    })?;
    if !metadata.is_file() {
        anyhow::bail!(
            say!("cli.home_cli_native_renderer_must_be_a_regular"),
            installed = installed.display()
        );
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if metadata.permissions().mode() & 0o111 == 0 {
            anyhow::bail!(
                say!("cli.home_cli_native_renderer_is_not_executable"),
                installed = installed.display()
            );
        }
    }
    // exec can interpret an unrecognized executable as a shell script. Home
    // runs only the target-native renderer delivered inside its capsule.
    use std::io::Read as _;
    let mut header = [0u8; 64];
    fs::File::open(&installed)?
        .read_exact(&mut header)
        .with_context(|| {
            format!(
                say!("cli.home_cli_renderer_is_an_invalid_native"),
                installed = installed.display()
            )
        })?;
    let native = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", arch @ ("x86_64" | "aarch64")) => {
            header[..7] == *b"\x7fELF\x02\x01\x01"
                && matches!(u16::from_le_bytes([header[16], header[17]]), 2 | 3)
                && u16::from_le_bytes([header[18], header[19]])
                    == if arch == "aarch64" { 183 } else { 62 }
        }
        ("macos", arch @ ("x86_64" | "aarch64")) => {
            header[..4] == [0xcf, 0xfa, 0xed, 0xfe]
                && u32::from_le_bytes(header[4..8].try_into().unwrap())
                    == if arch == "aarch64" {
                        0x100000c
                    } else {
                        0x1000007
                    }
                && u32::from_le_bytes(header[12..16].try_into().unwrap()) == 2
        }
        _ => false,
    };
    if !native {
        anyhow::bail!(
            say!("cli.home_cli_renderer_is_an_invalid_native"),
            installed = installed.display()
        );
    }
    Ok(installed)
}

async fn dispatch_action(
    action_id: &str,
    snapshot: &HomeSnapshot,
    coords: &runtime_control::RuntimeCoords,
) -> anyhow::Result<String> {
    // Handle dynamically discovered capsule actions.
    if let Some(capsule_name) = action_id.strip_prefix("capsule-") {
        return dispatch_capsule_action(capsule_name, snapshot).await;
    }
    if is_desktop_switch(action_id) {
        return Ok(say!("cli.shell_switch_needs_the_browser_home_host_open").to_string());
    }
    if action_id.starts_with("people-") {
        return dispatch_people_action(action_id, snapshot, coords).await;
    }
    let home = default_data_dir();
    if let Some(id) = action_id.strip_prefix("notification-read:") {
        return match elastos_server::notifications::mark_read(&home, None, true, id, None)? {
            true => Ok(say!("cli.marked_inbox_entry_read").to_string()),
            false => Ok(say!("cli.that_inbox_entry_was_already_read_or_is_no").to_string()),
        };
    }
    if let Some(id) = action_id.strip_prefix("notification-dismiss:") {
        return match elastos_server::notifications::dismiss(&home, None, true, id, None)? {
            true => Ok(say!("cli.dismissed_inbox_entry").to_string()),
            false => Ok(say!("cli.that_inbox_entry_is_already_gone").to_string()),
        };
    }
    if let Some(request_id) = action_id.strip_prefix("room-approve-request:") {
        return match elastos_server::room_service::approve_request(&default_data_dir(), request_id)?
        {
            Some(outcome) => Ok(format!(
                say!("cli.approved_chat_web_guest_access_for_display"),
                display_name = outcome.display_name,
                device_label = outcome.device_label
            )),
            None => Ok(elastos_server::api::gateway::QUESTION_OVER.to_string()),
        };
    }
    if let Some(request_id) = action_id.strip_prefix("room-deny-request:") {
        return match elastos_server::room_service::deny_request(
            &default_data_dir(),
            request_id,
            "Denied in Home",
        )? {
            Some(outcome) => Ok(format!(
                say!("cli.denied_chat_web_guest_access_for_display_name"),
                display_name = outcome.display_name,
                device_label = outcome.device_label
            )),
            None => Ok(elastos_server::api::gateway::QUESTION_OVER.to_string()),
        };
    }
    if let Some(session_id) = action_id.strip_prefix("room-revoke-session:") {
        return match elastos_server::room_service::revoke_guest_session_by_id(
            &default_data_dir(),
            session_id,
        )? {
            Some(outcome) => Ok(format!(
                say!("cli.disconnected_chat_web_guest_session_for"),
                display_name = outcome.display_name,
                device_label = outcome.device_label
            )),
            None => Ok(say!("cli.that_chat_web_guest_session_is_already_gone").to_string()),
        };
    }
    if action_id == "room-policy-toggle-guests" {
        let actor_did = require_room_admin_actor(snapshot)?;
        let updated = elastos_server::room_service::update_room_access_policy(
            &default_data_dir(),
            elastos_server::room_service::RoomAccessPolicyUpdateInput {
                actor_did,
                allow_guest_invites: !snapshot.room.allow_guest_invites,
                allow_member_invites: snapshot.room.allow_member_invites,
                allow_members_to_host_guests: snapshot.room.allow_members_to_host_guests,
            },
        )?;
        return Ok(if updated.allow_guest_invites {
            say!("cli.opened_public_chat_join_requests").to_string()
        } else {
            say!("cli.closed_public_chat_join_requests").to_string()
        });
    }
    if action_id == "room-policy-toggle-members" {
        let actor_did = require_room_admin_actor(snapshot)?;
        let updated = elastos_server::room_service::update_room_access_policy(
            &default_data_dir(),
            elastos_server::room_service::RoomAccessPolicyUpdateInput {
                actor_did,
                allow_guest_invites: snapshot.room.allow_guest_invites,
                allow_member_invites: !snapshot.room.allow_member_invites,
                allow_members_to_host_guests: snapshot.room.allow_members_to_host_guests,
            },
        )?;
        return Ok(if updated.allow_member_invites {
            say!("cli.opened_elastos_user_invites_for_chat").to_string()
        } else {
            say!("cli.closed_elastos_user_invites_for_chat").to_string()
        });
    }
    if action_id == "room-policy-toggle-member-hosts" {
        let actor_did = require_room_admin_actor(snapshot)?;
        let updated = elastos_server::room_service::update_room_access_policy(
            &default_data_dir(),
            elastos_server::room_service::RoomAccessPolicyUpdateInput {
                actor_did,
                allow_guest_invites: snapshot.room.allow_guest_invites,
                allow_member_invites: snapshot.room.allow_member_invites,
                allow_members_to_host_guests: !snapshot.room.allow_members_to_host_guests,
            },
        )?;
        return Ok(if updated.allow_members_to_host_guests {
            say!("cli.allowed_trusted_elastos_users_to_approve_web").to_string()
        } else {
            say!("cli.restricted_web_guest_approvals_to").to_string()
        });
    }

    let Some(action) = action_spec(action_id) else {
        anyhow::bail!(
            say!("cli.unknown_home_action_action_id"),
            action_id = action_id
        );
    };

    match action_readiness(action_id, snapshot) {
        ActionReadiness::Ready => run_action(action, snapshot).await,
        ActionReadiness::Blocked(reason) => Ok(format!("{} unavailable: {}", action.label, reason)),
    }
}

async fn dispatch_people_action(
    action_id: &str,
    snapshot: &HomeSnapshot,
    coords: &runtime_control::RuntimeCoords,
) -> anyhow::Result<String> {
    if let Some(action) = people_api_action(action_id) {
        let action = action?;
        people_api_post(coords, &action.path, action.body).await?;
        return Ok(action.success_message.to_string());
    }
    if let Some(contact_id) = action_id.strip_prefix("people-message:") {
        let contact = snapshot
            .people
            .contacts
            .iter()
            .find(|contact| contact.contact_id == contact_id)
            .ok_or_else(|| anyhow::anyhow!(say!("cli.people_contact_is_no_longer_available")))?;
        if !contact.can_message {
            anyhow::bail!(say!("cli.people_contact_is_not_message_ready_yet"));
        }
        if people_contact_conversation(contact).is_none() {
            anyhow::bail!(say!("cli.people_contact_has_no_message_route_in_the"));
        }
        let label = people_contact_display_name(contact, "contact");
        return Ok(format!(
            say!("cli.open_chat_on_the_desktop_to_message_label"),
            label = label
        ));
    }
    anyhow::bail!(
        say!("cli.unknown_people_action_action_id"),
        action_id = action_id
    )
}

fn people_api_action(action_id: &str) -> Option<anyhow::Result<PeopleApiAction>> {
    if let Some(contact_id) = action_id.strip_prefix("people-remove-contact:") {
        if contact_id.trim().is_empty() {
            return Some(Err(anyhow::anyhow!(say!(
                "cli.people_contact_id_is_missing"
            ))));
        }
        return Some(Ok(PeopleApiAction {
            path: "/api/apps/people/contacts/remove".to_string(),
            body: serde_json::json!({ "contact_id": contact_id }),
            success_message: say!("cli.removed_from_people"),
        }));
    }
    None
}

async fn people_api_post(
    coords: &runtime_control::RuntimeCoords,
    path: &str,
    body: serde_json::Value,
) -> anyhow::Result<serde_json::Value> {
    let data_dir = default_data_dir();
    let token = issue_capsule_launch_token(&data_dir, PEOPLE_CAPSULE_NAME)?;
    let api_url = gateway_home_cli_api_url().unwrap_or_else(|| coords.api_url.clone());
    let client = elastos_server::tls_provider::reqwest_loopback_client_builder()
        .timeout(Duration::from_secs(5))
        .build()?;
    let url = format!(
        "{}/{}",
        api_url.trim_end_matches('/'),
        path.trim_start_matches('/')
    );
    let response = client
        .post(url)
        .header("x-elastos-home-token", token)
        .json(&body)
        .send()
        .await?;
    let status = response.status();
    let text = response.text().await.unwrap_or_default();
    if !status.is_success() {
        anyhow::bail!(
            say!("cli.runtime_people_route_failed_with_as_u16_text"),
            as_u16 = status.as_u16(),
            text = text
        );
    }
    Ok(serde_json::from_str(&text).unwrap_or_else(|_| serde_json::json!({ "message": text })))
}

fn people_contact_display_name(contact: &PeopleContactStatus, fallback: &str) -> String {
    let profile = contact.profile_card.as_ref();
    let display_name = profile
        .map(|profile| profile.display_name.as_str())
        .unwrap_or("")
        .trim();
    if !display_name.is_empty() && display_name != "ElastOS user" {
        return display_name.to_string();
    }
    let direct = contact.display_name.trim();
    if !direct.is_empty() && direct != "ElastOS user" {
        return direct.to_string();
    }
    profile
        .and_then(|profile| profile.handle.as_deref())
        .or(contact.handle.as_deref())
        .or(contact.device_label.as_deref())
        .filter(|value| !value.trim().is_empty())
        .unwrap_or(fallback)
        .to_string()
}

async fn dispatch_capsule_action(
    capsule_name: &str,
    snapshot: &HomeSnapshot,
) -> anyhow::Result<String> {
    if capsule_name == HOME_CLI_CAPSULE_NAME {
        return Ok(say!("cli.home_cli_is_already_active").to_string());
    }
    let Some(capsule) = snapshot
        .capsule_catalog
        .as_ref()
        .and_then(|catalog| capsule_catalog_entry(catalog, capsule_name))
    else {
        anyhow::bail!(
            say!("cli.capsule_capsule_name_is_not_installed"),
            capsule_name = capsule_name
        );
    };
    if !catalog_capsule_has_cli_projection(capsule) {
        anyhow::bail!(
            say!("cli.capsule_capsule_name_is_not_a_home_cli_launch"),
            capsule_name = capsule_name
        );
    }
    run_capsule_action(Path::new(&snapshot.data_dir), capsule_name).await
}

fn action_spec(action_id: &str) -> Option<ActionSpec> {
    CORE_ACTIONS
        .iter()
        .copied()
        .find(|action| action.id == action_id)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ActionLaunch {
    External(&'static [&'static str]),
    ManagedIdentityNicknameSet,
    ManagedRoomApprove,
    ManagedRoomDeny,
    ManagedRoomRevokeAll,
}

async fn run_action(action: ActionSpec, snapshot: &HomeSnapshot) -> anyhow::Result<String> {
    match action_launch(action, snapshot) {
        ActionLaunch::ManagedIdentityNicknameSet => {
            let nickname =
                crate::identity_cmd::set_local_nickname(&default_data_dir(), None).await?;
            Ok(format!(
                say!("cli.saved_did_nickname_as_nickname_you_are_back"),
                nickname = nickname
            ))
        }
        ActionLaunch::ManagedRoomApprove => {
            match elastos_server::room_service::approve_next_request(&default_data_dir())? {
                Some(outcome) => Ok(format!(
                    say!("cli.approved_chat_web_guest_access_for_display"),
                    display_name = outcome.display_name,
                    device_label = outcome.device_label
                )),
                None => Ok(say!("cli.no_pending_chat_web_guest_requests").to_string()),
            }
        }
        ActionLaunch::ManagedRoomDeny => {
            match elastos_server::room_service::deny_next_request(
                &default_data_dir(),
                "Denied in Home",
            )? {
                Some(outcome) => Ok(format!(
                    say!("cli.denied_chat_web_guest_access_for_display_name"),
                    display_name = outcome.display_name,
                    device_label = outcome.device_label
                )),
                None => Ok(say!("cli.no_pending_chat_web_guest_requests").to_string()),
            }
        }
        ActionLaunch::ManagedRoomRevokeAll => {
            match elastos_server::room_service::revoke_all_sessions(&default_data_dir())? {
                Some(outcome) => {
                    let detail = outcome
                        .revoked_participants
                        .iter()
                        .map(|participant| {
                            format!(
                                "{} on {}",
                                participant.display_name, participant.device_label
                            )
                        })
                        .collect::<Vec<_>>()
                        .join(", ");
                    Ok(format!(
                        say!("cli.disconnected_revoked_count_chat_web_guest"),
                        revoked_count = outcome.revoked_count,
                        detail = detail
                    ))
                }
                None => Ok(say!("cli.no_active_chat_web_guest_sessions").to_string()),
            }
        }
        ActionLaunch::External(args) => {
            let admitted =
                elastos_server::binaries::checked_running_runtime(Path::new(&snapshot.data_dir))?;
            let prepared = admitted.prepare()?;
            let mut command = Command::new(prepared.exec_path());
            command
                .args(args)
                .envs(runtime_control::terminal_home_environment())
                .env("ELASTOS_PARENT_SURFACE", "home");
            prepared.attach_std(&mut command, false)?;
            let status = command.status()?;
            let exit = status
                .code()
                .map(|code| code.to_string())
                .unwrap_or_else(|| "signal".to_string());
            if status.success() {
                Ok(format!(
                    say!("cli.returned_home_from_label"),
                    label = action.label
                ))
            } else {
                Ok(format!(
                    say!("cli.label_ended_with_exit_exit_you_are_back_at"),
                    label = action.label,
                    exit = exit
                ))
            }
        }
    }
}

/// Launch a dynamically discovered capsule by name.
async fn run_capsule_action(data_dir: &Path, capsule_name: &str) -> anyhow::Result<String> {
    let admitted = elastos_server::binaries::checked_running_runtime(data_dir)?;
    let prepared = admitted.prepare()?;
    let mut command = Command::new(prepared.exec_path());
    command
        .args([
            "capsule",
            capsule_name,
            "--lifecycle",
            "interactive",
            "--interactive",
        ])
        .envs(runtime_control::terminal_home_environment())
        .env("ELASTOS_PARENT_SURFACE", "home");
    prepared.attach_std(&mut command, false)?;
    let status = command.status()?;
    if status.success() {
        Ok(format!(
            say!("cli.returned_home_from_capsule_name"),
            capsule_name = capsule_name
        ))
    } else {
        let exit = status
            .code()
            .map(|code| code.to_string())
            .unwrap_or_else(|| "signal".to_string());
        anyhow::bail!(
            say!("cli.capsule_name_ended_with_exit_exit_you_are"),
            capsule_name = capsule_name,
            exit = exit
        )
    }
}

fn capsule_catalog_entry<'a>(
    catalog: &'a serde_json::Value,
    capsule_name: &str,
) -> Option<&'a serde_json::Value> {
    catalog
        .get("capsules")?
        .as_array()?
        .iter()
        .find(|capsule| capsule.get("name").and_then(|name| name.as_str()) == Some(capsule_name))
}

fn catalog_capsule_has_cli_projection(capsule: &serde_json::Value) -> bool {
    matches!(
        capsule.get("role").and_then(|role| role.as_str()),
        Some("app" | "viewer" | "content")
    ) && capsule
        .get("projection")
        .and_then(|projection| projection.get("cli"))
        .and_then(|cli| cli.get("state"))
        .and_then(|state| state.as_str())
        == Some("available")
}

fn action_launch(action: ActionSpec, snapshot: &HomeSnapshot) -> ActionLaunch {
    action_launch_with_kvm(action, snapshot, kvm_supported())
}

fn kvm_supported() -> bool {
    #[cfg(unix)]
    {
        elastos_crosvm::is_supported()
    }
    #[cfg(windows)]
    {
        false
    }
}

fn action_launch_with_kvm(
    action: ActionSpec,
    snapshot: &HomeSnapshot,
    kvm_supported: bool,
) -> ActionLaunch {
    if action.id == "identity-nickname-set" {
        ActionLaunch::ManagedIdentityNicknameSet
    } else if action.id == "room-approve" {
        let _ = (snapshot, kvm_supported);
        ActionLaunch::ManagedRoomApprove
    } else if action.id == "room-deny" {
        let _ = (snapshot, kvm_supported);
        ActionLaunch::ManagedRoomDeny
    } else if action.id == "room-revoke-all" {
        let _ = (snapshot, kvm_supported);
        ActionLaunch::ManagedRoomRevokeAll
    } else {
        ActionLaunch::External(action.args)
    }
}

fn action_args_with_kvm(
    action: ActionSpec,
    snapshot: &HomeSnapshot,
    kvm_supported: bool,
) -> &'static [&'static str] {
    let _ = (snapshot, kvm_supported);
    action.args
}

fn action_command(action: ActionSpec, snapshot: &HomeSnapshot) -> String {
    action_command_with_kvm(action, snapshot, kvm_supported())
}

fn action_command_with_kvm(
    action: ActionSpec,
    snapshot: &HomeSnapshot,
    kvm_supported: bool,
) -> String {
    if action.id == "identity-nickname-set" {
        return format!(
            "home: {}",
            told!("cli.set_the_did_backed_local_nickname_used_by")
        );
    }
    if action.id == "room-approve" {
        return "home: approve the next pending Chat web guest request".to_string();
    }
    if action.id == "room-deny" {
        return "home: deny the next pending Chat web guest request".to_string();
    }
    if action.id == "room-revoke-all" {
        return "home: disconnect all active Chat web guest sessions".to_string();
    }
    format!(
        "elastos {}",
        action_args_with_kvm(action, snapshot, kvm_supported).join(" ")
    )
}

fn gather_platform_layers() -> Vec<PlatformLayer> {
    PLATFORM_LAYERS
        .iter()
        .map(|(name, role)| PlatformLayer {
            name: (*name).to_string(),
            role: (*role).to_string(),
        })
        .collect()
}

fn gather_system_services(components: &[ComponentStatus]) -> Vec<SystemServiceStatus> {
    SYSTEM_SERVICES
        .iter()
        .map(|service| {
            let ready = service
                .backing
                .iter()
                .all(|name| component_available_in(components, name));
            let state = summarize_component_sources(components, service.backing);
            SystemServiceStatus {
                name: service.name.to_string(),
                role: service.role.to_string(),
                backing: service.backing.join(" + "),
                state,
                ready,
            }
        })
        .collect()
}

fn summarize_component_sources(components: &[ComponentStatus], required: &[&str]) -> String {
    let resolved: Vec<&ComponentStatus> = required
        .iter()
        .filter_map(|name| components.iter().find(|component| component.name == *name))
        .collect();
    if resolved.len() != required.len() {
        return "missing prerequisites".to_string();
    }
    if resolved
        .iter()
        .any(|component| component.installed && !component.available)
    {
        return "stale install".to_string();
    }
    if resolved.iter().any(|component| !component.available) {
        return "missing prerequisites".to_string();
    }
    if resolved
        .iter()
        .all(|component| component.source == "installed")
    {
        return "installed".to_string();
    }
    if resolved.iter().any(|component| component.source == "dev") {
        return "local workspace".to_string();
    }
    "ready".to_string()
}

fn load_existing_did(data_dir: &Path) -> Option<String> {
    let device_key = data_dir.join("identity").join("device.key");
    if !device_key.exists() {
        return None;
    }

    elastos_identity::runtime_did(data_dir).ok()
}

async fn load_runtime_nickname(
    data_dir: &Path,
) -> anyhow::Result<(Option<String>, Option<String>)> {
    // A question about Home makes no key: without a nickname there is nothing
    // to read, and a nickname without its key is not readable.
    let is_there = |file: &str| data_dir.join(file).try_exists().unwrap_or(true);
    let nickname = match (
        is_there("did/nickname.enc"),
        is_there("identity/device.key"),
    ) {
        (false, _) => Ok(None),
        (true, false) => Err(anyhow::anyhow!("identity device.key is missing")),
        (true, true) => elastos_identity::load_nickname(data_dir),
    };
    match nickname {
        Ok(nickname) => Ok((nickname, None)),
        // The reason carries the single prefix; readers print it as it is.
        Err(_) => Ok((
            None,
            Some(crate::identity_cmd::unreadable_nickname_reason(data_dir)),
        )),
    }
}

fn load_default_source(data_dir: &Path) -> anyhow::Result<Option<SourceStatus>> {
    let cfg = load_trusted_sources(data_dir)?;
    let Some(source) = cfg.default_source() else {
        return Ok(None);
    };

    Ok(Some(SourceStatus {
        name: source.name.clone(),
        channel: if source.channel.trim().is_empty() {
            "stable".to_string()
        } else {
            source.channel.clone()
        },
        installed_version: source.installed_version.clone(),
        gateway: source.gateways.first().cloned(),
    }))
}

#[path = "home_cmd_inventory.rs"]
mod inventory;
use inventory::{gather_cached_capsules, gather_capsule_actions, gather_components, gather_roots};

/// The local runtime to report: an operator runtime (`elastos serve`), else the
/// managed runtime that runs Browser Home's capsules, else Browser Home's gateway.
async fn live_runtime_coords(data_dir: &Path) -> Option<runtime_control::RuntimeCoords> {
    for path in [
        runtime_control::runtime_coord_path(data_dir),
        runtime_control::home_runtime_coord_path(data_dir),
    ] {
        if let Some(coords) = runtime_control::read_runtime_coords(&path).await {
            return Some(coords);
        }
    }
    runtime_control::read_attachable_runtime_coords(
        data_dir,
        runtime_control::AttachableRuntimeKind::Gateway,
    )
    .await
}

/// The first line of `home --status`: whether Home runs, whether it is locked,
/// and where it is.
async fn home_state_line(data_dir: &Path) -> String {
    let Some(home) = runtime_control::running_home(data_dir).await else {
        return say!("cli.home_is_stopped_start_it_with_elastos_home").to_string();
    };
    let state = match runtime_control::ask_whether_home_is_open(&home).await {
        Ok(true) => say!("cli.home_is_unlocked"),
        Ok(false) => say!("cli.home_is_locked"),
        Err(_) => say!("cli.home_runs_but_it_did_not_say_whether_it_is"),
    };
    match home.home_url.as_str() {
        "" => state.to_string(),
        url => format!("{state} It is at {url}"),
    }
}

async fn gather_runtime_status(data_dir: &Path) -> RuntimeStatus {
    let Some(coords) = live_runtime_coords(data_dir).await else {
        return RuntimeStatus {
            running: false,
            kind: None,
            version: None,
            api_url: None,
            pid: None,
            peer_count: None,
            community: None,
            ticket: None,
            running_capsules: Vec::new(),
            note: Some(say!("cli.no_active_local_elastos_service").to_string()),
        };
    };

    let client = match elastos_server::tls_provider::reqwest_loopback_client_builder()
        .timeout(Duration::from_secs(3))
        .build()
    {
        Ok(client) => client,
        Err(err) => {
            return RuntimeStatus {
                running: true,
                kind: Some(coords.runtime_kind.clone()),
                version: None,
                api_url: Some(coords.api_url.clone()),
                pid: Some(coords.pid),
                peer_count: None,
                community: None,
                ticket: None,
                running_capsules: Vec::new(),
                note: Some(format!("runtime client unavailable: {}", err)),
            };
        }
    };

    let health = fetch_runtime_health(&client, &coords.api_url).await;
    let version = health
        .as_ref()
        .and_then(|health| health["version"].as_str())
        .map(str::to_string);

    let mut status = RuntimeStatus {
        running: true,
        kind: Some(coords.runtime_kind.clone()),
        version,
        api_url: Some(coords.api_url.clone()),
        pid: Some(coords.pid),
        peer_count: None,
        community: None,
        ticket: None,
        running_capsules: Vec::new(),
        note: None,
    };
    let client_token = match attach_status_shell(&client, &coords).await {
        Ok(token) => token,
        Err(err) => {
            status.note = Some(format!("attach failed: {}", err));
            return status;
        }
    };

    status.community = fetch_community_status(&client, &coords.api_url, &client_token).await;
    // Both roles read the same link fact; gateway has no capsule peer capability.
    if coords.is_gateway_runtime() {
        status.note = Some(format!(
            say!("cli.home_runs_at_home_url"),
            home_url = coords.home_url
        ));
        detach_status_shell(&client, &coords.api_url, &client_token).await;
        return status;
    }

    if let Ok(capsules) = list_runtime_capsules(&client, &coords.api_url, &client_token).await {
        status.running_capsules = capsules;
    }

    status.peer_count = fetch_peer_count(&client, &coords.api_url, &client_token)
        .await
        .ok();
    detach_status_shell(&client, &coords.api_url, &client_token).await;
    status
}

async fn gather_home_summary_projection(
    data_dir: &Path,
    api_url: Option<&str>,
) -> anyhow::Result<Option<HomeSummaryFactsProjection>> {
    let gateway_owned = gateway_owned_home_terminal();
    let api_url = if gateway_owned {
        gateway_home_cli_api_url().ok_or_else(|| {
            anyhow::anyhow!("gateway-owned Home CLI summary unavailable: missing gateway API URL")
        })?
    } else {
        let Some(api_url) = api_url
            .map(str::trim)
            .filter(|api_url| !api_url.is_empty())
            .map(|api_url| api_url.trim_end_matches('/').to_string())
        else {
            return Ok(None);
        };
        api_url
    };
    let token = match issue_capsule_launch_token(data_dir, HOME_CLI_CAPSULE_NAME) {
        Ok(token) => token,
        Err(err) if gateway_owned => {
            return Err(err).context("gateway-owned Home CLI summary unavailable: launch token");
        }
        Err(_) => return Ok(None),
    };
    let client = match elastos_server::tls_provider::reqwest_loopback_client_builder()
        .timeout(Duration::from_secs(3))
        .build()
    {
        Ok(client) => client,
        Err(err) if gateway_owned => {
            return Err(err).context("gateway-owned Home CLI summary unavailable: HTTP client");
        }
        Err(_) => return Ok(None),
    };
    let url = format!("{}/api/apps/home/summary", api_url.trim_end_matches('/'));
    let response = match client
        .get(&url)
        .header("x-elastos-home-token", token)
        .header("x-elastos-home-desktop", "home-desk")
        .send()
        .await
    {
        Ok(response) => response,
        Err(err) if gateway_owned => {
            return Err(err).with_context(|| {
                format!("gateway-owned Home CLI summary unavailable: request {url}")
            });
        }
        Err(_) => return Ok(None),
    };
    let status = response.status();
    if !status.is_success() {
        if gateway_owned {
            anyhow::bail!("gateway-owned Home CLI summary unavailable: {url} returned {status}");
        }
        return Ok(None);
    }
    match response.json::<HomeSummaryFactsProjection>().await {
        Ok(projection) => Ok(Some(projection)),
        Err(err) if gateway_owned => {
            Err(err).context("gateway-owned Home CLI summary unavailable: invalid summary response")
        }
        Err(_) => Ok(None),
    }
}

async fn gather_capsule_interface_snapshot(
    data_dir: &Path,
    api_url: Option<&str>,
) -> anyhow::Result<serde_json::Value> {
    let gateway_owned = gateway_owned_home_terminal();
    let api_url = if gateway_owned {
        gateway_home_cli_api_url().ok_or_else(|| {
            anyhow::anyhow!(
                "gateway-owned Home CLI interface registry unavailable: missing gateway API URL"
            )
        })?
    } else {
        let Some(api_url) = api_url
            .map(str::trim)
            .filter(|api_url| !api_url.is_empty())
            .map(|api_url| api_url.trim_end_matches('/').to_string())
        else {
            return Ok(elastos_server::api::gateway::capsule_interface_registry_snapshot(data_dir));
        };
        api_url
    };
    let token = match issue_capsule_launch_token(data_dir, HOME_CLI_CAPSULE_NAME) {
        Ok(token) => token,
        Err(err) if gateway_owned => {
            return Err(err)
                .context("gateway-owned Home CLI interface registry unavailable: launch token");
        }
        Err(_) => {
            return Ok(elastos_server::api::gateway::capsule_interface_registry_snapshot(data_dir));
        }
    };
    let client = elastos_server::tls_provider::reqwest_loopback_client_builder()
        .timeout(Duration::from_secs(3))
        .build()?;
    let url = format!("{}/api/capsules/interfaces", api_url.trim_end_matches('/'));
    let response = match client
        .get(&url)
        .header("x-elastos-home-token", token)
        .send()
        .await
    {
        Ok(response) => response,
        Err(err) if gateway_owned => {
            return Err(err).with_context(|| {
                format!("gateway-owned Home CLI interface registry unavailable: request {url}")
            });
        }
        Err(_) => {
            return Ok(elastos_server::api::gateway::capsule_interface_registry_snapshot(data_dir));
        }
    };
    if !response.status().is_success() {
        if gateway_owned {
            anyhow::bail!(
                "gateway-owned Home CLI interface registry unavailable: {url} returned {}",
                response.status()
            );
        }
        return Ok(elastos_server::api::gateway::capsule_interface_registry_snapshot(data_dir));
    }
    response.json().await.map_err(Into::into)
}

async fn fetch_runtime_health(
    client: &reqwest::Client,
    api_url: &str,
) -> Option<serde_json::Value> {
    let resp = client
        .get(format!("{}/api/health", api_url))
        .send()
        .await
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let body: serde_json::Value = resp.json().await.ok()?;
    Some(body)
}

async fn fetch_community_status(
    client: &reqwest::Client,
    api_url: &str,
    token: &str,
) -> Option<serde_json::Value> {
    let response = client
        .get(format!("{api_url}/api/community/status"))
        .bearer_auth(token)
        .send()
        .await
        .ok()?;
    if !response.status().is_success() {
        return None;
    }
    response.json().await.ok()
}

async fn attach_status_shell(
    client: &reqwest::Client,
    coords: &runtime_control::RuntimeCoords,
) -> anyhow::Result<String> {
    attach_status_shell_with(client, coords, reqwest::RequestBuilder::send).await
}

async fn attach_status_shell_with(
    client: &reqwest::Client,
    coords: &runtime_control::RuntimeCoords,
    send: impl AsyncFnOnce(reqwest::RequestBuilder) -> reqwest::Result<reqwest::Response>,
) -> anyhow::Result<String> {
    let request = client
        .post(format!("{}/api/auth/attach", coords.api_url))
        .json(&serde_json::json!({
            "secret": coords.attach_secret,
            "scope": "shell",
        }));
    let resp = send(request).await?;
    let status = resp.status();
    let body: serde_json::Value = resp.json().await.unwrap_or_default();
    if !status.is_success() {
        anyhow::bail!(
            "attach failed [{}]: {}",
            status,
            body.get("error")
                .and_then(|v| v.as_str())
                .unwrap_or("request failed")
        );
    }
    body.get("token")
        .and_then(|v| v.as_str())
        .map(|v| v.to_string())
        .ok_or_else(|| anyhow::anyhow!("attach response missing token"))
}

async fn detach_status_shell(client: &reqwest::Client, api_url: &str, token: &str) {
    let _ = client
        .post(format!("{api_url}/api/auth/detach"))
        .bearer_auth(token)
        .send()
        .await;
}

async fn list_runtime_capsules(
    client: &reqwest::Client,
    api_url: &str,
    client_token: &str,
) -> anyhow::Result<Vec<String>> {
    let resp = client
        .get(format!("{}/api/capsules", api_url))
        .header("Authorization", format!("Bearer {}", client_token))
        .send()
        .await?;
    let status = resp.status();
    let body: serde_json::Value = resp.json().await.unwrap_or_default();
    if !status.is_success() {
        anyhow::bail!("capsule list failed [{}]", status);
    }

    let mut capsules = Vec::new();
    if let Some(items) = body.get("capsules").and_then(|v| v.as_array()) {
        for item in items {
            if matches!(
                item.get("status").and_then(|v| v.as_str()),
                Some("stopped" | "failed")
            ) {
                continue;
            }
            if let Some(name) = item.get("name").and_then(|v| v.as_str()) {
                let rendered = if let Some(state) = item.get("status").and_then(|v| v.as_str()) {
                    format!("{} ({})", name, state)
                } else {
                    name.to_string()
                };
                capsules.push(rendered);
            }
        }
    }
    Ok(capsules)
}

async fn fetch_peer_count(
    client: &reqwest::Client,
    api_url: &str,
    client_token: &str,
) -> anyhow::Result<usize> {
    let body = provider_call(
        client,
        api_url,
        client_token,
        "peer",
        "list_peers",
        &serde_json::json!({}),
    )
    .await?;
    let count = body
        .get("data")
        .and_then(|d| d.get("peers"))
        .and_then(|p| p.as_array())
        .map(|a| a.len())
        .unwrap_or(0);
    Ok(count)
}

async fn provider_call(
    client: &reqwest::Client,
    api_url: &str,
    client_token: &str,
    scheme: &str,
    op: &str,
    body: &serde_json::Value,
) -> anyhow::Result<serde_json::Value> {
    let resp = client
        .post(format!("{}/api/provider/{}/{}", api_url, scheme, op))
        .header("Authorization", format!("Bearer {}", client_token))
        .json(body)
        .send()
        .await?;
    let status = resp.status();
    let value: serde_json::Value = resp.json().await.unwrap_or_default();
    if !status.is_success() {
        anyhow::bail!("provider {}/{} failed [{}]", scheme, op, status);
    }
    Ok(value)
}

async fn localhost_exists(access: &SessionAccess, path: &str) -> anyhow::Result<bool> {
    let body = provider_call(
        &access.client,
        &access.api_url,
        &access.client_token,
        "localhost",
        "exists",
        &serde_json::json!({
            "path": path,
        }),
    )
    .await?;
    Ok(body
        .get("data")
        .and_then(|d| d.get("exists"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false))
}

async fn read_localhost_file(access: &SessionAccess, path: &str) -> anyhow::Result<Vec<u8>> {
    let body = provider_call(
        &access.client,
        &access.api_url,
        &access.client_token,
        "localhost",
        "read",
        &serde_json::json!({
            "path": path,
        }),
    )
    .await?;

    let data = body
        .get("data")
        .and_then(|d| d.get("content").or_else(|| d.get("data")))
        .ok_or_else(|| anyhow::anyhow!("localhost/read response missing data"))?;

    if let Some(bytes) = data.as_array() {
        return Ok(bytes
            .iter()
            .filter_map(|value| value.as_u64().map(|byte| byte as u8))
            .collect());
    }

    if let Some(text) = data.as_str() {
        return Ok(text.as_bytes().to_vec());
    }

    anyhow::bail!("localhost/read returned unsupported data shape")
}

async fn write_localhost_file(
    access: &SessionAccess,
    path: &str,
    content: Vec<u8>,
) -> anyhow::Result<()> {
    let _ = provider_call(
        &access.client,
        &access.api_url,
        &access.client_token,
        "localhost",
        "write",
        &serde_json::json!({
            "path": path,
            "content": content,
            "append": false,
        }),
    )
    .await?;
    Ok(())
}

fn write_home_state_probe(
    out: &mut impl std::io::Write,
    snapshot: &HomeSnapshot,
) -> anyhow::Result<()> {
    writeln!(out, say!("cli.elastos_home_state_probe"))?;
    writeln!(out, "  Version:   {}", snapshot.version)?;
    writeln!(out, "  User:      {}", snapshot.user)?;
    match snapshot.nickname_error.as_deref() {
        Some(reason) => writeln!(out, "  Nickname:  {reason}")?,
        None => writeln!(
            out,
            "  Nickname:  {}",
            snapshot.nickname.as_deref().unwrap_or("(not set)")
        )?,
    }
    writeln!(
        out,
        "  Identity:  {}",
        snapshot.did.as_deref().unwrap_or("(not initialized yet)")
    )?;
    writeln!(out, "  Data dir:  {}", snapshot.data_dir)?;
    writeln!(
        out,
        "  Source:    {}",
        snapshot
            .source
            .as_ref()
            .map(|source| {
                format!(
                    "{}{}",
                    source.name,
                    source
                        .gateway
                        .as_ref()
                        .map(|gateway| format!(" via {}", gateway))
                        .unwrap_or_default()
                )
            })
            .unwrap_or_else(|| "no trusted source configured".to_string())
    )?;
    writeln!(out)?;

    writeln!(out, "Home")?;
    // A Home that is stopped checks nothing.
    if snapshot.runtime.running {
        writeln!(
            out,
            "{}",
            said!(
                "cli.connection_status",
                status = match snapshot.runtime.peer_count {
                    _ if snapshot
                        .runtime
                        .community
                        .as_ref()
                        .is_some_and(|status| status["state"] == "waiting_for_peers") =>
                        told!("cli.carrier_bootstrap_ready_waiting_for_another").to_string(),
                    // No Community status yet: the Carrier is up and no peer is known.
                    Some(0) if snapshot.runtime.community.is_none() =>
                        told!("cli.carrier_ready").to_string(),
                    Some(1) => told!("cli.one_known_peer").to_string(),
                    Some(peers) => said!("cli.known_peers", peers = peers),
                    None => told!("cli.checking_peers").to_string(),
                }
            )
        )?;
    }
    if let Some(detail) = snapshot
        .runtime
        .community
        .as_ref()
        .and_then(|status| status["detail"].as_str())
    {
        let detail =
            if let Some(wait) = detail.strip_prefix("Reconnecting to Community. Next check in ") {
                format!("reconnecting, next check in {}", wait.trim_end_matches('.'))
            } else if detail == say!("cli.reconnecting_to_community") {
                "reconnecting, checking the link".to_string()
            } else if detail == say!("cli.community_is_unavailable_on_this_home") {
                "status unavailable".to_string()
            } else if detail == say!("cli.connecting_to_community") {
                "connecting".to_string()
            } else if detail == say!("cli.this_home_needs_permission_from_the_community") {
                "waiting for permission".to_string()
            } else if let Some(detail) = detail.strip_prefix("Community is ") {
                detail.trim_end_matches('.').to_string()
            } else {
                detail.to_string()
            };
        writeln!(out, "  Community: {detail}")?;
    }
    if snapshot.room.pending_count > 0 {
        let latest = match (
            snapshot.room.latest_request_name.as_deref(),
            snapshot.room.latest_request_device.as_deref(),
        ) {
            (Some(name), Some(device)) => format!("{} on {}", name, device),
            (Some(name), None) => name.to_string(),
            _ => "web guest approval needed".to_string(),
        };
        writeln!(
            out,
            "  Chat join: {} pending ({})",
            snapshot.room.pending_count, latest
        )?;
    }
    if snapshot.room.active_session_count > 0 {
        writeln!(
            out,
            "  Chat:      {} web guest(s) active ({})",
            snapshot.room.active_session_count,
            format_room_participants(&snapshot.room.active_participants)
        )?;
    }
    writeln!(
        out,
        "  Capsules:  {} installed / {} running",
        snapshot.cached_capsules.len(),
        snapshot.runtime.running_capsules.len()
    )?;
    if let Some(version) = &snapshot.runtime.version {
        writeln!(out, "  Runtime:   {}", version)?;
    }
    if let Some(kind) = &snapshot.runtime.kind {
        writeln!(out, "  Mode:      {}", kind)?;
    }
    if let Some(note) = &snapshot.runtime.note {
        writeln!(out, "  Note:      {}", note)?;
    }
    writeln!(out)?;

    writeln!(out, "People")?;
    match snapshot.nickname_error.as_deref() {
        Some(reason) => writeln!(out, "  Nick:      {reason}")?,
        None => writeln!(
            out,
            "  Nick:      {}",
            snapshot.nickname.as_deref().unwrap_or("(not set)")
        )?,
    }
    let (carrier, delivery) = people_carrier_status(
        snapshot.runtime.peer_count,
        snapshot
            .runtime
            .community
            .as_ref()
            .and_then(|view| view.get("detail"))
            .and_then(serde_json::Value::as_str)
            .is_some(),
    );
    if snapshot.runtime.running {
        writeln!(out, "{}", said!("cli.peers_status", status = carrier))?;
        writeln!(out, "  Delivery:  {}", delivery)?;
    }
    writeln!(out, "  Roots:     localhost://Users, localhost://UsersAI")?;
    writeln!(out, "  Profile:   elastos identity nickname set")?;
    writeln!(out)?;

    writeln!(out, "Spaces")?;
    for name in ["Public", "Local", "WebSpaces"] {
        if let Some(root) = snapshot.roots.iter().find(|root| root.name == name) {
            writeln!(
                out,
                "  {:<11} {:<11} {}",
                root.name,
                format!("[{}]", root.kind),
                root.path.as_deref().unwrap_or("(dynamic)")
            )?;
        }
    }
    writeln!(out)?;

    writeln!(out, "Apps")?;
    if snapshot.cached_capsules.is_empty() {
        writeln!(out, "  Installed: (none cached yet)")?;
    } else {
        writeln!(out, "  Installed: {}", snapshot.cached_capsules.join(", "))?;
    }
    if snapshot.runtime.running_capsules.is_empty() {
        writeln!(out, "  Running:   (none)")?;
    } else {
        writeln!(
            out,
            "  Running:   {}",
            snapshot.runtime.running_capsules.join(", ")
        )?;
    }
    writeln!(out)?;

    writeln!(out, "System")?;
    for layer in &snapshot.platform_layers {
        writeln!(out, "  {:<15} {}", layer.name, layer.role)?;
    }
    writeln!(out, "  Services:")?;
    for service in &snapshot.system_services {
        writeln!(
            out,
            "    {:<18} {:<5} {}",
            service.name,
            if service.ready { "[ok]" } else { "[no]" },
            service.state
        )?;
        writeln!(out, "      {}", service.role)?;
        writeln!(out, "      backing: {}", service.backing)?;
    }
    writeln!(out, "  Commands:")?;
    for group in &snapshot.command_groups {
        writeln!(out, "    {:<10} {}", group.name, group.commands.join(", "))?;
    }
    writeln!(out)?;

    writeln!(out, say!("cli.launch_from_home"))?;
    for action in &snapshot.actions {
        writeln!(
            out,
            "  {:<24} {:<5} {}",
            action.label,
            if action.ready { "[ok]" } else { "[no]" },
            action.reason.as_deref().unwrap_or(action.command.as_str())
        )?;
    }
    Ok(())
}

/// The People section's Peers and Delivery lines. A count Home has not
/// learned yet says so instead of reading as an outage (#391).
fn people_carrier_status(
    peer_count: Option<usize>,
    has_community_status: bool,
) -> (String, &'static str) {
    match peer_count {
        Some(peers) => (
            said!("cli.peer_count_known", peers = peers),
            if has_community_status {
                "see Community status above"
            } else {
                "checking"
            },
        ),
        None => (told!("cli.peer_count_checking").to_string(), "checking"),
    }
}

fn is_broken_pipe(err: &std::io::Error) -> bool {
    err.kind() == std::io::ErrorKind::BrokenPipe
}

fn current_user() -> String {
    std::env::var("USER")
        .or_else(|_| std::env::var("USERNAME"))
        .unwrap_or_else(|_| "anon".to_string())
}

fn root_descriptor(root: &str) -> (&'static str, &'static str) {
    match root {
        "AppCapsules" => (
            say!("cli.installed_appcapsules_including_ordinary_apps"),
            "localhost://AppCapsules/Ela.city",
        ),
        "ElastOS" => (
            say!("cli.local_trust_update_service_and_system"),
            "localhost://ElastOS/SystemRegistry",
        ),
        "Local" => (
            say!("cli.scratch_space_for_temporary_work_session"),
            "localhost://Local/Shared",
        ),
        "Public" => (
            say!("cli.shared_files_root_for_things_you_want_to_open"),
            "localhost://Public/manual.pdf",
        ),
        "Users" => (
            say!("cli.personal_home_directories_documents_settings"),
            "localhost://Users/<principal-root>/.AppData/LocalHost/Chat",
        ),
        "UsersAI" => (
            say!("cli.resident_ai_home_directories_mirroring_users"),
            "localhost://UsersAI/Codex",
        ),
        "WebSpaces" => (
            say!("cli.named_handles_that_resolve_into_content_peers"),
            "localhost://WebSpaces/Elastos",
        ),
        _ => (say!("cli.local_home_root"), "localhost://"),
    }
}

fn action_readiness(action_id: &str, snapshot: &HomeSnapshot) -> ActionReadiness {
    if let Some(request_id) = action_id.strip_prefix("room-approve-request:") {
        return if snapshot
            .room
            .pending_requests
            .iter()
            .any(|request| request.request_id == request_id)
        {
            ActionReadiness::Ready
        } else {
            ActionReadiness::Blocked("web guest request is no longer pending".to_string())
        };
    }
    if let Some(request_id) = action_id.strip_prefix("room-deny-request:") {
        return if snapshot
            .room
            .pending_requests
            .iter()
            .any(|request| request.request_id == request_id)
        {
            ActionReadiness::Ready
        } else {
            ActionReadiness::Blocked("web guest request is no longer pending".to_string())
        };
    }
    if let Some(session_id) = action_id.strip_prefix("room-revoke-session:") {
        return if snapshot
            .room
            .active_sessions
            .iter()
            .any(|session| session.session_id == session_id)
        {
            ActionReadiness::Ready
        } else {
            ActionReadiness::Blocked("web guest session is no longer active".to_string())
        };
    }

    match action_id {
        "identity-nickname-set" => require_components(
            snapshot,
            &["did-provider"],
            "run: elastos setup --with did-provider",
        ),
        "room-approve" | "room-deny" => {
            if snapshot.room.pending_count == 0 {
                ActionReadiness::Blocked("no web guest requests pending".to_string())
            } else {
                ActionReadiness::Ready
            }
        }
        "room-revoke-all" => {
            if snapshot.room.active_session_count == 0 {
                ActionReadiness::Blocked("no active web guest sessions".to_string())
            } else {
                ActionReadiness::Ready
            }
        }
        "room-policy-toggle-guests"
        | "room-policy-toggle-members"
        | "room-policy-toggle-member-hosts" => {
            if room_admin_role(snapshot) {
                ActionReadiness::Ready
            } else {
                ActionReadiness::Blocked(
                    "only conversation managers may change Chat access policy".to_string(),
                )
            }
        }
        _ => ActionReadiness::Blocked("unknown action".to_string()),
    }
}

fn gather_room_actions(snapshot: &HomeSnapshot) -> Vec<ActionInfo> {
    let mut actions = Vec::new();
    if room_admin_role(snapshot) {
        actions.push(ActionInfo {
            id: "room-policy-toggle-guests".to_string(),
            label: if snapshot.room.allow_guest_invites {
                say!("cli.close_public_join_requests").to_string()
            } else {
                say!("cli.open_public_join_requests").to_string()
            },
            description: if snapshot.room.allow_guest_invites {
                say!("cli.stop_new_web_guests_from_requesting_access").to_string()
            } else {
                say!("cli.allow_new_web_guests_to_request_access").to_string()
            },
            command: "home: toggle public Chat join requests".to_string(),
            ready: true,
            reason: None,
        });
        actions.push(ActionInfo {
            id: "room-policy-toggle-members".to_string(),
            label: if snapshot.room.allow_member_invites {
                say!("cli.close_elastos_user_invites").to_string()
            } else {
                say!("cli.open_elastos_user_invites").to_string()
            },
            description: if snapshot.room.allow_member_invites {
                say!("cli.stop_issuing_new_invites_for_trusted_elastos").to_string()
            } else {
                say!("cli.allow_new_invites_for_trusted_elastos_users").to_string()
            },
            command: "home: toggle ElastOS user invites for Chat".to_string(),
            ready: true,
            reason: None,
        });
        actions.push(ActionInfo {
            id: "room-policy-toggle-member-hosts".to_string(),
            label: if snapshot.room.allow_members_to_host_guests {
                say!("cli.restrict_web_guest_approvals").to_string()
            } else {
                say!("cli.allow_trusted_guest_approvals").to_string()
            },
            description: if snapshot.room.allow_members_to_host_guests {
                say!("cli.limit_web_guest_approvals_to_conversation").to_string()
            } else {
                say!("cli.allow_trusted_elastos_users_to_approve_web").to_string()
            },
            command: "home: toggle whether trusted ElastOS users may approve web guests"
                .to_string(),
            ready: true,
            reason: None,
        });
    }
    for request in &snapshot.room.pending_requests {
        actions.push(ActionInfo {
            id: format!("room-approve-request:{}", request.request_id),
            label: format!(
                say!("cli.approve_display_name_on_device_label"),
                display_name = request.display_name,
                device_label = request.device_label
            ),
            description: say!("cli.approve_this_specific_web_guest_join_request").to_string(),
            command: "home: approve this specific Chat web guest request".to_string(),
            ready: true,
            reason: None,
        });
        actions.push(ActionInfo {
            id: format!("room-deny-request:{}", request.request_id),
            label: format!(
                say!("cli.deny_display_name_on_device_label"),
                display_name = request.display_name,
                device_label = request.device_label
            ),
            description: say!("cli.deny_this_specific_web_guest_join_request").to_string(),
            command: "home: deny this specific Chat web guest request".to_string(),
            ready: true,
            reason: None,
        });
    }
    for session in &snapshot.room.active_sessions {
        actions.push(ActionInfo {
            id: format!("room-revoke-session:{}", session.session_id),
            label: format!(
                say!("cli.disconnect_display_name_on_device_label"),
                display_name = session.display_name,
                device_label = session.device_label
            ),
            description: say!("cli.disconnect_this_specific_web_guest_session").to_string(),
            command: "home: disconnect this specific Chat web guest session".to_string(),
            ready: true,
            reason: None,
        });
    }
    actions
}

fn room_admin_role(snapshot: &HomeSnapshot) -> bool {
    matches!(
        snapshot.room.local_runtime_role.as_deref(),
        Some("owner" | "admin")
    )
}

fn require_room_admin_actor(snapshot: &HomeSnapshot) -> anyhow::Result<String> {
    if !room_admin_role(snapshot) {
        anyhow::bail!("only conversation managers may change Chat access policy");
    }
    snapshot.room.local_runtime_did.clone().ok_or_else(|| {
        anyhow::anyhow!("local ElastOS identity is not available for Chat access policy changes")
    })
}

fn format_room_participants(participants: &[RoomParticipantStatus]) -> String {
    if participants.is_empty() {
        return "web guest session active".to_string();
    }
    participants
        .iter()
        .take(3)
        .map(|participant| {
            format!(
                "{} on {}",
                participant.display_name, participant.device_label
            )
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn require_components(snapshot: &HomeSnapshot, required: &[&str], hint: &str) -> ActionReadiness {
    let missing: Vec<String> = required
        .iter()
        .filter_map(|name| {
            let component = snapshot
                .components
                .iter()
                .find(|component| component.name == **name);
            match component {
                Some(component) if component.available => None,
                Some(component) if component.installed => {
                    Some(format!("{} (stale or unverifiable install)", name))
                }
                Some(_) | None => Some((*name).to_string()),
            }
        })
        .collect();
    if missing.is_empty() {
        ActionReadiness::Ready
    } else {
        ActionReadiness::Blocked(format!("missing {} -- {}", missing.join(", "), hint))
    }
}

fn component_available_in(components: &[ComponentStatus], name: &str) -> bool {
    components
        .iter()
        .find(|component| component.name == name)
        .is_some_and(|component| component.available)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) static HOME_CMD_ENV_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    #[test]
    fn home_status_omits_the_legacy_home_session_layer_and_service() {
        let layers = gather_platform_layers();
        assert!(layers.iter().any(|layer| layer.name == "Home"));
        assert!(layers.iter().all(|layer| layer.name != "Home Session"));
        assert!(gather_system_services(&[])
            .iter()
            .all(|service| service.name != "Home Session"));
    }

    /// Route 19 fence: `home_cmd.rs:1575-1592 create_session` builds the
    /// session root itself from a fresh id
    /// (`format!("{}/{}", HOME_SESSION_ROOT, id)`), and the function takes no
    /// request and no caller path. Two sessions get two different locations.
    #[test]
    fn route_19_home_cli_session_location_is_built_by_the_runtime() {
        let dir = tempfile::tempdir().unwrap();
        let first = create_session(dir.path()).unwrap();
        // The id is `{pid}-{millis}`: two opens in one process need distinct
        // milliseconds, as two separate CLI opens have.
        std::thread::sleep(std::time::Duration::from_millis(2));
        let second = create_session(dir.path()).unwrap();
        assert_ne!(
            first.uri_root, second.uri_root,
            "two sessions, two locations"
        );
        assert_ne!(first.path, second.path);
        for session in [&first, &second] {
            assert!(
                session
                    .uri_root
                    .starts_with("localhost://Local/SharedByLocalUsersAndBots/Home/sessions/"),
                "{}",
                session.uri_root
            );
            assert!(
                session
                    .path
                    .starts_with(dir.path().join("Local/Shared/Home/sessions")),
                "{}",
                session.path.display()
            );
            assert!(session.path.is_dir());
        }
    }

    #[test]
    fn home_cli_renderer_resolves_only_the_installed_capsule() {
        let temp = tempfile::tempdir().unwrap();
        let legacy = temp.path().join("bin/home-cli");
        fs::create_dir_all(legacy.parent().unwrap()).unwrap();
        fs::copy(std::env::current_exe().unwrap(), &legacy).unwrap();
        let error = resolve_home_cli_renderer_program(temp.path()).unwrap_err();
        assert!(error.to_string().contains("renderer missing"));

        let renderer = temp.path().join("capsules/home-cli/bin/home-cli");
        fs::create_dir_all(renderer.parent().unwrap()).unwrap();
        fs::copy(std::env::current_exe().unwrap(), &renderer).unwrap();
        assert_eq!(
            resolve_home_cli_renderer_program(temp.path()).unwrap(),
            renderer
        );
    }

    #[cfg(unix)]
    #[test]
    fn home_snapshot_names_the_nickname_file_when_it_is_unreadable() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let did_dir = dir.path().join("did");
        fs::create_dir_all(&did_dir).unwrap();
        let nickname_path = did_dir.join("nickname.enc");

        // Absent: no nickname file means no nickname and no error.
        assert_eq!(
            rt.block_on(load_runtime_nickname(dir.path())).unwrap(),
            (None, None)
        );

        // Stored but unreadable: the check must report it, not read absence.
        fs::write(&nickname_path, b"permission-denied").unwrap();

        fs::set_permissions(&did_dir, fs::Permissions::from_mode(0o000)).unwrap();
        let denied = fs::read(&nickname_path).err();
        let result = rt.block_on(load_runtime_nickname(dir.path()));
        fs::set_permissions(&did_dir, fs::Permissions::from_mode(0o700)).unwrap();
        let Some(_denied) = denied else {
            eprintln!("skipping: running with permission override (root)");
            return;
        };

        let (nickname, error) = result.unwrap();
        assert_eq!(nickname, None);
        let error = error.expect("unreadable nickname must be reported, not read as absence");
        assert_eq!(
            error,
            format!("nickname unreadable: {}", nickname_path.display())
        );

        let mut snapshot = sample_snapshot_with_components(&[]);
        // The file is present and only its contents are unreadable: the summary
        // must not fall back to the "no nickname" wording.
        snapshot.nickname = None;
        snapshot.nickname_error = Some(error);
        let mut out = Vec::new();
        write_home_state_probe(&mut out, &snapshot).unwrap();
        let rendered = String::from_utf8(out).unwrap();
        let nick_line = rendered
            .lines()
            .find(|line| line.trim_start().starts_with("Nickname:"))
            .unwrap_or_else(|| panic!("no Nickname line: {rendered}"));
        assert_eq!(
            nick_line.matches("nickname unreadable").count(),
            1,
            "the prefix must be printed once: {nick_line}"
        );
        assert!(
            nick_line.contains("nickname.enc"),
            "the reason must name the file: {nick_line}"
        );
        assert!(
            !nick_line.contains("(not set)"),
            "unreadable is not absent: {nick_line}"
        );

        // The People section renders the same reason, not the fallback.
        let people_line = rendered
            .lines()
            .find(|line| line.trim_start().starts_with("Nick:"))
            .unwrap_or_else(|| panic!("no Nick line: {rendered}"));
        assert_eq!(
            people_line.matches("nickname unreadable").count(),
            1,
            "the reason must be printed once: {people_line}"
        );
        assert!(
            people_line.contains("nickname.enc") && !people_line.contains("(not set)"),
            "unreadable is not absent: {people_line}"
        );

        // With no nickname file and no error, both lines still say "(not set)".
        let empty_dir = tempfile::tempdir().unwrap();
        let (absent_nickname, absent_error) = rt
            .block_on(load_runtime_nickname(empty_dir.path()))
            .unwrap();
        assert!(absent_nickname.is_none() && absent_error.is_none());
        let mut absent = sample_snapshot_with_components(&[]);
        absent.nickname = absent_nickname;
        absent.nickname_error = absent_error;
        let mut absent_out = Vec::new();
        write_home_state_probe(&mut absent_out, &absent).unwrap();
        let absent_rendered = String::from_utf8(absent_out).unwrap();
        for label in ["Nickname:", "Nick:"] {
            let line = absent_rendered
                .lines()
                .find(|line| line.trim_start().starts_with(label))
                .unwrap_or_else(|| panic!("no {label} line: {absent_rendered}"));
            assert!(
                line.trim_end().ends_with("(not set)"),
                "{label} must say (not set): {line}"
            );
        }

        // Present: the nickname is returned with no error.
        let data_dir = tempfile::tempdir().unwrap();
        let (signing_key, _did) = elastos_identity::load_or_create_did(data_dir.path()).unwrap();
        drop(signing_key);
        elastos_identity::save_nickname(data_dir.path(), "owner").unwrap();
        assert_eq!(
            rt.block_on(load_runtime_nickname(data_dir.path())).unwrap(),
            (Some("owner".to_string()), None)
        );
    }

    #[test]
    fn home_status_says_checking_when_the_carrier_count_is_unknown() {
        let render = |peer_count| {
            let mut snapshot = sample_snapshot_with_components(&[]);
            snapshot.runtime.peer_count = peer_count;
            let mut out = Vec::new();
            write_home_state_probe(&mut out, &snapshot).unwrap();
            String::from_utf8(out).unwrap()
        };
        let unknown = render(None);
        assert!(unknown.contains("  Peers:     checking\n"), "{unknown}");
        assert!(unknown.contains("  Delivery:  checking\n"), "{unknown}");
        assert!(!unknown.contains("0 known"), "{unknown}");
        let none = render(Some(0));
        assert!(none.contains("  Peers:     0 known\n"), "{none}");
        assert!(none.contains("  Delivery:  checking\n"));
        assert!(render(Some(2)).contains("  Peers:     2 known\n"));
    }

    #[test]
    fn community_recovery_cli_keeps_remembered_peers_separate_from_link_health() {
        let mut snapshot = sample_snapshot_with_components(&[]);
        snapshot.runtime.peer_count = Some(2);
        let detail = "Reconnecting to Community. Next check in 5 seconds.";
        snapshot.runtime.community = Some(
            serde_json::json!({"state":"reconnecting", "connected":false, "detail":detail, "next_retry_seconds":5}),
        );
        let mut output = Vec::new();
        write_home_state_probe(&mut output, &snapshot).unwrap();
        let text = String::from_utf8(output).unwrap();
        assert!(text.contains("Community: reconnecting, next check in 5 seconds"));
        assert!(text.contains("2 peers known"));
        assert!(!text.contains("peers reachable"));
        assert!(!text.contains("2 reachable"));
        for (state, detail, expected) in [
            (
                "unconfigured",
                "Community is unavailable on this Home.",
                "status unavailable",
            ),
            ("connected", "Community is connected.", "connected"),
            ("starting", "Connecting to Community…", "connecting"),
            (
                "waiting_for_grant",
                "This Home needs permission from the Community to join.",
                "waiting for permission",
            ),
            (
                "reconnecting",
                "Reconnecting to Community. Next check in 1 second.",
                "reconnecting, next check in 1 second",
            ),
            (
                "reconnecting",
                "Reconnecting to Community…",
                "reconnecting, checking the link",
            ),
        ] {
            snapshot.runtime.community = Some(serde_json::json!({"state":state, "detail":detail}));
            let mut output = Vec::new();
            write_home_state_probe(&mut output, &snapshot).unwrap();
            let text = String::from_utf8(output).unwrap();
            assert!(text.contains(&format!("  Community: {expected}\n")));
            assert!(text.contains("2 peers known"));
        }
    }

    #[test]
    fn community_fix1_cli_missing_status_has_no_dangling_delivery_pointer() {
        let mut snapshot = sample_snapshot_with_components(&[]);
        snapshot.runtime.peer_count = Some(0);
        for community in [
            None,
            Some(serde_json::json!({})),
            Some(serde_json::json!({"detail":null})),
        ] {
            snapshot.runtime.community = community;
            let mut output = Vec::new();
            write_home_state_probe(&mut output, &snapshot).unwrap();
            let text = String::from_utf8(output).unwrap();
            assert!(text.contains("  Delivery:  checking\n"));
            assert!(!text.contains("see Community status above"));
        }
    }

    #[test]
    fn community_fix1_cli_bootstrap_line_requires_the_shared_node_state() {
        let mut snapshot = sample_snapshot_with_components(&[]);
        snapshot.runtime.peer_count = Some(0);
        snapshot.runtime.community = Some(serde_json::json!({"state":"waiting_for_peers",
            "detail":"Community is waiting for another Home."}));
        let mut output = Vec::new();
        write_home_state_probe(&mut output, &snapshot).unwrap();
        assert!(String::from_utf8(output)
            .unwrap()
            .contains("Ready and waiting for another Home"));
        snapshot.runtime.community =
            Some(serde_json::json!({"state":"reconnecting", "detail":"Reconnecting"}));
        let mut output = Vec::new();
        write_home_state_probe(&mut output, &snapshot).unwrap();
        let text = String::from_utf8(output).unwrap();
        assert!(text.contains("0 peers known"));
        assert!(!text.contains("Ready and waiting for another Home"));
        assert!(!text.contains("send a line"));
    }

    /// Printing `Ticket:` again fails this assertion. The snapshot may still
    /// hold a ticket for the network line; the status text does not show it.
    #[test]
    fn home_status_text_omits_the_carrier_ticket() {
        let mut snapshot = sample_snapshot_with_components(&[]);
        snapshot.runtime.peer_count = Some(0);
        // The bootstrap line follows the shared node state (upstream #391).
        snapshot.runtime.community = Some(serde_json::json!({"state":"waiting_for_peers"}));
        snapshot.runtime.ticket = Some("addr-ticket-should-stay-off-the-page".to_string());
        let mut out = Vec::new();
        write_home_state_probe(&mut out, &snapshot).unwrap();
        let rendered = String::from_utf8(out).unwrap();
        assert!(
            rendered.contains("Ready and waiting for another Home"),
            "{rendered}"
        );
        assert!(
            !rendered.contains("Ticket:"),
            "status text prints a Carrier ticket:\n{rendered}"
        );
        assert!(
            !rendered.contains("addr-ticket-should-stay-off-the-page"),
            "status text prints the ticket value:\n{rendered}"
        );
    }

    #[test]
    fn home_status_shows_carrier_ready_without_a_ticket() {
        let mut snapshot = sample_snapshot_with_components(&[]);
        snapshot.runtime.peer_count = Some(0);
        snapshot.runtime.ticket = None;
        let mut out = Vec::new();
        write_home_state_probe(&mut out, &snapshot).unwrap();
        let rendered = String::from_utf8(out).unwrap();
        assert!(rendered.contains("  Connection: Ready\n"), "{rendered}");
        assert!(
            !rendered.contains("Ready and waiting for another Home"),
            "{rendered}"
        );
        assert!(!rendered.contains("Ticket:"), "{rendered}");
    }

    /// The renderer reaches the local API and nothing else: no Home file, no
    /// other computer.
    #[cfg(unix)]
    #[test]
    fn home_cli_renderer_runs_in_a_box_with_only_the_local_api() {
        use sha2::Digest;
        let temp = tempfile::tempdir().unwrap();
        let data = temp.path().canonicalize().unwrap();
        let key = data.join("identity/device.key");
        fs::create_dir(data.join("identity")).unwrap();
        fs::write(&key, b"private").unwrap();
        let source = data.join("probe.c");
        fs::write(
            &source,
            r#"
#include <arpa/inet.h>
#include <errno.h>
#include <fcntl.h>
#include <stdlib.h>
#include <sys/socket.h>
#include <unistd.h>
static int reach(const char *host, int port) {
  struct sockaddr_in to = {0};
  int fd = socket(AF_INET, SOCK_STREAM, 0);
  to.sin_family = AF_INET;
  to.sin_port = htons(port);
  inet_pton(AF_INET, host, &to.sin_addr);
  if (fd < 0) return errno;
  fcntl(fd, F_SETFL, O_NONBLOCK);
  int result = connect(fd, (struct sockaddr *)&to, sizeof to) ? errno : 0;
  close(fd);
  return result;
}
int main(int argc, char **argv) {
  if (argc != 3 || getenv("ELASTOS_BOX_TEST_SECRET")) return 2;
  if (open(argv[1], O_RDONLY) >= 0) return 3;
  int local = reach("127.0.0.1", atoi(argv[2]));
  if (local != 0 && local != EINPROGRESS) return 4;
  int foreign = reach("192.0.2.1", 80);
  if (foreign != EPERM && foreign != EACCES) return 5;
  return 0;
}
"#,
        )
        .unwrap();
        let program = data.join("home-cli");
        assert!(Command::new("cc")
            .arg(&source)
            .arg("-o")
            .arg(&program)
            .status()
            .unwrap()
            .success());
        let checksum = format!(
            "sha256:{}",
            hex::encode(sha2::Sha256::digest(fs::read(&program).unwrap()))
        );
        let prepared =
            crate::setup::verified_executable::VerifiedExecutable::prepare(&program, &checksum)
                .unwrap();
        let api = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = api.local_addr().unwrap().port().to_string();
        // The same program outside the box reads the key, so the probe is real.
        let open = Command::new(&program).arg(&key).arg(&port).status();
        assert_eq!(open.unwrap().code(), Some(3));
        let boxed = confined_home_cli_command(&data, &prepared)
            .unwrap()
            .arg(&key)
            .arg(&port)
            .status()
            .unwrap();
        assert_eq!(boxed.code(), Some(0));
    }

    #[cfg(unix)]
    #[test]
    fn home_cli_renderer_rejects_nonexecutable_link_and_corrupt_files() {
        use std::os::unix::fs::{symlink, PermissionsExt};

        let temp = tempfile::tempdir().unwrap();
        let renderer = temp.path().join("capsules/home-cli/bin/home-cli");
        fs::create_dir_all(renderer.parent().unwrap()).unwrap();
        fs::write(&renderer, b"corrupt native renderer").unwrap();
        fs::set_permissions(&renderer, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(resolve_home_cli_renderer_program(temp.path())
            .unwrap_err()
            .to_string()
            .contains("not executable"));
        fs::remove_file(&renderer).unwrap();
        symlink(std::env::current_exe().unwrap(), &renderer).unwrap();
        assert!(resolve_home_cli_renderer_program(temp.path())
            .unwrap_err()
            .to_string()
            .contains("regular file"));
        fs::remove_file(&renderer).unwrap();
        let mut wrong_cpu = fs::read(std::env::current_exe().unwrap()).unwrap()[..64].to_vec();
        let machine_offset = if cfg!(target_os = "macos") { 4 } else { 18 };
        wrong_cpu[machine_offset] = 0;
        for bytes in [wrong_cpu, b"#!/bin/sh\nexit 0\n".repeat(8)] {
            fs::write(&renderer, bytes).unwrap();
            fs::set_permissions(&renderer, fs::Permissions::from_mode(0o755)).unwrap();
            assert!(resolve_home_cli_renderer_program(temp.path())
                .unwrap_err()
                .to_string()
                .contains("invalid native executable"));
        }
        fs::write(&renderer, b"\x7fELFcorrupt native renderer").unwrap();
        fs::set_permissions(&renderer, fs::Permissions::from_mode(0o755)).unwrap();
        let session = HomeSession {
            uri_root: "localhost://fixture/home".to_string(),
            path: temp.path().join("session"),
        };
        let error = run_home_cli_renderer(temp.path(), "http://127.0.0.1:1", "fixture", &session)
            .unwrap_err();
        assert!(error.to_string().contains("invalid native executable"));
    }

    fn assert_text_contains_all(label: &str, text: &str, needles: &[&str]) {
        for needle in needles {
            assert!(text.contains(needle), "{label} missing text: {needle}");
        }
    }

    /// The 1106 Q1 (a) rule: a gateway-owned Home CLI context names a principal
    /// that must have a stored record. The fixture stores it through the
    /// production store API in the data dir the guarded call reads, so
    /// `ResolvedPrincipalRoot::resolve` reads a real record instead of refusing
    /// "has no stored record". The caller passes a `data_dir` inside its own
    /// temp dir: either `default_data_dir()` after scoping HOME/XDG_DATA_HOME to
    /// that temp dir, or `temp.path()` directly. Every caller that derives it
    /// from `default_data_dir()` asserts it is under the temp dir before its
    /// first write, so this writes nothing outside the temp tree.
    fn store_home_cmd_test_principal(data_dir: &Path, principal_id: &str) -> String {
        fs::create_dir_all(data_dir).unwrap();
        let now = elastos_server::auth::now_ts();
        let binding = elastos_runtime::auth::ProofBinding::passkey_webauthn(
            elastos_runtime::auth::PasskeyWebAuthnBinding {
                credential_id: format!("fixture-{principal_id}"),
                public_key: "fixture-public-key".to_string(),
                sign_count: 1,
                user_verified: true,
                origin: "http://localhost".to_string(),
                rp_id: "localhost".to_string(),
                created_at: now,
                last_used_at: now,
                revoked_at: None,
            },
        );
        let stored = elastos_server::auth::upsert_principal_for_binding_as_role_named(
            data_dir,
            binding,
            principal_id.to_string(),
            elastos_server::auth::RuntimePrincipalRole::Guest,
            None,
            now,
        )
        .expect("fixture principal must be stored through the production store");
        assert_eq!(stored.principal_id, principal_id);
        stored.proof_binding_id
    }

    fn store_home_cmd_live_grant(
        data_dir: &Path,
        principal_id: &str,
        session_id: &str,
        grant_id: &str,
        proof_binding_id: &str,
    ) {
        let now = elastos_server::auth::now_ts();
        elastos_server::auth::store_session_grant(
            data_dir,
            elastos_runtime::auth::AuthSessionGrantV1 {
                principal_did: None,
                schema: elastos_runtime::auth::AuthSessionGrantV1::SCHEMA.to_string(),
                grant_id: grant_id.to_string(),
                session_id: session_id.to_string(),
                principal_id: principal_id.to_string(),
                proof_binding_id: proof_binding_id.to_string(),
                issued_at: now,
                expires_at: now + 300,
                apps: vec!["home".to_string()],
            },
        )
        .unwrap();
    }

    #[test]
    fn gateway_owned_home_cli_authority_helper_reads_gateway_env() {
        let _guard = HOME_CMD_ENV_LOCK.blocking_lock();
        let temp = tempfile::tempdir().unwrap();
        let _home = ScopedEnvVar::set("HOME", temp.path().join("home"));
        let _xdg_data_home = ScopedEnvVar::set("XDG_DATA_HOME", temp.path().join("xdg"));
        let data_dir = default_data_dir();
        assert!(
            data_dir.starts_with(temp.path()),
            "fixture data_dir {} escapes the test temp dir",
            data_dir.display()
        );
        let proof_binding_id = store_home_cmd_test_principal(&data_dir, "principal-a");
        let _owned =
            ScopedEnvVar::set(crate::runtime_control::GATEWAY_OWNED_HOME_TERMINAL_ENV, "1");
        let _principal = ScopedEnvVar::set(
            elastos_server::api::gateway::HOME_CLI_AUTH_CONTEXT_PRINCIPAL_ID_ENV,
            "principal-a",
        );
        let _session = ScopedEnvVar::set(
            elastos_server::api::gateway::HOME_CLI_AUTH_CONTEXT_SESSION_ID_ENV,
            "session-a",
        );
        let _proof = ScopedEnvVar::set(
            elastos_server::api::gateway::HOME_CLI_AUTH_CONTEXT_PROOF_BINDING_ID_ENV,
            "",
        );
        let _grant = ScopedEnvVar::set(
            elastos_server::api::gateway::HOME_CLI_AUTH_CONTEXT_GRANT_ID_ENV,
            "grant-a",
        );
        let _gateway = ScopedEnvVar::set(
            elastos_server::api::gateway::HOME_CLI_GATEWAY_API_URL_ENV,
            "http://localhost:61180/",
        );

        assert!(
            !elastos_server::api::gateway::gateway_owned_home_cli_authority_available(&data_dir)
        );
        let missing = gather_home_cli_session_status();
        assert_eq!(missing.mode, "browser_pty");
        assert_eq!(
            missing.passkey_state,
            "browser Home terminal missing launch authority"
        );
        assert_eq!(
            gateway_home_cli_api_url().as_deref(),
            Some("http://localhost:61180")
        );

        store_home_cmd_live_grant(
            &data_dir,
            "principal-a",
            "session-a",
            "grant-a",
            &proof_binding_id,
        );
        let _proof_live = ScopedEnvVar::set(
            elastos_server::api::gateway::HOME_CLI_AUTH_CONTEXT_PROOF_BINDING_ID_ENV,
            proof_binding_id,
        );
        assert!(
            elastos_server::api::gateway::gateway_owned_home_cli_authority_available(&data_dir)
        );
        let status = gather_home_cli_session_status();
        assert_eq!(status.mode, "browser_pty");
        assert_eq!(
            status.passkey_state,
            "launch-token authorized browser Home session"
        );
    }

    #[tokio::test]
    async fn gateway_owned_home_summary_projection_requires_gateway_api_url() {
        let _guard = HOME_CMD_ENV_LOCK.lock().await;
        let temp = tempfile::tempdir().unwrap();
        let _owned =
            ScopedEnvVar::set(crate::runtime_control::GATEWAY_OWNED_HOME_TERMINAL_ENV, "1");
        let _gateway = ScopedEnvVar::set(
            elastos_server::api::gateway::HOME_CLI_GATEWAY_API_URL_ENV,
            "",
        );

        let err = gather_home_summary_projection(temp.path(), Some("http://127.0.0.1:1"))
            .await
            .unwrap_err()
            .to_string();

        assert!(err.contains("gateway-owned Home CLI summary unavailable"));
        assert!(err.contains("missing gateway API URL"));
    }

    #[tokio::test]
    async fn gateway_owned_home_snapshot_propagates_summary_failure() {
        let _guard = HOME_CMD_ENV_LOCK.lock().await;
        let temp = tempfile::tempdir().unwrap();
        let _home = ScopedEnvVar::set("HOME", temp.path().join("home"));
        let _xdg_data_home = ScopedEnvVar::set("XDG_DATA_HOME", temp.path().join("xdg"));
        let _coords = ScopedEnvVar::set(
            "ELASTOS_RUNTIME_COORDS_FILE",
            temp.path().join("missing-runtime-coords.json"),
        );
        let _owned =
            ScopedEnvVar::set(crate::runtime_control::GATEWAY_OWNED_HOME_TERMINAL_ENV, "1");
        let _gateway = ScopedEnvVar::set(
            elastos_server::api::gateway::HOME_CLI_GATEWAY_API_URL_ENV,
            "",
        );

        let err = gather_snapshot().await.unwrap_err().to_string();

        assert!(err.contains("gateway-owned Home CLI summary unavailable"));
        assert!(err.contains("missing gateway API URL"));
    }

    #[tokio::test]
    async fn gateway_owned_home_summary_projection_fails_on_gateway_http_error() {
        let _guard = HOME_CMD_ENV_LOCK.lock().await;
        let temp = tempfile::tempdir().unwrap();
        let _home = ScopedEnvVar::set("HOME", temp.path().join("home"));
        let _xdg_data_home = ScopedEnvVar::set("XDG_DATA_HOME", temp.path().join("xdg"));
        // Stored in the data dir the call passes, so record and token agree.
        store_home_cmd_test_principal(temp.path(), "person:test-home-cli");
        let _coords = ScopedEnvVar::set(
            "ELASTOS_RUNTIME_COORDS_FILE",
            temp.path().join("missing-runtime-coords.json"),
        );
        // A plain thread answers, so the reply never waits on the test's own
        // runtime. The accept deadline turns an early refusal into a red, not a hang.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || -> std::io::Result<()> {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            let (mut socket, _) = loop {
                match listener.accept() {
                    Ok(accepted) => break accepted,
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        if std::time::Instant::now() >= deadline {
                            return Err(std::io::Error::new(
                                std::io::ErrorKind::TimedOut,
                                "gateway stub got no request within its accept deadline",
                            ));
                        }
                        std::thread::sleep(std::time::Duration::from_millis(10));
                    }
                    Err(err) => return Err(err),
                }
            };
            // macOS inherits the listener's nonblocking mode. Wait for HTTP
            // bytes even when accept wins the race with the client's first write;
            // the read timeout keeps a silent client from hanging past the deadline.
            socket.set_nonblocking(false)?;
            socket.set_read_timeout(Some(
                deadline
                    .saturating_duration_since(std::time::Instant::now())
                    .max(std::time::Duration::from_millis(1)),
            ))?;
            let mut request = [0u8; 1024];
            let mut read = 0;
            while !request[..read]
                .windows(4)
                .any(|window| window == b"\r\n\r\n")
            {
                let n = std::io::Read::read(&mut socket, &mut request[read..])?;
                if n == 0 {
                    break;
                }
                read += n;
            }
            std::io::Write::write_all(
                &mut socket,
                b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\n\r\n",
            )
        });

        let _owned =
            ScopedEnvVar::set(crate::runtime_control::GATEWAY_OWNED_HOME_TERMINAL_ENV, "1");
        let _principal = ScopedEnvVar::set(
            elastos_server::api::gateway::HOME_CLI_AUTH_CONTEXT_PRINCIPAL_ID_ENV,
            "person:test-home-cli",
        );
        let _session = ScopedEnvVar::set(
            elastos_server::api::gateway::HOME_CLI_AUTH_CONTEXT_SESSION_ID_ENV,
            "session-test-home-cli",
        );
        let _proof = ScopedEnvVar::set(
            elastos_server::api::gateway::HOME_CLI_AUTH_CONTEXT_PROOF_BINDING_ID_ENV,
            "",
        );
        let _grant = ScopedEnvVar::set(
            elastos_server::api::gateway::HOME_CLI_AUTH_CONTEXT_GRANT_ID_ENV,
            "grant-test-home-cli",
        );
        let _gateway = ScopedEnvVar::set(
            elastos_server::api::gateway::HOME_CLI_GATEWAY_API_URL_ENV,
            format!("http://{addr}"),
        );

        let failure = gather_home_summary_projection(temp.path(), None)
            .await
            .unwrap_err();
        let err = failure.to_string();

        // Gathered before the join, so a refusal shows its own full reason chain.
        let reached = server.join().expect("gateway stub thread panicked");
        assert!(
            reached.is_ok(),
            "the guarded call must reach the gateway stub and get its 503: {failure:#}"
        );
        assert!(err.contains("gateway-owned Home CLI summary unavailable"));
        assert!(err.contains("returned 503 Service Unavailable"));
    }

    #[tokio::test]
    async fn native_home_summary_projection_is_optional_without_gateway() {
        let _guard = HOME_CMD_ENV_LOCK.lock().await;
        let temp = tempfile::tempdir().unwrap();
        let _owned =
            ScopedEnvVar::set(crate::runtime_control::GATEWAY_OWNED_HOME_TERMINAL_ENV, "0");
        let _gateway = ScopedEnvVar::set(
            elastos_server::api::gateway::HOME_CLI_GATEWAY_API_URL_ENV,
            "",
        );

        let projection = gather_home_summary_projection(temp.path(), None)
            .await
            .unwrap();

        assert!(projection.is_none());
    }

    #[tokio::test]
    async fn gateway_owned_home_snapshot_uses_admitted_summary_shared_facts() {
        let _guard = HOME_CMD_ENV_LOCK.lock().await;
        let temp = tempfile::tempdir().unwrap();
        let _home = ScopedEnvVar::set("HOME", temp.path().join("home"));
        let _xdg_data_home = ScopedEnvVar::set("XDG_DATA_HOME", temp.path().join("xdg"));
        let _owned =
            ScopedEnvVar::set(crate::runtime_control::GATEWAY_OWNED_HOME_TERMINAL_ENV, "1");
        // The env names the principal the store holds: a failure here leaves the
        // test without a stored record, rather than with a poisoned env.
        let data_dir = default_data_dir();
        assert!(
            data_dir.starts_with(temp.path()),
            "fixture data_dir {} escapes the test temp dir",
            data_dir.display()
        );
        let proof_binding_id = store_home_cmd_test_principal(&data_dir, "person:v07-admin");
        store_home_cmd_live_grant(
            &data_dir,
            "person:v07-admin",
            "session-v07-admin",
            "grant-v07-admin",
            &proof_binding_id,
        );
        let _principal = ScopedEnvVar::set(
            elastos_server::api::gateway::HOME_CLI_AUTH_CONTEXT_PRINCIPAL_ID_ENV,
            "person:v07-admin",
        );
        let _session = ScopedEnvVar::set(
            elastos_server::api::gateway::HOME_CLI_AUTH_CONTEXT_SESSION_ID_ENV,
            "session-v07-admin",
        );
        let _proof = ScopedEnvVar::set(
            elastos_server::api::gateway::HOME_CLI_AUTH_CONTEXT_PROOF_BINDING_ID_ENV,
            proof_binding_id,
        );
        let _grant = ScopedEnvVar::set(
            elastos_server::api::gateway::HOME_CLI_AUTH_CONTEXT_GRANT_ID_ENV,
            "grant-v07-admin",
        );
        write_home_cmd_test_capsule(&data_dir, "home-gui", "shell", Vec::new());
        write_home_cmd_test_capsule(&data_dir, "home-cli", "shell", Vec::new());
        write_home_cmd_active_shell_state(&data_dir, "person:v07-admin", "home-gui");

        let projection: HomeSummaryFactsProjection = serde_json::from_value(serde_json::json!({
            "runtime": {
                "running": true,
                "kind": "managed-home",
                "version": "0.7.0-dev",
                "api_url": "http://127.0.0.1:65123",
                "pid": 42,
                "running_capsules": ["home-cli"],
                "note": "ready"
            },
            "identity": {
                "profile": {
                    "display_name": "v0.7 Admin",
                    "handle": "person:v07-admin"
                }
            },
            "authority": {
                "signed_in": true,
                "principal_id": "person:v07-admin"
            },
            "active_shell": {
                "schema": "elastos.home.active-shell/v1",
                "active": "home-cli"
            },
            "notifications": {
                "unread_count": 1,
                "attention_count": 1,
                "entries": [{
                    "id": "notice-a",
                    "source_app": "inbox",
                    "kind": "inbox.pending",
                    "title": "Pending request",
                    "body": "One pending request needs review",
                    "severity": "attention",
                    "read": false,
                    "created_at": 1
                }]
            },
            "capsule_catalog": {
                "schema": "elastos.capsules.catalog/v1",
                "capsules": [{"name": "home-gui"}, {"name": "home-cli"}]
            },
            "capsule_interfaces": {
                "schema": "elastos.capsules.interfaces/v1",
                "interfaces": []
            },
            "targets": []
        }))
        .unwrap();
        let snapshot = gather_snapshot_from_parts(
            &data_dir,
            true,
            None,
            RuntimeStatus::default(),
            Some(projection),
        )
        .await
        .unwrap();

        assert_eq!(snapshot.user, "v0.7 Admin");
        assert_eq!(snapshot.nickname.as_deref(), Some("v0.7 Admin"));
        assert_eq!(snapshot.did.as_deref(), Some("person:v07-admin"));
        assert!(snapshot.runtime.running);
        assert_eq!(
            snapshot.runtime.api_url.as_deref(),
            Some("http://127.0.0.1:65123")
        );
        assert_eq!(snapshot.notifications.unread_count, 1);
        assert_eq!(snapshot.notifications.attention_count, 1);
        assert_eq!(snapshot.active_shell["active"], "home-cli");
        // The lookup must read this temp dir's authority, not another Home's.
        assert_eq!(snapshot.session.mode, "browser_pty");
        assert_eq!(
            snapshot.session.passkey_state,
            "launch-token authorized browser Home session"
        );
    }

    #[tokio::test]
    async fn gateway_owned_home_snapshot_rejects_unsigned_summary_authority() {
        let _guard = HOME_CMD_ENV_LOCK.lock().await;
        let temp = tempfile::tempdir().unwrap();
        let _home = ScopedEnvVar::set("HOME", temp.path().join("home"));
        let _xdg_data_home = ScopedEnvVar::set("XDG_DATA_HOME", temp.path().join("xdg"));
        let _owned =
            ScopedEnvVar::set(crate::runtime_control::GATEWAY_OWNED_HOME_TERMINAL_ENV, "1");
        // The env names the principal the store holds: a failure here leaves the
        // test without a stored record, rather than with a poisoned env.
        let data_dir = default_data_dir();
        assert!(
            data_dir.starts_with(temp.path()),
            "fixture data_dir {} escapes the test temp dir",
            data_dir.display()
        );
        store_home_cmd_test_principal(&data_dir, "person:v07-admin");
        let _principal = ScopedEnvVar::set(
            elastos_server::api::gateway::HOME_CLI_AUTH_CONTEXT_PRINCIPAL_ID_ENV,
            "person:v07-admin",
        );
        let _session = ScopedEnvVar::set(
            elastos_server::api::gateway::HOME_CLI_AUTH_CONTEXT_SESSION_ID_ENV,
            "session-v07-admin",
        );
        let _proof = ScopedEnvVar::set(
            elastos_server::api::gateway::HOME_CLI_AUTH_CONTEXT_PROOF_BINDING_ID_ENV,
            "",
        );
        let _grant = ScopedEnvVar::set(
            elastos_server::api::gateway::HOME_CLI_AUTH_CONTEXT_GRANT_ID_ENV,
            "grant-v07-admin",
        );
        let projection: HomeSummaryFactsProjection = serde_json::from_value(serde_json::json!({
            "authority": {
                "signed_in": false,
                "principal_id": "person:v07-admin"
            },
            "active_shell": {
                "schema": "elastos.home.active-shell/v1",
                "active": "home-cli"
            },
            "notifications": {
                "unread_count": 0,
                "attention_count": 0,
                "entries": []
            },
            "capsule_catalog": {
                "schema": "elastos.capsules.catalog/v1",
                "capsules": []
            },
            "capsule_interfaces": {
                "schema": "elastos.capsules.interfaces/v1",
                "interfaces": []
            },
            "targets": []
        }))
        .unwrap();

        let err = gather_snapshot_from_parts(
            &data_dir,
            true,
            None,
            RuntimeStatus::default(),
            Some(projection),
        )
        .await
        .unwrap_err()
        .to_string();

        assert!(err.contains("gateway-owned Home CLI summary unavailable"));
        assert!(err.contains("missing admitted authority"));
    }

    #[tokio::test]
    async fn gateway_owned_home_snapshot_rejects_mismatched_summary_authority() {
        let _guard = HOME_CMD_ENV_LOCK.lock().await;
        let temp = tempfile::tempdir().unwrap();
        let _home = ScopedEnvVar::set("HOME", temp.path().join("home"));
        let _xdg_data_home = ScopedEnvVar::set("XDG_DATA_HOME", temp.path().join("xdg"));
        let _owned =
            ScopedEnvVar::set(crate::runtime_control::GATEWAY_OWNED_HOME_TERMINAL_ENV, "1");
        // The env names the principal the store holds: a failure here leaves the
        // test without a stored record, rather than with a poisoned env.
        let data_dir = default_data_dir();
        assert!(
            data_dir.starts_with(temp.path()),
            "fixture data_dir {} escapes the test temp dir",
            data_dir.display()
        );
        store_home_cmd_test_principal(&data_dir, "person:v07-admin");
        let _principal = ScopedEnvVar::set(
            elastos_server::api::gateway::HOME_CLI_AUTH_CONTEXT_PRINCIPAL_ID_ENV,
            "person:v07-admin",
        );
        let _session = ScopedEnvVar::set(
            elastos_server::api::gateway::HOME_CLI_AUTH_CONTEXT_SESSION_ID_ENV,
            "session-v07-admin",
        );
        let _proof = ScopedEnvVar::set(
            elastos_server::api::gateway::HOME_CLI_AUTH_CONTEXT_PROOF_BINDING_ID_ENV,
            "",
        );
        let _grant = ScopedEnvVar::set(
            elastos_server::api::gateway::HOME_CLI_AUTH_CONTEXT_GRANT_ID_ENV,
            "grant-v07-admin",
        );
        let projection: HomeSummaryFactsProjection = serde_json::from_value(serde_json::json!({
            "authority": {
                "signed_in": true,
                "principal_id": "person:other"
            },
            "active_shell": {
                "schema": "elastos.home.active-shell/v1",
                "active": "home-cli"
            },
            "notifications": {
                "unread_count": 0,
                "attention_count": 0,
                "entries": []
            },
            "capsule_catalog": {
                "schema": "elastos.capsules.catalog/v1",
                "capsules": []
            },
            "capsule_interfaces": {
                "schema": "elastos.capsules.interfaces/v1",
                "interfaces": []
            },
            "targets": []
        }))
        .unwrap();

        let err = gather_snapshot_from_parts(
            &data_dir,
            true,
            None,
            RuntimeStatus::default(),
            Some(projection),
        )
        .await
        .unwrap_err()
        .to_string();

        assert!(err.contains("gateway-owned Home CLI summary unavailable"));
        assert!(err.contains("admitted principal mismatch"));
    }

    fn sample_snapshot_with_components(names: &[&str]) -> HomeSnapshot {
        let components = names
            .iter()
            .map(|name| ComponentStatus {
                name: (*name).to_string(),
                kind: "provider".to_string(),
                installed: true,
                available: true,
                source: "installed".to_string(),
                installed_path: format!("/tmp/{}", name),
                resolved_path: Some(format!("/tmp/{}", name)),
            })
            .collect();

        HomeSnapshot {
            version: "test".to_string(),
            user: "tester".to_string(),
            nickname: Some("tester".to_string()),
            did: None,
            session: HomeCliSessionStatus {
                mode: "native_terminal".to_string(),
                passkey_state: "local operator session; no browser passkey active".to_string(),
            },
            data_dir: "/tmp/elastos".to_string(),
            source: None,
            runtime: RuntimeStatus {
                running: true,
                kind: None,
                version: None,
                api_url: None,
                pid: None,
                peer_count: None,
                community: None,
                ticket: None,
                running_capsules: Vec::new(),
                note: None,
            },
            platform_layers: Vec::new(),
            system_services: Vec::new(),
            services: None,
            active_shell: serde_json::json!({
                "schema": "elastos.home.active-shell/v1",
                "active": "home-cli",
                "candidates": []
            }),
            targets: Vec::new(),
            room: RoomStatus::default(),
            people: PeopleStatus::default(),
            notifications: NotificationStatus::default(),
            roots: Vec::new(),
            components,
            cached_capsules: Vec::new(),
            capsule_catalog: None,
            capsule_interfaces: None,
            command_groups: Vec::new(),
            actions: Vec::new(),
            notice: None,
            nickname_error: None,
        }
    }

    fn write_home_cmd_test_capsule(
        data_dir: &Path,
        name: &str,
        role: &str,
        interfaces: Vec<serde_json::Value>,
    ) {
        activate_home_cmd_test_capsule(data_dir, name);
        let capsule_dir = data_dir.join("capsules").join(name);
        fs::create_dir_all(capsule_dir.join("browser")).unwrap();
        fs::write(capsule_dir.join(format!("{name}.wasm")), b"\0asm").unwrap();
        fs::write(
            capsule_dir.join("browser").join("index.html"),
            "<!doctype html><title>Test capsule</title>",
        )
        .unwrap();
        fs::write(
            capsule_dir.join("capsule.json"),
            serde_json::to_vec_pretty(&serde_json::json!({
                "schema": "elastos.capsule/v1",
                "name": name,
                "version": "0.1.0",
                "description": format!("{name} test capsule"),
                "author": "elastos",
                "role": role,
                "type": "wasm",
                "entrypoint": format!("{name}.wasm"),
                "interfaces": interfaces
            }))
            .unwrap(),
        )
        .unwrap();
    }

    fn activate_home_cmd_test_capsule(data_dir: &Path, name: &str) {
        fs::create_dir_all(data_dir).unwrap();
        let path = data_dir.join("components.json");
        let mut components = fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
            .unwrap_or_else(|| {
                serde_json::json!({
                    "external": {},
                    "capsules": {},
                    "profiles": {}
                })
            });
        components["external"][name] = serde_json::json!({
            "install_path": format!("capsules/{name}"),
            "platforms": {}
        });
        fs::write(path, serde_json::to_vec_pretty(&components).unwrap()).unwrap();
    }

    fn write_home_cmd_active_shell_state(data_dir: &Path, principal_id: &str, active: &str) {
        use sha2::Digest;
        let digest = sha2::Sha256::digest(principal_id.as_bytes());
        let localhost_root = format!("localhost://Users/{}", hex::encode(&digest[..12]));
        let state_uri = format!("{localhost_root}/.AppData/ElastOS/Home/active-shell.json");
        let state_path = elastos_common::localhost::rooted_localhost_fs_path(data_dir, &state_uri)
            .expect("valid active shell state path");
        fs::create_dir_all(state_path.parent().unwrap()).unwrap();
        fs::write(
            state_path,
            serde_json::to_vec_pretty(&serde_json::json!({
                "schema": "elastos.home.active-shell/v1",
                "principal_id": principal_id,
                "localhost_root": localhost_root,
                "active": active
            }))
            .unwrap(),
        )
        .unwrap();
    }

    #[tokio::test]
    async fn home_snapshot_uses_native_shell_catalog_and_interface_facts() {
        let _guard = HOME_CMD_ENV_LOCK.lock().await;
        let temp = tempfile::tempdir().unwrap();
        let _home = ScopedEnvVar::set("HOME", temp.path().join("home"));
        let _xdg_data_home = ScopedEnvVar::set("XDG_DATA_HOME", temp.path().join("xdg"));
        let _coords = ScopedEnvVar::set(
            "ELASTOS_RUNTIME_COORDS_FILE",
            temp.path().join("missing-runtime-coords.json"),
        );
        let _owned =
            ScopedEnvVar::set(crate::runtime_control::GATEWAY_OWNED_HOME_TERMINAL_ENV, "0");
        let _gateway = ScopedEnvVar::set(
            elastos_server::api::gateway::HOME_CLI_GATEWAY_API_URL_ENV,
            "",
        );
        let data_dir = default_data_dir();
        assert!(
            data_dir.starts_with(temp.path()),
            "fixture data_dir {} escapes the test temp dir",
            data_dir.display()
        );
        // The desktop and Terminal as they ship: sealed apps that need no setting.
        for (name, manifest) in [
            (
                "home-desk",
                include_str!("../../../../capsules/home-desk/capsule.json"),
            ),
            (
                "home-cli",
                include_str!("../../../../capsules/home-cli/capsule.json"),
            ),
        ] {
            activate_home_cmd_test_capsule(&data_dir, name);
            let view = data_dir.join("capsules").join(name);
            fs::create_dir_all(&view).unwrap();
            fs::write(view.join("capsule.json"), manifest).unwrap();
            fs::write(view.join(format!("{name}.component.wasm")), b"\0asm").unwrap();
        }
        write_home_cmd_active_shell_state(&data_dir, "person:test-home-cli", "home-cli");

        let snapshot = gather_snapshot().await.unwrap();

        assert_eq!(
            snapshot.active_shell["schema"],
            "elastos.home.active-shell/v1"
        );
        assert_eq!(snapshot.active_shell["active"], "home-desk");
        let shell_candidates = snapshot.active_shell["candidates"].as_array().unwrap();
        assert!(shell_candidates
            .iter()
            .any(|candidate| candidate["name"] == "home-cli"));
        assert!(shell_candidates
            .iter()
            .any(|candidate| candidate["name"] == "home-desk"));

        let catalog = snapshot.capsule_catalog.as_ref().unwrap();
        assert_eq!(catalog["schema"], "elastos.capsules.catalog/v1");
        let capsules = catalog["capsules"].as_array().unwrap();
        assert!(capsules
            .iter()
            .any(|capsule| capsule["name"] == "home-cli" && capsule["launchable"] == true));
        assert!(capsules
            .iter()
            .any(|capsule| capsule["name"] == "home-desk" && capsule["launchable"] == true));
        assert!(capsules.iter().all(|capsule| {
            capsule["name"] != "gba-emulator" && capsule["name"] != "gba-nonogram"
        }));

        let interfaces = snapshot.capsule_interfaces.as_ref().unwrap();
        assert_eq!(interfaces["schema"], "elastos.capsules.interfaces/v1");
        assert!(interfaces["interfaces"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["capsule"] == "home-cli"
                && entry["interface"]["id"] == "elastos.shell.cli"));

        assert_eq!(
            snapshot.services.as_ref().unwrap()["schema"],
            "elastos.runtime.services/v1"
        );
        assert_eq!(snapshot.people.contact_count, 0);
        assert_eq!(snapshot.notifications.unread_count, 0);
        assert!(!snapshot.room.room_slug.is_empty());
    }

    #[test]
    fn home_summary_projection_deserializes_gateway_home_facts() {
        let projection: HomeSummaryFactsProjection = serde_json::from_value(serde_json::json!({
            "runtime": {
                "running": true,
                "kind": "managed-home",
                "version": "0.5.0-dev",
                "api_url": "http://127.0.0.1:65097",
                "pid": 42,
                "running_capsules": [],
                "note": null
            },
            "identity": {
                "profile": {
                    "display_name": "Owner",
                    "handle": "person:owner"
                }
            },
            "authority": {
                "signed_in": true,
                "principal_id": "person:owner"
            },
            "active_shell": {
                "schema": "elastos.home.active-shell/v1",
                "active": "home-cli"
            },
            "people": {
                "schema": "elastos.people.contacts/v1",
                "contact_count": 1,
                "contacts": [{
                    "contact_id": "contact-a",
                    "display_name": "Owner",
                    "relationship": "accepted",
                    "conversation_id": "direct:v1:contact-a",
                    "can_message": true
                }],
                "service_offer_count": 2,
                "service_offers": [{"offer_id": "offer-a"}, {"offer_id": "offer-b"}]
            },
            "services": {
                "schema": "elastos.runtime.services/v1",
                "local_offer_count": 1,
                "remote_offer_count": 1,
                "grant_model": "principal_scoped_provider_grant"
            },
            "notifications": {
                "unread_count": 1,
                "attention_count": 1,
                "entries": [{
                    "id": "notice-a",
                    "source_app": "wallet",
                    "kind": "wallet.approval",
                    "title": "Approve transaction",
                    "body": "Approve a pending request",
                    "severity": "attention",
                    "read": false,
                    "created_at": 1
                }]
            },
            "capsule_catalog": {
                "schema": "elastos.capsules.catalog/v1",
                "capsules": [{"name": "browser"}]
            },
            "capsule_interfaces": {
                "schema": "elastos.capsules.interfaces/v1",
                "interfaces": [{"capsule": "browser"}]
            },
            "targets": [{
                "target": "browser",
                "title": "Browser",
                "description": "Browse websites from this Home.",
                "route": "/apps/browser/",
                "attach_kind": "iframe",
                "role": "app",
                "target_kind": "object",
                "viewer": "gba-emulator",
                "viewer_title": "GBA Emulator"
            }]
        }))
        .unwrap();

        assert_eq!(projection.people.contact_count, 1);
        assert_eq!(projection.people.service_offers.len(), 2);
        assert!(projection.runtime.as_ref().unwrap().running);
        assert_eq!(
            projection
                .identity
                .as_ref()
                .unwrap()
                .profile
                .as_ref()
                .unwrap()
                .display_name,
            "Owner"
        );
        assert_eq!(
            projection.authority.as_ref().unwrap().principal_id,
            "person:owner"
        );
        assert!(projection.authority.as_ref().unwrap().signed_in);
        assert_eq!(
            projection.active_shell.as_ref().unwrap()["active"],
            "home-cli"
        );
        assert_eq!(
            projection.capsule_catalog.as_ref().unwrap()["schema"],
            "elastos.capsules.catalog/v1"
        );
        assert_eq!(
            projection.capsule_interfaces.as_ref().unwrap()["schema"],
            "elastos.capsules.interfaces/v1"
        );
        assert_eq!(
            projection.services.unwrap()["schema"],
            "elastos.runtime.services/v1"
        );
        assert_eq!(projection.notifications.attention_count, 1);
        assert_eq!(projection.targets[0].target, "browser");
        assert_eq!(
            projection.targets[0].viewer.as_deref(),
            Some("gba-emulator")
        );
        assert_eq!(
            projection.notifications.entries[0].severity,
            "attention".to_string()
        );
    }

    #[test]
    fn notification_open_gui_refs_become_explicit_home_snapshot_actions() {
        let mut snapshot = sample_snapshot_with_components(&[]);
        snapshot
            .notifications
            .entries
            .push(NotificationEntryStatus {
                id: "wallet-signing:tx-1".to_string(),
                source_app: "wallet".to_string(),
                kind: "wallet_signing_request".to_string(),
                title: "Wallet signature requested".to_string(),
                body: "ela.city wants Wallet to sign a transaction.".to_string(),
                action_ref: Some(NotificationActionRefStatus {
                    app: "wallet".to_string(),
                    action_id: "open-gui:wallet".to_string(),
                }),
                read: false,
                severity: "attention".to_string(),
            });

        let actions = gather_notification_host_actions(&snapshot);

        assert_eq!(actions.len(), 1);
        assert_eq!(actions[0].id, "open-gui:wallet");
        assert_eq!(actions[0].command, "home: open Wallet");

        snapshot.actions.extend(actions);
        assert_eq!(
            home_terminal_host_intent_for_action("open-gui:wallet", &snapshot).unwrap(),
            serde_json::json!({
                "schema": "elastos.home.terminal-host-intent/v1",
                "action": "switch-shell-open-target",
                "action_id": "open-gui:wallet",
                "target": "wallet",
            })
        );
    }

    #[test]
    fn home_intent_accepts_structured_home_cli_invoke() {
        let intent: HomeIntent = serde_json::from_value(serde_json::json!({
            "action": "invoke",
            "invoke": {
                "capsule": "browser",
                "interface": "elastos.browser.page",
                "method": "page_status",
                "resource": "elastos://browser/page",
                "input": {}
            }
        }))
        .unwrap();
        let invoke = intent.invoke.expect("invoke payload");
        assert_eq!(intent.action, "invoke");
        assert_eq!(invoke.capsule, "browser");
        assert_eq!(invoke.interface_id, "elastos.browser.page");
        assert_eq!(invoke.method, "page_status");
        assert_eq!(invoke.resource, "elastos://browser/page");
    }

    #[test]
    fn people_actions_map_to_runtime_people_routes() {
        let cases = [(
            "people-remove-contact:contact-1",
            "/api/apps/people/contacts/remove",
            serde_json::json!({ "contact_id": "contact-1" }),
        )];

        for (action_id, path, body) in cases {
            let action = people_api_action(action_id)
                .unwrap_or_else(|| panic!("missing People action plan for {action_id}"))
                .unwrap();
            assert_eq!(action.path, path);
            assert_eq!(action.body, body);
        }
        assert!(people_api_action("people-message:contact-1").is_none());
        assert!(people_api_action("people-remove-contact:")
            .expect("remove action should parse")
            .is_err());
    }

    #[test]
    fn home_terminal_people_message_hands_off_to_desktop_chat() {
        let mut snapshot = sample_snapshot_with_components(&[]);
        snapshot.session.mode = "browser_pty".to_string();
        snapshot.people.contacts.push(PeopleContactStatus {
            contact_id: "contact-alice".to_string(),
            display_name: "Alice".to_string(),
            relationship: "conversation".to_string(),
            conversation_id: Some("direct:v1:alice".to_string()),
            can_message: true,
            ..PeopleContactStatus::default()
        });

        assert_eq!(
            home_terminal_host_intent_for_action("people-message:contact-alice", &snapshot)
                .unwrap(),
            serde_json::json!({
                "schema": "elastos.home.terminal-host-intent/v1",
                "action": "switch-shell-open-target",
                "action_id": "people-message:contact-alice",
                "target": "chat-room",
                "source": "people-contact",
                "contact_id": "contact-alice",
                "query": { "conversation_id": "direct:v1:alice" },
            })
        );

        snapshot.people.contacts[0].conversation_id = None;
        assert!(
            home_terminal_host_intent_for_action("people-message:contact-alice", &snapshot)
                .is_none()
        );
        snapshot.people.contacts[0].conversation_id = Some("direct:v1:alice".to_string());
        snapshot.people.contacts[0].can_message = false;
        assert!(
            home_terminal_host_intent_for_action("people-message:contact-alice", &snapshot)
                .is_none()
        );
        snapshot.people.contacts[0].can_message = true;
        snapshot.session.mode = "native_terminal".to_string();
        assert!(
            home_terminal_host_intent_for_action("people-message:contact-alice", &snapshot)
                .is_none()
        );
    }

    #[tokio::test]
    async fn community_recovery_cli_status_uses_its_local_shell_authority() {
        use axum::{
            http::HeaderMap,
            routing::{get, post},
            Json, Router,
        };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let detached = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let detached_by_server = detached.clone();
        let app = Router::new()
            .route("/api/auth/attach", post(|Json(body): Json<serde_json::Value>| async move {
                assert_eq!(body["scope"], "shell");
                Json(serde_json::json!({"token":"fixture-status-token"}))
            }))
            .route("/api/community/status", get(|headers: HeaderMap| async move {
                assert_eq!(headers["authorization"], "Bearer fixture-status-token");
                Json(serde_json::json!({"state":"reconnecting", "connected":false,
                    "detail":"Reconnecting to Community. Next check in 5 seconds.", "next_retry_seconds":5}))
            }))
            .route("/api/auth/detach",post(move |headers: HeaderMap| {
                let detached = detached_by_server.clone();
                async move {
                    assert_eq!(headers["authorization"],"Bearer fixture-status-token");
                    detached.store(true,std::sync::atomic::Ordering::SeqCst);
                    axum::http::StatusCode::NO_CONTENT
                }
            }));
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let coords = runtime_control::RuntimeCoords {
            api_url: format!("http://{address}"),
            attach_secret: "fixture-status-secret".into(),
            pid: 0,
            runtime_kind: "gateway".into(),
            binary_sha256: String::new(),
            policy_sha256: String::new(),
            dependency_sha256: String::new(),
            generation: String::new(),
            process_start: String::new(),
            home_url: String::new(),
        };
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(3))
            .build()
            .unwrap();
        let token = attach_status_shell(&client, &coords).await.unwrap();
        let status = fetch_community_status(&client, &coords.api_url, &token)
            .await
            .unwrap();
        assert_eq!(status["state"], "reconnecting");
        assert_eq!(status["connected"], false);
        assert_eq!(status["next_retry_seconds"], 5);
        detach_status_shell(&client, &coords.api_url, &token).await;
        assert!(detached.load(std::sync::atomic::Ordering::SeqCst));
        server.abort();
        assert!(server.await.unwrap_err().is_cancelled());
    }

    #[tokio::test]
    async fn native_terminal_people_message_points_to_desktop_chat_without_native_chat() {
        let mut snapshot = sample_snapshot_with_components(&[]);
        snapshot.session.mode = "native_terminal".to_string();
        snapshot.people.contacts.push(PeopleContactStatus {
            contact_id: "contact-alice".to_string(),
            display_name: "Alice".to_string(),
            relationship: "conversation".to_string(),
            conversation_id: Some("direct:v1:alice".to_string()),
            can_message: true,
            ..PeopleContactStatus::default()
        });
        // Unreachable coords: the hand-off must not touch the Runtime.
        let coords = runtime_control::RuntimeCoords {
            api_url: "http://127.0.0.1:9".to_string(),
            attach_secret: String::new(),
            pid: 0,
            runtime_kind: String::new(),
            binary_sha256: String::new(),
            policy_sha256: String::new(),
            dependency_sha256: String::new(),
            generation: String::new(),
            process_start: String::new(),
            home_url: String::new(),
        };

        let notice = dispatch_people_action("people-message:contact-alice", &snapshot, &coords)
            .await
            .unwrap();
        assert_eq!(notice, "Open Chat on the Desktop to message Alice.");
    }

    #[test]
    fn home_cli_invoke_notice_prefers_runtime_output_target() {
        let invoke = HomeInvokeIntent {
            capsule: "home-cli".to_string(),
            interface_id: "elastos.shell.cli".to_string(),
            method: "capsule.open".to_string(),
            resource: "elastos://capsules/*".to_string(),
            input: serde_json::json!({ "target": "browser" }),
        };
        let notice = format_home_cli_invoke_notice(
            &serde_json::json!({
                "status": "ok",
                "output": {
                    "target": "browser",
                    "route": "/apps/browser/"
                }
            }),
            &invoke,
        );
        assert_text_contains_all(
            "Home CLI invoke notice",
            &notice,
            &[
                "invoke: Runtime confirmed",
                "home-cli",
                "capsule.open",
                "browser",
            ],
        );
        assert!(!notice.contains("opened"));
        assert!(!notice.contains("completed"));
    }

    #[test]
    fn home_cli_requires_exact_invoke_result_binding() {
        let expected = elastos_server::esp_binding::esp_request_binding(
            "home-cli-invoke-test",
            "person:test",
            "marketplace",
            Some("elastos.marketplace.catalog"),
            "capsule.open",
            ["elastos://capsules/*".to_string()],
            &serde_json::json!({ "target": "browser" }),
        );
        let valid = serde_json::json!({
            "schema": "elastos.capsules.invoke-result/v1",
            "status": "ok",
            "request_id": expected.request_id,
            "capsule": expected.capsule,
            "interface": expected.interface,
            "method": expected.method,
            "request_binding": expected,
            "output": { "target": "browser", "route": "/apps/browser/" },
        });
        assert!(validate_home_cli_invoke_result(&valid, &expected).is_ok());

        for (field, replacement) in [
            (
                "schema",
                serde_json::json!("elastos.esp.request-binding/v999"),
            ),
            ("request_id", serde_json::json!("other-request")),
            ("principal", serde_json::json!("person:other")),
            ("capsule", serde_json::json!("browser")),
            ("interface", serde_json::json!("elastos.other")),
            ("method", serde_json::json!("catalog.list")),
            ("resources", serde_json::json!(["elastos://other/*"])),
            ("sha256", serde_json::json!("00".repeat(32))),
            ("bytes", serde_json::json!(999)),
            ("truncated", serde_json::json!(true)),
            ("preview", serde_json::json!({ "target": "other" })),
        ] {
            let mut mutated = valid.clone();
            mutated["request_binding"][field] = replacement;
            assert!(
                validate_home_cli_invoke_result(&mutated, &expected).is_err(),
                "accepted mutated {field} binding"
            );
        }

        for (field, replacement) in [
            ("request_id", serde_json::json!("other-request")),
            ("capsule", serde_json::json!("browser")),
            ("interface", serde_json::json!("elastos.other")),
            ("method", serde_json::json!("catalog.list")),
        ] {
            let mut mutated = valid.clone();
            mutated[field] = replacement;
            assert!(
                validate_home_cli_invoke_result(&mutated, &expected).is_err(),
                "accepted mutated top-level {field}"
            );
        }

        let mut http_only = valid.clone();
        http_only.as_object_mut().unwrap().remove("request_binding");
        assert!(validate_home_cli_invoke_result(&http_only, &expected).is_err());
        let mut missing_output = valid.clone();
        missing_output.as_object_mut().unwrap().remove("output");
        assert!(validate_home_cli_invoke_result(&missing_output, &expected).is_err());
    }

    #[test]
    fn gateway_home_terminal_capsule_actions_do_not_become_host_open_target_intents_by_default() {
        let snapshot = sample_snapshot_with_components(&[]);
        assert!(home_terminal_host_intent_for_action("chat", &snapshot).is_none());
        assert!(home_terminal_host_intent_for_action("capsule-browser", &snapshot).is_none());
        assert!(home_terminal_host_intent_for_action("capsule-gba-ucity", &snapshot).is_none());
        assert!(home_terminal_host_intent_for_action("capsule-home-cli", &snapshot).is_none());
        assert!(home_terminal_host_intent_for_action("open-gui:browser", &snapshot).is_none());

        let mut snapshot_with_open = snapshot.clone();
        snapshot_with_open.actions.push(ActionInfo {
            id: "open-gui:browser".to_string(),
            label: "Open Browser".to_string(),
            description: "Open Browser from a server-issued Home action.".to_string(),
            command: "home: open Browser".to_string(),
            ready: true,
            reason: None,
        });
        let intent =
            home_terminal_host_intent_for_action("open-gui:browser", &snapshot_with_open).unwrap();

        assert_eq!(
            intent,
            serde_json::json!({
                "schema": "elastos.home.terminal-host-intent/v1",
                "action": "switch-shell-open-target",
                "action_id": "open-gui:browser",
                "target": "browser",
            })
        );
        for target in ["wallet", "system", "documents"] {
            let mut snapshot_with_open = snapshot.clone();
            let action_id = format!("open-gui:{target}");
            snapshot_with_open.actions.push(ActionInfo {
                id: action_id.clone(),
                label: format!("Open {target}"),
                description: "Open target from a server-issued Home action.".to_string(),
                command: format!("home: open {target}"),
                ready: true,
                reason: None,
            });
            let intent =
                home_terminal_host_intent_for_action(&action_id, &snapshot_with_open).unwrap();
            assert_eq!(
                intent,
                serde_json::json!({
                    "schema": "elastos.home.terminal-host-intent/v1",
                    "action": "switch-shell-open-target",
                    "action_id": action_id,
                    "target": target,
                })
            );
        }
        assert!(home_terminal_host_intent_for_action("open-gui:home-cli", &snapshot).is_none());
        assert!(home_terminal_host_intent_for_action(
            "inbox-review-notification:wallet-approval-request:wallet-approval:test",
            &snapshot
        )
        .is_none());

        for action_id in ["shell-switch:home-desk", "shell-switch:home-gui"] {
            assert_eq!(
                home_terminal_host_intent_for_action(action_id, &snapshot).unwrap(),
                serde_json::json!({
                    "schema": "elastos.home.terminal-host-intent/v1",
                    "action": "active-shell",
                    "action_id": action_id,
                    "target": "home-desk",
                })
            );
        }
        assert!(home_terminal_host_intent_for_action("shell-switch:home-cli", &snapshot).is_none());
        assert!(home_terminal_host_intent_for_action("shell-switch:browser", &snapshot).is_none());

        let mut browser_snapshot = snapshot.clone();
        browser_snapshot.session.mode = "browser_pty".to_string();
        let sign_out_intent =
            home_terminal_host_intent_for_action("auth-sign-out", &browser_snapshot).unwrap();
        assert_eq!(
            sign_out_intent,
            serde_json::json!({
                "schema": "elastos.home.terminal-host-intent/v1",
                "action": "sign-out",
                "action_id": "auth-sign-out",
                "target": "home",
            })
        );
        let mut native_snapshot = browser_snapshot;
        native_snapshot.session.mode = "native_terminal".to_string();
        assert!(home_terminal_host_intent_for_action("auth-sign-out", &native_snapshot).is_none());
    }

    #[test]
    fn terminal_switch_leads_to_the_one_desktop_by_either_name() {
        let mut snapshot = sample_snapshot_with_components(&[]);
        snapshot.session.mode = "browser_pty".to_string();
        for (desk_launchable, target) in [(true, "home-desk"), (false, "home-gui")] {
            snapshot.active_shell["candidates"] = serde_json::json!([
                {"name": "home-gui", "launchable": true},
                {"name": "home-desk", "launchable": desk_launchable}
            ]);
            for action in ["shell-switch:home-desk", "shell-switch:home-gui"] {
                let intent = home_terminal_host_intent_for_action(action, &snapshot).unwrap();
                assert_eq!(intent["target"], target);
                assert_eq!(intent["action_id"], action);
            }
        }
    }

    #[test]
    fn unresolved_inbox_review_requests_become_desktop_inbox_handoffs() {
        let mut snapshot = sample_snapshot_with_components(&[]);
        snapshot.session.mode = "browser_pty".to_string();
        snapshot.targets.push(HomeTargetStatus {
            target: "inbox".to_string(),
            title: "Inbox".to_string(),
            description: "Review pending requests.".to_string(),
            role: "app".to_string(),
            target_kind: "app".to_string(),
            ..HomeTargetStatus::default()
        });

        let action = "inbox-review-notification:wallet-approval-request:wallet-approval:test";
        for desktop in ["home-desk", "home-gui"] {
            snapshot.active_shell["candidates"] = serde_json::json!([
                {"name": desktop, "launchable": true}
            ]);
            assert_eq!(
                home_terminal_host_intent_for_action(action, &snapshot).unwrap(),
                serde_json::json!({
                    "schema": "elastos.home.terminal-host-intent/v1",
                    "action": "switch-shell-open-target",
                    "action_id": action,
                    "target": "inbox",
                })
            );
            snapshot.active_shell["candidates"][0]["launchable"] = serde_json::json!(false);
            assert!(home_terminal_host_intent_for_action(action, &snapshot).is_none());
        }
    }

    #[test]
    fn dynamic_capsule_actions_use_only_canonical_cli_projection() {
        let catalog = serde_json::json!({
            "capsules": [
                {
                    "name": "chat",
                    "title": "Chat",
                    "description": "Chat from Home CLI.",
                    "role": "app",
                    "projection": { "cli": { "state": "available" } }
                },
                {
                    "name": "browser",
                    "title": "Browser",
                    "description": "Graphical browser.",
                    "role": "app",
                    "projection": { "cli": { "state": "facts-only" } }
                },
                {
                    "name": "calendar-provider",
                    "title": "Calendar",
                    "description": "Calendar service.",
                    "role": "provider",
                    "projection": { "cli": { "state": "available" } }
                },
                {
                    "name": "home-cli",
                    "title": "Home CLI",
                    "description": "Command shell.",
                    "role": "shell",
                    "projection": { "cli": { "state": "available" } }
                }
            ]
        });

        let actions = gather_capsule_actions(&catalog);
        assert_eq!(actions.len(), 1);
        assert_eq!(actions[0].id, "capsule-chat");
        assert_eq!(actions[0].label, "Chat");
    }

    #[cfg(unix)]
    #[test]
    fn gateway_terminal_parent_watchdog_detects_reparenting() {
        assert!(!gateway_terminal_parent_lost(42, 42));
        assert!(gateway_terminal_parent_lost(42, 1));
        assert!(gateway_terminal_parent_lost(42, 99));
        assert!(gateway_terminal_parent_lost(1, 1));
    }

    #[test]
    fn core_actions_are_always_visible() {
        let core_ids: Vec<&str> = CORE_ACTIONS
            .iter()
            .filter(|a| a.core)
            .map(|a| a.id)
            .collect();
        assert!(core_ids.contains(&"identity-nickname-set"));
        assert!(!core_ids.contains(&"chat"));
        assert!(!core_ids.contains(&"update-check"));
    }

    #[test]
    fn conditional_actions_stay_hidden_when_blocked() {
        let non_core: Vec<&str> = CORE_ACTIONS
            .iter()
            .filter(|a| !a.core)
            .map(|a| a.id)
            .collect();
        assert!(non_core.contains(&"room-approve"));
        assert!(non_core.contains(&"room-deny"));
        assert!(non_core.contains(&"room-revoke-all"));
    }

    #[test]
    fn room_actions_require_pending_browser_access_request() {
        let mut snapshot = sample_snapshot_with_components(&[]);
        assert!(matches!(
            action_readiness("room-approve", &snapshot),
            ActionReadiness::Blocked(_)
        ));

        snapshot.room.pending_count = 1;
        assert!(matches!(
            action_readiness("room-approve", &snapshot),
            ActionReadiness::Ready
        ));
    }

    #[test]
    fn room_revoke_requires_active_sessions() {
        let mut snapshot = sample_snapshot_with_components(&[]);
        assert!(matches!(
            action_readiness("room-revoke-all", &snapshot),
            ActionReadiness::Blocked(_)
        ));

        snapshot.room.active_session_count = 1;
        assert!(matches!(
            action_readiness("room-revoke-all", &snapshot),
            ActionReadiness::Ready
        ));
    }

    #[test]
    fn home_room_snapshot_revokes_by_session_id_and_omits_bearer_token() {
        let mut snapshot = sample_snapshot_with_components(&[]);
        snapshot.room.active_sessions = vec![RoomSessionStatus {
            session_id: "guest-session-id".to_string(),
            display_name: "Guest".to_string(),
            device_label: "phone".to_string(),
        }];
        snapshot.room.active_session_count = 1;

        let encoded = serde_json::to_value(&snapshot.room.active_sessions).unwrap();
        assert!(encoded[0].get("token").is_none());
        assert_eq!(encoded[0]["session_id"], "guest-session-id");

        let revoke_ids: Vec<String> = gather_room_actions(&snapshot)
            .into_iter()
            .map(|action| action.id)
            .filter(|id| id.starts_with("room-revoke-session:"))
            .collect();
        assert_eq!(
            revoke_ids,
            vec!["room-revoke-session:guest-session-id".to_string()]
        );
        assert!(matches!(
            action_readiness("room-revoke-session:guest-session-id", &snapshot),
            ActionReadiness::Ready
        ));
    }

    #[test]
    fn room_policy_actions_require_admin_role() {
        let mut snapshot = sample_snapshot_with_components(&[]);
        snapshot.room.local_runtime_role = Some("member".to_string());
        assert!(matches!(
            action_readiness("room-policy-toggle-guests", &snapshot),
            ActionReadiness::Blocked(_)
        ));

        snapshot.room.local_runtime_role = Some("owner".to_string());
        assert!(matches!(
            action_readiness("room-policy-toggle-guests", &snapshot),
            ActionReadiness::Ready
        ));
    }

    #[test]
    fn room_policy_actions_surface_for_room_admins() {
        let mut snapshot = sample_snapshot_with_components(&[]);
        snapshot.room.local_runtime_role = Some("owner".to_string());
        snapshot.room.allow_guest_invites = true;
        snapshot.room.allow_member_invites = false;
        snapshot.room.allow_members_to_host_guests = true;

        let labels: Vec<String> = gather_room_actions(&snapshot)
            .into_iter()
            .map(|action| action.label)
            .collect();
        assert!(labels.contains(&"Close public join requests".to_string()));
        assert!(labels.contains(&"Open ElastOS user invites".to_string()));
        assert!(labels.contains(&"Restrict web guest approvals".to_string()));
    }

    #[test]
    fn room_actions_do_not_expose_unauthenticated_membership_commands() {
        let mut snapshot = sample_snapshot_with_components(&[]);
        snapshot.room.local_runtime_role = Some("owner".to_string());
        snapshot.room.members = vec![
            RoomMemberStatus {
                member_did: "did:key:z6owner".to_string(),
                role: "owner".to_string(),
            },
            RoomMemberStatus {
                member_did: "did:key:z6member".to_string(),
                role: "member".to_string(),
            },
        ];
        snapshot.room.pending_invites = vec![RoomInviteStatus {
            invite_id: "invite-1".to_string(),
            invited_did: "did:key:z6pending".to_string(),
            role: "member".to_string(),
        }];
        snapshot.room.pending_invite_count = snapshot.room.pending_invites.len();

        let action_ids: Vec<String> = gather_room_actions(&snapshot)
            .into_iter()
            .map(|action| action.id)
            .collect();
        assert!(!action_ids
            .iter()
            .any(|action_id| action_id.starts_with("room-accept-invite:")));
        assert!(!action_ids
            .iter()
            .any(|action_id| action_id.starts_with("room-revoke-invite:")));
        assert!(!action_ids
            .iter()
            .any(|action_id| action_id.starts_with("room-remove-member:")));

        for action_id in [
            "room-accept-invite:invite-1",
            "room-revoke-invite:invite-1",
            "room-remove-member:did:key:z6member",
        ] {
            assert!(matches!(
                action_readiness(action_id, &snapshot),
                ActionReadiness::Blocked(reason) if reason == "unknown action"
            ));
        }
    }

    #[tokio::test]
    async fn run_managed_dashboard_without_shell_attaches_only_the_host_session() {
        let home = tempfile::tempdir().unwrap();
        let coords = serde_json::from_value(serde_json::json!({
            "api_url": "http://127.0.0.1:8765", "pid": std::process::id(),
            "attach_secret": "fixture", "runtime_kind": "managed-home"
        }))
        .unwrap();
        let mut session_path = None;
        run_managed_dashboard(
            home.path().to_owned(),
            coords,
            async |request| {
                let request = request.build()?;
                assert_eq!(request.method(), reqwest::Method::POST);
                assert_eq!(
                    request.url().as_str(),
                    "http://127.0.0.1:8765/api/auth/attach"
                );
                let body: serde_json::Value =
                    serde_json::from_slice(request.body().unwrap().as_bytes().unwrap()).unwrap();
                assert_eq!(
                    body,
                    serde_json::json!({"scope":"shell","secret":"fixture"})
                );
                Ok(axum::http::Response::new(r#"{"token":"host"}"#).into())
            },
            async |dir, coords, access, session| {
                assert_eq!(dir, home.path());
                assert!(!dir.join("bin/shell").exists());
                assert_eq!(access.api_url, coords.api_url);
                assert_eq!(access.client_token, "host");
                assert!(session.path.is_dir());
                session_path = Some(session.path);
                Ok(())
            },
        )
        .await
        .unwrap();
        assert!(!session_path.unwrap().exists());
    }

    #[cfg(unix)]
    const PROGRAM: &str = "ELASTOS_TERMINAL_HOME_TEST_PROGRAM";

    /// The program that a terminal Home starts, as far as others can see it: it
    /// leads its own group, holds the Home and ends in order when asked to. It
    /// also ends with the test that started it.
    #[cfg(unix)]
    async fn be_the_program(data: PathBuf) {
        std::thread::spawn(|| {
            let _ = std::io::copy(&mut std::io::stdin(), &mut std::io::sink());
            std::process::exit(1);
        });
        let mut stop = elastos_server::stop_request::StopSignals::listen().unwrap();
        let host = elastos_server::host_lock::acquire_host_process_lock;
        let _host = host(&data, "serve", "127.0.0.1:1").unwrap();
        runtime_control::write_runtime_coords(
            &runtime_control::home_runtime_coord_path(&data),
            &program_coords(std::process::id()),
        )
        .unwrap();
        println!("holds this Home");
        stop.recv().await;
    }

    #[cfg(unix)]
    fn program_coords(pid: u32) -> runtime_control::RuntimeCoords {
        serde_json::from_value(serde_json::json!({
            "api_url": "http://127.0.0.1:1", "attach_secret": "fixture", "pid": pid,
            "runtime_kind": runtime_control::RUNTIME_KIND_MANAGED_HOME,
        }))
        .unwrap()
    }

    /// Starts it as `ensure_runtime_for_home` does, which keeps no handle on it.
    #[cfg(unix)]
    async fn start_program(data: &Path) -> anyhow::Result<runtime_control::RuntimeCoords> {
        use std::io::{BufRead, BufReader};
        use std::os::unix::process::CommandExt;
        let name = "home_cmd::tests::a_terminal_home_that_is_left_ends_the_program_it_started";
        let mut child = Command::new(std::env::current_exe()?)
            .args(["--exact", name, "--nocapture"])
            .env(PROGRAM, data)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .process_group(0)
            .spawn()?;
        // Closes when this test process ends, however it ends.
        std::mem::forget(child.stdin.take());
        let said = BufReader::new(child.stdout.take().unwrap()).lines();
        let ready = said.map_while(Result::ok);
        anyhow::ensure!(
            ready
                .into_iter()
                .any(|line| line.contains("holds this Home")),
            "the program did not start"
        );
        Ok(program_coords(child.id()))
    }

    #[cfg(unix)]
    fn holder(data: &Path) -> Option<u32> {
        let holder = elastos_server::host_lock::active_host_process(data).unwrap();
        holder.map(|holder| holder.pid)
    }

    /// `q`, a page that fails and a closed window all leave the terminal Home,
    /// and Home can then be opened in the browser.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_terminal_home_that_is_left_ends_the_program_it_started() {
        use elastos_server::update_controller::refuse_browser_home_port_in_use;
        if let Some(data) = std::env::var_os(PROGRAM) {
            return be_the_program(data.into()).await;
        }
        for (how, open) in [
            ("q", Some(true)),
            ("failed", None),
            ("window closed", Some(false)),
        ] {
            let home = tempfile::tempdir().unwrap();
            let data = home.path();
            let window_closed = tokio::sync::Notify::new();
            let stay = async |coords: runtime_control::RuntimeCoords| {
                assert_eq!(holder(data), Some(coords.pid));
                match how {
                    "q" => Ok(()),
                    "failed" => anyhow::bail!("the page failed"),
                    _ => {
                        window_closed.notify_one();
                        std::future::pending().await
                    }
                }
            };
            let start = start_program(data);
            let left = terminal_home(data, start, stay, window_closed.notified()).await;
            assert_eq!(left.ok(), open, "{how}");
            assert_eq!(holder(data), None, "{how}");
            refuse_browser_home_port_in_use(data, 0).unwrap();
        }
    }

    /// What a terminal Home only joined goes on, and so does the program that it
    /// started while another terminal uses it. A browser Home then says who is in
    /// its way, and what helps.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_terminal_home_that_is_left_ends_no_home_that_goes_on() {
        use elastos_server::update_controller::refuse_browser_home_port_in_use;
        let stay = async |_: runtime_control::RuntimeCoords| Ok(());
        let home = tempfile::tempdir().unwrap();
        let data = home.path();
        let host = elastos_server::host_lock::acquire_host_process_lock;
        let running = host(data, "serve", "127.0.0.1:1").unwrap();
        let joined = async { Ok(program_coords(std::process::id())) };
        let left = terminal_home(data, joined, stay, std::future::pending()).await;
        assert!(left.unwrap());
        assert_eq!(holder(data), Some(std::process::id()));
        // Not started for a terminal: the host lock names it, as before.
        refuse_browser_home_port_in_use(data, 0).unwrap();
        drop(running);

        let other = runtime_control::TerminalUse::begin(data).unwrap();
        let pid = std::cell::Cell::new(0);
        let start = async {
            let coords = start_program(data).await?;
            pid.set(coords.pid);
            Ok(coords)
        };
        let left = terminal_home(data, start, stay, std::future::pending()).await;
        assert!(left.unwrap());
        assert_eq!(holder(data), Some(pid.get()));
        let said = refuse_browser_home_port_in_use(data, 0).unwrap_err();
        let said = said.to_string();
        assert!(said.starts_with("Home still runs for a terminal"), "{said}");
        assert!(
            said.contains(&format!("run `kill {}`", pid.get())),
            "{said}"
        );

        drop(other);
        let coords = async { Ok(program_coords(pid.get())) };
        let left = terminal_home(data, coords, stay, std::future::pending()).await;
        assert!(left.unwrap());
        assert_eq!(holder(data), None);
    }

    /// The renderer reads snapshots and writes intents. Consuming an
    /// intent must never need delete (it used to quit Home with 403 Forbidden
    /// after the first action).
    #[tokio::test]
    async fn home_session_consumes_two_consecutive_intents_without_delete_authority() {
        use axum::extract::{Path as AxumPath, State};
        use axum::http::StatusCode;
        use std::collections::HashMap;
        use std::sync::Arc;
        use tokio::sync::Mutex;
        use tower::ServiceExt;

        type Files = Arc<Mutex<HashMap<String, Vec<u8>>>>;
        async fn localhost(
            State(files): State<Files>,
            AxumPath(op): AxumPath<String>,
            headers: axum::http::HeaderMap,
            axum::Json(body): axum::Json<serde_json::Value>,
        ) -> (StatusCode, axum::Json<serde_json::Value>) {
            assert_eq!(headers["authorization"], "Bearer host");
            assert!(!headers.contains_key("X-Capability-Token"));
            let path = body["path"].as_str().unwrap_or_default().to_string();
            let mut files = files.lock().await;
            match op.as_str() {
                "exists" => (
                    StatusCode::OK,
                    axum::Json(serde_json::json!({"data": {"exists": files.contains_key(&path)}})),
                ),
                "read" => (
                    StatusCode::OK,
                    axum::Json(serde_json::json!({"data": {"content": files.get(&path).cloned()}})),
                ),
                "write" => {
                    let bytes = body["content"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|byte| byte.as_u64().unwrap() as u8)
                        .collect();
                    files.insert(path, bytes);
                    (
                        StatusCode::OK,
                        axum::Json(serde_json::json!({"status": "ok"})),
                    )
                }
                _ => (StatusCode::FORBIDDEN, axum::Json(serde_json::json!({}))),
            }
        }

        let files: Files = Arc::default();
        let app = axum::Router::new()
            .route(
                "/api/provider/localhost/:op",
                axum::routing::post(localhost),
            )
            .with_state(files.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await });

        let temp = tempfile::tempdir().unwrap();
        let session = HomeSession {
            uri_root: "localhost://Local/Shared/Home/sessions/test".to_string(),
            path: temp.path().to_path_buf(),
        };
        assert!(!temp.path().join("bin/shell").exists());
        let access =
            create_session_access(&reqwest::Client::new(), &format!("http://{addr}"), "host");
        let intent_path = format!("{}/intent.json", session.uri_root);

        clear_intent(&access, &session).await.unwrap();
        for action in ["refresh", "open-settings"] {
            let router = renderer_router(access.clone(), session.uri_root.clone(), "renderer");
            let content = serde_json::to_vec(&serde_json::json!({"action":action})).unwrap();
            let body = serde_json::json!({"path":intent_path,"content":content});
            let request = axum::http::Request::post("/api/provider/localhost/write")
                .header("authorization", "Bearer renderer")
                .header("content-type", "application/json")
                .body(axum::body::Body::from(body.to_string()))
                .unwrap();
            let reply = router.oneshot(request).await.unwrap();
            assert_eq!(reply.status(), StatusCode::OK);
            let intent = read_intent(&access, &session).await.unwrap().unwrap();
            assert_eq!(intent.action, action);
            clear_intent(&access, &session).await.unwrap();
            assert!(read_intent(&access, &session).await.unwrap().is_none());
        }
        server.abort();
    }

    /// An installed Home with all apps of a release wrote 2.2 megabytes here, and
    /// the terminal ended with an error before it had begun.
    #[tokio::test]
    async fn the_terminal_starts_in_a_home_with_many_apps() {
        use std::sync::{Arc, Mutex};
        type Kept = Arc<Mutex<Vec<u8>>>;
        async fn keep(
            axum::extract::State(kept): axum::extract::State<Kept>,
            axum::Json(body): axum::Json<serde_json::Value>,
        ) -> axum::Json<serde_json::Value> {
            *kept.lock().unwrap() = serde_json::from_value(body["content"].clone()).unwrap();
            axum::Json(serde_json::json!({"status": "ok"}))
        }

        let kept = Kept::default();
        // With no word about a limit, as Runtime has this route.
        let app = axum::Router::new()
            .route("/api/provider/localhost/write", axum::routing::post(keep))
            .with_state(kept.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await });
        let access =
            create_session_access(&reqwest::Client::new(), &format!("http://{addr}"), "host");
        let session = HomeSession {
            uri_root: "localhost://Local/Shared/Home/sessions/test".to_string(),
            path: PathBuf::new(),
        };
        let app = serde_json::json!({"name": "app", "facts": vec!["a fact"; 100]});
        for (apps, details, kept_apps, kept_details) in [
            (200_000, 200_000, true, true),
            (400_000, 400_000, true, false),
            (4_000_000, 400_000, false, false),
        ] {
            let many = |bytes: usize| vec![app.clone(); bytes / app.to_string().len()];
            let mut snapshot = sample_snapshot_with_components(&["home", "library"]);
            let policy = serde_json::json!({"left_out": ["people"]});
            snapshot.capsule_catalog =
                Some(serde_json::json!({"policy": policy, "capsules": many(apps)}));
            snapshot.capsule_interfaces = Some(serde_json::json!({"interfaces": many(details)}));
            write_snapshot(&access, &session, &snapshot).await.unwrap();
            let read: HomeSnapshot = serde_json::from_slice(&kept.lock().unwrap()).unwrap();
            assert_eq!(read.components.len(), 2, "{apps}");
            let catalog = read.capsule_catalog.unwrap();
            assert_eq!(catalog["policy"], policy, "{apps}");
            assert_eq!(catalog.get("capsules").is_some(), kept_apps, "{apps}");
            assert_eq!(read.capsule_interfaces.is_some(), kept_details, "{apps}");
        }
        server.abort();
    }

    fn renderer_post(
        uri: &str,
        bearer: Option<&str>,
        body: serde_json::Value,
    ) -> axum::http::Request<axum::body::Body> {
        let mut builder = axum::http::Request::builder()
            .method("POST")
            .uri(uri)
            .header("content-type", "application/json");
        if let Some(bearer) = bearer {
            builder = builder.header("authorization", bearer);
        }
        builder
            .body(axum::body::Body::from(body.to_string()))
            .unwrap()
    }

    /// Home CLI's first call is a read. The body that reaches localhost-provider
    /// must deserialize as that provider's Read, which rejects write fields.
    #[tokio::test]
    async fn renderer_router_read_and_write_match_localhost_provider_request() {
        use axum::extract::Path as AxumPath;
        use axum::http::{HeaderMap, StatusCode};
        use axum::Json;
        use serde::Deserialize;
        use tower::ServiceExt;

        // Same fields and deny_unknown_fields as localhost-provider ProviderRequest.
        // The runtime mirror in bridge_protocol omits encoding and requires token.
        #[derive(Debug, Deserialize)]
        #[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
        enum LocalhostProviderRequest {
            Read {
                path: String,
                #[serde(default)]
                token: Option<String>,
                #[serde(default)]
                encoding: Option<String>,
                offset: Option<u64>,
                length: Option<u64>,
                #[serde(default)]
                check_revision: bool,
                #[serde(default)]
                ranged: bool,
                #[serde(default)]
                if_revision: Option<String>,
            },
            Write {
                path: String,
                #[serde(default)]
                token: Option<String>,
                content: Vec<u8>,
                append: bool,
            },
        }

        async fn localhost(
            AxumPath(op): AxumPath<String>,
            headers: HeaderMap,
            Json(mut body): Json<serde_json::Value>,
        ) -> (StatusCode, Json<serde_json::Value>) {
            if headers
                .get("authorization")
                .and_then(|value| value.to_str().ok())
                != Some("Bearer host")
                || headers.contains_key("x-capability-token")
            {
                return (StatusCode::OK, Json(serde_json::json!({"parsed": "auth"})));
            }
            body["op"] = serde_json::Value::String(op);
            let parsed = match serde_json::from_value::<LocalhostProviderRequest>(body) {
                Ok(LocalhostProviderRequest::Read {
                    path,
                    token,
                    encoding,
                    offset,
                    length,
                    check_revision,
                    ranged,
                    if_revision,
                }) => serde_json::json!({
                    "parsed": "read",
                    "path": path,
                    "token": token,
                    "encoding": encoding,
                    "offset": offset,
                    "length": length,
                    "check_revision": check_revision,
                    "ranged": ranged,
                    "if_revision": if_revision,
                }),
                Ok(LocalhostProviderRequest::Write {
                    path,
                    token,
                    content,
                    append,
                }) => serde_json::json!({
                    "parsed": "write",
                    "path": path,
                    "token": token,
                    "bytes": content.len(),
                    "append": append,
                }),
                Err(err) => serde_json::json!({
                    "parsed": "error",
                    "message": err.to_string(),
                }),
            };
            (StatusCode::OK, Json(parsed))
        }

        let app = axum::Router::new().route(
            "/api/provider/localhost/:op",
            axum::routing::post(localhost),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await });
        let root = "localhost://Local/Shared/Home/sessions/renderer".to_string();
        let snapshot = format!("{root}/snapshot.json");
        let intent = format!("{root}/intent.json");
        let access =
            create_session_access(&reqwest::Client::new(), &format!("http://{addr}"), "host");
        let router = renderer_router(access, root, "renderer");

        let read = router
            .clone()
            .oneshot(renderer_post(
                "/api/provider/localhost/read",
                Some("Bearer renderer"),
                serde_json::json!({"path": snapshot, "encoding": "utf8"}),
            ))
            .await
            .unwrap();
        assert_eq!(read.status(), StatusCode::OK);
        let read_body: serde_json::Value = serde_json::from_slice(
            &axum::body::to_bytes(read.into_body(), 64 * 1024)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(read_body["parsed"], "read", "{read_body}");
        assert_eq!(read_body["path"], snapshot, "{read_body}");
        assert_eq!(read_body["encoding"], "utf8", "{read_body}");

        let write = router
            .oneshot(renderer_post(
                "/api/provider/localhost/write",
                Some("Bearer renderer"),
                serde_json::json!({
                    "path": intent,
                    "content": [9, 8, 7],
                    "append": true,
                }),
            ))
            .await
            .unwrap();
        assert_eq!(write.status(), StatusCode::OK);
        let write_body: serde_json::Value = serde_json::from_slice(
            &axum::body::to_bytes(write.into_body(), 64 * 1024)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(write_body["parsed"], "write", "{write_body}");
        assert_eq!(write_body["path"], intent, "{write_body}");
        assert_eq!(write_body["bytes"], 3, "{write_body}");
        assert_eq!(write_body["append"], false, "{write_body}");
        server.abort();
    }

    #[tokio::test]
    async fn renderer_router_refuses_bad_bearer_op_path_and_other_provider() {
        use axum::http::StatusCode;
        use tower::ServiceExt;

        let root = "localhost://Local/Shared/Home/sessions/renderer".to_string();
        let snapshot = format!("{root}/snapshot.json");
        let intent = format!("{root}/intent.json");
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(2))
            .build()
            .unwrap();
        let access = create_session_access(&client, "http://127.0.0.1:9", "host");
        let router = renderer_router(access, root, "renderer");
        let cases = [
            (
                "/api/provider/localhost/read",
                None,
                serde_json::json!({"path": snapshot}),
                StatusCode::UNAUTHORIZED,
            ),
            (
                "/api/provider/localhost/read",
                Some("Bearer other"),
                serde_json::json!({"path": snapshot, "encoding": "utf8"}),
                StatusCode::UNAUTHORIZED,
            ),
            (
                "/api/provider/localhost/delete",
                Some("Bearer renderer"),
                serde_json::json!({"path": snapshot}),
                StatusCode::FORBIDDEN,
            ),
            (
                "/api/provider/localhost/read",
                Some("Bearer renderer"),
                serde_json::json!({"path": intent, "encoding": "utf8"}),
                StatusCode::FORBIDDEN,
            ),
            (
                "/api/provider/localhost/write",
                Some("Bearer renderer"),
                serde_json::json!({"path": snapshot, "content": [1], "append": false}),
                StatusCode::FORBIDDEN,
            ),
            (
                "/api/provider/localhost/read",
                Some("Bearer renderer"),
                serde_json::json!({"path": "localhost://other/snapshot.json", "encoding": "utf8"}),
                StatusCode::FORBIDDEN,
            ),
            (
                "/api/provider/did/read",
                Some("Bearer renderer"),
                serde_json::json!({"path": snapshot, "encoding": "utf8"}),
                StatusCode::NOT_FOUND,
            ),
        ];
        for (uri, bearer, body, expected) in cases {
            let response = router
                .clone()
                .oneshot(renderer_post(uri, bearer, body))
                .await
                .unwrap();
            assert_eq!(response.status(), expected, "{uri}");
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn runtime_status_reports_a_serving_browser_home() {
        use std::os::unix::fs::PermissionsExt;

        let _guard = HOME_CMD_ENV_LOCK.lock().await;
        let temp = tempfile::tempdir().unwrap();
        let _coords = ScopedEnvVar::set(
            "ELASTOS_RUNTIME_COORDS_FILE",
            temp.path().join("missing-runtime-coords.json"),
        );
        let app = axum::Router::new()
            .route(
                "/api/health",
                axum::routing::get(|| async {
                    axum::Json(serde_json::json!({"status": "ok", "version": "2.0.1-test"}))
                }),
            )
            .route(
                "/api/auth/attach",
                axum::routing::post(|| async { axum::Json(serde_json::json!({"token": "t"})) }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await });
        let coords = |kind: &str| {
            serde_json::to_vec(&serde_json::json!({
                "api_url": format!("http://{addr}"), "attach_secret": "secret",
                "pid": std::process::id(), "runtime_kind": kind,
                "home_url": "http://localhost:8090/home/"
            }))
            .unwrap()
        };

        let stopped = gather_runtime_status(temp.path()).await;
        assert!(!stopped.running);
        assert_eq!(
            stopped.note.as_deref(),
            Some("No active local ElastOS service")
        );

        // Browser Home publishes only its gateway coordinates until its runtime starts.
        let gateway = temp.path().join("gateway-runtime-coords.json");
        std::fs::write(&gateway, coords("gateway")).unwrap();
        std::fs::set_permissions(&gateway, std::fs::Permissions::from_mode(0o600)).unwrap();
        let serving = gather_runtime_status(temp.path()).await;
        assert!(serving.running);
        assert_eq!(serving.kind.as_deref(), Some("gateway"));
        assert_eq!(serving.version.as_deref(), Some("2.0.1-test"));
        assert_eq!(
            serving.note.as_deref(),
            Some("Home runs at http://localhost:8090/home/")
        );

        // Its managed runtime, which runs the capsules, is reported once it is live.
        std::fs::write(
            temp.path().join("home-runtime-coords.json"),
            coords("managed-home"),
        )
        .unwrap();
        let managed = gather_runtime_status(temp.path()).await;
        assert!(managed.running);
        assert_eq!(managed.kind.as_deref(), Some("managed-home"));
        server.abort();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn gather_runtime_status_shows_carrier_ready_without_fetching_a_ticket() {
        use std::os::unix::fs::PermissionsExt;
        use std::sync::Mutex;

        let _guard = HOME_CMD_ENV_LOCK.lock().await;
        let temp = tempfile::tempdir().unwrap();
        let _coords = ScopedEnvVar::set(
            "ELASTOS_RUNTIME_COORDS_FILE",
            temp.path().join("missing-runtime-coords.json"),
        );
        let seen = std::sync::Arc::new(Mutex::new(Vec::<String>::new()));
        let record = seen.clone();
        let app = axum::Router::new()
            .route(
                "/api/health",
                axum::routing::get(|| async {
                    axum::Json(serde_json::json!({"status": "ok", "version": "2.0.1-test"}))
                }),
            )
            .route(
                "/api/auth/attach",
                axum::routing::post(|| async {
                    axum::Json(serde_json::json!({"token": "client"}))
                }),
            )
            .route(
                "/api/capsules",
                axum::routing::get(|| async { axum::Json(serde_json::json!({"capsules": []})) }),
            )
            .route(
                "/api/provider/:scheme/:op",
                axum::routing::post(
                    move |axum::extract::Path((_, op)): axum::extract::Path<(String, String)>| {
                        let record = record.clone();
                        async move {
                            record.lock().expect("op list").push(op.clone());
                            if op == "get_ticket" {
                                return (
                                    axum::http::StatusCode::BAD_REQUEST,
                                    axum::Json(serde_json::json!({"status": "error"})),
                                );
                            }
                            (
                                axum::http::StatusCode::OK,
                                axum::Json(serde_json::json!({
                                    "status": "ok",
                                    "data": { "peers": [] }
                                })),
                            )
                        }
                    },
                ),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await });
        let path = temp.path().join("home-runtime-coords.json");
        std::fs::write(
            &path,
            serde_json::to_vec(&serde_json::json!({
                "api_url": format!("http://{addr}"),
                "attach_secret": "secret",
                "pid": std::process::id(),
                "runtime_kind": "managed-home",
                "home_url": "http://127.0.0.1:1/home/"
            }))
            .unwrap(),
        )
        .unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();

        assert!(!temp.path().join("bin/shell").exists());
        let status = gather_runtime_status(temp.path()).await;
        server.abort();
        assert_eq!(status.peer_count, Some(0), "{status:?}");
        assert!(status.ticket.is_none(), "{status:?}");
        let ops = seen.lock().expect("op list");
        assert!(
            ops.iter().any(|op| op == "list_peers"),
            "status did not read peers: {ops:?}"
        );
        assert!(
            !ops.iter().any(|op| op == "get_ticket"),
            "status fetched a Carrier ticket: {ops:?}"
        );
        drop(ops);

        let mut snapshot = sample_snapshot_with_components(&[]);
        snapshot.runtime = status;
        let mut out = Vec::new();
        write_home_state_probe(&mut out, &snapshot).unwrap();
        let rendered = String::from_utf8(out).unwrap();
        assert!(rendered.contains("  Connection: Ready\n"), "{rendered}");
        assert!(!rendered.contains("Ticket:"), "{rendered}");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn run_action_refuses_a_changed_runtime_before_exec() {
        let home = crate::own_runtime_fixture::substituted_runtime_home();
        let mut snapshot = sample_snapshot_with_components(&[]);
        snapshot.data_dir = home.data.display().to_string();
        let action = ActionSpec {
            id: "chat",
            label: "Chat",
            description: "Open chat",
            args: &["chat"],
            core: true,
        };
        let error = run_action(action, &snapshot).await.unwrap_err();
        let message = format!("{error:#}");
        assert!(
            message.contains("Installed artifact differs from its signed checksum"),
            "{message}"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn run_capsule_action_reports_the_child_exit_code() {
        let data = tempfile::tempdir().unwrap();
        std::fs::write(data.path().join("config.toml"), "dev_mode = true\n").unwrap();
        let control = Command::new(std::env::current_exe().unwrap())
            .args([
                "capsule",
                "demo",
                "--lifecycle",
                "interactive",
                "--interactive",
            ])
            .env("ELASTOS_PARENT_SURFACE", "home")
            .output()
            .unwrap();
        let code = control.status.code().unwrap();
        assert_ne!(code, 0);
        assert!(String::from_utf8_lossy(&control.stderr).contains("lifecycle"));
        let error = run_capsule_action(data.path(), "demo").await.unwrap_err();
        assert!(
            error
                .to_string()
                .contains(&format!("demo ended with exit {code}")),
            "{error}"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn run_capsule_action_refuses_a_changed_runtime_before_exec() {
        let home = crate::own_runtime_fixture::substituted_runtime_home();
        let error = run_capsule_action(&home.data, "demo").await.unwrap_err();
        let message = format!("{error:#}");
        assert!(
            message.contains("Installed artifact differs from its signed checksum"),
            "{message}"
        );
    }
}
