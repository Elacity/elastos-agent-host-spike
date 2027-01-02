//! The owner's questions about the key store of this computer, and another
//! passphrase for an open Home.
use super::gateway::{self, GatewayState, HomeLaunchTokenContext};
use super::home_lock_gateway::{
    self as lock, given_up, owner_session, refusal, KeyTasks, CHECK_FAILED, LENGTH, OWNER_REQUIRED,
};
use crate::auth;
use crate::home_key_custody::{self as custody, HomeKeyVault, StoreOfKeeper, StoredKey};
use crate::home_key_slot as slot;
use crate::home_key_store::{self as store, the_store};
use crate::home_opens_itself as itself;
use crate::wallet_key_custody as wallet;
use anyhow::{anyhow, ensure, Result};
use axum::extract::State;
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use axum::{Extension, Json};
use serde::{Deserialize, Serialize};
use std::path::Path;
use zeroize::Zeroizing;

pub(super) const WRONG_PASSPHRASE: &str = say!("server.that_is_not_the_passphrase_of_this_home");
pub(super) const LOCKED_NOW: &str = say!("server.unlock_home_first");
pub(super) const SIGN_IN_AGAIN: &str = the_store!(" opens Home only after you sign in. Sign in again with your passkey, or open Home with your passphrase.");
pub(super) const CONFIRM: &str = say!("server.type_your_present_passphrase_or_confirm_with");
pub(super) const UNRECORDED: &str = say!("server.home_did_what_you_asked_but_it_could_not_save");
pub(super) const NOT_TURNED_ON: &str = say!("server.home_could_not_save_this_in_its_audit_record");
pub(super) const APPS_KEEP_OLD: &str = say!("server.your_new_passphrase_is_set_home_locked_itself");

pub(super) const CONFIRM_AGAIN: &str = say!("server.home_needs_your_fingerprint_face_or_pin_again");
pub(super) const NOT_CHANGED: &str = say!("server.home_could_not_change_the_passphrase_the_one");

/// A terminal's yes was for something else, or it has done its work.
pub(super) const NOT_COVERED: &str = say!("server.your_yes_in_home_was_not_for_this_or_the");

/// The place of this person keeps the passphrase too: in its card, behind the
/// code on their paper, and for the file of their space.
pub(super) const IN_A_HOUSEHOLD: &str =
    say!("server.in_a_household_this_passphrase_also_opens_your");

pub(super) const NOT_YOURS: &str = say!("server.that_is_not_the_passphrase_you_have_now");

/// What the passkey confirms for another passphrase.
pub(crate) const CHANGE: &str = "home.passphrase.change";
/// What it confirms when the owner no longer knows the passphrase.
pub(crate) const REPLACE: &str = "home.passphrase.replace";
pub(crate) fn replace_intent() -> serde_json::Value {
    serde_json::json!({ "schema": "elastos.home.passphrase.replace.intent/v1" })
}

pub(super) fn is_known(text: &str) -> bool {
    matches!(
        text,
        WRONG_PASSPHRASE
            | LOCKED_NOW
            | SIGN_IN_AGAIN
            | CONFIRM
            | CONFIRM_AGAIN
            | NOT_COVERED
            | IN_A_HOUSEHOLD
            | NOT_YOURS
            | UNRECORDED
            | NOT_TURNED_ON
            | APPS_KEEP_OLD
            | slot::OFF
            | slot::STALE
            | slot::UNFIT
            | slot::UNREADABLE
            | store::ABSENT
            | store::LOCKED
            | store::REFUSED
            | store::GONE
            | store::SILENT
            | wallet::WALLET_WAITS
            | wallet::WALLET_UNREAD
            | custody::SAME_PASSPHRASE
            | crate::key_keeper::token::STALE
            | auth::archive_custody::CHANGE_UNSURE
    )
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KeyStoreStatus {
    /// The owner turned it on for this Home.
    pub on: bool,
    /// This computer has a store that Home can try.
    pub offered: bool,
    /// What a button calls it.
    pub name: String,
    /// The same in a sentence.
    pub place: String,
    /// The owner signed in after Home was closed, so the store can open it.
    pub signed_in: bool,
    /// Why it did not open Home the last time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
    /// It was turned off, and an entry that opens nothing is still there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub left_behind: Option<String>,
}

fn answer(dir: &Path, signed_in: bool, left_behind: bool) -> Response {
    let state = slot::state(dir);
    let place = the_store!("");
    Json(KeyStoreStatus {
        on: state.on,
        offered: state.offered,
        name: store::SHORT_NAME.into(),
        // It begins a sentence elsewhere.
        place: place.replacen("The", "the", 1),
        signed_in,
        problem: state.problem.map(|problem| problem.to_string()),
        left_behind: left_behind.then(|| slot::LEFT_BEHIND.to_owned()),
    })
    .into_response()
}

/// The owner behind this request, who signed in with a passkey.
fn passkey_owner(dir: &Path, headers: &HeaderMap) -> Result<HomeLaunchTokenContext> {
    owner_session(dir, headers, true).map_err(|_| anyhow!(OWNER_REQUIRED))
}

struct Asked {
    state: GatewayState,
    headers: HeaderMap,
    owner: HomeLaunchTokenContext,
    request: tokio::sync::oneshot::Sender<()>,
    tasks: KeyTasks,
}

impl Asked {
    fn dir(&self) -> &Path {
        &self.state.data_dir
    }

    /// An error when the person no longer waits.
    fn go_on(&self) -> Result<()> {
        ensure!(
            !given_up(&self.request, &self.tasks, &self.state),
            CHECK_FAILED
        );
        Ok(())
    }

    /// A page that signed in before Home was closed has to sign in again.
    /// Otherwise Lock Home would hold nobody off who sits at that page.
    fn signed_in_since(&self) -> bool {
        gateway::passkey_since_closed(self.dir(), &self.headers, &self.owner)
    }

    fn record(&self, event: &str, words: &str) -> Result<()> {
        custody::record_home_audit(
            &gateway::home_launch_auth_data_dir(self.dir()),
            event,
            Some(self.owner.principal_id()),
            words,
            "ok",
        )
    }
}

/// One change of this Home at a time, on a worker that a lock at shutdown waits
/// for. `slow` is for whoever makes a key from a passphrase.
async fn asked(
    state: GatewayState,
    tasks: KeyTasks,
    headers: HeaderMap,
    slow: bool,
    change: impl FnOnce(&Asked) -> Result<Response> + Send + 'static,
) -> Response {
    let gate = wallet::operation(&state.data_dir).lock_owned().await;
    let permit = if slow {
        match wallet::KDF.acquire().await {
            Ok(permit) => Some(permit),
            Err(error) => return refusal(error.into()),
        }
    } else {
        None
    };
    let (request, _live) = tokio::sync::oneshot::channel::<()>();
    let worker = tasks.clone();
    worker
        .run(move || {
            let _held = (gate, permit);
            let owner = match passkey_owner(&state.data_dir, &headers) {
                Ok(owner) => owner,
                Err(error) => return refusal(error),
            };
            let asked = Asked {
                state,
                headers,
                owner,
                request,
                tasks,
            };
            change(&asked).unwrap_or_else(refusal)
        })
        .await
}

pub(crate) async fn status(
    State(state): State<GatewayState>,
    Extension(tasks): Extension<KeyTasks>,
    headers: HeaderMap,
) -> Response {
    asked(state, tasks, headers, false, |asked| {
        Ok(answer(asked.dir(), asked.signed_in_since(), false))
    })
    .await
}

/// Open Home without the passphrase, for an owner who just signed in.
pub(crate) async fn unlock(
    State(state): State<GatewayState>,
    Extension(tasks): Extension<KeyTasks>,
    headers: HeaderMap,
) -> Response {
    let (opened, opener) = (state.clone(), headers.clone());
    let response = asked(state, tasks, headers, false, |asked| {
        let dir = asked.dir();
        if HomeKeyVault::is_unlocked(dir) {
            return Ok(lock::status_response(dir));
        }
        ensure!(
            !auth::archive_custody::key_lost(dir)?,
            auth::archive_custody::KEY_LOST
        );
        ensure!(asked.signed_in_since(), SIGN_IN_AGAIN);
        // The store can take a while, and the owner may have signed out.
        let go_on = || asked.go_on();
        if crate::key_keeper::kept(dir).is_some() {
            lock::open_home(&asked.state, &asked.headers, StoreOfKeeper, true, &go_on)?;
        } else {
            let key = StoredKey(slot::open(dir)?);
            lock::open_home(&asked.state, &asked.headers, key, true, &go_on)?;
        }
        if HomeKeyVault::resume_startup(dir).is_err() {
            tracing::warn!("Home could not resume deferred startup work");
        }
        Ok(lock::status_response(dir))
    })
    .await;
    if response.status().is_success() {
        lock::opened_by_owner(&opened, &opener).await;
    }
    response
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PassphraseBody {
    passphrase: super::auth_gateway::RecoveryField<String>,
}

/// What the owner typed, when it can be a passphrase.
fn typed(passphrase: &str) -> Result<Zeroizing<String>> {
    ensure!(custody::passphrase_fits(passphrase, false), LENGTH);
    Ok(Zeroizing::new(passphrase.to_owned()))
}

fn in_plain_words(error: anyhow::Error) -> anyhow::Error {
    match error.is::<custody::HomePassphraseMismatch>() {
        true => anyhow!(WRONG_PASSPHRASE),
        false => error,
    }
}

fn not_yours(error: anyhow::Error) -> anyhow::Error {
    match error.is::<custody::HomePassphraseMismatch>() {
        true => anyhow!(NOT_YOURS),
        false => error,
    }
}

/// The owner types the passphrase for this, so nobody chooses the store without
/// knowing the way back.
pub(crate) async fn turn_on(
    State(state): State<GatewayState>,
    Extension(tasks): Extension<KeyTasks>,
    headers: HeaderMap,
    Json(body): Json<PassphraseBody>,
) -> Response {
    asked(state, tasks, headers, true, move |asked| {
        let dir = asked.dir();
        let authorize = || {
            asked.go_on()?;
            passkey_owner(dir, &asked.headers).map(drop)
        };
        slot::let_open(dir, typed(&body.passphrase)?, &authorize).map_err(in_plain_words)?;
        let recorded = asked.record(
            "auth.home.key_store_on",
            "owner let the key store of this computer open home",
        );
        if recorded.is_err() {
            slot::turn_off(dir)?;
            return Err(anyhow!(NOT_TURNED_ON));
        }
        Ok(answer(dir, asked.signed_in_since(), false))
    })
    .await
}

/// From now on only the passphrase opens Home, so the owner shows that they
/// know it.
pub(crate) async fn turn_off(
    State(state): State<GatewayState>,
    Extension(tasks): Extension<KeyTasks>,
    headers: HeaderMap,
    Json(body): Json<PassphraseBody>,
) -> Response {
    asked(state, tasks, headers, true, move |asked| {
        let dir = asked.dir();
        slot::check(dir, typed(&body.passphrase)?).map_err(in_plain_words)?;
        asked.go_on()?;
        passkey_owner(dir, &asked.headers)?;
        let left_behind = slot::turn_off(dir)?;
        asked
            .record(
                "auth.home.key_store_off",
                "owner stopped the key store of this computer from opening home",
            )
            .map_err(|_| anyhow!(UNRECORDED))?;
        Ok(answer(dir, asked.signed_in_since(), left_behind))
    })
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ChangeBody {
    /// The passphrase that Home has now. Without it the owner says that they no
    /// longer know it. Home has to be open for that, so its keys are there.
    #[serde(default)]
    passphrase: Option<super::auth_gateway::RecoveryField<String>>,
    /// The passkey's yes on Home's own page: to [`CHANGE`], or to [`REPLACE`]
    /// when the owner no longer knows the passphrase.
    #[serde(default)]
    step_up_token: Option<super::auth_gateway::RecoveryField<String>>,
    /// From a terminal: the owner no longer knows the passphrase. The passkey has
    /// just approved exactly that.
    #[serde(default)]
    forgotten: bool,
    new_passphrase: super::auth_gateway::RecoveryField<String>,
}

/// What the passkey confirms for a Home that opens by itself.
pub(crate) const OPEN_ITSELF: &str = "home.opens-by-itself.on";
pub(super) const NOT_ON: &str = say!("server.home_could_not_turn_this_on_after_a_restart");
pub(super) const NOT_OFF: &str = say!("server.home_could_not_turn_this_off_try_again");

/// The routes with which an owner lets Home open by itself, or stops that.
pub(super) fn opening_routes() -> axum::Router<GatewayState> {
    use axum::{extract::DefaultBodyLimit, routing::post};
    axum::Router::new()
        .route(
            "/api/auth/home/open-by-itself",
            post(open_itself).layer(DefaultBodyLimit::max(40 * 1024)),
        )
        .route("/api/auth/home/stay-locked", post(stay_locked))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct OpenItselfBody {
    passphrase: super::auth_gateway::RecoveryField<String>,
    step_up_token: super::auth_gateway::RecoveryField<String>,
}

/// The owner of a server lets Home open after a restart without the passphrase.
/// That takes the passphrase and the passkey, because it makes the lock weaker.
async fn open_itself(
    State(state): State<GatewayState>,
    Extension(tasks): Extension<KeyTasks>,
    headers: HeaderMap,
    Json(body): Json<OpenItselfBody>,
) -> Response {
    asked(state, tasks, headers, true, move |asked| {
        let dir = asked.dir();
        let passphrase = typed(&body.passphrase)?;
        ensure!(HomeKeyVault::is_unlocked(dir), LOCKED_NOW);
        let _accepted = crate::update_controller::accepted_installation(dir)?;
        let what = (OPEN_ITSELF, &serde_json::json!({}));
        confirmed_on_home_page(asked, Some(&body.step_up_token), what, &|| {
            slot::check(dir, passphrase.clone()).map_err(not_yours)?;
            itself::check_place(dir)?;
            asked.go_on()
        })?;
        // The look at the passphrase took a while.
        passkey_owner(dir, &asked.headers)?;
        if let Err(error) = itself::turn_on(dir) {
            ensure!(error.to_string() != itself::NO_PLACE, itself::NO_PLACE);
            tracing::warn!("Home does not open by itself: {error:#}");
            return Err(anyhow!(NOT_ON));
        }
        let recorded = asked.record("auth.home.opens_by_itself", "owner turned it on");
        if recorded.is_err() {
            itself::turn_off(dir)?;
            return Err(anyhow!(NOT_TURNED_ON));
        }
        Ok(lock::status_response(dir))
    })
    .await
}

/// Turning it off makes the lock stronger, so an owner needs nothing more.
async fn stay_locked(
    State(state): State<GatewayState>,
    Extension(tasks): Extension<KeyTasks>,
    headers: HeaderMap,
) -> Response {
    asked(state, tasks, headers, false, |asked| {
        let dir = asked.dir();
        itself::turn_off(dir).map_err(|error| {
            tracing::warn!("Home still opens by itself: {error:#}");
            anyhow!(NOT_OFF)
        })?;
        asked
            .record("auth.home.opens_by_itself", "owner turned it off")
            .map_err(|_| anyhow!(UNRECORDED))?;
        Ok(lock::status_response(dir))
    })
    .await
}

/// The state of a Home whose passphrase changed, with a word that the owner
/// has to read.
fn done(dir: &Path, note: &str) -> Response {
    let state = lock::home_lock_status(dir).ok();
    let mut state = serde_json::to_value(state).unwrap_or_default();
    if !state.is_object() {
        state = serde_json::json!({});
    }
    state["note"] = note.into();
    Json(state).into_response()
}

/// Home's own page asked for the passkey just now, for this and nothing else.
/// The yes is used up only after `prepare` had nothing against going on.
fn confirmed_on_home_page(
    asked: &Asked,
    token: Option<&str>,
    (operation, intent): (&str, &serde_json::Value),
    prepare: &dyn Fn() -> Result<()>,
) -> Result<()> {
    let (dir, headers) = (asked.dir(), &asked.headers);
    let looked = std::cell::Cell::new(false);
    let confirmed = || {
        let launch = gateway::require_home_launch_token_binding(dir, headers, &["home"])?;
        gateway::require_hosted_step_up_launch(&asked.owner, &launch)?;
        let once = (false, |_: &_| {
            looked.set(true);
            prepare()
        });
        let token = token.unwrap_or_default();
        gateway::consume_passkey_step_up_for_effect(
            dir, token, &launch, 180, operation, intent, once,
        )
        .map(drop)
    };
    confirmed().map_err(|error| match looked.get() {
        true => error,
        false => anyhow!(CONFIRM_AGAIN),
    })
}

/// Another passphrase for an open Home. As at a lock, everybody stays signed
/// in; here also everything stays open, and the next unlock needs the new one.
pub(crate) async fn change_passphrase(
    State(state): State<GatewayState>,
    Extension(tasks): Extension<KeyTasks>,
    headers: HeaderMap,
    Json(body): Json<ChangeBody>,
) -> Response {
    asked(state, tasks, headers, true, move |asked| {
        let (dir, headers) = (asked.dir(), &asked.headers);
        ensure!(!crate::household::is_home_of_one_person(), IN_A_HOUSEHOLD);
        ensure!(
            body.passphrase
                .as_ref()
                .is_none_or(|text| custody::passphrase_fits(text, false))
                && custody::passphrase_fits(&body.new_passphrase, true),
            LENGTH
        );
        ensure!(
            cfg!(feature = "passphrase-unlock"),
            custody::PASSPHRASE_UNLOCK_DISABLED
        );
        ensure!(HomeKeyVault::is_unlocked(dir), LOCKED_NOW);
        // No key file changes while an update is unfinished.
        let _accepted = crate::update_controller::accepted_installation(dir)?;
        let phrase = |text: &str| Zeroizing::new(text.to_owned());
        let current = body.passphrase.as_ref().map(|text| phrase(text));
        let terminal = gateway::from_terminal(headers);
        ensure!(
            !terminal || current.is_some() || body.forgotten,
            CONFIRM
        );
        if terminal {
            // The yes says whether the present passphrase is needed.
            let command = match current {
                Some(_) => gateway::KeyCommand::ChangePassphrase,
                None => gateway::KeyCommand::ReplacePassphrase,
            };
            gateway::covers_key_command(dir, headers, command)?;
        } else {
            // The yes with the passkey comes first, so nobody tries passphrases
            // without it. It is used up only when the passphrase is right and
            // Home can go on.
            let what = match current {
                Some(_) => (CHANGE, serde_json::json!({})),
                None => (REPLACE, replace_intent()),
            };
            let token = body.step_up_token.as_deref();
            confirmed_on_home_page(asked, token, (what.0, &what.1), &|| {
                if let Some(current) = &current {
                    slot::check(dir, current.clone()).map_err(not_yours)?;
                    ensure!(
                        !custody::same_passphrase(current, &body.new_passphrase),
                        custody::SAME_PASSPHRASE
                    );
                }
                asked.go_on()
            })?;
        }
        let next = phrase(&body.new_passphrase);
        let authorize = || {
            asked.go_on()?;
            let now = passkey_owner(dir, headers)?;
            ensure!(
                now.principal_id() == asked.owner.principal_id(),
                "Home owner changed"
            );
            Ok(())
        };
        let lock = |why| {
            wallet::lock_under_gate(
                dir,
                &gateway::home_launch_auth_data_dir(dir),
                asked.state.provider_registry.as_deref(),
                Some(asked.owner.principal_id()),
                why,
            )
        };
        if let Err(error) = HomeKeyVault::set_new_passphrase(dir, current, next, &authorize) {
            let error = not_yours(error);
            let text = error.to_string();
            if text == auth::archive_custody::CHANGE_UNSURE {
                if let Err(error) = lock("the change of the home passphrase is not certain") {
                    tracing::warn!(%error, "the lock after a change of the passphrase is not finished");
                }
            } else if !is_known(&text) && text != OWNER_REQUIRED && text != LENGTH {
                tracing::warn!("Home did not change its passphrase: {error:#}");
                return Err(anyhow!(NOT_CHANGED));
            }
            return Err(error);
        }
        // From here on the new passphrase is the one that opens Home.
        let recorded = asked.record(
            "auth.home.passphrase_changed",
            "owner changed the home passphrase",
        );
        // The apps' own process has the key from before, so it comes first. The
        // key store can take a while.
        let apps = tokio::runtime::Handle::current().block_on(lock::open_managed(dir));
        slot::renew_open(dir);
        // A copy of the signing keys opens with the passphrase of its day, and so do
        // the halves of a Home that opens by itself.
        crate::home_secrets::seal_what_is_readable(dir);
        if apps.is_err() {
            lock("the apps did not take the new home key")?;
            return Ok(done(dir, APPS_KEEP_OLD));
        }
        // The change is made. What is left to say about it is no refusal.
        Ok(match recorded {
            Ok(()) => lock::status_response(dir),
            Err(_) => done(dir, UNRECORDED),
        })
    })
    .await
}

#[cfg(test)]
#[test]
fn passphrases_are_wiped_when_a_field_is_unknown() {
    super::auth_gateway::assert_recovery_rejection::<PassphraseBody>(
        r#"{"passphrase":"test Home passphrase","zzz_unknown":0}"#,
        1,
    );
    super::auth_gateway::assert_recovery_rejection::<ChangeBody>(
        r#"{"passphrase":"test Home passphrase","new_passphrase":"another passphrase","zzz_unknown":0}"#,
        2,
    );
}
