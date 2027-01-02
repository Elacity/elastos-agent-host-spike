//! What an app still needs from the owner's web access list, the button that
//! allows it, and the one notice for a Home that was updated.
use super::*;
use crate::carrier::web_gateway_policy::{gateways_on, TooManyGateways};
use crate::carrier_www::{allow_hosts_if, allows_host, can_list, was_saved, InvalidPolicy};
use crate::chain_web_access::ADDRESSES_OP;

pub(super) const OPERATION: &str = "web-access.allow";
const NOTICE_FILE: &str = "web-access-notice.json";
pub(super) const NOTICE_ID: &str = "web-access-notice";
/// The networks Wallet shows balances for (`BALANCE_NETWORKS` in Wallet).
const BALANCE_NETWORKS: [&str; 3] = ["base-mainnet", "btc-mainnet", "esc-mainnet"];

#[derive(Serialize)]
struct Need {
    host: String,
    purpose: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    network: Option<&'static str>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Allow {
    hosts: Vec<String>,
    step_up_token: String,
}

async fn chain_hosts(state: &GatewayState, network: Option<&str>) -> Vec<String> {
    let Some(registry) = state.provider_registry.as_ref() else {
        return Vec::new();
    };
    let request = serde_json::json!({"op": ADDRESSES_OP, "network": network});
    let answer = registry.send_raw("chain", &request).await.ok();
    answer
        .and_then(|answer| serde_json::from_value(answer["data"]["hosts"].clone()).ok())
        .unwrap_or_default()
}

/// The hosts this app's own requests need and Home refuses now. Home works
/// them out, so a page cannot ask the owner for an address of its choice.
async fn needs(state: &GatewayState, app: &str) -> Vec<Need> {
    let home = &state.data_dir;
    let mut needs = Vec::new();
    let mut add = |host: Option<String>, purpose, network| {
        needs.extend(
            host.filter(|host| !allows_host(home, host))
                .map(|host| Need {
                    host,
                    purpose,
                    network,
                }),
        )
    };
    let host = |url: &str| url::Url::parse(url).ok()?.host_str().map(str::to_owned);
    if app == WALLET_CAPSULE_ID {
        for network in BALANCE_NETWORKS {
            for host in chain_hosts(state, Some(network)).await {
                add(Some(host), "balances", Some(network));
            }
        }
        if validate_wallet_price_source().is_ok() {
            add(host(WALLET_PRICE_API_URL), "prices", None);
        }
    } else {
        if MARKET_DIRECTORY.validate_source(home).is_ok() {
            add(host(&MARKET_DIRECTORY.endpoint()), "items", None);
        }
        for host in chain_hosts(state, None).await {
            add(Some(host), "purchases", None);
        }
        // A publisher is asked only when the copy that Home knows stopped
        // answering, so its address is named once Home refused it.
        for (host, ..) in crate::carrier_www::recent_refusals(home) {
            if gateways_on(home, &host).usable {
                add(Some(host), "apps", None);
            }
        }
    }
    needs
}

/// The hosts Wallet and Marketplace ask for on their own pages, with a button.
/// Inbox does not repeat them, so the one notice there stays in sight.
pub(super) async fn asked_in_apps(state: &GatewayState) -> Vec<String> {
    let mut asked = needs(state, WALLET_CAPSULE_ID).await;
    asked.extend(needs(state, MARKETPLACE_CAPSULE_ID).await);
    // A publisher's address is Home's own need: its refusal stays in Inbox.
    let hosts = asked.into_iter().filter(|need| need.purpose != "apps");
    hosts.map(|need| need.host).collect()
}

fn is_owner(home: &FsPath, context: &HomeLaunchTokenContext) -> bool {
    context.root().kind() == Some(crate::auth::PrincipalKind::Human)
        && ensure_admin_context(home, context).is_ok()
}

async fn read(state: GatewayState, headers: HeaderMap, app: &str) -> Response {
    match require_home_launch_token_binding(&state.data_dir, &headers, &[app]) {
        Ok(launch) => Json(serde_json::json!({
            "needs": needs(&state, app).await,
            "can_allow": is_owner(&state.data_dir, &launch.context),
        }))
        .into_response(),
        Err(error) => system_error_response(error),
    }
}

/// The owner's yes to exactly these hosts. All of them are allowed afterwards,
/// also when somebody else allowed some of them in the meantime.
async fn allow(state: GatewayState, headers: HeaderMap, app: &str, allow: Allow) -> Response {
    let home = &state.data_dir;
    let owner_page = || {
        require_home_launch_token_binding(home, &headers, &[app])
            .ok()
            .filter(|launch| is_owner(home, &launch.context))
    };
    let needs = needs(&state, app).await;
    let named =
        |host: &String| needs.iter().any(|need| need.host == *host) || allows_host(home, host);
    // One answer for every refusal: a page learns nothing about the list.
    if owner_page().is_none() || allow.hosts.is_empty() || !allow.hosts.iter().all(named) {
        tracing::warn!("a yes to web addresses came without an owner's page, or Home does not need one of them");
        return StatusCode::FORBIDDEN.into_response();
    }
    if !allow.hosts.iter().all(|host| can_list(host)) {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let intent = serde_json::json!({"hosts": allow.hosts});
    let saved = allow_hosts_if(home, allow.hosts.clone(), || {
        let Some(launch) = owner_page() else {
            return Ok(false);
        };
        let proof = &allow.step_up_token;
        match consume_passkey_step_up_token(home, proof, &launch, 180, OPERATION, &intent) {
            Ok(()) => Ok(true),
            Err(error) if error.root_cause().is::<std::io::Error>() => Err(error),
            // The page learns nothing about it. Home's own log says why.
            Err(error) => {
                tracing::warn!("a yes to web addresses does not count: {error:#}");
                Ok(false)
            }
        }
    });
    match saved {
        Ok(Some(_)) => Json(serde_json::json!({"allowed": allow.hosts})).into_response(),
        Ok(None) => StatusCode::FORBIDDEN.into_response(),
        // Every host fits on the list, so it is the list that has no room.
        Err(error) if error.is::<InvalidPolicy>() => StatusCode::CONFLICT.into_response(),
        Err(error) if error.is::<TooManyGateways>() => {
            StatusCode::UNPROCESSABLE_ENTITY.into_response()
        }
        Err(error) => {
            tracing::warn!("the web addresses could not be saved: {error:#}");
            StatusCode::SERVICE_UNAVAILABLE.into_response()
        }
    }
}

pub(super) async fn wallet_read(state: State<GatewayState>, headers: HeaderMap) -> Response {
    read(state.0, headers, WALLET_CAPSULE_ID).await
}

pub(super) async fn wallet_allow(
    state: State<GatewayState>,
    headers: HeaderMap,
    Json(change): Json<Allow>,
) -> Response {
    allow(state.0, headers, WALLET_CAPSULE_ID, change).await
}

pub(super) async fn marketplace_read(state: State<GatewayState>, headers: HeaderMap) -> Response {
    read(state.0, headers, MARKETPLACE_CAPSULE_ID).await
}

pub(super) async fn marketplace_allow(
    state: State<GatewayState>,
    headers: HeaderMap,
    Json(change): Json<Allow>,
) -> Response {
    allow(state.0, headers, MARKETPLACE_CAPSULE_ID, change).await
}

/// The addresses on the owner's list, by the app that Home uses them for. Each
/// address stands in one part only, so ending one part takes nothing from
/// another. What no app of Home names is left over, for a publisher or an
/// online model.
pub(super) struct Uses {
    pub(super) wallet: Vec<String>,
    pub(super) marketplace: Vec<String>,
    /// What Wallet and Marketplace both need.
    pub(super) both: Vec<String>,
    pub(super) others: Vec<String>,
}

pub(super) async fn uses(state: &GatewayState, listed: &[String]) -> Uses {
    let host = |url: &str| url::Url::parse(url).ok()?.host_str().map(str::to_owned);
    let mut wallet = Vec::from_iter(host(WALLET_PRICE_API_URL));
    for network in BALANCE_NETWORKS {
        wallet.extend(chain_hosts(state, Some(network)).await);
    }
    let mut marketplace = chain_hosts(state, None).await;
    marketplace.extend(host(&MARKET_DIRECTORY.endpoint()));
    let part = |of_wallet: bool, of_marketplace: bool| -> Vec<String> {
        let listed = listed.iter().filter(|host| {
            wallet.contains(host) == of_wallet && marketplace.contains(host) == of_marketplace
        });
        listed.cloned().collect()
    };
    Uses {
        wallet: part(true, false),
        marketplace: part(false, true),
        both: part(true, true),
        others: part(false, false),
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Notice {
    /// When a Home that already had an owner first ran this version. `None`
    /// for a new Home, and once the owner put the notice away.
    waiting_since: Option<u64>,
}

fn save_notice(home: &FsPath, waiting_since: Option<u64>) -> anyhow::Result<()> {
    let notice = serde_json::to_vec(&Notice { waiting_since })?;
    crate::auth::atomic_write(&home.join(NOTICE_FILE), &notice)
}

/// Runs at each start of a Home that holds its own folder.
pub(super) fn prepare(home: &FsPath) {
    note_first_start(home);
    // An older version saved the owner's list without the signed gateways.
    if let Err(error) = crate::carrier_www::sign_allowed_gateways(home) {
        tracing::warn!(%error, "the web gateway list was not updated");
    }
    // An older version asked for prices in Inbox. Wallet asks for them itself.
    if let Err(error) =
        crate::notifications::dismiss_external_http_request(home, WALLET_PRICE_HTTP_REQUEST_ID)
    {
        tracing::warn!(%error, "the older price question was not put away");
    }
}

/// Takes effect once in the life of a Home, when a version that asks starts.
pub(super) fn note_first_start(home: &FsPath) {
    if home.join(NOTICE_FILE).symlink_metadata().is_ok() {
        return;
    }
    let noted = crate::api::auth_gateway::owner_setup_completed(home).and_then(|has_owner| {
        let waiting = has_owner && !was_saved(home);
        save_notice(home, waiting.then(now_ts))
    });
    if let Err(error) = noted {
        tracing::warn!(%error, "the web access notice was not prepared");
    }
}

/// For owners only; the caller checks that. It goes once any choice is saved.
pub(super) fn notice(home: &FsPath) -> Option<HomeNotificationEntrySummary> {
    let notice: Notice =
        serde_json::from_slice(&std::fs::read(home.join(NOTICE_FILE)).ok()?).ok()?;
    let created_at = notice.waiting_since.filter(|_| !was_saved(home))?;
    Some(HomeNotificationEntrySummary {
        id: NOTICE_ID.into(),
        source_app: "system".into(),
        kind: "web_access_notice".into(),
        title: say!("server.some_apps_wait_for_your_permission").into(),
        body: say!("server.since_the_last_update_wallet_and_marketplace").into(),
        severity: "attention".into(),
        read: false,
        created_at,
        ..Default::default()
    })
}

pub(super) fn put_notice_away(
    home: &FsPath,
    context: &HomeLaunchTokenContext,
) -> anyhow::Result<String> {
    ensure_admin_context(home, context)?;
    save_notice(home, None)?;
    Ok("Dismissed.".into())
}
