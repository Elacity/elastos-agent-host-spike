use crate::binaries::checked_native_provider_with_data_dir;
use crate::enclave;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[cfg(unix)]
use anyhow::Context as _;
use iroh::Watcher;

use base64::Engine as _;
use elastos_runtime::provider;

use crate::{
    api, binaries::resolve_verified_native_provider_binary_with_data_dir, setup,
    sources::default_data_dir, supervisor,
};

const ELASTOS_VERSION: &str = env!("ELASTOS_VERSION");

/// The host lock covers both the loopback receipt and its removal on exit.
/// Clear a previous crash's receipt even when this start has no endpoint.
async fn record_dev_mode_loopback_carrier(
    data_dir: &Path,
    carrier: Option<&crate::carrier::CarrierRuntimeService>,
) -> Option<tempfile::TempPath> {
    let path = data_dir.join("dev-carrier.json");
    match std::fs::remove_file(&path) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            tracing::warn!(%error, "Could not clear the previous dev Carrier receipt");
            return None;
        }
    }
    if !crate::setup::source_home_dev_mode(data_dir) {
        return None;
    }
    let endpoint = carrier?.endpoint()?;
    let mut watcher = endpoint.watch_addr();
    for _ in 0..40 {
        match write_dev_carrier_receipt(&path, watcher.get()) {
            Ok(Some(receipt)) => return Some(receipt),
            Ok(None) => tokio::time::sleep(std::time::Duration::from_millis(50)).await,
            Err(error) => {
                tracing::warn!(%error, "Could not write the dev Carrier receipt");
                return None;
            }
        }
    }
    None
}

fn write_dev_carrier_receipt(
    path: &Path,
    mut addr: iroh::EndpointAddr,
) -> anyhow::Result<Option<tempfile::TempPath>> {
    addr.addrs.retain(|transport| {
        matches!(transport, iroh::TransportAddr::Ip(socket) if socket.ip().is_loopback())
    });
    if addr.addrs.is_empty() {
        return Ok(None);
    }
    let ticket = serde_json::to_vec(&serde_json::json!({"topic":null, "endpoints":[addr]}))?;
    let body = serde_json::json!({
        "node_id": addr.id.to_string(),
        "connect_ticket": data_encoding::BASE32_NOPAD.encode(&ticket).to_ascii_lowercase(),
    });
    let receipt = tempfile::TempPath::try_from_path(path)?;
    crate::auth_state_files::write_secret_json_atomic(&receipt, &body)?;
    Ok(Some(receipt))
}

pub struct GatewayControlPlane {
    pub provider_registry: Arc<provider::ProviderRegistry>,
    pub approved_provider_runtime: Option<Arc<crate::runtime::Runtime>>,
    pub host_helpers: Vec<api::server::HostHelperProcess>,
    pub carrier_service: Option<crate::carrier::CarrierRuntimeService>,
    pub collaboration_context: api::gateway::GatewayCollaborationContext,
    pub collaboration_service: Option<crate::collaboration_startup::CollaborationRuntimeService>,
}

/// Start refuses unencrypted or half-migrated protected folders; a damaged
/// file does not stop Home and is named in the start log instead.
fn verify_principal_roots_ready_and_report(data_dir: &std::path::Path) -> anyhow::Result<()> {
    let notices = api::auth_gateway::verify_configured_principal_roots_ready(data_dir)?;
    for line in api::auth_gateway::principal_root_notice_lines(&notices) {
        eprintln!("[gateway] {line}");
    }
    Ok(())
}

/// A stop during the start also ends a restart that a repair had planned.
fn stopped_while_starting() -> bool {
    let stopped = crate::stop_request::stop_asked();
    #[cfg(unix)]
    if stopped {
        crate::update_controller::home_shutdown_started(
            tokio::signal::unix::SignalKind::terminate(),
        );
    }
    stopped
}

/// What a person does when no backup has the file that a start needs.
pub(crate) const A_NEW_HOME: &str = say!("cli.without_a_backup_give_its_data_folder_usually");

/// The key or sign-in file that this reason of a check is about: what is wrong
/// with it, and what to put back.
fn file_to_put_back(reason: &str) -> Option<(&'static str, &'static str)> {
    Some(match reason {
        "invalid wrapped key"
        | "invalid wrapped key encoding"
        | "invalid wrapped key length"
        | "invalid wrapped recovery key"
        | "the wrapped key file is too large"
        | "wrong wrapped key format or purpose" => (
            "its key file ElastOS/System/Auth/recovery-archive.key.enc is damaged",
            say!("cli.put_that_file_back_from_a_backup"),
        ),
        #[cfg(any(unix, test))]
        crate::auth_state_files::RECOVERY_ARCHIVE_KEY_MISSING => (
            "its key file ElastOS/System/Auth/recovery-archive.key, or recovery-archive.key.enc on a Home with a passphrase, is missing",
            say!("cli.put_that_file_back_from_a_backup"),
        ),
        "identity credentials cannot be verified with device.key" => (
            "identity/device.key and identity/credentials.json do not belong together",
            say!("cli.put_both_files_back_from_one_backup"),
        ),
        "identity credentials exist but device.key is missing" | "identity device.key is missing" => (
            "identity/device.key is missing",
            say!("cli.put_that_file_back_from_a_backup"),
        ),
        _ => return None,
    })
}

/// A start that stops at a key or sign-in file says which one and what to put
/// back. The check's own reason stays below it.
fn name_the_file(error: anyhow::Error) -> anyhow::Error {
    let Some((what, back)) = file_to_put_back(&error.root_cause().to_string()) else {
        return error;
    };
    error.context(format!(
        say!("cli.home_cannot_start_what_back_then_start_home"),
        what = what,
        back = back,
        A_NEW_HOME = A_NEW_HOME
    ))
}

/// The refusal of the start check in the words of `elastos security verify-audit`,
/// when the audit record is what is wrong. It is refused either way.
fn audit_refusal(data_dir: &std::path::Path, error: anyhow::Error) -> anyhow::Error {
    // Without its key the record cannot be checked, and the key is the reason.
    if file_to_put_back(&error.root_cause().to_string()).is_some() {
        return name_the_file(error);
    }
    #[cfg(unix)]
    if let Some(refusal) = crate::auth::reads::start_refusal(data_dir) {
        tracing::debug!("the start check refused the audit record: {error:#}");
        return anyhow::anyhow!(refusal);
    }
    let _ = data_dir;
    error
}

/// One read of a refused prepare, then both start checks. The server calls
/// [`verify_auth_audit_after_prepare`] again because that entry also loads auth.
pub fn verify_ready_after_prepare(data_dir: &std::path::Path) -> anyhow::Result<()> {
    if crate::local_apps::refusal_leaves_elastos_unmade(data_dir) {
        return Ok(());
    }
    crate::auth::verify_auth_audit_chain_ready(data_dir)
        .map_err(|error| audit_refusal(data_dir, error))?;
    verify_principal_roots_ready_and_report(data_dir).map_err(name_the_file)?;
    #[cfg(unix)]
    if cfg!(feature = "passphrase-unlock")
        && crate::auth::reads::archive_key_state(data_dir)?.locked
    {
        eprintln!("[gateway] Home is locked. Unlock Home to open protected files.");
    }
    Ok(())
}

/// The checks of a start, and what Home does by itself so that they pass. A Home
/// with a passphrase gets its key only from its owner: files that somebody put
/// into a folder wait for that, and Home starts locked. A Home without a
/// passphrase has its key, so it finishes a stopped protection run here.
pub(crate) fn verify_ready_at_start(data_dir: &std::path::Path) -> anyhow::Result<()> {
    #[cfg(unix)]
    if crate::auth::reads::protection_was_stopped(data_dir)?
        && matches!(
            crate::HomeKeyVault::inspect(data_dir),
            // The key is here, or in the process that keeps it.
            Ok(crate::home_key_custody::HomeKeyState::NoPassphrase(_)
                | crate::home_key_custody::HomeKeyState::Kept { passphrase: false })
        )
    {
        api::auth_gateway::finish_stopped_protection(data_dir, &|| Ok(()))
            .context(say!("cli.home_was_stopped_while_it_protected_some_of"))?;
    }
    let checked = verify_ready_after_prepare(data_dir);
    #[cfg(unix)]
    if checked
        .as_ref()
        .is_err_and(|error| error.is::<crate::auth::PrincipalRootMigrationRequiredV1>())
        && crate::auth::reads::archive_key_state(data_dir)?.locked
    {
        api::auth_gateway::plain_files_wait_for_unlock(data_dir)?;
        return verify_ready_after_prepare(data_dir);
    }
    checked
}

pub fn verify_auth_audit_after_prepare(data_dir: &std::path::Path) -> anyhow::Result<()> {
    if !crate::local_apps::refusal_leaves_elastos_unmade(data_dir) {
        crate::auth::verify_auth_audit_chain_ready(data_dir)
            .map_err(|error| audit_refusal(data_dir, error))?;
    }
    Ok(())
}

pub async fn run_gateway_direct<F, Fut, P>(
    addr: String,
    public: bool,
    cache_dir: Option<PathBuf>,
    publish: Option<PathBuf>,
    setup_control_plane: F,
    prepare_files: P,
    on_ready: Option<fn(&str)>,
) -> anyhow::Result<()>
where
    F: Fn() -> Fut + Copy + Send + Sync + 'static,
    Fut: Future<Output = anyhow::Result<GatewayControlPlane>> + Send,
    P: FnOnce(&Path) -> anyhow::Result<()>,
{
    #[cfg(unix)]
    crate::update_controller::refuse_standalone_on_managed_install(&default_data_dir())?;
    run_gateway_direct_with_ready(
        addr,
        public,
        cache_dir,
        publish,
        setup_control_plane,
        prepare_files,
        on_ready,
    )
    .await
}

pub async fn run_gateway_direct_with_ready<F, Fut, P>(
    addr: String,
    public: bool,
    cache_dir: Option<PathBuf>,
    publish: Option<PathBuf>,
    setup_control_plane: F,
    prepare_files: P,
    on_ready: Option<fn(&str)>,
) -> anyhow::Result<()>
where
    F: Fn() -> Fut + Copy + Send + Sync + 'static,
    Fut: Future<Output = anyhow::Result<GatewayControlPlane>> + Send,
    P: FnOnce(&Path) -> anyhow::Result<()>,
{
    if public {
        anyhow::ensure!(
            on_ready.is_none(),
            say!("cli.home_browser_launch_requires_a_local_gateway")
        );
        return run_gateway_public(addr, cache_dir, publish, setup_control_plane, prepare_files)
            .await;
    }

    eprintln!("[gateway] ElastOS {} starting on {}", ELASTOS_VERSION, addr);

    let data_dir = default_data_dir();
    let _host_guard = crate::host_lock::start_host_for_agents(&data_dir, "gateway", &addr, |_| {
        prepare_files(&data_dir)?;
        Ok(())
    })?;
    crate::host_lock::spawn_installed_binary_supersession_watch(&data_dir, "gateway");
    verify_ready_at_start(&data_dir)?;
    let enclaves = enclave::start_host_enclaves(&data_dir);
    #[cfg(all(
        test,
        not(elastos_unsupported_os_check),
        any(target_arch = "x86_64", target_arch = "aarch64"),
        any(target_os = "linux", target_os = "macos")
    ))]
    let _proof = host_shutdown::activate(enclaves.as_ref(), &data_dir);
    // The host lock has admitted this process and its restart generation.
    #[cfg(unix)]
    let restart_archives = if on_ready.is_none() {
        None
    } else if crate::update_controller::needs_restart_archives(&data_dir)? {
        Some(crate::release_closure::RestartArchives::prepare(&data_dir).await?)
    } else {
        crate::release_closure::drop_arrived_archives(&data_dir);
        None
    };
    let cache_path = cache_dir.unwrap_or_else(|| data_dir.join("gateway-cache"));
    std::fs::create_dir_all(&cache_path)?;
    crate::speed::start_step("own files");
    let Some(GatewayControlPlane {
        provider_registry,
        approved_provider_runtime,
        host_helpers: _host_helpers,
        mut carrier_service,
        collaboration_context,
        mut collaboration_service,
    }) = crate::stop_request::setup_or_stop(setup_control_plane()).await?
    else {
        stopped_while_starting();
        enclave::shutdown_host_enclaves(enclaves.as_ref());
        return Ok(());
    };
    #[cfg(all(debug_assertions, unix))]
    if crate::update_controller::cutover_object_probe_handled(&provider_registry).await? {
        return Ok(());
    }
    // Stopped during the setup: close what it opened, and open nothing more.
    if stopped_while_starting() {
        if let Some(runtime) = &approved_provider_runtime {
            crate::provider_install::shutdown_approved_providers(runtime, &provider_registry).await;
        }
        let result = finish_gateway_result(
            Ok(()),
            &mut collaboration_service,
            &mut carrier_service,
            None,
            &provider_registry,
        )
        .await;
        enclave::shutdown_host_enclaves(enclaves.as_ref());
        return result;
    }
    let _dev_receipt = record_dev_mode_loopback_carrier(&data_dir, carrier_service.as_ref()).await;
    // Kept until this function ends, so the look at what the owner says goes on.
    let built_webspaces =
        crate::built_webspaces::open_in_home(&data_dir, &provider_registry, enclaves.as_ref())
            .await;
    if let Some(people) = collaboration_context.discovery_service.clone() {
        use crate::built_webspaces::{by_did::Shelf, open_by_did};
        let shelf = Shelf::new(&data_dir, &provider_registry, people);
        open_by_did(&provider_registry, shelf, built_webspaces.is_some()).await;
    }
    let provider_updates = approved_provider_runtime.as_ref().map(|runtime| {
        crate::provider_install::watch_updates(runtime, &provider_registry, &data_dir)
    });
    // Only the Home gateway owns the public IPFS store.
    let public_ipfs = crate::public_ipfs_store::PublicIpfsSupervisor::spawn(
        provider_registry.clone(),
        data_dir.clone(),
    );
    let shutdown_registry = provider_registry.clone();
    let server = api::gateway::start_gateway_server_with_ready(
        &addr,
        Some(provider_registry.clone()),
        collaboration_context,
        cache_path,
        data_dir.clone(),
        on_ready,
    );
    #[cfg(unix)]
    let server_result = match restart_archives {
        Some(archives) => archives.serve(server).await,
        None => server.await,
    };
    #[cfg(not(unix))]
    let server_result = server.await;
    if let Some(provider_updates) = provider_updates {
        provider_updates.shutdown().await;
    }
    if let Some(runtime) = &approved_provider_runtime {
        crate::provider_install::shutdown_approved_providers(runtime, &shutdown_registry).await;
    }
    drop(shutdown_registry);
    drop(approved_provider_runtime);
    let result = finish_gateway_result(
        server_result,
        &mut collaboration_service,
        &mut carrier_service,
        Some(PublicIpfsTeardown {
            supervisor: public_ipfs,
            registry: &provider_registry,
            data_dir: &data_dir,
        }),
        &provider_registry,
    )
    .await;
    enclave::shutdown_host_enclaves(enclaves.as_ref());
    result
}

async fn run_gateway_public<F, Fut, P>(
    addr: String,
    cache_dir: Option<PathBuf>,
    publish: Option<PathBuf>,
    setup_control_plane: F,
    prepare_files: P,
) -> anyhow::Result<()>
where
    F: Fn() -> Fut + Copy + Send + Sync + 'static,
    Fut: Future<Output = anyhow::Result<GatewayControlPlane>> + Send,
    P: FnOnce(&Path) -> anyhow::Result<()>,
{
    eprintln!(
        "[gateway] ElastOS {} starting public gateway on {}",
        ELASTOS_VERSION, addr
    );

    let data_dir = default_data_dir();
    let _host_guard =
        crate::host_lock::start_host_for_agents(&data_dir, "gateway-public", &addr, |_| {
            prepare_files(&data_dir)?;
            Ok(())
        })?;
    crate::host_lock::spawn_installed_binary_supersession_watch(&data_dir, "gateway-public");
    verify_ready_at_start(&data_dir)?;
    let enclaves = enclave::start_host_enclaves(&data_dir);
    #[cfg(all(
        test,
        not(elastos_unsupported_os_check),
        any(target_arch = "x86_64", target_arch = "aarch64"),
        any(target_os = "linux", target_os = "macos")
    ))]
    let _proof = host_shutdown::activate(enclaves.as_ref(), &data_dir);
    let components_path = data_dir.join("components.json");
    if !components_path.exists() {
        anyhow::bail!(
            say!("cli.components_json_not_found_at_components_path"),
            components_path = components_path.display()
        );
    }

    let bind_addr = addr.replace("127.0.0.1", "0.0.0.0");

    let components_data = tokio::fs::read_to_string(&components_path).await?;
    let registry: setup::ComponentsManifest = serde_json::from_str(&components_data)?;
    let mut teardown = None;

    let Some(GatewayControlPlane {
        provider_registry,
        approved_provider_runtime,
        host_helpers: _host_helpers,
        mut carrier_service,
        collaboration_context,
        mut collaboration_service,
    }) = crate::stop_request::setup_or_stop(setup_control_plane()).await?
    else {
        stopped_while_starting();
        enclave::shutdown_host_enclaves(enclaves.as_ref());
        return Ok(());
    };
    let started = approved_provider_runtime
        .as_ref()
        .filter(|_| !stopped_while_starting());
    let provider_updates = started.map(|runtime| {
        crate::provider_install::watch_updates(runtime, &provider_registry, &data_dir)
    });
    let run_result: anyhow::Result<()> = async {
        if stopped_while_starting() {
            return Ok(());
        }
        // Only tunnel setup is replaced. All hosts run the teardown below.
        #[cfg(all(
            test,
            not(elastos_unsupported_os_check),
            any(target_arch = "x86_64", target_arch = "aarch64"),
            any(target_os = "linux", target_os = "macos")
        ))]
        if _proof.is_some() {
            return wait_for_gateway_stop().await;
        }
        for external in ["ipfs-provider", "kubo"] {
            if registry.external.contains_key(external) {
                eprintln!("[gateway] ensuring external '{}'", external);
                supervisor_require_ok(
                    &supervisor::Supervisor::new(data_dir.clone(), registry.clone()),
                    supervisor::SupervisorRequest::DownloadExternal {
                        name: external.to_string(),
                        platform: setup::detect_platform(),
                    },
                )
                .await?;
            }
        }
        register_installed_ipfs_provider(&data_dir, &provider_registry).await?;

        let mut sup_inner = supervisor::Supervisor::new(data_dir.clone(), registry);
        sup_inner.set_provider_registry(provider_registry.clone());
        if let Some(port) = collaboration_context.chat_product_port.clone() {
            sup_inner.set_collaboration_chat_product_port(port);
        }
        if let Some(port) = collaboration_context.presence_product_port.clone() {
            sup_inner.set_collaboration_presence_product_port(port);
        }
        if let Some(endpoint) = collaboration_context.carrier_endpoint.clone() {
            sup_inner.set_carrier_endpoint(endpoint);
        }
        if let Some(service) = collaboration_context.discovery_service.clone() {
            sup_inner.set_collaboration_discovery_service(service);
        }
        // Infrastructure trust domain: gateway capsules (ipfs-provider, tunnel-provider)
        // are trusted service-plane components, not user application capsules.  They run
        // under runtime/service authority and are explicitly outside the user shell
        // approval model.  No CapabilityManager or PendingRequestStore is attached —
        // if an infrastructure capsule ever requests a capability, the bridge returns
        // a clear "infrastructure_capsule" denial rather than silently granting.
        let sup = Arc::new(sup_inner);

        eprintln!(
        "[gateway] Trust domain: infrastructure (service-plane capsules, no user shell approval)"
    );

        let (tunnel_capsules, tunnel_externals) =
            sup.resolve_launch_plan("tunnel-provider").await?;

        let mut externals = Vec::<String>::new();
        for ext in tunnel_externals {
            if !externals.contains(&ext) {
                externals.push(ext);
            }
        }

        let mut capsules = Vec::<String>::new();
        for cap in tunnel_capsules {
            if !capsules.contains(&cap) {
                capsules.push(cap);
            }
        }

        for ext in &externals {
            eprintln!("[gateway] ensuring external '{}'", ext);
            supervisor_require_ok(
                &sup,
                supervisor::SupervisorRequest::DownloadExternal {
                    name: ext.clone(),
                    platform: setup::detect_platform(),
                },
            )
            .await?;
        }

        for cap in &capsules {
            eprintln!("[gateway] ensuring capsule '{}'", cap);
            supervisor_require_ok(
                &sup,
                supervisor::SupervisorRequest::EnsureCapsule { name: cap.clone() },
            )
            .await?;
        }

        let mut handles = Vec::<String>::new();
        let mut tunnel_host_ip: Option<String> = None;
        for cap in &capsules {
            eprintln!("[gateway] launching infrastructure capsule '{}'", cap);
            let resp = supervisor_require_ok(
                &sup,
                supervisor::SupervisorRequest::LaunchCapsule {
                    name: cap.clone(),
                    admitted_cid: None,
                    guest_payload: serde_json::json!({}),
                    interactive: false,
                    capsule_args: Vec::new(),
                    principal_id: None,
                },
            )
            .await?;
            let handle = resp
                .handle
                .ok_or_else(|| anyhow::anyhow!("launch response missing handle for '{}'", cap))?;
            if cap == "tunnel-provider" {
                tunnel_host_ip = resp.path.clone();
            }
            handles.push(handle);
        }

        let (effective_addr, shutdown) =
            start_public_gateway(&sup, &handles, bind_addr, cache_dir).await?;
        teardown = Some((sup.clone(), handles));

        tell!(
            "cli.gateway_http_effective_addr",
            effective_addr = effective_addr
        );

        let port = effective_addr.rsplit(':').next().unwrap_or("8090");
        let tunnel_target = if let Some(ref host_ip) = tunnel_host_ip {
            format!("http://{}:{}", host_ip, port)
        } else {
            format!("http://{}", effective_addr)
        };

        eprintln!("[gateway] requesting public tunnel for {}", tunnel_target);
        let tunnel_resp = provider_send_raw_retry(
            &provider_registry,
            "tunnel",
            &serde_json::json!({
                "op": "start",
                "target": tunnel_target,
            }),
            std::time::Duration::from_secs(30),
        )
        .await?;
        eprintln!("[gateway] tunnel-provider start: {}", tunnel_resp);
        let url =
            wait_for_public_tunnel_url(&provider_registry, std::time::Duration::from_secs(90))
                .await?;
        let public_base = format!("{}/", url.trim_end_matches('/'));
        let public_apps = api::browser_capsules::list_launchable_browser_capsules_async(&data_dir)
            .await
            .into_iter()
            .map(|app| app.name)
            .collect::<Vec<_>>();
        let hosted_apps = crate::browser_app_hosts::record_ephemeral_browser_app_urls(
            &data_dir,
            public_apps.iter().map(String::as_str),
            Some(&public_base),
        )
        .unwrap_or_default();
        tell!("cli.public_url_public_base", public_base = public_base);
        for hosted in hosted_apps
            .iter()
            .filter(|hosted| hosted.canonical_url.is_some())
        {
            tell!(
                "cli.hosted_app_app_canonical_url",
                app = hosted.app,
                canonical_url = hosted.canonical_url.as_deref().unwrap_or_default()
            );
        }

        if let Some(ref publish_path) = publish {
            match publish_to_content_availability(&provider_registry, publish_path).await {
                Ok(cid) => {
                    let filename = publish_path
                        .file_name()
                        .map(|n| n.to_string_lossy().to_string())
                        .unwrap_or_else(|| "file".to_string());
                    let install_url = format!("{}s/{}/{}", public_base, cid, filename);

                    println!();
                    tell!(
                        "cli.install_curl_fssl_install_url_bash",
                        install_url = install_url
                    );
                }
                Err(e) => {
                    eprintln!("[gateway] failed to publish {:?}: {}", publish_path, e);
                    tell!(
                        "cli.installer_url_template_public_base_s_install",
                        public_base = public_base
                    );
                }
            }
        }

        eprintln!("[gateway] runtime gateway running; press Ctrl+C to stop");
        tokio::select! {
            _ = shutdown => {}
            result = wait_for_gateway_stop() => result?,
        }
        let _ = crate::browser_app_hosts::record_ephemeral_browser_app_urls(
            &data_dir,
            public_apps.iter().map(String::as_str),
            None,
        );
        Ok(())
    }
    .await;
    // Tunnel setup can also fail after the HTTP gateway starts.
    let run_result = if let Some((sup, handles)) = teardown {
        run_result.and(stop_public_gateway(&sup, &handles).await)
    } else {
        run_result
    };
    if let Some(provider_updates) = provider_updates {
        provider_updates.shutdown().await;
    }
    if let Some(runtime) = &approved_provider_runtime {
        crate::provider_install::shutdown_approved_providers(runtime, &provider_registry).await;
    }
    drop(approved_provider_runtime);
    let result = finish_gateway_result(
        run_result,
        &mut collaboration_service,
        &mut carrier_service,
        None,
        &provider_registry,
    )
    .await;
    enclave::shutdown_host_enclaves(enclaves.as_ref());
    result
}

/// Own cleanup from the last capsule launch until the caller takes over the
/// running gateway. A refused bind must release the tunnel's provider route.
pub(crate) async fn start_public_gateway(
    sup: &supervisor::Supervisor,
    handles: &[String],
    addr: String,
    cache_dir: Option<PathBuf>,
) -> anyhow::Result<(String, impl Future<Output = ()> + Send + 'static)> {
    let start = async {
        let shutdown = api::gateway::shutdown_signal()?;
        let response = supervisor_require_ok(
            sup,
            supervisor::SupervisorRequest::StartGateway {
                addr: addr.clone(),
                cache_dir: cache_dir.map(|p| p.to_string_lossy().to_string()),
            },
        )
        .await?;
        Ok((response.path.unwrap_or(addr), shutdown))
    }
    .await;
    if start.is_err() {
        let _ = stop_public_gateway(sup, handles).await;
    }
    start
}

async fn wait_for_gateway_stop() -> anyhow::Result<()> {
    let stop = crate::api::server::host_stop_signal()?;
    #[cfg(all(
        test,
        not(elastos_unsupported_os_check),
        any(target_arch = "x86_64", target_arch = "aarch64"),
        any(target_os = "linux", target_os = "macos")
    ))]
    tests::note_gateway_shutdown_ready("armed");
    stop.await;
    Ok(())
}

pub(crate) async fn stop_public_gateway(
    sup: &supervisor::Supervisor,
    handles: &[String],
) -> anyhow::Result<()> {
    #[cfg(unix)]
    let result = sup.shutdown_gateway().await;
    #[cfg(not(unix))]
    let result = Ok(());
    for handle in handles.iter().rev() {
        let _ = sup
            .handle_request(supervisor::SupervisorRequest::StopCapsule {
                handle: handle.clone(),
            })
            .await;
    }
    result
}

/// The Home gateway's public IPFS supervisor, with what its stop needs.
struct PublicIpfsTeardown<'a> {
    supervisor: crate::public_ipfs_store::PublicIpfsSupervisor,
    registry: &'a provider::ProviderRegistry,
    data_dir: &'a Path,
}

async fn finish_gateway_result(
    run_result: anyhow::Result<()>,
    service: &mut Option<crate::collaboration_startup::CollaborationRuntimeService>,
    carrier_service: &mut Option<crate::carrier::CarrierRuntimeService>,
    public_ipfs: Option<PublicIpfsTeardown<'_>>,
    registry: &provider::ProviderRegistry,
) -> anyhow::Result<()> {
    if let Some(public_ipfs) = public_ipfs {
        public_ipfs
            .supervisor
            .shutdown(public_ipfs.registry, public_ipfs.data_dir)
            .await;
    }
    let shutdown_result = shutdown_collaboration_service(service).await;
    let carrier_shutdown = shutdown_carrier_service(carrier_service).await;
    end_helper_programs(registry).await;
    run_result?;
    shutdown_result.and(carrier_shutdown)
}

/// Ends every helper program that is still there. They would also end when the
/// last holder lets go of the registry, but parts of Home, such as Community,
/// hold the registry that holds them. A process waits for its helper programs
/// before it ends, so it would then go on for ever.
async fn end_helper_programs(registry: &provider::ProviderRegistry) {
    use futures_util::future::join_all;
    let routes = provider::RESERVED_SUB_NAMES.iter();
    let targets = provider::RESERVED_RUNTIME_PROVIDER_TARGETS.iter();
    let (routes, targets) = tokio::join!(
        join_all(routes.map(|route| registry.unregister_sub_provider(route))),
        join_all(targets.map(|target| registry.unregister_runtime_provider_target(target))),
    );
    for error in routes.into_iter().chain(targets).filter_map(Result::err) {
        tracing::warn!(%error, "a helper program did not end in order");
    }
}

async fn shutdown_collaboration_service(
    service: &mut Option<crate::collaboration_startup::CollaborationRuntimeService>,
) -> anyhow::Result<()> {
    if let Some(service) = service.as_mut() {
        service.shutdown().await?;
    }
    *service = None;
    Ok(())
}

async fn shutdown_carrier_service(
    service: &mut Option<crate::carrier::CarrierRuntimeService>,
) -> anyhow::Result<()> {
    if let Some(service) = service.as_mut() {
        service.shutdown().await?;
    }
    *service = None;
    Ok(())
}

async fn register_installed_ipfs_provider(
    data_dir: &Path,
    registry: &Arc<provider::ProviderRegistry>,
) -> anyhow::Result<()> {
    let ipfs_binary =
        resolve_verified_native_provider_binary_with_data_dir(data_dir, "ipfs-provider")?
            .ok_or_else(|| {
                anyhow::anyhow!(say!("cli.ipfs_provider_not_found_install_with_elastos"))
            })?;

    // Public startup may already own an IPFS slot from the control plane. Verify
    // the selected artifact before retiring it, then await the reserved slot's
    // shutdown before starting one replacement with the Gateway Init role.
    registry
        .unregister_sub_provider("ipfs")
        .await
        .map_err(|error| {
            anyhow::anyhow!(
                say!("cli.failed_to_retire_existing_ipfs_provider_error"),
                error = error
            )
        })?;
    let config = crate::ipfs::ipfs_provider_config(crate::ipfs::IpfsHostRole::Gateway);
    let bridge = provider::ProviderBridge::spawn_ipfs(
        &checked_native_provider_with_data_dir(data_dir, &ipfs_binary),
        config,
        data_dir,
    )
    .await
    .map_err(|e| anyhow::anyhow!(say!("cli.failed_to_spawn_ipfs_provider_value"), value = e))?;
    let ipfs_provider: Arc<dyn provider::Provider> = Arc::new(
        provider::CapsuleProvider::with_scheme(Arc::new(bridge), "ipfs"),
    );
    registry
        .register_sub_provider("ipfs", ipfs_provider)
        .await
        .map_err(|e| {
            anyhow::anyhow!(
                say!("cli.failed_to_register_elastos_ipfs_sub_provider"),
                value = e
            )
        })
}

async fn supervisor_require_ok(
    sup: &supervisor::Supervisor,
    req: supervisor::SupervisorRequest,
) -> anyhow::Result<supervisor::SupervisorResponse> {
    let resp = sup.handle_request(req).await;
    if resp.status != "ok" {
        anyhow::bail!(
            "{}",
            resp.error
                .unwrap_or_else(|| "supervisor request failed".to_string())
        );
    }
    Ok(resp)
}

async fn provider_send_raw_retry(
    registry: &Arc<provider::ProviderRegistry>,
    scheme: &str,
    request: &serde_json::Value,
    timeout: std::time::Duration,
) -> anyhow::Result<serde_json::Value> {
    let started = std::time::Instant::now();
    let last_err = loop {
        match registry.send_raw(scheme, request).await {
            Ok(value) => return Ok(value),
            Err(err) => {
                let message = err.to_string();
                if started.elapsed() >= timeout {
                    break message;
                }
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    };
    anyhow::bail!(
        "provider '{}' did not become ready within {:?}: {}",
        scheme,
        timeout,
        last_err
    )
}

async fn wait_for_public_tunnel_url(
    registry: &Arc<provider::ProviderRegistry>,
    timeout: std::time::Duration,
) -> anyhow::Result<String> {
    let started = std::time::Instant::now();
    let mut last_log_seen: Option<String> = None;

    loop {
        let status = provider_send_raw_retry(
            registry,
            "tunnel",
            &serde_json::json!({ "op": "status" }),
            std::time::Duration::from_secs(5),
        )
        .await?;

        let data = status
            .get("data")
            .cloned()
            .unwrap_or(serde_json::Value::Null);
        let running = data
            .get("running")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let url = data.get("url").and_then(|u| u.as_str());
        let last_log = data
            .get("last_log")
            .and_then(|l| l.as_str())
            .map(ToOwned::to_owned);

        if let Some(url) = url {
            return Ok(url.to_string());
        }

        if let Some(log) = last_log.clone() {
            if last_log_seen.as_deref() != Some(log.as_str()) {
                eprintln!("[gateway] tunnel: {}", log);
                last_log_seen = Some(log);
            }
        }

        if !running {
            anyhow::bail!(
                "tunnel-provider exited before publishing a public URL{}",
                last_log_seen
                    .as_deref()
                    .map(|log| format!(": {}", log))
                    .unwrap_or_default()
            );
        }

        if started.elapsed() >= timeout {
            anyhow::bail!(
                "timed out waiting for public URL{}",
                last_log_seen
                    .as_deref()
                    .map(|log| format!(" (last log: {})", log))
                    .unwrap_or_default()
            );
        }

        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    }
}

async fn publish_to_content_availability(
    registry: &Arc<provider::ProviderRegistry>,
    path: &Path,
) -> anyhow::Result<String> {
    let content = tokio::fs::read(path).await?;
    let filename = path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "file".to_string());
    let data_b64 = base64::engine::general_purpose::STANDARD.encode(&content);
    eprintln!(
        "[gateway] publishing {} ({} bytes) through content availability...",
        filename,
        content.len()
    );
    let resp = provider_send_raw_retry(
        registry,
        "content",
        &serde_json::json!({
            "op": "publish",
            "kind": "directory",
            "object_kind": "release",
            "files": [{ "path": filename, "data": data_b64 }],
            "pin": true,
        }),
        std::time::Duration::from_secs(30),
    )
    .await?;
    let cid = resp
        .get("data")
        .and_then(|d| d.get("cid"))
        .and_then(|c| c.as_str())
        .ok_or_else(|| anyhow::anyhow!("no CID in content provider response: {}", resp))?;
    eprintln!("[gateway] published {} as CID {}", filename, cid);
    Ok(cid.to_string())
}

#[cfg(all(
    test,
    not(elastos_unsupported_os_check),
    any(target_arch = "x86_64", target_arch = "aarch64"),
    any(target_os = "linux", target_os = "macos")
))]
#[path = "../tests/fixtures/host_shutdown.rs"]
mod host_shutdown;

#[cfg(test)]
mod tests {
    use super::*;
    use elastos_runtime::provider::{Provider, ProviderError, ResourceRequest, ResourceResponse};
    use tokio::sync::Mutex;

    use std::sync::atomic::{AtomicBool, Ordering};

    #[cfg(unix)]
    #[test]
    fn dev_carrier_receipt_contains_only_loopback_routes() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("dev-carrier.json");
        let id = iroh::SecretKey::from_bytes(&[42; 32]).public();
        let other = iroh::EndpointAddr::new(id)
            .with_ip_addr("10.0.0.1:4242".parse()?)
            .with_ip_addr("192.0.2.1:4242".parse()?)
            .with_relay_url("https://relay.example/".parse()?);
        assert!(write_dev_carrier_receipt(&path, other.clone())?.is_none());
        assert!(!path.exists());
        let local = iroh::EndpointAddr::new(id)
            .with_ip_addr("127.0.0.1:4242".parse()?)
            .with_ip_addr("[::1]:4242".parse()?);
        let receipt =
            write_dev_carrier_receipt(&path, other.with_addrs(local.addrs.clone()))?.unwrap();
        let body: serde_json::Value = serde_json::from_slice(&std::fs::read(&path)?)?;
        assert_eq!(body["node_id"], id.to_string());
        assert_eq!(
            crate::carrier::decode_ticket_endpoints(body["connect_ticket"].as_str().unwrap()),
            vec![local]
        );
        drop(receipt);
        assert!(!path.exists());
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn dev_carrier_receipt_replaces_links_with_a_private_file() -> anyhow::Result<()> {
        use std::os::unix::fs::{symlink, PermissionsExt};
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("dev-carrier.json");
        let target = dir.path().join("other");
        std::fs::write(&target, b"unchanged")?;
        symlink(&target, &path)?;
        let addr = iroh::EndpointAddr::new(iroh::SecretKey::from_bytes(&[42; 32]).public())
            .with_ip_addr("127.0.0.1:4242".parse()?);
        let _previous = write_dev_carrier_receipt(&path, addr.clone())?.unwrap();
        assert_eq!(std::fs::read(target)?, b"unchanged");
        let metadata = path.symlink_metadata()?;
        assert!(metadata.is_file());
        assert_eq!(metadata.permissions().mode() & 0o777, 0o600);
        let old = dir.path().join("previous");
        std::fs::hard_link(&path, &old)?;
        let original = std::fs::read(&old)?;
        let _current =
            write_dev_carrier_receipt(&path, addr.with_ip_addr("[::1]:4243".parse()?))?.unwrap();
        assert_eq!(std::fs::read(old)?, original);
        assert_ne!(std::fs::read(path)?, original);
        Ok(())
    }

    #[tokio::test]
    async fn gateway_discards_stale_dev_carrier_receipt_without_an_endpoint() {
        let dir = tempfile::tempdir().unwrap();
        let receipt = dir.path().join("dev-carrier.json");
        std::fs::write(&receipt, b"stale").unwrap();
        let _receipt = record_dev_mode_loopback_carrier(dir.path(), None).await;
        assert!(!receipt.exists());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn gateway_entry_refuses_managed_root_before_bootstrap() {
        use elastos_common::test_process::TestCommand as _;
        // run_gateway_direct reads this process's data directory. The child
        // half proves the refusal; a suite run must not mark the real home.
        if std::env::var_os("GATEWAY_MANAGED_ROOT_FIXTURE").is_some() {
            gateway_entry_managed_root().await;
            return;
        }
        let home = tempfile::tempdir().unwrap();
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "gateway_cmd::tests::gateway_entry_refuses_managed_root_before_bootstrap",
                "--nocapture",
            ])
            .env("HOME", home.path())
            .env("XDG_DATA_HOME", home.path())
            .env("GATEWAY_MANAGED_ROOT_FIXTURE", "1")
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
    async fn gateway_entry_managed_root() {
        let data = default_data_dir();
        assert!(data.starts_with(PathBuf::from(std::env::var_os("HOME").unwrap())));
        std::fs::create_dir_all(data.join("managed-install")).unwrap();
        let mut refusals = Vec::new();
        for with_key in [false, true] {
            let key_path = data.join("identity/device.key");
            let before = with_key.then(|| {
                let key = elastos_identity::load_or_create_device_key(&data).unwrap();
                (
                    std::fs::read(&key_path).unwrap(),
                    elastos_identity::derive_did(&key).1,
                )
            });
            for public in [false, true] {
                let error = run_gateway_direct(
                    "127.0.0.1:0".into(),
                    public,
                    None,
                    None,
                    || async { anyhow::bail!("unexpected control plane setup") },
                    |_| anyhow::bail!("unexpected file preparation"),
                    None,
                )
                .await
                .unwrap_err();
                refusals.push(error);
                match &before {
                    None => assert!(!key_path.exists()),
                    Some((bytes, did)) => {
                        assert_eq!(&std::fs::read(&key_path).unwrap(), bytes);
                        let key = elastos_identity::load_or_create_device_key(&data).unwrap();
                        assert_eq!(&elastos_identity::derive_did(&key).1, did);
                    }
                }
            }
        }
        for error in refusals {
            assert!(
                error.to_string().contains("separate data root"),
                "{error:#}"
            );
        }
    }

    #[tokio::test]
    async fn browser_home_public_mode_refuses_before_provider_setup() {
        async fn forbidden_setup() -> anyhow::Result<GatewayControlPlane> {
            panic!("Browser Home must refuse public mode before provider setup")
        }
        let error = run_gateway_direct_with_ready(
            "127.0.0.1:8090".into(),
            true,
            None,
            None,
            forbidden_setup,
            |_| panic!("prepare ran before the public-mode refusal"),
            Some(|_| {}),
        )
        .await
        .unwrap_err();
        assert!(error
            .to_string()
            .contains("Home browser launch requires a local gateway"));
    }

    #[cfg(unix)]
    struct ExistingGatewayIpfs {
        retired: std::path::PathBuf,
        fail_shutdown: bool,
        shutdown_calls: std::sync::atomic::AtomicUsize,
    }

    #[cfg(unix)]
    #[async_trait::async_trait]
    impl Provider for ExistingGatewayIpfs {
        async fn handle(&self, _: ResourceRequest) -> Result<ResourceResponse, ProviderError> {
            Err(ProviderError::Provider(
                "fixture has no resource operations".into(),
            ))
        }
        fn schemes(&self) -> Vec<&'static str> {
            vec!["ipfs"]
        }
        fn name(&self) -> &'static str {
            "existing-gateway-ipfs-fixture"
        }
        async fn send_raw(
            &self,
            request: &serde_json::Value,
        ) -> Result<serde_json::Value, ProviderError> {
            assert_eq!(request, &serde_json::json!({"op":"fixture_probe"}));
            Ok(serde_json::json!({"status":"ok", "fixture":"previous-ipfs-slot"}))
        }
        async fn shutdown(&self) -> Result<(), ProviderError> {
            self.shutdown_calls.fetch_add(1, Ordering::SeqCst);
            if self.fail_shutdown {
                return Err(ProviderError::Provider("fixture shutdown refused".into()));
            }
            std::fs::write(&self.retired, b"settled").unwrap();
            Ok(())
        }
    }

    #[cfg(unix)]
    fn public_gateway_ipfs_fixture() -> tempfile::TempDir {
        let root = tempfile::tempdir().unwrap();
        let bin = root.path().join("bin");
        std::fs::create_dir(&bin).unwrap();
        let path = bin.join("ipfs-provider");
        // Side files sit beside the Home. A grant of the Home would cover the
        // device key, and the kernel will not run `#!/usr/bin/env`.
        let side = root.path().join("script-side");
        std::fs::create_dir(&side).unwrap();
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&side, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let need = side.join("needs-retirement");
        let retired = side.join("old-retired");
        let receipt = side.join("new-init.jsonl");
        crate::test_support::write_from_child(
            &path,
            format!(
                "\
#!/bin/sh
while IFS= read -r line; do
  case \"$line\" in
    *'\"op\":\"init\"'*)
      if [ -e '{need}' ] && [ ! -e '{retired}' ]; then exit 1; fi
      printf '%s\\n' \"$line\" >> '{receipt}'
      ;;
  esac
  printf '%s\\n' '{{\"status\":\"ok\"}}'
  case \"$line\" in
    *'\"op\":\"shutdown\"'*) break ;;
  esac
done
",
                need = need.display(),
                retired = retired.display(),
                receipt = receipt.display(),
            ),
            0o700,
        );
        let bytes = std::fs::read(&path).unwrap();
        let checksum = format!(
            "sha256:{}",
            hex::encode(elastos_runtime::signature::hash_content(&bytes))
        );
        // A real signed release names kubo beside ipfs-provider. The start
        // pins that program; this fixture does not run a daemon.
        let kubo_path = bin.join("kubo");
        crate::test_support::write_from_child(&kubo_path, b"#!/bin/sh\nexit 0\n", 0o700);
        let kubo_bytes = std::fs::read(&kubo_path).unwrap();
        let kubo_checksum = format!(
            "sha256:{}",
            hex::encode(elastos_runtime::signature::hash_content(&kubo_bytes))
        );
        let platform = setup::detect_platform();
        // A real signed release names this provider's bytes: release path,
        // size and CID, then a signed capsule record over that row.
        let manifest = serde_json::json!({"external":{
            "ipfs-provider":{
                "install_path":"bin/ipfs-provider",
                "provider_runtime":{"role":"provider", "substrate":"native", "execution":"native-provider",
                    "runtime_abi":"elastos.provider-stdio/v1", "provides":"elastos://ipfs/*"},
                "platforms":{platform.clone():{
                    "install_path":"bin/ipfs-provider",
                    "checksum":checksum,
                    "release_path":"ipfs-provider",
                    "size":bytes.len(),
                    "cid":crate::installed_release::tests::raw_cid(&bytes)
                }}
            },
            "kubo":{
                "install_path":"bin/kubo",
                "platforms":{platform:{
                    "install_path":"bin/kubo",
                    "checksum":kubo_checksum,
                    "release_path":"kubo",
                    "size":kubo_bytes.len(),
                    "cid":crate::installed_release::tests::raw_cid(&kubo_bytes)
                }}
            }
        }, "profiles":{}, "capsules":{}});
        std::fs::write(
            root.path().join("components.json"),
            serde_json::to_vec(&manifest).unwrap(),
        )
        .unwrap();
        // The gateway start admits ipfs-provider against this Home's signed
        // release. The release carries that provider's signed capsule record.
        crate::installed_release::tests::sign_native_test_install(root.path());
        root
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn public_gateway_ipfs_refresh_verifies_then_settles_before_one_gateway_init() {
        let heavy = crate::test_support::enter_heavy_test().await;
        for populated in [false, true] {
            let root = Arc::new(public_gateway_ipfs_fixture());
            let registry = Arc::new(provider::ProviderRegistry::new());
            heavy.keep_until_released(root.clone());
            let settling = registry.clone();
            heavy.on_release(async move {
                settling.unregister_sub_provider("ipfs").await.unwrap();
            });
            let previous = Arc::new(ExistingGatewayIpfs {
                retired: root.path().join("script-side/old-retired"),
                fail_shutdown: false,
                shutdown_calls: std::sync::atomic::AtomicUsize::new(0),
            });
            if populated {
                std::fs::write(
                    root.path().join("script-side/needs-retirement"),
                    b"owned slot",
                )
                .unwrap();
                registry
                    .register_sub_provider("ipfs", previous.clone())
                    .await
                    .unwrap();
            }
            crate::test_support::on_provider_runtime(register_installed_ipfs_provider(
                root.path(),
                &registry,
            ))
            .await
            .unwrap();
            assert_eq!(
                previous.shutdown_calls.load(Ordering::SeqCst),
                usize::from(populated)
            );
            let receipt =
                std::fs::read_to_string(root.path().join("script-side/new-init.jsonl")).unwrap();
            assert_eq!(receipt.lines().count(), 1);
            let init: serde_json::Value = serde_json::from_str(&receipt).unwrap();
            assert_eq!(init["op"], "init");
            assert_eq!(init["config"]["base_path"], "");
            assert!(init["config"]["extra"].get("data_dir").is_none());
            assert_eq!(
                init["config"]["extra"],
                serde_json::json!({"runtime_host_role":"gateway"})
            );
            assert!(registry
                .register_sub_provider("ipfs", previous.clone())
                .await
                .is_err());
            registry.unregister_sub_provider("ipfs").await.unwrap();
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn public_gateway_ipfs_refresh_refusals_preserve_custody_and_reservation() {
        for corrupt in [true, false] {
            let root = public_gateway_ipfs_fixture();
            let registry = Arc::new(provider::ProviderRegistry::new());
            let previous = Arc::new(ExistingGatewayIpfs {
                retired: root.path().join("script-side/old-retired"),
                fail_shutdown: !corrupt,
                shutdown_calls: std::sync::atomic::AtomicUsize::new(0),
            });
            registry
                .register_sub_provider("ipfs", previous.clone())
                .await
                .unwrap();
            if corrupt {
                std::fs::write(
                    root.path().join("bin/ipfs-provider"),
                    b"corrupt pinned bytes",
                )
                .unwrap();
            }
            for _ in 0..2 {
                assert!(register_installed_ipfs_provider(root.path(), &registry)
                    .await
                    .is_err());
                assert!(!root.path().join("script-side/new-init.jsonl").exists());
                assert!(!root.path().join("script-side/old-retired").exists());
                assert!(registry
                    .register_sub_provider("ipfs", previous.clone())
                    .await
                    .is_err());
                if corrupt {
                    let selected = registry
                        .send_raw("ipfs", &serde_json::json!({"op":"fixture_probe"}))
                        .await
                        .unwrap();
                    assert_eq!(
                        selected,
                        serde_json::json!({"status":"ok", "fixture":"previous-ipfs-slot"})
                    );
                    assert_eq!(previous.shutdown_calls.load(Ordering::SeqCst), 0);
                }
            }
            if !corrupt {
                assert_eq!(previous.shutdown_calls.load(Ordering::SeqCst), 2);
                assert!(registry
                    .send_raw("ipfs", &serde_json::json!({"op":"fixture_probe"}))
                    .await
                    .is_err());
            }
        }
    }

    struct MockContentProvider {
        requests: Mutex<Vec<serde_json::Value>>,
    }

    #[async_trait::async_trait]
    impl Provider for MockContentProvider {
        async fn handle(
            &self,
            _request: ResourceRequest,
        ) -> Result<ResourceResponse, ProviderError> {
            Err(ProviderError::Provider(
                "mock content provider only supports raw requests".into(),
            ))
        }

        fn schemes(&self) -> Vec<&'static str> {
            Vec::new()
        }

        fn name(&self) -> &'static str {
            "mock-content-provider"
        }

        async fn send_raw(
            &self,
            request: &serde_json::Value,
        ) -> Result<serde_json::Value, ProviderError> {
            self.requests.lock().await.push(request.clone());
            Ok(serde_json::json!({
                "status": "ok",
                "data": {
                    "cid": "bafybeigdyrzt5sfp7udm7hu76uh7y26nf3efuylqabf3oclgtqy55fbzdi"
                }
            }))
        }
    }

    #[tokio::test]
    async fn gateway_publish_uses_content_provider_release_shape() {
        let temp = tempfile::tempdir().unwrap();
        let installer = temp.path().join("install.sh");
        tokio::fs::write(&installer, b"#!/bin/sh\n").await.unwrap();

        let registry = Arc::new(provider::ProviderRegistry::new());
        let content = Arc::new(MockContentProvider {
            requests: Mutex::new(Vec::new()),
        });
        registry
            .register_sub_provider("content", content.clone())
            .await
            .unwrap();

        let cid = publish_to_content_availability(&registry, &installer)
            .await
            .unwrap();

        assert_eq!(
            cid,
            "bafybeigdyrzt5sfp7udm7hu76uh7y26nf3efuylqabf3oclgtqy55fbzdi"
        );
        let requests = content.requests.lock().await;
        assert_eq!(requests.len(), 1);
        let request = &requests[0];
        assert_eq!(request["op"], "publish");
        assert_eq!(request["kind"], "directory");
        assert_eq!(request["object_kind"], "release");
        assert_eq!(request["pin"], true);
        assert_eq!(request["files"][0]["path"], "install.sh");
        let data = request["files"][0]["data"].as_str().unwrap();
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(data)
            .unwrap();
        assert_eq!(bytes, b"#!/bin/sh\n");
    }

    #[tokio::test]
    async fn gateway_success_and_error_both_await_collaboration_shutdown() {
        for (run_result, expect_error) in [
            (Ok(()), false),
            (Err(anyhow::anyhow!("gateway failed")), true),
        ] {
            let collaboration_stopped = Arc::new(AtomicBool::new(false));
            let carrier_stopped = Arc::new(AtomicBool::new(false));
            let mut collaboration_service = Some(
                crate::collaboration_startup::CollaborationRuntimeService::test_pending_service(
                    collaboration_stopped.clone(),
                ),
            );
            let mut carrier_service =
                Some(crate::carrier::CarrierRuntimeService::test_pending_service(
                    carrier_stopped.clone(),
                ));
            let result = finish_gateway_result(
                run_result,
                &mut collaboration_service,
                &mut carrier_service,
                None,
                &provider::ProviderRegistry::new(),
            )
            .await;
            assert!(collaboration_service.is_none());
            assert!(carrier_service.is_none());
            assert!(collaboration_stopped.load(Ordering::SeqCst));
            assert!(carrier_stopped.load(Ordering::SeqCst));
            assert_eq!(result.is_err(), expect_error);
        }
    }

    /// Counts how often it was told to end, and holds the registry it is in, as
    /// a part of Home does that sends through other helpers.
    struct HelperInsideTheRegistry {
        ended: Arc<std::sync::atomic::AtomicUsize>,
        _registry: Arc<provider::ProviderRegistry>,
    }

    #[async_trait::async_trait]
    impl provider::Provider for HelperInsideTheRegistry {
        async fn handle(
            &self,
            _: provider::ResourceRequest,
        ) -> Result<provider::ResourceResponse, provider::ProviderError> {
            Err(provider::ProviderError::Provider("not used here".into()))
        }
        fn schemes(&self) -> Vec<&'static str> {
            Vec::new()
        }
        fn name(&self) -> &'static str {
            "helper-inside-the-registry"
        }
        async fn shutdown(&self) -> Result<(), provider::ProviderError> {
            self.ended.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }

    #[tokio::test]
    async fn a_stopped_gateway_ends_its_helpers_although_one_holds_the_registry() {
        let registry = Arc::new(provider::ProviderRegistry::new());
        let ended = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let helper = || {
            Arc::new(HelperInsideTheRegistry {
                ended: ended.clone(),
                _registry: registry.clone(),
            })
        };
        for route in ["chain", "model", "wallet"] {
            registry
                .register_sub_provider(route, helper())
                .await
                .unwrap();
        }
        registry
            .register_runtime_provider_target("media", helper())
            .await
            .unwrap();
        let done = finish_gateway_result(Ok(()), &mut None, &mut None, None, &registry).await;
        assert!(done.is_ok());
        assert_eq!(ended.load(Ordering::SeqCst), 4);
        assert!(registry.sub_provider_schemes().await.is_empty());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn public_gateway_finish_stops_the_public_store() {
        use crate::public_ipfs_store::tests::{no_configure, record_consent, FakeStore};
        use crate::public_ipfs_store::{PublicIpfsSupervisor, PUBLIC_IPFS_TARGET};

        let dir = crate::protected_content_config::tests::safe_ancestor_tempdir();
        let data_dir = dir.path().join("data");
        crate::protected_content_config::tests::owner_only_dir(&data_dir);
        // A5: a Home that offers sharing runs the store.
        crate::public_metadata_consent::tests::open_public_metadata_gate(&data_dir);
        let store = FakeStore::install(&data_dir, no_configure());
        record_consent(
            &data_dir,
            crate::public_metadata_consent::ConsentState::Enabled,
        )
        .await;
        let registry = Arc::new(provider::ProviderRegistry::new());
        let supervisor = PublicIpfsSupervisor::spawn(registry.clone(), data_dir.clone());
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while !registry
            .has_ready_runtime_provider_target(PUBLIC_IPFS_TARGET)
            .await
        {
            assert!(
                std::time::Instant::now() < deadline,
                "the store never started"
            );
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }

        let result = finish_gateway_result(
            Ok(()),
            &mut None,
            &mut None,
            Some(PublicIpfsTeardown {
                supervisor,
                registry: &registry,
                data_dir: &data_dir,
            }),
            &registry,
        )
        .await;
        assert!(result.is_ok());
        assert!(
            !registry
                .has_ready_runtime_provider_target(PUBLIC_IPFS_TARGET)
                .await
        );
        assert_eq!(store.launches(), 1);
        assert_eq!(
            store
                .last()
                .shutdown_calls
                .load(std::sync::atomic::Ordering::SeqCst),
            1
        );
    }

    #[cfg(all(
        not(elastos_unsupported_os_check),
        any(target_arch = "x86_64", target_arch = "aarch64"),
        any(target_os = "linux", target_os = "macos")
    ))]
    pub(super) fn note_gateway_shutdown_ready(url: &str) {
        let Some(path) = std::env::var_os("ELASTOS_ENCLAVE_REPORT") else {
            return;
        };
        std::fs::write(std::path::Path::new(&path).join("host-ready"), url)
            .expect("record gateway readiness");
    }

    #[cfg(all(
        not(elastos_unsupported_os_check),
        any(target_arch = "x86_64", target_arch = "aarch64"),
        any(target_os = "linux", target_os = "macos")
    ))]
    #[tokio::test]
    async fn gateway_direct_sigint_wipes_host_enclave_before_exit() {
        if std::env::var_os("ELASTOS_ENCLAVE_SHUTDOWN_CHILD").is_some() {
            gateway_shutdown_child(false).await;
            return;
        }
        prove_gateway_signal(
            "gateway_cmd::tests::gateway_direct_sigint_wipes_host_enclave_before_exit",
            "gateway",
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
    async fn gateway_direct_sigterm_wipes_host_enclave_before_exit() {
        if std::env::var_os("ELASTOS_ENCLAVE_SHUTDOWN_CHILD").is_some() {
            gateway_shutdown_child(false).await;
            return;
        }
        prove_gateway_signal(
            "gateway_cmd::tests::gateway_direct_sigterm_wipes_host_enclave_before_exit",
            "gateway",
            libc::SIGTERM,
        )
        .await;
    }

    #[cfg(all(
        not(elastos_unsupported_os_check),
        any(target_arch = "x86_64", target_arch = "aarch64"),
        any(target_os = "linux", target_os = "macos")
    ))]
    #[tokio::test]
    async fn gateway_public_sigterm_wipes_host_enclave_before_exit() {
        if std::env::var_os("ELASTOS_ENCLAVE_SHUTDOWN_CHILD").is_some() {
            gateway_shutdown_child(true).await;
            return;
        }
        let source =
            std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/gateway_cmd.rs"))
                .unwrap();
        let start = source
            .find("async fn run_gateway_public")
            .expect("run_gateway_public");
        let rest = &source[start..];
        let end = ["\nfn ", "\nasync fn ", "\npub async fn ", "\npub fn "]
            .into_iter()
            .filter_map(|needle| rest[1..].find(needle).map(|index| index + 1))
            .min()
            .expect("run_gateway_public ends");
        let body = &rest[..end];
        assert!(
            !body.contains("tokio::signal::ctrl_c"),
            "public gateway waits on Ctrl+C only"
        );
        assert_eq!(
            body.matches("wait_for_gateway_stop()").count(),
            2,
            "the fixture and the running public gateway share one stop"
        );
        prove_gateway_signal(
            "gateway_cmd::tests::gateway_public_sigterm_wipes_host_enclave_before_exit",
            "public",
            libc::SIGTERM,
        )
        .await;
    }

    /// A stop that comes while Home is being set up ends Home in order: it is
    /// never reported ready, and its enclaves are wiped.
    #[cfg(all(
        not(elastos_unsupported_os_check),
        any(target_arch = "x86_64", target_arch = "aarch64"),
        any(target_os = "linux", target_os = "macos")
    ))]
    #[tokio::test]
    async fn a_stop_during_the_start_ends_home_before_it_is_ready() {
        if std::env::var_os("ELASTOS_STOP_IN_START_CHILD").is_some() {
            for public in [false, true] {
                gateway_shutdown_child(public).await;
                let slot = default_data_dir().join("enclaves/stop-slot");
                assert!(!slot.try_exists().unwrap(), "public {public}");
                let report = std::env::var_os("ELASTOS_ENCLAVE_REPORT").unwrap();
                let ready = Path::new(&report).join("host-ready");
                assert!(!ready.exists(), "public {public}");
            }
            return;
        }
        let home = tempfile::tempdir().unwrap();
        let name = "gateway_cmd::tests::a_stop_during_the_start_ends_home_before_it_is_ready";
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", name, "--nocapture"])
            .env("HOME", home.path())
            .env("XDG_DATA_HOME", home.path())
            .env("ELASTOS_STOP_IN_START_CHILD", "1")
            .env("ELASTOS_ENCLAVE_REPORT", home.path())
            .spawn()
            .unwrap();
        let end = std::time::Instant::now() + std::time::Duration::from_secs(45);
        let status = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break status;
            }
            if std::time::Instant::now() > end {
                let _ = child.kill();
                panic!("Home went on after the stop: {}", child.wait().unwrap());
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        };
        assert!(status.success(), "{status}");
        assert!(home.path().join("enclave-activated").is_file());
        assert!(home.path().join("control-plane").is_file());
    }

    #[cfg(all(
        not(elastos_unsupported_os_check),
        any(target_arch = "x86_64", target_arch = "aarch64"),
        any(target_os = "linux", target_os = "macos")
    ))]
    async fn gateway_shutdown_child(public: bool) {
        let report = PathBuf::from(std::env::var_os("ELASTOS_ENCLAVE_REPORT").unwrap());
        let data = default_data_dir();
        std::fs::create_dir_all(&data).unwrap();
        std::fs::write(report.join("data-dir"), data.display().to_string()).unwrap();
        std::fs::write(
            data.join("components.json"),
            r#"{"external":{},"profiles":{}}"#,
        )
        .unwrap();
        run_gateway_direct_with_ready(
            "127.0.0.1:0".into(),
            public,
            None,
            None,
            || async {
                let report = PathBuf::from(std::env::var_os("ELASTOS_ENCLAVE_REPORT").unwrap());
                std::fs::write(report.join("control-plane"), b"started")?;
                if std::env::var_os("ELASTOS_STOP_IN_START_CHILD").is_some() {
                    crate::stop_request::note_stop();
                }
                Ok(GatewayControlPlane {
                    provider_registry: Arc::new(provider::ProviderRegistry::new()),
                    approved_provider_runtime: None,
                    host_helpers: Vec::new(),
                    carrier_service: None,
                    collaboration_context: Default::default(),
                    collaboration_service: None,
                })
            },
            |_| Ok(()),
            (!public).then_some(note_gateway_shutdown_ready),
        )
        .await
        .unwrap();
    }

    #[cfg(all(
        not(elastos_unsupported_os_check),
        any(target_arch = "x86_64", target_arch = "aarch64"),
        any(target_os = "linux", target_os = "macos")
    ))]
    async fn prove_gateway_signal(test_name: &str, kind: &str, signal: i32) {
        host_shutdown::prove_enclave_shutdown(
            test_name,
            kind,
            signal,
            std::time::Duration::from_secs(45),
        )
        .await;
    }
}
