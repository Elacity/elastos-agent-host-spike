//! System's Move section: a person takes their things to another Home, or
//! brings them here. Every step is the person's own; the owner of this Home
//! has no other way to it than anybody else.
use super::*;
use crate::api::auth_gateway;
use crate::auth::setup_lifecycle::person_left;
use crate::person_move::{self, arriving, leaving, Person};
use elastos_wallet_contract::WalletProviderOperationV2;
use std::collections::BTreeMap;
use std::sync::{LazyLock, Mutex, PoisonError};

const READY: &str = "person.move.ready";
const CLEAR: &str = "person.move.clear";

/// What somebody who finished a move can still do here: sign in and out, look,
/// open System, and decide about the move.
const OPEN_AFTER_A_MOVE: &[&str] = &[
    "/api/apps/system/move/:step",
    "/api/apps/home/launch",
    "/api/auth/btc/challenge",
    "/api/auth/btc/verify",
    "/api/auth/evm/challenge",
    "/api/auth/evm/verify",
    "/api/auth/home/lock",
    "/api/auth/home/unlock",
    "/api/auth/owner-recovery/begin",
    "/api/auth/owner-recovery/complete",
    "/api/auth/passkey-step-up/begin",
    "/api/auth/passkey-step-up/cancel",
    "/api/auth/passkey-step-up/complete",
    "/api/auth/passkey/authenticate/begin",
    "/api/auth/passkey/authenticate/cancel",
    "/api/auth/passkey/authenticate/complete",
    "/api/auth/passkey/register/begin",
    "/api/auth/passkey/register/complete",
    "/api/auth/recovery/full-export",
    "/api/auth/sessions/:session_id/revoke",
    "/api/auth/sessions/refresh",
    "/api/auth/sessions/sign-out",
    "/api/auth/wallet/cancel",
    "/api/auth/wallet/signin/begin",
    "/api/auth/wallet/signin/complete",
    "/api/auth/wallet/signin/phone",
    "/api/auth/wallet/signin/select",
];

/// The refusal for a request that would change something for a person who
/// finished a move. `None` lets it pass.
pub(super) fn refusal(data_dir: &FsPath, request: &axum::extract::Request) -> Option<Response> {
    if request.method().is_safe() || !person_move::anybody_leaves(data_dir) {
        return None;
    }
    let route = request.extensions().get::<axum::extract::MatchedPath>();
    if route.is_some_and(|route| OPEN_AFTER_A_MOVE.contains(&route.as_str())) {
        return None;
    }
    let reads = route.is_some_and(|route| {
        route.as_str() == gateway_guest_saves::PROVIDER
            && gateway_guest_saves::only_reads(request.uri().path())
    });
    if reads
        || !gateway_home_token::signed_principals(data_dir, request.headers())
            .iter()
            .any(|person| person_move::closed(data_dir, person))
    {
        return None;
    }
    Some(refuse(
        StatusCode::FORBIDDEN,
        "moved_away",
        person_move::CLOSED,
    ))
}

fn refuse(status: StatusCode, code: &str, words: &str) -> Response {
    let body = serde_json::json!({
        "status": "error", "code": code, "error": words, "message": words,
    });
    (status, Json(body)).into_response()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Step {
    #[serde(default)]
    step_up_token: String,
    #[serde(default)]
    code: String,
    #[serde(default)]
    anyway: bool,
    /// What the person saw as changed when they said that it may go.
    #[serde(default)]
    changed: Vec<String>,
}

/// The work that goes on after a step was answered, for each person.
#[derive(Clone, Default)]
struct Work {
    now: Option<&'static str>,
    problem: Option<String>,
}
type Works = BTreeMap<(PathBuf, String), Work>;
static WORKS: LazyLock<Mutex<Works>> = LazyLock::new(Default::default);

fn works() -> std::sync::MutexGuard<'static, Works> {
    WORKS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Does `work` in the background. The page asks how it goes.
fn begin(
    home: &FsPath,
    person: &Person,
    now: &'static str,
    work: impl FnOnce() -> anyhow::Result<()> + Send + 'static,
) -> anyhow::Result<()> {
    let who = (home.to_path_buf(), person.id.clone());
    {
        let mut works = works();
        let entry = works.entry(who.clone()).or_default();
        anyhow::ensure!(
            entry.now.is_none(),
            person_move::told(say!("server.this_home_is_still_busy_with_the_step_before"))
        );
        *entry = Work {
            now: Some(now),
            problem: None,
        };
    }
    tokio::spawn(async move {
        let done = tokio::task::spawn_blocking(work)
            .await
            .unwrap_or_else(|error| Err(error.into()));
        let problem = done.err().map(|error| person_move::words(&error));
        works().insert(who, Work { now: None, problem });
    });
    Ok(())
}

fn person(state: &GatewayState, headers: &HeaderMap) -> anyhow::Result<Person> {
    Ok(Person::of(&auth_gateway::moving_person(state, headers)?))
}

async fn view(
    state: &GatewayState,
    headers: &HeaderMap,
    person: &Person,
) -> anyhow::Result<serde_json::Value> {
    let home = &state.data_dir;
    let mut save_first = false;
    if let Some(arriving) = arriving::of(home, &person.id)? {
        if arriving.stage < arriving::Stage::Opening {
            let moved = arriving.person().ok().map(|person| person.id);
            let asked = auth_gateway::save_before_opening(state, headers, moved.as_deref()).await;
            // The last word is said when the person opens their things.
            save_first = asked.unwrap_or_default();
        }
    }
    let work = works()
        .get(&(home.to_path_buf(), person.id.clone()))
        .cloned()
        .unwrap_or_default();
    let (home, id) = (home.to_path_buf(), person.id.clone());
    tokio::task::spawn_blocking(move || {
        Ok(serde_json::json!({
            "on": true,
            "leaving": leaving::view(&home, &id)?,
            "arriving": arriving::view(&home, &id)?,
            "now": work.now,
            "problem": work.problem,
            "save_first": save_first,
            "label": auth_gateway::MOVE_LABEL,
        }))
    })
    .await?
}

fn answer(shown: anyhow::Result<serde_json::Value>) -> Response {
    match shown {
        Ok(view) => Json(view).into_response(),
        Err(error) => refuse(StatusCode::CONFLICT, "move", &person_move::words(&error)),
    }
}

/// Off, the page hears only that, and shows nothing.
pub(super) async fn read(State(state): State<GatewayState>, headers: HeaderMap) -> Response {
    if !person_move::enabled(&state.data_dir) {
        return Json(serde_json::json!({"on": false})).into_response();
    }
    let person = match person(&state, &headers) {
        Ok(person) => person,
        Err(_) => return refuse(StatusCode::FORBIDDEN, "sign_in", SIGN_IN),
    };
    // Somebody is looking, so the old Home is asked now and not in a while.
    if let (Some(registry), Ok(Some(arriving))) = (
        &state.provider_registry,
        arriving::of(&state.data_dir, &person.id),
    ) {
        if arriving.stage != arriving::Stage::Over {
            arriving::work(&state.data_dir, registry, &arriving.parcel);
        }
    }
    answer(view(&state, &headers, &person).await)
}

const SIGN_IN: &str = say!("server.sign_in_with_your_passkey_first");

pub(super) async fn step(
    State(state): State<GatewayState>,
    Path(step): Path<String>,
    headers: HeaderMap,
    Json(input): Json<Step>,
) -> Response {
    if !person_move::enabled(&state.data_dir) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let person = match person(&state, &headers) {
        Ok(person) => person,
        Err(_) => return refuse(StatusCode::FORBIDDEN, "sign_in", SIGN_IN),
    };
    // A step goes to its end also when the page goes away.
    let done = tokio::spawn(async move {
        let done = match step.as_str() {
            "ready" => ready(&state, &headers, &person, &input).map(|()| None),
            "finish" => finish(&state, &headers, &person, input)
                .await
                .map(|()| None),
            "stay" => leaving::stay(&state.data_dir, &person.id, input.anyway).map(|()| None),
            "clear" => clear(&state, &headers, &person, &input).await.map(Some),
            "bring" => bring(&state, &person, &input).map(|()| None),
            "open" => open(&state, &headers, &person).await.map(Some),
            "forget" => arriving::forget(&state.data_dir, &person.id).map(|()| None),
            _ => return StatusCode::NOT_FOUND.into_response(),
        };
        match done {
            Ok(Some(response)) => response,
            Ok(None) => answer(view(&state, &headers, &person).await),
            Err(error) => answer(Err(error)),
        }
    });
    done.await
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

fn approved(
    state: &GatewayState,
    headers: &HeaderMap,
    token: &str,
    operation: &str,
    intent: &serde_json::Value,
) -> anyhow::Result<()> {
    let home = &state.data_dir;
    let launch =
        require_home_launch_token_binding(home, headers, &[HOME_CAPSULE_ID, SYSTEM_CAPSULE_ID])?;
    consume_passkey_step_up_token(home, token, &launch, 180, operation, intent)
        .map_err(|_| person_move::told(say!("server.confirm_this_step_with_your_passkey")))
}

fn ready(
    state: &GatewayState,
    headers: &HeaderMap,
    person: &Person,
    input: &Step,
) -> anyhow::Result<()> {
    let intent = serde_json::json!({"principal_id": person.id});
    approved(state, headers, &input.step_up_token, READY, &intent)?;
    let (home, who) = (state.data_dir.clone(), person.clone());
    begin(&state.data_dir, person, "ready", move || {
        leaving::get_ready(&home, &who).map(|_| ())
    })
}

async fn finish(
    state: &GatewayState,
    headers: &HeaderMap,
    person: &Person,
    input: Step,
) -> anyhow::Result<()> {
    let home = &state.data_dir;
    // From here on nothing new is saved for this person. When a later step
    // fails, `last` is let go and everything is open again.
    let last = leaving::begin_finish(home, person)?;
    let record = auth_gateway::moving_person(state, headers)?;
    let keys =
        auth_gateway::keys_for_new_home(state, headers, &record, input.step_up_token).await?;
    let keys = elastos_wallet_contract::recovery_json_bytes(&keys)?;
    let authority = wallet_authority(state, headers)?;
    let requests = WalletProviderOperationV2::ListApprovals {
        include_resolved: true,
    };
    let mut requests = runtime_wallet_data(state, &authority, requests).await?;
    let keys = person_move::Keys::new(&keys, &requests["approval_requests"].take())?;
    end_other_windows(state, headers, person).await?;
    let data_dir = home.clone();
    begin(home, person, "finish", move || {
        leaving::finish(&data_dir, last, &keys).map(|_| ())
    })
}

/// Other windows and devices of this person are signed out, and what runs for
/// them ends.
async fn end_other_windows(
    state: &GatewayState,
    headers: &HeaderMap,
    person: &Person,
) -> anyhow::Result<()> {
    let home = &state.data_dir;
    let here =
        require_home_launch_token_binding(home, headers, &[HOME_CAPSULE_ID, SYSTEM_CAPSULE_ID])?;
    let now = crate::auth::now_ts();
    let auth_dir = home_launch_auth_data_dir(home);
    let sessions = crate::auth::load_auth_state(&auth_dir)?.sessions;
    for session in sessions {
        let grant = session.grant;
        if grant.principal_id == person.id
            && session.revoked_at.is_none()
            && grant.session_id != here.context.session_id()
        {
            crate::auth::revoke_session_grant(&auth_dir, &grant.session_id, now)?;
        }
    }
    drop_frame_shells_for(&person.id).await;
    end_holds_of_principal(state, &person.id).await
}

fn bring(state: &GatewayState, person: &Person, input: &Step) -> anyhow::Result<()> {
    let registry = state.provider_registry.as_ref().ok_or_else(|| {
        person_move::told(say!("server.this_home_has_no_connection_to_other_homes"))
    })?;
    let arriving = arriving::bring(&state.data_dir, person, &input.code)?;
    arriving::work(&state.data_dir, registry, &arriving.parcel);
    Ok(())
}

async fn open(
    state: &GatewayState,
    headers: &HeaderMap,
    person: &Person,
) -> anyhow::Result<Response> {
    // One at a time, and whoever comes second finds everything open.
    static ONE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _one = ONE.lock().await;
    let home = &state.data_dir;
    let arriving = arriving::of(home, &person.id)?
        .ok_or_else(|| person_move::told(say!("server.bring_a_move_code_first")))?;
    if arriving.stage >= arriving::Stage::There {
        return Ok(answer(view(state, headers, person).await));
    }
    let moved = arriving.person()?;
    let keys = arriving::keys(home, &arriving)?;
    // Asked before a single file gets its place: whose account this is, and
    // that this passkey may open it.
    let bundle = auth_gateway::check_moved_keys(state, headers, keys.bundle()?, &moved).await?;
    let (dir, parcel) = (home.clone(), arriving.parcel.clone());
    tokio::task::spawn_blocking(move || arriving::put_into_place(&dir, &parcel)).await??;
    let (account, complete) =
        auth_gateway::open_moved_account(state, headers, bundle, &moved).await?;
    if complete {
        let arriving = arriving::of_parcel(home, &arriving.parcel)?;
        arriving::is_there(home, &arriving, &keys)?;
        if let Some(registry) = &state.provider_registry {
            arriving::work(home, registry, &arriving.parcel);
        }
    }
    Ok(auth_gateway::imported_response(state, headers, account))
}

async fn clear(
    state: &GatewayState,
    headers: &HeaderMap,
    person: &Person,
    input: &Step,
) -> anyhow::Result<Response> {
    let home = &state.data_dir;
    let leaving = leaving::may_clear(home, &person.id)?;
    let changed = if leaving.stage != leaving::Stage::Arrived {
        Vec::new()
    } else {
        let (dir, move_) = (home.clone(), leaving.clone());
        tokio::task::spawn_blocking(move || leaving::changed(&dir, &move_)).await??
    };
    if changed != input.changed {
        let words = say!("server.these_files_are_other_ones_here_than_on_your");
        let body = serde_json::json!({
            "status": "error", "code": "changed", "error": words, "message": words,
            "changed": changed,
        });
        return Ok((StatusCode::CONFLICT, Json(body)).into_response());
    }
    let intent = serde_json::json!({"move": leaving.parcel, "changed": changed});
    approved(state, headers, &input.step_up_token, CLEAR, &intent)?;
    // Wallet needs the person for this. Whatever comes later goes on after a stop.
    forget_wallet(state, headers).await?;
    leaving::clear_on(home, &leaving, leaving::Stage::Clearing)?;
    let (dir, move_) = (home.clone(), leaving.clone());
    tokio::task::spawn_blocking(move || leaving::remove_things(&dir, &move_)).await??;
    let left = person_left::left(home, &person.id)?;
    // Noted before the passkeys go. A stop between the two leaves at most a
    // passkey that opens nothing, and never a move that nobody can end.
    leaving::clear_on(home, &leaving, leaving::Stage::Unattended)?;
    {
        let manager = state.identity_manager()?;
        let mut manager = manager.lock().await;
        for credential in manager.credentials() {
            if left.credentials.contains(&credential.credential_id) {
                manager.revoke_credential(&credential.credential_id)?;
            }
        }
    }
    drop_frame_shells_for(&person.id).await;
    if let Err(error) = end_holds_of_principal(state, &person.id).await {
        tracing::warn!("what ran for a person who left did not end cleanly: {error:#}");
    }
    let (dir, parcel) = (home.clone(), leaving.parcel.clone());
    let cleared = tokio::task::spawn_blocking(move || leaving::end_clear(&dir, &parcel)).await??;
    let whole = cleared.left.iter().all(person_move::traces::is_known);
    let mut response = Json(serde_json::json!({
        "cleared": cleared,
        "whole": whole,
        "home_stays_yours": left.home_stays_theirs,
    }))
    .into_response();
    let secure = request_uses_tls(headers);
    crate::api::gateway::take_back_home_session_cookies(headers, secure, response.headers_mut());
    Ok(response)
}

fn wallet_authority(
    state: &GatewayState,
    headers: &HeaderMap,
) -> anyhow::Result<RuntimeWalletAuthority> {
    let home = &state.data_dir;
    let launch =
        require_home_launch_token_binding(home, headers, &[HOME_CAPSULE_ID, SYSTEM_CAPSULE_ID])?;
    runtime_wallet_authority(home, &launch)
}

/// The addresses of this Home's own Wallet are on the new Home. Here Wallet
/// lets go of them.
async fn forget_wallet(state: &GatewayState, headers: &HeaderMap) -> anyhow::Result<()> {
    let authority = wallet_authority(state, headers)?;
    let accounts = WalletProviderOperationV2::ListAccounts {
        include_revoked: false,
    };
    let accounts = runtime_wallet_data(state, &authority, accounts).await?;
    for account in accounts["accounts"].as_array().into_iter().flatten() {
        if let Some(account_id) = account["account_id"].as_str() {
            let remove = WalletProviderOperationV2::RevokeAccount {
                account_id: account_id.into(),
            };
            runtime_wallet_data(state, &authority, remove).await?;
        }
    }
    Ok(())
}
