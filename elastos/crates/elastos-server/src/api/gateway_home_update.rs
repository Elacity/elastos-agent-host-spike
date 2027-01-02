//! System owners choose an update channel or queue one exact signed update.

use super::*;

const UPDATE_OPERATION: &str = "system.update.apply";
const CHANNEL_OPERATION: &str = "system.source.switch-channel";
const CHECK_CACHE_SECONDS: u64 = 30;
/// A System window that stays open asks its status every few seconds. It keeps
/// an answer of the update server this long, so that it does not ask the server
/// 120 times an hour. Whoever opens System gets an answer of the last 30 s.
const OPEN_WINDOW_CACHE_SECONDS: u64 = 10 * 60;
/// Reads that follow each other this closely come from one open window. A page
/// out of sight asks every 30 s, and a browser can stretch that to a minute.
/// A window that was closed no longer counts.
const SAME_WINDOW_SECONDS: u64 = 90;

pub(in crate::api) use windows::home_unlocked;
pub(in crate::api) use windows::in_system_run;
pub(super) use windows::{system_run_shown, system_window_closed};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SystemSourceChannelRequest {
    source_name: String,
    channel: String,
    step_up_token: String,
}

pub(super) async fn system_source_switch_channel(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Json(input): Json<SystemSourceChannelRequest>,
) -> Response {
    let launch =
        match require_home_launch_token_binding(&state.data_dir, &headers, &[SYSTEM_CAPSULE_ID]) {
            Ok(launch) => launch,
            Err(_) => {
                return (
                    StatusCode::UNAUTHORIZED,
                    Json(serde_json::json!({
                        "error":say!("server.open_system_from_home_and_sign_in_again")
                    })),
                )
                    .into_response()
            }
        };
    if require_admin_signin_principal(&state.data_dir, &launch.context).is_err() {
        return (
            StatusCode::FORBIDDEN,
            Json(serde_json::json!({
                "error":say!("server.ask_an_admin_of_this_home_to_choose_the")
            })),
        )
            .into_response();
    }
    if crate::sources::validate_update_channel(&input.channel).is_err()
        || input.source_name.is_empty()
        || input.source_name.len() > 512
        || input.source_name.chars().any(char::is_control)
    {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({
                "error":say!("server.choose_a_configured_source_and_a_supported")
            })),
        )
            .into_response();
    }
    let intent = serde_json::json!({"source_name":input.source_name, "channel":input.channel});
    if consume_passkey_step_up_token(
        &state.data_dir,
        &input.step_up_token,
        &launch,
        180,
        CHANNEL_OPERATION,
        &intent,
    )
    .is_err()
    {
        return (
            StatusCode::FORBIDDEN,
            Json(serde_json::json!({
                "error":say!("server.verify_your_passkey_again_to_change_the")
            })),
        )
            .into_response();
    }
    match crate::sources::switch_source_channel(
        &state.data_dir,
        Some(&input.source_name),
        &input.channel,
        crate::sources::source_discovery_uri,
    ) {
        Ok(source) => Json(serde_json::json!({
            "source_name":source.name, "channel":source.channel,
            "installed_version":source.installed_version,
        }))
        .into_response(),
        Err(_) => (
            StatusCode::CONFLICT,
            Json(serde_json::json!({
                "error":say!("server.the_update_channel_could_not_be_saved_wait")
            })),
        )
            .into_response(),
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SystemUpdateApplyRequest {
    action: String,
    request_id: String,
    source_name: String,
    channel: String,
    publisher_did: String,
    current_version: String,
    new_version: String,
    head_cid: String,
    release_cid: String,
    step_up_token: String,
}

impl SystemUpdateApplyRequest {
    fn intent(&self) -> serde_json::Value {
        serde_json::json!({
            "action":self.action,
            "request_id":self.request_id,
            "source_name":self.source_name,
            "channel":self.channel,
            "publisher_did":self.publisher_did,
            "current_version":self.current_version,
            "new_version":self.new_version,
            "head_cid":self.head_cid,
            "release_cid":self.release_cid,
        })
    }

    fn request(&self) -> anyhow::Result<crate::update_controller::UpdateRequest> {
        anyhow::ensure!(self.action == "apply", "unsupported Home update action");
        anyhow::ensure!(
            self.request_id.len() == 32
                && self.request_id.bytes().all(|byte| byte.is_ascii_hexdigit()),
            "invalid Home update request identity"
        );
        for text in [
            &self.source_name,
            &self.channel,
            &self.publisher_did,
            &self.current_version,
            &self.new_version,
            &self.head_cid,
            &self.release_cid,
        ] {
            anyhow::ensure!(
                !text.is_empty() && text.len() <= 512 && !text.chars().any(char::is_control),
                "invalid Home update choice"
            );
        }
        Ok(crate::update_controller::UpdateRequest {
            id: self.request_id.clone(),
            source_name: self.source_name.clone(),
            channel: self.channel.clone(),
            publisher_did: self.publisher_did.clone(),
            current_version: self.current_version.clone(),
            new_version: self.new_version.clone(),
            head_cid: self.head_cid.clone(),
            release_cid: self.release_cid.clone(),
        })
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct UpdateCheckKey {
    pub(super) data_dir: std::path::PathBuf,
    pub(super) source_policy_sha256: String,
}

struct CachedCheck {
    key: UpdateCheckKey,
    completed_at: std::time::Instant,
    check: Option<crate::operator_control::OperatorUpdateCheck>,
    unavailable: bool,
    observed_at: u64,
}

struct RunningCheck {
    key: UpdateCheckKey,
    task: tokio::task::JoinHandle<CachedCheck>,
    finished: tokio::sync::watch::Receiver<()>,
}

pub(super) enum UpdateCheckSnapshot {
    Checking,
    Completed(Option<Box<crate::operator_control::OperatorUpdateCheck>>),
}

pub(super) enum CheckOutcome {
    Confirmed(Box<crate::operator_control::OperatorUpdateCheck>),
    Unavailable,
    Rejected,
}

impl From<Option<crate::operator_control::OperatorUpdateCheck>> for CheckOutcome {
    fn from(check: Option<crate::operator_control::OperatorUpdateCheck>) -> Self {
        check
            .map(|check| Self::Confirmed(Box::new(check)))
            .unwrap_or(Self::Rejected)
    }
}

#[derive(Clone)]
pub(super) struct ConfirmedOffer {
    key: UpdateCheckKey,
    pub(super) check: crate::operator_control::OperatorUpdateCheck,
    pub(super) observed_at: u64,
}

#[derive(Default)]
pub(super) struct UpdateCheckCache {
    completed: Option<CachedCheck>,
    last_read: Option<(std::time::Instant, u64)>,
    windows: windows::SystemWindows,
    /// The answer was there, or on its way, before System was opened anew. It is
    /// kept only as long as for a new opening.
    inherited: bool,
    running: Option<RunningCheck>,
    confirmed: Option<ConfirmedOffer>,
    first_seen: std::collections::BTreeMap<String, u64>,
}

/// Whether `then` is less than `seconds` ago. The time that Home counts stands
/// still while the computer sleeps, and its clock can be put back: something is
/// recent only by both.
fn is_recent(
    then: (std::time::Instant, u64),
    now: (std::time::Instant, u64),
    seconds: u64,
) -> bool {
    now.0.saturating_duration_since(then.0) < Duration::from_secs(seconds)
        && now.1.checked_sub(then.1).is_some_and(|age| age < seconds)
}

impl UpdateCheckCache {
    #[cfg(test)]
    pub(super) fn expire_response(&mut self) {
        if let Some(completed) = &mut self.completed {
            completed.completed_at -= std::time::Duration::from_secs(CHECK_CACHE_SECONDS);
        }
        // As for somebody who opens System now.
        self.last_read = None;
        self.windows.clear();
    }

    /// A request only joins a task which has already finished. Policy changes
    /// keep the current worker until it drains, then admit one new worker.
    #[cfg(test)]
    pub(super) async fn read<F, O>(
        &mut self,
        key: UpdateCheckKey,
        now: std::time::Instant,
        work: impl FnOnce() -> F,
    ) -> UpdateCheckSnapshot
    where
        F: std::future::Future<Output = O> + Send + 'static,
        O: Into<CheckOutcome> + Send + 'static,
    {
        self.read_by(windows::Asking::Unnamed, key, now, work).await
    }

    async fn read_by<F, O>(
        &mut self,
        asking: windows::Asking<'_>,
        key: UpdateCheckKey,
        now: std::time::Instant,
        work: impl FnOnce() -> F,
    ) -> UpdateCheckSnapshot
    where
        F: std::future::Future<Output = O> + Send + 'static,
        O: Into<CheckOutcome> + Send + 'static,
    {
        self.collect_finished(now).await;
        self.reconcile_key(&key);
        let now = (now, gateway_update_notice::now_secs());
        let same_window = self.same_window(asking, now);
        if !same_window && !matches!(asking, windows::Asking::Home) {
            self.inherited = self.completed.is_some() || self.running.is_some();
        }
        if let Some(completed) = self.completed.as_ref().filter(|completed| {
            // No answer is not kept longer: the server may be there again.
            let kept = match completed.check.is_some() && same_window && !self.inherited {
                true => OPEN_WINDOW_CACHE_SECONDS,
                false => CHECK_CACHE_SECONDS,
            };
            let answered = (completed.completed_at, completed.observed_at);
            completed.key == key && is_recent(answered, now, kept)
        }) {
            return UpdateCheckSnapshot::Completed(completed.check.clone().map(Box::new));
        }
        if self.running.is_none() {
            self.inherited = false;
            let task_key = key.clone();
            let check = work();
            let (completion, finished) = tokio::sync::watch::channel(());
            self.running = Some(RunningCheck {
                key,
                finished,
                task: tokio::spawn(async move {
                    // Closing the channel wakes every waiter, including on panic or abort.
                    let _completion = completion;
                    let outcome = check.await.into();
                    let unavailable = matches!(outcome, CheckOutcome::Unavailable);
                    let check = match outcome {
                        CheckOutcome::Confirmed(check) => Some(*check),
                        _ => None,
                    };
                    CachedCheck {
                        key: task_key,
                        completed_at: std::time::Instant::now(),
                        check,
                        unavailable,
                        observed_at: gateway_update_notice::now_secs(),
                    }
                }),
            });
        }
        UpdateCheckSnapshot::Checking
    }

    pub(super) async fn cancel_for_home(
        cache: &tokio::sync::Mutex<Self>,
        data_dir: &std::path::Path,
    ) {
        let task = {
            let mut cache = cache.lock().await;
            if cache
                .running
                .as_ref()
                .is_some_and(|running| running.key.data_dir == data_dir)
            {
                cache.running.take().map(|running| running.task)
            } else {
                None
            }
        };
        if let Some(task) = task {
            task.abort();
            let _ = task.await;
        }
    }

    async fn collect_finished(&mut self, now: std::time::Instant) {
        if self.running.as_ref().is_some_and(|running| {
            running.task.is_finished() || running.finished.has_changed().is_err()
        }) {
            let running = self.running.take().expect("finished update check is owned");
            let completed = running.task.await.unwrap_or(CachedCheck {
                key: running.key,
                completed_at: now,
                check: None,
                unavailable: false,
                observed_at: gateway_update_notice::now_secs(),
            });
            if let Some(check) = &completed.check {
                let observed_at = check
                    .release_cid
                    .as_ref()
                    .map_or(completed.observed_at, |cid| {
                        *self
                            .first_seen
                            .entry(cid.clone())
                            .or_insert(completed.observed_at)
                    });
                self.confirmed = Some(ConfirmedOffer {
                    key: completed.key.clone(),
                    check: check.clone(),
                    observed_at,
                });
            } else if !completed.unavailable {
                self.confirmed = None;
            }
            self.completed = Some(completed);
        }
    }

    fn reconcile_key(&mut self, key: &UpdateCheckKey) {
        if self
            .confirmed
            .as_ref()
            .is_some_and(|offer| offer.key != *key)
        {
            self.confirmed = None;
        }
    }

    // Await one worker outside the mutex. True means this policy completed;
    // false lets the background task recheck its switch before new admission.
    pub(super) async fn check_and_store<F, O>(
        cache: &tokio::sync::Mutex<Self>,
        key: UpdateCheckKey,
        work: impl FnOnce() -> F,
    ) -> bool
    where
        F: std::future::Future<Output = O> + Send + 'static,
        O: Into<CheckOutcome> + Send + 'static,
    {
        let (mut finished, running_key) = {
            let mut cache = cache.lock().await;
            if matches!(
                cache
                    .read_by(
                        windows::Asking::Home,
                        key.clone(),
                        std::time::Instant::now(),
                        work
                    )
                    .await,
                UpdateCheckSnapshot::Completed(_)
            ) {
                return true;
            }
            let running = cache.running.as_ref().expect("pending check has a worker");
            (running.finished.clone(), running.key.clone())
        };
        let _ = finished.changed().await;
        cache
            .lock()
            .await
            .collect_finished(std::time::Instant::now())
            .await;
        // Return admission to the background task, including after another
        // policy's worker drains. It owns the saved switch and current policy.
        running_key == key
    }

    pub(super) async fn confirmed_offer(
        &mut self,
        key: &UpdateCheckKey,
        source: &crate::sources::TrustedSource,
    ) -> Option<ConfirmedOffer> {
        self.collect_finished(std::time::Instant::now()).await;
        self.reconcile_key(key);
        if self
            .confirmed
            .as_ref()
            .is_some_and(|offer| !check_matches_source(source, &offer.check))
        {
            self.confirmed = None;
        }
        self.confirmed.clone()
    }
}

static UPDATE_CHECK: std::sync::OnceLock<std::sync::Arc<tokio::sync::Mutex<UpdateCheckCache>>> =
    std::sync::OnceLock::new();

#[cfg(test)]
type TestUpdateCheck = Box<dyn Fn() -> crate::operator_control::OperatorUpdateCheck>;

#[cfg(test)]
tokio::task_local! {
    /// Answers the check between an owner's approval and its queueing.
    pub(super) static TEST_UPDATE_CHECK: TestUpdateCheck;
    static TEST_CHECK_CACHE: std::sync::Arc<tokio::sync::Mutex<UpdateCheckCache>>;
}

// A route fixture represents a separate Home process. Its account and task
// journeys share one cache, while parallel fixtures retain their own state.
#[cfg(test)]
pub(super) async fn with_test_check_cache<T>(future: impl std::future::Future<Output = T>) -> T {
    TEST_CHECK_CACHE
        .scope(
            std::sync::Arc::new(tokio::sync::Mutex::new(UpdateCheckCache::default())),
            future,
        )
        .await
}

pub(super) fn update_check_cache() -> std::sync::Arc<tokio::sync::Mutex<UpdateCheckCache>> {
    #[cfg(test)]
    if let Ok(cache) = TEST_CHECK_CACHE.try_with(std::sync::Arc::clone) {
        return cache;
    }
    UPDATE_CHECK
        .get_or_init(|| std::sync::Arc::new(tokio::sync::Mutex::new(UpdateCheckCache::default())))
        .clone()
}

pub(super) fn source_policy_sha256(
    config: &crate::sources::TrustedSourcesConfig,
) -> Option<String> {
    Some(hex::encode(Sha256::digest(
        serde_json::to_vec(config).ok()?,
    )))
}

pub(super) async fn check_current_policy(
    data_dir: std::path::PathBuf,
    policy_sha256: String,
    source: crate::sources::TrustedSource,
) -> CheckOutcome {
    let policy_matches = || {
        crate::sources::load_trusted_sources(&data_dir)
            .ok()
            .and_then(|config| source_policy_sha256(&config))
            .is_some_and(|current| current == policy_sha256)
    };
    if !policy_matches() {
        return CheckOutcome::Rejected;
    }
    let result = crate::operator_control::gather_local_update_check(&data_dir).await;
    if !policy_matches() {
        return CheckOutcome::Rejected;
    }
    checked_outcome(&source, result)
}

pub(super) fn checked_outcome(
    source: &crate::sources::TrustedSource,
    result: anyhow::Result<crate::operator_control::OperatorUpdateCheck>,
) -> CheckOutcome {
    match result {
        Ok(check) if check_matches_source(source, &check) => {
            CheckOutcome::Confirmed(Box::new(check))
        }
        Err(error) if error.is::<crate::update::UpdateSourceUnavailable>() => {
            CheckOutcome::Unavailable
        }
        _ => CheckOutcome::Rejected,
    }
}

pub(super) fn check_matches_source(
    source: &crate::sources::TrustedSource,
    check: &crate::operator_control::OperatorUpdateCheck,
) -> bool {
    // The offer carries its signed channel; the source's policy admits it.
    check.source_name == source.name
        && crate::update::verify_source_channel(source, &check.channel).is_ok()
        && check.current_version == source.installed_version
        && source.publisher_dids.contains(&check.publisher_did)
}

/// The System summary, with the moment at which its question came.
pub(super) async fn system_summary_asked(
    state: State<GatewayState>,
    headers: HeaderMap,
) -> Response {
    windows::asked_at(std::time::Instant::now(), system_summary(state, headers)).await
}

pub(super) async fn system_runtime_update_summary(
    data_dir: &std::path::Path,
    context: &HomeLaunchTokenContext,
    authority: &RuntimeWalletAuthority,
) -> Option<serde_json::Value> {
    let cache = update_check_cache();
    let summary =
        system_runtime_update_summary_with_cache(data_dir, context, &cache, check_current_policy);
    windows::in_system_page(authority.verified_context().launch_id(), summary).await
}

pub(super) async fn system_runtime_update_summary_with_cache<F, O>(
    data_dir: &std::path::Path,
    context: &HomeLaunchTokenContext,
    cache: &tokio::sync::Mutex<UpdateCheckCache>,
    work: impl FnOnce(std::path::PathBuf, String, crate::sources::TrustedSource) -> F,
) -> Option<serde_json::Value>
where
    F: std::future::Future<Output = O> + Send + 'static,
    O: Into<CheckOutcome> + Send + 'static,
{
    if require_admin_signin_principal(data_dir, context).is_err() {
        return None;
    }
    let (controller, source, key) = installed_update_source(data_dir)?;
    if key.is_some() && crate::update::installed_release_version(&source.installed_version).is_err()
    {
        return Some(serde_json::json!({
            "configured":true, "checking":false, "available":false, "can_apply":false,
            "current_version":source.installed_version,
            "message":gateway_update_notice::INVALID_VERSION_TEXT,
            "background_checks": gateway_update_notice::preference(data_dir),
        }));
    }
    if let Some(message) = source.no_server_to_ask() {
        return Some(serde_json::json!({
            "configured":true, "checking":false, "available":false, "can_apply":false,
            "current_version":source.installed_version, "message":message,
        }));
    }
    let key = key?;
    let worker_key = key.clone();
    let worker_source = source.clone();
    let mut cache = cache.lock().await;
    let reader = windows::reader();
    let snapshot = cache
        .read_by(
            reader.as_ref().into(),
            key.clone(),
            std::time::Instant::now(),
            || {
                work(
                    worker_key.data_dir,
                    worker_key.source_policy_sha256,
                    worker_source,
                )
            },
        )
        .await;
    let checking = matches!(snapshot, UpdateCheckSnapshot::Checking);
    let check = match &snapshot {
        UpdateCheckSnapshot::Checking => None,
        UpdateCheckSnapshot::Completed(check) => check.as_deref(),
    };
    // An offer that Home knows stays while Home looks again, and when nobody answers it.
    let known = match check {
        None => cache.confirmed_offer(&key, &source).await,
        Some(_) => None,
    };
    let unanswered = cache
        .completed
        .as_ref()
        .is_some_and(|last| last.unavailable);
    drop(cache);
    let known = known
        .map(|offer| offer.check)
        .filter(|check| check.update_available);
    let check = check.or(known.as_ref());
    let mut view = update_account_view(data_dir, context, &controller, &source, check, checking)?;
    if known.is_some() && unanswered && view["available"] == true {
        // An approval could not start it now. It can again when the next look is answered.
        view["can_apply"] = false.into();
        view["message"] = NOT_CHECKED.into();
    }
    Some(view)
}

pub(super) const NOT_CHECKED: &str = say!("server.could_not_check_for_updates_check_that_the");

pub(super) fn update_inputs(
    data_dir: &std::path::Path,
) -> Option<(
    crate::update_controller::UpdateStatus,
    crate::sources::TrustedSource,
    UpdateCheckKey,
)> {
    let (controller, source, key) = installed_update_source(data_dir)?;
    Some((controller, source, key?))
}

// System still needs the source to show the install command. Only a release
// with updates can start a check or read a cached offer.
fn installed_update_source(
    data_dir: &std::path::Path,
) -> Option<(
    crate::update_controller::UpdateStatus,
    crate::sources::TrustedSource,
    Option<UpdateCheckKey>,
)> {
    let controller = crate::update_controller::status(data_dir).ok()??;
    let config = crate::sources::load_trusted_sources(data_dir).ok()?;
    let source = config.default_source()?.clone();
    if source.installed_version.is_empty() || source.publisher_dids.is_empty() {
        return None;
    }
    let key = if crate::release_left_out::leaves_out(data_dir, crate::release_left_out::UPDATES) {
        None
    } else {
        Some(UpdateCheckKey {
            data_dir: data_dir.into(),
            source_policy_sha256: source_policy_sha256(&config)?,
        })
    };
    Some((controller, source, key))
}

pub(super) fn update_account_view(
    data_dir: &std::path::Path,
    context: &HomeLaunchTokenContext,
    controller: &crate::update_controller::UpdateStatus,
    source: &crate::sources::TrustedSource,
    check: Option<&crate::operator_control::OperatorUpdateCheck>,
    checking: bool,
) -> Option<serde_json::Value> {
    if require_admin_signin_principal(data_dir, context).is_err() {
        return None;
    }
    // A refused release can never install; offer again only when a different one appears.
    let refused = match check {
        Some(crate::operator_control::OperatorUpdateCheck {
            head_cid: Some(head_cid),
            release_cid: Some(release_cid),
            ..
        }) => crate::update_controller::release_refused(data_dir, head_cid, release_cid).ok()?,
        _ => false,
    };
    let available = !refused && check.is_some_and(|check| check.update_available);
    let can_apply = available
        && require_admin_signin_principal(data_dir, context).is_ok()
        && check.is_some_and(|check| check.head_cid.is_some() && check.release_cid.is_some())
        && controller.host_pid.is_some()
        && crate::update_controller::has_queued_update(data_dir).is_ok_and(|pending| !pending)
        && controller.allows_update()
        && !crate::install_transaction::InstallTransaction::has_pending_recovery(
            std::path::Path::new(&source.install_path),
        );
    Some(serde_json::json!({
        "configured":true,
        "background_checks": gateway_update_notice::preference(data_dir),
        "checking":checking,
        "available":available,
        "can_apply":can_apply,
        "start_needed":crate::update_controller::home_start_needed(data_dir),
        "current_version":source.installed_version,
        "new_version":check.map(|check|check.latest_version.as_str()),
        "publisher":check.map(|check|check.publisher_did.as_str()),
        "publisher_did":check.map(|check|check.publisher_did.as_str()),
        "source_name":check.map(|check|check.source_name.as_str()),
        "channel":check.map(|check|check.channel.as_str()),
        "head_cid":check.and_then(|check|check.head_cid.as_deref()),
        "release_cid":check.and_then(|check|check.release_cid.as_deref()),
        "changes":check.map(|check|check.changes.as_slice()).unwrap_or_default(),
        "message":match check {
            None if checking => say!("server.checking_for_updates"),
            Some(check) if check.update_available && refused => crate::update_controller::REFUSED_MESSAGE,
            Some(check) if check.update_available => say!("server.an_update_is_available_home_will_restart"),
            Some(check) if check.version_status == crate::operator_control::UpdateVersionStatus::InstalledNewer
                && source.channel == "stable"
                && semver::Version::parse(&check.current_version).is_ok_and(|version| !version.pre.is_empty())
                => say!("server.home_has_a_newer_test_version_than_the_latest"),
            Some(check) if check.version_status == crate::operator_control::UpdateVersionStatus::InstalledNewer
                => say!("server.home_has_a_newer_version_than_the_latest"),
            Some(_) => say!("server.home_is_up_to_date"),
            None => NOT_CHECKED,
        },
        "controller":{
            "id":controller.id,
            "phase":controller.phase,
            "current_version":controller.current_version,
            "new_version":controller.new_version,
            "message":controller.message,
            "completed_bytes":controller.completed_bytes,
            "total_bytes":controller.total_bytes,
        },
        "last_approved":crate::update_controller::last_approved_update(data_dir)
            .map(|request| serde_json::json!({"id":request.id,"release_cid":request.release_cid})),
    }))
}

pub(super) async fn system_update_apply(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Json(input): Json<SystemUpdateApplyRequest>,
) -> Response {
    let launch = match require_home_launch_token_binding(
        &state.data_dir,
        &headers,
        &[SYSTEM_CAPSULE_ID],
    ) {
        Ok(launch) => launch,
        Err(_) => return (
            StatusCode::UNAUTHORIZED,
            Json(
                serde_json::json!({"error":say!("server.open_system_from_home_and_sign_in_again")}),
            ),
        )
            .into_response(),
    };
    if require_admin_signin_principal(&state.data_dir, &launch.context).is_err() {
        return (
            StatusCode::FORBIDDEN,
            Json(serde_json::json!({"error":say!("server.ask_an_admin_of_this_home_to_install_this")})),
        )
            .into_response();
    }
    let result = system_update_apply_inner(&state, &launch, &input).await;
    match result {
        Ok(response) => Json(response).into_response(),
        Err(error) => system_update_failure(&error),
    }
}

/// The cause is not one that Home has a sentence for. System shows the same one.
const UPDATE_NOT_STARTED: &str = say!("server.home_could_not_start_the_update_your_current");

pub(super) fn system_update_failure(error: &anyhow::Error) -> Response {
    let (status, message) = if error.is::<crate::update::UpdateSourceUnavailable>() {
        (
            StatusCode::FAILED_DEPENDENCY,
            say!("server.home_could_not_reach_the_update_source_your_2"),
        )
    } else if error.is::<crate::update_controller::UpdateInProgress>() {
        (
            StatusCode::LOCKED,
            say!("server.another_update_was_started_on_this_home_wait"),
        )
    } else if error.is::<crate::update_controller::ApprovalReplaced>() {
        (
            StatusCode::GONE,
            say!("server.this_approval_is_no_longer_valid_check_for"),
        )
    } else if error.is::<crate::update::InvalidInstalledVersion>() {
        tracing::warn!("{}", gateway_update_notice::INVALID_VERSION_REPAIR);
        return (
            StatusCode::CONFLICT,
            Json(serde_json::json!({
                "error":gateway_update_notice::INVALID_VERSION_TEXT,
            })),
        )
            .into_response();
    } else if let Some(updater) = updater_from_before(error) {
        return (
            StatusCode::PRECONDITION_FAILED,
            Json(serde_json::json!({"error":updater})),
        )
            .into_response();
    } else if error
        .chain()
        .any(|cause| cause.is::<crate::update::ReleaseRefused>())
    {
        tracing::warn!("Home refused the update: {error:#}");
        (
            StatusCode::UNPROCESSABLE_ENTITY,
            say!("server.the_update_could_not_start_the_release_was"),
        )
    } else {
        tracing::warn!("Home could not start the update: {error:#}");
        (StatusCode::CONFLICT, UPDATE_NOT_STARTED)
    };
    (status, Json(serde_json::json!({"error":message}))).into_response()
}

async fn current_update_check(
    data_dir: &std::path::Path,
) -> anyhow::Result<crate::operator_control::OperatorUpdateCheck> {
    #[cfg(test)]
    if let Ok(check) = TEST_UPDATE_CHECK.try_with(|check| check()) {
        return Ok(check);
    }
    crate::operator_control::gather_local_update_check(data_dir).await
}

fn updater_from_before(error: &anyhow::Error) -> Option<String> {
    #[cfg(unix)]
    return error
        .downcast_ref::<crate::update_controller::UpdaterFromBefore>()
        .map(ToString::to_string);
    #[cfg(not(unix))]
    {
        let _ = error;
        None
    }
}

async fn system_update_apply_inner(
    state: &GatewayState,
    launch: &RequiredHomeLaunchToken,
    input: &SystemUpdateApplyRequest,
) -> anyhow::Result<serde_json::Value> {
    let sources = crate::sources::load_trusted_sources(&state.data_dir)?;
    if let Some(source) = sources.default_source() {
        crate::update::installed_release_version(&source.installed_version)?;
    }
    // Before the passkey approval is used up.
    #[cfg(unix)]
    crate::update_controller::require_updater_for_passphrase(&state.data_dir)?;
    let request = input.request()?;
    if crate::update_controller::release_refused(
        &state.data_dir,
        &request.head_cid,
        &request.release_cid,
    )? {
        return crate::update::refused(Err(anyhow::anyhow!("Home refused this release")));
    }
    let intent = input.intent();
    let effect = consume_prepared_passkey_step_up_effect(
        &state.data_dir,
        &input.step_up_token,
        launch,
        180,
        UPDATE_OPERATION,
        &intent,
        |effect| {
            crate::update_controller::reserve_owner_update(
                &state.data_dir,
                &request,
                &effect.step_up_id,
                &effect.request_sha256,
                effect.recovered,
            )
        },
    )?;
    if !crate::update_controller::owner_update_is_queued(
        &state.data_dir,
        &request,
        &effect.step_up_id,
        &effect.request_sha256,
    )? {
        let check = current_update_check(&state.data_dir).await?;
        // Another release is the newest one now, and nobody approved that one.
        if !choice_matches(&request, &check) {
            return Err(crate::update_controller::ApprovalReplaced.into());
        }
    }
    crate::update_controller::queue_owner_update(
        &state.data_dir,
        request.clone(),
        &effect.step_up_id,
        &effect.request_sha256,
    )?;
    Ok(serde_json::json!({
        "id":request.id,
        "phase":"queued",
        "message":say!("server.the_update_is_queued_home_will_reconnect"),
    }))
}

pub(super) fn choice_matches(
    request: &crate::update_controller::UpdateRequest,
    check: &crate::operator_control::OperatorUpdateCheck,
) -> bool {
    check.update_available
        && request.source_name == check.source_name
        && request.channel == check.channel
        && request.publisher_did == check.publisher_did
        && request.current_version == check.current_version
        && request.new_version == check.latest_version
        && Some(request.head_cid.as_str()) == check.head_cid.as_deref()
        && Some(request.release_cid.as_str()) == check.release_cid.as_deref()
}

mod windows {
    //! The System windows that read the update check. Home knows each by the launch
    //! that it gave to that window, and forgets the reads of a window that was
    //! closed. A window that is open, or that only lost its line, stays.

    use super::*;
    use std::collections::VecDeque;
    use std::time::Instant;

    type Moment = (Instant, u64);

    /// Windows that Home remembers at once. The reads of further ones count as
    /// those of one window that nobody can close.
    const MOST_WINDOWS: usize = 32;
    /// Launches of the System app that Home knows the run of.
    const MOST_RUNS: usize = 64;

    struct SystemWindow {
        id: String,
        last_read: Moment,
        /// When it was reported closed.
        closed: Option<Moment>,
    }

    #[derive(Default)]
    pub(super) struct SystemWindows {
        windows: Vec<SystemWindow>,
        /// The launch of a screen of the System app, and the run that it shows.
        runs: VecDeque<(String, String)>,
    }

    /// The window that asks, and when its question came.
    #[derive(Clone)]
    pub(super) struct Reader {
        window: String,
        since: Instant,
    }

    /// Who reads the update check.
    #[derive(Clone, Copy)]
    pub(super) enum Asking<'a> {
        Window(&'a Reader),
        /// A read that names no window. It counts as one that nobody can close.
        Unnamed,
        /// Home's own look now and then, which is no window.
        Home,
    }

    tokio::task_local! {
        static RUN: Reader;
        static PAGE: Reader;
        static ASKED: Instant;
    }

    fn page(launch_id: &str) -> String {
        format!("page:{launch_id}")
    }

    fn run(run: &str) -> String {
        format!("run:{run}")
    }

    fn moment() -> Moment {
        (Instant::now(), gateway_update_notice::now_secs())
    }

    impl Reader {
        #[cfg(test)]
        pub(super) fn at(window: &str, since: Instant) -> Self {
            Self {
                window: window.to_owned(),
                since,
            }
        }
    }

    /// What one run of the System app asks of Home is asked by its window.
    pub(in crate::api) async fn in_system_run<T>(
        launch: &str,
        work: impl std::future::Future<Output = T>,
    ) -> T {
        let reader = Reader {
            window: run(launch),
            since: Instant::now(),
        };
        RUN.scope(reader, work).await
    }

    /// A question that came to Home at `since`.
    pub(super) async fn asked_at<T>(
        since: Instant,
        work: impl std::future::Future<Output = T>,
    ) -> T {
        ASKED.scope(since, work).await
    }

    /// The System summary of the page with this launch.
    pub(super) async fn in_system_page<T>(
        launch_id: &str,
        work: impl std::future::Future<Output = T>,
    ) -> T {
        let reader = RUN.try_with(Clone::clone).unwrap_or_else(|_| Reader {
            window: page(launch_id),
            since: ASKED
                .try_with(|since| *since)
                .unwrap_or_else(|_| Instant::now()),
        });
        PAGE.scope(reader, work).await
    }

    pub(super) fn reader() -> Option<Reader> {
        PAGE.try_with(Clone::clone).ok()
    }

    impl<'a> From<Option<&'a Reader>> for Asking<'a> {
        fn from(reader: Option<&'a Reader>) -> Self {
            reader.map_or(Self::Unnamed, Self::Window)
        }
    }

    impl SystemWindows {
        fn forget_old(&mut self, now: Moment) {
            let recent = |then| is_recent(then, now, SAME_WINDOW_SECONDS);
            self.windows
                .retain(|window| recent(window.last_read) || window.closed.is_some_and(recent));
        }

        /// Makes room for one more window by forgetting the close that is oldest.
        /// False when every window here is open.
        fn room(&mut self) -> bool {
            if self.windows.len() < MOST_WINDOWS {
                return true;
            }
            let closed = self.windows.iter().enumerate();
            let oldest = closed
                .filter_map(|(at, window)| Some((window.closed?.0, at)))
                .min();
            let Some((_, at)) = oldest else {
                return false;
            };
            self.windows.swap_remove(at);
            true
        }

        fn find(&mut self, id: &str) -> Option<&mut SystemWindow> {
            self.windows.iter_mut().find(|window| window.id == id)
        }

        fn run_of(&self, launch_id: &str) -> Option<&str> {
            let shown = self.runs.iter().find(|(launch, _)| launch == launch_id);
            shown.map(|(_, run)| run.as_str())
        }

        /// The window of a launch: the run that its screen shows, or its page.
        fn window_of(&self, launch_id: &str) -> String {
            self.run_of(launch_id).map_or_else(|| page(launch_id), run)
        }

        fn window_for(&self, reader: &Reader) -> String {
            match reader.window.strip_prefix("page:") {
                Some(launch_id) => self.window_of(launch_id),
                None => reader.window.clone(),
            }
        }

        fn shown(&mut self, launch_id: &str, shown: &str) {
            self.runs.retain(|(launch, _)| launch != launch_id);
            if self.runs.len() >= MOST_RUNS {
                // A launch whose run reads nothing now goes first.
                let reads = |one: &str| {
                    let id = run(one);
                    let mut windows = self.windows.iter();
                    windows.any(|window| window.id == id && window.closed.is_none())
                };
                let idle = self.runs.iter().position(|(_, one)| !reads(one));
                self.runs.remove(idle.unwrap_or(0));
            }
            self.runs
                .push_back((launch_id.to_owned(), shown.to_owned()));
            // Whoever shows this run again has it open.
            if let Some(window) = self.find(&run(shown)) {
                window.closed = None;
            }
        }

        /// Whether a window that is still open read lately. The window that asks
        /// counts also when it was reported closed: a false report gives its
        /// reporter no newer answer.
        fn open(&self, asking: Option<&str>) -> bool {
            self.windows
                .iter()
                .any(|window| window.closed.is_none() || asking == Some(window.id.as_str()))
        }

        /// Notes a read of this window. False when there is no room for it.
        fn read(&mut self, id: &str, since: Instant, now: Moment) -> bool {
            if let Some(window) = self.find(id) {
                window.last_read = now;
                // A question from before the close, or one that the app still had in
                // line just after it, does not open it again.
                let later = |closed: Moment| {
                    since.saturating_duration_since(closed.0)
                        >= Duration::from_secs(CHECK_CACHE_SECONDS)
                };
                if window.closed.is_some_and(later) {
                    window.closed = None;
                }
                return true;
            }
            if !self.room() {
                return false;
            }
            self.windows.push(SystemWindow {
                id: id.to_owned(),
                last_read: now,
                closed: None,
            });
            true
        }

        pub(super) fn close(&mut self, id: &str, now: Moment) {
            self.forget_old(now);
            if let Some(window) = self.find(id) {
                window.closed = Some(now);
            } else if self.room() {
                // Its first question may still be on its way.
                self.windows.push(SystemWindow {
                    id: id.to_owned(),
                    last_read: now,
                    closed: Some(now),
                });
            }
        }

        /// Every window is gone. Which run a launch shows stays known.
        pub(super) fn clear(&mut self) {
            self.windows.clear();
        }
    }

    impl UpdateCheckCache {
        /// Notes this read and says whether a window is open.
        pub(super) fn same_window(&mut self, asking: Asking<'_>, now: Moment) -> bool {
            let window = match asking {
                Asking::Window(reader) => Some((self.windows.window_for(reader), reader.since)),
                Asking::Unnamed | Asking::Home => None,
            };
            self.windows.forget_old(now);
            let before = self
                .last_read
                .is_some_and(|last| is_recent(last, now, SAME_WINDOW_SECONDS));
            let id = window.as_ref().map(|(id, _)| id.as_str());
            let same = before || self.windows.open(id);
            let noted = match (asking, window) {
                (Asking::Home, _) => true,
                (_, Some((id, since))) => self.windows.read(&id, since, now),
                _ => false,
            };
            if !noted {
                self.last_read = Some(now);
            }
            same
        }

        /// An answer older than a new opening keeps, and no read without a window.
        #[cfg(all(test, unix))]
        pub(in super::super) fn age_response(&mut self) {
            if let Some(completed) = &mut self.completed {
                completed.completed_at -= Duration::from_secs(CHECK_CACHE_SECONDS);
            }
            self.last_read = None;
        }

        #[cfg(all(test, unix))]
        pub(in super::super) fn is_checking(&self) -> bool {
            self.running.is_some()
        }

        /// The page of System with this launch reads now.
        #[cfg(all(test, unix, feature = "passphrase-unlock"))]
        pub(in super::super) fn window_reads(&mut self, launch_id: &str) {
            let now = moment();
            assert!(self.windows.read(&page(launch_id), now.0, now));
        }

        /// The windows that read lately, and the one that this launch shows.
        #[cfg(all(test, unix))]
        pub(in super::super) fn windows_beside(&self, launch_id: &str) -> (Vec<String>, String) {
            let read = self.windows.windows.iter().map(|one| one.id.clone());
            (read.collect(), self.windows.window_of(launch_id))
        }
    }

    /// Home gave this launch to a screen that shows this run of an app.
    pub(in super::super) async fn system_run_shown(app: &str, launch_id: &str, run: &str) {
        if app == SYSTEM_CAPSULE_ID {
            update_check_cache()
                .lock()
                .await
                .windows
                .shown(launch_id, run);
        }
    }

    /// The page of Home loads itself again after an unlock, and with it every
    /// window of System. The page before had no way to say so: a locked Home takes
    /// no word from it. Whoever opens System then opens it anew.
    pub(in crate::api) async fn home_unlocked() {
        let cache = update_check_cache();
        let mut cache = cache.lock().await;
        cache.last_read = None;
        cache.windows.clear();
    }

    /// The window of this launch of System was closed. Whether it was Home's own
    /// page of System, which has no run.
    pub(in super::super) async fn system_window_closed(
        data_dir: &std::path::Path,
        home: &HomeLaunchTokenContext,
        launch_id: &str,
    ) -> bool {
        let admin = require_admin_signin_principal(data_dir, home).is_ok();
        let cache = update_check_cache();
        let mut cache = cache.lock().await;
        let windows = &mut cache.windows;
        if admin {
            let id = windows.window_of(launch_id);
            windows.close(&id, moment());
        }
        windows.run_of(launch_id).is_none()
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn answer() -> CheckOutcome {
            CheckOutcome::Confirmed(Box::new(crate::operator_control::OperatorUpdateCheck {
                source_name: "fixture".into(),
                channel: "stable".into(),
                publisher_did: "did:key:fixture".into(),
                current_version: "3.0.0".into(),
                latest_version: "3.0.0".into(),
                update_available: false,
                version_status: Default::default(),
                discovery: String::new(),
                head_cid: None,
                release_cid: None,
                changes: Vec::new(),
            }))
        }

        struct Home {
            cache: UpdateCheckCache,
            start: Instant,
        }

        impl Home {
            fn new() -> Self {
                Self {
                    cache: UpdateCheckCache::default(),
                    start: Instant::now(),
                }
            }

            fn at(&self, second: u64) -> Instant {
                self.start + Duration::from_secs(second)
            }

            /// Whether this read of the window asks the update server.
            async fn asks(&mut self, window: &str, second: u64) -> bool {
                self.asks_since(window, second, second).await
            }

            async fn asks_since(&mut self, window: &str, since: u64, second: u64) -> bool {
                let key = UpdateCheckKey {
                    data_dir: "fixture-home".into(),
                    source_policy_sha256: "fixture-policy".into(),
                };
                let now = self.at(second);
                let reader = Reader::at(window, self.at(since));
                let read = self
                    .cache
                    .read_by(Asking::Window(&reader), key, now, || async { answer() })
                    .await;
                if let Some(running) = &mut self.cache.running {
                    let _ = running.finished.changed().await;
                }
                let ended = self.cache.running.is_some();
                self.cache.collect_finished(now).await;
                if let Some(completed) = self.cache.completed.as_mut().filter(|_| ended) {
                    completed.completed_at = now;
                }
                matches!(read, UpdateCheckSnapshot::Checking)
            }

            fn close(&mut self, window: &str, second: u64) {
                let now = (self.at(second), gateway_update_notice::now_secs());
                self.cache.windows.close(window, now);
            }
        }

        #[tokio::test]
        async fn a_closed_system_window_leaves_a_new_answer_to_the_next_one() {
            let mut home = Home::new();
            assert!(home.asks("a", 0).await);
            assert!(!home.asks("a", 5).await);
            home.close("a", 6);
            assert!(home.asks("b", 40).await);
            assert!(!home.asks("b", 80).await);
        }

        /// The page that showed System before the lock never says that it is gone.
        #[tokio::test]
        async fn whoever_unlocks_home_opens_system_anew() {
            super::super::with_test_check_cache(async {
                let mut home = Home::new();
                assert!(home.asks("a", 0).await);
                assert!(!home.asks("a", 5).await);
                let shared = update_check_cache();
                std::mem::swap(&mut *shared.lock().await, &mut home.cache);
                home_unlocked().await;
                std::mem::swap(&mut *shared.lock().await, &mut home.cache);
                // The answer from before is older than a new opening keeps.
                assert!(home.asks("b", 40).await);
            })
            .await;
        }

        #[tokio::test]
        async fn a_system_window_that_lost_its_line_still_counts_as_open() {
            let mut home = Home::new();
            assert!(home.asks("a", 0).await);
            assert!(!home.asks("a", 5).await);
            // No word from it for a minute, and then it is back.
            assert!(!home.asks("b", 60).await);
            assert!(!home.asks("a", 65).await);
            assert!(!home.asks("a", 140).await);
            home.close("a", 141);
            home.close("b", 141);
            assert!(home.asks("c", 142).await);
        }

        #[tokio::test]
        async fn closing_one_system_window_leaves_the_other_open() {
            let mut home = Home::new();
            assert!(home.asks("a", 0).await);
            assert!(!home.asks("b", 5).await);
            home.close("a", 6);
            assert!(!home.asks("c", 40).await);
            home.close("b", 41);
            home.close("c", 41);
            assert!(home.asks("d", 42).await);
        }

        #[tokio::test]
        async fn a_false_report_gives_its_reporter_no_newer_answer() {
            let mut home = Home::new();
            assert!(home.asks("a", 0).await);
            home.close("a", 5);
            assert!(!home.asks("a", 40).await);
            // It reads on, so it is open again for the others too.
            assert!(!home.asks("b", 45).await);
            home.close("a", 46);
            home.close("b", 46);
            assert!(home.asks("c", 47).await);
        }

        #[tokio::test]
        async fn a_read_from_before_the_close_does_not_open_the_window_again() {
            let mut home = Home::new();
            assert!(home.asks("a", 0).await);
            home.close("a", 5);
            assert!(!home.asks_since("a", 4, 6).await);
            home.close("b", 7);
            assert!(!home.asks_since("b", 6, 8).await);
            assert!(home.asks("c", 40).await);
        }

        #[tokio::test]
        async fn a_close_is_remembered_from_the_close_itself() {
            let mut home = Home::new();
            assert!(home.asks("a", 0).await);
            assert!(!home.asks("b", 60).await);
            home.close("a", 89);
            assert!(!home.asks_since("a", 88, 91).await);
            home.close("b", 92);
            assert!(home.asks("c", 100).await);
        }

        #[tokio::test]
        async fn a_look_just_after_the_close_does_not_open_the_window_again() {
            let mut home = Home::new();
            let app = run("system-1");
            assert!(home.asks(&app, 0).await);
            home.close(&app, 5);
            // The app still finishes the looks that it had in line.
            assert!(!home.asks(&app, 6).await);
            assert!(!home.asks(&app, 20).await);
            assert!(home.asks("b", 40).await);
            // Shown in another launch, the run is open again.
            home.close(&app, 41);
            home.close("b", 41);
            home.cache.windows.shown("again", "system-1");
            assert!(!home.asks(&app, 42).await);
            assert!(!home.asks("c", 80).await);
        }

        #[tokio::test]
        async fn an_answer_from_before_a_new_opening_is_kept_only_half_a_minute() {
            let mut home = Home::new();
            assert!(home.asks("a", 0).await);
            home.close("a", 10);
            assert!(!home.asks("b", 15).await);
            assert!(!home.asks("b", 25).await);
            assert!(home.asks("b", 30).await);
            // The answer that this opening asked for stays for ten minutes.
            assert!(!home.asks("b", 100).await);
            assert!(!home.asks("b", 180).await);
        }

        #[tokio::test]
        async fn closed_system_windows_leave_room_for_open_ones() {
            let mut home = Home::new();
            assert!(home.asks("first", 0).await);
            home.close("first", 1);
            for number in 0..=MOST_WINDOWS {
                let window = format!("w{number}");
                assert!(!home.asks(&window, 2).await);
                home.close(&window, 2);
            }
            assert!(home.cache.windows.windows.len() <= MOST_WINDOWS);
            assert!(home.asks("next", 40).await);
        }

        #[tokio::test]
        async fn too_many_system_windows_keep_the_answer_of_an_open_one() {
            let mut home = Home::new();
            assert!(home.asks("first", 0).await);
            for number in 0..MOST_WINDOWS {
                assert!(!home.asks(&format!("w{number}"), 1).await);
            }
            assert_eq!(home.cache.windows.windows.len(), MOST_WINDOWS);
            home.close("first", 2);
            for number in 0..MOST_WINDOWS {
                home.close(&format!("w{number}"), 2);
            }
            assert!(!home.asks("next", 40).await);
        }

        #[tokio::test]
        async fn homes_own_look_for_updates_is_no_open_system_window() {
            let mut home = Home::new();
            let key = UpdateCheckKey {
                data_dir: "fixture-home".into(),
                source_policy_sha256: "fixture-policy".into(),
            };
            let cache = tokio::sync::Mutex::new(std::mem::take(&mut home.cache));
            UpdateCheckCache::check_and_store(&cache, key.clone(), || async { answer() }).await;
            home.cache = cache.into_inner();
            assert!(home.asks("a", 40).await);
            // While a window is open, Home's own look keeps that window's answer.
            let now = home.at(80);
            let read = home
                .cache
                .read_by(Asking::Home, key, now, || async { answer() })
                .await;
            assert!(matches!(read, UpdateCheckSnapshot::Completed(Some(_))));
        }

        #[test]
        fn a_screen_of_the_system_app_is_the_window_of_its_run() {
            let mut windows = SystemWindows::default();
            windows.shown("one", "system-1");
            assert_eq!(windows.window_of("one"), run("system-1"));
            assert_eq!(windows.window_of("two"), page("two"));
            for number in 0..MOST_RUNS {
                windows.shown(&format!("l{number}"), "system-2");
            }
            assert_eq!(windows.runs.len(), MOST_RUNS);
            assert_eq!(windows.window_of("one"), page("one"));
        }

        #[tokio::test]
        async fn a_page_reads_from_the_moment_its_question_came() {
            let since = Instant::now() - Duration::from_secs(5);
            let read = asked_at(since, in_system_page("one", async { reader() })).await;
            assert_eq!(read.map(|reader| reader.since), Some(since));
            let routes = include_str!("gateway.rs");
            assert!(routes.contains("get(system_summary_asked)"));
        }

        #[test]
        fn a_screen_of_a_system_app_that_reads_keeps_its_run() {
            let mut windows = SystemWindows::default();
            windows.shown("one", "system-1");
            let now = moment();
            assert!(windows.read(&run("system-1"), now.0, now));
            for number in 0..MOST_RUNS {
                windows.shown(&format!("l{number}"), "system-2");
            }
            assert_eq!(windows.runs.len(), MOST_RUNS);
            assert_eq!(windows.window_of("one"), run("system-1"));
        }
    }
}

#[cfg(test)]
mod completion_tests {
    use super::*;

    fn answer() -> CheckOutcome {
        CheckOutcome::Confirmed(Box::new(crate::operator_control::OperatorUpdateCheck {
            source_name: "fixture".into(),
            channel: "stable".into(),
            publisher_did: "did:key:fixture".into(),
            current_version: "3.0.0".into(),
            latest_version: "3.0.0".into(),
            update_available: false,
            version_status: Default::default(),
            discovery: String::new(),
            head_cid: None,
            release_cid: None,
            changes: Vec::new(),
        }))
    }

    /// How often one hour of reads asks the update server. `reads` are the
    /// seconds at which System asks Home.
    async fn asked(reads: impl Iterator<Item = u64>, answered: bool) -> Vec<u64> {
        let key = UpdateCheckKey {
            data_dir: "fixture-home".into(),
            source_policy_sha256: "fixture-policy".into(),
        };
        let start = std::time::Instant::now();
        let mut cache = UpdateCheckCache::default();
        let mut asked = Vec::new();
        for second in reads {
            let now = start + Duration::from_secs(second);
            let work = || {
                asked.push(second);
                async move {
                    if answered {
                        answer()
                    } else {
                        CheckOutcome::Unavailable
                    }
                }
            };
            let _ = cache.read(key.clone(), now, work).await;
            if let Some(running) = &mut cache.running {
                let _ = running.finished.changed().await;
            }
            // The worker notes the real time; the hour here is a made-up one.
            let ended = cache.running.is_some();
            cache.collect_finished(now).await;
            if let Some(completed) = cache.completed.as_mut().filter(|_| ended) {
                completed.completed_at = now;
            }
        }
        asked
    }

    /// An open System window asked the update server 120 times an hour.
    #[tokio::test]
    async fn an_open_system_window_asks_the_update_server_every_ten_minutes() {
        let every_ten_minutes = [0, 600, 1200, 1800, 2400, 3000];
        assert_eq!(asked((0..3600).step_by(5), true).await, every_ten_minutes);
        // Out of sight, and a browser that wakes such a page once a minute.
        assert_eq!(asked((0..3600).step_by(30), true).await, every_ten_minutes);
        assert_eq!(asked((0..3600).step_by(60), true).await, every_ten_minutes);
        // Whoever opens System again gets an answer that is no older than before.
        assert_eq!(
            asked([0, 5, 10, 200, 205, 210].into_iter(), true).await,
            [0, 200]
        );
        // A server that did not answer is asked again as soon as before.
        assert_eq!(asked((0..90).step_by(5), false).await, [0, 30, 60]);
    }

    /// The time that Home counts stands still while the computer sleeps, on
    /// macOS and Linux. An open window that is read again after the night does
    /// not get the answer of the evening. A clock that was put back does not
    /// make an answer newer either.
    #[tokio::test]
    async fn an_answer_from_before_the_night_is_not_given_after_it() {
        let hour = 3_600_i64;
        // After five minutes without a read it may be somebody who opens System.
        for (slept, asks_again) in [
            (0, false),
            (20, false),
            (5 * 60, true),
            (8 * hour, true),
            (-hour, true),
        ] {
            let key = UpdateCheckKey {
                data_dir: "fixture-home".into(),
                source_policy_sha256: "fixture-policy".into(),
            };
            let start = std::time::Instant::now();
            let mut cache = UpdateCheckCache::default();
            let _ = cache.read(key.clone(), start, || async { answer() }).await;
            let _ = cache.running.as_mut().unwrap().finished.changed().await;
            for second in [0, 5, 40] {
                let now = start + Duration::from_secs(second);
                let read = cache.read(key.clone(), now, || async { answer() }).await;
                assert!(matches!(read, UpdateCheckSnapshot::Completed(Some(_))));
            }
            // The clock went on and the counted time did not.
            let answered = &mut cache.completed.as_mut().unwrap().observed_at;
            let last_read = &mut cache.last_read.as_mut().unwrap().1;
            for clock in [answered, last_read] {
                *clock = clock.checked_add_signed(-slept).unwrap();
            }
            let now = start + Duration::from_secs(45);
            let read = cache.read(key, now, || async { answer() }).await;
            assert_eq!(
                matches!(read, UpdateCheckSnapshot::Checking),
                asks_again,
                "slept {slept} s"
            );
        }
    }

    #[tokio::test]
    async fn update_notice_completed_worker_returns_after_response_ttl_expires() {
        let cache = std::sync::Arc::new(tokio::sync::Mutex::new(UpdateCheckCache::default()));
        let key = UpdateCheckKey {
            data_dir: "fixture-home".into(),
            source_policy_sha256: "fixture-policy".into(),
        };
        let (started, starting) = tokio::sync::oneshot::channel();
        let (release, waiting) = tokio::sync::oneshot::channel();
        let worker_cache = cache.clone();
        let worker = tokio::spawn(async move {
            UpdateCheckCache::check_and_store(&worker_cache, key, || async move {
                let _ = started.send(());
                waiting.await.unwrap();
                CheckOutcome::Unavailable
            })
            .await;
        });
        starting.await.unwrap();
        // Hold collection until the completed response has aged. This models
        // a suspended waiter without sleeping for the response's real TTL.
        let mut held = cache.lock().await;
        release.send(()).unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(1), async {
            while !held.running.as_ref().unwrap().task.is_finished() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        held.collect_finished(std::time::Instant::now()).await;
        held.completed.as_mut().unwrap().completed_at =
            std::time::Instant::now() - std::time::Duration::from_secs(CHECK_CACHE_SECONDS + 1);
        drop(held);
        tokio::time::timeout(std::time::Duration::from_secs(1), worker)
            .await
            .expect("completed check returns even after System response expires")
            .expect("completion must not invoke its consumed work again");
    }
}
