//! WalletConnect transport consent. Wallet proofs and signing authority stay in wallet-provider.
#[cfg(unix)]
use super::gateway_browser::provider_response_data;
use super::*;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use elastos_runtime::capability::{Action, CapabilityToken, ResourceId, TokenConstraints};
use serde_json::json;
use std::io::Read;
use tokio::sync::{watch, Mutex};
use tokio::time::Instant;

pub(super) const GRANT: &str = "walletconnect.internet.grant";
pub(super) const REVOKE: &str = "walletconnect.internet.revoke";
const CONSENT: &str = say!("server.walletconnect_needs_internet_access_for");
const MAX_BYTES: usize = 1024 * 1024;
const MAX_SOCKETS: usize = 2;
const RESOURCE: &str = "elastos://wallet/walletconnect/internet";
#[path = "gateway_walletconnect_attempts.rs"]
mod attempts;
pub(in crate::api) use attempts::{
    admit_attempt, attempt_config, attempt_headers_present, attempt_route, install_attempt,
    install_confirmation, issue_lock, preflight, retire_attempt, selected, AttemptCapacity,
};
#[path = "gateway_phone_wallet.rs"]
pub(in crate::api::gateway) mod phone;

#[cfg(test)]
pub(super) async fn attempt_deadline_for_test(
    state: &GatewayState,
    id: &str,
) -> anyhow::Result<Instant> {
    attempts::deadline(state, id).await
}

pub(crate) use attempts::retire_inactive_attempts;

pub(crate) async fn cancel_principal_sockets(
    state: &GatewayState,
    principal: &str,
) -> anyhow::Result<()> {
    cancel_sockets(state, principal, None).await
}

pub(crate) async fn cancel_session_sockets(
    state: &GatewayState,
    principal: &str,
    session_id: &str,
) -> anyhow::Result<()> {
    if session_id.is_empty() {
        return Ok(());
    }
    cancel_sockets(state, principal, Some(session_id)).await
}

async fn cancel_sockets(
    state: &GatewayState,
    principal: &str,
    session_id: Option<&str>,
) -> anyhow::Result<()> {
    if principal.is_empty() {
        return Ok(());
    }
    let inner = state.walletconnect.inner.lock().await;
    let mut waiting = Vec::new();
    for socket in inner.sockets.values().filter(|s| {
        s.principal == principal && session_id.is_none_or(|id| s.session_id.as_deref() == Some(id))
    }) {
        socket.cancel.send_replace(true);
        waiting.push(socket.done.clone());
    }
    drop(inner);
    let closed = tokio::time::timeout(Duration::from_secs(3), async {
        for done in &mut waiting {
            let _ = done.wait_for(|done| *done).await;
        }
        if session_id.is_none() {
            state.walletconnect.phones.wipe(Some(principal)).await;
        }
    })
    .await;
    if closed.is_err() {
        tracing::warn!("WalletConnect relay close continues after sign-out");
    }
    Ok(())
}

#[derive(Debug)]
struct AdminConsentRequired;
impl std::fmt::Display for AdminConsentRequired {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(say!("server.ask_an_admin_of_this_home_to_open"))
    }
}
impl std::error::Error for AdminConsentRequired {}

#[derive(Debug)]
pub(super) struct ConsentConflict;
impl std::fmt::Display for ConsentConflict {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(say!("server.refresh_inbox_and_review_the_current_request"))
    }
}
impl std::error::Error for ConsentConflict {}

pub(super) fn consent_conflict_response(error: &anyhow::Error) -> Option<Response> {
    error.downcast_ref::<ConsentConflict>()?;
    Some(
        (
            StatusCode::CONFLICT,
            Json(
                json!({"schema":"elastos.home.wallet-connector.effect.error/v1","code":"conflict"}),
            ),
        )
            .into_response(),
    )
}

pub(crate) struct WalletConnectService {
    issue_lock: Mutex<()>,
    unadmitted_remote: Arc<tokio::sync::Semaphore>,
    unadmitted: Arc<tokio::sync::Semaphore>,
    inner: Mutex<Inner>,
    phones: phone::Phones,
    #[cfg(test)]
    pub(in crate::api::gateway) pongs: std::sync::atomic::AtomicUsize,
    #[cfg(test)]
    pub(in crate::api::gateway) tls: std::sync::Mutex<Option<Arc<rustls::ClientConfig>>>,
}
impl Default for WalletConnectService {
    fn default() -> Self {
        Self {
            unadmitted: Arc::new(tokio::sync::Semaphore::new(16)),
            issue_lock: Mutex::new(()),
            unadmitted_remote: Arc::new(tokio::sync::Semaphore::new(15)),
            inner: Mutex::default(),
            phones: Default::default(),
            #[cfg(test)]
            pongs: std::sync::atomic::AtomicUsize::new(0),
            #[cfg(test)]
            tls: std::sync::Mutex::new(None),
        }
    }
}
#[derive(Default)]
struct Inner {
    attempts: BTreeMap<String, attempts::AttemptTransport>,
    confirmation_issues: BTreeMap<String, std::collections::VecDeque<Instant>>,
    address_issues: BTreeMap<std::net::IpAddr, std::collections::VecDeque<Instant>>,
    attempt_issues: [std::collections::VecDeque<Instant>; 2],
    sockets: BTreeMap<String, SocketOwner>,
    admissions: BTreeMap<String, (Instant, HeaderMap, String)>,
}
struct SocketOwner {
    principal: String,
    session_id: Option<String>,
    cancel: watch::Sender<bool>,
    done: watch::Receiver<bool>,
}
#[cfg(test)]
pub(in crate::api) async fn watch_attempt_socket_for_test(
    state: &GatewayState,
    id: &str,
) -> watch::Receiver<bool> {
    let (cancel, receiver) = watch::channel(false);
    let (_done, done) = watch::channel(true);
    state.walletconnect.inner.lock().await.sockets.insert(
        format!("test:{id}"),
        SocketOwner {
            principal: attempts::actor(id),
            session_id: None,
            cancel,
            done,
        },
    );
    receiver
}

/// A place among the lines of this person, for as long as the completion lives.
/// Turn Off, sign-out and the removal of a person end it through the receiver.
fn take_socket_place(
    inner: &mut Inner,
    id: &str,
    principal: String,
    session_id: Option<String>,
) -> anyhow::Result<(watch::Receiver<bool>, SocketCompletion)> {
    inner.sockets.retain(|_, s| !*s.done.borrow());
    anyhow::ensure!(
        inner
            .sockets
            .values()
            .filter(|s| s.principal == principal)
            .count()
            < MAX_SOCKETS,
        "WalletConnect connection quota exceeded"
    );
    let (cancel, cancelled) = watch::channel(false);
    let (done, finished) = watch::channel(false);
    inner.sockets.insert(
        id.to_owned(),
        SocketOwner {
            principal,
            session_id,
            cancel,
            done: finished,
        },
    );
    Ok((cancelled, SocketCompletion(done)))
}

struct SocketCompletion(watch::Sender<bool>);
impl Drop for SocketCompletion {
    fn drop(&mut self) {
        self.0.send_replace(true);
    }
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Consent {
    status: String,
    id: String,
    at: u64,
    principal: Option<String>,
    proof: Option<String>,
    capability: Option<String>,
    #[serde(default)]
    cleanup_pending: bool,
}

fn root(data: &FsPath) -> PathBuf {
    data.join("ElastOS/SystemServices/WalletConnect")
}
pub(super) fn read_bytes(path: &FsPath, limit: usize) -> anyhow::Result<Option<Vec<u8>>> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = match options.open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    anyhow::ensure!(
        file.metadata()?.is_file(),
        "WalletConnect state requires a regular file"
    );
    let mut bytes = Vec::new();
    file.take(limit as u64 + 1).read_to_end(&mut bytes)?;
    anyhow::ensure!(
        bytes.len() <= limit,
        "WalletConnect state exceeds its limit"
    );
    Ok(Some(bytes))
}
fn read<T: serde::de::DeserializeOwned>(path: &FsPath, limit: usize) -> anyhow::Result<Option<T>> {
    read_bytes(path, limit)?
        .map(|bytes| serde_json::from_slice(&bytes).map_err(Into::into))
        .transpose()
}
fn load(data: &FsPath) -> anyhow::Result<Option<Consent>> {
    read(&root(data).join("internet.json"), 8192)
}
fn save(data: &FsPath, value: &Consent) -> anyhow::Result<()> {
    crate::auth::atomic_write(
        &root(data).join("internet.json"),
        &serde_json::to_vec(value)?,
    )
}
fn request(c: &Consent) -> anyhow::Result<serde_json::Value> {
    if !(c.status == "granted" || (c.status == "requested" && c.at + 1800 > now_ts())) {
        return Err(ConsentConflict.into());
    }
    Ok(
        json!({"resource":"elastos://wallet/walletconnect/internet", "id":c.id, "issued_at":c.at,
        "text":if c.status == "granted" { say!("server.stop_all_walletconnect_connections_including") } else { CONSENT }}),
    )
}
/// What the words say about the permission. It makes the checks of `check_owner`, saves nothing
/// and records nothing; `check_owner` decides about access.
async fn check_for_words(state: &GatewayState, c: &Consent) -> anyhow::Result<()> {
    let (token, holder) = granted_token(&state.data_dir, c)?;
    let manager = state.browser_internet.capability_manager()?;
    crate::saved_permission::check_for_words(
        &state.data_dir,
        &manager,
        &token,
        &holder,
        Action::Execute,
        &ResourceId::new(RESOURCE),
    )
    .await
}
fn update_finishing(checked: &anyhow::Result<()>) -> bool {
    matches!(checked, Err(error) if error.is::<crate::saved_permission::UpdateFinishing>())
}
/// A granted permission ends when its check fails for good: the passkey that allowed it was
/// removed, or its person is no longer an admin. WalletConnect is then off, and an admin can
/// allow it again. While an update can still go back, the saved answer stays as it is.
fn has_ended(state: &GatewayState, c: &Consent, checked: &anyhow::Result<()>) -> bool {
    c.status == "granted"
        && checked.is_err()
        && !update_finishing(checked)
        && state.browser_internet.capability_manager().is_ok()
        && !crate::update_controller::update_can_roll_back(&state.data_dir)
}
async fn public(state: &GatewayState, c: Option<&Consent>) -> serde_json::Value {
    match c {
        Some(c) => {
            let checked = check_for_words(state, c).await;
            let status = if has_ended(state, c, &checked) {
                "off"
            } else {
                &c.status
            };
            json!({"status":status, "request":request(c).ok(), "cleanup_pending":c.cleanup_pending,
                "update_finishing":update_finishing(&checked)})
        }
        None => json!({"status":"off"}),
    }
}
/// WalletConnect cannot use its permission now. The field is the code that the caller gets.
#[derive(Debug)]
pub(in crate::api) struct InternetOff(&'static str);
impl std::fmt::Display for InternetOff {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}
impl std::error::Error for InternetOff {}

/// `locked` is what the service lock holds. Only a caller that has it renews a saved token,
/// so a renewal never writes over a Turn Off.
async fn check_owner(
    state: &GatewayState,
    locked: Option<&Inner>,
    audit_success: bool,
) -> anyhow::Result<()> {
    check_owner_inner(state, locked.is_some(), audit_success)
        .await
        .map_err(|error| {
            InternetOff(if error.is::<crate::saved_permission::UpdateFinishing>() {
                "walletconnect_update_finishing"
            } else {
                "walletconnect_internet_off"
            })
            .into()
        })
}
/// The token of a granted permission and the person who holds it, while they may still give it.
fn granted_token(data: &FsPath, c: &Consent) -> anyhow::Result<(CapabilityToken, String)> {
    anyhow::ensure!(
        c.status == "granted",
        "Review WalletConnect web access in Inbox"
    );
    let owner = crate::auth::load_principal_for_proof_binding(
        data,
        c.proof.as_deref().unwrap_or_default(),
    )?;
    crate::auth::ensure_proof_binding_not_revoked(&owner)?;
    anyhow::ensure!(
        Some(&owner.principal_id) == c.principal.as_ref() && crate::auth::is_admin(&owner),
        "WalletConnect internet consent needs its active owner"
    );
    let token = CapabilityToken::from_base64(c.capability.as_deref().unwrap_or_default())
        .map_err(anyhow::Error::msg)?;
    Ok((token, owner.principal_id))
}
async fn check_owner_inner(
    state: &GatewayState,
    renew: bool,
    audit_success: bool,
) -> anyhow::Result<()> {
    let data = &state.data_dir;
    let mut c =
        load(data)?.ok_or_else(|| anyhow::anyhow!("Review WalletConnect web access in Inbox"))?;
    let (mut token, holder) = granted_token(data, &c)?;
    let manager = state.browser_internet.capability_manager()?;
    let resource = ResourceId::new(RESOURCE);
    if renew {
        if let Some(renewed) = crate::saved_permission::renew(
            data,
            &manager,
            &token,
            &holder,
            Action::Execute,
            &resource,
        )
        .await?
        {
            c.capability = Some(renewed.to_base64().map_err(anyhow::Error::msg)?);
            save(data, &c)?;
            crate::saved_permission::retire(&manager, &token).await;
            token = renewed;
        }
    }
    manager
        .validate_recurring(
            &token,
            &holder,
            Action::Execute,
            &resource,
            None,
            audit_success,
        )
        .await?;
    Ok(())
}
/// Whether WalletConnect may connect wallets now. Turning that off needs the
/// passkey; finishing a stop that began does not.
pub(super) fn is_allowed(data: &FsPath) -> bool {
    matches!(load(data), Ok(Some(consent)) if consent.status == "granted")
}
/// Leaves one open request in the place of a permission that ended or was
/// refused.
pub(super) async fn ask_again(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
) -> anyhow::Result<()> {
    let inner = state.walletconnect.inner.lock().await;
    ensure_consent_request(state, context, &inner).await
}
/// Begins the action that ends the permission.
pub(super) const TURN_OFF: &str = "walletconnect-internet-turn-off:";

/// A yes is given in Inbox only. System's page "Who may do what" can end it.
fn ensure_may_decide(launch: &RequiredHomeLaunchToken, ends: bool) -> anyhow::Result<()> {
    let actor = launch.launch_context.executable_actor.as_str();
    anyhow::ensure!(
        actor == INBOX_CAPSULE_ID || ends && actor == SYSTEM_CAPSULE_ID,
        say!("server.open_inbox_from_home_then_try_again")
    );
    Ok(())
}

pub(super) async fn step_up_request(
    state: &GatewayState,
    launch: &RequiredHomeLaunchToken,
    op: &str,
) -> anyhow::Result<serde_json::Value> {
    ensure_admin_context(&state.data_dir, &launch.context)?;
    ensure_may_decide(launch, op == REVOKE)?;
    let _guard = state.walletconnect.inner.lock().await;
    let c = load(&state.data_dir)?.ok_or_else(|| {
        anyhow::anyhow!(say!("server.start_a_walletconnect_connection_in_wallet"))
    })?;
    if !((op == GRANT && c.status == "requested") || (op == REVOKE && c.status == "granted")) {
        return Err(ConsentConflict.into());
    }
    request(&c)
}
pub(super) async fn answer(
    state: &GatewayState,
    launch: &RequiredHomeLaunchToken,
    action: &str,
    token: Option<&str>,
) -> anyhow::Result<String> {
    ensure_admin_context(&state.data_dir, &launch.context)?;
    ensure_may_decide(launch, action.starts_with(TURN_OFF))?;
    let mut inner = state.walletconnect.inner.lock().await;
    let mut c = load(&state.data_dir)?.ok_or_else(|| {
        anyhow::anyhow!(say!("server.start_a_walletconnect_connection_in_wallet"))
    })?;
    let (verb, id) = action
        .strip_prefix("walletconnect-internet-")
        .and_then(|v| v.split_once(':'))
        .ok_or_else(|| {
            anyhow::anyhow!(say!("server.home_could_not_complete_this_walletconnect"))
        })?;
    if id != c.id {
        return Err(ConsentConflict.into());
    }
    match verb {
        "deny" => {
            if c.status != "requested" {
                return Err(ConsentConflict.into());
            }
            c.status = "refused".into();
        }
        "allow" | "turn-off" => {
            let stopping = verb == "turn-off";
            if !(stopping && c.status == "revoked") {
                if c.status != if stopping { "granted" } else { "requested" } {
                    return Err(ConsentConflict.into());
                }
                let mut signs = None;
                if !stopping {
                    let manager = state.browser_internet.capability_manager()?;
                    // Nobody can sign it now: the person's yes stays, for the next try.
                    // It is signed before the yes is used up, so that holds at any moment.
                    manager.can_issue()?;
                    signs = Some(manager);
                }
                let mut signed = None;
                let approving_passkey = consume_passkey_step_up_token_after(
                    &state.data_dir,
                    token.unwrap_or_default(),
                    launch,
                    180,
                    if stopping { REVOKE } else { GRANT },
                    &request(&c)?,
                    || {
                        let Some(manager) = signs else {
                            return Ok(());
                        };
                        let capability = manager.issue(
                            launch.context.principal_id(),
                            ResourceId::new(RESOURCE),
                            Action::Execute,
                            TokenConstraints::default(),
                            None,
                        )?;
                        signed = Some(capability.to_base64().map_err(anyhow::Error::msg)?);
                        Ok(())
                    },
                )
                .map_err(|error| {
                    if gateway_passkey_step_up::step_up_is_stale(&error) {
                        anyhow::Error::from(ConsentConflict)
                    } else {
                        error
                    }
                })?;
                c.status = if stopping { "revoked" } else { "granted" }.into();
                c.cleanup_pending = stopping;
                c.principal = Some(launch.context.principal_id().to_string());
                c.proof = Some(approving_passkey);
                if signed.is_some() {
                    c.capability = signed;
                }
                save(&state.data_dir, &c)?;
            }
            if stopping {
                // Registration and Turn Off share this lock. Persist first so a restart
                // also refuses access, then wait until both network ends are dropped.
                inner.admissions.clear();
                attempts::cancel_all(&state.data_dir, &mut inner)?;
                for socket in inner.sockets.values() {
                    socket.cancel.send_replace(true);
                }
                if let Some(encoded) = &c.capability {
                    let capability =
                        CapabilityToken::from_base64(encoded).map_err(anyhow::Error::msg)?;
                    state
                        .browser_internet
                        .capability_manager()?
                        .revoke(*capability.id(), "WalletConnect internet stopped")
                        .await?;
                }
                for socket in inner.sockets.values_mut() {
                    tokio::time::timeout(
                        Duration::from_secs(3),
                        socket.done.wait_for(|done| *done),
                    )
                    .await??;
                }
                inner.sockets.clear();
                // A request without a line could write its file again.
                let phones = state.walletconnect.phones.wipe(None);
                tokio::time::timeout(Duration::from_secs(3), phones).await?;
                clear_all_storage(&state.data_dir)?;
                c.cleanup_pending = false;
                save(&state.data_dir, &c)?;
                return Ok(say!("server.walletconnect_is_off_on_this_home").into());
            }
        }
        _ => anyhow::bail!(say!("server.home_could_not_complete_this_walletconnect")),
    }
    save(&state.data_dir, &c)?;
    Ok("Saved.".into())
}
pub(super) async fn notification(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
) -> Option<HomeNotificationEntrySummary> {
    ensure_admin_context(&state.data_dir, context).ok()?;
    let c = load(&state.data_dir).ok()??;
    let pending = c.status == "requested" && request(&c).is_ok();
    let checked = check_for_words(state, &c).await;
    let active = (c.status == "granted" && !has_ended(state, &c, &checked))
        || (c.status == "revoked"
            && (c.cleanup_pending
                || state
                    .walletconnect
                    .inner
                    .try_lock()
                    .ok()
                    .is_some_and(|inner| !inner.sockets.is_empty())));
    Some(HomeNotificationEntrySummary {
        asks: None,
        requesting_origin: None,
        id: "walletconnect-internet:permission".into(),
        source_app: WALLET_WALLETCONNECT_CAPSULE_ID.into(),
        kind: if pending {
            "walletconnect_internet_request"
        } else {
            "walletconnect_internet_decision"
        }
        .into(),
        title: say!("server.walletconnect_internet_access").into(),
        body: if pending {
            CONSENT
        } else if update_finishing(&checked) {
            say!("server.walletconnect_continues_when_the_update")
        } else if checked.is_ok() {
            say!("server.walletconnect_can_use_the_internet_for_wallet")
        } else if c.cleanup_pending {
            say!("server.walletconnect_is_off_on_this_home_choose")
        } else {
            say!("server.walletconnect_is_off_on_this_home")
        }
        .into(),
        severity: if pending { "attention" } else { "info" }.into(),
        read: !pending,
        created_at: c.at,
        action_ref: if pending || active {
            Some(HomeNotificationActionSummary {
                app: INBOX_CAPSULE_ID.into(),
                action_id: format!(
                    "walletconnect-internet-{}:{}",
                    if pending { "allow" } else { "turn-off" },
                    c.id
                ),
            })
        } else {
            None
        },
        secondary_action_ref: None,
        passkey_approval: false,
        asked_in: None,
        step_up_request: None,
        request_binding: None,
        step_bindings: Vec::new(),
        answers: Vec::new(),
    })
}

/// The id of the permission and the request that the passkey signs to end it,
/// while WalletConnect can use it. An error: Home cannot say now whether it can.
pub(super) async fn standing(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
) -> anyhow::Result<Option<(String, serde_json::Value)>> {
    ensure_admin_context(&state.data_dir, context)?;
    let granted = |consent: &Consent| consent.status == "granted";
    let Some(consent) = load(&state.data_dir)?.filter(granted) else {
        return Ok(None);
    };
    let checked = check_for_words(state, &consent).await;
    if has_ended(state, &consent, &checked) {
        return Ok(None);
    }
    if !update_finishing(&checked) {
        checked?;
    }
    let request = request(&consent)?;
    Ok(Some((consent.id, request)))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct InternetAction {
    action: String,
}
pub(super) async fn internet(
    State(state): State<GatewayState>,
    method: axum::http::Method,
    headers: HeaderMap,
    input: Result<Json<InternetAction>, axum::extract::rejection::JsonRejection>,
) -> Response {
    let result = async {
        let authority = require_runtime_wallet_authority(
            &state.data_dir,
            &headers,
            &[
                WALLET_WALLETCONNECT_CAPSULE_ID,
                INBOX_CAPSULE_ID,
                HOME_CAPSULE_ID,
                SYSTEM_CAPSULE_ID,
            ],
        )?;
        let inner = state.walletconnect.inner.lock().await;
        if method == axum::http::Method::POST {
            let Json(input) = input.map_err(|_| {
                anyhow::anyhow!("WalletConnect request body is invalid or exceeds its limit")
            })?;
            anyhow::ensure!(
                input.action == "request",
                say!("server.home_could_not_complete_this_walletconnect")
            );
            ensure_consent_request(&state, &authority.home_launch_context(), &inner).await?;
        }
        Ok::<_, anyhow::Error>(public(&state, load(&state.data_dir)?.as_ref()).await)
    }
    .await;
    match result {
        Ok(v) => Json(v).into_response(),
        Err(e) => {
            let admin_required = e.is::<AdminConsentRequired>();
            let message = e.to_string();
            let response = system_error_response(e);
            if admin_required
                && headers.get("accept").and_then(|v| v.to_str().ok()) == Some("application/json")
            {
                (
                    response.status(),
                    Json(json!({"code": "walletconnect_admin_required", "message": message})),
                )
                    .into_response()
            } else {
                response
            }
        }
    }
}

async fn ensure_consent_request(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
    inner: &Inner,
) -> anyhow::Result<()> {
    let current = load(&state.data_dir)?;
    anyhow::ensure!(
        current.as_ref().is_none_or(|c| !c.cleanup_pending),
        say!("server.finish_clearing_the_previous_walletconnect")
    );
    let ended = match &current {
        Some(c) => has_ended(state, c, &check_for_words(state, c).await),
        None => false,
    };
    if ended
        || current.as_ref().is_none_or(|c| {
            c.status != "granted" && (c.status != "requested" || c.at + 1800 <= now_ts())
        })
    {
        ensure_admin_context(&state.data_dir, context).map_err(|_| AdminConsentRequired)?;
        if ended {
            // The next check would close these connections. The new question does not wait for it.
            for socket in inner.sockets.values() {
                socket.cancel.send_replace(true);
                let mut done = socket.done.clone();
                let _ =
                    tokio::time::timeout(Duration::from_secs(3), done.wait_for(|done| *done)).await;
            }
        }
        anyhow::ensure!(
            inner.sockets.values().all(|s| *s.done.borrow()),
            "Finish stopping WalletConnect first"
        );
        save(
            &state.data_dir,
            &Consent {
                status: "requested".into(),
                id: gateway_home_token::uuid_like_token(),
                at: now_ts(),
                principal: None,
                proof: None,
                capability: None,
                cleanup_pending: false,
            },
        )?;
    }
    Ok(())
}

async fn verify_sdk(state: &GatewayState) -> anyhow::Result<()> {
    ensure_wallet_connector_configured_async(&state.data_dir, WALLET_WALLETCONNECT_CAPSULE_ID).await
}

pub(in crate::api) fn connector_launch_authority(
    data: &FsPath,
    headers: &HeaderMap,
) -> anyhow::Result<RuntimeWalletAuthority> {
    let launch =
        require_home_launch_token_binding(data, headers, &[WALLET_WALLETCONNECT_CAPSULE_ID])?;
    anyhow::ensure!(
        launch.launch_context.selected_resource == WALLET_WALLETCONNECT_CAPSULE_ID
            && launch.context.proof_binding_id.is_some(),
        "WalletConnect requires its own proof-bound capsule launch"
    );
    runtime_wallet_authority(data, &launch)
}

/// The launch of the WalletConnect page. Where Home draws WalletConnect, only
/// Home's own service speaks for it.
pub(in crate::api) fn page_launch_authority(
    data: &FsPath,
    headers: &HeaderMap,
) -> anyhow::Result<RuntimeWalletAuthority> {
    let authority = connector_launch_authority(data, headers)?;
    anyhow::ensure!(
        !sealed_walletconnect(data),
        "WalletConnect has no page here"
    );
    Ok(authority)
}

#[derive(Debug)]
struct StaleRevision;
impl std::fmt::Display for StaleRevision {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(say!("server.walletconnect_session_changed_close_this"))
    }
}
impl std::error::Error for StaleRevision {}

fn connector_authority(
    state: &GatewayState,
    headers: &HeaderMap,
) -> anyhow::Result<RuntimeWalletAuthority> {
    let authority = page_launch_authority(&state.data_dir, headers)?;
    // The signed launch carries principal, live session and exact launch instance.
    // Retaining these headers binds relay tickets and recurring checks to that launch.
    if headers
        .get("if-match")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("\"0\"")
        != storage_revision(&state.data_dir, authority.verified_context().principal_id())?
    {
        return Err(StaleRevision.into());
    }
    Ok(authority)
}
#[cfg(test)]
pub(in crate::api::gateway) async fn expire_admissions_for_test(state: &GatewayState) {
    for (expiry, _, _) in state
        .walletconnect
        .inner
        .lock()
        .await
        .admissions
        .values_mut()
    {
        *expiry = Instant::now();
    }
}
#[cfg(test)]
pub(in crate::api::gateway) async fn admission_pending_for_test(
    state: &GatewayState,
    ticket: &str,
) -> bool {
    state
        .walletconnect
        .inner
        .lock()
        .await
        .admissions
        .contains_key(ticket)
}
pub(in crate::api::gateway) async fn take_admission(
    state: &GatewayState,
    token: &str,
) -> anyhow::Result<HeaderMap> {
    let mut inner = state.walletconnect.inner.lock().await;
    let (expiry, headers, _) = inner
        .admissions
        .remove(token)
        .ok_or_else(|| anyhow::anyhow!("Live WalletConnect capsule admission required"))?;
    anyhow::ensure!(expiry > Instant::now(), "WalletConnect admission expired");
    Ok(headers)
}

#[cfg(test)]
pub(in crate::api::gateway) async fn install_admission_for_test(state: &GatewayState, token: &str) {
    state.walletconnect.inner.lock().await.admissions.insert(
        token.into(),
        (
            Instant::now() + Duration::from_secs(15),
            HeaderMap::new(),
            "test".into(),
        ),
    );
}

pub(super) async fn admission(State(state): State<GatewayState>, headers: HeaderMap) -> Response {
    if attempt_headers_present(&headers) {
        return attempts::admission(&state, &headers).await;
    }
    let result = async {
        let authority = connector_authority(&state, &headers)?;
        verify_sdk(&state).await?;
        let principal = authority.home_launch_context().principal_id().to_string();
        let mut inner = state.walletconnect.inner.lock().await;
        check_owner(&state, Some(&inner), true).await?;
        inner
            .admissions
            .retain(|_, (expiry, _, _)| *expiry > Instant::now());
        anyhow::ensure!(
            inner.admissions.len() < 128
                && inner
                    .admissions
                    .values()
                    .filter(|(_, _, owner)| owner == &principal)
                    .count()
                    < 8,
            "WalletConnect admission quota exceeded"
        );
        let token = gateway_home_token::uuid_like_token();
        inner.admissions.insert(
            token.clone(),
            (Instant::now() + Duration::from_secs(15), headers, principal),
        );
        Ok::<_, anyhow::Error>(json!({"token":token}))
    }
    .await;
    private_response(result)
}
fn private_response<T: Serialize>(result: anyhow::Result<T>) -> Response {
    let mut response = match result {
        Ok(value) => Json(value).into_response(),
        Err(error) if error.is::<InternetOff>() => (
            StatusCode::FORBIDDEN,
            Json(json!({"error":error.to_string()})),
        )
            .into_response(),
        Err(error) if error.is::<StaleRevision>() => {
            (StatusCode::CONFLICT, error.to_string()).into_response()
        }
        Err(error) => system_error_response(error),
    };
    response
        .headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

// Only the verified connector can read its principal's SDK key/value state. Keys
// are never path components; the principal's Runtime identity selects the file.
fn storage_path(data: &FsPath, principal: &str) -> PathBuf {
    root(data).join("sessions").join(format!(
        "{}.json",
        hex::encode(Sha256::digest(principal.as_bytes()))
    ))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct StorageWrite {
    key: String,
    value: Option<serde_json::Value>,
}
pub(super) async fn storage(
    State(state): State<GatewayState>,
    method: axum::http::Method,
    headers: HeaderMap,
    input: Result<Json<StorageWrite>, axum::extract::rejection::JsonRejection>,
) -> Response {
    if attempt_headers_present(&headers) {
        return attempts::storage(&state, method, &headers, input).await;
    }
    let result = async {
        let authority = if method == axum::http::Method::DELETE {
            // Cleanup retries keep launch/proof checks but can use the old storage revision.
            page_launch_authority(&state.data_dir, &headers)?
        } else {
            connector_authority(&state, &headers)?
        };
        let inner = state.walletconnect.inner.lock().await;
        let path = storage_path(
            &state.data_dir,
            authority.home_launch_context().principal_id(),
        );
        if method == axum::http::Method::DELETE {
            clear_principal_storage(
                &state.data_dir,
                authority.home_launch_context().principal_id(),
            )?;
            return Ok(BTreeMap::new());
        }
        if method == axum::http::Method::POST {
            check_owner(&state, Some(&inner), false).await?;
        }
        let _files = session_files_lock(&state.data_dir)?;
        // Removal and storage commits share this lock. Revalidate after acquiring
        // it so a write admitted before principal removal cannot recreate keys.
        connector_authority(&state, &headers)?;
        let mut values: BTreeMap<String, serde_json::Value> =
            read(&path, MAX_BYTES)?.unwrap_or_default();
        if method == axum::http::Method::POST {
            let Json(input) = input.map_err(|_| {
                anyhow::anyhow!("WalletConnect request body is invalid or exceeds its limit")
            })?;
            anyhow::ensure!(
                !input.key.is_empty() && input.key.len() <= 256,
                "Invalid WalletConnect storage key"
            );
            if let Some(value) = input.value {
                values.insert(input.key, value);
            } else {
                values.remove(&input.key);
            }
            let bytes = serde_json::to_vec(&values)?;
            anyhow::ensure!(
                values.len() <= 256 && bytes.len() <= MAX_BYTES,
                "WalletConnect session storage quota exceeded"
            );
            crate::auth::atomic_write(&path, &bytes)?;
        }
        Ok::<_, anyhow::Error>(values)
    }
    .await;
    private_response(result)
}

fn relay_url(value: &str, project: &str) -> anyhow::Result<url::Url> {
    anyhow::ensure!(
        value.len() <= 8192,
        "WalletConnect relay URL exceeds its limit"
    );
    let url = url::Url::parse(value)?;
    anyhow::ensure!(
        url.scheme() == "wss"
            && url.port_or_known_default() == Some(443)
            && matches!(
                url.host_str(),
                Some("relay.walletconnect.com" | "relay.walletconnect.org")
            )
            && url.username().is_empty()
            && url.password().is_none()
            && url.fragment().is_none()
            && url.path() == "/",
        "WalletConnect relay is outside the allowlist"
    );
    let ids: Vec<_> = url
        .query_pairs()
        .filter(|(k, _)| k == "projectId")
        .map(|(_, v)| v.into_owned())
        .collect();
    anyhow::ensure!(ids == [project], "WalletConnect relay project has changed");
    Ok(url)
}
fn check_liveness(pong: Duration, activity: Duration) -> anyhow::Result<()> {
    anyhow::ensure!(
        pong < Duration::from_secs(45),
        "WalletConnect heartbeat expired"
    );
    anyhow::ensure!(
        activity < Duration::from_secs(300),
        "WalletConnect idle limit expired"
    );
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RelayHello {
    token: String,
    relay: String,
}
pub(super) async fn relay(
    State(state): State<GatewayState>,
    peer: Option<axum::extract::ConnectInfo<std::net::SocketAddr>>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    if headers.get("origin").and_then(|v| v.to_str().ok()) != Some("null") {
        return (
            StatusCode::FORBIDDEN,
            "WalletConnect requires its opaque capsule origin",
        )
            .into_response();
    }
    let mut transport_headers = headers.clone();
    transport_headers.remove("origin");
    let local = super::super::auth_gateway::local_first_owner_registration(
        &transport_headers,
        peer.map(|p| p.0),
    );
    let remote_permit = if local {
        None
    } else {
        match state
            .walletconnect
            .unadmitted_remote
            .clone()
            .try_acquire_owned()
        {
            Ok(permit) => Some(permit),
            Err(_) => {
                return (
                    StatusCode::TOO_MANY_REQUESTS,
                    [("retry-after", "5")],
                    say!("server.walletconnect_admission_connections_are_busy"),
                )
                    .into_response()
            }
        }
    };
    let Ok(permit) = state.walletconnect.unadmitted.clone().try_acquire_owned() else {
        return (
            StatusCode::TOO_MANY_REQUESTS,
            say!("server.walletconnect_admission_connections_are_busy"),
        )
            .into_response();
    };
    // Authority travels in the first bounded frame, never in a URL or log.
    ws.max_message_size(64 * 1024)
        .max_frame_size(64 * 1024)
        .on_upgrade(move |mut socket| async move {
            let _ = relay_connection(&state, &mut socket, permit, remote_permit).await;
            // Error messages can contain upstream auth URLs. Keep them private.
            let _ = socket.close().await;
        })
}
async fn relay_connection(
    state: &GatewayState,
    socket: &mut WebSocket,
    permit: tokio::sync::OwnedSemaphorePermit,
    remote_permit: Option<tokio::sync::OwnedSemaphorePermit>,
) -> anyhow::Result<()> {
    let hello = tokio::time::timeout(Duration::from_secs(5), socket.recv())
        .await?
        .ok_or_else(|| anyhow::anyhow!("WalletConnect transport closed"))??;
    let hello = hello.into_data();
    anyhow::ensure!(
        hello.len() <= 16 * 1024,
        "WalletConnect hello exceeds its limit"
    );
    let hello: RelayHello = serde_json::from_slice(&hello)?;
    let headers = take_admission(state, &hello.token).await?;
    let owner = relay_owner(state, &headers).await?;
    drop(permit);
    drop(remote_permit);
    let config = load_walletconnect_connector_config(&state.data_dir)?;
    let url = relay_url(&hello.relay, &config.project_id)?;
    let id = gateway_home_token::uuid_like_token();
    let (mut cancelled, completion) = {
        let mut inner = state.walletconnect.inner.lock().await;
        check_owner(state, Some(&inner), false).await?;
        inner.sockets.retain(|_, s| !*s.done.borrow());
        if let Some(attempt) = owner.attempt.as_ref() {
            attempts::admit_socket(&inner, attempt, owner.local)?;
        }
        let (principal, session_id) = (owner.principal.clone(), owner.session_id.clone());
        take_socket_place(&mut inner, &id, principal, session_id)?
    };
    // All network work is inside the cancellation branch, including Exit admission,
    // TLS and the upstream WebSocket handshake. Dropping it closes the transport.
    let result = tokio::select! {
        biased;
        _ = cancelled.changed() => Ok(()),
        _ = tokio::time::sleep_until(owner.deadline), if owner.attempt.is_some() => Ok(()),
        _ = super::gateway_frontdoor::home_locked(&state.data_dir), if owner.attempt.is_none() => Ok(()),
        result = transport(state, &headers, socket, url) => result,
    };
    if result.is_err() {
        tracing::warn!("WalletConnect relay transport failed");
    }
    let _ = tokio::time::timeout(Duration::from_secs(1), socket.send(Message::Close(None))).await;
    // Turn Off can hold the lock while it waits for done, so signal before removal.
    drop(completion);
    state.walletconnect.inner.lock().await.sockets.remove(&id);
    result
}

struct RelayOwner {
    principal: String,
    session_id: Option<String>,
    attempt: Option<String>,
    local: bool,
    deadline: Instant,
}
async fn relay_owner(state: &GatewayState, headers: &HeaderMap) -> anyhow::Result<RelayOwner> {
    if attempt_headers_present(headers) {
        let context = attempts::admit_attempt(state, headers).await?;
        anyhow::ensure!(
            !sealed_walletconnect(&state.data_dir),
            "WalletConnect has no page here"
        );
        let deadline = attempts::deadline(state, &context.ceremony_id).await?;
        Ok(RelayOwner {
            principal: attempts::actor(&context.ceremony_id),
            session_id: None,
            attempt: Some(context.ceremony_id),
            local: context.local,
            deadline,
        })
    } else {
        let authority = connector_authority(state, headers)?;
        check_owner(state, None, false).await?;
        #[cfg(unix)]
        anyhow::ensure!(
            !crate::home_key_custody::apps_locked(&state.data_dir),
            say!("server.unlock_home_first")
        );
        let context = authority.home_launch_context();
        Ok(RelayOwner {
            principal: context.principal_id().to_string(),
            session_id: Some(context.session_id().to_string()),
            attempt: None,
            local: false,
            deadline: Instant::now() + Duration::from_secs(300),
        })
    }
}

#[cfg(unix)]
struct ExitReservation {
    registry: Arc<ProviderRegistry>,
    stream_id: String,
    principal: String,
}
#[cfg(unix)]
impl Drop for ExitReservation {
    fn drop(&mut self) {
        let registry = self.registry.clone();
        let request =
            json!({"op":"close_stream","stream_id":self.stream_id,"principal_id":self.principal});
        tokio::spawn(async move {
            let _ =
                tokio::time::timeout(Duration::from_secs(5), registry.send_raw("exit", &request))
                    .await;
        });
    }
}

#[cfg(unix)]
type RelayStream =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::UnixStream>>;
/// Never made: these systems have no local Exit.
#[cfg(not(unix))]
type RelayStream = tokio_tungstenite::WebSocketStream<tokio::io::DuplexStream>;
#[cfg(not(unix))]
struct ExitReservation;
#[cfg(not(unix))]
async fn open_upstream(
    _state: &GatewayState,
    _principal: &str,
    _url: url::Url,
) -> anyhow::Result<(RelayStream, ExitReservation)> {
    anyhow::bail!("The local Exit transport is unavailable on this platform")
}

/// Home's one way to the relay service: the exit helper, then TLS to its name.
#[cfg(unix)]
async fn open_upstream(
    state: &GatewayState,
    principal: &str,
    url: url::Url,
) -> anyhow::Result<(RelayStream, ExitReservation)> {
    use tokio::io::AsyncWriteExt;
    use tokio_tungstenite::tungstenite::{client::IntoClientRequest, protocol::WebSocketConfig};
    let host = url.host_str().unwrap();
    let registry = state
        .provider_registry
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("Exit provider is unavailable"))?;
    let target = format!("tls://{host}:443");
    let response = tokio::time::timeout(Duration::from_secs(10), registry.send_raw("exit", &json!({
        "op":"open_stream", "target":target, "principal_id":principal,
        "reason":"WalletConnect relay", "stream_nonce":gateway_home_token::uuid_like_token(),
    }))).await??;
    let receipt = provider_response_data(&response)
        .ok_or_else(|| anyhow::anyhow!("Exit admission failed"))?;
    let reservation = ExitReservation {
        registry: registry.clone(),
        stream_id: receipt["stream_id"]
            .as_str()
            .ok_or_else(|| anyhow::anyhow!("Exit stream id is missing"))?
            .to_owned(),
        principal: principal.to_owned(),
    };
    anyhow::ensure!(
        receipt["schema"] == "elastos.exit.stream-session/v1"
            && receipt["target"] == target
            && receipt["principal_id"] == principal
            && receipt["byte_transport"] == "adapter_ipc"
            && receipt["relay_ipc"]["schema"] == "elastos.exit.relay-ipc/v1"
            && receipt["relay_ipc"]["kind"] == "unix_socket",
        "WalletConnect requires the local Exit transport"
    );
    let path = receipt["relay_ipc"]["path"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("Exit relay is unavailable"))?;
    anyhow::ensure!(
        FsPath::new(path).is_absolute(),
        "Exit relay path must be absolute"
    );
    let open = async {
        let mut stream = tokio::net::UnixStream::connect(path).await?;
        stream.write_all(format!("{}\n", json!({"schema":"elastos.exit.relay-open/v1", "stream_id":receipt["stream_id"],
            "target":target,"scheme":"tls","host":host,"principal_id":principal,"reason":"WalletConnect relay"})).as_bytes()).await?;
        let config = WebSocketConfig {
            max_message_size: Some(64 * 1024),
            max_frame_size: Some(64 * 1024),
            ..Default::default()
        };
        // Rustls authenticates the relay hostname using the release's root store;
        // Exit forwards TLS bytes and never holds WalletConnect session keys.
        let tls_config = relay_tls_config();
        #[cfg(test)]
        let tls_config = state
            .walletconnect
            .tls
            .lock()
            .unwrap()
            .clone()
            .unwrap_or(tls_config);
        let connector = Some(tokio_tungstenite::Connector::Rustls(tls_config));
        let mut request = url.as_str().into_client_request()?;
        request
            .headers_mut()
            .insert("origin", HeaderValue::from_static("null"));
        let (upstream, _) = tokio_tungstenite::client_async_tls_with_config(
            request,
            stream,
            Some(config),
            connector,
        )
        .await?;
        Ok::<_, anyhow::Error>(upstream)
    };
    let upstream = tokio::time::timeout(Duration::from_secs(15), open).await??;
    Ok((upstream, reservation))
}

#[cfg(unix)]
async fn transport(
    state: &GatewayState,
    headers: &HeaderMap,
    socket: &mut WebSocket,
    url: url::Url,
) -> anyhow::Result<()> {
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::Message as Upstream;
    let principal = relay_owner(state, headers).await?.principal;
    let (mut upstream, _reservation) = open_upstream(state, &principal, url).await?;
    socket
        .send(Message::Text("{\"ready\":true}".into()))
        .await?;
    let mut heartbeat = tokio::time::interval(Duration::from_secs(15));
    let mut pong = Instant::now();
    let mut activity = Instant::now();
    loop {
        tokio::select! {
            _ = heartbeat.tick() => {
                relay_owner(state, headers).await?;
                check_liveness(pong.elapsed(), activity.elapsed())?;
                tokio::time::timeout(Duration::from_secs(5), upstream.send(Upstream::Ping(Vec::new()))).await??;
            }
            frame = upstream.next() => match frame.transpose()? {
                Some(Upstream::Text(text)) => {
                    relay_owner(state, headers).await?;
                    activity = Instant::now();
                    tokio::time::timeout(Duration::from_secs(5), socket.send(Message::Text(text))).await??;
                }
                Some(Upstream::Pong(_)) => {
                    pong = Instant::now();
                    #[cfg(test)]
                    state.walletconnect.pongs.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                },
                Some(Upstream::Ping(_)) => { tokio::time::timeout(Duration::from_secs(5), upstream.flush()).await??; }
                Some(Upstream::Close(_)) | None => break,
                _ => anyhow::bail!("WalletConnect relay requires text frames"),
            },
            frame = socket.recv() => match frame.transpose()? {
                Some(Message::Text(text)) => {
                    relay_owner(state, headers).await?;
                    activity = Instant::now();
                    tokio::time::timeout(Duration::from_secs(5), upstream.send(Upstream::Text(text))).await??;
                }
                Some(Message::Close(_)) | None => break,
                Some(Message::Pong(_)) | Some(Message::Ping(_)) => {},
                _ => anyhow::bail!("WalletConnect requires text frames"),
            },
        }
    }
    Ok(())
}
#[cfg(unix)]
fn relay_tls_config() -> Arc<rustls::ClientConfig> {
    let roots = rustls::RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    Arc::new(
        rustls::ClientConfig::builder_with_provider(crate::tls_provider::process_provider())
            .with_safe_default_protocol_versions()
            .expect("aws-lc-rs supports TLS 1.2 and 1.3")
            .with_root_certificates(roots)
            .with_no_client_auth(),
    )
}
#[cfg(not(unix))]
async fn transport(
    _state: &GatewayState,
    _headers: &HeaderMap,
    _socket: &mut WebSocket,
    _url: url::Url,
) -> anyhow::Result<()> {
    anyhow::bail!("The local Exit transport is unavailable on this platform")
}

// Runtime owns these exact, principal-derived session paths; UI never selects a path.
pub(crate) fn clear_principal_storage(data: &FsPath, principal: &str) -> anyhow::Result<()> {
    let _files = session_files_lock(data)?;
    let path = storage_path(data, principal);
    bump_storage_revision(data, path.file_name().unwrap())?;
    match std::fs::symlink_metadata(&path) {
        Ok(meta) => {
            anyhow::ensure!(
                meta.is_file() && !meta.file_type().is_symlink(),
                "WalletConnect session requires a regular file"
            );
            remove_session_file(data, &path, &meta)?;
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    Ok(())
}
fn clear_all_storage(data: &FsPath) -> anyhow::Result<()> {
    phone::forget_all(data)?;
    let _files = session_files_lock(data)?;
    let dir = root(data).join("sessions");
    if !dir.try_exists()? {
        return Ok(());
    }
    anyhow::ensure!(
        !std::fs::symlink_metadata(&dir)?.file_type().is_symlink(),
        "WalletConnect sessions require their Runtime directory"
    );
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        if !entry.file_type()?.is_file() {
            continue;
        }
        let name = entry.file_name();
        let text = name.to_str().unwrap_or_default();
        let stem = text.strip_suffix(".json").or_else(|| {
            text.strip_prefix('.')
                .and_then(|s| s.split_once(".json."))
                .and_then(|(stem, tail)| {
                    tail.strip_suffix(".tmp")
                        .filter(|suffix| {
                            suffix.len() == 16 && suffix.bytes().all(|b| b.is_ascii_hexdigit())
                        })
                        .map(|_| stem)
                })
        });
        let Some(stem) =
            stem.filter(|stem| stem.len() == 64 && stem.bytes().all(|b| b.is_ascii_hexdigit()))
        else {
            continue;
        };
        bump_storage_revision(data, std::ffi::OsStr::new(&format!("{stem}.json")))?;
        let path = entry.path();
        remove_session_file(data, &path, &std::fs::symlink_metadata(&path)?)?;
    }
    Ok(())
}

fn remove_session_file(
    data: &FsPath,
    path: &FsPath,
    metadata: &std::fs::Metadata,
) -> anyhow::Result<()> {
    #[cfg(unix)]
    {
        elastos_common::owned_removal::remove_owned(
            data,
            path.strip_prefix(data)?,
            Some(elastos_common::owned_removal::FileIdentity::of(metadata)),
        )?;
        Ok(())
    }
    #[cfg(not(unix))]
    {
        let _ = (data, path, metadata);
        anyhow::bail!("WalletConnect session cleanup requires its supported host adapter")
    }
}

fn session_files_lock(data: &FsPath) -> anyhow::Result<crate::host_lock::FileLock> {
    let directory = root(data);
    std::fs::create_dir_all(&directory)?;
    let path = directory.join("session-storage.lock");
    let mut options = std::fs::OpenOptions::new();
    options.create(true).truncate(false).read(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC);
    }
    let file = options.open(&path)?;
    let metadata = file.metadata()?;
    anyhow::ensure!(
        metadata.is_file(),
        "WalletConnect storage lock requires a regular file"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let current = std::fs::symlink_metadata(&path)?;
        anyhow::ensure!(
            metadata.nlink() == 1
                && metadata.uid() == unsafe { libc::geteuid() }
                && metadata.permissions().mode() & 0o077 == 0
                && current.dev() == metadata.dev()
                && current.ino() == metadata.ino(),
            "WalletConnect storage lock requires its owner-only file"
        );
    }
    Ok(crate::host_lock::FileLock::exclusive_within(
        file,
        Duration::from_secs(3),
    )?)
}

pub(super) fn storage_revision(data: &FsPath, principal: &str) -> anyhow::Result<String> {
    let path = storage_path(data, principal);
    let value: u64 = read(
        &root(data).join("revisions").join(path.file_name().unwrap()),
        128,
    )?
    .unwrap_or(0);
    Ok(format!("\"{value}\""))
}
fn bump_storage_revision(data: &FsPath, name: &std::ffi::OsStr) -> anyhow::Result<()> {
    let path = root(data).join("revisions").join(name);
    let previous: u64 = read(&path, 128)?.unwrap_or(0);
    let next = previous
        .checked_add(1)
        .ok_or_else(|| anyhow::anyhow!("WalletConnect revision overflow"))?;
    crate::auth::atomic_write(&path, &serde_json::to_vec(&next)?)
}

// A live relay retains attempt authority while the SDK updates its storage.
#[cfg(test)]
pub(super) async fn relay_owner_live_for_test(state: &GatewayState, headers: &HeaderMap) -> bool {
    relay_owner(state, headers).await.is_ok()
}

// Keep the production lock private. Route tests hold it to exercise the
// revision recheck deterministically, without an OS-thread timing race.
#[cfg(test)]
pub(super) async fn hold_storage_lock_for_test(state: &GatewayState) -> impl Sized + '_ {
    state.walletconnect.inner.lock().await
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn walletconnect_socket_completion_survives_task_unwind() {
        let (done, finished) = watch::channel(false);
        let completion = SocketCompletion(done);
        let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
            let _completion = completion;
            panic!("fixture task failure");
        }));
        assert!(panic.is_err());
        assert!(*finished.borrow());
    }
    #[test]
    fn walletconnect_heartbeat_and_idle_have_independent_deadlines() {
        assert!(check_liveness(Duration::from_secs(44), Duration::from_secs(299)).is_ok());
        assert!(check_liveness(Duration::from_secs(45), Duration::ZERO)
            .unwrap_err()
            .to_string()
            .contains("heartbeat"));
        assert!(check_liveness(Duration::ZERO, Duration::from_secs(300))
            .unwrap_err()
            .to_string()
            .contains("idle"));
    }
}
