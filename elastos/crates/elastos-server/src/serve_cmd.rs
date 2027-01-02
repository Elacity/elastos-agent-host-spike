use elastos_server::enclave;
#[cfg(unix)]
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;

#[cfg(unix)]
use elastos_compute::ComputeProvider;
#[cfg(unix)]
use elastos_crosvm::{CrosvmConfig, CrosvmProvider};
#[cfg(unix)]
use elastos_runtime::capsule::check_entrypoint_file;
use elastos_runtime::{bootstrap, session};

#[rustfmt::skip]
fn refuse_bounded_v2(manifest: &elastos_common::CapsuleManifest) -> anyhow::Result<()> {
    if manifest.uses_bounded_bus() { anyhow::bail!(crate::runtime::BOUNDED_V2_REFUSAL); } Ok(())
}

pub async fn run_serve(
    addr: String,
    storage_path: PathBuf,
    capsule: Option<PathBuf>,
    cid: Option<String>,
) -> anyhow::Result<()> {
    let data_dir = crate::default_data_dir();
    let subordinate_host = crate::runtime_control::is_managed_child_root(&data_dir);
    if !subordinate_host {
        elastos_server::host_lock::authorize_host_process_start(&data_dir)?;
    }
    #[cfg(unix)]
    elastos_server::update_controller::refuse_standalone_on_managed_install(&data_dir)?;
    let expected_cid = cid
        .as_deref()
        .map(crate::requested_bundle_cid)
        .transpose()?;
    // Hold the macOS private copy before readiness, so the spawning parent can
    // return without unlinking the image this process is running.
    let _private_exec = elastos_server::host_lock::hold_running_exec_copy()?;
    crate::runtime_control::watch_gateway_owner()?;
    if subordinate_host {
        #[cfg(unix)]
        elastos_server::api::home_door::enter_from_home()?;
    }
    // The child owns only its own data root. Recover abandoned slots under
    // that root's host lock. The gateway still owns agent healing.
    let _host_guard = if subordinate_host {
        elastos_server::host_lock::acquire_host_process_lock(&data_dir, "serve", &addr)?
    } else {
        elastos_server::host_lock::start_host_for_agents(
            &data_dir,
            "serve",
            &addr,
            crate::localhost_file_migration::prepare_localhost_files,
        )?
    };
    if !subordinate_host {
        // This watch follows the signed install, even when the Runtime starts from a copy.
        // A route on the serve router may admit this process: the copy stays
        // for the process lifetime, and admission hashes those bytes.
        elastos_server::host_lock::spawn_installed_binary_supersession_watch(&data_dir, "serve");
    }
    // Drop the enclave guard before the host lock on every serve exit.
    enclave::capture_launch_host_trust(&data_dir);
    let enclaves = enclave::start_host_enclaves(&data_dir);
    #[cfg(all(
        test,
        not(elastos_unsupported_os_check),
        any(target_arch = "x86_64", target_arch = "aarch64"),
        any(target_os = "linux", target_os = "macos")
    ))]
    let _proof = crate::host_shutdown::activate(enclaves.as_ref(), &data_dir);
    let result: anyhow::Result<()> = async {
        #[cfg(all(
            test,
            not(elastos_unsupported_os_check),
            any(target_arch = "x86_64", target_arch = "aarch64"),
            any(target_os = "linux", target_os = "macos")
        ))]
        if std::env::var_os("ELASTOS_ENCLAVE_REPORT").is_some() {
            return tests::serve_until_host_stop().await;
        }
        let (_runtime_config, is_first_run) = bootstrap::RuntimeConfig::load(&data_dir);
        if is_first_run {
            crate::print_first_run_welcome(&data_dir);
        }

        tell_error!(
            "cli.elastos_runtime_v_elastos_version_starting_on",
            elastos_version = crate::ELASTOS_VERSION,
            addr = addr
        );
        tracing::info!(
            "Starting ElastOS Runtime server v{} on {}",
            crate::ELASTOS_VERSION,
            addr
        );

        let runtime = if cid.is_some() || capsule.is_some() {
            crate::create_folder_runtime(&storage_path).await?
        } else {
            crate::create_runtime(&storage_path).await?
        };

        if let Some(host) = &enclaves {
            let _ = runtime.enclaves.set(host.manager.clone());
        }
        let capsule_dir = if let Some(ref cid_str) = cid {
            tracing::info!("Loading capsule from CID: {}", cid_str);
            let content_registry = crate::get_content_registry().await?;
            Some(
                elastos_server::content::prepare_capsule_from_content_provider(
                    &content_registry,
                    cid_str,
                )
                .await?,
            )
        } else {
            capsule.clone()
        };

        if let Some(capsule_dir) = capsule_dir {
            let web_cid = {
                let admission = runtime
                    .admit_folder_with_signer(&capsule_dir, expected_cid.as_ref())
                    .await?;
                let manifest_data = admission.manifest();
                let manifest = elastos_server::bundle_admission::ordinary_manifest(manifest_data)?;
                manifest
                    .validate()
                    .map_err(|e| anyhow::anyhow!(say!("cli.invalid_manifest_value"), value = e))?;

                if matches!(
                    manifest.execution_type(),
                    elastos_common::CapsuleType::WebProjection
                        | elastos_common::CapsuleType::NativeProvider
                        | elastos_common::CapsuleType::NativeHost
                ) {
                    anyhow::bail!(say!("cli.web_projections_and_native_helpers_use_their"));
                }

                #[cfg(windows)]
                if manifest.capsule_type == elastos_common::CapsuleType::MicroVM {
                    return Err(elastos_server::supervisor::MicroVmUnavailable.into());
                }

                #[cfg(unix)]
                if manifest.capsule_type == elastos_common::CapsuleType::MicroVM {
                    tracing::info!("Launching MicroVM capsule: {}", manifest.name);
                    let manifest_data = manifest_data.to_vec();
                    let admitted_cid = admission.cid().to_owned();

                    let vm_provider = CrosvmProvider::new(
                        CrosvmConfig::default(),
                        elastos_server::setup::verify_guest_kernel,
                    )
                    .map_err(|e| {
                        anyhow::anyhow!(
                            say!("cli.failed_to_create_crosvm_provider_value"),
                            value = e
                        )
                    })?;
                    vm_provider.init().await.map_err(|e| {
                        anyhow::anyhow!(say!("cli.failed_to_init_crosvm_provider_value"), value = e)
                    })?;

                    let infra = crate::setup_server_infrastructure(&runtime).await?;
                    let shutdown_registry = infra.provider_registry.clone();
                    let runtime = Arc::new(runtime);
                    let provider_updates = (!subordinate_host).then(|| {
                        elastos_server::provider_install::watch_updates(
                            &runtime,
                            &infra.provider_registry,
                            &data_dir,
                        )
                    });
                    let session_runtime = Arc::clone(&runtime);
                    let result = async move {
                        let mut collaboration_service = infra.collaboration_service;
                        let mut carrier_service = infra.carrier_service;
                        let audit_log = infra.audit_log.clone();
                        let session_registry = infra.session_registry.clone();
                        let capability_manager = infra.capability_manager.clone();
                        let pending_store = infra.pending_store.clone();
                        let tls_config = infra.tls_config;

                        let handle = load_serve_microvm(
                            &session_runtime,
                            &vm_provider,
                            &capsule_dir,
                            manifest.clone(),
                            &manifest_data,
                            expected_cid.as_ref(),
                            Some(&admitted_cid),
                        )
                        .await?;

                        if let Some(vm_id) = vm_provider.get_vm_id(&handle.id).await {
                            let vm_session =
                                create_initial_vm_session(&session_registry, &vm_id).await;

                            let needs_tap = manifest.permissions.guest_network;
                            if needs_tap {
                                let network = elastos_crosvm::NetworkConfig::new(&vm_id);
                                vm_provider
                                    .set_network_for_vm(&handle.id, network.clone())
                                    .await
                                    .map_err(|e| {
                                        anyhow::anyhow!(
                                            say!("cli.failed_to_configure_guest_network_value"),
                                            value = e
                                        )
                                    })?;
                            }

                            if needs_tap {
                                let api_port = addr
                                    .rsplit(':')
                                    .next()
                                    .and_then(|p| p.parse::<u16>().ok())
                                    .ok_or_else(|| {
                                        anyhow::anyhow!(
                                            say!("cli.invalid_serve_address_addr"),
                                            addr = addr
                                        )
                                    })?;
                                let net = vm_provider
                                    .get_network_for_vm(&handle.id)
                                    .await
                                    .ok_or_else(|| anyhow::anyhow!("network not configured"))?;
                                let api_addr = format!("http://{}:{}", net.host_ip, api_port);
                                vm_provider
                                    .set_session_for_vm(&handle.id, &vm_session.token, &api_addr)
                                    .await
                                    .map_err(|e| {
                                        anyhow::anyhow!(
                                            say!("cli.failed_to_set_session_value"),
                                            value = e
                                        )
                                    })?;
                            } else {
                                vm_provider
                                    .append_boot_args_for_vm(
                                        &handle.id,
                                        &format!("elastos.token={}", vm_session.token),
                                    )
                                    .await
                                    .map_err(|e| {
                                        anyhow::anyhow!(
                                            say!("cli.failed_to_set_token_value"),
                                            value = e
                                        )
                                    })?;
                            }

                            tracing::info!("Created session for VM {}: tap={}", vm_id, needs_tap,);
                        }

                        vm_provider.start(&handle).await.map_err(|e| {
                            anyhow::anyhow!(say!("cli.failed_to_start_vm_value"), value = e)
                        })?;

                        let vm_port = handle
                            .manifest
                            .microvm
                            .as_ref()
                            .and_then(|m| m.http_port)
                            .unwrap_or(4100);

                        let runtime_arc = session_runtime;
                        let capsule_info = elastos_server::runtime::RunningCapsuleInfo {
                            bundle_cid: None,
                            id: handle.id.0.clone(),
                            name: handle.manifest.name.clone(),
                            status: "running".to_string(),
                            capsule_type: handle.manifest.capsule_type.clone(),
                            handle: Some(handle.clone()),
                            session_id: handle.id.0.clone(),
                            principal: None,
                            cause: None,
                            authority_settled: false,
                            wipe_failed: false,
                            ended_at: None,
                        };
                        runtime_arc.register_capsule(capsule_info).await;

                        if tls_config.is_some() {
                            tracing::warn!(
                                "TLS proxy not available on the current VM path. Using plain HTTP."
                            );
                        }

                        let scheme = if tls_config.is_some() {
                            "https"
                        } else {
                            "http"
                        };
                        tell!(
                            "cli.microvm_capsule_name_started",
                            name = handle.manifest.name
                        );
                        tell!("cli.api_server_scheme_addr", scheme = scheme, addr = addr);
                        tell!(
                            "cli.vm_service_scheme_localhost_vm_port",
                            scheme = scheme,
                            vm_port = vm_port
                        );
                        tell!("cli.session_configured_capsule_mode");
                        tell!("cli.press_ctrl_c_to_stop_2");

                        let api_bind_addr = if addr.starts_with("127.0.0.1:") {
                            addr.replacen("127.0.0.1", "0.0.0.0", 1)
                        } else if addr.starts_with("localhost:") {
                            addr.replacen("localhost", "0.0.0.0", 1)
                        } else {
                            addr.clone()
                        };
                        tracing::info!("API server will bind to {}", api_bind_addr);

                        let provider_registry = infra.provider_registry;
                        let namespace_store = infra.namespace_store;
                        let identity_state = infra.identity_state;
                        let capability_store = infra.capability_store;
                        let host_helpers = infra.host_helpers;

                        let local_apps_dir = data_dir.clone();
                        let api_handle = tokio::spawn({
                            let runtime = runtime_arc.clone();
                            let session_registry = session_registry.clone();
                            let capability_manager = capability_manager.clone();
                            let pending_store = pending_store.clone();
                            async move {
                                if let Err(e) =
                                    elastos_server::api::server::start_server_with_sessions(
                                        elastos_server::api::server::ServerConfig {
                                            runtime,
                                            session_registry,
                                            capability_manager,
                                            capability_store,
                                            pending_store,
                                            namespace_store: Some(namespace_store),
                                            provider_registry: Some(provider_registry),
                                            audit_log: Some(audit_log),
                                            identity_state,
                                            docs_dir: std::env::current_dir().ok().and_then(|d| {
                                                let docs = d.join("..");
                                                if docs.join("ROADMAP.md").exists() {
                                                    Some(docs)
                                                } else {
                                                    None
                                                }
                                            }),
                                            addr: api_bind_addr,
                                            capsule_dir: None,
                                            data_dir: None,
                                            local_apps_dir: Some(local_apps_dir),
                                            tls_config,
                                            supervisor: None,
                                            ready_tx: None,
                                            attach_secret: None,
                                            host_helpers,
                                            agents_only: false,
                                            listener: None,
                                        },
                                    )
                                    .await
                                {
                                    tracing::error!("API server error: {}", e);
                                }
                            }
                        });

                        elastos_server::api::server::host_stop_signal()?.await;
                        println!("\nStopping...");
                        api_handle.abort();
                        runtime_arc.unregister_capsule(&handle.id.0).await;
                        if let Err(e) = vm_provider.stop(&handle).await {
                            tracing::warn!("Error stopping VM: {}", e);
                        }
                        if let Some(service) = collaboration_service.as_mut() {
                            service.shutdown().await?;
                        }
                        if let Some(service) = carrier_service.as_mut() {
                            service.shutdown().await?;
                        }
                        Ok(())
                    }
                    .await;
                    if let Some(provider_updates) = provider_updates {
                        provider_updates.shutdown().await;
                    }
                    elastos_server::provider_install::shutdown_approved_providers(
                        &runtime,
                        &shutdown_registry,
                    )
                    .await;
                    if result.is_ok() {
                        tell!("cli.microvm_stopped");
                    }
                    return result;
                }

                if manifest.capsule_type == elastos_common::CapsuleType::Wasm {
                    refuse_bounded_v2(&manifest)?;
                    let infra = crate::setup_server_infrastructure(&runtime).await?;
                    let mut collaboration_service = infra.collaboration_service;
                    let mut carrier_service = infra.carrier_service;
                    runtime
                        .set_provider_registry(
                            infra.provider_registry.clone(),
                            infra.capability_manager.clone(),
                            infra.pending_store.clone(),
                            data_dir.clone(),
                        )
                        .await;

                    eprintln!(
                        "[serve] WASM capsule '{}' with resource bridge active",
                        manifest.name
                    );

                    let run_result = runtime
                        .run_admitted_wasm_folder(&capsule_dir, &admission)
                        .await;
                    elastos_server::provider_install::shutdown_approved_providers(
                        &runtime,
                        &infra.provider_registry,
                    )
                    .await;
                    if let Some(service) = collaboration_service.as_mut() {
                        service.shutdown().await?;
                    }
                    if let Some(service) = carrier_service.as_mut() {
                        service.shutdown().await?;
                    }
                    let handle = run_result.map_err(|e| {
                        anyhow::anyhow!(say!("cli.wasm_capsule_failed_value"), value = e)
                    })?;

                    eprintln!("[serve] WASM capsule '{}' exited", handle.manifest.name);
                    return Ok(());
                }
                admission.cid().to_owned()
            };

            tracing::info!("Serving web capsule from: {}", capsule_dir.display());
            let folders =
                crate::admitted_web_folders(&runtime, &capsule_dir, expected_cid.as_ref()).await?;
            anyhow::ensure!(
                folders.root_cid == web_cid,
                "bundle_cid_mismatch: web folder changed after admission"
            );
            return crate::serve_web_capsule(runtime, folders, &addr, false).await;
        }

        elastos_server::speed::start_step("own files");
        let setup = crate::setup_server_infrastructure(&runtime);
        let Some(infra) = elastos_server::stop_request::setup_or_stop(setup).await? else {
            return Ok(());
        };
        #[cfg(unix)]
        elastos_server::built_webspaces::open_for_apps(&infra.provider_registry).await;
        let collaboration_context = infra.collaboration_context.clone();
        let mut collaboration_service = infra.collaboration_service;
        let mut carrier_service = infra.carrier_service;
        runtime
            .set_provider_registry(
                infra.provider_registry.clone(),
                infra.capability_manager.clone(),
                infra.pending_store.clone(),
                data_dir.clone(),
            )
            .await;

        let runtime = Arc::new(runtime);
        let provider_runtime = Arc::clone(&runtime);
        let shutdown_registry = infra.provider_registry.clone();
        let docs_dir = std::env::current_dir().ok().and_then(|d| {
            let docs = d.join("..");
            if docs.join("ROADMAP.md").exists() {
                Some(docs)
            } else {
                None
            }
        });

        let shell_session = infra
            .session_registry
            .create_session(session::SessionType::Shell, None)
            .await;
        let _app_session = infra
            .session_registry
            .create_session(session::SessionType::Capsule, None)
            .await;

        tell!("cli.elastos_runtime");
        tell!(
            "cli.capsule_localhost_provider_provider_cid",
            provider_cid = infra.provider_cid
        );
        tell!("cli.api_http_addr", addr = addr);
        // A piped stdout is block-buffered. Bind first; apply() prints the health
        // or refusal line when the file check finishes.
        let _ = std::io::Write::flush(&mut std::io::stdout());

        let components_path = data_dir.join("components.json");
        let sup = if components_path.exists() {
            let components_data = tokio::fs::read_to_string(&components_path).await?;
            if let Ok(registry) =
                serde_json::from_str::<elastos_server::setup::ComponentsManifest>(&components_data)
            {
                let mut s = elastos_server::supervisor::Supervisor::new(data_dir.clone(), registry);
                s.set_session(
                    shell_session.token.clone(),
                    addr.clone(),
                    infra.session_registry.clone(),
                );
                s.set_provider_registry(infra.provider_registry.clone());
                if let Some(port) = collaboration_context.chat_product_port.clone() {
                    s.set_collaboration_chat_product_port(port);
                }
                if let Some(port) = collaboration_context.presence_product_port.clone() {
                    s.set_collaboration_presence_product_port(port);
                }
                if let Some(endpoint) = collaboration_context.carrier_endpoint.clone() {
                    s.set_carrier_endpoint(endpoint);
                }
                if let Some(service) = collaboration_context.discovery_service.clone() {
                    s.set_collaboration_discovery_service(service);
                }
                s.set_capability_manager(infra.capability_manager.clone());
                s.set_pending_store(infra.pending_store.clone());
                s.set_host_state(Some(runtime.host_state()));
                Some(Arc::new(s))
            } else {
                None
            }
        } else {
            None
        };

        let mut attach_secret = {
            let mut buf = zeroize::Zeroizing::new([0u8; 32]);
            getrandom::getrandom(&mut *buf).expect("getrandom failed");
            zeroize::Zeroizing::new(hex::encode(buf.as_slice()))
        };
        let runtime_kind = std::env::var("ELASTOS_RUNTIME_KIND")
            .ok()
            .filter(|value| !value.trim().is_empty())
            .unwrap_or_else(|| crate::runtime_control::RUNTIME_KIND_OPERATOR.to_string());
        let binary_sha256 = current_binary_sha256()?;
        if let Ok(expected) = std::env::var("ELASTOS_RUNTIME_BINARY_SHA256") {
            anyhow::ensure!(
                expected.trim().is_empty() || expected == binary_sha256,
                say!("cli.running_runtime_digest_differs_from_the")
            );
        }
        let policy_sha256 = std::env::var("ELASTOS_RUNTIME_POLICY_SHA256").unwrap_or_default();
        let dependency_sha256 =
            std::env::var("ELASTOS_RUNTIME_DEPENDENCY_SHA256").unwrap_or_default();
        let coords = crate::runtime_control::RuntimeCoords {
            api_url: format!(
                "http://127.0.0.1:{}",
                addr.rsplit(':').next().unwrap_or("3000")
            ),
            attach_secret: attach_secret.to_string(),
            pid: std::process::id(),
            runtime_kind: runtime_kind.clone(),
            binary_sha256,
            policy_sha256,
            dependency_sha256,
            generation: std::env::var("ELASTOS_UPDATE_GENERATION").unwrap_or_default(),
            process_start: String::new(),
            home_url: String::new(),
        };
        let coords_path = crate::runtime_control::runtime_coord_path(&data_dir);
        if let Err(e) = crate::runtime_control::write_runtime_coords(&coords_path, &coords) {
            eprintln!("[serve] Warning: failed to write runtime coords: {}", e);
        } else if runtime_kind == crate::runtime_control::RUNTIME_KIND_MANAGED_CHAT {
            eprintln!("[serve] Managed chat runtime ready");
        } else {
            eprintln!("[serve] Attach commands (elastos run, elastos capsule) ready");
        }
        elastos_server::speed::started(say!("cli.the_app_runtime"));

        {
            let registry = infra.session_registry.clone();
            tokio::spawn(async move {
                let mut interval = tokio::time::interval(std::time::Duration::from_secs(60));
                loop {
                    interval.tick().await;
                    let removed = registry.cleanup_stale_sessions(600).await;
                    if removed > 0 {
                        tracing::debug!("Cleaned up {} idle attach sessions", removed);
                    }
                }
            });
        }

        let provider_updates = (!subordinate_host).then(|| {
            elastos_server::provider_install::watch_updates(
                &provider_runtime,
                &shutdown_registry,
                &data_dir,
            )
        });
        let server_result = elastos_server::api::server::start_server_with_sessions(
            elastos_server::api::server::ServerConfig {
                runtime,
                session_registry: infra.session_registry,
                capability_manager: infra.capability_manager,
                capability_store: infra.capability_store,
                pending_store: infra.pending_store,
                namespace_store: Some(infra.namespace_store),
                provider_registry: Some(infra.provider_registry),
                audit_log: Some(infra.audit_log),
                identity_state: infra.identity_state,
                docs_dir,
                addr,
                capsule_dir: None,
                data_dir: Some(data_dir.clone()),
                local_apps_dir: Some(data_dir.clone()),
                tls_config: None,
                supervisor: sup,
                ready_tx: None,
                attach_secret: Some(std::mem::take(&mut *attach_secret)),
                host_helpers: infra.host_helpers,
                agents_only: false,
                listener: None,
            },
        )
        .await;
        if let Some(provider_updates) = provider_updates {
            provider_updates.shutdown().await;
        }
        elastos_server::provider_install::shutdown_approved_providers(
            &provider_runtime,
            &shutdown_registry,
        )
        .await;
        drop(shutdown_registry);
        drop(provider_runtime);
        let collaboration_shutdown = async {
            if let Some(service) = collaboration_service.as_mut() {
                service.shutdown().await?;
            }
            if let Some(service) = carrier_service.as_mut() {
                service.shutdown().await?;
            }
            Ok::<(), anyhow::Error>(())
        }
        .await;
        server_result?;
        collaboration_shutdown?;

        Ok(())
    }
    .await;
    enclave::shutdown_host_enclaves(enclaves.as_ref());
    result
}

/// The first VM gets a Capsule session just like every supervised guest.
#[cfg(any(unix, test))]
async fn create_initial_vm_session(
    registry: &session::SessionRegistry,
    vm_id: &str,
) -> session::Session {
    registry
        .create_session(session::SessionType::Capsule, Some(vm_id.to_string()))
        .await
}

/// A MicroVM capsule given to `elastos serve` passes the contained, regular
/// entrypoint check and the Runtime's full folder admission before compute
/// loads it. The admitted manifest must match the dispatch manifest.
#[cfg(unix)]
async fn load_serve_microvm(
    runtime: &elastos_server::runtime::Runtime,
    provider: &dyn ComputeProvider,
    capsule_dir: &Path,
    manifest: elastos_common::CapsuleManifest,
    manifest_bytes: &[u8],
    expected_cid: Option<&elastos_bundle_identity::LabCid>,
    admitted_cid: Option<&str>,
) -> anyhow::Result<elastos_compute::CapsuleHandle> {
    check_entrypoint_file(capsule_dir, &manifest.entrypoint).await?;
    let files = elastos_crosvm::BootFiles::of_folder(capsule_dir, Some(&manifest)).await;
    let checked = runtime
        .admit_folder_with_signer(capsule_dir, expected_cid)
        .await?;
    anyhow::ensure!(
        admitted_cid.is_none_or(|cid| checked.cid() == cid) && checked.manifest() == manifest_bytes,
        "bundle_cid_mismatch: MicroVM manifest changed before load"
    );
    let loaded = async {
        let machine = provider.load(capsule_dir, manifest).await?;
        files.admit(provider, machine).await
    };
    loaded
        .await
        .map_err(|e| anyhow::anyhow!(say!("cli.failed_to_load_capsule_value"), value = e))
}

fn current_binary_sha256() -> anyhow::Result<String> {
    Ok(elastos_server::running_executable::RunningExecutable::current()?.sha256)
}

#[cfg(test)]
mod tests {
    use super::*;

    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use axum::{middleware as axum_middleware, routing::post, Router};
    use elastos_runtime::primitives::audit::AuditLog;
    use elastos_server::api::middleware::{auth_middleware, shell_only_middleware, ApiState};
    use tower::ServiceExt;

    const VM_MANIFEST: &str = include_str!("../../../capsules/localhost-provider/capsule.json");

    #[cfg(unix)]
    #[tokio::test]
    async fn gateway_entry_serve_refuses_managed_root() {
        use elastos_common::test_process::TestCommand as _;
        // run_serve reads this process's data directory. The child half proves
        // the refusal; a suite run must not mark the real home.
        if std::env::var_os("SERVE_MANAGED_ROOT_FIXTURE").is_some() {
            gateway_entry_serve_managed_root().await;
            return;
        }
        let home = tempfile::tempdir().unwrap();
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "serve_cmd::tests::gateway_entry_serve_refuses_managed_root",
                "--nocapture",
            ])
            .env("HOME", home.path())
            .env("XDG_DATA_HOME", home.path())
            .env("SERVE_MANAGED_ROOT_FIXTURE", "1")
            .test_output()
            .unwrap();
        let reported = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            output.status.success() && reported.contains("1 passed"),
            "{reported}"
        );
    }

    #[cfg(unix)]
    async fn gateway_entry_serve_managed_root() {
        let data = crate::default_data_dir();
        assert!(data.starts_with(PathBuf::from(std::env::var_os("HOME").unwrap())));
        std::fs::create_dir_all(data.join("managed-install")).unwrap();
        let key = data.join("identity/device.key");
        for existing in [false, true] {
            let before = existing.then(|| {
                let secret = elastos_identity::load_or_create_device_key(&data).unwrap();
                (
                    std::fs::read(&key).unwrap(),
                    elastos_identity::derive_did(&secret).1,
                )
            });
            let error = run_serve("invalid".into(), data.join("storage"), None, None)
                .await
                .unwrap_err();
            assert!(
                error.to_string().contains("separate data root"),
                "{error:#}"
            );
            if let Some((bytes, did)) = before {
                assert_eq!(std::fs::read(&key).unwrap(), bytes);
                let secret = elastos_identity::load_or_create_device_key(&data).unwrap();
                assert_eq!(elastos_identity::derive_did(&secret).1, did);
            } else {
                assert!(!key.exists());
            }
        }
    }

    #[cfg(unix)]
    struct LoadMustNotRun;

    #[cfg(unix)]
    #[async_trait::async_trait]
    impl ComputeProvider for LoadMustNotRun {
        fn supports(&self, _capsule_type: &elastos_common::CapsuleType) -> bool {
            true
        }

        async fn load(
            &self,
            _path: &Path,
            _manifest: elastos_common::CapsuleManifest,
        ) -> elastos_common::Result<elastos_compute::CapsuleHandle> {
            panic!("compute load ran before entrypoint refusal")
        }

        async fn start(
            &self,
            _handle: &elastos_compute::CapsuleHandle,
        ) -> elastos_common::Result<()> {
            unreachable!()
        }

        async fn stop(
            &self,
            _handle: &elastos_compute::CapsuleHandle,
        ) -> elastos_common::Result<()> {
            unreachable!()
        }

        async fn status(
            &self,
            _handle: &elastos_compute::CapsuleHandle,
        ) -> elastos_common::Result<elastos_common::CapsuleStatus> {
            unreachable!()
        }

        async fn info(
            &self,
            _handle: &elastos_compute::CapsuleHandle,
        ) -> elastos_common::Result<elastos_compute::CapsuleInfo> {
            unreachable!()
        }
    }

    #[cfg(unix)]
    #[derive(Default)]
    struct LoadCounter(std::sync::atomic::AtomicUsize);

    #[cfg(unix)]
    #[async_trait::async_trait]
    impl ComputeProvider for LoadCounter {
        async fn load(
            &self,
            _: &std::path::Path,
            manifest: elastos_common::CapsuleManifest,
        ) -> elastos_common::Result<elastos_compute::CapsuleHandle> {
            self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(elastos_compute::CapsuleHandle {
                id: elastos_common::CapsuleId::new("serve-test"),
                manifest,
                args: vec![],
            })
        }
        async fn start(&self, _: &elastos_compute::CapsuleHandle) -> elastos_common::Result<()> {
            unreachable!()
        }
        async fn stop(&self, _: &elastos_compute::CapsuleHandle) -> elastos_common::Result<()> {
            unreachable!()
        }
        async fn status(
            &self,
            _: &elastos_compute::CapsuleHandle,
        ) -> elastos_common::Result<elastos_common::CapsuleStatus> {
            unreachable!()
        }
        async fn info(
            &self,
            _: &elastos_compute::CapsuleHandle,
        ) -> elastos_common::Result<elastos_compute::CapsuleInfo> {
            unreachable!()
        }
        fn supports(&self, _: &elastos_common::CapsuleType) -> bool {
            true
        }
    }

    // The unsupported-OS CI job selects the os_refusal tests in this binary.
    #[cfg(any(not(unix), elastos_unsupported_os_check))]
    #[tokio::test]
    async fn signed_folder_admission_has_an_os_refusal() {
        let temp = tempfile::tempdir().unwrap();
        let storage = Arc::new(
            elastos_storage::providers::LocalFSProvider::new(temp.path().join("storage"))
                .await
                .unwrap(),
        );
        let runtime =
            elastos_server::runtime::Runtime::with_providers_and_component(storage, vec![], None);
        let error = runtime.admit_folder(temp.path(), None).await.unwrap_err();
        assert!(
            error.to_string().contains("bundle_platform_unsupported"),
            "{error}"
        );
    }

    #[tokio::test]
    async fn serve_rejects_unverifiable_cid_before_host_start() {
        let temp = tempfile::tempdir().unwrap();
        let storage = temp.path().join("storage");
        let error = run_serve(
            "127.0.0.1:0".into(),
            storage.clone(),
            None,
            Some("QmYwAPJzv5CZsnAzt8auVZRnGawJ2tPdQZysTmvyM5KqgA".into()),
        )
        .await
        .unwrap_err();
        assert!(error.to_string().contains("bundle_cid_invalid"), "{error}");
        assert!(!storage.exists());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn serve_dev_wasm_refuses_changes_to_the_admitted_entrypoint() {
        let temp = tempfile::tempdir().unwrap();
        let store = temp.path();
        let capsule = store.join("capsule");
        std::fs::create_dir(&capsule).unwrap();
        std::fs::write(
            capsule.join("capsule.json"),
            br#"{
            "schema":"elastos.capsule/v1","version":"0.1.0","name":"serve-wasm-test",
            "role":"app","type":"wasm","runtime_abi":"elastos.component/v1","entrypoint":"app.wasm",
            "execution":"component","bus_contract":"elastos:bus@v1",
            "wit_world_sha256":"7a026e0a641c8c04214576dc85a677e0b52c9f02866d231119f9a3ba609d49e2"
        }"#,
        )
        .unwrap();
        let entrypoint = capsule.join("app.wasm");
        std::fs::write(&entrypoint, b"original fixture bytes").unwrap();
        let key = ed25519_dalek::SigningKey::from_bytes(&[29; 32]);
        let cid = crate::tests::sign_folder(store, &capsule, &key);
        let storage = Arc::new(
            elastos_storage::providers::LocalFSProvider::new(store.join("storage"))
                .await
                .unwrap(),
        );
        let runtime =
            elastos_server::runtime::Runtime::new(storage, Arc::new(LoadCounter::default()));
        runtime
            .configure_capsule_admission(
                store,
                &[hex::encode(key.verifying_key().to_bytes())],
                true,
            )
            .await
            .unwrap();
        let admission = runtime
            .admit_folder_with_signer(&capsule, Some(&cid))
            .await
            .unwrap();

        std::fs::write(&entrypoint, b"changed fixture bytes").unwrap();
        let error = runtime
            .run_admitted_wasm_folder(&capsule, &admission)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("bundle_cid_mismatch"), "{error}");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn serve_microvm_checks_admission() {
        let temp = tempfile::tempdir().unwrap();
        let store = temp.path();
        let capsule = store.join("capsule");
        std::fs::create_dir(&capsule).unwrap();
        let storage = Arc::new(
            elastos_storage::providers::LocalFSProvider::new(store.join("storage"))
                .await
                .unwrap(),
        );
        let provider = Arc::new(LoadCounter::default());
        let runtime = elastos_server::runtime::Runtime::new(storage, provider.clone());
        let key = ed25519_dalek::SigningKey::from_bytes(&[29; 32]);
        runtime
            .configure_capsule_admission(
                store,
                &[hex::encode(key.verifying_key().to_bytes())],
                false,
            )
            .await
            .unwrap();
        let mut value = serde_json::json!({
            "schema":"elastos.capsule/v1", "version":"0.1.0", "name":"serve-test",
            "role":"app", "type":"microvm", "entrypoint":"rootfs.ext4"
        });
        let manifest_file = capsule.join("capsule.json");
        let image = capsule.join("rootfs.ext4");
        std::fs::write(&image, b"a").unwrap();
        let mut cid = None;
        for (step, expected) in [
            (0, "bundle_walk_no_manifest"),
            (1, "bundle_unsigned"),
            (2, "bundle_signature_not_accepted"),
            (3, "bundle_cid_mismatch"),
            (4, "bundle_requirement_unpinned"),
        ] {
            if step == 4 {
                value["requires"] = serde_json::json!([{"name":"dep","kind":"capsule"}]);
            }
            let bytes = serde_json::to_vec(&value).unwrap();
            if step > 0 {
                std::fs::write(&manifest_file, &bytes).unwrap();
            }
            match step {
                2 => {
                    crate::tests::sign_folder(
                        store,
                        &capsule,
                        &ed25519_dalek::SigningKey::from_bytes(&[9; 32]),
                    );
                }
                3 => {
                    cid = Some(crate::tests::sign_folder(store, &capsule, &key));
                    std::fs::write(&image, b"b").unwrap();
                }
                4 => {
                    crate::tests::sign_folder(store, &capsule, &key);
                    cid = None;
                }
                _ => {}
            }
            let manifest = serde_json::from_slice(&bytes).unwrap();
            let error = load_serve_microvm(
                &runtime,
                provider.as_ref(),
                &capsule,
                manifest,
                &bytes,
                cid.as_ref(),
                None,
            )
            .await
            .unwrap_err();
            assert!(error.to_string().contains(expected), "{step}: {error}");
            assert_eq!(provider.0.load(std::sync::atomic::Ordering::SeqCst), 0);
        }
        value.as_object_mut().unwrap().remove("requires");
        let bytes = serde_json::to_vec(&value).unwrap();
        std::fs::write(&manifest_file, &bytes).unwrap();
        let cid = crate::tests::sign_folder(store, &capsule, &key);
        load_serve_microvm(
            &runtime,
            provider.as_ref(),
            &capsule,
            serde_json::from_slice(&bytes).unwrap(),
            &bytes,
            Some(&cid),
            None,
        )
        .await
        .unwrap();
        assert_eq!(provider.0.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    /// Compute whose load finds the image changed since it was checked.
    #[cfg(unix)]
    #[derive(Default)]
    struct ChangedAtLoad(LoadCounter, std::sync::atomic::AtomicUsize);

    #[cfg(unix)]
    #[async_trait::async_trait]
    impl ComputeProvider for ChangedAtLoad {
        async fn load(
            &self,
            path: &std::path::Path,
            manifest: elastos_common::CapsuleManifest,
        ) -> elastos_common::Result<elastos_compute::CapsuleHandle> {
            std::fs::write(path.join("rootfs.ext4"), b"b")?;
            self.0.load(path, manifest).await
        }
        async fn start(&self, _: &elastos_compute::CapsuleHandle) -> elastos_common::Result<()> {
            unreachable!()
        }
        async fn stop(&self, _: &elastos_compute::CapsuleHandle) -> elastos_common::Result<()> {
            self.1.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(())
        }
        async fn status(
            &self,
            _: &elastos_compute::CapsuleHandle,
        ) -> elastos_common::Result<elastos_common::CapsuleStatus> {
            unreachable!()
        }
        async fn info(
            &self,
            _: &elastos_compute::CapsuleHandle,
        ) -> elastos_common::Result<elastos_compute::CapsuleInfo> {
            unreachable!()
        }
        fn supports(&self, _: &elastos_common::CapsuleType) -> bool {
            true
        }
    }

    /// Both ways to a machine through compute: `serve`, and the start of a
    /// folder by the Runtime.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_machine_keeps_only_the_image_that_was_checked() {
        let temp = tempfile::tempdir().unwrap();
        let store = temp.path();
        let capsule = store.join("capsule");
        std::fs::create_dir(&capsule).unwrap();
        let storage = Arc::new(
            elastos_storage::providers::LocalFSProvider::new(store.join("storage"))
                .await
                .unwrap(),
        );
        let provider = Arc::new(ChangedAtLoad::default());
        let runtime = elastos_server::runtime::Runtime::new(storage, provider.clone());
        let key = ed25519_dalek::SigningKey::from_bytes(&[29; 32]);
        let keys = [hex::encode(key.verifying_key().to_bytes())];
        runtime
            .configure_capsule_admission(store, &keys, false)
            .await
            .unwrap();
        let bytes = serde_json::to_vec(&serde_json::json!({
            "schema":"elastos.capsule/v1", "version":"0.1.0", "name":"serve-test",
            "role":"app", "type":"microvm", "entrypoint":"rootfs.ext4"
        }))
        .unwrap();
        std::fs::write(capsule.join("capsule.json"), &bytes).unwrap();
        for (turn, by_runtime) in [(1, false), (2, true)] {
            std::fs::write(capsule.join("rootfs.ext4"), b"a").unwrap();
            let cid = crate::tests::sign_folder(store, &capsule, &key);
            let error = if by_runtime {
                let started = runtime
                    .run_signed_folder(&capsule, Vec::new(), Some(&cid))
                    .await;
                format!("{:#}", started.map(drop).unwrap_err())
            } else {
                let manifest = serde_json::from_slice(&bytes).unwrap();
                let compute = provider.as_ref();
                load_serve_microvm(
                    &runtime,
                    compute,
                    &capsule,
                    manifest,
                    &bytes,
                    Some(&cid),
                    None,
                )
                .await
                .unwrap_err()
                .to_string()
            };
            assert!(error.contains("rootfs.ext4 changed while"), "{error}");
            let count =
                |n: &std::sync::atomic::AtomicUsize| n.load(std::sync::atomic::Ordering::SeqCst);
            assert_eq!((count(&provider.0 .0), count(&provider.1)), (turn, turn));
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn serve_microvm_refuses_outside_entrypoint_before_compute_load() {
        let dir = tempfile::tempdir().unwrap();
        let capsule = dir.path().join("capsule");
        std::fs::create_dir(&capsule).unwrap();
        let outside = dir.path().join("outside.ext4");
        std::fs::write(&outside, b"outside image").unwrap();
        std::os::unix::fs::symlink(&outside, capsule.join("rootfs.ext4")).unwrap();
        let manifest: elastos_common::CapsuleManifest = serde_json::from_str(VM_MANIFEST).unwrap();

        let storage = Arc::new(
            elastos_storage::providers::LocalFSProvider::new(dir.path().join("storage"))
                .await
                .unwrap(),
        );
        let provider = Arc::new(LoadMustNotRun);
        let runtime = elastos_server::runtime::Runtime::new(storage, provider.clone());

        let bytes = serde_json::to_vec(&manifest).unwrap();
        let error = load_serve_microvm(
            &runtime,
            provider.as_ref(),
            &capsule,
            manifest,
            &bytes,
            None,
            None,
        )
        .await
        .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("Entrypoint rootfs.ext4 leads out of the capsule directory"),
            "{error}"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn serve_microvm_requires_a_regular_contained_entrypoint_before_admission() {
        let temp = tempfile::tempdir().unwrap();
        let storage = Arc::new(
            elastos_storage::providers::LocalFSProvider::new(temp.path().join("storage"))
                .await
                .unwrap(),
        );
        let provider = Arc::new(LoadCounter::default());
        let runtime = elastos_server::runtime::Runtime::new(storage, provider.clone());
        let capsule = temp.path().join("capsule");
        std::fs::create_dir(&capsule).unwrap();
        std::fs::create_dir(capsule.join("directory")).unwrap();
        std::fs::write(temp.path().join("image"), b"VM image").unwrap();
        std::os::unix::fs::symlink(temp.path().join("image"), capsule.join("linked")).unwrap();
        let fifo = std::ffi::CString::new(capsule.join("pipe").to_str().unwrap()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);
        for (entrypoint, requirement) in [
            ("directory", "is not a regular file"),
            ("linked", "leads out of the capsule directory"),
            ("pipe", "is not a regular file"),
        ] {
            let manifest: elastos_common::CapsuleManifest =
                serde_json::from_value(serde_json::json!({
                    "schema": "elastos.capsule/v1", "version": "0.1.0", "name": "serve-test",
                    "role": "app", "type": "microvm", "entrypoint": entrypoint
                }))
                .unwrap();
            let bytes = serde_json::to_vec(&manifest).unwrap();
            let error = load_serve_microvm(
                &runtime,
                provider.as_ref(),
                &capsule,
                manifest,
                &bytes,
                None,
                None,
            )
            .await
            .unwrap_err();
            assert!(
                error.to_string().contains(requirement),
                "{entrypoint}: {error}"
            );
            assert_eq!(provider.0.load(std::sync::atomic::Ordering::SeqCst), 0);
        }
    }

    async fn shell_route_status(
        registry: Arc<session::SessionRegistry>,
        token: &str,
    ) -> StatusCode {
        let app = Router::new()
            .route("/api/capability/grant", post(|| async { "granted" }))
            .layer(axum_middleware::from_fn(shell_only_middleware))
            .layer(axum_middleware::from_fn_with_state(
                ApiState {
                    session_registry: registry,
                },
                auth_middleware,
            ));
        app.oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/capability/grant")
                .header("Authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap()
        .status()
    }

    #[tokio::test]
    async fn initial_vm_token_is_a_vm_bound_capsule_session_refused_by_shell_routes() {
        let registry = Arc::new(session::SessionRegistry::new(Arc::new(AuditLog::new())));

        let vm_session = create_initial_vm_session(&registry, "vm-initial").await;
        let resolved = registry
            .validate_token(&vm_session.token)
            .await
            .expect("initial VM token resolves");
        assert_eq!(resolved.session_type, session::SessionType::Capsule);
        assert!(!resolved.is_shell());
        assert_eq!(resolved.vm_id.as_deref(), Some("vm-initial"));
        assert_eq!(
            shell_route_status(registry.clone(), &vm_session.token).await,
            StatusCode::FORBIDDEN
        );

        let shell = registry
            .create_session(session::SessionType::Shell, None)
            .await;
        assert_eq!(
            shell_route_status(registry, &shell.token).await,
            StatusCode::OK
        );
    }

    #[test]
    fn serve_refuses_a_v2_resident_before_admitted_wasm_start() {
        let source =
            std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/serve_cmd.rs"))
                .unwrap();
        let prod = source.split("\n#[cfg(test)]\nmod tests").next().unwrap();
        let wasm = prod.split_once("CapsuleType::Wasm").unwrap().1;
        let (before, after) = wasm.split_once("run_admitted_wasm_folder").unwrap();
        assert!(
            before.contains("refuse_bounded_v2"),
            "the wasm branch refuses a v2 resident before it runs the guest"
        );
        assert!(prod
            .split_once("fn refuse_bounded_v2")
            .unwrap()
            .1
            .contains("BOUNDED_V2_REFUSAL"));
        assert!(after.contains("exited"));
        let mut manifest: elastos_common::CapsuleManifest =
            serde_json::from_str(VM_MANIFEST).unwrap();
        assert!(refuse_bounded_v2(&manifest).is_ok());
        elastos_common::name_app_interfaces(&mut manifest);
        let err = refuse_bounded_v2(&manifest).unwrap_err().to_string();
        assert!(err.contains("POST /api/capsules"), "{err}");
    }

    #[cfg(all(
        not(elastos_unsupported_os_check),
        any(target_arch = "x86_64", target_arch = "aarch64"),
        any(target_os = "linux", target_os = "macos")
    ))]
    #[tokio::test]
    async fn serve_sigint_wipes_host_enclave_before_exit() {
        if std::env::var_os("ELASTOS_ENCLAVE_SHUTDOWN_CHILD").is_some() {
            serve_shutdown_child().await;
            return;
        }
        prove_serve_signal(
            "serve_cmd::tests::serve_sigint_wipes_host_enclave_before_exit",
            libc::SIGINT,
        )
        .await;
    }

    #[cfg(all(
        not(elastos_unsupported_os_check),
        any(target_arch = "x86_64", target_arch = "aarch64"),
        any(target_os = "linux", target_os = "macos")
    ))]
    #[tokio::test]
    async fn serve_sigterm_wipes_host_enclave_before_exit() {
        if std::env::var_os("ELASTOS_ENCLAVE_SHUTDOWN_CHILD").is_some() {
            serve_shutdown_child().await;
            return;
        }
        prove_serve_signal(
            "serve_cmd::tests::serve_sigterm_wipes_host_enclave_before_exit",
            libc::SIGTERM,
        )
        .await;
    }

    #[cfg(all(
        not(elastos_unsupported_os_check),
        any(target_arch = "x86_64", target_arch = "aarch64"),
        any(target_os = "linux", target_os = "macos")
    ))]
    async fn serve_shutdown_child() {
        let report = std::path::PathBuf::from(std::env::var_os("ELASTOS_ENCLAVE_REPORT").unwrap());
        let data = crate::default_data_dir();
        std::fs::create_dir_all(&data).unwrap();
        std::fs::write(report.join("data-dir"), data.display().to_string()).unwrap();
        run_serve("127.0.0.1:1".into(), data.join("storage"), None, None)
            .await
            .unwrap();
    }

    /// The server `run_serve` starts with the primary host guard held.
    #[cfg(all(
        not(elastos_unsupported_os_check),
        any(target_arch = "x86_64", target_arch = "aarch64"),
        any(target_os = "linux", target_os = "macos")
    ))]
    pub(super) async fn serve_until_host_stop() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let storage = std::sync::Arc::new(
            elastos_storage::providers::LocalFSProvider::new(dir.path().join("storage")).await?,
        );
        let runtime = std::sync::Arc::new(
            elastos_server::runtime::Runtime::with_providers_and_component(
                storage,
                Vec::new(),
                None,
            ),
        );
        let audit = std::sync::Arc::new(elastos_runtime::primitives::audit::AuditLog::new());
        let sessions = std::sync::Arc::new(elastos_runtime::session::SessionRegistry::new(
            audit.clone(),
        ));
        let store = std::sync::Arc::new(elastos_runtime::capability::CapabilityStore::new());
        let manager = std::sync::Arc::new(elastos_runtime::capability::CapabilityManager::new(
            store.clone(),
            audit.clone(),
            std::sync::Arc::new(elastos_runtime::primitives::metrics::MetricsManager::new()),
        ));
        let pending =
            std::sync::Arc::new(elastos_runtime::capability::PendingRequestStore::new(audit));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        let (ready_tx, ready_rx) = tokio::sync::oneshot::channel();
        let serve = elastos_server::api::server::start_server_with_sessions(
            elastos_server::api::server::ServerConfig {
                runtime,
                session_registry: sessions,
                capability_manager: manager,
                capability_store: store,
                pending_store: pending,
                namespace_store: None,
                provider_registry: None,
                audit_log: None,
                identity_state: None,
                docs_dir: None,
                addr: "127.0.0.1:1".to_string(),
                capsule_dir: None,
                data_dir: None,
                local_apps_dir: None,
                tls_config: None,
                supervisor: None,
                ready_tx: Some(ready_tx),
                attach_secret: Some("isolated-test".into()),
                host_helpers: Vec::new(),
                agents_only: false,
                listener: Some(listener),
            },
        );
        tokio::pin!(serve);
        tokio::select! {
            result = &mut serve => return result,
            ready = ready_rx => ready?,
        }
        if let Some(path) = std::env::var_os("ELASTOS_ENCLAVE_REPORT") {
            std::fs::write(
                std::path::PathBuf::from(path).join("host-ready"),
                port.to_string(),
            )?;
        }
        serve.await
    }

    #[cfg(all(
        not(elastos_unsupported_os_check),
        any(target_arch = "x86_64", target_arch = "aarch64"),
        any(target_os = "linux", target_os = "macos")
    ))]
    async fn prove_serve_signal(test_name: &str, signal: i32) {
        crate::host_shutdown::prove_enclave_shutdown(
            test_name,
            "serve",
            signal,
            std::time::Duration::from_secs(30),
        )
        .await;
    }
}
