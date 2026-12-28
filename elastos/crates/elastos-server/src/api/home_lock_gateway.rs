//! The running gateway owns all Home key transitions.
use super::gateway::{self, GatewayState};
use crate::auth::{self, reads::verify_ready};
use crate::home_key_custody::{
    self as custody, HomeKeyVault, NO_WRAPPED_KEY, PASSPHRASE_UNLOCK_DISABLED, PLAINTEXT_PRESENT,
};
use crate::wallet_key_custody as wallet;
use anyhow::{anyhow, Context, Result};
use axum::extract::{OriginalUri, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::{Extension, Json};
use elastos_runtime::provider::ProviderRegistry;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use zeroize::Zeroizing;

/// One gate per gateway. A receiver lives in each accepted blocking task,
/// even if the HTTP future drops its JoinHandle during the two-second drain.
#[derive(Clone, Default)]
pub(crate) struct KeyTasks(tokio::sync::watch::Sender<bool>);

impl KeyTasks {
    async fn run(&self, change: impl FnOnce() -> Response + Send + 'static) -> Response {
        // Subscribe before checking shutdown so every admitted task is counted.
        let active = self.0.subscribe();
        if *active.borrow() {
            return (StatusCode::SERVICE_UNAVAILABLE, STOPPING).into_response();
        }
        tokio::task::spawn_blocking(move || {
            let _active = active;
            change()
        })
        .await
        .unwrap_or_else(|_| (StatusCode::SERVICE_UNAVAILABLE, CHECK_FAILED).into_response())
    }

    pub(super) async fn lock_on_shutdown(
        &self,
        dir: &Path,
        registry: Option<&ProviderRegistry>,
    ) -> Result<()> {
        // Wait without the Home mutex. Each worker releases it before its
        // receiver drops, so the final lock follows the last signed change.
        self.0.send_replace(true);
        self.0.closed().await;
        wallet::lock_home_wallet(dir, registry).await
    }
}

const STOPPING: &str = "The Home gateway is shutting down";
const STOP_FAILED: &str = "Home locked, but Runtime could not confirm that all apps stopped.";
pub(super) const LOCK_GOES_ON: &str = "Home is locked and gives out no keys, but an app or the wallet may still be running. Home keeps trying to stop it. To be sure, stop Home.";
const APPS_UNREADY: &str = "Home could not open its files for apps. Try again.";

/// The Home whose keys this process uses. The managed Runtime has its own data
/// folder and serves the gateway's Home.
fn served_home(dir: Option<PathBuf>) -> Option<PathBuf> {
    dir.map(|dir| gateway::home_launch_auth_data_dir(&dir))
}

// Only the shell session middleware admits these internal Runtime requests.
pub(super) async fn lock_residents(
    Extension(runtime): Extension<std::sync::Arc<crate::runtime::Runtime>>,
    Extension(dir): Extension<Option<PathBuf>>,
) -> StatusCode {
    // Close the vault first. A start that already passed its check reads the
    // vault again after it registers.
    if let Some(home) = served_home(dir) {
        if tokio::task::spawn_blocking(move || HomeKeyVault::lock(&home))
            .await
            .is_err()
        {
            return StatusCode::SERVICE_UNAVAILABLE;
        }
    }
    if runtime.lock_active_home_state().await {
        StatusCode::NO_CONTENT
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    }
}

/// The gateway gives its managed Runtime the key that opens the wrapped file.
/// The file proves the key: a wrong one opens nothing.
pub(super) async fn unlock_residents(
    Extension(dir): Extension<Option<PathBuf>>,
    body: axum::body::Bytes,
) -> StatusCode {
    let body = Zeroizing::new(Vec::<u8>::from(body));
    let mut key = custody::Key::default();
    let Some(home) = served_home(dir) else {
        return StatusCode::CONFLICT;
    };
    if hex::decode_to_slice(body.as_slice(), &mut *key).is_err() {
        return StatusCode::BAD_REQUEST;
    }
    match tokio::task::spawn_blocking(move || HomeKeyVault::unlock_existing(&home, key, None)).await
    {
        Ok(Ok(())) => StatusCode::NO_CONTENT,
        _ => StatusCode::CONFLICT,
    }
}

async fn ask_managed(
    coords: &crate::runtime_control::RuntimeCoords,
    action: &str,
    body: axum::body::Bytes,
) -> Result<bool> {
    anyhow::ensure!(
        coords.runtime_kind == crate::runtime_control::RUNTIME_KIND_MANAGED_HOME,
        "another Runtime answered for this Home"
    );
    // The child waits up to 40 s for an activation. The HTTP deadline is
    // 45 s. The CLI gives the complete lock request 60 s.
    let client = crate::tls_provider::reqwest_loopback_client_builder()
        .timeout(std::time::Duration::from_secs(45))
        .build()?;
    let (url, secret) = (&coords.api_url, &coords.attach_secret);
    let token = gateway::gateway_attach_runtime_token(&client, url, secret, "shell").await?;
    let response = client
        .post(format!("{url}/api/capsules/{action}"))
        .bearer_auth(token)
        .body(body)
        .send()
        .await?;
    Ok(response.status() == StatusCode::NO_CONTENT)
}

/// Some when the managed Runtime runs, None when it does not. A process that
/// runs and does not answer is an error.
async fn managed_runtime(dir: &Path) -> Result<Option<crate::runtime_control::RuntimeCoords>> {
    let path = crate::runtime_control::home_runtime_coord_path(dir);
    if !path.try_exists()? {
        return Ok(None);
    }
    let coords = gateway::load_live_runtime_coords(dir).await;
    // Reading the file removes it when its process is gone.
    anyhow::ensure!(
        coords.is_some() || !path.try_exists()?,
        "the managed Runtime did not answer"
    );
    Ok(coords)
}

async fn give_key(dir: &Path, coords: &crate::runtime_control::RuntimeCoords) -> Result<()> {
    let key = HomeKeyVault::passphrase_kek(dir)?;
    let body = Zeroizing::new(hex::encode(&key[..]).into_bytes());
    let opened = ask_managed(coords, "unlock-home", axum::body::Bytes::from_owner(body)).await;
    anyhow::ensure!(matches!(opened, Ok(true)), APPS_UNREADY);
    Ok(())
}

/// The caller holds the Home operation gate and the vault is open.
pub(crate) async fn open_managed(dir: &Path) -> Result<()> {
    match managed_runtime(dir)
        .await
        .map_err(|_| anyhow!(APPS_UNREADY))?
    {
        Some(coords) => give_key(dir, &coords).await,
        None => Ok(()),
    }
}

/// A managed Runtime that starts while Home is open gets the key before its
/// first app. Any other Runtime gets no key, so Home's files stay closed there.
pub(crate) async fn open_started_runtime(
    dir: &Path,
    coords: &crate::runtime_control::RuntimeCoords,
) -> Result<()> {
    let managed = coords.runtime_kind == crate::runtime_control::RUNTIME_KIND_MANAGED_HOME;
    if !managed || !HomeKeyVault::is_unlocked(dir) {
        return Ok(());
    }
    let gate = wallet::operation(dir);
    let _guard = gate.lock().await;
    if HomeKeyVault::is_unlocked(dir) {
        give_key(dir, coords).await?;
    }
    Ok(())
}

type Runtimes = std::collections::HashMap<PathBuf, std::sync::Weak<crate::runtime::Runtime>>;
static SERVED: std::sync::LazyLock<std::sync::Mutex<Runtimes>> =
    std::sync::LazyLock::new(Default::default);

/// A Home that runs without its pages has its apps in the same process as its
/// keys. Its lock stops them there.
pub(super) fn remember_runtime(dir: &Path, runtime: &std::sync::Arc<crate::runtime::Runtime>) {
    SERVED
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .insert(
            crate::auth_state_files::home_key(dir),
            std::sync::Arc::downgrade(runtime),
        );
}

fn served_runtime(dir: &Path) -> Option<std::sync::Arc<crate::runtime::Runtime>> {
    SERVED
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .get(&crate::auth_state_files::home_key(dir))
        .and_then(std::sync::Weak::upgrade)
}

/// The caller holds the Home operation gate and has closed the vault. The hold
/// invalidates agent starts in flight before their apps are listed.
pub(crate) async fn stop_apps(dir: &Path) -> Result<()> {
    use crate::api::agent_plane;
    // A Home without a passphrase does not lock. One whose key file is lost has
    // one all the same.
    let key_file = regular_file_present(&archive_paths(dir)?.1).unwrap_or(true);
    if !key_file && !crate::home_key_custody::has_passphrase(dir) {
        return Ok(());
    }
    let _hold = agent_plane::hold_off(dir, None).await;
    let mut planes = agent_plane::watched_runtimes(dir);
    planes.extend(served_runtime(dir));
    let local = futures_util::future::join_all(planes.iter().map(|r| r.lock_active_home_state()));
    let managed = async {
        match managed_runtime(dir).await? {
            Some(coords) => ask_managed(&coords, "lock-home", Default::default()).await,
            None => Ok(true),
        }
    };
    let browser = gateway::browser_closed_with_home(dir);
    let answers = crate::model_runs::pages_end_with_home(dir);
    let services = crate::provider_install::stop_with_home(dir);
    let (local, managed, browser, answers, services) =
        tokio::join!(local, managed, browser, answers, services);
    let here = local.into_iter().all(|ok| ok) && browser && answers && services;
    anyhow::ensure!(here && matches!(managed, Ok(true)), STOP_FAILED);
    Ok(())
}
const UNAVAILABLE: &str = "Home unlock is unavailable";
const OWNER_REQUIRED: &str = "A signed-in Home owner is required";
const NO_PLAINTEXT: &str = "This Home has no plaintext recovery key to wrap";
const STATUS_UNAVAILABLE: &str = "Home lock status is unavailable";
const LENGTH: &str = custody::PASSPHRASE_LENGTH;
pub(crate) const NO_PASSPHRASE: &str = "Set a Home passphrase first";
pub(crate) const FAILED: &str = "Home unlock failed. If the passphrase is lost, Home cannot reset it. Stop Home and give its data folder (usually ~/Library/Application Support/elastos on a Mac, ~/.local/share/elastos on Linux) and the program ~/.local/bin/elastos other names. Then run the install command again and choose “I already have a Home” with your Recovery Kit.";
const CHECK_FAILED: &str = "Home could not finish the key check";
const KIT_MADE: &str = "Check that these people have their Recovery Kit file: ";
const KIT_FIRST: &str = "No current Recovery Kit is saved for: ";
const KIT_LOSS: &str = ". If the passphrase is lost and somebody has no kit, their private files and built-in Wallet accounts are lost for good. A kit does not contain documents and photos, so back them up separately.";

/// The CLI may show these gateway messages. Keep unexpected response data
/// (including echoed request bodies) out of terminal output.
pub fn is_displayable_home_lock_error(text: &str) -> bool {
    matches!(
        text,
        OWNER_REQUIRED
            | PLAINTEXT_PRESENT
            | NO_WRAPPED_KEY
            | NO_PLAINTEXT
            | STATUS_UNAVAILABLE
            | LENGTH
            | FAILED
            | STOPPING
            | STOP_FAILED
            | APPS_UNREADY
            | UNAVAILABLE
            | wallet::AUDIT_FAILED
            | wallet::UNCONFIRMED
            | CHECK_FAILED
            | PASSPHRASE_UNLOCK_DISABLED
            | NO_PASSPHRASE
            | custody::OTHER_ARCHIVE_KEY
            | auth::archive_custody::KEY_LOST
            | crate::update_controller::UPDATE_UNFINISHED
            | crate::update_controller::UPDATE_UNCHECKED
    ) || wallet::is_wallet_refusal(text)
        || ((text.starts_with(KIT_MADE) || text.starts_with(KIT_FIRST)) && text.ends_with(KIT_LOSS))
        || text
            .strip_prefix("Too many Home unlock attempts. Try again in ")
            .and_then(|s| s.strip_suffix(" seconds."))
            .is_some_and(|s| s.parse::<u64>().is_ok())
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HomeLockStatus {
    pub locked: bool,
    pub kek_backend: String,
    pub legacy_plaintext_keys_present: bool,
    /// The owner chose to set the passphrase later. Inbox reminds them.
    pub later: bool,
    /// Home is open and its wallet is not. The owner reads why.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wallet_closed: Option<String>,
    /// Home is locked and has not confirmed yet that everything stopped.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lock_unfinished: Option<String>,
    /// Home is locked and has to finish protecting files. The owner reads that.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protection_stopped: Option<String>,
}

/// What the owner reads until a lock is confirmed.
pub(crate) fn unfinished_lock(dir: &Path) -> Option<String> {
    let waits = !HomeKeyVault::is_unlocked(dir) && wallet::lock_is_unfinished(dir);
    waits.then(|| LOCK_GOES_ON.to_owned())
}

/// When the owner last chose "Later", beside the keys it is about.
#[derive(Serialize, Deserialize)]
struct Later {
    at: u64,
}

fn later_path(dir: &Path) -> Result<PathBuf> {
    Ok(archive_paths(dir)?.0.with_file_name("home-keys-later.json"))
}

fn later_at(dir: &Path) -> Option<u64> {
    let bytes = std::fs::read(later_path(dir).ok()?).ok()?;
    serde_json::from_slice::<Later>(&bytes)
        .ok()
        .map(|later| later.at)
}

/// Weeks since the owner of an updated Home chose "Later", from the first one.
pub(crate) fn weeks_waiting(dir: &Path) -> Option<u64> {
    const WEEK: u64 = 7 * 24 * 60 * 60;
    let waits = home_lock_status(dir).is_ok_and(|s| s.kek_backend == "legacy-plaintext");
    let weeks = auth::now_ts().saturating_sub(later_at(dir)?) / WEEK;
    (waits && weeks > 0).then_some(weeks)
}

pub(crate) async fn later(State(state): State<GatewayState>, headers: HeaderMap) -> Response {
    let dir = state.data_dir;
    tokio::task::spawn_blocking(move || {
        if owner_session(&dir, &headers, true).is_err() {
            return (StatusCode::FORBIDDEN, OWNER_REQUIRED).into_response();
        }
        let saved = later_path(&dir).and_then(|path| {
            let later = Later { at: auth::now_ts() };
            auth::atomic_write(&path, &serde_json::to_vec(&later)?)
        });
        match saved {
            Ok(()) => status_response(&dir),
            Err(_) => (StatusCode::SERVICE_UNAVAILABLE, STATUS_UNAVAILABLE).into_response(),
        }
    })
    .await
    .unwrap_or_else(|_| (StatusCode::SERVICE_UNAVAILABLE, STATUS_UNAVAILABLE).into_response())
}

/// Everybody whose files or built-in accounts these keys can open, and which of
/// them have no current kit. Only they know whether a file was saved, so Home
/// always asks before the keys of an updated Home depend on a passphrase.
fn kit_question(dir: &Path) -> Result<Option<(bool, String)>> {
    use super::auth_gateway::PrincipalRootRecoveryReadiness::Ready;
    let state = auth::load_auth_state(&gateway::home_launch_auth_data_dir(dir))?;
    let (mut made, mut missing) = (Vec::new(), Vec::new());
    for person in &state.principals {
        let mut roots = state
            .principal_root_protections
            .iter()
            .filter(|root| root.principal_id == person.principal_id)
            .peekable();
        // An agent without private files has nothing here to lose.
        if roots.peek().is_none() && person.kind == auth::PrincipalKind::Agent {
            continue;
        }
        let ready = roots.peek().is_some()
            && roots.all(|root| {
                super::auth_gateway::principal_root_recovery_readiness_for_verified_principal(
                    dir,
                    &root.principal_id,
                    &root.localhost_root,
                )
                .is_ok_and(|readiness| readiness == Ready)
            });
        let name = match person.display_name.trim() {
            "" => "a person without a name",
            name => name,
        };
        if ready { &mut made } else { &mut missing }.push(name);
    }
    Ok(if !missing.is_empty() {
        Some((
            false,
            format!("{KIT_FIRST}{}{KIT_LOSS}", missing.join(", ")),
        ))
    } else if !made.is_empty() {
        Some((true, format!("{KIT_MADE}{}{KIT_LOSS}", made.join(", "))))
    } else {
        None
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct UnlockBody {
    passphrase: super::auth_gateway::RecoveryField<String>,
    /// The owner read what is lost without a saved kit, and goes on.
    #[serde(default)]
    without_recovery_kit: bool,
    /// The owner has the file of the kit that Home made.
    #[serde(default)]
    recovery_kit_saved: bool,
}

pub(crate) async fn lock_status(State(state): State<GatewayState>) -> Response {
    status_response(&state.data_dir)
}

// Called before counting attempts or reading the body, then again under the
// vault guard before a slow unlock can commit.
pub(in crate::api) fn owner_session(
    dir: &Path,
    headers: &HeaderMap,
    wrap: bool,
) -> Result<gateway::HomeLaunchTokenContext> {
    let context = gateway::require_home_page_or_cli_launch_context(dir, headers)?;
    let auth_dir = gateway::home_launch_auth_data_dir(dir);
    let proof = context.proof_binding_id().context(OWNER_REQUIRED)?;
    let principal = auth::load_principal_for_proof_binding(&auth_dir, proof)?;
    let cli = !headers.contains_key("origin");
    let wallet = proof.starts_with("proof:signin-wallet:");
    anyhow::ensure!(
        verify_ready(&auth_dir)?.owner_setup_completed()
            && principal.principal_id == context.principal_id()
            && principal.kind == auth::PrincipalKind::Human
            && principal.retired_at.is_none()
            && auth::is_admin(&principal)
            && !(wrap && wallet)
            && (auth::active_passkey(&principal) || (!cli && wallet)),
        OWNER_REQUIRED
    );
    Ok(context)
}

pub(crate) async fn unlock(
    State(state): State<GatewayState>,
    Extension(tasks): Extension<KeyTasks>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    Json(body): Json<UnlockBody>,
) -> Response {
    let wrap = uri.path() == "/api/auth/home/wrap-keys";
    let dir = state.data_dir.clone();
    // Acquire the FIFO gate and KDF capacity before occupying a blocking
    // worker. Shutdown can close admission while either wait is pending.
    let gate = wallet::operation(&dir).lock_owned().await;
    let permit = match wallet::KDF.acquire().await {
        Ok(permit) => permit,
        Err(error) => return refusal(error.into()),
    };
    let (request, _live) = tokio::sync::oneshot::channel::<()>();
    let (opened, opener) = (state.clone(), headers.clone());
    let draining = tasks.0.clone();
    let response = tasks
        .run(move || {
            let registry = state.provider_registry.as_deref();
            if wrap && !body.without_recovery_kit {
                let asks =
                    home_lock_status(&dir).is_ok_and(|s| s.kek_backend == "legacy-plaintext");
                let question = match kit_question(&dir) {
                    Ok(question) => question.filter(|_| asks),
                    Err(_) => return refusal(anyhow!(CHECK_FAILED)),
                };
                if let Some((_, question)) =
                    question.filter(|(made, _)| !(*made && body.recovery_kit_saved))
                {
                    return (StatusCode::PRECONDITION_REQUIRED, question).into_response();
                }
            }
            let result = change_keys(&state, &headers, &body.passphrase, wrap, || {
                // During shutdown a detached, vault-only change drains before
                // the final lock. Provider delivery always needs a live request.
                request.is_closed()
                    && (!*draining.borrow() || registry.is_some() || wallet::has_bridge(&dir))
            });
            drop(permit);
            drop(gate);
            match result {
                Ok(()) => {
                    if !wrap && HomeKeyVault::resume_startup(&dir).is_err() {
                        tracing::warn!("Home could not resume deferred startup work");
                    }
                    status_response(&dir)
                }
                Err(error) => refusal(error),
            }
        })
        .await;
    if !wrap && response.status().is_success() {
        if let Ok(owner) = owner_session(&opened.data_dir, &opener, false) {
            gateway::provision_deferred_default_evm_wallet(&opened, owner.session_id()).await;
        }
    }
    response
}

pub(crate) async fn lock(
    State(state): State<GatewayState>,
    Extension(tasks): Extension<KeyTasks>,
    headers: HeaderMap,
) -> Response {
    let dir = state.data_dir;
    let gate = wallet::operation(&dir).lock_owned().await;
    tasks
        .run(move || {
            let _gate = gate;
            let Ok(owner) = owner_session(&dir, &headers, false) else {
                return (StatusCode::FORBIDDEN, OWNER_REQUIRED).into_response();
            };
            if home_lock_status(&dir).is_ok_and(|s| s.kek_backend == "legacy-plaintext") {
                return (StatusCode::UNPROCESSABLE_ENTITY, NO_PASSPHRASE).into_response();
            }
            if let Err(error) = wallet::lock_under_gate(
                &dir,
                &gateway::home_launch_auth_data_dir(&dir),
                state.provider_registry.as_deref(),
                Some(owner.principal_id()),
                "owner locked home",
            ) {
                return refusal(error);
            }
            status_response(&dir)
        })
        .await
}

/// What the passkey confirms for another passphrase.
pub(crate) const CHANGE: &str = "home.passphrase.change";
const WRONG_PASSPHRASE: &str = "That is not the passphrase you have now. Nothing was changed.";
const LOCKED_NOW: &str = "Home is locked. Unlock it first.";
const CONFIRM: &str = "Home needs your fingerprint, face or PIN again. Press the button once more.";
const NOT_CHANGED: &str =
    "Home could not change the passphrase. The one you have now still opens it.";
const UNRECORDED: &str = "Home could not save this change in its security record.";
const APPS_KEEP_OLD: &str =
    "Home locked itself, because its apps did not take the change. Unlock it with the new passphrase.";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ChangeBody {
    passphrase: super::auth_gateway::RecoveryField<String>,
    new_passphrase: super::auth_gateway::RecoveryField<String>,
    step_up_token: super::auth_gateway::RecoveryField<String>,
}

/// Another passphrase for an open Home. As at a lock, everybody stays signed
/// in; here also everything stays open, and the next unlock needs the new one.
pub(crate) async fn change_passphrase(
    State(state): State<GatewayState>,
    Extension(tasks): Extension<KeyTasks>,
    headers: HeaderMap,
    Json(body): Json<ChangeBody>,
) -> Response {
    let gate = wallet::operation(&state.data_dir).lock_owned().await;
    let permit = match wallet::KDF.acquire().await {
        Ok(permit) => permit,
        Err(error) => return refusal(error.into()),
    };
    let (request, _live) = tokio::sync::oneshot::channel::<()>();
    tasks
        .run(move || {
            let _held = (gate, permit);
            let go_on = || {
                anyhow::ensure!(!request.is_closed(), NOT_CHANGED);
                Ok(())
            };
            // `note` is for a change that is done and left something to say.
            match change(&state, &headers, &body, &go_on) {
                Ok(note) => Json(serde_json::json!({ "note": note })).into_response(),
                Err(error) => refuse(error, NOT_CHANGED),
            }
        })
        .await
}

/// Home's own page asked for the passkey just now, for this and nothing else.
/// The yes is used up only after `prepare` had nothing against going on.
fn confirmed_on_home_page(
    dir: &Path,
    headers: &HeaderMap,
    session: &gateway::HomeLaunchTokenContext,
    token: &str,
    prepare: impl FnOnce() -> Result<()>,
) -> Result<()> {
    let launch = gateway::require_home_launch_token_binding(dir, headers, &["home"])?;
    gateway::require_hosted_step_up_launch(session, &launch)?;
    let (request, once) = (serde_json::json!({}), (false, |_: &_| prepare()));
    gateway::consume_passkey_step_up_for_effect(dir, token, &launch, 180, CHANGE, &request, once)?;
    Ok(())
}

fn change(
    state: &GatewayState,
    headers: &HeaderMap,
    body: &ChangeBody,
    go_on: &dyn Fn() -> Result<()>,
) -> Result<Option<&'static str>> {
    let dir = &*state.data_dir;
    let owner = || owner_session(dir, headers, true).map_err(|_| anyhow!(OWNER_REQUIRED));
    let session = owner()?;
    anyhow::ensure!(
        custody::passphrase_fits(&body.passphrase, false)
            && custody::passphrase_fits(&body.new_passphrase, true),
        LENGTH
    );
    // No key file changes while an update is unfinished.
    let _accepted = crate::update_controller::accepted_installation(dir)?;
    // The yes with the passkey comes first, so nobody tries passphrases without
    // it. It is used up only when the passphrase is right and Home can go on.
    let (mut next, mut confirmed) = (None, false);
    confirmed_on_home_page(dir, headers, &session, &body.step_up_token, || {
        confirmed = true;
        let (present, new) = (body.passphrase.to_string(), body.new_passphrase.to_string());
        next = Some(HomeKeyVault::next_passphrase(
            dir,
            present.into(),
            new.into(),
        )?);
        go_on()
    })
    .map_err(
        |error| match error.is::<custody::HomePassphraseMismatch>() {
            true => anyhow!(WRONG_PASSPHRASE),
            false if !confirmed => anyhow!(CONFIRM),
            false => error,
        },
    )?;
    // Deriving the keys took a while.
    anyhow::ensure!(
        owner()?.principal_id() == session.principal_id(),
        OWNER_REQUIRED
    );
    let auth = gateway::home_launch_auth_data_dir(dir);
    let lock = |why| {
        let registry = state.provider_registry.as_deref();
        let locked =
            wallet::lock_under_gate(dir, &auth, registry, Some(session.principal_id()), why);
        if let Err(error) = locked {
            tracing::warn!(%error, "the lock after a change of the passphrase is not finished");
        }
    };
    if let Err(error) = HomeKeyVault::change_passphrase(dir, next.context(NOT_CHANGED)?) {
        if error.to_string() == custody::CHANGE_UNSURE {
            lock("the change of the home passphrase is not certain");
        }
        return Err(error);
    }
    // The apps' own process still has the key from before, and reads nothing
    // until it has the new one.
    let apps = tokio::runtime::Handle::current().block_on(open_managed(dir));
    let recorded = custody::record_home_audit(
        &auth,
        "auth.home.passphrase_changed",
        Some(session.principal_id()),
        "owner changed the home passphrase",
        "ok",
    );
    if apps.is_err() {
        lock("the apps did not take the new home key");
        return Ok(Some(APPS_KEEP_OLD));
    }
    Ok(recorded.is_err().then_some(UNRECORDED))
}

fn change_keys(
    state: &GatewayState,
    headers: &HeaderMap,
    passphrase: &str,
    wrap: bool,
    cancelled: impl Fn() -> bool,
) -> Result<()> {
    let (dir, registry) = (&*state.data_dir, state.provider_registry.as_deref());
    anyhow::ensure!(
        cfg!(feature = "passphrase-unlock"),
        PASSPHRASE_UNLOCK_DISABLED
    );
    let (plain, enc) = archive_paths(dir)?;
    anyhow::ensure!(
        !auth::archive_custody::key_lost(dir)?,
        auth::archive_custody::KEY_LOST
    );
    // The local command route also takes the exact text, spaces included.
    anyhow::ensure!(custody::passphrase_fits(passphrase, wrap), LENGTH);
    let key = Zeroizing::new(passphrase.to_owned());
    let go_on = || {
        anyhow::ensure!(!cancelled(), CHECK_FAILED);
        Ok(())
    };
    if wrap {
        // A new Home gets its first key here. An updated Home wraps the one it has.
        anyhow::ensure!(
            regular_file_present(&plain)? || !regular_file_present(&enc)?,
            NO_PLAINTEXT
        );
        let authorize = || {
            go_on()?;
            owner_session(dir, headers, true)
                .map(|session| session.principal_id().to_owned())
                .map_err(|_| anyhow!(OWNER_REQUIRED))
        };
        let accepted = crate::update_controller::accepted_installation(dir)?;
        wallet::require_wallet(dir, registry)?;
        // A wrap ends with Home locked. Confirm that transition before
        // writing the archive. Custody checks the owner again after derivation.
        let owner = authorize()?;
        let wrapped = wallet::lock_under_gate(
            dir,
            &gateway::home_launch_auth_data_dir(dir),
            registry,
            Some(&owner),
            "owner wrapped home keys",
        )
        .and_then(|()| custody::wrap(dir, key.clone(), authorize));
        if let Err(error) = wrapped {
            wallet::restore_existing(dir, registry);
            return Err(error);
        }
        // The wallet key moves once the wallet confirms it, so open Home for
        // that and close it again. The passphrase is set if this fails, and the
        // owner sees why and unlocks with it.
        let held = accepted.as_ref().map(|accepted| &accepted.installation);
        wallet::open_home_wallet(dir, registry, key, held, &go_on, || {
            go_on()?;
            let owner = owner_session(dir, headers, true).map_err(|_| anyhow!(OWNER_REQUIRED))?;
            Ok((owner.principal_id().to_owned(), owner.session_id))
        })?;
        let closed = wallet::closed_reason(dir);
        wallet::lock_under_gate(
            dir,
            &gateway::home_launch_auth_data_dir(dir),
            registry,
            Some(&owner),
            "owner wrapped home keys",
        )?;
        return closed.map_or(Ok(()), |reason| Err(anyhow!(reason)));
    }
    if !regular_file_present(&enc)? {
        anyhow::bail!(if regular_file_present(&plain)? {
            PLAINTEXT_PRESENT
        } else {
            NO_WRAPPED_KEY
        });
    }
    let session = std::sync::OnceLock::new();
    wallet::open_home_wallet(dir, registry, key, None, &go_on, || {
        go_on()?;
        let owner = owner_session(dir, headers, false).map_err(|_| anyhow!(OWNER_REQUIRED))?;
        let _ = session.set(owner.session_id.clone());
        Ok((owner.principal_id().to_owned(), owner.session_id))
    })?;
    // The owner signed in while nobody could read or make their Profile. Home
    // is open now, whatever becomes of this.
    if let Some(session) = session.get() {
        if let Err(error) = super::auth_gateway::owner_opened_home(state, session) {
            tracing::warn!(
                "the owner's account is not finished until they sign in again: {error:#}"
            );
        }
    }
    Ok(())
}

fn refusal(error: anyhow::Error) -> Response {
    refuse(error, CHECK_FAILED)
}

/// `otherwise` is said about what has no words of its own for a person.
fn refuse(error: anyhow::Error, otherwise: &'static str) -> Response {
    if error.is::<custody::HomePassphraseMismatch>() {
        return (StatusCode::UNAUTHORIZED, FAILED).into_response();
    }
    if error.is::<custody::HomeLockedError>() {
        return (StatusCode::LOCKED, LOCKED_NOW).into_response();
    }
    if error.is::<tokio::sync::AcquireError>() {
        return (StatusCode::SERVICE_UNAVAILABLE, UNAVAILABLE).into_response();
    }
    let message = error.to_string();
    match message.as_str() {
        wallet::AUDIT_FAILED => {
            (StatusCode::SERVICE_UNAVAILABLE, wallet::AUDIT_FAILED).into_response()
        }
        wallet::UNCONFIRMED
        | wallet::MIGRATION
        | crate::update_controller::UPDATE_UNFINISHED
        | crate::update_controller::UPDATE_UNCHECKED => {
            (StatusCode::CONFLICT, message).into_response()
        }
        text if wallet::is_wallet_refusal(text) => (StatusCode::CONFLICT, message).into_response(),
        STOP_FAILED | APPS_UNREADY => (StatusCode::SERVICE_UNAVAILABLE, message).into_response(),
        OWNER_REQUIRED => (StatusCode::FORBIDDEN, OWNER_REQUIRED).into_response(),
        WRONG_PASSPHRASE => (StatusCode::UNAUTHORIZED, message).into_response(),
        CONFIRM => (StatusCode::PRECONDITION_REQUIRED, message).into_response(),
        custody::SAME_PASSPHRASE | custody::CHANGE_UNSURE => {
            (StatusCode::CONFLICT, message).into_response()
        }
        custody::OTHER_ARCHIVE_KEY | auth::archive_custody::KEY_LOST => {
            (StatusCode::CONFLICT, message).into_response()
        }
        PLAINTEXT_PRESENT | NO_WRAPPED_KEY | NO_PLAINTEXT | LENGTH | NO_PASSPHRASE => {
            (StatusCode::UNPROCESSABLE_ENTITY, message).into_response()
        }
        PASSPHRASE_UNLOCK_DISABLED => {
            (StatusCode::SERVICE_UNAVAILABLE, PASSPHRASE_UNLOCK_DISABLED).into_response()
        }
        _ => {
            tracing::warn!("Home refused a key change: {error:#}");
            (StatusCode::SERVICE_UNAVAILABLE, otherwise).into_response()
        }
    }
}

pub(crate) fn home_lock_status(dir: &Path) -> Result<HomeLockStatus> {
    let (plain, enc) = archive_paths(dir)?;
    let legacy = regular_file_present(&plain)?;
    let wallet = wallet::has_existing_key(dir);
    let kek_backend = if std::fs::symlink_metadata(&enc).is_ok() {
        match custody::WrappedHomeKeyEnvelopeV1::read(&enc, "recovery-archive") {
            Ok(envelope) if envelope.passphrase_backend() => "passphrase-argon2id",
            _ => "unsupported",
        }
    } else if legacy || wallet {
        "legacy-plaintext"
    } else {
        "none"
    };
    let stopped = kek_backend == "passphrase-argon2id"
        && auth::reads::protection_waits_for_unlock(dir).unwrap_or(false);
    Ok(HomeLockStatus {
        protection_stopped: stopped.then(|| auth::reads::what_unlock_protects(dir).to_owned()),
        // A malformed or linked envelope cannot authorize reads, even if
        // the vault still holds a key from a previously valid envelope.
        locked: kek_backend == "unsupported" || auth::reads::archive_key_state(dir)?.locked,
        kek_backend: kek_backend.to_string(),
        legacy_plaintext_keys_present: legacy || wallet,
        later: later_at(dir).is_some(),
        wallet_closed: HomeKeyVault::is_unlocked(dir)
            .then(|| wallet::closed_reason(dir))
            .flatten()
            .map(str::to_owned),
        lock_unfinished: unfinished_lock(dir),
    })
}

fn archive_paths(dir: &Path) -> Result<(PathBuf, PathBuf)> {
    let root = elastos_common::localhost::rooted_localhost_fs_path(dir, "ElastOS/System/Auth")
        .context("invalid auth state root")?;
    let plain = root.join("recovery-archive.key");
    Ok((plain.clone(), plain.with_extension("key.enc")))
}

fn regular_file_present(path: &Path) -> Result<bool> {
    Ok(
        crate::auth_state_files::observe_optional_regular_file_identity(path, "recovery key")?
            .is_some(),
    )
}

fn status_response(dir: &Path) -> Response {
    match home_lock_status(dir) {
        Ok(status) => Json(status).into_response(),
        Err(error) if error.to_string() == auth::archive_custody::KEY_LOST => (
            StatusCode::SERVICE_UNAVAILABLE,
            auth::archive_custody::KEY_LOST,
        )
            .into_response(),
        Err(_) => (StatusCode::SERVICE_UNAVAILABLE, STATUS_UNAVAILABLE).into_response(),
    }
}

#[cfg(test)]
#[tokio::test]
async fn closed_kdf_reports_unlock_unavailable() {
    let permits = tokio::sync::Semaphore::new(0);
    permits.close();
    let response = refusal(permits.acquire().await.unwrap_err().into());
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    let body = axum::body::to_bytes(response.into_body(), 128)
        .await
        .unwrap();
    assert_eq!(body, "Home unlock is unavailable");
}

#[cfg(test)]
#[tokio::test]
async fn home_errors_show_only_known_guidance() {
    for (error, status, expected) in [
        (
            anyhow!("private detail"),
            StatusCode::SERVICE_UNAVAILABLE,
            "Home could not finish the key check",
        ),
        (
            anyhow!(PASSPHRASE_UNLOCK_DISABLED),
            StatusCode::SERVICE_UNAVAILABLE,
            "This version of Home cannot unlock with a passphrase.",
        ),
        (
            anyhow!(wallet::UNCONFIRMED),
            StatusCode::CONFLICT,
            "The wallet provider did not confirm the lock.",
        ),
    ] {
        let response = refusal(error);
        assert_eq!(response.status(), status);
        assert_eq!(
            axum::body::to_bytes(response.into_body(), 256)
                .await
                .unwrap(),
            expected
        );
        assert!(is_displayable_home_lock_error(expected));
    }
    assert!(!is_displayable_home_lock_error("private detail"));
}

/// The page shows the sentence, and the log keeps the reason.
#[cfg(test)]
#[test]
fn an_unnamed_refusal_keeps_its_reason_in_the_log() {
    let error = || anyhow!("the reason below").context(CHECK_FAILED);
    // The log line is known after one call, also when other tests run.
    refusal(error());
    let log = tempfile::NamedTempFile::new().unwrap();
    let writer = std::sync::Mutex::new(log.reopen().unwrap());
    let lines = tracing_subscriber::fmt().with_writer(writer).finish();
    let response = tracing::subscriber::with_default(lines, || refusal(error()));
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    let text = std::fs::read_to_string(log.path()).unwrap();
    assert!(text.contains("the reason below"), "{text}");
}

#[cfg(test)]
#[test]
fn home_unlock_wipes_passphrase_on_late_rejection() {
    super::auth_gateway::assert_recovery_rejection::<UnlockBody>(
        r#"{"passphrase":"test Home passphrase","zzz_unknown":0}"#,
        1,
    );
    super::auth_gateway::assert_recovery_rejection::<ChangeBody>(
        r#"{"passphrase":"test Home passphrase","new_passphrase":"another passphrase","step_up_token":"yes","zzz_unknown":0}"#,
        3,
    );
}

#[cfg(all(test, feature = "passphrase-unlock"))]
pub(crate) mod test_hooks {
    /// Whether a change was handed to a worker, which then runs it even
    /// when its request goes away.
    pub(crate) fn admitted(tasks: &super::KeyTasks) -> bool {
        tasks.0.receiver_count() > 0
    }

    /// Poll `request` until its change is `admitted`, and then let it go. Tests
    /// share the slots of the key calculation, so `slots` holds both at first:
    /// before the change has one, letting go would only cancel it.
    pub(crate) async fn detach<T: std::fmt::Debug>(
        request: impl std::future::Future<Output = T>,
        slots: tokio::sync::SemaphorePermit<'_>,
        admitted: impl Fn() -> bool,
    ) {
        let mut request = std::pin::pin!(request);
        assert!(futures_util::poll!(&mut request).is_pending());
        assert!(!admitted(), "both slots were taken");
        drop(slots);
        let limit = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while !admitted() {
            assert!(futures_util::poll!(&mut request).is_pending());
            assert!(std::time::Instant::now() < limit, "the change never began");
            tokio::task::yield_now().await;
        }
    }
}
