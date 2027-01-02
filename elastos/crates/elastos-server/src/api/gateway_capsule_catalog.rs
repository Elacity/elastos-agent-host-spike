use std::collections::BTreeMap;

use elastos_common::{AffordanceApprovalMode, AffordanceRisk, CapsuleAffordanceDescriptor};
use serde::{Deserialize, Serialize};

use super::*;

#[path = "gateway_capsule_catalog/bindings.rs"]
mod bindings;
#[path = "gateway_capsule_catalog/contract_audit.rs"]
mod contract_audit;
#[path = "gateway_capsule_catalog/read_model.rs"]
mod read_model;

use bindings::{
    resolve_capsule_method_binding, static_capsule_method_binding, RuntimeCapsuleAffordanceBinding,
};
pub(super) use read_model::{
    capsule_catalog_summary, capsule_catalog_summary_async, capsule_interface_registry_summary,
    capsule_interface_registry_summary_from_catalog, launch_catalog, CapsuleCatalogResponse,
    CapsuleInterfaceRegistryResponse,
};

const CAPSULE_INTERFACE_INVOKE_RESULT_SCHEMA: &str = "elastos.capsules.invoke-result/v1";

#[cfg(unix)]
type PreparationWorker = crate::api::capsule_inventory::preparation::PreparationOwner;
#[cfg(not(unix))]
type PreparationWorker = ();
pub(super) type ModelPreparationOwner = Arc<PreparationWorker>;

type PreparationOwners = BTreeMap<PathBuf, std::sync::Weak<PreparationWorker>>;

fn preparation_owners() -> std::sync::MutexGuard<'static, PreparationOwners> {
    static OWNERS: std::sync::Mutex<PreparationOwners> = std::sync::Mutex::new(BTreeMap::new());
    OWNERS.lock().unwrap_or_else(|error| error.into_inner())
}

/// The one that prepares models for the Home in this folder. Its route keeps
/// it, and Home's own services ask the same one.
pub(super) fn new_preparation_owner(data_dir: &std::path::Path) -> ModelPreparationOwner {
    let owner = ModelPreparationOwner::default();
    let mut owners = preparation_owners();
    owners.retain(|_, owner| owner.strong_count() > 0);
    owners.insert(data_dir.to_path_buf(), Arc::downgrade(&owner));
    owner
}

pub(super) fn preparation_owner(data_dir: &std::path::Path) -> Option<ModelPreparationOwner> {
    preparation_owners().get(data_dir)?.upgrade()
}

pub(super) async fn capsule_catalog(
    State(state): State<GatewayState>,
    headers: HeaderMap,
) -> Response {
    let result = async {
        let context = {
            let data = state.data_dir.clone();
            let headers = headers.clone();
            blocking_capsule_inventory(move || require_capsule_catalog_token(&data, &headers)).await
        }?;
        // Read before the apps are, so a change meanwhile is told as one.
        let lists = gateway_marketplace_capsules::version(&state).await;
        let catalog = caller_capsule_catalog_summary(&state, &context).await;
        anyhow::ensure!(
            {
                let data = state.data_dir.clone();
                let headers = headers.clone();
                blocking_capsule_inventory(move || require_capsule_catalog_token(&data, &headers))
                    .await
            }? == context,
            "catalog authority changed"
        );
        let mut catalog = serde_json::to_value(catalog)?;
        let marketplace = [MARKETPLACE_CAPSULE_ID];
        if require_home_launch_token_for_any_context(&state.data_dir, &headers, &marketplace)
            .is_ok()
        {
            name_custody_degradation(&state.data_dir, &mut catalog);
            catalog["lists"] = lists.into();
        }
        Ok::<_, anyhow::Error>(catalog)
    }
    .await;
    match result {
        Ok(catalog) => Json(catalog).into_response(),
        Err(err) => (
            StatusCode::FORBIDDEN,
            Json(serde_json::json!({ "error": gateway_error_text("catalog", &err) })),
        )
            .into_response(),
    }
}

/// Marketplace is told when the configured default pool cannot be used, and what
/// to do. The read changes nothing.
fn name_custody_degradation(data_dir: &std::path::Path, catalog: &mut serde_json::Value) {
    let configured =
        std::env::var(crate::protected_content_config::DEFAULT_CUSTODY_POOL_ADDRESS_ENV).ok();
    if let Some((reason, remediation)) =
        marketplace_catalog_custody_degradation(data_dir, configured.as_deref())
    {
        catalog["degraded"] = true.into();
        catalog["degradedReason"] = reason.into();
        catalog["remediation"] = remediation.into();
    }
}

fn marketplace_catalog_custody_degradation(
    data_dir: &std::path::Path,
    configured: Option<&str>,
) -> Option<(String, &'static str)> {
    if !crate::protected_content_runtime::protected_content_enabled(data_dir) {
        return None;
    }
    let configured = configured
        .map(str::trim)
        .filter(|value| !value.is_empty())?;
    let remediation = say!("server.open_custody_and_repair_or_add_the_configured");
    if crate::custody_pool_descriptor::parse_pool_address(configured).is_err() {
        return Some((
            say!("server.the_configured_default_custody_pool_address").to_string(),
            remediation,
        ));
    }
    match crate::protected_content_config::custom_custody_pool_configured(data_dir) {
        Ok(true) => None,
        Ok(false) => Some((
            say!("server.the_configured_default_custody_pool_is_not").to_string(),
            remediation,
        )),
        Err(error) => {
            tracing::warn!(
                error = %format!("{error:#}"),
                "Custody state cannot be read while building the Marketplace catalog"
            );
            Some((
                say!("server.custody_pool_state_cannot_be_read").to_string(),
                remediation,
            ))
        }
    }
}

#[cfg(unix)]
fn project_model_memory_fit(
    catalog: &mut CapsuleCatalogResponse,
    memory: Option<elastos_common::host_memory::HostMemory>,
) {
    for row in &mut catalog.capsules {
        if row.source == "signed-model-catalog" {
            row.model_memory_fit = row.model_content.as_ref().map(|metadata| {
                elastos_common::host_memory::model_memory_fit(metadata.minimum_memory_mb, memory)
            });
        }
    }
}

/// Ubuntu 23.10 and later can keep a program without an AppArmor profile from making
/// the closed space in which a model runs. The start of a model still tries, and
/// says so; this names it before the download.
#[cfg(unix)]
fn model_start_blocked_by(restriction: &str, label: &str, root: bool) -> Option<&'static str> {
    (restriction.trim() == "1" && label.trim_end_matches(['\n', '\0']) == "unconfined" && !root)
        .then_some("unprivileged_user_namespaces")
}

#[cfg(all(test, unix))]
tokio::task_local! {
    /// The folder that stands for `/` in a test, and whether its Home runs as root.
    pub(super) static TEST_MODEL_HOST: (String, bool);
}

#[cfg(unix)]
fn observe_model_start_block() -> Option<&'static str> {
    let (system, root) = (String::new(), unsafe { libc::geteuid() } == 0);
    #[cfg(test)]
    let (system, root) = TEST_MODEL_HOST
        .try_with(Clone::clone)
        .unwrap_or((system, root));
    // Neither file is there on another system, and nothing is said then.
    let read = |path: &str| std::fs::read_to_string(format!("{system}{path}")).unwrap_or_default();
    model_start_blocked_by(
        &read("/proc/sys/kernel/apparmor_restrict_unprivileged_userns"),
        &read("/proc/self/attr/current"),
        root,
    )
}

#[cfg(unix)]
fn project_model_start_block(catalog: &mut CapsuleCatalogResponse, blocked: Option<&'static str>) {
    for row in &mut catalog.capsules {
        if row.source == "signed-model-catalog" {
            row.model_start_blocked_by = blocked;
        }
    }
}

async fn caller_capsule_catalog_summary(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
) -> CapsuleCatalogResponse {
    let mut catalog = caller_capsule_catalog_rows(state, context).await;
    // A publisher is named only for an installed package whose row matches a
    // record of the installed signed release; any failure names none.
    let data_dir = state.data_dir.clone();
    let signers =
        tokio::task::spawn_blocking(move || crate::setup::catalogue_release_signers(&data_dir))
            .await
            .map_err(anyhow::Error::from)
            .and_then(|signers| signers)
            .unwrap_or_else(|error| {
                tracing::debug!("installed release publishers unavailable: {error:#}");
                Default::default()
            });
    read_model::project_release_publishers(&mut catalog, &signers);
    catalog
}

async fn caller_capsule_catalog_rows(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
) -> CapsuleCatalogResponse {
    // Home may have started offline without its pinned catalogue; Local AI's
    // read retries it, and otherwise reports it unavailable.
    if let Err(error) = crate::setup::retry_model_catalog(&state.data_dir).await {
        tracing::debug!("model catalogue unavailable: {error:#}");
    }
    #[cfg(unix)]
    {
        // Catalog trust may be revoked while the provider is answering. So the
        // signed entries only say here which models to ask about, and the rows
        // are built after the answers.
        // Each signed model CID keeps its own admission and offer projection.
        let data_dir = state.data_dir.clone();
        let entries = blocking_capsule_inventory(move || {
            crate::api::capsule_inventory::model_catalog_entries(&data_dir)
        });
        let mut projections = Vec::new();
        for entry in entries.await.ok().flatten().unwrap_or_default() {
            projections.push((
                entry.cid.clone(),
                crate::api::capsule_inventory::preparation::model_runtime_projection(
                    &state.data_dir,
                    state.provider_registry.as_deref(),
                    context,
                    &entry.cid,
                    None,
                )
                .await,
            ));
        }
        let mut catalog = launch_catalog(state).await;
        project_model_memory_fit(
            &mut catalog,
            elastos_common::host_memory::observe_host_memory(std::env::consts::OS).ok(),
        );
        project_model_start_block(&mut catalog, observe_model_start_block());
        for row in &mut catalog.capsules {
            if row.model_content.is_some() {
                row.model_runtime = Some(
                    projections
                        .iter()
                        .find(|(cid, _)| row.cid.as_ref() == Some(cid))
                        .map(|(_, projection)| projection.clone())
                        .unwrap_or_else(
                            crate::api::capsule_inventory::preparation::unavailable_model_runtime_projection,
                        ),
                );
                let current = row.model_runtime.as_ref().unwrap();
                if current["admitted"] == true {
                    row.state = if current["dispatch_ready"] == true {
                        "ready"
                    } else {
                        "admitted"
                    }
                    .into();
                    row.cid_state = "admission-verified".into();
                    row.trust_state = "publisher-verified-admitted".into();
                    row.projection.audit_mirror.note = Some(
                        if current["dispatch_ready"] == true {
                            say!("server.content_admitted_a_matching_current_model")
                        } else {
                            say!("server.content_admitted_a_matching_current_model_2")
                        }
                        .into(),
                    );
                }
            }
        }
        catalog
    }
    #[cfg(not(unix))]
    {
        let _ = context;
        launch_catalog(state).await
    }
}

pub(super) async fn capsule_interfaces(
    State(state): State<GatewayState>,
    headers: HeaderMap,
) -> Response {
    let inventory_result = {
        let data = state.data_dir.clone();
        let headers = headers.clone();
        blocking_capsule_inventory(move || require_capsule_catalog_token(&data, &headers)).await
    };
    match inventory_result {
        Ok(context) => {
            let own = capsule_interface_registry_summary_with_bindings(
                &state.data_dir,
                state.provider_registry.as_deref(),
            );
            let mut answer = serde_json::json!(own.await);
            answer["from_other_makers"] = from_other_makers(&state.data_dir, context).await;
            Json(answer).into_response()
        }
        Err(err) => (
            StatusCode::FORBIDDEN,
            Json(serde_json::json!({ "error": gateway_error_text("catalog", &err) })),
        )
            .into_response(),
    }
}

/// What the services and WebSpaces of other makers on this Home can do, in the
/// form that each maker signed. What is here is for those who manage this Home.
/// Reading it allows nothing: a call names the resource, and the person decides.
async fn from_other_makers(
    data_dir: &std::path::Path,
    context: HomeLaunchTokenContext,
) -> serde_json::Value {
    let home = home_launch_auth_data_dir(data_dir);
    let read = blocking_capsule_inventory(move || {
        if gateway_home_system::require_admin_principal(&home, &context).is_err() {
            return anyhow::Ok(Vec::new());
        }
        let mut found = Vec::new();
        for (name, bundles) in crate::outside_services::kept::here(&home)? {
            let Some(cid) = &bundles.active else { continue };
            let service = crate::outside_services::stored(&home, cid, &bundles.publisher_did);
            // One that cannot be read, or says nothing, is not told as able to do nothing.
            if let Some(service) = service?.filter(|service| !service.methods.is_empty()) {
                found.push(serde_json::json!({
                    "kind": "service", "name": name, "publisher_did": bundles.publisher_did,
                    "interface": service.interface(),
                }));
            }
        }
        for space in crate::built_webspaces::offer::shown(&home)? {
            if let Some(interface) = &space.interface {
                found.push(serde_json::json!({
                    "kind": "webspace", "name": space.name, "publisher_did": space.publisher_did,
                    "interface": interface,
                }));
            }
        }
        Ok(found)
    });
    match read.await {
        Ok(found) => serde_json::json!(found),
        Err(error) => {
            tracing::warn!("what other makers offer here cannot be read: {error:#}");
            // Not an empty list: Home does not know.
            serde_json::Value::Null
        }
    }
}

pub(super) async fn capsule_interface_registry_summary_with_bindings(
    data_dir: &std::path::Path,
    registry: Option<&elastos_runtime::provider::ProviderRegistry>,
) -> read_model::CapsuleInterfaceRegistryResponse {
    capsule_interface_registry_summary_with_bindings_from_catalog(
        &capsule_catalog_summary_async(data_dir).await,
        registry,
    )
    .await
}

pub(super) async fn capsule_interface_registry_summary_with_bindings_from_catalog(
    catalog: &CapsuleCatalogResponse,
    registry: Option<&elastos_runtime::provider::ProviderRegistry>,
) -> read_model::CapsuleInterfaceRegistryResponse {
    let mut summary = capsule_interface_registry_summary_from_catalog(catalog);
    for entry in &mut summary.interfaces {
        let mut bindings = Vec::with_capacity(entry.interface.methods.len());
        for method in &entry.interface.methods {
            bindings.push(
                resolve_capsule_method_binding(method, registry)
                    .await
                    .summary,
            );
        }
        entry.bindings = bindings;
    }
    summary.counts.executable_methods = summary
        .interfaces
        .iter()
        .flat_map(|entry| entry.bindings.iter())
        .filter(|binding| binding.executable)
        .count();
    summary
}

pub(super) fn capsule_affordance_static_executable(method: &CapsuleAffordanceDescriptor) -> bool {
    static_capsule_method_binding(method).summary.executable
}

pub(super) async fn capsule_contract_audit(
    State(state): State<GatewayState>,
    headers: HeaderMap,
) -> Response {
    match require_home_launch_token_context(&state.data_dir, &headers, SYSTEM_CAPSULE_ID) {
        Ok(_) => {
            let report = contract_audit::capsule_contract_audit_summary(&state).await;
            let status = if report.ok {
                StatusCode::OK
            } else {
                StatusCode::CONFLICT
            };
            (status, Json(report)).into_response()
        }
        Err(err) => (
            StatusCode::FORBIDDEN,
            Json(serde_json::json!({ "error": gateway_error_text("catalog", &err) })),
        )
            .into_response(),
    }
}

pub(super) async fn capsule_interface_invoke(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    owner: Option<Extension<ModelPreparationOwner>>,
    Json(request): Json<CapsuleInterfaceInvokeRequest>,
) -> Response {
    let resolved = {
        let data = state.data_dir.clone();
        let request = request.clone();
        blocking_capsule_inventory(move || resolve_capsule_affordance(&data, &request)).await
    };
    let resolved = match resolved {
        Ok(resolved) => resolved,
        Err(err) => {
            return capsule_invoke_request_error(
                &request,
                StatusCode::BAD_REQUEST,
                "affordance_not_declared",
                &err.to_string(),
            )
        }
    };

    let allowed_app = resolved.capsule.clone();
    let (caller_app, context) = match require_home_launch_token_for_any_app_context(
        &state.data_dir,
        &headers,
        &[allowed_app.as_str()],
    ) {
        Ok(value) => value,
        Err(err) => {
            return capsule_invoke_request_error(
                &request,
                StatusCode::FORBIDDEN,
                "forbidden",
                &err.to_string(),
            )
        }
    };

    let request_id = request.request_id.trim();
    if request_id.is_empty()
        || request_id.len() > 160
        || !request_id
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | ':' | '.'))
    {
        return capsule_invoke_error(
            &resolved,
            request_id,
            StatusCode::BAD_REQUEST,
            "invalid_request_id",
            "request_id must be a stable ASCII correlation id",
        );
    }
    let request_binding = crate::esp_binding::esp_request_binding(
        request_id,
        context.principal_id(),
        &resolved.capsule,
        Some(&resolved.interface_id),
        &resolved.method.id,
        resolved.method.resource.iter().cloned(),
        &request.input,
    );
    let binding =
        resolve_capsule_method_binding(&resolved.method, state.provider_registry.as_deref()).await;
    if let Err(err) = append_provider_effect_audit(
        &state.data_dir,
        ProviderEffectAuditInput {
            capsule_id: &resolved.capsule,
            event_type: "capsule.affordance.requested",
            principal_id: context.principal_id(),
            session_id: context.session_id(),
            request_id,
            result: "requested",
            reason: &format!(
                "{} requested {} through {}",
                caller_app, resolved.method.id, resolved.interface_id
            ),
        },
    ) {
        return capsule_invoke_error(
            &resolved,
            request_id,
            StatusCode::INTERNAL_SERVER_ERROR,
            "audit_failed",
            &err.to_string(),
        );
    }

    let runtime_binding = match (binding.summary.executable, binding.runtime_binding) {
        (true, Some(runtime_binding)) => runtime_binding,
        _ => {
            let approval_required = binding.summary.state == "approval-required";
            let status = if approval_required {
                StatusCode::FORBIDDEN
            } else {
                StatusCode::NOT_IMPLEMENTED
            };
            let code = if approval_required {
                "approval_required"
            } else {
                "affordance_not_bound"
            };
            let message = binding
                .summary
                .reason
                .as_deref()
                .unwrap_or("method is not executable through generic interface invocation");
            let _ = append_provider_effect_audit(
                &state.data_dir,
                ProviderEffectAuditInput {
                    capsule_id: &resolved.capsule,
                    event_type: "capsule.affordance.failed",
                    principal_id: context.principal_id(),
                    session_id: context.session_id(),
                    request_id,
                    result: "failed",
                    reason: message,
                },
            );
            return capsule_invoke_error(&resolved, request_id, status, code, message);
        }
    };
    let output = match dispatch_capsule_affordance(
        &state,
        &context,
        &request,
        runtime_binding,
        &resolved,
        &headers,
        owner.as_ref().map(|extension| &extension.0),
    )
    .await
    {
        Ok(output) => output,
        Err((status, code, message)) => {
            let _ = append_provider_effect_audit(
                &state.data_dir,
                ProviderEffectAuditInput {
                    capsule_id: &resolved.capsule,
                    event_type: "capsule.affordance.failed",
                    principal_id: context.principal_id(),
                    session_id: context.session_id(),
                    request_id,
                    result: "failed",
                    reason: &message,
                },
            );
            return capsule_invoke_error(&resolved, request_id, status, code, &message);
        }
    };

    // Async catalog/provider reads retain the same admitted caller and method.
    if matches!(
        runtime_binding,
        RuntimeCapsuleAffordanceBinding::CatalogList
            | RuntimeCapsuleAffordanceBinding::ModelPreparation
    ) {
        let current = require_home_launch_token_for_any_app_context(
            &state.data_dir,
            &headers,
            &[resolved.capsule.as_str()],
        );
        let method = {
            let data = state.data_dir.clone();
            let request = request.clone();
            blocking_capsule_inventory(move || resolve_capsule_affordance(&data, &request)).await
        };
        if !current.is_ok_and(|(_, current)| current == context)
            || !method.is_ok_and(|current| {
                serde_json::to_value(&current.method).ok()
                    == serde_json::to_value(&resolved.method).ok()
            })
        {
            return capsule_invoke_error(
                &resolved,
                request_id,
                StatusCode::FORBIDDEN,
                "authority_changed",
                say!("server.this_action_is_no_longer_available"),
            );
        }
    }

    if let Err(err) = append_provider_effect_audit(
        &state.data_dir,
        ProviderEffectAuditInput {
            capsule_id: &resolved.capsule,
            event_type: "capsule.affordance.completed",
            principal_id: context.principal_id(),
            session_id: context.session_id(),
            request_id,
            result: "completed",
            reason: &format!("Runtime completed {}", resolved.method.id),
        },
    ) {
        return capsule_invoke_error(
            &resolved,
            request_id,
            StatusCode::INTERNAL_SERVER_ERROR,
            "audit_failed",
            &err.to_string(),
        );
    }

    Json(CapsuleInterfaceInvokeResponse {
        schema: CAPSULE_INTERFACE_INVOKE_RESULT_SCHEMA.to_string(),
        status: "ok".to_string(),
        capsule: resolved.capsule,
        interface: resolved.interface_id,
        method: resolved.method.id,
        request_id: request_id.to_string(),
        request_binding,
        output,
    })
    .into_response()
}

pub(super) fn require_capsule_catalog_token(
    data_dir: &std::path::Path,
    headers: &HeaderMap,
) -> anyhow::Result<HomeLaunchTokenContext> {
    let mut allowed_apps = HOMES_OWN_CATALOG_APPS.map(String::from).to_vec();
    let own = require_home_launch_token_for_any_context(data_dir, headers, &HOMES_OWN_CATALOG_APPS);
    if own.is_ok() {
        return own;
    }
    // Only another shell needs the whole catalog to find out who may read it.
    for capsule in capsule_catalog_summary(data_dir).capsules {
        if capsule.role == CapsuleRole::Shell && capsule.launchable {
            allowed_apps.push(capsule.name);
        }
    }
    let allowed_refs = allowed_apps.iter().map(String::as_str).collect::<Vec<_>>();
    require_home_launch_token_for_any_context(data_dir, headers, &allowed_refs)
}

/// Home's own apps that read the catalog.
const HOMES_OWN_CATALOG_APPS: [&str; 5] = [
    HOME_CAPSULE_ID,
    MARKETPLACE_CAPSULE_ID,
    SYSTEM_CAPSULE_ID,
    "assistant",
    "home-agent",
];

fn resolve_capsule_affordance(
    data_dir: &std::path::Path,
    request: &CapsuleInterfaceInvokeRequest,
) -> anyhow::Result<ResolvedCapsuleAffordance> {
    let capsule_name = request.capsule.trim();
    let interface_id = request.interface.trim();
    let method_id = request.method.trim();
    if capsule_name.is_empty() || interface_id.is_empty() || method_id.is_empty() {
        anyhow::bail!("capsule, interface, and method are required");
    }

    let catalog = capsule_catalog_summary(data_dir);
    let capsule = catalog
        .capsules
        .iter()
        .filter(|candidate| candidate.name == capsule_name)
        .min_by_key(|candidate| candidate.active_cid.is_some())
        .ok_or_else(|| anyhow::anyhow!("capsule not found: {}", capsule_name))?;
    let interface = capsule
        .interfaces
        .iter()
        .find(|candidate| candidate.id == interface_id)
        .ok_or_else(|| anyhow::anyhow!("interface not declared: {}", interface_id))?;
    let method = interface
        .methods
        .iter()
        .find(|candidate| candidate.id == method_id)
        .ok_or_else(|| anyhow::anyhow!("method not declared: {}", method_id))?;

    Ok(ResolvedCapsuleAffordance {
        capsule: capsule.name.clone(),
        interface_id: interface.id.clone(),
        method: method.clone(),
    })
}

#[cfg(unix)]
fn revalidate_preparation_caller_method(
    data_dir: &std::path::Path,
    request: &CapsuleInterfaceInvokeRequest,
    expected_method: &serde_json::Value,
) -> anyhow::Result<()> {
    use crate::api::capsule_inventory::{
        installed_capsules_root, installed_external_component_names, load_capsule_manifest,
    };

    let capsule_name = request.capsule.trim();
    // Match the installed catalog's membership and manifest validation while
    // reading only this caller's descriptor, without rebuilding presentation.
    anyhow::ensure!(
        installed_external_component_names(data_dir)
            .is_some_and(|names| names.contains(capsule_name)),
        "preparation caller is no longer installed"
    );
    let manifest = load_capsule_manifest(
        &installed_capsules_root(data_dir).join(capsule_name),
        capsule_name,
    )
    .filter(|manifest| manifest.model_content.is_none())
    .ok_or_else(|| anyhow::anyhow!("preparation caller manifest is unavailable"))?;
    let method = manifest
        .interfaces
        .iter()
        .find(|interface| interface.id == request.interface.trim())
        .and_then(|interface| {
            interface
                .methods
                .iter()
                .find(|method| method.id == request.method.trim())
        })
        .ok_or_else(|| anyhow::anyhow!("preparation method is unavailable"))?;
    anyhow::ensure!(
        serde_json::to_value(method)? == *expected_method,
        "preparation method changed"
    );
    Ok(())
}

fn affordance_invocation_policy(
    method: &CapsuleAffordanceDescriptor,
) -> Result<(), (StatusCode, &'static str, &'static str)> {
    if method.approval == AffordanceApprovalMode::User {
        return Err((
            StatusCode::FORBIDDEN,
            "approval_required",
            "user-approved affordance invocation is not enabled yet",
        ));
    }
    if matches!(
        method.risk,
        AffordanceRisk::Payment
            | AffordanceRisk::Rights
            | AffordanceRisk::Actuator
            | AffordanceRisk::Privileged
    ) {
        return Err((
            StatusCode::FORBIDDEN,
            "approval_required",
            "high-risk affordances require explicit user approval before invocation",
        ));
    }
    Ok(())
}

async fn dispatch_capsule_affordance(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
    request: &CapsuleInterfaceInvokeRequest,
    binding: RuntimeCapsuleAffordanceBinding,
    resolved: &ResolvedCapsuleAffordance,
    headers: &HeaderMap,
    owner: Option<&ModelPreparationOwner>,
) -> Result<serde_json::Value, (StatusCode, &'static str, String)> {
    match binding {
        RuntimeCapsuleAffordanceBinding::CatalogList => {
            serde_json::to_value(caller_capsule_catalog_summary(state, context).await)
                .map(|catalog| serde_json::json!({ "catalog": catalog }))
                .map_err(|err| {
                    (
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "serialization_failed",
                        err.to_string(),
                    )
                })
        }
        RuntimeCapsuleAffordanceBinding::CapsuleLaunch => {
            dispatch_capsule_launch_affordance(state, context, request).await
        }
        RuntimeCapsuleAffordanceBinding::ModelPreparation => {
            #[cfg(unix)]
            {
                use crate::api::capsule_inventory::preparation::{PreparationCaller, Revalidate};
                let invoke = || -> anyhow::Result<serde_json::Value> {
                    let owner =
                        owner.ok_or_else(|| anyhow::anyhow!("preparation owner unavailable"))?;
                    let data = state.data_dir.clone();
                    let headers = headers.clone();
                    let expected_context = context.clone();
                    let expected_method = serde_json::to_value(&resolved.method)?;
                    let guard_request = CapsuleInterfaceInvokeRequest {
                        request_id: request.request_id.clone(),
                        capsule: request.capsule.clone(),
                        interface: request.interface.clone(),
                        method: request.method.clone(),
                        input: request.input.clone(),
                    };
                    // The invocation owner retains the admitted token privately,
                    // revalidating current launch authority and the exact method
                    // between effects. No bearer token enters inventory storage.
                    let revalidate: Revalidate = Arc::new(move || {
                        let (_, current) = require_home_launch_token_for_any_app_context(
                            &data,
                            &headers,
                            &[guard_request.capsule.as_str()],
                        )?;
                        anyhow::ensure!(
                            current == expected_context,
                            "preparation authority changed"
                        );
                        revalidate_preparation_caller_method(
                            &data,
                            &guard_request,
                            &expected_method,
                        )
                    });
                    owner.invoke(
                        &state.data_dir,
                        state.provider_registry.clone(),
                        PreparationCaller {
                            context,
                            capsule: &resolved.capsule,
                            interface: &resolved.interface_id,
                            method: &resolved.method,
                        },
                        &request.request_id,
                        &request.input,
                        revalidate,
                    )
                };
                let mut output = invoke().map_err(preparation_invoke_error)?;
                let cid = output["cid"].as_str().unwrap_or("");
                let operation = output["operation_id"].as_str();
                let projection =
                    crate::api::capsule_inventory::preparation::model_runtime_projection(
                        &state.data_dir,
                        state.provider_registry.as_deref(),
                        context,
                        cid,
                        operation,
                    )
                    .await;
                if operation.is_some() && projection["preparation"].is_object() {
                    output = projection["preparation"].clone();
                }
                for field in [
                    "admitted",
                    "kept",
                    "dispatch_ready",
                    "dispatch_unavailable_reason",
                    "offer_id",
                ] {
                    output[field] = projection[field].clone();
                }
                Ok(output)
            }
            #[cfg(not(unix))]
            {
                let _ = (resolved, headers, owner);
                Err((
                    StatusCode::NOT_IMPLEMENTED,
                    "preparation_unavailable",
                    say!("server.model_preparation_is_unavailable").into(),
                ))
            }
        }
    }
}

/// Known Runtime refusal facts have bounded prose; provider details stay private.
#[cfg(unix)]
fn preparation_invoke_error(error: anyhow::Error) -> (StatusCode, &'static str, String) {
    if let Some(expired) = error
        .downcast_ref::<crate::api::capsule_inventory::preparation::PreparationRequestExpired>(
    ) {
        return (
            StatusCode::CONFLICT,
            expired.public_class(),
            expired.public_message().into(),
        );
    }
    use crate::api::capsule_inventory::preparation::ModelKeptByOthers;
    if error.is::<ModelKeptByOthers>() {
        return (
            StatusCode::CONFLICT,
            ModelKeptByOthers::CODE,
            ModelKeptByOthers::MESSAGE.into(),
        );
    }
    use crate::api::capsule_inventory::preparation::ModelBusy;
    if error.is::<ModelBusy>() {
        return (
            StatusCode::CONFLICT,
            ModelBusy::CODE,
            ModelBusy::MESSAGE.into(),
        );
    }
    if let Some(memory) =
        error.downcast_ref::<crate::api::capsule_inventory::preparation::PreparationMemoryRefusal>()
    {
        return (
            StatusCode::CONFLICT,
            memory.public_class(),
            memory.public_message().into(),
        );
    }
    if let Some(budget) =
        error.downcast_ref::<crate::api::capsule_inventory::preparation::PreparationBudgetRefusal>()
    {
        return (
            StatusCode::CONFLICT,
            budget.public_class(),
            budget.public_message().into(),
        );
    }
    if let Some(space) = error.downcast_ref::<elastos_common::NotEnoughFreeSpace>() {
        let reason = space.to_string();
        let reason = reason
            .strip_prefix("not enough free space: ")
            .unwrap_or(&reason);
        return (
            StatusCode::INSUFFICIENT_STORAGE,
            "not_enough_free_space",
            format!(
                say!("server.not_enough_free_disk_space_on_this_home"),
                reason = reason
            ),
        );
    }
    tracing::debug!(error = ?error, "private model preparation invocation failed");
    (
        StatusCode::CONFLICT,
        "preparation_unavailable",
        say!("server.model_preparation_is_unavailable").into(),
    )
}

async fn dispatch_capsule_launch_affordance(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
    request: &CapsuleInterfaceInvokeRequest,
) -> Result<serde_json::Value, (StatusCode, &'static str, String)> {
    let target = request
        .input
        .get("target")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .unwrap_or_default();
    if target.is_empty() || target == HOME_CAPSULE_ID {
        return Err((
            StatusCode::BAD_REQUEST,
            "invalid_target",
            "invalid Home target".to_string(),
        ));
    }

    let catalog = launch_catalog(state).await;
    let catalog_target = catalog
        .capsules
        .iter()
        .filter(|capsule| {
            capsule.name == target || capsule.launch_target.as_deref() == Some(target)
        })
        .min_by_key(|row| row.active_cid.is_some())
        .ok_or_else(|| {
            (
                StatusCode::NOT_FOUND,
                "target_not_found",
                "launch target not found".to_string(),
            )
        })?;
    if let Some(code) = catalog_target.closed_because() {
        let cause = catalog_target.description.clone();
        return Err((StatusCode::FORBIDDEN, code, cause));
    }
    if !catalog_target.launchable {
        return Err((
            StatusCode::FORBIDDEN,
            "target_not_launchable",
            "target is not installed and launchable".to_string(),
        ));
    }

    let target_name = catalog_target
        .launch_target
        .as_deref()
        .unwrap_or(catalog_target.name.as_str());
    // Only the ledger projection supplies a CID. The caller selects a name.
    let active_cid = catalog_target.active_cid.as_deref();
    let target_summary = if active_cid.is_some() {
        home_targets_from_catalog(&catalog)
            .into_iter()
            .find(|app| app.target == target_name)
    } else {
        let data = state.data_dir.clone();
        let target = target_name.to_string();
        blocking_capsule_inventory(move || home_launch_target(&data, &target)).await
    }
    .ok_or_else(|| {
        (
            StatusCode::NOT_FOUND,
            "target_not_found",
            "Home launch target not found".to_string(),
        )
    })?;
    if let Some((code, why)) = no_page_to_open(&target_summary) {
        return Err((StatusCode::CONFLICT, code, why));
    }
    if let Some(viewer) = target_summary.viewer.as_deref() {
        ensure_home_target_package(&state.data_dir, viewer, false)
            .await
            .map_err(|err| {
                let (status, code) = if err.is::<crate::setup::CapsuleAdmissionRefused>() {
                    (StatusCode::FORBIDDEN, "capsule_admission_refused")
                } else {
                    (StatusCode::BAD_GATEWAY, "runtime_launch_failed")
                };
                (status, code, format!("{err:#}"))
            })?;
    }
    let launch = finish_catalog_launch(launch_runtime_backed_home_target(
        &state.data_dir,
        target_summary.target.as_str(),
        context,
        None,
        active_cid,
        false,
        None,
    ))
    .await?
    .map_err(|err| {
        (
            StatusCode::FORBIDDEN,
            "capsule_admission_refused",
            format!("{err:#}"),
        )
    })?;
    catalog_launch_output(&state.data_dir, &target_summary, context, launch)
}

async fn finish_catalog_launch<F, T>(launch: F) -> Result<T, (StatusCode, &'static str, String)>
where
    F: std::future::Future<Output = T>,
{
    run_home_launch_budget(launch).await
}

fn catalog_launch_output(
    data_dir: &std::path::Path,
    target_summary: &HomeTargetSummary,
    context: &HomeLaunchTokenContext,
    launch: Option<GatewayRuntimeLaunchOutcome>,
) -> Result<serde_json::Value, (StatusCode, &'static str, String)> {
    if let Some(refusal) = runtime_launch_refusal(launch.as_ref()) {
        return Err(refusal);
    }
    let route = append_home_launch_token(
        data_dir,
        &target_summary.route,
        target_summary.target.as_str(),
        target_summary
            .viewer
            .as_deref()
            .unwrap_or(target_summary.target.as_str()),
        &BTreeMap::new(),
        context,
    )
    .map_err(|err| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            "launch_token_failed",
            err.to_string(),
        )
    })?;

    let run = launch
        .as_ref()
        .and_then(|summary| summary.capsule_id.clone())
        .filter(|_| target_summary.attach_kind == SCREEN);
    let drawn = match run {
        None => None,
        // Home's page draws it. It has a run and a right, and no address.
        Some(run) => {
            let app = target_summary
                .viewer
                .as_deref()
                .unwrap_or(target_summary.target.as_str());
            let token = issue_home_projection_launch_token_with_context(
                data_dir,
                &target_summary.target,
                app,
                context,
            )
            .map_err(|err| {
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "launch_token_failed",
                    err.to_string(),
                )
            })?;
            Some(HomeLaunchDrawn {
                app: app.to_string(),
                run: Some(run),
                window: 0,
                app_token: token,
                query: None,
            })
        }
    };

    let mut opened = serde_json::json!({
        "target": target_summary.target,
        "title": target_summary.title,
        "route": route,
        "attach_kind": target_summary.attach_kind,
        "role": target_summary.role,
        "target_kind": target_summary.target_kind,
        "launch_status": launch.as_ref().map(|summary| summary.status.clone()),
        "launch_detail": launch.as_ref().and_then(|summary| summary.detail.clone()),
        "capsule_id": launch.and_then(|summary| summary.capsule_id),
    });
    if let (Some(drawn), Some(opened)) = (drawn, opened.as_object_mut()) {
        if let Ok(serde_json::Value::Object(drawn)) = serde_json::to_value(drawn) {
            opened.extend(drawn);
        }
    }
    Ok(opened)
}

fn runtime_launch_refusal(
    launch: Option<&GatewayRuntimeLaunchOutcome>,
) -> Option<(StatusCode, &'static str, String)> {
    let launch = launch?;
    // A rights check that refused is told in its own words, not by its code.
    let denial = launch
        .detail
        .as_deref()
        .filter(|_| launch.status == "failed")
        .and_then(crate::access_gate::AccessDenial::from_code);
    if let Some(denial) = denial {
        let status = if crate::runtime::access_check_unavailable(&denial) {
            StatusCode::SERVICE_UNAVAILABLE
        } else {
            StatusCode::FORBIDDEN
        };
        return Some((status, denial.code(), denial.to_string()));
    }
    match launch.status.as_str() {
        "launched" => None,
        "unconfirmed" => Some(home_launch_unconfirmed()),
        "bundle_revoked" => Some((
            StatusCode::FORBIDDEN,
            "bundle_revoked",
            launch.detail.clone().unwrap_or_default(),
        )),
        "failed" if launch.detail.as_deref() == Some("runtime_launch_deadline") => {
            Some(home_launch_not_sent())
        }
        _ => Some((
            StatusCode::BAD_GATEWAY,
            "runtime_launch_failed",
            launch
                .detail
                .clone()
                .unwrap_or_else(|| say!("server.runtime_launch_failed").to_string()),
        )),
    }
}

fn capsule_invoke_error(
    resolved: &ResolvedCapsuleAffordance,
    request_id: &str,
    status: StatusCode,
    code: &str,
    message: &str,
) -> Response {
    (
        status,
        Json(serde_json::json!({
            "schema": CAPSULE_INTERFACE_INVOKE_RESULT_SCHEMA,
            "status": "error",
            "code": code,
            "message": message,
            "capsule": resolved.capsule,
            "interface": resolved.interface_id,
            "method": resolved.method.id,
            "request_id": request_id,
        })),
    )
        .into_response()
}

fn capsule_invoke_request_error(
    request: &CapsuleInterfaceInvokeRequest,
    status: StatusCode,
    code: &str,
    message: &str,
) -> Response {
    (
        status,
        Json(serde_json::json!({
            "schema": CAPSULE_INTERFACE_INVOKE_RESULT_SCHEMA,
            "status": "error",
            "code": code,
            "message": message,
            "capsule": request.capsule,
            "interface": request.interface,
            "method": request.method,
            "request_id": request.request_id,
        })),
    )
        .into_response()
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CapsuleInterfaceInvokeRequest {
    request_id: String,
    capsule: String,
    interface: String,
    method: String,
    #[serde(default)]
    input: serde_json::Value,
}

#[derive(Serialize)]
struct CapsuleInterfaceInvokeResponse {
    schema: String,
    status: String,
    capsule: String,
    interface: String,
    method: String,
    request_id: String,
    request_binding: crate::esp_binding::EspRequestBinding,
    output: serde_json::Value,
}

#[derive(Debug)]
struct ResolvedCapsuleAffordance {
    capsule: String,
    interface_id: String,
    method: CapsuleAffordanceDescriptor,
}

#[cfg(test)]
mod tests {
    use super::*;
    use elastos_common::CapsuleExecution;
    use std::collections::BTreeSet;
    use std::fs;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[cfg(unix)]
    #[tokio::test]
    async fn launch_affordance_refuses_unadmitted_viewer_without_signing_a_token() {
        use super::super::gateway_home_token::home_launch_signature_calls_for_test;

        let home = crate::setup::release_closure_tests::signed_gba_home(|_| None).await;
        fs::write(
            home.data.join("capsules/object-provider/payload.bin"),
            b"tampered",
        )
        .unwrap();
        let state = GatewayState {
            provider_registry: None,
            collaboration_chat_product_port: None,
            collaboration_presence_product_port: None,
            carrier_endpoint: None,
            collaboration_discovery_service: None,
            browser_internet: Default::default(),
            walletconnect: Default::default(),
            identity_manager: Default::default(),
            cache_dir: home.data.clone(),
            data_dir: home.data.clone(),
        };
        let context = bind_device_session_grant(&home.data, &[HOME_CAPSULE_ID]).unwrap();
        let before = home_launch_signature_calls_for_test(&home.data);
        let request = CapsuleInterfaceInvokeRequest {
            request_id: "viewer-admission".to_string(),
            capsule: "elastos://capsules/*".to_string(),
            interface: "capsule.open".to_string(),
            method: "launch".to_string(),
            input: serde_json::json!({"target": "gba-nonogram"}),
        };

        let result = dispatch_capsule_launch_affordance(&state, &context, &request).await;
        assert_eq!(home_launch_signature_calls_for_test(&home.data), before);
        let (status, code, message) = result.expect_err("unadmitted viewer must be refused");
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(code, "capsule_admission_refused");
        assert!(
            message.contains("object-provider") && message.contains("installed bytes differ"),
            "{message}"
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn browser_catalogue_reuses_only_the_unchanged_verified_release() {
        use sha2::{Digest, Sha256};
        use std::os::unix::fs::PermissionsExt;

        let mut fixture = crate::installed_release::tests::Fixture::new();
        let data_root = fixture.data.clone();
        let data = data_root.as_path();
        let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
        activate_test_capsule(data, "browser");
        copy_test_tree(
            &repo.join("capsules/browser/capsule.json"),
            &data.join("capsules/browser/capsule.json"),
        );
        copy_test_tree(
            &repo.join("capsules/browser/browser/index.html"),
            &data.join("capsules/browser/browser/index.html"),
        );
        let supervisor = data.join("bin/browser-vz-engine-supervisor");
        fs::create_dir_all(supervisor.parent().unwrap()).unwrap();
        let script = b"#!/bin/sh\nprintf '%s\\n' '{\"schema\":\"elastos.browser.vm-host-capabilities/v1\",\"available\":true}'\n";
        fs::write(&supervisor, script).unwrap();
        fs::set_permissions(&supervisor, fs::Permissions::from_mode(0o755)).unwrap();
        let components_path = data.join("components.json");
        let mut components: serde_json::Value =
            serde_json::from_slice(&fs::read(&components_path).unwrap()).unwrap();
        components["external"]["browser-vz-engine-supervisor"] = serde_json::json!({
            "install_path": "bin/browser-vz-engine-supervisor",
            "platforms": {(crate::setup::detect_platform()): {
                "install_path": "bin/browser-vz-engine-supervisor",
                "release_path": "browser-vz-engine-supervisor", "size": script.len(),
                "cid": crate::installed_release::tests::raw_cid(script),
                "checksum": format!("sha256:{}", hex::encode(Sha256::digest(script)))
            }}
        });
        fs::write(&components_path, serde_json::to_vec(&components).unwrap()).unwrap();
        fixture.bind_native_records();

        let catalogue = || {
            read_model::capsule_catalog_summary_for_with_host_check(
                data,
                "linux-arm64",
                |data, platform| {
                    crate::setup::linux_host_setup_message_with_kvm(data, platform, true)
                },
                None,
            )
            .capsules
            .into_iter()
            .find(|capsule| capsule.name == "browser")
            .expect("Browser catalogue row")
            .description
        };
        let reads = || crate::setup::catalogue_release_verification_count(data);
        let ready_catalogue = || {
            use std::time::{Duration, Instant};

            // A check of files from this very second is not kept, for a later
            // change in it would leave no trace. The counts are about the others.
            crate::setup::wait_until_browser_stamps_are_stable(data);
            // A successful release check can still be followed by a native
            // host probe timeout (two seconds) under load. Wait for the ready
            // row; the verification counts below still prove cache behavior.
            let deadline = Instant::now() + Duration::from_secs(30);
            loop {
                let description = catalogue();
                if description != crate::setup::BROWSER_SETUP_MESSAGE {
                    return description;
                }
                assert!(
                    Instant::now() < deadline,
                    "Browser catalogue stayed at the setup message for 30 seconds; \
                     release verifications: {}; last description: {description}",
                    reads(),
                );
                std::thread::sleep(Duration::from_millis(50));
            }
        };
        let ready = ready_catalogue();
        assert_eq!(reads(), 1);
        assert_eq!(ready_catalogue(), ready);
        assert_eq!(
            reads(),
            1,
            "unchanged catalogue reread reverified the envelope"
        );

        let runtime = data.join("runtime");
        let original_runtime = fs::read(&runtime).unwrap();
        fs::write(&runtime, b"changed runtime").unwrap();
        assert_eq!(catalogue(), crate::setup::BROWSER_SETUP_MESSAGE);
        assert_eq!(reads(), 2, "changed runtime reused the release result");
        assert_eq!(catalogue(), crate::setup::BROWSER_SETUP_MESSAGE);
        assert_eq!(reads(), 3, "a failed release check entered the cache");
        assert!(crate::setup::verify_installed_component_start(
            data,
            "browser-vz-engine-supervisor",
            &supervisor
        )
        .is_err());
        fs::write(&runtime, original_runtime).unwrap();
        assert_eq!(ready_catalogue(), ready);
        assert_eq!(reads(), 4);
        crate::setup::verify_installed_component_start(
            data,
            "browser-vz-engine-supervisor",
            &supervisor,
        )
        .unwrap();

        let original_components = fs::read(&components_path).unwrap();
        fs::write(
            &components_path,
            [original_components.as_slice(), b" "].concat(),
        )
        .unwrap();
        assert_eq!(catalogue(), crate::setup::BROWSER_SETUP_MESSAGE);
        assert_eq!(reads(), 5, "changed components reused the release result");
        fs::write(&components_path, original_components).unwrap();
        assert_eq!(ready_catalogue(), ready);
        assert_eq!(reads(), 6);

        let sources_path = data.join("sources.json");
        let original_sources = fs::read(&sources_path).unwrap();
        let mut sources: serde_json::Value = serde_json::from_slice(&original_sources).unwrap();
        sources["sources"][0]["publisher_dids"] = serde_json::json!(["did:example:changed"]);
        fs::write(&sources_path, serde_json::to_vec(&sources).unwrap()).unwrap();
        assert_eq!(catalogue(), crate::setup::BROWSER_SETUP_MESSAGE);
        assert_eq!(reads(), 7, "changed sources reused the release result");
        fs::write(&sources_path, original_sources).unwrap();
        assert_eq!(ready_catalogue(), ready);
        assert_eq!(reads(), 8);

        fs::write(&supervisor, b"#!/bin/sh\nexit 1\n").unwrap();
        assert_eq!(catalogue(), crate::setup::BROWSER_SETUP_MESSAGE);
        assert_eq!(reads(), 8, "the executable check still runs on cache hits");

        fs::write(&supervisor, script).unwrap();
        let source_target = data.join("sources-target.json");
        fs::rename(&sources_path, &source_target).unwrap();
        std::os::unix::fs::symlink(&source_target, &sources_path).unwrap();
        assert_eq!(ready_catalogue(), ready);
        let symlink_reads = reads();
        assert!(symlink_reads >= 9);
        assert!(crate::setup::verify_installed_component_start(
            data,
            "browser-vz-engine-supervisor",
            &supervisor,
        )
        .is_err());
        // Each attempt must verify a symlinked source, including host retries.
        // Check one read directly so retries cannot hide a stale cache hit.
        let _ = catalogue();
        assert_eq!(
            reads(),
            symlink_reads + 1,
            "symlinked source used a stale cache key"
        );
        fs::write(&source_target, serde_json::to_vec(&sources).unwrap()).unwrap();
        assert_eq!(catalogue(), crate::setup::BROWSER_SETUP_MESSAGE);
        assert_eq!(reads(), symlink_reads + 2);
    }

    #[cfg(unix)]
    #[test]
    fn a_model_row_says_before_the_download_that_this_linux_blocks_its_start() {
        use crate::api::capsule_inventory::tests::{
            model_catalog_fixture, write_model_catalog_fixture,
        };
        let root = tempfile::tempdir().unwrap();
        write_model_catalog_fixture(root.path(), &model_catalog_fixture());
        let blocked = Some("unprivileged_user_namespaces");
        // An unchanged Ubuntu 24.04; the profile of the install guide; the setting
        // switched off; a system without it; and a Home that runs as root.
        for (restriction, label, as_root, expected) in [
            ("1\n", "unconfined\n", false, blocked),
            ("1\n", "elastos (unconfined)\n", false, None),
            ("0\n", "unconfined\n", false, None),
            ("", "", false, None),
            ("1\n", "unconfined\n", true, None),
        ] {
            let mut catalog = capsule_catalog_summary(root.path());
            assert_eq!(catalog.capsules.len(), 1);
            project_model_start_block(
                &mut catalog,
                model_start_blocked_by(restriction, label, as_root),
            );
            let row = serde_json::to_value(&catalog.capsules[0]).unwrap();
            assert_eq!(row["state"], "unprepared");
            assert_eq!(
                row.get("model_start_blocked_by")
                    .and_then(serde_json::Value::as_str),
                expected,
                "{restriction:?} {label:?} {as_root}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn model_catalog_device_fit_is_a_signed_row_fact_with_safe_refusals() {
        use crate::api::capsule_inventory::tests::{
            model_catalog_fixture, write_model_catalog_fixture,
        };
        use elastos_common::host_memory::{HostMemory, MemoryPressure, ModelMemoryFit};
        let root = tempfile::tempdir().unwrap();
        write_model_catalog_fixture(root.path(), &model_catalog_fixture());
        for (memory, expected) in [
            (
                Some(HostMemory {
                    total: 16 << 30,
                    available: 0,
                    pressure: MemoryPressure::NotReported,
                }),
                ModelMemoryFit::Fits,
            ),
            (
                Some(HostMemory {
                    total: 4 << 30,
                    available: 4 << 30,
                    pressure: MemoryPressure::NotReported,
                }),
                ModelMemoryFit::Insufficient,
            ),
            (None, ModelMemoryFit::Unavailable),
        ] {
            let mut catalog = capsule_catalog_summary(root.path());
            project_model_memory_fit(&mut catalog, memory);
            assert_eq!(catalog.capsules.len(), 1);
            assert_eq!(catalog.capsules[0].model_memory_fit, Some(expected));
            assert_eq!(catalog.capsules[0].state, "unprepared");
            let mut public = serde_json::to_value(&catalog).unwrap();
            assert_eq!(public["counts"]["total"], catalog.capsules.len());
            // Capsule count is public; raw device memory remains private.
            public["counts"].as_object_mut().unwrap().remove("total");
            let projected = serde_json::to_string(&public).unwrap();
            assert!(!projected.contains(&root.path().display().to_string()));
            assert!(!projected.contains("\"available\":") && !projected.contains("\"total\":"));
        }
        for refusal in [
            crate::api::capsule_inventory::preparation::PreparationMemoryRefusal::Insufficient,
            crate::api::capsule_inventory::preparation::PreparationMemoryRefusal::Unavailable,
        ] {
            let (status, code, message) = preparation_invoke_error(
                anyhow::Error::new(refusal).context("private /secret/provider credential"),
            );
            assert_eq!(status, StatusCode::CONFLICT);
            assert_eq!(code, refusal.public_class());
            assert_eq!(message, refusal.public_message());
            assert!(!message.contains("/secret") && !message.contains("credential"));
        }
    }

    #[cfg(unix)]
    #[test]
    fn model_get_expired_request_shows_only_the_fixed_runtime_reason() {
        let (status, code, message) = preparation_invoke_error(
            anyhow::Error::new(
                crate::api::capsule_inventory::preparation::PreparationRequestExpired,
            )
            .context("private provider /secret credential"),
        );
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(code, elastos_model_contract::MODEL_REQUEST_EXPIRED_CODE);
        assert_eq!(
            message,
            elastos_model_contract::MODEL_REQUEST_EXPIRED_MESSAGE
        );
        let (_, code, _) = preparation_invoke_error(anyhow::anyhow!(
            elastos_model_contract::MODEL_REQUEST_EXPIRED_MESSAGE
        ));
        assert_eq!(code, "preparation_unavailable");
    }

    #[cfg(unix)]
    #[test]
    fn model_remove_says_that_another_person_keeps_the_model() {
        let kept = crate::api::capsule_inventory::preparation::ModelKeptByOthers;
        let refused = preparation_invoke_error(anyhow::Error::new(kept).context("private"));
        assert_eq!(
            refused,
            (
                StatusCode::CONFLICT,
                "kept_by_another_person",
                "Another person on this Home keeps this model, so its files stay.".into()
            )
        );
    }

    #[cfg(unix)]
    #[test]
    fn model_remove_says_that_the_model_is_busy() {
        let busy = crate::api::capsule_inventory::preparation::ModelBusy;
        let refused = preparation_invoke_error(anyhow::Error::new(busy).context("private"));
        assert_eq!(
            refused,
            (
                StatusCode::CONFLICT,
                "model_busy",
                "The model is busy with another answer. Ask again when it is done.".into()
            )
        );
    }

    #[cfg(unix)]
    #[test]
    fn model_get_disk_refusal_keeps_the_reason_and_size() {
        let refused = anyhow::Error::new(elastos_common::NotEnoughFreeSpace { needed: 3 << 30 })
            .context("model preparation reservation");
        let (status, code, message) = preparation_invoke_error(refused);
        assert_eq!(status, StatusCode::INSUFFICIENT_STORAGE);
        assert_eq!(code, "not_enough_free_space");
        assert_eq!(
            message,
            "Not enough free disk space on this Home: this needs 3 GB plus 2 GB kept free. Free some space, then select Get again."
        );
        let (_, code, _) = preparation_invoke_error(anyhow::anyhow!("other failure"));
        assert_eq!(code, "preparation_unavailable");
    }

    #[cfg(unix)]
    #[test]
    fn model_get_budget_refusals_show_only_fixed_runtime_facts() {
        use crate::api::capsule_inventory::preparation::PreparationBudgetRefusal;
        for budget in [
            PreparationBudgetRefusal::Cache,
            PreparationBudgetRefusal::Memory,
        ] {
            let error = anyhow::Error::new(budget).context("private provider /secret credential");
            let (status, code, message) = preparation_invoke_error(error);
            assert_eq!(status, StatusCode::CONFLICT);
            assert_eq!(code, budget.public_class());
            assert_eq!(message, budget.public_message());
            assert!(!message.contains("/secret") && !message.contains("credential"));
        }
        let (_, code, message) =
            preparation_invoke_error(anyhow::anyhow!("private provider /secret credential"));
        assert_eq!(code, "preparation_unavailable");
        assert_eq!(message, "Model preparation is unavailable.");
    }

    #[tokio::test]
    #[ignore = "requires Playwright and Chromium; CI uses the content_sandbox_browser filter"]
    async fn content_sandbox_browser_isolation_ui_truth() {
        let script = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../scripts/isolation-ui-truth-browser-smoke.mjs");
        let mut command = tokio::process::Command::new("node");
        command.arg(script).kill_on_drop(true);
        let output = tokio::time::timeout(std::time::Duration::from_secs(90), command.output())
            .await
            .expect("isolation UI browser fixture timeout")
            .expect("start isolation UI browser fixture");
        assert!(
            output.status.success(),
            "isolation UI fixture failed:\n{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[derive(Default)]
    struct BindingProvider {
        calls: AtomicUsize,
    }

    #[async_trait::async_trait]
    impl elastos_runtime::provider::Provider for BindingProvider {
        async fn handle(
            &self,
            _request: elastos_runtime::provider::ResourceRequest,
        ) -> Result<
            elastos_runtime::provider::ResourceResponse,
            elastos_runtime::provider::ProviderError,
        > {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(elastos_runtime::provider::ResourceResponse::Ok)
        }

        fn schemes(&self) -> Vec<&'static str> {
            Vec::new()
        }

        fn name(&self) -> &'static str {
            "binding-provider"
        }
    }

    fn activate_test_capsule(data_dir: &std::path::Path, name: &str) {
        let path = data_dir.join("components.json");
        let mut components = std::fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
            .unwrap_or_else(|| {
                serde_json::json!({
                    "external": {},
                    "capsules": {},
                    "profiles": {}
                })
            });
        components["external"][name] = serde_json::json!({
            "install_path": format!("capsules/{name}"),
            "platforms": {}
        });
        fs::write(&path, serde_json::to_vec_pretty(&components).unwrap()).unwrap();
    }

    fn copy_test_tree(source: &std::path::Path, target: &std::path::Path) {
        if source.is_dir() {
            fs::create_dir_all(target).unwrap();
            for entry in fs::read_dir(source).unwrap().flatten() {
                copy_test_tree(&entry.path(), &target.join(entry.file_name()));
            }
        } else {
            fs::create_dir_all(target.parent().unwrap()).unwrap();
            fs::copy(source, target).unwrap();
        }
    }

    fn install_active_first_party_capsules(data_dir: &std::path::Path) {
        let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let components: crate::setup::ComponentsManifest =
            serde_json::from_slice(&fs::read(repo.join("components.json")).unwrap()).unwrap();
        let registered = components
            .external
            .keys()
            .chain(components.capsules.keys())
            .cloned()
            .collect::<BTreeSet<_>>();
        fs::copy(
            repo.join("components.json"),
            data_dir.join("components.json"),
        )
        .unwrap();
        for manifest in crate::api::capsule_inventory::list_development_capsule_manifests() {
            if !registered.contains(&manifest.name) {
                continue;
            }
            activate_test_capsule(data_dir, &manifest.name);
            let source = crate::api::capsule_inventory::development_capsule_dir(&manifest.name);
            let target = data_dir.join("capsules").join(&manifest.name);
            copy_test_tree(&source.join("capsule.json"), &target.join("capsule.json"));
            if source.join("browser").is_dir() {
                copy_test_tree(&source.join("browser"), &target.join("browser"));
            }
            if source.join(&manifest.entrypoint).is_file() {
                copy_test_tree(
                    &source.join(&manifest.entrypoint),
                    &target.join(&manifest.entrypoint),
                );
            } else if manifest.is_component_capsule()
                && matches!(manifest.role, CapsuleRole::Viewer | CapsuleRole::App)
            {
                // A release builds this program. Nothing runs it here.
                fs::write(target.join(&manifest.entrypoint), b"\0asm").unwrap();
            }
        }
    }

    #[tokio::test]
    async fn capsule_contract_audit_requires_a_system_launch_token() {
        let data_dir = tempfile::tempdir().unwrap();
        let state = GatewayState {
            provider_registry: None,
            collaboration_chat_product_port: None,
            collaboration_presence_product_port: None,
            carrier_endpoint: None,
            collaboration_discovery_service: None,
            browser_internet: Default::default(),
            walletconnect: Default::default(),
            identity_manager: Arc::new(std::sync::OnceLock::new()),
            cache_dir: data_dir.path().to_path_buf(),
            data_dir: data_dir.path().to_path_buf(),
        };
        let response = capsule_contract_audit(State(state), HeaderMap::new()).await;

        assert_eq!(response.status(), StatusCode::FORBIDDEN);
    }

    fn write_capsule(data_dir: &std::path::Path, name: &str, role: &str, capsule_type: &str) {
        activate_test_capsule(data_dir, name);
        let dir = data_dir.join("capsules").join(name);
        fs::create_dir_all(&dir).unwrap();
        let entrypoint = match capsule_type {
            "wasm" => format!("{name}.wasm"),
            "microvm" => "rootfs.ext4".to_string(),
            _ => "index.html".to_string(),
        };
        let mut manifest = serde_json::json!({
            "schema": "elastos.capsule/v1",
            "name": name,
            "version": "0.1.0",
            "description": format!("{name} test capsule"),
            "author": "elastos",
            "role": role,
            "type": capsule_type,
            "entrypoint": entrypoint,
            "signature": "test-signature"
        });
        if role == "provider" {
            manifest["provides"] = serde_json::json!(format!("elastos://{name}/*"));
            manifest["authority"] = serde_json::json!({
                "reason": "Test provider boundary",
                "capabilities": [{
                    "resource": format!("elastos://{name}/*"),
                    "actions": ["read"],
                    "operations": ["status"]
                }],
                "audit_events": [format!("{name}.status")]
            });
        }
        fs::write(
            dir.join("capsule.json"),
            serde_json::to_vec_pretty(&manifest).unwrap(),
        )
        .unwrap();
        if matches!(capsule_type, "wasm" | "web-projection") {
            fs::write(dir.join(format!("{name}.wasm")), b"\0asm").unwrap();
            fs::create_dir_all(dir.join("browser")).unwrap();
            fs::write(dir.join("browser/index.html"), "<!doctype html>").unwrap();
        } else {
            fs::write(dir.join("index.html"), "<!doctype html>").unwrap();
        }
    }

    /// Terminal, the Home view that is a sealed app.
    fn write_view(data_dir: &std::path::Path) {
        let manifest = include_str!("../../../../../capsules/home-cli/capsule.json");
        write_capsule_json(
            data_dir,
            "home-cli",
            serde_json::from_str(manifest).unwrap(),
        );
        let program = data_dir.join("capsules/home-cli/home-cli.component.wasm");
        fs::write(program, b"\0asm").unwrap();
    }

    fn write_capsule_json(data_dir: &std::path::Path, name: &str, manifest: serde_json::Value) {
        activate_test_capsule(data_dir, name);
        let dir = data_dir.join("capsules").join(name);
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("capsule.json"),
            serde_json::to_vec_pretty(&manifest).unwrap(),
        )
        .unwrap();
        if manifest
            .get("type")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|capsule_type| matches!(capsule_type, "wasm" | "web-projection"))
        {
            fs::write(dir.join(format!("{name}.wasm")), b"\0asm").unwrap();
            fs::create_dir_all(dir.join("browser")).unwrap();
            fs::write(dir.join("browser").join("index.html"), "<!doctype html>").unwrap();
        } else {
            fs::write(dir.join("index.html"), "<!doctype html>").unwrap();
        }
    }

    #[test]
    fn capsule_catalog_lists_roles_and_launchable_capsules() {
        let data_dir = tempfile::tempdir().unwrap();
        write_capsule(data_dir.path(), "home", "app", "wasm");
        write_view(data_dir.path());
        let mut market: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../../capsules/marketplace/sealed/capsule.json"
        ))
        .unwrap();
        market["signature"] = serde_json::json!("test-signature");
        write_capsule_json(data_dir.path(), "marketplace", market);
        let folder = data_dir.path().join("capsules/marketplace");
        fs::write(folder.join("marketplace.component.wasm"), b"\0asm").unwrap();
        write_capsule(data_dir.path(), "documents", "viewer", "wasm");
        write_capsule(data_dir.path(), "object-provider", "provider", "microvm");

        let catalog = capsule_catalog_summary(data_dir.path());

        assert_eq!(catalog.schema, read_model::CAPSULE_CATALOG_SCHEMA);
        assert!(catalog.counts.total >= 3);
        assert!(catalog.counts.apps >= 1);
        assert!(catalog.counts.viewers >= 1);
        assert!(catalog.counts.providers >= 1);
        assert!(catalog.counts.shell >= 1);
        let home = catalog
            .capsules
            .iter()
            .find(|capsule| capsule.name == "home")
            .unwrap();
        assert!(!home.launchable);
        assert_eq!(home.role, CapsuleRole::App);
        assert_eq!(home.route.as_deref(), None);
        assert_eq!(home.projection.schema, "elastos.capsule.projection/v1");
        assert_eq!(home.projection.web.state, "not-launchable");
        assert_eq!(home.projection.web.route.as_deref(), None);
        assert_eq!(home.projection.cli.state, "facts-only");
        assert_eq!(home.projection.facts.state, "available");
        let launchable_shells = catalog
            .capsules
            .iter()
            .filter(|capsule| capsule.role == CapsuleRole::Shell && capsule.launchable)
            .map(|capsule| capsule.name.as_str())
            .collect::<Vec<_>>();
        // Terminal is a sealed app and needs no developer mode.
        assert_eq!(launchable_shells, vec!["home-cli"]);
        let marketplace = catalog
            .capsules
            .iter()
            .find(|capsule| capsule.name == "marketplace")
            .unwrap();
        assert!(marketplace.launchable);
        assert_eq!(
            marketplace.route.as_deref(),
            Some(""),
            "Home draws it, without an address"
        );
        assert_eq!(marketplace.trust_state, "local-manifest-signature");
        assert_eq!(marketplace.projection.web.state, "available");
        let provider = catalog
            .capsules
            .iter()
            .find(|capsule| capsule.name == "object-provider")
            .unwrap();
        assert!(!provider.launchable);
        assert_eq!(provider.title, "Storage");
        assert_eq!(provider.projection.web.state, "provider-only");
        assert_eq!(provider.projection.carrier.state, "service-endpoint");
        assert!(provider.repository.is_none());
    }

    #[test]
    fn capsule_interface_registry_lists_declared_affordances() {
        let data_dir = tempfile::tempdir().unwrap();
        write_capsule_json(
            data_dir.path(),
            "marketplace",
            serde_json::json!({
                "schema": "elastos.capsule/v1",
                "name": "marketplace",
                "version": "0.1.0",
                "description": "Marketplace test capsule",
                "author": "elastos",
                "role": "app",
                "type": "wasm",
                "entrypoint": "marketplace.wasm",
                "signature": "test-signature",
                "interfaces": [{
                    "id": "elastos.marketplace.catalog",
                    "version": "0.1.0",
                    "methods": [
                        {
                            "id": "catalog.list",
                            "risk": "read",
                            "approval": "runtime_policy",
                            "audit": "event",
                            "resource": "elastos://capsules/*",
                            "operation": "list"
                        },
                        {
                            "id": "capsule.open",
                            "risk": "launch",
                            "approval": "runtime_policy",
                            "audit": "event",
                            "resource": "elastos://capsules/*",
                            "operation": "launch"
                        }
                    ]
                }]
            }),
        );
        let catalog = capsule_catalog_summary(data_dir.path());
        assert!(catalog.counts.interfaces >= 1);
        assert!(catalog.counts.methods >= 2);
        let marketplace = catalog
            .capsules
            .iter()
            .find(|capsule| capsule.name == "marketplace")
            .unwrap();
        assert_eq!(marketplace.interfaces[0].id, "elastos.marketplace.catalog");
        assert_eq!(marketplace.interfaces.len(), 1);
        assert_eq!(marketplace.interfaces[0].methods.len(), 2);
        assert_eq!(marketplace.projection.affordances.state, "declared");
        assert_eq!(marketplace.projection.gates.state, "declared");
        assert_eq!(marketplace.projection.audit_mirror.state, "redacted");
        assert!(marketplace
            .projection
            .cli
            .schemas
            .contains(&read_model::CAPSULE_INTERFACE_REGISTRY_SCHEMA.to_string()));
        let serialized = serde_json::to_value(&catalog).unwrap();
        let marketplace_json = serialized["capsules"]
            .as_array()
            .unwrap()
            .iter()
            .find(|capsule| capsule["name"] == "marketplace")
            .unwrap();
        assert_eq!(
            marketplace_json["projection"]["schema"],
            "elastos.capsule.projection/v1"
        );
        assert_eq!(
            marketplace_json["projection"]["affordances"]["state"],
            "declared"
        );

        let registry = capsule_interface_registry_summary(data_dir.path());
        assert_eq!(
            registry.schema,
            read_model::CAPSULE_INTERFACE_REGISTRY_SCHEMA
        );
        assert!(registry.counts.capsules >= 1);
        assert!(registry.counts.interfaces >= 1);
        assert!(registry.counts.methods >= 2);
        assert!(registry.counts.executable_methods >= 2);
        let marketplace_registry = registry
            .interfaces
            .iter()
            .find(|interface| interface.capsule == "marketplace")
            .unwrap();
        assert_eq!(marketplace_registry.interface.methods[1].id, "capsule.open");
        assert_eq!(marketplace_registry.bindings.len(), 2);
        for (method, binding) in marketplace_registry
            .interface
            .methods
            .iter()
            .zip(&marketplace_registry.bindings)
        {
            assert_eq!(binding.method, method.id);
            assert!(binding.executable);
            assert_eq!(binding.handler_kind.as_deref(), Some("runtime"));
        }
        assert_eq!(registry.policy.invocation_state, "runtime-gated");
    }

    /// A Home of the 2.1.0-rc.5 candidate that listed or made an item and
    /// bought nothing keeps the apps of protected content.
    #[cfg(unix)]
    #[test]
    fn an_rc5_home_that_listed_and_never_bought_keeps_its_surface() {
        use crate::home_of_2_1_fixture::HomeOf21;
        let listed = HomeOf21::open_rc5("buyer-v3");
        let root = listed.dir.join("protected-content");
        for store in ["runtime-purchases", "market-purchases"] {
            fs::remove_dir_all(root.join(store)).unwrap();
        }
        fs::remove_file(root.join("custody-resolved-pools.json")).unwrap();
        let made = HomeOf21::open_rc5("share-owner");
        fs::write(made.dir.join("config.toml"), "").unwrap();
        for home in [&listed, &made] {
            install_active_first_party_capsules(&home.dir);
            let shown = || {
                let catalog = read_model::capsule_catalog_summary_for(&home.dir, "darwin-arm64");
                let creator = catalog
                    .capsules
                    .iter()
                    .any(|capsule| capsule.name == CREATOR_CAPSULE_ID);
                (catalog.policy.protected_content, creator)
            };
            assert_eq!(shown(), (true, true));
            fs::write(home.dir.join("config.toml"), "protected_content = false\n").unwrap();
            assert_eq!(shown(), (false, false));
        }
    }

    #[test]
    fn first_party_capsules_have_complete_projection_contract() {
        let data_dir = tempfile::tempdir().unwrap();
        install_active_first_party_capsules(data_dir.path());
        let manifests = crate::api::capsule_inventory::list_development_capsule_manifests();
        let manifest_names = manifests
            .iter()
            .map(|manifest| manifest.name.as_str())
            .collect::<BTreeSet<_>>();
        assert!(
            manifest_names.len() >= 30,
            "expected the first-party development capsule set to be visible"
        );

        for (platform, browser_listed) in [("linux-arm64", true), ("linux-amd64", false)] {
            // Linux ARM64 lists Browser so opening it shows the setup command.
            // Linux AMD64 has no supported Browser Engine and keeps it absent.
            assert_eq!(
                read_model::capsule_catalog_summary_for(data_dir.path(), platform)
                    .capsules
                    .iter()
                    .any(|capsule| capsule.name == "browser"),
                browser_listed,
                "Browser catalog visibility on {platform}"
            );
        }
        let catalog = read_model::capsule_catalog_summary_for(data_dir.path(), "darwin-arm64");
        assert_eq!(catalog.schema, read_model::CAPSULE_CATALOG_SCHEMA);
        assert_eq!(catalog.counts.total, catalog.capsules.len());
        let catalog_names = catalog
            .capsules
            .iter()
            .map(|capsule| capsule.name.as_str())
            .collect::<BTreeSet<_>>();
        let active = crate::api::capsule_inventory::active_capsule_names(data_dir.path()).unwrap();
        let active_names = active.iter().map(String::as_str).collect::<BTreeSet<_>>();
        let expected = manifest_names
            .intersection(&active_names)
            .copied()
            // Protected content ships after 0.8.0, so its apps stay out of Home.
            .filter(|name| {
                crate::protected_content_runtime::protected_content_enabled(data_dir.path())
                    || !crate::protected_content_runtime::is_protected_content_capsule(name)
            })
            // WalletConnect stays out until an operator pins its config.
            .filter(|name| *name != WALLET_WALLETCONNECT_CAPSULE_ID)
            .collect::<BTreeSet<_>>();
        assert_eq!(catalog_names, expected);
        assert!(active_names.contains(WALLET_WALLETCONNECT_CAPSULE_ID));
        assert!(!catalog_names.contains(WALLET_WALLETCONNECT_CAPSULE_ID));
        assert!(active_names.contains(SYSTEM_CAPSULE_ID));
        assert!(!active_names.contains(SERVICES_CAPSULE_ID));
        assert!(!catalog_names.contains(SERVICES_CAPSULE_ID));
        // Nobody has set anything in this Home, so nothing about paid content is shown.
        assert!(!catalog.policy.protected_content);
        let paid =
            |name: &&&str| crate::protected_content_runtime::is_protected_content_capsule(name);
        assert_eq!(active_names.iter().filter(paid).count(), 4);
        assert_eq!(catalog_names.iter().filter(paid).count(), 0);
        assert!(!catalog_names.contains("bus-v1-conformance"));

        let catalog_interface_count = catalog
            .capsules
            .iter()
            .map(|capsule| capsule.interfaces.len())
            .sum::<usize>();
        let catalog_method_count = catalog
            .capsules
            .iter()
            .flat_map(|capsule| capsule.interfaces.iter())
            .map(|interface| interface.methods.len())
            .sum::<usize>();
        assert_eq!(catalog.counts.interfaces, catalog_interface_count);
        assert_eq!(catalog.counts.methods, catalog_method_count);

        for required in [
            HOME_CAPSULE_ID,
            "home-desk",
            "home-cli",
            "browser",
            "wallet",
            "inbox",
            SYSTEM_CAPSULE_ID,
            "library",
            "marketplace",
            "assistant",
            "documents",
            "object-provider",
            "wallet-provider",
            "net-provider",
            "exit-provider",
        ] {
            assert!(
                catalog_names.contains(required),
                "required first-party capsule {required} was missing"
            );
        }
        let launchable_shells = catalog
            .capsules
            .iter()
            .filter(|capsule| capsule.role == CapsuleRole::Shell && capsule.launchable)
            .map(|capsule| capsule.name.as_str())
            .collect::<Vec<_>>();
        assert!(launchable_shells.is_empty(), "their programs are not here");
        let desktop = catalog
            .capsules
            .iter()
            .find(|capsule| capsule.name == "home-desk")
            .expect("the desktop must remain a first-party shell identity");
        assert_eq!(desktop.execution, Some(CapsuleExecution::Component));
        assert!(!catalog_names.contains("home-gui"));
        let gba = catalog
            .capsules
            .iter()
            .find(|capsule| capsule.name == "gba-emulator")
            .expect("installed active GBA viewer must remain in the product catalog");
        assert_eq!(gba.role, CapsuleRole::Viewer);
        assert!(gba.installed);
        assert!(gba.launchable);
        // Home draws a sealed viewer, and its games too. Neither has an address.
        let page = Some("");
        assert_eq!(gba.route.as_deref(), page);
        assert_eq!(
            gba.accepted_content
                .iter()
                .map(|content| content.name.as_str())
                .collect::<Vec<_>>(),
            vec!["gba-nonogram"]
        );
        let nonogram = catalog
            .capsules
            .iter()
            .find(|capsule| capsule.name == "gba-nonogram")
            .expect("installed active Nonogram must remain in the product catalog");
        assert_eq!(nonogram.role, CapsuleRole::Content);
        assert_eq!(nonogram.viewer.as_deref(), Some("gba-emulator"));
        assert!(nonogram.launchable);
        assert_eq!(nonogram.launch_target.as_deref(), Some("gba-nonogram"));
        assert_eq!(nonogram.route.as_deref(), page);

        let by_name = catalog
            .capsules
            .iter()
            .map(|capsule| (capsule.name.as_str(), capsule))
            .collect::<BTreeMap<_, _>>();
        for (name, role) in [
            ("browser", CapsuleRole::App),
            ("chat-room", CapsuleRole::App),
            ("wallet", CapsuleRole::App),
            ("documents", CapsuleRole::Viewer),
            ("archive-manager", CapsuleRole::Viewer),
            ("file-viewer", CapsuleRole::Viewer),
            ("home-cli", CapsuleRole::Shell),
            ("home-desk", CapsuleRole::Shell),
            ("object-provider", CapsuleRole::Provider),
            ("wallet-provider", CapsuleRole::Provider),
            ("net-provider", CapsuleRole::Provider),
            ("exit-provider", CapsuleRole::Provider),
        ] {
            assert_eq!(by_name[name].role, role, "wrong canonical role for {name}");
        }
        assert_eq!(
            by_name["browser"]
                .requires
                .iter()
                .map(|requirement| requirement.name.as_str())
                .collect::<BTreeSet<_>>(),
            BTreeSet::from([
                "browser-engine-adapter",
                "exit-provider",
                "net-provider",
                "wallet-provider",
            ])
        );
        assert_eq!(
            by_name["file-viewer"]
                .requires
                .iter()
                .map(|requirement| requirement.name.as_str())
                .collect::<Vec<_>>(),
            vec!["object-provider"]
        );
        for name in ["library", "marketplace", "assistant"] {
            let app = by_name[name];
            assert_eq!(app.role, CapsuleRole::App, "{name}");
            assert_eq!(app.execution, Some(CapsuleExecution::Component), "{name}");
            assert!(app.installed && app.launchable, "{name}");
            assert_eq!(app.route.as_deref(), Some(""), "{name}");
            assert!(app.requires.is_empty(), "{name}");
        }
        // A sealed app says what it may reach in its asks, and Home finds the
        // files it opens. It names no part of Home that it needs.
        for sealed in [
            "archive-manager",
            "gba-emulator",
            "media-viewer",
            "documents",
            "library",
        ] {
            assert!(by_name[sealed].requires.is_empty(), "{sealed}");
        }
        assert!(!by_name.contains_key("chat"));
        assert_eq!(by_name["chat-room"].projection.cli.state, "facts-only");
        assert_eq!(by_name["browser"].projection.cli.state, "facts-only");

        let home_targets = home_targets_from_catalog(&catalog);
        let target_names = home_targets
            .iter()
            .map(|target| target.target.as_str())
            .collect::<BTreeSet<_>>();
        let expected_targets = catalog
            .capsules
            .iter()
            .filter(|capsule| capsule.launchable)
            .filter(|capsule| capsule.role != CapsuleRole::Shell)
            .filter(|capsule| is_home_visible_target(&capsule.name))
            .map(|capsule| capsule.name.as_str())
            .collect::<BTreeSet<_>>();
        assert_eq!(target_names, expected_targets);
        for target in &home_targets {
            let capsule = by_name[target.target.as_str()];
            assert_eq!(target.title, capsule.title);
            assert_eq!(target.description, capsule.description);
            // Home's page draws the larger screen, whichever app has it.
            let app = capsule.viewer.as_deref().unwrap_or(&capsule.name);
            let larger =
                crate::api::browser_capsules::has_larger_screen(&by_name[app].wit_interfaces);
            assert_eq!(target.attach_kind == "screen", larger, "{}", capsule.name);
            assert_eq!(Some(target.route.as_str()), capsule.route.as_deref());
            assert_eq!(target.role, capsule.role);
            assert_eq!(target.viewer, capsule.viewer);
            assert_eq!(target.viewer_title, capsule.viewer_title);
        }

        for capsule in &catalog.capsules {
            let projection = &capsule.projection;
            assert_eq!(projection.schema, "elastos.capsule.projection/v1");
            for (surface_name, surface) in [
                ("web", &projection.web),
                ("cli", &projection.cli),
                ("facts", &projection.facts),
                ("affordances", &projection.affordances),
                ("gates", &projection.gates),
                ("audit_mirror", &projection.audit_mirror),
                ("carrier", &projection.carrier),
            ] {
                assert!(
                    !surface.state.trim().is_empty(),
                    "{} projection {} state was empty",
                    capsule.name,
                    surface_name
                );
                assert!(
                    !surface.source.trim().is_empty(),
                    "{} projection {} source was empty",
                    capsule.name,
                    surface_name
                );
            }
            assert!(projection
                .cli
                .schemas
                .contains(&read_model::CAPSULE_CATALOG_SCHEMA.to_string()));
            assert!(projection
                .cli
                .schemas
                .contains(&read_model::CAPSULE_INTERFACE_REGISTRY_SCHEMA.to_string()));
            assert_eq!(
                projection.facts.route.as_deref(),
                Some("/api/capsules/catalog")
            );
            assert!(projection
                .facts
                .schemas
                .contains(&"elastos.esp.initialize/v0".to_string()));
            assert_eq!(
                projection.affordances.route.as_deref(),
                Some("/api/capsules/interfaces")
            );
            assert_eq!(
                projection.gates.route.as_deref(),
                Some("/api/esp/initialize")
            );
            assert_eq!(projection.audit_mirror.state, "redacted");
            assert!(projection
                .audit_mirror
                .schemas
                .contains(&"elastos.inspect.object/v1".to_string()));

            if capsule.interfaces.is_empty() {
                assert_eq!(projection.affordances.state, "absent");
                assert_eq!(projection.gates.state, "absent");
            } else {
                assert_eq!(projection.affordances.state, "declared");
                assert_eq!(projection.gates.state, "declared");
            }
            if capsule.launchable {
                assert_eq!(projection.web.state, "available");
                assert!(
                    projection.web.route.is_some(),
                    "launchable capsule {} must expose a web route",
                    capsule.name
                );
            }
            if capsule.role == CapsuleRole::Provider || capsule.provides.is_some() {
                assert!(
                    matches!(
                        projection.carrier.state.as_str(),
                        "service-endpoint" | "requires-provider-intents"
                    ),
                    "provider capsule {} must project a Carrier/provider surface, got {}",
                    capsule.name,
                    projection.carrier.state
                );
            }
        }

        let registry =
            read_model::capsule_interface_registry_summary_for(data_dir.path(), "darwin-arm64");
        assert_eq!(
            registry.schema,
            read_model::CAPSULE_INTERFACE_REGISTRY_SCHEMA
        );
        assert_eq!(registry.counts.interfaces, catalog_interface_count);
        assert_eq!(registry.counts.methods, catalog_method_count);
        assert_eq!(
            registry.counts.capsules,
            registry
                .interfaces
                .iter()
                .map(|interface| interface.capsule.as_str())
                .collect::<BTreeSet<_>>()
                .len()
        );
        for interface in &registry.interfaces {
            assert!(
                catalog_names.contains(interface.capsule.as_str()),
                "interface registry referenced unknown capsule {}",
                interface.capsule
            );
            let capsule = by_name[interface.capsule.as_str()];
            assert_eq!(interface.capsule_version, capsule.version);
            assert_eq!(interface.title, capsule.title);
            assert_eq!(interface.role, capsule.role);
            assert_eq!(interface.capsule_type, capsule.capsule_type);
            assert_eq!(interface.runtime_abi, capsule.runtime_abi);
            assert_eq!(interface.execution, capsule.execution);
            assert_eq!(interface.trust_state, capsule.trust_state);
            assert!(
                !interface.interface.id.trim().is_empty(),
                "interface registry contained an empty interface id for {}",
                interface.capsule
            );
        }
        for (capsule_name, extension) in [
            ("gba-emulator", ".gba"),
            ("documents", ".md"),
            ("archive-manager", ".zip"),
            ("media-viewer", ".epub"),
            ("file-viewer", ".pdf"),
        ] {
            assert!(registry
                .interfaces
                .iter()
                .filter(|interface| interface.capsule == capsule_name)
                .flat_map(|interface| interface.interface.methods.iter())
                .filter_map(|method| method.input_schema.as_ref())
                .any(|schema| schema.to_string().contains(extension)),
                "{capsule_name} must expose {extension} acceptance through the canonical interface registry");
        }
    }

    #[test]
    fn capsule_affordance_resolves_declared_descriptor() {
        let data_dir = tempfile::tempdir().unwrap();
        write_capsule_json(
            data_dir.path(),
            "marketplace",
            serde_json::json!({
                "schema": "elastos.capsule/v1",
                "name": "marketplace",
                "version": "0.1.0",
                "description": "Marketplace test capsule",
                "author": "elastos",
                "role": "app",
                "type": "wasm",
                "entrypoint": "marketplace.wasm",
                "signature": "test-signature",
                "interfaces": [{
                    "id": "elastos.marketplace.catalog",
                    "version": "0.1.0",
                    "methods": [{
                        "id": "catalog.list",
                        "risk": "read",
                        "approval": "runtime_policy",
                        "audit": "event",
                        "resource": "elastos://capsules/*",
                        "operation": "list"
                    }]
                }]
            }),
        );

        let request = CapsuleInterfaceInvokeRequest {
            request_id: "test-request-1".to_string(),
            capsule: "marketplace".to_string(),
            interface: "elastos.marketplace.catalog".to_string(),
            method: "catalog.list".to_string(),
            input: serde_json::json!({}),
        };
        let resolved = resolve_capsule_affordance(data_dir.path(), &request).unwrap();
        assert_eq!(resolved.capsule, "marketplace");
        assert_eq!(resolved.interface_id, "elastos.marketplace.catalog");
        assert_eq!(resolved.method.id, "catalog.list");
    }

    #[cfg(unix)]
    #[test]
    fn preparation_caller_method_revalidation_preserves_current_membership_and_descriptor() {
        let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let original: serde_json::Value = serde_json::from_slice(
            &fs::read(repo.join("capsules/marketplace/sealed/capsule.json")).unwrap(),
        )
        .unwrap();
        let request = CapsuleInterfaceInvokeRequest {
            request_id: "preparation-revalidation".into(),
            capsule: "marketplace".into(),
            interface: "elastos.marketplace.catalog".into(),
            method: "content.use".into(),
            input: serde_json::json!({}),
        };
        for change in [
            "unchanged",
            "inactive",
            "missing_install_path",
            "missing_manifest",
            "invalid_manifest",
            "wrong_name",
            "missing_interface",
            "missing_method",
            "changed_method",
        ] {
            let data = tempfile::tempdir().unwrap();
            write_capsule_json(data.path(), "marketplace", original.clone());
            let expected = serde_json::to_value(
                resolve_capsule_affordance(data.path(), &request)
                    .unwrap()
                    .method,
            )
            .unwrap();
            revalidate_preparation_caller_method(data.path(), &request, &expected).unwrap();
            let manifest_path = data.path().join("capsules/marketplace/capsule.json");
            let mut manifest = original.clone();
            match change {
                "unchanged" => {}
                "inactive" | "missing_install_path" => {
                    let path = data.path().join("components.json");
                    let mut components: serde_json::Value =
                        serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
                    if change == "inactive" {
                        components["external"]
                            .as_object_mut()
                            .unwrap()
                            .remove("marketplace");
                    } else {
                        components["external"]["marketplace"]["install_path"] =
                            serde_json::json!("capsules/absent");
                    }
                    fs::write(path, serde_json::to_vec(&components).unwrap()).unwrap();
                }
                "missing_manifest" => fs::remove_file(&manifest_path).unwrap(),
                _ => {
                    match change {
                        "invalid_manifest" => manifest["schema"] = serde_json::json!("invalid"),
                        "wrong_name" => manifest["name"] = serde_json::json!("system"),
                        "missing_interface" => manifest["interfaces"] = serde_json::json!([]),
                        "missing_method" => {
                            manifest["interfaces"][0]["methods"] = serde_json::json!([]);
                        }
                        "changed_method" => {
                            let method = manifest["interfaces"][0]["methods"]
                                .as_array_mut()
                                .unwrap()
                                .iter_mut()
                                .find(|method| method["id"] == "content.use")
                                .unwrap();
                            method["resource"] = serde_json::json!("elastos://changed/*");
                        }
                        _ => unreachable!(),
                    }
                    fs::write(&manifest_path, serde_json::to_vec(&manifest).unwrap()).unwrap();
                }
            }
            assert_eq!(
                revalidate_preparation_caller_method(data.path(), &request, &expected).is_ok(),
                change == "unchanged",
                "{change}"
            );
        }
    }

    #[tokio::test]
    async fn capsule_method_bindings_distinguish_runtime_provider_and_descriptive_methods() {
        let runtime_method = CapsuleAffordanceDescriptor {
            id: "capsule.open".to_string(),
            description: None,
            risk: AffordanceRisk::Launch,
            approval: AffordanceApprovalMode::RuntimePolicy,
            audit: elastos_common::AffordanceAuditMode::Event,
            resource: Some("elastos://capsules/*".to_string()),
            operation: Some("launch".to_string()),
            input_schema: None,
            output_schema: None,
        };
        let runtime = resolve_capsule_method_binding(&runtime_method, None).await;
        assert_eq!(runtime.summary.state, "executable");
        assert!(runtime.summary.handler_available);
        assert!(runtime.summary.executable);
        assert_eq!(
            runtime.summary.handler.as_deref(),
            Some("runtime.capsule.launch")
        );

        let descriptive = CapsuleAffordanceDescriptor {
            id: "capsule.describe".to_string(),
            resource: None,
            operation: None,
            ..runtime_method.clone()
        };
        let descriptive = resolve_capsule_method_binding(&descriptive, None).await;
        assert_eq!(descriptive.summary.state, "descriptive-only");
        assert!(!descriptive.summary.handler_available);
        assert!(!descriptive.summary.executable);

        let registry = elastos_runtime::provider::ProviderRegistry::new();
        registry
            .register_sub_provider("chain", Arc::new(BindingProvider::default()))
            .await
            .unwrap();
        let provider_method = CapsuleAffordanceDescriptor {
            id: "chain.status".to_string(),
            resource: Some("elastos://chain/*".to_string()),
            operation: Some("status".to_string()),
            ..runtime_method
        };
        let provider = resolve_capsule_method_binding(&provider_method, Some(&registry)).await;
        assert_eq!(provider.summary.state, "provider-path-only");
        assert!(provider.summary.handler_available);
        assert!(!provider.summary.executable);
        assert_eq!(
            provider.summary.handler.as_deref(),
            Some("binding-provider")
        );
        assert_eq!(provider.summary.required_action.as_deref(), Some("read"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn generic_invoke_executes_runtime_binding_and_never_dispatches_provider_path() {
        let data_dir = tempfile::tempdir().unwrap();
        write_capsule_json(
            data_dir.path(),
            "marketplace",
            serde_json::json!({
                "schema": "elastos.capsule/v1",
                "name": "marketplace",
                "version": "0.1.0",
                "description": "Marketplace test capsule",
                "author": "elastos",
                "role": "app",
                "type": "wasm",
                "runtime_abi": "elastos.runtime-projection/v1",
                "bus_contract": "elastos.runtime-projection/v1",
                "execution": "web-projection",
                "projections": ["web", "affordances"],
                "entrypoint": "browser/index.html",
                "interfaces": [{
                    "id": "elastos.marketplace.catalog",
                    "version": "0.1.0",
                    "methods": [
                        {
                            "id": "catalog.list",
                            "risk": "read",
                            "approval": "runtime_policy",
                            "audit": "event",
                            "resource": "elastos://capsules/*",
                            "operation": "list"
                        },
                        {
                            "id": "chain.status",
                            "risk": "read",
                            "approval": "runtime_policy",
                            "audit": "event",
                            "resource": "elastos://chain/*",
                            "operation": "status"
                        }
                    ]
                }]
            }),
        );
        let provider = Arc::new(BindingProvider::default());
        let registry = Arc::new(elastos_runtime::provider::ProviderRegistry::new());
        registry
            .register_sub_provider("chain", provider.clone())
            .await
            .unwrap();
        let state = GatewayState {
            provider_registry: Some(registry),
            collaboration_chat_product_port: None,
            collaboration_presence_product_port: None,
            carrier_endpoint: None,
            collaboration_discovery_service: None,
            browser_internet: Default::default(),
            walletconnect: Default::default(),
            identity_manager: Arc::new(std::sync::OnceLock::new()),
            cache_dir: data_dir.path().to_path_buf(),
            data_dir: data_dir.path().to_path_buf(),
        };
        let token = issue_home_launch_token(data_dir.path(), "marketplace").unwrap();
        let mut headers = HeaderMap::new();
        headers.insert("host", "localhost:61180".parse().unwrap());
        headers.insert("origin", "null".parse().unwrap());
        headers.insert("x-elastos-home-token", token.parse().unwrap());

        let runtime_response = capsule_interface_invoke(
            State(state.clone()),
            headers.clone(),
            None,
            Json(CapsuleInterfaceInvokeRequest {
                request_id: "test-runtime-request".to_string(),
                capsule: "marketplace".to_string(),
                interface: "elastos.marketplace.catalog".to_string(),
                method: "catalog.list".to_string(),
                input: serde_json::json!({}),
            }),
        )
        .await;
        assert_eq!(runtime_response.status(), StatusCode::OK);

        let provider_response = capsule_interface_invoke(
            State(state),
            headers,
            None,
            Json(CapsuleInterfaceInvokeRequest {
                request_id: "test-provider-request".to_string(),
                capsule: "marketplace".to_string(),
                interface: "elastos.marketplace.catalog".to_string(),
                method: "chain.status".to_string(),
                input: serde_json::json!({}),
            }),
        )
        .await;
        assert_eq!(provider_response.status(), StatusCode::NOT_IMPLEMENTED);
        let body = axum::body::to_bytes(provider_response.into_body(), usize::MAX)
            .await
            .unwrap();
        let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(body["code"], "affordance_not_bound");
        assert_eq!(provider.calls.load(Ordering::SeqCst), 0);
    }

    fn catalog_target_summary() -> HomeTargetSummary {
        HomeTargetSummary {
            destination: None,
            target: "documents".to_string(),
            window_policy: None,
            title: "Documents".to_string(),
            description: String::new(),
            route: "/apps/documents/".to_string(),
            attach_kind: "component".to_string(),
            role: CapsuleRole::App,
            target_kind: HomeTargetKind::App,
            viewer: None,
            viewer_title: None,
            icon: Vec::new(),
        }
    }

    #[test]
    fn method_examples_catalog_launch() {
        let dir = tempfile::tempdir().unwrap();
        let context = bind_device_session_grant(dir.path(), &[HOME_CAPSULE_ID]).unwrap();
        let mut target = catalog_target_summary();
        // A route-less target keeps this check local to the result builder.
        target.route.clear();
        let launch = GatewayRuntimeLaunchOutcome {
            status: "launched".into(),
            capsule_id: Some(target.target.clone()),
            detail: None,
        };
        let mut screen = target.clone();
        screen.attach_kind = SCREEN.into();
        let replies = [
            (&target, None),
            (&target, Some(launch.clone())),
            (&screen, Some(launch)),
        ]
        .map(|(target, outcome)| {
            catalog_launch_output(dir.path(), target, &context, outcome).unwrap()
        });
        assert_eq!(replies[2]["app"], "documents");
        assert_eq!(replies[2]["run"], "documents");
        assert!(!replies[2]["app_token"].as_str().unwrap().is_empty());
        assert!(replies[1].get("app_token").is_none());
        for app in ["home-cli", "home-desk"] {
            crate::api::method_examples::check_output(&format!("{app}/capsule.open"), &replies);
        }
    }

    #[test]
    fn generic_invoke_propagates_runtime_launch_failure() {
        let launch = GatewayRuntimeLaunchOutcome {
            status: "failed".to_string(),
            capsule_id: None,
            detail: Some("compute provider rejected launch".to_string()),
        };
        assert_eq!(
            runtime_launch_refusal(Some(&launch)),
            Some((
                StatusCode::BAD_GATEWAY,
                "runtime_launch_failed",
                "compute provider rejected launch".to_string(),
            ))
        );
        assert!(runtime_launch_refusal(None).is_none());
        let launched = GatewayRuntimeLaunchOutcome {
            status: "launched".to_string(),
            capsule_id: Some("documents".to_string()),
            detail: None,
        };
        assert!(runtime_launch_refusal(Some(&launched)).is_none());
    }

    #[test]
    fn catalog_launch_keeps_the_words_of_a_paid_refusal() {
        use crate::access_gate::AccessDenial;
        for (denial, status) in [
            (AccessDenial::PrincipalRequired, StatusCode::FORBIDDEN),
            (AccessDenial::NoVerifiedWallet, StatusCode::FORBIDDEN),
            (AccessDenial::OwnershipDenied, StatusCode::FORBIDDEN),
            (AccessDenial::NoCopy, StatusCode::FORBIDDEN),
            (AccessDenial::NotConfigured, StatusCode::SERVICE_UNAVAILABLE),
            (
                AccessDenial::Unavailable("try again".into()),
                StatusCode::SERVICE_UNAVAILABLE,
            ),
        ] {
            let launch = GatewayRuntimeLaunchOutcome {
                status: "failed".into(),
                capsule_id: None,
                detail: Some(denial.code().into()),
            };
            assert_eq!(
                runtime_launch_refusal(Some(&launch)),
                Some((status, denial.code(), denial.to_string()))
            );
        }
        let agent = GatewayRuntimeLaunchOutcome {
            status: "failed".into(),
            capsule_id: None,
            detail: Some(crate::runtime::PAID_AGENT_REFUSAL.into()),
        };
        assert_eq!(
            runtime_launch_refusal(Some(&agent)).unwrap().2,
            "a paid app does not start as an agent"
        );
    }

    #[test]
    fn catalog_launch_treats_unconfirmed_as_not_launched() {
        let dir = tempfile::tempdir().unwrap();
        let before =
            super::super::gateway_home_token::home_launch_signature_calls_for_test(dir.path());
        let context = HomeLaunchTokenContext::for_test(
            "fixture",
            "fixture",
            None,
            "fixture",
            crate::auth::PrincipalKind::Human,
        );
        let launch = GatewayRuntimeLaunchOutcome {
            status: "unconfirmed".to_string(),
            capsule_id: None,
            detail: Some("launch_unconfirmed".to_string()),
        };
        let err = catalog_launch_output(
            dir.path(),
            &catalog_target_summary(),
            &context,
            Some(launch),
        )
        .expect_err("an unconfirmed catalog launch is not a successful launch");
        assert_eq!(err.0, StatusCode::GATEWAY_TIMEOUT);
        assert_eq!(err.1, "launch_unconfirmed");
        assert_eq!(err.2, "Home could not confirm that the app opened.");
        assert_eq!(
            super::super::gateway_home_token::home_launch_signature_calls_for_test(dir.path()),
            before
        );
    }

    #[tokio::test(start_paused = true)]
    async fn catalog_launch_deadline_reports_an_unconfirmed_result() {
        let start = tokio::time::Instant::now();
        let Err((status, code, message)) = finish_catalog_launch(async {
            mark_home_launch_dispatched();
            std::future::pending::<()>().await
        })
        .await
        else {
            panic!("a missing answer cannot confirm a catalog launch");
        };
        assert_eq!(start.elapsed().as_secs(), 300);
        assert_eq!(status, StatusCode::GATEWAY_TIMEOUT);
        assert_eq!(code, "launch_unconfirmed");
        assert_eq!(message, "Home could not confirm that the app opened.");
    }

    #[tokio::test(start_paused = true)]
    async fn catalog_launch_deadline_before_dispatch_reports_not_started() {
        let start = tokio::time::Instant::now();
        let refusal = finish_catalog_launch(std::future::pending::<()>())
            .await
            .unwrap_err();
        assert_eq!(start.elapsed().as_secs(), 300);
        assert_eq!(refusal.0, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(refusal.1, "runtime_launch_deadline");
        assert_eq!(refusal.2, "The app did not start. Home ran out of time before it could send the request. Try again.");
        let unsent = GatewayRuntimeLaunchOutcome {
            status: "failed".into(),
            detail: Some("runtime_launch_deadline".into()),
            capsule_id: None,
        };
        assert_eq!(runtime_launch_refusal(Some(&unsent)), Some(refusal));
    }

    fn catalog_dispatch_body(source: &str) -> &str {
        let start = source
            .find("async fn dispatch_capsule_launch_affordance(")
            .expect("dispatch_capsule_launch_affordance");
        let rest = &source[start..];
        let end = rest
            .find("\nasync fn finish_catalog_launch")
            .expect("finish_catalog_launch");
        &rest[..end]
    }

    #[test]
    fn catalog_launch_dispatch_uses_budget_and_refuses_before_output() {
        let body = catalog_dispatch_body(include_str!("gateway_capsule_catalog.rs"));
        let budget = body
            .find("finish_catalog_launch(")
            .expect("catalog launch budget");
        let output = body
            .find("catalog_launch_output(")
            .expect("catalog launch output");
        assert!(budget < output);
        assert!(!body.contains("append_home_launch_token("));
    }

    #[test]
    fn catalog_launch_dispatch_search_words_fire() {
        let planted = "\
async fn dispatch_capsule_launch_affordance() {\n\
    finish_catalog_launch(launch);\n\
    catalog_launch_output();\n\
}\n\
async fn finish_catalog_launch() {}\n";
        let body = catalog_dispatch_body(planted);
        assert!(body.contains("finish_catalog_launch("));
        assert!(body.contains("catalog_launch_output("));
        let missing = "\
async fn dispatch_capsule_launch_affordance() {}\n\
async fn finish_catalog_launch() {}\n";
        let empty = catalog_dispatch_body(missing);
        assert!(!empty.contains("finish_catalog_launch("));
        assert!(!empty.contains("catalog_launch_output("));
    }

    #[test]
    fn capsule_interface_invoke_request_rejects_hidden_authority_fields() {
        let err = serde_json::from_value::<CapsuleInterfaceInvokeRequest>(serde_json::json!({
            "request_id": "test-hidden-authority",
            "capsule": "marketplace",
            "interface": "elastos.marketplace.catalog",
            "method": "catalog.list",
            "input": {},
            "principal_id": "person:other",
            "_runtime_invocation": {
                "schema": "forged"
            }
        }))
        .unwrap_err();

        assert!(err.to_string().contains("unknown field"));
    }

    #[test]
    fn capsule_affordance_policy_rejects_high_risk_without_approval_binding() {
        let resolved = ResolvedCapsuleAffordance {
            capsule: "wallet".to_string(),
            interface_id: "elastos.wallet.payment".to_string(),
            method: CapsuleAffordanceDescriptor {
                id: "payment.send".to_string(),
                description: None,
                risk: AffordanceRisk::Payment,
                approval: AffordanceApprovalMode::RuntimePolicy,
                audit: elastos_common::AffordanceAuditMode::Full,
                resource: Some("elastos://wallet/*".to_string()),
                operation: Some("send".to_string()),
                input_schema: None,
                output_schema: None,
            },
        };

        let err = affordance_invocation_policy(&resolved.method).unwrap_err();
        assert_eq!(err.0, StatusCode::FORBIDDEN);
        assert_eq!(err.1, "approval_required");
    }
}
