use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::sync::{Arc, Mutex, OnceLock, Weak};

use anyhow::Context as _;
use elastos_common::CapsuleRole;

use super::*;

const HOME_EVENTS_SCHEMA: &str = "elastos.home.events/v1";
const HOME_EVENTS_DEFAULT_WAIT_MS: u64 = 25_000;
const HOME_EVENTS_MAX_WAIT_MS: u64 = 30_000;
const HOME_EVENTS_POLL_MS: u64 = 1_000;
const HOME_EVENTS_RETRY_MS: u64 = 250;
const HOME_EVENTS_STREAM_KEEPALIVE_SECS: u64 = 15;
const HOME_DESKTOP_OBJECTS_SCHEMA: &str = "elastos.home.desktop-objects/v1";
const HOME_SYSTEM_DESKTOP_OBJECT_SCHEMA: &str = "elastos.home.system-desktop-object/v1";
const HOME_ACTIVE_SHELL_SCHEMA: &str = "elastos.home.active-shell/v1";
const HOME_ACTIVE_SHELL_MAX_BYTES: usize = 4 * 1024;
const HOME_PROFILE_SUMMARY_SCHEMA: &str = "elastos.profile-summary/v1";
const HOME_ROOM_PROFILE_CARD_SCHEMA: &str = "elastos.profile-card/v1";
const HOME_SERVICES_PEER_CONTACTS_SCHEMA: &str = "elastos.services.peer-contacts-state/v1";
/// The released 0.6 schema string for the same object, named as People data
/// while holding Services peer data. Accepted only by the one-time migration
/// that renames the object and its schema together.
const LEGACY_HOME_SERVICES_PEER_CONTACTS_SCHEMA: &str = "elastos.people.contacts-state/v1";
const HOME_PEOPLE_DISCOVERY_SCHEMA: &str = "elastos.people.discovery/v1";
const HOME_SERVICES_STATE_SCHEMA: &str = "elastos.services.state/v1";
const HOME_SERVICES_STATE_MAX_BYTES: usize = 32 * 1024;
const HOME_SERVICES_REQUESTS_SCHEMA: &str = "elastos.services.requests/v1";
const HOME_SERVICES_REQUESTS_MAX_BYTES: usize = 64 * 1024;
pub(crate) const HOME_SERVICES_REQUESTS_TOPIC: &str = "__elastos_internal/service-requests-v1";
const HOME_MODEL_CATALOG_TTL_SECS: u64 = 120;
const HOME_MODEL_CATALOG_MAX_OFFERS: usize = 16;
const HOME_MODEL_CATALOG_RESPONSE_COOLDOWN_SECS: u64 = 5;
const HOME_BROWSER_EXIT_LOCAL_OFFER_ID: &str = "local:provider:browser-exit";
const HOME_BROWSER_EXIT_PEER_SERVICE_URI: &str = "elastos://peer/browser-exit";
const HOME_REMOTE_EXIT_SERVICE_KIND: &str = "remote_exit";
pub(super) const PROFILE_REQUIRED_DISCOVERY_MESSAGE: &str =
    "Save your Profile before turning on Public";
const PROFILE_REQUIRED_PEOPLE_CONTACTS_MESSAGE: &str =
    "Save your Profile before using People contacts";
const PROFILE_REQUIRED_SERVICES_MESSAGE: &str =
    "Save your Profile before sharing with other people";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct ProfileRequiredError(&'static str);

impl ProfileRequiredError {
    fn message(self) -> &'static str {
        self.0
    }
}

impl std::fmt::Display for ProfileRequiredError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for ProfileRequiredError {}

pub(super) fn profile_required_error(message: &'static str) -> anyhow::Error {
    ProfileRequiredError(message).into()
}

pub(super) fn profile_required_message(err: &anyhow::Error) -> Option<&'static str> {
    err.downcast_ref::<ProfileRequiredError>()
        .map(|error| error.message())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct HomeAppearancePreferenceRequestError(&'static str);

impl HomeAppearancePreferenceRequestError {
    fn message(self) -> &'static str {
        self.0
    }
}

impl std::fmt::Display for HomeAppearancePreferenceRequestError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for HomeAppearancePreferenceRequestError {}

pub(super) fn home_appearance_preference_request_error(message: &'static str) -> anyhow::Error {
    HomeAppearancePreferenceRequestError(message).into()
}

pub(super) fn home_appearance_preference_request_message(
    err: &anyhow::Error,
) -> Option<&'static str> {
    err.downcast_ref::<HomeAppearancePreferenceRequestError>()
        .map(|error| error.message())
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct HomeEventsQuery {
    #[serde(default)]
    cursor: Option<String>,
    #[serde(default)]
    wait_ms: Option<u64>,
}

#[derive(Debug, Serialize)]
struct HomeEventsResponse {
    schema: String,
    cursor: String,
    keepalive: bool,
    retry_after_ms: u64,
    events: Vec<HomeRealtimeEvent>,
}

#[derive(Debug, Serialize)]
struct HomeRealtimeEvent {
    kind: String,
    scope: String,
    at: u64,
}

#[derive(Debug, Clone, Serialize)]
struct HomeRealtimeSnapshot {
    prompts_signature: Vec<String>,
    principal_id: String,
    runtime_signature: String,
    recovery_readiness: RecoveryReadinessSummary,
    profile_readiness: ProfileReadinessSummary,
    notification_signature: Vec<String>,
    wallet_request_signature: Vec<String>,
    desktop_signature: Vec<String>,
    room_signature: String,
    people_signature: Vec<String>,
    services_signature: Vec<String>,
    browser_sessions: serde_json::Value,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct HomeServicesPeerContactsState {
    schema: String,
    principal_id: String,
    localhost_root: String,
    updated_at: u64,
    #[serde(default)]
    contacts: BTreeMap<String, HomeServicesPeerContactRecord>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct HomeServicesPeerContactRecord {
    contact_id: String,
    peer_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    did: Option<String>,
    display_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    handle: Option<String>,
    added_at: u64,
    updated_at: u64,
    source: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PeopleDiscoveryUpdateRequest {
    enabled: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PeopleDiscoveryRequestCreate {
    advertisement_id: String,
}

/// `POST /api/apps/people/contacts/request`, and `/look` before it: add
/// someone by the DID they shared. Response `{status, message}`; see
/// `contact_request_answer`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PeopleContactRequestCreate {
    profile_id: String,
}

#[derive(Debug, Clone, Serialize)]
pub(super) struct HomePeopleDiscoverySummary {
    schema: &'static str,
    pub(super) configured: bool,
    pub(super) enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    expires_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    remaining_seconds: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    remote_visibility_may_remain_until: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    remote_visibility_remaining_seconds: Option<u64>,
    pub(super) status: String,
    pub(super) status_message: String,
    discovered_count: usize,
    #[serde(default)]
    pub(super) discovered_peers: Vec<HomePeopleDiscoveryPeerSummary>,
    pub(super) request_count: usize,
}

#[derive(Debug, Clone, Serialize)]
pub(super) struct HomePeopleDiscoveryPeerSummary {
    pub(super) advertisement_id: String,
    pub(super) display_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    handle: Option<String>,
    last_seen_at: u64,
    /// `visible` (no relationship yet), `contact`, `requested` or `pending`.
    pub(super) status: &'static str,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct HomeServicesSelectionState {
    schema: String,
    principal_id: String,
    localhost_root: String,
    updated_at: u64,
    #[serde(default)]
    local_offer_ids: BTreeSet<String>,
    #[serde(default)]
    remote_offer_ids: BTreeSet<String>,
    #[serde(default)]
    remote_offer_requests: BTreeMap<String, HomeServicesRemoteOfferRequestRecord>,
    #[serde(default)]
    model_catalog_requests: BTreeMap<String, HomeServicesModelCatalogRecord>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct HomeServicesModelCatalogRecord {
    request_id: String,
    target_peer_id: String,
    requested_at: u64,
    responded_at: u64,
    expires_at: u64,
    #[serde(default)]
    entries: Vec<HomeServicesModelCatalogEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
struct HomeServicesPendingAccessDecision {
    decision: String,
    updated_at: u64,
    // Constructed from bounded grant fields; stored only in protected principal state.
    remote_exit: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    remote_engine: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    remote_model: Option<serde_json::Value>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct HomeServicesRemoteOfferRequestRecord {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    grant_scope: Option<String>,
    request_id: String,
    offer_id: String,
    service_uri: String,
    service_kind: String,
    service_display_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    requested_model_offer_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    requested_model_offer_revision: Option<String>,
    target_peer_id: String,
    created_at: u64,
    updated_at: u64,
    status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    installed_remote_exit_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    remote_engine_grant: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    remote_model_grant: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pending_access_decision: Option<HomeServicesPendingAccessDecision>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    access_decision_sha256: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct HomeServicesRequestsState {
    schema: String,
    principal_id: String,
    localhost_root: String,
    updated_at: u64,
    #[serde(default)]
    requests: BTreeMap<String, HomeServiceAccessRequestRecord>,
    #[serde(default)]
    catalog_last_response_at: BTreeMap<String, u64>,
    #[serde(default)]
    pending_model_catalogs: BTreeMap<String, HomePendingModelCatalogRequest>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct HomePendingModelCatalogRequest {
    request_id: String,
    requester_peer_id: String,
    requester_did: String,
    requester_principal_id: String,
    created_at: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct HomeServiceAccessRequestRecord {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    grant_scope: Option<String>,
    request_id: String,
    offer_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    requested_model_offer_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    requested_model_offer_revision: Option<String>,
    service_uri: String,
    service_kind: String,
    service_display_name: String,
    requester_peer_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    requester_did: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    requester_principal_id: Option<String>,
    requester_display_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    requester_handle: Option<String>,
    created_at: u64,
    updated_at: u64,
    status: String,
    #[serde(default)]
    authenticated_request: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    grant_expires_at: Option<u64>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    approved_offer_ids: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    approved_offer_revision: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    exit_max_active_streams: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    exit_max_active_streams_per_principal: Option<usize>,
}

#[derive(Debug, Clone)]
struct HomeServiceAccessRequestSent {
    request_id: String,
    target_peer_id: String,
    created_at: u64,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ServicesOfferUpdateRequest {
    offer_id: String,
    section: String,
    selected: bool,
    #[serde(default)]
    terms_ack: Option<String>,
    #[serde(default)]
    model_offer_id: Option<String>,
    #[serde(default)]
    model_offer_revision: Option<String>,
}

enum ServicesPeerTransportBlocking {
    Runtime(crate::collaboration_discovery_runtime::CollaborationDiscoveryService),
    Attached {
        client: reqwest::blocking::Client,
        api_url: String,
        client_token: String,
        peer_cap: String,
    },
}

struct ServicesPeerRuntimeBlocking {
    transport: ServicesPeerTransportBlocking,
    peer_id: String,
}

pub(super) async fn home_summary(
    State(state): State<GatewayState>,
    headers: HeaderMap,
) -> Response {
    match requested_home_summary(&state, &headers).await {
        Ok(summary) => Json(summary).into_response(),
        Err(err) => home_error_response(err),
    }
}

async fn requested_home_summary(
    state: &GatewayState,
    headers: &HeaderMap,
) -> anyhow::Result<HomeSummaryResponse> {
    let wallet_authority =
        require_home_active_shell_wallet_authority(&state.data_dir, headers).ok();
    let signed_in = wallet_authority
        .as_ref()
        .map(RuntimeWalletAuthority::home_launch_context);
    let summary = build_home_summary(state, signed_in.as_ref(), wallet_authority.as_ref()).await;
    #[cfg(unix)]
    let summary = match summary {
        Err(err) if err.is::<crate::home_key_custody::HomeLockedError>() => {
            // Keep the verified session for unlock and CLI approvals. Use the
            // public defaults for all projections that depend on protected data.
            build_home_summary(state, signed_in.as_ref(), None).await
        }
        result => result,
    };
    summary
}

/// What a sealed Home view shows to the person who sent this request: the same
/// facts that Home's page gets, as plain words. A locked Home has none to give.
pub(super) async fn home_view(
    state: &GatewayState,
    headers: &HeaderMap,
) -> Result<crate::home_view::HomeView, (StatusCode, Json<serde_json::Value>)> {
    use crate::home_view::{HomeView, HomeViewApp, HomeViewNews};
    #[cfg(unix)]
    if crate::home_key_custody::apps_locked(&state.data_dir) {
        let body = serde_json::json!({
            "code":"home_locked", "error":"Unlock Home to open this view."
        });
        return Err((StatusCode::LOCKED, Json(body)));
    }
    let summary = requested_home_summary(state, headers)
        .await
        .map_err(gateway_internal_error)?;
    if !summary.authority.signed_in {
        let body = serde_json::json!({ "error": "Sign in to open this view." });
        return Err((StatusCode::FORBIDDEN, Json(body)));
    }
    let name = summary.identity.profile.map(|profile| profile.display_name);
    let person = name.or(summary.identity.profile_setup_display_name);
    let apps = summary.targets.into_iter().map(|app| HomeViewApp {
        id: app.target,
        title: app.title,
        about: app.description,
    });
    let mut news = summary.notifications.entries;
    news.sort_by_key(|entry| (entry.read, std::cmp::Reverse(entry.created_at)));
    let people = summary.people.contacts.into_iter();
    let view = HomeView {
        version: summary.runtime.version.unwrap_or_default(),
        person: person.unwrap_or_default(),
        unread: summary.notifications.unread_count,
        apps: apps.collect(),
        news: news
            .into_iter()
            .map(|entry| HomeViewNews {
                title: entry.title,
                text: entry.body,
                unread: !entry.read,
            })
            .collect(),
        people: people.map(|contact| contact.display_name).collect(),
    };
    Ok(view.cut())
}

async fn build_home_summary(
    state: &GatewayState,
    signed_in: Option<&HomeLaunchTokenContext>,
    wallet_authority: Option<&RuntimeWalletAuthority>,
) -> anyhow::Result<HomeSummaryResponse> {
    let context = signed_in.filter(|_| wallet_authority.is_some());
    let (identity, authority, browser_state, appearance, runtime, home_state) =
        if let Some(context) = context {
            let identity = load_gateway_identity_summary_for_context(&state.data_dir, context)?;
            let data_dir = state.data_dir.clone();
            let (mut runtime, mut home_state) =
                tokio::join!(home_runtime_summary(&state.data_dir), async move {
                    tokio::task::spawn_blocking(move || home_state(&data_dir))
                        .await
                        .unwrap_or_default()
                });
            // Everybody's page says so, not only that of the person who started it.
            runtime.restart_is_coming =
                crate::update_controller::restart_is_coming(&state.data_dir, GATEWAY_VERSION);
            // An open Home page offers to reload once this names a new version,
            // and a reload must not meet Home's second start after an update.
            #[cfg(unix)]
            let runtime = HomeRuntimeSummary {
                version: runtime
                    .version
                    .filter(|_| !crate::update_controller::home_update_unsettled(&state.data_dir)),
                ..runtime
            };
            let contact_authority = contact_authority_to_open_home(
                &state.data_dir,
                context,
                state.collaboration_discovery_service.as_ref(),
            )?;
            let contact_read = contacts_to_open_home(contact_authority.as_ref());
            apply_profile_people_authority_from_snapshot(
                &mut home_state.people,
                contact_read.as_ref(),
            )?;
            apply_contact_request_notification_projection_from_snapshot(
                &state.data_dir,
                contact_authority.as_ref(),
                contact_read.as_ref(),
                state.community_reads(context),
                ensure_admin_context(&state.data_dir, context).is_ok(),
                &mut home_state.notifications,
            )?;
            apply_services_peer_authority_from_snapshot(
                &state.data_dir,
                context,
                contact_read.as_ref(),
                &mut home_state.services,
            )?;
            apply_home_services_selection(&state.data_dir, context, &mut home_state.services)?;
            if ensure_admin_context(&state.data_dir, context).is_err() {
                hide_admin_chat_join_requests(&mut home_state.room);
            }
            let browser_state = {
                let data = state.data_dir.clone();
                let context = context.clone();
                blocking_capsule_inventory(move || home_browser_state(&data, &context)).await
            }?;
            (
                identity,
                home_authority_summary(context),
                browser_state,
                home_appearance_summary(&state.data_dir, context)?,
                runtime,
                home_state,
            )
        } else {
            (
                standard_home_identity_summary(),
                signed_in
                    .map(home_authority_summary)
                    .unwrap_or_else(standard_home_authority_summary),
                standard_home_browser_state(),
                standard_home_appearance_summary(),
                HomeRuntimeSummary::default(),
                HomeState::default(),
            )
        };

    let mut notifications = home_state.notifications;
    let capsule_catalog = capsule_catalog_summary_async(&state.data_dir).await;
    let active_shell =
        home_active_shell_summary_from_catalog(&state.data_dir, context, &capsule_catalog)?;
    let desktop_objects = if let Some(context) = context {
        home_desktop_objects_summary(state, context).await
    } else {
        standard_home_desktop_objects_summary()
    };
    if let (Some(context), Some(authority)) = (context, wallet_authority) {
        let wallet_approvals = system_wallet_approvals_summary(state, authority, false).await;
        append_inbox_requests(
            state,
            context,
            wallet_approvals.approval_requests,
            &mut notifications,
        )
        .await;
        #[cfg(unix)]
        if let Ok(routes) = owner_hosted_routes(&state.data_dir, context) {
            append_hosted_route_notifications(&mut notifications, &routes);
        }
    }
    let targets = home_targets_from_catalog(&capsule_catalog);
    let capsule_interfaces = capsule_interface_registry_summary_with_bindings_from_catalog(
        &capsule_catalog,
        state.provider_registry.as_deref(),
    )
    .await;

    Ok(HomeSummaryResponse {
        home: HomeRouteInfo {
            route: HOME_ROUTE.to_string(),
            attach_kind: "iframe".to_string(),
        },
        app: HomeCapsuleIdentity {
            id: HOME_CAPSULE_ID.to_string(),
            route: HOME_ROUTE.to_string(),
        },
        identity: identity.without_device_identity(),
        authority,
        browser_state,
        active_shell,
        appearance,
        runtime,
        site: home_state.site,
        room: home_state.room,
        people: home_state.people,
        other_homes: state.collaboration_discovery_service.is_some(),
        services: home_state.services,
        notifications,
        desktop_objects,
        capsule_catalog,
        capsule_interfaces,
        targets,
    })
}

pub(super) async fn people_summary(
    State(state): State<GatewayState>,
    headers: HeaderMap,
) -> Response {
    let context =
        match require_home_launch_token_context(&state.data_dir, &headers, PEOPLE_CAPSULE_ID) {
            Ok(context) => context,
            Err(err) => return home_error_response(err),
        };
    match people_for(&state, context).await {
        Ok(found) => Json(serde_json::json!({
            "schema": "elastos.people.summary/v1",
            "identity": found.identity,
            "profile_id": found.profile_id,
            "people": found.people,
            "discovery": found.discovery,
        }))
        .into_response(),
        Err(err) => home_error_response(err),
    }
}

/// What People shows to one person.
pub(super) struct PeopleFound {
    /// Without this computer's own identity.
    pub(super) identity: HomeIdentitySummary,
    /// The local Profile DID, for People to show and copy. `identity` never carries DIDs.
    pub(super) profile_id: Option<String>,
    pub(super) people: HomePeopleSummary,
    pub(super) discovery: HomePeopleDiscoverySummary,
}

pub(super) async fn people_for(
    state: &GatewayState,
    context: HomeLaunchTokenContext,
) -> anyhow::Result<PeopleFound> {
    let identity = load_gateway_identity_summary_for_context(&state.data_dir, &context)?;
    let data_dir = state.data_dir.clone();
    let discovery_service = state.collaboration_discovery_service.clone();
    let presence_snapshot = match state.collaboration_presence_product_port.as_ref() {
        Some(port) => port.authorized_snapshot(now_ts()).await.ok(),
        None => None,
    };
    let community_names = community_member_names_or_none(state).await;
    tokio::task::spawn_blocking(move || {
        let mut state = home_state(&data_dir);
        let contact_authority =
            contact_authority_to_open_home(&data_dir, &context, discovery_service.as_ref())?;
        apply_profile_people_authority(
            &mut state.people,
            contact_authority.as_ref().map(|authority| &authority.store),
        )?;
        let mut people = state.people;
        let now = now_ts();
        if let Some(snapshot) = presence_snapshot.as_ref() {
            stamp_contact_reachability(&mut people, snapshot, now);
        }
        let discovery = if let (Some(service), Some(authority)) =
            (discovery_service.as_ref(), contact_authority.as_ref())
        {
            let snapshot = authority.store.read_only_snapshot()?;
            stamp_undeliverable_requests(&mut people, &snapshot, service, now)?;
            let mut names = community_names;
            for (did, name) in service.names_asked_from_public() {
                names.entry(did).or_insert(name);
            }
            stamp_community_names(&mut people, &snapshot, &names, now)?;
            let contact_snapshot = snapshot.snapshot()?;
            configured_people_discovery_summary(
                &service.read_only_status_from_snapshot(&snapshot, &authority.profile, now)?,
                &contact_relationships(&snapshot, now),
                contact_snapshot.removed(),
                now,
            )
        } else {
            unconfigured_people_discovery_summary()
        };
        // It is there without a community service, which contacts need.
        let profile_id = match contact_authority.as_ref() {
            Some(authority) => Some(authority.profile.document().profile_did.clone()),
            None => profile_to_open_home(&data_dir, &context)
                .map(|profile| profile.document().profile_did.clone()),
        };
        Ok(PeopleFound {
            identity: identity.without_device_identity(),
            profile_id,
            people,
            discovery,
        })
    })
    .await?
}

/// The person whose People page sent this request.
fn people_page_context(
    state: &GatewayState,
    headers: &HeaderMap,
) -> anyhow::Result<HomeLaunchTokenContext> {
    require_home_launch_token_context(&state.data_dir, headers, PEOPLE_CAPSULE_ID)
}

pub(super) async fn people_discovery_update(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Json(body): Json<PeopleDiscoveryUpdateRequest>,
) -> Response {
    match people_page_context(&state, &headers) {
        Ok(context) => people_discovery_update_for(&state, &context, body.enabled).await,
        Err(err) => home_error_response(err),
    }
}

pub(super) async fn people_discovery_update_for(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
    enabled: bool,
) -> Response {
    let summary = match configured_people_discovery_action(
        state,
        context,
        false,
        move |service, authority, now| async move {
            service
                .set_enabled(authority.store.as_ref(), &authority.profile, enabled, now)
                .await?;
            service.wake_registered_discovery_now(
                authority.store.as_ref(),
                &authority.profile,
                now,
            )?;
            service.local_status(authority.store.as_ref(), &authority.profile, now)
        },
    )
    .await
    {
        Ok(summary) => summary,
        Err(response) => return response,
    };
    Json(summary).into_response()
}

pub(super) async fn people_discovery_refresh(
    State(state): State<GatewayState>,
    headers: HeaderMap,
) -> Response {
    match people_page_context(&state, &headers) {
        Ok(context) => people_discovery_refresh_for(&state, &context).await,
        Err(err) => home_error_response(err),
    }
}

pub(super) async fn people_discovery_refresh_for(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
) -> Response {
    let summary = match configured_people_discovery_action(
        state,
        context,
        false,
        |service, authority, now| async move {
            service.wake_registered_discovery_now(
                authority.store.as_ref(),
                &authority.profile,
                now,
            )?;
            service.local_status(authority.store.as_ref(), &authority.profile, now)
        },
    )
    .await
    {
        Ok(summary) => summary,
        Err(response) => return response,
    };
    Json(summary).into_response()
}

pub(super) async fn people_discovery_request_create(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Json(body): Json<PeopleDiscoveryRequestCreate>,
) -> Response {
    let advertisement_id = body.advertisement_id.trim();
    if advertisement_id.is_empty() {
        return (StatusCode::BAD_REQUEST, "Choose someone on Public to add.").into_response();
    }
    match people_page_context(&state, &headers) {
        Ok(context) => people_discovery_request_for(&state, &context, advertisement_id).await,
        Err(err) => home_error_response(err),
    }
}

pub(super) async fn people_discovery_request_for(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
    advertisement_id: &str,
) -> Response {
    let advertisement_id = advertisement_id.to_string();
    let summary = match configured_people_discovery_action(
        state,
        context,
        true,
        move |service, authority, now| async move {
            service
                .request_listed_person(
                    authority.store.as_ref(),
                    &advertisement_id,
                    &authority.profile,
                    now,
                )
                .await?;
            service.wake_registered_sync(authority.store.as_ref(), &authority.profile, now)?;
            service.local_status(authority.store.as_ref(), &authority.profile, now)
        },
    )
    .await
    {
        Ok(summary) => summary,
        Err(response) => return response,
    };
    Json(summary).into_response()
}

pub(super) async fn people_contact_remove(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Json(body): Json<PeopleContactRemoveRequest>,
) -> Response {
    match people_page_context(&state, &headers) {
        Ok(context) => people_contact_remove_for(&state, context, &body.contact_id).await,
        Err(err) => home_error_response(err),
    }
}

pub(super) async fn people_contact_remove_for(
    state: &GatewayState,
    context: HomeLaunchTokenContext,
    contact_id: &str,
) -> Response {
    let contact_id = contact_id.trim().to_string();
    if contact_id.is_empty() {
        return (StatusCode::BAD_REQUEST, "missing contact id").into_response();
    }
    let data_dir = state.data_dir.clone();
    let discovery_service = state.collaboration_discovery_service.clone();
    let authority = match tokio::task::spawn_blocking({
        let context = context.clone();
        let discovery_service = discovery_service.clone();
        move || {
            load_configured_contact_authority_for_context(
                &data_dir,
                &context,
                discovery_service.as_ref(),
            )
        }
    })
    .await
    {
        Ok(Ok(Some(authority))) => authority,
        Ok(Ok(None)) => {
            return room_service_error_response(profile_required_error(
                PROFILE_REQUIRED_PEOPLE_CONTACTS_MESSAGE,
            ))
        }
        Ok(Err(err)) => return room_service_error_response(err),
        Err(err) => return room_service_join_error_response(err),
    };
    let Some(service) = discovery_service else {
        return room_service_error_response(profile_required_error(
            PROFILE_REQUIRED_PEOPLE_CONTACTS_MESSAGE,
        ));
    };
    let remote_did = match authority.store.snapshot().map(|snapshot| {
        // Whom another window has removed before is found, and stays removed.
        let known = snapshot.contacts().iter().map(|it| it.remote_profile_did());
        let known = known.chain(snapshot.removed().iter().map(|it| it.remote_profile_did()));
        let mut same = known.filter(|did| home_people_contact_id(did) == contact_id);
        same.next().map(str::to_string)
    }) {
        Ok(Some(remote_did)) => remote_did,
        Ok(None) => {
            return room_service_error_response(anyhow::anyhow!("people contact not found"))
        }
        Err(err) => return room_service_error_response(err),
    };
    // Removal is signed and bilateral: the service mints the pair-scoped
    // revocation and the store records it durably in one step. The peer's
    // side learns through the sync loop; ours is removed as of this response.
    if let Err(err) = service
        .remove_contact(&authority.store, &authority.profile, &remote_did, now_ts())
        .await
    {
        return room_service_error_response(err);
    }
    if let Err(err) =
        register_configured_contact_sync_for_context(&service, &context, &authority, now_ts())
    {
        return room_service_error_response(err);
    }
    if let Err(err) =
        service.wake_registered_sync(authority.store.as_ref(), &authority.profile, now_ts())
    {
        return room_service_error_response(err);
    }
    Json(serde_json::json!({
        "schema": "elastos.people.contact-remove/v1",
        "contact_id": contact_id,
        "scope": "profile_contact",
        "message": "Removed contact from People."
    }))
    .into_response()
}

pub(super) async fn people_contact_request_create(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Json(body): Json<PeopleContactRequestCreate>,
) -> Response {
    match people_page_context(&state, &headers) {
        Ok(context) => people_contact_request_for(&state, context, &body.profile_id).await,
        Err(err) => home_error_response(err),
    }
}

pub(super) async fn people_contact_request_for(
    state: &GatewayState,
    context: HomeLaunchTokenContext,
    profile_id: &str,
) -> Response {
    let (service, authority) = match people_contact_authority(state, &context).await {
        Ok(ready) => ready,
        Err(response) => return response,
    };
    let recipient = profile_id.trim().to_string();
    let community_names = community_member_names_or_none(state).await;
    send_profile_contact_request_response(
        &service,
        state,
        &community_names,
        &context,
        &authority,
        &recipient,
    )
    .await
}

pub(super) async fn people_contact_look(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Json(body): Json<PeopleContactRequestCreate>,
) -> Response {
    match people_page_context(&state, &headers) {
        Ok(context) => people_contact_look_for(&state, &context, &body.profile_id).await,
        Err(err) => home_error_response(err),
    }
}

/// Who a DID belongs to, as far as this Home knows, before a request is sent:
/// `{status, message}`. It meets the checks and refusals of a request by DID,
/// writes nothing about that DID and tells nobody of it. `status` is `new`
/// when a request may go out, else as in `contact_request_answer`. The end of
/// the DID is there to compare, because anyone can call themselves by any name.
pub(super) async fn people_contact_look_for(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
    profile_id: &str,
) -> Response {
    let (service, authority) = match people_contact_authority(state, context).await {
        Ok(ready) => ready,
        Err(response) => return response,
    };
    let did = profile_id.trim();
    let community_names = community_member_names_or_none(state).await;
    let now = now_ts();
    let found = service
        .look_up_profile_contact(
            authority.store.as_ref(),
            did,
            &seen_device_dids(state, now),
            &authority.profile,
            now,
        )
        .await;
    let name = authority
        .store
        .read_only_snapshot()
        .and_then(|read| read.display_name_for(did, now));
    let (found, name) = match found.and_then(|found| Ok((found, name?))) {
        Ok(known) => known,
        Err(err) => return room_service_error_response(err),
    };
    let name = name.or_else(|| community_names.get(did).cloned());
    use crate::collaboration_discovery_runtime::ProfileContactRequestOutcome as Outcome;
    let message = match (&found, name) {
        (Some(Outcome::AlreadyRequested), Some(name)) => {
            format!("You already sent {name} a request.")
        }
        (Some(Outcome::AlreadyRequested), None) => "You already sent them a request.".to_string(),
        (Some(outcome), name) => return contact_request_answer(outcome, name.as_deref()),
        (None, name) => {
            let end = &did[did.len() - 6..];
            let who = match name {
                Some(name) => format!("This is {name}."),
                None => "Your Home does not know this person yet.".to_string(),
            };
            format!("{who} Their ID ends in {end}. If that is right, send the request.")
        }
    };
    let status = found.map_or("new", |outcome| outcome.status());
    Json(serde_json::json!({ "status": status, "message": message })).into_response()
}

/// What contacts by DID need on this Home, for the person who asks from People.
async fn people_contact_authority(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
) -> Result<
    (
        crate::collaboration_discovery_runtime::CollaborationDiscoveryService,
        ConfiguredContactAuthority,
    ),
    Response,
> {
    let Some(service) = state.collaboration_discovery_service.clone() else {
        return Err((
            StatusCode::CONFLICT,
            "Contacts are unavailable on this Home.",
        )
            .into_response());
    };
    let data_dir = state.data_dir.clone();
    let authority = match tokio::task::spawn_blocking({
        let context = context.clone();
        let service = service.clone();
        move || load_configured_contact_authority_for_context(&data_dir, &context, Some(&service))
    })
    .await
    {
        Ok(Ok(Some(authority))) => authority,
        Ok(Ok(None)) => {
            return Err(room_service_error_response(profile_required_error(
                PROFILE_REQUIRED_PEOPLE_CONTACTS_MESSAGE,
            )))
        }
        Ok(Err(err)) => return Err(room_service_error_response(err)),
        Err(err) => return Err(room_service_join_error_response(err)),
    };
    Ok((service, authority))
}

/// Community names for presentation only: an unreadable source leaves the
/// name unknown and never blocks the action.
pub(super) async fn community_member_names_or_none(
    state: &GatewayState,
) -> std::collections::HashMap<String, String> {
    match super::gateway_room::community_member_names(state, now_ts()).await {
        Ok(names) => names,
        Err(err) => {
            tracing::warn!(error = %format!("{err:#}"), "Community names are unavailable");
            std::collections::HashMap::new()
        }
    }
}

/// The device DIDs this Home knows from Community. The device check only adds a
/// refusal; an unreadable Community store must not block a request by DID.
fn seen_device_dids(state: &GatewayState, now: u64) -> Vec<String> {
    let mut seen = Vec::new();
    if let Some(port) = state.collaboration_presence_product_port.as_ref() {
        match port.seen_device_dids(now) {
            Ok(dids) => seen.extend(dids),
            Err(err) => {
                tracing::warn!(error = %format!("{err:#}"), "contact request could not read Community presence")
            }
        }
    }
    if let Some(port) = state.collaboration_chat_product_port.as_ref() {
        match port.community_device_dids(now) {
            Ok(dids) => seen.extend(dids),
            Err(err) => {
                tracing::warn!(error = %format!("{err:#}"), "contact request could not read Community posts")
            }
        }
    }
    seen
}

/// Queues a request by Profile DID and answers with `contact_request_answer`.
/// A refusal is a 400 or 409 whose body is the refusal's text, and never
/// echoes the DID. The device DIDs this Home knows from Community, presence
/// and signed posts, are refused like a contact's device DID.
pub(super) async fn send_profile_contact_request_response(
    service: &crate::collaboration_discovery_runtime::CollaborationDiscoveryService,
    state: &GatewayState,
    community_names: &std::collections::HashMap<String, String>,
    context: &HomeLaunchTokenContext,
    authority: &ConfiguredContactAuthority,
    recipient_profile_did: &str,
) -> Response {
    let now = now_ts();
    let seen_device_dids = seen_device_dids(state, now);
    // A Community node that refuses requests by DID is known before anything
    // is queued, so the first request is refused like the later ones.
    service
        .check_profile_relay_support(authority.store.as_ref(), &authority.profile, now)
        .await;
    let outcome = match service
        .send_profile_contact_request(
            authority.store.as_ref(),
            recipient_profile_did,
            &seen_device_dids,
            &authority.profile,
            now,
        )
        .await
    {
        Ok(outcome) => outcome,
        Err(err) => return room_service_error_response(err),
    };
    if let Err(err) = register_configured_contact_sync_for_context(service, context, authority, now)
        .and_then(|()| {
            service.wake_registered_sync(authority.store.as_ref(), &authority.profile, now)
        })
    {
        return room_service_error_response(err);
    }
    // The signed name this Home holds: its contact store first, then the
    // Community names Chat shows.
    let display_name = if outcome
        == crate::collaboration_discovery_runtime::ProfileContactRequestOutcome::OwnProfile
    {
        Ok(None)
    } else {
        authority
            .store
            .read_only_snapshot()
            .and_then(|read| read.display_name_for(recipient_profile_did, now))
    };
    match display_name {
        Ok(name) => contact_request_answer(
            &outcome,
            name.or_else(|| community_names.get(recipient_profile_did).cloned())
                .as_deref(),
        ),
        Err(err) => room_service_error_response(err),
    }
}

/// The answer to a contact request from People or a Chat card:
/// `{status, message}`. `status` is `requested`, `already_requested`,
/// `already_contact`, `pending_from_them` or `own_profile`; `message` is the
/// text a person sees, naming them by the signed name this Home holds, if any.
pub(super) fn contact_request_answer(
    outcome: &crate::collaboration_discovery_runtime::ProfileContactRequestOutcome,
    display_name: Option<&str>,
) -> Response {
    use crate::collaboration_discovery_runtime::ProfileContactRequestOutcome as Outcome;
    let message = match (outcome, display_name) {
        // A pending request is one fact; who sees it when is not something
        // to act on.
        (Outcome::Requested | Outcome::AlreadyRequested, _) => "Request sent.".to_string(),
        (Outcome::AlreadyContact { .. }, Some(name)) => format!("{name} is already a contact."),
        (Outcome::AlreadyContact { .. }, None) => "They're already a contact.".to_string(),
        (Outcome::PendingFromThem { .. }, Some(name)) => {
            format!("{name} already asked to connect. Open Inbox to answer.")
        }
        (Outcome::PendingFromThem { .. }, None) => {
            "They already asked to connect. Open Inbox to answer.".to_string()
        }
        (Outcome::OwnProfile, _) => "That's your own ID.".to_string(),
    };
    Json(serde_json::json!({
        "status": outcome.status(),
        "message": message,
    }))
    .into_response()
}

fn configured_people_summary_from_contact_store(
    store: &crate::collaboration_contact_store::CollaborationContactStore,
) -> anyhow::Result<HomePeopleSummary> {
    configured_people_summary_from_snapshot(&store.read_only_snapshot()?)
}

fn configured_people_summary_from_snapshot(
    read: &crate::collaboration_contact_store::CollaborationContactReadSnapshot<'_>,
) -> anyhow::Result<HomePeopleSummary> {
    let snapshot = read.snapshot()?;
    let now = now_ts();
    let mut contacts = snapshot
        .contacts()
        .iter()
        .map(|contact| HomePeopleContactSummary {
            contact_id: home_people_contact_id(contact.remote_profile_did()),
            remote_profile_did: Some(contact.remote_profile_did().to_string()),
            added_at: contact.added_at(),
            conversation_id: Some(contact.conversation_id().to_string()),
            display_name: contact.remote_display_name().to_string(),
            handle: contact.remote_handle().map(str::to_string),
            relationship: "connected".to_string(),
            can_message: true,
            device_label: None,
            profile_card: None,
            last_seen_at: None,
            reachable: None,
            delivery_detail: None,
        })
        .collect::<Vec<_>>();
    // The complete People states, each projected from signed truth. Precedence
    // per remote profile: connected, then requested (a fresh chain toward
    // re-adding), then removed, then declined. History stays readable for a
    // removed pair, so its conversation id rides along; nothing else does.
    let mut seen: std::collections::HashSet<String> = snapshot
        .contacts()
        .iter()
        .map(|contact| contact.remote_profile_did().to_string())
        .collect();
    for requested in read.outgoing_pending_requests(now)? {
        if !seen.insert(requested.recipient_profile_did.clone()) {
            continue;
        }
        let frozen =
            frozen_removed_presentation(snapshot.removed(), &requested.recipient_profile_did);
        contacts.push(HomePeopleContactSummary {
            contact_id: home_people_contact_id(&requested.recipient_profile_did),
            remote_profile_did: Some(requested.recipient_profile_did.clone()),
            added_at: requested.created_at,
            conversation_id: None,
            // Empty while this Home holds no signed Profile for them; People
            // then shows the row as Request sent.
            display_name: frozen
                .as_ref()
                .map(|(name, _)| name.clone())
                .unwrap_or_else(|| requested.display_name.unwrap_or_default()),
            handle: match frozen {
                Some((_, handle)) => handle,
                None => requested.handle,
            },
            relationship: "requested".to_string(),
            can_message: false,
            device_label: None,
            profile_card: None,
            last_seen_at: None,
            reachable: None,
            delivery_detail: None,
        });
    }
    for removed in snapshot.removed() {
        if !seen.insert(removed.remote_profile_did().to_string()) {
            continue;
        }
        contacts.push(HomePeopleContactSummary {
            contact_id: home_people_contact_id(removed.remote_profile_did()),
            remote_profile_did: Some(removed.remote_profile_did().to_string()),
            added_at: removed.removed_at(),
            conversation_id: Some(removed.conversation_id().to_string()),
            display_name: removed.display_name().to_string(),
            handle: removed.handle().map(str::to_string),
            relationship: if removed.removed_by_local() {
                "removed".to_string()
            } else {
                "removed_you".to_string()
            },
            can_message: false,
            device_label: None,
            profile_card: None,
            last_seen_at: None,
            reachable: None,
            delivery_detail: None,
        });
    }
    for declined in read.declined_relationships()? {
        if !seen.insert(declined.remote_profile_did.clone()) {
            continue;
        }
        contacts.push(HomePeopleContactSummary {
            contact_id: home_people_contact_id(&declined.remote_profile_did),
            remote_profile_did: Some(declined.remote_profile_did.clone()),
            added_at: declined.occurred_at,
            conversation_id: None,
            display_name: declined.display_name.clone(),
            handle: declined.handle.clone(),
            relationship: "declined".to_string(),
            can_message: false,
            device_label: None,
            profile_card: None,
            last_seen_at: None,
            reachable: None,
            delivery_detail: None,
        });
    }
    Ok(HomePeopleSummary {
        schema: "elastos.people.contacts/v1".to_string(),
        contact_count: contacts.len(),
        contacts,
        service_offer_count: 0,
        service_offers: Vec::new(),
    })
}

pub(super) struct ConfiguredContactAuthority {
    pub(super) profile:
        crate::collaboration_profile_authority::VerifiedCollaborationProfileDocument,
    pub(super) store: std::sync::Arc<crate::collaboration_contact_store::CollaborationContactStore>,
}

/// Profile DID to (`contact` | `requested` | `pending`, direct conversation)
/// from this principal's signed contact store, over both request kinds. A
/// removed or declined pair is absent like a stranger, because a new request
/// may be sent to it; a store that cannot be read yields none.
pub(super) type ContactRelationships =
    std::collections::HashMap<String, (&'static str, Option<String>)>;

pub(super) fn contact_relationships(
    store: &crate::collaboration_contact_store::CollaborationContactReadSnapshot<'_>,
    now: u64,
) -> ContactRelationships {
    use crate::collaboration_contact_store::CollaborationContactRelationship as Relationship;
    let Ok(relationships) = store.relationships(now) else {
        return ContactRelationships::new();
    };
    relationships
        .into_iter()
        .filter_map(|(profile_did, relationship)| {
            let conversation_id = match &relationship {
                Relationship::Contact { conversation_id } => Some(conversation_id.clone()),
                Relationship::PendingFromThem { .. } | Relationship::Requested => None,
                Relationship::None
                | Relationship::OwnProfile
                | Relationship::Removed { .. }
                | Relationship::Declined => return None,
            };
            Some((profile_did, (relationship.as_str(), conversation_id)))
        })
        .collect()
}

/// Adds this principal's durable pending contact requests to one Home/Inbox
/// read response. The contact store remains the only persistent truth.
pub(super) fn apply_contact_request_notification_projection(
    data_dir: &std::path::Path,
    contact_authority: Option<&ConfiguredContactAuthority>,
    community: Option<&crate::collaboration_product::CollaborationChatProductPort>,
    admin: bool,
    notifications: &mut HomeNotificationsSummary,
) -> anyhow::Result<()> {
    let read = contacts_to_open_home(contact_authority);
    apply_contact_request_notification_projection_from_snapshot(
        data_dir,
        contact_authority,
        read.as_ref(),
        community,
        admin,
        notifications,
    )
}

fn apply_contact_request_notification_projection_from_snapshot(
    data_dir: &std::path::Path,
    contact_authority: Option<&ConfiguredContactAuthority>,
    read: Option<&crate::collaboration_contact_store::CollaborationContactReadSnapshot<'_>>,
    community: Option<&crate::collaboration_product::CollaborationChatProductPort>,
    admin: bool,
    notifications: &mut HomeNotificationsSummary,
) -> anyhow::Result<()> {
    let contact_store = match (contact_authority, read) {
        (Some(authority), Some(read)) if std::ptr::eq(authority.store.as_ref(), read.store()) => {
            Some(read.store())
        }
        // Without a readable contact list no request is shown; messages are.
        (Some(authority), None) => Some(authority.store.as_ref()),
        (None, None) => None,
        _ => anyhow::bail!("Home notification snapshot does not match its contact authority"),
    };
    let pending = match read {
        Some(read) => {
            let removed = read.snapshot()?.removed().to_vec();
            read.pending_incoming_requests(now_ts())?
                .iter()
                .map(|request| {
                    let frozen =
                        frozen_removed_presentation(&removed, request.requester_profile_did());
                    crate::notifications::PendingContactRequestNotification {
                        request_hash: request.request_hash().to_string(),
                        display_name: frozen
                            .as_ref()
                            .map(|(name, _)| name.clone())
                            .unwrap_or_else(|| request.display_name().to_string()),
                        handle: match frozen {
                            Some((_, handle)) => handle,
                            None => request.handle().map(ToOwned::to_owned),
                        },
                        created_at: request.created_at(),
                        expires_at: request.expires_at(),
                    }
                })
                .collect::<Vec<_>>()
        }
        None => Vec::new(),
    };
    // Notifications or Chat history that cannot be read count as none here, so
    // that Home and its Inbox still open. The file is named and left as it is.
    let mut summary = (|| {
        let mut summary = crate::notifications::load_summary_for(data_dir, None, admin)?;
        if let Some(store) = contact_store {
            crate::notifications::project_direct_message_notifications(
                &mut summary,
                data_dir,
                store.local_profile_did(),
            )?;
        }
        if let Some(authority) = contact_authority {
            if let Some(port) = community {
                let unread = port.community_unread(data_dir, &authority.profile, now_ts());
                if let Err(error) = unread {
                    tracing::warn!("Home opens without new Community messages: {error:#}");
                }
            }
            crate::notifications::project_community_message_notifications(
                &mut summary,
                data_dir,
                authority.profile.document().profile_did.as_str(),
            )?;
        }
        anyhow::Ok(summary)
    })()
    .unwrap_or_else(|error| {
        tracing::warn!("Home opens without its notifications: {error:#}");
        Default::default()
    });
    crate::notifications::project_contact_request_notifications(&mut summary, &pending);
    *notifications = home_notifications_summary(summary);
    Ok(())
}

pub(super) fn load_configured_contact_authority_for_context(
    data_dir: &std::path::Path,
    context: &HomeLaunchTokenContext,
    discovery_service: Option<
        &crate::collaboration_discovery_runtime::CollaborationDiscoveryService,
    >,
) -> anyhow::Result<Option<ConfiguredContactAuthority>> {
    let Some(discovery_service) = discovery_service else {
        return Ok(None);
    };
    let Some(profile) = load_profile_authority_for_context(data_dir, context)? else {
        return Ok(None);
    };
    configured_contact_authority_from_profile(data_dir, context, discovery_service, profile)
        .map(Some)
}
/// The person's Profile for what Home shows or opens. One that cannot be read
/// counts as none there, so that Home, its Inbox and every app still open. An
/// action that needs the Profile reads it itself, and is refused.
pub(super) fn profile_to_open_home(
    data_dir: &std::path::Path,
    context: &HomeLaunchTokenContext,
) -> Option<crate::collaboration_profile_authority::VerifiedCollaborationProfileDocument> {
    load_profile_authority_for_context(data_dir, context).unwrap_or_else(|error| {
        tracing::warn!("Home opens without this person's Profile: {error:#}");
        None
    })
}

/// [`load_configured_contact_authority_for_context`] for what Home shows or
/// opens, by the rule of [`profile_to_open_home`].
pub(super) fn contact_authority_to_open_home(
    data_dir: &std::path::Path,
    context: &HomeLaunchTokenContext,
    discovery_service: Option<
        &crate::collaboration_discovery_runtime::CollaborationDiscoveryService,
    >,
) -> anyhow::Result<Option<ConfiguredContactAuthority>> {
    let Some(service) = discovery_service else {
        return Ok(None);
    };
    profile_to_open_home(data_dir, context)
        .map(|profile| {
            configured_contact_authority_from_profile(data_dir, context, service, profile)
        })
        .transpose()
}

/// The contact list for what Home and its Inbox show, by the rule of
/// [`profile_to_open_home`].
fn contacts_to_open_home(
    contact_authority: Option<&ConfiguredContactAuthority>,
) -> Option<crate::collaboration_contact_store::CollaborationContactReadSnapshot<'_>> {
    contact_authority?
        .store
        .read_only_snapshot()
        .inspect_err(|error| tracing::warn!("Home opens without this person's contacts: {error:#}"))
        .ok()
}

pub(super) fn configured_contact_authority_from_profile(
    data_dir: &std::path::Path,
    context: &HomeLaunchTokenContext,
    discovery_service: &crate::collaboration_discovery_runtime::CollaborationDiscoveryService,
    profile: crate::collaboration_profile_authority::VerifiedCollaborationProfileDocument,
) -> anyhow::Result<ConfiguredContactAuthority> {
    let local_device_did = crate::collaboration_profile_authority::load_existing_device_did(
        data_dir,
    )?
    .ok_or_else(|| anyhow::anyhow!("existing local device DID required for configured contacts"))?;
    let store = std::sync::Arc::new(
        crate::collaboration_contact_store::CollaborationContactStore::new(
            data_dir,
            &home_browser_principal_id(context),
            &home_browser_localhost_root(context),
            discovery_service.network_profile(),
            &profile,
            &local_device_did,
        )?,
    );
    Ok(ConfiguredContactAuthority { profile, store })
}

pub(super) fn load_profile_authority_for_context(
    data_dir: &std::path::Path,
    context: &HomeLaunchTokenContext,
) -> anyhow::Result<
    Option<crate::collaboration_profile_authority::VerifiedCollaborationProfileDocument>,
> {
    crate::collaboration_profile_authority::load_profile_authority(
        data_dir,
        &home_browser_principal_id(context),
        &home_browser_localhost_root(context),
    )
}

pub(super) fn register_configured_contact_sync_for_context(
    discovery_service: &crate::collaboration_discovery_runtime::CollaborationDiscoveryService,
    context: &HomeLaunchTokenContext,
    authority: &ConfiguredContactAuthority,
    now: u64,
) -> anyhow::Result<()> {
    discovery_service.register_sync_context(
        authority.store.clone(),
        authority.profile.clone(),
        context.session_id(),
        context.proof_binding_id(),
        context.grant_id(),
        now,
    )
}

async fn configured_people_discovery_action<F, Fut>(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
    require_configured: bool,
    action: F,
) -> Result<HomePeopleDiscoverySummary, Response>
where
    F: FnOnce(
        crate::collaboration_discovery_runtime::CollaborationDiscoveryService,
        ConfiguredContactAuthority,
        u64,
    ) -> Fut,
    Fut: Future<
        Output = anyhow::Result<
            crate::collaboration_discovery_runtime::CollaborationDiscoveryStatus,
        >,
    >,
{
    let presentation = match authenticated_presence_presentation_for_context(state, context) {
        Ok(presentation) => presentation,
        Err(HomePresenceAuthenticationError::Denied) => {
            return Err((StatusCode::FORBIDDEN, "Public isn’t allowed here.").into_response());
        }
        Err(HomePresenceAuthenticationError::ProfileRequired) => {
            return Err((StatusCode::CONFLICT, PROFILE_REQUIRED_DISCOVERY_MESSAGE).into_response());
        }
        Err(HomePresenceAuthenticationError::Internal) => {
            return Err((
                StatusCode::INTERNAL_SERVER_ERROR,
                "Public isn’t available right now.",
            )
                .into_response());
        }
    };
    let now = now_ts();
    let Some(service) = state.collaboration_discovery_service.clone() else {
        if require_configured {
            return Err((
                StatusCode::BAD_REQUEST,
                "Public isn’t available on this Home.",
            )
                .into_response());
        }
        return Ok(unconfigured_people_discovery_summary());
    };
    let authority = match load_configured_contact_authority_for_context(
        &state.data_dir,
        context,
        Some(&service),
    ) {
        Ok(Some(authority)) => authority,
        Ok(None) => {
            return Err((StatusCode::CONFLICT, PROFILE_REQUIRED_DISCOVERY_MESSAGE).into_response())
        }
        Err(err) => return Err(home_error_response(err)),
    };
    if authority.profile.document().profile_did != presentation.profile.document().profile_did {
        return Err(home_error_response(anyhow::anyhow!(
            "configured contact profile does not match the authenticated presence profile"
        )));
    }
    if let Err(err) =
        register_configured_contact_sync_for_context(&service, context, &authority, now)
    {
        return Err(home_error_response(err));
    }
    let store = Arc::clone(&authority.store);
    let status = action(service, authority, now).await.map_err(|err| {
        // A refused request says why, as it does when it is sent by DID.
        if err.is::<crate::collaboration_discovery_runtime::ProfileContactRequestRefusal>() {
            return room_service_error_response(err);
        }
        home_error_response(err)
    })?;
    let snapshot = store.read_only_snapshot().map_err(home_error_response)?;
    let contact_snapshot = snapshot.snapshot().map_err(home_error_response)?;
    Ok(configured_people_discovery_summary(
        &status,
        &contact_relationships(&snapshot, now),
        contact_snapshot.removed(),
        now,
    ))
}

pub(super) fn frozen_removed_presentation(
    removed: &[crate::collaboration_contact_store::CollaborationRemovedContact],
    profile_did: &str,
) -> Option<(String, Option<String>)> {
    removed
        .iter()
        .find(|contact| contact.remote_profile_did() == profile_did)
        .map(|contact| {
            (
                contact.display_name().to_string(),
                contact.handle().map(str::to_string),
            )
        })
}

/// Each visible person carries their relationship (`visible` when there is
/// none yet), so People offers Add contact only to people it can add.
fn configured_people_discovery_summary(
    status: &crate::collaboration_discovery_runtime::CollaborationDiscoveryStatus,
    relationships: &ContactRelationships,
    removed: &[crate::collaboration_contact_store::CollaborationRemovedContact],
    now: u64,
) -> HomePeopleDiscoverySummary {
    let discovered_peers = status
        .visible_people()
        .iter()
        .map(|person| {
            let frozen = frozen_removed_presentation(removed, person.profile_did());
            HomePeopleDiscoveryPeerSummary {
                advertisement_id: person.advertisement_id().to_string(),
                display_name: frozen
                    .as_ref()
                    .map(|(name, _)| name.clone())
                    .unwrap_or_else(|| person.display_name().to_string()),
                handle: match frozen {
                    Some((_, handle)) => handle,
                    None => person.handle().map(str::to_string),
                },
                last_seen_at: person.last_seen_at(),
                status: relationships
                    .get(person.profile_did())
                    .map_or("visible", |(relationship, _)| *relationship),
            }
        })
        .collect::<Vec<_>>();
    let request_count = status.incoming_requests().len();
    let expires_at = status.expires_at();
    let remaining_seconds = expires_at.map(|value| value.saturating_sub(now));
    let remote_visibility_may_remain_until = status
        .remote_visibility_may_remain_until()
        .filter(|deadline| *deadline > now);
    let remote_visibility_remaining_seconds =
        remote_visibility_may_remain_until.map(|deadline| deadline.saturating_sub(now));
    let (status_code, status_message) = if status.community_paused() {
        (
            "community_left",
            crate::collaboration_release_network::COMMUNITY_LEFT_DETAIL.to_string(),
        )
    } else if !status.enabled() && remote_visibility_may_remain_until.is_some() {
        // The last listing outlives the switch until it expires; no countdown,
        // since the person cannot act on the seconds.
        (
            "off_pending_expiry",
            "Public is off. You may stay listed for a few minutes.".to_string(),
        )
    } else if !status.enabled() {
        ("off", "Public is off.".to_string())
    } else if status.connecting() {
        ("connecting", "Public is on.".to_string())
    } else if status.available() {
        // The listing lasts ten minutes and renews while a signed-in session
        // keeps this Profile's sync registered, so it reads as plain on.
        ("visible", "Public is on.".to_string())
    } else {
        (
            "relay_unavailable",
            "Public isn’t working right now. Your Home will try again.".to_string(),
        )
    };
    HomePeopleDiscoverySummary {
        schema: HOME_PEOPLE_DISCOVERY_SCHEMA,
        configured: true,
        enabled: status.enabled(),
        expires_at,
        remaining_seconds,
        remote_visibility_may_remain_until,
        remote_visibility_remaining_seconds,
        status: status_code.to_string(),
        status_message,
        discovered_count: discovered_peers.len(),
        discovered_peers,
        request_count,
    }
}

fn unconfigured_people_discovery_summary() -> HomePeopleDiscoverySummary {
    HomePeopleDiscoverySummary {
        schema: HOME_PEOPLE_DISCOVERY_SCHEMA,
        configured: false,
        enabled: false,
        expires_at: None,
        remaining_seconds: None,
        remote_visibility_may_remain_until: None,
        remote_visibility_remaining_seconds: None,
        status: "unconfigured".to_string(),
        status_message: "Public isn’t available on this Home.".to_string(),
        discovered_count: 0,
        discovered_peers: Vec::new(),
        request_count: 0,
    }
}

#[derive(Deserialize)]
pub(super) struct HomeFrameQuery {
    app: Option<String>,
    after: Option<u64>,
}

pub(super) async fn home_v2_frame(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Query(query): Query<HomeFrameQuery>,
) -> Response {
    // A signed-in Guest reads the frame of
    // the principal on this token. The route does not substitute another
    // principal from the query. A proof binding that does not load is refused.
    let reader = || {
        let (context, token) = gateway_home_token::require_frame_launch(&state.data_dir, &headers)
            .map_err(|err| Box::new(home_error_response(err)))?;
        match home_frame_binding_refusal(&state.data_dir, &context) {
            Some(reason) => Err(Box::new((StatusCode::FORBIDDEN, reason).into_response())),
            None => Ok((context, token)),
        }
    };
    let (context, token) = match reader() {
        Ok(reader) => reader,
        Err(refusal) => return *refusal,
    };
    let app = query.app.unwrap_or_default();
    #[cfg(unix)]
    super::super::home_door::looked_at(&state.data_dir, context.principal_id(), &app);
    let frame = if app.is_empty() || app.len() > 128 {
        HomeFrame::default()
    } else {
        managed_frame(&state.data_dir, &context, &token, &app, query.after).await
    };
    if !frame.nodes.is_empty() {
        super::gateway_home_runtime::picture_ready(&state.data_dir, &app);
    }
    // A read can wait for the app and does not hear of a sign-out meanwhile, so
    // the same gate is asked again. Whoever signed out or was removed gets none,
    // not even the empty answer of a wait that ran out.
    if let Err(refusal) = reader() {
        return *refusal;
    }
    (
        [(axum::http::header::CACHE_CONTROL, "no-store")],
        Json(frame),
    )
        .into_response()
}

pub(super) async fn home_v2_frame_press(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Json(press): Json<crate::api::routes::ResidentFramePress>,
) -> Response {
    forward_frame_input(
        &state,
        &headers,
        async { Ok::<_, StatusCode>(press) },
        "press",
    )
    .await
}

pub(super) async fn home_v2_frame_picker(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    request: axum::extract::Request,
) -> Response {
    forward_frame_input(
        &state,
        &headers,
        crate::api::routes::ResidentFramePicker::parse(request),
        "picker",
    )
    .await
}

pub(super) async fn home_v2_frame_submit(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    forward_frame_input(
        &state,
        &headers,
        async { crate::api::routes::ResidentFrameSubmit::parse(&body) },
        "submit",
    )
    .await
}

pub(super) async fn home_v2_frame_change(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    forward_frame_input(
        &state,
        &headers,
        async { crate::api::routes::ResidentFrameChange::parse(&body) },
        "change",
    )
    .await
}

async fn forward_frame_input<T: serde::Serialize, E: IntoResponse>(
    state: &GatewayState,
    headers: &HeaderMap,
    input: impl Future<Output = Result<T, E>>,
    kind: &str,
) -> Response {
    let (context, token) = match gateway_home_token::require_frame_launch(&state.data_dir, headers)
    {
        Ok(context) => context,
        Err(err) => return home_error_response(err),
    };
    if let Some(reason) = home_frame_binding_refusal(&state.data_dir, &context) {
        return (StatusCode::FORBIDDEN, reason).into_response();
    }
    // Poll the body only after verifying the Home token and its proof binding.
    let input = match input.await {
        Ok(input) => input,
        Err(refusal) => return refusal.into_response(),
    };
    let named = serde_json::to_value(&input).unwrap_or_default();
    let sent = send_frame_input(state, &context, &token, &input, kind);
    match (kind, named["app"].as_str(), named["action"].as_str()) {
        ("press", Some(app), Some(action)) => {
            noting_extraction(&state.data_dir, &context, app, action, sent).await
        }
        _ => sent.await,
    }
}

async fn send_frame_input(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
    token: &str,
    input: &impl serde::Serialize,
    kind: &str,
) -> Response {
    let unavailable = || {
        (
            StatusCode::SERVICE_UNAVAILABLE,
            "the app Runtime is unavailable",
        )
            .into_response()
    };
    let Some(coords) = frame_coords(&state.data_dir) else {
        return unavailable();
    };
    let Some((client, shell)) =
        frame_shell(&coords.api_url, &coords.attach_secret, context, token).await
    else {
        return unavailable();
    };
    // Only reads renew and retry. A lost input reply can follow a delivered event.
    let Ok(response) = client
        .post(format!(
            "{}/api/residents/frame/{kind}",
            coords.api_url.trim_end_matches('/')
        ))
        .bearer_auth(shell)
        .header(
            crate::api::routes::PICKER_SESSION_HEADER,
            context.session_id(),
        )
        .json(input)
        .send()
        .await
    else {
        return unavailable();
    };
    let status = response.status();
    if status == StatusCode::OK {
        if kind == "picker" {
            let bytes = frame_bytes(response).await;
            return match serde_json::from_slice::<serde_json::Value>(&bytes) {
                Ok(value) => Json(value).into_response(),
                Err(_) => unavailable(),
            };
        }
        let key = match kind {
            "submit" => "submitted",
            "change" => "changed",
            _ => "pressed",
        };
        return Json(serde_json::json!({ key: true })).into_response();
    }
    if status == StatusCode::UNAUTHORIZED {
        drop_frame_shell(
            &coords.api_url,
            &coords.attach_secret,
            context.principal_id(),
        )
        .await;
    }
    (status, frame_bytes(response).await).into_response()
}

/// Home submits a press as its verified principal through an attach shell.
/// A signed-in Guest presses that same principal's frame. Only a refused
/// session is retried: a lost answer can follow a consumed press.
pub(super) async fn home_v2_press(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    request: axum::extract::Request,
) -> Response {
    let (context, token) = match gateway_home_token::require_frame_launch(&state.data_dir, &headers)
    {
        Ok(context) => context,
        Err(err) => return home_error_response(err),
    };
    // A loaded Guest presses their own frame. An unreadable proof binding
    // is refused before the body, as a missing token is.
    if let Some(reason) = home_frame_binding_refusal(&state.data_dir, &context) {
        return (StatusCode::FORBIDDEN, reason).into_response();
    }
    let request = match crate::api::routes::read_press_request(request).await {
        Ok(request) => request,
        Err(response) => return response,
    };
    if request.app.is_empty() || request.app.len() > 128 {
        return (StatusCode::BAD_REQUEST, "invalid app").into_response();
    }
    let pressed = forward_press(&state, &context, &token, &request);
    let (app, action) = (&request.app, &request.action);
    noting_extraction(&state.data_dir, &context, app, action, pressed).await
}

/// A press that confirms on Home's page that Archive may copy files out. Home
/// notes it before the app hears of it, and forgets it when the app did not.
pub(in crate::api) async fn noting_extraction(
    data_dir: &std::path::Path,
    context: &HomeLaunchTokenContext,
    app: &str,
    action: &str,
    pressed: impl Future<Output = Response>,
) -> Response {
    #[cfg(unix)]
    {
        use super::super::home_door::with_archives;
        use super::super::opened_archives::EXTRACT_ACTION;
        let archives = with_archives(data_dir, |archives| archives.is_archive(app));
        if action == EXTRACT_ACTION && archives == Some(true) {
            let person = context.principal_id();
            with_archives(data_dir, |archives| archives.confirm(person));
            let response = pressed.await;
            if !response.status().is_success() {
                with_archives(data_dir, |archives| archives.take_back(person));
            }
            return response;
        }
    }
    #[cfg(not(unix))]
    let _ = (data_dir, context, app, action);
    pressed.await
}

async fn forward_press(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
    token: &str,
    request: &crate::api::routes::ResidentPressRequest,
) -> Response {
    let Some(coords) = frame_coords(&state.data_dir) else {
        return (StatusCode::BAD_GATEWAY, "Runtime is unavailable").into_response();
    };
    for attempt in 0..2 {
        let Some((client, shell)) =
            frame_shell(&coords.api_url, &coords.attach_secret, context, token).await
        else {
            return (StatusCode::BAD_GATEWAY, "Runtime is unavailable").into_response();
        };
        let Ok(response) = client
            .post(format!(
                "{}/api/residents/press",
                coords.api_url.trim_end_matches('/')
            ))
            .header(AUTHORIZATION, format!("Bearer {shell}"))
            .json(request)
            .send()
            .await
        else {
            return (StatusCode::BAD_GATEWAY, "Runtime is unavailable").into_response();
        };
        let status = response.status();
        if status == StatusCode::UNAUTHORIZED {
            drop_frame_shell(
                &coords.api_url,
                &coords.attach_secret,
                context.principal_id(),
            )
            .await;
            if attempt == 0 {
                continue;
            }
        }
        return (status, frame_bytes(response).await).into_response();
    }
    (StatusCode::BAD_GATEWAY, "Runtime is unavailable").into_response()
}

/// A token with no proof binding is the device owner. Every other verified
/// token carries a binding for the same principal in the Home launch auth store. On a
/// child Runtime that store is the parent named by
/// `ELASTOS_HOME_LAUNCH_TRUSTED_AUTH_DATA_DIR`. An unreadable binding and a
/// binding for another principal are different refusals.
pub(super) fn home_frame_binding_refusal(
    data_dir: &std::path::Path,
    context: &HomeLaunchTokenContext,
) -> Option<&'static str> {
    let id = context.proof_binding_id()?;
    let auth_dir = home_launch_auth_data_dir(data_dir);
    match crate::auth::load_principal_for_proof_binding(&auth_dir, id) {
        Ok(record) if record.principal_id == context.principal_id() => None,
        Ok(_) => Some("mismatched proof binding"),
        Err(_) => Some("unreadable proof binding"),
    }
}

type FrameFlight = (tokio::sync::Notify, Mutex<Option<Option<String>>>);
type FlightMap = Mutex<Vec<(String, Arc<FrameFlight>)>>;

struct FrameSlot {
    client: reqwest::Client,
    shells: Vec<(String, String)>,
    /// Each cached shell's key with every sign-in session it was handed to.
    served: Vec<(String, String)>,
    /// The latest sessions an auth commit ended. A mint or a cache hit that
    /// raced that commit finds its session here and is not cached.
    ended: std::collections::VecDeque<String>,
    prefix: String,
}

/// Sessions one cached shell may be handed to before it is minted afresh.
const FRAME_SHELL_SESSIONS_CAP: usize = 64;
/// Ended sessions kept to catch a mint that raced their end.
const FRAME_SHELL_ENDED_CAP: usize = 256;

impl FrameSlot {
    /// Records that `session` holds the cached shell under `key`. A shell
    /// handed to a session that already ended, or to the cap of sessions,
    /// leaves the cache instead, so no cached shell is held by a session the
    /// commit hook cannot see.
    fn served_to(&mut self, key: &str, session: &str) {
        if !self.shells.iter().any(|(saved, _)| saved == key) {
            return;
        }
        let held = self.served.iter().filter(|(saved, _)| saved == key);
        if held.clone().any(|(_, served)| served == session) {
            return;
        }
        if held.count() >= FRAME_SHELL_SESSIONS_CAP || self.ended.iter().any(|s| s == session) {
            self.shells.retain(|(saved, _)| saved != key);
            self.forget_dropped();
            return;
        }
        self.served.push((key.to_string(), session.to_string()));
    }

    /// Forgets the sessions of shells no longer cached.
    fn forget_dropped(&mut self) {
        let shells = &self.shells;
        self.served
            .retain(|(key, _)| shells.iter().any(|(saved, _)| saved == key));
    }
}

#[cfg(test)]
static FRAME_FLIGHT_WAITS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Never held across an await, so an auth commit can drop shells synchronously.
fn frame_slot() -> &'static Mutex<FrameSlot> {
    static SLOT: OnceLock<Mutex<FrameSlot>> = OnceLock::new();
    SLOT.get_or_init(|| {
        Mutex::new(FrameSlot {
            client: crate::tls_provider::reqwest_loopback_client_builder()
                .timeout(elastos_compute::providers::V2_FRAME_ROUTE_DEADLINE)
                .build()
                .expect("local frame client"),
            shells: Vec::new(),
            served: Vec::new(),
            ended: std::collections::VecDeque::new(),
            prefix: String::new(),
        })
    })
}

fn frame_flights() -> &'static FlightMap {
    static FLIGHTS: OnceLock<FlightMap> = OnceLock::new();
    FLIGHTS.get_or_init(|| Mutex::new(Vec::new()))
}

struct FlightGuard {
    flight: Arc<FrameFlight>,
}

impl Drop for FlightGuard {
    fn drop(&mut self) {
        let mut flights = frame_flights().lock().expect("flights");
        let before = flights.len();
        // This flight only: a later flight for the same key stays.
        flights.retain(|(_, flight)| !Arc::ptr_eq(flight, &self.flight));
        if flights.len() != before {
            self.flight.0.notify_waiters();
        }
    }
}

fn frame_runtime_prefix(api_url: &str, secret: &str) -> String {
    format!("{}\n{secret}\n", api_url.trim_end_matches('/'))
}

fn frame_key(api_url: &str, secret: &str, principal: &str) -> String {
    format!("{}{principal}", frame_runtime_prefix(api_url, secret))
}

#[derive(Deserialize)]
struct FrameAttachResponse {
    token: String,
}

pub(super) fn frame_attach_body(attach_secret: &str, home_token: &str) -> serde_json::Value {
    serde_json::json!({
        "secret": attach_secret,
        "scope": "shell",
        "home_token": home_token,
    })
}

/// Mints one shell for the principal on this verified launch. A caller of
/// this function cannot name a different principal.
async fn home_attach_frame_shell(
    client: &reqwest::Client,
    api_url: &str,
    attach_secret: &str,
    home_token: &str,
) -> anyhow::Result<String> {
    Ok(client
        .post(format!("{}/api/auth/attach", api_url))
        .json(&frame_attach_body(attach_secret, home_token))
        .send()
        .await?
        .error_for_status()?
        .json::<FrameAttachResponse>()
        .await?
        .token)
}

enum FrameLookup {
    Cached(reqwest::Client, String),
    InFlight(reqwest::Client, Arc<FrameFlight>),
    Mint(reqwest::Client, FlightGuard),
}

/// The cached shell, the mint already in flight, or a new flight to mint. The
/// frame slot lock stays inside this synchronous step.
fn frame_lookup(prefix: &str, key: &str, session: &str) -> FrameLookup {
    let mut slot = frame_slot().lock().expect("frame shells");
    if slot.prefix != prefix {
        slot.shells.clear();
        slot.served.clear();
        slot.prefix = prefix.to_string();
        for (_, flight) in std::mem::take(&mut *frame_flights().lock().expect("flights")) {
            flight.0.notify_waiters();
        }
    }
    let client = slot.client.clone();
    if let Some(token) = slot
        .shells
        .iter()
        .find(|(saved, _)| saved == key)
        .map(|(_, token)| token.clone())
    {
        slot.served_to(key, session);
        return FrameLookup::Cached(client, token);
    }
    let mut flights = frame_flights().lock().expect("flights");
    if let Some((_, flight)) = flights.iter().find(|(saved, _)| saved == key) {
        return FrameLookup::InFlight(client, Arc::clone(flight));
    }
    let flight = Arc::new((tokio::sync::Notify::new(), Mutex::new(None)));
    flights.push((key.to_string(), Arc::clone(&flight)));
    FrameLookup::Mint(client, FlightGuard { flight })
}

async fn frame_shell(
    api_url: &str,
    secret: &str,
    context: &HomeLaunchTokenContext,
    home_token: &str,
) -> Option<(reqwest::Client, String)> {
    let prefix = frame_runtime_prefix(api_url, secret);
    let key = format!("{prefix}{}", context.principal_id());
    let session = context.session_id();
    let (client, guard) = match frame_lookup(&prefix, &key, session) {
        FrameLookup::Cached(client, token) => return Some((client, token)),
        FrameLookup::InFlight(client, flight) => {
            // Enabled before the settled check, so a finish in between still wakes it.
            let notified = flight.0.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            // This flight, not the key: a later flight for the same key does
            // not keep this waiter asleep.
            let settled = flight.1.lock().expect("frame").is_some()
                || !frame_flights()
                    .lock()
                    .expect("flights")
                    .iter()
                    .any(|(_, held)| Arc::ptr_eq(held, &flight));
            #[cfg(test)]
            FRAME_FLIGHT_WAITS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if !settled {
                notified.await;
            }
            let found = flight.1.lock().expect("frame").clone().flatten();
            if found.is_some() {
                frame_slot()
                    .lock()
                    .expect("frame shells")
                    .served_to(&key, session);
            }
            return found.map(|token| (client, token));
        }
        FrameLookup::Mint(client, guard) => (client, guard),
    };
    let token = home_attach_frame_shell(&client, api_url, secret, home_token)
        .await
        .ok();
    if let Some(token) = &token {
        let mut slot = frame_slot().lock().expect("frame shells");
        if slot.prefix == prefix {
            slot.shells.retain(|(saved, _)| saved != &key);
            let room = crate::api::handlers::attach::FRAME_SHELL_CAP - 1;
            let drop_n = slot.shells.len().saturating_sub(room);
            slot.shells.drain(0..drop_n);
            slot.shells.push((key.clone(), token.clone()));
            slot.forget_dropped();
            slot.served_to(&key, session);
        }
    }
    *guard.flight.1.lock().expect("frame") = Some(token.clone());
    drop(guard);
    token.map(|token| (client, token))
}

async fn drop_frame_shell(api_url: &str, secret: &str, principal: &str) {
    let key = frame_key(api_url, secret, principal);
    let mut slot = frame_slot().lock().expect("frame shells");
    slot.shells.retain(|(saved, _)| saved != &key);
    slot.forget_dropped();
}

/// Forgets every cached frame shell of `principal`. A sign-out, a session
/// revoke, and a passkey revoke call this, so a window whose session ended
/// leaves no attach token behind. Another window of that person mints again.
pub(in crate::api) async fn drop_frame_shells_for(principal: &str) {
    let mut slot = frame_slot().lock().expect("frame shells");
    let prefix = slot.prefix.clone();
    slot.shells
        .retain(|(saved, _)| saved.strip_prefix(prefix.as_str()) != Some(principal));
    slot.forget_dropped();
}

/// The auth commit hook. Every commit that ends sign-in sessions calls this
/// with their ids before any later step can fail. A cached shell handed to
/// any of them is forgotten, so a window whose session ended leaves no attach
/// token behind, whichever route ended it.
pub(crate) fn drop_frame_shells_served_to(ended_sessions: &[&str]) {
    if ended_sessions.is_empty() {
        return;
    }
    let mut slot = frame_slot().lock().expect("frame shells");
    for session in ended_sessions {
        if slot.ended.len() >= FRAME_SHELL_ENDED_CAP {
            slot.ended.pop_front();
        }
        slot.ended.push_back((*session).to_string());
    }
    let ended: Vec<String> = slot
        .served
        .iter()
        .filter(|(_, session)| ended_sessions.contains(&session.as_str()))
        .map(|(key, _)| key.clone())
        .collect();
    if ended.is_empty() {
        return;
    }
    slot.shells.retain(|(saved, _)| !ended.contains(saved));
    slot.forget_dropped();
}

/// Caches a frame shell for `principal` under the current Runtime prefix, as a
/// served frame would, and returns its key.
#[cfg(test)]
pub(crate) async fn seed_frame_shell_for_test(principal: &str) -> String {
    let mut slot = frame_slot().lock().expect("frame shells");
    let key = format!("{}{principal}", slot.prefix);
    slot.shells.push((key.clone(), "seeded-frame-shell".into()));
    key
}

/// Caches a frame shell for `principal` as a frame served to `session` would,
/// and returns its key.
#[cfg(test)]
pub(crate) async fn seed_frame_shell_served_for_test(principal: &str, session: &str) -> String {
    let mut slot = frame_slot().lock().expect("frame shells");
    let key = format!("{}{principal}", slot.prefix);
    if !slot.shells.iter().any(|(saved, _)| saved == &key) {
        slot.shells.push((key.clone(), "seeded-frame-shell".into()));
    }
    slot.served_to(&key, session);
    key
}

#[cfg(test)]
pub(crate) async fn frame_shell_keys() -> Vec<String> {
    frame_slot()
        .lock()
        .expect("frame shells")
        .shells
        .iter()
        .map(|(key, _)| key.clone())
        .collect()
}

#[cfg(test)]
pub(super) fn reset_frame_flight_waits() {
    FRAME_FLIGHT_WAITS.store(0, std::sync::atomic::Ordering::SeqCst);
}

#[cfg(test)]
pub(super) fn frame_flight_waits() -> usize {
    FRAME_FLIGHT_WAITS.load(std::sync::atomic::Ordering::SeqCst)
}

#[cfg(test)]
pub(super) fn frame_flight_count() -> usize {
    frame_flights().lock().expect("flights").len()
}

#[cfg(test)]
pub(super) fn testing_clear_flights() {
    for (_, flight) in std::mem::take(&mut *frame_flights().lock().expect("flights")) {
        flight.0.notify_waiters();
    }
}

#[cfg(test)]
pub(super) async fn testing_frame_shell(
    api_url: &str,
    secret: &str,
    principal: &str,
) -> Option<String> {
    testing_frame_shell_for_session(api_url, secret, principal, "session").await
}

/// A frame shell asked for by `principal`'s window signed in as `session`.
#[cfg(test)]
pub(super) async fn testing_frame_shell_for_session(
    api_url: &str,
    secret: &str,
    principal: &str,
    session: &str,
) -> Option<String> {
    let context = HomeLaunchTokenContext::for_test(
        principal,
        session,
        None,
        "grant",
        crate::auth::PrincipalKind::Human,
    );
    frame_shell(api_url, secret, &context, "test-frame-token")
        .await
        .map(|(_, token)| token)
}

async fn frame_bytes(mut response: reqwest::Response) -> Vec<u8> {
    let cap = crate::component::V2_FRAME_ANSWER_MAX + 1;
    let mut bytes = Vec::new();
    while bytes.len() < cap {
        let Ok(Some(chunk)) = response.chunk().await else {
            break;
        };
        let room = cap - bytes.len();
        bytes.extend_from_slice(&chunk[..chunk.len().min(room)]);
        if chunk.len() >= room {
            break;
        }
    }
    bytes
}

/// Coords for a frame poll. The bytes are `read_private_runtime_coord_bytes`
/// and the pid is `pid_is_alive`, the checks the other readers use. A dead
/// pid or a file that fails the private read sends nothing.
fn frame_coords(data_dir: &std::path::Path) -> Option<crate::runtime_control::RuntimeCoords> {
    let path = crate::runtime_control::home_runtime_coord_path(data_dir);
    let data = crate::runtime_control::read_private_runtime_coord_bytes(&path)?;
    let coords: crate::runtime_control::RuntimeCoords = serde_json::from_slice(&data).ok()?;
    if !crate::runtime_control::pid_is_alive(coords.pid) {
        return None;
    }
    crate::local_http::LoopbackHttpBaseUrl::parse(&coords.api_url).ok()?;
    Some(coords)
}

/// What Home's page gets for one app: its screen, or nothing. An app that ended
/// with an error has no screen, and `ended` says why.
#[derive(Default, PartialEq, Serialize)]
struct HomeFrame {
    #[serde(skip_serializing_if = "Option::is_none")]
    ended: Option<String>,
    nodes: Vec<serde_json::Value>,
    revision: u64,
}

enum FrameAnswer {
    Frame(HomeFrame),
    Unauthorized,
    Other,
}

async fn ask_resident_frame(
    client: &reqwest::Client,
    api_url: &str,
    shell: &str,
    principal: &str,
    app: &str,
    after: Option<u64>,
) -> FrameAnswer {
    let request = client
        .get(format!(
            "{}/api/residents/frame",
            api_url.trim_end_matches('/')
        ))
        .header(AUTHORIZATION, format!("Bearer {shell}"))
        .query(&[("app", app), ("principal", principal)]);
    let request = if let Some(after) = after {
        request.query(&[("after", after)])
    } else {
        request
    };
    let Ok(response) = request.send().await else {
        return FrameAnswer::Other;
    };
    if response.status() == StatusCode::UNAUTHORIZED {
        return FrameAnswer::Unauthorized;
    }
    if !response.status().is_success() {
        return FrameAnswer::Other;
    }
    FrameAnswer::Frame(accepted_home_frame(&frame_bytes(response).await))
}

/// The managed Runtime's stored revision and nodes for this session's
/// principal. A down Runtime, an ended app, or a bad answer is revision 0
/// with an empty node list. A poll reuses the shell it already holds. A 401
/// attaches once more. A connection error does not attach. A dead pid or a
/// coords file that fails the private read sends nothing.
async fn managed_frame(
    data_dir: &std::path::Path,
    context: &HomeLaunchTokenContext,
    home_token: &str,
    app: &str,
    after: Option<u64>,
) -> HomeFrame {
    let Some(coords) = frame_coords(data_dir) else {
        return HomeFrame::default();
    };
    let principal = context.principal_id();
    let Some((client, shell)) =
        frame_shell(&coords.api_url, &coords.attach_secret, context, home_token).await
    else {
        return HomeFrame::default();
    };
    match ask_resident_frame(&client, &coords.api_url, &shell, principal, app, after).await {
        FrameAnswer::Frame(frame) => frame,
        FrameAnswer::Other => HomeFrame::default(),
        FrameAnswer::Unauthorized => {
            drop_frame_shell(&coords.api_url, &coords.attach_secret, principal).await;
            let Some((client, shell)) =
                frame_shell(&coords.api_url, &coords.attach_secret, context, home_token).await
            else {
                return HomeFrame::default();
            };
            // The first try may have used up the wait, so this one answers at once.
            match ask_resident_frame(&client, &coords.api_url, &shell, principal, app, None).await {
                FrameAnswer::Frame(frame) => frame,
                FrameAnswer::Unauthorized => {
                    drop_frame_shell(&coords.api_url, &coords.attach_secret, principal).await;
                    HomeFrame::default()
                }
                FrameAnswer::Other => HomeFrame::default(),
            }
        }
    }
}

fn accepted_home_frame(bytes: &[u8]) -> HomeFrame {
    use elastos_compute::providers::bus2_ui::accept_frame;
    let ended = |bytes| -> Option<String> {
        let answer: serde_json::Value = serde_json::from_slice(bytes).ok()?;
        let why = answer.get("ended")?.as_str()?;
        (answer == crate::api::routes::ended_frame(why)).then(|| why.to_string())
    };
    match accept_frame(bytes, crate::component::V2_FRAME_ANSWER_MAX) {
        Some(frame) => HomeFrame {
            ended: None,
            nodes: frame.nodes,
            revision: frame.revision,
        },
        None => HomeFrame {
            ended: ended(bytes),
            ..HomeFrame::default()
        },
    }
}

#[cfg(unix)]
#[cfg(test)]
mod discovery_summary_tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::Arc;

    use elastos_common::collaboration_protocol::{
        canonical_collaboration_message_bytes, canonical_signed_collaboration_message_bytes,
        collaboration_message_envelope_sha256, CollaborationMessage, CollaborationRecipient,
        CollaborationRecipientKind, SignedCollaborationMessage, COLLABORATION_MESSAGE_SCHEMA_V1,
        COLLABORATION_MESSAGE_SIGNATURE_DOMAIN_V1,
    };
    use elastos_runtime::signature::{generate_keypair, SigningKey};
    use sha2::Sha256;

    use crate::collaboration_contact_store::CollaborationContactStore;
    use crate::collaboration_core::{
        random_hex_128, CollaborationCore, CollaborationTransportIngestion,
    };
    use crate::collaboration_default_conversation::{
        canonical_default_conversation_grant_bytes, verify_default_conversation_grant,
        DefaultConversationAdmissionPolicy, DefaultConversationGrant,
        VerifiedDefaultConversationGrant, DEFAULT_CONVERSATION_GRANT_SCHEMA_V1,
    };
    use crate::collaboration_device_authority::DefaultConversationDeviceAuthority;
    use crate::collaboration_discovery::{
        canonical_signed_collaboration_contact_decision_receipt_bytes,
        CollaborationContactDecision, CollaborationContactDecisionReceipt,
        CollaborationContactRequestPayload, CollaborationDiscoveryAdvertisementPayload,
        SignedCollaborationContactDecisionReceipt,
        COLLABORATION_CONTACT_DECISION_RECEIPT_SCHEMA_V1,
        COLLABORATION_CONTACT_DECISION_RECEIPT_SIGNATURE_DOMAIN_V1,
        COLLABORATION_DISCOVERY_ADVERTISEMENT_PAYLOAD_TYPE,
        COLLABORATION_DISCOVERY_ADVERTISEMENT_TTL_SECS, COLLABORATION_DISCOVERY_CONTACT_ID,
        COLLABORATION_DISCOVERY_CONTACT_REQUEST_PAYLOAD_TYPE,
        COLLABORATION_DISCOVERY_CONTACT_REQUEST_TTL_SECS, COLLABORATION_DISCOVERY_DIRECTORY_ID,
        COLLABORATION_DISCOVERY_SERVICE,
    };
    use crate::collaboration_network::{
        canonical_collaboration_network_profile_payload_bytes,
        validate_collaboration_network_profile, CollaborationNetworkProfile,
        CollaborationNetworkProfileMode, DefaultConversationGrantDescriptor,
        SignedCollaborationNetworkProfile, VerifiedCollaborationNetworkProfile,
        COLLABORATION_NETWORK_PROFILE_SCHEMA, COLLABORATION_NETWORK_PROFILE_SIGNATURE_DOMAIN,
    };
    use crate::collaboration_presence::CollaborationPresenceProductPort;
    use crate::collaboration_product::{CHAT_ROOM_CAPSULE, CHAT_SERVICE};

    #[test]
    fn configured_discovery_summary_preserves_incoming_status_and_redacts_peer_id() {
        let summary = configured_people_discovery_summary(
            &crate::collaboration_discovery_runtime::CollaborationDiscoveryStatus::test_new(
                true,
                true,
                Some(120),
                None,
                vec![
                    crate::collaboration_discovery_runtime::DiscoveryVisiblePerson::test_new(
                        "ad-123",
                        "Remote",
                        Some("remote".to_string()),
                        100,
                        120,
                    ),
                ],
                vec![
                    crate::collaboration_contact_store::PendingIncomingContactRequest::test_new(
                        "0123456789abcdef0123456789abcdef",
                        "did:key:zremote",
                        "Requester",
                        Some("requester".to_string()),
                        101,
                        160,
                    ),
                ],
            ),
            &ContactRelationships::new(),
            &[],
            100,
        );

        let json = serde_json::to_value(&summary).unwrap();
        assert_eq!(json["request_count"], 1);
        assert!(json.get("requests").is_none());
        assert_eq!(json["status_message"], "Public is on.");
        assert_eq!(json["discovered_peers"][0]["advertisement_id"], "ad-123");
        assert!(json["discovered_peers"][0].get("peer_id").is_none());
    }

    #[test]
    fn configured_discovery_summary_marks_people_who_already_have_a_relationship() {
        let visible = ["ad-new", "ad-contact", "ad-requested", "ad-pending"]
            .into_iter()
            .map(|id| {
                crate::collaboration_discovery_runtime::DiscoveryVisiblePerson::test_new(
                    id, id, None, 100, 700,
                )
            })
            .collect();
        let relationships = ContactRelationships::from([
            (
                "did:key:test-ad-contact".to_string(),
                ("contact", Some("direct:abc".to_string())),
            ),
            ("did:key:test-ad-requested".to_string(), ("requested", None)),
            ("did:key:test-ad-pending".to_string(), ("pending", None)),
        ]);
        let summary = configured_people_discovery_summary(
            &crate::collaboration_discovery_runtime::CollaborationDiscoveryStatus::test_new(
                true,
                true,
                Some(700),
                None,
                visible,
                Vec::new(),
            ),
            &relationships,
            &[],
            100,
        );

        let json = serde_json::to_value(&summary).unwrap();
        let statuses = json["discovered_peers"]
            .as_array()
            .unwrap()
            .iter()
            .map(|peer| {
                (
                    peer["advertisement_id"].as_str().unwrap(),
                    peer["status"].as_str().unwrap(),
                )
            })
            .collect::<std::collections::BTreeMap<_, _>>();
        assert_eq!(
            statuses,
            std::collections::BTreeMap::from([
                ("ad-contact", "contact"),
                ("ad-new", "visible"),
                ("ad-pending", "pending"),
                ("ad-requested", "requested"),
            ])
        );
        assert!(!json.to_string().contains("did:key:"));
    }

    #[test]
    fn configured_discovery_summary_honestly_reports_off_pending_expiry() {
        let summary = configured_people_discovery_summary(
            &crate::collaboration_discovery_runtime::CollaborationDiscoveryStatus::test_new(
                false,
                false,
                None,
                Some(700),
                Vec::new(),
                Vec::new(),
            ),
            &ContactRelationships::new(),
            &[],
            100,
        );

        let json = serde_json::to_value(&summary).unwrap();
        assert_eq!(json["status"], "off_pending_expiry");
        assert_eq!(json["enabled"], false);
        assert!(json["expires_at"].is_null());
        assert_eq!(json["remote_visibility_may_remain_until"], 700);
        assert_eq!(json["remote_visibility_remaining_seconds"], 600);
        assert_eq!(
            json["status_message"],
            "Public is off. You may stay listed for a few minutes."
        );
    }

    #[test]
    fn configured_discovery_summary_clears_expired_remote_visibility_projection() {
        let summary = configured_people_discovery_summary(
            &crate::collaboration_discovery_runtime::CollaborationDiscoveryStatus::test_new(
                false,
                false,
                None,
                Some(100),
                Vec::new(),
                Vec::new(),
            ),
            &ContactRelationships::new(),
            &[],
            100,
        );

        let json = serde_json::to_value(&summary).unwrap();
        assert_eq!(json["status"], "off");
        assert!(json.get("remote_visibility_may_remain_until").is_none());
        assert!(json.get("remote_visibility_remaining_seconds").is_none());
    }

    #[test]
    fn configured_discovery_summary_reports_connecting_before_first_relay_pass() {
        let summary = configured_people_discovery_summary(
            &crate::collaboration_discovery_runtime::CollaborationDiscoveryStatus::test_new(
                false,
                true,
                None,
                None,
                Vec::new(),
                Vec::new(),
            )
            .with_connecting_for_test(),
            &ContactRelationships::new(),
            &[],
            100,
        );

        let json = serde_json::to_value(&summary).unwrap();
        assert_eq!(json["status"], "connecting");
        assert_eq!(json["status_message"], "Public is on.");
    }

    #[test]
    fn configured_discovery_summary_reports_runtime_retry_and_one_request_count() {
        let summary = configured_people_discovery_summary(
            &crate::collaboration_discovery_runtime::CollaborationDiscoveryStatus::test_new(
                false,
                true,
                None,
                None,
                Vec::new(),
                vec![
                    crate::collaboration_contact_store::PendingIncomingContactRequest::test_new(
                        "request-1",
                        "did:key:z6MkRemote",
                        "Remote",
                        None,
                        10,
                        700,
                    ),
                ],
            ),
            &ContactRelationships::new(),
            &[],
            100,
        );

        let json = serde_json::to_value(&summary).unwrap();
        assert_eq!(json["status"], "relay_unavailable");
        assert_eq!(
            json["status_message"],
            "Public isn’t working right now. Your Home will try again."
        );
        assert_eq!(json["request_count"], 1);
        assert!(json.get("pending_request_count").is_none());
        assert!(json.get("requests").is_none());
    }

    #[test]
    fn public_discovery_keeps_a_removed_contact_frozen_name_and_handle() {
        let removed = [
            crate::collaboration_contact_store::CollaborationRemovedContact::for_test_with_handle(
                "did:key:test-ad-123",
                "Remote",
                "remote",
            ),
        ];
        let summary = configured_people_discovery_summary(
            &crate::collaboration_discovery_runtime::CollaborationDiscoveryStatus::test_new(
                true,
                true,
                Some(120),
                None,
                vec![
                    crate::collaboration_discovery_runtime::DiscoveryVisiblePerson::test_new(
                        "ad-123",
                        "Remote Renamed",
                        Some("renamed".to_string()),
                        100,
                        120,
                    ),
                ],
                Vec::new(),
            ),
            &ContactRelationships::new(),
            &removed,
            100,
        );
        let json = serde_json::to_value(&summary).unwrap();
        assert_eq!(json["discovered_peers"][0]["display_name"], "Remote");
        assert_eq!(json["discovered_peers"][0]["handle"], "remote");
    }

    const CONFIGURED_NETWORK: &str = "people-summary-contact-store-test";
    const CONFIGURED_CONVERSATION: &str = "default-conversation";
    const PRESENCE_PAYLOAD_TYPE: &str = "elastos.chat.presence/v1";
    const PRESENCE_TTL_SECS: u64 = 45;

    struct ConfiguredPeopleFixture {
        local_key: SigningKey,
        local_profile: crate::collaboration_profile_authority::VerifiedCollaborationProfileDocument,
        remote_key: SigningKey,
        profile: VerifiedCollaborationNetworkProfile,
        grant: VerifiedDefaultConversationGrant,
        core: Arc<CollaborationCore>,
        store: Arc<CollaborationContactStore>,
        presence: CollaborationPresenceProductPort,
    }

    fn configured_people_fixture() -> ConfiguredPeopleFixture {
        let temp = tempfile::tempdir().unwrap();
        let data_root = temp.keep();
        fs::create_dir_all(&data_root).unwrap();
        fs::set_permissions(&data_root, fs::Permissions::from_mode(0o700)).unwrap();
        let grant_bytes = canonical_default_conversation_grant_bytes(&DefaultConversationGrant {
            schema: DEFAULT_CONVERSATION_GRANT_SCHEMA_V1.to_string(),
            network_id: CONFIGURED_NETWORK.to_string(),
            conversation_id: CONFIGURED_CONVERSATION.to_string(),
            sender_service: CHAT_SERVICE.to_string(),
            admission_policy: DefaultConversationAdmissionPolicy::ProfileScopedSigner,
        })
        .unwrap();
        let digest = Sha256::digest(&grant_bytes);
        let grant_cid = cid::Cid::new_v1(
            0x55,
            cid::multihash::Multihash::<64>::wrap(0x12, digest.as_slice()).unwrap(),
        )
        .to_string();
        let (profile_signer, _) = generate_keypair();
        let signer_did = crate::crypto::encode_signing_key_did(&profile_signer);
        let payload = CollaborationNetworkProfile {
            schema: COLLABORATION_NETWORK_PROFILE_SCHEMA.to_string(),
            network_id: CONFIGURED_NETWORK.to_string(),
            revision: 1,
            previous_profile_sha256: None,
            signer_did: signer_did.clone(),
            bootstrap_peers: Vec::new(),
            default_conversation: Some(DefaultConversationGrantDescriptor { grant_cid }),
        };
        let payload_bytes =
            canonical_collaboration_network_profile_payload_bytes(&payload).unwrap();
        let (signature, envelope_signer) = crate::crypto::domain_separated_sign(
            &profile_signer,
            COLLABORATION_NETWORK_PROFILE_SIGNATURE_DOMAIN,
            &payload_bytes,
        );
        let profile_bytes = serde_json::to_vec(
            &serde_json::to_value(SignedCollaborationNetworkProfile {
                payload,
                signature,
                signer_did: envelope_signer,
            })
            .unwrap(),
        )
        .unwrap();
        let CollaborationNetworkProfileMode::Configured(profile) =
            validate_collaboration_network_profile(
                Some(&profile_bytes),
                CONFIGURED_NETWORK,
                &[signer_did],
                None,
            )
            .unwrap()
        else {
            panic!("configured profile expected");
        };
        let grant = verify_default_conversation_grant(&profile, &grant_bytes).unwrap();
        let (local_key, _) = generate_keypair();
        let local_did = crate::crypto::encode_signing_key_did(&local_key);
        let principal_id = "person:local:configured-people-fixture";
        let protection =
            crate::auth::store_test_principal_root_protection(&data_root, principal_id);
        let local_profile =
            crate::collaboration_profile_authority::signed_profile_document_for_test(
                &SigningKey::from_bytes(&generate_keypair().0.to_bytes()),
                "Local",
                Some("local"),
                1,
                None,
                1,
                vec![local_did.clone()],
            )
            .unwrap();
        let (remote_key, _) = generate_keypair();
        let core = Arc::new(
            CollaborationCore::new(
                &data_root,
                local_key.clone(),
                profile.clone(),
                grant.clone(),
                CHAT_ROOM_CAPSULE,
            )
            .unwrap(),
        );
        let store = Arc::new(
            CollaborationContactStore::new(
                &data_root,
                principal_id,
                &protection.localhost_root,
                profile.clone(),
                &local_profile,
                &local_did,
            )
            .unwrap(),
        );
        let presence = CollaborationPresenceProductPort::new(core.clone()).unwrap();
        ConfiguredPeopleFixture {
            local_key,
            local_profile,
            remote_key,
            profile,
            grant,
            core,
            store,
            presence,
        }
    }

    fn canonical_test_payload_value<T: serde::Serialize>(
        payload: &T,
    ) -> anyhow::Result<serde_json::Value> {
        // Same round-trip the production signer uses, so field order matches
        // what the canonical-payload verifier demands.
        Ok(serde_json::from_slice(&serde_json::to_vec(payload)?)?)
    }

    fn signed_discovery_message(
        signing_key: &SigningKey,
        sender_profile_did: &str,
        conversation_id: &str,
        recipient: CollaborationRecipient,
        payload_type: &str,
        payload: serde_json::Value,
        validity: std::ops::Range<u64>,
    ) -> Vec<u8> {
        let message = CollaborationMessage {
            schema: COLLABORATION_MESSAGE_SCHEMA_V1.to_string(),
            network_id: CONFIGURED_NETWORK.to_string(),
            conversation_id: conversation_id.to_string(),
            message_id: random_hex_128().unwrap(),
            nonce: random_hex_128().unwrap(),
            created_at: validity.start,
            expires_at: validity.end,
            sender_profile_did: sender_profile_did.to_string(),
            sender_service: COLLABORATION_DISCOVERY_SERVICE.to_string(),
            recipient,
            payload_type: payload_type.to_string(),
            payload,
        };
        let payload_bytes = canonical_collaboration_message_bytes(&message).unwrap();
        let (signature, signer_did) = crate::crypto::domain_separated_sign(
            signing_key,
            COLLABORATION_MESSAGE_SIGNATURE_DOMAIN_V1,
            &payload_bytes,
        );
        canonical_signed_collaboration_message_bytes(&SignedCollaborationMessage {
            payload: message,
            signature,
            signer_did,
        })
        .unwrap()
    }

    fn advertisement(signing_key: &SigningKey, display_name: &str, created_at: u64) -> Vec<u8> {
        let handle = display_name.to_lowercase().replace(' ', "-");
        let signed_profile =
            crate::collaboration_profile_authority::signed_profile_document_for_test(
                &SigningKey::from_bytes(&generate_keypair().0.to_bytes()),
                display_name,
                Some(&handle),
                1,
                None,
                created_at,
                vec![crate::crypto::encode_signing_key_did(signing_key)],
            )
            .unwrap();
        signed_discovery_message(
            signing_key,
            &signed_profile.document().profile_did,
            COLLABORATION_DISCOVERY_DIRECTORY_ID,
            CollaborationRecipient {
                kind: CollaborationRecipientKind::Conversation,
                id: COLLABORATION_DISCOVERY_DIRECTORY_ID.to_string(),
            },
            COLLABORATION_DISCOVERY_ADVERTISEMENT_PAYLOAD_TYPE,
            serde_json::to_value(CollaborationDiscoveryAdvertisementPayload {
                signed_profile: signed_profile.signed_envelope().clone(),
            })
            .unwrap(),
            created_at..created_at + COLLABORATION_DISCOVERY_ADVERTISEMENT_TTL_SECS,
        )
    }

    fn outgoing_request_with_profile(
        requester_key: &SigningKey,
        requester_profile: &crate::collaboration_profile_authority::VerifiedCollaborationProfileDocument,
        recipient_did: &str,
        advertisement_hash: &str,
        created_at: u64,
    ) -> Vec<u8> {
        signed_discovery_message(
            requester_key,
            &requester_profile.document().profile_did,
            COLLABORATION_DISCOVERY_CONTACT_ID,
            CollaborationRecipient {
                kind: CollaborationRecipientKind::Profile,
                id: recipient_did.to_string(),
            },
            COLLABORATION_DISCOVERY_CONTACT_REQUEST_PAYLOAD_TYPE,
            serde_json::to_value(CollaborationContactRequestPayload {
                advertisement_envelope_sha256: advertisement_hash.to_string(),
                signed_profile: requester_profile.signed_envelope().clone(),
            })
            .unwrap(),
            created_at..created_at + COLLABORATION_DISCOVERY_CONTACT_REQUEST_TTL_SECS,
        )
    }

    fn decision_receipt(
        recipient_key: &SigningKey,
        request_bytes: &[u8],
        decided_at: u64,
        decision: CollaborationContactDecision,
        recipient_profile_did: &str,
    ) -> Vec<u8> {
        let request: SignedCollaborationMessage = serde_json::from_slice(request_bytes).unwrap();
        let request_payload: CollaborationContactRequestPayload =
            serde_json::from_value(request.payload.payload.clone()).unwrap();
        let requester_profile =
            crate::collaboration_profile_authority::verify_signed_profile_document(
                &request_payload.signed_profile,
            )
            .unwrap();
        let payload = CollaborationContactDecisionReceipt {
            schema: COLLABORATION_CONTACT_DECISION_RECEIPT_SCHEMA_V1.to_string(),
            network_id: CONFIGURED_NETWORK.to_string(),
            request_envelope_sha256: collaboration_message_envelope_sha256(request_bytes),
            conversation_id: COLLABORATION_DISCOVERY_CONTACT_ID.to_string(),
            requester_profile_did: requester_profile.document().profile_did.clone(),
            requester_endpoint_did: request.signer_did,
            request_message_id: request.payload.message_id,
            request_message_nonce: request.payload.nonce,
            recipient_profile_did: recipient_profile_did.to_string(),
            recipient_endpoint_did: crate::crypto::encode_signing_key_did(recipient_key),
            decision,
            decided_at,
        };
        let payload_bytes = serde_json::to_vec(&serde_json::to_value(&payload).unwrap()).unwrap();
        let (signature, signer_did) = crate::crypto::domain_separated_sign(
            recipient_key,
            COLLABORATION_CONTACT_DECISION_RECEIPT_SIGNATURE_DOMAIN_V1,
            &payload_bytes,
        );
        canonical_signed_collaboration_contact_decision_receipt_bytes(
            &SignedCollaborationContactDecisionReceipt {
                payload,
                signature,
                signer_did,
            },
        )
        .unwrap()
    }

    #[test]
    fn configured_people_summary_keeps_signed_profile_name_when_presence_conflicts() {
        let now = now_ts();
        let fixture = configured_people_fixture();
        let remote_ad = advertisement(&fixture.remote_key, "Old Name", now);
        let remote_profile =
            crate::collaboration_profile_authority::verify_signed_profile_document(
                &serde_json::from_value::<CollaborationDiscoveryAdvertisementPayload>(
                    serde_json::from_slice::<SignedCollaborationMessage>(&remote_ad)
                        .unwrap()
                        .payload
                        .payload,
                )
                .unwrap()
                .signed_profile,
            )
            .unwrap();
        let request_bytes = outgoing_request_with_profile(
            &fixture.local_key,
            &fixture.local_profile,
            &remote_profile.document().profile_did,
            &collaboration_message_envelope_sha256(&remote_ad),
            now + 1,
        );
        fixture
            .store
            .record_outgoing_contact_request(&request_bytes, &remote_ad, now + 1)
            .unwrap();
        fixture
            .store
            .record_contact_decision_receipt(
                &decision_receipt(
                    &fixture.remote_key,
                    &request_bytes,
                    now + 2,
                    CollaborationContactDecision::Accepted,
                    crate::collaboration_profile_authority::verify_signed_profile_document(
                        &serde_json::from_value::<CollaborationDiscoveryAdvertisementPayload>(
                            serde_json::from_slice::<SignedCollaborationMessage>(&remote_ad)
                                .unwrap()
                                .payload
                                .payload,
                        )
                        .unwrap()
                        .signed_profile,
                    )
                    .unwrap()
                    .document()
                    .profile_did
                    .as_str(),
                ),
                now + 2,
            )
            .unwrap();

        let remote_authority = DefaultConversationDeviceAuthority::new(
            fixture.remote_key.clone(),
            fixture.profile.clone(),
            fixture.grant.clone(),
        )
        .unwrap();
        let remote_presence = remote_authority
            .prepare_profile_outgoing(
                &remote_profile,
                CHAT_SERVICE,
                PRESENCE_PAYLOAD_TYPE,
                serde_json::json!({}),
                now + 3,
                PRESENCE_TTL_SECS,
            )
            .unwrap();
        let transport_frame = remote_authority
            .prepare_transport_frame(remote_presence.envelope_bytes())
            .unwrap();
        let ingestion = fixture
            .core
            .ingest_transport_frame(&transport_frame, now + 3)
            .unwrap();
        assert!(matches!(
            ingestion,
            CollaborationTransportIngestion::Incoming(_)
        ));
        let handoffs = fixture.presence.pending_presences().unwrap();
        assert_eq!(handoffs.len(), 1);
        fixture
            .presence
            .project_handoff(&handoffs[0], now + 3)
            .unwrap();
        let snapshot = fixture.presence.snapshot(now + 3).unwrap();
        assert_eq!(snapshot.records().len(), 1);
        assert_eq!(
            snapshot.records()[0].sender_profile_did(),
            remote_profile.document().profile_did
        );
        assert_eq!(snapshot.records()[0].display_name(), "Old Name");

        // Presence and room attribution both use the signed Profile head.
        // Product payloads cannot override the Profile's presentation data.
        let authority = ConfiguredContactAuthority {
            profile: fixture.local_profile.clone(),
            store: fixture.store.clone(),
        };
        let names = gateway_room::room_profile_attribution_names(Some(&authority), None, None);
        assert_eq!(
            names
                .get(&remote_profile.document().profile_did)
                .map(String::as_str),
            Some("Old Name")
        );
        assert_eq!(
            names
                .get(&fixture.local_profile.document().profile_did)
                .map(String::as_str),
            Some(fixture.local_profile.document().display_name.as_str())
        );

        let mut people = configured_people_summary_from_contact_store(&fixture.store).unwrap();
        assert_eq!(people.contacts[0].display_name, "Old Name");
        assert!(people.contacts[0].can_message);
        assert!(people.contacts[0].conversation_id.is_some());
        // The contact remains keyed by Profile DID. Its delivery endpoint is
        // retained only inside the contact store and never reaches the browser.
        assert_eq!(
            people.contacts[0].remote_profile_did.as_deref(),
            Some(remote_profile.document().profile_did.as_str())
        );
        let browser_projection = serde_json::to_value(&people).unwrap();
        assert!(browser_projection["contacts"][0]
            .get("remote_presence_device_did")
            .is_none());
        assert!(browser_projection["contacts"][0].get("route").is_none());
        apply_profile_people_authority(&mut people, Some(&fixture.store)).unwrap();
        assert_eq!(people.contacts[0].display_name, "Old Name");
        assert_eq!(people.service_offer_count, 0);
        assert!(people.service_offers.is_empty());
    }

    #[test]
    fn profile_contact_store_removes_an_exact_accepted_contact_locally() {
        let now = now_ts();
        let fixture = configured_people_fixture();
        let remote_advertisement = advertisement(&fixture.remote_key, "Remote", now);
        let remote_profile =
            crate::collaboration_profile_authority::verify_signed_profile_document(
                &serde_json::from_value::<CollaborationDiscoveryAdvertisementPayload>(
                    serde_json::from_slice::<SignedCollaborationMessage>(&remote_advertisement)
                        .unwrap()
                        .payload
                        .payload,
                )
                .unwrap()
                .signed_profile,
            )
            .unwrap();
        let request = outgoing_request_with_profile(
            &fixture.local_key,
            &fixture.local_profile,
            &remote_profile.document().profile_did,
            &collaboration_message_envelope_sha256(&remote_advertisement),
            now + 1,
        );
        fixture
            .store
            .record_outgoing_contact_request(&request, &remote_advertisement, now + 1)
            .unwrap();
        fixture
            .store
            .record_contact_decision_receipt(
                &decision_receipt(
                    &fixture.remote_key,
                    &request,
                    now + 2,
                    CollaborationContactDecision::Accepted,
                    &remote_profile.document().profile_did,
                ),
                now + 2,
            )
            .unwrap();

        assert_eq!(fixture.store.snapshot().unwrap().contacts().len(), 1);
        let response_read = fixture.store.read_only_snapshot().unwrap();
        let principal = crate::auth::store_test_human_principal(
            fixture.store.data_root(),
            fixture.store.principal_id(),
        );
        let context =
            stored_passkey_principal_context(fixture.store.data_root(), &principal).unwrap();
        let authority = ConfiguredContactAuthority {
            profile: fixture.local_profile.clone(),
            store: fixture.store.clone(),
        };
        let mut notifications = HomeNotificationsSummary::default();
        apply_contact_request_notification_projection_from_snapshot(
            fixture.store.data_root(),
            Some(&authority),
            Some(&response_read),
            None,
            true,
            &mut notifications,
        )
        .unwrap();
        let original_notifications = serde_json::to_value(&notifications).unwrap();
        let revocation = signed_discovery_message(
            &fixture.local_key,
            &fixture.local_profile.document().profile_did,
            &crate::collaboration_contact_store::stable_direct_conversation_id(
                CONFIGURED_NETWORK,
                fixture.local_profile.document().profile_did.as_str(),
                &remote_profile.document().profile_did,
            )
            .unwrap(),
            CollaborationRecipient {
                kind: CollaborationRecipientKind::Profile,
                id: remote_profile.document().profile_did.clone(),
            },
            crate::collaboration_discovery::COLLABORATION_CONTACT_REVOCATION_PAYLOAD_TYPE,
            canonical_test_payload_value(
                &crate::collaboration_discovery::CollaborationContactRevocationPayload {
                    revoking_profile_did: fixture.local_profile.document().profile_did.clone(),
                    revoked_profile_did: remote_profile.document().profile_did.clone(),
                    end_verb: crate::collaboration_discovery::COLLABORATION_CONTACT_END_VERB_REMOVE
                        .to_string(),
                    removed_at: now + 3,
                },
            )
            .unwrap(),
            now + 3
                ..now
                    + 3
                    + crate::collaboration_discovery::COLLABORATION_CONTACT_REVOCATION_TTL_SECS,
        );
        fixture
            .store
            .record_local_contact_revocation(&revocation, &fixture.local_profile, now + 3)
            .unwrap();

        // The already started response retains one view across the real revocation.
        let response_people = configured_people_summary_from_snapshot(&response_read).unwrap();
        assert_eq!(response_people.contacts[0].relationship, "connected");
        assert_eq!(
            home_services_peer_contacts_state_from_snapshot(&context, Some(&response_read))
                .unwrap()
                .contacts
                .len(),
            1
        );
        apply_contact_request_notification_projection_from_snapshot(
            fixture.store.data_root(),
            Some(&authority),
            Some(&response_read),
            None,
            true,
            &mut notifications,
        )
        .unwrap();
        assert_eq!(
            serde_json::to_value(&notifications).unwrap(),
            original_notifications
        );
        let next_read = fixture.store.read_only_snapshot().unwrap();
        assert!(
            home_services_peer_contacts_state_from_snapshot(&context, Some(&next_read))
                .unwrap()
                .contacts
                .is_empty()
        );
        let snapshot = fixture.store.snapshot().unwrap();
        assert!(snapshot.contacts().is_empty());
        assert_eq!(snapshot.removed().len(), 1);
        assert!(snapshot.removed()[0].removed_by_local());

        // The People summary keeps the pair visible in its removed state,
        // named by the signed presentation, with messaging off.
        let people = configured_people_summary_from_contact_store(&fixture.store).unwrap();
        assert_eq!(people.contacts.len(), 1);
        assert_eq!(people.contacts[0].relationship, "removed");
        assert_eq!(people.contacts[0].display_name, "Remote");
        assert!(!people.contacts[0].can_message);
        assert!(people.contacts[0].conversation_id.is_some());

        // An unsettled local removal is queued for durable delivery.
        let resendable = fixture.store.resendable_contact_revocations(8).unwrap();
        assert_eq!(resendable.len(), 1);
        assert_eq!(
            resendable[0].remote_profile_did,
            remote_profile.document().profile_did
        );
        let object_uri = format!(
            "{}/.AppData/ElastOS/People/contact-state.json",
            fixture.store.localhost_root()
        );
        let path = rooted_localhost_fs_path(fixture.store.data_root(), &object_uri).unwrap();
        crate::auth::write_protected_principal_root_object(
            fixture.store.data_root(),
            fixture.store.principal_id(),
            fixture.store.localhost_root(),
            &object_uri,
            &path,
            b"{}",
        )
        .unwrap();
        assert_eq!(
            configured_people_summary_from_snapshot(&next_read)
                .unwrap()
                .contacts[0]
                .relationship,
            "removed"
        );
        assert!(fixture.store.read_only_snapshot().is_err());
        assert!(configured_people_summary_from_contact_store(&fixture.store).is_err());
    }

    #[test]
    fn inbox_presence_and_room_keep_a_removed_contact_frozen_after_rename() {
        let now = now_ts();
        let fixture = configured_people_fixture();
        let (remote_profile_key, _) = generate_keypair();
        let remote_device_did = crate::crypto::encode_signing_key_did(&fixture.remote_key);
        let remote_profile =
            crate::collaboration_profile_authority::signed_profile_document_for_test(
                &remote_profile_key,
                "Remote",
                Some("remote"),
                1,
                None,
                now,
                vec![remote_device_did.clone()],
            )
            .unwrap();
        let remote_advertisement = signed_discovery_message(
            &fixture.remote_key,
            &remote_profile.document().profile_did,
            COLLABORATION_DISCOVERY_DIRECTORY_ID,
            CollaborationRecipient {
                kind: CollaborationRecipientKind::Conversation,
                id: COLLABORATION_DISCOVERY_DIRECTORY_ID.to_string(),
            },
            COLLABORATION_DISCOVERY_ADVERTISEMENT_PAYLOAD_TYPE,
            serde_json::to_value(CollaborationDiscoveryAdvertisementPayload {
                signed_profile: remote_profile.signed_envelope().clone(),
            })
            .unwrap(),
            now..now + COLLABORATION_DISCOVERY_ADVERTISEMENT_TTL_SECS,
        );
        let request = outgoing_request_with_profile(
            &fixture.local_key,
            &fixture.local_profile,
            &remote_profile.document().profile_did,
            &collaboration_message_envelope_sha256(&remote_advertisement),
            now + 1,
        );
        fixture
            .store
            .record_outgoing_contact_request(&request, &remote_advertisement, now + 1)
            .unwrap();
        fixture
            .store
            .record_contact_decision_receipt(
                &decision_receipt(
                    &fixture.remote_key,
                    &request,
                    now + 2,
                    CollaborationContactDecision::Accepted,
                    &remote_profile.document().profile_did,
                ),
                now + 2,
            )
            .unwrap();
        let revocation = signed_discovery_message(
            &fixture.local_key,
            &fixture.local_profile.document().profile_did,
            &crate::collaboration_contact_store::stable_direct_conversation_id(
                CONFIGURED_NETWORK,
                fixture.local_profile.document().profile_did.as_str(),
                &remote_profile.document().profile_did,
            )
            .unwrap(),
            CollaborationRecipient {
                kind: CollaborationRecipientKind::Profile,
                id: remote_profile.document().profile_did.clone(),
            },
            crate::collaboration_discovery::COLLABORATION_CONTACT_REVOCATION_PAYLOAD_TYPE,
            canonical_test_payload_value(
                &crate::collaboration_discovery::CollaborationContactRevocationPayload {
                    revoking_profile_did: fixture.local_profile.document().profile_did.clone(),
                    revoked_profile_did: remote_profile.document().profile_did.clone(),
                    end_verb: crate::collaboration_discovery::COLLABORATION_CONTACT_END_VERB_REMOVE
                        .to_string(),
                    removed_at: now + 3,
                },
            )
            .unwrap(),
            now + 3
                ..now
                    + 3
                    + crate::collaboration_discovery::COLLABORATION_CONTACT_REVOCATION_TTL_SECS,
        );
        fixture
            .store
            .record_local_contact_revocation(&revocation, &fixture.local_profile, now + 3)
            .unwrap();
        let previous_hash = format!(
            "sha256:{}",
            hex::encode(Sha256::digest(
                serde_json::to_vec(remote_profile.signed_envelope()).unwrap()
            ))
        );
        let renamed = crate::collaboration_profile_authority::signed_profile_document_for_test(
            &remote_profile_key,
            "Remote Renamed",
            Some("renamed"),
            2,
            Some(&previous_hash),
            now + 6,
            vec![remote_device_did],
        )
        .unwrap();
        let local_advertisement = signed_discovery_message(
            &fixture.local_key,
            &fixture.local_profile.document().profile_did,
            COLLABORATION_DISCOVERY_DIRECTORY_ID,
            CollaborationRecipient {
                kind: CollaborationRecipientKind::Conversation,
                id: COLLABORATION_DISCOVERY_DIRECTORY_ID.to_string(),
            },
            COLLABORATION_DISCOVERY_ADVERTISEMENT_PAYLOAD_TYPE,
            serde_json::to_value(CollaborationDiscoveryAdvertisementPayload {
                signed_profile: fixture.local_profile.signed_envelope().clone(),
            })
            .unwrap(),
            now + 6..now + 6 + COLLABORATION_DISCOVERY_ADVERTISEMENT_TTL_SECS,
        );
        fixture
            .store
            .store_local_advertisement(&local_advertisement, now + 6)
            .unwrap();
        let incoming = outgoing_request_with_profile(
            &fixture.remote_key,
            &renamed,
            &fixture.local_profile.document().profile_did,
            &collaboration_message_envelope_sha256(&local_advertisement),
            now + 6,
        );
        fixture
            .store
            .record_incoming_contact_request(&incoming, now + 6)
            .unwrap();
        let read = fixture.store.read_only_snapshot().unwrap();
        let pending = read.pending_incoming_requests(now + 6).unwrap();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].display_name(), "Remote Renamed");
        assert_eq!(pending[0].handle(), Some("renamed"));
        let authority = ConfiguredContactAuthority {
            profile: fixture.local_profile.clone(),
            store: fixture.store.clone(),
        };
        let mut notifications = HomeNotificationsSummary::default();
        apply_contact_request_notification_projection_from_snapshot(
            fixture.store.data_root(),
            Some(&authority),
            Some(&read),
            None,
            true,
            &mut notifications,
        )
        .unwrap();
        let projected = serde_json::to_value(&notifications).unwrap();
        let title = projected["entries"]
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["kind"] == "contact_request")
            .unwrap()["title"]
            .as_str()
            .unwrap();
        assert_eq!(title, "Remote (@remote) wants to add you");
        let contact_snapshot = read.snapshot().unwrap();
        let removed = contact_snapshot.removed();
        assert_eq!(removed[0].display_name(), "Remote");
        assert_eq!(removed[0].handle(), Some("remote"));
        let presence =
            crate::collaboration_presence::CollaborationPresenceSnapshot::for_test(vec![
                crate::collaboration_presence::CollaborationPresenceSnapshotRecord::for_test_named(
                    removed[0].remote_profile_did(),
                    "Remote Renamed",
                    Some("renamed"),
                    now + 6,
                    now + 50,
                ),
            ]);
        let cards = gateway_room::participant_card_directory(
            Some(&read),
            Some(&presence),
            Some(fixture.local_profile.document().profile_did.as_str()),
        )
        .unwrap();
        assert!(
            !cards.present.contains_key(removed[0].remote_profile_did()),
            "a removed contact's later presence does not put them back in Community"
        );
        let object_uri = format!(
            "{}/.AppData/ElastOS/People/contact-state.json",
            fixture.store.localhost_root()
        );
        let path = rooted_localhost_fs_path(fixture.store.data_root(), &object_uri).unwrap();
        crate::auth::write_protected_principal_root_object(
            fixture.store.data_root(),
            fixture.store.principal_id(),
            fixture.store.localhost_root(),
            &object_uri,
            &path,
            b"{}",
        )
        .unwrap();
        assert!(removed_contacts_for_presence(Some(&authority)).is_err());
        assert!(fixture.store.read_only_snapshot().is_err());
    }

    #[test]
    fn people_keeps_a_removed_contact_frozen_name_on_an_outgoing_rerequest() {
        let now = now_ts();
        let fixture = configured_people_fixture();
        let (remote_profile_key, _) = generate_keypair();
        let remote_device_did = crate::crypto::encode_signing_key_did(&fixture.remote_key);
        let remote_profile =
            crate::collaboration_profile_authority::signed_profile_document_for_test(
                &remote_profile_key,
                "Remote",
                Some("remote"),
                1,
                None,
                now,
                vec![remote_device_did.clone()],
            )
            .unwrap();
        let remote_advertisement = signed_discovery_message(
            &fixture.remote_key,
            &remote_profile.document().profile_did,
            COLLABORATION_DISCOVERY_DIRECTORY_ID,
            CollaborationRecipient {
                kind: CollaborationRecipientKind::Conversation,
                id: COLLABORATION_DISCOVERY_DIRECTORY_ID.to_string(),
            },
            COLLABORATION_DISCOVERY_ADVERTISEMENT_PAYLOAD_TYPE,
            serde_json::to_value(CollaborationDiscoveryAdvertisementPayload {
                signed_profile: remote_profile.signed_envelope().clone(),
            })
            .unwrap(),
            now..now + COLLABORATION_DISCOVERY_ADVERTISEMENT_TTL_SECS,
        );
        let request = outgoing_request_with_profile(
            &fixture.local_key,
            &fixture.local_profile,
            &remote_profile.document().profile_did,
            &collaboration_message_envelope_sha256(&remote_advertisement),
            now + 1,
        );
        fixture
            .store
            .record_outgoing_contact_request(&request, &remote_advertisement, now + 1)
            .unwrap();
        let first_request =
            configured_people_summary_from_snapshot(&fixture.store.read_only_snapshot().unwrap())
                .unwrap();
        assert_eq!(first_request.contacts[0].relationship, "requested");
        assert_eq!(first_request.contacts[0].display_name, "Remote");
        fixture
            .store
            .record_contact_decision_receipt(
                &decision_receipt(
                    &fixture.remote_key,
                    &request,
                    now + 2,
                    CollaborationContactDecision::Accepted,
                    &remote_profile.document().profile_did,
                ),
                now + 2,
            )
            .unwrap();
        let revocation = signed_discovery_message(
            &fixture.local_key,
            &fixture.local_profile.document().profile_did,
            &crate::collaboration_contact_store::stable_direct_conversation_id(
                CONFIGURED_NETWORK,
                fixture.local_profile.document().profile_did.as_str(),
                &remote_profile.document().profile_did,
            )
            .unwrap(),
            CollaborationRecipient {
                kind: CollaborationRecipientKind::Profile,
                id: remote_profile.document().profile_did.clone(),
            },
            crate::collaboration_discovery::COLLABORATION_CONTACT_REVOCATION_PAYLOAD_TYPE,
            canonical_test_payload_value(
                &crate::collaboration_discovery::CollaborationContactRevocationPayload {
                    revoking_profile_did: fixture.local_profile.document().profile_did.clone(),
                    revoked_profile_did: remote_profile.document().profile_did.clone(),
                    end_verb: crate::collaboration_discovery::COLLABORATION_CONTACT_END_VERB_REMOVE
                        .to_string(),
                    removed_at: now + 3,
                },
            )
            .unwrap(),
            now + 3
                ..now
                    + 3
                    + crate::collaboration_discovery::COLLABORATION_CONTACT_REVOCATION_TTL_SECS,
        );
        fixture
            .store
            .record_local_contact_revocation(&revocation, &fixture.local_profile, now + 3)
            .unwrap();
        let previous_hash = format!(
            "sha256:{}",
            hex::encode(Sha256::digest(
                serde_json::to_vec(remote_profile.signed_envelope()).unwrap()
            ))
        );
        let renamed = crate::collaboration_profile_authority::signed_profile_document_for_test(
            &remote_profile_key,
            "Remote Renamed",
            Some("renamed"),
            2,
            Some(&previous_hash),
            now + 6,
            vec![remote_device_did],
        )
        .unwrap();
        let renamed_advertisement = signed_discovery_message(
            &fixture.remote_key,
            &renamed.document().profile_did,
            COLLABORATION_DISCOVERY_DIRECTORY_ID,
            CollaborationRecipient {
                kind: CollaborationRecipientKind::Conversation,
                id: COLLABORATION_DISCOVERY_DIRECTORY_ID.to_string(),
            },
            COLLABORATION_DISCOVERY_ADVERTISEMENT_PAYLOAD_TYPE,
            serde_json::to_value(CollaborationDiscoveryAdvertisementPayload {
                signed_profile: renamed.signed_envelope().clone(),
            })
            .unwrap(),
            now + 6..now + 6 + COLLABORATION_DISCOVERY_ADVERTISEMENT_TTL_SECS,
        );
        let rerequest = outgoing_request_with_profile(
            &fixture.local_key,
            &fixture.local_profile,
            &renamed.document().profile_did,
            &collaboration_message_envelope_sha256(&renamed_advertisement),
            now + 7,
        );
        fixture
            .store
            .record_outgoing_contact_request(&rerequest, &renamed_advertisement, now + 7)
            .unwrap();
        let outgoing = fixture
            .store
            .read_only_snapshot()
            .unwrap()
            .outgoing_pending_requests(now + 7)
            .unwrap();
        assert_eq!(outgoing.len(), 1);
        assert_eq!(outgoing[0].display_name.as_deref(), Some("Remote Renamed"));
        let mut people =
            configured_people_summary_from_snapshot(&fixture.store.read_only_snapshot().unwrap())
                .unwrap();
        let presence =
            crate::collaboration_presence::CollaborationPresenceSnapshot::for_test(vec![
                crate::collaboration_presence::CollaborationPresenceSnapshotRecord::for_test(
                    remote_profile.document().profile_did.as_str(),
                    now + 7,
                    now + 40,
                ),
            ]);
        stamp_contact_reachability(&mut people, &presence, now + 7);
        let row = people
            .contacts
            .iter()
            .find(|contact| {
                contact.remote_profile_did.as_deref()
                    == Some(remote_profile.document().profile_did.as_str())
            })
            .unwrap();
        assert_eq!(row.relationship, "requested");
        assert_eq!(row.display_name, "Remote");
        assert_eq!(row.handle.as_deref(), Some("remote"));
        assert_eq!(
            row.reachable, None,
            "a removed contact's outgoing re-request does not carry presence"
        );
    }

    #[test]
    fn home_contact_read_refuses_foreign_authority_and_principal_root() {
        let fixture = configured_people_fixture();
        let foreign = configured_people_fixture();
        let read = fixture.store.read_only_snapshot().unwrap();
        let authority = ConfiguredContactAuthority {
            profile: foreign.local_profile.clone(),
            store: foreign.store.clone(),
        };
        let mut notifications = HomeNotificationsSummary::default();
        assert!(apply_contact_request_notification_projection_from_snapshot(
            fixture.store.data_root(),
            Some(&authority),
            Some(&read),
            None,
            true,
            &mut notifications,
        )
        .is_err());
        let context = HomeLaunchTokenContext::for_test(
            "person:local:foreign-home-reader".to_string(),
            "session".to_string(),
            Some("proof".to_string()),
            "grant".to_string(),
            crate::auth::PrincipalKind::Human,
        );
        assert!(home_services_peer_contacts_state_from_snapshot(&context, Some(&read)).is_err());
    }

    #[test]
    fn profile_people_authority_ignores_legacy_people_contacts_without_profile_store() {
        let temp = tempfile::tempdir().unwrap();
        let data_root = temp.path().join("data");
        fs::create_dir_all(&data_root).unwrap();
        fs::set_permissions(&data_root, fs::Permissions::from_mode(0o700)).unwrap();
        let principal_id = "person:local:legacy-people-ignore".to_string();
        let record = crate::auth::store_test_human_principal(&data_root, &principal_id);
        let protection =
            crate::auth::store_test_principal_root_protection(&data_root, &principal_id);
        let context = stored_passkey_principal_context(&data_root, &record).unwrap();
        let legacy_path = home_services_peer_contacts_path(&data_root, &context).unwrap();
        let legacy_state = HomeServicesPeerContactsState {
            schema: HOME_SERVICES_PEER_CONTACTS_SCHEMA.to_string(),
            principal_id,
            localhost_root: protection.localhost_root.clone(),
            updated_at: 11,
            contacts: BTreeMap::from([(
                "legacy-contact".to_string(),
                HomeServicesPeerContactRecord {
                    contact_id: "legacy-contact".to_string(),
                    peer_id: "legacy-peer".to_string(),
                    did: Some("did:key:zInvalid".to_string()),
                    display_name: "Legacy Contact".to_string(),
                    handle: Some("legacy".to_string()),
                    added_at: 10,
                    updated_at: 11,
                    source: "legacy".to_string(),
                },
            )]),
        };
        let legacy_bytes = serde_json::to_vec_pretty(&legacy_state).unwrap();
        crate::auth::write_principal_root_object(
            &data_root,
            &home_browser_principal_id(&context),
            &home_browser_localhost_root(&context),
            &home_services_peer_contacts_uri(&context),
            &legacy_path,
            &legacy_bytes,
        )
        .unwrap();
        let before = fs::read(&legacy_path).unwrap();

        let mut people = HomePeopleSummary {
            schema: "elastos.people.contacts/v1".to_string(),
            contact_count: 1,
            contacts: vec![HomePeopleContactSummary {
                contact_id: "room-contact".to_string(),
                remote_profile_did: None,
                added_at: 5,
                conversation_id: None,
                display_name: "Room Contact".to_string(),
                handle: None,
                relationship: "connected".to_string(),
                can_message: false,
                device_label: None,
                profile_card: None,
                last_seen_at: None,
                reachable: None,
                delivery_detail: None,
            }],
            service_offer_count: 0,
            service_offers: Vec::new(),
        };
        apply_profile_people_authority(&mut people, None).unwrap();

        assert_eq!(people.contact_count, 0);
        assert!(people.contacts.is_empty());
        assert_eq!(fs::read(&legacy_path).unwrap(), before);
    }
}

/// Stamps each accepted contact with whether its delivery device has an
/// unexpired presence heartbeat right now. `None` when presence is not
/// configured or holds no record of them: they may have chosen not to be
/// shown, and no basis is not the same fact as offline. Reuses the same
/// presence projection People's snapshot reads; this mints no new signal and
/// touches no store. Heartbeat-derived, so it stays out of the People
/// realtime signature the way `last_seen_at` does.
fn stamp_contact_reachability(
    people: &mut HomePeopleSummary,
    snapshot: &crate::collaboration_presence::CollaborationPresenceSnapshot,
    now: u64,
) {
    for contact in &mut people.contacts {
        let Some(profile_did) = contact.remote_profile_did.as_deref() else {
            continue;
        };
        if contact.relationship == "removed" || contact.relationship == "removed_you" {
            contact.reachable = Some(false);
            continue;
        }
        if contact.relationship == "connected" {
            contact.reachable = snapshot
                .records()
                .iter()
                .any(|record| record.sender_profile_did() == profile_did)
                .then(|| profile_reachable(snapshot, profile_did, now));
        }
    }
}

/// A waiting request to someone whose signed Profile this Home's contact
/// store does not hold is named from Community, as Chat's card names them, or
/// by the name they were chosen under in Public.
fn stamp_community_names(
    people: &mut HomePeopleSummary,
    read: &crate::collaboration_contact_store::CollaborationContactReadSnapshot<'_>,
    community_names: &std::collections::HashMap<String, String>,
    now: u64,
) -> anyhow::Result<()> {
    for contact in &mut people.contacts {
        if contact.relationship != "requested" {
            continue;
        }
        let Some(did) = contact.remote_profile_did.as_deref() else {
            continue;
        };
        let Some(name) = community_names.get(did) else {
            continue;
        };
        if read.display_name_for(did, now)?.is_none() {
            contact.display_name = name.clone();
        }
    }
    Ok(())
}

/// While the Community node refuses the Profile-contact operations (it runs
/// a release older than 0.8.0), each waiting request by DID says it can't
/// be delivered. Requests bound to a Discovery listing use the v1 operations
/// and keep their plain row. The outbox keeps retrying either way.
fn stamp_undeliverable_requests(
    people: &mut HomePeopleSummary,
    read: &crate::collaboration_contact_store::CollaborationContactReadSnapshot<'_>,
    service: &crate::collaboration_discovery_runtime::CollaborationDiscoveryService,
    now: u64,
) -> anyhow::Result<()> {
    if !service.profile_contact_delivery_unavailable() {
        return Ok(());
    }
    let waiting = read
        .outgoing_pending_requests(now)?
        .into_iter()
        .filter(|request| request.addressed_by_did)
        .map(|request| request.recipient_profile_did)
        .collect::<std::collections::HashSet<_>>();
    for contact in &mut people.contacts {
        if contact.relationship == "requested"
            && contact
                .remote_profile_did
                .as_deref()
                .is_some_and(|did| waiting.contains(did))
        {
            contact.delivery_detail =
                Some(crate::collaboration_discovery_runtime::PROFILE_CONTACT_UNDELIVERABLE_DETAIL);
        }
    }
    Ok(())
}

/// Whether `profile_did` has an unexpired presence heartbeat right now: the
/// one meaning of "reachable" for a contact.
pub(super) fn profile_reachable(
    snapshot: &crate::collaboration_presence::CollaborationPresenceSnapshot,
    profile_did: &str,
    now: u64,
) -> bool {
    snapshot
        .records()
        .iter()
        .any(|record| record.sender_profile_did() == profile_did && record.expires_at() > now)
}

fn apply_profile_people_authority(
    people: &mut HomePeopleSummary,
    contact_store: Option<
        &std::sync::Arc<crate::collaboration_contact_store::CollaborationContactStore>,
    >,
) -> anyhow::Result<()> {
    if let Some(store) = contact_store {
        *people = configured_people_summary_from_contact_store(store)?;
        return Ok(());
    }
    *people = HomePeopleSummary::default();
    Ok(())
}

fn apply_profile_people_authority_from_snapshot(
    people: &mut HomePeopleSummary,
    read: Option<&crate::collaboration_contact_store::CollaborationContactReadSnapshot<'_>>,
) -> anyhow::Result<()> {
    if let Some(read) = read {
        *people = configured_people_summary_from_snapshot(read)?;
        return Ok(());
    }
    *people = HomePeopleSummary::default();
    Ok(())
}

fn apply_services_peer_authority(
    data_dir: &std::path::Path,
    context: &HomeLaunchTokenContext,
    discovery_service: Option<
        &crate::collaboration_discovery_runtime::CollaborationDiscoveryService,
    >,
    services: &mut HomeServicesSummary,
) -> anyhow::Result<()> {
    let authority = contact_authority_to_open_home(data_dir, context, discovery_service)?;
    let read = authority
        .as_ref()
        .map(|authority| authority.store.read_only_snapshot())
        .transpose()?;
    apply_services_peer_authority_from_snapshot(data_dir, context, read.as_ref(), services)
}

fn apply_services_peer_authority_from_snapshot(
    data_dir: &std::path::Path,
    context: &HomeLaunchTokenContext,
    read: Option<&crate::collaboration_contact_store::CollaborationContactReadSnapshot<'_>>,
    services: &mut HomeServicesSummary,
) -> anyhow::Result<()> {
    let contacts = home_services_peer_contacts_state_from_snapshot(context, read)?;
    services.contact_names = contacts
        .contacts
        .values()
        .map(|contact| (contact.contact_id.clone(), contact.display_name.clone()))
        .collect();
    let mut remote_offers = contacts
        .contacts
        .values()
        .flat_map(|contact| {
            home_service_offers_for_people_contact(&HomePeopleContactSummary {
                contact_id: contact.contact_id.clone(),
                remote_profile_did: None,
                added_at: contact.added_at,
                conversation_id: None,
                display_name: contact.display_name.clone(),
                handle: contact.handle.clone(),
                relationship: "connected".to_string(),
                can_message: true,
                device_label: None,
                profile_card: None,
                last_seen_at: None,
                reachable: None,
                delivery_detail: None,
            })
        })
        .collect::<Vec<_>>();
    remote_offers.extend(home_configured_remote_exit_offers(data_dir));
    remote_offers.sort_by(|left, right| {
        left.service_kind
            .cmp(&right.service_kind)
            .then_with(|| left.display_name.cmp(&right.display_name))
            .then_with(|| left.offer_id.cmp(&right.offer_id))
    });
    services.remote_offer_count = remote_offers.len();
    services.remote_offers = remote_offers;
    Ok(())
}

pub(super) async fn people_profile_update(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Json(req): Json<PeopleProfileUpdateRequest>,
) -> Response {
    match people_page_context(&state, &headers) {
        Ok(context) => people_profile_update_for(&state, context, &req.display_name),
        Err(err) => home_error_response(err),
    }
}

pub(super) fn people_profile_update_for(
    state: &GatewayState,
    context: HomeLaunchTokenContext,
    display_name: &str,
) -> Response {
    if let Err(err) =
        crate::collaboration_profile_authority::require_profile_authority_passkey_binding(
            &state.data_dir,
            &home_browser_principal_id(&context),
            context.proof_binding_id(),
        )
    {
        return (StatusCode::FORBIDDEN, err.to_string()).into_response();
    }
    if let Err(err) = crate::collaboration_profile_authority::validate_profile_authority_update(
        &state.data_dir,
        display_name,
        None,
    ) {
        return home_error_response(err);
    }
    let existing_profile = match crate::collaboration_profile_authority::load_profile_authority(
        &state.data_dir,
        &home_browser_principal_id(&context),
        &home_browser_localhost_root(&context),
    ) {
        Ok(profile) => profile,
        Err(err) => return home_error_response(err),
    };
    if existing_profile.is_none() {
        let person = home_browser_principal_id(&context);
        if let Some(why) =
            crate::api::recovery_note::refuses_a_new_profile(&state.data_dir, &person)
        {
            return (StatusCode::CONFLICT, why).into_response();
        }
        let initialized = (|| {
            let principal = crate::auth::load_principal_for_proof_binding(
                &state.data_dir,
                context
                    .proof_binding_id()
                    .ok_or_else(|| anyhow::anyhow!("Profile requires passkey authority"))?,
            )?;
            crate::api::auth_gateway::initialize_local_profile(
                state,
                &principal,
                context.session_id(),
                display_name,
            )?;
            let auth_dir = home_launch_auth_data_dir(&state.data_dir);
            crate::principal_did::bind_active(&auth_dir, context.session_id()).map(|_| ())
        })();
        if let Err(err) = initialized {
            return home_error_response(err);
        }
        // Return the identity just established; a retried first-create must not
        // manufacture another Profile revision.
        super::take_up_changed_profile(state, &context);
        return match load_gateway_identity_summary_for_context(&state.data_dir, &context) {
            Ok(identity) => Json(identity.without_device_identity()).into_response(),
            Err(err) => home_error_response(err),
        };
    }
    if existing_profile
        .as_ref()
        .is_some_and(|profile| profile.document().display_name == display_name.trim())
    {
        return match load_gateway_identity_summary_for_context(&state.data_dir, &context) {
            Ok(identity) => Json(identity.without_device_identity()).into_response(),
            Err(err) => home_error_response(err),
        };
    }
    match update_profile_for_context(&state.data_dir, &context, display_name) {
        Ok(identity) => {
            super::take_up_changed_profile(state, &context);
            Json(identity.without_device_identity()).into_response()
        }
        Err(err) => home_error_response(err),
    }
}

/// The error of a person who has no Profile yet, as sharing gives it.
#[cfg(test)]
pub(super) fn sharing_needs_a_profile_for_test() -> anyhow::Error {
    ProfileRequiredError(PROFILE_REQUIRED_SERVICES_MESSAGE).into()
}

fn home_services_mutation_lock(data_dir: &std::path::Path) -> anyhow::Result<Arc<Mutex<()>>> {
    static LOCKS: OnceLock<Mutex<BTreeMap<std::path::PathBuf, Weak<Mutex<()>>>>> = OnceLock::new();
    let key = std::fs::canonicalize(data_dir)?;
    let mut locks = LOCKS
        .get_or_init(|| Mutex::new(BTreeMap::new()))
        .lock()
        .map_err(|_| anyhow::anyhow!("Services state is unavailable"))?;
    locks.retain(|_, lock| lock.strong_count() > 0);
    let entry = locks.entry(key).or_default();
    if let Some(lock) = entry.upgrade() {
        return Ok(lock);
    }
    let lock = Arc::new(Mutex::new(()));
    *entry = Arc::downgrade(&lock);
    Ok(lock)
}

/// Everything `context` shares, and everything their contacts could share or
/// have shared with them.
pub(super) async fn sharing_summary(
    data_dir: std::path::PathBuf,
    context: HomeLaunchTokenContext,
    discovery_service: Option<
        crate::collaboration_discovery_runtime::CollaborationDiscoveryService,
    >,
    provider_registry: Option<Arc<ProviderRegistry>>,
) -> anyhow::Result<HomeServicesSummary> {
    tokio::task::spawn_blocking(move || {
        if let Err(err) = home_services_sync_access_decisions(
            &data_dir,
            &context,
            discovery_service.as_ref(),
            provider_registry.as_deref(),
        ) {
            // Sync no longer dials. An unreachable-provider error cannot come
            // from merging a decision, and returning it here would skip the
            // summary after gossip has already moved on.
            tracing::warn!(
                error = %err,
                "could not sync Services access decisions"
            );
        }
        let mut home_state = home_state(&data_dir);
        apply_services_peer_authority(
            &data_dir,
            &context,
            discovery_service.as_ref(),
            &mut home_state.services,
        )?;
        apply_home_services_selection(&data_dir, &context, &mut home_state.services)?;
        Ok(home_state.services)
    })
    .await?
}

/// One change to what `context` shares, or to what they ask a contact for.
pub(super) async fn change_sharing(
    data_dir: std::path::PathBuf,
    context: HomeLaunchTokenContext,
    discovery_service: Option<
        crate::collaboration_discovery_runtime::CollaborationDiscoveryService,
    >,
    req: ServicesOfferUpdateRequest,
) -> anyhow::Result<HomeServicesSummary> {
    let _model_share_guard = if req.section.trim() == "mine" {
        Some(
            super::gateway_model_service::model_share_gate()
                .write()
                .await,
        )
    } else {
        None
    };
    tokio::task::spawn_blocking(move || {
        let mutation_lock = home_services_mutation_lock(&data_dir)?;
        let _guard = mutation_lock
            .lock()
            .map_err(|_| anyhow::anyhow!("Services state is unavailable"))?;
        let mut home_state = home_state(&data_dir);
        apply_services_peer_authority(
            &data_dir,
            &context,
            discovery_service.as_ref(),
            &mut home_state.services,
        )?;
        let offer_id = req.offer_id.trim();
        if offer_id.is_empty() {
            anyhow::bail!("service offer id is required");
        }
        let mut services_state = home_services_selection_state(&data_dir, &context)?;
        match req.section.trim() {
            "catalog" => {
                anyhow::ensure!(
                    req.selected,
                    "service offer model catalog check is required"
                );
                let offer = home_state
                    .services
                    .remote_offers
                    .iter()
                    .find(|offer| offer.offer_id == offer_id)
                    .ok_or_else(|| anyhow::anyhow!("service offer model is unavailable"))?;
                let refresh = services_state
                    .model_catalog_requests
                    .get(offer_id)
                    .is_none_or(|prior| now_ts().saturating_sub(prior.requested_at) >= 5);
                if refresh {
                    let query = home_services_request_model_catalog(
                        &data_dir,
                        &context,
                        discovery_service.as_ref(),
                        offer,
                    )?;
                    services_state
                        .model_catalog_requests
                        .retain(|id, catalog| id == offer_id || catalog.expires_at > now_ts());
                    if !services_state.model_catalog_requests.contains_key(offer_id)
                        && services_state.model_catalog_requests.len() >= 2
                    {
                        if let Some(oldest) = services_state
                            .model_catalog_requests
                            .iter()
                            .min_by_key(|(_, catalog)| catalog.requested_at)
                            .map(|(id, _)| id.clone())
                        {
                            services_state.model_catalog_requests.remove(&oldest);
                        }
                    }
                    services_state
                        .model_catalog_requests
                        .insert(offer_id.to_string(), query);
                }
            }
            "mine" => {
                if !home_state
                    .services
                    .local_offers
                    .iter()
                    .any(|offer| offer.offer_id == offer_id)
                {
                    anyhow::bail!("service offer is not available in Mine");
                }
                if crate::api::operator_has_hosted_offer(&data_dir, offer_id) {
                    require_admin_principal(&data_dir, &context)?;
                    crate::api::set_hosted_offer_share(
                        &data_dir,
                        offer_id,
                        req.selected,
                        req.terms_ack.as_deref(),
                    )?;
                } else if req.selected {
                    services_state.local_offer_ids.insert(offer_id.to_string());
                } else {
                    services_state.local_offer_ids.remove(offer_id);
                }
            }
            "others" => {
                let Some(offer) = home_state
                    .services
                    .remote_offers
                    .iter()
                    .find(|offer| offer.offer_id == offer_id)
                else {
                    anyhow::bail!("service offer is not available in Others");
                };
                if offer.source == "configured_remote_exit" {
                    if req.selected {
                        services_state.remote_offer_ids.insert(offer_id.to_string());
                    } else {
                        anyhow::bail!(
                            "configured remote Exit grants are managed by Exit Provider config"
                        );
                    }
                } else if req.selected {
                    let exact_model = if offer.service_kind == super::MODEL_SERVICE_KIND {
                        let id = req.model_offer_id.as_deref().ok_or_else(|| {
                            anyhow::anyhow!("service offer requires one named model before access")
                        })?;
                        let revision = req.model_offer_revision.as_deref().ok_or_else(|| {
                            anyhow::anyhow!("service offer requires a named model revision")
                        })?;
                        let catalog = services_state
                            .model_catalog_requests
                            .get(offer_id)
                            .filter(|catalog| catalog.expires_at > now_ts())
                            .ok_or_else(|| {
                                anyhow::anyhow!("service offer catalog expired; check models again")
                            })?;
                        let contact = home_services_peer_contact_record_for_offer(
                            &data_dir,
                            &context,
                            discovery_service.as_ref(),
                            offer,
                        )?;
                        anyhow::ensure!(
                            catalog.target_peer_id == contact.peer_id
                                && catalog
                                    .entries
                                    .iter()
                                    .any(|entry| { entry.id == id && entry.revision == revision }),
                            "service offer named model is no longer in the signed catalog"
                        );
                        Some((id, revision))
                    } else {
                        anyhow::ensure!(
                            req.model_offer_id.is_none() && req.model_offer_revision.is_none(),
                            "named model applies only to model service"
                        );
                        None
                    };
                    // A first request, or a fresh one after the earlier grant expired.
                    let expired_grant = services_state
                        .remote_offer_requests
                        .get(offer_id)
                        .is_some_and(|request| remote_offer_request_expired(request, now_ts()));
                    if offer.grant_required
                        && (!services_state.remote_offer_ids.contains(offer_id)
                            || expired_grant
                            || exact_model.is_some_and(|(id, revision)| {
                                services_state
                                    .remote_offer_requests
                                    .get(offer_id)
                                    .is_none_or(|prior| {
                                        prior.requested_model_offer_id.as_deref() != Some(id)
                                            || prior.requested_model_offer_revision.as_deref()
                                                != Some(revision)
                                    })
                            }))
                    {
                        let sent = home_services_send_access_request(
                            &data_dir,
                            &context,
                            discovery_service.as_ref(),
                            offer,
                            exact_model,
                        )
                        .map_err(|err| {
                            if profile_required_message(&err).is_some() {
                                err
                            } else {
                                anyhow::anyhow!("service access request delivery failed: {err}")
                            }
                        })?;
                        services_state.remote_offer_requests.insert(
                            offer_id.to_string(),
                            HomeServicesRemoteOfferRequestRecord {
                                grant_scope: Some(offer.grant_scope.clone()),
                                request_id: sent.request_id,
                                offer_id: offer_id.to_string(),
                                service_uri: offer.service_uri.clone(),
                                service_kind: offer.service_kind.clone(),
                                service_display_name: offer.display_name.clone(),
                                requested_model_offer_id: exact_model.map(|(id, _)| id.to_string()),
                                requested_model_offer_revision: exact_model
                                    .map(|(_, revision)| revision.to_string()),
                                target_peer_id: sent.target_peer_id,
                                created_at: sent.created_at,
                                updated_at: sent.created_at,
                                status: "requested".to_string(),
                                installed_remote_exit_id: None,
                                remote_engine_grant: None,
                                remote_model_grant: None,
                                pending_access_decision: None,
                                access_decision_sha256: None,
                            },
                        );
                    }
                    services_state.remote_offer_ids.insert(offer_id.to_string());
                } else {
                    services_state.remote_offer_ids.remove(offer_id);
                    services_state.remote_offer_requests.remove(offer_id);
                }
            }
            _ => anyhow::bail!("service section is invalid"),
        }
        services_state.updated_at = now_ts();
        home_save_services_selection_state(&data_dir, &context, &services_state)?;
        apply_home_services_selection(&data_dir, &context, &mut home_state.services)?;
        Ok(home_state.services)
    })
    .await?
}

fn home_services_selection_state_uri(context: &HomeLaunchTokenContext) -> String {
    format!(
        "{}/.AppData/ElastOS/Home/services-state.json",
        context.root().localhost_root()
    )
}

pub(super) fn principal_root_protected_object_inventory(
    localhost_root: &str,
) -> Vec<crate::auth::PrincipalRootProtectedObjectDeclarationV1> {
    [".AppData/ElastOS/Home", ".AppData/ElastOS/Profile"]
        .into_iter()
        .map(|relative| {
            crate::auth::PrincipalRootProtectedObjectDeclarationV1::root(format!(
                "{localhost_root}/{relative}"
            ))
        })
        .collect()
}

fn home_services_selection_state_path(
    data_dir: &std::path::Path,
    context: &HomeLaunchTokenContext,
) -> anyhow::Result<std::path::PathBuf> {
    rooted_localhost_fs_path(data_dir, &home_services_selection_state_uri(context))
        .ok_or_else(|| anyhow::anyhow!("invalid Services state root"))
}

fn home_services_default_selection_state(
    context: &HomeLaunchTokenContext,
) -> HomeServicesSelectionState {
    HomeServicesSelectionState {
        schema: HOME_SERVICES_STATE_SCHEMA.to_string(),
        principal_id: context.principal_id().to_string(),
        localhost_root: context.root().localhost_root().to_string(),
        updated_at: 0,
        local_offer_ids: BTreeSet::new(),
        remote_offer_ids: BTreeSet::new(),
        remote_offer_requests: BTreeMap::new(),
        model_catalog_requests: BTreeMap::new(),
    }
}

fn home_services_selection_state(
    data_dir: &std::path::Path,
    context: &HomeLaunchTokenContext,
) -> anyhow::Result<HomeServicesSelectionState> {
    let default_state = home_services_default_selection_state(context);
    let path = home_services_selection_state_path(data_dir, context)?;
    if !path.is_file() {
        return Ok(default_state);
    };
    let raw = match crate::auth::read_principal_root_object_resolved(
        data_dir,
        context.root(),
        &home_services_selection_state_uri(context),
        &path,
    ) {
        Ok(raw) => raw,
        Err(err) if is_unencrypted_principal_root_state(&err) => return Ok(default_state),
        Err(err) if is_missing_principal_root_state_file(&err) => return Ok(default_state),
        Err(err) if is_damaged_home_state(&err) => {
            warn_damaged_home_state(&path, &err);
            return Ok(default_state);
        }
        Err(err) => return Err(err).with_context(|| format!("could not read {}", path.display())),
    };
    if raw.len() > HOME_SERVICES_STATE_MAX_BYTES {
        tracing::warn!(
            path = %path.display(),
            bytes = raw.len(),
            "ignored oversized Home services state"
        );
        return Ok(default_state);
    }
    let mut state: HomeServicesSelectionState = match serde_json::from_slice(&raw) {
        Ok(state) => state,
        Err(err) => {
            tracing::warn!(
                path = %path.display(),
                error = %err,
                "ignored invalid Home services state"
            );
            return Ok(default_state);
        }
    };
    if state.principal_id != default_state.principal_id
        || state.localhost_root != default_state.localhost_root
    {
        return Ok(default_state);
    }
    if state.schema.trim().is_empty() {
        state.schema = HOME_SERVICES_STATE_SCHEMA.to_string();
    } else if state.schema != HOME_SERVICES_STATE_SCHEMA {
        tracing::warn!(
            path = %path.display(),
            schema = %state.schema,
            "ignored unsupported Home services state schema"
        );
        return Ok(default_state);
    }
    Ok(state)
}

fn home_save_services_selection_state(
    data_dir: &std::path::Path,
    context: &HomeLaunchTokenContext,
    state: &HomeServicesSelectionState,
) -> anyhow::Result<()> {
    let path = home_services_selection_state_path(data_dir, context)?;
    let raw = serde_json::to_vec_pretty(state)?;
    if raw.len() > HOME_SERVICES_STATE_MAX_BYTES {
        anyhow::bail!("Services state is too large");
    }
    write_home_state_object_resolved(
        data_dir,
        context.root(),
        &home_services_selection_state_uri(context),
        &path,
        &raw,
    )
    .map_err(|err| home_state_write_error(err, &path))
}

/// Keeps a damaged-file refusal on top, where responses show it.
fn home_state_write_error(err: anyhow::Error, path: &std::path::Path) -> anyhow::Error {
    if is_damaged_home_state(&err) {
        err
    } else {
        err.context(format!("could not write {}", path.display()))
    }
}

fn home_services_requests_state_uri(context: &HomeLaunchTokenContext) -> String {
    format!(
        "{}/.AppData/ElastOS/Home/services-requests.json",
        context.root().localhost_root()
    )
}

fn home_services_requests_state_path(
    data_dir: &std::path::Path,
    context: &HomeLaunchTokenContext,
) -> anyhow::Result<std::path::PathBuf> {
    rooted_localhost_fs_path(data_dir, &home_services_requests_state_uri(context))
        .ok_or_else(|| anyhow::anyhow!("invalid Services requests state root"))
}

fn home_services_default_requests_state(
    context: &HomeLaunchTokenContext,
) -> HomeServicesRequestsState {
    HomeServicesRequestsState {
        schema: HOME_SERVICES_REQUESTS_SCHEMA.to_string(),
        principal_id: context.principal_id().to_string(),
        localhost_root: context.root().localhost_root().to_string(),
        updated_at: 0,
        requests: BTreeMap::new(),
        catalog_last_response_at: BTreeMap::new(),
        pending_model_catalogs: BTreeMap::new(),
    }
}

fn home_services_requests_state(
    data_dir: &std::path::Path,
    context: &HomeLaunchTokenContext,
) -> anyhow::Result<HomeServicesRequestsState> {
    let default_state = home_services_default_requests_state(context);
    let path = home_services_requests_state_path(data_dir, context)?;
    if !path.is_file() {
        return Ok(default_state);
    }
    let raw = match crate::auth::read_principal_root_object_resolved(
        data_dir,
        context.root(),
        &home_services_requests_state_uri(context),
        &path,
    ) {
        Ok(raw) => raw,
        Err(err) if is_damaged_home_state(&err) => {
            warn_damaged_home_state(&path, &err);
            return Ok(default_state);
        }
        Err(err) => return Err(err).with_context(|| format!("could not read {}", path.display())),
    };
    if raw.len() > HOME_SERVICES_REQUESTS_MAX_BYTES {
        anyhow::bail!("Services requests state is too large");
    }
    let mut state: HomeServicesRequestsState = serde_json::from_slice(&raw)
        .with_context(|| format!("invalid Services requests state at {}", path.display()))?;
    if state.principal_id != default_state.principal_id
        || state.localhost_root != default_state.localhost_root
    {
        return Ok(default_state);
    }
    if state.schema.trim().is_empty() {
        state.schema = HOME_SERVICES_REQUESTS_SCHEMA.to_string();
    }
    Ok(state)
}

fn home_save_services_requests_state(
    data_dir: &std::path::Path,
    context: &HomeLaunchTokenContext,
    state: &HomeServicesRequestsState,
) -> anyhow::Result<()> {
    let path = home_services_requests_state_path(data_dir, context)?;
    let raw = serde_json::to_vec_pretty(state)?;
    if raw.len() > HOME_SERVICES_REQUESTS_MAX_BYTES {
        anyhow::bail!("Services requests state is too large");
    }
    write_home_state_object_resolved(
        data_dir,
        context.root(),
        &home_services_requests_state_uri(context),
        &path,
        &raw,
    )
    .map_err(|err| home_state_write_error(err, &path))
}

fn home_services_peer_contact_record_for_offer(
    data_dir: &std::path::Path,
    context: &HomeLaunchTokenContext,
    discovery_service: Option<
        &crate::collaboration_discovery_runtime::CollaborationDiscoveryService,
    >,
    offer: &HomeServiceOfferSummary,
) -> anyhow::Result<HomeServicesPeerContactRecord> {
    let contact_id = offer
        .contact_id
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| anyhow::anyhow!("service offer is not tied to a person"))?;
    let contacts = home_services_peer_contacts_state(data_dir, context, discovery_service)?;
    contacts
        .contacts
        .get(contact_id)
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("service offer person is not connected through People"))
}

fn home_services_new_access_request_id(target_peer_id: &str) -> anyhow::Result<String> {
    let mut bytes = [0u8; 16];
    getrandom::getrandom(&mut bytes)
        .map_err(|err| anyhow::anyhow!("service request id rng: {err}"))?;
    Ok(format!(
        "service-request:{}:{}",
        target_peer_id,
        hex::encode(bytes)
    ))
}

fn home_services_request_id_is_valid(request_id: &str) -> bool {
    let value = request_id.trim();
    !value.is_empty()
        && value.len() <= 256
        && value
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == ':' || ch == '-' || ch == '_')
}

fn home_services_payload_text(
    payload: &serde_json::Value,
    field: &str,
    max_len: usize,
) -> Option<String> {
    payload
        .get(field)
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty() && value.len() <= max_len)
        .map(ToOwned::to_owned)
}

fn home_services_local_exit_shared(
    data_dir: &std::path::Path,
    context: &HomeLaunchTokenContext,
) -> anyhow::Result<bool> {
    Ok(home_services_selection_state(data_dir, context)?
        .local_offer_ids
        .contains(HOME_BROWSER_EXIT_LOCAL_OFFER_ID))
}

// The owner can stop sharing for the whole Home. Grant checks above still
// require the account that issued the grant to share its own Exit.
pub(super) fn shared_exit_settings_time(data_dir: &std::path::Path) -> anyhow::Result<Option<u64>> {
    let mut latest = None;
    let mut unreadable = false;
    for (principal, _) in exit_principals(data_dir)? {
        let Some(context) = ctx_or_warn(data_dir, &principal, "shared_exit_settings_time") else {
            continue;
        };
        let selection = match home_services_selection_state(data_dir, &context) {
            Ok(selection) => selection,
            Err(err) => {
                tracing::warn!(
                    principal_id = %principal.principal_id,
                    error = %err,
                    "shared_exit_settings_time: services state unreadable; skipped"
                );
                unreadable = true;
                continue;
            }
        };
        if selection
            .local_offer_ids
            .contains(HOME_BROWSER_EXIT_LOCAL_OFFER_ID)
        {
            latest = latest.max(Some(selection.updated_at));
        }
    }
    if unreadable && latest.is_none() {
        anyhow::bail!("shared Exit settings are unreadable");
    }
    Ok(latest)
}

fn home_services_supported_request(kind: &str, uri: &str) -> bool {
    (kind == HOME_REMOTE_EXIT_SERVICE_KIND && uri == HOME_BROWSER_EXIT_PEER_SERVICE_URI)
        || (kind == crate::carrier::ENGINE_SERVICE_KIND
            && uri == crate::carrier::ENGINE_SERVICE_URI)
        || (kind == super::MODEL_SERVICE_KIND && uri == super::MODEL_SERVICE_URI)
}

/// The one place that binds a service kind to the offer-id suffix of a
/// contact's Others card. Card builders and decision filters both use it.
pub(super) fn home_services_contact_offer_suffix(kind: &str) -> &'static str {
    if kind == crate::carrier::ENGINE_SERVICE_KIND {
        "browser-engine"
    } else if kind == super::MODEL_SERVICE_KIND {
        "model"
    } else {
        "browser-exit"
    }
}

pub(super) fn home_services_contact_offer_id(contact_id: &str, kind: &str) -> String {
    format!(
        "offer:{contact_id}:{}",
        home_services_contact_offer_suffix(kind)
    )
}

fn home_services_local_model_shared(
    data_dir: &std::path::Path,
    context: &HomeLaunchTokenContext,
) -> anyhow::Result<bool> {
    Ok(home_services_selection_state(data_dir, context)?
        .local_offer_ids
        .contains(super::MODEL_LOCAL_OFFER))
}

pub(super) const SHARED_MODELS_UNREADABLE: &str = "Home cannot read which models are shared.";

/// A share state file as System reports it. Only a file that is not there
/// means nothing was saved; any other file must be whole and this account's.
fn strict_share_state<T: serde::de::DeserializeOwned>(
    data_dir: &std::path::Path,
    context: &HomeLaunchTokenContext,
    uri: &str,
    path: &std::path::Path,
    max_bytes: usize,
    owner_and_schema: impl Fn(&T) -> (&str, &str, &str),
    schema: &str,
) -> anyhow::Result<Option<T>> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) => {
            anyhow::ensure!(metadata.is_file(), "share state is not a regular file");
            // Refused before a byte is read. Encrypted, a file of `max_bytes`
            // takes 4/3 of that and a short label.
            anyhow::ensure!(
                metadata.len() <= 2 * max_bytes as u64,
                "share state is too large"
            );
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err.into()),
    }
    let raw =
        crate::auth::read_principal_root_object_resolved(data_dir, context.root(), uri, path)?;
    anyhow::ensure!(raw.len() <= max_bytes, "share state is too large");
    let state: T = serde_json::from_slice(&raw)?;
    let (principal_id, localhost_root, saved_schema) = owner_and_schema(&state);
    anyhow::ensure!(
        principal_id == context.principal_id() && localhost_root == context.root().localhost_root(),
        "share state belongs to another account"
    );
    // The other readers accept a blank schema, so a share in such a file is live.
    anyhow::ensure!(
        saved_schema.trim().is_empty() || saved_schema == schema,
        "share state has another format"
    );
    Ok(Some(state))
}

fn strict_services_selection_state(
    data_dir: &std::path::Path,
    context: &HomeLaunchTokenContext,
) -> anyhow::Result<HomeServicesSelectionState> {
    Ok(strict_share_state(
        data_dir,
        context,
        &home_services_selection_state_uri(context),
        &home_services_selection_state_path(data_dir, context)?,
        HOME_SERVICES_STATE_MAX_BYTES,
        |state: &HomeServicesSelectionState| {
            (&state.principal_id, &state.localhost_root, &state.schema)
        },
        HOME_SERVICES_STATE_SCHEMA,
    )?
    .unwrap_or_else(|| home_services_default_selection_state(context)))
}

fn strict_services_requests_state(
    data_dir: &std::path::Path,
    context: &HomeLaunchTokenContext,
) -> anyhow::Result<HomeServicesRequestsState> {
    Ok(strict_share_state(
        data_dir,
        context,
        &home_services_requests_state_uri(context),
        &home_services_requests_state_path(data_dir, context)?,
        HOME_SERVICES_REQUESTS_MAX_BYTES,
        |state: &HomeServicesRequestsState| {
            (&state.principal_id, &state.localhost_root, &state.schema)
        },
        HOME_SERVICES_REQUESTS_SCHEMA,
    )?
    .unwrap_or_else(|| home_services_default_requests_state(context)))
}

fn model_share_accounts(
    data_dir: &std::path::Path,
) -> anyhow::Result<Vec<crate::auth::PrincipalRecord>> {
    let principals = crate::auth::active_passkey_principals(data_dir)?;
    anyhow::ensure!(principals.len() <= 64, "{SHARED_MODELS_UNREADABLE}");
    Ok(passkey_principals_once(principals)
        .into_iter()
        .map(|(principal, _)| principal)
        .collect())
}

fn model_share_account_contexts(
    data_dir: &std::path::Path,
) -> anyhow::Result<Vec<HomeLaunchTokenContext>> {
    model_share_accounts(data_dir)?
        .into_iter()
        .map(|principal| stored_passkey_principal_context(data_dir, &principal))
        .collect()
}

#[derive(Debug, Clone, serde::Serialize)]
pub(super) struct SystemSharedModelLine {
    id: String,
    name: String,
    people: usize,
    can_stop: bool,
}

fn current_model_grant(record: &HomeServiceAccessRequestRecord, now: u64) -> bool {
    record.status == "approved"
        && record.service_kind == super::MODEL_SERVICE_KIND
        && record
            .grant_expires_at
            .is_some_and(|expires_at| expires_at > now)
}

fn grant_person_key(record: &HomeServiceAccessRequestRecord) -> String {
    record
        .requester_principal_id
        .as_deref()
        .or(record.requester_did.as_deref())
        .unwrap_or(record.request_id.as_str())
        .to_string()
}

/// Home's list decides. Only a grant for a connection that has left the list
/// falls back to the ids Home gives its own hosted connections.
fn grant_is_hosted(
    record: &HomeServiceAccessRequestRecord,
    listed: &BTreeMap<String, bool>,
) -> bool {
    record
        .requested_model_offer_id
        .iter()
        .chain(&record.approved_offer_ids)
        .any(|id| {
            listed
                .get(id)
                .copied()
                .unwrap_or_else(|| crate::api::model_provider_config::is_hosted_offer_id(id))
        })
}

fn grant_matches_hosted(record: &HomeServiceAccessRequestRecord, offer_id: &str) -> bool {
    record.requested_model_offer_id.as_deref() == Some(offer_id)
        || record.approved_offer_ids.contains(offer_id)
}

fn collect_shared_model_people(
    data_dir: &std::path::Path,
    contexts: &[HomeLaunchTokenContext],
    listed: &BTreeMap<String, bool>,
    hosted_offer_id: Option<&str>,
) -> anyhow::Result<usize> {
    let now = now_ts();
    let mut people = BTreeSet::new();
    for context in contexts {
        let state = strict_services_requests_state(data_dir, context)?;
        for record in state.requests.values() {
            if !current_model_grant(record, now) {
                continue;
            }
            let matches = match hosted_offer_id {
                Some(offer_id) => grant_matches_hosted(record, offer_id),
                None => !grant_is_hosted(record, listed),
            };
            if matches {
                people.insert(grant_person_key(record));
            }
        }
    }
    Ok(people.len())
}

pub(super) fn system_shared_models(
    data_dir: &std::path::Path,
    can_stop_hosted: bool,
) -> anyhow::Result<Vec<SystemSharedModelLine>> {
    let contexts = model_share_account_contexts(data_dir)?;
    let mut local_shared = false;
    for context in &contexts {
        if strict_services_selection_state(data_dir, context)?
            .local_offer_ids
            .contains(super::MODEL_LOCAL_OFFER)
        {
            local_shared = true;
        }
    }
    let listed = crate::api::model_provider_config::listed_offers_hosted(data_dir)?;
    let hosted_shared = crate::api::model_provider_config::shared_hosted_offers(data_dir)?;
    let mut lines = Vec::new();
    if local_shared {
        lines.push(SystemSharedModelLine {
            id: super::MODEL_LOCAL_OFFER.to_string(),
            name: "AI model".to_string(),
            people: collect_shared_model_people(data_dir, &contexts, &listed, None)?,
            can_stop: can_stop_hosted,
        });
    }
    for (id, name) in hosted_shared {
        lines.push(SystemSharedModelLine {
            people: collect_shared_model_people(data_dir, &contexts, &listed, Some(&id))?,
            id,
            name,
            can_stop: can_stop_hosted,
        });
    }
    Ok(lines)
}

/// Stops every account it can read. One it cannot read is never reported as
/// stopped and never overwritten.
pub(super) fn stop_local_model_share(data_dir: &std::path::Path) -> anyhow::Result<()> {
    let mutation_lock = home_services_mutation_lock(data_dir)?;
    let _guard = mutation_lock
        .lock()
        .map_err(|_| anyhow::anyhow!("Services state is unavailable"))?;
    let mut unreadable = false;
    for context in model_share_account_contexts(data_dir)? {
        let mut state = match strict_services_selection_state(data_dir, &context) {
            Ok(state) => state,
            Err(err) => {
                tracing::warn!(error = %err, "stop_local_model_share: share state unreadable");
                unreadable = true;
                continue;
            }
        };
        if state.local_offer_ids.remove(super::MODEL_LOCAL_OFFER) {
            state.updated_at = now_ts();
            home_save_services_selection_state(data_dir, &context, &state)?;
        }
    }
    anyhow::ensure!(!unreadable, "{SHARED_MODELS_UNREADABLE}");
    Ok(())
}

pub(in crate::api::gateway) fn local_model_offer_is_shared(
    data_dir: &std::path::Path,
    principal_id: &str,
) -> bool {
    let root = match crate::auth::ResolvedPrincipalRoot::resolve(data_dir, data_dir, principal_id) {
        Ok(root) => root,
        Err(err) => {
            tracing::warn!(
                principal_id = %principal_id,
                error = %err,
                "local_model_offer_is_shared: principal root unresolved; offer not shared"
            );
            return false;
        }
    };
    let context = HomeLaunchTokenContext::resolved(root, String::new(), None, String::new());
    home_services_local_model_shared(data_dir, &context).unwrap_or(false)
}

fn home_services_local_engine_shared(
    data_dir: &std::path::Path,
    context: &HomeLaunchTokenContext,
) -> anyhow::Result<bool> {
    Ok(home_services_selection_state(data_dir, context)?
        .local_offer_ids
        .contains(crate::carrier::ENGINE_LOCAL_OFFER))
}

fn home_services_request_shared(
    data_dir: &std::path::Path,
    context: &HomeLaunchTokenContext,
    request: &HomeServiceAccessRequestRecord,
) -> anyhow::Result<bool> {
    if request.service_kind == crate::carrier::ENGINE_SERVICE_KIND
        && request.service_uri == crate::carrier::ENGINE_SERVICE_URI
    {
        home_services_local_engine_shared(data_dir, context)
    } else if request.service_kind == super::MODEL_SERVICE_KIND
        && request.service_uri == super::MODEL_SERVICE_URI
    {
        Ok(home_services_local_model_shared(data_dir, context)?
            || crate::api::any_hosted_model_shared(data_dir))
    } else if request.service_kind == HOME_REMOTE_EXIT_SERVICE_KIND
        && request.service_uri == HOME_BROWSER_EXIT_PEER_SERVICE_URI
    {
        home_services_local_exit_shared(data_dir, context)
    } else {
        Ok(false)
    }
}

/// How long a Home waits on the line for the contact it wants to tell something.
const HOME_SERVICES_MEET_WAIT_MS: u64 = 5_000;

/// Contacts who share something, and those who asked them for it, meet on one
/// line. This Home is on it only then: everybody there learns its address, also
/// contacts of contacts.
fn home_services_meet_on_the_line(
    runtime: &ServicesPeerRuntimeBlocking,
    peer_id: &str,
) -> anyhow::Result<()> {
    services_peer_gossip_join_blocking(runtime, HOME_SERVICES_REQUESTS_TOPIC, "dht")?;
    services_peer_provider_request_blocking(
        &runtime.transport,
        "gossip_join_peers",
        serde_json::json!({
            "topic": HOME_SERVICES_REQUESTS_TOPIC,
            "peers": [peer_id],
            "wait_ms": HOME_SERVICES_MEET_WAIT_MS,
        }),
    )
    .map(|_| ())
}

/// Whether an answer to this request can still come, or can still end what the
/// earlier answer allowed.
fn remote_offer_request_is_open(request: &HomeServicesRemoteOfferRequestRecord, now: u64) -> bool {
    request.pending_access_decision.is_some()
        || match request.status.as_str() {
            "denied" => false,
            _ => !remote_offer_request_expired(request, now),
        }
}

/// The other Home answers a catalog request for so long, and the answer counts
/// for so long.
fn model_catalog_is_open(catalog: &HomeServicesModelCatalogRecord, now: u64) -> bool {
    catalog.expires_at > now
        || now.saturating_sub(catalog.requested_at) <= HOME_MODEL_CATALOG_TTL_SECS
}

/// Whether this person shares something or has somebody's request to answer.
fn home_services_answer_on_the_line(
    data_dir: &std::path::Path,
    context: &HomeLaunchTokenContext,
) -> anyhow::Result<bool> {
    let requests = home_services_requests_state(data_dir, context)?;
    Ok(crate::api::any_hosted_model_shared(data_dir)
        || !home_services_selection_state(data_dir, context)?
            .local_offer_ids
            .is_empty()
        || !requests.pending_model_catalogs.is_empty()
        || requests
            .requests
            .values()
            .any(|request| request.status == "pending"))
}

/// Leaves the line when nobody on this Home needs it any more. An account that
/// cannot be read keeps the Home on it.
fn home_services_leave_unneeded_line(
    data_dir: &std::path::Path,
    discovery_service: &crate::collaboration_discovery_runtime::CollaborationDiscoveryService,
    principals: &[crate::auth::PrincipalRecord],
) -> anyhow::Result<()> {
    if !discovery_service.is_on_services_line() {
        return Ok(());
    }
    let mutation_lock = home_services_mutation_lock(data_dir)?;
    let _guard = mutation_lock
        .lock()
        .map_err(|_| anyhow::anyhow!("Services state is unavailable"))?;
    let now = now_ts();
    for principal in principals {
        let context = stored_passkey_principal_context(data_dir, principal)?;
        let selection = home_services_selection_state(data_dir, &context)?;
        let needed = home_services_answer_on_the_line(data_dir, &context)?
            || selection
                .remote_offer_requests
                .values()
                .any(|request| remote_offer_request_is_open(request, now))
            || selection
                .model_catalog_requests
                .values()
                .any(|catalog| model_catalog_is_open(catalog, now));
        if needed
            && !home_services_peer_contacts_state(data_dir, &context, Some(discovery_service))?
                .contacts
                .is_empty()
        {
            return Ok(());
        }
    }
    discovery_service.leave_services_line_blocking(HOME_SERVICES_REQUESTS_TOPIC)
}

fn home_services_send_access_request(
    data_dir: &std::path::Path,
    context: &HomeLaunchTokenContext,
    discovery_service: Option<
        &crate::collaboration_discovery_runtime::CollaborationDiscoveryService,
    >,
    offer: &HomeServiceOfferSummary,
    exact_model: Option<(&str, &str)>,
) -> anyhow::Result<HomeServiceAccessRequestSent> {
    if !home_services_supported_request(&offer.service_kind, &offer.service_uri) {
        anyhow::bail!("only Browser Engine, Exit and model service requests are supported");
    }
    let contact =
        home_services_peer_contact_record_for_offer(data_dir, context, discovery_service, offer)?;
    let target_peer_id = contact.peer_id.trim();
    if target_peer_id.is_empty() {
        anyhow::bail!("service offer person has no Carrier peer route");
    }
    let runtime = services_attach_peer_runtime_blocking(data_dir, discovery_service)?;
    home_services_meet_on_the_line(&runtime, target_peer_id)?;
    let requester_did = home_services_local_device_did(data_dir)?;
    let profile = require_home_room_profile_card_projection_for_context(
        data_dir,
        context,
        PROFILE_REQUIRED_SERVICES_MESSAGE,
    )?;
    let requester_display_name = profile.display_name.clone();
    let requester_handle = profile.handle.clone();
    let created_at = now_ts();
    let request_id = home_services_new_access_request_id(target_peer_id)?;
    let mut payload = serde_json::json!({
        "schema": "elastos.service-access-request/v1",
        "kind": "service_access_request",
        "request_id": &request_id,
        "target_peer_id": target_peer_id,
        "requester_peer_id": &runtime.peer_id,
        "requester_did": requester_did,
        "requester_principal_id": &context.principal_id(),
        "display_name": requester_display_name,
        "handle": requester_handle,
        "offer_id": &offer.offer_id,
        "service_uri": &offer.service_uri,
        "service_kind": &offer.service_kind,
        "service_display_name": &offer.display_name,
        "grant_scope": &offer.grant_scope,
        "created_at": created_at,
    });
    if let Some((id, revision)) = exact_model {
        anyhow::ensure!(
            offer.service_kind == super::MODEL_SERVICE_KIND
                && super::gateway_model_service::safe_id(id, 256)
                && super::gateway_model_service::valid_offer_execution_revision(revision),
            "invalid named model request"
        );
        payload["model_offer_id"] = serde_json::json!(id);
        payload["model_offer_revision"] = serde_json::json!(revision);
    }
    crate::carrier::sign_service_message(data_dir, &mut payload)?;
    home_services_tell(
        &runtime,
        target_peer_id,
        &requester_display_name,
        &payload,
        created_at,
    )?;
    Ok(HomeServiceAccessRequestSent {
        request_id,
        target_peer_id: target_peer_id.to_string(),
        created_at,
    })
}

fn home_services_request_model_catalog(
    data_dir: &std::path::Path,
    context: &HomeLaunchTokenContext,
    discovery_service: Option<
        &crate::collaboration_discovery_runtime::CollaborationDiscoveryService,
    >,
    offer: &HomeServiceOfferSummary,
) -> anyhow::Result<HomeServicesModelCatalogRecord> {
    anyhow::ensure!(
        offer.service_kind == super::MODEL_SERVICE_KIND
            && offer.service_uri == super::MODEL_SERVICE_URI,
        "model catalog requires a connected person's model service"
    );
    let contact =
        home_services_peer_contact_record_for_offer(data_dir, context, discovery_service, offer)?;
    let runtime = services_attach_peer_runtime_blocking(data_dir, discovery_service)?;
    home_services_meet_on_the_line(&runtime, &contact.peer_id)?;
    let request_id = home_services_new_access_request_id(&contact.peer_id)?;
    let requested_at = now_ts();
    let mut payload = serde_json::json!({
        "schema":"elastos.model-offer-catalog-request/v1",
        "kind":"model_offer_catalog_request",
        "request_id":request_id,
        "target_peer_id":contact.peer_id,
        "requester_peer_id":runtime.peer_id,
        "requester_did":home_services_local_device_did(data_dir)?,
        "requester_principal_id":context.principal_id(),
        "created_at":requested_at,
    });
    crate::carrier::sign_service_message(data_dir, &mut payload)?;
    home_services_tell(
        &runtime,
        &contact.peer_id,
        "Services",
        &payload,
        requested_at,
    )?;
    Ok(HomeServicesModelCatalogRecord {
        request_id,
        target_peer_id: contact.peer_id,
        requested_at,
        responded_at: 0,
        expires_at: 0,
        entries: Vec::new(),
    })
}

fn home_services_send_model_catalog_response(
    data_dir: &std::path::Path,
    context: &HomeLaunchTokenContext,
    discovery_service: Option<
        &crate::collaboration_discovery_runtime::CollaborationDiscoveryService,
    >,
    runtime: &ServicesPeerRuntimeBlocking,
    registry: &elastos_runtime::provider::ProviderRegistry,
    request: &HomePendingModelCatalogRequest,
) -> anyhow::Result<()> {
    let contacts = home_services_peer_contacts_state(data_dir, context, discovery_service)?;
    anyhow::ensure!(
        contacts.contacts.values().any(|contact| {
            contact.peer_id == request.requester_peer_id
                && contact.did.as_deref() == Some(request.requester_did.as_str())
        }),
        "model catalog contact is unavailable"
    );
    let requester_peer_id = &request.requester_peer_id;
    let requester_principal_id = &request.requester_principal_id;
    let request_id = &request.request_id;
    let created_at = request.created_at;
    let now = now_ts();
    anyhow::ensure!(
        created_at > 0
            && created_at <= now.saturating_add(30)
            && now.saturating_sub(created_at) <= HOME_MODEL_CATALOG_TTL_SECS,
        "model catalog request expired"
    );
    let listed = tokio::runtime::Handle::current().block_on(async {
        tokio::time::timeout(
            Duration::from_secs(3),
            registry.send_raw("model", &serde_json::json!({"op":"offers_list"})),
        )
        .await
    })??;
    let offers = super::gateway_model_service::shareable_offers_for_home(
        &listed,
        data_dir,
        home_services_local_model_shared(data_dir, context)?,
    );
    let mut entries = Vec::new();
    for offer in offers {
        if offer["operation"] != "text.generate" {
            continue;
        }
        let id = offer["id"]
            .as_str()
            .filter(|id| super::gateway_model_service::safe_id(id, 256))
            .ok_or_else(|| anyhow::anyhow!("shared model id is invalid"))?;
        let title = offer["title"]
            .as_str()
            .filter(|title| !title.is_empty() && title.len() <= 128)
            .ok_or_else(|| anyhow::anyhow!("shared model title is invalid"))?;
        let revision = super::gateway_model_service::offer_execution_revision(&listed, id)
            .ok_or_else(|| anyhow::anyhow!("shared model revision is unavailable"))?;
        entries.push(HomeServicesModelCatalogEntry {
            id: id.to_string(),
            title: title.to_string(),
            revision: revision.to_string(),
        });
    }
    anyhow::ensure!(
        entries.len() <= HOME_MODEL_CATALOG_MAX_OFFERS,
        "shared model catalog exceeds its bound"
    );
    services_gossip_join_known_peers_blocking(
        runtime,
        HOME_SERVICES_REQUESTS_TOPIC,
        std::slice::from_ref(requester_peer_id),
    )?;
    let mut payload = serde_json::json!({
        "schema":"elastos.model-offer-catalog/v1",
        "kind":"model_offer_catalog",
        "request_id":request_id,
        "target_requester_peer_id":requester_peer_id,
        "target_requester_principal_id":requester_principal_id,
        "provider_peer_id":runtime.peer_id,
        "created_at":now,
        "expires_at":now.saturating_add(HOME_MODEL_CATALOG_TTL_SECS),
        "offers":entries,
    });
    crate::carrier::sign_service_message(data_dir, &mut payload)?;
    home_services_tell(runtime, requester_peer_id, "Services", &payload, now)
}

/// Sends one signed message to one Home on the line. It counts as sent only while
/// that Home is there: nobody else on the line keeps it for later.
fn home_services_tell(
    runtime: &ServicesPeerRuntimeBlocking,
    peer_id: &str,
    sender: &str,
    payload: &serde_json::Value,
    ts: u64,
) -> anyhow::Result<()> {
    let response = services_peer_provider_request_blocking(
        &runtime.transport,
        "gossip_send",
        serde_json::json!({
            "topic": HOME_SERVICES_REQUESTS_TOPIC,
            "to": peer_id,
            "sender_id": &runtime.peer_id,
            "sender": sender,
            "message": payload.to_string(),
            "ts": ts,
        }),
    )?;
    let remote_peer_count = response
        .get("data")
        .and_then(|data| data.get("remote_peer_count"))
        .and_then(serde_json::Value::as_u64)
        .unwrap_or_default();
    let local_only = response
        .get("broadcast")
        .and_then(serde_json::Value::as_str)
        == Some("local_only");
    if local_only || remote_peer_count == 0 {
        anyhow::bail!(
            "Carrier service access request was not delivered to the other person's device ({})",
            crate::carrier::SERVICE_PROVIDER_UNREACHABLE
        );
    }
    Ok(())
}

fn home_services_send_access_decision(
    data_dir: &std::path::Path,
    context: &HomeLaunchTokenContext,
    discovery_service: Option<
        &crate::collaboration_discovery_runtime::CollaborationDiscoveryService,
    >,
    request: &HomeServiceAccessRequestRecord,
    decision: &str,
    created_at: u64,
) -> anyhow::Result<()> {
    if !matches!(decision, "approved" | "denied") {
        anyhow::bail!("service access request decision is invalid");
    }
    let target_peer_id = request.requester_peer_id.trim();
    if target_peer_id.is_empty() {
        anyhow::bail!("service access request has no requester peer route");
    }
    let runtime = services_attach_peer_runtime_blocking(data_dir, discovery_service)?;
    home_services_meet_on_the_line(&runtime, target_peer_id)?;
    let profile = require_home_room_profile_card_projection_for_context(
        data_dir,
        context,
        PROFILE_REQUIRED_SERVICES_MESSAGE,
    )?;
    let provider_display_name = profile.display_name.clone();
    let mut payload = serde_json::json!({
        "schema": "elastos.service-access-decision/v1",
        "kind": "service_access_decision",
        "request_id": &request.request_id,
        "target_requester_peer_id": target_peer_id,
        "provider_peer_id": &runtime.peer_id,
        "service_uri": &request.service_uri,
        "service_kind": &request.service_kind,
        "service_display_name": &request.service_display_name,
        "decision": decision,
        "created_at": created_at,
    });
    if decision == "approved"
        && request.service_uri == HOME_BROWSER_EXIT_PEER_SERVICE_URI
        && request.service_kind == HOME_REMOTE_EXIT_SERVICE_KIND
    {
        payload["remote_exit_grant"] = serde_json::json!({
            "schema": "elastos.service.remote-exit-grant/v1",
            "id": home_services_remote_exit_id(&request.service_display_name, &request.request_id),
            "grant_id": home_services_remote_exit_grant_id(&request.request_id),
            "peer_did": &runtime.peer_id,
            "carrier_service": crate::config_file::browser_exit_binding(data_dir)?.service(),
            "allowed_schemes": ["tcp", "tls"],
            "allowed_ports": [80, 443],
            "expires_at": request.grant_expires_at,
            "max_active_streams": request.exit_max_active_streams.unwrap_or(4),
            "max_active_streams_per_principal": request.exit_max_active_streams_per_principal.unwrap_or(2),
        });
    }
    if decision == "approved"
        && request.service_kind == crate::carrier::ENGINE_SERVICE_KIND
        && request.service_uri == crate::carrier::ENGINE_SERVICE_URI
    {
        payload["remote_engine_grant"] = serde_json::json!({
            "schema":"elastos.service.remote-engine-grant/v1",
            "grant_id":crate::carrier::engine_grant_id(&request.request_id),
            "peer_did":runtime.peer_id,
            "operations":crate::carrier::browser_engine_binding::operations(request.grant_scope.as_deref()),
            "expires_at":request.grant_expires_at,
        });
    }
    if decision == "approved"
        && request.service_kind == super::MODEL_SERVICE_KIND
        && request.service_uri == super::MODEL_SERVICE_URI
    {
        payload["remote_model_grant"] = serde_json::json!({
            "schema": super::MODEL_GRANT_SCHEMA,
            "grant_id": super::model_grant_id(&request.request_id),
            "peer_did": runtime.peer_id,
            "offer_ids": &request.approved_offer_ids,
            "offer_revision": &request.approved_offer_revision,
            "operations": super::MODEL_OPERATIONS,
            "expires_at": request.grant_expires_at,
        });
    }
    crate::carrier::sign_service_message(data_dir, &mut payload)?;
    home_services_tell(
        &runtime,
        target_peer_id,
        &provider_display_name,
        &payload,
        created_at,
    )
}

fn home_services_sync_access_decisions(
    data_dir: &std::path::Path,
    context: &HomeLaunchTokenContext,
    discovery_service: Option<
        &crate::collaboration_discovery_runtime::CollaborationDiscoveryService,
    >,
    provider_registry: Option<&elastos_runtime::provider::ProviderRegistry>,
) -> anyhow::Result<()> {
    let mutation_lock = home_services_mutation_lock(data_dir)?;
    let _guard = mutation_lock
        .lock()
        .map_err(|_| anyhow::anyhow!("Services state is unavailable"))?;
    let mut state = home_services_selection_state(data_dir, context)?;
    if state.remote_offer_requests.is_empty() && state.model_catalog_requests.is_empty() {
        return Ok(());
    }
    let contacts = home_services_peer_contacts_state(data_dir, context, discovery_service)?;
    let now = now_ts();
    let current_requests = state
        .remote_offer_requests
        .values()
        .filter(|request| remote_offer_request_is_open(request, now))
        .filter(|request| {
            contacts.contacts.values().any(|contact| {
                home_services_supported_request(&request.service_kind, &request.service_uri)
                    && request.offer_id
                        == home_services_contact_offer_id(
                            &contact.contact_id,
                            &request.service_kind,
                        )
                    && request.target_peer_id == contact.peer_id
            })
        })
        .map(|request| request.request_id.clone())
        .collect::<BTreeSet<_>>();
    let current_catalog_requests = state
        .model_catalog_requests
        .iter()
        .filter(|(_, catalog)| model_catalog_is_open(catalog, now))
        .filter(|(offer_id, catalog)| {
            contacts.contacts.values().any(|contact| {
                *offer_id
                    == &home_services_contact_offer_id(
                        &contact.contact_id,
                        super::MODEL_SERVICE_KIND,
                    )
                    && catalog.target_peer_id == contact.peer_id
            })
        })
        .map(|(_, catalog)| catalog.request_id.clone())
        .collect::<BTreeSet<_>>();
    let mut known_peers = state
        .remote_offer_requests
        .values()
        .filter(|request| current_requests.contains(&request.request_id))
        .filter_map(|request| {
            let peer_id = request.target_peer_id.trim();
            (!peer_id.is_empty()).then(|| peer_id.to_string())
        })
        .collect::<BTreeSet<_>>();
    known_peers.extend(
        state
            .model_catalog_requests
            .values()
            .filter(|catalog| current_catalog_requests.contains(&catalog.request_id))
            .map(|catalog| catalog.target_peer_id.clone()),
    );
    if known_peers.is_empty() {
        return Ok(());
    }
    let runtime = services_attach_peer_runtime_blocking(data_dir, discovery_service)?;
    services_peer_gossip_join_blocking(&runtime, HOME_SERVICES_REQUESTS_TOPIC, "dht")?;
    services_gossip_join_known_peers_blocking(
        &runtime,
        HOME_SERVICES_REQUESTS_TOPIC,
        &known_peers.iter().cloned().collect::<Vec<_>>(),
    )?;
    let recv = services_peer_provider_request_blocking(
        &runtime.transport,
        "gossip_recv",
        serde_json::json!({
            "topic": HOME_SERVICES_REQUESTS_TOPIC,
            "consumer_id": format!("home-services-decisions:{}", context.principal_id()),
            "skip_sender_id": home_services_local_device_did(data_dir)?,
            "limit": 64,
        }),
    )?;
    let messages = recv
        .get("data")
        .and_then(|data| data.get("messages"))
        .and_then(serde_json::Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut changed = false;
    for message in messages {
        let Ok(payload) = crate::carrier::verify_service_message(&message, "provider_peer_id")
        else {
            continue;
        };
        if payload["kind"] == "model_offer_catalog" {
            match home_services_merge_model_catalog(
                context,
                &mut state,
                &payload,
                &runtime.peer_id,
                &current_catalog_requests,
            ) {
                Ok(merged) => changed |= merged,
                Err(error) => tracing::warn!(%error, "shared model catalog ignored"),
            }
            continue;
        }
        if !payload
            .get("request_id")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|id| current_requests.contains(id))
        {
            continue;
        }
        match home_services_merge_access_decision(
            data_dir,
            context,
            &mut state,
            &payload,
            &runtime.peer_id,
        ) {
            Ok(merged) => changed |= merged,
            // Keep going. Returning here would drop decisions already merged
            // in this batch: gossip_recv has advanced, and the save is below.
            Err(err) => tracing::warn!("service access decision ignored: {err}"),
        }
    }
    if changed {
        state.updated_at = now_ts();
        home_save_services_selection_state(data_dir, context, &state)?;
    }
    // Persist the bounded approved receipt before activation, so an ACK or
    // filesystem failure can retry on the next read after the mailbox advances.
    for request_id in current_requests {
        if let Err(err) = home_services_activate_pending_decision(
            data_dir,
            context,
            provider_registry,
            &mut state,
            &request_id,
        ) {
            tracing::warn!(error = %err, "Services Exit activation remains pending");
        }
    }
    Ok(())
}

fn home_services_merge_model_catalog(
    context: &HomeLaunchTokenContext,
    state: &mut HomeServicesSelectionState,
    payload: &serde_json::Value,
    local_peer_id: &str,
    current_requests: &BTreeSet<String>,
) -> anyhow::Result<bool> {
    anyhow::ensure!(
        payload["schema"] == "elastos.model-offer-catalog/v1"
            && payload["target_requester_peer_id"].as_str() == Some(local_peer_id)
            && payload["target_requester_principal_id"].as_str() == Some(context.principal_id()),
        "model catalog target is invalid"
    );
    let request_id = home_services_payload_text(payload, "request_id", 256)
        .filter(|id| current_requests.contains(id))
        .ok_or_else(|| anyhow::anyhow!("model catalog request is unavailable"))?;
    let provider_peer_id = home_services_payload_text(payload, "provider_peer_id", 256)
        .ok_or_else(|| anyhow::anyhow!("model catalog provider is unavailable"))?;
    let catalog = state
        .model_catalog_requests
        .values_mut()
        .find(|catalog| {
            catalog.request_id == request_id && catalog.target_peer_id == provider_peer_id
        })
        .ok_or_else(|| anyhow::anyhow!("model catalog contact changed"))?;
    let now = now_ts();
    let created_at = payload["created_at"].as_u64().unwrap_or_default();
    let expires_at = payload["expires_at"].as_u64().unwrap_or_default();
    anyhow::ensure!(
        created_at >= catalog.requested_at.saturating_sub(30)
            && created_at <= now.saturating_add(30)
            && created_at > catalog.responded_at
            && expires_at > now
            && expires_at > created_at
            && expires_at - created_at <= HOME_MODEL_CATALOG_TTL_SECS,
        "model catalog expired or replayed"
    );
    let offers = payload["offers"]
        .as_array()
        .filter(|offers| offers.len() <= HOME_MODEL_CATALOG_MAX_OFFERS)
        .ok_or_else(|| anyhow::anyhow!("model catalog exceeds its bound"))?;
    let mut entries = Vec::with_capacity(offers.len());
    let mut ids = BTreeSet::new();
    for offer in offers {
        let entry: HomeServicesModelCatalogEntry = serde_json::from_value(offer.clone())?;
        anyhow::ensure!(
            super::gateway_model_service::safe_id(&entry.id, 256)
                && !entry.title.is_empty()
                && entry.title.len() <= 128
                && super::gateway_model_service::valid_offer_execution_revision(&entry.revision)
                && ids.insert(entry.id.clone()),
            "model catalog entry is invalid"
        );
        entries.push(entry);
    }
    catalog.responded_at = created_at;
    catalog.expires_at = expires_at;
    catalog.entries = entries;
    Ok(true)
}

fn home_services_merge_access_decision(
    data_dir: &std::path::Path,
    context: &HomeLaunchTokenContext,
    state: &mut HomeServicesSelectionState,
    payload: &serde_json::Value,
    local_peer_id: &str,
) -> anyhow::Result<bool> {
    if payload.get("schema").and_then(serde_json::Value::as_str)
        != Some("elastos.service-access-decision/v1")
        || payload.get("kind").and_then(serde_json::Value::as_str)
            != Some("service_access_decision")
        || payload
            .get("target_requester_peer_id")
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            != Some(local_peer_id)
    {
        return Ok(false);
    }
    let Some(request_id) = home_services_payload_text(payload, "request_id", 256) else {
        return Ok(false);
    };
    if !home_services_request_id_is_valid(&request_id) {
        return Ok(false);
    }
    let Some(provider_peer_id) = home_services_payload_text(payload, "provider_peer_id", 256)
    else {
        return Ok(false);
    };
    let Some(decision) = home_services_payload_text(payload, "decision", 32) else {
        return Ok(false);
    };
    if !matches!(decision.as_str(), "approved" | "denied") {
        return Ok(false);
    }
    let Some(service_uri) = home_services_payload_text(payload, "service_uri", 256) else {
        return Ok(false);
    };
    let Some(service_kind) = home_services_payload_text(payload, "service_kind", 128) else {
        return Ok(false);
    };
    let Some(updated_at) = payload
        .get("created_at")
        .and_then(serde_json::Value::as_u64)
    else {
        anyhow::bail!("service access decision requires a valid timestamp");
    };
    let Some(record) = state.remote_offer_requests.values_mut().find(|record| {
        record.request_id == request_id
            && record.target_peer_id == provider_peer_id
            && record.service_uri == service_uri
            && record.service_kind == service_kind
    }) else {
        return Ok(false);
    };
    let skew = elastos_common::collaboration_protocol::MAX_COLLABORATION_CLOCK_SKEW_SECS;
    if updated_at == 0
        || updated_at > now_ts().saturating_add(skew)
        || updated_at < record.created_at.saturating_sub(skew)
    {
        anyhow::bail!("service access decision timestamp is outside the request bounds");
    }
    let committed = matches!(record.status.as_str(), "approved" | "denied");
    // Pending revocation is already the newest provider decision even while the
    // old grant remains installed until its acknowledgement succeeds.
    if (committed && updated_at < record.updated_at)
        || record
            .pending_access_decision
            .as_ref()
            .is_some_and(|pending| updated_at < pending.updated_at)
    {
        return Ok(false);
    }
    let pending = HomeServicesPendingAccessDecision {
        remote_engine: if decision == "approved"
            && record.service_kind == crate::carrier::ENGINE_SERVICE_KIND
        {
            Some(home_services_remote_engine_grant(context, record, payload)?)
        } else {
            None
        },
        remote_model: if decision == "approved" && record.service_kind == super::MODEL_SERVICE_KIND
        {
            Some(home_services_remote_model_grant(context, record, payload)?)
        } else {
            None
        },
        remote_exit: if decision == "approved"
            && record.service_kind == HOME_REMOTE_EXIT_SERVICE_KIND
        {
            Some(home_services_remote_exit_grant(
                &crate::config_file::browser_exit_binding(data_dir)?,
                context,
                record,
                payload,
            )?)
        } else {
            None
        },
        decision,
        updated_at,
    };
    if let Some(previous) = record
        .pending_access_decision
        .as_ref()
        .filter(|previous| previous.updated_at == updated_at)
    {
        if previous != &pending {
            anyhow::bail!("service access decision revision conflicts");
        }
        return Ok(false);
    }
    if committed && record.updated_at == updated_at {
        if record.status != pending.decision
            || record
                .access_decision_sha256
                .as_ref()
                .is_some_and(|digest| *digest != home_services_access_decision_sha256(&pending))
        {
            anyhow::bail!("service access decision revision conflicts");
        }
        // Legacy state has no fingerprint. Keep its committed outcome; only a
        // strictly newer decision can change it.
        return Ok(false);
    }
    record.pending_access_decision = Some(pending);
    Ok(true)
}

fn home_services_access_decision_sha256(decision: &HomeServicesPendingAccessDecision) -> String {
    hex::encode(Sha256::digest(
        serde_json::to_vec(decision).expect("bounded JSON decision"),
    ))
}

fn home_services_activate_pending_decision(
    data_dir: &std::path::Path,
    context: &HomeLaunchTokenContext,
    provider_registry: Option<&elastos_runtime::provider::ProviderRegistry>,
    state: &mut HomeServicesSelectionState,
    request_id: &str,
) -> anyhow::Result<()> {
    let Some(record) = state
        .remote_offer_requests
        .values()
        .find(|record| record.request_id == request_id)
    else {
        return Ok(());
    };
    let Some(pending) = record.pending_access_decision.clone() else {
        return Ok(());
    };
    let mut next = state.clone();
    let next_record = next
        .remote_offer_requests
        .get_mut(&record.offer_id)
        .expect("record came from state");
    next_record.status = pending.decision.clone();
    next_record.updated_at = pending.updated_at;
    next_record.access_decision_sha256 = Some(home_services_access_decision_sha256(&pending));
    next_record.installed_remote_exit_id = pending
        .remote_exit
        .as_ref()
        .and_then(|exit| exit["id"].as_str())
        .map(str::to_string);
    next_record.remote_engine_grant = pending.remote_engine.clone();
    next_record.remote_model_grant = pending.remote_model.clone();
    next_record.pending_access_decision = None;
    next.updated_at = now_ts();
    if pending.remote_exit.is_none() && record.installed_remote_exit_id.is_none() {
        home_save_services_selection_state(data_dir, context, &next)?;
    } else {
        let (previous_bytes, mut config) = home_services_read_exit_config(data_dir)?;
        let exits = config
            .as_object_mut()
            .expect("validated config object")
            .entry("remote_carrier_exits")
            .or_insert_with(|| serde_json::json!([]))
            .as_array_mut()
            .ok_or_else(|| anyhow::anyhow!("Exit config grants must be an array"))?;
        let id = home_services_remote_exit_id(&record.service_display_name, &record.request_id);
        let grant_id = home_services_remote_exit_grant_id(&record.request_id);
        exits.retain(|exit| {
            exit["id"].as_str() != Some(&id) && exit["grant_id"].as_str() != Some(&grant_id)
        });
        if let Some(exit) = pending.remote_exit {
            exits.push(exit);
        }
        home_services_commit_exit_config(
            data_dir,
            provider_registry,
            previous_bytes.as_deref(),
            &config,
            || home_save_services_selection_state(data_dir, context, &next),
        )?;
    }
    *state = next;
    Ok(())
}

fn home_services_read_exit_config(
    data_dir: &std::path::Path,
) -> anyhow::Result<(Option<Vec<u8>>, serde_json::Value)> {
    let path = home_services_exit_provider_config_path(data_dir);
    use std::io::Read as _;
    let file = match std::fs::File::open(&path) {
        Ok(file) => file,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Ok((None, serde_json::json!({})))
        }
        Err(_) => anyhow::bail!("existing Exit config is unreadable"),
    };
    let mut bytes = Vec::new();
    file.take(1024 * 1024 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| anyhow::anyhow!("existing Exit config is unreadable"))?;
    if bytes.len() > 1024 * 1024 {
        anyhow::bail!("existing Exit config is too large");
    }
    let config: serde_json::Value = serde_json::from_slice(&bytes)
        .map_err(|_| anyhow::anyhow!("existing Exit config is malformed"))?;
    if !config.is_object() {
        anyhow::bail!("existing Exit config must be an object");
    }
    Ok((Some(bytes), config))
}

fn home_services_stage_exit_config(
    path: &std::path::Path,
    bytes: &[u8],
) -> anyhow::Result<tempfile::NamedTempFile> {
    use std::io::Write as _;
    let parent = path
        .parent()
        .ok_or_else(|| anyhow::anyhow!("Exit config requires a parent"))?;
    std::fs::create_dir_all(parent)?;
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    file.write_all(bytes)?;
    file.as_file().sync_all()?;
    Ok(file)
}

pub(in crate::api::gateway) fn home_services_refresh_exit_config(
    data_dir: &std::path::Path,
    platform: &str,
    registry: &elastos_runtime::provider::ProviderRegistry,
    config: &serde_json::Value,
) -> anyhow::Result<()> {
    let mut config = config.clone();
    crate::setup::upgrade_local_exit_paths_for_platform(data_dir, platform, &mut config);
    let walletconnect = crate::setup::walletconnect::local_exit(data_dir, platform);
    let browser_running = walletconnect.is_some()
        && tokio::runtime::Handle::current().block_on(
            crate::setup::walletconnect::browser_helper_running(&config, platform),
        );
    let config = crate::setup::walletconnect::runtime_exit_config(
        data_dir,
        config,
        walletconnect.as_ref().map(|(_, provider)| provider),
        browser_running,
    )?;
    let request_id = hex::encode(Sha256::digest(serde_json::to_vec(&config)?));
    let request =
        serde_json::json!({"op":"refresh_config", "request_id":request_id, "config":config});
    let result = tokio::runtime::Handle::current().block_on(async {
        tokio::time::timeout(Duration::from_secs(3), registry.send_raw("exit", &request)).await
    });
    let response = result
        .map_err(|_| anyhow::anyhow!("Exit provider acknowledgement timed out"))?
        .map_err(|_| anyhow::anyhow!("Exit provider acknowledgement unavailable"))?;
    if response["status"] != "ok"
        || response["data"]["schema"] != "elastos.exit.config-ack/v1"
        || response["data"]["request_id"] != request_id
        || response["data"]["state"] != "applied"
    {
        anyhow::bail!("Exit provider did not acknowledge the requested configuration");
    }
    Ok(())
}

fn home_services_commit_exit_config(
    data_dir: &std::path::Path,
    registry: Option<&elastos_runtime::provider::ProviderRegistry>,
    previous_bytes: Option<&[u8]>,
    config: &serde_json::Value,
    save_selection: impl FnOnce() -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    let registry = registry.ok_or_else(|| anyhow::anyhow!("Exit provider is unavailable"))?;
    let path = home_services_exit_provider_config_path(data_dir);
    // Staging catches write failures before asking the provider to change state.
    let staged = home_services_stage_exit_config(&path, &serde_json::to_vec_pretty(config)?)?;
    let previous_config = previous_bytes
        .map(serde_json::from_slice)
        .transpose()?
        .unwrap_or_else(|| serde_json::json!({}));
    if let Err(error) = home_services_refresh_exit_config(
        data_dir,
        &crate::setup::detect_platform(),
        registry,
        config,
    ) {
        // A missing/malformed ACK may follow application. Retain the durable
        // pending decision and explicitly report an unconfirmed compensation.
        if home_services_refresh_exit_config(
            data_dir,
            &crate::setup::detect_platform(),
            registry,
            &previous_config,
        )
        .is_err()
        {
            anyhow::bail!("Exit activation and provider rollback remain unconfirmed");
        }
        return Err(error);
    }
    let mut replaced = false;
    let committed = (|| {
        staged
            .persist(&path)
            .map_err(|_| anyhow::anyhow!("Exit config replacement failed"))?;
        replaced = true;
        save_selection()
    })();
    if let Err(error) = committed {
        let restored = if replaced {
            match previous_bytes {
                Some(bytes) => home_services_stage_exit_config(&path, bytes)
                    .and_then(|file| file.persist(&path).map(|_| ()).map_err(Into::into)),
                None => std::fs::remove_file(&path).map_err(Into::into),
            }
        } else {
            Ok(())
        };
        let provider_restored = home_services_refresh_exit_config(
            data_dir,
            &crate::setup::detect_platform(),
            registry,
            &previous_config,
        );
        if restored.is_err() || provider_restored.is_err() {
            anyhow::bail!("Exit activation rollback remains unconfirmed");
        }
        return Err(error);
    }
    Ok(())
}

fn home_services_remote_exit_id(display_name: &str, request_id: &str) -> String {
    let label = display_name
        .trim()
        .to_ascii_lowercase()
        .chars()
        .map(|ch| if ch.is_ascii_alphanumeric() { ch } else { '-' })
        .collect::<String>()
        .split('-')
        .filter(|part| !part.is_empty())
        .take(6)
        .collect::<Vec<_>>()
        .join("-");
    let digest = Sha256::digest(request_id.as_bytes());
    let suffix = hex::encode(&digest[..8]);
    if label.is_empty() {
        format!("services-remote-exit-{suffix}")
    } else {
        format!("services-{label}-{suffix}")
    }
}

/// The presence device DID of `context`'s accepted contact that speaks as the
/// Carrier peer `source`, if any. Every Carrier service that serves only
/// contacts asks this one question. A principal without a Profile has no
/// contacts.
fn accepted_contact_for_carrier_source(
    data_dir: &std::path::Path,
    network: &crate::collaboration_network::VerifiedCollaborationNetworkProfile,
    context: &HomeLaunchTokenContext,
    local_did: &str,
    source: &iroh::PublicKey,
) -> anyhow::Result<Option<String>> {
    accepted_contact_for_carrier_match(data_dir, network, context, local_did, |did| {
        crate::carrier::did_to_public_key(did) == Some(*source)
    })
}

fn accepted_contact_for_carrier_did(
    data_dir: &std::path::Path,
    network: &crate::collaboration_network::VerifiedCollaborationNetworkProfile,
    context: &HomeLaunchTokenContext,
    local_did: &str,
    source_did: &str,
) -> anyhow::Result<Option<String>> {
    accepted_contact_for_carrier_match(data_dir, network, context, local_did, |did| {
        did == source_did
    })
}

fn accepted_contact_for_carrier_match(
    data_dir: &std::path::Path,
    network: &crate::collaboration_network::VerifiedCollaborationNetworkProfile,
    context: &HomeLaunchTokenContext,
    local_did: &str,
    matches_sender: impl Fn(&str) -> bool,
) -> anyhow::Result<Option<String>> {
    let Some(profile) = load_profile_authority_for_context(data_dir, context)? else {
        return Ok(None);
    };
    let store = crate::collaboration_contact_store::CollaborationContactStore::new(
        data_dir,
        context.principal_id(),
        &home_browser_localhost_root(context),
        network.clone(),
        &profile,
        local_did,
    )?;
    Ok(store
        .snapshot()?
        .contacts()
        .iter()
        .find(|contact| matches_sender(contact.remote_presence_device_did()))
        .map(|contact| contact.remote_presence_device_did().to_string()))
}

/// Whether the observed sending Runtime is an accepted contact of any of
/// `principals` on this Home: the people a published file is for. A store
/// that cannot be read counts as no contact.
pub(crate) fn carrier_sender_did_is_contact_of(
    data_dir: &std::path::Path,
    network: &crate::collaboration_network::VerifiedCollaborationNetworkProfile,
    principals: &std::collections::BTreeSet<String>,
    sender_runtime_did: &str,
) -> bool {
    let Ok(Some(local_did)) =
        crate::collaboration_profile_authority::load_existing_device_did(data_dir)
    else {
        return false;
    };
    let Ok(records) = crate::auth::active_passkey_principals(data_dir) else {
        return false;
    };
    passkey_principals_once(records)
        .into_iter()
        .filter(|(principal, _)| principals.contains(&principal.principal_id))
        .any(|(principal, _)| {
            let Some(context) =
                ctx_or_warn(data_dir, &principal, "carrier_sender_did_is_contact_of")
            else {
                return false;
            };
            accepted_contact_for_carrier_did(
                data_dir,
                network,
                &context,
                &local_did,
                sender_runtime_did,
            )
            .is_ok_and(|contact| contact.is_some())
        })
}

/// The same for any person of this Home.
pub(crate) fn carrier_sender_did_is_contact(
    data_dir: &std::path::Path,
    network: &crate::collaboration_network::VerifiedCollaborationNetworkProfile,
    sender_runtime_did: &str,
) -> bool {
    let people = crate::auth::active_passkey_principals(data_dir)
        .unwrap_or_default()
        .into_iter()
        .map(|person| person.principal_id)
        .collect();
    carrier_sender_did_is_contact_of(data_dir, network, &people, sender_runtime_did)
}

/// One entry per principal from the active passkey records. A principal with
/// several passkeys has one record per passkey but owns one set of service
/// requests, so the grant loops must read it once. The flag is true only when
/// every active record for that principal is an admin (fail closed).
fn passkey_principals_once(
    records: Vec<crate::auth::PrincipalRecord>,
) -> Vec<(crate::auth::PrincipalRecord, bool)> {
    let mut once: Vec<(crate::auth::PrincipalRecord, bool)> = Vec::new();
    for record in records {
        let admin = crate::auth::is_admin(&record);
        match once
            .iter_mut()
            .find(|(seen, _)| seen.principal_id == record.principal_id)
        {
            Some((_, all_admin)) => *all_admin &= admin,
            None => once.push((record, admin)),
        }
    }
    once
}

/// Resolves the principal's root in the store that listed it: these callers
/// read `active_passkey_principals(data_dir)`, so both resolver arguments are
/// `data_dir`. These are Runtime-side authorize checks, not launch tokens, so
/// the session and grant ids stay empty.
fn stored_passkey_principal_context(
    data_dir: &std::path::Path,
    principal: &crate::auth::PrincipalRecord,
) -> anyhow::Result<HomeLaunchTokenContext> {
    let root =
        crate::auth::ResolvedPrincipalRoot::resolve(data_dir, data_dir, &principal.principal_id)?;
    Ok(HomeLaunchTokenContext::resolved(
        root,
        String::new(),
        Some(principal.proof_binding_id.clone()),
        String::new(),
    ))
}

/// Authorize loops skip a principal whose root won't resolve; log why, no secrets.
fn ctx_or_warn(
    data_dir: &std::path::Path,
    principal: &crate::auth::PrincipalRecord,
    fn_name: &'static str,
) -> Option<HomeLaunchTokenContext> {
    stored_passkey_principal_context(data_dir, principal)
        .inspect_err(|err| {
            tracing::warn!(
                principal_id = %principal.principal_id,
                error = %err,
                fn_name,
                "principal root unresolved; skipped"
            )
        })
        .ok()
}

fn exit_principals(
    data_dir: &std::path::Path,
) -> anyhow::Result<Vec<(crate::auth::PrincipalRecord, bool)>> {
    let principals = crate::auth::active_passkey_principals(data_dir)?;
    anyhow::ensure!(
        principals.len() <= 64,
        "Exit authority scope is unavailable"
    );
    Ok(passkey_principals_once(principals))
}

pub(crate) fn authorize_home_service_exit(
    data_dir: &std::path::Path,
    network: &crate::collaboration_network::VerifiedCollaborationNetworkProfile,
    source: &iroh::PublicKey,
    request: &serde_json::Value,
    now: u64,
) -> anyhow::Result<crate::carrier::BrowserExitGrant> {
    let _exit = crate::carrier::BrowserExitPermit::admit(data_dir)?;
    let principals = exit_principals(data_dir)?;
    let local_did = crate::collaboration_profile_authority::load_existing_device_did(data_dir)?
        .ok_or_else(|| anyhow::anyhow!("Exit signing identity unavailable"))?;
    let mut authorized = None;
    for (principal, _) in principals {
        let Some(context) = ctx_or_warn(data_dir, &principal, "authorize_home_service_exit") else {
            continue;
        };
        let state = home_services_requests_state(data_dir, &context)?;
        for record in state.requests.values().filter(|record| {
            request["grant_id"].as_str()
                == Some(home_services_remote_exit_grant_id(&record.request_id).as_str())
        }) {
            anyhow::ensure!(
                record.authenticated_request
                    && record.status == "approved"
                    && record.service_uri == HOME_BROWSER_EXIT_PEER_SERVICE_URI
                    && record.service_kind == HOME_REMOTE_EXIT_SERVICE_KIND
                    && home_services_local_exit_shared(data_dir, &context)?,
                "Exit grant is not active"
            );
            let contact = accepted_contact_for_carrier_source(
                data_dir, network, &context, &local_did, source,
            )?;
            anyhow::ensure!(
                contact.is_some() && record.requester_did == contact,
                "Exit requester is no longer an accepted contact"
            );
            let grant = crate::carrier::BrowserExitGrant {
                provider_principal_id: context.principal_id().to_string(),
                requester_principal_id: record
                    .requester_principal_id
                    .clone()
                    .ok_or_else(|| anyhow::anyhow!("Exit requester principal required"))?,
                requester_endpoint: record
                    .requester_peer_id
                    .parse::<iroh::PublicKey>()
                    .ok()
                    .ok_or_else(|| anyhow::anyhow!("Exit requester identity invalid"))?,
                grant_id: home_services_remote_exit_grant_id(&record.request_id),
                max_active_streams: record.exit_max_active_streams.unwrap_or(4),
                max_active_streams_per_principal: record
                    .exit_max_active_streams_per_principal
                    .unwrap_or(2),
                revision: record.updated_at,
                expires_at: record
                    .grant_expires_at
                    .ok_or_else(|| anyhow::anyhow!("Exit grant expiry required"))?,
            };
            grant.validate(source, request, now)?;
            anyhow::ensure!(authorized.is_none(), "Exit grant ownership is ambiguous");
            authorized = Some(grant);
        }
    }
    authorized.ok_or_else(|| anyhow::anyhow!("Exit grant was not issued by this Runtime"))
}

/// Cancellation can retire only the authenticated requester's generation. A
/// denied/expired decision still identifies that requester, without restoring
/// permission to prepare, launch or use an Engine.
pub(crate) fn authorize_home_engine_preparation_cancellation(
    data_dir: &std::path::Path,
    source: &iroh::PublicKey,
    request: &serde_json::Value,
) -> anyhow::Result<()> {
    let principals = crate::auth::active_passkey_principals(data_dir)?;
    anyhow::ensure!(
        principals.len() <= 64,
        "Engine cancellation authority scope unavailable"
    );
    let mut matched = false;
    for (principal, _) in passkey_principals_once(principals) {
        let Some(context) = ctx_or_warn(
            data_dir,
            &principal,
            "authorize_home_engine_preparation_cancellation",
        ) else {
            continue;
        };
        let state = home_services_requests_state(data_dir, &context)?;
        for record in state
            .requests
            .values()
            .filter(|r| request["grant_id"] == crate::carrier::engine_grant_id(&r.request_id))
        {
            anyhow::ensure!(
                !matched
                    && record.authenticated_request
                    && matches!(record.status.as_str(), "approved" | "denied")
                    && record.service_uri == crate::carrier::ENGINE_SERVICE_URI
                    && record.service_kind == crate::carrier::ENGINE_SERVICE_KIND
                    && record.grant_scope.as_deref()
                        == Some(crate::carrier::browser_engine_binding::EXECUTION_SCOPE)
                    && record.requester_peer_id == source.to_string()
                    && record.requester_principal_id.as_deref() == request["principal_id"].as_str(),
                "Engine cancellation requester does not own the retained service decision"
            );
            matched = true;
        }
    }
    anyhow::ensure!(
        matched,
        "Engine cancellation has no retained service decision"
    );
    Ok(())
}

pub(crate) fn authorize_home_service_engine(
    data_dir: &std::path::Path,
    network: &crate::collaboration_network::VerifiedCollaborationNetworkProfile,
    source: &iroh::PublicKey,
    request: &serde_json::Value,
    now: u64,
) -> anyhow::Result<crate::carrier::BrowserEngineGrant> {
    let principals = crate::auth::active_passkey_principals(data_dir)?;
    anyhow::ensure!(
        principals.len() <= 64,
        "Engine authority scope is unavailable"
    );
    let local_did = crate::collaboration_profile_authority::load_existing_device_did(data_dir)?
        .ok_or_else(|| anyhow::anyhow!("Engine signing identity unavailable"))?;
    let mut authorized = None;
    for (principal, _) in passkey_principals_once(principals) {
        let Some(context) = ctx_or_warn(data_dir, &principal, "authorize_home_service_engine")
        else {
            continue;
        };
        let state = home_services_requests_state(data_dir, &context)?;
        for record in state.requests.values().filter(|record| {
            request["grant_id"].as_str()
                == Some(crate::carrier::engine_grant_id(&record.request_id).as_str())
        }) {
            anyhow::ensure!(
                record.authenticated_request
                    && record.status == "approved"
                    && record.service_uri == crate::carrier::ENGINE_SERVICE_URI
                    && record.service_kind == crate::carrier::ENGINE_SERVICE_KIND
                    && home_services_local_engine_shared(data_dir, &context)?,
                "Engine grant is not active"
            );
            let contact = accepted_contact_for_carrier_source(
                data_dir, network, &context, &local_did, source,
            )?;
            anyhow::ensure!(
                contact.is_some() && record.requester_did == contact,
                "Engine requester is no longer an accepted contact"
            );
            let grant = crate::carrier::BrowserEngineGrant {
                execution_allowed: record.grant_scope.as_deref()
                    == Some(crate::carrier::browser_engine_binding::EXECUTION_SCOPE),
                provider_principal_id: context.principal_id().to_string(),
                requester_principal_id: record
                    .requester_principal_id
                    .clone()
                    .ok_or_else(|| anyhow::anyhow!("Engine requester principal required"))?,
                requester_endpoint: record
                    .requester_peer_id
                    .parse::<iroh::PublicKey>()
                    .ok()
                    .ok_or_else(|| anyhow::anyhow!("Engine requester identity invalid"))?,
                grant_id: crate::carrier::engine_grant_id(&record.request_id),
                revision: record.updated_at,
                expires_at: record
                    .grant_expires_at
                    .ok_or_else(|| anyhow::anyhow!("Engine grant expiry required"))?,
            };
            grant.validate(source, request, now)?;
            anyhow::ensure!(authorized.is_none(), "Engine grant ownership is ambiguous");
            authorized = Some(grant);
        }
    }
    authorized.ok_or_else(|| anyhow::anyhow!("Engine grant was not issued by this Runtime"))
}

fn home_services_remote_exit_grant_id(request_id: &str) -> String {
    let digest = Sha256::digest(request_id.as_bytes());
    format!("services-remote-exit-grant-{}", hex::encode(&digest[..8]))
}

/// A service decision names the peer. It does not carry a Carrier ticket.
/// `operator-control.json` still seeds the Carrier address book when an
/// operator runs `elastos node peer add`. The installed grant does not copy
/// that ticket.
fn refuse_service_decision_ticket(grant: &serde_json::Value) -> anyhow::Result<()> {
    if grant.get("connect_ticket").is_some() {
        anyhow::bail!("approved service decision must not carry a Carrier ticket");
    }
    Ok(())
}

fn home_services_exit_provider_config_path(data_dir: &std::path::Path) -> std::path::PathBuf {
    data_dir.join("config/exit-provider.json")
}

fn home_services_remote_exit_grant(
    binding: &exit_provider::ExitBinding,
    context: &HomeLaunchTokenContext,
    record: &HomeServicesRemoteOfferRequestRecord,
    payload: &serde_json::Value,
) -> anyhow::Result<serde_json::Value> {
    let grant = payload
        .get("remote_exit_grant")
        .filter(|grant| {
            grant.get("schema").and_then(serde_json::Value::as_str)
                == Some("elastos.service.remote-exit-grant/v1")
        })
        .ok_or_else(|| {
            anyhow::anyhow!("approved Browser Exit decision did not include a remote Exit grant")
        })?;
    refuse_service_decision_ticket(grant)?;
    let service = match grant.get("carrier_service") {
        None => exit_provider::DEFAULT_REMOTE_CARRIER_EXIT_SERVICE,
        Some(value) => value
            .as_str()
            .filter(|service| binding.accepts(service))
            .ok_or_else(|| anyhow::anyhow!("Browser Exit grant names an unbound service"))?,
    };
    let provider_peer_id = home_services_payload_text(grant, "peer_did", 256)
        .or_else(|| home_services_payload_text(payload, "provider_peer_id", 256))
        .ok_or_else(|| anyhow::anyhow!("approved Browser Exit grant is missing a provider peer"))?;
    if provider_peer_id != record.target_peer_id {
        anyhow::bail!(
            "approved Browser Exit grant provider endpoint differs from the requested contact"
        );
    }
    let revision = payload["created_at"]
        .as_u64()
        .ok_or_else(|| anyhow::anyhow!("Exit grant revision required"))?;
    let expires_at = grant["expires_at"]
        .as_u64()
        .ok_or_else(|| anyhow::anyhow!("Exit grant expiry required"))?;
    if grant["grant_id"].as_str()
        != Some(home_services_remote_exit_grant_id(&record.request_id).as_str())
        || expires_at <= now_ts()
        || expires_at <= revision
        || expires_at - revision > crate::carrier::EXIT_GRANT_TTL_SECS
    {
        anyhow::bail!("approved Browser Exit grant is expired or invalid");
    }
    let id = home_services_remote_exit_id(&record.service_display_name, &record.request_id);
    let grant_id = home_services_remote_exit_grant_id(&record.request_id);
    let max_active_streams = grant["max_active_streams"]
        .as_u64()
        .ok_or_else(|| anyhow::anyhow!("Exit stream limit required"))?;
    let max_active_streams_per_principal = grant["max_active_streams_per_principal"]
        .as_u64()
        .ok_or_else(|| anyhow::anyhow!("Exit principal stream limit required"))?;
    anyhow::ensure!(
        max_active_streams > 0
            && max_active_streams <= crate::carrier::EXIT_GRANT_MAX_STREAMS as u64
            && max_active_streams_per_principal > 0
            && max_active_streams_per_principal <= max_active_streams,
        "Exit stream limits are invalid"
    );
    Ok(serde_json::json!({
        "id": &id,
        "grant_id": &grant_id,
        "peer_did": provider_peer_id,
        "carrier_service": service,
        "allowed_principals": [context.principal_id()],
        "allowed_hosts": ["*"],
        "allowed_schemes": ["tcp", "tls"],
        "allowed_ports": [80, 443],
        "expires_at": expires_at,
        "max_active_streams": max_active_streams,
        "max_active_streams_per_principal": max_active_streams_per_principal,
    }))
}

fn home_services_remote_engine_grant(
    context: &HomeLaunchTokenContext,
    record: &HomeServicesRemoteOfferRequestRecord,
    payload: &serde_json::Value,
) -> anyhow::Result<serde_json::Value> {
    let grant = &payload["remote_engine_grant"];
    refuse_service_decision_ticket(grant)?;
    let revision = payload["created_at"]
        .as_u64()
        .ok_or_else(|| anyhow::anyhow!("Engine grant revision required"))?;
    let expiry = grant["expires_at"]
        .as_u64()
        .ok_or_else(|| anyhow::anyhow!("Engine grant expiry required"))?;
    anyhow::ensure!(
        grant["schema"] == "elastos.service.remote-engine-grant/v1"
            && grant["grant_id"].as_str()
                == Some(crate::carrier::engine_grant_id(&record.request_id).as_str())
            && grant["peer_did"].as_str() == Some(&record.target_peer_id)
            && grant["operations"]
                == crate::carrier::browser_engine_binding::operations(
                    record.grant_scope.as_deref()
                )
            && expiry > now_ts()
            && expiry > revision
            && expiry - revision <= crate::carrier::ENGINE_GRANT_TTL_SECS,
        "Engine grant is expired or does not match the requested service"
    );
    record.target_peer_id.parse::<iroh::PublicKey>()?;
    Ok(
        serde_json::json!({"schema":"elastos.service.remote-engine-grant/v1",
        "id":format!("remote-engine-{}", hex::encode(&Sha256::digest(record.request_id.as_bytes())[..8])),
        "grant_id":grant["grant_id"],"peer_did":record.target_peer_id,
        "principal_id":context.principal_id(),"operations":grant["operations"],"expires_at":expiry}),
    )
}

fn home_services_remote_model_grant(
    context: &HomeLaunchTokenContext,
    record: &HomeServicesRemoteOfferRequestRecord,
    payload: &serde_json::Value,
) -> anyhow::Result<serde_json::Value> {
    let grant = &payload["remote_model_grant"];
    refuse_service_decision_ticket(grant)?;
    let revision = payload["created_at"]
        .as_u64()
        .ok_or_else(|| anyhow::anyhow!("model grant revision required"))?;
    let expiry = grant["expires_at"]
        .as_u64()
        .ok_or_else(|| anyhow::anyhow!("model grant expiry required"))?;
    anyhow::ensure!(
        grant["schema"] == super::MODEL_GRANT_SCHEMA
            && grant["grant_id"].as_str()
                == Some(super::model_grant_id(&record.request_id).as_str())
            && grant["peer_did"].as_str() == Some(&record.target_peer_id)
            && grant["operations"] == serde_json::json!(super::MODEL_OPERATIONS)
            && expiry > now_ts()
            && expiry > revision
            && expiry - revision <= super::MODEL_GRANT_TTL_SECS,
        "model grant is expired or does not match the requested service"
    );
    let offer_ids: BTreeSet<String> = serde_json::from_value(grant["offer_ids"].clone())?;
    let offer_revision = grant["offer_revision"].as_str().unwrap_or_default();
    anyhow::ensure!(
        offer_ids.len() == 1
            && offer_ids
                .iter()
                .all(|id| super::gateway_model_service::safe_id(id, 256))
            && super::gateway_model_service::valid_offer_execution_revision(offer_revision),
        "model grant needs one exact approved offer"
    );
    record.target_peer_id.parse::<iroh::PublicKey>()?;
    Ok(serde_json::json!({
        "schema": super::MODEL_GRANT_SCHEMA,
        "id": format!("remote-model-{}", hex::encode(&Sha256::digest(record.request_id.as_bytes())[..8])),
        "grant_id": grant["grant_id"],
        "peer_did": record.target_peer_id,
        "principal_id": context.principal_id(),
        "service_display_name": record.service_display_name,
        "offer_ids": offer_ids,
        "offer_revision": offer_revision,
        "operations": grant["operations"],
        "expires_at": expiry,
    }))
}

/// Approved remote model grants this principal may route model operations
/// through. The Runtime that issued a grant still decides every operation.
pub(in crate::api::gateway) fn home_services_remote_model_grants(
    data_dir: &std::path::Path,
    context: &HomeLaunchTokenContext,
    discovery_service: Option<
        &crate::collaboration_discovery_runtime::CollaborationDiscoveryService,
    >,
) -> anyhow::Result<Vec<serde_json::Value>> {
    let state = home_services_selection_state(data_dir, context)?;
    let contacts = home_services_peer_contacts_state(data_dir, context, discovery_service)?;
    let mut grants = Vec::new();
    for record in state.remote_offer_requests.values() {
        if record.status == "approved"
            && record.service_kind == super::MODEL_SERVICE_KIND
            && state.remote_offer_ids.contains(&record.offer_id)
            && contacts
                .contacts
                .values()
                .any(|contact| contact.peer_id == record.target_peer_id)
            && record
                .pending_access_decision
                .as_ref()
                .is_none_or(|pending| pending.decision == "approved")
        {
            if let Some(grant) = &record.remote_model_grant {
                anyhow::ensure!(
                    grant["principal_id"].as_str() == Some(context.principal_id()),
                    "model grant owner changed"
                );
                if grant["expires_at"]
                    .as_u64()
                    .is_some_and(|expiry| expiry > now_ts())
                {
                    grants.push(grant.clone());
                }
            }
        }
    }
    anyhow::ensure!(
        grants.len() <= 4,
        "Too many approved model services for a bounded observation"
    );
    Ok(grants)
}

/// Destination authority for a remote model operation. The grant must have
/// been issued by this Runtime, stay approved and shared, and the requester
/// must still be an accepted contact whose device key matches the Carrier
/// source endpoint.
pub(crate) fn authorize_home_service_model(
    data_dir: &std::path::Path,
    network: &crate::collaboration_network::VerifiedCollaborationNetworkProfile,
    source: &iroh::PublicKey,
    grant_id: &str,
    requester_principal_id: &str,
    now: u64,
) -> anyhow::Result<super::ModelServiceGrant> {
    let principals = crate::auth::active_passkey_principals(data_dir)?;
    anyhow::ensure!(
        principals.len() <= 64,
        "model authority scope is unavailable"
    );
    let local_did = crate::collaboration_profile_authority::load_existing_device_did(data_dir)?
        .ok_or_else(|| anyhow::anyhow!("model signing identity unavailable"))?;
    let mut authorized = None;
    for (principal, provider_is_admin) in passkey_principals_once(principals) {
        let Some(context) = ctx_or_warn(data_dir, &principal, "authorize_home_service_model")
        else {
            continue;
        };
        let state = home_services_requests_state(data_dir, &context)?;
        for record in state
            .requests
            .values()
            .filter(|record| super::model_grant_id(&record.request_id) == grant_id)
        {
            // Only a current admin hands out the Home's hosted AI connection.
            anyhow::ensure!(
                record.authenticated_request
                    && record.status == "approved"
                    && record.service_uri == super::MODEL_SERVICE_URI
                    && record.service_kind == super::MODEL_SERVICE_KIND
                    && (provider_is_admin
                        || !record
                            .approved_offer_ids
                            .iter()
                            .any(|id| crate::api::model_provider_config::is_hosted_offer_id(id)))
                    && (home_services_local_model_shared(data_dir, &context)?
                        || crate::api::any_hosted_model_shared(data_dir)),
                "model grant is not active"
            );
            let contact = accepted_contact_for_carrier_source(
                data_dir, network, &context, &local_did, source,
            )?;
            anyhow::ensure!(
                contact.is_some() && record.requester_did == contact,
                "model requester is no longer an accepted contact"
            );
            let grant = super::ModelServiceGrant {
                provider_principal_id: context.principal_id().to_string(),
                requester_principal_id: record
                    .requester_principal_id
                    .clone()
                    .ok_or_else(|| anyhow::anyhow!("model requester principal required"))?,
                requester_endpoint: record
                    .requester_peer_id
                    .parse::<iroh::PublicKey>()
                    .ok()
                    .ok_or_else(|| anyhow::anyhow!("model requester identity invalid"))?,
                grant_id: grant_id.to_string(),
                revision: record.updated_at,
                expires_at: record
                    .grant_expires_at
                    .ok_or_else(|| anyhow::anyhow!("model grant expiry required"))?,
                approved_offer_ids: record.approved_offer_ids.clone(),
                approved_offer_revision: record.approved_offer_revision.clone(),
                provider_may_share_hosted: provider_is_admin,
            };
            grant.validate(source, requester_principal_id, now)?;
            anyhow::ensure!(authorized.is_none(), "model grant ownership is ambiguous");
            authorized = Some(grant);
        }
    }
    authorized.ok_or_else(|| anyhow::anyhow!("model grant was not issued by this Runtime"))
}

pub(in crate::api::gateway) fn home_services_remote_engine_grants(
    data_dir: &std::path::Path,
    context: &HomeLaunchTokenContext,
    discovery_service: Option<
        &crate::collaboration_discovery_runtime::CollaborationDiscoveryService,
    >,
) -> anyhow::Result<Vec<serde_json::Value>> {
    let state = home_services_selection_state(data_dir, context)?;
    let contacts = home_services_peer_contacts_state(data_dir, context, discovery_service)?;
    let mut grants = Vec::new();
    for record in state.remote_offer_requests.values() {
        if record.status == "approved"
            && record.service_kind == crate::carrier::ENGINE_SERVICE_KIND
            && state.remote_offer_ids.contains(&record.offer_id)
            && contacts
                .contacts
                .values()
                .any(|contact| contact.peer_id == record.target_peer_id)
            && record
                .pending_access_decision
                .as_ref()
                .is_none_or(|pending| pending.decision == "approved")
        {
            if let Some(grant) = &record.remote_engine_grant {
                anyhow::ensure!(
                    grant["principal_id"].as_str() == Some(context.principal_id()),
                    "Engine grant owner changed"
                );
                grants.push(grant.clone());
            }
        }
    }
    anyhow::ensure!(
        grants.len() <= 4,
        "Too many approved Engine services for a bounded observation"
    );
    Ok(grants)
}

/// Runtime receive authority comes from the current durable principal and
/// verified Profile/contact store. An app launch token is not a background lease.
/// Use the same request and decision validators as the foreground Services path.
pub(crate) fn sync_runtime_services_mailboxes(
    data_dir: &std::path::Path,
    discovery_service: &crate::collaboration_discovery_runtime::CollaborationDiscoveryService,
    provider_registry: &elastos_runtime::provider::ProviderRegistry,
    round: usize,
) -> anyhow::Result<()> {
    let principals = crate::auth::active_passkey_principals(data_dir)?;
    anyhow::ensure!(
        principals.len() <= 64,
        "Services principal scope is unavailable"
    );
    if principals.is_empty() {
        return Ok(());
    }
    let principal = &principals[round % principals.len()];
    let context = match stored_passkey_principal_context(data_dir, principal) {
        Ok(context) => context,
        Err(err) => {
            tracing::warn!(
                principal_id = %principal.principal_id,
                error = %err,
                "Services mailbox sync skipped: principal root unresolved"
            );
            return Ok(());
        }
    };
    if load_configured_contact_authority_for_context(data_dir, &context, Some(discovery_service))?
        .is_none()
    {
        return Ok(());
    }
    // Keep requests and decisions independent: an unavailable incoming request
    // path must not prevent a previously issued decision from being applied.
    let requests = home_services_sync_access_requests(
        data_dir,
        &context,
        Some(discovery_service),
        Some(provider_registry),
    );
    let decisions = home_services_sync_access_decisions(
        data_dir,
        &context,
        Some(discovery_service),
        Some(provider_registry),
    );
    let left = home_services_leave_unneeded_line(data_dir, discovery_service, &principals);
    requests.and(decisions).and(left)
}

pub(super) fn home_services_sync_access_requests(
    data_dir: &std::path::Path,
    context: &HomeLaunchTokenContext,
    discovery_service: Option<
        &crate::collaboration_discovery_runtime::CollaborationDiscoveryService,
    >,
    provider_registry: Option<&elastos_runtime::provider::ProviderRegistry>,
) -> anyhow::Result<()> {
    let mutation_lock = home_services_mutation_lock(data_dir)?;
    let _guard = mutation_lock
        .lock()
        .map_err(|_| anyhow::anyhow!("Services state is unavailable"))?;
    let model_shared = home_services_local_model_shared(data_dir, context)?
        || crate::api::any_hosted_model_shared(data_dir);
    let contacts = home_services_peer_contacts_state(data_dir, context, discovery_service)?;
    let known_peers = contacts
        .contacts
        .values()
        .filter_map(|contact| {
            let peer_id = contact.peer_id.trim();
            (!peer_id.is_empty()).then(|| peer_id.to_string())
        })
        .collect::<BTreeSet<_>>();
    if known_peers.is_empty() || !home_services_answer_on_the_line(data_dir, context)? {
        return Ok(());
    }
    let runtime = services_attach_peer_runtime_blocking(data_dir, discovery_service)?;
    services_peer_gossip_join_blocking(&runtime, HOME_SERVICES_REQUESTS_TOPIC, "dht")?;
    services_gossip_join_known_peers_blocking(
        &runtime,
        HOME_SERVICES_REQUESTS_TOPIC,
        &known_peers.iter().cloned().collect::<Vec<_>>(),
    )?;
    let recv = services_peer_provider_request_blocking(
        &runtime.transport,
        "gossip_recv",
        serde_json::json!({
            "topic": HOME_SERVICES_REQUESTS_TOPIC,
            "consumer_id": format!("home-services-requests:{}", context.principal_id()),
            "skip_sender_id": home_services_local_device_did(data_dir)?,
            "limit": 64,
        }),
    )?;
    let messages = recv
        .get("data")
        .and_then(|data| data.get("messages"))
        .and_then(serde_json::Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut state = home_services_requests_state(data_dir, context)?;
    let mut changed = false;
    let prior_catalog_peers = state.catalog_last_response_at.len();
    state
        .catalog_last_response_at
        .retain(|peer_id, _| known_peers.contains(peer_id));
    changed |= state.catalog_last_response_at.len() != prior_catalog_peers;
    let prior_pending = state.pending_model_catalogs.len();
    state.pending_model_catalogs.retain(|peer_id, request| {
        known_peers.contains(peer_id)
            && now_ts().saturating_sub(request.created_at) <= HOME_MODEL_CATALOG_TTL_SECS
    });
    changed |= state.pending_model_catalogs.len() != prior_pending;
    for message in messages {
        let Ok(payload) = crate::carrier::verify_service_message(&message, "requester_peer_id")
        else {
            continue;
        };
        if !contacts.contacts.values().any(|contact| {
            payload
                .get("requester_peer_id")
                .and_then(serde_json::Value::as_str)
                == Some(contact.peer_id.as_str())
                && payload
                    .get("requester_did")
                    .and_then(serde_json::Value::as_str)
                    == contact.did.as_deref()
        }) {
            continue;
        }
        if payload["kind"] == "model_offer_catalog_request" {
            let now = now_ts();
            let request_id = home_services_payload_text(&payload, "request_id", 256)
                .filter(|id| home_services_request_id_is_valid(id));
            let peer_id = home_services_payload_text(&payload, "requester_peer_id", 256);
            let did = home_services_payload_text(&payload, "requester_did", 256);
            let principal_id = home_services_payload_text(&payload, "requester_principal_id", 256);
            let created_at = payload["created_at"].as_u64().unwrap_or_default();
            if payload["schema"] == "elastos.model-offer-catalog-request/v1"
                && payload["target_peer_id"].as_str() == Some(&runtime.peer_id)
                && created_at > 0
                && created_at <= now.saturating_add(30)
                && now.saturating_sub(created_at) <= HOME_MODEL_CATALOG_TTL_SECS
            {
                if let (
                    Some(request_id),
                    Some(peer_id),
                    Some(requester_did),
                    Some(requester_principal_id),
                ) = (request_id, peer_id, did, principal_id)
                {
                    state.pending_model_catalogs.insert(
                        peer_id.clone(),
                        HomePendingModelCatalogRequest {
                            request_id,
                            requester_peer_id: peer_id,
                            requester_did,
                            requester_principal_id,
                            created_at,
                        },
                    );
                    changed = true;
                }
            }
            continue;
        }
        changed |= home_services_merge_access_request(
            &mut state,
            &known_peers,
            &payload,
            &runtime.peer_id,
        );
    }
    while state.requests.len() > 64 {
        let Some(oldest) = state
            .requests
            .iter()
            .min_by_key(|(_, request)| request.created_at)
            .map(|(request_id, _)| request_id.clone())
        else {
            break;
        };
        state.requests.remove(&oldest);
        changed = true;
    }
    let now = now_ts();
    let mut catalog_requests = state
        .pending_model_catalogs
        .iter()
        .filter(|(peer_id, _)| {
            model_shared
                && now.saturating_sub(
                    state
                        .catalog_last_response_at
                        .get(*peer_id)
                        .copied()
                        .unwrap_or_default(),
                ) >= HOME_MODEL_CATALOG_RESPONSE_COOLDOWN_SECS
        })
        .map(|(peer_id, request)| {
            (
                state
                    .catalog_last_response_at
                    .get(peer_id)
                    .copied()
                    .unwrap_or_default(),
                peer_id.clone(),
                request.clone(),
            )
        })
        .collect::<Vec<_>>();
    catalog_requests
        .sort_by_key(|(last_response, _, request)| (*last_response, request.created_at));
    catalog_requests.truncate(4);
    for (_, peer_id, _) in &catalog_requests {
        state.catalog_last_response_at.insert(peer_id.clone(), now);
        changed = true;
    }
    if changed {
        state.updated_at = now_ts();
        home_save_services_requests_state(data_dir, context, &state)?;
    }
    drop(_guard);
    let mut delivered = Vec::new();
    for (_, peer_id, request) in catalog_requests {
        match provider_registry
            .ok_or_else(|| anyhow::anyhow!("model provider unavailable"))
            .and_then(|registry| {
                home_services_send_model_catalog_response(
                    data_dir,
                    context,
                    discovery_service,
                    &runtime,
                    registry,
                    &request,
                )
            }) {
            Ok(()) => delivered.push((peer_id, request.request_id)),
            Err(error) => tracing::warn!(%error, "shared model catalog response unavailable"),
        }
    }
    if !delivered.is_empty() {
        let _guard = mutation_lock
            .lock()
            .map_err(|_| anyhow::anyhow!("Services state is unavailable"))?;
        let mut state = home_services_requests_state(data_dir, context)?;
        for (peer_id, request_id) in delivered {
            if state
                .pending_model_catalogs
                .get(&peer_id)
                .is_some_and(|pending| pending.request_id == request_id)
            {
                state.pending_model_catalogs.remove(&peer_id);
            }
        }
        state.updated_at = now_ts();
        home_save_services_requests_state(data_dir, context, &state)?;
    }
    Ok(())
}

fn home_services_merge_access_request(
    state: &mut HomeServicesRequestsState,
    known_peers: &BTreeSet<String>,
    payload: &serde_json::Value,
    local_peer_id: &str,
) -> bool {
    if payload.get("schema").and_then(serde_json::Value::as_str)
        != Some("elastos.service-access-request/v1")
        || payload.get("kind").and_then(serde_json::Value::as_str) != Some("service_access_request")
        || payload
            .get("target_peer_id")
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            != Some(local_peer_id)
    {
        return false;
    }
    let Some(request_id) = home_services_payload_text(payload, "request_id", 256) else {
        return false;
    };
    if !home_services_request_id_is_valid(&request_id) {
        return false;
    }
    let Some(requester_peer_id) = home_services_payload_text(payload, "requester_peer_id", 256)
    else {
        return false;
    };
    if !known_peers.contains(&requester_peer_id) {
        return false;
    }
    let Some(service_uri) = home_services_payload_text(payload, "service_uri", 256) else {
        return false;
    };
    let Some(service_kind) = home_services_payload_text(payload, "service_kind", 128) else {
        return false;
    };
    if !home_services_supported_request(&service_kind, &service_uri) {
        return false;
    }
    let handle = clean_services_peer_payload_handle(payload);
    let requester_display_name =
        clean_services_peer_payload_display_name(payload, handle.as_deref(), None);
    let now = now_ts();
    let created_at = payload
        .get("created_at")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    if created_at == 0
        || created_at > now.saturating_add(30)
        || now.saturating_sub(created_at) > crate::carrier::EXIT_GRANT_TTL_SECS
        || state.requests.contains_key(&request_id)
    {
        // Request IDs bind an immutable, authenticated requester and scope.
        // A replay cannot change a previously approved record or its revision.
        return false;
    }
    let status = "pending".to_string();
    let record = HomeServiceAccessRequestRecord {
        grant_scope: home_services_payload_text(payload, "grant_scope", 128),
        request_id: request_id.clone(),
        offer_id: home_services_payload_text(payload, "offer_id", 256).unwrap_or_default(),
        requested_model_offer_id: home_services_payload_text(payload, "model_offer_id", 256),
        requested_model_offer_revision: home_services_payload_text(
            payload,
            "model_offer_revision",
            71,
        ),
        service_uri,
        service_kind,
        service_display_name: home_services_payload_text(payload, "service_display_name", 256)
            .unwrap_or_else(|| "Browser Exit Node".to_string()),
        requester_peer_id,
        requester_did: home_services_payload_text(payload, "requester_did", 256),
        requester_principal_id: home_services_payload_text(payload, "requester_principal_id", 256),
        requester_display_name,
        requester_handle: handle,
        created_at,
        updated_at: state
            .requests
            .get(&request_id)
            .map(|previous| previous.updated_at.max(now))
            .unwrap_or(now),
        status,
        authenticated_request: true,
        grant_expires_at: None,
        approved_offer_ids: BTreeSet::new(),
        approved_offer_revision: String::new(),
        exit_max_active_streams: None,
        exit_max_active_streams_per_principal: None,
    };
    let changed = state
        .requests
        .get(&request_id)
        .map(|existing| {
            existing.offer_id != record.offer_id
                || existing.service_uri != record.service_uri
                || existing.service_kind != record.service_kind
                || existing.service_display_name != record.service_display_name
                || existing.requester_peer_id != record.requester_peer_id
                || existing.requester_did != record.requester_did
                || existing.requester_principal_id != record.requester_principal_id
                || existing.requester_display_name != record.requester_display_name
                || existing.requester_handle != record.requester_handle
                || existing.status != record.status
        })
        .unwrap_or(true);
    if changed {
        state.requests.insert(request_id, record);
    }
    changed
}

/// Inbox copy per service kind: what the owner is asked for, and what an
/// approval does.
fn home_services_request_notification_copy(kind: &str, uri: &str) -> (&'static str, &'static str) {
    if kind == crate::carrier::ENGINE_SERVICE_KIND && uri == crate::carrier::ENGINE_SERVICE_URI {
        (
            "Browser Engine",
            "Approval allows the requested Browser Engine operations through your Runtime.",
        )
    } else if kind == super::MODEL_SERVICE_KIND && uri == super::MODEL_SERVICE_URI {
        (
            "AI model",
            "Approval is for one named model offer through your Runtime. A generic request needs a new exact-offer request before approval.",
        )
    } else {
        (
            "Browser Exit Node",
            "Approval records your intent; Browser access still requires an installed remote Exit grant.",
        )
    }
}

const PRIVATE_ENGINE_APPROVAL_COPY: &str =
    "Your Browser Engine is not shared, so this request cannot be approved.";
const HOSTED_MODEL_APPROVAL_COPY: &str =
    "Only an admin can approve use of this Home's hosted AI connection.";

pub(super) fn append_home_service_access_notifications(
    data_dir: &std::path::Path,
    context: &HomeLaunchTokenContext,
    notifications: &mut HomeNotificationsSummary,
) {
    let Ok(state) = home_services_requests_state(data_dir, context) else {
        return;
    };
    let now = now_ts();
    let mut pending = state
        .requests
        .values()
        .filter(|request| request.status == "pending")
        .cloned()
        .collect::<Vec<_>>();
    pending.sort_by_key(|request| request.created_at);
    let mut grants = state
        .requests
        .values()
        .filter(|request| {
            request.status == "approved"
                && request.service_kind == super::MODEL_SERVICE_KIND
                && request
                    .grant_expires_at
                    .is_some_and(|expires_at| expires_at > now)
        })
        .cloned()
        .collect::<Vec<_>>();
    grants.sort_by_key(|request| request.updated_at);
    let existing_ids = notifications
        .entries
        .iter()
        .map(|entry| entry.id.clone())
        .collect::<BTreeSet<_>>();
    for request in pending {
        let id = format!("service-access-request:{}", request.request_id);
        if existing_ids.contains(&id) {
            continue;
        }
        let (service_noun, approval_effect) =
            home_services_request_notification_copy(&request.service_kind, &request.service_uri);
        notifications.unread_count += 1;
        notifications.attention_count += 1;
        let approval_effect = if request.service_kind == super::MODEL_SERVICE_KIND {
            match request.requested_model_offer_id.as_deref() {
                Some(id) => {
                    let detail =
                        crate::api::model_provider_config::hosted_model_offer_hint(data_dir, id)
                            .map(|hint| {
                                format!(
                                    "{} via {}, model {}",
                                    hint.offer_title, hint.provider_label, hint.requested_selector
                                )
                            })
                            .unwrap_or_else(|| id.to_string());
                    let revision = request
                        .requested_model_offer_revision
                        .as_deref()
                        .unwrap_or("revision unavailable");
                    format!(
                        "{approval_effect} Requested offer: {detail} ({id}), revision {revision}."
                    )
                }
                None => approval_effect.to_string(),
            }
        } else if request.service_kind == crate::carrier::ENGINE_SERVICE_KIND
            && request.service_uri == crate::carrier::ENGINE_SERVICE_URI
        {
            match home_services_local_engine_shared(data_dir, context) {
                Ok(false) => PRIVATE_ENGINE_APPROVAL_COPY.to_string(),
                Ok(true) => approval_effect.to_string(),
                Err(_) => {
                    "This Home could not check whether your Browser Engine is shared.".to_string()
                }
            }
        } else {
            approval_effect.to_string()
        };
        notifications.entries.push(HomeNotificationEntrySummary {
            requesting_origin: None,
            id,
            source_app: INBOX_CAPSULE_ID.to_string(),
            kind: "service_access_request".to_string(),
            title: format!(
                "{} requests your {service_noun}",
                request.requester_display_name
            ),
            body: format!(
                "{} wants to use {}. {approval_effect}",
                request.requester_display_name, request.service_display_name
            ),
            action_ref: Some(HomeNotificationActionSummary {
                app: INBOX_CAPSULE_ID.to_string(),
                action_id: format!("service-approve-request:{}", request.request_id),
            }),
            severity: "attention".to_string(),
            read: false,
            created_at: request.created_at,
            ..Default::default()
        });
    }
    for request in grants {
        let id = format!("service-access-grant:{}", request.request_id);
        if existing_ids.contains(&id) {
            continue;
        }
        let (service_noun, _) =
            home_services_request_notification_copy(&request.service_kind, &request.service_uri);
        notifications.entries.push(HomeNotificationEntrySummary {
            requesting_origin: None,
            id,
            source_app: INBOX_CAPSULE_ID.to_string(),
            kind: "service_access_grant".to_string(),
            title: format!(
                "{} may use your {service_noun}",
                request.requester_display_name
            ),
            body: format!(
                "{} may use {}. Revoke access to stop new runs and cancel open runs.",
                request.requester_display_name, request.service_display_name
            ),
            action_ref: Some(HomeNotificationActionSummary {
                app: INBOX_CAPSULE_ID.to_string(),
                action_id: format!("service-deny-request:{}", request.request_id),
            }),
            severity: "info".to_string(),
            read: true,
            created_at: request.updated_at,
            ..Default::default()
        });
    }
}

pub(super) fn approve_home_service_access_request(
    data_dir: &std::path::Path,
    context: &HomeLaunchTokenContext,
    registry: Option<&elastos_runtime::provider::ProviderRegistry>,
    discovery_service: Option<
        &crate::collaboration_discovery_runtime::CollaborationDiscoveryService,
    >,
    request_id: &str,
) -> anyhow::Result<String> {
    home_services_mark_access_request(
        data_dir,
        context,
        registry,
        discovery_service,
        request_id,
        "approved",
    )
}

/// Deny as this principal. `Err` means no denial was saved (unknown request
/// for this principal, invalid id, or a save failure); nothing may follow it.
pub(super) fn deny_home_service_access_request(
    data_dir: &std::path::Path,
    context: &HomeLaunchTokenContext,
    discovery_service: Option<
        &crate::collaboration_discovery_runtime::CollaborationDiscoveryService,
    >,
    request_id: &str,
) -> anyhow::Result<HomeServiceAccessDecisionRecorded> {
    home_services_record_access_decision(
        data_dir,
        context,
        None,
        discovery_service,
        request_id,
        "denied",
    )
}

/// A service access decision this principal made and this Runtime saved. The
/// decision holds whether or not the requester could be notified; `delivery`
/// reports that second, separate step.
pub(super) struct HomeServiceAccessDecisionRecorded {
    pub message: String,
    pub delivery: anyhow::Result<()>,
}

impl HomeServiceAccessDecisionRecorded {
    /// The one-line result for a UI action: a delivery failure surfaces as the
    /// error the caller always showed, after the decision itself is safe.
    pub fn into_message(self) -> anyhow::Result<String> {
        self.delivery.map(|()| self.message)
    }
}

fn home_services_mark_access_request(
    data_dir: &std::path::Path,
    context: &HomeLaunchTokenContext,
    registry: Option<&elastos_runtime::provider::ProviderRegistry>,
    discovery_service: Option<
        &crate::collaboration_discovery_runtime::CollaborationDiscoveryService,
    >,
    request_id: &str,
    status: &str,
) -> anyhow::Result<String> {
    home_services_record_access_decision(
        data_dir,
        context,
        registry,
        discovery_service,
        request_id,
        status,
    )?
    .into_message()
}

/// Authorize (principal-scoped lookup), apply and save the decision, then try
/// to deliver it. `Err` means nothing was saved; `Ok` means the decision is
/// this Runtime's truth even if `delivery` failed.
fn home_services_record_access_decision(
    data_dir: &std::path::Path,
    context: &HomeLaunchTokenContext,
    registry: Option<&elastos_runtime::provider::ProviderRegistry>,
    discovery_service: Option<
        &crate::collaboration_discovery_runtime::CollaborationDiscoveryService,
    >,
    request_id: &str,
    status: &str,
) -> anyhow::Result<HomeServiceAccessDecisionRecorded> {
    let request_id = request_id.trim();
    if !home_services_request_id_is_valid(request_id) {
        anyhow::bail!("service request id is invalid");
    }
    let mutation_lock = home_services_mutation_lock(data_dir)?;
    let _guard = mutation_lock
        .lock()
        .map_err(|_| anyhow::anyhow!("Services state is unavailable"))?;
    let mut state = home_services_requests_state(data_dir, context)?;
    let Some(request) = state.requests.get(request_id).cloned() else {
        anyhow::bail!("service request not found");
    };
    // Decisions in the same clock second still need distinct, ordered revisions.
    let revision = now_ts().max(request.updated_at.saturating_add(1));
    if revision
        > now_ts().saturating_add(
            elastos_common::collaboration_protocol::MAX_COLLABORATION_CLOCK_SKEW_SECS,
        )
    {
        anyhow::bail!("service access decision clock is ahead; retry later");
    }
    if !matches!(status, "approved" | "denied") || !request.authenticated_request {
        anyhow::bail!("service request requires an authenticated requester");
    }
    if status == "approved" {
        if request.service_kind == super::MODEL_SERVICE_KIND
            && request.service_uri == super::MODEL_SERVICE_URI
            && request
                .requested_model_offer_id
                .as_deref()
                .is_some_and(crate::api::model_provider_config::is_hosted_offer_id)
            && require_admin_principal(data_dir, context).is_err()
        {
            anyhow::bail!(HOSTED_MODEL_APPROVAL_COPY);
        }
        let contacts = home_services_peer_contacts_state(data_dir, context, discovery_service)?;
        if !contacts.contacts.values().any(|contact| {
            contact.peer_id == request.requester_peer_id && contact.did == request.requester_did
        }) {
            anyhow::bail!("service request person or shared offer is no longer available");
        }
        if !home_services_request_shared(data_dir, context, &request)? {
            if request.service_kind == crate::carrier::ENGINE_SERVICE_KIND
                && request.service_uri == crate::carrier::ENGINE_SERVICE_URI
            {
                anyhow::bail!(PRIVATE_ENGINE_APPROVAL_COPY);
            }
            anyhow::bail!("service request person or shared offer is no longer available");
        }
    }
    let mut request = request;
    if status == "approved"
        && request.service_kind == super::MODEL_SERVICE_KIND
        && request.service_uri == super::MODEL_SERVICE_URI
    {
        let registry = registry.ok_or_else(|| anyhow::anyhow!("model provider unavailable"))?;
        let result = tokio::runtime::Handle::current().block_on(async {
            tokio::time::timeout(
                std::time::Duration::from_secs(3),
                registry.send_raw("model", &serde_json::json!({"op":"offers_list"})),
            )
            .await
        })??;
        let requested_id = request
            .requested_model_offer_id
            .as_deref()
            .filter(|id| super::gateway_model_service::safe_id(id, 256))
            .ok_or_else(|| anyhow::anyhow!("exact model offer request required"))?;
        let offer = super::gateway_model_service::shareable_offer_for_home(
            &result,
            data_dir,
            home_services_local_model_shared(data_dir, context)?,
            requested_id,
        )
        .ok_or_else(|| anyhow::anyhow!("requested model offer is unavailable"))?;
        // Sharing decides "hosted" from the listing, whatever the offer id.
        if super::gateway_model_service::listed_offer_is_hosted(&offer)
            && require_admin_principal(data_dir, context).is_err()
        {
            anyhow::bail!(HOSTED_MODEL_APPROVAL_COPY);
        }
        let offer_revision =
            super::gateway_model_service::offer_execution_revision(&result, requested_id)
                .ok_or_else(|| anyhow::anyhow!("requested model offer revision unavailable"))?;
        anyhow::ensure!(
            request.requested_model_offer_revision.as_deref() == Some(offer_revision),
            "requested model offer revision changed; request again"
        );
        request.approved_offer_ids = BTreeSet::from([requested_id.to_string()]);
        request.approved_offer_revision = offer_revision.to_string();
    }
    request.status = status.to_string();
    request.updated_at = revision;
    let grant_ttl = if request.service_kind == super::MODEL_SERVICE_KIND {
        super::MODEL_GRANT_TTL_SECS
    } else {
        crate::carrier::EXIT_GRANT_TTL_SECS
    };
    request.grant_expires_at = (status == "approved").then(|| revision.saturating_add(grant_ttl));
    if request.service_uri == HOME_BROWSER_EXIT_PEER_SERVICE_URI {
        let limit = (status == "approved").then_some(crate::carrier::EXIT_GRANT_MAX_STREAMS);
        request.exit_max_active_streams = limit;
        request.exit_max_active_streams_per_principal = limit;
    }
    state
        .requests
        .insert(request_id.to_string(), request.clone());
    state.updated_at = revision;
    // The provider owns revocation even when the requester cannot receive gossip.
    home_save_services_requests_state(data_dir, context, &state)?;
    let delivery = home_services_send_access_decision(
        data_dir,
        context,
        discovery_service,
        &request,
        status,
        revision,
    )
    .map_err(|err| {
        if profile_required_message(&err).is_some() {
            err
        } else {
            err.context("service access request delivery failed")
        }
    });
    let requester = request.requester_display_name.clone();
    Ok(HomeServiceAccessDecisionRecorded {
        message: match status {
            "approved" => format!(
                "Approved service request from {requester}. A private scoped grant was sent to the requester."
            ),
            "denied" => format!("Denied service request from {requester}."),
            _ => "Updated service request.".to_string(),
        },
        delivery,
    })
}

pub(super) fn require_admin_principal(
    data_dir: &std::path::Path,
    context: &HomeLaunchTokenContext,
) -> anyhow::Result<()> {
    require_admin_proof_binding(data_dir, context.proof_binding_id())
}

/// What an owner reads whose session came from a wallet, where Home takes only
/// a session from a passkey.
pub(super) const SIGN_IN_WITH_PASSKEY: &str = "Sign in with your passkey to do this.";

/// `require_admin_principal` for what a person does on a page. It refuses the
/// same people, and tells an owner with a wallet session what to do.
pub(super) fn require_owner_passkey(
    data_dir: &std::path::Path,
    context: &HomeLaunchTokenContext,
) -> anyhow::Result<()> {
    require_admin_principal(&home_launch_auth_data_dir(data_dir), context).map_err(|refusal| {
        match require_admin_signin_principal(data_dir, context) {
            Ok(()) => anyhow::anyhow!(SIGN_IN_WITH_PASSKEY),
            Err(_) => refusal,
        }
    })
}

/// Account role check for actions whose consumer separately requires a fresh passkey.
pub(super) fn require_admin_signin_principal(
    data_dir: &std::path::Path,
    context: &HomeLaunchTokenContext,
) -> anyhow::Result<()> {
    let id = context
        .proof_binding_id()
        .ok_or_else(|| anyhow::anyhow!("admin sign-in required"))?;
    let p =
        crate::auth::load_principal_for_proof_binding(&home_launch_auth_data_dir(data_dir), id)?;
    crate::auth::ensure_proof_binding_not_revoked(&p)?;
    anyhow::ensure!(
        p.principal_id == context.principal_id()
            && crate::auth::is_admin(&p)
            && (p.proof_binding.passkey.is_some() || id.starts_with("proof:signin-wallet:")),
        "admin sign-in required"
    );
    Ok(())
}

fn require_admin_proof_binding(
    data_dir: &std::path::Path,
    proof_binding_id: Option<&str>,
) -> anyhow::Result<()> {
    let Some(proof_binding_id) = proof_binding_id else {
        anyhow::bail!("admin passkey required");
    };
    let principal = crate::auth::load_principal_for_proof_binding(data_dir, proof_binding_id)?;
    crate::auth::ensure_proof_binding_not_revoked(&principal)?;
    if !crate::auth::is_admin(&principal) || principal.proof_binding.passkey.is_none() {
        anyhow::bail!("admin passkey required");
    }
    Ok(())
}

/// The host itself (its proofless local token) or an admin passkey. Guests
/// never reach host-wide surfaces such as the Runtime audit log or terminal.
pub(super) fn acts_for_host(data_dir: &std::path::Path, proof_binding_id: Option<&str>) -> bool {
    proof_binding_id.is_none() || require_admin_proof_binding(data_dir, proof_binding_id).is_ok()
}

fn apply_hosted_share_selection(data_dir: &std::path::Path, selected: &mut BTreeSet<String>) {
    let Ok(cards) = crate::api::hosted_model_share_cards(data_dir) else {
        return;
    };
    for card in cards {
        if card.share_enabled {
            selected.insert(card.offer_id);
        } else {
            selected.remove(&card.offer_id);
        }
    }
}

fn apply_home_services_selection(
    data_dir: &std::path::Path,
    context: &HomeLaunchTokenContext,
    services: &mut HomeServicesSummary,
) -> anyhow::Result<()> {
    let state = home_services_selection_state(data_dir, context)?;
    let local_offers = std::mem::take(&mut services.local_offers);
    let remote_offers = std::mem::take(&mut services.remote_offers);

    let mut local_selected = state.local_offer_ids.clone();
    apply_hosted_share_selection(data_dir, &mut local_selected);
    let (local_offers, available_local_offers) =
        partition_service_offers(local_offers, &local_selected);
    let (mut remote_offers, available_remote_offers) =
        partition_service_offers(remote_offers, &state.remote_offer_ids);
    let now = now_ts();
    for offer in &mut remote_offers {
        if let Some(request) = state.remote_offer_requests.get(&offer.offer_id) {
            let installed =
                request.status == "approved" && request.installed_remote_exit_id.is_some();
            offer.status = match request.status.as_str() {
                "approved" if installed => "active",
                "approved" if remote_offer_request_expired(request, now) => "expired",
                "approved" => "approved",
                "denied" => "denied",
                _ => "requested",
            }
            .to_string();
            offer.enabled = installed;
            if installed {
                offer.grant_required = false;
                offer.grant_scope = "installed_remote_carrier_exit_grant".to_string();
                offer.route = Some("/apps/browser/".to_string());
            }
        }
    }

    services.local_offer_count = local_offers.len();
    services.remote_offer_count = remote_offers.len();
    services.available_local_offer_count = available_local_offers.len();
    services.available_remote_offer_count = available_remote_offers.len();
    services.local_offers = local_offers;
    services.remote_offers = remote_offers;
    services.available_local_offers = available_local_offers;
    services.available_remote_offers = available_remote_offers;
    services.model_catalogs = services
        .remote_offers
        .iter()
        .chain(services.available_remote_offers.iter())
        .filter_map(|offer| {
            state
                .model_catalog_requests
                .get(&offer.offer_id)
                .filter(|catalog| catalog.expires_at > now && !catalog.entries.is_empty())
                .map(|catalog| (offer.offer_id.clone(), catalog.entries.clone()))
        })
        .collect();
    Ok(())
}

/// An approved request whose signed grant has passed its expiry. The card
/// says so, and asking again sends a fresh request instead of pretending the
/// old approval still works.
fn remote_offer_request_expired(request: &HomeServicesRemoteOfferRequestRecord, now: u64) -> bool {
    if request.status != "approved" {
        return false;
    }
    [&request.remote_model_grant, &request.remote_engine_grant]
        .into_iter()
        .flatten()
        .filter_map(|grant| grant["expires_at"].as_u64())
        .next()
        .is_some_and(|expires_at| expires_at <= now)
}

fn partition_service_offers(
    offers: Vec<HomeServiceOfferSummary>,
    selected_ids: &BTreeSet<String>,
) -> (Vec<HomeServiceOfferSummary>, Vec<HomeServiceOfferSummary>) {
    let mut selected = Vec::new();
    let mut available = Vec::new();
    for offer in offers {
        if selected_ids.contains(&offer.offer_id) || offer.source == "configured_remote_exit" {
            selected.push(offer);
        } else {
            available.push(available_service_offer(offer));
        }
    }
    (selected, available)
}

fn available_service_offer(mut offer: HomeServiceOfferSummary) -> HomeServiceOfferSummary {
    offer.enabled = false;
    if matches!(offer.status.as_str(), "enabled" | "configured") {
        offer.status = "available".to_string();
    }
    offer
}

pub(super) async fn home_events(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Query(query): Query<HomeEventsQuery>,
) -> Response {
    let authority = match require_home_runtime_wallet_authority(&state.data_dir, &headers) {
        Ok(authority) => authority,
        Err(err) => return home_error_response(err),
    };
    let context = authority.home_launch_context();
    let previous_cursor = query.cursor.unwrap_or_default();
    let wait_ms = query
        .wait_ms
        .unwrap_or(HOME_EVENTS_DEFAULT_WAIT_MS)
        .min(HOME_EVENTS_MAX_WAIT_MS);
    let deadline = std::time::Instant::now() + Duration::from_millis(wait_ms);
    loop {
        if let Err(err) = ensure_live_stream_session(&state.data_dir, &context) {
            return home_error_response(err);
        }
        let snapshot = home_realtime_snapshot(&state, &context, &authority).await;
        if let Err(err) = ensure_live_stream_session(&state.data_dir, &context) {
            return home_error_response(err);
        }
        let cursor = home_realtime_cursor(&snapshot);
        if previous_cursor.trim().is_empty() || cursor != previous_cursor {
            let events = home_realtime_events(&previous_cursor, &snapshot);
            return Json(HomeEventsResponse {
                schema: HOME_EVENTS_SCHEMA.to_string(),
                cursor,
                keepalive: false,
                retry_after_ms: HOME_EVENTS_RETRY_MS,
                events,
            })
            .into_response();
        }
        if wait_ms == 0 || std::time::Instant::now() >= deadline {
            return Json(HomeEventsResponse {
                schema: HOME_EVENTS_SCHEMA.to_string(),
                cursor,
                keepalive: true,
                retry_after_ms: HOME_EVENTS_RETRY_MS,
                events: Vec::new(),
            })
            .into_response();
        }
        tokio::time::sleep(Duration::from_millis(HOME_EVENTS_POLL_MS)).await;
    }
}

pub(super) async fn home_events_stream(
    State(state): State<GatewayState>,
    headers: HeaderMap,
) -> Response {
    let authority = match require_home_runtime_wallet_authority(&state.data_dir, &headers) {
        Ok(authority) => authority,
        Err(err) => return home_error_response(err),
    };
    let context = authority.home_launch_context();
    let stream_state = HomeEventsStreamState {
        state,
        context,
        authority,
        cursor: String::new(),
    };
    let stream = futures_lite::stream::unfold(stream_state, |mut stream_state| async move {
        let HomeEventsStreamState {
            state,
            context,
            authority,
            cursor,
        } = &mut stream_state;
        let response = next_home_events_stream_response(
            cursor,
            || home_realtime_snapshot(state, context, authority),
            || ensure_live_stream_session(&state.data_dir, context).is_ok(),
        )
        .await?;
        Some((
            Ok::<SseEvent, Infallible>(home_events_sse_event(response)),
            stream_state,
        ))
    });

    let mut response = Sse::new(stream)
        .keep_alive(
            KeepAlive::new()
                .interval(Duration::from_secs(HOME_EVENTS_STREAM_KEEPALIVE_SECS))
                .text("keepalive"),
        )
        .into_response();
    let headers = response.headers_mut();
    headers.insert(
        axum::http::header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("no-cache, no-transform"),
    );
    headers.insert(
        axum::http::HeaderName::from_static("x-accel-buffering"),
        axum::http::HeaderValue::from_static("no"),
    );
    response
}

/// Waits one poll interval before every snapshot after the first, so a
/// snapshot that changes on every call cannot turn the stream into a busy loop.
async fn next_home_events_stream_response<F, Fut, S>(
    cursor: &mut String,
    mut take_snapshot: F,
    mut session_live: S,
) -> Option<HomeEventsResponse>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = HomeRealtimeSnapshot>,
    S: FnMut() -> bool,
{
    loop {
        if !cursor.is_empty() {
            tokio::time::sleep(Duration::from_millis(HOME_EVENTS_POLL_MS)).await;
        }
        if !session_live() {
            return None;
        }
        let snapshot = take_snapshot().await;
        if !session_live() {
            return None;
        }
        let next = home_realtime_cursor(&snapshot);
        if cursor.is_empty() {
            *cursor = next;
        } else if next != *cursor {
            let events = home_realtime_events(cursor, &snapshot);
            *cursor = next.clone();
            return Some(HomeEventsResponse {
                schema: HOME_EVENTS_SCHEMA.to_string(),
                cursor: next,
                keepalive: false,
                retry_after_ms: HOME_EVENTS_RETRY_MS,
                events,
            });
        }
    }
}

struct HomeEventsStreamState {
    state: GatewayState,
    context: HomeLaunchTokenContext,
    authority: RuntimeWalletAuthority,
    cursor: String,
}

fn home_events_sse_event(response: HomeEventsResponse) -> SseEvent {
    let data = serde_json::to_string(&response).unwrap_or_else(|_| {
        format!(
            r#"{{"schema":"{}","cursor":"","keepalive":true,"retry_after_ms":{},"events":[]}}"#,
            HOME_EVENTS_SCHEMA, HOME_EVENTS_RETRY_MS
        )
    });
    SseEvent::default().event("runtime-events").data(data)
}

async fn home_realtime_snapshot(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
    authority: &RuntimeWalletAuthority,
) -> HomeRealtimeSnapshot {
    let data_dir = state.data_dir.clone();
    let mut home_state = tokio::task::spawn_blocking(move || home_state(&data_dir))
        .await
        .unwrap_or_default();
    // Read once for the whole snapshot: each check reads the sign-in records.
    let admin = ensure_admin_context(&state.data_dir, context).is_ok();
    let contact_authority = contact_authority_to_open_home(
        &state.data_dir,
        context,
        state.collaboration_discovery_service.as_ref(),
    );
    let contact_read = contact_authority
        .as_ref()
        .ok()
        .and_then(|authority| authority.as_ref())
        .map(|authority| authority.store.read_only_snapshot())
        .transpose();
    let mut contact_authority_unavailable = contact_authority.is_err() || contact_read.is_err();
    if apply_contact_request_notification_projection_from_snapshot(
        &state.data_dir,
        contact_authority
            .as_ref()
            .ok()
            .and_then(|authority| authority.as_ref()),
        contact_read.as_ref().ok().and_then(|read| read.as_ref()),
        state.community_reads(context),
        admin,
        &mut home_state.notifications,
    )
    .is_err()
    {
        contact_authority_unavailable = true;
        home_state.notifications =
            crate::notifications::load_summary_for(&state.data_dir, None, admin)
                .map(home_notifications_summary)
                .unwrap_or_default();
    }
    if apply_profile_people_authority_from_snapshot(
        &mut home_state.people,
        contact_read.as_ref().ok().and_then(|read| read.as_ref()),
    )
    .is_err()
    {
        home_state.people = HomePeopleSummary::default();
    }
    if contact_authority.is_err()
        || contact_read.is_err()
        || apply_services_peer_authority_from_snapshot(
            &state.data_dir,
            context,
            contact_read.as_ref().ok().and_then(|read| read.as_ref()),
            &mut home_state.services,
        )
        .is_err()
    {
        home_state.services = HomeServicesSummary::default();
    }
    if apply_home_services_selection(&state.data_dir, context, &mut home_state.services).is_err() {
        home_state.services = HomeServicesSummary::default();
    }
    if !admin {
        hide_admin_chat_join_requests(&mut home_state.room);
    }
    // A new direct message refreshes its conversation's notification time,
    // so the newest such time signals direct messages alongside the room.
    let direct_message_marker = home_state
        .notifications
        .entries
        .iter()
        .filter(|entry| crate::notifications::is_direct_message_notification_id(&entry.id))
        .map(|entry| entry.created_at)
        .max()
        .unwrap_or_default();
    let room_signature = format!(
        "{}:dm{direct_message_marker}",
        home_room_realtime_signature(&home_state.room)
    );
    let mut notifications = home_state.notifications;
    let wallet_approvals = system_wallet_approvals_summary(state, authority, false).await;
    let mut wallet_request_signature = wallet_approvals
        .approval_requests
        .iter()
        .map(|request| {
            format!(
                "{}:{}:{}:{}",
                request.request_id, request.status, request.intent, request.expires_at
            )
        })
        .collect::<Vec<_>>();
    wallet_request_signature.sort();
    append_inbox_requests(
        state,
        context,
        wallet_approvals.approval_requests,
        &mut notifications,
    )
    .await;
    let mut notification_signature = notifications
        .entries
        .iter()
        .map(|entry| {
            let action = entry
                .action_ref
                .as_ref()
                .map(|action| action.action_id.as_str())
                .unwrap_or("");
            let secondary = entry
                .secondary_action_ref
                .as_ref()
                .map(|action| action.action_id.as_str())
                .unwrap_or("");
            format!(
                "{}:{}:{}:{}:{}:{}",
                entry.id, entry.kind, entry.severity, entry.read, action, secondary
            )
        })
        .collect::<Vec<_>>();
    notification_signature.sort();
    if contact_authority_unavailable {
        notification_signature.push("contact-authority-unavailable".to_string());
    }
    // Hosted access decisions are owner Inbox items (gateway_inbox::owner_hosted_routes);
    // a request, decision, End or expiry reaches Inbox and System as `inbox.changed`.
    // The public metadata card changes detail without changing kind; its own
    // line carries what the card shows (META-PUBLIC A45-F3). Admins only.
    if let Some(public_metadata) =
        super::gateway_public_ipfs::public_metadata_realtime_signature(state, context)
    {
        notification_signature.push(public_metadata);
    }
    #[cfg(unix)]
    if admin {
        match crate::api::model_provider_egress_decision::realtime_signature(&state.data_dir) {
            Ok(hosted) => notification_signature.extend(hosted),
            Err(_) => notification_signature.push("hosted-routes-unavailable".to_string()),
        }
    }
    let browser_sessions = super::gateway_browser::browser_gateway_session_status(
        &state.data_dir,
        context.principal_id(),
        None,
        None,
    )
    .await;
    let recovery_readiness = recovery_readiness_for_context(&state.data_dir, context);
    let desktop_signature = home_desktop_events_signature(state, context).await;
    let mut people_signature = home_people_realtime_signature(&home_state.people);
    // The person's own name is changed in People and shown all over Home.
    let profile = match contact_authority.as_ref() {
        Ok(Some(authority)) => Some(authority.profile.clone()),
        _ => profile_to_open_home(&state.data_dir, context),
    };
    if let Some(profile) = profile {
        let document = profile.document();
        people_signature.push(format!(
            "profile:{}:{}",
            document.revision, document.display_name
        ));
    }
    if let (Some(service), Ok(Some(authority))) = (
        state.collaboration_discovery_service.as_ref(),
        contact_authority.as_ref(),
    ) {
        if let Ok(status) =
            service.read_only_status(authority.store.as_ref(), &authority.profile, now_ts())
        {
            people_signature.push(home_discovery_realtime_signature(&status));
        }
        // Waiting requests by DID change their row text when this flips.
        if service.profile_contact_delivery_unavailable() {
            people_signature.push("profile-contact-undeliverable".to_string());
        }
    }
    let services_signature = home_services_realtime_signature(&home_state.services);
    // Only an admin is asked. Home's page reads the questions themselves.
    let prompts_signature = match admin {
        true => home_prompts_realtime_signature(&state.data_dir),
        false => Vec::new(),
    };
    HomeRealtimeSnapshot {
        prompts_signature,
        principal_id: context.principal_id().to_string(),
        runtime_signature: home_runtime_realtime_signature(&state.data_dir),
        recovery_readiness,
        profile_readiness: profile_readiness_for_principal(
            &state.data_dir,
            &home_browser_principal_id(context),
            &home_browser_localhost_root(context),
        )
        .readiness,
        notification_signature,
        wallet_request_signature,
        desktop_signature,
        room_signature,
        people_signature,
        services_signature,
        browser_sessions,
    }
}

/// The questions of terminals and publishers that wait for an answer now.
fn home_prompts_realtime_signature(data_dir: &std::path::Path) -> Vec<String> {
    let mut waiting = super::gateway_home_cli_mint::waiting_ids().unwrap_or_default();
    waiting.extend(super::gateway_home_publisher_trust::waiting_ids(data_dir).unwrap_or_default());
    waiting.sort();
    waiting
}

fn home_runtime_realtime_signature(data_dir: &std::path::Path) -> String {
    let controller = crate::update_controller::status(data_dir).ok().flatten();
    stable_cursor_hash(&(
        GATEWAY_VERSION,
        std::env::var("ELASTOS_UPDATE_GENERATION").ok(),
        controller.as_ref().map(|status| {
            (
                &status.id,
                &status.phase,
                &status.current_version,
                &status.new_version,
            )
        }),
    ))
}

fn home_realtime_cursor(snapshot: &HomeRealtimeSnapshot) -> String {
    let parts = home_realtime_cursor_parts(snapshot);
    format!(
        "v1:home={};inbox={};wallet={};browser={};desktop={};chat-room={};people={};services={};prompts={}",
        parts.home,
        parts.inbox,
        parts.wallet,
        parts.browser,
        parts.desktop,
        parts.chat_room,
        parts.people,
        parts.services,
        parts.prompts
    )
}

struct HomeRealtimeCursorParts {
    home: String,
    inbox: String,
    wallet: String,
    browser: String,
    desktop: String,
    chat_room: String,
    people: String,
    services: String,
    prompts: String,
}

fn home_realtime_cursor_parts(snapshot: &HomeRealtimeSnapshot) -> HomeRealtimeCursorParts {
    HomeRealtimeCursorParts {
        home: stable_cursor_hash(&(
            &snapshot.principal_id,
            &snapshot.runtime_signature,
            &snapshot.recovery_readiness,
            &snapshot.profile_readiness,
        )),
        inbox: stable_cursor_hash(&(
            &snapshot.notification_signature,
            &snapshot.wallet_request_signature,
        )),
        wallet: stable_cursor_hash(&snapshot.wallet_request_signature),
        browser: stable_cursor_hash(&browser_sessions_cursor_value(&snapshot.browser_sessions)),
        desktop: stable_cursor_hash(&snapshot.desktop_signature),
        chat_room: stable_cursor_hash(&snapshot.room_signature),
        people: stable_cursor_hash(&snapshot.people_signature),
        services: stable_cursor_hash(&snapshot.services_signature),
        prompts: stable_cursor_hash(&snapshot.prompts_signature),
    }
}

/// Session fields that change with the clock, not with the session. Hashing
/// them made `browser.sessions.changed` fire on every poll.
const BROWSER_SESSION_CLOCK_FIELDS: [&str; 3] =
    ["age_ms", "pending_launch_age_ms", "last_frame_at"];

fn browser_sessions_cursor_value(status: &serde_json::Value) -> serde_json::Value {
    let mut status = status.clone();
    if let Some(sessions) = status
        .pointer_mut("/lifecycle/sessions")
        .and_then(serde_json::Value::as_array_mut)
    {
        for session in sessions
            .iter_mut()
            .filter_map(serde_json::Value::as_object_mut)
        {
            for field in BROWSER_SESSION_CLOCK_FIELDS {
                session.remove(field);
            }
        }
    }
    status
}

fn stable_cursor_hash<T: Serialize>(value: &T) -> String {
    let bytes = serde_json::to_vec(value).unwrap_or_default();
    lowercase_hex(&Sha256::digest(bytes))
}

fn hide_admin_chat_join_requests(room: &mut HomeRoomSummary) {
    room.pending_count = 0;
    room.latest_request_name = None;
    room.latest_request_device = None;
    room.pending_requests.clear();
}

fn home_room_realtime_signature(room: &HomeRoomSummary) -> String {
    let mut pending = room
        .pending_requests
        .iter()
        .map(|request| format!("{}:{}", request.request_id, request.requested_at))
        .collect::<Vec<_>>();
    pending.sort();
    let mut sessions = room
        .active_sessions
        .iter()
        .map(|session| {
            // `last_seen_at` is heartbeat metadata. Including it here turns
            // routine refreshes into realtime events and can create a
            // poll/event feedback loop in Home-launched Chat windows.
            format!(
                "{}:{}:{}",
                session.display_name, session.device_label, session.approved_at
            )
        })
        .collect::<Vec<_>>();
    sessions.sort();
    format!(
        "{}:{}:{}:{}:{}:{}:{}:{}:{}",
        room.room_slug,
        room.latest_seq,
        room.pending_count,
        room.active_session_count,
        room.member_count,
        room.active_member_count,
        room.local_runtime_role.as_deref().unwrap_or_default(),
        pending.join(","),
        sessions.join(",")
    )
}

/// Discovery state that People shows. Countdown seconds stay out so the
/// signature changes only when what a person can act on changes.
fn home_discovery_realtime_signature(
    status: &crate::collaboration_discovery_runtime::CollaborationDiscoveryStatus,
) -> String {
    let mut visible = status
        .visible_people()
        .iter()
        .map(|person| person.advertisement_id())
        .collect::<Vec<_>>();
    visible.sort_unstable();
    format!(
        "discovery:{}:{}:{}:{}:{}",
        status.enabled(),
        status.connecting(),
        status.available(),
        status.incoming_requests().len(),
        visible.join(",")
    )
}

fn home_people_realtime_signature(people: &HomePeopleSummary) -> Vec<String> {
    let mut signature = people
        .contacts
        .iter()
        .map(|contact| {
            let profile = contact
                .profile_card
                .as_ref()
                .map(|card| {
                    format!(
                        "{}:{}:{}:{}:{}",
                        card.schema,
                        card.profile_id,
                        card.display_name,
                        card.handle.as_deref().unwrap_or_default(),
                        card.updated_at
                    )
                })
                .unwrap_or_default();
            format!(
                "{}:{}:{}:{}:{}:{}:{}:{}:{}:{}",
                contact.contact_id,
                contact.display_name,
                contact.handle.as_deref().unwrap_or_default(),
                contact.relationship,
                contact.conversation_id.as_deref().unwrap_or_default(),
                contact.can_message,
                contact.device_label.as_deref().unwrap_or_default(),
                contact.remote_profile_did.as_deref().unwrap_or_default(),
                contact.added_at,
                profile
            )
        })
        .collect::<Vec<_>>();
    signature.extend(people.service_offers.iter().map(|offer| {
        format!(
            "offer:{}:{}:{}:{}:{}:{}:{}:{}:{}:{}:{}:{}:{}:{}:{}:{}",
            offer.schema,
            offer.offer_id,
            offer.service_uri,
            offer.service_kind,
            offer.display_name,
            offer.provider_uri.as_deref().unwrap_or_default(),
            offer.provider_label,
            offer.policy_summary,
            offer.status,
            offer.enabled,
            offer.grant_required,
            offer.grant_scope.as_str(),
            offer.capsule_contract.as_str(),
            offer.contact_id.as_deref().unwrap_or_default(),
            offer.capsule_hint.as_deref().unwrap_or_default(),
            offer.route.as_deref().unwrap_or_default(),
        )
    }));
    signature.sort();
    signature
}

fn home_services_realtime_signature(services: &HomeServicesSummary) -> Vec<String> {
    let mut signature = services
        .local_offers
        .iter()
        .chain(services.remote_offers.iter())
        .chain(services.available_local_offers.iter())
        .chain(services.available_remote_offers.iter())
        .map(|offer| {
            format!(
                "{}:{}:{}:{}:{}:{}:{}:{}:{}:{}:{}:{}:{}",
                offer.schema,
                offer.offer_id,
                offer.service_uri,
                offer.service_kind,
                offer.display_name,
                offer.provider_uri.as_deref().unwrap_or_default(),
                offer.provider_label,
                offer.status,
                offer.enabled,
                offer.grant_required,
                offer.grant_scope.as_str(),
                offer.capsule_contract.as_str(),
                offer.contact_id.as_deref().unwrap_or_default(),
            )
        })
        .collect::<Vec<_>>();
    signature.sort();
    signature
}

fn lowercase_hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut output = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(&mut output, "{byte:02x}");
    }
    output
}

fn home_realtime_events(
    previous_cursor: &str,
    snapshot: &HomeRealtimeSnapshot,
) -> Vec<HomeRealtimeEvent> {
    let previous = parse_home_realtime_cursor(previous_cursor);
    let current = home_realtime_cursor_parts(snapshot);
    let changed = [
        ("inbox", "inbox.changed", current.inbox),
        ("wallet", "wallet.requests.changed", current.wallet),
        ("browser", "browser.sessions.changed", current.browser),
        ("desktop", "home.desktop.changed", current.desktop),
        ("chat-room", "chat-room.changed", current.chat_room),
        ("people", "people.changed", current.people),
        ("services", "services.changed", current.services),
        ("prompts", "home.prompts.changed", current.prompts),
    ]
    .into_iter()
    .filter(|(scope, _kind, current_hash)| {
        previous
            .get(*scope)
            .map(|previous_hash| previous_hash != current_hash)
            .unwrap_or(true)
    })
    .collect::<Vec<_>>();
    let at = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or_default();
    let mut events = Vec::new();
    if previous.is_empty()
        || previous
            .get("home")
            .map(|previous_hash| previous_hash != &current.home)
            .unwrap_or(true)
    {
        events.push(HomeRealtimeEvent {
            kind: "home.summary.changed".to_string(),
            scope: "home".to_string(),
            at,
        });
    }
    events.extend(
        changed
            .into_iter()
            .map(|(scope, kind, _)| HomeRealtimeEvent {
                kind: kind.to_string(),
                scope: scope.to_string(),
                at,
            }),
    );
    events
}

fn parse_home_realtime_cursor(cursor: &str) -> BTreeMap<String, String> {
    let mut parsed = BTreeMap::new();
    let Some(rest) = cursor.strip_prefix("v1:") else {
        return parsed;
    };
    for part in rest.split(';') {
        let Some((key, value)) = part.split_once('=') else {
            continue;
        };
        if key.is_empty() || value.is_empty() {
            continue;
        }
        parsed.insert(key.to_string(), value.to_string());
    }
    parsed
}

pub(super) async fn home_browser_state_get(
    State(state): State<GatewayState>,
    headers: HeaderMap,
) -> Response {
    let context = match require_home_shell_state_token_context(&state.data_dir, &headers) {
        Ok(context) => context,
        Err(err) => return home_error_response(err),
    };
    let inventory_result = {
        let data = state.data_dir.clone();
        let context = context.clone();
        blocking_capsule_inventory(move || home_browser_state(&data, &context)).await
    };
    match inventory_result {
        Ok(state) => Json(state).into_response(),
        Err(err) => home_error_response(err),
    }
}

pub(super) async fn home_browser_state_update(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Json(input): Json<HomeBrowserStateUpdate>,
) -> Response {
    let context = match require_home_shell_state_token_context(&state.data_dir, &headers) {
        Ok(context) => context,
        Err(err) => return home_error_response(err),
    };
    let inventory_result = {
        let data = state.data_dir.clone();
        let context = context.clone();
        blocking_capsule_inventory(move || home_save_browser_state(&data, &context, input)).await
    };
    match inventory_result {
        Ok(state) => Json(state).into_response(),
        Err(err) => gateway_assistant_workspace_v2::migration_error_response(&err)
            .unwrap_or_else(|| home_error_response(err)),
    }
}

pub(super) async fn home_active_shell_get(
    State(state): State<GatewayState>,
    headers: HeaderMap,
) -> Response {
    let context = require_home_active_shell_token_context(&state.data_dir, &headers).ok();
    let inventory_result = {
        let data = state.data_dir.clone();
        blocking_capsule_inventory(move || home_active_shell_summary(&data, context.as_ref())).await
    };
    match inventory_result {
        Ok(summary) => Json(summary).into_response(),
        Err(err) => home_error_response(err),
    }
}

pub(super) async fn home_active_shell_update(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Json(input): Json<HomeActiveShellUpdate>,
) -> Response {
    let context = match require_home_active_shell_update_token_context(&state.data_dir, &headers) {
        Ok(context) => context,
        Err(err) => return home_error_response(err),
    };
    let inventory_result = {
        let data = state.data_dir.clone();
        let context = context.clone();
        blocking_capsule_inventory(move || {
            home_save_active_shell(&data, &context, input.active.trim())
        })
        .await
    };
    match inventory_result {
        Ok(summary) => Json(summary).into_response(),
        Err(err) => {
            if let Some(response) =
                crate::api::gateway::protected_record_kept_elsewhere_response(&err)
            {
                return response;
            }
            let text = err.to_string();
            let status = if text.contains("not a launchable shell") {
                StatusCode::BAD_REQUEST
            } else {
                StatusCode::INTERNAL_SERVER_ERROR
            };
            (status, gateway_shown_text("home", text, &err)).into_response()
        }
    }
}

fn require_home_active_shell_token_context(
    data_dir: &std::path::Path,
    headers: &HeaderMap,
) -> anyhow::Result<HomeLaunchTokenContext> {
    if let Ok(context) = require_home_token_context(data_dir, headers) {
        return Ok(context);
    }
    require_home_active_shell_update_token_context(data_dir, headers)
}

pub(super) fn require_home_active_shell_wallet_authority(
    data_dir: &std::path::Path,
    headers: &HeaderMap,
) -> anyhow::Result<RuntimeWalletAuthority> {
    // This projection authorizes only Home launch and content open. The
    // front door sends those exact routes to their own launch gate.
    if gateway_home_token::verified_home_cli_launch_grant(data_dir, headers) {
        anyhow::bail!("home_cli_launch_grant_scope_mismatch");
    }
    if let Ok(authority) = require_home_runtime_wallet_authority(data_dir, headers) {
        return Ok(authority);
    }
    let allowed = BTreeSet::from([
        HOME_CAPSULE_ID.to_string(),
        SYSTEM_CAPSULE_ID.to_string(),
        HOME_GUI_SHELL_ID.to_string(),
        HOME_CLI_SHELL_ID.to_string(),
    ]);
    let allowed_refs = allowed.iter().map(String::as_str).collect::<Vec<_>>();
    if let Ok(authority) = require_runtime_wallet_authority(data_dir, headers, &allowed_refs) {
        return Ok(authority);
    }
    require_internal_shell_runtime_wallet_authority(data_dir, headers, &[HOME_CLI_SHELL_ID])
}

fn require_home_shell_state_token_context(
    data_dir: &std::path::Path,
    headers: &HeaderMap,
) -> anyhow::Result<HomeLaunchTokenContext> {
    require_home_launch_token_for_any_context(
        data_dir,
        headers,
        &[HOME_CAPSULE_ID, HOME_GUI_SHELL_ID, HOME_CLI_SHELL_ID],
    )
}

fn require_home_active_shell_update_token_context(
    data_dir: &std::path::Path,
    headers: &HeaderMap,
) -> anyhow::Result<HomeLaunchTokenContext> {
    let allowed = BTreeSet::from([
        HOME_CAPSULE_ID.to_string(),
        SYSTEM_CAPSULE_ID.to_string(),
        HOME_GUI_SHELL_ID.to_string(),
        HOME_CLI_SHELL_ID.to_string(),
    ]);
    let allowed_refs = allowed.iter().map(String::as_str).collect::<Vec<_>>();
    require_home_launch_token_for_any_context(data_dir, headers, &allowed_refs)
}

fn home_authority_summary(context: &HomeLaunchTokenContext) -> HomeAuthoritySummary {
    HomeAuthoritySummary {
        signed_in: true,
        principal_id: context.principal_id().to_string(),
        session_id: context.session_id().to_string(),
        proof_binding_id: context.proof_binding_id().map(ToString::to_string),
        wallet_connected: context
            .proof_binding_id()
            .is_some_and(|value| value.starts_with("proof:wallet:")),
    }
}

fn standard_home_identity_summary() -> HomeIdentitySummary {
    HomeIdentitySummary {
        device_did: None,
        profile_readiness: None,
        recovery_readiness: None,
        profile_setup_display_name: None,
        profile: None,
    }
}

pub(in crate::api) struct ProfileReadinessProjection {
    pub readiness: ProfileReadinessSummary,
    profile: Option<crate::collaboration_profile_authority::VerifiedCollaborationProfileDocument>,
}

pub(super) fn recovery_readiness_for_context(
    data_dir: &std::path::Path,
    context: &HomeLaunchTokenContext,
) -> RecoveryReadinessSummary {
    use crate::api::auth_gateway::PrincipalRootRecoveryReadiness;
    match crate::api::auth_gateway::principal_root_recovery_readiness_for_verified_principal(
        data_dir,
        &home_browser_principal_id(context),
        &home_browser_localhost_root(context),
    ) {
        Ok(PrincipalRootRecoveryReadiness::Ready) => RecoveryReadinessSummary::ready(),
        Ok(PrincipalRootRecoveryReadiness::KitOutdated) => {
            RecoveryReadinessSummary::setup_required(RECOVERY_READINESS_REASON_KIT_OUTDATED)
        }
        Ok(PrincipalRootRecoveryReadiness::Unfinished) => {
            RecoveryReadinessSummary::setup_required(RECOVERY_READINESS_REASON_UNFINISHED)
        }
        Ok(PrincipalRootRecoveryReadiness::KitMissing) => {
            RecoveryReadinessSummary::setup_required(RECOVERY_READINESS_REASON_KIT_MISSING)
        }
        Err(_) => RecoveryReadinessSummary::unavailable(),
    }
}

pub(in crate::api) fn profile_readiness_for_principal(
    data_dir: &std::path::Path,
    principal_id: &str,
    localhost_root: &str,
) -> ProfileReadinessProjection {
    match crate::collaboration_profile_authority::load_profile_authority(
        data_dir,
        principal_id,
        localhost_root,
    ) {
        Ok(Some(profile)) => ProfileReadinessProjection {
            readiness: ProfileReadinessSummary::ready(),
            profile: Some(profile),
        },
        Ok(None) => ProfileReadinessProjection {
            readiness: ProfileReadinessSummary::setup_required(),
            profile: None,
        },
        Err(_) => ProfileReadinessProjection {
            readiness: ProfileReadinessSummary::unavailable(),
            profile: None,
        },
    }
}

pub(super) fn home_profile_readiness_projection_for_context(
    data_dir: &std::path::Path,
    context: &HomeLaunchTokenContext,
) -> (ProfileReadinessSummary, Option<HomeProfileSummary>) {
    let projection = profile_readiness_for_principal(
        data_dir,
        &home_browser_principal_id(context),
        &home_browser_localhost_root(context),
    );
    let profile = projection.profile.map(|profile| HomeProfileSummary {
        schema: HOME_PROFILE_SUMMARY_SCHEMA.to_string(),
        display_name: profile.document().display_name.clone(),
        handle: profile.document().handle.clone(),
    });
    (projection.readiness, profile)
}

pub(super) fn home_room_profile_card_projection_for_context(
    data_dir: &std::path::Path,
    context: &HomeLaunchTokenContext,
) -> anyhow::Result<Option<HomeProfileCardSummary>> {
    home_room_profile_card_projection(data_dir, context)
}

pub(super) fn require_home_room_profile_card_projection_for_context(
    data_dir: &std::path::Path,
    context: &HomeLaunchTokenContext,
    error_message: &'static str,
) -> anyhow::Result<HomeProfileCardSummary> {
    home_room_profile_card_projection_for_context(data_dir, context)?
        .ok_or_else(|| profile_required_error(error_message))
}

pub(super) fn home_room_profile_card_projection(
    data_dir: &std::path::Path,
    context: &HomeLaunchTokenContext,
) -> anyhow::Result<Option<HomeProfileCardSummary>> {
    crate::collaboration_profile_authority::load_profile_authority(
        data_dir,
        &home_browser_principal_id(context),
        &home_browser_localhost_root(context),
    )
    .map(|profile| {
        profile.map(|profile| HomeProfileCardSummary {
            schema: HOME_ROOM_PROFILE_CARD_SCHEMA.to_string(),
            profile_id: profile.document().profile_did.clone(),
            display_name: profile.document().display_name.clone(),
            handle: profile.document().handle.clone(),
            updated_at: profile.document().updated_at,
        })
    })
}

#[cfg(test)]
pub(super) fn home_profile_authority_path(
    data_dir: &std::path::Path,
    context: &HomeLaunchTokenContext,
) -> anyhow::Result<PathBuf> {
    crate::collaboration_profile_authority::profile_authority_path(
        data_dir,
        &home_browser_localhost_root(context),
    )
}

fn standard_home_authority_summary() -> HomeAuthoritySummary {
    HomeAuthoritySummary {
        signed_in: false,
        ..HomeAuthoritySummary::default()
    }
}

fn standard_home_browser_state() -> HomeBrowserStateSummary {
    HomeBrowserStateSummary {
        schema: HOME_BROWSER_STATE_SCHEMA.to_string(),
        ..HomeBrowserStateSummary::default()
    }
}

fn home_active_shell_summary(
    data_dir: &std::path::Path,
    context: Option<&HomeLaunchTokenContext>,
) -> anyhow::Result<HomeActiveShellSummary> {
    home_active_shell_summary_from_catalog(data_dir, context, &capsule_catalog_summary(data_dir))
}

fn home_active_shell_summary_from_catalog(
    data_dir: &std::path::Path,
    context: Option<&HomeLaunchTokenContext>,
    catalog: &CapsuleCatalogResponse,
) -> anyhow::Result<HomeActiveShellSummary> {
    let candidates = home_active_shell_candidates_from_catalog(catalog);
    let saved = match context {
        Some(context) => home_active_shell_state(data_dir, context)?.map(|state| state.active),
        None => None,
    };
    let saved_canonical = saved
        .as_deref()
        .map(home_active_shell_saved_state_name)
        .filter(|candidate| !candidate.is_empty());
    let saved_is_valid = saved_canonical.as_ref().is_some_and(|candidate| {
        candidates
            .iter()
            .any(|shell| shell.name.as_str() == candidate.as_str())
    });
    let active = saved_canonical
        .clone()
        .filter(|_| saved_is_valid)
        .or_else(|| {
            candidates
                .iter()
                .find(|shell| shell.name == HOME_GUI_SHELL_ID)
                .map(|shell| shell.name.clone())
        })
        .or_else(|| candidates.first().map(|shell| shell.name.clone()))
        .unwrap_or_default();
    let needs_repair = saved.as_deref().is_some_and(|saved| saved.trim() != active);
    if needs_repair && !active.is_empty() {
        if let Some(context) = context {
            if let Err(err) = home_save_active_shell(data_dir, context, &active) {
                tracing::warn!(
                    active_shell = %active,
                    error = %err,
                    "failed to repair obsolete Home active shell state"
                );
            }
        }
    }
    Ok(HomeActiveShellSummary {
        schema: HOME_ACTIVE_SHELL_SCHEMA.to_string(),
        active,
        candidates,
    })
}

pub(super) fn home_active_shell_snapshot_value(
    data_dir: &std::path::Path,
    context: Option<&HomeLaunchTokenContext>,
) -> anyhow::Result<serde_json::Value> {
    serde_json::to_value(home_active_shell_summary(data_dir, context)?)
        .context("failed to serialize Home active shell snapshot")
}

fn home_active_shell_candidates(data_dir: &std::path::Path) -> Vec<HomeActiveShellCandidate> {
    home_active_shell_candidates_from_catalog(&capsule_catalog_summary(data_dir))
}

fn home_active_shell_candidates_from_catalog(
    catalog: &CapsuleCatalogResponse,
) -> Vec<HomeActiveShellCandidate> {
    let mut candidates = BTreeMap::<String, HomeActiveShellCandidate>::new();
    for capsule in catalog
        .capsules
        .iter()
        .filter(|capsule| capsule.role == CapsuleRole::Shell && capsule.launchable)
        .filter(|capsule| capsule.name != HOME_CAPSULE_ID)
        .filter(|capsule| is_trusted_home_shell_id(&capsule.name))
    {
        let Some(catalog_route) = capsule.route.clone() else {
            continue;
        };
        let capsule_name = capsule.name.clone();
        let is_home_gui = capsule_name == HOME_GUI_SHELL_ID;
        let name = capsule_name.clone();
        let candidate = HomeActiveShellCandidate {
            name: name.clone(),
            title: if is_home_gui {
                "Home GUI".to_string()
            } else {
                capsule.title.clone()
            },
            description: capsule.description.clone(),
            route: if is_home_gui {
                HOME_ROUTE.to_string()
            } else {
                catalog_route
            },
            role: capsule.role.clone(),
            launchable: capsule.launchable,
            trust_state: capsule.trust_state.clone(),
        };
        candidates.insert(name, candidate);
    }
    candidates.into_values().collect()
}

fn home_active_shell_saved_state_name(active: &str) -> String {
    let trimmed = active.trim();
    if trimmed == HOME_CAPSULE_ID {
        HOME_GUI_SHELL_ID.to_string()
    } else {
        trimmed.to_string()
    }
}

fn home_active_shell_state_uri(context: &HomeLaunchTokenContext) -> String {
    format!(
        "{}/.AppData/ElastOS/Home/active-shell.json",
        home_browser_localhost_root(context)
    )
}

fn home_active_shell_state_path(
    data_dir: &std::path::Path,
    context: &HomeLaunchTokenContext,
) -> anyhow::Result<PathBuf> {
    rooted_localhost_fs_path(data_dir, &home_active_shell_state_uri(context))
        .ok_or_else(|| anyhow::anyhow!("invalid Home active shell state root"))
}

fn home_active_shell_state(
    data_dir: &std::path::Path,
    context: &HomeLaunchTokenContext,
) -> anyhow::Result<Option<HomeActiveShellState>> {
    let path = home_active_shell_state_path(data_dir, context)?;
    if !path.is_file() {
        return Ok(None);
    }
    let principal_id = home_browser_principal_id(context);
    let localhost_root = home_browser_localhost_root(context);
    let bytes = match crate::auth::read_principal_root_object_resolved(
        data_dir,
        context.root(),
        &home_active_shell_state_uri(context),
        &path,
    ) {
        Ok(bytes) => bytes,
        Err(err) if is_unencrypted_principal_root_state(&err) => return Ok(None),
        Err(err) if is_missing_principal_root_state_file(&err) => return Ok(None),
        Err(err) if is_damaged_home_state(&err) => {
            warn_damaged_home_state(&path, &err);
            return Ok(None);
        }
        Err(err) => return Err(err),
    };
    if bytes.len() > HOME_ACTIVE_SHELL_MAX_BYTES {
        anyhow::bail!("Home active shell state is too large");
    }
    let state: HomeActiveShellState = match serde_json::from_slice(&bytes) {
        Ok(state) => state,
        Err(err) => {
            tracing::warn!(
                path = %path.display(),
                error = %err,
                "ignored invalid Home active shell state"
            );
            return Ok(None);
        }
    };
    if state.schema != HOME_ACTIVE_SHELL_SCHEMA
        || state.principal_id != principal_id
        || state.localhost_root != localhost_root
    {
        tracing::warn!(
            path = %path.display(),
            "ignored mismatched Home active shell state"
        );
        return Ok(None);
    }
    Ok(Some(state))
}

fn home_save_active_shell(
    data_dir: &std::path::Path,
    context: &HomeLaunchTokenContext,
    active: &str,
) -> anyhow::Result<HomeActiveShellSummary> {
    let candidates = home_active_shell_candidates(data_dir);
    let active = active.trim();
    let Some(candidate) = candidates.iter().find(|candidate| candidate.name == active) else {
        anyhow::bail!("active shell is not a launchable shell");
    };
    let state = HomeActiveShellState {
        schema: HOME_ACTIVE_SHELL_SCHEMA.to_string(),
        principal_id: home_browser_principal_id(context),
        localhost_root: home_browser_localhost_root(context),
        active: candidate.name.clone(),
    };
    let bytes = serde_json::to_vec_pretty(&state)?;
    if bytes.len() > HOME_ACTIVE_SHELL_MAX_BYTES {
        anyhow::bail!("Home active shell state is too large");
    }
    let path = home_active_shell_state_path(data_dir, context)?;
    write_home_state_object_resolved(
        data_dir,
        context.root(),
        &home_active_shell_state_uri(context),
        &path,
        &bytes,
    )?;
    Ok(HomeActiveShellSummary {
        schema: HOME_ACTIVE_SHELL_SCHEMA.to_string(),
        active: candidate.name.clone(),
        candidates,
    })
}

pub(super) fn home_browser_principal_id(context: &HomeLaunchTokenContext) -> String {
    context.principal_id().to_string()
}

pub(super) fn home_browser_localhost_root(context: &HomeLaunchTokenContext) -> String {
    context.root().localhost_root().to_string()
}

fn home_desktop_uri(context: &HomeLaunchTokenContext) -> String {
    format!("{}/Desktop", home_browser_localhost_root(context))
}

fn standard_home_desktop_objects_summary() -> HomeDesktopObjectsSummary {
    HomeDesktopObjectsSummary {
        schema: HOME_DESKTOP_OBJECTS_SCHEMA.to_string(),
        uri: String::new(),
        objects: Vec::new(),
        stale: false,
        error: None,
    }
}

async fn home_desktop_objects_summary(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
) -> HomeDesktopObjectsSummary {
    let uri = home_desktop_uri(context);
    let Some(registry) = state.provider_registry.as_ref() else {
        return HomeDesktopObjectsSummary {
            schema: HOME_DESKTOP_OBJECTS_SCHEMA.to_string(),
            uri,
            objects: Vec::new(),
            stale: true,
            error: Some("object provider registry unavailable".to_string()),
        };
    };
    let request = serde_json::json!({
        "op": "list",
        "principal_id": context.principal_id(),
        "uri": uri,
    });
    let answer = crate::library::ask_for_home(registry, &state.data_dir, &request).await;
    let response = match answer {
        Some(Ok(response)) => response,
        // Stale without an error: the page keeps what it shows and asks again.
        None => {
            return HomeDesktopObjectsSummary {
                schema: HOME_DESKTOP_OBJECTS_SCHEMA.to_string(),
                uri,
                objects: Vec::new(),
                stale: true,
                error: None,
            }
        }
        Some(Err(err)) => {
            return HomeDesktopObjectsSummary {
                schema: HOME_DESKTOP_OBJECTS_SCHEMA.to_string(),
                uri,
                objects: Vec::new(),
                stale: true,
                error: Some(format!("object provider failed to list Desktop: {err}")),
            }
        }
    };
    if response.get("status").and_then(serde_json::Value::as_str) != Some("ok") {
        return HomeDesktopObjectsSummary {
            schema: HOME_DESKTOP_OBJECTS_SCHEMA.to_string(),
            uri: request
                .get("uri")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default()
                .to_string(),
            objects: Vec::new(),
            stale: true,
            error: Some(
                response
                    .get("message")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("object provider failed to list Desktop")
                    .to_string(),
            ),
        };
    }
    let data = response.get("data").and_then(serde_json::Value::as_object);
    let mut objects = data
        .and_then(|data| data.get("objects"))
        .and_then(serde_json::Value::as_array)
        .cloned()
        .unwrap_or_default();
    let trash = home_trash_desktop_object(state, context).await;
    let stale = trash.is_none();
    objects.extend(trash.flatten());
    let uri = data
        .and_then(|data| data.get("uri"))
        .and_then(serde_json::Value::as_str)
        .unwrap_or_else(|| {
            request
                .get("uri")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("")
        })
        .to_string();
    HomeDesktopObjectsSummary {
        schema: HOME_DESKTOP_OBJECTS_SCHEMA.to_string(),
        uri,
        objects,
        stale,
        error: None,
    }
}

/// `None` when the file helper is at work on something longer.
async fn home_trash_desktop_object(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
) -> Option<Option<serde_json::Value>> {
    let Some(registry) = state.provider_registry.as_ref() else {
        return Some(None);
    };
    let request = serde_json::json!({
        "op": "roots",
        "principal_id": context.principal_id(),
    });
    let answer = crate::library::ask_for_home(registry, &state.data_dir, &request).await?;
    Some(answer.ok().as_ref().and_then(trash_desktop_object))
}

fn trash_desktop_object(response: &serde_json::Value) -> Option<serde_json::Value> {
    if response.get("status").and_then(serde_json::Value::as_str) != Some("ok") {
        return None;
    }
    let roots = response
        .get("data")
        .and_then(|data| data.get("roots"))
        .and_then(serde_json::Value::as_array)?;
    let trash = roots
        .iter()
        .find(|root| root.get("id").and_then(serde_json::Value::as_str) == Some("trash"))?;
    let uri = trash
        .get("uri")
        .and_then(serde_json::Value::as_str)
        .filter(|uri| !uri.trim().is_empty())?;
    let metadata = trash.get("metadata").and_then(serde_json::Value::as_object);
    let empty = metadata
        .and_then(|metadata| metadata.get("empty"))
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(true);
    let item_count = metadata
        .and_then(|metadata| metadata.get("item_count"))
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    Some(serde_json::json!({
        "uri": uri,
        "name": "Trash",
        "kind": "directory",
        "mime": "inode/directory",
        "capabilities": trash
            .get("capabilities")
            .cloned()
            .unwrap_or_else(|| serde_json::json!(["open", "list", "properties"])),
        "metadata": {
            "schema": HOME_SYSTEM_DESKTOP_OBJECT_SCHEMA,
            "system_kind": "trash",
            "empty": empty,
            "item_count": item_count,
            "provider_root": trash,
        },
    }))
}

/// What the Desktop was when the file helper last answered, by Home and person.
/// A helper that is at work is no change of the Desktop.
static DESKTOP_LAST_SEEN: std::sync::Mutex<BTreeMap<(PathBuf, String), Vec<String>>> =
    std::sync::Mutex::new(BTreeMap::new());

async fn home_desktop_events_signature(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
) -> Vec<String> {
    let last_seen = || {
        DESKTOP_LAST_SEEN
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    };
    let who = (state.data_dir.clone(), context.principal_id().to_string());
    let Some(registry) = state.provider_registry.as_ref() else {
        return Vec::new();
    };
    let mut signature = Vec::new();
    for uri in [
        home_desktop_uri(context),
        format!("{}/.Trash", home_browser_localhost_root(context)),
    ] {
        let request = serde_json::json!({
            "op": "events",
            "principal_id": context.principal_id(),
            "uri": uri,
            "limit": 32,
        });
        let answer = crate::library::ask_for_home(registry, &state.data_dir, &request).await;
        let response = match answer {
            Some(Ok(response)) => response,
            Some(Err(_)) => continue,
            None => return last_seen().get(&who).cloned().unwrap_or_default(),
        };
        let Some(events) = response
            .get("data")
            .and_then(|data| data.get("events"))
            .and_then(serde_json::Value::as_array)
        else {
            continue;
        };
        signature.extend(events.iter().map(|event| {
            format!(
                "{}:{}:{}",
                event
                    .get("event_id")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default(),
                event
                    .get("op")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default(),
                event
                    .get("at")
                    .and_then(serde_json::Value::as_u64)
                    .unwrap_or_default()
            )
        }));
    }
    signature.sort();
    last_seen().insert(who, signature.clone());
    signature
}

fn default_home_browser_state(context: &HomeLaunchTokenContext) -> HomeBrowserStateSummary {
    HomeBrowserStateSummary {
        schema: HOME_BROWSER_STATE_SCHEMA.to_string(),
        principal_id: home_browser_principal_id(context),
        localhost_root: home_browser_localhost_root(context),
        ..HomeBrowserStateSummary::default()
    }
}

fn home_browser_state_path(
    data_dir: &std::path::Path,
    context: &HomeLaunchTokenContext,
) -> anyhow::Result<PathBuf> {
    rooted_localhost_fs_path(data_dir, &home_browser_state_uri(context))
        .ok_or_else(|| anyhow::anyhow!("invalid Home state root"))
}

fn home_browser_state_uri(context: &HomeLaunchTokenContext) -> String {
    format!(
        "{}/.AppData/ElastOS/Home/browser-state.json",
        home_browser_localhost_root(context)
    )
}

pub(super) fn home_browser_state(
    data_dir: &std::path::Path,
    context: &HomeLaunchTokenContext,
) -> anyhow::Result<HomeBrowserStateSummary> {
    let path = home_browser_state_path(data_dir, context)?;
    if !path.is_file() {
        return Ok(default_home_browser_state(context));
    }
    let principal_id = home_browser_principal_id(context);
    let localhost_root = home_browser_localhost_root(context);
    let bytes = match crate::auth::read_principal_root_object_resolved(
        data_dir,
        context.root(),
        &home_browser_state_uri(context),
        &path,
    ) {
        Ok(bytes) => bytes,
        Err(err) if is_unencrypted_principal_root_state(&err) => {
            return Ok(default_home_browser_state(context));
        }
        Err(err) if is_missing_principal_root_state_file(&err) => {
            return Ok(default_home_browser_state(context));
        }
        Err(err) if is_damaged_home_state(&err) => {
            warn_damaged_home_state(&path, &err);
            return Ok(default_home_browser_state(context));
        }
        Err(err) => return Err(err),
    };
    let mut state: HomeBrowserStateSummary = match serde_json::from_slice(&bytes) {
        Ok(state) => state,
        Err(err) => {
            tracing::warn!(
                path = %path.display(),
                error = %err,
                "ignored invalid Home browser state"
            );
            return Ok(default_home_browser_state(context));
        }
    };
    if state.schema != HOME_BROWSER_STATE_SCHEMA {
        tracing::warn!(
            path = %path.display(),
            schema = %state.schema,
            "ignored unsupported Home browser state schema"
        );
        return Ok(default_home_browser_state(context));
    }
    if state.principal_id != principal_id {
        tracing::warn!(
            path = %path.display(),
            principal_id = %state.principal_id,
            "ignored Home browser state principal mismatch"
        );
        return Ok(default_home_browser_state(context));
    }
    if state.localhost_root != localhost_root {
        tracing::warn!(
            path = %path.display(),
            localhost_root = %state.localhost_root,
            "ignored Home browser state root mismatch"
        );
        return Ok(default_home_browser_state(context));
    }
    state.recent_targets = sanitize_recent_targets(state.recent_targets);
    sanitize_home_browser_state_targets(data_dir, &mut state);
    Ok(state)
}

fn is_unencrypted_principal_root_state(err: &anyhow::Error) -> bool {
    err.chain().any(|cause| {
        cause
            .to_string()
            .contains(crate::auth::PROTECTED_PRINCIPAL_ROOT_OBJECT_NOT_ENCRYPTED)
    })
}

fn is_missing_principal_root_state_file(err: &anyhow::Error) -> bool {
    err.chain().any(|cause| {
        cause
            .downcast_ref::<std::io::Error>()
            .is_some_and(|io| io.kind() == std::io::ErrorKind::NotFound)
    })
}

/// #444 FU2 interim. A Home state file whose label or contents are damaged
/// reads as its default, so the shell and the Home and System summaries
/// keep answering; the start log and System → Recovery name the file.
fn is_damaged_home_state(err: &anyhow::Error) -> bool {
    err.chain().any(|cause| {
        cause
            .to_string()
            .contains(crate::auth::PROTECTED_PRINCIPAL_ROOT_OBJECT_DAMAGED)
    })
}

fn warn_damaged_home_state(path: &std::path::Path, err: &anyhow::Error) {
    tracing::warn!(
        path = %path.display(),
        error = %err,
        "Home state file is damaged; using its default"
    );
}

/// Saves Home state and keeps the damaged-file refusal on the verified root.
fn write_home_state_object_resolved(
    data_dir: &std::path::Path,
    resolved: &crate::auth::ResolvedPrincipalRoot,
    object_uri: &str,
    path: &std::path::Path,
    bytes: &[u8],
) -> anyhow::Result<()> {
    if path.is_file() {
        if let Err(err) =
            crate::auth::read_principal_root_object_resolved(data_dir, resolved, object_uri, path)
        {
            if is_damaged_home_state(&err) {
                return Err(err);
            }
        }
    }
    crate::auth::write_principal_root_object_resolved(data_dir, resolved, object_uri, path, bytes)
}

/// A page that closes, or that got no answer in time, sends its next save while
/// the last may still arrive. The page writes into each part which browser
/// changed it and when; only two changes of one browser are compared.
fn is_earlier_home_change(
    sent: Option<&serde_json::Value>,
    kept: Option<&serde_json::Value>,
) -> bool {
    let (Some(sent), Some(kept)) = (sent, kept) else {
        return false;
    };
    let (sent, kept) = (&sent["saved"], &kept["saved"]);
    sent["by"].is_string()
        && sent["by"] == kept["by"]
        && sent["at"]
            .as_u64()
            .zip(kept["at"].as_u64())
            .is_some_and(|(sent, kept)| sent < kept)
}

/// Each browser keeps its own list of open windows, so a look on the phone
/// leaves the computer's list alone.
fn keep_other_browser_session(
    state: &mut HomeBrowserStateSummary,
    saved: Option<&serde_json::Value>,
) {
    let browser = |session: &serde_json::Value| {
        let id = session.get("browser_context_id")?.as_str()?;
        (!id.is_empty()).then(|| id.to_string())
    };
    let Some(saving) = saved.and_then(browser) else {
        return;
    };
    if let Some(mut previous) = state.session.take() {
        // The retained conversations live in `session` alone.
        if let Some(previous) = previous.as_object_mut() {
            previous.remove("agent");
        }
        state.other_sessions.insert(0, previous);
    }
    state
        .other_sessions
        .retain(|session| browser(session).is_some_and(|id| id != saving));
    state
        .other_sessions
        .truncate(HOME_BROWSER_OTHER_SESSIONS_MAX);
}

fn home_save_browser_state(
    data_dir: &std::path::Path,
    context: &HomeLaunchTokenContext,
    mut input: HomeBrowserStateUpdate,
) -> anyhow::Result<HomeBrowserStateSummary> {
    let _migration_guard = gateway_assistant_workspace_v2::mutation_guard()?;
    gateway_assistant_workspace_v2::preserve_legacy_home_agent(data_dir, context, &mut input)?;
    let mut state = home_browser_state(data_dir, context)?;
    if let Some(layout) = input.layout {
        if !is_earlier_home_change(layout.as_ref(), state.layout.as_ref()) {
            state.layout = layout;
        }
    }
    if let Some(session) = input.session {
        // This browser's later list can be among the others by now.
        let mut kept = state.session.iter().chain(&state.other_sessions);
        if !kept.any(|kept| is_earlier_home_change(session.as_ref(), Some(kept))) {
            keep_other_browser_session(&mut state, session.as_ref());
            state.session = session;
        }
    }
    if let Some(recent_targets) = input.recent_targets {
        // The list names its change in an entry of its own, which is no target.
        let change = recent_targets
            .iter()
            .filter_map(|entry| serde_json::from_str::<serde_json::Value>(entry).ok())
            .find(|entry| entry["saved"].is_object());
        if !is_earlier_home_change(change.as_ref(), state.recent_change.as_ref()) {
            state.recent_targets = sanitize_recent_targets(recent_targets);
            state.recent_change = change;
        }
    }
    sanitize_home_browser_state_targets(data_dir, &mut state);
    let mut bytes = serde_json::to_vec_pretty(&state)?;
    // What another browser left open gives way before a save is refused.
    while bytes.len() > HOME_BROWSER_STATE_MAX_BYTES && state.other_sessions.pop().is_some() {
        bytes = serde_json::to_vec_pretty(&state)?;
    }
    if bytes.len() > HOME_BROWSER_STATE_MAX_BYTES {
        anyhow::bail!("Home browser state is too large");
    }
    let path = home_browser_state_path(data_dir, context)?;
    write_home_state_object_resolved(
        data_dir,
        context.root(),
        &home_browser_state_uri(context),
        &path,
        &bytes,
    )?;
    Ok(state)
}

fn default_home_services_peer_contacts_state(
    context: &HomeLaunchTokenContext,
) -> HomeServicesPeerContactsState {
    HomeServicesPeerContactsState {
        schema: HOME_SERVICES_PEER_CONTACTS_SCHEMA.to_string(),
        principal_id: home_browser_principal_id(context),
        localhost_root: home_browser_localhost_root(context),
        updated_at: 0,
        contacts: BTreeMap::new(),
    }
}

fn home_services_peer_contacts_uri(context: &HomeLaunchTokenContext) -> String {
    format!(
        "{}/.AppData/ElastOS/Home/services-peer-contacts.json",
        home_browser_localhost_root(context)
    )
}

/// The released 0.6 name for the Services peer contact object. It held
/// Services peer data while being named as People data; the name now states
/// the contents. Migration runs only from an explicit authenticated launch,
/// never lazily from a summary read.
fn legacy_home_services_peer_contacts_uri(context: &HomeLaunchTokenContext) -> String {
    format!(
        "{}/.AppData/ElastOS/Home/people-contacts.json",
        home_browser_localhost_root(context)
    )
}

/// One-time rename of the released object. The protected-object AAD binds
/// the object URI, so this is a verified read at the legacy URI and a
/// protected write at the honest one — never a bare file rename.
pub(super) fn migrate_legacy_services_peer_contacts(
    data_dir: &std::path::Path,
    context: &HomeLaunchTokenContext,
) -> anyhow::Result<()> {
    let new_path = home_services_peer_contacts_path(data_dir, context)?;
    if new_path.is_file() {
        return Ok(());
    }
    let legacy_uri = legacy_home_services_peer_contacts_uri(context);
    let Some(legacy_path) = rooted_localhost_fs_path(data_dir, &legacy_uri) else {
        anyhow::bail!("invalid Services peer contacts state root");
    };
    if !legacy_path.is_file() {
        return Ok(());
    }
    let bytes = match crate::auth::read_principal_root_object_resolved(
        data_dir,
        context.root(),
        &legacy_uri,
        &legacy_path,
    ) {
        Ok(bytes) => bytes,
        // An unreadable legacy object migrates nothing; the read path then
        // starts fresh exactly as it does for a corrupt object at the
        // current name.
        Err(err) if is_unencrypted_principal_root_state(&err) => return Ok(()),
        Err(err) if is_missing_principal_root_state_file(&err) => return Ok(()),
        Err(err) => return Err(err),
    };
    // Only a genuine Services peer object moves, and it moves whole: the
    // released schema string was People-named too, so the migration renames
    // the object and its schema together. Anything else at this name stays
    // where it is, ignored, exactly as it was before the rename.
    let Ok(mut state) = serde_json::from_slice::<HomeServicesPeerContactsState>(&bytes) else {
        return Ok(());
    };
    if state.schema != LEGACY_HOME_SERVICES_PEER_CONTACTS_SCHEMA {
        return Ok(());
    }
    state.schema = HOME_SERVICES_PEER_CONTACTS_SCHEMA.to_string();
    crate::auth::write_principal_root_object_resolved(
        data_dir,
        context.root(),
        &home_services_peer_contacts_uri(context),
        &new_path,
        &serde_json::to_vec_pretty(&state)?,
    )?;
    std::fs::remove_file(&legacy_path)?;
    Ok(())
}

fn home_services_peer_contacts_path(
    data_dir: &std::path::Path,
    context: &HomeLaunchTokenContext,
) -> anyhow::Result<PathBuf> {
    rooted_localhost_fs_path(data_dir, &home_services_peer_contacts_uri(context))
        .ok_or_else(|| anyhow::anyhow!("invalid Services peer contacts state root"))
}

pub(super) fn browser_exit_contact_names(
    data_dir: &std::path::Path,
    context: &HomeLaunchTokenContext,
    discovery_service: Option<
        &crate::collaboration_discovery_runtime::CollaborationDiscoveryService,
    >,
) -> anyhow::Result<BTreeMap<String, String>> {
    // The existing read-only projection accepts only this principal's verified contacts.
    Ok(
        home_services_peer_contacts_state(data_dir, context, discovery_service)?
            .contacts
            .into_values()
            .map(|contact| (contact.peer_id, contact.display_name))
            .collect(),
    )
}

fn home_services_peer_contacts_state(
    data_dir: &std::path::Path,
    context: &HomeLaunchTokenContext,
    discovery_service: Option<
        &crate::collaboration_discovery_runtime::CollaborationDiscoveryService,
    >,
) -> anyhow::Result<HomeServicesPeerContactsState> {
    let authority =
        load_configured_contact_authority_for_context(data_dir, context, discovery_service)?;
    let read = authority
        .as_ref()
        .map(|authority| authority.store.read_only_snapshot())
        .transpose()?;
    home_services_peer_contacts_state_from_snapshot(context, read.as_ref())
}

fn home_services_peer_contacts_state_from_snapshot(
    context: &HomeLaunchTokenContext,
    read: Option<&crate::collaboration_contact_store::CollaborationContactReadSnapshot<'_>>,
) -> anyhow::Result<HomeServicesPeerContactsState> {
    let mut state = default_home_services_peer_contacts_state(context);
    let Some(read) = read else {
        return Ok(state);
    };
    if read.store().principal_id() != state.principal_id
        || read.store().localhost_root() != state.localhost_root
    {
        anyhow::bail!("Home Services snapshot does not match its principal root");
    }
    // A contact permits a request. The provider's separate approval grants use.
    // Delivery follows the endpoint in the current verified Profile chain;
    // legacy peer files remain migration evidence, never contact authority.
    for contact in read.snapshot()?.contacts() {
        let endpoint_did = contact.remote_presence_device_did();
        let peer_id = crate::carrier::did_to_public_key(endpoint_did)
            .ok_or_else(|| {
                anyhow::anyhow!("service offer contact has no verified Carrier endpoint")
            })?
            .to_string();
        let contact_id = home_people_contact_id(contact.remote_profile_did());
        state.contacts.insert(
            contact_id.clone(),
            HomeServicesPeerContactRecord {
                contact_id,
                peer_id,
                did: Some(endpoint_did.to_string()),
                display_name: contact.remote_display_name().to_string(),
                handle: contact.remote_handle().map(str::to_string),
                added_at: contact.added_at(),
                updated_at: contact.added_at(),
                source: "accepted_profile_contact".to_string(),
            },
        );
    }
    Ok(state)
}

fn clean_services_peer_display_name(display_name: Option<&str>, handle: Option<&str>) -> String {
    let cleaned_display = display_name.and_then(|value| {
        crate::auth::clean_principal_display_name(Some(value))
            .ok()
            .flatten()
    });
    if cleaned_display
        .as_deref()
        .is_some_and(|value| value != "ElastOS user")
    {
        return cleaned_display.unwrap_or_default();
    }
    clean_services_peer_handle(handle)
        .or(cleaned_display)
        .unwrap_or_else(|| "ElastOS user".to_string())
}

fn clean_services_peer_handle(handle: Option<&str>) -> Option<String> {
    handle
        .map(str::trim)
        .filter(|value| !value.is_empty() && value.len() <= 128)
        .map(ToOwned::to_owned)
}

fn clean_services_peer_payload_handle(payload: &serde_json::Value) -> Option<String> {
    clean_services_peer_handle(payload.get("handle").and_then(serde_json::Value::as_str))
}

fn clean_services_peer_payload_display_name(
    payload: &serde_json::Value,
    handle: Option<&str>,
    fallback: Option<&str>,
) -> String {
    let display_name = payload
        .get("display_name")
        .and_then(serde_json::Value::as_str)
        .or(fallback);
    clean_services_peer_display_name(display_name, handle)
}

fn home_services_local_device_did(data_dir: &std::path::Path) -> anyhow::Result<String> {
    let (_, did) = elastos_identity::load_or_create_did(data_dir)?;
    let did = did.trim();
    if did.is_empty() {
        anyhow::bail!("local ElastOS DID is empty");
    }
    Ok(did.to_string())
}

fn services_attach_peer_runtime_blocking(
    data_dir: &std::path::Path,
    discovery_service: Option<
        &crate::collaboration_discovery_runtime::CollaborationDiscoveryService,
    >,
) -> anyhow::Result<ServicesPeerRuntimeBlocking> {
    let (transport, ticket) = if let Some(service) = discovery_service {
        let ticket = service.private_local_ticket_blocking()?;
        (
            ServicesPeerTransportBlocking::Runtime(service.clone()),
            ticket,
        )
    } else {
        let coords = load_home_runtime_coords(data_dir)
            .ok_or_else(|| anyhow::anyhow!("local ElastOS service is not running"))?;
        let client = crate::tls_provider::reqwest_blocking_loopback_client_builder()
            .timeout(Duration::from_secs(3))
            .build()?;
        let shell_token = services_attach_scope_token_blocking(&client, &coords, "shell")
            .ok_or_else(|| anyhow::anyhow!("failed to attach to local ElastOS service"))?;
        let response = services_private_carrier_request_blocking(
            &client,
            &coords.api_url,
            &shell_token,
            "get_ticket",
            serde_json::json!({}),
        )?;
        let ticket = crate::carrier::require_services_private_ticket(&response)?;
        let client_token = services_attach_client_token_blocking(&client, &coords)
            .ok_or_else(|| anyhow::anyhow!("failed to attach to local ElastOS service"))?;
        let peer_cap = services_request_attached_capability_blocking(
            &client,
            &coords.api_url,
            &client_token,
            "elastos://peer/*",
            "message",
        )
        .ok_or_else(|| anyhow::anyhow!("failed to acquire Carrier peer capability"))?;
        (
            ServicesPeerTransportBlocking::Attached {
                client,
                api_url: coords.api_url,
                client_token,
                peer_cap,
            },
            ticket,
        )
    };
    // require_services_private_ticket already checked the local node returned
    // a node id and a bounded ticket. Service grants do not store or send it.
    Ok(ServicesPeerRuntimeBlocking {
        transport,
        peer_id: ticket.node_id,
    })
}

fn services_peer_gossip_join_blocking(
    runtime: &ServicesPeerRuntimeBlocking,
    topic: &str,
    mode: &str,
) -> anyhow::Result<()> {
    match services_peer_provider_request_blocking(
        &runtime.transport,
        "gossip_join",
        serde_json::json!({ "topic": topic, "mode": mode }),
    ) {
        Ok(_) => Ok(()),
        Err(err) if err.to_string().contains("already joined") => Ok(()),
        Err(err) => Err(err),
    }
}

fn services_gossip_join_known_peers_blocking(
    runtime: &ServicesPeerRuntimeBlocking,
    topic: &str,
    peers: &[String],
) -> anyhow::Result<()> {
    if peers.is_empty() {
        return Ok(());
    }
    services_peer_provider_request_blocking(
        &runtime.transport,
        "gossip_join_peers",
        serde_json::json!({ "topic": topic, "peers": peers }),
    )
    .map(|_| ())
}

fn services_attach_scope_token_blocking(
    client: &reqwest::blocking::Client,
    coords: &GatewayRuntimeCoords,
    scope: &str,
) -> Option<String> {
    let body: serde_json::Value = client
        .post(format!("{}/api/auth/attach", coords.api_url))
        .json(&serde_json::json!({
            "secret": coords.attach_secret,
            "scope": scope,
        }))
        .send()
        .ok()?
        .json()
        .ok()?;
    serde_json::from_value::<GatewayAttachResponse>(body)
        .ok()
        .map(|resp| resp.token)
}

fn services_attach_client_token_blocking(
    client: &reqwest::blocking::Client,
    coords: &GatewayRuntimeCoords,
) -> Option<String> {
    services_attach_scope_token_blocking(client, coords, "client")
}

fn services_private_carrier_request_blocking(
    client: &reqwest::blocking::Client,
    api: &str,
    shell_token: &str,
    op: &str,
    body: serde_json::Value,
) -> anyhow::Result<serde_json::Value> {
    let response = client
        .post(format!("{api}/api/provider/peer/{op}"))
        .header(AUTHORIZATION, format!("Bearer {shell_token}"))
        .json(&body)
        .send()?;
    if !response.status().is_success() {
        anyhow::bail!("private Carrier request was refused");
    }
    let body: serde_json::Value = response.json()?;
    if body.get("status").and_then(|status| status.as_str()) == Some("error") {
        anyhow::bail!(
            "{}",
            body.get("message")
                .and_then(|message| message.as_str())
                .unwrap_or("unknown Carrier provider error")
        );
    }
    Ok(body)
}

fn services_request_attached_capability_blocking(
    client: &reqwest::blocking::Client,
    api: &str,
    client_token: &str,
    resource: &str,
    action: &str,
) -> Option<String> {
    let body: serde_json::Value = client
        .post(format!("{}/api/capability/request", api))
        .header("Authorization", format!("Bearer {}", client_token))
        .json(&serde_json::json!({
            "resource": resource,
            "action": action,
        }))
        .send()
        .ok()?
        .json()
        .ok()?;
    if let Some(token) = body.get("token").and_then(|token| token.as_str()) {
        return Some(token.to_string());
    }
    let request_id = body
        .get("request_id")
        .and_then(|request_id| request_id.as_str())?;
    for _ in 0..30 {
        std::thread::sleep(Duration::from_millis(100));
        let answer = client
            .get(format!("{}/api/capability/request/{}", api, request_id))
            .header("Authorization", format!("Bearer {}", client_token))
            .send();
        // For example when Home locks. This wait ends then too.
        let Ok(status) = answer.and_then(|answer| answer.json::<serde_json::Value>()) else {
            break;
        };
        if let Some(token) = status.get("token").and_then(|token| token.as_str()) {
            return Some(token.to_string());
        }
        match status.get("status").and_then(|status| status.as_str()) {
            Some("denied") | Some("expired") => return None,
            _ => {}
        }
    }
    // Nobody waits for the answer any more, so nobody is asked any more.
    let _ = client
        .delete(format!("{}/api/capability/request/{}", api, request_id))
        .header("Authorization", format!("Bearer {}", client_token))
        .send();
    None
}

fn services_peer_provider_request_blocking(
    transport: &ServicesPeerTransportBlocking,
    op: &str,
    body: serde_json::Value,
) -> anyhow::Result<serde_json::Value> {
    let body: serde_json::Value = match transport {
        ServicesPeerTransportBlocking::Runtime(service) => {
            service.request_services_peer_blocking(op, body)?
        }
        ServicesPeerTransportBlocking::Attached {
            client,
            api_url: api,
            client_token,
            peer_cap,
        } => client
            .post(format!("{api}/api/provider/peer/{op}"))
            .header(AUTHORIZATION, format!("Bearer {client_token}"))
            .header("X-Capability-Token", peer_cap)
            .json(&body)
            .send()?
            .json()?,
    };
    if body.get("status").and_then(|status| status.as_str()) == Some("error") {
        anyhow::bail!(
            "{}",
            body.get("message")
                .and_then(|message| message.as_str())
                .unwrap_or("unknown Carrier provider error")
        );
    }
    Ok(body)
}

fn sanitize_recent_targets(targets: Vec<String>) -> Vec<String> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for target in targets {
        let value = target.trim();
        if value.is_empty()
            || value.len() > 64
            || !value
                .chars()
                .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '-')
            || !seen.insert(value.to_string())
        {
            continue;
        }
        out.push(value.to_string());
        if out.len() >= 10 {
            break;
        }
    }
    out
}

fn sanitize_home_browser_state_targets(
    data_dir: &std::path::Path,
    state: &mut HomeBrowserStateSummary,
) {
    let known_targets = home_targets(data_dir)
        .into_iter()
        .map(|target| target.target)
        .collect::<BTreeSet<_>>();
    state
        .recent_targets
        .retain(|target| known_targets.contains(target));
    let localhost_root = state.localhost_root.clone();
    state.layout = state
        .layout
        .take()
        .and_then(|layout| sanitize_home_layout_targets(layout, &known_targets, &localhost_root));
    state.session = state
        .session
        .take()
        .and_then(|session| sanitize_home_session_targets(session, &known_targets));
    state.other_sessions = std::mem::take(&mut state.other_sessions)
        .into_iter()
        .filter_map(|session| sanitize_home_session_targets(session, &known_targets))
        .collect();
}

fn sanitize_home_layout_targets(
    mut layout: serde_json::Value,
    known_targets: &BTreeSet<String>,
    localhost_root: &str,
) -> Option<serde_json::Value> {
    let layout_object = layout.as_object_mut()?;
    if let Some(desktop) = layout_object
        .get_mut("desktop")
        .and_then(|value| value.as_object_mut())
    {
        desktop.retain(|entry, _position| {
            known_targets.contains(entry)
                || is_home_desktop_object_layout_entry(localhost_root, entry)
        });
    }
    if let Some(labels) = layout_object
        .get_mut("desktopLabels")
        .and_then(|value| value.as_object_mut())
    {
        labels.retain(|target, _label| known_targets.contains(target));
    }
    if let Some(hidden) = layout_object.get_mut("desktopHidden") {
        *hidden = sanitize_home_target_array(hidden.take(), known_targets);
    }
    if let Some(taskbar) = layout_object.get_mut("taskbar") {
        *taskbar = sanitize_home_target_array(taskbar.take(), known_targets);
    }
    // The phone Home's own arrangement: its Dock row and its pages of apps.
    if let Some(dock) = layout_object.get_mut("homeDock") {
        *dock = sanitize_home_target_array(dock.take(), known_targets);
    }
    if let Some(pages) = layout_object.get_mut("homePages") {
        *pages = sanitize_home_target_pages(pages.take(), known_targets);
    }
    Some(layout)
}

/// Pages of targets: each id once across all pages, empty pages dropped.
fn sanitize_home_target_pages(
    value: serde_json::Value,
    known_targets: &BTreeSet<String>,
) -> serde_json::Value {
    let mut seen = BTreeSet::new();
    let pages = value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|page| page.as_array())
        .map(|page| {
            page.iter()
                .filter_map(|target| target.as_str())
                .filter(|target| {
                    known_targets.contains(*target) && seen.insert((*target).to_string())
                })
                .map(|target| serde_json::Value::String(target.to_string()))
                .collect::<Vec<_>>()
        })
        .filter(|page| !page.is_empty())
        .map(serde_json::Value::Array)
        .collect::<Vec<_>>();
    serde_json::Value::Array(pages)
}

fn is_home_desktop_object_layout_entry(localhost_root: &str, entry: &str) -> bool {
    let Some(uri) = entry.strip_prefix("object:") else {
        return false;
    };
    if uri.len() > 2048 || uri.contains('\0') {
        return false;
    }
    let root = localhost_root.trim_end_matches('/');
    if root.is_empty() {
        return false;
    }
    uri == format!("{root}/.Trash") || uri.starts_with(&format!("{root}/Desktop/"))
}

fn sanitize_home_session_targets(
    mut session: serde_json::Value,
    known_targets: &BTreeSet<String>,
) -> Option<serde_json::Value> {
    let session_object = session.as_object_mut()?;
    let retains_agent = session_object.contains_key("agent");
    let Some(windows) = session_object
        .get_mut("windows")
        .and_then(|value| value.as_array_mut())
    else {
        return retains_agent.then_some(session);
    };
    windows.retain(|window| {
        window
            .get("target")
            .and_then(|target| target.as_str())
            .is_some_and(|target| known_targets.contains(target))
    });
    if windows.is_empty() && !retains_agent {
        // The change that closed the last window is still the later one.
        let mut closed = serde_json::json!({ "windows": [], "saved": session.get("saved")? });
        // It stays this browser's list when another one saves.
        if let Some(browser) = session.get("browser_context_id") {
            closed["browser_context_id"] = browser.clone();
        }
        return Some(closed);
    }
    Some(session)
}

fn sanitize_home_target_array(
    value: serde_json::Value,
    known_targets: &BTreeSet<String>,
) -> serde_json::Value {
    let mut seen = BTreeSet::new();
    let targets = value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|target| target.as_str())
        .filter(|target| known_targets.contains(*target) && seen.insert((*target).to_string()))
        .map(|target| serde_json::Value::String(target.to_string()))
        .collect::<Vec<_>>();
    serde_json::Value::Array(targets)
}

pub(super) async fn home_runtime_ensure(
    State(state): State<GatewayState>,
    headers: HeaderMap,
) -> Response {
    if let Err(err) = require_home_token(&state.data_dir, &headers) {
        return home_error_response(err);
    }

    let runtime = ensure_home_runtime(&state.data_dir).await;
    let context = gateway_home_token::require_home_token_context(&state.data_dir, &headers);
    if let (true, Ok(context)) = (runtime.running, context) {
        super::gateway_home_runtime::prepare_home_apps_now(&state.data_dir, &context);
    }
    Json(runtime).into_response()
}

pub(super) async fn system_summary(
    State(state): State<GatewayState>,
    headers: HeaderMap,
) -> Response {
    let authority =
        match require_runtime_wallet_authority(&state.data_dir, &headers, &[SYSTEM_CAPSULE_ID]) {
            Ok(authority) => authority,
            Err(err) => return system_error_response(err),
        };
    // System keeps asking on this answer. It reloads on the new version, and a
    // reload must not meet Home's second start. system.js knows this sentence.
    #[cfg(unix)]
    if crate::update_controller::home_update_unsettled(&state.data_dir) {
        let finishing = "Home is finishing the update.";
        return (StatusCode::SERVICE_UNAVAILABLE, finishing).into_response();
    }
    match build_system_summary(&state, &authority).await {
        Ok(summary) => Json(summary).into_response(),
        Err(err) => system_error_response(err),
    }
}

async fn build_system_summary(
    state: &GatewayState,
    authority: &RuntimeWalletAuthority,
) -> anyhow::Result<SystemSummaryResponse> {
    let context = authority.home_launch_context();
    let host_log_allowed = acts_for_host(&state.data_dir, context.proof_binding_id());
    let (runtime, wallet_accounts, wallet_approvals, runtime_log, runtime_update, public_ipfs) = tokio::join!(
        home_runtime_summary(&state.data_dir),
        system_wallet_accounts_summary(state, authority),
        system_wallet_approvals_summary(state, authority, false),
        async {
            if host_log_allowed {
                return system_runtime_log(&state.data_dir).await;
            }
            SystemRuntimeLogSummary {
                note: Some("Only an admin can see Home activity.".to_string()),
                ..SystemRuntimeLogSummary::default()
            }
        },
        system_runtime_update_summary(&state.data_dir, &context),
        super::gateway_public_ipfs::system_public_ipfs_summary(state)
    );
    Ok(SystemSummaryResponse {
        identity: load_gateway_identity_summary_for_context(&state.data_dir, &context)?,
        authority: home_authority_summary(&context),
        access: system_access_summary(&state.data_dir, &context),
        home: HomeCapsuleIdentity {
            id: HOME_CAPSULE_ID.to_string(),
            route: HOME_ROUTE.to_string(),
        },
        app: SystemCapsuleIdentity {
            id: SYSTEM_CAPSULE_ID.to_string(),
            route: SYSTEM_ROUTE.to_string(),
        },
        appearance: home_appearance_summary(&state.data_dir, &context)?,
        source: system_source_summary(&state.data_dir, &runtime),
        runtime_update,
        runtime,
        wallet_accounts,
        wallet_approvals,
        runtime_log,
        public_ipfs,
        left_out: crate::release_left_out::left_out(&state.data_dir),
    })
}

fn system_source_summary(
    data_dir: &std::path::Path,
    runtime: &HomeRuntimeSummary,
) -> SystemSourceSummary {
    let runtime_version = runtime
        .version
        .as_deref()
        .unwrap_or(GATEWAY_VERSION)
        .to_string();
    let config = match crate::sources::load_trusted_sources(data_dir) {
        Ok(config) => config,
        Err(err) => {
            return SystemSourceSummary {
                configured: false,
                name: None,
                channel: "unknown".to_string(),
                installed_version: "unknown".to_string(),
                runtime_version,
                mode: "development".to_string(),
                update_checks_allowed: false,
                update_policy: format!("trusted source configuration could not be read: {err}"),
                transport: "Carrier trusted source unavailable".to_string(),
                source_peer: None,
            };
        }
    };
    let Some(source) = config.default_source() else {
        return SystemSourceSummary {
            configured: false,
            name: None,
            channel: "not configured".to_string(),
            installed_version: "unknown".to_string(),
            runtime_version,
            mode: "development".to_string(),
            update_checks_allowed: false,
            update_policy: "No trusted source configured. Add one before checking updates."
                .to_string(),
            transport: "Carrier trusted source unavailable".to_string(),
            source_peer: None,
        };
    };

    let channel = if source.channel.trim().is_empty() {
        "stable".to_string()
    } else {
        source.channel.trim().to_string()
    };
    let installed_version = if source.installed_version.trim().is_empty() {
        "unknown".to_string()
    } else {
        source.installed_version.trim().to_string()
    };
    let mode = system_source_mode(&runtime_version, &channel);
    let has_publisher = source
        .publisher_dids
        .iter()
        .any(|publisher| !publisher.trim().is_empty());
    let update_checks_allowed = mode != "development" && has_publisher;
    let update_policy = if !has_publisher {
        "Disabled because the trusted source has no publisher DID.".to_string()
    } else if mode == "development" {
        "Disabled in dev builds; use explicit source/update commands in an operator session."
            .to_string()
    } else {
        format!("Allowed for {mode} mode on the {channel} channel.")
    };
    let source_peer = if source.publisher_node_id.trim().is_empty() {
        None
    } else {
        Some(source.publisher_node_id.trim().to_string())
    };
    let transport = if source_peer.is_some() || !source.connect_ticket.trim().is_empty() {
        "Carrier-first trusted source; web gateways require an explicit operator override."
            .to_string()
    } else {
        "Carrier discovery by publisher DID; web gateways require an explicit operator override."
            .to_string()
    };

    SystemSourceSummary {
        configured: true,
        name: Some(source.name.clone()),
        channel,
        installed_version,
        runtime_version,
        mode: mode.to_string(),
        update_checks_allowed,
        update_policy,
        transport,
        source_peer,
    }
}

fn system_source_mode(runtime_version: &str, channel: &str) -> &'static str {
    let version = runtime_version.to_ascii_lowercase();
    if version.contains("dev") || version.contains("dirty") {
        "development"
    } else if version.contains("rc") || version.contains("review") || channel != "stable" {
        "review"
    } else {
        "release"
    }
}

#[cfg(test)]
mod source_summary_tests {
    use crate::sources::{save_trusted_sources, TrustedSource, TrustedSourcesConfig};

    use super::*;

    #[test]
    fn system_source_mode_keeps_dev_review_and_release_distinct() {
        assert_eq!(system_source_mode("0.5.0-dev", "stable"), "development");
        assert_eq!(system_source_mode("0.5.0", "canary"), "review");
        assert_eq!(system_source_mode("0.5.0-rc1", "stable"), "review");
        assert_eq!(system_source_mode("0.5.0", "stable"), "release");
    }

    #[test]
    fn system_source_summary_blocks_sources_without_publishers() {
        let dir = tempfile::tempdir().unwrap();
        save_trusted_sources(
            dir.path(),
            &TrustedSourcesConfig {
                schema: "elastos.trusted-sources/v1".to_string(),
                default_source: "seed-node-linux".to_string(),
                sources: vec![TrustedSource {
                    name: "seed-node-linux".to_string(),
                    publisher_dids: Vec::new(),
                    channel: "stable".to_string(),
                    discovery_uri: String::new(),
                    connect_ticket: String::new(),
                    gateways: Vec::new(),
                    install_path: String::new(),
                    installed_version: "0.5.0".to_string(),
                    head_cid: String::new(),
                    publisher_node_id: String::new(),
                    ipns_name: String::new(),
                }],
            },
        )
        .unwrap();

        let summary = system_source_summary(
            dir.path(),
            &HomeRuntimeSummary {
                version: Some("0.5.0".to_string()),
                ..HomeRuntimeSummary::default()
            },
        );
        assert_eq!(summary.mode, "release");
        assert!(!summary.update_checks_allowed);
        assert!(summary.update_policy.contains("no publisher DID"));
    }
}

fn system_access_summary(
    data_dir: &std::path::Path,
    context: &HomeLaunchTokenContext,
) -> SystemAccessSummary {
    let guest_registration_enabled =
        crate::auth::guest_registration_enabled(data_dir).unwrap_or(false);
    let Some(proof_binding_id) = context.proof_binding_id() else {
        return SystemAccessSummary {
            role: "local".to_string(),
            guest_registration_enabled,
            ..SystemAccessSummary::default()
        };
    };
    match crate::auth::load_principal_for_proof_binding(data_dir, proof_binding_id) {
        Ok(principal) => SystemAccessSummary {
            role: crate::api::auth_gateway::principal_role_label(principal.role).to_string(),
            localhost_root: Some(principal.localhost_root),
            guest_registration_enabled,
        },
        Err(_) => SystemAccessSummary {
            role: "unknown".to_string(),
            guest_registration_enabled,
            ..SystemAccessSummary::default()
        },
    }
}

pub(super) async fn system_guest_registration_update(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Json(req): Json<SystemGuestRegistrationRequest>,
) -> Response {
    let context =
        match require_home_launch_token_context(&state.data_dir, &headers, SYSTEM_CAPSULE_ID) {
            Ok(context) => context,
            Err(err) => return system_error_response(err),
        };
    let Some(proof_binding_id) = context.proof_binding_id() else {
        return system_error_response(anyhow::anyhow!("admin passkey required"));
    };
    let principal =
        match crate::auth::load_principal_for_proof_binding(&state.data_dir, proof_binding_id) {
            Ok(principal) => principal,
            Err(err) => return system_error_response(err),
        };
    if let Err(err) = crate::auth::ensure_proof_binding_not_revoked(&principal) {
        return system_error_response(err);
    }
    if !crate::auth::is_admin(&principal) {
        return system_error_response(anyhow::anyhow!("admin passkey required"));
    }
    match crate::auth::set_guest_registration_enabled_approved(
        &state.data_dir,
        req.enabled,
        now_ts(),
        || {
            super::super::auth_gateway::wallet_session_approval(
                &state,
                &headers,
                &context,
                "auth.account.guest-registration",
                &serde_json::json!({"enabled":req.enabled}),
            )
        },
    ) {
        Ok(_) => Json(system_access_summary(&state.data_dir, &context)).into_response(),
        Err(err) => system_error_response(err),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SystemCommunityMembershipRequest {
    joined: bool,
}

fn system_community_membership_summary(state: &GatewayState) -> serde_json::Value {
    let membership = state
        .collaboration_chat_product_port
        .as_ref()
        .map(|port| port.community_membership());
    let joined = membership.is_some_and(|membership| membership.joined());
    serde_json::json!({
        "schema": "elastos.community-membership/v1",
        "configured": membership.is_some(),
        "joined": joined,
        "detail": if membership.is_none() {
            "Community is unavailable on this Home.".to_string()
        } else if joined {
            state.collaboration_chat_product_port.as_ref().and_then(|port| port.conversation_transport_view().status).unwrap_or_default()
        } else {
            crate::collaboration_release_network::COMMUNITY_LEFT_DETAIL.to_string()
        },
    })
}

pub(super) async fn system_community_membership_get(
    State(state): State<GatewayState>,
    headers: HeaderMap,
) -> Response {
    match require_home_launch_token_context(&state.data_dir, &headers, SYSTEM_CAPSULE_ID) {
        Ok(_) => Json(system_community_membership_summary(&state)).into_response(),
        Err(error) => system_error_response(error),
    }
}

pub(super) async fn system_community_membership_update(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Json(body): Json<SystemCommunityMembershipRequest>,
) -> Response {
    let context =
        match require_home_launch_token_context(&state.data_dir, &headers, SYSTEM_CAPSULE_ID) {
            Ok(context) => context,
            Err(error) => return system_error_response(error),
        };
    if let Err(error) = require_owner_passkey(&state.data_dir, &context) {
        return system_error_response(error);
    }
    let Some(port) = state.collaboration_chat_product_port.as_ref() else {
        return (
            StatusCode::CONFLICT,
            "Community is unavailable on this Home.",
        )
            .into_response();
    };
    match port.set_community_joined(body.joined) {
        Ok(()) => Json(system_community_membership_summary(&state)).into_response(),
        Err(error) => system_error_response(error),
    }
}

struct HomeBackgroundImageEntry {
    path: PathBuf,
    object_uri: String,
    file_name: &'static str,
    content_type: &'static str,
    version: String,
}

const HOME_APPEARANCE_SCHEMA: &str = "elastos.home.appearance/v1";
const HOME_APPEARANCE_PREFERENCES_SCHEMA: &str = "elastos.home.appearance.preferences/v1";
const HOME_APPEARANCE_PREFERENCES_FILE: &str = "preferences.json";
const HOME_APPEARANCE_PREFERENCES_MAX_BYTES: usize = 4 * 1024;
const HOME_APPEARANCE_MAX_REVISION: u64 = 9_007_199_254_740_991;
static HOME_APPEARANCE_PREFERENCES_MUTEX: OnceLock<Mutex<()>> = OnceLock::new();
const HOME_APPEARANCE_DEFAULT_THEME: &str = "dark";
const HOME_APPEARANCE_DEFAULT_ACCENT: &str = "blue";
const HOME_APPEARANCE_DEFAULT_ACCENT_CUSTOM: &str = "#4f7fff";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct HomeAppearancePreferences {
    schema: String,
    revision: u64,
    theme: String,
    accent: String,
    accent_custom: String,
    dock_auto_hide: bool,
    sounds: bool,
    focus_mode: bool,
}

impl Default for HomeAppearancePreferences {
    fn default() -> Self {
        Self {
            schema: HOME_APPEARANCE_PREFERENCES_SCHEMA.to_string(),
            revision: 0,
            theme: HOME_APPEARANCE_DEFAULT_THEME.to_string(),
            accent: HOME_APPEARANCE_DEFAULT_ACCENT.to_string(),
            accent_custom: HOME_APPEARANCE_DEFAULT_ACCENT_CUSTOM.to_string(),
            dock_auto_hide: false,
            sounds: false,
            focus_mode: false,
        }
    }
}

fn normalize_home_appearance_accent_custom(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let bytes = trimmed.as_bytes();
    if bytes.len() != 7 || bytes[0] != b'#' {
        return None;
    }
    if !bytes[1..].iter().all(u8::is_ascii_hexdigit) {
        return None;
    }
    Some(trimmed.to_ascii_lowercase())
}

fn validate_home_appearance_preferences(
    preferences: &HomeAppearancePreferences,
) -> anyhow::Result<()> {
    if preferences.schema != HOME_APPEARANCE_PREFERENCES_SCHEMA {
        anyhow::bail!("invalid appearance preference schema");
    }
    if preferences.revision > HOME_APPEARANCE_MAX_REVISION {
        anyhow::bail!("invalid appearance preference revision");
    }
    if !is_valid_home_appearance_theme(preferences.theme.as_str()) {
        anyhow::bail!("invalid appearance preference theme");
    }
    if !is_valid_home_appearance_accent(preferences.accent.as_str()) {
        anyhow::bail!("invalid appearance preference accent");
    }
    let normalized_accent_custom =
        normalize_home_appearance_accent_custom(&preferences.accent_custom)
            .ok_or_else(|| anyhow::anyhow!("invalid appearance preference accent_custom"))?;
    if normalized_accent_custom != preferences.accent_custom {
        anyhow::bail!("invalid appearance preference accent_custom");
    }
    Ok(())
}

fn is_valid_home_appearance_theme(value: &str) -> bool {
    matches!(value, "auto" | "light" | "dark")
}

fn is_valid_home_appearance_accent(value: &str) -> bool {
    matches!(
        value,
        "blue" | "purple" | "pink" | "red" | "orange" | "yellow" | "green" | "graphite" | "custom"
    )
}

fn validate_home_appearance_preferences_update(
    update: &HomeAppearancePreferencesUpdate,
) -> anyhow::Result<()> {
    let field_count = [
        update.theme.is_some(),
        update.accent.is_some(),
        update.accent_custom.is_some(),
        update.dock_auto_hide.is_some(),
        update.sounds.is_some(),
        update.focus_mode.is_some(),
    ]
    .into_iter()
    .filter(|present| *present)
    .count();
    if field_count != 1 {
        return Err(home_appearance_preference_request_error(
            "appearance preference update must set exactly one field",
        ));
    }
    if let Some(theme) = &update.theme {
        if !is_valid_home_appearance_theme(theme.trim()) {
            return Err(home_appearance_preference_request_error(
                "invalid appearance preference request theme",
            ));
        }
    }
    if let Some(accent) = &update.accent {
        if !is_valid_home_appearance_accent(accent.trim()) {
            return Err(home_appearance_preference_request_error(
                "invalid appearance preference request accent",
            ));
        }
    }
    if let Some(accent_custom) = &update.accent_custom {
        if normalize_home_appearance_accent_custom(accent_custom).is_none() {
            return Err(home_appearance_preference_request_error(
                "invalid appearance preference request accent_custom",
            ));
        }
    }
    Ok(())
}

fn home_appearance_preferences(
    data_dir: &std::path::Path,
    context: &HomeLaunchTokenContext,
) -> anyhow::Result<HomeAppearancePreferences> {
    let path = home_appearance_path(data_dir, context, HOME_APPEARANCE_PREFERENCES_FILE)?;
    match std::fs::symlink_metadata(&path) {
        Ok(metadata) => {
            if !metadata.is_file() {
                anyhow::bail!("invalid appearance preferences path");
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Ok(HomeAppearancePreferences::default());
        }
        Err(err) => return Err(err.into()),
    }
    let bytes = match crate::auth::read_principal_root_object_resolved(
        data_dir,
        context.root(),
        &home_appearance_object_uri(context, HOME_APPEARANCE_PREFERENCES_FILE),
        &path,
    ) {
        Ok(bytes) => bytes,
        Err(err) if is_damaged_home_state(&err) => {
            warn_damaged_home_state(&path, &err);
            return Ok(HomeAppearancePreferences::default());
        }
        Err(err) => return Err(err),
    };
    if bytes.len() > HOME_APPEARANCE_PREFERENCES_MAX_BYTES {
        anyhow::bail!("appearance preferences are too large");
    }
    let preferences = serde_json::from_slice::<HomeAppearancePreferences>(&bytes)?;
    validate_home_appearance_preferences(&preferences)?;
    Ok(preferences)
}

fn home_appearance_summary_from_preferences(
    preferences: HomeAppearancePreferences,
    image_url: Option<String>,
    overlay_enabled: bool,
    overlay_opacity: f64,
) -> HomeAppearanceSummary {
    HomeAppearanceSummary {
        schema: HOME_APPEARANCE_SCHEMA.to_string(),
        revision: preferences.revision,
        theme: preferences.theme,
        accent: preferences.accent,
        accent_custom: preferences.accent_custom,
        dock_auto_hide: preferences.dock_auto_hide,
        sounds: preferences.sounds,
        focus_mode: preferences.focus_mode,
        background_image_url: image_url,
        background_overlay_enabled: overlay_enabled,
        background_overlay_opacity: overlay_opacity,
    }
}

fn home_appearance_summary(
    data_dir: &std::path::Path,
    context: &HomeLaunchTokenContext,
) -> anyhow::Result<HomeAppearanceSummary> {
    let preferences = home_appearance_preferences(data_dir, context)?;
    let (overlay_enabled, overlay_opacity) = home_background_overlay_settings(data_dir, context)?;
    let cache_scope = home_appearance_cache_scope(context);
    let image_url = home_background_image_entry(data_dir, context)?.map(|entry| {
        format!(
            "/api/apps/home/appearance/background-image?scope={cache_scope}&v={}",
            entry.version
        )
    });
    Ok(home_appearance_summary_from_preferences(
        preferences,
        image_url,
        overlay_enabled,
        overlay_opacity,
    ))
}

fn home_appearance_cache_scope(context: &HomeLaunchTokenContext) -> String {
    let digest = Sha256::digest(context.principal_id().as_bytes());
    hex::encode(&digest[..8])
}

fn standard_home_appearance_summary() -> HomeAppearanceSummary {
    home_appearance_summary_from_preferences(
        HomeAppearancePreferences::default(),
        None,
        HOME_BACKGROUND_OVERLAY_DEFAULT,
        HOME_BACKGROUND_OVERLAY_OPACITY_DEFAULT,
    )
}

fn home_save_appearance_preferences(
    data_dir: &std::path::Path,
    context: &HomeLaunchTokenContext,
    update: HomeAppearancePreferencesUpdate,
) -> anyhow::Result<HomeAppearanceSummary> {
    validate_home_appearance_preferences_update(&update)?;
    let preferences = {
        let _guard = HOME_APPEARANCE_PREFERENCES_MUTEX
            .get_or_init(|| Mutex::new(()))
            .lock()
            .map_err(|_| anyhow::anyhow!("appearance preferences mutex poisoned"))?;
        let mut preferences = home_appearance_preferences(data_dir, context)?;
        preferences.revision = preferences
            .revision
            .checked_add(1)
            .filter(|revision| *revision <= HOME_APPEARANCE_MAX_REVISION)
            .ok_or_else(|| anyhow::anyhow!("appearance preference revision overflow"))?;
        if let Some(theme) = update.theme {
            preferences.theme = theme.trim().to_string();
        }
        if let Some(accent) = update.accent {
            preferences.accent = accent.trim().to_string();
        }
        if let Some(accent_custom) = update.accent_custom {
            preferences.accent_custom = normalize_home_appearance_accent_custom(&accent_custom)
                .ok_or_else(|| anyhow::anyhow!("invalid appearance preference accent_custom"))?;
        }
        if let Some(dock_auto_hide) = update.dock_auto_hide {
            preferences.dock_auto_hide = dock_auto_hide;
        }
        if let Some(sounds) = update.sounds {
            preferences.sounds = sounds;
        }
        if let Some(focus_mode) = update.focus_mode {
            preferences.focus_mode = focus_mode;
        }
        validate_home_appearance_preferences(&preferences)?;
        let bytes = serde_json::to_vec_pretty(&preferences)?;
        if bytes.len() > HOME_APPEARANCE_PREFERENCES_MAX_BYTES {
            anyhow::bail!("appearance preferences are too large");
        }
        let path = home_appearance_path(data_dir, context, HOME_APPEARANCE_PREFERENCES_FILE)?;
        write_home_state_object_resolved(
            data_dir,
            context.root(),
            &home_appearance_object_uri(context, HOME_APPEARANCE_PREFERENCES_FILE),
            &path,
            &bytes,
        )?;
        preferences
    };
    let (overlay_enabled, overlay_opacity) = home_background_overlay_settings(data_dir, context)?;
    let cache_scope = home_appearance_cache_scope(context);
    let image_url = home_background_image_entry(data_dir, context)?.map(|entry| {
        format!(
            "/api/apps/home/appearance/background-image?scope={cache_scope}&v={}",
            entry.version
        )
    });
    Ok(home_appearance_summary_from_preferences(
        preferences,
        image_url,
        overlay_enabled,
        overlay_opacity,
    ))
}

fn home_appearance_root_uri(context: &HomeLaunchTokenContext) -> String {
    format!(
        "{}/.AppData/ElastOS/Home/Appearance",
        home_browser_localhost_root(context)
    )
}

fn home_appearance_object_uri(context: &HomeLaunchTokenContext, file_name: &str) -> String {
    format!("{}/{}", home_appearance_root_uri(context), file_name)
}

fn home_appearance_path(
    data_dir: &std::path::Path,
    context: &HomeLaunchTokenContext,
    file_name: &str,
) -> anyhow::Result<PathBuf> {
    rooted_localhost_fs_path(data_dir, &home_appearance_object_uri(context, file_name))
        .ok_or_else(|| anyhow::anyhow!("invalid appearance object path"))
}

fn home_background_image_entry(
    data_dir: &std::path::Path,
    context: &HomeLaunchTokenContext,
) -> anyhow::Result<Option<HomeBackgroundImageEntry>> {
    for &(file_name, content_type) in HOME_BACKGROUND_IMAGE_FILES {
        let path = home_appearance_path(data_dir, context, file_name)?;
        if !path.is_file() {
            continue;
        }
        let version = path
            .metadata()
            .ok()
            .and_then(|metadata| metadata.modified().ok())
            .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
            .map(|duration| duration.as_nanos().to_string())
            .unwrap_or_else(|| now_ts().to_string());
        return Ok(Some(HomeBackgroundImageEntry {
            path,
            object_uri: home_appearance_object_uri(context, file_name),
            file_name,
            content_type,
            version,
        }));
    }
    Ok(None)
}

pub(super) fn home_background_overlay_opacity_default() -> f64 {
    HOME_BACKGROUND_OVERLAY_OPACITY_DEFAULT
}

fn home_clamp_background_overlay_opacity(opacity: f64) -> f64 {
    if !opacity.is_finite() {
        return HOME_BACKGROUND_OVERLAY_OPACITY_DEFAULT;
    }
    opacity.clamp(0.0, HOME_BACKGROUND_OVERLAY_OPACITY_MAX)
}

fn home_background_overlay_settings(
    data_dir: &std::path::Path,
    context: &HomeLaunchTokenContext,
) -> anyhow::Result<(bool, f64)> {
    let path = home_appearance_path(data_dir, context, HOME_BACKGROUND_OVERLAY_FILE)?;
    let defaults = (
        HOME_BACKGROUND_OVERLAY_DEFAULT,
        HOME_BACKGROUND_OVERLAY_OPACITY_DEFAULT,
    );
    if !path.is_file() {
        return Ok(defaults);
    }
    let bytes = match crate::auth::read_principal_root_object_resolved(
        data_dir,
        context.root(),
        &home_appearance_object_uri(context, HOME_BACKGROUND_OVERLAY_FILE),
        &path,
    ) {
        Ok(bytes) => bytes,
        Err(err) if is_damaged_home_state(&err) => {
            warn_damaged_home_state(&path, &err);
            return Ok(defaults);
        }
        Err(err) => return Err(err),
    };
    let payload = serde_json::from_slice::<serde_json::Value>(&bytes)?;
    let enabled = payload
        .get("enabled")
        .and_then(|value| value.as_bool())
        .unwrap_or(HOME_BACKGROUND_OVERLAY_DEFAULT);
    let opacity = payload
        .get("opacity")
        .and_then(|value| value.as_f64())
        .map(home_clamp_background_overlay_opacity)
        .unwrap_or(HOME_BACKGROUND_OVERLAY_OPACITY_DEFAULT);
    Ok((enabled, opacity))
}

fn home_save_background_overlay(
    data_dir: &std::path::Path,
    context: &HomeLaunchTokenContext,
    enabled: bool,
    opacity: f64,
) -> anyhow::Result<HomeAppearanceSummary> {
    let path = home_appearance_path(data_dir, context, HOME_BACKGROUND_OVERLAY_FILE)?;
    let payload = serde_json::json!({
        "enabled": enabled,
        "opacity": home_clamp_background_overlay_opacity(opacity),
    });
    write_home_state_object_resolved(
        data_dir,
        context.root(),
        &home_appearance_object_uri(context, HOME_BACKGROUND_OVERLAY_FILE),
        &path,
        &serde_json::to_vec_pretty(&payload)?,
    )?;
    home_appearance_summary(data_dir, context)
}

/// One lock for this Home's background-image operations. Upload and reset hold
/// it from the image check through the write or removal and the summary, so a
/// reset cannot list an image, let an upload replace that same name, and then
/// remove the new bytes. A process-wide lock also covers every data folder,
/// which is more than the one-folder minimum.
static HOME_BACKGROUND_IMAGE_MUTEX: std::sync::LazyLock<Mutex<()>> =
    std::sync::LazyLock::new(|| Mutex::new(()));

fn home_background_image_lock() -> anyhow::Result<std::sync::MutexGuard<'static, ()>> {
    HOME_BACKGROUND_IMAGE_MUTEX
        .lock()
        .map_err(|_| anyhow::anyhow!("background image mutex poisoned"))
}

/// Points an image operation reaches in order. A test can hold a reset at
/// `Checked` until an upload has reached `Replaced`, which proves the lock
/// keeps the two operations apart. Production reaches them with
/// `NoImageCheckpoint`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ImageOperationPoint {
    Checked,
    Replaced,
    Removed,
}

trait ImageOperationCheckpoint {
    fn reached(&mut self, point: ImageOperationPoint);
}

struct NoImageCheckpoint;

impl ImageOperationCheckpoint for NoImageCheckpoint {
    fn reached(&mut self, _point: ImageOperationPoint) {}
}

fn home_save_background_image(
    data_dir: &std::path::Path,
    context: &HomeLaunchTokenContext,
    file_name: &'static str,
    bytes: Vec<u8>,
) -> anyhow::Result<HomeAppearanceSummary> {
    home_save_background_image_with(data_dir, context, file_name, bytes, &mut NoImageCheckpoint)
}

fn home_save_background_image_with(
    data_dir: &std::path::Path,
    context: &HomeLaunchTokenContext,
    file_name: &'static str,
    bytes: Vec<u8>,
    checkpoint: &mut dyn ImageOperationCheckpoint,
) -> anyhow::Result<HomeAppearanceSummary> {
    let _guard = home_background_image_lock()?;
    let path = home_appearance_path(data_dir, context, file_name)?;
    // Every existing image is read first, the destination name included, so a
    // damaged one refuses the upload before anything is written: the bytes the
    // Home shows now stay in place (#447).
    let existing = home_background_image_paths_checked(data_dir, context)?;
    checkpoint.reached(ImageOperationPoint::Checked);
    // Crash points of this save, and what each leaves:
    // - before the write: every existing image as it was.
    // - while staging: one `.background-image.<format>.<16 hex>.tmp` file
    //   beside the images. The 16 hex digits are random, no reader opens a
    //   staged name, and its cleanup is best effort, so a leftover is never
    //   served and is harmless.
    // - a failed staging or rename: the shared write helper tries to remove
    //   the temporary file and every existing image stays. That cleanup is
    //   best effort, so the temporary file can remain.
    // - after the rename and before the removal below: the new bytes under
    //   the destination name beside any older image of another format. The
    //   reader serves the first name that exists (png, then jpg, webp, gif),
    //   so an older image can stay on screen until a later upload or reset
    //   succeeds, and both then remove every other format under the image
    //   lock.
    // - a removal error: that older file stays, and the error names it.
    // - a directory sync error after the rename: the new image is in place
    //   but the upload answers an error. The shared write helper keeps that
    //   error for every caller, so this route does not hide it.
    crate::auth::write_principal_root_object_resolved(
        data_dir,
        context.root(),
        &home_appearance_object_uri(context, file_name),
        &path,
        &bytes,
    )?;
    checkpoint.reached(ImageOperationPoint::Replaced);
    home_remove_background_image_files(existing, Some(&path))?;
    checkpoint.reached(ImageOperationPoint::Removed);
    home_appearance_summary(data_dir, context)
}

fn home_reset_background_image(
    data_dir: &std::path::Path,
    context: &HomeLaunchTokenContext,
) -> anyhow::Result<HomeAppearanceSummary> {
    home_reset_background_image_with(data_dir, context, &mut NoImageCheckpoint)
}

fn home_reset_background_image_with(
    data_dir: &std::path::Path,
    context: &HomeLaunchTokenContext,
    checkpoint: &mut dyn ImageOperationCheckpoint,
) -> anyhow::Result<HomeAppearanceSummary> {
    let _guard = home_background_image_lock()?;
    let existing = home_background_image_paths_checked(data_dir, context)?;
    checkpoint.reached(ImageOperationPoint::Checked);
    // A crash during the removal leaves the images it had not yet removed.
    // A crash after the last removal leaves none. No reader step sees a
    // partial image.
    home_remove_background_image_files(existing, None)?;
    checkpoint.reached(ImageOperationPoint::Removed);
    home_appearance_summary(data_dir, context)
}

/// The one sentence each background-image route answers for an error that is
/// not a deliberate answer. The full error stays in the log, because it can
/// carry the data folder path and the person id.
const BACKGROUND_IMAGE_SAVE_FAILED: &str = "background image could not be saved";
const BACKGROUND_IMAGE_RESET_FAILED: &str = "background image could not be reset";
const BACKGROUND_IMAGE_READ_FAILED: &str = "background image could not be read";

/// An upload the route refuses before it touches any image. The text is one
/// fixed sentence that names no path, so the route answers it as it stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct BackgroundImageRequestError(&'static str);

impl std::fmt::Display for BackgroundImageRequestError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.0)
    }
}

impl std::error::Error for BackgroundImageRequestError {}

fn background_image_request_error(message: &'static str) -> anyhow::Error {
    BackgroundImageRequestError(message).into()
}

/// An image this process cannot read. The read error carries the data folder
/// path, so the log keeps the full error and the answer names only the file.
#[derive(Debug)]
struct HomeBackgroundImageReadFailure {
    file_name: &'static str,
}

impl std::fmt::Display for HomeBackgroundImageReadFailure {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "background image {} could not be read",
            self.file_name
        )
    }
}

impl std::error::Error for HomeBackgroundImageReadFailure {}

/// Builds the answer for an image this process cannot read. Upload, reset and
/// GET share this.
fn home_background_image_read_failure(
    file_name: &'static str,
    path: &std::path::Path,
    err: &anyhow::Error,
) -> anyhow::Error {
    tracing::warn!(
        path = %path.display(),
        error = %format!("{err:#}"),
        "could not read a background image"
    );
    HomeBackgroundImageReadFailure { file_name }.into()
}

/// Answers one background-image route's error. A deliberate answer keeps its
/// own text: the typed held-record refusal, the fixed upload validation
/// sentences, and the unreadable-image sentence that names only the file.
/// Every other error keeps its full text in the log, because it can carry the
/// data folder path and the person id, and the client gets `sentence` with the
/// status the error answers today.
fn background_image_route_error(
    err: anyhow::Error,
    sentence: &'static str,
    respond: fn(anyhow::Error) -> Response,
) -> Response {
    if let Some(response) = protected_record_kept_elsewhere_response(&err) {
        return response;
    }
    if err.downcast_ref::<BackgroundImageRequestError>().is_some()
        || err
            .downcast_ref::<HomeBackgroundImageReadFailure>()
            .is_some()
    {
        return respond(err);
    }
    tracing::warn!(
        error = %format!("{err:#}"),
        "background image request failed"
    );
    let status = respond(err).status();
    (status, sentence).into_response()
}

/// Reads every existing background image and returns the paths it found,
/// refusing on any read error. Upload and reset call this before they write or
/// remove anything, so an image this process cannot read refuses the operation
/// before the image is replaced or removed (#447). The answer names only the
/// image file: the read error carries the data folder path, so the log keeps
/// the full error and the response does not.
fn home_background_image_paths_checked(
    data_dir: &std::path::Path,
    context: &HomeLaunchTokenContext,
) -> anyhow::Result<Vec<PathBuf>> {
    let mut paths = Vec::with_capacity(HOME_BACKGROUND_IMAGE_FILES.len());
    for &(file_name, _content_type) in HOME_BACKGROUND_IMAGE_FILES {
        let path = home_appearance_path(data_dir, context, file_name)?;
        if !path.is_file() {
            continue;
        }
        if let Err(err) = crate::auth::read_principal_root_object_resolved(
            data_dir,
            context.root(),
            &home_appearance_object_uri(context, file_name),
            &path,
        ) {
            return Err(home_background_image_read_failure(file_name, &path, &err));
        }
        paths.push(path);
    }
    Ok(paths)
}

/// Removes the listed image files except `keep`, the destination an upload
/// has just written. Every removal is attempted, so one failing file does not
/// leave the others behind. Each failure is logged and the first one is
/// returned: the response names the file that stayed and whether the new image
/// was already in place or the reset was incomplete.
fn home_remove_background_image_files(
    paths: Vec<PathBuf>,
    keep: Option<&std::path::Path>,
) -> anyhow::Result<()> {
    let replaced = keep.is_some();
    let mut first_failure: Option<String> = None;
    for path in paths {
        if keep == Some(path.as_path()) {
            continue;
        }
        match std::fs::remove_file(&path) {
            Ok(()) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => {
                tracing::warn!(
                    path = %path.display(),
                    error = %err,
                    "could not remove an older background image"
                );
                if first_failure.is_none() {
                    let name = path
                        .file_name()
                        .map(|name| name.to_string_lossy().into_owned())
                        .unwrap_or_else(|| path.display().to_string());
                    first_failure = Some(format!("{name}: {err}"));
                }
            }
        }
    }
    if let Some(failure) = first_failure {
        if replaced {
            anyhow::bail!("the new background image is in place, but an older image could not be removed ({failure})");
        }
        anyhow::bail!(
            "the background image reset is incomplete; an image could not be removed ({failure})"
        );
    }
    Ok(())
}

fn parse_background_image_upload(
    headers: &HeaderMap,
    body: &Bytes,
) -> anyhow::Result<(&'static str, Vec<u8>)> {
    let content_type = headers
        .get(axum::http::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .map(str::trim)
        .unwrap_or("");
    let file_name = match content_type {
        "image/png" => "background-image.png",
        "image/jpeg" => "background-image.jpg",
        "image/webp" => "background-image.webp",
        "image/gif" => "background-image.gif",
        _ => {
            return Err(background_image_request_error(
                "background image must be PNG, JPEG, WebP, or GIF",
            ))
        }
    };
    if body.is_empty() {
        return Err(background_image_request_error("background image is empty"));
    }
    if body.len() > HOME_BACKGROUND_IMAGE_MAX_BYTES {
        return Err(background_image_request_error(
            "background image is larger than 5 MB",
        ));
    }
    Ok((file_name, body.to_vec()))
}

fn update_profile_for_context(
    data_dir: &std::path::Path,
    context: &HomeLaunchTokenContext,
    display_name: &str,
) -> anyhow::Result<HomeIdentitySummary> {
    crate::collaboration_profile_authority::update_profile_authority(
        data_dir,
        &home_browser_principal_id(context),
        &home_browser_localhost_root(context),
        context
            .proof_binding_id()
            .ok_or_else(|| anyhow::anyhow!("proof-bound passkey session required"))?,
        display_name,
        None,
        now_ts(),
    )?;
    load_gateway_identity_summary_for_context(data_dir, context)
}

/// Refresh this Home's own delivery contexts after its Profile changed, so
/// editing your name never stops your contacts from reaching you.
pub(super) fn refresh_runtime_owned_contexts_after_profile_change(
    data_dir: &std::path::Path,
    discovery_service: Option<
        &crate::collaboration_discovery_runtime::CollaborationDiscoveryService,
    >,
) {
    let Some(service) = discovery_service else {
        return;
    };
    if let Err(err) = service.register_runtime_owned_contexts(data_dir) {
        tracing::debug!(error = %err, "refreshing collaboration contexts after a Profile change failed");
    }
}

pub(super) async fn system_appearance_preferences_update(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Json(req): Json<HomeAppearancePreferencesUpdate>,
) -> Response {
    let context =
        match require_home_launch_token_context(&state.data_dir, &headers, SYSTEM_CAPSULE_ID) {
            Ok(context) => context,
            Err(err) => return system_error_response(err),
        };
    match home_save_appearance_preferences(&state.data_dir, &context, req) {
        Ok(summary) => Json(summary).into_response(),
        Err(err) => system_error_response(err),
    }
}

pub(super) async fn home_appearance_preferences_update(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Json(req): Json<HomeAppearancePreferencesUpdate>,
) -> Response {
    let context = match require_home_active_shell_token_context(&state.data_dir, &headers) {
        Ok(context) => context,
        Err(err) => return home_error_response(err),
    };
    match home_save_appearance_preferences(&state.data_dir, &context, req) {
        Ok(summary) => Json(summary).into_response(),
        Err(err) => home_error_response(err),
    }
}

pub(super) async fn system_background_image_update(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let context =
        match require_home_launch_token_context(&state.data_dir, &headers, SYSTEM_CAPSULE_ID) {
            Ok(context) => context,
            Err(err) => {
                return background_image_route_error(
                    err,
                    BACKGROUND_IMAGE_SAVE_FAILED,
                    system_error_response,
                )
            }
        };

    let upload = match parse_background_image_upload(&headers, &body) {
        Ok(upload) => upload,
        Err(err) => {
            return background_image_route_error(
                err,
                BACKGROUND_IMAGE_SAVE_FAILED,
                system_error_response,
            )
        }
    };

    match home_save_background_image(&state.data_dir, &context, upload.0, upload.1) {
        Ok(summary) => Json(summary).into_response(),
        Err(err) => {
            background_image_route_error(err, BACKGROUND_IMAGE_SAVE_FAILED, system_error_response)
        }
    }
}

pub(super) async fn system_background_image_reset(
    State(state): State<GatewayState>,
    headers: HeaderMap,
) -> Response {
    let context =
        match require_home_launch_token_context(&state.data_dir, &headers, SYSTEM_CAPSULE_ID) {
            Ok(context) => context,
            Err(err) => {
                return background_image_route_error(
                    err,
                    BACKGROUND_IMAGE_RESET_FAILED,
                    system_error_response,
                )
            }
        };

    match home_reset_background_image(&state.data_dir, &context) {
        Ok(summary) => Json(summary).into_response(),
        Err(err) => {
            background_image_route_error(err, BACKGROUND_IMAGE_RESET_FAILED, system_error_response)
        }
    }
}

pub(super) async fn system_background_overlay_update(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Json(req): Json<SystemBackgroundOverlayRequest>,
) -> Response {
    let context =
        match require_home_launch_token_context(&state.data_dir, &headers, SYSTEM_CAPSULE_ID) {
            Ok(context) => context,
            Err(err) => return system_error_response(err),
        };

    match home_save_background_overlay(&state.data_dir, &context, req.enabled, req.opacity) {
        Ok(summary) => Json(summary).into_response(),
        Err(err) => system_error_response(err),
    }
}

pub(super) async fn home_background_image(
    State(state): State<GatewayState>,
    headers: HeaderMap,
) -> Response {
    let context = match require_home_token_context(&state.data_dir, &headers) {
        Ok(context) => context,
        Err(err) => {
            return background_image_route_error(
                err,
                BACKGROUND_IMAGE_READ_FAILED,
                home_error_response,
            )
        }
    };

    // The lock covers choosing and reading the image, so a read never sees a
    // half-finished upload or reset. Nothing between these steps awaits.
    let _guard = match home_background_image_lock() {
        Ok(guard) => guard,
        Err(err) => {
            return background_image_route_error(
                err,
                BACKGROUND_IMAGE_READ_FAILED,
                home_error_response,
            )
        }
    };
    let entry = match home_background_image_entry(&state.data_dir, &context) {
        Ok(Some(entry)) => entry,
        Ok(None) => return StatusCode::NOT_FOUND.into_response(),
        Err(err) => {
            return background_image_route_error(
                err,
                BACKGROUND_IMAGE_READ_FAILED,
                home_error_response,
            )
        }
    };
    match home_background_image_bytes(&state.data_dir, &context, &entry) {
        Ok(bytes) => {
            let mut response = bytes.into_response();
            let headers = response.headers_mut();
            headers.insert(
                axum::http::header::CONTENT_TYPE,
                HeaderValue::from_static(entry.content_type),
            );
            // Home owns this authenticated same-origin read and hands image
            // bytes to the opaque GUI/System frames. CORP governs embedding;
            // the Home token and browser provenance gates above own access.
            headers.insert(
                axum::http::HeaderName::from_static("cross-origin-resource-policy"),
                HeaderValue::from_static("cross-origin"),
            );
            headers.insert(
                axum::http::HeaderName::from_static("x-content-type-options"),
                HeaderValue::from_static("nosniff"),
            );
            response
        }
        Err(err) => {
            // The read error can carry the image path, which holds the person
            // id. The log keeps the full error and the response names only the
            // image file, as upload and reset do.
            background_image_route_error(
                home_background_image_read_failure(entry.file_name, &entry.path, &err),
                BACKGROUND_IMAGE_READ_FAILED,
                home_error_response,
            )
        }
    }
}

fn home_background_image_bytes(
    data_dir: &std::path::Path,
    context: &HomeLaunchTokenContext,
    entry: &HomeBackgroundImageEntry,
) -> anyhow::Result<Vec<u8>> {
    crate::auth::read_principal_root_object_resolved(
        data_dir,
        context.root(),
        &entry.object_uri,
        &entry.path,
    )
}

#[cfg(test)]
mod home_realtime_tests {
    use super::*;

    #[test]
    fn room_realtime_signature_changes_when_a_message_arrives() {
        let mut room = HomeRoomSummary::default();
        let before = home_room_realtime_signature(&room);
        room.latest_seq = 7;
        assert_ne!(home_room_realtime_signature(&room), before);
    }

    #[test]
    fn room_realtime_signature_ignores_session_last_seen_heartbeat() {
        let mut room = HomeRoomSummary {
            active_session_count: 1,
            ..HomeRoomSummary::default()
        };
        room.active_sessions.push(HomeActiveSessionSummary {
            display_name: "Alice".to_string(),
            device_label: "Laptop".to_string(),
            approved_at: 10,
            last_seen_at: 20,
        });
        let before = home_room_realtime_signature(&room);

        room.active_sessions[0].last_seen_at = 30;
        let after = home_room_realtime_signature(&room);

        assert_eq!(
            before, after,
            "presence heartbeat metadata must not emit chat-room.changed events"
        );
    }

    #[test]
    fn contact_reachability_answers_only_from_an_unexpired_presence_record() {
        use crate::collaboration_presence::{
            CollaborationPresenceSnapshot, CollaborationPresenceSnapshotRecord,
        };
        let contact = |device: Option<&str>| HomePeopleContactSummary {
            contact_id: "contact:alice".to_string(),
            remote_profile_did: device.map(str::to_string),
            added_at: 10,
            conversation_id: Some("conversation:alice".to_string()),
            display_name: "Alice".to_string(),
            handle: None,
            relationship: "connected".to_string(),
            can_message: true,
            device_label: None,
            profile_card: None,
            last_seen_at: None,
            reachable: None,
            delivery_detail: None,
        };
        let mut people = HomePeopleSummary {
            contact_count: 3,
            contacts: vec![
                contact(Some("did:key:zlive")),
                contact(Some("did:key:zgone")),
                contact(None),
            ],
            ..HomePeopleSummary::default()
        };
        let now = 100;
        let snapshot = CollaborationPresenceSnapshot::for_test(vec![
            // Unexpired heartbeat: reachable now.
            CollaborationPresenceSnapshotRecord::for_test("did:key:zlive", 90, now + 30),
            // Expired heartbeat: presence is configured and says not-now.
            CollaborationPresenceSnapshotRecord::for_test("did:key:zgone", 40, now),
        ]);

        stamp_contact_reachability(&mut people, &snapshot, now);

        assert_eq!(people.contacts[0].reachable, Some(true));
        assert_eq!(people.contacts[1].reachable, Some(false));
        // No delivery device on record: no basis, and no invented answer.
        assert_eq!(people.contacts[2].reachable, None);

        people.contacts[0].relationship = "removed".to_string();
        stamp_contact_reachability(&mut people, &snapshot, now);
        assert_eq!(
            people.contacts[0].reachable,
            Some(false),
            "a removed contact's later presence does not mark them reachable"
        );
        people.contacts[0].relationship = "removed_you".to_string();
        stamp_contact_reachability(&mut people, &snapshot, now);
        assert_eq!(
            people.contacts[0].reachable,
            Some(false),
            "a contact who removed this Home stays unreachable"
        );
        people.contacts[0].relationship = "requested".to_string();
        people.contacts[0].reachable = None;
        stamp_contact_reachability(&mut people, &snapshot, now);
        assert_eq!(
            people.contacts[0].reachable, None,
            "a re-requested contact is not stamped reachable"
        );
    }

    /// A contact who is not shown in Community has no presence record. That
    /// says nothing about their Home, so People prints no label.
    #[test]
    fn a_contact_without_a_presence_record_gets_no_label() {
        use crate::collaboration_presence::{
            CollaborationPresenceSnapshot, CollaborationPresenceSnapshotRecord,
        };
        let mut people = HomePeopleSummary {
            contact_count: 1,
            contacts: vec![HomePeopleContactSummary {
                contact_id: "contact:hidden".to_string(),
                remote_profile_did: Some("did:key:zhidden".to_string()),
                added_at: 10,
                conversation_id: Some("conversation:hidden".to_string()),
                display_name: "Hidden".to_string(),
                handle: None,
                relationship: "connected".to_string(),
                can_message: true,
                device_label: None,
                profile_card: None,
                last_seen_at: None,
                reachable: None,
                delivery_detail: None,
            }],
            ..HomePeopleSummary::default()
        };
        let snapshot = CollaborationPresenceSnapshot::for_test(vec![
            CollaborationPresenceSnapshotRecord::for_test("did:key:zother", 90, 130),
        ]);
        stamp_contact_reachability(&mut people, &snapshot, 100);
        assert_eq!(people.contacts[0].reachable, None);
        let row = serde_json::to_value(&people.contacts[0]).unwrap();
        assert!(row.get("reachable").is_none(), "{row}");
    }

    #[test]
    fn people_realtime_signature_ignores_contact_last_seen_heartbeat() {
        let mut people = HomePeopleSummary {
            contact_count: 1,
            contacts: vec![HomePeopleContactSummary {
                contact_id: "contact:alice".to_string(),
                remote_profile_did: None,
                added_at: 10,
                conversation_id: None,
                display_name: "Alice".to_string(),
                handle: None,
                relationship: "conversation".to_string(),
                can_message: true,
                device_label: Some("MacBook".to_string()),
                profile_card: None,
                last_seen_at: Some(20),
                reachable: Some(true),
                delivery_detail: None,
            }],
            ..HomePeopleSummary::default()
        };
        let before = home_people_realtime_signature(&people);

        people.contacts[0].last_seen_at = Some(30);
        people.contacts[0].reachable = Some(false);
        let after = home_people_realtime_signature(&people);

        assert_eq!(
            before, after,
            "presence heartbeat metadata must not emit people.changed events"
        );
    }

    #[test]
    fn people_realtime_signature_tracks_remote_profile_did_changes() {
        let mut people = HomePeopleSummary {
            contact_count: 1,
            contacts: vec![HomePeopleContactSummary {
                contact_id: "contact:alice".to_string(),
                remote_profile_did: Some("did:key:zold".to_string()),
                added_at: 10,
                conversation_id: Some("conversation:alice".to_string()),
                display_name: "Alice".to_string(),
                handle: Some("alice".to_string()),
                relationship: "connected".to_string(),
                can_message: false,
                device_label: None,
                profile_card: None,
                last_seen_at: None,
                reachable: None,
                delivery_detail: None,
            }],
            ..HomePeopleSummary::default()
        };
        let before = home_people_realtime_signature(&people);

        people.contacts[0].remote_profile_did = Some("did:key:znew".to_string());
        let after = home_people_realtime_signature(&people);

        assert_ne!(before, after);
    }

    #[test]
    fn scoped_realtime_change_does_not_emit_home_summary_event() {
        let snapshot = HomeRealtimeSnapshot {
            prompts_signature: Vec::new(),
            principal_id: "person:local:test".to_string(),
            runtime_signature: String::new(),
            recovery_readiness: RecoveryReadinessSummary::unavailable(),
            profile_readiness: ProfileReadinessSummary::setup_required(),
            notification_signature: Vec::new(),
            wallet_request_signature: Vec::new(),
            desktop_signature: Vec::new(),
            room_signature: String::new(),
            people_signature: Vec::new(),
            services_signature: Vec::new(),
            browser_sessions: serde_json::json!({
                "schema": "elastos.browser.session-capacity/v1",
                "total_sessions": 0
            }),
        };
        let cursor = home_realtime_cursor(&snapshot);
        let changed = HomeRealtimeSnapshot {
            wallet_request_signature: vec!["request:pending:sign:999".to_string()],
            ..snapshot
        };

        let events = home_realtime_events(&cursor, &changed);

        assert!(
            events
                .iter()
                .any(|event| event.kind == "wallet.requests.changed" && event.scope == "wallet"),
            "wallet changes should still emit wallet scoped events"
        );
        assert!(
            !events
                .iter()
                .any(|event| event.kind == "home.summary.changed"),
            "scoped provider changes must not force full Home summary refreshes"
        );
    }

    /// Home's page asks for waiting questions when this event comes, and not every two seconds.
    #[test]
    fn a_waiting_question_is_told_once_and_so_is_its_end() {
        let snapshot = HomeRealtimeSnapshot {
            prompts_signature: Vec::new(),
            principal_id: "person:local:test".to_string(),
            runtime_signature: String::new(),
            recovery_readiness: RecoveryReadinessSummary::ready(),
            profile_readiness: ProfileReadinessSummary::ready(),
            notification_signature: Vec::new(),
            wallet_request_signature: Vec::new(),
            desktop_signature: Vec::new(),
            room_signature: String::new(),
            people_signature: Vec::new(),
            services_signature: Vec::new(),
            browser_sessions: serde_json::json!({}),
        };
        let asked = HomeRealtimeSnapshot {
            prompts_signature: vec!["0123456789abcdef0123456789abcdef".to_string()],
            ..snapshot.clone()
        };
        for (before, after) in [(&snapshot, &asked), (&asked, &snapshot)] {
            let events = home_realtime_events(&home_realtime_cursor(before), after);
            assert_eq!(events.len(), 1);
            assert_eq!(events[0].kind, "home.prompts.changed");
            assert_eq!(events[0].scope, "prompts");
            assert!(home_realtime_events(&home_realtime_cursor(after), after).is_empty());
        }
    }

    #[test]
    fn people_realtime_change_emits_people_scoped_event_only() {
        let snapshot = HomeRealtimeSnapshot {
            prompts_signature: Vec::new(),
            principal_id: "person:local:test".to_string(),
            runtime_signature: String::new(),
            recovery_readiness: RecoveryReadinessSummary::unavailable(),
            profile_readiness: ProfileReadinessSummary::setup_required(),
            notification_signature: Vec::new(),
            wallet_request_signature: Vec::new(),
            desktop_signature: Vec::new(),
            room_signature: String::new(),
            people_signature: vec!["contact:alice:Alice".to_string()],
            services_signature: Vec::new(),
            browser_sessions: serde_json::json!({
                "schema": "elastos.browser.session-capacity/v1",
                "total_sessions": 0
            }),
        };
        let cursor = home_realtime_cursor(&snapshot);
        let changed = HomeRealtimeSnapshot {
            people_signature: vec!["contact:alice:Alice", "contact:bob:Bob"]
                .into_iter()
                .map(ToOwned::to_owned)
                .collect(),
            ..snapshot
        };

        let events = home_realtime_events(&cursor, &changed);

        assert!(
            events
                .iter()
                .any(|event| event.kind == "people.changed" && event.scope == "people"),
            "people changes should emit a People-scoped event"
        );
        assert!(
            !events
                .iter()
                .any(|event| event.kind == "home.summary.changed"),
            "People changes must not force a generic Home summary event"
        );
    }

    #[test]
    fn runtime_generation_and_update_phase_emit_home_summary_event_only() {
        let snapshot = HomeRealtimeSnapshot {
            prompts_signature: Vec::new(),
            principal_id: "person:local:test".to_string(),
            runtime_signature: "version-previous:ready".to_string(),
            recovery_readiness: RecoveryReadinessSummary::ready(),
            profile_readiness: ProfileReadinessSummary::ready(),
            notification_signature: Vec::new(),
            wallet_request_signature: Vec::new(),
            desktop_signature: Vec::new(),
            room_signature: String::new(),
            people_signature: Vec::new(),
            services_signature: Vec::new(),
            browser_sessions: serde_json::json!({}),
        };
        let cursor = home_realtime_cursor(&snapshot);
        for runtime_signature in ["version-new:ready", "version-previous:restored"] {
            let changed = HomeRealtimeSnapshot {
                runtime_signature: runtime_signature.to_string(),
                ..snapshot.clone()
            };
            let events = home_realtime_events(&cursor, &changed);
            assert_eq!(events.len(), 1);
            assert_eq!(events[0].kind, "home.summary.changed");
            assert_eq!(events[0].scope, "home");
        }
    }

    #[test]
    fn recovery_readiness_change_emits_home_summary_event_only() {
        let snapshot = HomeRealtimeSnapshot {
            prompts_signature: Vec::new(),
            principal_id: "person:local:test".to_string(),
            runtime_signature: String::new(),
            recovery_readiness: RecoveryReadinessSummary::setup_required(
                RECOVERY_READINESS_REASON_KIT_MISSING,
            ),
            profile_readiness: ProfileReadinessSummary::setup_required(),
            notification_signature: Vec::new(),
            wallet_request_signature: Vec::new(),
            desktop_signature: Vec::new(),
            room_signature: String::new(),
            people_signature: Vec::new(),
            services_signature: Vec::new(),
            browser_sessions: serde_json::json!({
                "schema": "elastos.browser.session-capacity/v1",
                "total_sessions": 0
            }),
        };
        let cursor = home_realtime_cursor(&snapshot);
        let profile_changed = HomeRealtimeSnapshot {
            profile_readiness: ProfileReadinessSummary::ready(),
            ..snapshot
        };
        assert!(home_realtime_events(&cursor, &profile_changed)
            .iter()
            .any(|event| event.kind == "home.summary.changed"));
        let changed = HomeRealtimeSnapshot {
            recovery_readiness: RecoveryReadinessSummary::ready(),
            ..profile_changed
        };

        let events = home_realtime_events(&cursor, &changed);

        assert!(
            events
                .iter()
                .any(|event| event.kind == "home.summary.changed" && event.scope == "home"),
            "recovery readiness changes should refresh the Home summary"
        );
        assert_eq!(
            events.len(),
            1,
            "recovery readiness should stay a Home summary change"
        );
    }
}

#[cfg(test)]
mod services_kind_tests {
    use super::*;

    // The Others card id and the decision filter must agree for every kind;
    // a model decision was silently ignored when the filter knew two kinds.
    #[test]
    fn contact_offer_id_covers_every_requestable_service_kind() {
        for (kind, uri, suffix) in [
            (
                HOME_REMOTE_EXIT_SERVICE_KIND,
                HOME_BROWSER_EXIT_PEER_SERVICE_URI,
                "browser-exit",
            ),
            (
                crate::carrier::ENGINE_SERVICE_KIND,
                crate::carrier::ENGINE_SERVICE_URI,
                "browser-engine",
            ),
            (
                super::super::MODEL_SERVICE_KIND,
                super::super::MODEL_SERVICE_URI,
                "model",
            ),
        ] {
            assert!(home_services_supported_request(kind, uri), "{kind}");
            assert_eq!(
                home_services_contact_offer_id("c1", kind),
                format!("offer:c1:{suffix}")
            );
        }
    }

    #[test]
    fn request_notification_copy_names_the_requested_service() {
        let (noun, effect) = home_services_request_notification_copy(
            super::super::MODEL_SERVICE_KIND,
            super::super::MODEL_SERVICE_URI,
        );
        assert_eq!(noun, "AI model");
        assert!(effect.contains("one named model offer"));
        assert!(effect.contains("new exact-offer request"));
        let (noun, _) = home_services_request_notification_copy(
            crate::carrier::ENGINE_SERVICE_KIND,
            crate::carrier::ENGINE_SERVICE_URI,
        );
        assert_eq!(noun, "Browser Engine");
        let (noun, _) = home_services_request_notification_copy("remote_exit", "elastos://x");
        assert_eq!(noun, "Browser Exit Node");
    }

    #[test]
    fn an_approved_model_grant_past_its_expiry_is_expired() {
        let request = HomeServicesRemoteOfferRequestRecord {
            status: "approved".into(),
            remote_model_grant: Some(serde_json::json!({ "expires_at": 100 })),
            ..Default::default()
        };
        assert!(remote_offer_request_expired(&request, 100));
        assert!(remote_offer_request_expired(&request, 101));
        assert!(!remote_offer_request_expired(&request, 99));
        let live = HomeServicesRemoteOfferRequestRecord {
            status: "approved".into(),
            remote_model_grant: Some(serde_json::json!({ "expires_at": 200 })),
            ..Default::default()
        };
        assert!(!remote_offer_request_expired(&live, 100));
        let denied = HomeServicesRemoteOfferRequestRecord {
            status: "denied".into(),
            remote_model_grant: Some(serde_json::json!({ "expires_at": 50 })),
            ..Default::default()
        };
        assert!(!remote_offer_request_expired(&denied, 100));
    }
}

#[cfg(test)]
mod home_catalogue_snapshot_tests {
    use super::*;

    #[tokio::test]
    async fn home_catalogue_projections_share_one_snapshot_and_next_read_sees_changes() {
        let root = tempfile::tempdir().unwrap();
        let original: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../../capsules/home-gui/capsule.json"
        ))
        .unwrap();
        for name in ["home-gui", "fixture-app"] {
            let dir = root.path().join("capsules").join(name);
            std::fs::create_dir_all(dir.join("browser")).unwrap();
            let mut manifest = original.clone();
            manifest["name"] = name.into();
            if name == "fixture-app" {
                manifest["role"] = "app".into();
                manifest["description"] = "Before".into();
            }
            std::fs::write(
                dir.join("capsule.json"),
                serde_json::to_vec(&manifest).unwrap(),
            )
            .unwrap();
            std::fs::write(dir.join("browser/index.html"), "Home fixture").unwrap();
        }
        let registry = root.path().join("components.json");
        let mut components = serde_json::json!({"external": {
            "home-gui": {"install_path": "capsules/home-gui", "platforms": {}},
            "fixture-app": {"install_path": "capsules/fixture-app", "platforms": {}}
        }, "capsules": {}, "profiles": {}});
        std::fs::write(&registry, serde_json::to_vec(&components).unwrap()).unwrap();
        let catalog = capsule_catalog_summary(root.path());
        let shells = home_active_shell_summary_from_catalog(root.path(), None, &catalog).unwrap();
        assert_eq!(shells.active, HOME_GUI_SHELL_ID);
        assert_eq!(shells.candidates.len(), 1);
        let targets = serde_json::to_value(home_targets_from_catalog(&catalog)).unwrap();
        let interfaces = serde_json::to_value(
            capsule_interface_registry_summary_with_bindings_from_catalog(&catalog, None).await,
        )
        .unwrap();
        assert!(interfaces["interfaces"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["capsule"] == "fixture-app"));

        components["external"]
            .as_object_mut()
            .unwrap()
            .remove("home-gui");
        std::fs::write(&registry, serde_json::to_vec(&components).unwrap()).unwrap();
        let path = root.path().join("capsules/fixture-app/capsule.json");
        let mut updated: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        updated["description"] = "After".into();
        updated["interfaces"] = serde_json::json!([]);
        std::fs::write(path, serde_json::to_vec(&updated).unwrap()).unwrap();
        assert_eq!(
            home_active_shell_summary_from_catalog(root.path(), None, &catalog)
                .unwrap()
                .active,
            HOME_GUI_SHELL_ID
        );
        assert_eq!(
            serde_json::to_value(home_targets_from_catalog(&catalog)).unwrap(),
            targets
        );
        assert_eq!(
            serde_json::to_value(
                capsule_interface_registry_summary_with_bindings_from_catalog(&catalog, None).await
            )
            .unwrap(),
            interfaces
        );

        let next = capsule_catalog_summary(root.path());
        assert!(
            home_active_shell_summary_from_catalog(root.path(), None, &next)
                .unwrap()
                .active
                .is_empty()
        );
        assert_eq!(
            next.capsules
                .iter()
                .find(|row| row.name == "fixture-app")
                .unwrap()
                .description,
            "After"
        );
        assert!(
            capsule_interface_registry_summary_with_bindings_from_catalog(&next, None)
                .await
                .interfaces
                .is_empty()
        );
        assert!(home_active_shell_summary(root.path(), None)
            .unwrap()
            .active
            .is_empty());
    }
}

#[cfg(test)]
mod home_events_pacing_tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    fn snapshot_with_browser_session(session: serde_json::Value) -> HomeRealtimeSnapshot {
        HomeRealtimeSnapshot {
            prompts_signature: Vec::new(),
            principal_id: "person:local:test".to_string(),
            runtime_signature: String::new(),
            recovery_readiness: RecoveryReadinessSummary::unavailable(),
            profile_readiness: ProfileReadinessSummary::setup_required(),
            notification_signature: Vec::new(),
            wallet_request_signature: Vec::new(),
            desktop_signature: Vec::new(),
            room_signature: String::new(),
            people_signature: Vec::new(),
            services_signature: Vec::new(),
            browser_sessions: serde_json::json!({
                "schema": "elastos.browser.session-capacity/v1",
                "total_sessions": 1,
                // Shape of browser_gateway_session_status.
                "lifecycle": {
                    "schema": "elastos.browser.lifecycle-status/v1",
                    "sessions": [session],
                },
            }),
        }
    }

    fn browser_session(phase: &str, age_ms: u64) -> serde_json::Value {
        serde_json::json!({
            "session_id": "session-hash",
            "phase": phase,
            "started_at": 1_000,
            "age_ms": age_ms,
            "last_frame_at": 1_000 + age_ms,
            "pending_launch_age_ms": age_ms,
        })
    }

    #[test]
    fn browser_session_clock_fields_do_not_change_the_cursor() {
        let earlier = snapshot_with_browser_session(browser_session("active", 10));
        let later = snapshot_with_browser_session(browser_session("active", 9_000));
        assert_eq!(home_realtime_cursor(&earlier), home_realtime_cursor(&later));

        let closing = snapshot_with_browser_session(browser_session("closing", 9_000));
        let events = home_realtime_events(&home_realtime_cursor(&earlier), &closing);
        assert!(
            events
                .iter()
                .any(|event| event.kind == "browser.sessions.changed"),
            "a real session change must still emit a browser event"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn stream_takes_at_most_one_snapshot_per_second_while_sessions_change() {
        let snapshots = AtomicU32::new(0);
        let take_snapshot = || {
            // Every snapshot differs, as a live Browser session's did before.
            let n = snapshots.fetch_add(1, Ordering::SeqCst);
            let phase = if n.is_multiple_of(2) {
                "active"
            } else {
                "launching"
            };
            std::future::ready(snapshot_with_browser_session(browser_session(phase, 0)))
        };
        let start = tokio::time::Instant::now();
        let mut cursor = String::new();
        for _ in 0..5 {
            let response = next_home_events_stream_response(&mut cursor, take_snapshot, || true)
                .await
                .expect("live session");
            assert!(!response.events.is_empty());
            let elapsed_secs = u32::try_from(start.elapsed().as_secs()).unwrap();
            assert!(
                snapshots.load(Ordering::SeqCst) <= elapsed_secs + 1,
                "{} snapshots in {elapsed_secs} s",
                snapshots.load(Ordering::SeqCst)
            );
        }
    }

    #[tokio::test(start_paused = true)]
    async fn stream_drops_a_snapshot_fetched_after_the_session_ends() {
        use std::sync::atomic::AtomicBool;
        use std::sync::Arc;
        use tokio::sync::Notify;

        let live = Arc::new(AtomicBool::new(true));
        let snapshots = Arc::new(AtomicU32::new(0));
        let entered = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let snapshots_for_take = snapshots.clone();
        let entered_for_take = entered.clone();
        let release_for_take = release.clone();
        let take_snapshot = move || {
            let snapshots = snapshots_for_take.clone();
            let entered = entered_for_take.clone();
            let release = release_for_take.clone();
            async move {
                let n = snapshots.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    return snapshot_with_browser_session(browser_session("active", 0));
                }
                entered.notify_one();
                release.notified().await;
                snapshot_with_browser_session(browser_session("launching", 0))
            }
        };
        let live_for_session = live.clone();
        let mut cursor = String::new();
        let stream = next_home_events_stream_response(&mut cursor, take_snapshot, || {
            live_for_session.load(Ordering::SeqCst)
        });
        tokio::pin!(stream);
        tokio::select! {
            result = &mut stream => {
                panic!("Home stream finished before the held snapshot: {result:?}");
            }
            _ = entered.notified() => {}
        }
        live.store(false, Ordering::SeqCst);
        release.notify_one();
        let result = stream.await;
        assert!(
            result.is_none(),
            "Home stream sent a snapshot fetched after the session ended"
        );
    }
}

/// R2 rows: the Home state surfaces read the root the context resolved, and a
/// principal with no stored record is refused instead of served from the
/// principal-id rule.
#[cfg(unix)]
#[cfg(test)]
mod stored_root_tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::time::{Duration, Instant};

    fn state_dir() -> (tempfile::TempDir, std::path::PathBuf) {
        let temp = tempfile::tempdir().unwrap();
        let data_dir = temp.path().join("data");
        fs::create_dir_all(&data_dir).unwrap();
        fs::set_permissions(&data_dir, fs::Permissions::from_mode(0o700)).unwrap();
        (temp, data_dir)
    }

    fn assert_only_file_named(data_dir: &std::path::Path, expected: &std::path::Path) {
        fn collect(dir: &std::path::Path, name: &std::ffi::OsStr, found: &mut Vec<PathBuf>) {
            for entry in fs::read_dir(dir).unwrap() {
                let entry = entry.unwrap();
                let kind = entry.file_type().unwrap();
                if kind.is_dir() {
                    collect(&entry.path(), name, found);
                } else if kind.is_file() && entry.file_name() == name {
                    found.push(entry.path());
                }
            }
        }
        let mut found = Vec::new();
        collect(data_dir, expected.file_name().unwrap(), &mut found);
        assert_eq!(
            found,
            vec![expected.to_path_buf()],
            "state file must stay only under the verified root"
        );
    }

    fn verified_parent_device_context(
        data_dir: &std::path::Path,
        app: &str,
    ) -> (HomeLaunchTokenContext, String) {
        let parent = tempfile::tempdir().unwrap();
        let (_, parent_did) = elastos_identity::load_or_create_did(parent.path()).unwrap();
        // A proofless device token verifies only for Home's own shell. These
        // rows record the parent device root, which does not depend on the app.
        let shell = if app == HOME_CAPSULE_ID || app == HOME_CLI_SHELL_ID {
            app
        } else {
            HOME_CAPSULE_ID
        };
        let parent_context =
            super::super::gateway_home_token::local_home_launch_token_context(parent.path())
                .unwrap();
        let token = super::super::gateway_home_token::issue_home_launch_token_with_context(
            parent.path(),
            shell,
            &parent_context,
        )
        .unwrap();
        let verified = super::super::gateway_home_token::require_home_launch_token_value_from_expected_did_for_test(
            data_dir, &token, &[shell], parent_did.clone(), parent.path(),
        ).unwrap();
        (verified.context, parent_did)
    }

    #[test]
    fn parent_signed_services_selection_stays_under_parent_device_root() {
        let (_temp, data_dir) = state_dir();
        let (_, child_did) = elastos_identity::load_or_create_did(&data_dir).unwrap();
        let (context, parent_did) = verified_parent_device_context(&data_dir, SERVICES_CAPSULE_ID);
        let parent_root = format!(
            "localhost://Users/{}",
            hex::encode(&Sha256::digest(format!("device:{parent_did}").as_bytes())[..12])
        );
        assert_eq!(context.root().localhost_root(), parent_root);
        let mut state = home_services_default_selection_state(&context);
        state.local_offer_ids.insert("parent-offer".to_string());
        home_save_services_selection_state(&data_dir, &context, &state).unwrap();
        let read = home_services_selection_state(&data_dir, &context).unwrap();
        assert!(read.local_offer_ids.contains("parent-offer"));
        let parent_path = home_services_selection_state_path(&data_dir, &context).unwrap();
        assert!(parent_path.is_file());
        assert_only_file_named(&data_dir, &parent_path);
        let child_root = format!(
            "localhost://Users/{}",
            hex::encode(&Sha256::digest(format!("device:{child_did}").as_bytes())[..12])
        );
        let child_uri = format!("{child_root}/.AppData/ElastOS/Home/services-state.json");
        let child_path =
            elastos_common::localhost::rooted_localhost_fs_path(&data_dir, &child_uri).unwrap();
        assert!(!child_path.exists());
    }

    /// A data directory and a launch context whose stored record is
    /// quarantined after the context resolved its root.
    fn quarantined_context() -> (
        tempfile::TempDir,
        std::path::PathBuf,
        HomeLaunchTokenContext,
    ) {
        let (temp, data_dir) = state_dir();
        crate::auth::r4_fixture::store(&data_dir, crate::auth::PrincipalKind::Human);
        let root = crate::auth::ResolvedPrincipalRoot::resolve(
            &data_dir,
            &data_dir,
            crate::auth::r4_fixture::ID,
        )
        .unwrap();
        crate::auth::r4_fixture::set_kind(
            &data_dir,
            crate::auth::r4_fixture::ID,
            crate::auth::PrincipalKind::Agent,
            root.localhost_root(),
        );
        let context = HomeLaunchTokenContext::resolved(
            root,
            "session".to_string(),
            None,
            "grant".to_string(),
        );
        (temp, data_dir, context)
    }

    #[test]
    fn a_refused_services_state_save_leaves_no_home_folder() {
        let (_temp, data_dir, context) = quarantined_context();
        let state = home_services_default_selection_state(&context);
        let path = home_services_selection_state_path(&data_dir, &context).unwrap();
        assert!(!path.parent().unwrap().exists());
        let error = home_save_services_selection_state(&data_dir, &context, &state)
            .expect_err("a quarantined record is refused");
        let text = format!("{error:#}");
        assert!(text.starts_with("could not write "), "{text}");
        assert!(
            text.contains("quarantined agent record: agent kind binding mismatch"),
            "{text}"
        );
        assert!(
            !path.parent().unwrap().exists(),
            "the refused save left its Home folder"
        );
    }

    #[test]
    fn a_refused_appearance_save_leaves_no_appearance_folder() {
        let (_temp, data_dir, context) = quarantined_context();
        let path =
            home_appearance_path(&data_dir, &context, HOME_APPEARANCE_PREFERENCES_FILE).unwrap();
        let appearance = path.parent().unwrap();
        let home = appearance.parent().unwrap();
        assert!(!home.exists());
        let error = home_save_appearance_preferences(
            &data_dir,
            &context,
            HomeAppearancePreferencesUpdate {
                theme: Some("light".to_string()),
                ..Default::default()
            },
        )
        .expect_err("a quarantined record is refused");
        let text = format!("{error:#}");
        assert!(
            text.contains("quarantined agent record: agent kind binding mismatch"),
            "{text}"
        );
        assert!(
            !appearance.exists(),
            "the refused save left its Appearance folder"
        );
        assert!(!home.exists(), "the refused save left its Home folder");
    }

    #[test]
    fn parent_signed_active_shell_stays_under_parent_device_root() {
        let (_temp, data_dir) = state_dir();
        let (_, child_did) = elastos_identity::load_or_create_did(&data_dir).unwrap();
        let (context, parent_did) = verified_parent_device_context(&data_dir, HOME_CAPSULE_ID);
        let capsule_dir = data_dir.join("capsules/home-gui");
        fs::create_dir_all(capsule_dir.join("browser")).unwrap();
        fs::write(
            capsule_dir.join("capsule.json"),
            include_str!("../../../../../capsules/home-gui/capsule.json"),
        )
        .unwrap();
        fs::write(capsule_dir.join("browser/index.html"), "Home fixture").unwrap();
        fs::write(
            data_dir.join("components.json"),
            serde_json::to_vec(&serde_json::json!({"external": {
                "home-gui": {"install_path": "capsules/home-gui", "platforms": {}}
            }, "capsules": {}, "profiles": {}}))
            .unwrap(),
        )
        .unwrap();
        home_save_active_shell(&data_dir, &context, HOME_GUI_SHELL_ID).unwrap();
        assert_eq!(
            home_active_shell_state(&data_dir, &context)
                .unwrap()
                .unwrap()
                .active,
            HOME_GUI_SHELL_ID
        );
        let parent_path = home_active_shell_state_path(&data_dir, &context).unwrap();
        assert!(parent_path.is_file());
        assert_only_file_named(&data_dir, &parent_path);
        let child_root = format!(
            "localhost://Users/{}",
            hex::encode(&Sha256::digest(format!("device:{child_did}").as_bytes())[..12])
        );
        assert_ne!(context.root().localhost_root(), child_root);
        assert_eq!(context.principal_id(), format!("device:{parent_did}"));
        let child_uri = format!("{child_root}/.AppData/ElastOS/Home/active-shell.json");
        let child_path =
            elastos_common::localhost::rooted_localhost_fs_path(&data_dir, &child_uri).unwrap();
        assert!(!child_path.exists());
    }

    /// A person stored only in a parent auth directory, verified into this
    /// Runtime through a parent-signed launch token. Returns the parent's
    /// temporary directory, the person's record, and the verified context.
    fn parent_store_services_person(
        data_dir: &std::path::Path,
    ) -> (
        tempfile::TempDir,
        crate::auth::PrincipalRecord,
        HomeLaunchTokenContext,
    ) {
        use elastos_runtime::auth::AuthSessionGrantV1;

        let parent = tempfile::tempdir().unwrap();
        let (_, parent_did) = elastos_identity::load_or_create_did(parent.path()).unwrap();
        let mut record = crate::auth::store_test_human_principal(
            parent.path(),
            "person:local:parent-store-services",
        );
        record.localhost_root = "localhost://Users/parent-stored-root".to_string();
        let mut auth_state = crate::auth::load_auth_state(parent.path()).unwrap();
        auth_state.principals[0].localhost_root = record.localhost_root.clone();
        crate::auth::save_auth_state(parent.path(), &auth_state, None).unwrap();
        let now = crate::auth::now_ts();
        let grant = AuthSessionGrantV1 {
            schema: AuthSessionGrantV1::SCHEMA.to_string(),
            grant_id: "grant:parent-store-services".to_string(),
            session_id: "auth:parent-store-services".to_string(),
            principal_did: None,
            principal_id: record.principal_id.clone(),
            proof_binding_id: record.proof_binding_id.clone(),
            issued_at: now,
            expires_at: now + 600,
            apps: vec![SERVICES_CAPSULE_ID.to_string()],
        };
        crate::auth::store_session_grant(parent.path(), grant.clone()).unwrap();
        let token = super::super::gateway_home_token::issue_home_launch_token_for_auth_grant(
            parent.path(),
            SERVICES_CAPSULE_ID,
            &grant,
        )
        .unwrap();
        let verified = super::super::gateway_home_token::require_home_launch_token_value_from_expected_did_for_test(
            data_dir, &token, &[SERVICES_CAPSULE_ID], parent_did, parent.path(),
        ).unwrap();
        (parent, record, verified.context)
    }

    /// The launch context takes this person's root from the parent's store,
    /// where their record is kept. This Runtime holds no protection for that
    /// root, so the save is refused and the read answers the default.
    #[test]
    fn parent_auth_store_person_services_selection_is_refused_in_child() {
        let (_temp, data_dir) = state_dir();
        let (_parent, record, context) = parent_store_services_person(&data_dir);
        assert_eq!(
            context.root().localhost_root(),
            "localhost://Users/parent-stored-root"
        );
        assert!(
            crate::auth::stored_principal_record(&data_dir, &record.principal_id)
                .unwrap()
                .is_none()
        );
        let selection = home_services_default_selection_state(&context);
        let stored_path = home_services_selection_state_path(&data_dir, &context).unwrap();
        let error = home_save_services_selection_state(&data_dir, &context, &selection)
            .expect_err("this Runtime holds no protection for the parent store's person");
        let text = format!("{error:#}");
        assert!(text.starts_with("could not write "), "{text}");
        assert!(
            text.ends_with("protected record is kept only on the Runtime this person signed in on"),
            "{text}"
        );
        assert!(
            !stored_path.exists(),
            "the refused save wrote under the stored root"
        );
        assert!(
            !stored_path.parent().unwrap().exists(),
            "the refused save made the Home folder"
        );
        assert!(home_services_selection_state(&data_dir, &context)
            .unwrap()
            .local_offer_ids
            .is_empty());
        let formula_root = crate::auth::principal_localhost_root(&record.principal_id);
        let formula_uri = format!("{formula_root}/.AppData/ElastOS/Home/services-state.json");
        let formula_path =
            elastos_common::localhost::rooted_localhost_fs_path(&data_dir, &formula_uri).unwrap();
        assert!(!formula_path.exists());
    }

    /// The same parent-stored person with test protection seeded on this
    /// Runtime: the save seals the object under the stored root, and the read
    /// returns the selection.
    #[test]
    fn parent_auth_store_person_services_selection_writes_sealed_with_protection_here() {
        let (_temp, data_dir) = state_dir();
        let (_parent, record, context) = parent_store_services_person(&data_dir);
        crate::auth::store_test_principal_root_protection_for(
            &data_dir,
            &record.principal_id,
            context.root().localhost_root(),
        );
        // One non-default field: a read that fails and answers the default
        // would otherwise match a selection built from the same default.
        let mut selection = home_services_default_selection_state(&context);
        selection
            .local_offer_ids
            .insert("offer:r2-non-default".to_string());
        home_save_services_selection_state(&data_dir, &context, &selection).unwrap();
        let stored_path = home_services_selection_state_path(&data_dir, &context).unwrap();
        assert!(
            stored_path.is_file(),
            "the save wrote under the stored root"
        );
        assert!(
            stored_path.starts_with(data_dir.join("Users").join("parent-stored-root")),
            "{}",
            stored_path.display()
        );
        let stored: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&stored_path).unwrap()).unwrap();
        assert_eq!(stored["schema"], "elastos.principal-root.object/v1");
        let read = home_services_selection_state(&data_dir, &context).unwrap();
        assert_eq!(
            read.local_offer_ids.iter().cloned().collect::<Vec<_>>(),
            ["offer:r2-non-default"]
        );
        assert_eq!(
            serde_json::to_value(&read).unwrap(),
            serde_json::to_value(&selection).unwrap()
        );
    }

    #[test]
    fn parent_signed_browser_state_stays_under_parent_device_root() {
        let (_temp, data_dir) = state_dir();
        let (_, child_did) = elastos_identity::load_or_create_did(&data_dir).unwrap();
        let (context, parent_did) = verified_parent_device_context(&data_dir, HOME_CAPSULE_ID);
        assert_eq!(context.principal_id(), format!("device:{parent_did}"));
        let updated = home_save_browser_state(
            &data_dir,
            &context,
            HomeBrowserStateUpdate {
                layout: Some(Some(serde_json::json!({"columns": 3}))),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(updated.layout, Some(serde_json::json!({"columns": 3})));
        assert_eq!(
            home_browser_state(&data_dir, &context).unwrap().layout,
            Some(serde_json::json!({"columns": 3}))
        );
        let parent_path = home_browser_state_path(&data_dir, &context).unwrap();
        assert!(parent_path.is_file());
        assert_only_file_named(&data_dir, &parent_path);
        let child_root = format!(
            "localhost://Users/{}",
            hex::encode(&Sha256::digest(format!("device:{child_did}").as_bytes())[..12])
        );
        let child_uri = format!("{child_root}/.AppData/ElastOS/Home/browser-state.json");
        let child_path =
            elastos_common::localhost::rooted_localhost_fs_path(&data_dir, &child_uri).unwrap();
        assert!(!child_path.exists());
    }

    #[test]
    fn parent_signed_peer_contacts_migration_stays_under_parent_device_root() {
        let (_temp, data_dir) = state_dir();
        let (_, child_did) = elastos_identity::load_or_create_did(&data_dir).unwrap();
        let (context, parent_did) = verified_parent_device_context(&data_dir, HOME_CAPSULE_ID);
        assert_eq!(context.principal_id(), format!("device:{parent_did}"));
        let legacy_uri = legacy_home_services_peer_contacts_uri(&context);
        let legacy_path =
            elastos_common::localhost::rooted_localhost_fs_path(&data_dir, &legacy_uri).unwrap();
        crate::auth::create_owner_only_dir_all(&data_dir, legacy_path.parent().unwrap()).unwrap();
        let legacy = HomeServicesPeerContactsState {
            schema: LEGACY_HOME_SERVICES_PEER_CONTACTS_SCHEMA.to_string(),
            principal_id: context.principal_id().to_string(),
            localhost_root: context.root().localhost_root().to_string(),
            updated_at: 7,
            contacts: BTreeMap::new(),
        };
        crate::auth::write_principal_root_object_resolved(
            &data_dir,
            context.root(),
            &legacy_uri,
            &legacy_path,
            &serde_json::to_vec(&legacy).unwrap(),
        )
        .unwrap();
        migrate_legacy_services_peer_contacts(&data_dir, &context).unwrap();
        let new_uri = home_services_peer_contacts_uri(&context);
        let new_path = home_services_peer_contacts_path(&data_dir, &context).unwrap();
        assert_only_file_named(&data_dir, &new_path);
        let bytes = crate::auth::read_principal_root_object_resolved(
            &data_dir,
            context.root(),
            &new_uri,
            &new_path,
        )
        .unwrap();
        let migrated: HomeServicesPeerContactsState = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(migrated.schema, HOME_SERVICES_PEER_CONTACTS_SCHEMA);
        assert_eq!(migrated.updated_at, 7);
        assert!(!legacy_path.exists());
        let child_root = format!(
            "localhost://Users/{}",
            hex::encode(&Sha256::digest(format!("device:{child_did}").as_bytes())[..12])
        );
        let child_uri = format!("{child_root}/.AppData/ElastOS/Home/services-peer-contacts.json");
        let child_path =
            elastos_common::localhost::rooted_localhost_fs_path(&data_dir, &child_uri).unwrap();
        assert!(!child_path.exists());
    }

    #[test]
    fn parent_signed_appearance_preferences_stay_under_parent_device_root() {
        let (_temp, data_dir) = state_dir();
        let (_, child_did) = elastos_identity::load_or_create_did(&data_dir).unwrap();
        let (context, parent_did) = verified_parent_device_context(&data_dir, SYSTEM_CAPSULE_ID);
        assert_eq!(context.principal_id(), format!("device:{parent_did}"));
        home_save_appearance_preferences(
            &data_dir,
            &context,
            HomeAppearancePreferencesUpdate {
                theme: Some("light".to_string()),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(
            home_appearance_preferences(&data_dir, &context)
                .unwrap()
                .theme,
            "light"
        );
        let parent_path =
            home_appearance_path(&data_dir, &context, HOME_APPEARANCE_PREFERENCES_FILE).unwrap();
        assert!(parent_path.is_file());
        assert_only_file_named(&data_dir, &parent_path);
        let child_root = format!(
            "localhost://Users/{}",
            hex::encode(&Sha256::digest(format!("device:{child_did}").as_bytes())[..12])
        );
        let child_uri = format!("{child_root}/.AppData/ElastOS/Home/Appearance/preferences.json");
        let child_path =
            elastos_common::localhost::rooted_localhost_fs_path(&data_dir, &child_uri).unwrap();
        assert!(!child_path.exists());
    }

    #[test]
    fn parent_signed_background_stays_under_parent_device_root() {
        let (_temp, data_dir) = state_dir();
        let (_, child_did) = elastos_identity::load_or_create_did(&data_dir).unwrap();
        let (context, parent_did) = verified_parent_device_context(&data_dir, SYSTEM_CAPSULE_ID);
        assert_eq!(context.principal_id(), format!("device:{parent_did}"));
        home_save_background_overlay(&data_dir, &context, true, 0.4).unwrap();
        assert_eq!(
            home_background_overlay_settings(&data_dir, &context).unwrap(),
            (true, 0.4)
        );
        let overlay_path =
            home_appearance_path(&data_dir, &context, HOME_BACKGROUND_OVERLAY_FILE).unwrap();
        assert_only_file_named(&data_dir, &overlay_path);
        home_save_background_image(
            &data_dir,
            &context,
            "background-image.png",
            b"parent image".to_vec(),
        )
        .unwrap();
        let entry = home_background_image_entry(&data_dir, &context)
            .unwrap()
            .unwrap();
        assert_only_file_named(&data_dir, &entry.path);
        let bytes = home_background_image_bytes(&data_dir, &context, &entry).unwrap();
        assert_eq!(bytes, b"parent image");
        home_reset_background_image(&data_dir, &context).unwrap();
        assert!(!entry.path.exists());
        let child_root = format!(
            "localhost://Users/{}",
            hex::encode(&Sha256::digest(format!("device:{child_did}").as_bytes())[..12])
        );
        let child_uri =
            format!("{child_root}/.AppData/ElastOS/Home/Appearance/background-overlay.json");
        let child_path =
            elastos_common::localhost::rooted_localhost_fs_path(&data_dir, &child_uri).unwrap();
        assert!(!child_path.exists());
    }

    /// A second background image replaces the first: the success path leaves
    /// exactly one image file, the one just saved.
    #[test]
    fn second_background_image_replaces_the_first() {
        let (_temp, data_dir) = state_dir();
        let (context, _parent_did) = verified_parent_device_context(&data_dir, SYSTEM_CAPSULE_ID);
        home_save_background_image(
            &data_dir,
            &context,
            "background-image.png",
            b"first image".to_vec(),
        )
        .unwrap();
        home_save_background_image(
            &data_dir,
            &context,
            "background-image.jpg",
            b"second image".to_vec(),
        )
        .unwrap();
        let entry = home_background_image_entry(&data_dir, &context)
            .unwrap()
            .unwrap();
        assert_eq!(entry.content_type, "image/jpeg");
        let present: Vec<&str> = HOME_BACKGROUND_IMAGE_FILES
            .iter()
            .map(|(file_name, _)| *file_name)
            .filter(|file_name| {
                home_appearance_path(&data_dir, &context, file_name)
                    .unwrap()
                    .is_file()
            })
            .collect();
        assert_eq!(present, ["background-image.jpg"]);
        let bytes = home_background_image_bytes(&data_dir, &context, &entry).unwrap();
        assert_eq!(bytes, b"second image");
    }

    #[test]
    fn an_unstored_principal_is_refused_instead_of_served_from_the_id_rule_root() {
        let (_temp, data_dir) = state_dir();
        let principal_id = "person:local:no-stored-record";
        let context = HomeLaunchTokenContext::for_test(
            principal_id,
            "session",
            None,
            "grant",
            crate::auth::PrincipalKind::Human,
        );
        assert!(
            crate::auth::principal_stored_localhost_root(Some(&data_dir), principal_id)
                .unwrap_err()
                .to_string()
                .contains("has no stored record"),
            "the fixture principal has no stored record"
        );
        // The id rule names a root this Home accepts, so a served result would
        // prove the surface fell back to it.
        let id_rule_root = crate::auth::principal_localhost_root(principal_id);
        assert!(elastos_common::localhost::rooted_localhost_fs_path(
            &data_dir,
            &format!("{id_rule_root}/.AppData/ElastOS/Home/services-state.json"),
        )
        .is_some());
        assert!(home_services_selection_state_path(&data_dir, &context)
            .unwrap_err()
            .to_string()
            .contains("invalid Services state root"));
        assert!(home_services_requests_state_path(&data_dir, &context).is_err());
        assert!(home_active_shell_state_path(&data_dir, &context).is_err());
    }

    #[test]
    fn a_stored_principal_keeps_todays_services_state_results() {
        let (_temp, data_dir) = state_dir();
        let principal_id = "person:local:stored-home-state";
        let record = crate::auth::store_test_human_principal(&data_dir, principal_id);
        let _protection =
            crate::auth::store_test_principal_root_protection(&data_dir, principal_id);
        let context = stored_passkey_principal_context(&data_dir, &record).unwrap();
        let expected_path = elastos_common::localhost::rooted_localhost_fs_path(
            &data_dir,
            &format!(
                "{}/.AppData/ElastOS/Home/services-state.json",
                record.localhost_root
            ),
        )
        .unwrap();
        assert_eq!(
            home_services_selection_state_path(&data_dir, &context).unwrap(),
            expected_path,
            "today's path is under the principal's stored root"
        );
        let default_state = home_services_selection_state(&data_dir, &context).unwrap();
        assert_eq!(default_state.principal_id, principal_id);
        assert_eq!(default_state.localhost_root, record.localhost_root);
        let mut state = default_state;
        state.updated_at = 12_345;
        state
            .local_offer_ids
            .insert(crate::api::gateway::MODEL_LOCAL_OFFER.to_string());
        home_save_services_selection_state(&data_dir, &context, &state).unwrap();
        let reloaded = home_services_selection_state(&data_dir, &context).unwrap();
        assert_eq!(reloaded.updated_at, 12_345);
        assert!(reloaded
            .local_offer_ids
            .contains(crate::api::gateway::MODEL_LOCAL_OFFER));
        assert_eq!(reloaded.localhost_root, record.localhost_root);
        assert!(home_active_shell_state(&data_dir, &context)
            .unwrap()
            .is_none());
        assert_eq!(
            home_services_requests_state(&data_dir, &context)
                .unwrap()
                .localhost_root,
            record.localhost_root
        );
    }

    /// R2 M1: an Agent's stored `UsersAI/` root reaches the default Services
    /// states. A Human control cannot see this, because a Human's stored root
    /// equals the principal-id rule's root. The expected root is the hand
    /// literal of the shared valid agent id.
    #[test]
    fn a_stored_agent_root_reaches_the_services_default_states() {
        let (_temp, data_dir) = state_dir();
        let planted = crate::auth::valid_agent::plant(&data_dir);
        let principal_id = planted.principal_id;
        let expected_root = crate::auth::valid_agent::ROOT;
        assert_eq!(
            crate::auth::principal_stored_localhost_root(Some(&data_dir), &principal_id).unwrap(),
            expected_root
        );
        let record = crate::auth::load_auth_state(&data_dir)
            .unwrap()
            .principals
            .into_iter()
            .find(|principal| principal.principal_id == principal_id)
            .unwrap();
        let context = stored_passkey_principal_context(&data_dir, &record).unwrap();
        assert_eq!(context.root().localhost_root(), expected_root);
        assert_eq!(
            home_services_selection_state(&data_dir, &context)
                .unwrap()
                .localhost_root,
            expected_root
        );
        assert_eq!(
            home_services_requests_state(&data_dir, &context)
                .unwrap()
                .localhost_root,
            expected_root
        );
    }

    /// An upload and a reset of the same name cannot interleave. The reset
    /// waits, at its `Checked` point, until the upload reports `Replaced`;
    /// with the image lock the upload cannot reach its write while the reset
    /// holds the lock, so the reset either finishes first (the image stays) or
    /// starts after the write (it removes that image). A reported success from
    /// both, with the upload's new image gone after it ran second, fails.
    #[test]
    fn background_image_upload_and_reset_do_not_race() {
        struct RaceState {
            trace: Mutex<Vec<&'static str>>,
            replaced: Mutex<bool>,
            replaced_cv: std::sync::Condvar,
        }
        struct ResetCheckpoint {
            state: Arc<RaceState>,
        }
        struct UploadCheckpoint {
            state: Arc<RaceState>,
        }
        impl ImageOperationCheckpoint for ResetCheckpoint {
            fn reached(&mut self, point: ImageOperationPoint) {
                match point {
                    ImageOperationPoint::Checked => {
                        self.state.trace.lock().unwrap().push("reset:checked");
                        let deadline = Instant::now() + Duration::from_secs(1);
                        let mut replaced = self.state.replaced.lock().unwrap();
                        while !*replaced {
                            let left = deadline.saturating_duration_since(Instant::now());
                            if left.is_zero() {
                                break;
                            }
                            replaced = self
                                .state
                                .replaced_cv
                                .wait_timeout(replaced, left)
                                .unwrap()
                                .0;
                        }
                    }
                    ImageOperationPoint::Replaced => {}
                    ImageOperationPoint::Removed => {
                        self.state.trace.lock().unwrap().push("reset:removed");
                    }
                }
            }
        }
        impl ImageOperationCheckpoint for UploadCheckpoint {
            fn reached(&mut self, point: ImageOperationPoint) {
                match point {
                    ImageOperationPoint::Checked => {
                        self.state.trace.lock().unwrap().push("upload:checked");
                    }
                    ImageOperationPoint::Replaced => {
                        self.state.trace.lock().unwrap().push("upload:replaced");
                        *self.state.replaced.lock().unwrap() = true;
                        self.state.replaced_cv.notify_all();
                    }
                    ImageOperationPoint::Removed => {
                        self.state.trace.lock().unwrap().push("upload:removed");
                    }
                }
            }
        }

        let (_temp, data_dir) = state_dir();
        let (context, _parent_did) = verified_parent_device_context(&data_dir, SYSTEM_CAPSULE_ID);
        home_save_background_image(
            &data_dir,
            &context,
            "background-image.png",
            b"first image".to_vec(),
        )
        .unwrap();
        let state = Arc::new(RaceState {
            trace: Mutex::new(Vec::new()),
            replaced: Mutex::new(false),
            replaced_cv: std::sync::Condvar::new(),
        });
        let start = Arc::new(std::sync::Barrier::new(3));
        let upload = {
            let data_dir = data_dir.clone();
            let context = context.clone();
            let state = Arc::clone(&state);
            let start = Arc::clone(&start);
            std::thread::spawn(move || {
                start.wait();
                home_save_background_image_with(
                    &data_dir,
                    &context,
                    "background-image.png",
                    b"second image".to_vec(),
                    &mut UploadCheckpoint { state },
                )
            })
        };
        let reset = {
            let data_dir = data_dir.clone();
            let context = context.clone();
            let state = Arc::clone(&state);
            let start = Arc::clone(&start);
            std::thread::spawn(move || {
                start.wait();
                home_reset_background_image_with(
                    &data_dir,
                    &context,
                    &mut ResetCheckpoint { state },
                )
            })
        };
        start.wait();
        let uploaded = upload.join().unwrap();
        let reset_done = reset.join().unwrap();
        assert!(uploaded.is_ok(), "{uploaded:?}");
        assert!(reset_done.is_ok(), "{reset_done:?}");
        let trace = state.trace.lock().unwrap().clone();
        let at = |event: &str| {
            trace
                .iter()
                .position(|seen| *seen == event)
                .unwrap_or_else(|| panic!("missing {event} in {trace:?}"))
        };
        assert!(at("upload:checked") < at("upload:replaced"));
        assert!(at("upload:replaced") < at("upload:removed"));
        assert!(at("reset:checked") < at("reset:removed"));
        let upload_replaced_between_reset = at("reset:checked") < at("upload:replaced")
            && at("upload:replaced") < at("reset:removed");
        let reset_checked_between_upload = at("upload:checked") < at("reset:checked")
            && at("reset:checked") < at("upload:replaced");
        assert!(
            !upload_replaced_between_reset && !reset_checked_between_upload,
            "one operation ran between the steps of the other: {trace:?}"
        );
        let reset_ran_second = at("upload:replaced") < at("reset:checked");
        let current = home_background_image_entry(&data_dir, &context).unwrap();
        if reset_ran_second {
            assert!(
                current.is_none(),
                "the reset that ran second must leave no image: {trace:?}"
            );
            assert!(
                !home_appearance_path(&data_dir, &context, "background-image.png")
                    .unwrap()
                    .exists()
            );
        } else {
            let entry = current.unwrap_or_else(|| {
                panic!("the upload ran second and its image is gone: {trace:?}")
            });
            assert_eq!(
                home_background_image_bytes(&data_dir, &context, &entry).unwrap(),
                b"second image",
                "{trace:?}"
            );
        }
    }

    /// Writes one image file directly, without a save's removal of the other
    /// names, so a row can hold two images at once.
    fn seed_background_image(
        data_dir: &std::path::Path,
        context: &HomeLaunchTokenContext,
        file_name: &'static str,
        bytes: &[u8],
    ) -> PathBuf {
        let path = home_appearance_path(data_dir, context, file_name).unwrap();
        crate::auth::write_principal_root_object_resolved(
            data_dir,
            context.root(),
            &home_appearance_object_uri(context, file_name),
            &path,
            bytes,
        )
        .unwrap();
        path
    }

    /// An image this process cannot read refuses the upload and the reset
    /// before anything is written or removed: every file keeps its bytes.
    #[test]
    fn an_unreadable_background_image_survives_upload_and_reset() {
        let (_temp, data_dir) = state_dir();
        let (context, _parent_did) = verified_parent_device_context(&data_dir, SYSTEM_CAPSULE_ID);
        let png = seed_background_image(&data_dir, &context, "background-image.png", b"kept image");
        let jpg =
            seed_background_image(&data_dir, &context, "background-image.jpg", b"kept sibling");
        std::fs::set_permissions(&png, fs::Permissions::from_mode(0o000)).unwrap();
        if std::fs::read(&png).is_ok() {
            std::fs::set_permissions(&png, fs::Permissions::from_mode(0o600)).unwrap();
            eprintln!(
                "skipping an_unreadable_background_image_survives_upload_and_reset: a 000 file is readable here (running as root)"
            );
            return;
        }
        let upload = home_save_background_image(
            &data_dir,
            &context,
            "background-image.jpg",
            b"new image".to_vec(),
        );
        let reset = home_reset_background_image(&data_dir, &context);
        // A refusing route keeps this file, so put its readable mode back. A
        // route that removed it fails at the refusal checks below.
        let _ = std::fs::set_permissions(&png, fs::Permissions::from_mode(0o600));
        let upload_error = upload.expect_err("an unreadable image must refuse the upload");
        let reset_error = reset.expect_err("an unreadable image must refuse the reset");
        let principal_id = home_browser_principal_id(&context);
        let data_folder = data_dir.to_string_lossy().into_owned();
        for (route, error) in [("upload", &upload_error), ("reset", &reset_error)] {
            let text = error.to_string();
            assert!(
                text.contains("background-image.png"),
                "{route} refusal names the image file: {text}"
            );
            assert_eq!(
                text, "background image background-image.png could not be read",
                "{route} refusal is the fixed message"
            );
            assert!(
                !text.contains(&data_folder),
                "{route} refusal leaves out the data folder: {text}"
            );
            assert!(
                !text.contains(&principal_id),
                "{route} refusal leaves out the person's id: {text}"
            );
        }
        let read = |path: &std::path::Path, file_name: &'static str| {
            crate::auth::read_principal_root_object_resolved(
                &data_dir,
                context.root(),
                &home_appearance_object_uri(&context, file_name),
                path,
            )
            .unwrap()
        };
        assert_eq!(read(&png, "background-image.png"), b"kept image");
        assert_eq!(read(&jpg, "background-image.jpg"), b"kept sibling");
        let mut names: Vec<String> = std::fs::read_dir(png.parent().unwrap())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        assert_eq!(
            names,
            ["background-image.jpg", "background-image.png"],
            "neither route removed or added a file"
        );
    }

    /// A save whose removal of an older image fails reports the failure, names
    /// the file that stayed, and keeps the new image bytes.
    #[test]
    fn background_image_save_reports_a_failed_cleanup_and_keeps_the_new_image() {
        struct ReadOnlyAfterReplace {
            folder: PathBuf,
        }
        impl ImageOperationCheckpoint for ReadOnlyAfterReplace {
            fn reached(&mut self, point: ImageOperationPoint) {
                if point == ImageOperationPoint::Replaced {
                    std::fs::set_permissions(&self.folder, fs::Permissions::from_mode(0o555))
                        .unwrap();
                }
            }
        }
        let (_temp, data_dir) = state_dir();
        let (context, _parent_did) = verified_parent_device_context(&data_dir, SYSTEM_CAPSULE_ID);
        let png = seed_background_image(&data_dir, &context, "background-image.png", b"old image");
        let jpg = seed_background_image(
            &data_dir,
            &context,
            "background-image.jpg",
            b"older sibling",
        );
        let folder = png.parent().unwrap().to_path_buf();
        std::fs::set_permissions(&folder, fs::Permissions::from_mode(0o555)).unwrap();
        let probe = folder.join("root-probe");
        let root_process = std::fs::File::create(&probe).is_ok();
        let _ = std::fs::remove_file(&probe);
        std::fs::set_permissions(&folder, fs::Permissions::from_mode(0o700)).unwrap();
        if root_process {
            eprintln!(
                "skipping background_image_save_reports_a_failed_cleanup_and_keeps_the_new_image: a read-only folder still accepts a new file (running as root)"
            );
            return;
        }
        let error = home_save_background_image_with(
            &data_dir,
            &context,
            "background-image.png",
            b"new image".to_vec(),
            &mut ReadOnlyAfterReplace {
                folder: folder.clone(),
            },
        )
        .unwrap_err();
        std::fs::set_permissions(&folder, fs::Permissions::from_mode(0o700)).unwrap();
        let text = error.to_string();
        assert!(text.contains("is in place"), "{text}");
        assert!(
            text.contains("background-image.jpg"),
            "the answer names the file that stayed: {text}"
        );
        let entry = home_background_image_entry(&data_dir, &context)
            .unwrap()
            .unwrap();
        assert_eq!(entry.content_type, "image/png", "the new image is served");
        assert_eq!(
            home_background_image_bytes(&data_dir, &context, &entry).unwrap(),
            b"new image"
        );
        assert!(jpg.is_file(), "the older sibling stays");
    }
}

/// R8c evidence rows for Profile update. `people_profile_update` (line 2521)
/// first calls `require_profile_authority_passkey_binding` and then the
/// private `update_profile_for_context` (line 8608); these rows call both.
/// The child row expects the gate and the update to pass and the Profile to
/// land under the parent root. For the parent device both refuse with
/// `proof-bound passkey session required` today, before any write.
#[cfg(test)]
mod r8c_child_rows {
    #[cfg(unix)]
    use super::super::r3_stored_root_tests::verified_parent_device_context;
    use super::*;
    #[cfg(unix)]
    use elastos_runtime::auth::{PasskeyWebAuthnBinding, ProofBinding};

    fn update(
        dir: &std::path::Path,
        context: &HomeLaunchTokenContext,
        root: &str,
    ) -> Result<(), String> {
        let gate =
            crate::collaboration_profile_authority::require_profile_authority_passkey_binding(
                dir,
                &home_browser_principal_id(context),
                context.proof_binding_id(),
            );
        let updated = update_profile_for_context(dir, context, "R8c Person");
        let identity = match (gate, updated) {
            (Ok(()), Ok(identity)) => identity,
            (gate, updated) => {
                let gate = gate.err().map(|err| format!("{err:#}"));
                let updated = updated.err().map(|err| format!("{err:#}"));
                return Err(format!(
                    "route gate at line 2531: {gate:?}; update_profile_for_context: {updated:?}"
                ));
            }
        };
        let name = identity.profile.map(|profile| profile.display_name);
        if name.as_deref() != Some("R8c Person") {
            return Err(format!("Profile name after update: {name:?}"));
        }
        let path = home_profile_authority_path(dir, context).unwrap();
        let uri = format!("{root}/.AppData/ElastOS/Profile/profile-authority.json");
        if !path.is_file() || Some(path) != rooted_localhost_fs_path(dir, &uri) {
            return Err(format!("Profile bytes are not at {uri}"));
        }
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    #[ignore = "R8c: refused for a parent-signed device on a child Runtime"]
    fn r8c_child_profile_update_passes_the_passkey_gate_and_writes_under_the_parent_root() {
        let dir = tempfile::tempdir().unwrap();
        let (context, parent_root, _, _) =
            verified_parent_device_context(dir.path(), PEOPLE_CAPSULE_ID);
        assert_eq!(update(dir.path(), &context, &parent_root), Ok(()));
        let roots = std::fs::read_dir(dir.path().join("Users")).unwrap().count();
        assert_eq!(roots, 1, "only the parent root holds files");
    }

    #[cfg(unix)]
    #[test]
    fn r8c_control_profile_update_writes_under_the_stored_persons_root() {
        let dir = tempfile::tempdir().unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        elastos_identity::load_or_create_did(dir.path()).unwrap();
        let now = now_ts();
        let binding = ProofBinding::passkey_webauthn(PasskeyWebAuthnBinding {
            credential_id: "r8c-control".to_string(),
            public_key: "r8c-control-public-key".to_string(),
            sign_count: 1,
            user_verified: true,
            origin: "https://elastos.elacitylabs.com".to_string(),
            rp_id: "elastos.elacitylabs.com".to_string(),
            created_at: now,
            last_used_at: now,
            revoked_at: None,
        });
        let record = crate::auth::upsert_principal_for_binding_as_role_named(
            dir.path(),
            binding,
            "person:local:r8c-control".to_string(),
            crate::auth::RuntimePrincipalRole::Admin,
            Some("Stored Person"),
            now,
        )
        .unwrap();
        crate::auth::store_test_principal_root_protection(dir.path(), &record.principal_id);
        let context = stored_passkey_principal_context(dir.path(), &record).unwrap();
        assert_eq!(update(dir.path(), &context, &record.localhost_root), Ok(()));
        let roots = std::fs::read_dir(dir.path().join("Users")).unwrap().count();
        assert_eq!(roots, 1, "only the stored person's root holds files");
    }
}

/// R8d evidence rows for Home saves and Profile update, for a parent passkey
/// person on a child Runtime. Each save row calls a private function that the
/// route uses, from the context of the person's verified launch token, then
/// records the result, the whole child data directory and whether the file's
/// bytes are the input. The route's own steps before that call do not run.
///
/// The Profile row: `people_profile_update` (line 2521) first calls
/// `require_profile_authority_passkey_binding` with its own data directory
/// (line 2532). For this person it returns there with 403 (line 2538) and
/// never reaches the private `update_profile_for_context` (line 8608). The
/// row calls the gate, the route, and then the private function directly.
/// Its control is the R8c control row above.
#[cfg(test)]
mod r8d_passkey_rows {
    #[cfg(unix)]
    use super::super::gateway_tests::r8d_passkey_rows::{
        kept_elsewhere_refusal, passkey_person, refusal, KEPT_ELSEWHERE, PERSON, ROOT,
    };
    #[cfg(unix)]
    use super::*;
    #[cfg(unix)]
    use crate::collaboration_profile_authority as authority;

    #[cfg(unix)]
    #[tokio::test(flavor = "current_thread")]
    async fn r8d_child_profile_update_is_refused_for_the_passkey_person() {
        // F1, whether a second Runtime accepts Profile setup, is the change expected to flip this row.
        let person = passkey_person(PEOPLE_CAPSULE_ID);
        let child = person.child.path();
        let proof = person.ctx.proof_binding_id();
        // The token carries the passkey proof binding. The gate looks that
        // binding up in the auth state of the data directory it is handed,
        // which is the child's own, and the child stores no such binding.
        let gate = authority::require_profile_authority_passkey_binding(
            child,
            &home_browser_principal_id(&person.ctx),
            proof,
        );
        assert_eq!(refusal(gate).as_deref(), Some("proof binding not found"));
        // The route itself, with a token the child's own key signed (see
        // `route_headers`). It stops at the gate.
        let request: PeopleProfileUpdateRequest =
            serde_json::from_value(serde_json::json!({"display_name": "R8d Person"})).unwrap();
        let answer = people_profile_update(
            State(person.child_state()),
            person.route_headers(PEOPLE_CAPSULE_ID),
            Json(request),
        )
        .await;
        assert_eq!(answer.status(), StatusCode::FORBIDDEN);
        let body = axum::body::to_bytes(answer.into_body(), usize::MAX)
            .await
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&body), "proof binding not found");
        // Not reached by the route for this person. Called directly, the
        // private update refuses at its own call of the same gate
        // (collaboration_profile_authority.rs:316).
        let updated = update_profile_for_context(child, &person.ctx, "R8d Person");
        assert_eq!(refusal(updated).as_deref(), Some("proof binding not found"));
        // The same gate, handed the parent's data directory, accepts them.
        let parent = person.parent.path();
        let on_parent = authority::require_profile_authority_passkey_binding(parent, PERSON, proof);
        assert_eq!(refusal(on_parent), None);
        // The child holds what it held before and the parent's Profile is as
        // it was.
        person.assert_child_holds_only(&[]);
        let kept = authority::load_profile_authority(parent, PERSON, ROOT).unwrap();
        let name = kept.map(|profile| profile.document().display_name.clone());
        assert_eq!(name.as_deref(), Some("Parent Person"));
    }

    /// Entry: `home_save_background_image` with the name
    /// `background-image.png`. The child holds no protection for this
    /// person's root, so the save is refused and creates nothing.
    #[cfg(unix)]
    #[test]
    fn r8d_child_background_image_save_for_the_passkey_person() {
        let person = passkey_person(SYSTEM_CAPSULE_ID);
        let child = person.child.path();
        let error = home_save_background_image(
            child,
            &person.ctx,
            "background-image.png",
            b"r8d child background image".to_vec(),
        )
        .expect_err("the child holds no protection for this person");
        assert_eq!(
            kept_elsewhere_refusal(&error).as_deref(),
            Some(KEPT_ELSEWHERE)
        );
        person.assert_child_holds_only(&[]);
    }

    /// Entry: `home_save_background_overlay` with opacity 0.4, which is not
    /// the default. The child holds no protection for this person's root, so
    /// the save is refused and creates nothing.
    #[cfg(unix)]
    #[test]
    fn r8d_child_background_overlay_save_for_the_passkey_person() {
        let person = passkey_person(SYSTEM_CAPSULE_ID);
        let child = person.child.path();
        let error = home_save_background_overlay(child, &person.ctx, true, 0.4)
            .expect_err("the child holds no protection for this person");
        assert_eq!(
            kept_elsewhere_refusal(&error).as_deref(),
            Some(KEPT_ELSEWHERE)
        );
        person.assert_child_holds_only(&[]);
    }

    /// A later image upload is refused the same way as the first, and the
    /// child creates nothing.
    #[cfg(unix)]
    #[test]
    fn r8d_child_background_image_replace_for_the_passkey_person() {
        let person = passkey_person(SYSTEM_CAPSULE_ID);
        let child = person.child.path();
        for file_name in ["background-image.png", "background-image.jpg"] {
            let error =
                home_save_background_image(child, &person.ctx, file_name, b"r8d image".to_vec())
                    .expect_err("the child holds no protection for this person");
            assert_eq!(
                kept_elsewhere_refusal(&error).as_deref(),
                Some(KEPT_ELSEWHERE)
            );
        }
        person.assert_child_holds_only(&[]);
    }

    /// Entry: `home_save_background_image` with a second name, on a child
    /// that already holds an image saved before the held-root rule. The save
    /// is refused before any image is removed, so the seeded image stays in
    /// place byte for byte.
    #[cfg(unix)]
    #[test]
    fn r8d_child_refused_background_image_save_keeps_the_seeded_image() {
        let person = passkey_person(SYSTEM_CAPSULE_ID);
        let child = person.child.path();
        let seeded = home_appearance_path(child, &person.ctx, "background-image.png").unwrap();
        std::fs::create_dir_all(seeded.parent().unwrap()).unwrap();
        std::fs::write(&seeded, b"seeded child image").unwrap();
        let error = home_save_background_image(
            child,
            &person.ctx,
            "background-image.jpg",
            b"r8d image".to_vec(),
        )
        .expect_err("the child holds no protection for this person");
        assert_eq!(
            kept_elsewhere_refusal(&error).as_deref(),
            Some(KEPT_ELSEWHERE)
        );
        assert_eq!(std::fs::read(&seeded).unwrap(), b"seeded child image");
        let relative = seeded
            .strip_prefix(child)
            .unwrap()
            .to_string_lossy()
            .into_owned();
        person.assert_child_holds_only(&[relative.as_str()]);
    }

    /// Entry: `home_save_appearance_preferences` with one field set. The
    /// child holds no protection for this person's root, so the save is
    /// refused and creates nothing.
    #[cfg(unix)]
    #[test]
    fn r8d_child_appearance_preferences_save_for_the_passkey_person() {
        let person = passkey_person(HOME_CAPSULE_ID);
        let child = person.child.path();
        let update: HomeAppearancePreferencesUpdate =
            serde_json::from_value(serde_json::json!({"sounds": true})).unwrap();
        let error = home_save_appearance_preferences(child, &person.ctx, update)
            .expect_err("the child holds no protection for this person");
        assert_eq!(
            kept_elsewhere_refusal(&error).as_deref(),
            Some(KEPT_ELSEWHERE)
        );
        person.assert_child_holds_only(&[]);
    }

    /// Entry: `home_save_browser_state` with an empty update. The child
    /// holds no protection for this person's root, so the save is refused
    /// and creates nothing.
    #[cfg(unix)]
    #[test]
    fn r8d_child_browser_state_save_for_the_passkey_person() {
        let person = passkey_person(HOME_CAPSULE_ID);
        let child = person.child.path();
        let update: HomeBrowserStateUpdate = serde_json::from_value(serde_json::json!({})).unwrap();
        let error = home_save_browser_state(child, &person.ctx, update)
            .expect_err("the child holds no protection for this person");
        assert_eq!(
            kept_elsewhere_refusal(&error).as_deref(),
            Some(KEPT_ELSEWHERE)
        );
        person.assert_child_holds_only(&[]);
    }

    /// Entry: the active-shell update route with the Home GUI shell. The
    /// child lists that shell from an installed capsule fixture, so the save
    /// reaches the held-root write. The child holds no protection for this
    /// person's root, so the route answers 403 with the bare refusal text and
    /// creates no state file or Home folder.
    #[cfg(unix)]
    #[tokio::test(flavor = "current_thread")]
    async fn r8d_child_active_shell_save_is_refused_for_the_passkey_person() {
        let person = passkey_person(HOME_GUI_SHELL_ID);
        let child = person.child.path();
        let capsule_dir = child.join("capsules/home-gui");
        std::fs::create_dir_all(capsule_dir.join("browser")).unwrap();
        std::fs::write(
            capsule_dir.join("capsule.json"),
            include_str!("../../../../../capsules/home-gui/capsule.json"),
        )
        .unwrap();
        std::fs::write(capsule_dir.join("browser/index.html"), "Home fixture").unwrap();
        std::fs::write(
            child.join("components.json"),
            serde_json::to_vec(&serde_json::json!({"external": {
                "home-gui": {"install_path": "capsules/home-gui", "platforms": {}}
            }, "capsules": {}, "profiles": {}}))
            .unwrap(),
        )
        .unwrap();
        let request: HomeActiveShellUpdate =
            serde_json::from_value(serde_json::json!({"active": HOME_GUI_SHELL_ID})).unwrap();
        let answer = home_active_shell_update(
            State(person.child_state()),
            person.route_headers(HOME_GUI_SHELL_ID),
            Json(request),
        )
        .await;
        assert_eq!(answer.status(), StatusCode::FORBIDDEN);
        let body = axum::body::to_bytes(answer.into_body(), usize::MAX)
            .await
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&body), KEPT_ELSEWHERE);
        person.assert_child_holds_only(&[
            "capsules/home-gui/browser/index.html",
            "capsules/home-gui/capsule.json",
            "components.json",
        ]);
    }

    /// Entry: `home_save_services_selection_state` with the person's default
    /// state. This row calls the storage function directly; the route
    /// `services_offer_update` calls it after it reads the Home state, checks
    /// the offer and builds the state, and those steps do not run here. The
    /// child holds no protection for this person's root, so the save is
    /// refused and creates nothing.
    /// `home_state_write_error` puts the file's path on top of the refusal,
    /// so the row reads through that context.
    #[cfg(unix)]
    #[test]
    fn r8d_child_services_selection_save_for_the_passkey_person() {
        let person = passkey_person(SERVICES_CAPSULE_ID);
        let child = person.child.path();
        let state = home_services_default_selection_state(&person.ctx);
        let error = home_save_services_selection_state(child, &person.ctx, &state)
            .expect_err("the child holds no protection for this person");
        assert_eq!(
            kept_elsewhere_refusal(&error).as_deref(),
            Some(KEPT_ELSEWHERE)
        );
        person.assert_child_holds_only(&[]);
    }

    /// Entry: `home_save_services_requests_state` with the person's default
    /// state. This row calls the storage function directly. By reading, no
    /// route reaches this save for this person on a child today:
    /// `home_services_sync_access_requests` returns with no known peer before
    /// its save, and `home_services_record_access_decision` returns "service
    /// request not found" before its save. The child holds no protection for
    /// this person's root, so the save is refused and creates nothing.
    #[cfg(unix)]
    #[test]
    fn r8d_child_services_requests_save_for_the_passkey_person() {
        let person = passkey_person(SERVICES_CAPSULE_ID);
        let child = person.child.path();
        let state = home_services_default_requests_state(&person.ctx);
        let error = home_save_services_requests_state(child, &person.ctx, &state)
            .expect_err("the child holds no protection for this person");
        assert_eq!(
            kept_elsewhere_refusal(&error).as_deref(),
            Some(KEPT_ELSEWHERE)
        );
        person.assert_child_holds_only(&[]);
    }
}

#[cfg(test)]
mod services_private_ticket_tests {
    use super::{
        services_attach_peer_runtime_blocking, services_request_attached_capability_blocking,
    };
    use crate::api::handlers::provider::{provider_proxy, ProviderProxyState};
    use elastos_runtime::provider::{
        Provider, ProviderError, ProviderRegistry, ResourceRequest, ResourceResponse,
    };
    use elastos_runtime::session::{Session, SessionType};

    struct ServicesCarrier {
        requests: std::sync::Arc<tokio::sync::Mutex<Vec<serde_json::Value>>>,
    }

    #[async_trait::async_trait]
    impl Provider for ServicesCarrier {
        async fn handle(
            &self,
            _request: ResourceRequest,
        ) -> Result<ResourceResponse, ProviderError> {
            Err(ProviderError::Provider(
                "services test carrier accepts raw requests only".into(),
            ))
        }

        fn schemes(&self) -> Vec<&'static str> {
            vec!["peer"]
        }

        fn name(&self) -> &'static str {
            "services-test-carrier"
        }

        async fn send_raw(
            &self,
            request: &serde_json::Value,
        ) -> Result<serde_json::Value, ProviderError> {
            self.requests.lock().await.push(request.clone());
            Ok(serde_json::json!({
                "status": "ok",
                "data": {
                    "ticket": "private-services-ticket",
                    "node_id": "private-services-node"
                }
            }))
        }
    }

    /// When nobody answers in time, or Home locks, the question is taken back.
    #[tokio::test]
    async fn services_take_their_question_back_when_they_stop_waiting() {
        use axum::routing::{get, post};
        let (heard, mut taken_back) = tokio::sync::mpsc::unbounded_channel();
        let pending =
            || async { axum::Json(serde_json::json!({"status": "pending", "request_id": "r-1"})) };
        let cancel = move |axum::extract::Path(id): axum::extract::Path<String>| async move {
            heard.send(id).unwrap();
        };
        let locked = || async { (axum::http::StatusCode::LOCKED, "Home is locked") };
        for status in [get(pending), get(locked)] {
            let app = axum::Router::new()
                .route("/api/capability/request", post(pending))
                .route("/api/capability/request/:id", status.delete(cancel.clone()));
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let api = format!("http://{}", listener.local_addr().unwrap());
            let server = tokio::spawn(async move { axum::serve(listener, app).await });
            let granted = tokio::task::spawn_blocking(move || {
                let client = reqwest::blocking::Client::new();
                services_request_attached_capability_blocking(
                    &client,
                    &api,
                    "client",
                    "elastos://peer/*",
                    "execute",
                )
            });
            assert_eq!(granted.await.unwrap(), None);
            assert_eq!(taken_back.try_recv().unwrap(), "r-1");
            server.abort();
        }
    }

    #[tokio::test]
    async fn services_attach_checks_a_bounded_local_ticket_and_keeps_the_peer_id() {
        let requests = std::sync::Arc::new(tokio::sync::Mutex::new(Vec::new()));
        let registry = std::sync::Arc::new(ProviderRegistry::new());
        registry
            .register_sub_provider(
                "peer",
                std::sync::Arc::new(ServicesCarrier {
                    requests: requests.clone(),
                }),
            )
            .await
            .unwrap();
        let proxy = axum::Router::new()
            .route(
                "/api/provider/:scheme/:op",
                axum::routing::post(provider_proxy),
            )
            .layer(axum::middleware::from_fn(
                |mut request: axum::extract::Request, next: axum::middleware::Next| async move {
                    let shell = request
                        .headers()
                        .get(axum::http::header::AUTHORIZATION)
                        .and_then(|value| value.to_str().ok())
                        == Some("Bearer shell-services");
                    let kind = if shell {
                        SessionType::Shell
                    } else {
                        SessionType::Capsule
                    };
                    request.extensions_mut().insert(Session::new(kind, None));
                    next.run(request).await
                },
            ))
            .with_state(ProviderProxyState {
                data_dir: std::path::PathBuf::new(),
                registry,
                capability_manager: None,
            });
        let app = axum::Router::new()
            .route(
                "/api/auth/attach",
                axum::routing::post(
                    |axum::Json(body): axum::Json<serde_json::Value>| async move {
                        let scope = body
                            .get("scope")
                            .and_then(|value| value.as_str())
                            .unwrap_or("client");
                        if body.get("secret").and_then(|value| value.as_str())
                            != Some("services-secret")
                        {
                            return (
                                axum::http::StatusCode::FORBIDDEN,
                                axum::Json(serde_json::json!({"error": "bad attach secret"})),
                            );
                        }
                        (
                            axum::http::StatusCode::OK,
                            axum::Json(serde_json::json!({"token": format!("{scope}-services")})),
                        )
                    },
                ),
            )
            .route(
                "/api/capability/request",
                axum::routing::post(|| async {
                    axum::Json(serde_json::json!({"token": "services-cap"}))
                }),
            )
            .merge(proxy);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let api_url = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await });
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("home-runtime-coords.json"),
            serde_json::to_vec(&serde_json::json!({
                "api_url": api_url,
                "attach_secret": "services-secret"
            }))
            .unwrap(),
        )
        .unwrap();
        let path = dir.path().to_path_buf();
        let runtime = tokio::task::spawn_blocking(move || {
            services_attach_peer_runtime_blocking(&path, None).expect("services attach")
        })
        .await
        .expect("services attach task");
        server.abort();
        assert_eq!(runtime.peer_id, "private-services-node");
        // The local node must still return a bounded ticket and a node id.
        // Services keeps the node id. The ticket is not stored on this runtime.
        let seen = requests.lock().await.clone();
        assert_eq!(seen, vec![serde_json::json!({"op": "get_ticket"})]);
    }
}

#[cfg(test)]
mod service_decision_ticket_tests {
    use super::*;

    fn record(peer: &str) -> HomeServicesRemoteOfferRequestRecord {
        HomeServicesRemoteOfferRequestRecord {
            request_id: "request-ticket-refusal".into(),
            service_display_name: "Shared".into(),
            target_peer_id: peer.into(),
            ..HomeServicesRemoteOfferRequestRecord::default()
        }
    }

    fn context() -> HomeLaunchTokenContext {
        HomeLaunchTokenContext::for_test(
            "person:local:alice",
            "session",
            None,
            "launch",
            crate::auth::PrincipalKind::Human,
        )
    }

    #[test]
    fn a_legacy_service_decision_ticket_is_refused() {
        let peer = iroh::SecretKey::from_bytes(&[0x44; 32])
            .public()
            .to_string();
        let now = now_ts();
        let context = context();
        let record = record(&peer);
        let expiry = now + 120;
        let exit_id = home_services_remote_exit_grant_id(&record.request_id);
        let engine_id = crate::carrier::engine_grant_id(&record.request_id);
        let model_id = model_grant_id(&record.request_id);
        let engine_ops = crate::carrier::browser_engine_binding::operations(None);
        for ticket in [serde_json::json!("legacy-ticket"), serde_json::json!(null)] {
            let mut exit = serde_json::json!({
                "schema": "elastos.service.remote-exit-grant/v1",
                "peer_did": peer,
                "grant_id": exit_id,
                "expires_at": expiry,
                "max_active_streams": 4,
                "max_active_streams_per_principal": 2,
            });
            exit["connect_ticket"] = ticket.clone();
            let err = home_services_remote_exit_grant(
                &Default::default(),
                &context,
                &record,
                &serde_json::json!({"created_at": now, "remote_exit_grant": exit}),
            )
            .expect_err("a ticket on an Exit decision is refused");
            assert!(
                err.to_string().contains("must not carry a Carrier ticket"),
                "{err}"
            );

            let mut engine = serde_json::json!({
                "schema": "elastos.service.remote-engine-grant/v1",
                "peer_did": peer,
                "grant_id": engine_id,
                "expires_at": expiry,
                "operations": engine_ops.clone(),
            });
            engine["connect_ticket"] = ticket.clone();
            let err = home_services_remote_engine_grant(
                &context,
                &record,
                &serde_json::json!({"created_at": now, "remote_engine_grant": engine}),
            )
            .expect_err("a ticket on an Engine decision is refused");
            assert!(
                err.to_string().contains("must not carry a Carrier ticket"),
                "{err}"
            );

            let mut model = serde_json::json!({
                "schema": MODEL_GRANT_SCHEMA,
                "peer_did": peer,
                "grant_id": model_id,
                "expires_at": expiry,
                "operations": MODEL_OPERATIONS,
                "offer_ids": ["qwen-local"],
                "offer_revision": format!("sha256:{}", "ab".repeat(32)),
            });
            model["connect_ticket"] = ticket;
            let err = home_services_remote_model_grant(
                &context,
                &record,
                &serde_json::json!({"created_at": now, "remote_model_grant": model}),
            )
            .expect_err("a ticket on a model decision is refused");
            assert!(
                err.to_string().contains("must not carry a Carrier ticket"),
                "{err}"
            );
        }

        let exit = home_services_remote_exit_grant(
            &Default::default(),
            &context,
            &record,
            &serde_json::json!({"created_at": now, "remote_exit_grant": {
                "schema": "elastos.service.remote-exit-grant/v1",
                "peer_did": peer,
                "grant_id": exit_id,
                "expires_at": expiry,
                "max_active_streams": 4,
                "max_active_streams_per_principal": 2,
            }}),
        )
        .expect("an Exit decision with no ticket is a grant");
        assert!(exit.get("connect_ticket").is_none(), "{exit}");
        let engine = home_services_remote_engine_grant(
            &context,
            &record,
            &serde_json::json!({"created_at": now, "remote_engine_grant": {
                "schema": "elastos.service.remote-engine-grant/v1",
                "peer_did": peer,
                "grant_id": engine_id,
                "expires_at": expiry,
                "operations": engine_ops.clone(),
            }}),
        )
        .expect("an Engine decision with no ticket is a grant");
        assert!(engine.get("connect_ticket").is_none(), "{engine}");
        let model = home_services_remote_model_grant(
            &context,
            &record,
            &serde_json::json!({"created_at": now, "remote_model_grant": {
                "schema": MODEL_GRANT_SCHEMA,
                "peer_did": peer,
                "grant_id": model_id,
                "expires_at": expiry,
                "operations": MODEL_OPERATIONS,
                "offer_ids": ["qwen-local"],
                "offer_revision": format!("sha256:{}", "ab".repeat(32)),
            }}),
        )
        .expect("a model decision with no ticket is a grant");
        assert!(model.get("connect_ticket").is_none(), "{model}");
    }

    #[test]
    fn an_unbound_exit_service_is_refused() {
        let peer = iroh::SecretKey::from_bytes(&[0x44; 32])
            .public()
            .to_string();
        let now = now_ts();
        let context = context();
        let record = record(&peer);
        let expiry = now + 120;
        let exit_id = home_services_remote_exit_grant_id(&record.request_id);
        let bound = exit_provider::ExitBinding::numbered("01-02").expect("01-02");
        let payload = |service: serde_json::Value| {
            serde_json::json!({
                "created_at": now,
                "remote_exit_grant": {
                    "schema": "elastos.service.remote-exit-grant/v1",
                    "peer_did": peer,
                    "grant_id": exit_id,
                    "expires_at": expiry,
                    "max_active_streams": 4,
                    "max_active_streams_per_principal": 2,
                    "carrier_service": service,
                }
            })
        };
        let numbered = "elastos://exit:01-02/open_stream";
        let accepted = home_services_remote_exit_grant(
            &bound,
            &context,
            &record,
            &payload(serde_json::json!(numbered)),
        )
        .expect("the bound number is a grant");
        assert_eq!(accepted["carrier_service"], numbered);
        let alias = exit_provider::DEFAULT_REMOTE_CARRIER_EXIT_SERVICE;
        let accepted = home_services_remote_exit_grant(
            &bound,
            &context,
            &record,
            &payload(serde_json::json!(alias)),
        )
        .expect("the wire alias stays accepted");
        assert_eq!(accepted["carrier_service"], alias);

        let unbound = exit_provider::ExitBinding::default();
        for (binding, service, label) in [
            (
                &bound,
                serde_json::json!("elastos://exit:99-99/open_stream"),
                "wrong number",
            ),
            (
                &unbound,
                serde_json::json!("elastos://exit:01-02/open_stream"),
                "unbound Home",
            ),
            (
                &bound,
                serde_json::json!("elastos://peer/browser-exit"),
                "stored peer approval uri",
            ),
            (&bound, serde_json::json!(99), "non-string"),
        ] {
            let err =
                home_services_remote_exit_grant(binding, &context, &record, &payload(service))
                    .expect_err(label);
            assert!(
                err.to_string().contains("unbound service"),
                "{label}: {err}"
            );
        }
    }
}

#[cfg(test)]
mod home_frame_binding_tests {
    use super::{home_frame_binding_refusal, HomeLaunchTokenContext};
    #[cfg(unix)]
    use axum::http::StatusCode;

    #[cfg(unix)]
    fn guest_token(data: &std::path::Path) -> String {
        use super::super::*;
        use elastos_runtime::auth::AuthSessionGrantV1;

        let guest = crate::auth::store_test_human_principal(data, "person:guest");
        assert_eq!(guest.role, crate::auth::RuntimePrincipalRole::Guest);
        let now = crate::auth::now_ts();
        let grant = AuthSessionGrantV1 {
            schema: AuthSessionGrantV1::SCHEMA.into(),
            grant_id: "grant:guest".into(),
            session_id: "auth:guest".into(),
            principal_did: None,
            principal_id: guest.principal_id,
            proof_binding_id: guest.proof_binding_id,
            issued_at: now,
            expires_at: now + 600,
            apps: vec![HOME_CAPSULE_ID.into()],
        };
        crate::auth::store_session_grant(data, grant.clone()).unwrap();
        issue_home_launch_token_for_auth_grant(data, HOME_CAPSULE_ID, &grant).unwrap()
    }

    #[cfg(unix)]
    async fn assert_guest_inputs(
        data: &std::path::Path,
        token: &str,
        expected: StatusCode,
        reason: &str,
    ) {
        use super::super::*;
        use axum::{body::Body, http::Request};
        use tower::ServiceExt;

        let state = gateway_tests::cs_child_saves::ParentPerson::state_on(data);
        let origin = "http://localhost:61180";
        let app = gateway_router_with_api_url(state, origin.into());
        for (kind, body) in crate::api::routes::tests::PEOPLE_INPUTS {
            let request = Request::post(format!("/api/apps/home/frame/{kind}"))
                .header("host", "localhost:61180")
                .header("origin", origin)
                .header("sec-fetch-site", "same-origin")
                .header("referer", format!("{origin}/home/"))
                .header("x-elastos-home-token", token)
                .header("content-type", "application/json")
                .body(Body::from(body))
                .unwrap();
            let response = app.clone().oneshot(request).await.unwrap();
            let status = response.status();
            let body = axum::body::to_bytes(response.into_body(), 512)
                .await
                .unwrap();
            assert_eq!(status, expected, "{kind}: {body:?}");
            assert_eq!(body, reason, "{kind}");
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn people_guest_input_reaches_the_runtime_boundary() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path();
        assert_guest_inputs(
            data,
            &guest_token(data),
            StatusCode::SERVICE_UNAVAILABLE,
            "the app Runtime is unavailable",
        )
        .await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn people_guest_input_refuses_missing_and_mismatched_bindings() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path();
        let token = guest_token(data);
        let refused = |reason| assert_guest_inputs(data, &token, StatusCode::FORBIDDEN, reason);

        // Keep the issued grant active while its binding changes hands.
        let mut binding = "test-binding:replacement".to_string();
        crate::auth::mutate_auth_state_for_test(data, |state| {
            std::mem::swap(&mut state.principals[0].proof_binding_id, &mut binding);
        });
        refused("unreadable proof binding").await;

        let other = crate::auth::store_test_human_principal(data, "person:other");
        crate::auth::mutate_auth_state_for_test(data, |state| {
            let record = state
                .principals
                .iter_mut()
                .find(|p| p.principal_id == other.principal_id)
                .unwrap();
            record.proof_binding_id = binding;
        });
        refused("mismatched proof binding").await;
    }

    #[test]
    fn a_principal_load_error_fails_closed_and_an_unbound_owner_is_admitted() {
        let dir = tempfile::tempdir().unwrap();
        let missing = HomeLaunchTokenContext::for_test(
            "owner",
            "session",
            Some("missing-binding".to_string()),
            "grant",
            crate::auth::PrincipalKind::Human,
        );
        assert_eq!(
            home_frame_binding_refusal(dir.path(), &missing),
            Some("unreadable proof binding")
        );
        let unbound = HomeLaunchTokenContext::for_test(
            "owner",
            "session",
            None,
            "grant",
            crate::auth::PrincipalKind::Human,
        );
        assert_eq!(home_frame_binding_refusal(dir.path(), &unbound), None);
    }
}

#[cfg(test)]
#[path = "gateway_tests/cs_child_saves/home_rows.rs"]
mod cs_rows;
