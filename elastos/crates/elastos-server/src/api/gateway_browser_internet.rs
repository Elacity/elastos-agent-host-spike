//! Home consent and per-launch Browser internet authority. Public records contain no bearer token.
use super::*;
use elastos_runtime::capability::{
    Action, CapabilityManager, CapabilityToken, ResourceId, TokenConstraints,
};
use elastos_runtime::provider::dispatch::DispatchFence;
use std::io::Read;
use tokio::sync::{watch, Mutex};

pub(super) const RESOURCE: &str = "localhost://browser/internet";
pub(super) const GRANT_OPERATION: &str = "browser.internet.grant";
pub(super) const REVOKE_OPERATION: &str = "browser.internet.revoke";
pub(super) const CONSENT_TEXT: &str = say!("server.browser_opens_websites_from_this_computer_or");
const RECORD: &str = "browser-internet.json";
const TOKEN: &str = "browser-internet-token.json";
const REQUEST_TTL: u64 = 1800;
/// Stands where a record names the person who turned Browser off, when nobody did.
const ENDED: &str = "";
pub(super) const SHARED_OFF: &str = "browser-internet-turn-off:shared";
pub(super) const SHARED_OFF_RETRY: &str = "browser-internet-turn-off:shared-retry";

#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
enum Consent {
    Requested {
        request_id: String,
        expires_at: u64,
        at: u64,
    },
    Granted {
        // Correlates a waiting window with the answer; older grants stay valid.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        request_id: Option<String>,
        token_id: String,
        owner: InternetOwner,
        at: u64,
    },
    Refused {
        request_id: String,
        by_principal_id: String,
        at: u64,
    },
    Revoked {
        // Older readers require a string even when there was no local grant.
        #[serde(default, with = "revoked_token")]
        token_id: Option<String>,
        by_principal_id: String,
        at: u64,
    },
}

mod revoked_token {
    use serde::{Deserialize, Deserializer, Serializer};

    pub(super) fn serialize<S: Serializer>(
        id: &Option<String>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(id.as_deref().unwrap_or_default())
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<String>, D::Error> {
        Ok(Option::<String>::deserialize(deserializer)?.filter(|id| !id.is_empty()))
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct InternetOwner {
    principal_id: String,
    proof_binding_id: String,
}
impl InternetOwner {
    fn validate(&self, data: &FsPath) -> anyhow::Result<()> {
        let principal =
            crate::auth::load_principal_for_proof_binding(data, &self.proof_binding_id)?;
        crate::auth::ensure_proof_binding_not_revoked(&principal)?;
        anyhow::ensure!(
            principal.principal_id == self.principal_id && crate::auth::is_admin(&principal),
            "Browser internet owner must still be an admin"
        );
        Ok(())
    }
}

#[derive(Clone)]
struct Instance {
    principal_id: String,
    session_id: String,
    grant_id: String,
    proof_binding_id: Option<String>,
    cancel: watch::Sender<bool>,
    copies: Arc<watch::Sender<usize>>,
}
struct Generation {
    token_id: String,
    fence: DispatchFence,
    instances: BTreeMap<String, Instance>,
}
#[derive(Default)]
struct BrowserActivity {
    live: Option<Generation>,
    // Keep the obligation across a timeout or a dropped request, even when
    // only incoming pages were open and the last permit has since gone away.
    exit_drain: Option<crate::carrier::BrowserExitDrain>,
}

impl BrowserActivity {
    fn stop_pending(&self) -> bool {
        self.live.is_some() || self.exit_drain.is_some()
    }
}

#[derive(Default)]
pub(crate) struct BrowserInternetService {
    manager: Option<Arc<CapabilityManager>>,
    activity: Mutex<BrowserActivity>,
}
impl BrowserInternetService {
    pub(super) fn capability_manager(&self) -> anyhow::Result<Arc<CapabilityManager>> {
        self.manager
            .clone()
            .ok_or_else(|| anyhow::anyhow!("Runtime internet authority is unavailable"))
    }
    pub(crate) fn new(manager: Option<Arc<CapabilityManager>>) -> Self {
        Self {
            manager,
            activity: Mutex::default(),
        }
    }
}

#[derive(Clone)]
pub(super) struct BrowserInternetEffect {
    pub(super) fence: DispatchFence,
    pub(super) cancelled: watch::Receiver<bool>,
    #[cfg(unix)]
    copies: Arc<watch::Sender<usize>>,
}

#[cfg(unix)]
pub(super) struct InternetCopy(Arc<watch::Sender<usize>>);
#[cfg(unix)]
impl Drop for InternetCopy {
    fn drop(&mut self) {
        self.0.send_modify(|count| *count -= 1);
    }
}
#[cfg(unix)]
impl BrowserInternetEffect {
    // The caller holds this read guard through listener registration. Stop owns
    // the write barrier after it signals cancellation, then waits for all copies.
    pub(super) async fn register_copy(
        &self,
    ) -> anyhow::Result<(tokio::sync::OwnedRwLockReadGuard<bool>, InternetCopy)> {
        let guard = self.fence.enter().await.map_err(anyhow::Error::msg)?;
        self.copies.send_modify(|count| *count += 1);
        Ok((guard, InternetCopy(self.copies.clone())))
    }
}
async fn drain_instance(instance: &Instance) -> anyhow::Result<()> {
    let mut copies = instance.copies.subscribe();
    tokio::time::timeout(Duration::from_secs(2), copies.wait_for(|count| *count == 0))
        .await
        .map_err(|_| anyhow::anyhow!("Browser internet copies are still closing"))?
        .map_err(|_| anyhow::anyhow!("Browser internet copy owner disappeared"))?;
    Ok(())
}

async fn retire_generation(generation: &Generation) -> anyhow::Result<()> {
    // Publish cancellation synchronously before any await. Keep the generation
    // registered until every barrier and drain succeeds, including on retry.
    for instance in generation.instances.values() {
        instance.cancel.send_replace(true);
    }
    tokio::time::timeout(Duration::from_secs(2), generation.fence.revoke())
        .await
        .map_err(|_| anyhow::anyhow!("Browser provider dispatch is still stopping"))?;
    for instance in generation.instances.values() {
        drain_instance(instance).await?;
    }
    Ok(())
}

#[cfg(any(
    test,
    all(
        feature = "browser-vm-joined-launch",
        target_os = "macos",
        target_arch = "aarch64"
    )
))]
pub(in crate::api::gateway) fn granted_fixture(
    data: &FsPath,
    principal_id: &str,
    proof_binding_id: &str,
) -> Arc<BrowserInternetService> {
    use elastos_runtime::capability::CapabilityStore;
    use elastos_runtime::primitives::{audit::AuditLog, metrics::MetricsManager};
    let manager = Arc::new(CapabilityManager::new(
        Arc::new(CapabilityStore::new()),
        Arc::new(AuditLog::new()),
        Arc::new(MetricsManager::new()),
    ));
    let token = manager.grant(
        principal_id,
        ResourceId::new(RESOURCE),
        Action::Execute,
        TokenConstraints::default(),
        None,
    );
    crate::auth::atomic_write(
        &data.join(TOKEN),
        &serde_json::to_vec(&token.to_base64().unwrap()).unwrap(),
    )
    .unwrap();
    save(
        data,
        &Consent::Granted {
            request_id: None,
            token_id: token.id().to_string(),
            owner: InternetOwner {
                principal_id: principal_id.into(),
                proof_binding_id: proof_binding_id.into(),
            },
            at: now_ts(),
        },
    )
    .unwrap();
    Arc::new(BrowserInternetService::new(Some(manager)))
}

#[cfg(unix)]
#[cfg(test)]
pub(in crate::api::gateway) fn transport_fixture() -> BrowserInternetEffect {
    let (keepalive, cancelled) = watch::channel(false);
    BrowserInternetEffect {
        fence: DispatchFence::new(move || {
            let _ = &keepalive;
            Ok(())
        }),
        cancelled,
        copies: Arc::new(watch::channel(0).0),
    }
}

fn read_json<T: serde::de::DeserializeOwned>(path: &FsPath) -> anyhow::Result<Option<T>> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = match options.open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    anyhow::ensure!(
        file.metadata()?.is_file(),
        "Browser internet state must be a regular file"
    );
    let mut bytes = Vec::new();
    file.take(8193).read_to_end(&mut bytes)?;
    anyhow::ensure!(bytes.len() <= 8192, "Browser internet state is too large");
    Ok(Some(serde_json::from_slice(&bytes)?))
}
fn load(data: &FsPath) -> anyhow::Result<Option<Consent>> {
    read_json(&data.join(RECORD))
}

// Contact grants work independently of local permission. An unreadable
// decision may contain an earlier Off, so only a successful read can admit.
pub(crate) fn legacy_browser_exit_enabled(data: &FsPath) -> bool {
    load(data).is_ok_and(|record| !matches!(record, Some(Consent::Revoked { .. })))
}

pub(super) fn revoked(data: &FsPath) -> bool {
    matches!(load(data), Ok(Some(Consent::Revoked { .. })))
}

fn save(data: &FsPath, record: &Consent) -> anyhow::Result<()> {
    crate::auth::atomic_write(&data.join(RECORD), &serde_json::to_vec(record)?)
}
fn save_token(data: &FsPath, token: &CapabilityToken) -> anyhow::Result<()> {
    crate::auth::atomic_write(
        &data.join(TOKEN),
        &serde_json::to_vec(&token.to_base64().map_err(anyhow::Error::msg)?)?,
    )
}
fn requested() -> Consent {
    let at = now_ts();
    Consent::Requested {
        request_id: gateway_home_token::uuid_like_token(),
        expires_at: at + REQUEST_TTL,
        at,
    }
}
fn ended_path(data: &FsPath, launch: &str) -> PathBuf {
    data.join("browser-internet-instances").join(format!(
        "{}.json",
        hex::encode(Sha256::digest(launch.as_bytes()))
    ))
}
fn grant_request(record: &Consent) -> anyhow::Result<serde_json::Value> {
    match record {
        Consent::Requested {
            request_id,
            expires_at,
            ..
        } if *expires_at > now_ts() => Ok(serde_json::json!({
            "resource": RESOURCE, "text": CONSENT_TEXT, "request_id": request_id, "expires_at": expires_at,
        })),
        _ => anyhow::bail!("Review the current Browser internet request in Inbox"),
    }
}
fn revoke_request(record: &Consent) -> anyhow::Result<serde_json::Value> {
    match record {
        Consent::Granted { token_id, at, .. } => Ok(serde_json::json!({
            "resource": RESOURCE, "text": say!("server.stop_browser_internet_access_on_this_computer"),
            "grant_id": token_id, "issued_at": at,
        })),
        _ => anyhow::bail!("Browser web access is already off"),
    }
}
fn public_record(record: Option<&Consent>) -> serde_json::Value {
    match record {
        None => serde_json::json!({"status":"off"}),
        Some(record @ Consent::Requested { .. }) => {
            serde_json::json!({"status":"requested", "request":grant_request(record).ok()})
        }
        Some(record @ Consent::Granted { request_id, .. }) => {
            serde_json::json!({"status":"granted", "request_id":request_id, "request":revoke_request(record).ok()})
        }
        Some(Consent::Refused { .. }) => serde_json::json!({"status":"refused"}),
        Some(Consent::Revoked { .. }) => serde_json::json!({"status":"revoked"}),
    }
}

/// Whether Browser may open websites now. Turning that off needs the passkey;
/// finishing a stop that began does not.
pub(super) fn is_allowed(data: &FsPath) -> bool {
    matches!(load(data), Ok(Some(Consent::Granted { .. })))
}

/// Begin and consume use the same Runtime-owned request. Caller text has no authority.
pub(super) async fn step_up_request(
    state: &GatewayState,
    launch: &RequiredHomeLaunchToken,
    operation: &str,
) -> anyhow::Result<serde_json::Value> {
    ensure_admin_context(&state.data_dir, &launch.context)?;
    let _guard = state.browser_internet.activity.lock().await;
    let record = load(&state.data_dir)?
        .ok_or_else(|| anyhow::anyhow!("Open Browser to request web access"))?;
    match operation {
        GRANT_OPERATION => grant_request(&record),
        REVOKE_OPERATION => revoke_request(&record),
        _ => anyhow::bail!("Invalid Browser internet operation"),
    }
}

pub(super) async fn answer(
    state: &GatewayState,
    launch: &RequiredHomeLaunchToken,
    action_id: &str,
    token: Option<&str>,
) -> anyhow::Result<String> {
    ensure_admin_context(&state.data_dir, &launch.context)?;
    anyhow::ensure!(
        launch.launch_context.executable_actor == INBOX_CAPSULE_ID,
        say!("server.open_inbox_from_home_then_try_again")
    );
    if let Some(id) = action_id.strip_prefix("browser-internet-turn-off:") {
        revoke(state, launch, Some(id), token).await?;
        return Ok(say!("server.browser_cannot_open_websites_turned_off").into());
    }
    // Deny, replacement request, step-up consume and grant commit share this lock.
    let _guard = state.browser_internet.activity.lock().await;
    let (allow, id) = if let Some(id) = action_id.strip_prefix("browser-internet-allow:") {
        (true, id)
    } else if let Some(id) = action_id.strip_prefix("browser-internet-deny:") {
        (false, id)
    } else {
        anyhow::bail!("Invalid Browser internet answer")
    };
    let record = load(&state.data_dir)?
        .ok_or_else(|| anyhow::anyhow!("Browser internet request is missing"))?;
    let request = grant_request(&record)?;
    anyhow::ensure!(
        request["request_id"].as_str() == Some(id),
        "Browser internet request has changed"
    );
    if !allow {
        save(
            &state.data_dir,
            &Consent::Refused {
                request_id: id.into(),
                by_principal_id: launch.context.principal_id().to_string(),
                at: now_ts(),
            },
        )?;
        return Ok(say!("server.not_allowed").into());
    }
    let manager = state
        .browser_internet
        .manager
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("Runtime internet authority is unavailable"))?;
    // Nobody can sign it now: the person's yes stays as it is, for the next try. The
    // permission is signed before the yes is used up, so that holds at any moment.
    manager.can_issue()?;
    let mut signed = None;
    let proof_binding_id = crate::api::gateway::consume_passkey_step_up_token_after(
        &state.data_dir,
        token.unwrap_or_default(),
        launch,
        180,
        GRANT_OPERATION,
        &request,
        || {
            ensure_admin_context(&state.data_dir, &launch.context)?;
            signed = Some(manager.issue(
                launch.context.principal_id(),
                ResourceId::new(RESOURCE),
                Action::Execute,
                TokenConstraints::default(),
                None,
            )?);
            Ok(())
        },
    )?;
    let capability = signed.ok_or_else(|| anyhow::anyhow!("the permission was not signed"))?;
    save_token(&state.data_dir, &capability)?;
    let granted = Consent::Granted {
        request_id: Some(id.into()),
        token_id: capability.id().to_string(),
        owner: InternetOwner {
            principal_id: launch.context.principal_id().to_string(),
            proof_binding_id,
        },
        at: now_ts(),
    };
    crate::carrier::commit_browser_exit(&state.data_dir, true, || save(&state.data_dir, &granted))
        .await?;
    crate::right_uses::start_again(&state.data_dir, RESOURCE, now_ts());
    Ok(say!("server.browser_can_open_websites_allowed_with_your").into())
}

pub(super) async fn notification(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
) -> Option<HomeNotificationEntrySummary> {
    ensure_admin_context(&state.data_dir, context).ok()?;
    let record = load(&state.data_dir).ok()?;
    let browser = resolve_capsule_dir(&state.data_dir, BROWSER_CAPSULE_ID);
    let shared_at = match &record {
        None | Some(Consent::Refused { .. } | Consent::Requested { .. })
            if crate::carrier::BrowserExitPermit::admit(&state.data_dir).is_ok() =>
        {
            match shared_exit_settings_time(&state.data_dir) {
                Ok(at) => at,
                Err(err) => {
                    tracing::warn!(
                        error = %err,
                        "shared Exit settings unreadable; Off stays available"
                    );
                    Some(0)
                }
            }
        }
        _ => None,
    };
    let pending =
        matches!(&record, Some(Consent::Requested { expires_at, .. }) if *expires_at > now_ts());
    if let Some(at) = shared_at {
        if !pending || browser.is_none() {
            return Some(decision(
                at,
                say!("server.approved_contacts_can_use_this_home_to_open"),
                SHARED_OFF.into(),
            ));
        }
    }
    // A shared-only Off that is still closing has no local grant. Return it
    // before the Browser check, with a retry that is not the sharing action.
    if let Some(Consent::Revoked {
        at, token_id: None, ..
    }) = &record
    {
        let stop_pending = state
            .browser_internet
            .activity
            .try_lock()
            .map_or(true, |activity| activity.stop_pending());
        if stop_pending {
            return Some(decision(
                *at,
                say!("server.browser_cannot_open_websites_turned_off"),
                SHARED_OFF_RETRY.into(),
            ));
        }
    }
    browser?;
    let record = record?;
    let (at, body, action_id) = match &record {
        Consent::Requested { at, .. } if !pending => (
            *at,
            say!("server.this_request_expired_it_was_made"),
            "browser-internet-request".into(),
        ),
        Consent::Requested { request_id, at, .. } => {
            return Some(HomeNotificationEntrySummary {
                requesting_origin: None,
                id: "browser-internet:permission".into(),
                source_app: BROWSER_CAPSULE_ID.into(),
                kind: "browser_internet_request".into(),
                title: say!("server.let_browser_open_websites").into(),
                body: CONSENT_TEXT.into(),
                severity: "attention".into(),
                read: false,
                created_at: *at,
                // With shared browsing there is a second answer. Only Inbox
                // has both.
                asked_in: shared_at.is_none().then_some(BROWSER_CAPSULE_ID),
                action_ref: Some(HomeNotificationActionSummary {
                    app: INBOX_CAPSULE_ID.into(),
                    action_id: format!("browser-internet-allow:{request_id}"),
                }),
                secondary_action_ref: shared_at.map(|_| HomeNotificationActionSummary {
                    app: INBOX_CAPSULE_ID.into(),
                    action_id: SHARED_OFF.into(),
                }),
                ..Default::default()
            });
        }
        Consent::Granted {
            at,
            token_id,
            owner,
            ..
        } => (
            *at,
            // Inbox adds the date of the answer to the last sentence.
            match check_for_words(state, token_id, owner).await {
                Ok(()) => say!("server.browser_can_open_websites_allowed_with_your"),
                Err(error) if error.is::<crate::saved_permission::UpdateFinishing>() => {
                    say!("server.browser_opens_websites_again_when_the_update_3")
                }
                Err(_) => say!("server.browser_cannot_open_websites_because_this"),
            },
            format!("browser-internet-turn-off:{token_id}"),
        ),
        Consent::Refused { at, .. } => (
            *at,
            say!("server.browser_cannot_open_websites_not_allowed"),
            "browser-internet-request".into(),
        ),
        Consent::Revoked {
            at,
            token_id,
            by_principal_id,
        } => {
            let action_id = if state
                .browser_internet
                .activity
                .try_lock()
                .map_or(true, |activity| activity.stop_pending())
            {
                match token_id {
                    Some(token_id) => format!("browser-internet-turn-off:{token_id}"),
                    None => SHARED_OFF_RETRY.into(),
                }
            } else {
                "browser-internet-request".into()
            };
            let body = if by_principal_id == ENDED {
                say!("server.browser_cannot_open_websites_the_permission")
            } else {
                say!("server.browser_cannot_open_websites_turned_off")
            };
            (*at, body, action_id)
        }
    };
    Some(decision(at, body, action_id))
}

fn decision(at: u64, body: &str, action_id: String) -> HomeNotificationEntrySummary {
    HomeNotificationEntrySummary {
        requesting_origin: None,
        id: "browser-internet:permission".into(),
        source_app: BROWSER_CAPSULE_ID.into(),
        kind: "browser_internet_decision".into(),
        title: if action_id == SHARED_OFF {
            say!("server.shared_browser_exit").into()
        } else {
            say!("server.browser_access").into()
        },
        body: body.into(),
        severity: "info".into(),
        read: true,
        created_at: at,
        action_ref: Some(HomeNotificationActionSummary {
            app: INBOX_CAPSULE_ID.into(),
            action_id,
        }),
        ..Default::default()
    }
}

/// What the words say about a given permission. It makes the checks of `effect`, saves nothing
/// and records nothing; `effect` decides about access.
async fn check_for_words(
    state: &GatewayState,
    token_id: &str,
    owner: &InternetOwner,
) -> anyhow::Result<()> {
    owner.validate(&state.data_dir)?;
    let manager = state.browser_internet.capability_manager()?;
    let encoded: String = read_json(&state.data_dir.join(TOKEN))?
        .ok_or_else(|| anyhow::anyhow!("Browser internet capability is missing"))?;
    let token = CapabilityToken::from_base64(&encoded).map_err(anyhow::Error::msg)?;
    // A token of the earlier form is renewed whatever id the record has.
    anyhow::ensure!(
        token.version() == 1 || token.id().to_string() == token_id,
        "Browser internet grant has changed"
    );
    crate::saved_permission::check_for_words(
        &state.data_dir,
        &manager,
        &token,
        &owner.principal_id,
        Action::Execute,
        &ResourceId::new(RESOURCE),
    )
    .await
}

/// The saved token and a current one for it, when it has the earlier form or is from ahead of
/// the clock and its owner may still give it. The two files can disagree after a stop between
/// them, so the ids are not compared here: the token itself names the person and what it allows.
async fn renew(
    state: &GatewayState,
    owner: &InternetOwner,
) -> anyhow::Result<Option<(CapabilityToken, CapabilityToken)>> {
    let Some(manager) = state.browser_internet.manager.as_ref() else {
        return Ok(None);
    };
    let Ok(Some(encoded)) = read_json::<String>(&state.data_dir.join(TOKEN)) else {
        return Ok(None);
    };
    let Ok(token) = CapabilityToken::from_base64(&encoded) else {
        return Ok(None);
    };
    if owner.validate(&state.data_dir).is_err() {
        return Ok(None);
    }
    Ok(crate::saved_permission::renew(
        &state.data_dir,
        manager,
        &token,
        &owner.principal_id,
        Action::Execute,
        &ResourceId::new(RESOURCE),
    )
    .await?
    .map(|renewed| (token, renewed)))
}

pub(super) async fn effect_for_authority(
    state: &GatewayState,
    authority: &RuntimeWalletAuthority,
    request_missing: bool,
) -> anyhow::Result<BrowserInternetEffect> {
    effect(
        state,
        &authority.home_launch_context(),
        authority.verified_context().actor(),
        authority.verified_context().launch_id(),
        request_missing,
    )
    .await
}

pub(super) async fn effect(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
    actor: &str,
    launch: &str,
    request_missing: bool,
) -> anyhow::Result<BrowserInternetEffect> {
    anyhow::ensure!(
        actor == BROWSER_CAPSULE_ID && !launch.is_empty(),
        "Browser launch authority is required"
    );
    let mut activity = state.browser_internet.activity.lock().await;
    let mut record = load(&state.data_dir)?;
    if request_missing
        && (record.is_none()
            || matches!(&record, Some(Consent::Requested {expires_at,..}) if *expires_at <= now_ts()))
    {
        let pending = requested();
        save(&state.data_dir, &pending)?;
        record = Some(pending);
    }
    let Some(Consent::Granted {
        request_id,
        mut token_id,
        owner,
        at,
    }) = record
    else {
        anyhow::bail!("Browser needs permission for web access");
    };
    if crate::right_uses::ended(&state.data_dir, RESOURCE, now_ts()) {
        stop_browser(state, &mut activity, Some(&token_id), Some(ENDED)).await?;
        anyhow::bail!("Browser needs permission for web access");
    }
    if let Some((replaced, renewed)) = renew(state, &owner).await? {
        token_id = renewed.id().to_string();
        let record = Consent::Granted {
            request_id,
            token_id: token_id.clone(),
            owner: owner.clone(),
            at,
        };
        // The record first: until the token follows, the next read renews again.
        save(&state.data_dir, &record)?;
        save_token(&state.data_dir, &renewed)?;
        if let Some(manager) = &state.browser_internet.manager {
            crate::saved_permission::retire(manager, &replaced).await;
        }
    }
    let checked = async {
        owner.validate(&state.data_dir)?;
        let manager = state
            .browser_internet
            .manager
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("Runtime internet authority is unavailable"))?;
        let encoded: String = read_json(&state.data_dir.join(TOKEN))?
            .ok_or_else(|| anyhow::anyhow!("Browser internet capability is missing"))?;
        let token = CapabilityToken::from_base64(&encoded).map_err(anyhow::Error::msg)?;
        anyhow::ensure!(
            token.id().to_string() == token_id,
            "Browser internet grant has changed"
        );
        manager
            .validate(
                &token,
                &owner.principal_id,
                Action::Execute,
                &ResourceId::new(RESOURCE),
                None,
            )
            .await?;
        Ok::<_, anyhow::Error>((manager.clone(), token))
    }
    .await;
    let (manager, token) = match checked {
        Ok(valid) => valid,
        Err(error) => {
            stop_browser(state, &mut activity, Some(&token_id), Some(ENDED)).await?;
            return Err(error);
        }
    };
    anyhow::ensure!(
        read_json::<serde_json::Value>(&ended_path(&state.data_dir, launch))?.is_none(),
        say!("server.this_browser_instance_has_ended")
    );
    let live = &mut activity.live;
    if live.as_ref().is_none_or(|live| live.token_id != token_id) {
        if let Some(old) = live.as_ref() {
            retire_generation(old).await?;
        }
        let data = state.data_dir.clone();
        let expected = token_id.clone();
        let fence = DispatchFence::new(move || match load(&data).map_err(|e| e.to_string())? {
            Some(Consent::Granted {
                token_id, owner, ..
            }) if token_id == expected => owner.validate(&data).map_err(|e| e.to_string()),
            _ => Err(say!("server.browser_internet_access_has_stopped").into()),
        });
        let principal = owner.principal_id.clone();
        let fence = fence.with_async_check(move || {
            let manager = manager.clone();
            let token = token.clone();
            let principal = principal.clone();
            Box::pin(async move {
                manager
                    .validate(
                        &token,
                        &principal,
                        Action::Execute,
                        &ResourceId::new(RESOURCE),
                        None,
                    )
                    .await
                    .map_err(|error| error.to_string())
            })
        });
        *live = Some(Generation {
            token_id,
            fence,
            instances: BTreeMap::new(),
        });
    }
    let live = live.as_mut().unwrap();
    live.instances.retain(|_, instance| {
        let active = crate::api::gateway::ensure_live_session_grant(
            &state.data_dir,
            &instance.session_id,
            &instance.principal_id,
            &instance.grant_id,
            instance.proof_binding_id.as_deref(),
        )
        .is_ok();
        if !active {
            instance.cancel.send_replace(true);
        }
        (active && !*instance.cancel.borrow()) || *instance.copies.borrow() > 0
    });
    anyhow::ensure!(
        live.instances.contains_key(launch)
            || live
                .instances
                .values()
                .filter(|instance| instance.principal_id == context.principal_id())
                .count()
                < 256,
        "Close an existing Browser instance before opening another"
    );
    let instance = live
        .instances
        .entry(launch.into())
        .or_insert_with(|| Instance {
            principal_id: context.principal_id().to_string(),
            session_id: context.session_id.clone(),
            grant_id: context.grant_id().to_string(),
            proof_binding_id: context.proof_binding_id().map(ToString::to_string),
            cancel: watch::channel(false).0,
            copies: Arc::new(watch::channel(0).0),
        });
    anyhow::ensure!(
        instance.principal_id == context.principal_id()
            && instance.session_id == context.session_id
            && !*instance.cancel.borrow(),
        "Browser instance authority has ended"
    );
    let cancelled = instance.cancel.subscribe();
    let stopped = cancelled.clone();
    let data = state.data_dir.clone();
    let session = context.session_id.clone();
    let principal = context.principal_id().to_string();
    let grant_id = context.grant_id().to_string();
    let proof = context.proof_binding_id().map(ToString::to_string);
    let path = ended_path(&data, launch);
    let fence = live.fence.narrow(move || {
        if *stopped.borrow()
            || read_json::<serde_json::Value>(&path)
                .map_err(|e| e.to_string())?
                .is_some()
        {
            return Err(say!("server.this_browser_instance_has_ended").into());
        }
        crate::api::gateway::ensure_live_session_grant(
            &data,
            &session,
            &principal,
            &grant_id,
            proof.as_deref(),
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    });
    crate::right_uses::note(&state.data_dir, RESOURCE, now_ts());
    Ok(BrowserInternetEffect {
        fence,
        cancelled,
        #[cfg(unix)]
        copies: instance.copies.clone(),
    })
}

pub(crate) async fn cancel_session_instances(state: &GatewayState, session_id: &str) {
    cancel_matching_instances(state, None, Some(session_id), false).await;
}

pub(crate) async fn cancel_principal_instances(state: &GatewayState, principal_id: &str) {
    cancel_matching_instances(state, Some(principal_id), None, false).await;
}

pub(crate) async fn cancel_ended_principal_instances(state: &GatewayState, principal_id: &str) {
    cancel_matching_instances(state, Some(principal_id), None, true).await;
}

async fn cancel_matching_instances(
    state: &GatewayState,
    principal_id: Option<&str>,
    session_id: Option<&str>,
    ended_only: bool,
) {
    let activity = state.browser_internet.activity.lock().await;
    let Some(live) = activity.live.as_ref() else {
        return;
    };
    for instance in live.instances.values() {
        if principal_id.is_none_or(|principal| instance.principal_id == principal)
            && session_id.is_none_or(|session| instance.session_id == session)
            && (!ended_only
                || crate::api::gateway::ensure_live_session_grant(
                    &state.data_dir,
                    &instance.session_id,
                    &instance.principal_id,
                    &instance.grant_id,
                    instance.proof_binding_id.as_deref(),
                )
                .is_err())
        {
            instance.cancel.send_replace(true);
        }
    }
}

pub(super) async fn end_instance(state: &GatewayState, launch: &str) -> anyhow::Result<()> {
    let mut activity = state.browser_internet.activity.lock().await;
    crate::auth::atomic_write(
        &ended_path(&state.data_dir, launch),
        &serde_json::to_vec(&serde_json::json!({"launch_id":launch,"ended_at":now_ts()}))?,
    )?;
    if let Some(generation) = activity.live.as_mut() {
        if let Some(instance) = generation.instances.get(launch) {
            instance.cancel.send_replace(true);
        }
        let barrier = tokio::time::timeout(Duration::from_secs(2), generation.fence.barrier())
            .await
            .map_err(|_| anyhow::anyhow!("Browser provider dispatch is still stopping"))?;
        drop(barrier);
        if let Some(instance) = generation.instances.get(launch) {
            drain_instance(instance).await?;
        }
        generation.instances.remove(launch);
    }
    Ok(())
}

/// Only an owner can ask for Browser, so anybody else reads whom to ask.
#[derive(Debug)]
struct AskTheOwner;
impl std::fmt::Display for AskTheOwner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(say!("server.ask_the_owner_of_this_home_to_allow_browser"))
    }
}

pub(super) fn refusal(error: anyhow::Error) -> Response {
    tracing::debug!(%error, "Browser internet operation refused");
    let (code, message) = if error.is::<AskTheOwner>() {
        ("browser_internet_owner_required", AskTheOwner.to_string())
    } else {
        (
            "browser_internet_grant_required",
            say!("server.browser_needs_permission_to_use_this").into(),
        )
    };
    (StatusCode::FORBIDDEN, Json(serde_json::json!({
        "schema":"elastos.browser.open-error/v1", "ok":false, "code":code, "http_status":403,
        "message":message,
        "outcome":{"schema":"elastos.browser.open-outcome/v1","state":"terminal_pre_effect_failure","effects":{"page_acquired":false,"vm_acquired":false,"stream_acquired":false}}
    }))).into_response()
}

pub(super) async fn summary(State(state): State<GatewayState>, headers: HeaderMap) -> Response {
    let authority = match require_runtime_wallet_authority(
        &state.data_dir,
        &headers,
        &[BROWSER_CAPSULE_ID, INBOX_CAPSULE_ID],
    ) {
        Ok(authority) => authority,
        Err(error) => return refusal(error),
    };
    // Reads, including restored windows and polls, cannot create or renew a request.
    // Explicit Browser actions use the existing owner-checked request action.
    match load(&state.data_dir) {
        Ok(record) => {
            let mut value = public_record(record.as_ref());
            if matches!(record, Some(Consent::Revoked { .. })) {
                let activity = state.browser_internet.activity.lock().await;
                value["stop_pending"] = serde_json::json!(activity.stop_pending());
            }
            // Inbox shows the request to owners only.
            if ensure_admin_context(&state.data_dir, &authority.home_launch_context()).is_err() {
                value["ask_owner"] = serde_json::json!(true);
            }
            Json(value).into_response()
        }
        Err(error) => refusal(error),
    }
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct InternetAction {
    action: String,
    #[serde(default)]
    step_up_token: Option<String>,
}
pub(super) async fn action(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Json(input): Json<InternetAction>,
) -> Response {
    let stopping = matches!(input.action.as_str(), "revoke" | "end");
    match action_inner(&state, &headers, input).await {
        Ok(value) => Json(value).into_response(),
        Err(error) if stopping => {
            tracing::warn!(%error, "Browser internet Stop is incomplete");
            (StatusCode::CONFLICT, Json(serde_json::json!({"status":"stop_incomplete","message":say!("server.stop_was_not_confirmed_try_again")}))).into_response()
        }
        Err(error) => refusal(error),
    }
}
async fn action_inner(
    state: &GatewayState,
    headers: &HeaderMap,
    input: InternetAction,
) -> anyhow::Result<serde_json::Value> {
    let launch = require_home_launch_token_binding(
        &state.data_dir,
        headers,
        &[BROWSER_CAPSULE_ID, INBOX_CAPSULE_ID],
    )?;
    if input.action == "end" {
        // The executable actor identifies the frame, including when Home owns
        // the projection's authority. End only the validated token's launch.
        anyhow::ensure!(
            launch.launch_context.executable_actor == BROWSER_CAPSULE_ID,
            "Browser launch required"
        );
        end_instance(state, &launch.launch_id).await?;
        return Ok(serde_json::json!({"status":"ended"}));
    }
    ensure_admin_context(&state.data_dir, &launch.context)
        .map_err(|error| error.context(AskTheOwner))?;
    if input.action == "request" {
        ask_again(state, &launch.context).await?;
        return Ok(public_record(load(&state.data_dir)?.as_ref()));
    }
    ensure_admin_context(&state.data_dir, &launch.context)?;
    anyhow::ensure!(input.action == "revoke", "Invalid Browser internet action");
    anyhow::ensure!(
        launch.launch_context.executable_actor == INBOX_CAPSULE_ID,
        say!("server.open_inbox_from_home_then_try_again")
    );
    revoke(state, &launch, None, input.step_up_token.as_deref()).await
}

/// Leaves one open request in the place of a permission that ended or was
/// refused. One that is open or allowed stays as it is.
pub(super) async fn ask_again(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
) -> anyhow::Result<()> {
    ensure_admin_context(&state.data_dir, context)?;
    let activity = state.browser_internet.activity.lock().await;
    let record = load(&state.data_dir)?;
    anyhow::ensure!(
        !matches!(&record, Some(Consent::Revoked { .. })) || !activity.stop_pending(),
        "Finish stopping Browser internet before requesting it again"
    );
    if !matches!(&record, Some(Consent::Granted { .. }))
        && !matches!(&record,Some(Consent::Requested {expires_at,..}) if *expires_at > now_ts())
    {
        // Preserve an older Home's only Off record before replacing it
        // with a request. Only a completed Allow can reopen the Exit.
        if matches!(record, Some(Consent::Revoked { .. })) {
            crate::carrier::commit_browser_exit(&state.data_dir, false, || {
                save(&state.data_dir, &requested())
            })
            .await?;
        } else {
            save(&state.data_dir, &requested())?;
        }
    }
    Ok(())
}
/// What the page "Who may do what" shows of Browser: the id of the permission,
/// what Browser does with it, and the request that the passkey signs to end it,
/// when ending it needs one.
pub(super) struct Standing {
    pub(super) id: String,
    pub(super) says: &'static str,
    pub(super) step_up_request: Option<serde_json::Value>,
}

pub(super) async fn standing(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
) -> anyhow::Result<Option<Standing>> {
    // The card says nothing when Home cannot read this. So it is read first.
    let record = load(&state.data_dir)?;
    let Some(card) = notification(state, context).await else {
        return Ok(None);
    };
    let actions = [card.action_ref, card.secondary_action_ref];
    let id = actions.into_iter().flatten().find_map(|action| {
        let id = action
            .action_id
            .strip_prefix("browser-internet-turn-off:")?;
        Some(id.to_owned())
    });
    let Some(id) = id else {
        return Ok(None);
    };
    let says = match &record {
        Some(Consent::Granted { .. }) => say!("server.opens_websites"),
        Some(Consent::Revoked { .. }) => say!("server.is_turned_off_and_has_not_closed_everything"),
        _ => say!("server.opens_websites_for_the_contacts_you_allowed"),
    };
    Ok(Some(Standing {
        id,
        says,
        step_up_request: record
            .as_ref()
            .and_then(|record| revoke_request(record).ok()),
    }))
}

/// Ends the permission `id` from System's page "Who may do what", with the
/// checks that ending it in Inbox has.
pub(super) async fn turn_off(
    state: &GatewayState,
    launch: &RequiredHomeLaunchToken,
    id: &str,
    step_up_token: Option<&str>,
) -> anyhow::Result<()> {
    revoke(state, launch, Some(id), step_up_token).await?;
    Ok(())
}

async fn revoke(
    state: &GatewayState,
    launch: &RequiredHomeLaunchToken,
    expected_id: Option<&str>,
    step_up_token: Option<&str>,
) -> anyhow::Result<serde_json::Value> {
    let actor = launch.launch_context.executable_actor.as_str();
    anyhow::ensure!(
        [INBOX_CAPSULE_ID, SYSTEM_CAPSULE_ID].contains(&actor),
        say!("server.open_inbox_from_home_then_try_again")
    );
    ensure_admin_context(&state.data_dir, &launch.context)?;
    let mut activity = state.browser_internet.activity.lock().await;
    let record = load(&state.data_dir)?;
    let stored_id = match &record {
        Some(Consent::Granted { token_id, .. }) => Some(token_id.as_str()),
        Some(Consent::Revoked { token_id, .. }) => token_id.as_deref(),
        None | Some(Consent::Refused { .. } | Consent::Requested { .. }) => None,
    };
    let shared_retry = SHARED_OFF_RETRY
        .strip_prefix("browser-internet-turn-off:")
        .unwrap_or(SHARED_OFF_RETRY);
    anyhow::ensure!(
        expected_id.is_none_or(|id| {
            id == stored_id.unwrap_or("shared") || (stored_id.is_none() && id == shared_retry)
        }),
        "Browser internet grant has changed"
    );
    if let Some(granted @ Consent::Granted { .. }) = &record {
        consume_passkey_step_up_token(
            &state.data_dir,
            step_up_token.unwrap_or_default(),
            launch,
            180,
            REVOKE_OPERATION,
            &revoke_request(granted)?,
        )?;
    }
    let revoker =
        (!matches!(record, Some(Consent::Revoked { .. }))).then(|| launch.context.principal_id());
    stop_browser(state, &mut activity, stored_id, revoker).await
}

async fn stop_browser(
    state: &GatewayState,
    activity: &mut BrowserActivity,
    token_id: Option<&str>,
    revoker: Option<&str>,
) -> anyhow::Result<serde_json::Value> {
    activity.exit_drain = crate::carrier::commit_browser_exit(&state.data_dir, false, || {
        if let Some(principal_id) = revoker {
            save(
                &state.data_dir,
                &Consent::Revoked {
                    token_id: token_id.map(str::to_owned),
                    by_principal_id: principal_id.to_string(),
                    at: now_ts(),
                },
            )?;
        }
        anyhow::ensure!(
            matches!(
                load(&state.data_dir)?,
                Some(Consent::Revoked { token_id: stored, .. }) if stored.as_deref() == token_id
            ),
            "Browser internet Stop could not be read back"
        );
        Ok(())
    })
    .await?;
    let mut ended: Vec<String> = Vec::new();
    if let Some(generation) = activity.live.as_ref() {
        retire_generation(generation).await?;
        ended.extend(generation.instances.keys().cloned());
    }
    let token_retired = token_id.is_some()
        && crate::auth::atomic_write(&state.data_dir.join(TOKEN), b"null").is_ok();
    let persisted = match (state.browser_internet.manager.as_ref(), token_id) {
        (Some(manager), Some(token_id)) => manager
            .revoke(
                elastos_runtime::capability::token::TokenId::from_hex(token_id)
                    .map_err(anyhow::Error::msg)?,
                "Browser internet stopped",
            )
            .await
            .is_ok(),
        _ => false,
    };
    if let Some(drain) = &activity.exit_drain {
        drain.wait().await?;
    }
    activity.exit_drain = None;
    activity.live = None;
    Ok(
        serde_json::json!({"status":"revoked","revoke_list":if persisted {"persisted"} else {"not_persisted"},"ended_launches":ended,"token_retired":token_retired}),
    )
}

#[test]
fn browser_exit_revoked_token_round_trips_and_reads_older_records() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path();
    let path = data.join(RECORD);
    for (raw, expected) in [
        (serde_json::Value::Null, None),
        (serde_json::json!(""), None),
        (serde_json::json!("old-token"), Some("old-token")),
    ] {
        let record =
            serde_json::json!({"status":"revoked","token_id":raw,"by_principal_id":"owner","at":1});
        std::fs::write(&path, record.to_string()).unwrap();
        let consent = load(data).unwrap().unwrap();
        save(data, &consent).unwrap();
        let disk: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(disk["token_id"], expected.unwrap_or_default());
        for value in [consent, load(data).unwrap().unwrap()] {
            let Consent::Revoked { token_id, .. } = value else {
                panic!("expected Off")
            };
            assert_eq!(token_id.as_deref(), expected);
        }
    }
}

#[cfg(all(test, unix))]
#[tokio::test]
async fn ns1_saved_browser_grant_survives_upgrade_and_dispatch() {
    use super::gateway_tests::cs_child_saves::{parent_person, ParentPerson};
    let person = parent_person(BROWSER_CAPSULE_ID);
    let data = person.parent.path();
    let ctx = &person.on_parent.context;
    let mut state = ParentPerson::state_on(data);
    state.browser_internet =
        granted_fixture(data, ctx.principal_id(), ctx.proof_binding_id().unwrap());
    let manager = state.browser_internet.capability_manager().unwrap();
    let token = manager.grant(
        ctx.principal_id(),
        ResourceId::new("elastos://browser/internet"),
        Action::Execute,
        TokenConstraints::default(),
        None,
    );
    let encoded = serde_json::to_vec(&token.to_base64().unwrap()).unwrap();
    crate::auth::atomic_write(&data.join(TOKEN), &encoded).unwrap();
    let mut record = load(data).unwrap().unwrap();
    let Consent::Granted { token_id, .. } = &mut record else {
        panic!("expected a grant")
    };
    *token_id = token.id().to_string();
    save(data, &record).unwrap();
    let before = std::fs::read(data.join(RECORD)).unwrap();
    assert_eq!(RESOURCE, "localhost://browser/internet");
    let access = effect(&state, ctx, BROWSER_CAPSULE_ID, "upgrade", false)
        .await
        .unwrap();
    drop(access.fence.enter().await.unwrap());
    assert_eq!(std::fs::read(data.join(RECORD)).unwrap(), before);
    assert_eq!(std::fs::read(data.join(TOKEN)).unwrap(), encoded);
    end_instance(&state, "upgrade").await.unwrap();
    assert_eq!(
        access.fence.enter().await.unwrap_err(),
        "This Browser instance has ended"
    );
}
