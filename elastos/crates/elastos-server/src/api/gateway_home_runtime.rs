use super::*;
use crate::runtime::LaunchSelector;

const HOME_LAUNCH_ALIASES: &[(&str, &str)] = &[("home-agent", "assistant")];

fn home_launch_manifest_name(target: &str) -> &str {
    HOME_LAUNCH_ALIASES
        .iter()
        .find_map(|(alias, name)| (*alias == target).then_some(*name))
        .unwrap_or(target)
}

/// Home launch migrates the legacy Services peer-contacts object before it
/// serves the target. A person whose stored record is kept on another Runtime
/// reaches that write with no protection here, so the migration refuses and
/// the launch continues with the legacy file in place. Every other migration
/// error still fails the launch.
fn migrate_legacy_services_peer_contacts_for_launch(
    data_dir: &std::path::Path,
    context: &HomeLaunchTokenContext,
) -> anyhow::Result<()> {
    match super::gateway_home_system::migrate_legacy_services_peer_contacts(data_dir, context) {
        Ok(()) => Ok(()),
        Err(err)
            if err
                .chain()
                .any(|cause| cause.is::<crate::auth::ProtectedRecordKeptElsewhere>()) =>
        {
            tracing::warn!(
                error = %err,
                "Home launch skipped the legacy Services peer contacts migration"
            );
            Ok(())
        }
        Err(err) => Err(err),
    }
}

fn home_projection_token_error(err: anyhow::Error) -> (StatusCode, Json<serde_json::Value>) {
    if gateway_home_token::home_launch_token_needs_reopen(&err) {
        (
            StatusCode::UNAUTHORIZED,
            Json(serde_json::json!({ "error": "invalid or expired session" })),
        )
    } else {
        gateway_internal_error(err)
    }
}

fn home_launch_package_refusal(error: String) -> (StatusCode, Json<serde_json::Value>) {
    (
        StatusCode::CONFLICT,
        Json(serde_json::json!({
            "code": "launch_package_refused",
            "error": error,
        })),
    )
}

// GUI 315 s > Home 300 s > POST until second 299. Startup, health
// (2 s each) and attach (5 s) spend the same Home budget. Runtime's
// 30 s compiler-slot wait does not bound compilation or registration.
// A paid app's rights check spends it too, and its check while it runs may
// take as long: no step of a launch has a shorter limit of its own.
pub(crate) const HOME_LAUNCH_LIMIT: Duration = Duration::from_secs(300);
const HOME_REPLY_MARGIN: Duration = Duration::from_secs(1);
const RUNTIME_ATTACH_LIMIT: Duration = Duration::from_secs(5);

struct HomeLaunchBudget {
    deadline: tokio::time::Instant,
    dispatched: std::cell::Cell<bool>,
}
tokio::task_local! { static HOME_BUDGET: HomeLaunchBudget; }

pub(in crate::api) type HomeLaunchAnswer<T> = Result<T, (StatusCode, Json<serde_json::Value>)>;
type HomeLaunchResult = HomeLaunchAnswer<Json<HomeLaunchResponse>>;

pub(super) async fn home_launch(
    state: State<GatewayState>,
    headers: HeaderMap,
    req: Json<HomeLaunchRequest>,
    platform: &str,
) -> HomeLaunchResult {
    finish_home_launch(launch_home_app(state, headers, req, platform)).await
}

pub(in crate::api) async fn finish_home_launch<T>(
    launch: impl std::future::Future<Output = HomeLaunchAnswer<T>>,
) -> HomeLaunchAnswer<T> {
    run_home_launch_budget(launch).await.map_err(launch_json)?
}

fn launch_json(
    (status, code, error): (StatusCode, &'static str, String),
) -> (StatusCode, Json<serde_json::Value>) {
    let body = serde_json::json!({ "code": code, "error": error });
    (status, Json(body))
}

/// Runtime may have opened the app: neither a success nor a failure.
pub(in crate::api) fn launch_unconfirmed() -> (StatusCode, Json<serde_json::Value>) {
    launch_json(home_launch_unconfirmed())
}

pub(super) fn home_launch_not_sent() -> (StatusCode, &'static str, String) {
    (
        StatusCode::SERVICE_UNAVAILABLE,
        "runtime_launch_deadline",
        "The app did not start. Home ran out of time before it could send the request. Try again."
            .into(),
    )
}

pub(super) fn home_launch_unconfirmed() -> (StatusCode, &'static str, String) {
    (
        StatusCode::GATEWAY_TIMEOUT,
        "launch_unconfirmed",
        "Home could not confirm that the app opened.".into(),
    )
}

pub(in crate::api) fn mark_home_launch_dispatched() {
    let _ = HOME_BUDGET.try_with(|budget| budget.dispatched.set(true));
}

/// Home 300 s budget. Nested POST waits remaining time minus 1 s.
/// Catalog launch uses the same budget so its POST cannot outlive Home.
pub(super) async fn run_home_launch_budget<F, T>(
    launch: F,
) -> Result<T, (StatusCode, &'static str, String)>
where
    F: std::future::Future<Output = T>,
{
    if HOME_BUDGET.try_with(|_| ()).is_ok() {
        return Ok(launch.await);
    }
    let start = tokio::time::Instant::now();
    let deadline = start + HOME_LAUNCH_LIMIT;
    let budget = HomeLaunchBudget {
        deadline,
        dispatched: std::cell::Cell::new(false),
    };
    HOME_BUDGET
        .scope(budget, async {
            tokio::time::timeout_at(deadline, launch)
                .await
                .map_err(|_| {
                    let dispatched = HOME_BUDGET.with(|budget| budget.dispatched.get());
                    tracing::warn!(
                        elapsed_ms = start.elapsed().as_millis() as u64,
                        limit_s = HOME_LAUNCH_LIMIT.as_secs(),
                        dispatched,
                        "Home launch timed out"
                    );
                    if dispatched {
                        home_launch_unconfirmed()
                    } else {
                        home_launch_not_sent()
                    }
                })
        })
        .await
}

async fn launch_home_app(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Json(mut req): Json<HomeLaunchRequest>,
    platform: &str,
) -> HomeLaunchResult {
    let context =
        gateway_home_token::require_home_page_or_cli_launch_context(&state.data_dir, &headers)
            .map_err(|err| {
                (
                    StatusCode::FORBIDDEN,
                    Json(serde_json::json!({ "error": err.to_string() })),
                )
            })?;

    // Old Home bookmarks resolve to an installed manifest name before lookup.
    let target = home_launch_manifest_name(req.target.trim());
    #[cfg(unix)]
    if !is_trusted_home_shell_id(target) && crate::home_key_custody::apps_locked(&state.data_dir) {
        return Err((
            StatusCode::LOCKED,
            Json(serde_json::json!({
                "code":"home_locked", "error":"Unlock Home to open an app."
            })),
        ));
    }
    if target.is_empty() || target == HOME_CAPSULE_ID {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": "invalid Home target" })),
        ));
    }
    let renewed_browser_token = gateway_home_token::renew_browser_launch_for_home(
        &state.data_dir,
        &headers,
        target,
        &context,
    )
    .map_err(|_| {
        (
            StatusCode::FORBIDDEN,
            Json(serde_json::json!({"error":"Home could not renew Browser authority"})),
        )
    })?;

    // Configuration owns connector availability. Refuse a hidden connector
    // before package repair.
    ensure_wallet_connector_configured_async(&state.data_dir, target)
        .await
        .map_err(|_| {
            (
                StatusCode::NOT_FOUND,
                Json(serde_json::json!({ "error": "Home target not found" })),
            )
        })?;

    let document = if target == "documents" {
        req.query
            .get("uri")
            // Every supplied selection must pass document authorization.
            .filter(|uri| !uri.trim().is_empty())
            .map(|uri| {
                crate::documents::authorize_launch_uri(&state.data_dir, context.principal_id(), uri)
            })
            .transpose()
            .map_err(|err| {
                (
                    StatusCode::BAD_REQUEST,
                    Json(serde_json::json!({"error": err.to_string()})),
                )
            })?
    } else {
        None
    };

    // Every check of the installed release comes after this.
    #[cfg(unix)]
    if let Err(error) = crate::runtime_control::wait_for_own_update(&state.data_dir).await {
        return Err(launch_json((
            StatusCode::SERVICE_UNAVAILABLE,
            "home_update_finishing",
            error.to_string(),
        )));
    }

    // An app that runs in the app Runtime needs the running program checked
    // first, every byte of it. That goes on beside the reading of the list and
    // the package check. The manifest here decides only whether to begin early.
    let early = crate::api::capsule_inventory::load_capsule_manifest(
        &state.data_dir.join("capsules").join(target),
        target,
    )
    .is_some_and(|manifest| {
        crate::api::browser_capsules::is_typed_frame_contract(
            manifest.runtime_abi.as_ref(),
            manifest.bus_contract.as_deref(),
            &manifest.wit_interfaces,
        )
    })
    .then(|| crate::binaries::EarlyAdmission::begin(&state.data_dir));
    let read_target = || {
        let data = state.data_dir.clone();
        let target = target.to_string();
        let platform = platform.to_string();
        blocking_capsule_inventory(move || {
            home_launch_target_for_platform(&data, &target, &platform)
        })
    };
    // Reading the list opens every installed app. An installed target is read
    // once, after its package check, which may repair it. Only for one that is
    // not installed does the list say first whether its package is missing.
    let installed_target = state.data_dir.join("capsules").join(target).exists();
    let mut active_cid = None;
    let mut target_summary = if installed_target {
        None
    } else {
        read_target().await
    };
    if target_summary.is_none() && !installed_target {
        let catalog = capsule_catalog_summary_async(&state.data_dir).await;
        let mut apps = catalog
            .capsules
            .iter()
            .filter(|row| row.active_cid.is_some() && row.name == target);
        if let Some(row) = apps.next() {
            if !row.launchable {
                let closed = row.closed_because();
                let body = if let (Some(code), None) = (closed, apps.next()) {
                    serde_json::json!({"code": code, "error": row.description})
                } else {
                    serde_json::json!({
                        "code": "app_name_conflict",
                        "error": "More than one app has this name."
                    })
                };
                return Err((StatusCode::FORBIDDEN, Json(body)));
            }
            active_cid = row.active_cid.clone();
            target_summary = home_targets_from_catalog(&catalog)
                .into_iter()
                .find(|app| app.target == target);
        }
    }
    let mut local_frame = false;
    if active_cid.is_none() && target_summary.is_none() {
        // Missing packages require materialization. Installed capsules retain
        // their launchability decision; signed releases still verify below.
        let checked = ensure_home_target_package(&state.data_dir, target, !installed_target).await;
        if checked.is_ok() || installed_target {
            target_summary = read_target().await;
        }
        if let Err(err) = checked {
            if !runtime_owns_local_frame(target_summary.as_ref(), &err) {
                return Err(home_target_package_error(err));
            }
            local_frame = true;
        }
    }

    let Some(target_summary) = target_summary else {
        return Err((
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "error": "Home target not found" })),
        ));
    };
    #[cfg(unix)]
    if target_summary.attach_kind == "component"
        && target == super::super::opened_archives::ARCHIVE_APP
    {
        open_archive(&state, &context, &mut req.query).await?;
    }
    let input = if target_summary.attach_kind == "component" && is_trusted_home_shell_id(target) {
        // No page can choose these words: Home takes them from its own summary.
        let view = super::gateway_home_system::home_view(&state, &headers).await?;
        HomeLaunchInput::Selector(LaunchSelector::HomeView(Box::new(view)))
    } else if target_summary.attach_kind == "component" && target != "documents" {
        component_input(target, &mut req.query).ok_or_else(|| {
            (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({"error": "invalid launch selector"})),
            )
        })?
    } else {
        HomeLaunchInput::Document(document.as_ref().filter(|_| target == "documents"))
    };
    // Check a signed viewer before minting the launch token for it.
    if let Some(viewer) = target_summary.viewer.clone() {
        let required =
            crate::setup::capsule_component_has_release_identity(&state.data_dir, &viewer);
        ensure_home_target_package(&state.data_dir, &viewer, required)
            .await
            .map_err(home_target_package_error)?;
    }

    // Launch is the authenticated mutation boundary for state that used to
    // be changed by the target's first summary GET. Existing-only Profile
    // registration starts Runtime-owned contact sync without creating
    // identity, Profile, device, or contact state. Inbox launch retains the
    // legacy Services mailbox behavior while keeping Inbox summary pure.
    let data_dir = state.data_dir.clone();
    let launch_context = context.clone();
    let discovery_service = state.collaboration_discovery_service.clone();
    let provider_registry = state.provider_registry.clone();
    let sync_services = target_summary.target == INBOX_CAPSULE_ID;
    let services_sync_error = tokio::task::spawn_blocking(move || {
        migrate_legacy_services_peer_contacts_for_launch(&data_dir, &launch_context)?;
        Ok::<_, anyhow::Error>(sync_services.then(|| {
            super::gateway_home_system::home_services_sync_access_requests(
                &data_dir,
                &launch_context,
                discovery_service.as_ref(),
                provider_registry.as_deref(),
            )
            .err()
            .map(|error| error.to_string())
        }))
    })
    .await
    .map_err(|err| gateway_internal_error(anyhow::anyhow!(err)))?
    .map_err(gateway_internal_error)?
    .flatten();
    if let Some(error) = services_sync_error {
        tracing::warn!(
            error,
            "Inbox launch could not sync Services access requests"
        );
    }
    if let Some(service) = state.collaboration_discovery_service.as_ref() {
        if let Some(authority) = super::gateway_home_system::contact_authority_to_open_home(
            &state.data_dir,
            &context,
            Some(service),
        )
        .map_err(gateway_internal_error)?
        {
            // The app opens also when this Home has no place left for this
            // person's messages. A send or an answer registers again itself,
            // and says so when it cannot.
            if let Err(error) =
                super::gateway_home_system::register_configured_contact_sync_for_context(
                    service,
                    &context,
                    &authority,
                    now_ts(),
                )
            {
                tracing::warn!("Home opens this app without contact sync: {error:#}");
            }
        }
    }

    // An own app of Home may call before its launch is answered. Its calls wait
    // for the record below, also when it runs since an earlier sign-in.
    #[cfg(unix)]
    let _launching = if super::super::home_door::own_app(&target_summary.target).is_some() {
        let home = state.data_dir.clone();
        tokio::task::spawn_blocking(move || super::super::home_door::retire_ended(&home))
            .await
            .map_err(|error| gateway_internal_error(error.into()))?;
        Some(super::super::home_door::launching(&state.data_dir))
    } else {
        None
    };
    let launch = if local_frame {
        // Runtime checks the walked component's signature, requirements and
        // install CID. Its refusal is a failed launch with an empty route.
        launch_runtime_home_target(&state.data_dir, target, &context, input, true, early).await
    } else {
        launch_runtime_backed_home_target(
            &state.data_dir,
            target_summary.target.as_str(),
            &context,
            input,
            active_cid.as_deref(),
            early,
        )
        .await
        .map_err(home_package_error)?
    };
    if let Some(refusal) = launch
        .as_ref()
        .filter(|outcome| outcome.status == "bundle_revoked")
    {
        let body = serde_json::json!({"code":refusal.status,"error":refusal.detail});
        return Err((StatusCode::FORBIDDEN, Json(body)));
    }
    // Only the app of Home's release has this name in Home's own folder, and the
    // launch has just checked those files. An app with the name from anywhere
    // else gets no record, and so neither contacts nor what a person shares.
    #[cfg(unix)]
    if let Some(id) = launch
        .as_ref()
        .filter(|outcome| outcome.status == "launched" && active_cid.is_none() && !local_frame)
        .and_then(|outcome| outcome.capsule_id.as_deref())
    {
        super::super::home_door::record_own_launch(
            &state.data_dir,
            id,
            &target_summary.target,
            &context,
        );
    }
    // Home's page names an app by this opening when a person presses a button.
    #[cfg(unix)]
    if let Some(id) = launch
        .as_ref()
        .filter(|outcome| {
            outcome.status == "launched"
                && target_summary.target == super::super::opened_archives::ARCHIVE_APP
        })
        .and_then(|outcome| outcome.capsule_id.as_deref())
    {
        super::super::home_door::with_archives(&state.data_dir, |archives| archives.runs_as(id));
    }
    let executable_actor = target_summary
        .viewer
        .as_deref()
        .unwrap_or(target_summary.target.as_str());
    let token = match renewed_browser_token {
        Some(token) => token,
        None => issue_home_projection_launch_token_with_context(
            &state.data_dir,
            &target_summary.target,
            executable_actor,
            &context,
        )
        .map_err(home_projection_token_error)?,
    };
    let expires_at = gateway_home_token::require_carried_home_launch_token(
        &state.data_dir,
        &token,
        &[executable_actor],
    )
    .map_err(gateway_internal_error)?
    .expires_at;
    let route = if target_summary.attach_kind == "component" {
        String::new()
    } else {
        let route = append_home_launch_token_to_route(&target_summary.route, &req.query, &token)
            .map_err(gateway_internal_error)?;
        crate::api::browser_capsules::canonical_browser_capsule_route(&route).map_err(|error| {
            (
                StatusCode::MISDIRECTED_REQUEST,
                Json(serde_json::json!({ "error": error })),
            )
        })?
    };
    let opening = launch
        .as_ref()
        .filter(|_| target_summary.attach_kind == "component")
        .and_then(|summary| summary.capsule_id.clone());
    let capsule_id = launch.as_ref().and_then(|summary| {
        let id = summary.capsule_id.as_ref()?;
        let single = target_summary.role == CapsuleRole::Shell
            || target_summary.window_policy == Some(elastos_common::CapsuleWindowPolicy::Single);
        if target_summary.attach_kind == "component"
            && (single || target_summary.target == "documents")
        {
            Some(target_summary.target.clone())
        } else {
            Some(id.clone())
        }
    });

    if let Some(opened) = launch.as_ref().and_then(|app| app.capsule_id.as_deref()) {
        // An app that was updated, or opened too early, is ready next time.
        prepare_home_apps(&state.data_dir, &context, opened);
    }

    Ok(Json(HomeLaunchResponse {
        expires_at,
        target: target_summary.target,
        window_policy: target_summary.window_policy,
        title: target_summary.title,
        route,
        attach_kind: target_summary.attach_kind,
        role: target_summary.role,
        target_kind: target_summary.target_kind,
        viewer: target_summary.viewer,
        viewer_title: target_summary.viewer_title,
        launch_status: launch.as_ref().map(|summary| summary.status.clone()),
        launch_detail: launch.as_ref().and_then(|summary| summary.detail.clone()),
        capsule_id,
        opening,
    }))
}

pub(super) fn append_home_launch_token(
    data_dir: &std::path::Path,
    route: &str,
    selected_resource: &str,
    executable_actor: &str,
    query: &BTreeMap<String, String>,
    context: &HomeLaunchTokenContext,
) -> anyhow::Result<String> {
    if route.is_empty() {
        return Ok(String::new());
    }
    let token = issue_home_projection_launch_token_with_context(
        data_dir,
        selected_resource,
        executable_actor,
        context,
    )?;
    append_home_launch_token_to_route(route, query, &token)
}

fn append_home_launch_token_to_route(
    route: &str,
    query: &BTreeMap<String, String>,
    token: &str,
) -> anyhow::Result<String> {
    let mut serializer = form_urlencoded::Serializer::new(String::new());
    for (key, value) in query {
        let key = key.trim();
        if key.is_empty() || key == "home_token" {
            continue;
        }
        serializer.append_pair(key, value);
    }
    let encoded = serializer.finish();
    let route = if encoded.is_empty() {
        route.to_string()
    } else {
        let separator = if route.contains('?') { '&' } else { '?' };
        format!("{route}{separator}{encoded}")
    };
    let mut fragment = form_urlencoded::Serializer::new(String::new());
    fragment.append_pair("home_token", token);
    Ok(format!("{route}#{}", fragment.finish()))
}

/// Sizes every capsule that declares an icon must ship.
const CAPSULE_ICON_SIZES: [u32; 4] = [32, 64, 128, 256];

/// Turns a manifest's declared icon directory into capsule asset routes.
///
/// The Runtime resolves the routes; it never reads or re-hosts the bytes. A
/// capsule that declares no icon gets an empty list, and the shell draws its
/// own generic glyph instead of guessing at a path.
///
/// The asset route serves paths relative to the entrypoint's directory (for a
/// `browser/index.html` capsule the serving root is `browser/`), while the
/// manifest declares the icon capsule-relative like the entrypoint itself. So
/// the declared directory must sit under the entrypoint's directory, and the
/// route carries the remainder. An icon outside the serving root has no
/// servable route, and pretending otherwise would hand the shell a 404.
pub(in crate::api) fn capsule_icon_variants(
    name: &str,
    entrypoint: &str,
    icon: Option<&str>,
) -> Vec<CapsuleIconVariant> {
    let Some(dir) = icon.map(str::trim).filter(|dir| !dir.is_empty()) else {
        return Vec::new();
    };
    let dir = dir.trim_end_matches('/');
    let entry_dir = match entrypoint.rsplit_once('/') {
        Some((parent, _file)) => parent,
        None => "",
    };
    let served = if entry_dir.is_empty() {
        dir
    } else if let Some(rest) = dir
        .strip_prefix(entry_dir)
        .and_then(|rest| rest.strip_prefix('/'))
    {
        rest
    } else {
        return Vec::new();
    };
    CAPSULE_ICON_SIZES
        .iter()
        .map(|size| CapsuleIconVariant {
            size: *size,
            route: format!("/apps/{name}/{served}/icon-{size}.png"),
        })
        .collect()
}

fn home_attach_kind(typed_frame: bool) -> String {
    if typed_frame { "component" } else { "iframe" }.to_string()
}

pub(super) fn home_targets(data_dir: &std::path::Path) -> Vec<HomeTargetSummary> {
    let catalog = capsule_catalog_summary(data_dir);
    home_targets_from_catalog(&catalog)
}

pub(super) fn home_targets_from_catalog(
    catalog: &CapsuleCatalogResponse,
) -> Vec<HomeTargetSummary> {
    let mut targets = catalog
        .capsules
        .iter()
        .filter(|capsule| capsule.launchable)
        .filter(|capsule| capsule.role != CapsuleRole::Shell)
        .filter(|capsule| is_home_visible_target(&capsule.name))
        .filter_map(|capsule| {
            let typed_frame = crate::api::browser_capsules::is_typed_frame_contract(
                capsule.runtime_abi.as_ref(),
                capsule.bus_contract.as_deref(),
                &capsule.wit_interfaces,
            );
            Some(HomeTargetSummary {
                target: capsule.launch_target.clone()?,
                window_policy: capsule.window_policy,
                title: capsule.title.clone(),
                description: capsule.description.clone(),
                route: capsule.route.clone()?,
                attach_kind: home_attach_kind(typed_frame),
                role: capsule.role.clone(),
                target_kind: if capsule.role == CapsuleRole::Content {
                    HomeTargetKind::Object
                } else {
                    HomeTargetKind::App
                },
                viewer: capsule.viewer.clone(),
                viewer_title: capsule.viewer_title.clone(),
                icon: capsule.icon.clone(),
            })
        })
        .collect::<Vec<_>>();
    targets.sort_by(|left, right| {
        left.title
            .cmp(&right.title)
            .then_with(|| left.target.cmp(&right.target))
    });
    targets
}

pub(super) fn home_launch_targets(data_dir: &std::path::Path) -> Vec<HomeTargetSummary> {
    home_launch_targets_for_platform(data_dir, &crate::setup::detect_platform())
}

#[cfg(all(test, unix))]
static LISTS_MADE: std::sync::Mutex<Vec<std::path::PathBuf>> = std::sync::Mutex::new(Vec::new());

/// How often the whole list of launch targets was put together for this Home.
/// One time may open an app's manifest more than once.
#[cfg(all(test, unix))]
pub(super) fn launch_lists_made(data_dir: &std::path::Path) -> usize {
    let reads = LISTS_MADE.lock().unwrap();
    reads.iter().filter(|home| *home == data_dir).count()
}

fn home_launch_targets_for_platform(
    data_dir: &std::path::Path,
    platform: &str,
) -> Vec<HomeTargetSummary> {
    #[cfg(all(test, unix))]
    LISTS_MADE.lock().unwrap().push(data_dir.to_path_buf());
    let mut targets = home_browser_targets(data_dir, false, platform);
    targets.extend(home_viewer_targets(data_dir));
    targets.sort_by(|left, right| left.title.cmp(&right.title));
    targets
}

pub(super) fn home_launch_target(
    data_dir: &std::path::Path,
    target: &str,
) -> Option<HomeTargetSummary> {
    home_launch_target_for_platform(data_dir, target, &crate::setup::detect_platform())
}

fn home_launch_target_for_platform(
    data_dir: &std::path::Path,
    target: &str,
    platform: &str,
) -> Option<HomeTargetSummary> {
    use crate::api::browser_capsules::{launchable_browser_capsule_for, viewer_bound_capsule_for};
    // The rows that the whole list has for this name, made without the others.
    let app = launchable_browser_capsule_for(data_dir, target, platform);
    app.and_then(|app| browser_target(app, false))
        .or_else(|| viewer_bound_capsule_for(data_dir, target).map(viewer_target))
}

fn home_browser_targets(
    data_dir: &std::path::Path,
    visible_only: bool,
    platform: &str,
) -> Vec<HomeTargetSummary> {
    let mut targets: Vec<_> =
        crate::api::browser_capsules::list_launchable_browser_capsules_for(data_dir, platform)
            .into_iter()
            .filter_map(|app| browser_target(app, visible_only))
            .collect();
    targets.sort_by(|left, right| left.title.cmp(&right.title));
    targets
}

fn browser_target(
    app: crate::api::browser_capsules::LaunchableBrowserCapsule,
    visible_only: bool,
) -> Option<HomeTargetSummary> {
    if app.name == HOME_CAPSULE_ID || app.name == "home-agent" {
        return None;
    }
    if visible_only && (app.role == CapsuleRole::Shell || !is_home_visible_target(&app.name)) {
        return None;
    }
    Some(HomeTargetSummary {
        window_policy: app.window_policy,
        route: if app.typed_frame {
            String::new()
        } else {
            format!("/apps/{}/", app.name)
        },
        title: app_shell_title(&app.name),
        description: app_shell_description(&app.name, app.description),
        icon: capsule_icon_variants(&app.name, &app.entrypoint, app.icon.as_deref()),
        target: app.name,
        attach_kind: home_attach_kind(app.typed_frame),
        role: app.role,
        target_kind: HomeTargetKind::App,
        viewer: None,
        viewer_title: None,
    })
}

fn home_viewer_targets(data_dir: &std::path::Path) -> Vec<HomeTargetSummary> {
    let mut targets = crate::api::browser_capsules::list_all_viewer_bound_capsules(data_dir)
        .into_iter()
        .map(viewer_target)
        .collect::<Vec<_>>();
    targets.sort_by(|left, right| left.title.cmp(&right.title));
    targets
}

fn viewer_target(capsule: crate::api::browser_capsules::ViewerBoundCapsule) -> HomeTargetSummary {
    let viewer_title = app_shell_title(&capsule.viewer);
    let icon = capsule_icon_variants(&capsule.name, &capsule.entrypoint, capsule.icon.as_deref());
    HomeTargetSummary {
        window_policy: capsule.window_policy,
        route: format!("/apps/{}/?capsule={}", capsule.viewer, capsule.name),
        title: viewer_object_shell_title(&capsule.name, capsule.description.as_deref()),
        description: viewer_object_shell_description(
            &capsule.viewer,
            capsule.description.as_deref(),
        ),
        target: capsule.name,
        attach_kind: "iframe".to_string(),
        role: CapsuleRole::Content,
        target_kind: HomeTargetKind::Object,
        // A content capsule may ship its own icon; when it does not, the shell
        // draws the object glyph rather than borrowing the viewer app's
        // identity for a document.
        icon,
        viewer: Some(capsule.viewer),
        viewer_title: Some(viewer_title),
    }
}

/// Targets Home shows in its launcher and on its desktop. Wallet connectors
/// open from Wallet, Archive opens archives from Library, and Sharing opens
/// from System, so they stay launchable but are not listed.
pub(super) fn is_home_visible_target(name: &str) -> bool {
    !matches!(
        name,
        WALLET_METAMASK_CAPSULE_ID
            | WALLET_UNISAT_CAPSULE_ID
            | WALLET_WALLETCONNECT_CAPSULE_ID
            | SHARING_APP
            | "archive-manager"
            | "home-agent"
    )
}

fn load_gateway_device_did(data_dir: &std::path::Path) -> anyhow::Result<Option<String>> {
    crate::collaboration_profile_authority::load_existing_device_did(data_dir)
}

impl HomeIdentitySummary {
    /// The capsule-facing shape: identity facts minus the device identity.
    /// System alone renders the device DID; Home and People have no consumer
    /// for it, so they never receive it.
    pub(super) fn without_device_identity(mut self) -> Self {
        self.device_did = None;
        self
    }
}

pub(super) fn load_gateway_identity_summary_for_context(
    data_dir: &std::path::Path,
    context: &HomeLaunchTokenContext,
) -> anyhow::Result<HomeIdentitySummary> {
    let recovery_readiness =
        super::gateway_home_system::recovery_readiness_for_context(data_dir, context);
    let (profile_readiness, profile) =
        super::gateway_home_system::home_profile_readiness_projection_for_context(
            data_dir, context,
        );
    Ok(HomeIdentitySummary {
        device_did: load_gateway_device_did(data_dir)?,
        profile_readiness: Some(profile_readiness.clone()),
        recovery_readiness: Some(recovery_readiness),
        profile_setup_display_name: if profile_readiness.status == "setup_required" {
            principal_display_name_for_context(data_dir, context)
        } else {
            None
        },
        profile,
    })
}

fn principal_display_name_for_context(
    data_dir: &std::path::Path,
    context: &HomeLaunchTokenContext,
) -> Option<String> {
    let proof_binding_id = context.proof_binding_id()?;
    crate::auth::load_principal_for_proof_binding(data_dir, proof_binding_id)
        .ok()
        .and_then(|principal| {
            let value = principal.display_name.trim();
            if value.is_empty() {
                None
            } else {
                Some(value.to_string())
            }
        })
}

pub(super) fn apply_room_access(
    summary: &mut crate::room_service::RoomSummary,
    access: crate::room_service::LocalRuntimeAccess,
) {
    summary.local_runtime_did = access.runtime_did;
    summary.local_runtime_role = access.member_role;
    summary.browser_access_allowed = access.browser_access_allowed;
    summary.browser_access_block_reason = access.block_reason;
}

pub(super) enum HomeLaunchInput<'a> {
    Document(Option<&'a crate::documents::AuthorizedDocumentLaunch>),
    Selector(LaunchSelector),
}

/// Library names the archive to open. When it is this person's, Home notes
/// that they opened it, which is what lets Archive ask about it.
#[cfg(unix)]
async fn open_archive(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
    query: &mut BTreeMap<String, String>,
) -> Result<(), (StatusCode, Json<serde_json::Value>)> {
    use super::super::{home_door::with_archives, opened_archives};
    let refuse = |code, why: &str| Err((code, Json(serde_json::json!({ "error": why }))));
    // The name and the kind of the file are Library's. Home looks them up.
    for told in ["name", "mime", "contentCid", "archiveSupport"] {
        query.remove(told);
    }
    let object = query.remove("objectUri");
    let named = [query.remove("uri"), object];
    let Some(uri) = named.into_iter().flatten().find(|uri| !uri.is_empty()) else {
        return Ok(());
    };
    if !opened_archives::may_be_opened(&uri) {
        return refuse(StatusCode::BAD_REQUEST, "This archive cannot be opened.");
    }
    let Some(registry) = state.provider_registry.as_ref() else {
        return refuse(StatusCode::SERVICE_UNAVAILABLE, "Library is not available.");
    };
    if let Err(refusal) = opened_archives::is_theirs(&state.data_dir, registry, context, &uri).await
    {
        let why = refusal["message"].as_str().unwrap_or_default();
        return refuse(StatusCode::BAD_REQUEST, why);
    }
    if with_archives(&state.data_dir, |archives| archives.open(context, &uri)).is_none() {
        return refuse(StatusCode::SERVICE_UNAVAILABLE, "Archive is not available.");
    }
    query.insert("archive".into(), uri);
    Ok(())
}

/// The one query key a component app may carry besides `home_origin`.
fn component_selector_key(target: &str) -> Option<&'static str> {
    match target {
        "people" => Some("did"),
        "chat-room" => Some("conversation_id"),
        "inbox" => Some("notification_id"),
        SHARING_APP => Some("view"),
        "archive-manager" => Some("archive"),
        _ => None,
    }
}

/// A component launch accepts `home_origin` and that app's one selector key.
/// Any other query key is refused.
fn component_input(
    target: &str,
    query: &mut BTreeMap<String, String>,
) -> Option<HomeLaunchInput<'static>> {
    query.remove("home_origin");
    if target == SHARING_APP && query.is_empty() {
        // Sharing shows nothing until it knows which page was opened.
        query.insert("view".into(), "mine".into());
    }
    if query.is_empty() {
        return Some(HomeLaunchInput::Document(None));
    }
    let allowed = component_selector_key(target)?;
    if query.len() != 1 || !query.contains_key(allowed) {
        return None;
    }
    serde_json::from_value::<LaunchSelector>(serde_json::json!(query))
        .ok()
        .filter(|selector| selector.valid_for(target))
        .map(HomeLaunchInput::Selector)
}

impl<'a> From<Option<&'a crate::documents::AuthorizedDocumentLaunch>> for HomeLaunchInput<'a> {
    fn from(document: Option<&'a crate::documents::AuthorizedDocumentLaunch>) -> Self {
        Self::Document(document)
    }
}

pub(super) fn runtime_owns_local_frame(
    summary: Option<&HomeTargetSummary>,
    err: &anyhow::Error,
) -> bool {
    let Some(target) = summary else { return false };
    target.attach_kind == "component"
        && target.role == CapsuleRole::App
        && target.viewer.is_none()
        && target.route.is_empty()
        && err
            .downcast_ref::<crate::setup::CapsuleAdmissionRefused>()
            .and_then(|refusal| refusal.0.downcast_ref::<crate::setup::LocalCapsuleOnly>())
            .is_some_and(|local| local.0 == target.target)
}

/// Why an installed app did not start, for Home's page, which has a sentence
/// for each of these causes. Any other stays in the log: it can name a path of
/// this computer.
fn told_start_failure(error: &str) -> &'static str {
    const TOLD: [&str; 7] = [
        "runtime_launch_deadline",
        "runtime_unavailable",
        "runtime_attach_failed",
        "app_worker_unavailable:",
        "app_not_prepared:",
        "app_too_large:",
        "v2 resident cap",
    ];
    let known = TOLD.into_iter().find(|cause| error.contains(cause));
    known.unwrap_or("Runtime could not start this app.")
}

/// The outcome if Home got no Runtime for the app. One that goes on without an
/// answer has a sentence of its own, and Home's page knows it by this status.
fn no_runtime(error: &anyhow::Error, otherwise: &str) -> GatewayRuntimeLaunchOutcome {
    let left = error.downcast_ref::<crate::runtime_control::RuntimeLeftRunning>();
    GatewayRuntimeLaunchOutcome {
        status: left.map_or("failed", |_| "runtime_left_running").into(),
        capsule_id: None,
        detail: Some(left.map_or_else(|| otherwise.into(), ToString::to_string)),
    }
}

pub(super) async fn launch_runtime_backed_home_target<'a>(
    data_dir: &FsPath,
    target: &str,
    context: &HomeLaunchTokenContext,
    input: impl Into<HomeLaunchInput<'a>>,
    active_cid: Option<&str>,
    early: Option<crate::binaries::EarlyAdmission>,
) -> anyhow::Result<Option<GatewayRuntimeLaunchOutcome>> {
    if let Some(cid) = active_cid {
        let result = async {
            let actor = format!("bundle:{cid}");
            let grant =
                issue_home_projection_launch_token_with_context(data_dir, target, &actor, context)?;
            let request = serde_json::json!({"bundle_cid":cid,"launch_grant":grant});
            // Home remembers who opened the app: its messages are for that person.
            #[cfg(unix)]
            let _launching = super::super::home_door::launching(data_dir);
            let opened = |outcome: GatewayRuntimeLaunchOutcome| {
                #[cfg(unix)]
                if let ("launched", Some(id)) = (outcome.status.as_str(), &outcome.capsule_id) {
                    super::super::home_door::record_launch(data_dir, id, cid, context);
                }
                outcome
            };
            #[cfg(all(test, unix))]
            if let Ok((app, token)) = crate::bundle_start_tests::APP_RUNTIME.try_with(Clone::clone)
            {
                use crate::bundle_start_tests::http;
                let json = request.to_string();
                let (status, body) =
                    http(&app, &token, "POST", "/api/capsules", None, Some(&json)).await;
                return runtime_launch_response(status, &body).map(opened);
            }
            crate::runtime_control::ensure_runtime_for_home(data_dir).await?;
            send_runtime_capsule_launch(data_dir, request)
                .await
                .map(opened)
        }
        .await;
        return Ok(Some(result.unwrap_or_else(|error| {
            tracing::warn!(app = target, %error, "Runtime could not start the installed app");
            // Home's page has its own words for a refused pass.
            let pass = crate::access_gate::AccessDenial::from_code(&error.to_string());
            let why = pass.map_or_else(|| told_start_failure(&error.to_string()), |it| it.code());
            no_runtime(&error, why)
        })));
    }
    if let Err(err) = ensure_home_target_package(data_dir, target, false).await {
        if err.is::<crate::setup::CapsuleAdmissionRefused>() {
            return Err(err);
        }
        return Ok(Some(GatewayRuntimeLaunchOutcome {
            status: "failed".to_string(),
            capsule_id: None,
            detail: Some(format!("{err:#}")),
        }));
    }
    Ok(launch_runtime_home_target(data_dir, target, context, input, false, early).await)
}

async fn launch_runtime_home_target<'a>(
    data_dir: &FsPath,
    target: &str,
    context: &HomeLaunchTokenContext,
    input: impl Into<HomeLaunchInput<'a>>,
    local_frame: bool,
    early: Option<crate::binaries::EarlyAdmission>,
) -> Option<GatewayRuntimeLaunchOutcome> {
    let Some(capsule_dir) = resolve_capsule_dir(data_dir, target) else {
        return Some(GatewayRuntimeLaunchOutcome {
            status: "failed".into(),
            capsule_id: None,
            detail: Some("launch_name_not_walked".into()),
        });
    };
    let Some(manifest) = crate::api::capsule_inventory::load_capsule_manifest(&capsule_dir, target)
        .filter(|manifest| {
            !local_frame
                || (manifest.role == CapsuleRole::App
                    && manifest.capsule_type == CapsuleType::Wasm
                    && crate::api::browser_capsules::is_typed_frame_contract(
                        manifest.runtime_abi.as_ref(),
                        manifest.bus_contract.as_deref(),
                        &manifest.wit_interfaces,
                    ))
        })
    else {
        return Some(GatewayRuntimeLaunchOutcome {
            status: "failed".into(),
            capsule_id: None,
            detail: Some("launch_name_not_walked".into()),
        });
    };
    if !manifest.role.is_shell_launchable() || manifest.capsule_type == CapsuleType::Data {
        return None;
    }
    if manifest.is_runtime_projection() {
        return None;
    }
    if matches!(
        manifest.execution_type(),
        CapsuleType::NativeProvider | CapsuleType::NativeHost
    ) {
        return Some(GatewayRuntimeLaunchOutcome {
            status: "failed".to_string(),
            capsule_id: None,
            detail: Some(
                "Native helpers are launched through trusted Runtime components".to_string(),
            ),
        });
    }

    let runtime_capsule_dir =
        match materialize_source_wasm_capsule_for_runtime(data_dir, &capsule_dir, &manifest) {
            Ok(path) => path,
            Err(err) => {
                return Some(GatewayRuntimeLaunchOutcome {
                    status: "failed".to_string(),
                    capsule_id: None,
                    detail: Some(err.to_string()),
                });
            }
        };

    let started = std::time::Instant::now();
    if let Err(err) = crate::runtime_control::ensure_runtime_for_home_after(data_dir, early).await {
        tracing::warn!(elapsed_ms = started.elapsed().as_millis() as u64, error = ?err, "Home Runtime startup failed");
        return Some(no_runtime(&err, "managed local runtime could not start"));
    }

    Some(
        match launch_runtime_capsule(
            data_dir,
            &runtime_capsule_dir,
            &manifest.name,
            context,
            input,
            |request| send_runtime_capsule_launch(data_dir, request),
        )
        .await
        {
            Ok(outcome) => outcome,
            Err(err) => GatewayRuntimeLaunchOutcome {
                status: "failed".to_string(),
                capsule_id: None,
                detail: Some(err.to_string()),
            },
        },
    )
}

fn materialize_source_wasm_capsule_for_runtime(
    _data_dir: &FsPath,
    capsule_dir: &FsPath,
    manifest: &elastos_common::CapsuleManifest,
) -> anyhow::Result<PathBuf> {
    let entrypoint = capsule_dir.join(&manifest.entrypoint);
    if entrypoint.is_file() || manifest.capsule_type != CapsuleType::Wasm {
        return Ok(capsule_dir.to_path_buf());
    }

    if manifest.is_component_capsule() {
        anyhow::bail!(
            "Component capsule Runtime entrypoint missing: {}",
            entrypoint.display()
        );
    }
    anyhow::bail!(
        "WASI Preview 1 product capsules are no longer materialized from target/wasm32-wasip1: {}",
        entrypoint.display()
    );
}

/// Check and sign the Gateway launch request, then deliver it through the
/// caller's transport. The HTTP caller and the in-process journey use this entry.
pub(super) async fn launch_runtime_capsule<'a, F, Fut>(
    data_dir: &FsPath,
    capsule_dir: &FsPath,
    capsule_name: &str,
    context: &HomeLaunchTokenContext,
    input: impl Into<HomeLaunchInput<'a>>,
    send: F,
) -> anyhow::Result<GatewayRuntimeLaunchOutcome>
where
    F: FnOnce(serde_json::Value) -> Fut,
    Fut: std::future::Future<Output = anyhow::Result<GatewayRuntimeLaunchOutcome>>,
{
    let (document_uri, selector) = match input.into() {
        HomeLaunchInput::Document(document) => (document, None),
        HomeLaunchInput::Selector(selector) if selector.valid_for(capsule_name) => {
            (None, Some(selector))
        }
        HomeLaunchInput::Selector(_) => anyhow::bail!("invalid launch selector"),
    };
    if document_uri.is_some() && capsule_name != "documents" {
        anyhow::bail!("document_launch_actor_mismatch");
    }
    // The token carries the URI authorization accepted. The runtime resolves
    // that to the readable object when it checks the grant.
    let document_uri = document_uri
        .map(|document| document.grant_uri(data_dir, context.principal_id()))
        .transpose()?;
    let mut request = serde_json::json!({
        "path": capsule_dir.display().to_string(),
        "launch_grant": issue_home_projection_launch_token_with_context(
            data_dir,
            document_uri.unwrap_or(capsule_name),
            capsule_name,
            context,
        )?,
    });
    if let Some(selector) = selector {
        request["launch_selector"] = serde_json::json!(selector);
    }
    send(request).await
}

/// Has the running app Runtime prepare this Home's apps: first those in the
/// person's own bar, then the ones they opened last, then the rest. It runs
/// beside the request, and a failure only means that an app compiles when it
/// is opened.
pub(super) fn prepare_home_apps_now(data_dir: &FsPath, context: &HomeLaunchTokenContext) {
    let (data_dir, context) = (data_dir.to_path_buf(), context.clone());
    tokio::spawn(async move {
        let folders = data_dir.clone();
        let paths = tokio::task::spawn_blocking(move || app_folders(&folders, &context));
        let sent = async { send_prepare(&data_dir, paths.await?).await };
        if let Err(err) = sent.await {
            tracing::debug!(%err, "apps were not prepared");
        }
    });
}

/// Each preparing after an opening, and whether it began with a picture.
#[cfg(test)]
static PREPARED: std::sync::Mutex<Vec<(PathBuf, bool)>> = std::sync::Mutex::new(Vec::new());

#[cfg(test)]
pub(super) fn prepared_after_openings(data_dir: &FsPath) -> Vec<bool> {
    let all = PREPARED.lock().unwrap();
    let mine = all.iter().filter(|(home, _)| home == data_dir);
    mine.map(|(_, picture)| *picture).collect()
}

#[cfg(test)]
pub(super) fn waits_for_a_picture(data_dir: &FsPath, app: &str) -> bool {
    opened().iter().any(|one| one.is(data_dir, app))
}

/// The longest that preparing waits for the picture of the app just opened.
const PICTURE_WAIT: Duration = Duration::from_secs(2);

/// An app that was opened in a Home and has no picture yet.
struct Opened {
    home: PathBuf,
    app: String,
    picture: std::sync::Arc<tokio::sync::Notify>,
}

impl Opened {
    fn is(&self, home: &FsPath, app: &str) -> bool {
        self.home == home && self.app == app
    }
}

static OPENED: std::sync::Mutex<Vec<Opened>> = std::sync::Mutex::new(Vec::new());

fn opened() -> std::sync::MutexGuard<'static, Vec<Opened>> {
    OPENED.lock().unwrap_or_else(|err| err.into_inner())
}

/// This Home has a picture of this app for its page, which can still ask about
/// the app it showed before.
pub(super) fn picture_ready(data_dir: &FsPath, app: &str) {
    for one in opened().iter().filter(|one| one.is(data_dir, app)) {
        one.picture.notify_one();
    }
}

/// Prepares this Home's apps after one was opened, as soon as that one has its
/// picture. Preparing checks every app, and what it takes of a small computer
/// the opened app would miss. One that shows nothing holds it up briefly.
/// Several openings at once need it once, after the last of them: it reads the
/// apps after the wait. `app` is the name by which the page asks for pictures.
pub(super) fn prepare_home_apps(data_dir: &FsPath, context: &HomeLaunchTokenContext, app: &str) {
    let picture = std::sync::Arc::new(tokio::sync::Notify::new());
    opened().push(Opened {
        home: data_dir.to_path_buf(),
        app: app.to_owned(),
        picture: picture.clone(),
    });
    let (data_dir, context) = (data_dir.to_path_buf(), context.clone());
    tokio::spawn(async move {
        let shown = tokio::time::timeout(PICTURE_WAIT, picture.notified()).await;
        let mut waiting = opened();
        waiting.retain(|one| !std::sync::Arc::ptr_eq(&one.picture, &picture));
        if waiting.iter().any(|one| one.home == data_dir) {
            return;
        }
        drop(waiting);
        let picture = shown.is_ok();
        tracing::debug!(picture, "an app was opened, now the others are prepared");
        #[cfg(test)]
        PREPARED.lock().unwrap().push((data_dir.clone(), picture));
        prepare_home_apps_now(&data_dir, &context);
    });
}

fn app_folders(data_dir: &FsPath, context: &HomeLaunchTokenContext) -> Vec<PathBuf> {
    let state = super::gateway_home_system::home_browser_state(data_dir, context);
    let state = state.unwrap_or_default();
    let bar = state
        .layout
        .as_ref()
        .and_then(|layout| layout.get("taskbar"));
    let bar = bar.and_then(|bar| bar.as_array()).into_iter().flatten();
    let bar = bar.filter_map(|target| target.as_str().map(str::to_owned));
    let apps = home_launch_targets(data_dir)
        .into_iter()
        .map(|app| app.target);
    let mut seen = std::collections::HashSet::new();
    let ordered = bar.chain(state.recent_targets.iter().cloned()).chain(apps);
    let Some(installed) = crate::api::capsule_inventory::InstalledApps::read(data_dir) else {
        return Vec::new();
    };
    ordered
        .filter(|target| seen.insert(target.clone()))
        .filter_map(|target| {
            let (folder, manifest) = installed.app(&target)?;
            let app = manifest.is_component_capsule() && manifest.role.is_shell_launchable();
            app.then_some(folder)
        })
        .collect()
}

async fn send_prepare(data_dir: &FsPath, paths: Vec<PathBuf>) -> anyhow::Result<()> {
    let coords = load_live_runtime_coords(data_dir).await;
    let coords = coords.ok_or_else(|| anyhow::anyhow!("runtime_unavailable"))?;
    let client = home_launch_client()?;
    let token = home_attach_shell(&client, &coords.api_url, &coords.attach_secret).await?;
    let url = format!("{}/api/capsules/prepare", coords.api_url);
    let request = client
        .post(url)
        .header(AUTHORIZATION, format!("Bearer {token}"));
    let answer = request.json(&serde_json::json!({ "paths": paths })).send();
    answer.await?.error_for_status()?;
    Ok(())
}

async fn send_runtime_capsule_launch(
    data_dir: &FsPath,
    request: serde_json::Value,
) -> anyhow::Result<GatewayRuntimeLaunchOutcome> {
    let start = std::time::Instant::now();
    let Some(coords) = load_live_runtime_coords(data_dir).await else {
        let elapsed_ms = start.elapsed().as_millis() as u64;
        tracing::warn!(elapsed_ms, "Home Runtime unavailable before launch");
        anyhow::bail!("runtime_unavailable");
    };
    let client = home_launch_client()?;
    let start = std::time::Instant::now();
    let home_token = home_attach_shell(&client, &coords.api_url, &coords.attach_secret)
        .await
        .map_err(|err| {
            tracing::warn!(elapsed_ms = start.elapsed().as_millis() as u64,
                limit_s = RUNTIME_ATTACH_LIMIT.as_secs(), error = ?err, "Home Runtime attach failed");
            anyhow::anyhow!("runtime_attach_failed")
        })?;
    post_runtime_capsule(&client, &coords.api_url, &home_token, request).await
}

pub(in crate::api) fn home_launch_client() -> reqwest::Result<reqwest::Client> {
    crate::tls_provider::reqwest_loopback_client_builder()
        .timeout(RUNTIME_ATTACH_LIMIT)
        .connect_timeout(RUNTIME_ATTACH_LIMIT)
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .build()
}

async fn post_runtime_capsule(
    client: &reqwest::Client,
    api_url: &str,
    home_token: &str,
    request: serde_json::Value,
) -> anyhow::Result<GatewayRuntimeLaunchOutcome> {
    let start = tokio::time::Instant::now();
    // Catalog launch now runs inside Home's 300 s budget. Helper tests with
    // no enclosing request still get the full budget.
    let remaining = HOME_BUDGET
        .try_with(|budget| budget.deadline.saturating_duration_since(start))
        .unwrap_or(HOME_LAUNCH_LIMIT);
    let limit = remaining.saturating_sub(HOME_REPLY_MARGIN);
    if limit.is_zero() {
        tracing::warn!(?remaining, "Home launch deadline reached before dispatch");
        anyhow::bail!("runtime_launch_deadline");
    }
    // A lost reply after dispatch leaves the outcome open. Never replay the grant.
    let failure = |error: reqwest::Error| {
        let kind = if error.is_decode() {
            "decode"
        } else {
            "transport"
        };
        let connect = error.is_connect();
        tracing::warn!(elapsed_ms = start.elapsed().as_millis() as u64, limit_s = limit.as_secs_f64(),
            timeout = error.is_timeout(), connect, cause = ?error.without_url(),
            "Home capsule launch {kind} error");
        let (status, detail) = if connect {
            ("failed", "runtime_unavailable")
        } else {
            ("unconfirmed", "launch_unconfirmed")
        };
        GatewayRuntimeLaunchOutcome {
            status: status.into(),
            capsule_id: None,
            detail: Some(detail.into()),
        }
    };
    let post = client
        .post(format!("{api_url}/api/capsules"))
        .timeout(limit)
        .header(AUTHORIZATION, format!("Bearer {home_token}"))
        .json(&request);
    // Only the launch POST can start the app. Health and attach cannot.
    mark_home_launch_dispatched();
    let response = match post.send().await {
        Ok(response) => response,
        Err(error) => return Ok(failure(error)),
    };
    let status = response.status();
    if !status.is_success() {
        tracing::warn!(elapsed_ms = start.elapsed().as_millis() as u64, %status, "Runtime refused Home launch");
        let text = response.text().await.unwrap_or_default();
        return runtime_launch_response(status, &text);
    }
    // A reply cut off after dispatch leaves the outcome open, like a lost one.
    match response.json::<GatewayRuntimeLaunchResponse>().await {
        Ok(payload) => Ok(launched(payload)),
        Err(error) => Ok(failure(error)),
    }
}

fn launched(payload: GatewayRuntimeLaunchResponse) -> GatewayRuntimeLaunchOutcome {
    GatewayRuntimeLaunchOutcome {
        status: "launched".to_string(),
        capsule_id: Some(payload.id),
        detail: None,
    }
}

fn runtime_launch_response(
    status: StatusCode,
    text: &str,
) -> anyhow::Result<GatewayRuntimeLaunchOutcome> {
    if status == StatusCode::FORBIDDEN {
        // A person reads these causes, so Home's page knows each by name.
        let error = serde_json::from_str::<serde_json::Value>(text).unwrap_or_default();
        let told = match error["code"].as_str() {
            Some("bundle_revoked") => Some("bundle_revoked"),
            Some("bundle_publisher_changed") => Some("publisher_changed"),
            Some("bundle_closed_to_visitors") => Some("closed_to_visitors"),
            _ => None,
        };
        if let Some(status) = told {
            return Ok(GatewayRuntimeLaunchOutcome {
                status: status.into(),
                capsule_id: None,
                detail: error["error"].as_str().map(str::to_owned),
            });
        }
    }
    if !status.is_success() {
        if let Some(code) = crate::access_gate::AccessDenial::code_of(text) {
            anyhow::bail!(code);
        }
        anyhow::bail!("runtime launch failed ({}): {}", status, text.trim());
    }
    Ok(launched(serde_json::from_str(text)?))
}

/// One agent the Home Runtime accepted. The grant that authorized it stays
/// on this hop and is not part of the response.
pub(super) struct StartedRuntimeAgent {
    pub(super) capsule_id: String,
    pub(super) session_id: String,
    pub(super) status: String,
}

#[derive(Deserialize)]
struct RuntimeAgentLaunchResponse {
    id: String,
    session_id: String,
    status: String,
}

/// The runtime that runs the agent. That is the agent plane in this process.
/// When the plane is down, Start is refused by name and no plan is created.
/// A plane task that has ended is named. A listener that has ended while this
/// process still runs the guest is not an ended guest.
async fn live_agent_coords(
    data_dir: &FsPath,
) -> anyhow::Result<crate::runtime_control::RuntimeCoords> {
    if let Some(name) = crate::api::agent_plane::task_fault(data_dir) {
        anyhow::bail!(name);
    }
    if let Some(coords) = crate::api::agent_plane::live_coords(data_dir).await {
        return Ok(coords);
    }
    anyhow::bail!("agent runtime is not running")
}

/// The short cause a failed launch carries in the signed row and the
/// answer. The runtime's own detail can name host paths, so it stays in
/// the log and never travels into the signed chain or the response.
const RUNTIME_LAUNCH_FAILURE_CAUSE: &str = "the runtime did not start the agent host";

/// A 409 body is returned only when it is one of the Runtime's own refusal
/// sentences. Any other body, including one that names a path, becomes the
/// short cause.
fn launch_conflict_sentence(body: &str) -> &'static str {
    if body == crate::runtime::Runtime::AGENT_STOPPING {
        return crate::runtime::Runtime::AGENT_STOPPING;
    }
    if body == crate::runtime::Runtime::AGENT_ALREADY_RUNNING {
        return crate::runtime::Runtime::AGENT_ALREADY_RUNNING;
    }
    if body == crate::resource_bridge::PLAN_WAIT_FULL {
        return crate::resource_bridge::PLAN_WAIT_FULL;
    }
    RUNTIME_LAUNCH_FAILURE_CAUSE
}

/// Ask the live agent plane to start one agent. `capsule_dir` is the
/// directory `verify_agent_host` already checked. The grant was minted by the
/// caller after the passkey step-up was consumed.
pub(super) async fn launch_runtime_agent(
    data_dir: &FsPath,
    capsule_dir: &FsPath,
    agent_id: &str,
    launch_grant: &str,
) -> anyhow::Result<StartedRuntimeAgent> {
    let coords = match live_agent_coords(data_dir).await {
        Ok(coords) => coords,
        Err(error) => {
            let text = error.to_string();
            if text == "agent runtime is not running" || text == crate::api::agent_plane::TASK_ENDED
            {
                return Err(crate::agents::Refused(text).into());
            }
            return Err(error);
        }
    };
    let client = crate::tls_provider::reqwest_loopback_client_builder()
        .timeout(Duration::from_secs(60))
        .build()?;
    let shell =
        gateway_attach_runtime_token(&client, &coords.api_url, &coords.attach_secret, "shell")
            .await?;
    let response = client
        .post(format!("{}/api/capsules", coords.api_url))
        .header(AUTHORIZATION, format!("Bearer {shell}"))
        .json(&serde_json::json!({
            "path": capsule_dir.display().to_string(),
            "agent_id": agent_id,
            "launch_grant": launch_grant,
        }))
        .send()
        .await?;
    let status = response.status();
    if status == StatusCode::CONFLICT {
        let text = response.text().await.unwrap_or_default();
        let trimmed = text.trim();
        let sentence = launch_conflict_sentence(trimmed);
        if sentence == crate::runtime::Runtime::AGENT_STOPPING {
            return Err(crate::agents::CodedRefusal {
                code: "agent_stopping",
                reason: "this agent is stopping",
            }
            .into());
        }
        if sentence == crate::runtime::Runtime::AGENT_ALREADY_RUNNING {
            return Err(crate::agents::CodedRefusal {
                code: "agent_already_running",
                reason: "this agent is already running",
            }
            .into());
        }
        if sentence != RUNTIME_LAUNCH_FAILURE_CAUSE {
            return Err(crate::agents::Refused(sentence.to_string()).into());
        }
        tracing::warn!("runtime launch refused ({status}): {trimmed}");
        return Err(crate::agents::Refused(RUNTIME_LAUNCH_FAILURE_CAUSE.to_string()).into());
    }
    if !status.is_success() {
        let detail = response.text().await.unwrap_or_default();
        // The body can name a bundle root. It stays in this log.
        tracing::warn!("runtime launch failed ({status}): {detail}");
        anyhow::bail!("runtime launch failed ({status}): {RUNTIME_LAUNCH_FAILURE_CAUSE}");
    }
    let payload = response.json::<RuntimeAgentLaunchResponse>().await?;
    Ok(StartedRuntimeAgent {
        capsule_id: payload.id,
        session_id: payload.session_id,
        status: payload.status,
    })
}

/// One session the Runtime stopped. The hop sends the agent id and nothing
/// else: the Runtime chooses the row by that principal. `ended` is that
/// row's `ended_at`: the signed stop says `ok` only when this is set.
pub(super) struct StoppedRuntimeAgent {
    pub(super) session_id: String,
    pub(super) status: String,
    pub(super) ended: bool,
}

/// What the Runtime's stop route answered. `already` is set when the route
/// found the sessions already ending and stopped nothing further.
pub(super) struct UnknownRuntimeStep {
    pub(super) session_id: String,
    pub(super) request_id: String,
    pub(super) outcome: String,
}

#[derive(Default)]
pub(super) struct RuntimeAgentStop {
    pub(super) stopped: Vec<StoppedRuntimeAgent>,
    pub(super) stopping: Vec<StoppedRuntimeAgent>,
    pub(super) unknown: Vec<UnknownRuntimeStep>,
    pub(super) already: Option<String>,
}

#[derive(Deserialize)]
struct RuntimeAgentStopResponse {
    #[serde(default)]
    stopped: Vec<RuntimeStoppedSession>,
    #[serde(default)]
    stopping: Vec<RuntimeStoppedSession>,
    #[serde(default)]
    unknown: Vec<RuntimeUnknownStep>,
    #[serde(default)]
    already: Option<String>,
}

#[derive(Deserialize)]
struct RuntimeStoppedSession {
    session_id: String,
    status: String,
    /// `ended_at` was set. Absent means this answer did not say.
    #[serde(default)]
    ended: bool,
}

/// The body the gateway sends the Runtime's stop route. The owner's Stop
/// names the agent only; the settle path of a Start also names the one
/// session its own Start made.
#[derive(Serialize)]
struct RuntimeAgentStopRequest<'a> {
    agent_id: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    session_id: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cause: Option<&'a str>,
}

#[derive(Deserialize)]
struct RuntimeUnknownStep {
    session_id: String,
    request_id: String,
    #[serde(default = "unknown_step_outcome")]
    outcome: String,
}

fn unknown_step_outcome() -> String {
    "unknown".to_string()
}

fn runtime_stop_from_guests(
    agent_id: &str,
    session_id: Option<&str>,
    guests: Vec<crate::api::agent_plane::EndedGuest>,
) -> RuntimeAgentStop {
    let mut outcome = RuntimeAgentStop::default();
    for guest in guests {
        if guest.agent_id != agent_id {
            continue;
        }
        if session_id.is_some_and(|id| id != guest.session_id) {
            continue;
        }
        let row = StoppedRuntimeAgent {
            session_id: guest.session_id,
            status: guest.status,
            ended: guest.ended,
        };
        if guest.ended && !guest.effect_inflight {
            outcome.stopped.push(row);
        } else {
            outcome.stopping.push(row);
        }
    }
    if outcome.stopped.is_empty() && outcome.stopping.is_empty() {
        outcome.already = Some("ended".to_string());
    }
    outcome
}

fn stopped_agent(session: RuntimeStoppedSession) -> StoppedRuntimeAgent {
    StoppedRuntimeAgent {
        session_id: session.session_id,
        status: session.status,
        ended: session.ended,
    }
}

/// Ask the live Home Runtime to stop the live rows whose principal is
/// `agent_id`. The body is that id. It does not name a capsule.
pub(super) async fn stop_runtime_agent(
    data_dir: &FsPath,
    agent_id: &str,
) -> anyhow::Result<RuntimeAgentStop> {
    #[cfg(all(test, unix))]
    super::gateway_agents::pause_route(data_dir, "runtime-stop").await;
    stop_runtime_agent_rows(data_dir, agent_id, None, None).await
}

/// Stop, and deny this agent's waiting asks as `cause` in that same step.
pub(super) async fn stop_runtime_agent_for_cause(
    data_dir: &FsPath,
    agent_id: &str,
    cause: &str,
) -> anyhow::Result<RuntimeAgentStop> {
    stop_runtime_agent_rows(data_dir, agent_id, None, Some(cause)).await
}

/// Ask the agent Runtime to stop one session of this agent, named by
/// session id: the Runtime stops only the row whose session this is, so an
/// earlier session of the same agent, which already has its own completion
/// row, stays up. The settle path of a Start ends only the guest its own
/// Start made. The coordinates are the agent plane's, the same hop Stop uses.
pub(super) async fn stop_runtime_agent_session(
    data_dir: &FsPath,
    agent_id: &str,
    session_id: &str,
) -> anyhow::Result<RuntimeAgentStop> {
    stop_runtime_agent_rows(data_dir, agent_id, Some(session_id), None).await
}

/// The listener is gone. Stop this agent through `stop_and_settle`. Sessions
/// the panic path already ended stay in the result when that stop finds none.
async fn stop_held_plane(
    data_dir: &FsPath,
    agent_id: &str,
    session_id: Option<&str>,
    cause: Option<&str>,
    gone: anyhow::Error,
    post_dispatch: bool,
) -> anyhow::Result<RuntimeAgentStop> {
    let body = serde_json::to_vec(&RuntimeAgentStopRequest {
        agent_id,
        session_id,
        cause,
    })?;
    let task_ended = gone.to_string() == crate::api::agent_plane::TASK_ENDED
        || crate::api::agent_plane::task_fault(data_dir)
            == Some(crate::api::agent_plane::TASK_ENDED);
    let answer = crate::api::agent_plane::stop_on_retiring(data_dir, body).await;
    let missed = answer
        .as_ref()
        .is_none_or(|response| response.status() == StatusCode::NOT_FOUND);
    // A dispatched Stop can end the guest before losing its reply. Keep the
    // transport error when a second lookup finds that session already gone.
    if post_dispatch && missed {
        return Err(gone);
    }
    if task_ended && missed {
        let remembered = panic_ended_for(data_dir, agent_id, session_id).await;
        if !remembered.stopped.is_empty() || !remembered.stopping.is_empty() {
            return Ok(remembered);
        }
        return Ok(RuntimeAgentStop {
            already: Some("ended".to_string()),
            ..RuntimeAgentStop::default()
        });
    }
    let Some(response) = answer else {
        return Err(gone);
    };
    let outcome = stop_answer(response).await?;
    if post_dispatch
        && outcome.stopped.is_empty()
        && outcome.stopping.is_empty()
        && outcome.unknown.is_empty()
    {
        return Err(gone);
    }
    Ok(outcome)
}

async fn panic_ended_for(
    data_dir: &FsPath,
    agent_id: &str,
    session_id: Option<&str>,
) -> RuntimeAgentStop {
    let runtime = crate::api::agent_plane::plane_runtime(data_dir);
    let mut guests = crate::api::agent_plane::ended_guests(data_dir);
    if let Some(runtime) = runtime.as_ref() {
        for guest in &mut guests {
            guest.effect_inflight = runtime.plan_effect_inflight(&guest.session_id);
            let seen = runtime.get_capsule(&guest.session_id).await;
            (guest.status, guest.ended) = match seen {
                Some(info) => (info.status, info.ended_at.is_some()),
                None => (crate::runtime::CAPSULE_STOPPED.to_string(), true),
            };
        }
    }
    runtime_stop_from_guests(agent_id, session_id, guests)
}

async fn stop_runtime_agent_rows(
    data_dir: &FsPath,
    agent_id: &str,
    session_id: Option<&str>,
    cause: Option<&str>,
) -> anyhow::Result<RuntimeAgentStop> {
    let coords = match live_agent_coords(data_dir).await {
        Ok(coords) => coords,
        Err(error) if error.to_string() == "agent runtime is not running" => {
            if crate::api::agent_plane::listener_is_listening(data_dir) {
                anyhow::bail!("agent runtime is not reachable");
            }
            return stop_held_plane(data_dir, agent_id, session_id, cause, error, false).await;
        }
        Err(error) if error.to_string() == crate::api::agent_plane::TASK_ENDED => {
            return stop_held_plane(data_dir, agent_id, session_id, cause, error, false).await;
        }
        Err(error) => return Err(error),
    };
    let builder =
        crate::tls_provider::reqwest_loopback_client_builder().timeout(Duration::from_secs(60));
    // The race fixture dispatches on a fresh connection, so an idle attach
    // connection cannot keep serving after the listener exits.
    #[cfg(test)]
    let builder = if crate::api::gateway::seams::take_grant_kind(data_dir, "stop-new-connection") {
        builder.pool_max_idle_per_host(0)
    } else {
        builder
    };
    let client = builder.build()?;
    #[cfg(all(test, unix))]
    super::gateway_agents::pause_route(data_dir, "stop-before-attach").await;
    let shell = match gateway_attach_runtime_token(
        &client,
        &coords.api_url,
        &coords.attach_secret,
        "shell",
    )
    .await
    {
        Ok(shell) => shell,
        Err(error) => {
            if !crate::api::agent_plane::listener_is_listening(data_dir) {
                return stop_held_plane(data_dir, agent_id, session_id, cause, error, false).await;
            }
            return Err(error);
        }
    };
    #[cfg(all(test, unix))]
    super::gateway_agents::pause_route(data_dir, "stop-before-send").await;
    let response = match client
        .post(format!("{}/api/capsules/stop-agent", coords.api_url))
        .header(AUTHORIZATION, format!("Bearer {shell}"))
        .json(&RuntimeAgentStopRequest {
            agent_id,
            session_id,
            cause,
        })
        .send()
        .await
    {
        Ok(response) => response,
        Err(error) => {
            #[cfg(all(test, unix))]
            super::gateway_agents::pause_route(data_dir, "stop-send-error").await;
            if error.is_connect() {
                return stop_held_plane(data_dir, agent_id, session_id, cause, error.into(), false)
                    .await;
            }
            if !crate::api::agent_plane::listener_is_listening(data_dir) {
                return stop_held_plane(data_dir, agent_id, session_id, cause, error.into(), true)
                    .await;
            }
            return Err(error.into());
        }
    };
    stop_answer(response).await
}

async fn stop_answer(response: reqwest::Response) -> anyhow::Result<RuntimeAgentStop> {
    let status = response.status();
    if !status.is_success() {
        let text = response.text().await.unwrap_or_default();
        let detail = text.trim();
        if status == StatusCode::NOT_FOUND {
            return Err(crate::agents::CodedRefusal {
                code: "agent_no_session",
                reason: "this agent has no running session",
            }
            .into());
        }
        if status == StatusCode::CONFLICT || status == StatusCode::BAD_REQUEST {
            let reason = if detail.is_empty() {
                "runtime stop was refused".to_string()
            } else {
                detail.to_string()
            };
            return Err(crate::agents::Refused(reason).into());
        }
        anyhow::bail!("runtime stop failed ({}): {}", status, detail);
    }
    let payload = response.json::<RuntimeAgentStopResponse>().await?;
    Ok(RuntimeAgentStop {
        stopped: payload.stopped.into_iter().map(stopped_agent).collect(),
        stopping: payload.stopping.into_iter().map(stopped_agent).collect(),
        unknown: payload
            .unknown
            .into_iter()
            .map(|step| UnknownRuntimeStep {
                session_id: step.session_id,
                request_id: step.request_id,
                outcome: step.outcome,
            })
            .collect(),
        already: payload.already,
    })
}

fn home_package_error(err: anyhow::Error) -> (StatusCode, Json<serde_json::Value>) {
    if err.is::<crate::setup::CapsuleAdmissionRefused>() {
        return (
            StatusCode::FORBIDDEN,
            Json(serde_json::json!({
                "code": "capsule_admission_refused",
                "error": format!("{err:#}"),
            })),
        );
    }
    (
        StatusCode::BAD_GATEWAY,
        Json(serde_json::json!({ "error": format!("{err:#}") })),
    )
}

fn home_target_package_error(error: anyhow::Error) -> (StatusCode, Json<serde_json::Value>) {
    if error.is::<crate::setup::CapsuleAdmissionRefused>() {
        home_package_error(error)
    } else {
        home_launch_package_refusal(format!("{error:#}"))
    }
}

pub(super) async fn ensure_home_target_package(
    data_dir: &FsPath,
    target: &str,
    required: bool,
) -> anyhow::Result<()> {
    use anyhow::Context as _;

    // The app Runtime starts only an app that is in this Home's list of installed
    // folders. After an update the repair may still have to write it there. An app
    // that is in the list opens meanwhile.
    #[cfg(unix)]
    if crate::update_controller::signed_archive_repair_pending(data_dir) {
        let data = data_dir.to_owned();
        let name = target.to_owned();
        let unlisted = blocking_capsule_inventory(move || {
            let folder = resolve_capsule_dir(&data, &name)?;
            crate::setup::unlisted_app(&data, &folder)
        });
        if unlisted.await.is_some() {
            crate::update_controller::wait_until_signed_archive_repair_settles(data_dir).await;
        }
    }
    if !required && !crate::setup::capsule_component_has_release_identity(data_dir, target) {
        crate::setup::verify_installed_launch_closure(data_dir, target)
            .await
            .map_err(crate::setup::capsule_admission_error)?;
    } else {
        crate::setup::ensure_capsule_component_for_home_launch(data_dir, target)
            .await
            .context("Home target package materialization failed")?;
    }

    // A source Home has no release records. Explicit pins still require
    // a verified store dependency before Home can issue a launch token.
    if crate::setup::source_home_dev_mode(data_dir) {
        let data = data_dir.to_owned();
        let name = target.to_owned();
        blocking_capsule_inventory(move || {
            let Some(dir) = resolve_capsule_dir(&data, &name) else {
                return Ok(());
            };
            if crate::api::capsule_inventory::load_capsule_manifest(&dir, &name)
                .is_some_and(|manifest| manifest.has_pinned_requirements())
                && crate::setup::installed_release_source(&data)?.is_none()
            {
                #[cfg(unix)]
                crate::setup::verify_acquired_capsule_closure(&data, &dir)?;
                #[cfg(not(unix))]
                anyhow::bail!("pinned requirements need signed bundle admission");
            }
            Ok(())
        })
        .await
        .map_err(crate::setup::capsule_admission_error)?;
    }
    Ok(())
}

pub(super) async fn system_runtime_log(data_dir: &FsPath) -> SystemRuntimeLogSummary {
    let Some(coords) = load_live_runtime_coords(data_dir).await else {
        return SystemRuntimeLogSummary {
            available: false,
            total_in_memory: None,
            current_epoch: None,
            events: Vec::new(),
            note: Some("Local runtime is not running.".to_string()),
        };
    };

    let client = match crate::tls_provider::reqwest_loopback_client_builder()
        .timeout(Duration::from_secs(3))
        .build()
    {
        Ok(client) => client,
        Err(err) => {
            return SystemRuntimeLogSummary {
                available: false,
                total_in_memory: None,
                current_epoch: None,
                events: Vec::new(),
                note: Some(format!("Runtime client unavailable: {err}")),
            }
        }
    };

    let home_token = match gateway_attach_runtime_token(
        &client,
        &coords.api_url,
        &coords.attach_secret,
        "shell",
    )
    .await
    {
        Ok(token) => token,
        Err(err) => {
            return SystemRuntimeLogSummary {
                available: false,
                total_in_memory: None,
                current_epoch: None,
                events: Vec::new(),
                note: Some(format!("Runtime attach failed: {err}")),
            }
        }
    };

    let response = match client
        .get(format!(
            "{}/api/audit?limit={}",
            coords.api_url, SYSTEM_RUNTIME_ACTIVITY_FETCH_LIMIT
        ))
        .header(AUTHORIZATION, format!("Bearer {home_token}"))
        .send()
        .await
    {
        Ok(response) => response,
        Err(err) => {
            return SystemRuntimeLogSummary {
                available: false,
                total_in_memory: None,
                current_epoch: None,
                events: Vec::new(),
                note: Some(format!("Runtime log unavailable: {err}")),
            }
        }
    };

    let status = response.status();
    if !status.is_success() {
        let text = response.text().await.unwrap_or_default();
        return SystemRuntimeLogSummary {
            available: false,
            total_in_memory: None,
            current_epoch: None,
            events: Vec::new(),
            note: Some(format!(
                "Runtime log unavailable ({}): {}",
                status,
                text.trim()
            )),
        };
    }

    let payload = match response.json::<GatewayAuditLogResponse>().await {
        Ok(payload) => payload,
        Err(err) => {
            return SystemRuntimeLogSummary {
                available: false,
                total_in_memory: None,
                current_epoch: None,
                events: Vec::new(),
                note: Some(format!("Runtime log could not be decoded: {err}")),
            }
        }
    };

    SystemRuntimeLogSummary {
        available: true,
        total_in_memory: Some(payload.total_in_memory),
        current_epoch: Some(payload.current_epoch),
        events: system_runtime_activity_summaries(payload.events),
        note: None,
    }
}

pub(super) fn system_runtime_activity_summaries(
    events: Vec<elastos_runtime::primitives::audit::AuditEvent>,
) -> Vec<SystemRuntimeEventSummary> {
    let mut summaries = events
        .into_iter()
        .filter_map(system_runtime_event_summary)
        .collect::<Vec<_>>();
    summaries.sort_by_key(|event| std::cmp::Reverse(event.at.unwrap_or_default()));
    summaries.truncate(SYSTEM_RUNTIME_ACTIVITY_DISPLAY_LIMIT);
    summaries
}

fn system_runtime_event_summary(
    event: elastos_runtime::primitives::audit::AuditEvent,
) -> Option<SystemRuntimeEventSummary> {
    use elastos_runtime::primitives::audit::{AuditEvent, StopReason};

    let kind = event.event_type_name().to_string();
    let at = match &event {
        AuditEvent::RuntimeStart { timestamp, .. }
        | AuditEvent::RuntimeStop { timestamp }
        | AuditEvent::CapsuleLaunch { timestamp, .. }
        | AuditEvent::CapsuleStop { timestamp, .. }
        | AuditEvent::CapabilityGrant { timestamp, .. }
        | AuditEvent::CapabilityRevoke { timestamp, .. }
        | AuditEvent::CapabilityUse { timestamp, .. }
        | AuditEvent::ContentFetch { timestamp, .. }
        | AuditEvent::AuthAttempt { timestamp, .. }
        | AuditEvent::EpochAdvance { timestamp, .. }
        | AuditEvent::ConfigChange { timestamp, .. }
        | AuditEvent::SecurityWarning { timestamp, .. }
        | AuditEvent::SessionCreated { timestamp, .. }
        | AuditEvent::SessionDestroyed { timestamp, .. }
        | AuditEvent::CapabilityRequested { timestamp, .. }
        | AuditEvent::CapabilityDenied { timestamp, .. }
        | AuditEvent::IdentityRegistered { timestamp, .. }
        | AuditEvent::StorageAccess { timestamp, .. }
        | AuditEvent::MessageSent { timestamp, .. }
        | AuditEvent::PolicyProposal { timestamp, .. }
        | AuditEvent::PolicyDecisionMade { timestamp, .. }
        | AuditEvent::PolicyDivergence { timestamp, .. } => Some(timestamp.unix_secs),
        AuditEvent::Custom { .. } => None,
    };

    let summary = match event {
        AuditEvent::RuntimeStart { version, .. } => format!("Runtime started ({version})"),
        AuditEvent::RuntimeStop { .. } => "Runtime stopped".to_string(),
        AuditEvent::CapsuleLaunch { capsule_name, .. } => {
            format!("Opened {capsule_name}")
        }
        AuditEvent::CapsuleStop {
            capsule_id, reason, ..
        } => match reason {
            StopReason::Requested | StopReason::Completed => {
                format!("Stopped {capsule_id}")
            }
            StopReason::Error(detail) => format!("Stopped {capsule_id} — error: {detail}"),
            StopReason::ResourceLimit(detail) => {
                format!("Stopped {capsule_id} — resource limit: {detail}")
            }
            StopReason::SecurityViolation(detail) => {
                format!("Stopped {capsule_id} — security violation: {detail}")
            }
        },
        AuditEvent::CapabilityGrant { .. } => return None,
        AuditEvent::CapabilityRevoke { reason, .. } => format!("Capability revoked — {reason}"),
        AuditEvent::CapabilityUse { .. } => return None,
        AuditEvent::ContentFetch { cid, success, .. } => {
            if success {
                return None;
            }
            format!("Content fetch failed — {cid}")
        }
        AuditEvent::AuthAttempt {
            identity,
            success,
            method,
            ..
        } => {
            if success {
                return None;
            }
            format!("Authentication failed for {identity} via {method}")
        }
        AuditEvent::EpochAdvance {
            new_epoch, reason, ..
        } => format!("Capability epoch advanced to {new_epoch} — {reason}"),
        AuditEvent::ConfigChange { setting, .. } => format!("Changed {setting}"),
        AuditEvent::SecurityWarning {
            warning_type,
            details,
            ..
        } => format!("Security warning — {warning_type}: {details}"),
        AuditEvent::SessionCreated { .. } => return None,
        AuditEvent::SessionDestroyed { .. } => return None,
        AuditEvent::CapabilityRequested { .. } => return None,
        AuditEvent::CapabilityDenied { reason, .. } => format!("Capability denied — {reason}"),
        AuditEvent::IdentityRegistered {
            user_id, method, ..
        } => format!("Registered identity {user_id} via {method}"),
        AuditEvent::StorageAccess {
            uri,
            action,
            success,
            ..
        } => {
            if success {
                return None;
            }
            format!("Storage access failed — {action} {uri}")
        }
        AuditEvent::MessageSent { .. } => return None,
        AuditEvent::PolicyProposal { .. } => return None,
        AuditEvent::PolicyDecisionMade { .. } => return None,
        AuditEvent::PolicyDivergence {
            real_outcome,
            shadow_outcome,
            ..
        } => format!("Policy divergence — real {real_outcome}, shadow {shadow_outcome}"),
        AuditEvent::Custom { event_type, .. } => format!("Custom event — {event_type}"),
    };

    Some(SystemRuntimeEventSummary { kind, at, summary })
}

pub(super) fn resolve_capsule_dir(data_dir: &FsPath, app: &str) -> Option<PathBuf> {
    crate::api::capsule_inventory::installed_active_capsule_dir(data_dir, app)
}

pub(super) fn now_ts() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

fn title_case_capsule_name(name: &str) -> String {
    name.split(['-', '_'])
        .filter(|part| !part.is_empty())
        .map(|part| {
            let mut chars = part.chars();
            match chars.next() {
                Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

pub(crate) fn is_wallet_connector_capsule_id(name: &str) -> bool {
    WALLET_CONNECTOR_CAPSULE_IDS.contains(&name)
}

pub(super) fn wallet_connector_label(name: &str) -> &'static str {
    match name {
        WALLET_METAMASK_CAPSULE_ID => "MetaMask",
        WALLET_UNISAT_CAPSULE_ID => "UniSat",
        WALLET_WALLETCONNECT_CAPSULE_ID => "WalletConnect",
        _ => "Wallet",
    }
}

// Capsule configuration exposes only the fields needed to display each chain.
pub(super) fn wallet_connector_evm_chains() -> [serde_json::Value; 2] {
    [
        serde_json::json!({
            "chainId": "0x14",
            "chainName": "Elastos Smart Chain",
            "nativeCurrency": {"name": "ELA", "symbol": "ELA", "decimals": 18},
        }),
        serde_json::json!({
            "chainId": "0x2105",
            "chainName": "Base",
            "nativeCurrency": {"name": "Ether", "symbol": "ETH", "decimals": 18},
        }),
    ]
}

pub(super) fn app_shell_title(name: &str) -> String {
    match name {
        HOME_CAPSULE_ID => "Home".to_string(),
        HOME_GUI_SHELL_ID => "Home GUI".to_string(),
        DOCUMENTS_CAPSULE_ID => "Documents".to_string(),
        CHAT_ROOM_CAPSULE_ID => "Chat".to_string(),
        LIBRARY_CAPSULE_ID => "Library".to_string(),
        MARKETPLACE_CAPSULE_ID => "Marketplace".to_string(),
        PEOPLE_CAPSULE_ID => "People".to_string(),
        INBOX_CAPSULE_ID => "Inbox".to_string(),
        SHARING_APP => "Sharing".to_string(),
        SYSTEM_CAPSULE_ID => "System".to_string(),
        BROWSER_CAPSULE_ID => "Browser".to_string(),
        WALLET_CAPSULE_ID => "Wallet".to_string(),
        "archive-manager" => "Archive".to_string(),
        "home-cli" => "Home CLI".to_string(),
        "gba-emulator" => "GBA Emulator".to_string(),
        _ if is_wallet_connector_capsule_id(name) => wallet_connector_label(name).to_string(),
        _ => title_case_capsule_name(name),
    }
}

fn app_shell_description(name: &str, manifest_description: Option<String>) -> String {
    match name {
        DOCUMENTS_CAPSULE_ID => "Read Markdown and text documents.".to_string(),
        CHAT_ROOM_CAPSULE_ID => "Send messages and join conversations.".to_string(),
        LIBRARY_CAPSULE_ID => "Browse documents and open them in Documents.".to_string(),
        MARKETPLACE_CAPSULE_ID => {
            "Find apps, viewers, content and models you can open or get.".to_string()
        }
        PEOPLE_CAPSULE_ID => "Manage people and local discovery.".to_string(),
        INBOX_CAPSULE_ID => "Review messages, requests, and approvals.".to_string(),
        SHARING_APP => "See and change what you share with your contacts.".to_string(),
        SYSTEM_CAPSULE_ID => "Manage passkeys, appearance, and Home settings.".to_string(),
        BROWSER_CAPSULE_ID => "Browse websites from this Home.".to_string(),
        WALLET_CAPSULE_ID => {
            "View accounts, balances, approvals, and approval methods.".to_string()
        }
        "archive-manager" => "Open archives selected from Library.".to_string(),
        _ if is_wallet_connector_capsule_id(name) => format!(
            "Add {} as an approval method.",
            wallet_connector_label(name)
        ),
        "gba-emulator" => "Play GBA games from Library.".to_string(),
        _ => manifest_description
            .unwrap_or_else(|| format!("Open {} from Home.", app_shell_title(name))),
    }
}

pub(crate) fn viewer_object_shell_title(name: &str, description: Option<&str>) -> String {
    if name == "archive-manager" {
        return "Archive".to_string();
    }
    let Some(description) = description.map(str::trim).filter(|value| !value.is_empty()) else {
        return title_case_capsule_name(name);
    };
    for separator in [" - ", " — ", ": "] {
        if let Some((title, _)) = description.split_once(separator) {
            let title = title.trim();
            if !title.is_empty() && title.len() <= 48 {
                return title.to_string();
            }
        }
    }
    title_case_capsule_name(name)
}

pub(crate) fn viewer_object_shell_description(viewer: &str, description: Option<&str>) -> String {
    description
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| format!("Open this object in {}.", app_shell_title(viewer)))
}

pub(super) fn home_state(data_dir: &std::path::Path) -> HomeState {
    let site = home_site_summary(data_dir);

    let identity = room_service_runtime_identity_profile(data_dir);
    let mut room_summary = crate::room_service::load_summary(data_dir).unwrap_or_default();
    if let Ok(hosted) = crate::browser_app_hosts::load_browser_app_hosted_endpoint(
        data_dir,
        crate::room_service::room_slug(),
    ) {
        room_summary.canonical_hosted_guest_url = hosted.canonical_url;
        room_summary.ephemeral_hosted_guest_url = hosted.ephemeral_url;
    }
    if let Ok(access) = crate::room_service::local_runtime_access(data_dir, identity.did.as_deref())
    {
        apply_room_access(&mut room_summary, access);
    }
    let people = home_people_summary(&room_summary, identity.did.as_deref());
    let services = home_services_summary(data_dir, &room_summary, &people);
    let mut notifications = crate::notifications::load_summary(data_dir).unwrap_or_default();
    // Legacy hosted-route prompts in the store are superseded by the owner's
    // private decisions (gateway_inbox::owner_hosted_routes).
    notifications.entries.retain(|entry| {
        !entry
            .action_ref
            .as_ref()
            .is_some_and(|action| action.action_id.starts_with("model-egress-approve:"))
    });
    notifications.unread_count = notifications
        .entries
        .iter()
        .filter(|entry| !entry.read)
        .count();
    notifications.attention_count = notifications
        .entries
        .iter()
        .filter(|entry| entry.severity == crate::notifications::NotificationSeverity::Attention)
        .count();

    HomeState {
        site,
        room: home_room_summary(room_summary),
        people,
        services,
        notifications: home_notifications_summary(notifications),
    }
}

fn home_site_summary(data_dir: &std::path::Path) -> HomeSiteSummary {
    let site_root = my_website_root_path(data_dir);
    let active_head = std::fs::read(edge_site_head_path(data_dir, MY_WEBSITE_URI))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<SiteHeadEnvelope>(&bytes).ok());
    let release_count = std::fs::read_dir(publisher_site_releases_dir(data_dir, MY_WEBSITE_URI))
        .ok()
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .filter(|entry| entry.path().extension().and_then(|ext| ext.to_str()) == Some("json"))
        .count();

    HomeSiteSummary {
        staged: site_root.join("index.html").exists(),
        root_uri: MY_WEBSITE_URI.to_string(),
        path: site_root.display().to_string(),
        active_release: active_head
            .as_ref()
            .and_then(|head| head.payload.release_name.clone()),
        active_channel: active_head
            .as_ref()
            .and_then(|head| head.payload.channel_name.clone()),
        active_bundle_cid: active_head
            .as_ref()
            .and_then(|head| head.payload.bundle_cid.clone()),
        release_count,
    }
}

fn home_room_summary(summary: crate::room_service::RoomSummary) -> HomeRoomSummary {
    HomeRoomSummary {
        latest_seq: summary.latest_seq,
        room_slug: summary.room_slug,
        title: summary.room_control.title,
        member_count: summary.room_control.member_count,
        active_member_count: summary.room_control.active_member_count,
        pending_count: summary.pending_count,
        active_session_count: summary.active_session_count,
        latest_request_name: summary.latest_request_name,
        latest_request_device: summary.latest_request_device,
        local_runtime_did: summary.local_runtime_did,
        local_runtime_role: summary.local_runtime_role.map(home_room_role_label),
        canonical_hosted_guest_url: summary.canonical_hosted_guest_url,
        ephemeral_hosted_guest_url: summary.ephemeral_hosted_guest_url,
        browser_access_allowed: summary.browser_access_allowed,
        browser_access_block_reason: summary.browser_access_block_reason,
        pending_requests: summary
            .pending_requests
            .into_iter()
            .map(|request| HomePendingRequestSummary {
                request_id: request.request_id,
                display_name: request.display_name,
                device_label: request.device_label,
                requested_at: request.requested_at,
            })
            .collect(),
        active_sessions: summary
            .active_sessions
            .into_iter()
            .map(|session| HomeActiveSessionSummary {
                display_name: session.display_name,
                device_label: session.device_label,
                approved_at: session.approved_at,
                last_seen_at: session.last_seen_at,
            })
            .collect(),
    }
}

fn home_people_summary(
    summary: &crate::room_service::RoomSummary,
    local_did: Option<&str>,
) -> HomePeopleSummary {
    let active_by_member = summary
        .active_participants
        .iter()
        .filter_map(|participant| {
            participant
                .member_did
                .as_deref()
                .map(|member_did| (member_did.to_string(), participant))
        })
        .collect::<BTreeMap<_, _>>();
    let mut contacts = summary
        .room_control
        .members
        .iter()
        .filter(|member| local_did != Some(member.member_did.as_str()))
        .map(|member| {
            let active = active_by_member.get(&member.member_did);
            let profile_card = member
                .profile_card
                .clone()
                .map(home_profile_card_from_room_profile);
            // A conversation member is named by its signed profile card or is
            // explicitly unverified. Session self-claims and invented role
            // names are not identity sources.
            let display_name = profile_card
                .as_ref()
                .map(|card| card.display_name.clone())
                .unwrap_or_else(|| HOME_PEOPLE_UNVERIFIED_MEMBER_NAME.to_string());
            HomePeopleContactSummary {
                contact_id: home_people_contact_id(&member.member_did),
                remote_profile_did: profile_card.as_ref().map(|card| card.profile_id.clone()),
                added_at: member.added_at,
                conversation_id: None,
                display_name,
                handle: profile_card.as_ref().and_then(|card| card.handle.clone()),
                relationship: "conversation".to_string(),
                can_message: true,
                device_label: active.map(|participant| participant.device_label.clone()),
                profile_card,
                last_seen_at: active.map(|participant| participant.last_seen_at),
                // Room membership rows have no presence basis of their own; a
                // room participant with an active session is the signal here.
                reachable: None,
                delivery_detail: None,
            }
        })
        .collect::<Vec<_>>();
    contacts.sort_by(|left, right| {
        left.display_name
            .to_lowercase()
            .cmp(&right.display_name.to_lowercase())
            .then_with(|| left.contact_id.cmp(&right.contact_id))
    });
    let service_offers = contacts
        .iter()
        .flat_map(home_service_offers_for_people_contact)
        .collect::<Vec<_>>();
    HomePeopleSummary {
        contact_count: contacts.len(),
        service_offer_count: service_offers.len(),
        contacts,
        service_offers,
        ..HomePeopleSummary::default()
    }
}

pub(super) fn home_service_offers_for_people_contact(
    contact: &HomePeopleContactSummary,
) -> Vec<HomeServiceOfferSummary> {
    let mut offers = Vec::new();
    if contact.can_message {
        offers.push(HomeServiceOfferSummary {
            schema: "elastos.service.offer/v1".to_string(),
            offer_id: format!("offer:{}:conversation", contact.contact_id),
            service_uri: "elastos://peer/conversation".to_string(),
            service_kind: "conversation".to_string(),
            display_name: format!("Chat with {}", contact.display_name),
            provider_uri: Some("elastos://carrier/conversation".to_string()),
            provider_label: "Conversation provider".to_string(),
            policy_summary: "Enabled for this accepted contact; Runtime keeps message transport behind the Chat capability.".to_string(),
            status: "enabled".to_string(),
            enabled: true,
            grant_required: false,
            grant_scope: "chat_room_contact".to_string(),
            capsule_contract: "chat-room -> Home launch grant -> room.access -> conversation provider".to_string(),
            source: "people_contact".to_string(),
            share_enabled: None,
            runtime_contract: None,
            contact_id: Some(contact.contact_id.clone()),
            capsule_hint: Some(CHAT_ROOM_CAPSULE_ID.to_string()),
            route: Some(format!("/apps/{CHAT_ROOM_CAPSULE_ID}/")),
        });
    }
    offers.push(HomeServiceOfferSummary {
        schema: "elastos.service.offer/v1".to_string(),
        offer_id: super::gateway_home_system::home_services_contact_offer_id(&contact.contact_id, "remote_exit"),
        service_uri: "elastos://peer/browser-exit".to_string(),
        service_kind: "remote_exit".to_string(),
        display_name: format!("{}'s Browser Exit", contact.display_name),
        provider_uri: Some("elastos://exit/remote-carrier".to_string()),
        provider_label: "Remote Exit".to_string(),
        policy_summary: "Request access from this person; a principal-scoped remote Exit grant must be installed before Browser can use it.".to_string(),
        status: "requestable".to_string(),
        enabled: false,
        grant_required: true,
        grant_scope: "principal_scoped_remote_exit_grant".to_string(),
        capsule_contract: "browser -> runtime capability -> remote Exit grant -> provider".to_string(),
        source: "people_contact".to_string(),
        share_enabled: None,
        runtime_contract: None,
        contact_id: Some(contact.contact_id.clone()),
        capsule_hint: Some("browser".to_string()),
        route: None,
    });
    offers.push(HomeServiceOfferSummary {
        schema: "elastos.service.offer/v1".to_string(),
        offer_id: super::gateway_home_system::home_services_contact_offer_id(&contact.contact_id, crate::carrier::ENGINE_SERVICE_KIND),
        service_uri: crate::carrier::ENGINE_SERVICE_URI.to_string(),
        service_kind: crate::carrier::ENGINE_SERVICE_KIND.to_string(),
        display_name: format!("{}'s Browser Engine", contact.display_name),
        provider_uri: Some("elastos://browser-engine/*".to_string()),
        provider_label: "Remote Engine".to_string(),
        policy_summary: "Ask this person to run Browser pages with a profile stored on their Runtime. They must share their Browser Engine in System > Sharing and approve in Inbox before Browser can use it. Your Runtime keeps control of the page and its selected Exit. Existing profiles require an approved transfer.".to_string(),
        status: "requestable".to_string(), enabled: false, grant_required: true,
        grant_scope: crate::carrier::browser_engine_binding::EXECUTION_SCOPE.to_string(),
        capsule_contract: "browser -> Runtime service grant -> owner-bound Engine page".to_string(),
        source: "people_contact".to_string(), share_enabled: None, runtime_contract: None,
        contact_id: Some(contact.contact_id.clone()), capsule_hint: Some("browser".to_string()), route: None,
    });
    offers.push(HomeServiceOfferSummary {
        schema: "elastos.service.offer/v1".to_string(),
        offer_id: super::gateway_home_system::home_services_contact_offer_id(&contact.contact_id, super::MODEL_SERVICE_KIND),
        service_uri: super::MODEL_SERVICE_URI.to_string(),
        service_kind: super::MODEL_SERVICE_KIND.to_string(),
        display_name: format!("{}'s AI model", contact.display_name),
        provider_uri: Some("elastos://model/*".to_string()),
        provider_label: "Remote model".to_string(),
        policy_summary: "Ask this person to run a shared AI model for you. Their Runtime keeps the keys and decides every request; your conversation stays on your Home.".to_string(),
        status: "requestable".to_string(),
        enabled: false,
        grant_required: true,
        grant_scope: super::MODEL_GRANT_SCOPE.to_string(),
        capsule_contract: "assistant -> Runtime service grant -> owner-bound model run".to_string(),
        source: "people_contact".to_string(),
        share_enabled: None,
        runtime_contract: None,
        contact_id: Some(contact.contact_id.clone()),
        capsule_hint: Some("assistant".to_string()),
        route: None,
    });
    offers
}

fn home_services_summary(
    data_dir: &std::path::Path,
    room_summary: &crate::room_service::RoomSummary,
    people: &HomePeopleSummary,
) -> HomeServicesSummary {
    let mut local_offers = home_local_service_offers(data_dir, room_summary);
    local_offers.sort_by(|left, right| {
        left.service_kind
            .cmp(&right.service_kind)
            .then_with(|| left.offer_id.cmp(&right.offer_id))
    });
    let mut remote_offers = people.service_offers.clone();
    remote_offers.extend(home_configured_remote_exit_offers(data_dir));
    remote_offers.sort_by(|left, right| {
        left.service_kind
            .cmp(&right.service_kind)
            .then_with(|| left.display_name.cmp(&right.display_name))
            .then_with(|| left.offer_id.cmp(&right.offer_id))
    });
    HomeServicesSummary {
        local_offer_count: local_offers.len(),
        remote_offer_count: remote_offers.len(),
        local_offers,
        remote_offers,
        ..HomeServicesSummary::default()
    }
}

pub(super) fn home_configured_remote_exit_offers(
    data_dir: &std::path::Path,
) -> Vec<HomeServiceOfferSummary> {
    let config_path = data_dir.join("config/exit-provider.json");
    let Some(exits) = std::fs::read_to_string(&config_path)
        .ok()
        .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok())
        .and_then(|config| {
            config
                .get("remote_carrier_exits")
                .and_then(serde_json::Value::as_array)
                .cloned()
        })
    else {
        return Vec::new();
    };
    exits
        .iter()
        .enumerate()
        .filter_map(home_configured_remote_exit_offer)
        .collect()
}

fn home_configured_remote_exit_offer(
    (index, exit): (usize, &serde_json::Value),
) -> Option<HomeServiceOfferSummary> {
    let id = home_configured_remote_exit_id(exit, index)?;
    let display_name = home_configured_remote_exit_display_name(&id);
    Some(HomeServiceOfferSummary {
        schema: "elastos.service.offer/v1".to_string(),
        offer_id: format!("configured:remote-exit:{id}"),
        service_uri: "elastos://exit/remote-carrier".to_string(),
        service_kind: "remote_exit".to_string(),
        display_name,
        provider_uri: Some("elastos://exit/remote-carrier".to_string()),
        provider_label: "Remote Exit".to_string(),
        policy_summary: "Installed remote Exit grant. Browser can use it through Runtime without exposing private route tickets to apps.".to_string(),
        status: "active".to_string(),
        enabled: true,
        grant_required: false,
        grant_scope: "installed_remote_carrier_exit_grant".to_string(),
        capsule_contract: "browser -> runtime capability -> installed remote Exit grant -> provider".to_string(),
        source: "configured_remote_exit".to_string(),
        share_enabled: None,
        runtime_contract: None,
        contact_id: None,
        capsule_hint: Some("browser".to_string()),
        route: Some("/apps/browser/".to_string()),
    })
}

fn home_configured_remote_exit_id(exit: &serde_json::Value, index: usize) -> Option<String> {
    let raw = exit
        .get("id")
        .and_then(serde_json::Value::as_str)
        .or_else(|| exit.get("grant_id").and_then(serde_json::Value::as_str))
        .unwrap_or("remote-carrier-exit");
    let sanitized = raw
        .trim()
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' || ch == ':' {
                ch
            } else {
                '-'
            }
        })
        .collect::<String>();
    let sanitized = sanitized.trim_matches('-').trim();
    if sanitized.is_empty() || sanitized.len() > 128 {
        return Some(format!("remote-carrier-exit-{index}"));
    }
    Some(sanitized.to_string())
}

fn home_configured_remote_exit_display_name(id: &str) -> String {
    let label = id
        .trim()
        .replace(['-', '_', ':'], " ")
        .split_whitespace()
        .map(|part| {
            let mut chars = part.chars();
            match chars.next() {
                Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
                None => String::new(),
            }
        })
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    if label.is_empty() {
        "Remote Browser Exit".to_string()
    } else {
        format!("{label} Browser Exit")
    }
}

fn home_browser_engine_runtime_contract(
    data_dir: &std::path::Path,
) -> HomeServiceRuntimeContractSummary {
    let mut display_modes = std::collections::BTreeSet::new();
    let mut guarantee_levels = std::collections::BTreeSet::new();
    let mut has_microvm = false;
    let mut has_remote_operator_vm = false;
    let mut has_policy_webview = false;
    let mut has_operator_rbi = false;
    let config_path = data_dir.join("config/browser-engine-adapter.json");

    let config = std::fs::read_to_string(&config_path)
        .ok()
        .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok());
    if let Some(adapters) = config
        .as_ref()
        .and_then(|value| value.get("adapters"))
        .and_then(|value| value.as_array())
    {
        for adapter in adapters {
            if let Some(modes) = adapter
                .get("display_modes")
                .and_then(|value| value.as_array())
            {
                for mode in modes.iter().filter_map(|value| value.as_str()) {
                    if home_browser_engine_supported_display_mode(mode) {
                        display_modes.insert(mode.to_string());
                    }
                }
            }
            let kind = adapter.get("kind").and_then(|value| value.as_str());
            match kind {
                Some("chromium_microvm") => {
                    has_microvm = true;
                    guarantee_levels.insert("mechanism_microvm".to_string());
                    if browser_engine_adapter_uses_remote_vm_launcher(adapter) {
                        has_remote_operator_vm = true;
                    }
                }
                Some("cef") | Some("webview2") | Some("geckoview") | Some("wkwebview") => {
                    has_policy_webview = true;
                    guarantee_levels.insert("policy_webview".to_string());
                }
                Some("selkies_gstreamer")
                | Some("hosted_remote_browser")
                | Some("chromium_headless")
                | Some("contract_proof") => {
                    has_operator_rbi = true;
                    guarantee_levels.insert("operator_rbi".to_string());
                }
                _ => {}
            }
        }
    }

    let backing_substrate = if has_remote_operator_vm {
        "remote_operator_vm"
    } else if has_microvm {
        "local_microvm"
    } else if has_policy_webview {
        "host_policy_webview"
    } else if has_operator_rbi {
        "operator_rbi"
    } else if config_path.is_file() {
        "configured_provider"
    } else {
        "installed_provider"
    };

    HomeServiceRuntimeContractSummary {
        schema: "elastos.service.runtime-contract/v1".to_string(),
        backing_substrate: backing_substrate.to_string(),
        supported_display_modes: display_modes.into_iter().collect(),
        supported_guarantee_levels: guarantee_levels.into_iter().collect(),
        direct_network: false,
        wallet_injection: false,
    }
}

fn home_browser_engine_supported_display_mode(mode: &str) -> bool {
    matches!(mode, "webrtc_remote_display" | "native_surface")
}

fn browser_engine_adapter_uses_remote_vm_launcher(adapter: &serde_json::Value) -> bool {
    let launcher = adapter
        .get("supervisor")
        .and_then(|value| value.get("env"))
        .and_then(|value| value.get("ELASTOS_BROWSER_VM_CONTROL_LAUNCHER"))
        .and_then(|value| value.as_str())
        .or_else(|| {
            adapter
                .get("supervisor")
                .and_then(|value| value.get("program"))
                .and_then(|value| value.as_str())
        })
        .unwrap_or_default();
    std::path::Path::new(launcher)
        .file_name()
        .and_then(|value| value.to_str())
        .map(|name| name.starts_with("browser-vm-remote-vz-launcher"))
        .unwrap_or(false)
}

fn home_local_service_offers(
    data_dir: &std::path::Path,
    room_summary: &crate::room_service::RoomSummary,
) -> Vec<HomeServiceOfferSummary> {
    let mut offers = Vec::new();
    let conversation_status = if room_summary.local_runtime_did.is_none() {
        "identity_required"
    } else if room_summary.browser_access_allowed {
        "available"
    } else {
        "blocked"
    };
    let conversation_policy = room_summary
        .browser_access_block_reason
        .clone()
        .unwrap_or_else(|| "Your Runtime can host trusted People conversations; guests still need invite approval and Chat capability.".to_string());
    offers.push(HomeServiceOfferSummary {
        schema: "elastos.service.offer/v1".to_string(),
        offer_id: "local:carrier:conversation-host".to_string(),
        service_uri: "elastos://carrier/conversation".to_string(),
        service_kind: "conversation_host".to_string(),
        display_name: "Conversation hosting".to_string(),
        provider_uri: Some("elastos://carrier/room".to_string()),
        provider_label: "Conversation provider".to_string(),
        policy_summary: conversation_policy,
        status: conversation_status.to_string(),
        enabled: room_summary.local_runtime_did.is_some() && room_summary.browser_access_allowed,
        grant_required: true,
        grant_scope: "room.access".to_string(),
        capsule_contract: "chat-room -> room.access -> conversation provider".to_string(),
        source: "local_runtime".to_string(),
        share_enabled: None,
        runtime_contract: None,
        contact_id: None,
        capsule_hint: Some(CHAT_ROOM_CAPSULE_ID.to_string()),
        route: Some(format!("/apps/{CHAT_ROOM_CAPSULE_ID}/")),
    });
    if data_dir.join("config/exit-provider.json").is_file() {
        offers.push(HomeServiceOfferSummary {
            schema: "elastos.service.offer/v1".to_string(),
            offer_id: "local:provider:browser-exit".to_string(),
            service_uri: "localhost://exit/browser".to_string(),
            service_kind: "remote_exit".to_string(),
            display_name: "Browser Exit node".to_string(),
            provider_uri: Some("localhost://exit/*".to_string()),
            provider_label: "Exit provider".to_string(),
            policy_summary: "Can be offered to trusted people; Exit provider enforces destination policy, quotas, audit, and principal-scoped grants.".to_string(),
            status: "configured".to_string(),
            enabled: true,
            grant_required: true,
            grant_scope: "principal_scoped_exit_grant".to_string(),
            capsule_contract: "browser -> net capability -> exit grant -> Exit provider".to_string(),
            source: "local_provider".to_string(),
            share_enabled: None,
            runtime_contract: None,
            contact_id: None,
            capsule_hint: Some("browser".to_string()),
            route: None,
        });
    }
    if data_dir
        .join("config/browser-engine-adapter.json")
        .is_file()
        || data_dir.join("bin/browser-engine-adapter").is_file()
    {
        let runtime_contract = home_browser_engine_runtime_contract(data_dir);
        let policy_summary = match runtime_contract.backing_substrate.as_str() {
            "remote_operator_vm" => "Delegates Browser pages to an approved remote VM provider through a local Runtime-facing control socket; provider enforces display/input/stream receipts and no direct network or wallet authority.",
            "local_microvm" => "Runs isolated Browser pages through a local VM substrate and Runtime-mediated Exit streams; provider enforces display/input/stream receipts and no direct network or wallet authority.",
            _ => "Runs Browser pages only through the Browser Engine Adapter contract; provider must prove display/input/stream receipts and no direct network or wallet authority.",
        };
        offers.push(HomeServiceOfferSummary {
            schema: "elastos.service.offer/v1".to_string(),
            offer_id: "local:provider:browser-engine".to_string(),
            service_uri: "localhost://browser-engine/launch".to_string(),
            service_kind: "browser_engine".to_string(),
            display_name: "Browser Engine".to_string(),
            provider_uri: Some("localhost://browser-engine/*".to_string()),
            provider_label: "Browser Engine Adapter".to_string(),
            policy_summary: policy_summary.to_string(),
            status: "configured".to_string(),
            enabled: true,
            grant_required: true,
            grant_scope: "principal_scoped_browser_engine_grant".to_string(),
            capsule_contract: "browser -> browser-engine capability -> Browser Engine Adapter"
                .to_string(),
            source: "local_provider".to_string(),
            share_enabled: None,
            runtime_contract: Some(runtime_contract),
            contact_id: None,
            capsule_hint: Some("browser".to_string()),
            route: Some("/apps/browser/".to_string()),
        });
    }
    if data_dir.join("bin/model-provider").is_file() {
        offers.push(HomeServiceOfferSummary {
            schema: "elastos.service.offer/v1".to_string(),
            offer_id: super::MODEL_LOCAL_OFFER.to_string(),
            service_uri: "localhost://model/offers".to_string(),
            service_kind: super::MODEL_SERVICE_KIND.to_string(),
            display_name: "AI model".to_string(),
            provider_uri: Some("localhost://model/*".to_string()),
            provider_label: "Model provider".to_string(),
            policy_summary: "Share your local AI model with accepted contacts. Each request needs your approval in Inbox. Hosted connections stay private until you enable Share for that provider and model after the terms check. This Runtime decides every run and can revoke access.".to_string(),
            status: "configured".to_string(),
            enabled: true,
            grant_required: true,
            grant_scope: super::MODEL_GRANT_SCOPE.to_string(),
            capsule_contract: "assistant -> model capability -> model provider".to_string(),
            source: "local_provider".to_string(),
            share_enabled: None,
            runtime_contract: None,
            contact_id: None,
            capsule_hint: Some("assistant".to_string()),
            route: Some("/apps/assistant/".to_string()),
        });
    }
    if let Ok(cards) = crate::api::hosted_model_share_cards(data_dir) {
        for card in cards {
            let status = if card.share_enabled {
                "configured"
            } else {
                "available"
            };
            offers.push(HomeServiceOfferSummary {
                schema: "elastos.service.offer/v1".to_string(),
                offer_id: card.offer_id,
                service_uri: super::MODEL_SERVICE_URI.to_string(),
                service_kind: super::MODEL_SERVICE_KIND.to_string(),
                display_name: if card.name.is_empty() {
                    format!("{} {}", card.processor, card.model)
                } else {
                    card.name
                },
                provider_uri: Some("localhost://model/*".to_string()),
                provider_label: card.processor,
                policy_summary: card.terms_summary,
                status: status.to_string(),
                enabled: true,
                grant_required: true,
                grant_scope: super::MODEL_GRANT_SCOPE.to_string(),
                capsule_contract: "assistant -> model capability -> model provider".to_string(),
                source: "hosted_connection".to_string(),
                share_enabled: Some(card.share_enabled),
                runtime_contract: None,
                contact_id: None,
                capsule_hint: Some("assistant".to_string()),
                route: Some("/apps/assistant/".to_string()),
            });
        }
    }
    if data_dir.join("bin/ipfs-provider").is_file() {
        offers.push(HomeServiceOfferSummary {
            schema: "elastos.service.offer/v1".to_string(),
            offer_id: "local:provider:content-availability".to_string(),
            service_uri: "elastos://content/availability".to_string(),
            service_kind: "content_availability".to_string(),
            display_name: "Content availability".to_string(),
            provider_uri: Some("elastos://content/*".to_string()),
            provider_label: "Content provider / IPFS backend".to_string(),
            policy_summary: "Pins and republishes selected content through provider-owned availability policy; capsules use content grants instead of raw IPFS authority.".to_string(),
            status: "configured".to_string(),
            enabled: true,
            grant_required: true,
            grant_scope: "principal_scoped_content_grant".to_string(),
            capsule_contract: "capsule -> content capability -> availability provider -> ipfs-provider".to_string(),
            source: "local_provider".to_string(),
            share_enabled: None,
            runtime_contract: None,
            contact_id: None,
            capsule_hint: Some(LIBRARY_CAPSULE_ID.to_string()),
            route: Some(format!("/apps/{LIBRARY_CAPSULE_ID}/")),
        });
    }
    if data_dir.join("bin/object-provider").is_file() {
        offers.push(HomeServiceOfferSummary {
            schema: "elastos.service.offer/v1".to_string(),
            offer_id: "local:provider:object-storage".to_string(),
            service_uri: "localhost://object/storage".to_string(),
            service_kind: "object_storage".to_string(),
            display_name: "Object storage".to_string(),
            provider_uri: Some("localhost://object/*".to_string()),
            provider_label: "Object provider".to_string(),
            policy_summary: "Can back spaces and shares; Object provider enforces namespace grants before capsules read or write.".to_string(),
            status: "configured".to_string(),
            enabled: true,
            grant_required: true,
            grant_scope: "principal_scoped_object_grant".to_string(),
            capsule_contract: "capsule -> object capability -> Object provider".to_string(),
            source: "local_provider".to_string(),
            share_enabled: None,
            runtime_contract: None,
            contact_id: None,
            capsule_hint: Some(LIBRARY_CAPSULE_ID.to_string()),
            route: Some(format!("/apps/{LIBRARY_CAPSULE_ID}/")),
        });
    }
    if data_dir.join("bin/webspace-provider").is_file() {
        offers.push(HomeServiceOfferSummary {
            schema: "elastos.service.offer/v1".to_string(),
            offer_id: "local:provider:webspace-hosting".to_string(),
            service_uri: "localhost://site/hosting".to_string(),
            service_kind: "webspace_hosting".to_string(),
            display_name: "Webspace hosting".to_string(),
            provider_uri: Some("localhost://webspace/*".to_string()),
            provider_label: "Webspace provider".to_string(),
            policy_summary: "Can publish selected site objects; Webspace provider enforces release, quota, and publication grants.".to_string(),
            status: "configured".to_string(),
            enabled: true,
            grant_required: true,
            grant_scope: "principal_scoped_webspace_grant".to_string(),
            capsule_contract: "capsule -> publish capability -> Webspace provider".to_string(),
            source: "local_provider".to_string(),
            share_enabled: None,
            runtime_contract: None,
            contact_id: None,
            capsule_hint: None,
            route: None,
        });
    }
    offers
}

fn home_profile_card_from_room_profile(
    card: crate::room_service::RoomProfileCardView,
) -> HomeProfileCardSummary {
    HomeProfileCardSummary {
        schema: card.schema,
        profile_id: card.profile_id,
        display_name: card.display_name,
        handle: card.handle,
        updated_at: card.updated_at,
    }
}

/// The one honest name for a member row with no signed profile card. Chat
/// renders the same marker for `profile_verified: false` rows.
pub(super) const HOME_PEOPLE_UNVERIFIED_MEMBER_NAME: &str = "Unverified device";

pub(super) fn home_people_contact_id(member_did: &str) -> String {
    let digest = Sha256::digest(format!("elastos.people.contact.v1:{member_did}").as_bytes());
    format!("contact:{}", hex::encode(&digest[..12]))
}

fn home_room_role_label(role: crate::room_service::RoomRole) -> String {
    match role {
        crate::room_service::RoomRole::Owner => "owner",
        crate::room_service::RoomRole::Admin => "admin",
        crate::room_service::RoomRole::Member => "member",
    }
    .to_string()
}

pub(super) fn home_notifications_summary(
    summary: crate::notifications::NotificationSummary,
) -> HomeNotificationsSummary {
    HomeNotificationsSummary {
        unread_count: summary.unread_count,
        attention_count: summary.attention_count,
        entries: summary
            .entries
            .into_iter()
            .map(|entry| HomeNotificationEntrySummary {
                requesting_origin: None,
                id: entry.id,
                source_app: entry.source_app,
                kind: entry.kind,
                title: entry.title,
                body: entry.body,
                action_ref: entry
                    .action_ref
                    .map(|action_ref| HomeNotificationActionSummary {
                        app: action_ref.app,
                        action_id: action_ref.action_id,
                    }),
                severity: home_notification_severity(entry.severity).to_string(),
                read: entry.read,
                created_at: entry.created_at,
                passkey_approval: entry.passkey_approval,
                step_up_request: entry.step_up_request,
                ..Default::default()
            })
            .collect(),
    }
}

fn home_notification_severity(
    severity: crate::notifications::NotificationSeverity,
) -> &'static str {
    match severity {
        crate::notifications::NotificationSeverity::Info => "info",
        crate::notifications::NotificationSeverity::Attention => "attention",
        crate::notifications::NotificationSeverity::Critical => "critical",
    }
}

#[derive(Deserialize)]
struct HomeAttachResponse {
    token: String,
}

#[derive(Deserialize)]
struct HomeCapsulesResponse {
    capsules: Vec<HomeCapsuleInfo>,
}

#[derive(Deserialize)]
struct HomeCapsuleInfo {
    name: String,
    status: Option<String>,
}

pub(super) async fn home_runtime_summary(data_dir: &std::path::Path) -> HomeRuntimeSummary {
    let Some(coords) = load_live_runtime_coords(data_dir).await else {
        return HomeRuntimeSummary {
            running: false,
            note: Some("No active local runtime".to_string()),
            ..HomeRuntimeSummary::default()
        };
    };

    let client = match crate::tls_provider::reqwest_loopback_client_builder()
        .timeout(Duration::from_secs(3))
        .build()
    {
        Ok(client) => client,
        Err(err) => {
            return HomeRuntimeSummary {
                running: true,
                kind: Some(coords.runtime_kind.clone()),
                api_url: Some(coords.api_url.clone()),
                pid: Some(coords.pid),
                note: Some(format!("Runtime client unavailable: {err}")),
                ..HomeRuntimeSummary::default()
            };
        }
    };

    let mut runtime = HomeRuntimeSummary {
        running: true,
        kind: Some(coords.runtime_kind.clone()),
        version: Some(GATEWAY_VERSION.to_string()),
        api_url: Some(coords.api_url.clone()),
        pid: Some(coords.pid),
        running_capsules: Vec::new(),
        ..HomeRuntimeSummary::default()
    };

    let home_token = match home_attach_shell(&client, &coords.api_url, &coords.attach_secret).await
    {
        Ok(token) => token,
        Err(err) => {
            runtime.note = Some(format!("Runtime attach failed: {err}"));
            return runtime;
        }
    };

    match home_list_runtime_capsules(&client, &coords.api_url, &home_token).await {
        Ok(capsules) => runtime.running_capsules = capsules,
        Err(err) => {
            runtime.note = Some(format!(
                "Runtime attached, but capsule list is unavailable: {err}"
            ))
        }
    }

    runtime
}

pub(super) async fn ensure_home_runtime(data_dir: &std::path::Path) -> HomeRuntimeSummary {
    match crate::runtime_control::ensure_runtime_for_home(data_dir).await {
        Ok(_) => home_runtime_summary(data_dir).await,
        Err(err) => HomeRuntimeSummary {
            running: false,
            note: Some(format!("Managed local runtime could not start: {err}")),
            ..HomeRuntimeSummary::default()
        },
    }
}

pub(in crate::api) async fn load_live_runtime_coords(
    data_dir: &std::path::Path,
) -> Option<crate::runtime_control::RuntimeCoords> {
    let path = crate::runtime_control::home_runtime_coord_path(data_dir);
    crate::runtime_control::read_runtime_coords(&path).await
}

/// A gateway write is complete after the managed Home and all watched agent
/// Runtimes have enforced it. Give each Runtime its stop even if another fails.
/// Retrying a durable batch repeats the sweep if the previous POST failed.
pub async fn record_home_revocations(
    data_dir: &FsPath,
    notices: &[crate::signature_envelope::EnvelopeV1],
) -> anyhow::Result<Vec<String>> {
    crate::bundle_revocation::record_revocations(data_dir, notices)?;
    enforce_home_revocations(data_dir).await
}

/// Every Runtime of this Home stops what is withdrawn and what comes from a
/// publisher whom it does not trust any more.
pub(super) async fn enforce_home_revocations(data_dir: &FsPath) -> anyhow::Result<Vec<String>> {
    crate::connection_module::stop_if_revoked(data_dir).await;
    stop_on_every_runtime(data_dir, HomeStop::Revoked).await
}

/// What Home asks every Runtime of this Home to stop.
#[derive(Clone, Copy)]
enum HomeStop<'a> {
    Revoked,
    App(&'a crate::app_install::Removal),
}

/// The managed Home, the agent Runtimes in this process, and one in another
/// process. Each gets its stop even if another fails.
async fn stop_on_every_runtime(
    data_dir: &FsPath,
    what: HomeStop<'_>,
) -> anyhow::Result<Vec<String>> {
    let planes = crate::api::agent_plane::watched_runtimes(data_dir);
    let dial_remote = planes.is_empty();
    let agents = planes.iter().map(|runtime| async move {
        match what {
            HomeStop::Revoked => runtime.stop_revoked_bundles(data_dir).await,
            HomeStop::App(app) => {
                let (did, name) = (&app.publisher_did, &app.app_name);
                runtime
                    .stop_installed_app(did, name, app.install_number)
                    .await
            }
        }
    });
    let (home, agents, remote) = tokio::join!(
        enforce_managed_runtime_revocations(data_dir, what),
        futures_util::future::join_all(agents),
        enforce_remote_agent_plane(data_dir, dial_remote, what),
    );
    let mut stopped = home?;
    stopped.extend(remote?);
    for result in agents {
        stopped.extend(result?);
    }
    stopped.sort();
    Ok(stopped)
}

/// The owner removes an app: its running copies stop and lose their rights, and
/// it leaves the list. A withdrawal is kept elsewhere and still blocks the
/// bundle if the app is installed again. Saved data always stays. Returns
/// whether every copy has stopped; if not, the next start of Home ends it.
pub(super) async fn remove_home_app(
    data_dir: &FsPath,
    removal: crate::app_install::Removal,
) -> anyhow::Result<bool> {
    let dir = crate::runtime::shared_home_bundle_and_trust_dir(data_dir);
    removal.listed(&crate::app_install::list_installed_apps(&dir)?)?;
    stop_on_every_runtime(data_dir, HomeStop::App(&removal)).await?;
    crate::app_install::begin_removal(&dir, &removal)?;
    // The removal is written down, so from here on there is only forward.
    let ended = end_home_removal(data_dir, &removal).await;
    Ok(ended
        .inspect_err(
            |error| tracing::warn!(%error, app = %removal.app_name, "Not every copy stopped"),
        )
        .is_ok())
}

async fn end_home_removal(
    data_dir: &FsPath,
    removal: &crate::app_install::Removal,
) -> anyhow::Result<()> {
    // A copy that registered before the app left the list ends here. A later
    // one reads the list again and ends itself.
    stop_on_every_runtime(data_dir, HomeStop::App(removal)).await?;
    let dir = crate::runtime::shared_home_bundle_and_trust_dir(data_dir);
    crate::app_install::end_removal(&dir, removal)
}

/// End the removals a stopped Home left halfway.
pub(crate) async fn end_open_removals(data_dir: &FsPath) -> anyhow::Result<()> {
    // One that fails does not keep the others waiting.
    let mut left = Vec::new();
    for removal in crate::app_install::open_removals(data_dir)? {
        if let Err(error) = end_home_removal(data_dir, &removal).await {
            left.push(format!("{}: {error:#}", removal.app_name));
        }
    }
    anyhow::ensure!(
        left.is_empty(),
        "These removals wait for the next start: {}",
        left.join("; ")
    );
    Ok(())
}

async fn enforce_remote_agent_plane(
    data_dir: &FsPath,
    dial: bool,
    what: HomeStop<'_>,
) -> anyhow::Result<Vec<String>> {
    if !dial {
        return Ok(Vec::new());
    }
    #[cfg(unix)]
    {
        let Some(coords) = crate::api::agent_plane::remote_plane_coords(data_dir)? else {
            return Ok(Vec::new());
        };
        return post_enforce_revocations(&coords.api_url, &coords.attach_secret, what).await;
    }
    #[cfg(not(unix))]
    {
        let _ = (data_dir, what);
        Ok(Vec::new())
    }
}

async fn post_enforce_revocations(
    api_url: &str,
    attach_secret: &str,
    what: HomeStop<'_>,
) -> anyhow::Result<Vec<String>> {
    let client = crate::tls_provider::reqwest_loopback_client_builder()
        .timeout(Duration::from_secs(60))
        .build()?;
    let token = home_attach_shell(&client, api_url, attach_secret).await?;
    let request = match what {
        HomeStop::Revoked => client.post(format!("{api_url}/api/capsules/enforce-revocations")),
        HomeStop::App(app) => client
            .post(format!("{api_url}/api/capsules/stop-app"))
            .json(&crate::api::routes::StopAppRequest {
                publisher_did: app.publisher_did.clone(),
                app_name: app.app_name.clone(),
                install_number: app.install_number,
            }),
    };
    Ok(request
        .bearer_auth(token)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?)
}

/// A surviving child may have missed a stop between the durable write and
/// the gateway exit. Attach to it without starting a new Runtime.
pub(super) fn sweep_on_gateway_start(data_dir: &FsPath) {
    let dir = data_dir.to_owned();
    tokio::spawn(async move {
        if !crate::host_lock::process_holds_host_lock(&dir) {
            return;
        }
        if let Err(error) = enforce_home_revocations(&dir).await {
            tracing::warn!(%error, "Could not reconcile Home revocations at startup");
        }
        if let Err(error) = end_open_removals(&dir).await {
            tracing::warn!(%error, "Could not end an earlier app removal at startup");
        }
    });
}

async fn enforce_managed_runtime_revocations(
    data_dir: &FsPath,
    what: HomeStop<'_>,
) -> anyhow::Result<Vec<String>> {
    let Some(coords) = load_live_runtime_coords(data_dir).await else {
        anyhow::ensure!(
            !crate::runtime_control::home_runtime_coord_path(data_dir).try_exists()?,
            "Managed Home Runtime is unreachable"
        );
        return Ok(Vec::new());
    };
    anyhow::ensure!(
        coords.runtime_kind == crate::runtime_control::RUNTIME_KIND_MANAGED_HOME,
        "Expected the managed Home Runtime"
    );
    post_enforce_revocations(&coords.api_url, &coords.attach_secret, what).await
}

pub(super) async fn home_attach_shell(
    client: &reqwest::Client,
    api_url: &str,
    attach_secret: &str,
) -> anyhow::Result<String> {
    gateway_attach_runtime_token(client, api_url, attach_secret, "shell").await
}

pub(in crate::api) async fn gateway_attach_runtime_token(
    client: &reqwest::Client,
    api_url: &str,
    attach_secret: &str,
    scope: &str,
) -> anyhow::Result<String> {
    Ok(client
        .post(format!("{}/api/auth/attach", api_url))
        .json(&serde_json::json!({
            "secret": attach_secret,
            "scope": scope,
        }))
        .send()
        .await?
        .error_for_status()?
        .json::<HomeAttachResponse>()
        .await?
        .token)
}

async fn home_list_runtime_capsules(
    client: &reqwest::Client,
    api_url: &str,
    home_token: &str,
) -> anyhow::Result<Vec<String>> {
    let response = client
        .get(format!("{}/api/capsules", api_url))
        .header(AUTHORIZATION, format!("Bearer {home_token}"))
        .send()
        .await?
        .error_for_status()?
        .json::<HomeCapsulesResponse>()
        .await?;
    let mut names = response
        .capsules
        .into_iter()
        .filter(|capsule| !matches!(capsule.status.as_deref(), Some("stopped" | "failed")))
        .map(|capsule| capsule.name)
        .collect::<Vec<_>>();
    names.sort();
    Ok(names)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn home_launch_deadline_reports_an_unconfirmed_result() {
        let start = tokio::time::Instant::now();
        let Err((status, Json(body))): HomeLaunchResult = finish_home_launch(async {
            mark_home_launch_dispatched();
            std::future::pending().await
        })
        .await
        else {
            panic!("a missing answer cannot confirm a launch");
        };
        assert_eq!(start.elapsed().as_secs(), 300);
        assert_eq!(status, StatusCode::GATEWAY_TIMEOUT);
        assert_eq!(body["code"], "launch_unconfirmed");
        assert_eq!(body["error"], "Home could not confirm that the app opened.");
        assert!(body.get("route").is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn home_launch_deadline_before_dispatch_reports_not_started() {
        let start = tokio::time::Instant::now();
        let Err((status, Json(body))): HomeLaunchResult = finish_home_launch(async {
            // A refused POST at the reply margin still counts as unsent at 300 s.
            tokio::time::advance(Duration::from_secs(299)).await;
            let client = home_launch_client().unwrap();
            let err = post_runtime_capsule(
                &client,
                "http://127.0.0.1:0",
                "fixture",
                serde_json::json!({}),
            )
            .await
            .unwrap_err();
            assert_eq!(err.to_string(), "runtime_launch_deadline");
            std::future::pending().await
        })
        .await
        else {
            panic!("a stalled startup cannot launch the app");
        };
        assert_eq!(start.elapsed().as_secs(), 300);
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(body["code"], "runtime_launch_deadline");
        assert_eq!(body["error"], "The app did not start. Home ran out of time before it could send the request. Try again.");
        assert!(body.get("route").is_none());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn home_launch_unconfirmed_status_is_not_launched() {
        use super::super::gateway_tests::home_system::launch_documents_with_runtime;
        let (warnings, _guard) = capture_launch_warnings();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let app = Router::new()
            .route("/api/health", get(|| async { StatusCode::OK }))
            .route(
                "/api/auth/attach",
                post(|| async { Json(serde_json::json!({"token":"fixture"})) }),
            )
            .route("/api/capsules", post(|| async { r#"{"id":"incomplete"# }));
        let (status, body) = tokio::select! {
            _ = async { axum::serve(listener, app).await.unwrap() } => panic!("server exited"),
            result = launch_documents_with_runtime(&url) => result,
        };
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["launch_status"], "unconfirmed", "{body}");
        assert_eq!(body["launch_detail"], "launch_unconfirmed");
        assert!(body.get("capsule_id").is_none());
        let log = String::from_utf8(warnings.lock().unwrap().clone()).unwrap();
        assert!(log.contains("Home capsule launch decode error"), "{log}");
        assert!(
            !log.contains("Home capsule launch transport error"),
            "{log}"
        );
    }

    fn assert_unconfirmed(outcome: GatewayRuntimeLaunchOutcome) {
        assert_eq!(outcome.status, "unconfirmed");
        assert_eq!(outcome.detail.as_deref(), Some("launch_unconfirmed"));
        assert!(outcome.capsule_id.is_none());
    }

    #[tokio::test]
    async fn home_launch_distinguishes_refusal_lost_reply_and_timeout_without_replay() {
        use tokio::io::AsyncReadExt as _;
        use tokio::time::{self, timeout, Instant};

        let (warnings, _guard) = capture_launch_warnings();
        let client = home_launch_client().unwrap();
        let socket = tokio::net::TcpSocket::new_v4().unwrap();
        socket.bind("127.0.0.1:0".parse().unwrap()).unwrap();
        let url = format!("http://{}", socket.local_addr().unwrap());
        let launch = || post_runtime_capsule(&client, &url, "fixture-token", serde_json::json!({}));
        let refused = launch().await.unwrap();
        assert_eq!(refused.status, "failed");
        assert_eq!(refused.detail.as_deref(), Some("runtime_unavailable"));
        assert!(refused.capsule_id.is_none());

        let listener = socket.listen(1).unwrap();
        let receive = || async {
            let (mut stream, _) = listener.accept().await.unwrap();
            assert_eq!(stream.read_u8().await.unwrap(), b'P');
            stream
        };
        let lost = async { tokio::join!(launch(), async { drop(receive().await) }).0 };
        let result = timeout(Duration::from_secs(95), lost).await.unwrap();
        assert_unconfirmed(result.unwrap());
        let next = || timeout(Duration::from_millis(10), listener.accept());
        assert!(next().await.is_err());

        // Spend 100 s before dispatch. Poll the POST first to set its timer
        // before resuming real time for the loopback connection.
        time::pause();
        let start = Instant::now();
        let mut refusal = None;
        let deadline: HomeLaunchResult = finish_home_launch(async {
            time::advance(Duration::from_secs(100)).await;
            let mut post = std::pin::pin!(launch());
            let _stream = tokio::select! {
                biased;
                result = &mut post => panic!("early result: {result:?}"),
                stream = async {
                    time::resume();
                    timeout(Duration::from_secs(95), receive()).await
                } => stream.unwrap(),
            };
            time::pause();
            let before = start + Duration::from_secs(298);
            assert!(time::timeout_at(before, &mut post).await.is_err());
            assert_unconfirmed(post.await.unwrap());
            assert_eq!(start.elapsed().as_secs(), 299);
            assert!(next().await.is_err());
            refusal = launch().await.err();
            std::future::pending().await
        })
        .await;
        let Err((status, Json(body))) = deadline else {
            panic!("a stalled reply cannot confirm a launch");
        };
        assert_eq!(status, StatusCode::GATEWAY_TIMEOUT);
        assert_eq!(body["code"], "launch_unconfirmed");
        assert_eq!(refusal.unwrap().to_string(), "runtime_launch_deadline");
        assert!(next().await.is_err());
        let log = String::from_utf8(warnings.lock().unwrap().clone()).unwrap();
        let fields = "elapsed_ms= limit_s=199 limit_s=299 connect=true timeout=false connect=false timeout=true cause=";
        for field in fields.split_whitespace() {
            assert!(log.contains(field), "{field}: {log}");
        }
        assert!(log.contains("Home capsule launch transport error"), "{log}");
        assert!(!log.contains(&url), "{log}");
    }

    #[tokio::test]
    async fn home_launch_neither_follows_a_redirect_nor_accepts_an_incomplete_reply() {
        use serde_json::json;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let reply = |Json(redirect): Json<bool>| async move {
            if redirect {
                axum::response::Redirect::temporary("/replay").into_response()
            } else {
                r#"{"id":"truncated"#.into_response()
            }
        };
        let app = Router::new()
            .route("/api/capsules", post(reply))
            .route("/replay", post(|| async { Json(json!({"id":"second"})) }));
        let client = home_launch_client().unwrap();
        let launch =
            |redirect: bool| post_runtime_capsule(&client, &url, "fixture", json!(redirect));
        tokio::select! {
            _ = async { axum::serve(listener, app).await.unwrap() } => panic!("server exited"),
            _ = async {
                let error = launch(true).await.unwrap_err();
                assert!(error.to_string().contains("307 Temporary Redirect"));
                assert_unconfirmed(launch(false).await.unwrap());
            } => {}
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn home_launch_stops_before_dispatch_if_runtime_or_shell_is_unavailable() {
        use serde_json::json;
        let dir = tempfile::tempdir().unwrap();
        let launch = || send_runtime_capsule_launch(dir.path(), json!({}));
        let unavailable = launch().await.unwrap_err();
        assert_eq!(unavailable.to_string(), "runtime_unavailable");
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        std::fs::write(
            crate::runtime_control::home_runtime_coord_path(dir.path()),
            json!({"api_url": format!("http://{}", listener.local_addr().unwrap()),
                "pid": std::process::id(), "attach_secret": "fixture"})
            .to_string(),
        )
        .unwrap();
        let attach = |Json(body): Json<serde_json::Value>| async move {
            if body["scope"] == "shell" {
                StatusCode::FORBIDDEN
            } else {
                StatusCode::OK
            }
        };
        let app = Router::new()
            .route("/api/health", get(|| async { StatusCode::OK }))
            .route("/api/auth/attach", post(attach));
        tokio::select! {
            _ = async { axum::serve(listener, app).await.unwrap() } => panic!("server exited"),
            result = launch() => assert_eq!(result.unwrap_err().to_string(), "runtime_attach_failed"),
        }
    }

    /// The Runtime of the open apps answers when Home finds it, and then no more.
    /// The page gets the sentence for that, for an app of this Home and for one
    /// that a person installed. Home has not started another Runtime.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_launch_says_that_a_silent_runtime_was_left_running() {
        use super::super::gateway_tests::{r8d_passkey_rows::passkey_person, test_state};
        use std::sync::atomic::{AtomicUsize, Ordering};
        let mut told = Vec::new();
        for active_cid in [None, Some("test-cid")] {
            let person = passkey_person(HOME_CAPSULE_ID);
            let dir = person.parent.path();
            let _home = test_state(dir);
            // 0: not found yet, 1: found, 2: silent.
            let state = std::sync::Arc::new(AtomicUsize::new(0));
            let found = state.clone();
            let health = move || {
                let before = state.load(Ordering::SeqCst);
                if before == 1 {
                    // No answer comes any more, so the clock may run ahead.
                    state.store(2, Ordering::SeqCst);
                    tokio::time::pause();
                }
                async move {
                    if before > 0 {
                        std::future::pending::<()>().await;
                    }
                    StatusCode::OK
                }
            };
            let attach = move || {
                found.store(1, Ordering::SeqCst);
                async { Json(serde_json::json!({"token":"fixture"})) }
            };
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let coords = serde_json::json!({
                "api_url": format!("http://{}", listener.local_addr().unwrap()),
                "pid": std::process::id(), "attach_secret": "fixture",
                "runtime_kind": crate::runtime_control::RUNTIME_KIND_MANAGED_HOME,
            })
            .to_string();
            let path = crate::runtime_control::home_runtime_coord_path(dir);
            std::fs::write(&path, &coords).unwrap();
            let app = Router::new()
                .route("/api/health", get(health))
                .route("/api/auth/attach", post(attach));
            let launch = launch_runtime_backed_home_target(
                dir,
                "system",
                &person.ctx,
                None,
                active_cid,
                None,
            );
            let outcome = tokio::select! {
                _ = async { axum::serve(listener, app).await.unwrap() } => panic!("server exited"),
                outcome = launch => outcome.unwrap().unwrap(),
            };
            tokio::time::resume();
            assert!(outcome.capsule_id.is_none());
            assert_eq!(std::fs::read_to_string(&path).unwrap(), coords);
            told.push((outcome.status, outcome.detail.unwrap()));
        }
        let sentence = "Runtime gave no answer for 120 seconds. It was left running, and so were the open apps. Try again in a moment. If this goes on, save your work and restart Home.";
        let expected = ("runtime_left_running".to_string(), sentence.to_string());
        assert_eq!(told, [expected.clone(), expected]);
    }

    #[test]
    fn plain_runtime_refusal_keeps_http_cause() {
        let error = runtime_launch_response(StatusCode::FORBIDDEN, "Home is unavailable.")
            .err()
            .unwrap();
        assert_eq!(
            error.to_string(),
            "runtime launch failed (403 Forbidden): Home is unavailable."
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn installed_app_launch_logs_runtime_refusal() {
        use super::super::gateway_tests::r8d_passkey_rows::passkey_person;
        let person = passkey_person(HOME_CAPSULE_ID);
        let runtime = axum::Router::new().route(
            "/api/capsules",
            axum::routing::post(|| async {
                (StatusCode::FORBIDDEN, "Select an active app in Home.")
            }),
        );
        let (warnings, _guard) = capture_launch_warnings();
        let result = crate::bundle_start_tests::APP_RUNTIME
            .scope(
                (runtime, "test".into()),
                launch_runtime_backed_home_target(
                    person.parent.path(),
                    "notes-app",
                    &person.ctx,
                    None,
                    Some("test-cid"),
                    None,
                ),
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(result.status, "failed");
        let log = String::from_utf8(warnings.lock().unwrap().clone()).unwrap();
        assert!(
            log.contains("403 Forbidden") && log.contains("Select an active app in Home."),
            "{log}"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn startup_sweeps_the_watched_retiring_runtime() -> anyhow::Result<()> {
        use crate::api::agent_plane;
        let home = tempfile::tempdir()?;
        let dir = home.path();
        let _lock =
            crate::host_lock::start_host_for_agents(dir, "gateway", "127.0.0.1:0", |_| Ok(()))?;
        let (rt, id) = crate::cc4_update_revoke_tests::running_with_stored_withdrawal(dir).await?;
        agent_plane::plant_retiring_runtime(dir, rt.clone());
        sweep_on_gateway_start(dir);
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let row = rt.get_capsule(&id).await.unwrap();
                if row.ended_at.is_some() {
                    assert_eq!(row.cause.as_deref(), Some("revoked"));
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("startup left the watched app running");
        agent_plane::release_idle_retiring(dir).await;
        Ok(())
    }

    #[test]
    fn a_visitor_reads_why_an_installed_app_stays_closed() {
        let refusal = crate::bundle_admission::BundleRefusal::ClosedToVisitors;
        let answer = serde_json::json!({"code": refusal.code(), "error": refusal.advice()});
        let outcome = runtime_launch_response(StatusCode::FORBIDDEN, &answer.to_string()).unwrap();
        assert_eq!(outcome.status, "closed_to_visitors");
        let words = "Visitors cannot open installed apps on this Home.";
        assert_eq!(outcome.detail.as_deref(), Some(words));
    }

    #[test]
    fn plain_text_runtime_refusal_keeps_the_runtime_words() {
        let err = runtime_launch_response(StatusCode::FORBIDDEN, "plain refusal").unwrap_err();
        let text = err.to_string();
        assert!(text.contains("plain refusal"), "{text}");
        assert!(!text.contains("expected value"), "{text}");
        let outcome = runtime_launch_response(
            StatusCode::FORBIDDEN,
            r#"{"code":"bundle_revoked","error":"Revoked by publisher: Withdrawn"}"#,
        )
        .unwrap();
        assert_eq!(outcome.status, "bundle_revoked");
        assert_eq!(
            outcome.detail.as_deref(),
            Some("Revoked by publisher: Withdrawn")
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn agent_plane_post_dispatch_task_ended_keeps_transport_error() {
        let dir = tempfile::tempdir().unwrap();
        crate::api::agent_plane::arm_task_fault(dir.path(), crate::api::agent_plane::TASK_ENDED);
        let result = stop_held_plane(
            dir.path(),
            "agent-lost-reply",
            None,
            None,
            anyhow::anyhow!("lost Stop reply"),
            true,
        )
        .await;
        crate::api::agent_plane::clear_task_fault(dir.path());
        let Err(error) = result else {
            panic!("an ended task cannot settle a lost dispatched reply");
        };
        assert_eq!(error.to_string(), "lost Stop reply");
    }

    #[test]
    fn a_launch_conflict_passes_only_the_known_sentences() {
        assert_eq!(
            launch_conflict_sentence("this agent is already running"),
            "this agent is already running"
        );
        assert_eq!(
            launch_conflict_sentence("this agent is stopping"),
            "this agent is stopping"
        );
        assert_eq!(
            launch_conflict_sentence(crate::resource_bridge::PLAN_WAIT_FULL),
            crate::resource_bridge::PLAN_WAIT_FULL
        );
        assert_eq!(
            launch_conflict_sentence("refused /tmp/home/agent"),
            RUNTIME_LAUNCH_FAILURE_CAUSE
        );
    }

    #[cfg(unix)]
    #[test]
    fn home_token_projection_lapsed_grant_returns_unauthorized() {
        let data = tempfile::tempdir().unwrap();
        let context = HomeLaunchTokenContext::for_test(
            "person:local:alice",
            "auth:alice",
            Some("proof:alice".into()),
            "grant:alice",
            crate::auth::PrincipalKind::Human,
        );
        let now = now_ts();
        let mut grant = elastos_runtime::auth::AuthSessionGrantV1 {
            schema: elastos_runtime::auth::AuthSessionGrantV1::SCHEMA.into(),
            principal_did: None,
            principal_id: context.principal_id().to_string(),
            session_id: context.session_id.clone(),
            proof_binding_id: context.proof_binding_id.clone().unwrap(),
            grant_id: context.grant_id.clone(),
            issued_at: now,
            expires_at: now.saturating_add(300),
            apps: vec![HOME_CAPSULE_ID.into()],
        };
        // The verifier reads the principal's stored root; give the fixture one.
        crate::auth::store_test_human_principal(data.path(), context.principal_id());
        crate::auth::store_session_grant(data.path(), grant.clone()).unwrap();
        let token =
            issue_home_launch_token_with_context(data.path(), HOME_CAPSULE_ID, &context).unwrap();
        let mut headers = HeaderMap::new();
        headers.insert("host", "localhost:61180".parse().unwrap());
        headers.insert("origin", "http://localhost:61180".parse().unwrap());
        headers.insert("x-elastos-home-token", token.parse().unwrap());
        let validated =
            require_home_launch_token_context(data.path(), &headers, HOME_CAPSULE_ID).unwrap();
        // Expire the stored grant after frame validation, before projection
        // minting. A fixed past stamp cannot be revived by a backward clock
        // step between this write and the verifier's own read.
        grant.expires_at = 0;
        crate::auth::store_session_grant(data.path(), grant).unwrap();
        let (status, Json(body)) = issue_home_projection_launch_token_with_context(
            data.path(),
            CHAT_ROOM_CAPSULE_ID,
            CHAT_ROOM_CAPSULE_ID,
            &validated,
        )
        .map_err(home_projection_token_error)
        .unwrap_err();
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert_eq!(body["error"], "invalid or expired session");
    }

    #[test]
    fn home_token_projection_internal_error_keeps_server_status() {
        let (status, Json(body)) =
            home_projection_token_error(anyhow::anyhow!("failed to load signing key"));
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(body["error"], "failed to load signing key");
    }

    /// A child reaches Home launch with a legacy Services peer-contacts object
    /// in its own folder. The person's record is kept on the parent, so the
    /// migration's write refuses; launch proceeds and the legacy file stays,
    /// with no new object beside it.
    #[cfg(unix)]
    #[test]
    fn a_refused_legacy_contacts_migration_does_not_fail_launch() {
        use super::super::gateway_tests::r8d_passkey_rows::passkey_person;

        let person = passkey_person(SERVICES_CAPSULE_ID);
        let child = person.child.path();
        let root = person.ctx.root().localhost_root();
        let legacy_uri = format!("{root}/.AppData/ElastOS/Home/people-contacts.json");
        let legacy_path =
            elastos_common::localhost::rooted_localhost_fs_path(child, &legacy_uri).unwrap();
        std::fs::create_dir_all(legacy_path.parent().unwrap()).unwrap();
        let legacy = serde_json::to_vec(&serde_json::json!({
            "schema": "elastos.people.contacts-state/v1",
            "principal_id": person.ctx.principal_id(),
            "localhost_root": root,
            "updated_at": 7,
        }))
        .unwrap();
        std::fs::write(&legacy_path, &legacy).unwrap();
        let (warnings, _guard) = capture_launch_warnings();
        migrate_legacy_services_peer_contacts_for_launch(child, &person.ctx)
            .expect("launch proceeds past a refused migration");
        let log = String::from_utf8(warnings.lock().unwrap().clone()).unwrap();
        assert_eq!(
            log.matches("Home launch skipped the legacy Services peer contacts migration")
                .count(),
            1,
            "{log}"
        );
        assert_eq!(std::fs::read(&legacy_path).unwrap(), legacy);
        let current_uri = format!("{root}/.AppData/ElastOS/Home/services-peer-contacts.json");
        let current_path =
            elastos_common::localhost::rooted_localhost_fs_path(child, &current_uri).unwrap();
        assert!(
            !current_path.exists(),
            "the refused migration wrote an object"
        );
        let relative = legacy_path
            .strip_prefix(child)
            .unwrap()
            .to_string_lossy()
            .into_owned();
        person.assert_child_holds_only(&[relative.as_str()]);
    }

    #[derive(Clone)]
    struct LaunchWarningWriter(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

    impl std::io::Write for LaunchWarningWriter {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// Collects the warnings one test emits, on this test's own thread.
    fn capture_launch_warnings() -> (
        std::sync::Arc<std::sync::Mutex<Vec<u8>>>,
        crate::isolated_test_subscriber::IsolatedTestSubscriber,
    ) {
        let output = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let writer = LaunchWarningWriter(output.clone());
        let subscriber = tracing_subscriber::fmt()
            .with_max_level(tracing::Level::WARN)
            .with_ansi(false)
            .without_time()
            .with_writer(move || writer.clone())
            .finish();
        (
            output,
            crate::isolated_test_subscriber::with_isolated_test_subscriber(subscriber),
        )
    }

    /// A legacy Services peer-contacts object the migration cannot read is not
    /// the typed refusal, so the wrapper keeps the error and the launch fails.
    #[cfg(unix)]
    #[test]
    fn a_legacy_contacts_migration_error_other_than_the_refusal_fails_launch() {
        use super::super::gateway_tests::r8d_passkey_rows::passkey_person;
        use std::os::unix::fs::PermissionsExt;

        let person = passkey_person(SERVICES_CAPSULE_ID);
        let child = person.child.path();
        let root = person.ctx.root().localhost_root();
        let legacy_uri = format!("{root}/.AppData/ElastOS/Home/people-contacts.json");
        let legacy_path =
            elastos_common::localhost::rooted_localhost_fs_path(child, &legacy_uri).unwrap();
        std::fs::create_dir_all(legacy_path.parent().unwrap()).unwrap();
        std::fs::write(&legacy_path, b"legacy contacts").unwrap();
        std::fs::set_permissions(&legacy_path, std::fs::Permissions::from_mode(0o000)).unwrap();

        let error = migrate_legacy_services_peer_contacts_for_launch(child, &person.ctx)
            .expect_err("an unreadable migration fails the launch");
        assert!(
            error.chain().any(|cause| {
                cause
                    .downcast_ref::<std::io::Error>()
                    .is_some_and(|io| io.kind() == std::io::ErrorKind::PermissionDenied)
            }),
            "{error:#}"
        );
    }

    #[test]
    fn legacy_home_bookmark_resolves_to_walked_assistant_manifest() {
        let directory = tempfile::tempdir().unwrap();
        let target = home_launch_manifest_name("home-agent");
        assert_eq!(target, "assistant");
        assert_eq!(home_launch_manifest_name("wallet"), "wallet");
        let installed = directory.path().join("capsules").join(target);
        std::fs::create_dir_all(&installed).unwrap();
        std::fs::write(
            installed.join("capsule.json"),
            include_str!("../../../../../capsules/assistant/capsule.json"),
        )
        .unwrap();
        assert_eq!(
            crate::api::capsule_inventory::load_capsule_manifest(&installed, target)
                .unwrap()
                .name,
            target
        );
    }

    /// Preparing checks every app. It begins when the opened app is on the
    /// screen, so that the two do not share a small computer, and once for
    /// several openings.
    #[tokio::test(start_paused = true)]
    async fn other_apps_are_prepared_once_after_the_picture_of_the_opened_one() {
        let home = tempfile::tempdir().unwrap();
        let kind = crate::auth::PrincipalKind::Human;
        let context = HomeLaunchTokenContext::for_test("one", "one", None, "one", kind);
        let prepared = || prepared_after_openings(home.path());
        // The clock of this test moves only when nothing else can happen.
        let asked = tokio::time::Instant::now();
        for _together in 0..5 {
            prepare_home_apps(home.path(), &context, "notes");
        }
        prepare_home_apps(home.path(), &context, "photos");
        tokio::time::sleep(PICTURE_WAIT / 2).await;
        let shown = |home: PathBuf, app| async move {
            picture_ready(&home, app);
            for _ in 0..100 {
                tokio::task::yield_now().await;
            }
        };
        for app in ["notes", "photos"] {
            shown(home.path().join("another"), app).await;
        }
        assert!(prepared().is_empty(), "the opened app has no picture yet");
        // The page still asks about the app that was on the screen before.
        shown(home.path().to_path_buf(), "documents").await;
        assert!(prepared().is_empty(), "that is not the opened app");
        shown(home.path().to_path_buf(), "notes").await;
        assert!(prepared().is_empty(), "the other opened one has none yet");
        shown(home.path().to_path_buf(), "photos").await;
        assert_eq!(prepared(), [true]);
        assert_eq!(asked.elapsed(), PICTURE_WAIT / 2);

        // An app that never shows anything does not hold it up for long.
        prepare_home_apps(home.path(), &context, "notes");
        tokio::time::sleep(PICTURE_WAIT + Duration::from_secs(1)).await;
        assert_eq!(prepared(), [true, false]);
        assert!(!waits_for_a_picture(home.path(), "notes"));
    }

    /// Home can read the pin, but the signed store lacks the viewer.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_pinned_manifest_gets_no_runtime_launch_from_home() {
        use crate::runtime::tests::{write_fixture_capsule, PINNED_MANIFEST};
        let directory = tempfile::tempdir().unwrap();
        let data_dir = directory.path();
        std::fs::write(data_dir.join("config.toml"), "dev_mode = true").unwrap();
        write_fixture_capsule(&data_dir.join("capsules"), PINNED_MANIFEST);
        std::fs::write(
            data_dir.join("components.json"),
            serde_json::json!({
                "external": { "pinned-fixture": {
                    "install_path": "capsules/pinned-fixture", "platforms": {}
                } },
                "capsules": {}, "profiles": {}
            })
            .to_string(),
        )
        .unwrap();
        let context = HomeLaunchTokenContext::for_test(
            "fixture",
            "fixture",
            None,
            "fixture",
            crate::auth::PrincipalKind::Human,
        );
        let installed = data_dir.join("capsules/pinned-fixture");
        let manifest =
            crate::api::capsule_inventory::load_capsule_manifest(&installed, "pinned-fixture")
                .unwrap();
        assert!(manifest.has_pinned_requirements());
        let refusal = launch_runtime_backed_home_target(
            data_dir,
            "pinned-fixture",
            &context,
            None,
            None,
            None,
        )
        .await
        .expect_err("Home must check the pinned dependency before starting Runtime");
        assert!(refusal.is::<crate::setup::CapsuleAdmissionRefused>());
        let reason = format!("{refusal:#}");
        assert!(
            reason.contains("bundle_missing") && reason.contains("viewer"),
            "{reason}"
        );
        assert!(!crate::runtime_control::home_runtime_coord_path(data_dir).exists());
        assert!(!data_dir.join("managed-runtimes").exists());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn optional_home_package_requires_release_or_explicit_source_home() {
        let data = tempfile::tempdir().unwrap();
        assert!(ensure_home_target_package(data.path(), "fixture", false)
            .await
            .is_err());
        std::fs::write(data.path().join("config.toml"), "dev_mode = true").unwrap();
        assert!(ensure_home_target_package(data.path(), "fixture", false)
            .await
            .is_ok());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn optional_home_package_stays_bound_to_the_signed_manifest() {
        let archive = crate::setup::tests::pack_manifest(
            &serde_json::json!({
                "schema": "elastos.capsule/v1",
                "name": "fixture",
                "version": "0.1.0",
                "role": "app",
                "type": "data",
                "entrypoint": "index.html"
            }),
            &[("index.html", b"<!doctype html>")],
        );
        let (home, _) = crate::setup::release_closure_tests::install_browser_admission_fixture(
            "fixture", archive,
        );
        ensure_home_target_package(&home.data, "fixture", false)
            .await
            .unwrap();
        assert!(ensure_home_target_package(&home.data, "unlisted", false)
            .await
            .is_err());

        let path = home.data.join("components.json");
        let mut manifest: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        for row in manifest["external"]["fixture"]["platforms"]
            .as_object_mut()
            .unwrap()
            .values_mut()
        {
            row.as_object_mut().unwrap().retain(|key, _| key != "cid");
        }
        std::fs::write(path, serde_json::to_vec(&manifest).unwrap()).unwrap();
        assert!(!crate::setup::capsule_component_has_release_identity(
            &home.data, "fixture"
        ));
        assert!(ensure_home_target_package(&home.data, "fixture", false)
            .await
            .is_err());
    }

    #[test]
    fn home_token_projection_error_mapping_is_type_based() {
        // The mapping must key off the marker type, not the message string.
        let (status, Json(body)) = home_projection_token_error(
            anyhow::Error::new(gateway_home_token::HomeLaunchTokenError::SessionInactive)
                .context("some different wording"),
        );
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert_eq!(body["error"], "invalid or expired session");

        let (status, _) = home_projection_token_error(anyhow::anyhow!("unrelated failure"));
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn native_shell_metadata_refuses_generic_home_launch_before_runtime_start() {
        let directory = tempfile::tempdir().unwrap();
        let data_dir = directory.path();
        std::fs::write(data_dir.join("config.toml"), "dev_mode = true").unwrap();
        let capsule_dir = data_dir.join("capsules/shell");
        std::fs::create_dir_all(&capsule_dir).unwrap();
        std::fs::write(
            capsule_dir.join("capsule.json"),
            include_str!("../../../../capsules/shell/capsule.json"),
        )
        .unwrap();
        std::fs::write(
            data_dir.join("components.json"),
            serde_json::json!({
                "external": { "shell": { "install_path": "capsules/shell", "platforms": {} } },
                "capsules": {}, "profiles": {}
            })
            .to_string(),
        )
        .unwrap();
        let context = HomeLaunchTokenContext::for_test(
            "fixture",
            "fixture",
            None,
            "fixture",
            crate::auth::PrincipalKind::Human,
        );
        let outcome =
            launch_runtime_backed_home_target(data_dir, "shell", &context, None, None, None)
                .await
                .unwrap()
                .unwrap();
        assert_eq!(outcome.status, "failed");
        assert!(outcome.capsule_id.is_none());
        assert!(outcome
            .detail
            .unwrap()
            .contains("trusted Runtime components"));
        assert!(!crate::runtime_control::home_runtime_coord_path(data_dir).exists());
        assert!(!data_dir.join("managed-runtimes").exists());
    }

    #[test]
    fn declared_capsule_icon_resolves_to_that_capsule_own_asset_routes() {
        // The asset route serves relative to the entrypoint's directory, so a
        // browser/index.html capsule serves browser/icons at /icons.
        let variants = capsule_icon_variants("people", "browser/index.html", Some("browser/icons"));

        let routes = variants
            .iter()
            .map(|variant| (variant.size, variant.route.as_str()))
            .collect::<Vec<_>>();
        assert_eq!(
            routes,
            vec![
                (32, "/apps/people/icons/icon-32.png"),
                (64, "/apps/people/icons/icon-64.png"),
                (128, "/apps/people/icons/icon-128.png"),
                (256, "/apps/people/icons/icon-256.png"),
            ],
            "each route must point at the declaring capsule, never at a shell icon table"
        );

        // A flat capsule (entrypoint at the root) serves its icon dir as-is.
        let flat = capsule_icon_variants("viewer", "index.html", Some("icons"));
        assert_eq!(flat[0].route, "/apps/viewer/icons/icon-32.png");
    }

    #[test]
    fn a_capsule_that_declares_no_icon_gets_no_route_to_guess_at() {
        assert!(capsule_icon_variants("people", "browser/index.html", None).is_empty());
        assert!(capsule_icon_variants("people", "browser/index.html", Some("   ")).is_empty());
    }

    #[test]
    fn an_icon_outside_the_serving_root_gets_no_route_rather_than_a_broken_one() {
        // Declared beside — not under — the entrypoint's directory: the asset
        // route cannot serve it, so the shell must get nothing, not a 404.
        assert!(
            capsule_icon_variants("people", "browser/index.html", Some("assets/icons")).is_empty()
        );
        assert!(
            capsule_icon_variants("people", "browser/index.html", Some("browserx/icons"))
                .is_empty()
        );
    }

    #[test]
    fn a_declared_icon_directory_may_not_escape_the_capsule() {
        // The manifest rejects traversal before the runtime ever resolves a
        // route, so the shell can trust every route it is handed.
        let mut manifest = sample_icon_manifest();
        manifest.icon = Some("../home-gui/browser/icons".to_string());
        let error = manifest.validate().expect_err("traversal must be rejected");
        assert!(
            error.contains("path traversal"),
            "unexpected error: {error}"
        );

        manifest.icon = Some("/etc/icons".to_string());
        let error = manifest
            .validate()
            .expect_err("absolute paths must be rejected");
        assert!(error.contains("relative path"), "unexpected error: {error}");

        manifest.icon = Some("browser/icons".to_string());
        manifest
            .validate()
            .expect("a capsule-relative icon is valid");
    }

    fn sample_icon_manifest() -> elastos_common::CapsuleManifest {
        serde_json::from_value(serde_json::json!({
            "schema": "elastos.capsule/v1",
            "name": "people",
            "version": "0.1.0",
            "role": "app",
            "type": "wasm",
            "entrypoint": "browser/index.html",
        }))
        .expect("sample manifest parses")
    }

    #[cfg(unix)]
    #[test]
    fn append_home_launch_token_keeps_authority_out_of_the_request_url() {
        let dir = tempfile::tempdir().unwrap();
        let context = bind_device_session_grant(dir.path(), &[HOME_CAPSULE_ID]).unwrap();
        let mut query = BTreeMap::new();
        query.insert("home_token".to_string(), "attacker".to_string());
        query.insert("capsule".to_string(), "archive-manager".to_string());

        let route = append_home_launch_token(
            dir.path(),
            "/apps/archive-manager/",
            "archive-manager",
            "archive-manager",
            &query,
            &context,
        )
        .unwrap();
        let parsed = url::Url::parse(&format!("http://localhost{route}")).unwrap();
        let query_pairs = parsed.query_pairs().collect::<Vec<_>>();
        let fragment_pairs =
            form_urlencoded::parse(parsed.fragment().unwrap_or_default().as_bytes())
                .collect::<Vec<_>>();

        assert!(query_pairs.iter().all(|(key, _)| key != "home_token"));
        assert_eq!(
            fragment_pairs
                .iter()
                .filter(|(key, _)| key == "home_token")
                .count(),
            1
        );
        assert!(fragment_pairs
            .iter()
            .any(|(key, value)| key == "home_token" && value != "attacker"));
        assert!(query_pairs
            .iter()
            .any(|(key, value)| key == "capsule" && value == "archive-manager"));
    }

    #[test]
    fn home_launch_names_package_refusals() {
        let (status, Json(reply)) = home_launch_package_refusal("dependency record missing".into());
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(reply["code"], "launch_package_refused");
        assert_eq!(reply["error"], "dependency record missing");
    }

    #[test]
    fn component_launch_query_accepts_only_the_app_selector() {
        assert_eq!(component_selector_key("people"), Some("did"));
        assert_eq!(component_selector_key("chat-room"), Some("conversation_id"));
        assert_eq!(component_selector_key("inbox"), Some("notification_id"));
        assert_eq!(component_selector_key("typed-docs"), None);
        assert_eq!(component_selector_key("documents"), None);

        let origin = ("home_origin".into(), "http://localhost:61180".into());
        let mut plain = BTreeMap::from([origin.clone()]);
        assert!(matches!(
            component_input("people", &mut plain),
            Some(HomeLaunchInput::Document(None))
        ));
        assert!(plain.is_empty());

        let key = elastos_runtime::signature::SigningKey::from_bytes(&[7; 32]);
        let did = crate::crypto::encode_signing_key_did(&key);
        let mut people = BTreeMap::from([origin.clone(), ("did".into(), did.clone())]);
        assert!(matches!(
            component_input("people", &mut people),
            Some(HomeLaunchInput::Selector(LaunchSelector::Did(value))) if value == did
        ));

        let mut extra = BTreeMap::from([
            origin.clone(),
            ("did".into(), did),
            ("zoom".into(), "1".into()),
        ]);
        assert!(component_input("people", &mut extra).is_none());

        let mut chat = BTreeMap::from([("conversation_id".into(), "direct:42".into())]);
        assert!(matches!(
            component_input("chat-room", &mut chat),
            Some(HomeLaunchInput::Selector(LaunchSelector::ConversationId(id))) if id == "direct:42"
        ));
        let mut chat_extra = BTreeMap::from([
            ("conversation_id".into(), "direct:42".into()),
            ("room".into(), "other".into()),
        ]);
        assert!(component_input("chat-room", &mut chat_extra).is_none());

        let mut inbox = BTreeMap::from([("notification_id".into(), "contact:42".into())]);
        assert!(matches!(
            component_input("inbox", &mut inbox),
            Some(HomeLaunchInput::Selector(LaunchSelector::NotificationId(id))) if id == "contact:42"
        ));
        for (asked, page) in [
            (None, "mine"),
            (Some("mine"), "mine"),
            (Some("people"), "people"),
        ] {
            let mut sharing = BTreeMap::from([origin.clone()]);
            sharing.extend(asked.map(|view| ("view".into(), view.into())));
            assert!(matches!(
                component_input("services", &mut sharing),
                Some(HomeLaunchInput::Selector(LaunchSelector::View(view))) if view == page
            ));
        }
        let mut other_page = BTreeMap::from([("view".into(), "all".into())]);
        assert!(component_input("services", &mut other_page).is_none());
        let mut wrong_app = BTreeMap::from([("notification_id".into(), "contact:42".into())]);
        assert!(component_input("people", &mut wrong_app).is_none());
        let mut invalid = BTreeMap::from([("did".into(), "did:key:invalid".into())]);
        assert!(component_input("people", &mut invalid).is_none());
        let mut unknown = BTreeMap::from([("zoom".into(), "1".into())]);
        assert!(component_input("typed-docs", &mut unknown).is_none());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn people_launch_selectors_reach_one_guest_in_order() {
        use crate::api::routes::launch_capsule;
        use crate::runtime::tests::{people_runtime, wait_v2_status};
        use elastos_runtime::{primitives::audit::AuditLog, signature::SigningKey};
        let (runtime, dir) = people_runtime().await;
        let runtime = Arc::new(runtime);
        let data = dir.path();
        let folder = data.join("people");
        // Return the concatenated Message bodies on the second delivery.
        let source = include_str!("../../../../tests/fixtures/components/v2-resident.wat");
        let rewrite = |wat: &str, from: &str, to: &str| -> String {
            assert!(
                wat.contains(from),
                "fixture edit removed the selector instrumentation anchor: {from}"
            );
            let next = wat.replacen(from, to, 1);
            assert_ne!(next, wat, "selector instrumentation missed: {from}");
            next
        };
        let wat = rewrite(
            source,
            "    ;; A blocked async read",
            r#"
    (global $out (mut i32) (i32.const 4096))
    (func $observe (result i32)
      i32.const 128 i32.load8_u i32.const 2 i32.ne if unreachable end
      global.get $out i32.const 132 i32.load i32.const 136 i32.load memory.copy
      global.get $out i32.const 4096 i32.ne
      global.get $out i32.const 136 i32.load i32.add global.set $out
      if
        i32.const 1 i32.const 0 i32.const 4096
        global.get $out i32.const 4096 i32.sub call $done
        i32.const 1 return
      end
      i32.const 0)
    ;; A blocked async read"#,
        );
        let wat = rewrite(&wat, "br_if $again)", "if OBSERVE br $again end)");
        let wat = rewrite(&wat, "call $next return", "OBSERVE call $next return");
        assert_eq!(wat.matches("OBSERVE").count(), 2);
        let wat = wat.replace("OBSERVE", "call $observe if i32.const 0 return end");
        assert!(!wat.contains("OBSERVE"));
        assert_eq!(wat.matches("call $observe").count(), 2);
        let wasm = wat::parse_str(wat).unwrap();
        std::fs::write(folder.join("app.component.wasm"), wasm).unwrap();
        let context = bind_device_session_grant(data, &[HOME_CAPSULE_ID, "people"]).unwrap();
        let mut expected = String::new();
        let mut ids = Vec::new();
        let origin = ("home_origin".into(), "http://localhost:61180".into());
        let plain = component_input("people", &mut BTreeMap::from([origin.clone()]));
        assert!(matches!(plain, Some(HomeLaunchInput::Document(None))));
        launch_runtime_capsule(
            data,
            &folder,
            "people",
            &context,
            plain.unwrap(),
            |body| async move {
                assert!(body.get("launch_selector").is_none());
                Ok(GatewayRuntimeLaunchOutcome::default())
            },
        )
        .await
        .unwrap();
        for seed in [1, 2] {
            let did = crate::crypto::encode_signing_key_did(&SigningKey::from_bytes(&[seed; 32]));
            expected.push_str(&serde_json::json!({"did": did}).to_string());
            let mut query = BTreeMap::from([origin.clone(), ("did".into(), did)]);
            let input = component_input("people", &mut query).unwrap();
            let send = |request| async {
                let Json(reply) = launch_capsule(
                    Extension(runtime.clone()),
                    Extension(Arc::new(AuditLog::new())),
                    Extension(Some(data.to_owned())),
                    None,
                    Json(serde_json::from_value(request)?),
                )
                .await
                .unwrap();
                let id = serde_json::json!(reply)["id"].as_str().unwrap().to_string();
                Ok(GatewayRuntimeLaunchOutcome {
                    status: "launched".into(),
                    capsule_id: Some(id),
                    detail: None,
                })
            };
            let result = launch_runtime_capsule(data, &folder, "people", &context, input, send)
                .await
                .unwrap();
            ids.push(result.capsule_id.unwrap());
            if seed == 1 {
                let running = wait_v2_status(&runtime, &ids[0], true).await;
                assert_eq!(running.status, "running");
                let component = runtime.component_guests().unwrap();
                let id = elastos_common::CapsuleId::new(&ids[0]);
                assert_eq!(component.launch_document(&id).await, None);
            }
        }
        assert_eq!(ids[0], ids[1]);
        let ended = wait_v2_status(&runtime, &ids[0], false).await;
        let report = ended.cause.unwrap();
        assert!(report.ends_with(&format!("denied: {expected}")), "{report}");
    }

    /// Home notes an opened archive only for the person whose Library has it.
    /// What Library says about the file beside its address does not count.
    #[cfg(unix)]
    #[tokio::test]
    async fn home_notes_an_opened_archive_only_for_the_person_who_has_it() {
        use crate::api::opened_archives::tests::home;
        let (_temp, reader, uri) = home().await;
        let mut state = crate::api::gateway::gateway_tests::test_state(&reader.dir);
        state.provider_registry = Some(reader.registry.clone());
        let open = async |uri: &str| {
            let told = [
                "objectUri",
                "uri",
                "name",
                "mime",
                "contentCid",
                "archiveSupport",
            ];
            let mut query = BTreeMap::from(told.map(|key| (key.to_string(), uri.to_string())));
            let opened = open_archive(&state, &reader.context, &mut query).await;
            opened.map(|()| query).map_err(|(code, _)| code)
        };
        let asks = async |uri: &str| {
            let told = reader.ask(uri, "archive_entries", serde_json::json!({}));
            told.await["status"] == "ok"
        };
        let root = crate::auth::principal_localhost_root(reader.context.principal_id());
        let others = uri.replace(&root, "localhost://Users/somebody-else");
        assert_ne!(others, uri);
        for refused in [
            others.as_str(),
            &uri.replace("Trip", "Gone"),
            &uri.replace("Trip.zip", "../Trip.zip"),
            "https://example.org/Trip.zip",
        ] {
            assert_eq!(
                open(refused).await,
                Err(StatusCode::BAD_REQUEST),
                "{refused}"
            );
            assert!(!asks(refused).await, "{refused}");
        }
        assert!(!asks(&uri).await, "nobody opened it yet");
        let archive = BTreeMap::from([("archive".to_string(), uri.clone())]);
        assert_eq!(open(&uri).await, Ok(archive));
        assert!(asks(&uri).await);
        let mut nothing = BTreeMap::new();
        open_archive(&state, &reader.context, &mut nothing)
            .await
            .unwrap();
        assert!(nothing.is_empty());
    }

    /// The shipped Archive, from the launch with the opened file to the copied
    /// one: it asks Home through its bridge, and Home answers for that file.
    #[cfg(unix)]
    #[tokio::test]
    async fn the_shipped_archive_shows_and_copies_out_what_its_person_opened() {
        use crate::api::opened_archives::tests::{home, EXTRACTED};
        use crate::api::routes::launch_capsule;
        use elastos_compute::providers::bus2_ui::Frame;
        use elastos_runtime::primitives::audit::AuditLog;
        let (_temp, reader, uri) = home().await;
        let data = reader.dir.as_path();
        let registry = reader.registry.clone();
        let (runtime, folder) = crate::runtime::tests::archive_runtime(data, registry).await;
        let runtime = Arc::new(runtime);
        let launch = async |uri: Option<&str>| {
            let mut query = BTreeMap::new();
            if let Some(uri) = uri {
                reader.open(uri);
                query.insert("archive".to_string(), uri.to_string());
            }
            let input = component_input("archive-manager", &mut query).unwrap();
            let send = |request| async {
                let Json(reply) = launch_capsule(
                    Extension(runtime.clone()),
                    Extension(Arc::new(AuditLog::new())),
                    Extension(Some(data.to_owned())),
                    None,
                    Json(serde_json::from_value(request)?),
                )
                .await
                .map_err(|(_, why)| anyhow::anyhow!(why))?;
                Ok(launched(serde_json::from_value(serde_json::json!(reply))?))
            };
            let app = "archive-manager";
            let opened = launch_runtime_capsule(data, &folder, app, &reader.context, input, send);
            opened.await.unwrap().capsule_id.unwrap()
        };
        let person = Some(reader.context.principal_id());
        let guests = runtime.component_guests().unwrap();
        let sees = async |app: &str, words: &str| -> Frame {
            let mut shown = String::new();
            for _ in 0..600 {
                if let Some(frame) = guests.read_v2_frame(person, app).await {
                    shown = format!("{:?}", frame.nodes);
                    if shown.contains(words) {
                        return frame;
                    }
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            panic!("Archive never showed {words}: {shown}");
        };
        let app = launch(None).await;
        sees(&app, "No archive is open").await;
        assert_eq!(launch(Some(&uri)).await, app, "one Archive for one person");
        let list = sees(&app, "3 items in this archive. 1 item blocked.").await;
        assert!(!format!("{:?}", list.nodes).contains("localhost://"));

        // By name, "day one/a.txt" is the last of the three.
        let pick = serde_json::json!("3");
        guests
            .change_v2_frame(person, &app, list.revision, "archive.item", &pick)
            .await
            .unwrap();
        let look = sees(&app, "\"one\"").await;
        guests
            .press_v2_frame(person, &app, look.revision, "archive.back")
            .await
            .unwrap();
        // The app has the press, and Home no confirmation of this person.
        let list = sees(&app, "Extract everything").await;
        guests
            .press_v2_frame(person, &app, list.revision, "archive.extract")
            .await
            .unwrap();
        let list = sees(&app, "Home has no confirmation from you.").await;
        reader.confirm();
        guests
            .press_v2_frame(person, &app, list.revision, "archive.extract")
            .await
            .unwrap();
        sees(&app, "2 items copied to the folder of this archive.").await;
        assert_eq!(
            reader.text(&uri.replace("Trip.zip", EXTRACTED)).await,
            "one"
        );
        runtime.stop_capsule_by_id(&app).await.unwrap();
    }

    #[cfg(unix)]
    fn stage_people_fixture(checks: &str) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let setup = r#"
                source scripts/publish-release.sh
                cd "$1"
                unset RELEASE_PREPARE_SOURCE_COMMIT
                RED= NC=
                ensure_rust_target_installed() { touch started; }
                mkdir -p scripts capsules/people/icons
                printf '#!/bin/sh\nexit 0\n' > scripts/build-component-capsule.sh
                chmod +x scripts/build-component-capsule.sh
                manifest() {
                    printf '{"type":"wasm","runtime_abi":"elastos.component/v1","execution":"component","entrypoint":"people.component.wasm","icon":%s}\n' "$1" > capsules/people/capsule.json
                }
                refuse() {
                    if error=$(stage_wasm_capsule people capsules/people rejected 2>&1); then
                        echo "expected refusal: $1" >&2
                        exit 1
                    fi
                    [[ "$error" == "Error: people component $1" ]] || { echo "$error" >&2; exit 1; }
                    [[ ! -e started && ! -e rejected ]] || exit 1
                }
                manifest '"icons"'
                touch capsules/people/people.component.wasm
                printf icon > capsules/people/icons/icon-32.png
                for size in 64 128 256; do printf %s "$size" > "capsules/people/icons/icon-$size.png"; done
            "#;
        let status = std::process::Command::new("bash")
            .current_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../../.."))
            .args(["-ec", &format!("{setup}\n{checks}"), "stage-test"])
            .arg(dir.path())
            .status()
            .unwrap();
        assert!(status.success());
        dir
    }

    #[cfg(unix)]
    #[test]
    fn stage_wasm_capsule_includes_people_icons() {
        let dir = stage_people_fixture(
            r#"
                stage_wasm_capsule people capsules/people stage
                mv capsules/people/icons saved-icons
                mv started first-build
                if error=$(stage_wasm_capsule people capsules/people missing 2>&1); then
                    echo "staged a component without its declared icons" >&2
                    exit 1
                fi
                [[ "$error" == "Error: people component icon directory missing: icons" ]] || exit 1
                [[ ! -e missing && ! -e started ]] || exit 1
                sed 's/,"icon":"icons"//' capsules/people/capsule.json > plain.json
                mv plain.json capsules/people/capsule.json
                stage_wasm_capsule people capsules/people plain
                [[ -f plain/people.component.wasm && ! -e plain/icons ]] || exit 1
                mv saved-icons capsules/people/icons
                stage_wasm_capsule people capsules/people undeclared
                [[ -f undeclared/people.component.wasm && ! -e undeclared/icons ]] || exit 1
            "#,
        );
        assert!(dir.path().join("stage/people.component.wasm").is_file());
        let icon = std::fs::read(dir.path().join("stage/icons/icon-32.png"));
        assert_eq!(icon.ok().as_deref(), Some(b"icon".as_slice()));
    }

    #[cfg(unix)]
    #[test]
    fn stage_wasm_capsule_uses_declared_icon_paths() {
        stage_people_fixture(
            r#"
                for path in assets/icons 'ASSETS/AppIcons: People 🖼' browser/Icons browser; do
                    mkdir -p "capsules/people/$path"
                    cp capsules/people/icons/*.png "capsules/people/$path/"
                    manifest "\"$path\""
                    if [[ "$path" == ASSETS/* ]]; then manifest "\" $path/ \""; fi
                    if [[ "$path" == browser* ]]; then
                        # The browser tree already includes these files.
                        copy_release_source_file() {
                            [[ "$1" == */capsule.json ]] || exit 1
                            cp "$1" "$2"
                        }
                    else
                        touch "capsules/people/$path/icon-512.png"
                    fi
                    dest="stage/$path/people"
                    stage_wasm_capsule people capsules/people "$dest"
                    for size in 32 64 128 256; do
                        file="$path/icon-$size.png"
                        cmp "capsules/people/$file" "$dest/$file"
                    done
                    [[ ! -e "$dest/icons" && ! -e "$dest/$path/icon-512.png" ]] || exit 1
                done
            "#,
        );
    }

    #[cfg(unix)]
    #[test]
    fn stage_wasm_capsule_requires_each_icon_before_build() {
        stage_people_fixture(
            r#"
                for size in 32 64 128 256; do
                    file="icons/icon-$size.png"
                    mv "capsules/people/$file" saved
                    refuse "icon missing: $file"
                    mv saved "capsules/people/$file"
                done
            "#,
        );
    }

    #[cfg(unix)]
    #[test]
    fn stage_wasm_capsule_rejects_invalid_icon_paths() {
        stage_people_fixture(
            r#"
                for path in '' ' ' /icons '\\icons' . .. ./icons 'a/../icons' 'a//icons' 'a/./icons' 'icons?' 'icons#' 'http://[::1]/icons' 'a\nb'; do
                    manifest "\"$path\""
                    refuse "icon must be a relative directory path with valid segments"
                done
                manifest '{"icons":"assets/icons"}'
                refuse "icon must be a directory string"
                ln -s . capsules/people/alias
                manifest '"alias/icons"'
                refuse "icon path contains a symbolic link: alias/icons"
                ln -s icons capsules/people/linked
                manifest '"linked"'
                refuse "icon path contains a symbolic link: linked"
                manifest '"icons"'
                mv capsules/people/icons/icon-32.png saved
                ln -s "$PWD/saved" capsules/people/icons/icon-32.png
                refuse "icon path contains a symbolic link: icons/icon-32.png"
            "#,
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn home_launch_reports_typed_frame_for_a_component_target() {
        use axum::body::Body;
        use axum::http::Request;
        use serde_json::json;
        use std::os::unix::fs::PermissionsExt;
        use tower::ServiceExt as _;

        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path();
        std::fs::set_permissions(data_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::write(data_dir.join("config.toml"), "dev_mode = true\n").unwrap();

        let typed_dir = data_dir.join("capsules/typed-docs");
        std::fs::create_dir_all(&typed_dir).unwrap();
        std::fs::write(
            typed_dir.join("capsule.json"),
            serde_json::to_vec_pretty(&json!({
                "schema": "elastos.capsule/v1",
                "name": "typed-docs",
                "version": "0.1.0",
                "description": "Typed frame fixture",
                "author": "elastos",
                "role": "app",
                "type": "wasm",
                "runtime_abi": "elastos.component/v1",
                "bus_contract": elastos_common::ELASTOS_BUS_V2_CONTRACT,
                "wit_world_sha256": elastos_common::elastos_bus_v2_wit_sha256(),
                "execution": "component",
                "entrypoint": "typed-docs.wasm"
            }))
            .unwrap(),
        )
        .unwrap();
        std::fs::write(typed_dir.join("typed-docs.wasm"), b"\0asm").unwrap();

        let v1_dir = data_dir.join("capsules/v1-app");
        std::fs::create_dir_all(v1_dir.join("browser")).unwrap();
        std::fs::write(
            v1_dir.join("capsule.json"),
            serde_json::to_vec_pretty(&json!({
                "schema": "elastos.capsule/v1",
                "name": "v1-app",
                "version": "0.1.0",
                "description": "Bus v1 fixture",
                "author": "elastos",
                "role": "app",
                "type": "wasm",
                "runtime_abi": "elastos.component/v1",
                "bus_contract": elastos_common::ELASTOS_BUS_V1_CONTRACT,
                "wit_world_sha256": elastos_common::elastos_bus_v1_wit_sha256(),
                "execution": "component",
                "entrypoint": "v1-app.wasm"
            }))
            .unwrap(),
        )
        .unwrap();
        std::fs::write(v1_dir.join("v1-app.wasm"), b"\0asm").unwrap();
        std::fs::write(v1_dir.join("browser/index.html"), "<!doctype html>").unwrap();

        let web_dir = data_dir.join("capsules/web-app");
        std::fs::create_dir_all(web_dir.join("browser")).unwrap();
        std::fs::write(
            web_dir.join("capsule.json"),
            serde_json::to_vec_pretty(&json!({
                "schema": "elastos.capsule/v1",
                "name": "web-app",
                "version": "0.1.0",
                "description": "Web projection fixture",
                "author": "elastos",
                "role": "app",
                "type": "wasm",
                "runtime_abi": "elastos.runtime-projection/v1",
                "bus_contract": "elastos.runtime-projection/v1",
                "execution": "web-projection",
                "projections": ["web"],
                "entrypoint": "browser/index.html"
            }))
            .unwrap(),
        )
        .unwrap();
        std::fs::write(web_dir.join("browser/index.html"), "<!doctype html>").unwrap();

        std::fs::write(
            data_dir.join("components.json"),
            serde_json::to_vec_pretty(&json!({
                "external": {
                    "typed-docs": { "install_path": "capsules/typed-docs", "platforms": {} },
                    "v1-app": { "install_path": "capsules/v1-app", "platforms": {} },
                    "web-app": { "install_path": "capsules/web-app", "platforms": {} }
                },
                "capsules": {},
                "profiles": {}
            }))
            .unwrap(),
        )
        .unwrap();

        let targets = home_targets(data_dir);
        let attach_of = |name: &str| {
            targets
                .iter()
                .find(|target| target.target == name)
                .map(|target| target.attach_kind.as_str())
        };
        assert_eq!(attach_of("typed-docs"), Some("component"));
        assert_eq!(attach_of("v1-app"), None);
        assert_eq!(attach_of("web-app"), Some("iframe"));

        let context = bind_device_session_grant(data_dir, &[HOME_CAPSULE_ID]).unwrap();
        let home_token =
            issue_home_launch_token_with_context(data_dir, HOME_CAPSULE_ID, &context).unwrap();
        let state = GatewayState {
            provider_registry: None,
            collaboration_chat_product_port: None,
            collaboration_presence_product_port: None,
            carrier_endpoint: None,
            collaboration_discovery_service: None,
            browser_internet: Default::default(),
            walletconnect: Default::default(),
            identity_manager: Arc::new(OnceLock::new()),
            cache_dir: data_dir.to_path_buf(),
            data_dir: data_dir.to_path_buf(),
        };
        let app = gateway_router_with_api_url(state, "http://localhost:61180".to_string());

        // Unit-1-shaped launch helper: no selector query. Selector refusals live
        // in `component_launch_query_accepts_only_the_app_selector` so this
        // failing-first test compiles and runs on Unit 1 and fails only on the
        // single-window `capsule_id` assertion below.
        let launch_target = |target: &'static str| {
            let app = app.clone();
            let home_token = home_token.clone();
            async move {
                let response = app
                    .oneshot(
                        Request::builder()
                            .method("POST")
                            .uri("/api/apps/home/launch")
                            .header("host", "localhost:61180")
                            .header("origin", "http://localhost:61180")
                            .header("sec-fetch-site", "same-origin")
                            .header("referer", "http://localhost:61180/home/")
                            .header("x-elastos-home-token", home_token)
                            .header(CONTENT_TYPE, "application/json")
                            .body(Body::from(json!({ "target": target }).to_string()))
                            .unwrap(),
                    )
                    .await
                    .unwrap();
                let status = response.status();
                let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
                    .await
                    .unwrap();
                let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
                (status, body)
            }
        };

        // Reject an installed Preview 1 capsule before package materialization
        // or Runtime connection, even when its catalogue has no platform row.
        let (status, v1) = launch_target("v1-app").await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{v1}");

        let fake_runtime = Router::new()
            .route(
                "/api/health",
                get(|| async { Json(json!({ "version": env!("ELASTOS_VERSION") })) }),
            )
            .route(
                "/api/auth/attach",
                post(|| async { Json(json!({ "token": "shell-typed-frame" })) }),
            )
            .route(
                "/api/capsules",
                post(|| async {
                    Json(json!({
                        "id": "wasm-typed-docs-instance",
                        "name": "typed-docs",
                        "status": "running"
                    }))
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let api_url = format!("http://{}", listener.local_addr().unwrap());
        let runtime_task = tokio::spawn(async move {
            axum::serve(listener, fake_runtime).await.unwrap();
        });
        let coords_path = crate::runtime_control::home_runtime_coord_path(data_dir);
        std::fs::write(
            &coords_path,
            serde_json::to_vec_pretty(&json!({
                "api_url": api_url,
                "attach_secret": "typed-frame-secret",
                "pid": std::process::id(),
                "runtime_kind": crate::runtime_control::RUNTIME_KIND_OPERATOR,
                "binary_sha256": "",
                "policy_sha256": ""
            }))
            .unwrap(),
        )
        .unwrap();
        std::fs::set_permissions(&coords_path, std::fs::Permissions::from_mode(0o600)).unwrap();

        let (status, typed) = launch_target("typed-docs").await;
        assert_eq!(status, StatusCode::OK, "{typed}");
        assert_eq!(typed["attach_kind"], "component");
        assert_eq!(typed["launch_status"], "launched");
        assert_eq!(typed["capsule_id"], "wasm-typed-docs-instance");

        let (status, web) = launch_target("web-app").await;
        assert_eq!(status, StatusCode::OK, "{web}");
        assert_eq!(web["attach_kind"], "iframe");

        // Failing-first on Unit 1: documents-only normalization keeps the
        // activation id here. After this unit, a single-window component
        // reports the public target name.
        let manifest = typed_dir.join("capsule.json");
        let mut single: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&manifest).unwrap()).unwrap();
        single["window_policy"] = json!("single");
        std::fs::write(manifest, serde_json::to_vec(&single).unwrap()).unwrap();
        let (status, single) = launch_target("typed-docs").await;
        assert_eq!(status, StatusCode::OK, "{single}");
        assert_eq!(single["launch_status"], "launched");
        assert_eq!(single["capsule_id"], "typed-docs");

        runtime_task.abort();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn home_launch_forwards_a_component_selector_and_refuses_an_invalid_query() {
        use axum::body::Body;
        use axum::extract::Json as ExtractJson;
        use axum::http::Request;
        use serde_json::json;
        use std::os::unix::fs::PermissionsExt;
        use std::sync::Mutex;
        use tower::ServiceExt as _;

        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path();
        std::fs::set_permissions(data_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::write(data_dir.join("config.toml"), "dev_mode = true\n").unwrap();

        let people_dir = data_dir.join("capsules/people");
        std::fs::create_dir_all(&people_dir).unwrap();
        std::fs::write(
            people_dir.join("capsule.json"),
            serde_json::to_vec_pretty(&json!({
                "schema": "elastos.capsule/v1",
                "name": "people",
                "version": "0.1.0",
                "description": "People selector fixture",
                "author": "elastos",
                "role": "app",
                "type": "wasm",
                "runtime_abi": "elastos.component/v1",
                "bus_contract": elastos_common::ELASTOS_BUS_V2_CONTRACT,
                "wit_world_sha256": elastos_common::elastos_bus_v2_wit_sha256(),
                "execution": "component",
                "entrypoint": "people.wasm"
            }))
            .unwrap(),
        )
        .unwrap();
        std::fs::write(people_dir.join("people.wasm"), b"\0asm").unwrap();
        std::fs::write(
            data_dir.join("components.json"),
            serde_json::to_vec_pretty(&json!({
                "external": {
                    "people": { "install_path": "capsules/people", "platforms": {} }
                },
                "capsules": {},
                "profiles": {}
            }))
            .unwrap(),
        )
        .unwrap();

        let context = bind_device_session_grant(data_dir, &[HOME_CAPSULE_ID]).unwrap();
        let home_token =
            issue_home_launch_token_with_context(data_dir, HOME_CAPSULE_ID, &context).unwrap();
        let state = GatewayState {
            provider_registry: None,
            collaboration_chat_product_port: None,
            collaboration_presence_product_port: None,
            carrier_endpoint: None,
            collaboration_discovery_service: None,
            browser_internet: Default::default(),
            walletconnect: Default::default(),
            identity_manager: Arc::new(OnceLock::new()),
            cache_dir: data_dir.to_path_buf(),
            data_dir: data_dir.to_path_buf(),
        };
        let app = gateway_router_with_api_url(state, "http://localhost:61180".to_string());

        let seen = Arc::new(Mutex::new(None::<serde_json::Value>));
        let captured = seen.clone();
        let fake_runtime = Router::new()
            .route(
                "/api/health",
                get(|| async { Json(json!({ "version": env!("ELASTOS_VERSION") })) }),
            )
            .route(
                "/api/auth/attach",
                post(|| async { Json(json!({ "token": "shell-people-selector" })) }),
            )
            .route(
                "/api/capsules",
                post(move |ExtractJson(body): ExtractJson<serde_json::Value>| {
                    let captured = captured.clone();
                    async move {
                        *captured.lock().unwrap() = Some(body);
                        Json(json!({
                            "id": "wasm-people-instance",
                            "name": "people",
                            "status": "running"
                        }))
                    }
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let api_url = format!("http://{}", listener.local_addr().unwrap());
        let runtime_task = tokio::spawn(async move {
            axum::serve(listener, fake_runtime).await.unwrap();
        });
        let coords_path = crate::runtime_control::home_runtime_coord_path(data_dir);
        std::fs::write(
            &coords_path,
            serde_json::to_vec_pretty(&json!({
                "api_url": api_url,
                "attach_secret": "people-selector-secret",
                "pid": std::process::id(),
                "runtime_kind": crate::runtime_control::RUNTIME_KIND_OPERATOR,
                "binary_sha256": "",
                "policy_sha256": ""
            }))
            .unwrap(),
        )
        .unwrap();
        std::fs::set_permissions(&coords_path, std::fs::Permissions::from_mode(0o600)).unwrap();

        let launch = |query: serde_json::Value| {
            let app = app.clone();
            let home_token = home_token.clone();
            async move {
                let response = app
                    .oneshot(
                        Request::builder()
                            .method("POST")
                            .uri("/api/apps/home/launch")
                            .header("host", "localhost:61180")
                            .header("origin", "http://localhost:61180")
                            .header("sec-fetch-site", "same-origin")
                            .header("referer", "http://localhost:61180/home/")
                            .header("x-elastos-home-token", home_token)
                            .header(CONTENT_TYPE, "application/json")
                            .body(Body::from(
                                json!({ "target": "people", "query": query }).to_string(),
                            ))
                            .unwrap(),
                    )
                    .await
                    .unwrap();
                let status = response.status();
                let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
                    .await
                    .unwrap();
                let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
                (status, body)
            }
        };

        let key = elastos_runtime::signature::SigningKey::from_bytes(&[7; 32]);
        let did = crate::crypto::encode_signing_key_did(&key);
        let (status, launched) = launch(json!({
            "home_origin": "http://localhost:61180",
            "did": did
        }))
        .await;
        assert_eq!(status, StatusCode::OK, "{launched}");
        assert_eq!(launched["attach_kind"], "component");
        assert_eq!(launched["launch_status"], "launched");
        let forwarded = seen.lock().unwrap().take().expect("runtime launch");
        assert_eq!(forwarded["launch_selector"], json!({ "did": did }));

        let (status, plain) = launch(json!({ "home_origin": "http://localhost:61180" })).await;
        assert_eq!(status, StatusCode::OK, "{plain}");
        let forwarded = seen.lock().unwrap().take().expect("plain runtime launch");
        assert!(forwarded.get("launch_selector").is_none());

        let (status, extra) = launch(json!({
            "home_origin": "http://localhost:61180",
            "did": did,
            "zoom": "1"
        }))
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{extra}");
        assert_eq!(extra["error"], "invalid launch selector");
        assert!(seen.lock().unwrap().is_none());

        runtime_task.abort();
    }
}
