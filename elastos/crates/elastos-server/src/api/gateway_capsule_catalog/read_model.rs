use std::collections::{BTreeMap, BTreeSet};

use elastos_common::{
    CapsuleExecution, CapsuleInterfaceDescriptor, CapsuleManifest, CapsuleProjection, CapsuleRole,
    CapsuleRuntimeAbi, CapsuleType,
};
use serde::Serialize;

use super::*;

pub(in crate::api::gateway) const CAPSULE_CATALOG_SCHEMA: &str = "elastos.capsules.catalog/v1";
pub(in crate::api::gateway) const CAPSULE_INTERFACE_REGISTRY_SCHEMA: &str =
    "elastos.capsules.interfaces/v1";

pub(in crate::api::gateway) async fn capsule_catalog_summary_async(
    data_dir: &std::path::Path,
) -> CapsuleCatalogResponse {
    let data = data_dir.to_path_buf();
    blocking_capsule_inventory(move || capsule_catalog_summary(&data)).await
}

/// Both the launcher and a fresh Open request need the current service list.
pub(in crate::api::gateway) async fn launch_catalog(
    state: &GatewayState,
) -> CapsuleCatalogResponse {
    let data = state.data_dir.clone();
    let running = match &state.provider_registry {
        Some(registry) => registry.schemes().await,
        None => Vec::new(),
    };
    blocking_capsule_inventory(move || {
        capsule_catalog_summary_for_with_host_check(
            &data,
            &crate::setup::detect_platform(),
            crate::setup::host_setup_message,
            Some(&running),
        )
    })
    .await
}

pub(in crate::api::gateway) fn capsule_catalog_summary(
    data_dir: &std::path::Path,
) -> CapsuleCatalogResponse {
    capsule_catalog_summary_for(data_dir, &crate::setup::detect_platform())
}

pub(in crate::api::gateway) fn capsule_catalog_summary_for(
    data_dir: &std::path::Path,
    platform: &str,
) -> CapsuleCatalogResponse {
    capsule_catalog_summary_for_with_host_check(
        data_dir,
        platform,
        crate::setup::host_setup_message,
        None,
    )
}

pub(super) fn capsule_catalog_summary_for_with_host_check(
    data_dir: &std::path::Path,
    platform: &str,
    host_check: impl Fn(&std::path::Path, &str) -> Option<&'static str>,
    running: Option<&[String]>,
) -> CapsuleCatalogResponse {
    let launch_targets = home_launch_targets(data_dir)
        .into_iter()
        .map(|target| (target.target.clone(), target))
        .collect::<BTreeMap<_, _>>();
    let components = load_capsule_components(data_dir);
    let accepted_content_by_viewer = accepted_content_by_viewer(data_dir);
    let protected_content = crate::protected_content_runtime::protected_content_enabled(data_dir);

    let mut capsules = crate::api::capsule_inventory::list_active_capsule_manifests(data_dir)
        .into_iter()
        // Assistant owns new launches even while a retired app tree remains.
        .filter(|manifest| manifest.name != "home-agent")
        // A directory or component entry cannot authenticate model content.
        .filter(|manifest| manifest.model_content.is_none())
        .filter(|manifest| {
            protected_content
                || !crate::protected_content_runtime::is_protected_content_capsule(&manifest.name)
        })
        // Supported Linux owners can find Browser before granting host access.
        .filter(|manifest| {
            manifest.name != "browser"
                || crate::api::browser_capsules::browser_app_available(manifest, platform)
        })
        // An unconfigured WalletConnect is absent here as in Wallet. Sharing is
        // a part of System and no app to get.
        .filter(|manifest| {
            manifest.name != SHARING_APP && capsule_is_offered(data_dir, &manifest.name)
        })
        .map(|manifest| {
            let mut summary = catalog_capsule_summary(
                manifest,
                &launch_targets,
                &components,
                &accepted_content_by_viewer,
            );
            if summary.name == "browser" {
                if let Some(message) = host_check(data_dir, platform) {
                    summary.description = message.to_string();
                }
            }
            summary
        })
        .collect::<Vec<_>>();
    // These helpers open files and content from Library and Marketplace only, so
    // Home does not show them as standalone launcher apps.
    for capsule in capsules.iter_mut().filter(|capsule| {
        matches!(
            capsule.name.as_str(),
            "archive-manager"
                | "elacity-player"
                | "elacity-reader"
                | crate::file_viewer::FILE_VIEWER_APP
        )
    }) {
        capsule.launchable = false;
    }
    let model_catalog_state = match crate::api::capsule_inventory::model_catalog_entries(data_dir) {
        Ok(None) => "unconfigured",
        Ok(Some(entries))
            if entries.iter().all(|entry| {
                !capsules
                    .iter()
                    .any(|capsule| capsule.name == entry.manifest.name)
            }) =>
        {
            for entry in entries {
                let model_title = entry.manifest.model_content.as_ref().and_then(|model| {
                    model
                        .provenance
                        .base_repository
                        .trim_end_matches('/')
                        .rsplit('/')
                        .next()
                        .filter(|name| !name.is_empty())
                        .map(|name| name.replace('-', " "))
                });
                let mut summary = catalog_capsule_summary(
                    entry.manifest,
                    &BTreeMap::new(),
                    &BTreeMap::new(),
                    &BTreeMap::new(),
                );
                if let Some(title) = model_title {
                    summary.title = title;
                }
                summary.state = "unprepared".into();
                summary.installed = false;
                summary.launchable = false;
                summary.cid = Some(entry.cid);
                summary.publisher_did = Some(entry.publisher_did);
                summary.cid_state = "catalog-declared".into();
                summary.signature_state = "catalog-signature-verified".into();
                summary.trust_state = "publisher-verified-admission-pending".into();
                summary.source = "signed-model-catalog".into();
                summary.content_size_bytes = Some(entry.size_bytes);
                summary.icon.clear();
                summary.projection.audit_mirror.note =
                    Some(say!("server.catalog_publisher_verified_content_admission").into());
                capsules.push(summary);
            }
            "verified"
        }
        Ok(Some(_)) => "unavailable",
        Err(err) => {
            tracing::debug!(error = %format!("{err:#}"), "model catalog unavailable");
            "unavailable"
        }
    };
    let mut apps_unread = false;
    match installed_apps(data_dir, running) {
        Ok(mut apps) => {
            // A name-only Home request cannot choose between two publishers
            // or replace a built-in target with an installed bundle.
            let mut names = BTreeMap::new();
            for row in capsules.iter().chain(&apps) {
                *names.entry(row.name.to_ascii_lowercase()).or_insert(0) += 1;
            }
            for row in &mut apps {
                // A start refuses Home's own names, so do not offer one here.
                let builtin = |target: &String| target.eq_ignore_ascii_case(&row.name);
                if names[&row.name.to_ascii_lowercase()] > 1
                    || launch_targets.keys().any(builtin)
                    || crate::runtime::reserved_resident_name(&row.name)
                {
                    row.launchable = false;
                    row.launch_target = None;
                    if matches!(row.closed_because(), None | Some("app_has_homes_name")) {
                        row.description = if row.has_homes_own_name() {
                            say!("server.one_of_homes_own_apps_has_this_name_so_this")
                        } else {
                            say!("server.another_app_on_this_home_has_the_same_name_so")
                        }
                        .into();
                    }
                }
            }
            capsules.extend(apps);
        }
        Err(error) => {
            tracing::warn!(%error, "Installed app catalog unavailable");
            apps_unread = true;
        }
    }
    capsules.sort_by(|left, right| {
        capsule_category_order(&left.category)
            .cmp(&capsule_category_order(&right.category))
            .then_with(|| left.title.cmp(&right.title))
            .then_with(|| left.name.cmp(&right.name))
    });

    let mut counts = CapsuleCatalogCounts {
        total: capsules.len(),
        ..Default::default()
    };
    for capsule in &capsules {
        match capsule.role.as_str() {
            "app" => counts.apps += 1,
            "viewer" => counts.viewers += 1,
            "provider" => counts.providers += 1,
            "content" => counts.content += 1,
            "shell" => counts.shell += 1,
            _ => {}
        }
        counts.interfaces += capsule.interfaces.len();
        counts.methods += capsule
            .interfaces
            .iter()
            .map(|interface| interface.methods.len())
            .sum::<usize>();
        if capsule.launchable {
            counts.launchable += 1;
        }
        if capsule.installed {
            counts.installed += 1;
        }
    }

    CapsuleCatalogResponse {
        schema: CAPSULE_CATALOG_SCHEMA.to_string(),
        model_catalog_state: model_catalog_state.to_string(),
        apps_unread,
        counts,
        capsules,
        policy: CapsuleCatalogPolicy {
            install_state: "signed-app-install-pending".to_string(),
            install_note: say!("server.marketplace_can_open_installed_apps_now").to_string(),
            payment_state: "provider-rail-required".to_string(),
            payment_note: say!("server.paid_apps_and_services_must_use_wallet").to_string(),
            drm_state: "provider-rail-required".to_string(),
            drm_note: say!("server.protected_apps_and_content_use_the_runtime").to_string(),
            protected_content,
            owned_copies: crate::owned_copies::enabled(data_dir),
            left_out: crate::release_left_out::left_out(data_dir),
        },
    }
}

pub(in crate::api::gateway) fn capsule_interface_registry_summary(
    data_dir: &std::path::Path,
) -> CapsuleInterfaceRegistryResponse {
    capsule_interface_registry_summary_for(data_dir, &crate::setup::detect_platform())
}

pub(in crate::api::gateway) fn capsule_interface_registry_summary_for(
    data_dir: &std::path::Path,
    platform: &str,
) -> CapsuleInterfaceRegistryResponse {
    capsule_interface_registry_summary_from_catalog(&capsule_catalog_summary_for(
        data_dir, platform,
    ))
}

pub(in crate::api::gateway) fn capsule_interface_registry_summary_from_catalog(
    catalog: &CapsuleCatalogResponse,
) -> CapsuleInterfaceRegistryResponse {
    let mut interfaces = Vec::new();
    for capsule in &catalog.capsules {
        for interface in &capsule.interfaces {
            let bindings = interface
                .methods
                .iter()
                .map(|method| static_capsule_method_binding(method).summary)
                .collect();
            interfaces.push(CapsuleInterfaceSummary {
                capsule: capsule.name.clone(),
                capsule_version: capsule.version.clone(),
                title: capsule.title.clone(),
                role: capsule.role.clone(),
                capsule_type: capsule.capsule_type.clone(),
                runtime_abi: capsule.runtime_abi.clone(),
                bus_contract: capsule.bus_contract.clone(),
                wit_interfaces: capsule.wit_interfaces.clone(),
                wit_world_sha256: capsule.wit_world_sha256.clone(),
                execution: capsule.execution.clone(),
                projections: capsule.projections.clone(),
                cid: capsule.cid.clone(),
                trust_state: capsule.trust_state.clone(),
                interface: interface.clone(),
                bindings,
            });
        }
    }

    let counts = CapsuleInterfaceRegistryCounts {
        capsules: interfaces
            .iter()
            .map(|interface| interface.capsule.as_str())
            .collect::<BTreeSet<_>>()
            .len(),
        interfaces: interfaces.len(),
        methods: interfaces
            .iter()
            .map(|summary| summary.interface.methods.len())
            .sum(),
        executable_methods: interfaces
            .iter()
            .flat_map(|summary| summary.bindings.iter())
            .filter(|binding| binding.executable)
            .count(),
    };

    CapsuleInterfaceRegistryResponse {
        schema: CAPSULE_INTERFACE_REGISTRY_SCHEMA.to_string(),
        counts,
        interfaces,
        policy: CapsuleInterfaceRegistryPolicy {
            descriptor_state: "manifest-declared".to_string(),
            descriptor_note: say!("server.interfaces_describe_callable_affordances").to_string(),
            invocation_state: "runtime-gated".to_string(),
            invocation_note: say!("server.runtime_executes_only_methods_marked").to_string(),
        },
    }
}

impl CapsuleSummary {
    /// Why an installed app does not open.
    /// The words for a person are in the description.
    pub(in crate::api::gateway) fn closed_because(&self) -> Option<&'static str> {
        match (self.launchable, self.revoked, self.publisher_approved) {
            (false, Some(true), _) => Some("bundle_revoked"),
            (false, _, Some(false)) => Some("publisher_not_approved"),
            (false, ..) if self.incompatible_interface => Some("incompatible_interface"),
            (false, ..) if self.has_homes_own_name() => Some("app_has_homes_name"),
            (false, ..) if self.state == "no_screen" => Some("no_screen"),
            (false, ..) if self.state == "service_waiting" => Some("service_waiting"),
            (false, ..) if self.state == "service_missing" => Some("service_missing"),
            (false, ..) if self.state == "service_withdrawn" => Some("service_withdrawn"),
            (false, ..) if self.state == "service_not_running" => Some("service_not_running"),
            _ => None,
        }
    }

    /// Home starts the service of this app again. The app keeps its place
    /// meanwhile, and a press on it says to try again.
    pub(in crate::api::gateway) fn comes_back(&self) -> bool {
        self.state == "service_not_running"
    }

    /// An installed app with a name that Home keeps for its own apps.
    fn has_homes_own_name(&self) -> bool {
        self.active_cid.is_some() && crate::runtime::reserved_resident_name(&self.name)
    }
}

// Installed apps have no name-based launch target or release component.
fn installed_apps(
    data_dir: &std::path::Path,
    running: Option<&[String]>,
) -> anyhow::Result<Vec<CapsuleSummary>> {
    let apps = crate::app_install::list_installed_apps(data_dir)?;
    if apps.is_empty() {
        return Ok(Vec::new());
    }
    let dir = crate::runtime::shared_home_bundle_and_trust_dir(data_dir);
    let revocations = crate::bundle_revocation::load_revocations(&dir)?;
    #[cfg(unix)]
    let trust = crate::runtime::home_verifier(&dir).map_err(|error| anyhow::anyhow!("{error}"))?;
    #[cfg(unix)]
    let accepted = |did: &str| crate::runtime::accepts_signer(&trust, did);
    #[cfg(not(unix))]
    let approved = crate::runtime::read_trusted_publishers_bounded(&dir);
    #[cfg(not(unix))]
    let accepted = |did: &str| approved.iter().any(|one| one.did == did);
    let makers = crate::lasting::MakerNotes::read(&dir, crate::lasting::now());
    let services = std::cell::OnceCell::new();
    let service_block = |name: String| {
        // The static inventory also preserves saved desktop positions across restarts.
        let running = running?;
        let here =
            services.get_or_init(|| crate::outside_services::kept::here(&dir).unwrap_or_default());
        let Some(service) = here.get(&name) else {
            return Some((
                "service_missing",
                say!("server.this_service_is_not_on_this_home"),
            ));
        };
        let withdrawn =
            |cid: &String| revocations.contains_key(&(service.publisher_did.clone(), cid.clone()));
        match &service.active {
            Some(_) if running.contains(&name) => None,
            // The app can still open to report a withdrawn service.
            Some(cid) if withdrawn(cid) => None,
            None if service.waiting.as_ref().is_some_and(withdrawn) => Some((
                "service_withdrawn",
                say!("server.the_publisher_of_this_service_withdrew_it"),
            )),
            None if service.waiting.is_some() => Some((
                "service_waiting",
                say!("server.it_waits_for_your_yes_in_inbox").trim(),
            )),
            _ => Some((
                "service_not_running",
                say!("server.home_is_not_ready_try_again"),
            )),
        }
    };
    let mut rows = Vec::with_capacity(apps.len());
    for app in apps {
        // Keep the installation visible for removal if a package changes or is switched off.
        let (manifest, incompatible) = match app.catalog_manifest_for_home(data_dir) {
            Ok(manifest) => (manifest, false),
            Err(_) => (app.record_manifest()?, true),
        };
        let mut row = catalog_capsule_summary(
            manifest,
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
        );
        let notice = revocations.get(&(app.publisher_did.clone(), app.active_cid.clone()));
        let revoked = notice.is_some();
        let update_withdrawn = app.update_withdrawn(&revocations);
        let trusted = accepted(&app.publisher_did);
        row.incompatible_interface = incompatible;
        row.launchable = !revoked && trusted && !incompatible;
        if let Some((withdrawal, _)) = notice {
            row.withdrawal_reason = Some(withdrawal.reason.clone());
            row.description = format!(
                say!("server.revoked_by_publisher_reason"),
                reason = withdrawal.reason
            );
        } else if !trusted {
            row.description = say!("server.you_no_longer_approve_this_apps_publisher_to").into();
        } else if incompatible {
            row.description = say!("server.this_app_needs_an_interface").into();
        } else if !crate::api::browser_capsules::is_typed_frame_contract(
            row.runtime_abi.as_ref(),
            &row.wit_interfaces,
        ) {
            row.launchable = false;
            row.state = "no_screen".into();
            row.description = say!("server.this_app_has_no_screen").into();
        } else if let Some((state, reason)) = crate::outside_services::needed(&app.approved_asks)
            .into_iter()
            .find_map(service_block)
        {
            row.launchable = false;
            row.state = state.into();
            row.description = reason.into();
        } else {
            row.maker_note = makers.as_ref().and_then(|makers| makers.about(&dir, &app));
            row.launch_target = Some(app.app_name.clone());
            row.route = Some(String::new());
            if let Some(update) = &app.pending_update {
                row.description = if update_withdrawn {
                    format!(
                        say!("server.the_publisher_withdrew_version_version_you"),
                        version = update.version,
                        active_version = app.active_version
                    )
                } else {
                    format!(
                        say!("server.review_the_permissions_for_version_version_in"),
                        version = update.version
                    )
                };
            }
        }
        row.revoked = Some(revoked);
        row.update_pending = Some(app.pending_update.is_some() && !update_withdrawn);
        row.install_number = Some(app.install_number);
        row.active_cid = Some(app.active_cid.clone());
        row.cid = Some(app.active_cid);
        let key = crate::crypto::decode_did_key(&app.publisher_did)?;
        row.publisher_key = Some(crate::publisher_key::fingerprint(&key));
        row.publisher_approved = Some(trusted);
        row.publisher_did = Some(app.publisher_did);
        row.source = "installed-app".into();
        row.cid_state = "staged".into();
        row.signature_state = "verified-at-install".into();
        row.trust_state = if revoked {
            "revoked"
        } else {
            "verified-at-install"
        }
        .into();
        row.projection.audit_mirror.note = Some(format!(
            say!("server.runtime_verified_the_staged_bundle_at"),
            revoked = if revoked { "revoked" } else { "not revoked" }
        ));
        row.icon.clear();
        rows.push(row);
    }
    Ok(rows)
}

fn catalog_capsule_summary(
    manifest: CapsuleManifest,
    launch_targets: &BTreeMap<String, HomeTargetSummary>,
    components: &BTreeMap<String, CapsuleComponentInfo>,
    accepted_content_by_viewer: &BTreeMap<String, Vec<CapsuleAcceptedContentSummary>>,
) -> CapsuleSummary {
    let target = launch_targets.get(&manifest.name);
    let component = components.get(&manifest.name);
    let name = manifest.name.clone();
    let role = manifest.role.clone();
    let window_policy = if role == CapsuleRole::Content {
        target.and_then(|target| target.window_policy)
    } else {
        manifest.window_policy
    };
    let capsule_type = manifest.execution_type();
    let runtime_abi = manifest.runtime_abi.clone();
    let bus_contract = manifest.bus_contract.clone();
    let wit_world_sha256 = manifest.wit_world_sha256.clone();
    let execution = manifest.effective_execution();
    let declared_projections = manifest.projections.clone();
    let category = capsule_category(&role);
    // A content capsule with a bound viewer is launchable through that viewer.
    // The Runtime target, not the manifest role alone, is the launch authority.
    let launchable = target.is_some();
    let signature_state = if manifest
        .signature
        .as_deref()
        .is_some_and(|value| !value.trim().is_empty())
    {
        "manifest-signature-declared"
    } else {
        "no-manifest-signature"
    };
    let cid = component
        .and_then(|entry| entry.cid.as_deref())
        .filter(|value| !value.trim().is_empty())
        .map(ToOwned::to_owned);
    let cid_state = if cid.is_some() {
        "cid-published"
    } else {
        "local-only"
    };

    let provides = manifest.provides;
    let icon = capsule_icon_variants(&name, &manifest.entrypoint, manifest.icon.as_deref());
    let viewer = manifest.viewer;
    let viewer_title = viewer.as_ref().map(|viewer| {
        launch_targets
            .get(viewer)
            .map(|target| target.title.clone())
            .unwrap_or_else(|| capsule_title(viewer))
    });
    let accepted_content = accepted_content_by_viewer
        .get(&name)
        .cloned()
        .unwrap_or_default();
    let capabilities = manifest.capabilities;
    let interfaces = manifest.interfaces;
    let payment_state = capsule_payment_state(&name).to_string();
    let drm_state = capsule_drm_state(&name).to_string();
    let projection = capsule_projection_summary(CapsuleProjectionInput {
        role: &role,
        launchable,
        route: target.map(|target| target.route.as_str()),
        provides: provides.as_deref(),
        capabilities: &capabilities,
        interfaces: &interfaces,
        declared_projections: &declared_projections,
        signature_state,
        cid_state,
        payment_state: &payment_state,
        drm_state: &drm_state,
    });

    CapsuleSummary {
        name: name.clone(),
        model_content: manifest.model_content,
        model_runtime: None,
        model_memory_fit: None,
        model_start_blocked_by: None,
        publisher_did: None,
        content_size_bytes: None,
        active_cid: None,
        publisher_key: None,
        publisher_approved: None,
        incompatible_interface: false,
        maker_note: None,
        install_number: None,
        revoked: None,
        withdrawal_reason: None,
        update_pending: None,
        version: manifest.version,
        title: target
            .map(|target| target.title.clone())
            .unwrap_or_else(|| capsule_title(&name)),
        description: target
            .map(|target| target.description.clone())
            .or_else(|| manifest.description.clone())
            .unwrap_or_else(|| {
                say!("server.capsule_metadata_available_through_runtime").to_string()
            }),
        window_policy,
        role,
        capsule_type,
        runtime_abi,
        bus_contract,
        wit_interfaces: manifest.wit_interfaces,
        wit_world_sha256,
        execution,
        projections: declared_projections,
        category: category.to_string(),
        state: "installed".to_string(),
        installed: true,
        launchable,
        launch_target: target.map(|target| target.target.clone()),
        route: target.map(|target| target.route.clone()),
        provides,
        requires: manifest
            .requires
            .into_iter()
            .map(|requirement| CapsuleRequirementSummary {
                name: requirement.name,
                kind: format!("{:?}", requirement.kind).to_ascii_lowercase(),
            })
            .collect(),
        capabilities,
        interfaces,
        projection,
        viewer,
        viewer_title,
        icon,
        accepted_content,
        cid,
        cid_state: cid_state.to_string(),
        signature_state: signature_state.to_string(),
        trust_state: capsule_trust_state(signature_state, cid_state).to_string(),
        payment_state,
        drm_state,
        source: "installed".to_string(),
        install_path: component.and_then(|entry| entry.install_path.clone()),
        release_path: component.and_then(|entry| entry.release_path.clone()),
        repository: component.and_then(|entry| entry.repository.clone()),
    }
}

/// Names the publisher of each installed item whose package row matches a
/// capsule record signed by a release key this Home trusts (`signers`, from
/// `setup::installed_release_signers`). Every other installed item has no
/// publisher; signed model rows keep their catalogue publisher.
pub(in crate::api::gateway) fn project_release_publishers(
    catalog: &mut CapsuleCatalogResponse,
    signers: &BTreeMap<String, String>,
) {
    for capsule in catalog
        .capsules
        .iter_mut()
        .filter(|capsule| capsule.source == "installed")
    {
        capsule.publisher_did = signers.get(&capsule.name).cloned();
    }
}

fn accepted_content_by_viewer(
    data_dir: &std::path::Path,
) -> BTreeMap<String, Vec<CapsuleAcceptedContentSummary>> {
    let mut by_viewer: BTreeMap<String, Vec<CapsuleAcceptedContentSummary>> = BTreeMap::new();
    for capsule in crate::api::browser_capsules::list_all_viewer_bound_capsules(data_dir) {
        let title = viewer_object_shell_title(&capsule.name, capsule.description.as_deref());
        by_viewer
            .entry(capsule.viewer.clone())
            .or_default()
            .push(CapsuleAcceptedContentSummary {
                name: capsule.name,
                title,
                description: capsule.description,
                entrypoint: capsule.entrypoint,
            });
    }
    for capsules in by_viewer.values_mut() {
        capsules.sort_by(|left, right| {
            left.title
                .cmp(&right.title)
                .then_with(|| left.name.cmp(&right.name))
        });
    }
    by_viewer
}

fn capsule_category(role: &CapsuleRole) -> &'static str {
    match role {
        CapsuleRole::Shell => "Shells",
        CapsuleRole::App => "Apps",
        CapsuleRole::Viewer => "Viewers",
        CapsuleRole::Provider => "Providers",
        CapsuleRole::Content => "Content",
    }
}

fn capsule_title(name: &str) -> String {
    let service_title = match name {
        "availability-provider" => Some(say!("server.content_availability_2")),
        "browser-engine-adapter" => Some("Browser Engine"),
        "chain-provider" => Some("Chains"),
        "content-block-graph-provider" => Some(say!("server.content_index")),
        "did-provider" => Some("Identity"),
        "exit-provider" => Some(say!("server.browser_exit")),
        "ipfs-provider" => Some(say!("server.content_storage")),
        "net-provider" => Some(say!("server.connection")),
        "object-provider" => Some("Storage"),
        "operator-drive-adapter" => Some("Drive"),
        "tunnel-provider" => Some(say!("server.network_tunnel")),
        "wallet-provider" => Some(say!("server.wallet_security")),
        "wallet-walletconnect" => Some("WalletConnect"),
        "webspace-provider" => Some("Webspaces"),
        _ => None,
    };
    if let Some(title) = service_title {
        return title.to_string();
    }
    name.split(['-', '_'])
        .filter(|part| !part.is_empty())
        .map(|part| {
            let mut chars = part.chars();
            match chars.next() {
                Some(first) => first.to_uppercase().chain(chars).collect::<String>(),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn capsule_category_order(category: &str) -> u8 {
    match category {
        "Apps" => 0,
        "Viewers" => 1,
        "Content" => 2,
        "Providers" => 3,
        "Shells" => 4,
        _ => 9,
    }
}

fn capsule_trust_state(signature_state: &str, cid_state: &str) -> &'static str {
    match (signature_state, cid_state) {
        ("manifest-signature-declared", "cid-published") => "cid-with-manifest-signature",
        ("manifest-signature-declared", _) => "local-manifest-signature",
        (_, "cid-published") => "cid-without-manifest-signature",
        _ => "local-dev",
    }
}

fn capsule_payment_state(name: &str) -> &'static str {
    if name.contains("wallet") {
        "provider"
    } else {
        "not-declared"
    }
}

/// Protected content is owned by the Runtime-only protect, custody, and
/// decrypt targets, which are never projected into the capsule catalog, so no
/// public capsule declares a DRM role.
fn capsule_drm_state(_name: &str) -> &'static str {
    "not-declared"
}

struct CapsuleProjectionInput<'a> {
    role: &'a CapsuleRole,
    launchable: bool,
    route: Option<&'a str>,
    provides: Option<&'a str>,
    capabilities: &'a [String],
    interfaces: &'a [CapsuleInterfaceDescriptor],
    declared_projections: &'a [CapsuleProjection],
    signature_state: &'a str,
    cid_state: &'a str,
    payment_state: &'a str,
    drm_state: &'a str,
}

fn capsule_projection_summary(input: CapsuleProjectionInput<'_>) -> CapsuleProjectionSummary {
    let method_count = input
        .interfaces
        .iter()
        .map(|interface| interface.methods.len())
        .sum::<usize>();
    let has_gate_metadata = method_count > 0;
    let is_provider_role = input.role == &CapsuleRole::Provider;
    let has_service_namespace = input.provides.is_some();
    let has_capability_surface = !input.capabilities.is_empty();
    let declares_web = input.declared_projections.contains(&CapsuleProjection::Web);
    let declares_cli = input.declared_projections.contains(&CapsuleProjection::Cli);
    let declares_terminal = input
        .declared_projections
        .contains(&CapsuleProjection::Terminal);
    let declares_carrier = input
        .declared_projections
        .contains(&CapsuleProjection::Carrier);
    let has_cli_interface = input.interfaces.iter().any(|interface| {
        interface.id.contains(".terminal")
            || interface.id.ends_with(".cli")
            || interface.methods.iter().any(|method| {
                matches!(
                    method.id.as_str(),
                    "session.open" | "terminal.open" | "cli.open"
                )
            })
    });

    CapsuleProjectionSummary {
        schema: "elastos.capsule.projection/v1".to_string(),
        web: CapsuleProjectionSurface {
            state: if input.launchable && input.route.is_some() {
                "available"
            } else if is_provider_role || has_service_namespace {
                "provider-only"
            } else {
                "not-launchable"
            }
            .to_string(),
            source: if declares_web && input.route.is_some() {
                "manifest.projections+home.summary.launch_targets"
            } else if input.route.is_some() {
                "home.summary.launch_targets"
            } else {
                "manifest.role"
            }
            .to_string(),
            route: input.route.map(ToOwned::to_owned),
            schemas: Vec::new(),
            note: Some(say!("server.web_projection_is_launched_only_through").to_string()),
        },
        cli: CapsuleProjectionSurface {
            state: if declares_cli || declares_terminal || has_cli_interface {
                "available"
            } else {
                "facts-only"
            }
            .to_string(),
            source: if declares_cli || declares_terminal {
                "manifest.projections+capsules.catalog+capsules.interfaces"
            } else {
                "capsules.catalog+capsules.interfaces"
            }
            .to_string(),
            route: None,
            schemas: vec![
                CAPSULE_CATALOG_SCHEMA.to_string(),
                CAPSULE_INTERFACE_REGISTRY_SCHEMA.to_string(),
            ],
            note: Some(say!("server.cli_renders_runtime_facts_and_emits_host").to_string()),
        },
        facts: CapsuleProjectionSurface {
            state: "available".to_string(),
            source: "runtime.catalog".to_string(),
            route: Some("/api/capsules/catalog".to_string()),
            schemas: vec![
                CAPSULE_CATALOG_SCHEMA.to_string(),
                CAPSULE_INTERFACE_REGISTRY_SCHEMA.to_string(),
                "elastos.esp.initialize/v0".to_string(),
            ],
            note: Some(say!("server.facts_are_read_only_projections_and_shells").to_string()),
        },
        affordances: CapsuleProjectionSurface {
            state: if method_count > 0 {
                "declared"
            } else {
                "absent"
            }
            .to_string(),
            source: "manifest.interfaces".to_string(),
            route: Some("/api/capsules/interfaces".to_string()),
            schemas: Vec::new(),
            note: Some(format!(
                say!("server.interfaces_interfaces_method_count_methods"), interfaces = input.interfaces.len(), method_count = method_count)),
        },
        gates: CapsuleProjectionSurface {
            state: if has_gate_metadata {
                "declared"
            } else {
                "absent"
            }
            .to_string(),
            source: "manifest.interfaces.methods+routing_policy".to_string(),
            route: Some("/api/esp/initialize".to_string()),
            schemas: Vec::new(),
            note: Some(say!("server.runtime_route_policy_launch_tokens_inbox").to_string()),
        },
        audit_mirror: CapsuleProjectionSurface {
            state: "redacted".to_string(),
            source: "catalog.trust+system.inspector".to_string(),
            route: None,
            schemas: vec!["elastos.inspect.object/v1".to_string()],
            note: Some(format!(
                "signature={}; cid={}; payment={}; drm={}; ordinary shells receive redacted mirror facts.",
                input.signature_state, input.cid_state, input.payment_state, input.drm_state
            )),
        },
        carrier: CapsuleProjectionSurface {
            state: if has_service_namespace {
                "service-endpoint"
            } else if declares_carrier || has_capability_surface {
                "requires-provider-intents"
            } else {
                "none"
            }
            .to_string(),
            source: "manifest.provides+manifest.capabilities+manifest.projections".to_string(),
            route: None,
            schemas: Vec::new(),
            note: Some(say!("server.future_carrier_transport_must_preserve_the").to_string()),
        },
    }
}

#[derive(Clone, Debug, Default)]
struct CapsuleComponentInfo {
    cid: Option<String>,
    install_path: Option<String>,
    release_path: Option<String>,
    repository: Option<String>,
}

fn load_capsule_components(data_dir: &std::path::Path) -> BTreeMap<String, CapsuleComponentInfo> {
    let Ok(bytes) = std::fs::read(data_dir.join("components.json")) else {
        return BTreeMap::new();
    };
    let Ok(manifest) = serde_json::from_slice::<crate::setup::ComponentsManifest>(&bytes) else {
        return BTreeMap::new();
    };
    let mut entries = BTreeMap::new();
    for (name, capsule) in manifest.capsules {
        entries.insert(
            name,
            CapsuleComponentInfo {
                cid: Some(capsule.cid),
                install_path: None,
                release_path: None,
                repository: capsule.repository,
            },
        );
    }
    let current_platform = crate::setup::detect_platform();
    for (name, component) in manifest.external {
        let platform =
            crate::setup::resolve_platform_info(&component, &current_platform).or_else(|| {
                if component.platforms.len() == 1 {
                    component.platforms.values().next()
                } else {
                    None
                }
            });
        let install_path =
            crate::setup::resolve_install_path(&component, platform).map(str::to_string);
        let cid = platform.and_then(|platform| platform.cid.clone());
        let release_path = platform.and_then(|platform| platform.release_path.clone());
        let repository = component.repository.clone();
        entries
            .entry(name)
            .and_modify(|entry| {
                if entry.cid.as_deref().unwrap_or("").is_empty() {
                    entry.cid = cid.clone();
                }
                if entry.install_path.is_none() {
                    entry.install_path = install_path.clone();
                }
                if entry.release_path.is_none() {
                    entry.release_path = release_path.clone();
                }
                if entry.repository.is_none() {
                    entry.repository = repository.clone();
                }
            })
            .or_insert_with(|| CapsuleComponentInfo {
                cid,
                repository,
                install_path,
                release_path,
            });
    }
    entries
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    #[test]
    fn standalone_protected_content_viewers_are_not_launcher_apps() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(
            root.path().join("config.toml"),
            "protected_content = true\n",
        )
        .unwrap();
        let mut external = serde_json::Map::new();
        for name in ["elacity-player", "elacity-reader"] {
            let capsule = root.path().join("capsules").join(name);
            std::fs::create_dir_all(capsule.join("browser")).unwrap();
            std::fs::write(capsule.join("browser/index.html"), "<!doctype html>").unwrap();
            let source = std::fs::read_to_string(
                std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("../../../capsules")
                    .join(name)
                    .join("capsule.json"),
            )
            .unwrap();
            std::fs::write(capsule.join("capsule.json"), source).unwrap();
            external.insert(
                name.to_string(),
                serde_json::json!({"install_path": format!("capsules/{name}"), "platforms": {}}),
            );
        }
        std::fs::write(
            root.path().join("components.json"),
            serde_json::to_vec(&serde_json::json!({"profiles": {}, "external": external})).unwrap(),
        )
        .unwrap();

        let targets = super::home_launch_targets(root.path());
        let catalog =
            super::capsule_catalog_summary_for(root.path(), &crate::setup::detect_platform());
        for name in ["elacity-player", "elacity-reader"] {
            assert!(targets.iter().any(|target| target.target == name), "{name}");
            let viewer = catalog
                .capsules
                .iter()
                .find(|row| row.name == name)
                .expect("installed viewer should appear in the enabled catalog");
            assert!(!viewer.launchable, "{name}");
        }
    }

    #[test]
    fn linux_marketplace_lists_browser_with_its_opt_in_command() {
        let root = tempfile::tempdir().unwrap();
        let capsule = root.path().join("capsules/browser");
        std::fs::create_dir_all(&capsule).unwrap();
        std::fs::write(
            capsule.join("capsule.json"),
            include_str!("../../../../../../capsules/browser/capsule.json"),
        )
        .unwrap();
        std::fs::write(root.path().join("components.json"),
            r#"{"profiles":{},"external":{"browser":{"install_path":"capsules/browser","platforms":{}}}}"#).unwrap();
        let catalog = super::capsule_catalog_summary_for(root.path(), "linux-arm64");
        let browser = catalog
            .capsules
            .iter()
            .find(|row| row.name == "browser")
            .unwrap();
        assert!(!browser.launchable);
        assert!(browser.description.contains("elastos setup --browser"));
        let unsupported = super::capsule_catalog_summary_for(root.path(), "linux-amd64");
        assert!(unsupported.capsules.iter().all(|row| row.name != "browser"));

        std::fs::write(
            capsule.join("capsule.json"),
            include_str!("../../../../../../capsules/browser/sealed/capsule.json"),
        )
        .unwrap();
        std::fs::write(capsule.join("browser.component.wasm"), b"\0asm").unwrap();
        let sealed = super::capsule_catalog_summary_for(root.path(), "linux-amd64");
        assert!(sealed.capsules.iter().any(|row| row.name == "browser"));
    }

    use super::*;

    #[cfg(unix)]
    async fn install_screens(names: &[&str]) -> anyhow::Result<tempfile::TempDir> {
        use crate::app_install::{install_admitted, staged_app, Request};
        use std::fs;
        let publisher = tempfile::tempdir()?;
        let home = tempfile::tempdir()?;
        let data = home.path();
        let (runtime, ..) = crate::cc4_update_revoke_tests::homes(publisher.path(), data).await?;
        let guest = include_str!("../../../../../tests/fixtures/components/v2-resident.wat");
        let bytes = wat::parse_str(guest)?;
        let mut manifest = crate::bundle_start_tests::modular_manifest();
        let ui = "elastos:ui@0.3";
        manifest["wit_interfaces"][ui] =
            elastos_common::earlier_interfaces(&[ui])[ui].clone().into();
        for &name in names {
            let folder = publisher.path().join(name);
            fs::create_dir(&folder)?;
            manifest["name"] = name.into();
            fs::write(folder.join("capsule.json"), manifest.to_string())?;
            fs::write(folder.join("app.component.wasm"), &bytes)?;
            let signed = crate::publisher_key::sign_bundle(publisher.path(), &folder, None)?;
            let staged =
                crate::stage_cmd::stage_bundle(&runtime, data, &folder, &signed.signature_file)
                    .await?;
            // The in-process test linker has no larger screen. Start at
            // install_admitted with the signed bundle that was staged.
            let cid = staged.cid;
            let signature = runtime
                .check_bundle_signature(&signed.signature_file, &cid.parse()?)
                .await?;
            let manifest = staged_app(data, &cid)?;
            crate::component::validate_component_imports_for_manifest(&bytes, &manifest)
                .map_err(anyhow::Error::msg)?;
            let admitted = crate::runtime::AdmittedApp {
                members: vec![(cid.clone(), staged.signer_did)].into(),
                manifest,
                signatures: vec![(cid.clone(), signature)],
            };
            install_admitted(data, &cid, admitted, Request::Owner(None)).await?;
        }
        Ok(home)
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn open_tracks_the_required_service_in_the_registry() -> anyhow::Result<()> {
        use crate::outside_services::tests::Pretended;
        use elastos_runtime::provider::ProviderRegistry;
        use std::fs;

        let home = install_screens(&["screen-kit"]).await?;
        let data = home.path();
        elastos_identity::load_or_create_did(data)?;
        let registry = Arc::new(ProviderRegistry::new());
        let service = Pretended::new(data, &registry, "person:ana").await;
        let path = data.join(crate::app_install::FILE);
        let mut ledger: serde_json::Value = serde_json::from_slice(&fs::read(&path)?)?;
        ledger["apps"][0]["approved_asks"] = serde_json::json!([{
            "resource": format!("elastos://{}/*", service.name), "actions": ["read"]
        }]);
        fs::write(path, serde_json::to_vec(&ledger)?)?;

        assert!(home_targets(data)
            .iter()
            .any(|app| app.target == "screen-kit"));
        let stopped = installed_apps(data, Some(&[]))?;
        assert!(!stopped[0].launchable);
        assert!(stopped[0].launch_target.is_none());
        assert_eq!(stopped[0].closed_because(), Some("service_not_running"));
        assert!(stopped[0].description.contains("Try again"));
        let running = installed_apps(data, Some(&registry.schemes().await))?;
        assert!(running[0].launchable);
        assert_eq!(running[0].launch_target.as_deref(), Some("screen-kit"));

        let state = GatewayState {
            provider_registry: Some(registry.clone()),
            ..gateway_tests::test_state(data)
        };
        let on_desktop = async || {
            let reply = home_summary(State(state.clone()), HeaderMap::new()).await;
            assert_eq!(reply.status(), StatusCode::OK);
            let bytes = axum::body::to_bytes(reply.into_body(), 2 * 1024 * 1024)
                .await
                .unwrap();
            let summary: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            summary["targets"]
                .as_array()
                .unwrap()
                .iter()
                .any(|row| row["target"] == "screen-kit")
        };
        assert!(on_desktop().await);
        let (owner, _) = registry.get_with_owner(&service.name).await.unwrap();
        registry.unregister(&owner, &service.name).await?;
        // An update of the service takes some seconds. The icon does not go and
        // come back; the press below hears why.
        assert!(on_desktop().await);
        assert!(home_targets(data)
            .iter()
            .any(|app| app.target == "screen-kit"));

        let context = bind_device_session_grant(data, &[HOME_CAPSULE_ID])?;
        let request = CapsuleInterfaceInvokeRequest {
            request_id: "stopped-service".into(),
            capsule: "elastos://capsules/*".into(),
            interface: "capsule.open".into(),
            method: "launch".into(),
            input: serde_json::json!({"target": "screen-kit"}),
        };
        let (status, code, _) = dispatch_capsule_launch_affordance(&state, &context, &request)
            .await
            .expect_err("the service has stopped");
        assert_eq!(
            (status, code),
            (StatusCode::FORBIDDEN, "service_not_running")
        );
        Ok(())
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn installed_screen_persists_pins_and_recovers_older_records() -> anyhow::Result<()> {
        use std::fs;
        let home = install_screens(&["screen-kit"]).await?;
        let path = home.path().join(crate::app_install::FILE);
        let mut ledger: serde_json::Value = serde_json::from_slice(&fs::read(&path)?)?;
        let pins = ledger["apps"][0]
            .as_object_mut()
            .unwrap()
            .remove("wit_interfaces")
            .unwrap();
        assert_eq!(
            pins["elastos:ui@0.3"],
            elastos_common::earlier_interfaces(&["elastos:ui@0.3"])["elastos:ui@0.3"]
        );
        let check = || -> anyhow::Result<()> {
            let rows = installed_apps(home.path(), None)?;
            assert_eq!(rows.len(), 1);
            assert!(rows[0].launchable);
            assert_eq!(serde_json::json!(rows[0].wit_interfaces), pins);
            let mut catalog = capsule_catalog_summary(home.path());
            catalog.capsules = rows;
            let targets = home_targets_from_catalog(&catalog);
            assert_eq!(targets.len(), 1);
            assert_eq!(targets[0].route, "");
            assert_eq!(targets[0].attach_kind, "screen");
            Ok(())
        };
        check()?;
        fs::write(path, serde_json::to_vec(&ledger)?)?;
        check()
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn installed_screen_with_incompatible_pins_only_blocks_that_app() -> anyhow::Result<()> {
        use crate::app_install::{begin_removal, list_installed_apps, Removal, FILE};
        use std::fs;
        let home = install_screens(&["screen-kit", "other-screen"]).await?;
        let data = home.path();
        let path = data.join(FILE);
        let mut ledger: serde_json::Value = serde_json::from_slice(&fs::read(&path)?)?;
        let ui = "elastos:ui@0.3";
        let save = |ledger: &serde_json::Value| fs::write(&path, ledger.to_string());
        ledger["apps"][0]["pending_update"] = serde_json::json!({
            "cid": crate::bundle_admission::tests::CID_A, "version": "0.2.0",
            "asks": [{"resource": "localhost://Users/self/Documents/*", "actions": ["read"]}]
        });
        let original = ledger["apps"][0]["wit_interfaces"].clone();
        ledger["apps"][0]["wit_interfaces"]["bad"] = "0".repeat(64).into();
        save(&ledger)?;
        assert!(list_installed_apps(data)
            .unwrap_err()
            .to_string()
            .contains("invalid interface"));
        ledger["apps"][0]["wit_interfaces"] = original.clone();
        ledger["apps"][0]["wit_interfaces"][ui] = "bad".into();
        save(&ledger)?;
        assert!(list_installed_apps(data)
            .unwrap_err()
            .to_string()
            .contains("SHA-256"));
        for id in [ui, "elastos:retired@0.1"] {
            ledger["apps"][0]["wit_interfaces"] = original.clone();
            ledger["apps"][0]["wit_interfaces"][id] = "0".repeat(64).into();
            save(&ledger)?;
            let apps = list_installed_apps(data)?;
            assert_eq!(apps.len(), 2);
            assert!(apps[0].catalog_manifest_for_home(data).is_err());
            let rows = installed_apps(data, None)?;
            assert_eq!(rows.len(), 2);
            let blocked = rows.iter().find(|row| row.name == "screen-kit").unwrap();
            assert!(blocked.installed);
            assert_eq!(blocked.source, "installed-app");
            assert_eq!(blocked.active_cid.as_ref(), Some(&apps[0].active_cid));
            assert_eq!(blocked.publisher_did.as_ref(), Some(&apps[0].publisher_did));
            assert_eq!(blocked.install_number, Some(apps[0].install_number));
            assert!(!blocked.launchable);
            assert!(blocked.launch_target.is_none());
            assert!(blocked.route.is_none());
            assert_eq!(blocked.closed_because(), Some("incompatible_interface"));
            assert!(blocked.description.contains("interface"));
            let other = rows.iter().find(|row| row.name == "other-screen").unwrap();
            assert!(other.launchable);
            let mut catalog = capsule_catalog_summary(data);
            catalog.capsules = rows;
            let targets = home_targets_from_catalog(&catalog);
            assert_eq!(targets.len(), 1);
            assert_eq!(targets[0].target, "other-screen");
        }
        let app = capsule_catalog_summary(data)
            .capsules
            .into_iter()
            .find(|row| row.name == "screen-kit")
            .unwrap();
        begin_removal(
            data,
            &Removal {
                publisher_did: app.publisher_did.unwrap(),
                app_name: app.name,
                install_number: app.install_number.unwrap(),
            },
        )?;
        let remaining = list_installed_apps(data)?;
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].app_name, "other-screen");
        Ok(())
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_core_only_install_stays_in_the_catalog_without_a_launch_target() -> anyhow::Result<()>
    {
        let home = install_screens(&["screen-kit"]).await?;
        let path = home.path().join(crate::app_install::FILE);
        let mut saved: serde_json::Value = serde_json::from_slice(&std::fs::read(&path)?)?;
        saved["apps"][0]["wit_interfaces"] =
            serde_json::json!(elastos_common::named_interfaces(&["elastos:core@0.1"]));
        std::fs::write(path, saved.to_string())?;
        let rows = installed_apps(home.path(), None)?;
        assert_eq!(rows.len(), 1);
        assert!(rows[0].installed);
        assert!(!rows[0].launchable);
        assert_eq!(rows[0].closed_because(), Some("no_screen"));
        assert!(rows[0].route.is_none() && rows[0].launch_target.is_none());
        assert!(home_targets(home.path())
            .iter()
            .all(|app| app.target != "screen-kit"));
        Ok(())
    }

    #[test]
    fn installed_screen_survives_a_catalogue_reload() {
        let home = tempfile::tempdir().unwrap();
        let mut catalog = capsule_catalog_summary(home.path());
        for (ui, kind) in [
            ("elastos:ui@0.3", "screen"),
            ("elastos:ui@0.2", "component"),
        ] {
            let pins: BTreeMap<_, _> = ["elastos:core@0.1", ui]
                .into_iter()
                .map(|id| {
                    (
                        id.to_string(),
                        elastos_common::wit_interface_sha256(id).unwrap(),
                    )
                })
                .collect();
            let saved = serde_json::json!({
                "publisher_did": "publisher", "app_name": "screen-kit",
                "active_cid": "bundle", "active_version": "0.1.0",
                "approved_asks": [], "updated_at": 1, "wit_interfaces": pins
            });
            let app: crate::app_install::InstalledAppRecord =
                serde_json::from_value(saved).unwrap();
            let wire = serde_json::to_vec(&app).unwrap();
            let reloaded: crate::app_install::InstalledAppRecord =
                serde_json::from_slice(&wire).unwrap();
            let manifest = reloaded.catalog_manifest_for_home(home.path()).unwrap();
            assert_eq!(manifest.wit_interfaces, pins);
            assert!(manifest.bus_contract.is_none() && manifest.wit_world_sha256.is_none());
            let mut row = catalog_capsule_summary(
                manifest,
                &BTreeMap::new(),
                &BTreeMap::new(),
                &BTreeMap::new(),
            );
            row.launchable = true;
            row.launch_target = Some(row.name.clone());
            row.route = Some(String::new());
            catalog.capsules = vec![row];
            let targets = home_targets_from_catalog(&catalog);
            assert_eq!(targets.len(), 1);
            assert_eq!(targets[0].route, "");
            assert_eq!(targets[0].attach_kind, kind);
        }
    }

    #[test]
    fn catalog_projects_modular_pins() {
        let json = crate::bundle_start_tests::modular_manifest();
        let pins = json["wit_interfaces"].clone();
        let m = serde_json::from_value(json).unwrap();
        let row = catalog_capsule_summary(m, &BTreeMap::new(), &BTreeMap::new(), &BTreeMap::new());
        assert_eq!(serde_json::json!(row)["wit_interfaces"], pins);
    }

    #[test]
    fn catalog_reports_actual_execution_for_legacy_wire_manifests() {
        for (source, expected_type, expected_execution) in [
            (
                include_str!("../../../../../../capsules/model-provider/capsule.json"),
                CapsuleType::NativeProvider,
                CapsuleExecution::NativeProvider,
            ),
            (
                include_str!("../../../../../../capsules/home/capsule.json"),
                CapsuleType::WebProjection,
                CapsuleExecution::WebProjection,
            ),
            (
                include_str!("../../../../../capsules/shell/capsule.json"),
                CapsuleType::NativeHost,
                CapsuleExecution::NativeHost,
            ),
        ] {
            let manifest: CapsuleManifest = serde_json::from_str(source).unwrap();
            manifest.validate().unwrap();
            let summary = catalog_capsule_summary(
                manifest,
                &BTreeMap::new(),
                &BTreeMap::new(),
                &BTreeMap::new(),
            );
            assert_eq!(summary.capsule_type, expected_type);
            assert_eq!(summary.execution, Some(expected_execution));
            assert!(
                summary.model_memory_fit.is_none(),
                "ordinary app rows have no model memory fact"
            );
        }
    }

    #[test]
    fn model_catalog_projection_keeps_same_name_local_content_unprepared() {
        use crate::api::capsule_inventory::tests::{
            model_catalog_fixture, write_model_catalog_fixture,
        };
        let root = tempfile::tempdir().unwrap();
        let payload = model_catalog_fixture();
        write_model_catalog_fixture(root.path(), &payload);
        let dir = root.path().join("capsules/model-fixture");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("capsule.json"),
            serde_json::to_vec(&payload["entries"][0]["capsule_manifest"]).unwrap(),
        )
        .unwrap();
        std::fs::write(dir.join("weights.gguf"), "unverified local bytes").unwrap();
        let mut components: serde_json::Value =
            serde_json::from_slice(&std::fs::read(root.path().join("components.json")).unwrap())
                .unwrap();
        components["external"]["model-fixture"] = serde_json::json!({
            "install_path": "capsules/model-fixture", "platforms": {}
        });
        std::fs::write(
            root.path().join("components.json"),
            serde_json::to_vec(&components).unwrap(),
        )
        .unwrap();
        let summary = serde_json::to_value(capsule_catalog_summary(root.path())).unwrap();
        assert_eq!(summary["model_catalog_state"], "verified");
        assert_eq!(summary["capsules"].as_array().unwrap().len(), 1);
        let model = &summary["capsules"][0];
        assert_eq!(model["state"], "unprepared");
        assert_eq!(model["installed"], false);
        assert_eq!(model["launchable"], false);
        assert_eq!(model["trust_state"], "publisher-verified-admission-pending");
        assert_eq!(
            model["publisher_did"],
            components["model_catalog"]["publisher_dids"][0]
        );
        assert_eq!(model["cid"], payload["entries"][0]["cid"]);
        assert!(model["content_size_bytes"].as_u64().unwrap() > 0);
        for field in ["route", "launch_target", "install_path", "release_path"] {
            assert!(model.get(field).is_none(), "{field}");
        }
        assert!(!serde_json::to_string(&summary)
            .unwrap()
            .contains(&root.path().display().to_string()));
    }

    #[test]
    fn model_catalog_absent_or_malformed_keeps_ordinary_installed_inventory() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("capsules/system");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("capsule.json"),
            include_bytes!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../../capsules/system/capsule.json"
            )),
        )
        .unwrap();
        for trust in [
            None,
            Some(serde_json::json!("malformed")),
            Some(serde_json::json!({
                "head_cid": "invalid", "publisher_dids": []
            })),
        ] {
            let mut components = serde_json::json!({
                "external": {"system": {"install_path": "capsules/system", "platforms": {}}},
                "capsules": {}, "profiles": {}
            });
            let expected = if let Some(trust) = trust {
                components["model_catalog"] = trust;
                "unavailable"
            } else {
                "unconfigured"
            };
            std::fs::write(
                root.path().join("components.json"),
                serde_json::to_vec(&components).unwrap(),
            )
            .unwrap();
            let summary = serde_json::to_value(capsule_catalog_summary(root.path())).unwrap();
            assert_eq!(summary["model_catalog_state"], expected);
            let ordinary = summary["capsules"]
                .as_array()
                .unwrap()
                .iter()
                .find(|capsule| capsule["name"] == "system")
                .expect("ordinary System remains visible");
            assert_eq!(ordinary["installed"], true);
            assert!(ordinary.get("model_content").is_none());
        }
    }

    #[test]
    fn only_installed_items_with_a_matching_signed_record_name_a_publisher() {
        let root = tempfile::tempdir().unwrap();
        let mut external = serde_json::Map::new();
        for name in ["system", "people"] {
            let dir = root.path().join("capsules").join(name);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(
                dir.join("capsule.json"),
                std::fs::read(
                    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                        .join(format!("../../../capsules/{name}/capsule.json")),
                )
                .unwrap(),
            )
            .unwrap();
            external.insert(
                name.to_owned(),
                serde_json::json!({"install_path": format!("capsules/{name}"), "platforms": {}}),
            );
        }
        std::fs::write(
            root.path().join("components.json"),
            serde_json::to_vec(&serde_json::json!({
                "external": external, "capsules": {}, "profiles": {}
            }))
            .unwrap(),
        )
        .unwrap();
        let mut catalog = capsule_catalog_summary(root.path());
        assert!(catalog
            .capsules
            .iter()
            .all(|row| row.publisher_did.is_none()));
        let signers = BTreeMap::from([
            ("system".to_owned(), "did:key:zRelease".to_owned()),
            ("absent".to_owned(), "did:key:zRelease".to_owned()),
        ]);
        project_release_publishers(&mut catalog, &signers);
        let publisher = |name: &str| {
            catalog
                .capsules
                .iter()
                .find(|row| row.name == name)
                .unwrap_or_else(|| panic!("{name} listed"))
                .publisher_did
                .clone()
        };
        assert_eq!(publisher("system").as_deref(), Some("did:key:zRelease"));
        assert_eq!(publisher("people"), None);
        // A Home without a signed release names no publisher.
        project_release_publishers(&mut catalog, &BTreeMap::new());
        assert!(catalog
            .capsules
            .iter()
            .all(|row| row.publisher_did.is_none()));
    }

    #[test]
    fn capsule_title_preserves_product_names() {
        assert_eq!(capsule_title("wallet-walletconnect"), "WalletConnect");
    }

    #[test]
    fn component_metadata_uses_the_current_platform_deterministically() {
        let data_dir = tempfile::tempdir().unwrap();
        let platform = crate::setup::detect_platform();
        std::fs::write(
            data_dir.path().join("components.json"),
            serde_json::to_vec_pretty(&serde_json::json!({
                "capsules": {},
                "external": {
                    "fixture": {
                        "platforms": {
                            platform: {
                                "release_path": "current-platform",
                                "install_path": "bin/current"
                            },
                            "other-platform-a": {
                                "release_path": "wrong-amd64",
                                "install_path": "bin/wrong-amd64"
                            },
                            "other-platform-b": {
                                "release_path": "wrong-arm64",
                                "install_path": "bin/wrong-arm64"
                            }
                        }
                    }
                },
                "profiles": {}
            }))
            .unwrap(),
        )
        .unwrap();

        let fixture = load_capsule_components(data_dir.path())
            .remove("fixture")
            .unwrap();
        assert_eq!(fixture.release_path.as_deref(), Some("current-platform"));
        assert_eq!(fixture.install_path.as_deref(), Some("bin/current"));
    }
}

#[derive(Serialize)]
pub(in crate::api::gateway) struct CapsuleCatalogResponse {
    pub(in crate::api::gateway) schema: String,
    pub(in crate::api::gateway) model_catalog_state: String,
    /// The apps of other publishers could not be read, so none stands here.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub(in crate::api::gateway) apps_unread: bool,
    pub(in crate::api::gateway) counts: CapsuleCatalogCounts,
    pub(in crate::api::gateway) capsules: Vec<CapsuleSummary>,
    pub(in crate::api::gateway) policy: CapsuleCatalogPolicy,
}

#[derive(Default, Serialize)]
pub(in crate::api::gateway) struct CapsuleCatalogCounts {
    pub(in crate::api::gateway) total: usize,
    pub(in crate::api::gateway) installed: usize,
    pub(in crate::api::gateway) launchable: usize,
    pub(in crate::api::gateway) interfaces: usize,
    pub(in crate::api::gateway) methods: usize,
    pub(in crate::api::gateway) apps: usize,
    pub(in crate::api::gateway) viewers: usize,
    pub(in crate::api::gateway) providers: usize,
    pub(in crate::api::gateway) content: usize,
    pub(in crate::api::gateway) shell: usize,
}

#[derive(Serialize)]
pub(in crate::api::gateway) struct CapsuleCatalogPolicy {
    pub(in crate::api::gateway) install_state: String,
    pub(in crate::api::gateway) install_note: String,
    pub(in crate::api::gateway) payment_state: String,
    pub(in crate::api::gateway) payment_note: String,
    pub(in crate::api::gateway) drm_state: String,
    pub(in crate::api::gateway) drm_note: String,
    /// Whether Home shows protected-content surfaces (Media, Protect and List).
    pub(in crate::api::gateway) protected_content: bool,
    /// Marketplace shows the numbered copies of a person only while this is on.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub(in crate::api::gateway) owned_copies: bool,
    /// What the installed release leaves out, so that no page leads there. Empty in the official one.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(in crate::api::gateway) left_out: Vec<String>,
}

#[derive(Serialize)]
pub(in crate::api::gateway) struct CapsuleSummary {
    pub(in crate::api::gateway) name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(in crate::api::gateway) model_content: Option<elastos_common::ModelContentMetadata>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(in crate::api::gateway) model_runtime: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(in crate::api::gateway) model_memory_fit:
        Option<elastos_common::host_memory::ModelMemoryFit>,
    /// What on this computer keeps a downloaded model from starting.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(in crate::api::gateway) model_start_blocked_by: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(in crate::api::gateway) publisher_did: Option<String>,
    /// The short form of the key that signed an app from another publisher.
    #[serde(skip_serializing_if = "Option::is_none")]
    publisher_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    publisher_approved: Option<bool>,
    #[serde(skip)]
    incompatible_interface: bool,
    /// Said of a maker who does not answer. Only with `lasting_goods`.
    #[serde(skip_serializing_if = "Option::is_none")]
    maker_note: Option<String>,
    /// Which installation of an app this is. A removal names it.
    #[serde(skip_serializing_if = "Option::is_none")]
    install_number: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(in crate::api::gateway) content_size_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(in crate::api::gateway) window_policy: Option<elastos_common::CapsuleWindowPolicy>,
    pub(in crate::api::gateway) version: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(in crate::api::gateway) active_cid: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(in crate::api::gateway) revoked: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    withdrawal_reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    update_pending: Option<bool>,
    pub(in crate::api::gateway) title: String,
    pub(in crate::api::gateway) description: String,
    pub(in crate::api::gateway) role: CapsuleRole,
    #[serde(rename = "type")]
    pub(in crate::api::gateway) capsule_type: CapsuleType,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(in crate::api::gateway) runtime_abi: Option<CapsuleRuntimeAbi>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(in crate::api::gateway) bus_contract: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(in crate::api::gateway) wit_world_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(in crate::api::gateway) wit_interfaces: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(in crate::api::gateway) execution: Option<CapsuleExecution>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(in crate::api::gateway) projections: Vec<CapsuleProjection>,
    pub(in crate::api::gateway) category: String,
    pub(in crate::api::gateway) state: String,
    pub(in crate::api::gateway) installed: bool,
    pub(in crate::api::gateway) launchable: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(in crate::api::gateway) launch_target: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(in crate::api::gateway) route: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(in crate::api::gateway) provides: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(in crate::api::gateway) requires: Vec<CapsuleRequirementSummary>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(in crate::api::gateway) capabilities: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(in crate::api::gateway) interfaces: Vec<CapsuleInterfaceDescriptor>,
    pub(in crate::api::gateway) projection: CapsuleProjectionSummary,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(in crate::api::gateway) viewer: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(in crate::api::gateway) viewer_title: Option<String>,
    /// Capsule asset routes for the icon this capsule declares, empty when it
    /// declares none. Resolved by the Runtime; the bytes stay with the capsule.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(in crate::api::gateway) icon: Vec<CapsuleIconVariant>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(in crate::api::gateway) accepted_content: Vec<CapsuleAcceptedContentSummary>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(in crate::api::gateway) cid: Option<String>,
    pub(in crate::api::gateway) cid_state: String,
    pub(in crate::api::gateway) signature_state: String,
    pub(in crate::api::gateway) trust_state: String,
    pub(in crate::api::gateway) payment_state: String,
    pub(in crate::api::gateway) drm_state: String,
    pub(in crate::api::gateway) source: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(in crate::api::gateway) install_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(in crate::api::gateway) release_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(in crate::api::gateway) repository: Option<String>,
}

#[derive(Clone, Serialize)]
pub(in crate::api::gateway) struct CapsuleAcceptedContentSummary {
    pub(in crate::api::gateway) name: String,
    pub(in crate::api::gateway) title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(in crate::api::gateway) description: Option<String>,
    pub(in crate::api::gateway) entrypoint: String,
}

#[derive(Serialize)]
pub(in crate::api::gateway) struct CapsuleProjectionSummary {
    pub(in crate::api::gateway) schema: String,
    pub(in crate::api::gateway) web: CapsuleProjectionSurface,
    pub(in crate::api::gateway) cli: CapsuleProjectionSurface,
    pub(in crate::api::gateway) facts: CapsuleProjectionSurface,
    pub(in crate::api::gateway) affordances: CapsuleProjectionSurface,
    pub(in crate::api::gateway) gates: CapsuleProjectionSurface,
    pub(in crate::api::gateway) audit_mirror: CapsuleProjectionSurface,
    pub(in crate::api::gateway) carrier: CapsuleProjectionSurface,
}

#[derive(Serialize)]
pub(in crate::api::gateway) struct CapsuleProjectionSurface {
    pub(in crate::api::gateway) state: String,
    pub(in crate::api::gateway) source: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(in crate::api::gateway) route: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(in crate::api::gateway) schemas: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(in crate::api::gateway) note: Option<String>,
}

#[derive(Serialize)]
pub(in crate::api::gateway) struct CapsuleRequirementSummary {
    pub(in crate::api::gateway) name: String,
    pub(in crate::api::gateway) kind: String,
}

#[derive(Serialize)]
pub(in crate::api::gateway) struct CapsuleInterfaceRegistryResponse {
    pub(in crate::api::gateway) schema: String,
    pub(in crate::api::gateway) counts: CapsuleInterfaceRegistryCounts,
    pub(in crate::api::gateway) interfaces: Vec<CapsuleInterfaceSummary>,
    pub(in crate::api::gateway) policy: CapsuleInterfaceRegistryPolicy,
}

#[derive(Default, Serialize)]
pub(in crate::api::gateway) struct CapsuleInterfaceRegistryCounts {
    pub(in crate::api::gateway) capsules: usize,
    pub(in crate::api::gateway) interfaces: usize,
    pub(in crate::api::gateway) methods: usize,
    pub(in crate::api::gateway) executable_methods: usize,
}

#[derive(Serialize)]
pub(in crate::api::gateway) struct CapsuleInterfaceSummary {
    pub(in crate::api::gateway) capsule: String,
    pub(in crate::api::gateway) capsule_version: String,
    pub(in crate::api::gateway) title: String,
    pub(in crate::api::gateway) role: CapsuleRole,
    #[serde(rename = "type")]
    pub(in crate::api::gateway) capsule_type: CapsuleType,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(in crate::api::gateway) runtime_abi: Option<CapsuleRuntimeAbi>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(in crate::api::gateway) bus_contract: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(in crate::api::gateway) wit_world_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(in crate::api::gateway) wit_interfaces: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(in crate::api::gateway) execution: Option<CapsuleExecution>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(in crate::api::gateway) projections: Vec<CapsuleProjection>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(in crate::api::gateway) cid: Option<String>,
    pub(in crate::api::gateway) trust_state: String,
    pub(in crate::api::gateway) interface: CapsuleInterfaceDescriptor,
    pub(in crate::api::gateway) bindings: Vec<bindings::CapsuleMethodBindingSummary>,
}

#[derive(Serialize)]
pub(in crate::api::gateway) struct CapsuleInterfaceRegistryPolicy {
    pub(in crate::api::gateway) descriptor_state: String,
    pub(in crate::api::gateway) descriptor_note: String,
    pub(in crate::api::gateway) invocation_state: String,
    pub(in crate::api::gateway) invocation_note: String,
}
