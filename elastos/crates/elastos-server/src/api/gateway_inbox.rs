use super::*;
use anyhow::Context as _;

pub(super) async fn inbox_summary(
    State(state): State<GatewayState>,
    headers: HeaderMap,
) -> Response {
    let authority =
        match require_runtime_wallet_authority(&state.data_dir, &headers, &[INBOX_CAPSULE_ID]) {
            Ok(authority) => authority,
            Err(err) => return inbox_error_response(err),
        };
    let context = authority.home_launch_context();

    let home_state = home_state(&state.data_dir);
    let mut notifications = home_state.notifications;
    let contact_authority = match super::gateway_home_system::contact_authority_to_open_home(
        &state.data_dir,
        &context,
        state.collaboration_discovery_service.as_ref(),
    ) {
        Ok(authority) => authority,
        Err(err) => return inbox_error_response(err),
    };
    if let Err(err) = super::gateway_home_system::apply_contact_request_notification_projection(
        &state.data_dir,
        contact_authority.as_ref(),
        state.community_reads(&context),
        ensure_admin_context(&state.data_dir, &context).is_ok(),
        &mut notifications,
    ) {
        return inbox_error_response(err);
    }
    let wallet_approvals = system_wallet_approvals_summary(&state, &authority, false).await;
    append_inbox_requests(
        &state,
        &context,
        wallet_approvals.approval_requests,
        &mut notifications,
    )
    .await;
    // Inbox draws hosted decisions and their history from `hosted_routes`.
    #[cfg(unix)]
    let hosted_routes = match owner_hosted_routes(&state.data_dir, &context) {
        Ok(routes) => {
            let pending = routes.iter().filter(|route| route.is_pending()).count();
            notifications.attention_count += pending;
            notifications.unread_count += pending;
            routes
        }
        Err(err) => return inbox_error_response(err),
    };
    Json(InboxSummaryResponse {
        wallet_session: context
            .proof_binding_id
            .as_deref()
            .is_some_and(|id| id.starts_with("proof:signin-wallet:")),
        app: HomeCapsuleIdentity {
            id: INBOX_CAPSULE_ID.to_string(),
            route: "/apps/inbox/".to_string(),
        },
        notifications,
        #[cfg(unix)]
        hosted_routes,
    })
    .into_response()
}

/// Adds the person's open Inbox requests kept outside the Home notification
/// store. Inbox, Home's summary and Home events all read this one list, so a
/// request Inbox shows also counts in Home's badge, raises its notification
/// and changes the Inbox events cursor. Owner hosted decisions come from
/// `owner_hosted_routes`.
pub(super) async fn append_inbox_requests(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
    wallet_approvals: Vec<SystemWalletApprovalSummary>,
    notifications: &mut HomeNotificationsSummary,
) {
    // Legacy hosted-route prompts in the store are superseded by the owner's
    // private decisions.
    #[cfg(unix)]
    notifications.entries.retain(|entry| {
        !entry.action_ref.as_ref().is_some_and(|action| {
            action
                .action_id
                .starts_with(crate::api::model_provider_egress_decision::APPROVE_PREFIX)
        })
    });
    // News of Community begin once the person has answered its question there.
    if super::gateway_collaboration_presence::community_question_is_open(state, context) {
        notifications
            .entries
            .retain(|entry| entry.kind != crate::notifications::COMMUNITY_MESSAGE_KIND);
    }
    notifications.unread_count = notifications
        .entries
        .iter()
        .filter(|entry| !entry.read)
        .count();
    notifications.attention_count = notifications
        .entries
        .iter()
        .filter(|entry| entry.severity == "attention")
        .count();
    append_home_service_access_notifications(&state.data_dir, context, notifications);
    append_custody_request_notifications(&state.data_dir, context, notifications);
    super::gateway_public_ipfs::append_public_metadata_notifications(state, context, notifications);
    if let Some(card) =
        super::gateway_collaboration_presence::community_presence_request_notification(
            state, context,
        )
    {
        notifications.entries.push(card);
    }
    if let Some(card) = gateway_browser_internet::notification(state, context).await {
        if card.asked_in.is_none() {
            notifications.unread_count += usize::from(!card.read);
            notifications.attention_count += usize::from(card.severity == "attention");
        }
        notifications.entries.push(card);
    }
    if let Some(card) = gateway_walletconnect::notification(state, context).await {
        notifications.unread_count += usize::from(!card.read);
        notifications.attention_count += usize::from(card.severity == "attention");
        notifications.entries.push(card);
    }
    if context.root().kind() == Some(crate::auth::PrincipalKind::Human)
        && ensure_admin_context(&state.data_dir, context).is_ok()
    {
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        if require_admin_principal(&home_launch_auth_data_dir(&state.data_dir), context).is_ok() {
            if let Some(card) = super::gateway_web_access::notice(&state.data_dir) {
                notifications.unread_count += 1;
                notifications.attention_count += 1;
                notifications.entries.push(card);
            }
            let mut refusals = crate::carrier_www::recent_refusals(&state.data_dir);
            use crate::carrier::web_gateway_policy::gateways_on;
            let home = &state.data_dir;
            // What an owner has allowed since is not waiting for anybody.
            // An incomplete publisher stays: no owner's yes repairs that, not
            // even one that an app asks for at the same host.
            let incomplete = |host: &str| gateways_on(home, host).incomplete;
            refusals.retain(|(host, ..)| {
                !crate::carrier_www::allows_host(home, host) || incomplete(host)
            });
            if !refusals.is_empty() {
                let asked = super::gateway_web_access::asked_in_apps(state).await;
                refusals.retain(|(host, ..)| !asked.contains(host) || incomplete(host));
            }
            for (host, reason, created_at) in refusals {
                use crate::carrier_www::WwwRefusal::*;
                let why = match reason {
                    WwwOff => format!("www is off. Home blocked {host}."),
                    HostNotAllowed => format!("The host {host} is not allowed."),
                    PolicyUnavailable if !crate::carrier_www::was_saved(&state.data_dir) => {
                        format!("Home needs an owner's permission to use {host}.")
                    }
                    PolicyUnavailable => {
                        format!("The www policy is unavailable. Home blocked {host}.")
                    }
                };
                let body = if incomplete(&host) {
                    format!("Home cannot get apps from {host}, because its entry for this publisher is incomplete. Add the publisher again on the computer that runs Home.")
                } else {
                    format!("{why} Open System > Models > Web access.")
                };
                notifications.entries.push(HomeNotificationEntrySummary {
                    id: format!("www:{reason:?}:{host}:{created_at}"),
                    source_app: "system".into(),
                    kind: "carrier_www_refusal".into(),
                    title: "Web access refused".into(),
                    body,
                    severity: "info".into(),
                    read: true,
                    created_at,
                    ..Default::default()
                });
            }
        }
        let apps = crate::app_install::list_installed_apps(&state.data_dir).unwrap_or_else(|err| {
            tracing::warn!(%err, "The list of installed apps cannot be read");
            notifications.entries.push(HomeNotificationEntrySummary {
                id: "installed-apps-unreadable".into(),
                source_app: "inbox".into(),
                kind: "installed_apps_unreadable".into(),
                title: "Home cannot read its list of installed apps".into(),
                body: UNREADABLE_APP_LIST.into(),
                severity: "attention".into(),
                read: false,
                created_at: 0,
                ..Default::default()
            });
            notifications.unread_count += 1;
            notifications.attention_count += 1;
            Vec::new()
        });
        let mut withdrawals = None;
        for app in apps {
            if app.pending_update.is_none() {
                continue;
            }
            // Without a readable list the card stays. A Yes is checked again.
            let withdrawn = withdrawals.get_or_insert_with(|| {
                crate::bundle_admission::store_revocations(&state.data_dir).unwrap_or_default()
            });
            if app.update_withdrawn(withdrawn) {
                continue;
            }
            let Some(update) = app.pending_update else {
                continue;
            };
            let cid = &update.cid;
            let publisher = app.publisher_did;
            let mut body = format!("Publisher: {publisher}\nBundle: {cid}\nRequested permissions");
            let asks = crate::capability_summary::summarize_app_asks(&app.app_name, &update.asks);
            body.push_str(&format!("\n{}", asks.render()));
            notifications.entries.push(HomeNotificationEntrySummary {
                id: format!("app-update-request:{cid}"),
                source_app: "inbox".into(),
                kind: "app_update_request".into(),
                title: format!("Update {} to {}", app.app_name, update.version),
                body,
                action_ref: Some(HomeNotificationActionSummary {
                    app: "inbox".into(),
                    action_id: format!("app-update-approve:{cid}"),
                }),
                request_binding: serde_json::to_value(&update).ok(),
                severity: "attention".into(),
                read: false,
                created_at: app.updated_at,
                ..Default::default()
            });
            notifications.unread_count += 1;
            notifications.attention_count += 1;
        }
        let entries =
            crate::provider_install::pending_cards(&state.data_dir).unwrap_or_else(|error| {
                tracing::warn!(%error, "install requests could not be read");
                Vec::new()
            });
        for entry in entries {
            let request = entry.request;
            let (delta, notice) = match entry.update {
                None => (None, ""),
                Some(Ok(delta)) => (Some(delta), ""),
                Some(Err(error)) => {
                    tracing::warn!(%error, cid = %request.bundle_cid, "Provider update details could not be read");
                    (Some(request.clone()), "Update details could not be read. Review the full request below or deny this update.\n")
                }
            };
            let shown = delta.as_ref().unwrap_or(&request);
            let module = request.scheme == crate::provider_install::CONNECTION_SCHEME;
            let (title, body) = if module {
                connection_module_card(&state.data_dir, &request)
            } else {
                let list = |values: &[String]| {
                    values
                        .iter()
                        .map(|value| value.escape_debug().to_string())
                        .collect::<Vec<_>>()
                        .join(", ")
                };
                (format!("{} {}", if delta.is_some() { "Update" } else { "Install" }, request.scheme),
                 format!("{notice}Scheme: {}\nOperations: {}\nAsks: {}\nRights: {}\nBundle CID: {}\nPublisher: {}", shown.scheme, list(&shown.operations), shown.asks.join(", "), list(&shown.rights), request.bundle_cid, request.publisher_did))
            };
            notifications.entries.push(HomeNotificationEntrySummary {
                id: format!("provider-install-request:{}", request.bundle_cid),
                source_app: "inbox".into(),
                kind: "provider_install_request".into(),
                title,
                body,
                action_ref: Some(HomeNotificationActionSummary {
                    app: "inbox".into(),
                    action_id: format!("provider-install-approve:{}", request.bundle_cid),
                }),
                request_binding: serde_json::to_value(&request).ok(),
                severity: "attention".into(),
                read: false,
                created_at: 0,
                ..Default::default()
            });
            notifications.unread_count += 1;
            notifications.attention_count += 1;
        }
    }
    append_wallet_approval_notifications(
        notifications,
        wallet_approvals,
        crate::public_metadata_consent::public_metadata_offered(&state.data_dir),
    );
    let (home_asks, agent_asks) = live_pending(&state.data_dir).await;
    let admin = ensure_admin_context(&state.data_dir, context).is_ok();
    if admin {
        if let Some(card) = gateway_update_notice::notification(&state.data_dir, context).await {
            notifications.unread_count += usize::from(!card.read);
            notifications.entries.push(card);
        }
    }
    #[cfg(unix)]
    {
        let open: Vec<_> = home_asks.iter().map(|r| r.request_id.as_str()).collect();
        super::super::home_door::keep_cards(&state.data_dir, &open);
    }
    let viewer = context.principal_did();
    let folder = folder_of(&state.data_dir, context);
    let (theirs, others): (Vec<_>, Vec<_>) = home_asks
        .into_iter()
        .partition(|ask| may_answer(ask, viewer, folder.as_deref(), admin));
    append_runtime_capability_notifications(
        notifications,
        &state.data_dir,
        context.principal_id(),
        theirs,
    );
    for ask in others {
        let opened = viewer.is_some() && ask.principal_did.as_deref() == viewer;
        #[cfg(unix)]
        let opened = opened || {
            let person = context.principal_id();
            super::super::home_door::opened_by(&state.data_dir, &ask.session_id, person)
        };
        if opened {
            append_waiting(notifications, &ask);
        }
    }
    // A Guest, including an admin who was just demoted, sees no agent ask.
    if crate::agents::owner_is_admin_now(&state.data_dir, context.principal_id()).ok() == Some(true)
    {
        append_agent_asks(
            notifications,
            context.principal_id(),
            &owned_agents(&state.data_dir),
            &agent_asks,
        );
    }
    if let Ok(mut inspect_requests) =
        pending_inspect_action_requests(&state.data_dir, context.principal_id())
    {
        // The owner named their agents, and reads that name on the card.
        let mut plans = inspect_requests
            .iter_mut()
            .filter(|request| request["requester_id"].is_string())
            .peekable();
        let agents = plans.peek().map(|_| owned_agents(&state.data_dir));
        for plan in plans {
            let named = agents.iter().flatten().find(|agent| {
                plan["requester_id"] == agent.id.as_str() && agent.owner == context.principal_id()
            });
            if let Some(agent) = named {
                plan["requester_name"] = serde_json::json!(agent.name);
            }
        }
        append_inspect_action_notifications(notifications, inspect_requests);
    }
}

const PLAN_APPROVED: &str = "Approved. Home does the steps one after another. System > Agents shows how far it is, and Stop there ends it.";
const PLAN_STEP_APPROVED: &str = "Approved. Home does this step and then asks you about the next one. Stop in System > Agents ends the plan.";
const PLAN_LAST_STEP_APPROVED: &str =
    "Approved. Home does this step, the last one of the plan. Stop in System > Agents ends it.";

/// Test-only: the entries `append_inbox_requests` gives `principal_id` on a
/// Home with no ports, as (id, kind, body).
#[cfg(test)]
pub(crate) async fn inbox_request_entries_for_test(
    data_dir: &std::path::Path,
    principal_id: &str,
    proof_binding_id: Option<&str>,
    kind: crate::auth::PrincipalKind,
) -> Vec<(String, String, String)> {
    let state = GatewayState {
        provider_registry: None,
        collaboration_chat_product_port: None,
        collaboration_presence_product_port: None,
        carrier_endpoint: None,
        collaboration_discovery_service: None,
        browser_internet: Default::default(),
        walletconnect: Default::default(),
        identity_manager: Arc::new(std::sync::OnceLock::new()),
        cache_dir: data_dir.to_path_buf(),
        data_dir: data_dir.to_path_buf(),
    };
    let context = HomeLaunchTokenContext::for_test(
        principal_id,
        "session:inbox-test",
        proof_binding_id.map(str::to_string),
        "grant:inbox-test",
        kind,
    );
    let mut notifications = HomeNotificationsSummary::default();
    append_inbox_requests(&state, &context, Vec::new(), &mut notifications).await;
    notifications
        .entries
        .into_iter()
        .map(|entry| (entry.id, entry.kind, entry.body))
        .collect()
}

/// Hosted access decisions and their history. They are the owner's alone, so
/// anyone else gets none.
#[cfg(unix)]
pub(super) fn owner_hosted_routes(
    data_dir: &std::path::Path,
    context: &HomeLaunchTokenContext,
) -> anyhow::Result<Vec<crate::api::model_provider_egress_decision::HostedRouteSummary>> {
    if ensure_admin_context(data_dir, context).is_err() {
        return Ok(Vec::new());
    }
    crate::api::model_provider_egress_decision::inbox_history(data_dir)
}

/// Each pending hosted decision as the owner's Home notification; Inbox
/// answers it with the same approve action.
#[cfg(unix)]
pub(super) fn append_hosted_route_notifications(
    notifications: &mut HomeNotificationsSummary,
    routes: &[crate::api::model_provider_egress_decision::HostedRouteSummary],
) {
    for route in routes.iter().filter(|route| route.is_pending()) {
        let provider = if route.provider.trim().is_empty() {
            "Hosted model"
        } else {
            route.provider.as_str()
        };
        notifications.unread_count += 1;
        notifications.attention_count += 1;
        notifications.entries.push(HomeNotificationEntrySummary {
            requesting_origin: None,
            id: format!("external-http-request:{}", route.id),
            source_app: INBOX_CAPSULE_ID.to_string(),
            kind: "hosted_route_decision".to_string(),
            title: format!("{provider} access request"),
            body: format!(
                "This Home asks to reach {provider} at {}. Approve or deny it in Inbox.",
                route.origin
            ),
            action_ref: Some(HomeNotificationActionSummary {
                app: INBOX_CAPSULE_ID.to_string(),
                action_id: format!(
                    "{}{}",
                    crate::api::model_provider_egress_decision::APPROVE_PREFIX,
                    route.id
                ),
            }),
            severity: "attention".to_string(),
            read: false,
            created_at: route.requested_at,
            passkey_approval: false,
            step_up_request: None,
            ..Default::default()
        });
    }
}

/// `metadata_public_line`: whether public metadata sharing is offered on
/// this Home (A5); only then does a creator approval say its metadata is
/// public.
pub(super) fn append_wallet_approval_notifications(
    notifications: &mut HomeNotificationsSummary,
    approval_requests: Vec<SystemWalletApprovalSummary>,
    metadata_public_line: bool,
) {
    for request in approval_requests {
        notifications.unread_count += 1;
        notifications.attention_count += 1;
        let review_in_wallet = request.intent == "browser_account_access"
            || !is_managed_wallet_proof_type(&request.proof_type)
            || request.connector_id.is_some();
        let source_app =
            if request.capsule_id == crate::protected_content_runtime::RUNTIME_PROVIDER_ID {
                String::new()
            } else {
                request.capsule_id.clone()
            };
        let capsule = request
            .requesting_app_name
            .clone()
            .filter(|name| !name.trim().is_empty())
            .unwrap_or_else(|| {
                if request.capsule_id.trim().is_empty() {
                    "A capsule".to_string()
                } else {
                    request.capsule_id.clone()
                }
            });
        notifications.entries.push(HomeNotificationEntrySummary {
            requesting_origin: request.requesting_origin.clone(),
            id: format!("wallet-approval-request:{}", request.request_id),
            source_app,
            kind: "wallet_approval_request".to_string(),
            title: wallet_approval_title(&request.intent),
            body: format!(
                "{} requests wallet approval for {}.{}",
                capsule,
                request.reason,
                // Display only: the hashed approval request is unchanged.
                if metadata_public_line && request.reason == RUNTIME_CUSTODY_CREATOR_APPROVAL_REASON
                {
                    " This asset's metadata is public on IPFS."
                } else {
                    ""
                }
            ),
            action_ref: Some(HomeNotificationActionSummary {
                app: WALLET_CAPSULE_ID.to_string(),
                action_id: format!(
                    "{}:{}",
                    if review_in_wallet {
                        "wallet-review-request"
                    } else {
                        "wallet-approve-request"
                    },
                    request.request_id
                ),
            }),
            severity: "attention".to_string(),
            read: false,
            created_at: request.created_at,
            // Only Wallet shows what a request signs, so only Wallet approves it.
            passkey_approval: false,
            step_up_request: None,
            ..Default::default()
        });
    }
}

#[derive(Deserialize)]
struct PendingBody {
    #[serde(default)]
    requests: Vec<RuntimeCapabilityPendingRequest>,
}

struct OwnedAgent {
    id: String,
    name: String,
    root: String,
    owner: String,
}

fn rows_from(
    read: Option<anyhow::Result<Vec<RuntimeCapabilityPendingRequest>>>,
) -> Vec<RuntimeCapabilityPendingRequest> {
    match read {
        Some(Ok(rows)) => rows,
        Some(Err(_)) | None => Vec::new(),
    }
}

pub(super) fn forget_shell_url(api_url: &str) {
    if let Ok(mut map) = shell_cache().lock() {
        map.remove(api_url);
    }
}

fn retain_shell_urls(keep: &[String]) {
    if let Ok(mut map) = shell_cache().lock() {
        map.retain(|url, _| keep.iter().any(|kept| kept == url));
    }
}

fn shell_cache() -> &'static std::sync::Mutex<std::collections::HashMap<String, String>> {
    static CACHE: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<String, String>>> =
        std::sync::OnceLock::new();
    CACHE.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

#[cfg(test)]
pub(in crate::api) static ATTACH_SHELL_CALLS: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

async fn cached_shell(
    client: &reqwest::Client,
    coords: &crate::runtime_control::RuntimeCoords,
) -> anyhow::Result<String> {
    if let Some(token) = shell_cache()
        .lock()
        .ok()
        .and_then(|map| map.get(&coords.api_url).cloned())
    {
        return Ok(token);
    }
    #[cfg(test)]
    ATTACH_SHELL_CALLS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let token = home_attach_shell(client, &coords.api_url, &coords.attach_secret).await?;
    if let Ok(mut map) = shell_cache().lock() {
        map.insert(coords.api_url.clone(), token.clone());
    }
    Ok(token)
}

async fn read_pending(
    coords: &crate::runtime_control::RuntimeCoords,
) -> anyhow::Result<Vec<RuntimeCapabilityPendingRequest>> {
    let client = crate::tls_provider::reqwest_loopback_client_builder()
        .timeout(Duration::from_secs(2))
        .build()?;
    let mut shell = cached_shell(&client, coords).await?;
    let mut response = client
        .get(format!("{}/api/capability/pending", coords.api_url))
        .header(AUTHORIZATION, format!("Bearer {shell}"))
        .send()
        .await?;
    if response.status() == StatusCode::UNAUTHORIZED {
        if let Ok(mut map) = shell_cache().lock() {
            map.remove(&coords.api_url);
        }
        #[cfg(test)]
        ATTACH_SHELL_CALLS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        shell = home_attach_shell(&client, &coords.api_url, &coords.attach_secret).await?;
        if let Ok(mut map) = shell_cache().lock() {
            map.insert(coords.api_url.clone(), shell.clone());
        }
        response = client
            .get(format!("{}/api/capability/pending", coords.api_url))
            .header(AUTHORIZATION, format!("Bearer {shell}"))
            .send()
            .await?;
    }
    Ok(response
        .error_for_status()?
        .json::<PendingBody>()
        .await?
        .requests)
}

async fn live_pending(
    data_dir: &std::path::Path,
) -> (
    Vec<RuntimeCapabilityPendingRequest>,
    Vec<RuntimeCapabilityPendingRequest>,
) {
    let home_coords = load_live_runtime_coords(data_dir).await;
    let agent_coords = crate::api::agent_plane::live_coords(data_dir).await;
    let mut keep = Vec::new();
    if let Some(coords) = &home_coords {
        keep.push(coords.api_url.clone());
    }
    if let Some(coords) = &agent_coords {
        keep.push(coords.api_url.clone());
    }
    retain_shell_urls(&keep);
    let home = rows_from(match home_coords {
        Some(coords) => Some(read_pending(&coords).await),
        None => None,
    });
    let agent = rows_from(match agent_coords {
        Some(coords) => Some(read_pending(&coords).await),
        None => None,
    });
    (home, agent)
}

fn owned_agents(data_dir: &std::path::Path) -> Vec<OwnedAgent> {
    let Ok(state) = crate::auth::load_auth_state(data_dir) else {
        return Vec::new();
    };
    state
        .principals
        .into_iter()
        .filter_map(|record| {
            if record.retired_at.is_some() || record.localhost_root.is_empty() {
                return None;
            }
            let owner = record.owner?;
            let name = if record.display_name.is_empty() {
                record.principal_id.clone()
            } else {
                record.display_name
            };
            Some(OwnedAgent {
                id: record.principal_id,
                name,
                root: record.localhost_root,
                owner,
            })
        })
        .filter(|agent| {
            // An agent that is off is still this owner's. `stored_agent`
            // refuses it; the stop lookup does not, so Inbox does not call
            // the agent someone else's.
            crate::agents::stored_agent_for_stop(data_dir, &agent.owner, &agent.id).is_ok()
        })
        .collect()
}

fn own_rest<'a>(resource: &'a str, root: &str) -> Option<&'a str> {
    let root = root.trim_end_matches('/');
    if resource == root {
        return Some("");
    }
    let rest = resource.strip_prefix(root)?.strip_prefix('/')?;
    if rest.is_empty()
        || rest
            .split('/')
            .any(|part| part.is_empty() || part == "." || part == "..")
    {
        return None;
    }
    Some(rest)
}

// Files require an exact owner root. Services follow the same resource
// checks at display and decision time, including read-only Wallet status.
enum AgentAsk<'a> {
    File(&'a str),
    Service,
}

fn agent_ask_location<'a>(
    agent: &OwnedAgent,
    ask: &'a RuntimeCapabilityPendingRequest,
) -> Result<AgentAsk<'a>, &'static str> {
    use crate::bundle_admission::{ask_is_canonical, ask_matches_runtime_resource};
    use crate::provider_resource::{
        request_target, RequestTarget, OPENED_ARCHIVE_DENIAL, WALLET_STATUS_RESOURCE,
    };
    use elastos_common::localhost::{
        canonicalize_resource_uri, is_localhost_root_name, parse_local_service_uri,
    };
    if let Some(path) = own_rest(&ask.resource, &agent.root) {
        return Ok(AgentAsk::File(path));
    }
    let uri = canonicalize_resource_uri(&ask.resource);
    if uri
        .strip_prefix("localhost://")
        .and_then(|s| s.split('/').next())
        .is_some_and(is_localhost_root_name)
    {
        return Err("a path outside the agent's own folder is not pending");
    }
    let invalid_alias = uri.strip_prefix("elastos://").is_some_and(|rest| {
        let name = rest.split('/').next().unwrap_or_default();
        name.bytes().any(|b| b.is_ascii_uppercase())
            || name.contains(['[', ']'])
            || is_localhost_root_name(name)
            || rest.contains(['?', '#'])
            || rest.split('/').any(|part| part == "..")
    });
    if invalid_alias
        || !ask_is_canonical(&uri)
        || (uri.starts_with("localhost://") && parse_local_service_uri(&uri).is_none())
    {
        return Err("A service request with an invalid address cannot be approved.");
    }
    if ask_matches_runtime_resource(&uri) {
        return Err("A service reserved for Runtime cannot be approved in Inbox.");
    }
    match request_target(&uri) {
        RequestTarget::Other => Ok(AgentAsk::Service),
        RequestTarget::Wallet if uri == WALLET_STATUS_RESOURCE && ask.action == "read" => {
            Ok(AgentAsk::Service)
        }
        RequestTarget::Wallet => Err("Only read access to Wallet status can be granted here. Open Wallet for other requests."),
        RequestTarget::Launch => Err("A launch request cannot be approved in Inbox."),
        RequestTarget::PeopleApp => Err("Only Home's own People app can use this."),
        RequestTarget::BrowserInternet => Err("Browser Internet access cannot be approved in Inbox."),
        RequestTarget::OpenedArchive => Err(OPENED_ARCHIVE_DENIAL),
    }
}

fn ask_sentence(agent: &OwnedAgent, ask: &RuntimeCapabilityPendingRequest) -> Option<String> {
    let word = crate::capability_summary::action_word(&ask.action);
    let own = agent_ask_location(agent, ask).ok()?;
    let place = if let AgentAsk::File(path) = own {
        let folder = match path.rsplit_once('/') {
            Some((dir, _)) if !dir.is_empty() => format!("{dir} in its own folder"),
            _ => "its own folder".to_string(),
        };
        // The folder is named, not the file, so nobody reads that all of it goes.
        match ask.action.as_str() {
            "read" | "write" => folder,
            _ => format!("something in {folder}"),
        }
    } else {
        ask.resource.clone()
    };
    let who = if matches!(own, AgentAsk::Service) {
        format!("{} ({})", agent.name, agent.id)
    } else {
        agent.name.clone()
    };
    Some(format!(
        "{who} asks to {word} {place}. It requests {} access to {}.",
        ask.action, ask.resource
    ))
}

fn push_capability_card(
    notifications: &mut HomeNotificationsSummary,
    id: String,
    action: &str,
    body: String,
    action_id: String,
    created_at: u64,
) {
    notifications.unread_count += 1;
    notifications.attention_count += 1;
    notifications.entries.push(HomeNotificationEntrySummary {
        id,
        source_app: SYSTEM_CAPSULE_ID.to_string(),
        kind: "capability_request".to_string(),
        title: capability_request_title(action),
        body,
        action_ref: Some(HomeNotificationActionSummary {
            app: SYSTEM_CAPSULE_ID.to_string(),
            action_id,
        }),
        severity: "attention".to_string(),
        read: false,
        created_at,
        ..Default::default()
    });
}

fn append_agent_asks(
    notifications: &mut HomeNotificationsSummary,
    caller: &str,
    agents: &[OwnedAgent],
    asks: &[RuntimeCapabilityPendingRequest],
) {
    for ask in asks {
        let Some(agent) = agents
            .iter()
            .find(|agent| agent.id == ask.agent_id && agent.owner == caller)
        else {
            continue;
        };
        let Some(body) = ask_sentence(agent, ask) else {
            continue;
        };
        push_capability_card(
            notifications,
            format!("capability-request:agent:{}", ask.request_id),
            &ask.action,
            body,
            format!("capability-approve-request:agent:{}", ask.request_id),
            ask.requested_at,
        );
    }
}

const UNREADABLE_APP_LIST: &str = "The apps you installed cannot open until this is repaired. Everything else in Home works, and the data your apps saved is still here.";

/// Who asks, who published it, and for what. An app chooses its own name and
/// the path it asks for, so both stand in quotes, where they cannot pass for
/// Home's words. The publisher's key stands right behind the name. Only a grant
/// that reaches the conversations with Assistant is described as one for them.
fn app_ask_sentence(ask: &RuntimeCapabilityPendingRequest) -> String {
    let asking = &ask.asking;
    if asking.app.is_empty() {
        return format!(
            "A capsule requests {} access to {}.",
            ask.action, ask.resource
        );
    }
    let (asks, word, place) = asked_for(ask);
    format!("{} {asks} to {word} {place}.", asking_name(asking))
}

/// How a card says it, with the thing that is asked for in plain words.
fn asked_for(ask: &RuntimeCapabilityPendingRequest) -> (&'static str, String, String) {
    let conversations = crate::provider_resource::ASSISTANT_WORKSPACE;
    let talks = crate::principal_did::covers(&ask.resource, conversations);
    let word = match ask.action.as_str() {
        "write" if talks => "change".into(),
        action => crate::capability_summary::action_word(action),
    };
    let service = elastos_common::localhost::service_name(&ask.resource);
    let place = match (ask.asking.place.as_str(), service) {
        ("", _) if talks => {
            let talks = "your conversations with Assistant, with your drafts and notes";
            return ("wants", word, talks.into());
        }
        ("", Some("object")) => format!("{:?} in your Library", ask.resource),
        ("", _) => format!("{:?}", ask.resource),
        (place, _) => place.into(),
    };
    ("asks", word, place)
}

/// The right in the words of System, for the person who may take it back.
#[cfg(unix)]
fn right_words(ask: &RuntimeCapabilityPendingRequest) -> super::super::home_door::Words {
    let does = match ask.resource.as_str() {
        crate::principal_did::MESSAGING_SEND => "send messages to your contacts as you".into(),
        crate::principal_did::MESSAGING_NEXT_EVENT => {
            "read messages that your contacts send to your apps".into()
        }
        who if crate::principal_did::is_the_question(who) => "ask Home who you are".into(),
        _ => {
            let (_, word, place) = asked_for(ask);
            let word = match ask.action.as_str() {
                "admin" => "manage".into(),
                "buy" => "spend your money on".into(),
                _ => word,
            };
            format!("{word} {place}")
        }
    };
    // Without a name, System knows the app by the record of its opening.
    let app = match ask.asking.app.as_str() {
        "" => String::new(),
        _ => asking_name(&ask.asking),
    };
    super::super::home_door::Words { app, does }
}

fn not_owner(caller: &str, name: &str) -> String {
    format!("{caller} belongs to a different principal and does not own {name}")
}

fn capability_decision(action_id: &str) -> Option<(&str, bool)> {
    if let Some(id) = action_id.strip_prefix("capability-approve-request:") {
        return Some((id, true));
    }
    action_id
        .strip_prefix("capability-deny-request:")
        .map(|id| (id, false))
}

/// Who sees and answers an app's request. What is only about the person is
/// answered by that person alone, guest or administrator, and so is a request
/// for their own files, their conversations or their Library. What touches the
/// Home is answered by an administrator.
fn may_answer(
    ask: &RuntimeCapabilityPendingRequest,
    viewer: Option<&str>,
    folder: Option<&str>,
    admin: bool,
) -> bool {
    use crate::principal_did::{belongs, Belongs};
    match belongs(&ask.resource) {
        // Someone without a Profile has no identity, and is known by their folder.
        Belongs::Asker if ask.principal_did.is_none() => {
            folder.is_some_and(|name| ask.asking.folder == name)
        }
        Belongs::Asker => ask.principal_did.as_deref() == viewer,
        Belongs::Folder(name) => folder == Some(name),
        Belongs::Nobody => false,
        Belongs::Home => admin,
    }
}

/// The name of this person's own folder below `localhost://Users/`.
fn folder_of(data_dir: &std::path::Path, context: &HomeLaunchTokenContext) -> Option<String> {
    crate::principal_did::folder_of(Some(data_dir), context.principal_id())
}

/// Refuses this answer to a request that is not this person's to answer.
async fn ensure_may_answer(
    data_dir: &std::path::Path,
    context: &HomeLaunchTokenContext,
    request_id: &str,
) -> anyhow::Result<()> {
    let admin = ensure_admin_context(data_dir, context);
    let open = match load_live_runtime_coords(data_dir).await {
        Some(coords) => read_pending(&coords).await?,
        None => Vec::new(),
    };
    match open.iter().find(|ask| ask.request_id == request_id) {
        Some(ask)
            if may_answer(
                ask,
                context.principal_did(),
                folder_of(data_dir, context).as_deref(),
                admin.is_ok(),
            ) =>
        {
            Ok(())
        }
        Some(_) if admin.is_ok() => {
            anyhow::bail!("only the person whose files or identity this is can answer the request")
        }
        _ => admin,
    }
}

/// An app that this person opened asks for something of the Home, or for the
/// files of another person. They read who can allow it; there is nothing for
/// them to press.
fn append_waiting(
    notifications: &mut HomeNotificationsSummary,
    ask: &RuntimeCapabilityPendingRequest,
) {
    use crate::principal_did::{belongs, Belongs};
    let (title, waits) = match belongs(&ask.resource) {
        Belongs::Home => (
            "Waiting for the owner",
            "asks for something that belongs to this Home. The owner of this Home has to allow it.",
        ),
        Belongs::Folder(_) => (
            "Waiting for another person",
            "asks for files of another person on this Home. That person has to allow it.",
        ),
        Belongs::Asker | Belongs::Nobody => return,
    };
    notifications.unread_count += 1;
    notifications.entries.push(HomeNotificationEntrySummary {
        id: format!("capability-request:{}", ask.request_id),
        source_app: SYSTEM_CAPSULE_ID.to_string(),
        kind: "capability_request".to_string(),
        title: title.to_string(),
        body: format!("{} {waits}", asking_name(&ask.asking)),
        severity: "info".to_string(),
        created_at: ask.requested_at,
        ..Default::default()
    });
}

/// The app that asks, as Home knows it, with its publisher's key right behind.
/// An app chooses its own name, so it stands in quotes, where it cannot pass
/// for Home's words.
fn asking_name(asking: &crate::runtime::AskingApp) -> String {
    if asking.app.is_empty() {
        return "An app".to_string();
    }
    let publisher = match crate::crypto::decode_did_key(&asking.publisher_did) {
        Ok(key) => format!(
            " (publisher key {})",
            crate::publisher_key::fingerprint(&key)
        ),
        Err(_) => String::new(),
    };
    format!("{:?}{publisher}", asking.app)
}

/// The one request that has words of its own: who is this person?
fn identity_question(request: &RuntimeCapabilityPendingRequest) -> Option<String> {
    crate::principal_did::is_the_question(&request.resource).then(|| {
        format!(
            "{} wants to know your public identity. It is the same in every app and on every \
             Home, so apps that know it can tell that you are the same person. Apps on this \
             Home can already tell that it is the same account.",
            asking_name(&request.asking)
        )
    })
}

/// How long a yes in Inbox holds: `decide_capability` gives it for the run of
/// the app. The Inbox page knows this sentence as Home's own words.
const YES_LASTS: &str = "This lasts until you take it back in System under Security, the app ends, Home locks or you sign out everywhere. Closing its window does not end it.";

/// An app asks for a right that was taken back from it. The Inbox page knows
/// this sentence too.
#[cfg(unix)]
const TAKEN_BACK: &str = "This right was taken back, so the app cannot do this now.";

pub(super) fn append_runtime_capability_notifications(
    notifications: &mut HomeNotificationsSummary,
    data_dir: &std::path::Path,
    principal_id: &str,
    capability_requests: Vec<RuntimeCapabilityPendingRequest>,
) {
    for request in capability_requests {
        let Some(mut body) = capability_request_body(data_dir, principal_id, &request) else {
            continue;
        };
        // An app keeps what it learned about the person, so that card names no end.
        let learns = crate::principal_did::is_the_question(&request.resource);
        #[cfg(unix)]
        if super::super::home_door::was_taken_back(data_dir, &card_request(&request)) {
            body = format!("{body} {TAKEN_BACK}");
        }
        if !request.asking.app.is_empty() && !learns {
            body = format!("{body} {YES_LASTS}");
        }
        push_capability_card(
            notifications,
            format!("capability-request:{}", request.request_id),
            &request.action,
            body,
            format!("capability-approve-request:{}", request.request_id),
            request.requested_at,
        );
    }
}

#[cfg(unix)]
fn card_request(request: &RuntimeCapabilityPendingRequest) -> super::super::home_door::Request<'_> {
    super::super::home_door::Request {
        id: &request.request_id,
        launch: &request.session_id,
        resource: &request.resource,
        action: &request.action,
    }
}

/// The right that this person answers about, as the child lists the request
/// now. Refuses a request that is not shown to them.
#[cfg(unix)]
async fn card_to_answer(
    data_dir: &std::path::Path,
    principal_id: &str,
    request_id: &str,
) -> anyhow::Result<super::super::home_door::Given> {
    let coords = load_live_runtime_coords(data_dir)
        .await
        .ok_or_else(|| anyhow::anyhow!("local runtime is not running"))?;
    let open = read_pending(&coords).await?;
    let request = open
        .iter()
        .find(|request| request.request_id == request_id)
        .ok_or_else(|| anyhow::anyhow!("This request is no longer open."))?;
    let (card, words) = (card_request(request), right_words(request));
    super::super::home_door::take_card(data_dir, principal_id, &card, words).ok_or_else(|| {
        anyhow::anyhow!(
            "This request can only be answered by the person it is shown to, as Inbox shows it."
        )
    })
}

/// What the card says. An app that was opened by its bundle is named from
/// Home's own record. A request that Home does not show has no card.
fn capability_request_body(
    data_dir: &std::path::Path,
    principal_id: &str,
    request: &RuntimeCapabilityPendingRequest,
) -> Option<String> {
    #[cfg(unix)]
    {
        use super::super::home_door::{show_card, Shown};
        match show_card(data_dir, principal_id, &card_request(request)) {
            Shown::Theirs(app) => {
                if let Some(question) = identity_question(request) {
                    return Some(question);
                }
                // An app of a signed bundle is named with its publisher.
                let who = match request.asking.app.as_str() {
                    "" => app,
                    _ => asking_name(&request.asking),
                };
                return Some(match request.resource.as_str() {
                    crate::principal_did::MESSAGING_SEND => {
                        format!("{who} wants to send messages to your contacts as you.")
                    }
                    crate::principal_did::MESSAGING_NEXT_EVENT => {
                        format!(
                            "{who} wants to read messages that your contacts send to your apps."
                        )
                    }
                    _ if !request.asking.app.is_empty() => app_ask_sentence(request),
                    resource => format!("{who} requests {} access to {resource}.", request.action),
                });
            }
            Shown::Hidden => return None,
            Shown::Unknown => {}
        }
    }
    #[cfg(not(unix))]
    let _ = (data_dir, principal_id);
    Some(identity_question(request).unwrap_or_else(|| app_ask_sentence(request)))
}

fn capability_request_title(action: &str) -> String {
    match action {
        "read" => "Read access request".to_string(),
        "write" => "Write access request".to_string(),
        "execute" => "Execute access request".to_string(),
        "delete" => "Delete access request".to_string(),
        "message" => "Message access request".to_string(),
        "admin" => "Admin access request".to_string(),
        "buy" => "Buy access request".to_string(),
        _ => "Capability request".to_string(),
    }
}

fn wallet_approval_title(intent: &str) -> String {
    match intent {
        "auth_challenge" => "Review sign-in request".to_string(),
        "capability_grant" => "Review access request".to_string(),
        "credential" => "Sign a credential".to_string(),
        "publish_envelope" => "Review publishing request".to_string(),
        "transaction_intent" => "Send transaction".to_string(),
        "browser_account_access" => "Share your wallet address with this site".to_string(),
        "browser_personal_sign" => "Sign a message".to_string(),
        "browser_typed_data_sign" => "Sign typed data".to_string(),
        "bitcoin_bip322_proof" => "Confirm this Bitcoin account is yours".to_string(),
        elastos_wallet_contract::PROTECTED_CONTENT_RIGHTS_SIGNATURE_INTENT => {
            "Open paid content".to_string()
        }
        "revocation" => "Review request".to_string(),
        _ => "Review request".to_string(),
    }
}

pub(super) async fn inbox_action(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let launch =
        match require_home_launch_token_binding(&state.data_dir, &headers, &[INBOX_CAPSULE_ID]) {
            Ok(launch) => launch,
            Err(err) => return inbox_error_response(err),
        };
    let authority = match runtime_wallet_authority(&state.data_dir, &launch) {
        Ok(authority) => authority,
        Err(err) => return inbox_error_response(err),
    };
    let context = launch.context.clone();

    let action = match parse_inbox_action_request(&headers, &body).map_err(anyhow::Error::msg) {
        Ok(req) => req,
        Err(err) => return inbox_error_response(err),
    };
    if action.action_id.starts_with("room-approve-request:")
        || action.action_id.starts_with("room-deny-request:")
    {
        if state.collaboration_chat_product_port.is_some() {
            return super::gateway_room::configured_legacy_room_control_unsupported_response();
        }
        if let Err(error) = ensure_admin_context(&state.data_dir, &context) {
            return inbox_error_response(error);
        }
    }
    let homes = capability_decision(&action.action_id).map(|(id, _)| id);
    if let Some(id) = homes.filter(|id| {
        id.strip_prefix("agent:")
            .filter(|rest| !rest.is_empty())
            .is_none()
    }) {
        if let Err(error) = ensure_may_answer(&state.data_dir, &context, id).await {
            return inbox_error_response(error);
        }
    }
    match dispatch_inbox_action(&state, &launch, &context, &authority, &action).await {
        Ok(message) => {
            let result = inspect_action_request_id_from_action(&action.action_id)
                .map(|id| inspect_action_result_receipt(&state.data_dir, id))
                .transpose();
            match result {
                Ok(result) => Json(InboxActionResponse { message, result }).into_response(),
                Err(err) => inbox_error_response(err),
            }
        }
        // A custody refusal answers with its code, as the Custody app's do.
        Err(err)
            if err
                .downcast_ref::<crate::custody_pool_setup::CustodyRefusal>()
                .is_some() =>
        {
            custody_error_response(err)
        }
        Err(err) => inbox_error_response(err),
    }
}

fn inspect_action_request_id_from_action(action_id: &str) -> Option<&str> {
    action_id
        .strip_prefix("inspect-approve-request:")
        .or_else(|| action_id.strip_prefix("inspect-deny-request:"))
}

fn parse_inbox_action_request(
    headers: &HeaderMap,
    body: &Bytes,
) -> Result<InboxActionRequest, String> {
    let content_type = headers
        .get(axum::http::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("");
    if content_type.starts_with("application/json") {
        serde_json::from_slice(body).map_err(|err| format!("invalid inbox action body: {err}"))
    } else if content_type.starts_with("application/x-www-form-urlencoded") {
        let action_id = form_urlencoded::parse(body.as_ref())
            .find_map(|(key, value)| (key == "action_id").then(|| value.into_owned()))
            .filter(|value| !value.trim().is_empty())
            .ok_or_else(|| "missing action_id".to_string())?;
        Ok(InboxActionRequest {
            action_id,
            step_up_token: None,
            request_binding: None,
            step_up_request: None,
        })
    } else {
        Err("unsupported inbox action content type".to_string())
    }
}

fn app_update_approval_error(cid: &str, error: anyhow::Error) -> anyhow::Error {
    const CHANGED: &str =
        "Review the current app update. The request changed before Inbox approval.";
    if error
        .chain()
        .any(|cause| cause.is::<crate::bundle_admission::BundleRefusal>())
    {
        tracing::warn!(%error, cid, "App update approval refused");
        return error;
    }
    if matches!(
        error.to_string().as_str(),
        "Cannot downgrade an installed app"
            | "This version already has an active bundle"
            | "Pending app update changed"
            | "This app has no pending update"
    ) {
        return error.context(CHANGED);
    }
    tracing::warn!(%error, cid, "App update approval failed");
    error
}

async fn dispatch_inbox_action(
    state: &GatewayState,
    launch: &RequiredHomeLaunchToken,
    context: &HomeLaunchTokenContext,
    authority: &RuntimeWalletAuthority,
    action: &InboxActionRequest,
) -> anyhow::Result<String> {
    let action_id = action.action_id.as_str();
    // Each positive permission decision from a wallet session uses the account's
    // passkey. Denying an app update does too, so a wallet session alone cannot
    // drop an update. Existing action-specific consumers keep their own exact
    // intent.
    let positive = [
        "app-update-approve:",
        "app-update-deny:",
        "community-presence-always:",
        "community-presence-open:",
        "contact-accept-request:",
        "room-approve-request:",
        "capability-approve-request:",
        "service-approve-request:",
        "model-egress-approve:",
        crate::jev_approval_lens::HOSTED_HTTP_APPROVE_PREFIX,
    ]
    .iter()
    .any(|prefix| action_id.starts_with(prefix))
        || action_id == WALLET_PRICE_HTTP_APPROVE_ACTION_ID
        || action_id == CREATOR_CHANNELS_HTTP_APPROVE_ACTION_ID
        || action_id == MARKETPLACE_DIRECTORY_HTTP_APPROVE_ACTION_ID;
    let _approving_passkey = if positive {
        crate::api::auth_gateway::wallet_action_approval(
            state,
            launch,
            action.step_up_token.as_deref(),
            "inbox.approve",
            &serde_json::json!({"action_id":action_id}),
        )?
    } else {
        None
    };
    if action_id.starts_with("browser-internet-") {
        return gateway_browser_internet::answer(
            state,
            launch,
            action_id,
            action.step_up_token.as_deref(),
        )
        .await;
    }
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    if action_id.strip_prefix("notification-dismiss:") == Some(gateway_web_access::NOTICE_ID) {
        return gateway_web_access::put_notice_away(&state.data_dir, context);
    }
    if action_id.starts_with("notification-read:home-update:")
        || action_id.starts_with("notification-dismiss:home-update:")
    {
        return gateway_update_notice::acknowledge(&state.data_dir, context, action_id).await;
    }
    if action_id.starts_with("walletconnect-internet-") {
        return gateway_walletconnect::answer(
            state,
            launch,
            action_id,
            action.step_up_token.as_deref(),
        )
        .await;
    }
    if let Some(cid) = action_id.strip_prefix("app-update-approve:") {
        provider_install_owner(&state.data_dir, launch)?;
        let dir = crate::runtime::shared_home_bundle_and_trust_dir(&state.data_dir);
        let runtime = app_admission_runtime(&dir).await?;
        installs_for(&runtime, state, context).await;
        provider_install_owner(&state.data_dir, launch)?;
        crate::app_install::approve_pending_app_update(&runtime, &dir, cid)
            .await
            .map_err(|error| app_update_approval_error(cid, error))?;
        return Ok("App updated.".into());
    }
    if let Some(cid) = action_id.strip_prefix("app-update-deny:") {
        provider_install_owner(&state.data_dir, launch)?;
        let dir = crate::runtime::shared_home_bundle_and_trust_dir(&state.data_dir);
        let cid = cid.to_owned();
        tokio::task::spawn_blocking(move || {
            crate::app_install::clear_pending_app_update(&dir, &cid)
        })
        .await??;
        return Ok("Kept the current version.".into());
    }
    if let Some(cid) = action_id.strip_prefix("provider-install-approve:") {
        return provider_install_answer(state, launch, cid, true, action.step_up_token.as_deref());
    }
    if let Some(cid) = action_id.strip_prefix("provider-install-deny:") {
        return provider_install_answer(state, launch, cid, false, None);
    }
    let data_dir = &state.data_dir;
    // Entries one account owns, such as its direct messages, change only for
    // that account.
    let viewer = super::gateway_home_system::profile_to_open_home(data_dir, context)
        .map(|profile| profile.document().profile_did.clone());
    let admin = ensure_admin_context(data_dir, context).is_ok();
    if let Some(notification_id) = action_id.strip_prefix("notification-read:") {
        return Ok(
            match crate::notifications::mark_read(
                data_dir,
                viewer.as_deref(),
                admin,
                notification_id,
            )? {
                true => "Marked inbox entry read.".to_string(),
                false => "That inbox entry was already read or is no longer present.".to_string(),
            },
        );
    }
    if let Some(notification_id) = action_id.strip_prefix("notification-dismiss:") {
        return Ok(
            match crate::notifications::dismiss(
                data_dir,
                viewer.as_deref(),
                admin,
                notification_id,
            )? {
                true => "Dismissed inbox entry.".to_string(),
                false => "That inbox entry is already gone.".to_string(),
            },
        );
    }
    if let Some(answer) = super::gateway_collaboration_presence::answer_community_presence_request(
        state, context, action_id,
    )
    .await
    {
        return answer;
    }
    if let Some(request_hash) = action_id.strip_prefix("contact-accept-request:") {
        return decide_contact_request(
            state,
            context,
            request_hash,
            crate::collaboration_discovery::CollaborationContactDecision::Accepted,
        )
        .await;
    }
    if let Some(request_hash) = action_id.strip_prefix("contact-decline-request:") {
        return decide_contact_request(
            state,
            context,
            request_hash,
            crate::collaboration_discovery::CollaborationContactDecision::Declined,
        )
        .await;
    }
    if let Some(request_id) = action_id.strip_prefix("room-approve-request:") {
        let message = match crate::room_service::approve_request(data_dir, request_id)? {
            Some(outcome) => format!(
                "Approved Chat web guest request for {} on {}.",
                outcome.display_name, outcome.device_label
            ),
            None => "That web guest request is no longer pending.".to_string(),
        };
        let summary = crate::room_service::load_summary(data_dir)?;
        let _ = crate::notifications::sync_room_notifications(data_dir, &summary);
        let _ = crate::notifications::mark_acted_for_action(data_dir, None, action_id);
        return Ok(message);
    }
    if let Some(request_id) = action_id.strip_prefix("room-deny-request:") {
        let message =
            match crate::room_service::deny_request(data_dir, request_id, "Denied from Inbox.")? {
                Some(outcome) => format!(
                    "Denied Chat web guest request for {} on {}.",
                    outcome.display_name, outcome.device_label
                ),
                None => "That web guest request is no longer pending.".to_string(),
            };
        let summary = crate::room_service::load_summary(data_dir)?;
        let _ = crate::notifications::sync_room_notifications(data_dir, &summary);
        let _ = crate::notifications::mark_acted_for_action(data_dir, None, action_id);
        return Ok(message);
    }
    // Only Wallet shows what a request signs, so Inbox approves none of them.
    if let Some(request_id) = action_id.strip_prefix("wallet-approve-request:") {
        let pending = pending_wallet_approval_request(state, authority, request_id).await?;
        if pending.intent == "browser_account_access" {
            anyhow::bail!("Review Browser account access in Wallet before allowing it");
        }
        if pending.connector_id.is_some() {
            anyhow::bail!("Open the approval method to approve external wallet requests");
        }
        anyhow::bail!("Review this request in Wallet before you approve it");
    }
    if let Some(request_id) = action_id.strip_prefix("wallet-reject-request:") {
        let rejected = runtime_wallet_data(
            state,
            authority,
            elastos_wallet_contract::WalletProviderOperationV2::RejectApproval {
                request_id: request_id.to_string(),
                reason: "Rejected in Inbox".to_string(),
            },
        )
        .await?;
        clear_tx_consent(data_dir, authority, request_id);
        let dismissed = wallet_approval_is_dismissal(&rejected["approval_request"]);
        append_wallet_approval_audit(
            data_dir,
            WalletApprovalAuditInput {
                capsule_id: INBOX_CAPSULE_ID,
                event_type: if dismissed {
                    "wallet.approval.dismissed"
                } else {
                    "wallet.approval.rejected"
                },
                principal_id: context.principal_id(),
                session_id: context.session_id(),
                request_id,
                result: if dismissed { "dismissed" } else { "rejected" },
                reason: if dismissed {
                    elastos_wallet_contract::WALLETCONNECT_DISMISSAL_REASON
                } else {
                    "Wallet approval rejected through Runtime authority"
                },
            },
        )?;
        return Ok(if dismissed {
            "Request dismissed. This does not cancel the transaction in your wallet. Check your wallet before making a new request."
        } else {
            "Request rejected."
        }
        .to_string());
    }
    if let Some(request_id) = action_id
        .strip_prefix(crate::custody_surface::INBOX_ACTION_APPROVE_REQUEST)
        .and_then(|rest| rest.strip_prefix(':'))
    {
        return approve_custody_request(
            state,
            launch,
            request_id,
            action.step_up_token.as_deref(),
            action.step_up_request.as_ref(),
        )
        .await;
    }
    if let Some(request_id) = action_id
        .strip_prefix(crate::custody_surface::INBOX_ACTION_DECLINE_REQUEST)
        .and_then(|rest| rest.strip_prefix(':'))
    {
        return decline_custody_request(state, context, request_id).await;
    }
    // META-PUBLIC A4: consent and "Stop sharing metadata".
    if action_id == crate::custody_surface::INBOX_ACTION_PUBLIC_METADATA_ENABLE {
        return super::gateway_public_ipfs::public_metadata_enable(
            state,
            launch,
            action.step_up_token.as_deref(),
            action.step_up_request.as_ref(),
        )
        .await;
    }
    if action_id == crate::custody_surface::INBOX_ACTION_PUBLIC_METADATA_STOP {
        return super::gateway_public_ipfs::public_metadata_stop(state, launch).await;
    }
    if let Some((request_id, approve)) = capability_decision(action_id) {
        if let Some(id) = request_id
            .strip_prefix("agent:")
            .filter(|id| !id.is_empty())
        {
            return answer_agent_ask(data_dir, context.principal_id(), id, approve).await;
        }
        // One answer at a time: two to one request would each see it open.
        // The card is taken before the answer: once the child has it, the
        // request is no longer open. An approval counts here first, because
        // the app can use it at once.
        #[cfg(unix)]
        let _one = grant_answer_gate().lock().await;
        #[cfg(unix)]
        let given = Some(card_to_answer(data_dir, context.principal_id(), request_id).await?)
            .filter(|_| approve)
            .inspect(|given| super::super::home_door::allow(data_dir, given));
        let answered = match approve {
            true => approve_runtime_capability_request(data_dir, request_id).await,
            false => deny_runtime_capability_request(data_dir, request_id).await,
        };
        // The grant can be there although its answer is lost. Then it is ended
        // here, or it stays in System until somebody ends it.
        #[cfg(unix)]
        if let (Err(error), Some(given)) = (&answered, &given) {
            super::super::home_door::doubt(data_dir, given);
            let grant = [request_id.to_string()];
            let ended = withdraw_app_grants(data_dir, &grant).await;
            if ended.is_ok_and(|ended| ended || plane_refused(error)) {
                super::super::home_door::confirm_gone(data_dir, &grant);
            }
        }
        let answered = answered?;
        return Ok(answered);
    }
    if let Some(request_id) = action_id.strip_prefix("service-approve-request:") {
        let discovery_service = state.collaboration_discovery_service.clone();
        let provider_registry = state.provider_registry.clone();
        let data_dir = data_dir.clone();
        let context = context.clone();
        let request_id = request_id.to_string();
        return tokio::task::spawn_blocking(move || {
            approve_home_service_access_request(
                &data_dir,
                &context,
                provider_registry.as_deref(),
                discovery_service.as_ref(),
                &request_id,
            )
        })
        .await
        .map_err(|err| anyhow::anyhow!(err))?;
    }
    if let Some(request_id) = action_id.strip_prefix("service-deny-request:") {
        return super::deny_model_grant_and_settle(
            state.provider_registry.clone(),
            data_dir,
            context,
            state.collaboration_discovery_service.as_ref(),
            request_id,
        )
        .await;
    }
    if let Some(request_id) = action_id.strip_prefix("agent-plan-deny-request:") {
        return super::gateway_inspect_actions::deny_agent_plan_request(
            data_dir,
            context.principal_id(),
            request_id,
        );
    }
    if let Some(request_id) = action_id.strip_prefix("agent-plan-approve-request:") {
        if state.provider_registry.is_none() {
            anyhow::bail!("agent plan provider registry unavailable");
        }
        let card = action
            .request_binding
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("agent plan approval requires the card binding"))?;
        super::gateway_inspect_actions::approve_agent_plan_request(
            state,
            launch,
            context,
            request_id,
            card,
            action.step_up_token.as_deref(),
        )?;
        if let Some(plan) = super::gateway_inspect_actions::plan_of_step(data_dir, request_id) {
            let asks_next = super::gateway_inspect_actions::begin_agent_plan(
                data_dir,
                context.principal_id(),
                &plan,
            )?;
            let said = if asks_next {
                PLAN_STEP_APPROVED
            } else {
                PLAN_LAST_STEP_APPROVED
            };
            return Ok(said.to_string());
        }
        return super::gateway_inspect_actions::dispatch_approved_agent_plan(
            state, context, request_id,
        )
        .await;
    }
    if let Some(request_id) = action_id.strip_prefix("agent-plan-approve-all:") {
        if state.provider_registry.is_none() {
            anyhow::bail!("agent plan provider registry unavailable");
        }
        let cards = action
            .request_binding
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("agent plan approval requires the card binding"))?;
        super::gateway_inspect_actions::approve_whole_agent_plan(
            state,
            launch,
            context,
            request_id,
            cards,
            action.step_up_token.as_deref(),
        )?;
        let plan = super::gateway_inspect_actions::plan_of_step(data_dir, request_id)
            .ok_or_else(|| anyhow::anyhow!("this agent plan is gone"))?;
        super::gateway_inspect_actions::begin_agent_plan(data_dir, context.principal_id(), &plan)?;
        return Ok(PLAN_APPROVED.to_string());
    }
    if let Some(request_id) = action_id.strip_prefix("inspect-approve-request:") {
        let Some(step_up_token) = action.step_up_token.as_deref() else {
            anyhow::bail!("fresh passkey verification is required to approve an Inspector action");
        };
        return approve_inspect_action_request(state, launch, context, request_id, step_up_token)
            .await;
    }
    if let Some(request_id) = action_id.strip_prefix("inspect-deny-request:") {
        return deny_inspect_action_request(state, context, request_id);
    }
    if action_id == WALLET_PRICE_HTTP_APPROVE_ACTION_ID {
        ensure_admin_context(data_dir, context)?;
        // Only a page from before an update has this button. A yes to it allows
        // nothing: Wallet asks for its address itself, with the passkey.
        let _ = crate::notifications::mark_acted_for_action(data_dir, None, action_id);
        append_wallet_price_policy_audit(
            data_dir,
            context.principal_id(),
            context.session_id(),
            "dismissed",
            "Put the older Wallet market-price question in Inbox away",
        )?;
        return Ok("Open Wallet to allow market prices.".to_string());
    }
    if action_id == CREATOR_CHANNELS_HTTP_APPROVE_ACTION_ID {
        ensure_admin_context(data_dir, context)?;
        let approved_at = now_ts();
        store_creator_channels_http_policy(data_dir, context.principal_id(), approved_at)?;
        let _ = crate::notifications::mark_acted_for_action(data_dir, None, action_id);
        append_creator_channels_policy_audit(
            data_dir,
            context.principal_id(),
            &context.session_id,
            "approved",
            "Approved Creator channel directory HTTP source through Inbox",
        )?;
        return Ok("Approved Creator channel directory.".to_string());
    }
    if action_id == MARKETPLACE_DIRECTORY_HTTP_APPROVE_ACTION_ID {
        ensure_admin_context(data_dir, context)?;
        let approved_at = now_ts();
        MARKET_DIRECTORY.store_policy(data_dir, context.principal_id(), approved_at)?;
        let _ = crate::notifications::mark_acted_for_action(data_dir, None, action_id);
        MARKET_DIRECTORY.append_policy_audit(
            data_dir,
            context.principal_id(),
            &context.session_id,
            "approved",
            "Approved Marketplace directory HTTP source through Inbox",
        )?;
        return Ok("Approved Marketplace directory.".to_string());
    }
    if MARKET_DIRECTORY.is_deny_action(action_id) {
        ensure_admin_context(data_dir, context)?;
        let _ = crate::notifications::dismiss_external_http_request(
            data_dir,
            MARKETPLACE_DIRECTORY_HTTP_REQUEST_ID,
        );
        MARKET_DIRECTORY.append_policy_audit(
            data_dir,
            context.principal_id(),
            &context.session_id,
            "rejected",
            "Rejected Marketplace directory HTTP source through Inbox",
        )?;
        return Ok("Rejected Marketplace directory.".to_string());
    }
    if CREATOR_CHANNEL_DIRECTORY.is_deny_action(action_id) {
        ensure_admin_context(data_dir, context)?;
        let _ = crate::notifications::dismiss_external_http_request(
            data_dir,
            CREATOR_CHANNELS_HTTP_REQUEST_ID,
        );
        append_creator_channels_policy_audit(
            data_dir,
            context.principal_id(),
            &context.session_id,
            "rejected",
            "Rejected Creator channel directory HTTP source through Inbox",
        )?;
        return Ok("Rejected Creator channel directory.".to_string());
    }
    if action_id.strip_prefix(WALLET_PRICE_HTTP_DENY_ACTION_PREFIX) == Some("coingecko") {
        ensure_admin_context(data_dir, context)?;
        let _ = crate::notifications::dismiss_external_http_request(
            data_dir,
            WALLET_PRICE_HTTP_REQUEST_ID,
        );
        append_wallet_price_policy_audit(
            data_dir,
            context.principal_id(),
            context.session_id(),
            "rejected",
            "Rejected Wallet market-price HTTP source through Inbox",
        )?;
        return Ok("Rejected Wallet market-price source.".to_string());
    }
    #[cfg(unix)]
    if let Some(request_id) =
        action_id.strip_prefix(crate::api::model_provider_egress_decision::END_PREFIX)
    {
        ensure_admin_context(data_dir, context)?;
        let proof = context
            .proof_binding_id()
            .ok_or_else(|| anyhow::anyhow!("admin passkey required"))?;
        let _decision = crate::api::model_provider_egress_decision::transition_gate(data_dir)
            .lock_owned()
            .await;
        // The wait can be long, and an owner can lose the role meanwhile.
        ensure_admin_context(data_dir, context)?;
        let _offer_id = crate::api::model_provider_egress_decision::endable_decision_offer_id(
            data_dir, request_id, proof,
        )?;
        crate::api::model_provider_egress_decision::end_decision(data_dir, request_id, proof)?;
        #[cfg(unix)]
        let _end =
            crate::api::hosted_egress_admission::begin_hosted_end(data_dir, &_offer_id).await;
        let _ = crate::notifications::dismiss_external_http_request(data_dir, request_id);
        return Ok(
            "Ended this hosted access. A later request needs a new Inbox decision.".to_string(),
        );
    }
    #[cfg(unix)]
    if let Some(request_id) =
        action_id.strip_prefix(crate::api::model_provider_egress_decision::APPROVE_PREFIX)
    {
        ensure_admin_context(data_dir, context)?;
        let proof = context
            .proof_binding_id()
            .ok_or_else(|| anyhow::anyhow!("admin passkey required"))?;
        let _decision = crate::api::model_provider_egress_decision::transition_gate(data_dir)
            .lock_owned()
            .await;
        ensure_admin_context(data_dir, context)?;
        let proof = _approving_passkey.as_deref().unwrap_or(proof);
        crate::api::model_provider_egress_decision::approve(data_dir, request_id, proof)?;
        let _ = crate::notifications::mark_acted_for_action(data_dir, None, action_id);
        return Ok(
            "Approved this hosted access. End it in Inbox when it is no longer needed.".to_string(),
        );
    }
    #[cfg(unix)]
    if let Some(request_id) =
        action_id.strip_prefix(crate::api::model_provider_egress_decision::DENY_PREFIX)
    {
        ensure_admin_context(data_dir, context)?;
        let proof = context
            .proof_binding_id()
            .ok_or_else(|| anyhow::anyhow!("admin passkey required"))?;
        let _decision = crate::api::model_provider_egress_decision::transition_gate(data_dir)
            .lock_owned()
            .await;
        ensure_admin_context(data_dir, context)?;
        crate::api::model_provider_egress_decision::deny(data_dir, request_id, proof)?;
        let _ = crate::notifications::dismiss_external_http_request(data_dir, request_id);
        return Ok("Denied this hosted access.".to_string());
    }
    if let Some(request_id) =
        action_id.strip_prefix(crate::jev_approval_lens::HOSTED_HTTP_APPROVE_PREFIX)
    {
        ensure_admin_context(data_dir, context)?;
        crate::jev_approval_lens::record_human_decision(data_dir, request_id, "approve")?;
        let _ = crate::notifications::mark_acted_for_action(data_dir, None, action_id);
        return Ok(
            "Recorded your approval. Runtime still asks in Inbox before anything is sent."
                .to_string(),
        );
    }
    if let Some(request_id) =
        action_id.strip_prefix(crate::jev_approval_lens::HOSTED_HTTP_DENY_PREFIX)
    {
        ensure_admin_context(data_dir, context)?;
        crate::jev_approval_lens::record_human_decision(data_dir, request_id, "deny")?;
        let _ = crate::notifications::dismiss_external_http_request(data_dir, request_id);
        return Ok("Denied this hosted connection.".to_string());
    }
    anyhow::bail!("unknown inbox action");
}

async fn decide_contact_request(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
    request_hash: &str,
    decision: crate::collaboration_discovery::CollaborationContactDecision,
) -> anyhow::Result<String> {
    let request_hash = request_hash.trim();
    if request_hash.is_empty() {
        anyhow::bail!("contact request is missing");
    }
    let service = state
        .collaboration_discovery_service
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("contact decisions are not available on this Home"))?;
    let authority = super::gateway_home_system::load_configured_contact_authority_for_context(
        &state.data_dir,
        context,
        Some(service),
    )?
    .ok_or_else(|| anyhow::anyhow!("save your Profile before deciding contact requests"))?;
    super::gateway_home_system::register_configured_contact_sync_for_context(
        service,
        context,
        &authority,
        now_ts(),
    )?;
    service
        .submit_contact_decision(
            authority.store.as_ref(),
            &authority.profile,
            request_hash,
            decision,
            now_ts(),
        )
        .await?;
    service.wake_registered_sync(authority.store.as_ref(), &authority.profile, now_ts())?;
    Ok(match decision {
        crate::collaboration_discovery::CollaborationContactDecision::Accepted => {
            "Contact added.".to_string()
        }
        crate::collaboration_discovery::CollaborationContactDecision::Declined => {
            "Request declined.".to_string()
        }
    })
}

#[derive(Debug)]
struct PlaneStatus {
    code: u16,
    message: String,
}

impl std::fmt::Display for PlaneStatus {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let _ = self.code;
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for PlaneStatus {}

pub async fn preview_inbox(
    data: &std::path::Path,
    approve: Option<String>,
    deny: Option<String>,
) -> anyhow::Result<()> {
    let coords =
        crate::runtime_control::preview_coords(data).context("Start a local web preview first.")?;
    let result = answer_preview_inbox(&coords, approve, deny).await;
    release_preview_shell(&coords).await;
    result
}

async fn answer_preview_inbox(
    coords: &crate::runtime_control::RuntimeCoords,
    approve: Option<String>,
    deny: Option<String>,
) -> anyhow::Result<()> {
    let pending = read_pending(coords).await?;
    if let Some(id) = approve.as_ref().or(deny.as_ref()) {
        let current = pending.iter().any(|ask| &ask.request_id == id);
        anyhow::ensure!(current, "Request is no longer pending.");
        let answer = decide_capability(coords, id, approve.is_some()).await?;
        println!("{answer}");
    } else if pending.is_empty() {
        println!("No pending preview requests.");
    } else {
        for ask in pending {
            let resource = ask.resource.escape_debug();
            println!("{}  {}  {resource}", ask.request_id, ask.action);
        }
        println!("Use elastos inbox --approve ID or elastos inbox --deny ID.");
    }
    Ok(())
}

async fn release_preview_shell(coords: &crate::runtime_control::RuntimeCoords) {
    let token = shell_cache()
        .lock()
        .ok()
        .and_then(|map| map.get(&coords.api_url).cloned());
    let Some(token) = token else {
        return;
    };
    if let Ok(client) = crate::tls_provider::reqwest_loopback_client_builder()
        .timeout(Duration::from_secs(3))
        .build()
    {
        let _ = client
            .post(format!("{}/api/auth/detach", coords.api_url))
            .bearer_auth(token)
            .send()
            .await;
    }
    forget_shell_url(&coords.api_url);
}

async fn decide_capability(
    coords: &crate::runtime_control::RuntimeCoords,
    request_id: &str,
    approve: bool,
) -> anyhow::Result<String> {
    let client = crate::tls_provider::reqwest_loopback_client_builder()
        .timeout(Duration::from_secs(3))
        .build()?;
    let (path, body, done) = if approve {
        (
            "grant",
            serde_json::json!({
                "request_id": request_id,
                "duration": "session",
                "rationale": "Approved in Inbox",
            }),
            "Approved.",
        )
    } else {
        (
            "deny",
            serde_json::json!({"request_id": request_id, "reason": "Denied in Inbox"}),
            "Denied.",
        )
    };
    let mut shell = cached_shell(&client, coords).await?;
    let mut response = client
        .post(format!("{}/api/capability/{path}", coords.api_url))
        .header(AUTHORIZATION, format!("Bearer {shell}"))
        .json(&body)
        .send()
        .await?;
    if response.status() == StatusCode::UNAUTHORIZED {
        forget_shell_url(&coords.api_url);
        shell = cached_shell(&client, coords).await?;
        response = client
            .post(format!("{}/api/capability/{path}", coords.api_url))
            .header(AUTHORIZATION, format!("Bearer {shell}"))
            .json(&body)
            .send()
            .await?;
    }
    let status = response.status();
    let text = response.text().await.unwrap_or_default();
    if !status.is_success() {
        let message = if text.trim().is_empty() {
            status.to_string()
        } else {
            text
        };
        return Err(anyhow::Error::new(PlaneStatus {
            code: status.as_u16(),
            message,
        }));
    }
    Ok(done.to_string())
}

pub(super) async fn approve_runtime_capability_request(
    data_dir: &std::path::Path,
    request_id: &str,
) -> anyhow::Result<String> {
    let coords = load_live_runtime_coords(data_dir)
        .await
        .ok_or_else(|| anyhow::anyhow!("local runtime is not running"))?;
    decide_capability(&coords, request_id, true).await
}

pub(super) async fn deny_runtime_capability_request(
    data_dir: &std::path::Path,
    request_id: &str,
) -> anyhow::Result<String> {
    let coords = load_live_runtime_coords(data_dir)
        .await
        .ok_or_else(|| anyhow::anyhow!("local runtime is not running"))?;
    decide_capability(&coords, request_id, false).await
}

async fn answer_agent_ask(
    data_dir: &std::path::Path,
    caller: &str,
    request_id: &str,
    approve: bool,
) -> anyhow::Result<String> {
    let coords = crate::api::agent_plane::live_coords(data_dir)
        .await
        .ok_or_else(|| anyhow::anyhow!("agent runtime is not running"))?;
    let pending = read_pending(&coords).await?;
    let Some(ask) = pending.iter().find(|row| row.request_id == request_id) else {
        let person = crate::auth::stored_principal_record(data_dir, caller)
            .ok()
            .flatten()
            .is_some_and(|record| record.kind == crate::auth::PrincipalKind::Human);
        if person && !crate::agents::owner_is_admin_now(data_dir, caller)? {
            anyhow::bail!(crate::agents::OWNER_NOT_ADMIN);
        }
        anyhow::bail!("that request is no longer pending");
    };
    if ask.agent_id.is_empty() {
        anyhow::bail!("the asking session has ended");
    }
    let agents = owned_agents(data_dir);
    let Some(agent) = agents.iter().find(|agent| agent.id == ask.agent_id) else {
        anyhow::bail!("{}", not_owner(caller, "this agent"));
    };
    if agent.owner != caller {
        anyhow::bail!("{}", not_owner(caller, &agent.name));
    }
    if !crate::agents::owner_is_admin_now(data_dir, caller)? {
        anyhow::bail!(crate::agents::OWNER_NOT_ADMIN);
    }
    if let Err(error) = crate::agents::stored_agent(data_dir, caller, &ask.agent_id) {
        let _ = sign_agent_grant(data_dir, caller, ask, request_id, "denied", "denied");
        let _ = decide_capability(&coords, request_id, false).await;
        return Err(error);
    }
    if let Err(reason) = agent_ask_location(agent, ask) {
        sign_agent_grant(data_dir, caller, ask, request_id, "denied", "denied")
            .map_err(|error| super::inbox_audit_refusal(error, "Deny this ask again."))?;
        decide_capability(&coords, request_id, false).await?;
        anyhow::bail!("{reason}");
    }
    // One answer at a time, so two approvals of one ask mint one grant.
    #[cfg(test)]
    super::gateway_tests::seams::pause_before_answer_gate(data_dir).await;
    let _gate = grant_answer_gate().lock().await;
    // A demotion commits under this gate, so the role read here holds until the grant.
    if !crate::agents::owner_is_admin_now(data_dir, caller)? {
        anyhow::bail!(crate::agents::OWNER_NOT_ADMIN);
    }
    if !approve {
        sign_agent_grant(data_dir, caller, ask, request_id, "denied", "denied")
            .map_err(|error| super::inbox_audit_refusal(error, "Deny this ask again."))?;
        return decide_capability(&coords, request_id, false).await;
    }
    let again = read_pending(&coords).await?;
    let Some(row) = again.iter().find(|item| item.request_id == request_id) else {
        anyhow::bail!("not_granted: the grant was already given");
    };
    // The signed approval exists before the mint. A crash before the send
    // leaves that row and no grant. `sent` is the marker that the request
    // left this process. After that marker, a crash, a timeout, or a failed
    // minted row is unresolved. `not_granted` is only a refusal the plane
    // answered before any mint.
    sign_agent_grant(data_dir, caller, row, request_id, "approved", "approved")
        .map_err(|error| super::inbox_audit_refusal(error, "Approve this ask again."))?;
    #[cfg(test)]
    if super::gateway_tests::seams::take_grant_kind(data_dir, "before-send") {
        anyhow::bail!("crash before the send");
    }
    sign_agent_grant(data_dir, caller, row, request_id, "sent", "sent").map_err(|error| {
        super::inbox_audit_refusal(error, "This approval is settled the next time Home starts.")
    })?;
    #[cfg(test)]
    if super::gateway_tests::seams::grant_kind_is(data_dir, "timeout") {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(3))
            .build()?;
        let shell = cached_shell(&client, &coords).await?;
        let hurried = reqwest::Client::builder()
            .timeout(Duration::from_millis(40))
            .build()?;
        let _ = hurried
            .post(format!("{}/api/capability/grant", coords.api_url))
            .header(AUTHORIZATION, format!("Bearer {shell}"))
            .json(&serde_json::json!({
                "request_id": request_id,
                "duration": "session",
                "rationale": "Approved in Inbox",
            }))
            .send()
            .await;
        let _ = sign_agent_grant(
            data_dir,
            caller,
            row,
            request_id,
            "unresolved",
            "the plane timed out",
        );
        anyhow::bail!("the plane timed out");
    }
    match decide_capability(&coords, request_id, true).await {
        Err(error) if plane_refused(&error) => {
            revoke_capability(&coords, request_id).await;
            let _ = sign_agent_grant(
                data_dir,
                caller,
                row,
                request_id,
                "not_granted",
                "not_granted",
            );
            Err(error)
        }
        Ok(answered) => {
            #[cfg(test)]
            if super::gateway_tests::seams::take_grant_kind(data_dir, "after-mint") {
                anyhow::bail!("crash after the mint");
            }
            match sign_agent_grant(data_dir, caller, row, request_id, "minted", "minted") {
                Ok(()) => Ok(answered),
                Err(error) => {
                    let _ = sign_agent_grant(
                        data_dir,
                        caller,
                        row,
                        request_id,
                        "unresolved",
                        "the minted row failed",
                    );
                    Err(error)
                }
            }
        }
        Err(error) => {
            let _ = sign_agent_grant(
                data_dir,
                caller,
                row,
                request_id,
                "unresolved",
                "the request was sent and the mint was not recorded",
            );
            Err(error)
        }
    }
}

pub(in crate::api) fn grant_answer_gate() -> &'static tokio::sync::Mutex<()> {
    static GATE: std::sync::OnceLock<tokio::sync::Mutex<()>> = std::sync::OnceLock::new();
    GATE.get_or_init(|| tokio::sync::Mutex::new(()))
}

#[cfg(test)]
fn plane_conflict(error: &anyhow::Error) -> bool {
    error
        .downcast_ref::<PlaneStatus>()
        .is_some_and(|status| status.code == 409)
}

fn plane_refused(error: &anyhow::Error) -> bool {
    error
        .downcast_ref::<PlaneStatus>()
        .is_some_and(|status| (400..500).contains(&status.code))
}

fn grant_reason(caller: &str, ask: &RuntimeCapabilityPendingRequest, cause: &str) -> String {
    serde_json::json!({
        "cause": cause,
        "principal": caller,
        "session": ask.session_id,
        "agent": ask.agent_id,
        "capsule": ask.agent_id,
        "resource": ask.resource,
    })
    .to_string()
}

fn sign_agent_grant(
    data_dir: &std::path::Path,
    caller: &str,
    ask: &RuntimeCapabilityPendingRequest,
    request_id: &str,
    kind: &str,
    cause: &str,
) -> anyhow::Result<()> {
    #[cfg(test)]
    if kind == "minted" && super::gateway_tests::seams::take_grant_kind(data_dir, "minted-row") {
        anyhow::bail!("the minted row failed");
    }
    #[cfg(test)]
    if kind == "sent" && super::gateway_tests::seams::take_grant_kind(data_dir, "sent") {
        anyhow::bail!("injected agent grant audit failure");
    }
    #[cfg(test)]
    if super::gateway_tests::seams::take_grant_fault(data_dir, false) {
        anyhow::bail!("injected agent grant audit failure");
    }
    crate::auth::append_audit_event(
        data_dir,
        elastos_runtime::auth::RuntimeAuditEventV1 {
            schema: elastos_runtime::auth::RuntimeAuditEventV1::SCHEMA.to_string(),
            event_id: format!("audit:{}", super::gateway_home_token::uuid_like_token()),
            event_type: format!("agent.grant.{kind}"),
            principal_id: Some(caller.to_string()),
            proof_binding_id: None,
            session_id: Some(ask.session_id.clone()),
            challenge_id: Some(request_id.to_string()),
            capsule_id: Some(ask.agent_id.clone()),
            result: kind.to_string(),
            reason: grant_reason(caller, ask, cause),
            occurred_at: now_ts(),
            signer_did: None,
            signature: None,
        },
    )
}

/// Withdraws grants of an app in the Runtime that runs apps. The caller has
/// ended the right in `home_door` first. A grant that is gone already is no
/// error. `true` when the Runtime ended every one of them now.
#[cfg(unix)]
pub(super) async fn withdraw_app_grants(
    data_dir: &std::path::Path,
    request_ids: &[String],
) -> anyhow::Result<bool> {
    let coords = load_live_runtime_coords(data_dir)
        .await
        .ok_or_else(|| anyhow::anyhow!("local runtime is not running"))?;
    let client = crate::tls_provider::reqwest_loopback_client_builder()
        .timeout(Duration::from_secs(3))
        .build()?;
    let shell = home_attach_shell(&client, &coords.api_url, &coords.attach_secret).await?;
    let mut ended = Ok(true);
    for id in request_ids {
        let mut url = reqwest::Url::parse(&coords.api_url)?;
        url.path_segments_mut()
            .map_err(|()| anyhow::anyhow!("local runtime has no address"))?
            .extend(["api", "capability", id]);
        // Without an answer the others would wait for theirs in vain too.
        let answer = client
            .delete(url)
            .header(AUTHORIZATION, format!("Bearer {shell}"))
            .send()
            .await?;
        // The Runtime answers 404 for one it does not know and 400 for one
        // that is not granted any more.
        match answer.status() {
            StatusCode::NOT_FOUND | StatusCode::BAD_REQUEST => ended = ended.map(|_| false),
            _ => {
                if let Err(error) = answer.error_for_status() {
                    ended = Err(error.into());
                }
            }
        }
    }
    ended
}

/// Withdraws an agent's grant in the Runtime behind `coords`. An app's right
/// is also on record in `home_door`; `gateway_app_rights` ends both.
async fn revoke_capability(coords: &crate::runtime_control::RuntimeCoords, request_id: &str) {
    let Ok(client) = crate::tls_provider::reqwest_loopback_client_builder()
        .timeout(Duration::from_secs(3))
        .build()
    else {
        return;
    };
    let Ok(shell) = home_attach_shell(&client, &coords.api_url, &coords.attach_secret).await else {
        return;
    };
    let url = format!("{}/api/capability/{request_id}", coords.api_url);
    let _ = client
        .delete(url)
        .header(AUTHORIZATION, format!("Bearer {shell}"))
        .send()
        .await;
}

fn copied_grant(
    event: &elastos_runtime::auth::RuntimeAuditEventV1,
) -> (String, RuntimeCapabilityPendingRequest) {
    let mut principal = event.principal_id.clone().unwrap_or_default();
    let mut ask = RuntimeCapabilityPendingRequest {
        request_id: event.challenge_id.clone().unwrap_or_default(),
        agent_id: event.capsule_id.clone().unwrap_or_default(),
        session_id: event.session_id.clone().unwrap_or_default(),
        resource: String::new(),
        ..Default::default()
    };
    if let Ok(value) = serde_json::from_str::<serde_json::Value>(&event.reason) {
        let text = |key: &str| {
            value
                .get(key)
                .and_then(serde_json::Value::as_str)
                .unwrap_or("")
                .to_string()
        };
        if !text("principal").is_empty() {
            principal = text("principal");
        }
        if !text("session").is_empty() {
            ask.session_id = text("session");
        }
        if !text("agent").is_empty() {
            ask.agent_id = text("agent");
        }
        if ask.agent_id.is_empty() && !text("capsule").is_empty() {
            ask.agent_id = text("capsule");
        }
        if !text("resource").is_empty() {
            ask.resource = text("resource");
        }
    }
    if ask.resource.is_empty() {
        ask.resource = event.reason.clone();
    }
    (principal, ask)
}

async fn grant_was_minted(data_dir: &std::path::Path, request_id: &str) -> bool {
    let Some(runtime) = crate::api::agent_plane::plane_runtime(data_dir) else {
        return false;
    };
    let Some((store, _, _)) = runtime.instance_authority_plane() else {
        return false;
    };
    store
        .get_request(request_id)
        .await
        .is_some_and(|request| request.is_granted())
}

/// An approved row with no later close is settled once. No `sent` marker means
/// the request never left, so the close is `not_sent`. A `sent` marker means
/// the request left: `crash after the mint` when the grant is still live, and
/// otherwise that the mint was not recorded. The close copies the approved
/// row's principal, session, agent, capsule, and resource.
pub(crate) async fn settle_unminted_agent_grants(data_dir: &std::path::Path) -> anyhow::Result<()> {
    let chain = crate::auth::reads::AuditChainView::read(data_dir)?;
    let mut open = Vec::new();
    let mut sent = std::collections::HashSet::new();
    for event in chain.rows() {
        let Some(id) = event.challenge_id.clone() else {
            continue;
        };
        match event.event_type.as_str() {
            "agent.grant.not_granted"
            | "agent.grant.minted"
            | "agent.grant.unresolved"
            | "agent.grant.not_sent" => {
                open.retain(|row: &elastos_runtime::auth::RuntimeAuditEventV1| {
                    row.challenge_id.as_deref() != Some(id.as_str())
                });
                sent.remove(&id);
            }
            "agent.grant.sent" => {
                sent.insert(id);
            }
            "agent.grant.approved"
                if open
                    .iter()
                    .all(|row| row.challenge_id.as_deref() != Some(id.as_str())) =>
            {
                open.push(event.clone());
            }
            _ => {}
        }
    }
    for event in &open {
        let id = event.challenge_id.clone().unwrap_or_default();
        let (principal, ask) = copied_grant(event);
        let (kind, cause) = if sent.contains(&id) {
            if grant_was_minted(data_dir, &id).await {
                ("unresolved", "crash after the mint")
            } else {
                (
                    "unresolved",
                    "the request was sent and the mint was not recorded",
                )
            }
        } else {
            ("not_sent", "crash before the send")
        };
        if let Err(error) = sign_agent_grant(data_dir, &principal, &ask, &id, kind, cause) {
            eprintln!("[gateway] grant settle skipped for {id}: {error:#}");
        }
    }
    Ok(())
}

#[rustfmt::skip]
pub(super) fn provider_install_owner(data: &std::path::Path, launch: &RequiredHomeLaunchToken) -> anyhow::Result<()> {
    anyhow::ensure!(launch.launch_context.executable_actor == INBOX_CAPSULE_ID && launch.context.root().kind() == Some(crate::auth::PrincipalKind::Human), "admin passkey required for provider install");
    ensure_admin_context(data, &launch.context)
}
/// The other install cards list what a separate, confined program may do. A
/// connection module has no such list: it is part of Home.
fn connection_module_card(
    data: &std::path::Path,
    request: &crate::provider_install::InstallRequest,
) -> (String, String) {
    let name = crate::provider_install::stored_bundle_name(data, &request.bundle_cid)
        .unwrap_or_else(|| "without a readable name".into());
    let next = if crate::connection_module::SUPPORTED {
        "After you approve it, choose it in System under Connection and restart Home."
    } else {
        "The ElastOS program on this computer cannot load connection modules, so you could not use it here."
    };
    (
        "Install a connection module".into(),
        format!(
            "Module: {}\nThis module connects your Home to other people's Homes. It runs as part of Home itself, not in a box of its own: it can read and change everything Home can. Approve it only if you trust its publisher with your whole Home.\n{next}\nPublisher: {}\nBundle CID: {}",
            name.escape_debug(),
            request.publisher_did.strip_prefix("did:key:").unwrap_or(&request.publisher_did),
            request.bundle_cid
        ),
    )
}
#[rustfmt::skip]
fn provider_install_answer(state: &GatewayState, launch: &RequiredHomeLaunchToken, cid: &str, approve: bool, token: Option<&str>) -> anyhow::Result<String> {
    let data = &state.data_dir; provider_install_owner(data, launch)?;
    let decision = if approve { "approved" } else { "denied" };
    // An approval names the passkey that approved it, which differs from the
    // session's proof when the admin signed in with a wallet. The token is
    // checked when it is consumed below, and must name this same passkey; a
    // token that cannot be read is refused there with its own error.
    let session_proof = launch.context.proof_binding_id.clone();
    let approver = match (approve, &session_proof) {
        (true, Some(session)) => Some(passkey_step_up_token_approver_unchecked(token.unwrap_or_default()).unwrap_or_else(|_| session.clone())),
        _ => session_proof.clone(),
    };
    let audit = crate::provider_install::with_store(data, false, |store| {
        let request = store.pending.get(cid).context("provider install request is not pending")?.clone();
        if approve { crate::provider_install::ensure_scheme_free(store, &request)?; }
        let event = elastos_runtime::auth::RuntimeAuditEventV1 {
            schema: elastos_runtime::auth::RuntimeAuditEventV1::SCHEMA.into(), event_id: format!("audit:{}", gateway_home_token::uuid_like_token()),
            event_type: format!("provider.install.{decision}"), principal_id: Some(launch.context.principal_id().into()),
            proof_binding_id: approver.clone(), session_id: Some(launch.context.session_id().into()),
            challenge_id: Some(cid.into()), capsule_id: Some(INBOX_CAPSULE_ID.into()), result: decision.into(),
            reason: serde_json::to_string(&request)?, occurred_at: now_ts(), signer_did: None, signature: None,
        };
        #[cfg(test)]
        if super::gateway_tests::seams::take_grant_fault(data, false) { return Err(super::inbox_audit_refusal(anyhow::anyhow!("injected provider install audit failure"), "Review the install request and try again.")); }
        let event = crate::provider_install::sign_decision(data, event)?;
        if approve {
            let granted_at = crate::provider_install::claim_age(store, &request.scheme, cid).map_or(event.occurred_at, |age| age.min(event.occurred_at));
            store.grants.insert(cid.into(), crate::provider_install::Grant {
                request: request.clone(), granted_by_principal_id: launch.context.principal_id().into(),
                proof_binding_id: approver.clone().context("admin passkey required")?,
                granted_at, signed_approval: Some(event.clone()),
            });
        }
        if !approve { store.replacements.remove(cid); }
        store.pending.remove(cid);
        store.update_cards.remove(cid);
        // Check the complete candidate, including its signed receipt, before spending proof.
        crate::provider_install::validate_store(store)?;
        provider_install_owner(data, launch)?;
        if approve {
            let approved_by = consume_passkey_step_up_token_with_approver(data, token.unwrap_or_default(), launch, 180, crate::provider_install::APPROVE, &serde_json::to_value(&request)?)?;
            anyhow::ensure!(Some(approved_by) == approver, "passkey step-up approver changed");
            provider_install_owner(data, launch)?;
        } else {
            crate::auth::append_audit_event(data, event.clone())?;
        }
        Ok((event, true))
    })?;
    if approve {
        // The grant and authoritative signed approval are already one durable record.
        // Failure or interruption of this optional audit-feed copy cannot split them.
        #[cfg(test)]
        if super::gateway_tests::seams::take_grant_fault(data, true) { anyhow::bail!("injected interruption after durable install approval"); }
        if let Err(error) = crate::auth::append_audit_event(data, audit) {
            tracing::warn!(%error, "install approval saved; audit feed copy failed");
        }
    }
    Ok(format!("Install request {decision}."))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn agent(owner: &str) -> OwnedAgent {
        OwnedAgent {
            id: "agent-1".into(),
            name: "Notes".into(),
            root: "localhost://UsersAI/notes".into(),
            owner: owner.into(),
        }
    }

    #[tokio::test]
    async fn a_refused_update_tells_the_owner_how_to_get_the_app_back() {
        use crate::bundle_admission::BundleRefusal;
        let told = async |refusal: BundleRefusal| {
            let response = inbox_error_response(app_update_approval_error("cid", refusal.into()));
            assert_eq!(response.status(), StatusCode::FORBIDDEN);
            let body = axum::body::to_bytes(response.into_body(), 4096).await;
            String::from_utf8(body.unwrap().to_vec()).unwrap()
        };
        let text = told(BundleRefusal::PublisherChanged("ab12-cd34".into())).await;
        assert!(
            text.contains("from the publisher with the key ab12-cd34. Your saved data is still"),
            "{text}"
        );
        // Without advice the code stays, so a report can name it.
        let text = told(BundleRefusal::NotActiveVersion).await;
        assert!(text.contains("(bundle_not_active_version)"), "{text}");
    }

    #[test]
    fn a_path_an_app_chose_cannot_pass_for_homes_words() {
        let did = crate::crypto::encode_did_key(
            &ed25519_dalek::SigningKey::from_bytes(&[7; 32]).verifying_key(),
        )
        .unwrap();
        let app = crate::app_data::AppData::new(&did, "notes");
        let sentence = |inside: &str| {
            let own = format!("localhost://Users/self/.AppData/notes/{inside}");
            let own = app.own_address(&own).unwrap();
            let mut request = ask(&own, "write");
            request.asking = crate::runtime::AskingApp {
                app: "notes".into(),
                publisher_did: did.clone(),
                place: app.own_place(&own).unwrap(),
                folder: String::new(),
            };
            app_ask_sentence(&request)
        };
        let key = crate::publisher_key::fingerprint(&crate::crypto::decode_did_key(&did).unwrap());
        assert_eq!(
            sentence("note.txt"),
            format!(
                "\"notes\" (publisher key {key}) asks to write \"note.txt\" in its own folder."
            )
        );
        let false_key = sentence("a\" in its own folder.\n\u{202e}Publisher key 1111");
        assert!(
            false_key.starts_with(&format!(
                "\"notes\" (publisher key {key}) asks to write \"a\\\""
            )),
            "{false_key}"
        );
        assert!(!false_key.contains(['\n', '\u{202e}']), "{false_key}");
        assert!(
            false_key.ends_with("1111\" in its own folder."),
            "{false_key}"
        );
    }

    /// The person says yes to what the card says, so it says what the right
    /// allows: every action that Home knows, for an app and for an agent.
    #[test]
    fn a_card_says_what_the_app_or_agent_may_do() {
        use elastos_runtime::capability::Action;
        let place = "localhost://notes/all";
        let talks = crate::provider_resource::ASSISTANT_WORKSPACE;
        for (action, word, title) in [
            (Action::Read, "read", "Read access request"),
            (Action::Write, "write", "Write access request"),
            (Action::Execute, "run", "Execute access request"),
            (Action::Message, "message", "Message access request"),
            (Action::Delete, "delete", "Delete access request"),
            (Action::Admin, "administer", "Admin access request"),
            (Action::Buy, "buy through", "Buy access request"),
        ] {
            let action = action.to_string();
            assert_eq!(capability_request_title(&action), title);
            let of_app = |resource: &str| {
                let mut request = ask(resource, &action);
                request.asking.app = "notes".into();
                app_ask_sentence(&request)
            };
            assert_eq!(
                of_app(place),
                format!("\"notes\" asks to {word} \"{place}\".")
            );
            let word_for_talks = if word == "write" { "change" } else { word };
            assert_eq!(
                of_app(talks),
                format!("\"notes\" wants to {word_for_talks} your conversations with Assistant, with your drafts and notes.")
            );
            let of_agent =
                |resource: &str| ask_sentence(&agent("owner-a"), &ask(resource, &action)).unwrap();
            let own = of_agent("localhost://UsersAI/notes/plans/july.txt");
            let what = match word {
                "read" | "write" => "",
                _ => "something in ",
            };
            assert!(
                own.starts_with(&format!(
                    "Notes asks to {word} {what}plans in its own folder. "
                )),
                "{own}"
            );
            let service = of_agent("localhost://did/get_did");
            assert!(
                service.starts_with(&format!(
                    "Notes (agent-1) asks to {word} localhost://did/get_did. "
                )),
                "{service}"
            );
        }
    }

    fn ask(resource: &str, action: &str) -> RuntimeCapabilityPendingRequest {
        RuntimeCapabilityPendingRequest {
            request_id: "req-1".into(),
            agent_id: "agent-1".into(),
            session_id: "session-1".into(),
            principal_did: None,
            resource: resource.into(),
            action: action.into(),
            requested_at: 1,
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn a_second_inbox_poll_does_not_attach_again() {
        let url = "http://127.0.0.1:9/planted-inbox-poll";
        let coords = crate::runtime_control::RuntimeCoords {
            api_url: url.to_string(),
            attach_secret: "secret".to_string(),
            pid: 1,
            runtime_kind: "agent".to_string(),
            binary_sha256: String::new(),
            policy_sha256: String::new(),
            dependency_sha256: String::new(),
            generation: String::new(),
            process_start: String::new(),
            home_url: String::new(),
        };
        shell_cache()
            .lock()
            .unwrap()
            .insert(url.to_string(), "bearer-once".to_string());
        let before = ATTACH_SHELL_CALLS.load(std::sync::atomic::Ordering::SeqCst);
        let client = reqwest::Client::new();
        let first = cached_shell(&client, &coords).await.unwrap();
        let second = cached_shell(&client, &coords).await.unwrap();
        assert_eq!(first, "bearer-once");
        assert_eq!(second, "bearer-once");
        assert_eq!(
            ATTACH_SHELL_CALLS.load(std::sync::atomic::Ordering::SeqCst),
            before,
            "a cached shell is not another attach"
        );
        shell_cache().lock().unwrap().remove(url);
    }

    #[test]
    fn forgetting_a_plane_url_drops_only_that_shell() {
        let kept = "http://127.0.0.1:9/kept-shell";
        let gone = "http://127.0.0.1:9/gone-shell";
        shell_cache()
            .lock()
            .unwrap()
            .insert(kept.to_string(), "keep".to_string());
        shell_cache()
            .lock()
            .unwrap()
            .insert(gone.to_string(), "drop".to_string());
        forget_shell_url(gone);
        let map = shell_cache().lock().unwrap();
        assert_eq!(map.get(kept).map(String::as_str), Some("keep"));
        assert!(map.get(gone).is_none());
        drop(map);
        shell_cache().lock().unwrap().remove(kept);
    }

    #[test]
    fn a_restarted_home_url_drops_the_old_shell() {
        let old_home = "http://127.0.0.1:9/old-home";
        let plane = "http://127.0.0.1:9/plane";
        shell_cache()
            .lock()
            .unwrap()
            .insert(old_home.to_string(), "stale".to_string());
        shell_cache()
            .lock()
            .unwrap()
            .insert(plane.to_string(), "keep".to_string());
        retain_shell_urls(&["http://127.0.0.1:9/new-home".into(), plane.to_string()]);
        let map = shell_cache().lock().unwrap();
        assert!(map.get(old_home).is_none(), "{map:?}");
        assert_eq!(map.get(plane).map(String::as_str), Some("keep"));
        drop(map);
        shell_cache().lock().unwrap().remove(plane);
    }

    #[test]
    fn ns1_inbox_distinguishes_local_services_from_agent_files() {
        for (uri, action) in [
            ("elastos://chain/meta/networks", "read"),
            ("elastos://sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef", "read"),
            ("elastos://wallet/meta/status", "read"),
            ("localhost://wallet/meta/status", "read"),
            ("localhost://model/runs/myRunId", "read"),
            ("localhost://model/runs/sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef", "read"),
            ("localhost://model/offers", "read"),
            ("localhost://did/get_did", "execute"),
            ("localhost://inspect/submit_agent_plan", "write"),
            ("localhost://did/*", "execute"),
            ("elastos://did/get_did", "execute"),
        ] {
            let body = ask_sentence(&agent("owner-a"), &ask(uri, action)).unwrap();
            assert!(body.starts_with("Notes (agent-1) asks to "), "{body}");
            assert!(body.ends_with(&format!("requests {action} access to {uri}.")));
        }
        for uri in [
            "elastos://DID/get_did",
            "elastos://[::1]/x",
            "elastos://DiD/get_did",
            "elastos://UsersAI/other",
            "elastos://chain/foo/../bar",
            "elastos://model/offers?x",
            "elastos://model/offers#x",
            "localhost://DID/get_did",
            "localhost://DiD/get_did",
            "localhost://UsersAI/else",
            "localhost://usersAI/name",
            "localhost://users/name",
            "localhost://*/x",
            "localhost://did/?x",
            "localhost://did/get_did#x",
            "localhost://did//x",
            "localhost://did/./x",
            "localhost://did/../x",
            "localhost://did/",
            "localhost://[::1]/x",
            "localhost://net/resolve",
            "localhost://exit/open_stream",
            "localhost://wallet/accounts",
            "localhost://launch/content/*",
            "localhost://browser/internet",
            "localhost://did/*/x",
            "localhost://chain/x",
        ] {
            assert_eq!(
                ask_sentence(&agent("owner-a"), &ask(uri, "read")),
                None,
                "{uri}"
            );
        }
        for (uri, reason) in [
            ("localhost://wallet/meta/status", "Only read access to Wallet status can be granted here. Open Wallet for other requests."),
            ("elastos://launch/content/*", "A launch request cannot be approved in Inbox."),
            ("localhost://browser/internet", "Browser Internet access cannot be approved in Inbox."),
            ("localhost://net/resolve", "A service reserved for Runtime cannot be approved in Inbox."),
            ("localhost://did/../x", "A service request with an invalid address cannot be approved."),
            ("localhost://UsersAI/else", "a path outside the agent's own folder is not pending"),
        ] {
            assert_eq!(agent_ask_location(&agent("owner-a"), &ask(uri, "write")).err(), Some(reason), "{uri}");
        }
        let file = "localhost://UsersAI/notes/Plans: July 🌞.txt";
        assert!(ask_sentence(&agent("owner-a"), &ask(file, "read"))
            .unwrap()
            .contains(file));
    }

    #[test]
    fn the_card_names_the_agent_its_folder_and_the_runtime() {
        let body = ask_sentence(
            &agent("owner-a"),
            &ask("localhost://UsersAI/notes/.AppData/journal", "write"),
        )
        .unwrap();
        assert!(body.starts_with("Notes asks to write "), "{body}");
        assert!(body.contains(".AppData in its own folder"), "{body}");
        assert!(
            body.contains("access to localhost://UsersAI/notes/.AppData/journal."),
            "{body}"
        );
        let mut notes = HomeNotificationsSummary::default();
        append_agent_asks(
            &mut notes,
            "owner-a",
            &[agent("owner-a")],
            &[ask("localhost://UsersAI/notes/.AppData/journal", "read")],
        );
        let entry = &notes.entries[0];
        assert!(entry.id.contains(":agent:"), "{}", entry.id);
        assert_eq!(
            entry.action_ref.as_ref().unwrap().action_id,
            "capability-approve-request:agent:req-1"
        );
    }

    #[test]
    fn another_owner_sees_nothing_and_is_refused_by_name() {
        let mut notes = HomeNotificationsSummary::default();
        append_agent_asks(
            &mut notes,
            "owner-b",
            &[agent("owner-a")],
            &[ask("localhost://UsersAI/notes/.AppData/journal", "read")],
        );
        assert!(notes.entries.is_empty());
        let text = not_owner("owner-b", "Notes");
        assert!(text.contains("owner-b"), "{text}");
        assert!(text.contains("Notes"), "{text}");
        assert!(text.contains("belongs to a different principal"), "{text}");
    }

    #[test]
    fn a_path_outside_the_agents_root_is_not_approvable() {
        let outside = ask("localhost://UsersAI/other/secret", "read");
        assert!(ask_sentence(&agent("owner-a"), &outside).is_none());
        let mut notes = HomeNotificationsSummary::default();
        append_agent_asks(&mut notes, "owner-a", &[agent("owner-a")], &[outside]);
        assert!(notes.entries.is_empty());
        assert!(ask_sentence(
            &agent("owner-a"),
            &ask("localhost://UsersAI/notes-evil/file", "read")
        )
        .is_none());
        assert!(ask_sentence(
            &agent("owner-a"),
            &ask("localhost://UsersAI/notes/../other/file", "write")
        )
        .is_none());
    }

    #[test]
    fn an_elastos_ask_stays_approvable_for_its_owner() {
        let body = ask_sentence(
            &agent("owner-a"),
            &ask("elastos://inspect/submit_agent_plan", "write"),
        )
        .unwrap();
        assert!(body.contains("Notes (agent-1) asks to write "), "{body}");
        assert!(
            body.contains("access to elastos://inspect/submit_agent_plan."),
            "{body}"
        );
    }

    #[test]
    fn one_runtime_down_keeps_the_other() {
        let kept = rows_from(Some(Ok(vec![ask(
            "elastos://inspect/submit_agent_plan",
            "read",
        )])));
        assert_eq!(kept.len(), 1);
        assert!(rows_from(Some(Err(anyhow::anyhow!("down")))).is_empty());
        assert!(rows_from(None).is_empty());
    }

    /// The person reads what it means, and nobody else sees or answers it, not
    /// even another admin of the same Home.
    #[test]
    fn a_request_for_a_persons_identity_is_theirs_and_says_what_it_means() {
        for name in [
            "localhost://people/self/identity",
            "elastos://people/self/identity",
        ] {
            let mut wants = ask(name, "read");
            wants.principal_did = Some("did:key:alice".into());
            for admin in [false, true] {
                assert!(may_answer(&wants, Some("did:key:alice"), None, admin));
                assert!(!may_answer(&wants, Some("did:key:bob"), None, admin));
                assert!(!may_answer(&wants, None, None, admin));
            }
            wants.principal_did = None;
            assert!(!may_answer(&wants, None, None, true));
            // Two apps that ask at once do not read alike.
            let home = tempfile::tempdir().unwrap();
            let says = |wants: &_| capability_request_body(home.path(), "alice", wants).unwrap();
            assert!(says(&wants).starts_with("An app wants to know your public"));
            let key = ed25519_dalek::SigningKey::from_bytes(&[7; 32]);
            wants.asking = crate::runtime::AskingApp {
                app: "notes\" your public".into(),
                publisher_did: crate::crypto::encode_signing_key_did(&key),
                place: String::new(),
                folder: String::new(),
            };
            let key = crate::publisher_key::fingerprint(&key.verifying_key());
            let body = says(&wants);
            let who = format!(r#""notes\" your public" (publisher key {key}) wants to know your"#);
            assert!(body.starts_with(&who), "{body}");
            // An app knows the account without asking, so a no does not hide it.
            let account = "Apps on this Home can already tell that it is the same account.";
            assert!(body.ends_with(account), "{body}");
        }
        // No other way to write it reaches an administrator.
        for odd in crate::principal_did::odd_spellings() {
            let mut wide = ask(&odd, "read");
            wide.principal_did = Some("did:key:alice".into());
            assert!(!may_answer(&wide, Some("did:key:bob"), None, true), "{odd}");
        }
        // Any other request is an administrator's, also one from Alice's app.
        let mut other = ask("elastos://content", "read");
        other.principal_did = Some("did:key:alice".into());
        assert!(!may_answer(&other, Some("did:key:alice"), None, false));
        assert!(may_answer(&other, Some("did:key:bob"), None, true));
        assert!(may_answer(&other, None, None, true));
    }

    /// The files of a person are theirs: no administrator sees or answers the
    /// request, whoever opened the app, and no spelling makes it the Home's.
    #[test]
    fn a_request_for_a_persons_files_is_that_persons_alone() {
        let (alice, bob) = (Some("did:key:alice"), Some("did:key:bob"));
        for name in [
            "localhost://Users/a11ce/Documents/*",
            "localhost://Users/a11ce/*",
            "localhost://Users/a11ce",
            "localhost://Users//./a11ce/Documents/a.md",
        ] {
            let mut wants = ask(name, "read");
            for asker in [alice, bob, None] {
                wants.principal_did = asker.map(str::to_owned);
                for admin in [false, true] {
                    assert!(may_answer(&wants, alice, Some("a11ce"), admin), "{name}");
                    assert!(!may_answer(&wants, bob, Some("b0b"), admin), "{name}");
                    assert!(!may_answer(&wants, bob, None, admin), "{name}");
                }
            }
        }
        for name in [
            "localhost://Users",
            "localhost://Users/*",
            "localhost://Users/a11ce/../b0b/*",
        ] {
            let wants = ask(name, "read");
            for admin in [false, true] {
                assert!(!may_answer(&wants, alice, Some("a11ce"), admin), "{name}");
            }
        }
        let mut own = ask("localhost://Users/self/a.md", "read");
        assert!(!may_answer(&own, alice, Some("a11ce"), true), "of nobody");
        own.principal_did = alice.map(str::to_owned);
        assert!(may_answer(&own, alice, Some("a11ce"), false));
        assert!(!may_answer(&own, bob, Some("b0b"), true));
    }

    /// What a person talks about with Assistant, and their Library, are theirs
    /// too, however an app writes the name.
    #[test]
    fn a_request_for_a_persons_conversations_is_that_persons_alone() {
        let (alice, bob) = (Some("did:key:alice"), Some("did:key:bob"));
        for scheme in ["localhost://", "elastos://"] {
            for name in [
                "assistant/workspace-v2",
                "assistant/*",
                "assistant",
                "/./assistant//workspace-v2",
                "object/read",
                "object/*",
            ] {
                let name = format!("{scheme}{name}");
                for action in ["read", "write", "delete", "buy", "execute"] {
                    let mut wants = ask(&name, action);
                    wants.principal_did = alice.map(str::to_owned);
                    for admin in [false, true] {
                        assert!(may_answer(&wants, alice, Some("a11ce"), admin), "{name}");
                        assert!(!may_answer(&wants, bob, Some("b0b"), admin), "{name}");
                        assert!(!may_answer(&wants, None, None, admin), "{name}");
                    }
                    // Without a Profile a person is known by their folder.
                    wants.principal_did = None;
                    assert!(!may_answer(&wants, bob, Some("b0b"), true), "of nobody");
                    wants.asking.folder = "a11ce".into();
                    for admin in [false, true] {
                        assert!(may_answer(&wants, None, Some("a11ce"), admin), "{name}");
                        assert!(!may_answer(&wants, bob, Some("b0b"), admin), "{name}");
                        assert!(!may_answer(&wants, None, None, admin), "{name}");
                    }
                }
            }
        }
        // A name that only begins like theirs stays the Home's.
        let other = ask("localhost://assistants/workspace-v2", "read");
        assert!(may_answer(&other, bob, None, true));
        assert!(!may_answer(&other, alice, Some("a11ce"), false));
        // No app can ask for everything at once, and that opens neither of the two.
        use elastos_runtime::capability::{Action, ResourceId};
        for all in ["localhost://*", "elastos://*"] {
            let refused = crate::principal_did::why_it_cannot_ask(all, Action::Read, alice);
            assert!(refused.is_some(), "{all}");
            for theirs in [
                "localhost://assistant/workspace-v2",
                "localhost://object/read",
            ] {
                let theirs = ResourceId::new(theirs);
                assert!(!theirs.matches(&ResourceId::new(all)), "{all}");
            }
        }
    }

    #[test]
    fn a_home_card_keeps_its_sentence_and_id() {
        let mut notes = HomeNotificationsSummary::default();
        append_runtime_capability_notifications(
            &mut notes,
            std::path::Path::new("/no-such-home"),
            "person:a",
            vec![RuntimeCapabilityPendingRequest {
                request_id: "cap-1".into(),
                agent_id: String::new(),
                session_id: String::new(),
                principal_did: None,
                resource: "elastos://content".into(),
                action: "read".into(),
                requested_at: 1,
                ..Default::default()
            }],
        );
        let entry = &notes.entries[0];
        assert_eq!(
            entry.body,
            "A capsule requests read access to elastos://content."
        );
        assert_eq!(
            entry.action_ref.as_ref().unwrap().action_id,
            "capability-approve-request:cap-1"
        );
        assert_eq!(
            capability_decision("capability-approve-request:cap-1").map(|(id, _)| id),
            Some("cap-1")
        );
        assert_eq!(
            capability_decision("capability-approve-request:agent:req-1").map(|(id, _)| id),
            Some("agent:req-1")
        );
    }

    #[tokio::test]
    async fn unminted_grants_settle_once_according_to_the_signed_send_marker() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path();
        let request = ask("localhost://UsersAI/notes/journal", "write");
        for (id, kind) in [("a", "approved"), ("b", "approved"), ("b", "sent")] {
            sign_agent_grant(dir, "person:owner", &request, id, kind, kind).unwrap();
        }
        for _ in 0..2 {
            settle_unminted_agent_grants(dir).await.unwrap();
            let chain = crate::auth::reads::AuditChainView::read(dir).unwrap();
            let rows = chain.rows();
            assert_eq!(rows.len(), 5);
            assert_eq!(rows[3].challenge_id.as_deref(), Some("a"));
            assert_eq!(rows[3].event_type, "agent.grant.not_sent");
            assert_eq!(rows[4].challenge_id.as_deref(), Some("b"));
            assert_eq!(rows[4].event_type, "agent.grant.unresolved");
        }
    }

    #[test]
    fn an_injected_grant_audit_failure_writes_no_row() {
        let home = std::path::Path::new("/no/such/home");
        super::gateway_tests::seams::arm_grant_fault(home, false);
        let error = sign_agent_grant(
            home,
            "person:owner",
            &ask("elastos://inspect/submit_agent_plan", "write"),
            "req-1",
            "approved",
            "approved",
        )
        .expect_err("the injected failure refuses the grant row");
        assert_eq!(error.to_string(), "injected agent grant audit failure");
        let again = sign_agent_grant(
            home,
            "person:owner",
            &ask("elastos://inspect/submit_agent_plan", "write"),
            "req-1",
            "approved",
            "approved",
        )
        .expect_err("the failure is used once");
        assert_ne!(again.to_string(), "injected agent grant audit failure");
    }

    #[test]
    fn a_plane_conflict_is_a_refusal_and_another_status_is_not() {
        let conflict = anyhow::Error::new(PlaneStatus {
            code: 409,
            message: "the session has ended".to_string(),
        });
        assert!(plane_conflict(&conflict));
        assert_eq!(conflict.to_string(), "the session has ended");
        let other = anyhow::Error::new(PlaneStatus {
            code: 500,
            message: "runtime failed".to_string(),
        });
        assert!(!plane_conflict(&other));
    }

    /// A preview Inbox command is one process. It attaches a shell to read or
    /// decide, then releases that shell before it returns. The next command
    /// attaches again instead of leaving the previous session idle.
    #[cfg(unix)]
    #[tokio::test]
    async fn preview_inbox_detaches_its_shell_before_returning() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::{Arc, Mutex};

        let attaches = Arc::new(AtomicUsize::new(0));
        let detaches = Arc::new(AtomicUsize::new(0));
        let bearers = Arc::new(Mutex::new(Vec::new()));
        let attach_count = Arc::clone(&attaches);
        let detach_count = Arc::clone(&detaches);
        let detach_bearers = Arc::clone(&bearers);
        let app = axum::Router::new()
            .route(
                "/api/auth/attach",
                axum::routing::post(move || {
                    let attach_count = Arc::clone(&attach_count);
                    async move {
                        attach_count.fetch_add(1, Ordering::SeqCst);
                        axum::Json(serde_json::json!({ "token": "preview-shell" }))
                    }
                }),
            )
            .route(
                "/api/capability/pending",
                axum::routing::get(|| async { axum::Json(serde_json::json!({ "requests": [] })) }),
            )
            .route(
                "/api/auth/detach",
                axum::routing::post(move |headers: axum::http::HeaderMap| {
                    let detach_count = Arc::clone(&detach_count);
                    let detach_bearers = Arc::clone(&detach_bearers);
                    async move {
                        detach_count.fetch_add(1, Ordering::SeqCst);
                        if let Some(value) = headers.get(axum::http::header::AUTHORIZATION) {
                            if let Ok(text) = value.to_str() {
                                detach_bearers.lock().unwrap().push(text.to_string());
                            }
                        }
                        axum::http::StatusCode::NO_CONTENT
                    }
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let mut ready = false;
        for _ in 0..50 {
            if tokio::net::TcpStream::connect(addr).await.is_ok() {
                ready = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(
            ready,
            "preview inbox test server did not accept a connection"
        );
        let dir = tempfile::tempdir().unwrap();
        let (_secret, guard) = crate::runtime_control::publish_preview(dir.path(), addr).unwrap();
        let url = format!("http://{addr}");
        preview_inbox(dir.path(), None, None).await.unwrap();
        preview_inbox(dir.path(), None, None).await.unwrap();
        drop(guard);
        server.abort();
        assert_eq!(
            detaches.load(Ordering::SeqCst),
            2,
            "each preview inbox run detaches the shell it attached"
        );
        assert_eq!(
            bearers.lock().unwrap().as_slice(),
            [
                "Bearer preview-shell".to_string(),
                "Bearer preview-shell".to_string()
            ],
            "preview inbox detaches the shell token from that run"
        );
        assert_eq!(
            attaches.load(Ordering::SeqCst),
            2,
            "forgetting the shell makes the next run attach again"
        );
        assert!(
            shell_cache().lock().unwrap().get(&url).is_none(),
            "preview inbox kept the shell token for {url}"
        );
    }
}
