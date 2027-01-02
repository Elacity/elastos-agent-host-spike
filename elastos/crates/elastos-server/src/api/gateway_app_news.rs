//! Inbox tells an owner that an installed app has a new version, and loads it
//! when the owner presses Update. A version that wants more rights has its card
//! here too. The news itself is in `app_update_news`.
use super::*;
use crate::app_catalog_sync::{self as sync, RefreshError};
use crate::app_install::{self, InstalledAppRecord};
use crate::app_update_news::{self as news, Load, Loading, Told, CARD};
use crate::runtime::shared_home_bundle_and_trust_dir;

/// The press on Update. It is not the yes to more rights (`app-update-approve:`).
pub(super) const LOAD: &str = "app-update-load:";
/// How long the page waits for the end. A longer load goes on, and the card tells.
const ANSWER_WAIT: std::time::Duration =
    std::time::Duration::from_secs(if cfg!(test) { 60 } else { 5 });
/// What a person reads while a load goes on.
pub(super) const LOADS: &str = say!("server.home_loads_the_new_version_now");
const NO_ANSWER: &str = say!("server.the_publisher_of_this_app_does_not_answer");

/// Why a press on Update did not end with the new version.
#[derive(Debug)]
struct NotUpdated(String);

impl std::fmt::Display for NotUpdated {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for NotUpdated {}

pub(super) fn refusal_response(error: &anyhow::Error) -> Option<Response> {
    let NotUpdated(why) = error.downcast_ref()?;
    Some((StatusCode::CONFLICT, why.clone()).into_response())
}

/// The cards for an owner: the versions that want more rights, then the news of
/// others. The caller has checked that this person is an owner.
pub(super) fn append(
    data_dir: &FsPath,
    context: &HomeLaunchTokenContext,
    apps: Vec<InstalledAppRecord>,
    notifications: &mut HomeNotificationsSummary,
) {
    let dir = shared_home_bundle_and_trust_dir(data_dir);
    let (mut withdrawals, mut trust) = (None, None);
    for app in apps {
        if app.pending_update.is_none() {
            continue;
        }
        // Without a readable list the card stays. A Yes is checked again.
        let withdrawn = withdrawals.get_or_insert_with(|| {
            crate::bundle_admission::store_revocations(data_dir).unwrap_or_default()
        });
        if app.update_withdrawn(withdrawn) {
            continue;
        }
        // Nobody is asked for a publisher whom the owner does not trust any more.
        let trust = trust.get_or_insert_with(|| sync::trust_now(&dir));
        let publisher = &app.publisher_did;
        if (trust.as_ref()).is_ok_and(|trust| !crate::runtime::accepts_signer(trust, publisher)) {
            continue;
        }
        let Some(update) = &app.pending_update else {
            continue;
        };
        let cid = &update.cid;
        let body = app.words_of_update(update);
        notifications.entries.push(HomeNotificationEntrySummary {
            id: format!("app-update-request:{cid}"),
            source_app: "inbox".into(),
            kind: "app_update_request".into(),
            title: format!(
                say!("server.update_app_name_to_version"),
                app_name = app.app_name,
                version = update.version
            ),
            body,
            action_ref: Some(HomeNotificationActionSummary {
                app: "inbox".into(),
                action_id: format!("app-update-approve:{cid}"),
            }),
            request_binding: serde_json::to_value(update).ok(),
            severity: "attention".into(),
            read: false,
            created_at: app.updated_at,
            ..Default::default()
        });
        notifications.unread_count += 1;
        notifications.attention_count += 1;
    }
    let told = news::for_person(&dir, context.principal_id()).unwrap_or_else(|error| {
        tracing::warn!("The news of new app versions cannot be read: {error:#}");
        Vec::new()
    });
    for new in told {
        notifications.unread_count += usize::from(!new.read);
        notifications.entries.push(card(new));
    }
}

fn what_update_does(app: &InstalledAppRecord) -> String {
    format!(
        say!("server.you_have_have_update_loads_the_new_version"),
        have = app.active_version,
        key = crate::bundle_admission::short_key(&app.publisher_did)
    )
}

/// The same news as rows of Marketplace, for the versions that only the list of
/// their publisher names. Its button is Update, as on the card. What the new
/// version asks for, nobody knows before it is here, so the row shows what the
/// app may do now and says that Home asks first when it wants more.
pub(in crate::api::gateway) fn offers(dir: &FsPath) -> Vec<serde_json::Value> {
    let told = news::offered(dir).unwrap_or_else(|error| {
        tracing::warn!("Marketplace cannot read the news of new app versions: {error:#}");
        Vec::new()
    });
    let row = |new: Told| {
        let app = &new.app;
        let asks = crate::capability_summary::summarize_app_asks(&app.app_name, &app.approved_asks);
        serde_json::json!({
            "name": app.app_name, "version": new.version, "bundle_cid": new.cid,
            "description": what_update_does(app), "publisher_did": app.publisher_did,
            "publisher_fingerprint": crate::bundle_admission::short_key(&app.publisher_did),
            "trust_state": "trusted", "install_state": "update", "human_asks": asks.render(),
            "needs": [], "announcement": {"update": new.id},
        })
    };
    told.into_iter().map(row).collect()
}

/// An owner pressed Update in Marketplace. As with every install there, the
/// answer comes at the end. The caller has checked that this is an owner.
pub(in crate::api::gateway) async fn update(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
    id: &str,
) -> anyhow::Result<(StatusCode, serde_json::Value)> {
    let refused = |why: String| (StatusCode::CONFLICT, serde_json::json!({"message": why}));
    let version = match standing(&state.data_dir, id) {
        Ok(version) => version,
        Err(error) => return Ok(refused(error.to_string())),
    };
    let Some((app, cid)) = version else {
        return Ok(refused(LOADS.into()));
    };
    let Some(work) = begin(state, context, (app, cid.clone()), id).await? else {
        return Ok(refused(LOADS.into()));
    };
    Ok(match work.await? {
        Ok(app) if app.active_cid == cid => (StatusCode::OK, serde_json::json!(app)),
        Ok(_) => (
            StatusCode::CONFLICT,
            serde_json::json!({"code": "app_update_pending"}),
        ),
        Err(why) => {
            news::heard(&shared_home_bundle_and_trust_dir(&state.data_dir), id);
            refused(why)
        }
    })
}

fn card(new: Told) -> HomeNotificationEntrySummary {
    let (id, have) = (&new.id, &new.app.active_version);
    let body = match &new.load {
        None => what_update_does(&new.app),
        Some(Load::Runs) => format!(
            say!("server.home_loads_it_now_until_it_is_here_you_keep"),
            have = have
        ),
        Some(Load::Failed(why)) => format!(
            say!("server.reason_you_still_have_have"),
            reason = why,
            have = have
        ),
    };
    let runs = matches!(new.load, Some(Load::Runs));
    HomeNotificationEntrySummary {
        id: new.card_id(),
        source_app: INBOX_CAPSULE_ID.into(),
        kind: "app_update_available".into(),
        title: format!(
            say!("server.app_name_version_is_available"),
            app_name = new.app.app_name,
            version = new.version
        ),
        body,
        action_ref: (!runs).then(|| HomeNotificationActionSummary {
            app: INBOX_CAPSULE_ID.into(),
            action_id: format!("{LOAD}{id}"),
        }),
        severity: "info".into(),
        read: new.read,
        created_at: new.found_at,
        ..Default::default()
    }
}

/// Reading the card, and "Not now". None when the action is about something else.
pub(super) fn answer(
    data_dir: &FsPath,
    context: &HomeLaunchTokenContext,
    action: &str,
) -> Option<anyhow::Result<String>> {
    let of = |verb: &str| action.strip_prefix(verb)?.strip_prefix(CARD);
    let (id, away) = match (of("notification-read:"), of("notification-dismiss:")) {
        (Some(id), _) => (id, false),
        (_, Some(id)) => (id, true),
        _ => return None,
    };
    // Every owner sees this card, so every owner may put it away for themselves.
    let owner = require_admin_signin_principal(data_dir, context)
        .or_else(|_| require_admin_principal(data_dir, context));
    if let Err(error) = owner {
        return Some(Err(error));
    }
    let dir = shared_home_bundle_and_trust_dir(data_dir);
    let kept = news::seen(&dir, context.principal_id(), id, away);
    Some(kept.map(|()| "Done.".into()))
}

/// The app and the CID that a press on Update is for, before its passkey counts.
/// None while Home loads that version already: there is nothing to say yes to.
pub(super) fn standing(
    data_dir: &FsPath,
    id: &str,
) -> anyhow::Result<Option<(InstalledAppRecord, String)>> {
    let dir = shared_home_bundle_and_trust_dir(data_dir);
    let version = news::standing(&dir, id).map_err(|error| NotUpdated(why(&error)))?;
    Ok((!news::loads_now(&dir, id)).then_some(version))
}

/// Refuse a yes to more rights that can change nothing now, before its passkey
/// counts: the publisher withdrew the version, or lost the owner's trust.
#[cfg(unix)]
pub(super) fn may_count(data_dir: &FsPath, cid: &str) -> anyhow::Result<()> {
    let dir = shared_home_bundle_and_trust_dir(data_dir);
    crate::runtime::accepted_bundle_name(&dir, &cid.parse()?)?;
    Ok(())
}

#[cfg(not(unix))]
pub(super) fn may_count(_: &FsPath, _: &str) -> anyhow::Result<()> {
    Ok(())
}

/// Load exactly this version and install it. The work goes on when the page closes.
pub(super) async fn load(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
    (app, cid): (InstalledAppRecord, String),
    id: &str,
) -> anyhow::Result<String> {
    let dir = shared_home_bundle_and_trust_dir(&state.data_dir);
    let Some(work) = begin(state, context, (app, cid.clone()), id).await? else {
        return Ok(LOADS.into());
    };
    let wait = ANSWER_WAIT;
    #[cfg(all(test, unix))]
    let wait = crate::bundle_start_tests::UPDATE_ANSWER_WAIT
        .try_with(|wait| *wait)
        .unwrap_or(wait);
    match tokio::time::timeout(wait, work).await {
        Err(_) => Ok(LOADS.into()),
        Ok(ended) => match ended? {
            Ok(app) if app.active_cid == cid => Ok(say!("server.app_updated").into()),
            Ok(_) => Ok(say!("server.this_version_wants_to_do_more_review_it_in").into()),
            Err(why) => {
                news::heard(&dir, id);
                Err(NotUpdated(why).into())
            }
        },
    }
}

type Loaded = Result<InstalledAppRecord, String>;

/// The load of this version, on its own. None while Home loads it already.
async fn begin(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
    (app, wanted): (InstalledAppRecord, String),
    id: &str,
) -> anyhow::Result<Option<tokio::task::JoinHandle<Loaded>>> {
    let dir = shared_home_bundle_and_trust_dir(&state.data_dir);
    let Some(loading) = Loading::begin(&dir, id) else {
        return Ok(None);
    };
    let runtime = app_admission_runtime(&dir).await?;
    installs_for(&runtime, state, context).await;
    let (carrier, home) = (state.carrier_endpoint.clone(), dir);
    let work = async move {
        let loaded = async {
            let saved = sync::saved_places(&home, &app.publisher_did, None)?;
            let places = sync::places_of(carrier.as_ref(), &app.publisher_did, &saved).await;
            anyhow::ensure!(!places.is_empty(), RefreshError::Download);
            sync::load_update(&runtime, &home, &app, &wanted, places).await
        };
        match loaded.await {
            Ok(app) => Ok(app),
            Err(error) => {
                tracing::warn!(app = %app.app_name, "An app was not updated: {error:#}");
                let why = why(&error);
                loading.failed(&why);
                Err(why)
            }
        }
    };
    // Looked at by itself, as the refresh of the terminal is.
    type Work = dyn std::future::Future<Output = Loaded> + Send;
    let work: std::pin::Pin<Box<Work>> = Box::pin(work);
    #[cfg(all(test, unix))]
    let work = {
        use crate::bundle_start_tests::CATALOG_LOOPBACK;
        let publisher = CATALOG_LOOPBACK.try_with(Clone::clone);
        async move {
            match publisher {
                Ok(publisher) => CATALOG_LOOPBACK.scope(publisher, work).await,
                Err(_) => work.await,
            }
        }
    };
    Ok(Some(tokio::spawn(work)))
}

/// Why nothing was installed, in words for the owner.
fn why(error: &anyhow::Error) -> String {
    let refused = error
        .chain()
        .any(|cause| cause.is::<crate::bundle_admission::BundleRefusal>());
    match error.downcast_ref::<RefreshError>() {
        Some(RefreshError::Download) => return NO_ANSWER.into(),
        Some(RefreshError::Stage) if !refused => {
            return say!("server.what_arrived_could_not_be_checked_on_this").into()
        }
        Some(RefreshError::Unavailable) => {
            return say!("server.home_could_not_save_what_it_needs_for_this").into()
        }
        _ => {}
    }
    match error.to_string().as_str() {
        sync::UNAPPROVED => say!("server.you_no_longer_trust_the_publisher_of_this").into(),
        sync::STALE => say!("server.the_publisher_s_computer_answered_with_an").into(),
        _ => app_install::told_to_owner(error)
            .unwrap_or_else(|| say!("server.the_new_version_was_not_installed_something").into()),
    }
}
