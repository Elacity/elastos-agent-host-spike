use super::*;
use anyhow::Context as _;

#[path = "gateway_app_question.rs"]
pub(super) mod app_question;
use app_question::Answer;
pub(super) use app_question::{home_app_answer, home_app_question, home_chooser_picture};
#[path = "gateway_app_news.rs"]
pub(super) mod gateway_app_news;

pub(super) async fn inbox_summary(
    State(state): State<GatewayState>,
    headers: HeaderMap,
) -> Response {
    let authority =
        match require_runtime_wallet_authority(&state.data_dir, &headers, &[INBOX_CAPSULE_ID]) {
            Ok(authority) => authority,
            Err(err) => return inbox_error_response(err),
        };
    match content(&state, &authority).await {
        Ok(summary) => Json(summary).into_response(),
        Err(err) => inbox_error_response(err),
    }
}

/// Everything in this person's Inbox now. Inbox's page and Home's service
/// `inbox` read this one answer.
pub(super) async fn content(
    state: &GatewayState,
    authority: &RuntimeWalletAuthority,
) -> anyhow::Result<InboxSummaryResponse> {
    let context = authority.home_launch_context();

    let home_state = home_state(&state.data_dir);
    let mut notifications = home_state.notifications;
    let contact_authority = super::gateway_home_system::contact_authority_to_open_home(
        &state.data_dir,
        &context,
        state.collaboration_discovery_service.as_ref(),
    )?;
    super::gateway_home_system::apply_contact_request_notification_projection(
        &state.data_dir,
        contact_authority.as_ref(),
        state.community_reads(&context),
        ensure_admin_context(&state.data_dir, &context).is_ok(),
        &mut notifications,
    )?;
    let wallet_approvals = system_wallet_approvals_summary(state, authority, false).await;
    let all_known = append_inbox_requests(
        state,
        &context,
        wallet_approvals.approval_requests,
        &mut notifications,
    )
    .await;
    if !all_known {
        // An empty list would say that nothing waits. Inbox keeps what it has.
        look_again(&state.data_dir);
        anyhow::bail!(say!("server.home_did_not_answer_try_again"));
    }
    // Inbox draws hosted decisions and their history from `hosted_routes`.
    #[cfg(unix)]
    let hosted_routes = owner_hosted_routes(&state.data_dir, &context)?;
    #[cfg(unix)]
    {
        let pending = hosted_routes
            .iter()
            .filter(|route| route.is_pending())
            .count();
        notifications.attention_count += pending;
        notifications.unread_count += pending;
    }
    Ok(InboxSummaryResponse {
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
}

/// Adds the person's open Inbox requests kept outside the Home notification
/// store. Inbox, Home's summary and Home events all read this one list, so a
/// request Inbox shows also counts in Home's badge, raises its notification
/// and changes the Inbox events cursor. Owner hosted decisions come from
/// `owner_hosted_routes`.
///
/// `false`: the Runtime of the apps did not say what they ask for, so the list
/// may lack a question. Whoever shows the list says `look_again` then.
#[must_use]
pub(super) async fn append_inbox_requests(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
    wallet_approvals: Vec<SystemWalletApprovalSummary>,
    notifications: &mut HomeNotificationsSummary,
) -> bool {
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
    if let Some(card) = unread_app_messages(state, context) {
        notifications.unread_count += 1;
        notifications.attention_count += 1;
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
                    WwwOff => format!(say!("server.www_is_off_home_blocked_host"), host = host),
                    HostNotAllowed => {
                        format!(say!("server.the_host_host_is_not_allowed"), host = host)
                    }
                    PolicyUnavailable if !crate::carrier_www::was_saved(&state.data_dir) => {
                        format!(
                            say!("server.home_needs_an_owners_permission_to_use_host"),
                            host = host
                        )
                    }
                    PolicyUnavailable => {
                        format!(
                            say!("server.the_www_policy_is_unavailable_home_blocked"),
                            host = host
                        )
                    }
                };
                let body = if incomplete(&host) {
                    format!(
                        say!("server.home_cannot_get_apps_from_host_because_its"),
                        host = host
                    )
                } else {
                    format!(say!("server.why_open_system_models_web_access"), why = why)
                };
                notifications.entries.push(HomeNotificationEntrySummary {
                    id: format!("www:{reason:?}:{host}:{created_at}"),
                    source_app: "system".into(),
                    kind: "carrier_www_refusal".into(),
                    title: say!("server.web_access_refused").into(),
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
                title: say!("server.home_cannot_read_its_list_of_installed_apps").into(),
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
        gateway_app_news::append(&state.data_dir, context, apps, notifications);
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
                    (
                        Some(request.clone()),
                        say!("server.update_details_could_not_be_read_review_the"),
                    )
                }
            };
            let shown = delta.as_ref().unwrap_or(&request);
            let outside = service_card(&state.data_dir, &request, delta.as_ref(), notice);
            let asked_at = outside
                .as_ref()
                .map_or(0, |_| stored_at(&state.data_dir, &request));
            let module = request.scheme == crate::provider_install::CONNECTION_SCHEME;
            let (title, body) = if let Some(card) = outside {
                card
            } else if module {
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
                created_at: asked_at,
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
        if let Some(card) = gateway_storage::notice(&state.data_dir, context.principal_id()) {
            notifications.unread_count += usize::from(!card.read);
            notifications.entries.push(card);
        }
        if let Some(card) = gateway_update_notice::notification(&state.data_dir, context).await {
            notifications.unread_count += usize::from(!card.read);
            notifications.entries.push(card);
        }
    }
    let all_known = home_asks.is_some();
    #[cfg(unix)]
    if let Some(home_asks) = &home_asks {
        let open: Vec<_> = home_asks.iter().map(|r| r.request_id.as_str()).collect();
        super::super::home_door::keep_cards(&state.data_dir, &open);
    }
    let viewer = context.principal_did();
    let folder = folder_of(&state.data_dir, context);
    if NEWS_QUESTIONS.try_with(|_| ()).is_ok() {
        let folder = folder.as_deref().unwrap_or_default();
        let open = home_asks.as_deref();
        let waiting =
            app_question::waiting_questions(&state.data_dir, context, folder, admin, open);
        let waiting = waiting.await;
        NEWS_QUESTIONS.with(|questions| questions.replace(waiting));
    }
    let (theirs, others): (Vec<_>, Vec<_>) = home_asks
        .into_iter()
        .flatten()
        .partition(|ask| may_answer(ask, viewer, folder.as_deref(), admin));
    let people = app_question::People::of(&state.data_dir, context, &theirs).await;
    let more = app_question::more_answers(&state.data_dir, context, &theirs, &people);
    append_runtime_capability_notifications(
        notifications,
        &state.data_dir,
        context.principal_id(),
        theirs,
    );
    for (card, answers) in more {
        let shown = notifications.entries.iter_mut();
        for entry in shown.filter(|entry| entry.id == card) {
            entry.answers.clone_from(&answers);
        }
    }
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
        if agent_asks.is_none() {
            // What the apps ask for is still there to be answered.
            notifications.entries.push(HomeNotificationEntrySummary {
                id: "agents-unreadable".into(),
                source_app: "inbox".into(),
                kind: "agents_unreadable".into(),
                title: say!("server.home_cannot_read_what_your_agents_ask").into(),
                body: say!("server.your_agents_wait_home_looks_again").into(),
                severity: "attention".into(),
                ..Default::default()
            });
            notifications.unread_count += 1;
            notifications.attention_count += 1;
        }
        append_agent_asks(
            notifications,
            context.principal_id(),
            &owned_agents(&state.data_dir),
            &agent_asks.unwrap_or_default(),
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
    all_known
}

tokio::task_local! {
    static NEWS_QUESTIONS: std::cell::RefCell<Vec<String>>;
}

/// [`append_inbox_requests`], and what the person's open apps ask them now.
/// Home's page relies on these news for those questions.
#[must_use]
pub(super) async fn append_inbox_for_news(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
    wallet_approvals: Vec<SystemWalletApprovalSummary>,
    notifications: &mut HomeNotificationsSummary,
) -> (bool, Vec<String>) {
    let look = async {
        let all_known =
            append_inbox_requests(state, context, wallet_approvals, notifications).await;
        (all_known, NEWS_QUESTIONS.with(std::cell::RefCell::take))
    };
    NEWS_QUESTIONS.scope(Default::default(), look).await
}

/// Somebody was shown a list that may lack a question. Home's news tell them to
/// look again, although nothing else changed.
pub(super) fn look_again(data_dir: &std::path::Path) {
    #[cfg(unix)]
    super::super::home_door::look_again(data_dir);
    #[cfg(not(unix))]
    let _ = data_dir;
}

const PLAN_APPROVED: &str = say!("server.approved_home_does_the_steps_one_after");
const PLAN_STEP_APPROVED: &str = say!("server.approved_home_does_this_step_and_then_asks");
const PLAN_LAST_STEP_APPROVED: &str = say!("server.approved_home_does_this_step_the_last_one_of");
/// The card for a service of another maker, in plain words: its title and what
/// it does, what it can reach and who made it. An update says first what is new.
fn service_card(
    data_dir: &std::path::Path,
    request: &crate::provider_install::InstallRequest,
    update: Option<&crate::provider_install::InstallRequest>,
    notice: &str,
) -> Option<(String, String)> {
    let (key, word) = crate::outside_services::told_name(&request.scheme)?;
    let service =
        crate::outside_services::stored(data_dir, &request.bundle_cid, &request.publisher_did);
    let service = service.ok().flatten();
    let mut lines = Vec::new();
    if let Some(update) = update {
        let new: Vec<_> = update
            .operations
            .iter()
            .map(|it| it.replace('_', " "))
            .collect();
        if !new.is_empty() {
            lines.push(format!(
                say!("server.new_in_this_version_new"),
                new = new.join(", ")
            ));
        }
        if update
            .rights
            .iter()
            .any(|right| right.starts_with("storage"))
        {
            lines.push(say!("server.new_in_this_version_it_saves_files").into());
        }
        lines.push(say!("server.the_version_you_have_goes_on_until_you_say").into());
    }
    let version = match &service {
        Some(service) => {
            lines.extend(service.words());
            format!(" {}", service.version)
        }
        // Its files cannot be read, so the owner reads the bare facts.
        None => {
            lines.push(format!(
                say!("server.it_can_do_operations"),
                operations = request.operations.join(", ")
            ));
            String::new()
        }
    };
    lines.push(format!(
        say!("server.its_publisher_has_the_key_key"),
        key = key
    ));
    let title = match update {
        Some(_) if version.is_empty() => format!("Update the service \"{word}\""),
        Some(_) => format!("Update the service \"{word}\" to{version}"),
        None => format!("Use the service \"{word}\"{version}"),
    };
    Some((title, format!("{notice}{}", lines.join("\n"))))
}

/// When Home stored what this request asks about. Inbox shows the newest first.
fn stored_at(data_dir: &std::path::Path, request: &crate::provider_install::InstallRequest) -> u64 {
    let slot = |cid| crate::bundle_admission::bundle_slot(data_dir, &cid);
    let slot = request.bundle_cid.parse().ok().map(slot);
    let stored = slot.and_then(|slot| std::fs::metadata(slot).ok()?.modified().ok());
    let since = stored.and_then(|at| at.duration_since(std::time::UNIX_EPOCH).ok());
    since.map_or(0, |since| since.as_secs())
}

/// Test-only: the entries `append_inbox_requests` gives `principal_id` on a
/// Home with no ports, as (id, kind, body).
#[cfg(test)]
pub(crate) async fn inbox_request_entries_for_test(
    data_dir: &std::path::Path,
    principal_id: &str,
    proof_binding_id: Option<&str>,
    kind: crate::auth::PrincipalKind,
) -> Vec<(String, String, String)> {
    entries_for_test(data_dir, None, principal_id, proof_binding_id, kind).await
}

#[cfg(test)]
async fn entries_for_test(
    data_dir: &std::path::Path,
    people: Option<crate::collaboration_discovery_runtime::CollaborationDiscoveryService>,
    principal_id: &str,
    proof_binding_id: Option<&str>,
    kind: crate::auth::PrincipalKind,
) -> Vec<(String, String, String)> {
    let state = GatewayState {
        provider_registry: None,
        collaboration_chat_product_port: None,
        collaboration_presence_product_port: None,
        carrier_endpoint: None,
        collaboration_discovery_service: people,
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
    assert!(append_inbox_requests(&state, &context, Vec::new(), &mut notifications).await);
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
            body: if route.once_more {
                say!("server.home_was_started_again_allow_it_once_more").to_string()
            } else {
                format!(
                    say!("server.this_home_asks_to_reach_provider_at_origin"),
                    provider = provider,
                    origin = route.origin
                )
            },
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
                    say!("server.a_capsule").to_string()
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
            asks: Some(gateway_browser::wallet_request_asks(&request).to_string()),
            // Display only: the hashed approval request is unchanged.
            body: gateway_browser::site_request_sentence(&request).unwrap_or_else(|| {
                let public = metadata_public_line
                    && (request.reason).starts_with(RUNTIME_CUSTODY_CREATOR_APPROVAL_REASON);
                let more = ["", say!("server.this_assets_metadata_is_public_on_ipfs")]
                    [usize::from(public)];
                format!(
                    "{capsule} requests wallet approval for {}.{more}",
                    request.reason.trim_end_matches('.')
                )
            }),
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

/// What a Runtime's apps ask for now. Without a Runtime nobody asks. `None`: it
/// is there and did not answer, so nobody knows what waits.
fn rows_from(
    there: bool,
    read: Option<anyhow::Result<Vec<RuntimeCapabilityPendingRequest>>>,
) -> Option<Vec<RuntimeCapabilityPendingRequest>> {
    match read {
        Some(Ok(rows)) => Some(rows),
        None if !there => Some(Vec::new()),
        Some(Err(_)) | None => None,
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
    let client = crate::tls_provider::short_loopback_client()?;
    let mut shell = cached_shell(client, coords).await?;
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
        shell = home_attach_shell(client, &coords.api_url, &coords.attach_secret).await?;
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
    Option<Vec<RuntimeCapabilityPendingRequest>>,
    Option<Vec<RuntimeCapabilityPendingRequest>>,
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
    let home = match home_coords {
        Some(coords) => Some(read_pending(&coords).await),
        None => None,
    };
    let agent = match agent_coords {
        Some(coords) => Some(read_pending(&coords).await),
        None => None,
    };
    let home_there = super::gateway_home_system::frame_coords(data_dir).is_some();
    // Agents that start or stop, and those that are off, ask for nothing.
    let agents_there = crate::api::agent_plane::listener_is_listening(data_dir);
    (rows_from(home_there, home), rows_from(agents_there, agent))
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
        return Err(say!("server.a_service_request_with_an_invalid_address"));
    }
    if ask_matches_runtime_resource(&uri) {
        return Err(say!("server.a_service_reserved_for_runtime_cannot_be"));
    }
    match request_target(&uri) {
        RequestTarget::Other => Ok(AgentAsk::Service),
        RequestTarget::Wallet if uri == WALLET_STATUS_RESOURCE && ask.action == "read" => {
            Ok(AgentAsk::Service)
        }
        RequestTarget::Wallet => Err(say!("server.only_read_access_to_wallet_status_can_be")),
        RequestTarget::Launch => Err(say!("server.a_launch_request_cannot_be_approved_in_inbox")),
        RequestTarget::PeopleApp => Err(say!("server.only_homes_own_people_app_can_use_this")),
        RequestTarget::ChatApp => Err(say!("server.only_homes_own_chat_app_can_use_this")),
        RequestTarget::BrowserInternet => {
            Err(say!("server.browser_internet_access_cannot_be_approved_in"))
        }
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
        say!("server.who_asks_to_word_place_it_requests_action"),
        who = who,
        word = word,
        place = place,
        action = ask.action,
        resource = ask.resource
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

/// What came for this person's apps is there, and Home cannot read it now.
fn unread_app_messages(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
) -> Option<HomeNotificationEntrySummary> {
    let people = state.collaboration_discovery_service.as_ref()?;
    // Without the list of installed apps their messages cannot be read either.
    // The card about the list says that, and nothing is wrong with the messages.
    crate::app_install::list_installed_apps(&state.data_dir).ok()?;
    let messages = people.direct_message_service();
    (!messages.reads_app_messages(context.principal_id())).then(|| HomeNotificationEntrySummary {
        id: "app-messages-unreadable".into(),
        source_app: "inbox".into(),
        kind: "app_messages_unreadable".into(),
        title: say!("server.home_cannot_read_the_messages_of_your_apps").into(),
        body: say!("server.nothing_is_deleted_your_apps_send_and_get_no").into(),
        severity: "attention".into(),
        read: false,
        created_at: 0,
        ..Default::default()
    })
}

const UNREADABLE_APP_LIST: &str = say!("server.the_apps_you_installed_cannot_open_until_this");

/// What an app wants to do with the apps of this person's contacts, as one
/// sentence, so that it stands in every language.
fn connection_question(who: &str, resource: &str) -> Option<String> {
    use crate::principal_did::{connection_right, ConnectionRight};
    Some(match connection_right(resource)? {
        ConnectionRight::Ask(service) => format!(
            say!("server.who_wants_to_ask_apps_of_your_contacts"),
            who = who,
            service = service
        ),
        ConnectionRight::Answer(service) => format!(
            say!("server.who_wants_to_answer_when_apps_of_your_contacts"),
            who = who,
            service = service
        ),
    })
}

/// Who asks, who published it, and for what. An app chooses its own name and
/// the path it asks for, so both stand in quotes, where they cannot pass for
/// Home's words. The publisher's key stands right behind the name. Only a grant
/// that reaches the conversations with Assistant is described as one for them.
fn app_ask_sentence(ask: &RuntimeCapabilityPendingRequest) -> String {
    let asking = &ask.asking;
    if let Some(words) = connection_question(&asking_name(asking), &ask.resource) {
        return words;
    }
    if asking.app.is_empty() {
        return format!(
            say!("server.a_capsule_requests_action_access_to_resource"),
            action = ask.action,
            resource = ask.resource
        );
    }
    let (asks, word, place) = asked_for(ask);
    format!(
        say!("server.asking_asks_to_word_place"),
        asking = asking_name(asking),
        asks = asks,
        word = word,
        place = place
    )
}

/// How a card says it, with the thing that is asked for in plain words.
fn asked_for(ask: &RuntimeCapabilityPendingRequest) -> (&'static str, String, String) {
    let conversations = crate::provider_resource::ASSISTANT_WORKSPACE;
    let talks = crate::principal_did::covers(&ask.resource, conversations);
    let word = match ask.action.as_str() {
        "write" if talks => "change".into(),
        action => crate::capability_summary::action_word(action),
    };
    if let Some(service) = crate::capability_summary::outside_service_phrase(&ask.resource) {
        return ("asks", word, service);
    }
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
        crate::principal_did::MESSAGING_SHOWN => {
            "tell your contacts when you were shown their message".into()
        }
        who if crate::principal_did::is_the_question(who) => "ask Home who you are".into(),
        other => crate::principal_did::connection_words(other).unwrap_or_else(|| {
            let (_, word, place) = asked_for(ask);
            let word = match ask.action.as_str() {
                "admin" => "manage".into(),
                "buy" => "spend your money on".into(),
                _ => word,
            };
            format!("{word} {place}")
        }),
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

fn capability_decision(action_id: &str) -> Option<(&str, Answer)> {
    Answer::of_action(action_id)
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
    let app = asking_name(&ask.asking);
    let (title, body) = match belongs(&ask.resource) {
        Belongs::Home => (
            say!("server.waiting_for_the_owner"),
            format!(
                say!("server.app_asks_for_something_that_belongs_to_this"),
                app = app
            ),
        ),
        Belongs::Folder(_) => (
            say!("server.waiting_for_another_person"),
            format!(
                say!("server.app_asks_for_files_of_another_person_on_this"),
                app = app
            ),
        ),
        Belongs::Asker | Belongs::Nobody => return,
    };
    notifications.unread_count += 1;
    notifications.entries.push(HomeNotificationEntrySummary {
        id: format!("capability-request:{}", ask.request_id),
        source_app: SYSTEM_CAPSULE_ID.to_string(),
        kind: "capability_request".to_string(),
        title: title.to_string(),
        body,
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
        return say!("server.an_app").to_string();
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
            say!("server.asking_wants_to_know_your_public_identity_it_2"),
            asking = asking_name(&request.asking)
        )
    })
}

/// How long a yes in Inbox holds: `decide_capability` gives it for the run of
/// the app. The Inbox page knows this sentence as Home's own words.
const YES_LASTS: &str = say!("server.this_lasts_until_you_take_it_back_in_system");

/// An app asks for a right that was taken back from it. The Inbox page knows
/// this sentence too.
const TAKEN_BACK: &str = say!("server.this_right_was_taken_back_so_the_app_cannot");

/// The app went on without the answer. Its question stands, see
/// [`PendingRequestStore::let_stand`](elastos_runtime::capability::PendingRequestStore::let_stand).
pub(super) const WENT_ON: &str = say!("server.the_app_did_not_wait_it_gets_your_answer_when");

/// Home's own sentences at the end of a card about an app's right, the last one
/// first. Behind them nothing is from outside.
pub(super) const HOMES_LAST_WORDS: &[&str] = &[WENT_ON, YES_LASTS, TAKEN_BACK];

/// What an app may do with one of Home's services, in the words of the person
/// who decides. docs/UI_V03.md lists every operation behind them.
#[cfg(unix)]
fn service_question(app: &str, request: &RuntimeCapabilityPendingRequest) -> Option<String> {
    use elastos_compute::providers::screen::words::Service;
    let service = crate::principal_did::home_service(&request.resource)?;
    let changes = request.action == "write";
    let may = match (service, changes) {
        (Service::Contacts, false) => "see your contacts and who is on Public",
        (Service::Contacts, true) => "add and remove contacts for you",
        (Service::Profile, false) => "see your name and your public identity",
        (Service::Profile, true) => "change your name and turn Public on or off",
        (Service::Inbox, false) => "read your Inbox",
        (Service::Inbox, true) => {
            "clear and refuse things in your Inbox. Home asks you each time before it allows one"
        }
        (Service::Library, false) => "see and open every file in your Library",
        (Service::Library, true) => {
            "move, rename, copy and put away files in your Library. Home asks you each time \
             before it deletes, publishes or shares one"
        }
        (Service::Catalog, false) => "see which apps you have and which are offered",
        (Service::Catalog, true) => "ask you to install and remove apps. Home asks you each time",
        (Service::Assistant, false) => "read your conversations with AI models",
        (Service::Assistant, true) => "ask your AI models and change your saved conversations",
        (Service::Settings, false) => "see your settings",
        (Service::Settings, true) => {
            "change how Home looks. Home asks you each time before it changes anything else"
        }
        // Nobody is asked for it: Home's own Wallet has it, no other app gets it.
        (Service::Wallet, _) => return None,
        // It belongs to Browser itself, so there is nothing to allow.
        (Service::Browser, _) => return None,
    };
    Some(format!(
        say!("server.app_wants_to_may"),
        app = app,
        may = may
    ))
}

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
        let chooses = request.resource == crate::principal_did::MESSAGING_CHOOSE;
        if request.asking.place == crate::old_app_files::PLACE {
            body = format!("{body} {}", crate::old_app_files::YOURS);
        } else if !request.asking.app.is_empty() && !learns && !chooses {
            body = format!("{body} {YES_LASTS}");
        }
        if request.stands {
            body = format!("{body} {WENT_ON}");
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
/// now, or `None` for a question that gives none. Refuses a request that is not
/// shown to them.
#[cfg(unix)]
async fn card_to_answer(
    data_dir: &std::path::Path,
    principal_id: &str,
    request_id: &str,
) -> anyhow::Result<Option<super::super::home_door::Given>> {
    let coords = load_live_runtime_coords(data_dir)
        .await
        .ok_or_else(|| anyhow::anyhow!("local runtime is not running"))?;
    let open = read_pending(&coords).await?;
    let request = open
        .iter()
        .find(|request| request.request_id == request_id)
        .ok_or_else(|| anyhow::anyhow!(say!("server.this_request_is_no_longer_open")))?;
    let (card, words) = (card_request(request), right_words(request));
    let taken = super::super::home_door::take_card(data_dir, principal_id, &card, words);
    let given = taken
        .ok_or_else(|| anyhow::anyhow!(say!("server.this_request_can_only_be_answered_by_the")))?;
    Ok((request.asking.place != crate::old_app_files::PLACE).then_some(given))
}

/// What the card says. An app that was opened by its bundle is named from
/// Home's own record. A request that Home does not show has no card.
fn capability_request_body(
    data_dir: &std::path::Path,
    principal_id: &str,
    request: &RuntimeCapabilityPendingRequest,
) -> Option<String> {
    #[cfg(unix)]
    let to_people = |app: &str| {
        let resource = &request.resource;
        crate::collaboration_direct_messages::commands::request_sentence(
            data_dir,
            principal_id,
            app,
            resource,
        )
    };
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
                if let Some(words) = connection_question(&who, &request.resource) {
                    return Some(words);
                }
                if let Some(question) = to_people(&who) {
                    return Some(question);
                }
                if let Some(words) = service_question(&who, request) {
                    return Some(words);
                }
                return Some(match request.resource.as_str() {
                    crate::principal_did::MESSAGING_SEND => {
                        format!(
                            say!("server.who_wants_to_send_messages_to_your_contacts"),
                            who = who
                        )
                    }
                    crate::principal_did::MESSAGING_NEXT_EVENT => {
                        format!(
                            say!("server.who_wants_to_read_messages_that_your_contacts"),
                            who = who
                        )
                    }
                    crate::principal_did::MESSAGING_SHOWN => format!(
                        say!("server.who_wants_to_tell_senders_when_you_were_shown"),
                        who = who
                    ),
                    crate::principal_did::MESSAGING_CHOOSE => {
                        format!(say!("server.who_asks_you_to_choose_a_contact"), who = who)
                    }
                    _ if !request.asking.app.is_empty() => app_ask_sentence(request),
                    resource => format!(
                        say!("server.who_requests_action_access_to_resource"),
                        who = who,
                        action = request.action,
                        resource = resource
                    ),
                });
            }
            Shown::Hidden => return None,
            Shown::Unknown => {}
        }
        if let Some(question) = to_people(&asking_name(&request.asking)) {
            return Some(question);
        }
    }
    #[cfg(not(unix))]
    let _ = (data_dir, principal_id);
    Some(identity_question(request).unwrap_or_else(|| app_ask_sentence(request)))
}

fn capability_request_title(action: &str) -> String {
    match action {
        "read" => say!("server.read_access_request").to_string(),
        "write" => say!("server.write_access_request").to_string(),
        "execute" => say!("server.execute_access_request").to_string(),
        "delete" => say!("server.delete_access_request").to_string(),
        "message" => say!("server.message_access_request").to_string(),
        "admin" => say!("server.admin_access_request").to_string(),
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
    let action = match parse_inbox_action_request(&headers, &body).map_err(anyhow::Error::msg) {
        Ok(req) => req,
        Err(err) => return inbox_error_response(err),
    };
    if decides_a_room_request(&action.action_id) && state.collaboration_chat_product_port.is_some()
    {
        return super::gateway_room::configured_legacy_room_control_unsupported_response();
    }
    match act(&state, &launch, &action).await {
        Ok((message, result)) => Json(InboxActionResponse { message, result }).into_response(),
        // A custody refusal answers with its code, as the Custody app's do.
        Err(err)
            if err
                .downcast_ref::<crate::custody_pool_setup::CustodyRefusal>()
                .is_some() =>
        {
            custody_error_response(err)
        }
        Err(err) => {
            gateway_app_news::refusal_response(&err).unwrap_or_else(|| inbox_error_response(err))
        }
    }
}

/// Marks what was shown to this person as read, all in one write.
pub(super) fn mark_all_read(
    data_dir: &std::path::Path,
    context: &HomeLaunchTokenContext,
    ids: &[(&str, Option<u64>)],
) -> anyhow::Result<()> {
    let viewer = super::gateway_home_system::profile_to_open_home(data_dir, context)
        .map(|profile| profile.document().profile_did.clone());
    let admin = ensure_admin_context(data_dir, context).is_ok();
    crate::notifications::mark_all_read(data_dir, viewer.as_deref(), admin, ids).map(|_| ())
}

fn decides_a_room_request(action_id: &str) -> bool {
    action_id.starts_with("room-approve-request:") || action_id.starts_with("room-deny-request:")
}

/// Does one answer for the person of this launch, after every check of who
/// may give it. Inbox's page and Home's service `inbox` both come here.
pub(super) async fn act(
    state: &GatewayState,
    launch: &RequiredHomeLaunchToken,
    action: &InboxActionRequest,
) -> anyhow::Result<(String, Option<serde_json::Value>)> {
    let authority = runtime_wallet_authority(&state.data_dir, launch)?;
    let context = launch.context.clone();
    if decides_a_room_request(&action.action_id) {
        anyhow::ensure!(
            state.collaboration_chat_product_port.is_none(),
            say!("server.open_chat_to_answer_this_request")
        );
        ensure_admin_context(&state.data_dir, &context)?;
    }
    let homes = capability_decision(&action.action_id).map(|(id, _)| id);
    if let Some(id) = homes.filter(|id| {
        id.strip_prefix("agent:")
            .filter(|rest| !rest.is_empty())
            .is_none()
    }) {
        ensure_may_answer(&state.data_dir, &context, id).await?;
    }
    let message = dispatch_inbox_action(state, launch, &context, &authority, action).await?;
    let result = inspect_action_request_id_from_action(&action.action_id)
        .map(|id| inspect_action_result_receipt(&state.data_dir, id))
        .transpose()?;
    Ok((message, result))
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
            seen: None,
        })
    } else {
        Err("unsupported inbox action content type".to_string())
    }
}

fn app_update_approval_error(cid: &str, error: anyhow::Error) -> anyhow::Error {
    const CHANGED: &str = say!("server.review_the_current_app_update_the_request");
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

/// Who can say whether an owner holds the pass of a connection module.
pub(super) fn module_chains(state: &GatewayState) -> crate::connection_pass::HomeChains {
    crate::connection_pass::HomeChains {
        registry: state.provider_registry.as_ref().map(Arc::downgrade),
        data: state.data_dir.clone(),
    }
}

/// Each positive permission decision from a wallet session uses the account's
/// passkey. Denying an app update does too, so a wallet session alone cannot
/// drop an update. Existing action-specific consumers keep their own exact
/// intent.
pub(super) fn needs_account_passkey(action_id: &str) -> bool {
    [
        "app-update-load:",
        "app-update-approve:",
        "app-update-deny:",
        "community-presence-always:",
        "community-presence-open:",
        "contact-accept-request:",
        "room-approve-request:",
        "capability-approve-request:",
        "capability-always-request:",
        "capability-once-request:",
        app_question::CHOOSE_ACTION,
        "service-approve-request:",
        "model-egress-approve:",
        crate::jev_approval_lens::HOSTED_HTTP_APPROVE_PREFIX,
    ]
    .iter()
    .any(|prefix| action_id.starts_with(prefix))
        || action_id == WALLET_PRICE_HTTP_APPROVE_ACTION_ID
        || action_id == CREATOR_CHANNELS_HTTP_APPROVE_ACTION_ID
        || action_id == MARKETPLACE_DIRECTORY_HTTP_APPROVE_ACTION_ID
}

async fn dispatch_inbox_action(
    state: &GatewayState,
    launch: &RequiredHomeLaunchToken,
    context: &HomeLaunchTokenContext,
    authority: &RuntimeWalletAuthority,
    action: &InboxActionRequest,
) -> anyhow::Result<String> {
    let action_id = action.action_id.as_str();
    // The passkey's yes works once. What can do nothing now is refused before it
    // is used up.
    let new_version = match action_id.strip_prefix(gateway_app_news::LOAD) {
        Some(id) => {
            provider_install_owner(&state.data_dir, launch)?;
            let Some(version) = gateway_app_news::standing(&state.data_dir, id)? else {
                return Ok(gateway_app_news::LOADS.into());
            };
            Some((id, version))
        }
        None => None,
    };
    let (approve, deny) = ("app-update-approve:", "app-update-deny:");
    if let Some(cid) = (action_id.strip_prefix(approve)).or(action_id.strip_prefix(deny)) {
        provider_install_owner(&state.data_dir, launch)?;
        if !crate::app_install::update_waits(&state.data_dir, cid)? {
            anyhow::ensure!(
                action_id.starts_with(approve),
                crate::app_install::NOT_PENDING
            );
            let gone = anyhow::anyhow!("This app has no pending update");
            return Err(app_update_approval_error(cid, gone));
        }
        if action_id.starts_with(approve) {
            gateway_app_news::may_count(&state.data_dir, cid)
                .map_err(|error| app_update_approval_error(cid, error))?;
        }
    }
    let _approving_passkey = if needs_account_passkey(action_id) {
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
    if let Some(answer) = gateway_app_news::answer(&state.data_dir, context, action_id) {
        return answer;
    }
    if let Some((id, version)) = new_version {
        return gateway_app_news::load(state, context, version, id).await;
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
        return Ok(say!("server.app_updated").into());
    }
    if let Some(cid) = action_id.strip_prefix("app-update-deny:") {
        provider_install_owner(&state.data_dir, launch)?;
        let dir = crate::runtime::shared_home_bundle_and_trust_dir(&state.data_dir);
        let cid = cid.to_owned();
        tokio::task::spawn_blocking(move || {
            crate::app_install::clear_pending_app_update(&dir, &cid)
        })
        .await??;
        return Ok(say!("server.kept_the_current_version").into());
    }
    if let Some(cid) = action_id.strip_prefix("provider-install-approve:") {
        let token = action.step_up_token.as_deref();
        provider_install_owner(&state.data_dir, launch)?;
        // A module with a pass: the chain is asked before the passkey's answer
        // is used up, so after a refusal the card and the answer are still good.
        if token.is_some() && crate::provider_install::module_waits(&state.data_dir, cid)? {
            let person = context.principal_id();
            let chains = module_chains(state);
            crate::connection_pass::for_approval(&chains, &state.data_dir, person, cid).await?;
        }
        return provider_install_answer(state, launch, cid, true, token);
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
    let (viewer, seen) = (viewer.as_deref(), action.seen);
    if let Some(id) = action_id.strip_prefix("notification-read:") {
        let noted = if admin && id.starts_with("home-storage:") {
            gateway_storage::mark_read(data_dir, context.principal_id(), id, seen)
        } else {
            crate::notifications::mark_read(data_dir, viewer, admin, id, seen)?
        };
        return Ok(match noted {
            true => say!("server.marked_inbox_entry_read").to_string(),
            false => say!("server.that_inbox_entry_was_already_read_or_is_no").to_string(),
        });
    }
    if let Some(id) = action_id.strip_prefix("notification-dismiss:") {
        let gone = crate::notifications::dismiss(data_dir, viewer, admin, id, seen)?;
        return Ok(match gone {
            true => say!("server.dismissed_inbox_entry").to_string(),
            false => say!("server.that_inbox_entry_is_already_gone").to_string(),
        });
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
                say!("server.approved_chat_web_guest_request_for_display"),
                display_name = outcome.display_name,
                device_label = outcome.device_label
            ),
            None => super::QUESTION_OVER.to_string(),
        };
        let summary = crate::room_service::load_summary(data_dir)?;
        let _ = crate::notifications::sync_room_notifications(data_dir, &summary);
        let _ = crate::notifications::mark_acted_for_action(data_dir, None, action_id);
        return Ok(message);
    }
    if let Some(request_id) = action_id.strip_prefix("room-deny-request:") {
        let message = match crate::room_service::deny_request(
            data_dir,
            request_id,
            say!("server.denied_from_inbox"),
        )? {
            Some(outcome) => format!(
                say!("server.denied_chat_web_guest_request_for_display"),
                display_name = outcome.display_name,
                device_label = outcome.device_label
            ),
            None => super::QUESTION_OVER.to_string(),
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
            anyhow::bail!(say!("server.review_browser_account_access_in_wallet"));
        }
        if pending.connector_id.is_some() {
            anyhow::bail!(say!("server.open_the_approval_method_to_approve_external"));
        }
        anyhow::bail!(say!("server.review_this_request_in_wallet_before_you"));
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
            say!("server.request_dismissed_this_does_not_cancel_the")
        } else {
            say!("server.request_rejected")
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
    if let Some((request_id, answer)) = capability_decision(action_id) {
        if let Some(id) = request_id
            .strip_prefix("agent:")
            .filter(|id| !id.is_empty())
        {
            // An agent gets a right for its run, and no other.
            let usual = matches!(answer, Answer::Run | Answer::No);
            anyhow::ensure!(usual, "unknown inbox action");
            return answer_agent_ask(data_dir, context.principal_id(), id, answer.is_yes()).await;
        }
        return app_question::answer_app(data_dir, context, request_id, answer).await;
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
        return Ok(say!("server.open_wallet_to_allow_market_prices").to_string());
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
        return Ok(say!("server.approved_creator_channel_directory").to_string());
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
        return Ok(say!("server.approved_marketplace_directory").to_string());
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
        return Ok(say!("server.rejected_marketplace_directory").to_string());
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
        return Ok(say!("server.rejected_creator_channel_directory").to_string());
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
        return Ok(say!("server.rejected_wallet_market_price_source").to_string());
    }
    #[cfg(unix)]
    if let Some(request_id) =
        action_id.strip_prefix(crate::api::model_provider_egress_decision::END_PREFIX)
    {
        return end_hosted_access(data_dir, context, request_id).await;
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
        return Ok(say!("server.approved_this_hosted_access_end_it_in_inbox").to_string());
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
        return Ok(say!("server.denied_this_hosted_access").to_string());
    }
    if let Some(request_id) =
        action_id.strip_prefix(crate::jev_approval_lens::HOSTED_HTTP_APPROVE_PREFIX)
    {
        ensure_admin_context(data_dir, context)?;
        crate::jev_approval_lens::record_human_decision(data_dir, request_id, "approve")?;
        let _ = crate::notifications::mark_acted_for_action(data_dir, None, action_id);
        return Ok(say!("server.recorded_your_approval_runtime_still_asks_in").to_string());
    }
    if let Some(request_id) =
        action_id.strip_prefix(crate::jev_approval_lens::HOSTED_HTTP_DENY_PREFIX)
    {
        ensure_admin_context(data_dir, context)?;
        crate::jev_approval_lens::record_human_decision(data_dir, request_id, "deny")?;
        let _ = crate::notifications::dismiss_external_http_request(data_dir, request_id);
        return Ok(say!("server.denied_this_hosted_connection").to_string());
    }
    anyhow::bail!("unknown inbox action");
}

/// Ends what an online model of this Home may be sent. Inbox and System's page
/// "Who may do what" both end it here.
#[cfg(unix)]
pub(super) async fn end_hosted_access(
    data_dir: &std::path::Path,
    context: &HomeLaunchTokenContext,
    request_id: &str,
) -> anyhow::Result<String> {
    ensure_admin_context(data_dir, context)?;
    let proof = context
        .proof_binding_id()
        .ok_or_else(|| anyhow::anyhow!("admin passkey required"))?;
    let _decision = crate::api::model_provider_egress_decision::transition_gate(data_dir)
        .lock_owned()
        .await;
    // The wait can be long, and an owner can lose the role meanwhile.
    ensure_admin_context(data_dir, context)?;
    let offer_id = crate::api::model_provider_egress_decision::endable_decision_offer_id(
        data_dir, request_id, proof,
    )?;
    crate::api::model_provider_egress_decision::end_decision(data_dir, request_id, proof)?;
    let _end = crate::api::hosted_egress_admission::begin_hosted_end(data_dir, &offer_id).await;
    let _ = crate::notifications::dismiss_external_http_request(data_dir, request_id);
    Ok(say!("server.ended_this_hosted_access_a_later_request").to_string())
}

/// One right that a running app holds now, with the app that holds it.
#[derive(Clone, Deserialize)]
pub(super) struct AppRight {
    #[serde(default)]
    pub(super) principal_did: Option<String>,
    pub(super) request_id: String,
    pub(super) session_id: String,
    pub(super) resource: String,
    pub(super) action: String,
    pub(super) duration: String,
    #[serde(flatten)]
    pub(super) asking: crate::runtime::AskingApp,
}

/// The rights of running apps that this person can take back: about their own
/// files and conversations, or given to an app that they opened.
pub(super) async fn rights_of_running_apps(
    data_dir: &std::path::Path,
    context: &HomeLaunchTokenContext,
) -> anyhow::Result<Vec<AppRight>> {
    #[derive(Deserialize)]
    struct Rights {
        rights: Vec<AppRight>,
    }
    let Some(coords) = load_live_runtime_coords(data_dir).await else {
        // One that is there and does not answer may run apps.
        let silent = super::gateway_home_system::frame_coords(data_dir).is_some();
        anyhow::ensure!(!silent, "the Runtime of the open apps does not answer");
        return Ok(Vec::new());
    };
    let answer = ask_runtime(&coords, reqwest::Method::GET, "/api/capability/apps").await?;
    let all: Rights = serde_json::from_str(&answer)?;
    let folder = folder_of(data_dir, context);
    let admin = ensure_admin_context(data_dir, context).is_ok();
    let theirs = |right: &AppRight| {
        let ask = RuntimeCapabilityPendingRequest {
            principal_did: right.principal_did.clone(),
            resource: right.resource.clone(),
            asking: right.asking.clone(),
            ..Default::default()
        };
        folder
            .as_ref()
            .is_some_and(|name| right.asking.folder == *name)
            || may_answer(&ask, context.principal_did(), folder.as_deref(), admin)
    };
    Ok(all.rights.into_iter().filter(theirs).collect())
}

/// Ends one of them. The app hears of it, and its next use is refused.
pub(super) async fn end_right_of_running_app(
    data_dir: &std::path::Path,
    right: &AppRight,
) -> anyhow::Result<()> {
    let coords = load_live_runtime_coords(data_dir)
        .await
        .ok_or_else(|| anyhow::anyhow!("local runtime is not running"))?;
    #[cfg(unix)]
    super::super::home_door::take_right_back(
        data_dir,
        &right.session_id,
        &right.resource,
        &right.action,
    );
    let path = format!("/api/capability/{}", right.request_id);
    ask_runtime(&coords, reqwest::Method::DELETE, &path).await?;
    Ok(())
}

/// One call to the Runtime of the open apps, with Home's own shell. A shell
/// that the Runtime no longer knows is asked for again, once.
async fn ask_runtime(
    coords: &crate::runtime_control::RuntimeCoords,
    method: reqwest::Method,
    path: &str,
) -> anyhow::Result<String> {
    let client = crate::tls_provider::reqwest_loopback_client_builder()
        .timeout(Duration::from_secs(3))
        .build()?;
    let url = format!("{}{path}", coords.api_url);
    let mut shell = cached_shell(&client, coords).await?;
    let mut response = client
        .request(method.clone(), &url)
        .bearer_auth(&shell)
        .send()
        .await?;
    if response.status() == StatusCode::UNAUTHORIZED {
        forget_shell_url(&coords.api_url);
        shell = cached_shell(&client, coords).await?;
        response = client
            .request(method, &url)
            .bearer_auth(shell)
            .send()
            .await?;
    }
    Ok(response.error_for_status()?.text().await?)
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
            say!("server.contact_added").to_string()
        }
        crate::collaboration_discovery::CollaborationContactDecision::Declined => {
            say!("server.request_declined").to_string()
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
    let coords = crate::runtime_control::preview_coords(data)
        .context(say!("server.start_a_local_web_preview_first"))?;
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
        anyhow::ensure!(current, super::QUESTION_OVER);
        let answer = decide_capability(coords, id, approve.is_some()).await?;
        println!("{answer}");
    } else if pending.is_empty() {
        tell!("server.no_pending_preview_requests");
    } else {
        for ask in pending {
            let resource = ask.resource.escape_debug();
            println!("{}  {}  {resource}", ask.request_id, ask.action);
        }
        tell!("server.use_elastos_inbox_approve_id_or_elastos_inbox");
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

#[path = "gateway_inbox/grants.rs"]
mod grants;
pub(crate) use grants::*;

#[cfg(test)]
mod tests {
    use super::*;

    /// Something came for this person's apps, and Home cannot read it. Inbox says
    /// so until it can, to them and to nobody else of this Home.
    #[cfg(unix)]
    #[tokio::test]
    async fn inbox_says_that_the_messages_of_apps_cannot_be_read() {
        use crate::auth::PrincipalKind;
        use crate::collaboration_direct_messages::app_inbox::tests::tears;
        use crate::did_route_resolver::tests::contacts::crossed_pair;
        for name in [
            "app-messages.json",
            "app-sent.json",
            "app-conversations.json",
        ] {
            // What Home has read once it keeps, so each file has a Home of its own.
            let (_root, home, _other) = crossed_pair().await;
            let (store, profile) = (home.store.clone(), home.identity.profile.clone());
            let messages = home.service.direct_message_service();
            messages
                .register_verified_context_for_test(store.clone(), profile)
                .unwrap();
            let data = store.data_root();
            let told = async |person: &str| {
                let (people, kind) = (Some(home.service.clone()), PrincipalKind::Human);
                let entries = entries_for_test(data, people, person, None, kind).await;
                entries.iter().any(|(_, kind, body)| {
                    kind == "app_messages_unreadable" && body.starts_with("Nothing is deleted.")
                })
            };
            let person = store.principal_id();
            let folder = format!("{}/.AppData/ElastOS/Messages", store.localhost_root());
            let file = format!("{folder}/{name}");
            let file = elastos_common::localhost::rooted_localhost_fs_path(data, &file).unwrap();
            tears(&file);
            assert!(told(person).await, "{name}");
            assert!(!told("person:local:other").await, "{name}");
            std::fs::remove_file(&file).unwrap();
            assert!(!told(person).await, "{name}");
            // The list of installed apps is torn. Its own card says so, and this
            // one does not blame the messages.
            tears(&data.join(crate::app_install::FILE));
            assert!(!messages.reads_app_messages(person));
            assert!(!told(person).await, "{name}");
        }
    }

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
            ("localhost://browser/internet", "Browser web access cannot be approved in Inbox."),
            ("localhost://chat/*", say!("server.only_homes_own_chat_app_can_use_this")),
            ("localhost://people/*", say!("server.only_homes_own_people_app_can_use_this")),
            ("localhost://net/resolve", "A service reserved for Runtime cannot be approved in Inbox."),
            ("localhost://did/../x", "A service request with an invalid address cannot be approved."),
            ("localhost://UsersAI/else", "a path outside the agent's own folder is not pending"),
            ("localhost://Users/self/Documents/Q4/report-c.txt", "a path outside the agent's own folder is not pending"),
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
        let kept = rows_from(
            true,
            Some(Ok(vec![ask("elastos://inspect/submit_agent_plan", "read")])),
        );
        assert_eq!(kept.map(|kept| kept.len()), Some(1));
        // Nobody knows what waits at one that is there and does not answer.
        let down = || Some(Err(anyhow::anyhow!("down")));
        assert!(rows_from(true, down()).is_none() && rows_from(false, down()).is_none());
        assert!(rows_from(true, None).is_none());
        // Where no Runtime runs, no app asks.
        assert!(rows_from(false, None).is_some_and(|rows| rows.is_empty()));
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
        let ask = |id: &str, stands| RuntimeCapabilityPendingRequest {
            request_id: id.into(),
            agent_id: String::new(),
            session_id: String::new(),
            principal_did: None,
            resource: "elastos://content".into(),
            action: "read".into(),
            requested_at: 1,
            stands,
            ..Default::default()
        };
        append_runtime_capability_notifications(
            &mut notes,
            std::path::Path::new("/no-such-home"),
            "person:a",
            vec![ask("cap-1", false), ask("cap-2", true)],
        );
        // The app of the second went on, and the card says what a yes does then.
        assert_eq!(
            notes.entries[1].body,
            "A capsule requests read access to elastos://content. The app did not wait. It gets your answer when it asks again."
        );
        assert_eq!(notes.entries[1].created_at, 1);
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
