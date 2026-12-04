use std::path::{Path, PathBuf};
use std::sync::Arc;

#[cfg(unix)]
use elastos_compute::ComputeProvider;
#[cfg(unix)]
use elastos_crosvm::{CrosvmConfig, CrosvmProvider};
#[cfg(unix)]
use elastos_runtime::capsule::check_entrypoint_file;
use elastos_runtime::{bootstrap, session};
use sha2::Digest as _;

#[cfg(unix)]
async fn load_microvm_capsule<P: ComputeProvider>(
    runtime: &crate::Runtime,
    capsule_dir: &Path,
    expected_cid: Option<&str>,
    make_provider: impl AsyncFnOnce() -> anyhow::Result<P>,
) -> anyhow::Result<(P, elastos_compute::CapsuleHandle)> {
    let manifest = match expected_cid {
        Some(cid) => runtime.admit_content_folder(capsule_dir, cid).await?,
        None => runtime.admit_folder(capsule_dir).await?,
    };
    check_entrypoint_file(capsule_dir, &manifest.entrypoint).await?;
    let provider = make_provider().await?;
    let handle = provider.load(capsule_dir, manifest).await?;
    Ok((provider, handle))
}

#[cfg(unix)]
async fn microvm_provider() -> anyhow::Result<CrosvmProvider> {
    let provider = CrosvmProvider::new(CrosvmConfig::default())?;
    provider.init().await?;
    Ok(provider)
}

#[rustfmt::skip]
fn refuse_bounded_v2(manifest: &elastos_common::CapsuleManifest) -> anyhow::Result<()> {
    if manifest.bus_contract.as_deref() == Some(elastos_common::ELASTOS_BUS_V2_CONTRACT) { anyhow::bail!(crate::runtime::BOUNDED_V2_REFUSAL); } Ok(())
}

/// The in-process Bus bridge a served Component uses. `set_provider_registry`
/// installs it. This start does not replace it with a client attach.
struct ServedComponentBridge {
    registry: Arc<elastos_runtime::provider::ProviderRegistry>,
    capabilities: Arc<elastos_runtime::capability::CapabilityManager>,
    pending: Arc<elastos_runtime::capability::pending::PendingRequestStore>,
}

async fn serve_component_folder(
    runtime: Arc<crate::Runtime>,
    data_dir: &Path,
    capsule_dir: &Path,
    expected_cid: Option<&str>,
    bridge: ServedComponentBridge,
) -> anyhow::Result<()> {
    runtime
        .set_provider_registry(
            bridge.registry,
            bridge.capabilities,
            bridge.pending,
            data_dir.to_path_buf(),
        )
        .await;
    crate::run_cmd::run_staged_component(
        capsule_dir,
        Vec::new(),
        expected_cid,
        Some((data_dir.to_path_buf(), runtime)),
    )
    .await
}

pub async fn run_serve(
    addr: String,
    storage_path: PathBuf,
    capsule: Option<PathBuf>,
    cid: Option<String>,
) -> anyhow::Result<()> {
    // Hold the macOS private copy before readiness, so the spawning parent can
    // return without unlinking the image this process is running.
    let _private_exec = elastos_server::host_lock::hold_running_exec_copy()?;
    crate::runtime_control::watch_gateway_owner()?;
    let data_dir = crate::default_data_dir();
    let subordinate_host = std::env::var("ELASTOS_ALLOW_SUBORDINATE_RUNTIME_HOST")
        .ok()
        .as_deref()
        == Some("1");
    // The managed runtime does not take this lock and does not heal.
    let _host_guard = if subordinate_host {
        None
    } else {
        Some(elastos_server::host_lock::start_host_for_agents(
            &data_dir,
            "serve",
            &addr,
            crate::localhost_file_migration::prepare_localhost_files,
        )?)
    };
    if !subordinate_host {
        // On macOS this watch follows the signed install, not the private copy.
        // A route on the serve router may admit this process: the copy stays
        // for the process lifetime, and admission hashes those bytes.
        elastos_server::host_lock::spawn_installed_binary_supersession_watch(&data_dir, "serve");
    }
    let (_runtime_config, is_first_run) = bootstrap::RuntimeConfig::load(&data_dir);
    if is_first_run {
        crate::print_first_run_welcome(&data_dir);
    }

    eprintln!(
        "ElastOS Runtime v{} starting on {}",
        crate::ELASTOS_VERSION,
        addr
    );
    tracing::info!(
        "Starting ElastOS Runtime server v{} on {}",
        crate::ELASTOS_VERSION,
        addr
    );

    let runtime = crate::create_runtime(&storage_path).await?;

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
        let manifest_path = capsule_dir.join("capsule.json");
        if manifest_path.exists() {
            let manifest_data = elastos_common::capsule_manifest_file::read(&manifest_path)?;
            let manifest: elastos_common::CapsuleManifest = serde_json::from_slice(&manifest_data)?;
            manifest
                .validate()
                .map_err(|e| anyhow::anyhow!("Invalid manifest: {}", e))?;

            if matches!(
                manifest.execution_type(),
                elastos_common::CapsuleType::WebProjection
                    | elastos_common::CapsuleType::NativeProvider
                    | elastos_common::CapsuleType::NativeHost
            ) {
                anyhow::bail!("Web projections and native helpers use their existing Runtime-owned host paths");
            }

            #[cfg(windows)]
            if manifest.capsule_type == elastos_common::CapsuleType::MicroVM {
                if let Some(requested) = cid.as_deref() {
                    runtime
                        .admit_content_folder(&capsule_dir, requested)
                        .await?;
                } else {
                    runtime.admit_folder(&capsule_dir).await?;
                }
                return Err(elastos_server::supervisor::MicroVmUnavailable.into());
            }

            #[cfg(unix)]
            if manifest.capsule_type == elastos_common::CapsuleType::MicroVM {
                let (vm_provider, handle) =
                    load_microvm_capsule(&runtime, &capsule_dir, cid.as_deref(), microvm_provider)
                        .await?;
                let manifest = handle.manifest.clone();
                tracing::info!("Launching MicroVM capsule: {}", manifest.name);
                let infra = crate::setup_server_infrastructure(&runtime).await?;
                let shutdown_registry = infra.provider_registry.clone();
                let runtime = Arc::new(runtime);
                let session_runtime = Arc::clone(&runtime);
                let result = async move {
                    let mut collaboration_service = infra.collaboration_service;
                    let mut carrier_service = infra.carrier_service;
                    let audit_log = infra.audit_log.clone();
                    let session_registry = infra.session_registry.clone();
                    let capability_manager = infra.capability_manager.clone();
                    let pending_store = infra.pending_store.clone();
                    let tls_config = infra.tls_config;

                    if let Some(vm_id) = vm_provider.get_vm_id(&handle.id).await {
                        let vm_session = create_initial_vm_session(&session_registry, &vm_id).await;

                        let needs_tap = manifest.permissions.guest_network;
                        if needs_tap {
                            let network = elastos_crosvm::NetworkConfig::new(&vm_id);
                            vm_provider
                                .set_network_for_vm(&handle.id, network.clone())
                                .await
                                .map_err(|e| {
                                    anyhow::anyhow!("Failed to configure guest network: {}", e)
                                })?;
                        }

                        if needs_tap {
                            let api_port = addr
                                .rsplit(':')
                                .next()
                                .and_then(|p| p.parse::<u16>().ok())
                                .ok_or_else(|| {
                                    anyhow::anyhow!("Invalid serve address: {}", addr)
                                })?;
                            let net = vm_provider
                                .get_network_for_vm(&handle.id)
                                .await
                                .ok_or_else(|| anyhow::anyhow!("network not configured"))?;
                            let api_addr = format!("http://{}:{}", net.host_ip, api_port);
                            vm_provider
                                .set_session_for_vm(&handle.id, &vm_session.token, &api_addr)
                                .await
                                .map_err(|e| anyhow::anyhow!("Failed to set session: {}", e))?;
                        } else {
                            vm_provider
                                .append_boot_args_for_vm(
                                    &handle.id,
                                    &format!("elastos.token={}", vm_session.token),
                                )
                                .await
                                .map_err(|e| anyhow::anyhow!("Failed to set token: {}", e))?;
                        }

                        tracing::info!("Created session for VM {}: tap={}", vm_id, needs_tap,);
                    }

                    vm_provider
                        .start(&handle)
                        .await
                        .map_err(|e| anyhow::anyhow!("Failed to start VM: {}", e))?;

                    let vm_port = handle
                        .manifest
                        .microvm
                        .as_ref()
                        .and_then(|m| m.http_port)
                        .unwrap_or(4100);

                    let runtime_arc = session_runtime;
                    let capsule_info = elastos_server::runtime::RunningCapsuleInfo {
                        id: handle.id.0.clone(),
                        name: handle.manifest.name.clone(),
                        status: "running".to_string(),
                        capsule_type: handle.manifest.capsule_type.clone(),
                        handle: Some(handle.clone()),
                        session_id: handle.id.0.clone(),
                        principal: None,
                        cause: None,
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
                    println!("MicroVM capsule '{}' started", handle.manifest.name);
                    println!("  API server: {}://{}", scheme, addr);
                    println!("  VM service: {}://localhost:{}", scheme, vm_port);
                    println!("  Session: configured (capsule mode)");
                    println!("Press Ctrl+C to stop...");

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
                            if let Err(e) = elastos_server::api::server::start_server_with_sessions(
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

                    tokio::signal::ctrl_c().await?;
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
                elastos_server::provider_install::shutdown_approved_providers(
                    &runtime,
                    &shutdown_registry,
                )
                .await;
                if result.is_ok() {
                    println!("MicroVM stopped.");
                }
                return result;
            }

            if manifest.capsule_type == elastos_common::CapsuleType::Wasm {
                refuse_bounded_v2(&manifest)?;
                if manifest.is_component_capsule() {
                    let infra = crate::setup_server_infrastructure(&runtime).await?;
                    let mut collaboration_service = infra.collaboration_service;
                    let mut carrier_service = infra.carrier_service;
                    let runtime = Arc::new(runtime);
                    let run_result = serve_component_folder(
                        Arc::clone(&runtime),
                        &data_dir,
                        &capsule_dir,
                        cid.as_deref(),
                        ServedComponentBridge {
                            registry: infra.provider_registry.clone(),
                            capabilities: infra.capability_manager.clone(),
                            pending: infra.pending_store.clone(),
                        },
                    )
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
                    return run_result;
                }
                if let Some(requested) = cid.as_deref() {
                    runtime
                        .admit_content_folder(&capsule_dir, requested)
                        .await?;
                }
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

                let run_result = runtime.run_local(&capsule_dir, vec![]).await;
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
                let handle =
                    run_result.map_err(|e| anyhow::anyhow!("WASM capsule failed: {}", e))?;

                eprintln!("[serve] WASM capsule '{}' exited", handle.manifest.name);
                return Ok(());
            }
        }

        tracing::info!("Serving web capsule from: {}", capsule_dir.display());
        return crate::serve_web_capsule(runtime, capsule_dir, &addr, false, None, cid.as_deref())
            .await;
    }

    let infra = crate::setup_server_infrastructure(&runtime).await?;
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

    let _shell_child = if let Some(shell_path) = crate::find_installed_provider_binary("shell") {
        let admitted = crate::setup::verify_installed_component_start(
            &crate::sources::default_data_dir(),
            "shell",
            &shell_path,
        );
        if let Err(e) = &admitted {
            tracing::warn!("Skipping shell capsule due to verification failure: {}", e);
            None
        } else {
            let prepared = admitted?;
            let api_url = format!("http://{}", addr);
            let (mut command, shell_mode) = shell_capsule_command(
                prepared.exec_path(),
                &api_url,
                &shell_session.token,
                std::env::var("ELASTOS_SHELL_MODE").ok(),
            );
            prepared.attach_tokio(&mut command, false)?;
            match command.spawn() {
                Ok(child) => {
                    tracing::info!(
                        "Spawned shell capsule (PID {}, mode={})",
                        child.id().unwrap_or(0),
                        shell_mode
                    );
                    Some(child)
                }
                Err(e) => {
                    tracing::warn!("Failed to spawn shell capsule: {}", e);
                    None
                }
            }
        }
    } else {
        tracing::info!("Shell capsule not found, skipping spawn");
        None
    };

    println!("ElastOS Runtime");
    println!("  Capsule  localhost-provider  {}", infra.provider_cid);
    if let Some(ref cid) = infra.shell_cid {
        println!("  Capsule  shell           {}", cid);
    }
    println!("  API:     http://{}", addr);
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
            s.set_v2_guests(runtime.component_guests());
            Some(Arc::new(s))
        } else {
            None
        }
    } else {
        None
    };

    let attach_secret = {
        let mut buf = [0u8; 32];
        getrandom::getrandom(&mut buf).expect("getrandom failed");
        hex::encode(buf)
    };
    let runtime_kind = std::env::var("ELASTOS_RUNTIME_KIND")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| crate::runtime_control::RUNTIME_KIND_OPERATOR.to_string());
    let binary_sha256 = match std::env::var("ELASTOS_RUNTIME_BINARY_SHA256") {
        Ok(value) if !value.trim().is_empty() => value,
        _ => current_binary_sha256().unwrap_or_default(),
    };
    let policy_sha256 = std::env::var("ELASTOS_RUNTIME_POLICY_SHA256").unwrap_or_default();
    let dependency_sha256 = std::env::var("ELASTOS_RUNTIME_DEPENDENCY_SHA256").unwrap_or_default();
    let coords = crate::runtime_control::RuntimeCoords {
        api_url: format!(
            "http://127.0.0.1:{}",
            addr.rsplit(':').next().unwrap_or("3000")
        ),
        attach_secret: attach_secret.clone(),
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
            attach_secret: Some(attach_secret),
            host_helpers: infra.host_helpers,
            agents_only: false,
            listener: None,
        },
    )
    .await;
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

/// The command that starts the shell capsule for a server's own API, and the
/// decision mode it runs in. `requested_mode` is `ELASTOS_SHELL_MODE`.
///
/// The shell gets the terminal only for an explicit `cli`; otherwise its stdin
/// is a pipe, so without a requested mode the shell's own default (no TTY)
/// is `agent`: grants come only from the policy file. Pass `agent` explicitly so
/// the logged mode is the one the shell runs. Any explicit mode, including
/// `auto` for development, is passed through unchanged.
pub(crate) fn shell_capsule_command(
    shell_path: &std::path::Path,
    api_url: &str,
    token: &str,
    requested_mode: Option<String>,
) -> (tokio::process::Command, String) {
    let mode = requested_mode
        .filter(|mode| !mode.is_empty())
        .unwrap_or_else(|| "agent".into());
    let stdin = if mode == "cli" {
        std::process::Stdio::inherit()
    } else {
        std::process::Stdio::piped()
    };
    let mut command = tokio::process::Command::new(shell_path);
    command
        .env("ELASTOS_API", api_url)
        .env("ELASTOS_TOKEN", token)
        .env("ELASTOS_SHELL_MODE", &mode)
        .stdin(stdin)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::inherit())
        .kill_on_drop(true);
    (command, mode)
}

/// The first VM capsule gets the same Capsule session the supervisor gives every
/// capsule other than the shell. Its token is readable inside the guest.
#[cfg(any(unix, test))]
async fn create_initial_vm_session(
    registry: &session::SessionRegistry,
    vm_id: &str,
) -> session::Session {
    registry
        .create_session(session::SessionType::Capsule, Some(vm_id.to_string()))
        .await
}

fn current_binary_sha256() -> anyhow::Result<String> {
    let self_exe = std::env::current_exe()
        .map_err(|e| anyhow::anyhow!("Failed to determine runtime binary: {}", e))?;
    let bytes = std::fs::read(self_exe)?;
    Ok(format!("{:x}", sha2::Sha256::digest(bytes)))
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    #[tokio::test]
    async fn serve_microvm_unsigned_folder() {
        use crate::folder_entry_tests::{Case, Fixture};
        let f = Fixture::new("microvm", Case::Unsigned).await;
        let result = load_microvm_capsule(&f.runtime, &f.folder, None, async || {
            Ok(crate::folder_entry_tests::Compute)
        })
        .await
        .map(|(_, handle)| handle.manifest);
        f.check(Case::Unsigned, result).await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn serve_microvm_wrongly_signed_folder() {
        use crate::folder_entry_tests::{Case, Fixture};
        let f = Fixture::new("microvm", Case::WrongSigner).await;
        let result = load_microvm_capsule(&f.runtime, &f.folder, None, async || {
            Ok(crate::folder_entry_tests::Compute)
        })
        .await
        .map(|(_, handle)| handle.manifest);
        f.check(Case::WrongSigner, result).await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn serve_microvm_dependency_broken_folder() {
        use crate::folder_entry_tests::{Case, Fixture};
        let f = Fixture::new("microvm", Case::BrokenDependency).await;
        let result = load_microvm_capsule(&f.runtime, &f.folder, None, async || {
            Ok(crate::folder_entry_tests::Compute)
        })
        .await
        .map(|(_, handle)| handle.manifest);
        f.check(Case::BrokenDependency, result).await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn serve_microvm_good_folder() {
        use crate::folder_entry_tests::{Case, Fixture};
        let f = Fixture::new("microvm", Case::Good).await;
        let result = load_microvm_capsule(&f.runtime, &f.folder, None, async || {
            Ok(crate::folder_entry_tests::Compute)
        })
        .await
        .map(|(_, handle)| handle.manifest);
        f.check(Case::Good, result).await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn serve_microvm_cid_unrecorded_folder() {
        use crate::folder_entry_tests::{Case, Fixture};
        let f = Fixture::new("microvm", Case::Unrecorded).await;
        let result = load_microvm_capsule(&f.runtime, &f.folder, None, async || {
            Ok(crate::folder_entry_tests::Compute)
        })
        .await
        .map(|(_, handle)| handle.manifest);
        f.check(Case::Unrecorded, result).await;
    }

    use super::*;
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use axum::{middleware as axum_middleware, routing::post, Router};
    use elastos_runtime::primitives::audit::AuditLog;
    use elastos_server::api::middleware::{auth_middleware, shell_only_middleware, ApiState};
    use tower::ServiceExt;

    #[cfg(unix)]
    #[derive(Debug)]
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
    #[tokio::test]
    async fn serve_microvm_refuses_outside_entrypoint_before_compute_load() {
        let dir = tempfile::tempdir().unwrap();
        let capsule = dir.path().join("capsule");
        std::fs::create_dir(&capsule).unwrap();
        let outside = dir.path().join("outside.ext4");
        std::fs::write(&outside, b"outside image").unwrap();
        std::os::unix::fs::symlink(&outside, capsule.join("rootfs.ext4")).unwrap();
        let manifest: elastos_common::CapsuleManifest =
            serde_json::from_str(include_str!("../../../capsules/shell/capsule.json")).unwrap();

        std::fs::write(
            capsule.join("capsule.json"),
            serde_json::to_vec(&manifest).unwrap(),
        )
        .unwrap();
        let storage = Arc::new(
            elastos_storage::providers::LocalFSProvider::new(dir.path().join("storage"))
                .await
                .unwrap(),
        );
        let runtime = crate::Runtime::with_providers_and_component(storage, vec![], None);
        runtime
            .configure_capsule_admission(dir.path(), &[], true)
            .await
            .unwrap();
        let error = load_microvm_capsule(&runtime, &capsule, None, async || Ok(LoadMustNotRun))
            .await
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("Entrypoint rootfs.ext4 leads out of the capsule directory"),
            "{error}"
        );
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

    fn shell_env(command: &tokio::process::Command, key: &str) -> Option<String> {
        command
            .as_std()
            .get_envs()
            .find(|(name, _)| *name == std::ffi::OsStr::new(key))
            .and_then(|(_, value)| value)
            .map(|value| value.to_string_lossy().into_owned())
    }

    #[test]
    fn spawned_shell_without_a_requested_mode_runs_agent_not_auto() {
        let shell = std::path::Path::new("/nonexistent/shell");
        for requested in [None, Some(String::new())] {
            let (command, mode) =
                shell_capsule_command(shell, "http://127.0.0.1:1", "tok", requested.clone());
            assert_eq!(mode, "agent", "{requested:?}");
            assert_eq!(
                shell_env(&command, "ELASTOS_SHELL_MODE").as_deref(),
                Some("agent"),
                "{requested:?}"
            );
        }
        for explicit in ["auto", "cli", "agent"] {
            let (command, mode) =
                shell_capsule_command(shell, "http://127.0.0.1:1", "tok", Some(explicit.into()));
            assert_eq!(mode, explicit);
            assert_eq!(
                shell_env(&command, "ELASTOS_SHELL_MODE").as_deref(),
                Some(explicit)
            );
        }
        let (command, _) = shell_capsule_command(shell, "http://127.0.0.1:1", "tok", None);
        assert_eq!(
            shell_env(&command, "ELASTOS_API").as_deref(),
            Some("http://127.0.0.1:1")
        );
        assert_eq!(shell_env(&command, "ELASTOS_TOKEN").as_deref(), Some("tok"));
    }

    #[test]
    fn serve_refuses_a_v2_resident_before_run_local() {
        let source =
            std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/serve_cmd.rs"))
                .unwrap();
        let prod = source.split("\n#[cfg(test)]\nmod tests").next().unwrap();
        let wasm = prod.split_once("CapsuleType::Wasm").unwrap().1;
        let (before, after) = wasm.split_once("run_local").unwrap();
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
            serde_json::from_str(include_str!("../../../capsules/shell/capsule.json")).unwrap();
        assert!(refuse_bounded_v2(&manifest).is_ok());
        manifest.bus_contract = Some(elastos_common::ELASTOS_BUS_V2_CONTRACT.into());
        let err = refuse_bounded_v2(&manifest).unwrap_err().to_string();
        assert!(err.contains("POST /api/capsules"), "{err}");
    }

    /// A Component served with `--capsule` or `--cid` calls the Bus through the
    /// in-process bridge while this process holds the host lock.
    #[cfg(unix)]
    #[tokio::test]
    async fn served_component_makes_a_bus_hostcall_while_the_host_lock_is_held() {
        use ed25519_dalek::Signer as _;
        let probe = "elastos://content/status";
        let home = tempfile::tempdir().unwrap();
        let data = home.path().to_path_buf();
        let _host = elastos_server::host_lock::acquire_host_process_lock(&data, "serve", "fixture")
            .expect("host lock");
        let storage = Arc::new(
            elastos_storage::providers::LocalFSProvider::new(data.join("storage"))
                .await
                .unwrap(),
        );
        let runtime = Arc::new(crate::Runtime::with_providers_and_component(
            storage,
            Vec::new(),
            Some(Arc::new(
                elastos_compute::providers::ComponentProvider::new(),
            )),
        ));
        let key = ed25519_dalek::SigningKey::from_bytes(&[71; 32]);
        runtime
            .configure_capsule_admission(
                &data,
                &[hex::encode(key.verifying_key().to_bytes())],
                false,
            )
            .await
            .unwrap();
        let folder = data.join("source");
        std::fs::create_dir(&folder).unwrap();
        let manifest = serde_json::json!({
            "schema": "elastos.capsule/v1",
            "version": "0.1.0",
            "name": "served-probe",
            "role": "app",
            "type": "wasm",
            "runtime_abi": "elastos.component/v1",
            "bus_contract": elastos_common::ELASTOS_BUS_V1_CONTRACT,
            "wit_world_sha256": elastos_common::elastos_bus_v1_wit_sha256(),
            "execution": "component",
            "projections": ["cli"],
            "entrypoint": "app.component.wasm",
            "asks": [{"resource": probe, "actions": ["read"]}],
        });
        std::fs::write(
            folder.join("capsule.json"),
            serde_json::to_vec(&manifest).unwrap(),
        )
        .unwrap();
        std::fs::write(folder.join("app.component.wasm"), probe_guest()).unwrap();
        let cid = elastos_server::stage_cmd::bundle_cid(&folder).unwrap();
        let mut hash = sha2::Sha256::new();
        hash.update(b"elastos.capsule.bundle.v1\0");
        hash.update(cid.as_bytes());
        let signature = serde_json::json!({
            "schema": "elastos.capsule.bundle-signature/v1",
            "cid": cid,
            "signer_did": elastos_identity::encode_did_key(&key.verifying_key()).unwrap(),
            "signature": hex::encode(key.sign(&hash.finalize()).to_bytes()),
        });
        let signature_path = data.join("signature.json");
        std::fs::write(&signature_path, serde_json::to_vec(&signature).unwrap()).unwrap();
        elastos_server::stage_cmd::stage_bundle(&runtime, &data, &folder, &signature_path)
            .await
            .unwrap();

        let audit = Arc::new(elastos_runtime::primitives::audit::AuditLog::new());
        let store = Arc::new(elastos_runtime::capability::CapabilityStore::new());
        let capabilities = Arc::new(elastos_runtime::capability::CapabilityManager::new(
            store,
            audit.clone(),
            Arc::new(elastos_runtime::primitives::metrics::MetricsManager::new()),
        ));
        let pending =
            Arc::new(elastos_runtime::capability::pending::PendingRequestStore::new(audit));
        let seen = Arc::new(tokio::sync::Mutex::new(Vec::new()));
        let provider = Arc::new(ProbeProvider {
            requests: seen.clone(),
        });
        let registry = Arc::new(elastos_runtime::provider::ProviderRegistry::new());
        elastos_server::provider_claims::replace_builtin(&registry, "content", provider)
            .await
            .expect("test provider");

        let launch = {
            let (runtime, data, folder, cid, pending) = (
                Arc::clone(&runtime),
                data.clone(),
                folder.clone(),
                cid.clone(),
                pending.clone(),
            );
            let capabilities = capabilities.clone();
            tokio::spawn(async move {
                serve_component_folder(
                    runtime,
                    &data,
                    &folder,
                    Some(&cid),
                    ServedComponentBridge {
                        registry,
                        capabilities,
                        pending,
                    },
                )
                .await
            })
        };
        let mut launch = Some(launch);
        let started = std::time::Instant::now();
        let request = loop {
            if let Some(request) = pending.list_pending().await.into_iter().next() {
                break request;
            }
            if launch.as_ref().is_some_and(|task| task.is_finished()) {
                let ended = launch
                    .take()
                    .expect("the serve task is still held")
                    .await
                    .expect("the serve task does not panic");
                panic!("the component ended before its Bus call: {ended:?}");
            }
            if started.elapsed() > std::time::Duration::from_secs(10) {
                panic!("the served component's Bus call did not reach the in-process bridge");
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        };
        assert_eq!(request.resource.as_str(), probe);
        assert_eq!(request.action, elastos_runtime::capability::Action::Read);
        assert!(seen.lock().await.is_empty(), "no grant yet");
        let token = capabilities.grant(
            request.session_id.as_str(),
            request.resource.clone(),
            request.action,
            elastos_runtime::capability::TokenConstraints::default(),
            None,
        );
        pending
            .grant_request(
                request.id.as_str(),
                token,
                elastos_runtime::capability::pending::GrantDuration::Session,
            )
            .await
            .unwrap();
        let ended = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            launch.take().expect("the serve task is still held"),
        )
        .await
        .expect("the served component ends after the grant")
        .expect("the serve task does not panic");
        ended.expect("the Bus call completes");
        let calls = seen.lock().await.clone();
        assert_eq!(calls.len(), 1, "the granted read reached the provider once");
        assert_eq!(
            calls[0]["op"], "status",
            "the provider saw the read: {}",
            calls[0]
        );
    }

    #[cfg(unix)]
    fn probe_guest() -> Vec<u8> {
        let source = include_str!("../../../tests/fixtures/components/non-agent-model.wat");
        let source = source.replace("elastos://model/offers", "elastos://content/status");
        let source = source.replace("i32.const 22", "i32.const 24");
        let source = source.replace("\"offers_list\"", "\"status\"");
        let source = source.replace(
            "i32.const 296\n      i32.const 11",
            "i32.const 296\n      i32.const 6",
        );
        // A refused call is a bus error in the guest's memory. Returning it
        // keeps the refusal's text. The fixture traps, and a trap names nothing.
        let source = source.replace(
            "i32.const 512\n      i32.load8_u\n      if unreachable end",
            "i32.const 512\n      i32.load8_u\n      if\n        \
             i32.const 900\n        i32.const 1\n        i32.store8\n        \
             i32.const 904\n        i32.const 512\n        i32.load8_u offset=8\n        i32.store8\n        \
             i32.const 908\n        i32.const 512\n        i32.load offset=12\n        i32.store\n        \
             i32.const 912\n        i32.const 512\n        i32.load offset=16\n        i32.store\n        \
             i32.const 900\n        return\n      end",
        );
        let source = source.replace(
            "i32.const 768\n      i32.load8_u\n      if unreachable end",
            "i32.const 768\n      i32.load8_u\n      if\n        \
             i32.const 900\n        i32.const 1\n        i32.store8\n        \
             i32.const 904\n        i32.const 768\n        i32.load8_u offset=4\n        i32.store8\n        \
             i32.const 908\n        i32.const 768\n        i32.load offset=8\n        i32.store\n        \
             i32.const 912\n        i32.const 768\n        i32.load offset=12\n        i32.store\n        \
             i32.const 900\n        return\n      end",
        );
        assert_eq!(source.matches("i32.const 24").count(), 2);
        assert!(source.contains("i32.const 296\n      i32.const 6"));
        assert_eq!("elastos://content/status".len(), 24);
        assert_eq!(source.matches("unreachable").count(), 0);
        wat::parse_str(&source).expect("probe component")
    }

    #[cfg(unix)]
    struct ProbeProvider {
        requests: Arc<tokio::sync::Mutex<Vec<serde_json::Value>>>,
    }

    #[cfg(unix)]
    #[async_trait::async_trait]
    impl elastos_runtime::provider::Provider for ProbeProvider {
        async fn handle(
            &self,
            _request: elastos_runtime::provider::ResourceRequest,
        ) -> Result<
            elastos_runtime::provider::ResourceResponse,
            elastos_runtime::provider::ProviderError,
        > {
            Err(elastos_runtime::provider::ProviderError::Provider(
                "the probe provider accepts JSON dispatch only".to_string(),
            ))
        }

        fn schemes(&self) -> Vec<&'static str> {
            vec!["content"]
        }

        fn name(&self) -> &'static str {
            "served-component-probe"
        }

        async fn send_raw(
            &self,
            request: &serde_json::Value,
        ) -> Result<serde_json::Value, elastos_runtime::provider::ProviderError> {
            self.requests.lock().await.push(request.clone());
            Ok(serde_json::json!({"status": "ok"}))
        }
    }
}
