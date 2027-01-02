use std::collections::BTreeSet;
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

use axum::extract::{ConnectInfo, Request, State};
use axum::middleware::Next;
use axum::response::Response;
use elastos_runtime::provider::ProviderRegistry;
use tokio::net::TcpListener;

use super::{gateway_routes, GatewayState, GATEWAY_VERSION};
use crate::api::browser_door::BrowserDoor;

#[derive(Clone, Default)]
pub struct GatewayCollaborationContext {
    pub capability_manager: Option<Arc<elastos_runtime::capability::CapabilityManager>>,
    pub carrier_endpoint: Option<iroh::Endpoint>,
    pub chat_product_port: Option<crate::collaboration_product::CollaborationChatProductPort>,
    pub presence_product_port:
        Option<crate::collaboration_presence::CollaborationPresenceProductPort>,
    pub discovery_service:
        Option<crate::collaboration_discovery_runtime::CollaborationDiscoveryService>,
}

pub(in crate::api::gateway) fn browser_internet_service(
    collaboration: &GatewayCollaborationContext,
) -> Arc<super::BrowserInternetService> {
    Arc::new(super::BrowserInternetService::new(
        collaboration.capability_manager.clone(),
    ))
}

pub async fn start_gateway_server(
    addr: &str,
    capability_manager: Option<Arc<elastos_runtime::capability::CapabilityManager>>,
    provider_registry: Option<Arc<ProviderRegistry>>,
    collaboration_chat_product_port: Option<
        crate::collaboration_product::CollaborationChatProductPort,
    >,
    collaboration_presence_product_port: Option<
        crate::collaboration_presence::CollaborationPresenceProductPort,
    >,
    cache_dir: PathBuf,
    data_dir: PathBuf,
) -> anyhow::Result<()> {
    start_gateway_server_with_collaboration_context(
        addr,
        provider_registry,
        GatewayCollaborationContext {
            capability_manager,
            chat_product_port: collaboration_chat_product_port,
            presence_product_port: collaboration_presence_product_port,
            discovery_service: None,
            carrier_endpoint: None,
        },
        cache_dir,
        data_dir,
    )
    .await
}

pub(crate) async fn start_gateway_server_with_collaboration_context(
    addr: &str,
    provider_registry: Option<Arc<ProviderRegistry>>,
    collaboration: GatewayCollaborationContext,
    cache_dir: PathBuf,
    data_dir: PathBuf,
) -> anyhow::Result<()> {
    start_gateway_server_with_ready(
        addr,
        provider_registry,
        collaboration,
        cache_dir,
        data_dir,
        None,
    )
    .await
}

pub(crate) async fn start_gateway_server_with_ready(
    addr: &str,
    provider_registry: Option<Arc<ProviderRegistry>>,
    collaboration: GatewayCollaborationContext,
    cache_dir: PathBuf,
    data_dir: PathBuf,
    on_ready: Option<fn(&str)>,
) -> anyhow::Result<()> {
    let shutdown = shutdown_signal()?;
    let mut bound = bind_direct_gateway(addr, on_ready, io::stderr()).await?;
    // Only `elastos home --browser` and a Home in a household ask to hear when Home is ready.
    bound.browser_home = on_ready.is_some();
    serve_gateway(
        bound,
        provider_registry,
        collaboration,
        cache_dir,
        data_dir,
        on_ready,
        shutdown,
    )
    .await
}

/// A gateway that talks to the browser itself, as `elastos gateway` does.
#[cfg(all(test, unix))]
pub(crate) async fn start_gateway_server_with_shutdown(
    addr: &str,
    provider_registry: Option<Arc<ProviderRegistry>>,
    collaboration: GatewayCollaborationContext,
    cache_dir: PathBuf,
    data_dir: PathBuf,
    on_ready: Option<fn(&str)>,
    shutdown: impl std::future::Future<Output = ()> + Send + 'static,
) -> anyhow::Result<()> {
    serve_gateway(
        bind_direct_gateway(addr, on_ready, io::stderr()).await?,
        provider_registry,
        collaboration,
        cache_dir,
        data_dir,
        on_ready,
        shutdown,
    )
    .await
}

/// Where Home takes the connections itself, it looks for the sign-in here.
async fn know_the_browser(
    State((door, data_dir)): State<(BrowserDoor, PathBuf)>,
    ConnectInfo(browser): ConnectInfo<SocketAddr>,
    request: Request,
    next: Next,
) -> Response {
    let headers = request.headers();
    let look = || {
        let headers = headers.clone();
        async move {
            let look = move || super::signed_in_person(&data_dir, &headers);
            tokio::task::spawn_blocking(look).await?
        }
    };
    door.request(browser, headers, look).await;
    next.run(request).await
}

pub(crate) struct GatewayListeners {
    pub(crate) addr: String,
    listeners: Vec<TcpListener>,
    /// A person's Home: a process without keys talks to the browser.
    browser_home: bool,
}

/// Home's open ports. A program that starts at this moment holds a copy of each
/// open socket until it runs its own code, and a port stays in use while any
/// copy listens. So on Linux Home stops the listening itself when it stops, in
/// every copy, and its next start gets the port at once. Dropped after Home's
/// own copy. A socket that cannot be duplicated here goes without this aid: Home
/// starts all the same, and its log says so.
/// On a Mac a program gets no copy at all, see [`keep_from_new_programs`].
#[cfg(target_os = "linux")]
struct OpenPorts(Vec<std::os::fd::OwnedFd>);

#[cfg(target_os = "linux")]
impl OpenPorts {
    fn of(listeners: &[TcpListener]) -> Self {
        use std::os::fd::AsFd as _;
        let copy = |open: &TcpListener| {
            let copy = open.as_fd().try_clone_to_owned();
            copy.inspect_err(|error| {
                tracing::warn!(
                    "Home's port may stay in use for a moment after Home stops: {error}"
                );
            })
            .ok()
        };
        Self(listeners.iter().filter_map(copy).collect())
    }
}

#[cfg(target_os = "linux")]
impl Drop for OpenPorts {
    fn drop(&mut self) {
        use std::os::fd::AsRawFd as _;
        for port in &self.0 {
            // SAFETY: `port` is an open socket for as long as `self` lives.
            unsafe { libc::shutdown(port.as_raw_fd(), libc::SHUT_RDWR) };
        }
    }
}

/// macOS stops no listener in a copy: `shutdown` refuses one with ENOTCONN. But
/// from macOS 27 on, a program that starts gets no copy of a socket with this
/// flag, so the port is free as soon as Home closes it. An older macOS ignores
/// the flag. There the copy goes when the program runs its own code, and a Home
/// that starts before that asks for the port again, [`PORT_TRIES`] times in all.
#[cfg(target_os = "macos")]
fn keep_from_new_programs(port: &TcpListener) {
    use std::os::fd::AsRawFd as _;
    // SAFETY: `port` is an open socket during this call.
    unsafe { libc::fcntl(port.as_raw_fd(), libc::F_SETFD, NOT_IN_NEW_PROGRAMS) };
}

/// `FD_CLOFORK` of the macOS 27 `sys/fcntl.h`, which the libc crate does not
/// name, and the flag that each socket here has already.
#[cfg(target_os = "macos")]
const NOT_IN_NEW_PROGRAMS: libc::c_int = 2 | libc::FD_CLOEXEC;

// Another Home can claim the port between the browser probe and this bind.
async fn bind_direct_gateway(
    addr: &str,
    on_ready: Option<fn(&str)>,
    output: impl io::Write,
) -> io::Result<GatewayListeners> {
    bind_gateway(addr).await.inspect_err(|error| {
        // A household chose the port itself.
        if on_ready.is_some() && !crate::household::is_home_of_one_person() {
            crate::update_controller::browser_home_port_hint(error, output);
        }
    })
}

fn ipv6_unavailable(error: &io::Error) -> bool {
    #[cfg(unix)]
    if matches!(
        error.raw_os_error(),
        Some(libc::EAFNOSUPPORT | libc::EPROTONOSUPPORT)
    ) {
        return true;
    }
    error.kind() == io::ErrorKind::AddrNotAvailable
}

async fn bind_resolved(
    addresses: &[SocketAddr],
    mut bind: impl AsyncFnMut(SocketAddr) -> io::Result<TcpListener>,
) -> io::Result<Vec<TcpListener>> {
    // All contenders take the same first socket, even if DNS order differs.
    // The set also removes repeated answers. Port zero keeps a single socket
    // with an OS-selected port, as do numeric and ordinary non-loopback binds.
    let loopbacks: BTreeSet<_> = addresses
        .iter()
        .copied()
        .filter(|a| a.port() != 0 && a.ip().is_loopback())
        .collect();
    if loopbacks.len() < 2 {
        return TcpListener::bind(addresses)
            .await
            .map(|listener| vec![listener]);
    }
    let mut listeners = Vec::new();
    for address in loopbacks {
        match bind(address).await {
            Ok(listener) => listeners.push(listener),
            // An IPv4-only host can still resolve ::1. Never skip a busy socket.
            Err(error)
                if address.is_ipv6() && !listeners.is_empty() && ipv6_unavailable(&error) => {}
            Err(error) => return Err(error), // Drop every earlier socket together.
        }
    }
    Ok(listeners)
}

/// Linux can refuse a free port to two starts that ask for it at the same
/// moment, both of them. So a refused start asks again a few times, each after
/// a short wait of its own. A port that is really in use stays refused.
pub(crate) const PORT_TRIES: u32 = 6;

pub(crate) fn port_retry_wait() -> std::time::Duration {
    std::time::Duration::from_micros(5_000 + u64::from(rand::random::<u16>() / 2))
}

pub(crate) async fn asking_again<T, F: std::future::Future<Output = io::Result<T>>>(
    mut bind: impl FnMut() -> F,
) -> io::Result<T> {
    for _ in 1..PORT_TRIES {
        match bind().await {
            Err(error) if error.kind() == io::ErrorKind::AddrInUse => {
                tokio::time::sleep(port_retry_wait()).await;
            }
            result => return result,
        }
    }
    bind().await
}

pub(crate) async fn bind_gateway(addr: &str) -> io::Result<GatewayListeners> {
    #[cfg(windows)]
    Err::<(), _>(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "gateway child ownership and private local control are unsupported on Windows",
    ))?;
    let addresses: Vec<_> = tokio::net::lookup_host(addr).await?.collect();
    let listeners = asking_again(|| bind_resolved(&addresses, TcpListener::bind))
        .await
        .map_err(|error| {
            if error.kind() == io::ErrorKind::AddrInUse {
                crate::update_controller::port_in_use_error(addresses[0].port())
            } else {
                error
            }
        })?;
    #[cfg(target_os = "macos")]
    listeners.iter().for_each(keep_from_new_programs);
    let addr = if addresses[0].port() == 0 {
        listeners[0].local_addr()?.to_string()
    } else {
        addr.to_owned()
    };
    Ok(GatewayListeners {
        addr,
        listeners,
        browser_home: false,
    })
}

pub(crate) async fn serve_gateway(
    GatewayListeners {
        addr,
        listeners,
        browser_home,
    }: GatewayListeners,
    provider_registry: Option<Arc<ProviderRegistry>>,
    collaboration: GatewayCollaborationContext,
    cache_dir: PathBuf,
    data_dir: PathBuf,
    on_ready: Option<fn(&str)>,
    shutdown: impl std::future::Future<Output = ()> + Send + 'static,
) -> anyhow::Result<()> {
    #[cfg(target_os = "linux")]
    let open_ports = OpenPorts::of(&listeners);
    crate::agents::set_owner_demoted_hook(super::gateway_agents::schedule_demoted_owner_stop);
    crate::gateway_cmd::verify_auth_audit_after_prepare(&data_dir)?;
    let local_control_registry = provider_registry.clone();
    let agent_providers = provider_registry.clone();
    let local_control_carrier = collaboration.carrier_endpoint.clone();
    let withdrawals_carrier = collaboration.carrier_endpoint.clone();
    let gateway_api_url = trusted_gateway_api_url(&addr)?;
    super::gateway_frontdoor::GatewayFrontDoor::load(&data_dir, &gateway_api_url)?;
    let browser_internet = browser_internet_service(&collaboration);
    #[cfg(unix)]
    let shutdown_registry = provider_registry.clone();
    let state = GatewayState {
        carrier_endpoint: collaboration.carrier_endpoint,
        provider_registry,
        collaboration_chat_product_port: collaboration.chat_product_port,
        collaboration_presence_product_port: collaboration.presence_product_port,
        collaboration_discovery_service: collaboration.discovery_service,
        browser_internet,
        walletconnect: Default::default(),
        identity_manager: Arc::new(OnceLock::new()),
        cache_dir,
        data_dir: data_dir.clone(),
    };
    super::install_custody_consent(&state);
    // It ends with this function, on whichever way.
    let mut passes = tokio::task::JoinSet::new();
    passes.spawn(crate::connection_pass::watch(
        super::gateway_inbox::module_chains(&state),
        data_dir.clone(),
    ));
    let local_control_state = state.clone();
    // No upload outlives the process that took it. Older versions left some.
    super::end_library_uploads(&data_dir);
    let browser_lifecycle_reconciler =
        super::gateway_browser::start_browser_lifecycle_reconciler(state.clone())
            .map_err(anyhow::Error::msg)?;
    // Production callers hold this data directory's host lock before they
    // reach here. This function does not take that lock. While this process
    // holds it, leftover coordinates are not an owner. With no host lock, only
    // coordinates whose update generation and kernel start name a live process
    // keep that process's plans.
    // A refused file prepare leaves `ElastOS` unmade, so the owner can move the
    // five encrypted roots aside and recover. Every agent start step below loads
    // auth state, which makes `ElastOS`, so none of them runs on this start.
    let files_refused = crate::local_apps::refusal_leaves_elastos_unmade(&data_dir);
    if files_refused {
        eprintln!(
            "[gateway] local files were refused and ElastOS is unmade; left agent plans, grants and stops unchanged"
        );
    } else if another_live_gateway_owner(&data_dir) {
        eprintln!(
            "[gateway] another live gateway owns this data directory; left its plans unchanged"
        );
    } else {
        super::sweep_on_gateway_start(&data_dir);
        crate::disk_reserve::keep(&data_dir);
        // A failed append is logged and the Home still starts. The next start
        // reads the chain again and settles whatever is still open.
        if let Err(error) =
            super::gateway_inspect_actions::settle_agent_plans_lost_before_start(&data_dir)
        {
            eprintln!("[gateway] plan settle skipped: {error:#}");
        }
        if let Err(error) = super::gateway_inbox::settle_unminted_agent_grants(&data_dir).await {
            eprintln!("[gateway] grant settle skipped: {error:#}");
        }
        if let Err(error) = crate::agent_record_audit::reconcile_owed_stops(&data_dir) {
            eprintln!("[gateway] owed stop reconcile skipped: {error:#}");
        }
        if let Err(error) = super::gateway_agents::confirm_stopping_rows(&data_dir).await {
            eprintln!("[gateway] stopping confirm skipped: {error:#}");
        }
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        super::gateway_web_access::prepare(&data_dir);
    }
    let home_url = format!("{gateway_api_url}/home/");
    #[cfg(unix)]
    let key_tasks = crate::api::home_lock_gateway::KeyTasks::default();
    #[cfg(unix)]
    let people = state.clone();
    let finality_state = state.clone();
    let last_word = super::gateway_home_sleep::LastWord::default();
    let sleep = crate::computer_sleep::ComputerSleep::new(&addr);
    let (app, services) = gateway_routes(
        state,
        gateway_api_url,
        #[cfg(unix)]
        key_tasks.clone(),
    );
    let app = app
        .layer(axum::middleware::from_fn_with_state(
            (
                sleep.clone(),
                Arc::<std::path::Path>::from(data_dir.as_path()),
            ),
            super::gateway_home_sleep::note_looks_from_elsewhere,
        ))
        .layer(axum::Extension(last_word.clone()))
        .layer(axum::Extension(sleep.clone()));
    #[cfg(unix)]
    if !another_live_gateway_owner(&data_dir) {
        crate::runtime_control::stop_earlier_home_runtime(&data_dir).await;
    }
    crate::speed::start_step("routes");
    // Publish one complete coordinate identity after Home setup, before children
    // capture its owner generation. A later mutation would change their owner hash.
    let mut gateway_local_control = {
        let registry = local_control_registry
            .clone()
            .unwrap_or_else(|| Arc::new(ProviderRegistry::new()));
        match crate::api::gateway_local_control::start_gateway_local_control_with_home_url(
            &data_dir,
            registry,
            Some(local_control_state),
            home_url.clone(),
            local_control_carrier,
        )
        .await
        {
            Ok(control) => {
                // The local control owns the door to the apps' process, and
                // it is open only now.
                #[cfg(unix)]
                {
                    super::super::home_door::answer_people(&people);
                    services.serve();
                }
                #[cfg(not(unix))]
                let () = services;
                Some(control)
            }
            Err(error) => {
                browser_lifecycle_reconciler.cancel();
                let _ = browser_lifecycle_reconciler.join().await;
                return Err(error);
            }
        }
    };
    // The agent Runtime starts only when this build has agents and the owner
    // has already allowed them. Allow brings it up later, without a second
    // Home start. Off takes it down.
    // A refused file prepare keeps it down: reading the owner's choice loads auth.
    if crate::agents::build_allows() {
        if files_refused {
            eprintln!(
                "[gateway] agent runtime stayed down: local files were refused and ElastOS is unmade"
            );
        } else if crate::agents::home_enabled(&data_dir) {
            if let Err(error) =
                crate::api::agent_plane::ensure_running(&data_dir, agent_providers).await
            {
                tracing::info!(%error, "agent runtime stayed down");
            }
        }
    }
    let creator_finality_watcher = crate::protected_content_runtime::start_creator_finality_watcher(
        finality_state,
        |state, watch| async move {
            super::advance_runtime_custody_creator_finality_watch(&state, &watch).await
        },
    );
    // Every Home start, local or public and whoever launched it, publishes its
    // coordinates here. Cleanup then proves this Home ready before removing files.
    let backup_cleanup = gateway_local_control.as_ref().map(|_| {
        tokio::spawn(
            crate::update_controller::finalize_principal_root_backups_after_start(data_dir.clone()),
        )
    });
    let image_verification =
        crate::setup::start_browser_image_verification(&data_dir, &crate::setup::detect_platform());
    let managed_owner = crate::runtime_control::gateway_children::Owner::read(&data_dir).ok();
    let advertised = advertised_gateway_urls(&addr);
    tell!(
        "server.elastos_gateway_v_gateway_version",
        gateway_version = GATEWAY_VERSION
    );
    tell!("server.bind_http_addr", addr = addr);
    if let Some(primary) = advertised.first() {
        tell!("server.open_primary", primary = primary);
        tell!("server.room_primary_apps_chat_room", primary = primary);
        tell!("server.content_primary_s", primary = primary);
        for extra in advertised.iter().skip(1) {
            tell!("server.also_extra", extra = extra);
        }
    } else {
        tell!("server.open_http_addr", addr = addr);
        tell!("server.room_http_addr_apps_chat_room", addr = addr);
        tell!("server.content_http_addr_s", addr = addr);
    }
    println!();
    tell!("server.cache_is_unbounded_tier_1_delete_cache_dir_to");
    let mut on_ready = on_ready;
    let connections = axum_server::Handle::new();
    #[cfg(unix)]
    let from_front = axum_server::Handle::new();
    let (stopping, _stop) = tokio::sync::watch::channel(false);
    let look_in = data_dir.clone();
    // One handle tracks every connection and gives all sockets the same drain
    // deadline. A serve error drops the remaining accept loops together.
    let mut server: futures_util::future::BoxFuture<'static, anyhow::Result<()>> = if browser_home {
        #[cfg(unix)]
        {
            use super::super::browser_front::{this_program, FrontOffice};
            let look = move |headers: &_| super::signed_in_person(&look_in, headers);
            let opened = async {
                FrontOffice::open(this_program()?, listeners, _stop, Arc::new(look)).await
            }
            .await;
            match opened {
                Ok(front) => {
                    let connections = from_front.clone();
                    Box::pin(async move { Ok(front.serve(app, connections).await?) })
                }
                // Home does not serve the browser itself instead. It ends, with
                // the same cleanup as after any other start.
                Err(error) => {
                    on_ready = None;
                    Box::pin(async move { Err(error) })
                }
            }
        }
        #[cfg(not(unix))]
        {
            on_ready = None;
            Box::pin(async { anyhow::bail!("Home needs the browser front, which runs on Unix") })
        }
    } else {
        let door = BrowserDoor::new();
        let service = app
            .layer(axum::middleware::from_fn_with_state(
                (door.clone(), look_in),
                know_the_browser,
            ))
            .into_make_service_with_connect_info::<SocketAddr>();
        let connections = connections.clone();
        Box::pin(async move {
            futures_util::future::try_join_all(listeners.into_iter().map(|listener| {
                door.before(axum_server::Server::<SocketAddr>::from_listener(listener))
                    .handle(connections.clone())
                    .serve(service.clone())
            }))
            .await?;
            Ok(())
        })
    };
    #[cfg(unix)]
    crate::recovery_kit_transfer::clear_unfinished(&data_dir);
    // The first page finds Home open when its owner lets it open by itself. One
    // that has to finish protecting files first goes on with that behind it.
    #[cfg(unix)]
    {
        let opens = crate::home_opens_itself::open_at_start;
        let opening = tokio::spawn(opens(data_dir.clone(), shutdown_registry.clone()));
        let _ = tokio::time::timeout(std::time::Duration::from_secs(10), opening).await;
    }
    if let Some(on_ready) = on_ready.filter(|_| !crate::stop_request::stop_asked()) {
        on_ready(&home_url);
    }
    crate::speed::started("Home");
    let speed_watch = crate::speed::watch(&data_dir);
    let update_notice = super::gateway_update_notice::start(data_dir.clone());
    #[cfg(unix)]
    let idle = tokio::spawn(crate::home_key_custody::watch_sessions(
        data_dir.clone(),
        shutdown_registry.clone(),
    ));
    // Nobody has to type a command for Home to learn that an app was withdrawn.
    let withdrawals = (!files_refused).then(|| {
        tokio::spawn(crate::app_catalog_sync::watch_withdrawals(
            data_dir.clone(),
            withdrawals_carrier,
            crate::app_catalog_sync::WITHDRAWALS,
        ))
    });
    let doors = {
        let (sleep, home) = (sleep.clone(), data_dir.clone());
        tokio::spawn(async move { sleep.follow_the_choice(&home).await })
    };
    let serve_result = tokio::select! {
        result = &mut server => result,
        _ = shutdown => {
            tell!("server.shutting_down_gateway");
            last_word.say(crate::update_controller::why_home_leaves(&data_dir));
            // Bound stream draining, then cancel the owned HTTP connections.
            let drain = Some(std::time::Duration::from_secs(2));
            connections.graceful_shutdown(drain);
            #[cfg(unix)]
            from_front.graceful_shutdown(drain);
            stopping.send_replace(true);
            // The server is asked first: it takes who already waits, then closes.
            // The front is a program of its own, so the ports wait for its end.
            #[cfg(target_os = "linux")]
            let server = async {
                if browser_home {
                    let ended = (&mut server).await;
                    drop(open_ports);
                    return ended;
                }
                futures_util::future::join(&mut server, async { drop(open_ports) }).await.0
            };
            #[cfg(not(target_os = "linux"))]
            let server = &mut server;
            server.await
        }
    };
    let _ = doors.await;
    sleep.end().await;
    #[cfg(unix)]
    idle.abort();
    if let Some(task) = withdrawals {
        task.abort();
    }
    speed_watch.abort();
    super::gateway_agents::finish_gateway_stop(&data_dir).await;
    if let Some(task) = backup_cleanup {
        task.abort();
    }
    if let Some(verification) = image_verification {
        verification.shutdown().await;
    }
    connections.shutdown();
    #[cfg(unix)]
    from_front.shutdown();
    // The server's deadline signals connection tasks. Wait for their request
    // futures to drop before cleanup can release this data root to a new host.
    while connections.connection_count() != 0 {
        tokio::task::yield_now().await;
    }
    #[cfg(unix)]
    while from_front.connection_count() != 0 {
        tokio::task::yield_now().await;
    }
    // Drain the local listener (2 s) before the final lock. Keep its coordinate
    // guard until the managed owner holds the registration lock below.
    let drain = async {
        let drained = match gateway_local_control.as_mut() {
            Some(control) => control.drain().await,
            None => Ok(()),
        };
        (gateway_local_control, drained)
    };
    let cleanup = |gateway_local_control| async move {
        creator_finality_watcher.shutdown().await;
        update_notice.shutdown().await;
        browser_lifecycle_reconciler.cancel();
        let reconciliation_result = browser_lifecycle_reconciler.join().await;
        // Finish any synchronous spawn/registration before retiring this owner or
        // closing a Terminal which may be the launcher in that critical section.
        let ownership_lock = managed_owner
            .as_ref()
            .map(|owner| owner.lock())
            .transpose()?;
        drop(gateway_local_control);
        let managed_shutdown_result =
            crate::runtime_control::gateway_children::shutdown(managed_owner).await;
        drop(ownership_lock);
        serve_result?;
        reconciliation_result.map_err(anyhow::Error::msg)?;
        managed_shutdown_result
    };
    #[cfg(unix)]
    {
        let registry = shutdown_registry.as_deref();
        finish_key_shutdown(&key_tasks, &data_dir, registry, drain, cleanup).await
    }
    #[cfg(not(unix))]
    {
        let (control, drained) = drain.await;
        cleanup(control).await.and(drained)
    }
}

#[cfg(unix)]
async fn finish_key_shutdown<T, F: std::future::Future<Output = anyhow::Result<()>>>(
    tasks: &crate::api::home_lock_gateway::KeyTasks,
    dir: &std::path::Path,
    registry: Option<&ProviderRegistry>,
    drain: impl std::future::Future<Output = (T, anyhow::Result<()>)>,
    cleanup: impl FnOnce(T) -> F,
) -> anyhow::Result<()> {
    let (control, drained) = drain.await;
    // Lock even if the local drain failed, and run all cleanup even if the
    // provider refused. Report the lock failure first.
    let locked = tasks.lock_on_shutdown(dir, registry).await;
    let cleaned = cleanup(control).await;
    locked.and(cleaned).and(drained)
}

fn trusted_gateway_api_url(addr: &str) -> anyhow::Result<String> {
    let authority = addr
        .parse::<axum::http::uri::Authority>()
        .map_err(|err| anyhow::anyhow!("invalid Gateway bind address {addr}: {err}"))?;
    let port = authority
        .port_u16()
        .ok_or_else(|| anyhow::anyhow!("Gateway bind address is missing a port"))?;
    let host = match authority.host().parse::<IpAddr>() {
        Ok(ip) if ip.is_unspecified() => "localhost".to_string(),
        _ => authority.host().to_string(),
    };
    // Authority::host already includes the brackets of an IPv6 literal.
    Ok(format!("http://{host}:{port}"))
}

pub(crate) fn advertised_gateway_urls(addr: &str) -> Vec<String> {
    let Ok(socket_addr) = addr.parse::<SocketAddr>() else {
        return vec![format!("http://{}/", addr.trim_end_matches('/'))];
    };

    let port = socket_addr.port();
    let host = socket_addr.ip();

    let mut urls = Vec::new();
    match host {
        IpAddr::V4(ip) if ip.is_unspecified() => {
            urls.push(format!("http://127.0.0.1:{}/", port));
            for ip in detect_advertisable_ips() {
                if ip.is_loopback() {
                    continue;
                }
                urls.push(format!("http://{}:{}/", ip, port));
            }
        }
        IpAddr::V6(ip) if ip.is_unspecified() => {
            urls.push(format!("http://[::1]:{}/", port));
            for ip in detect_advertisable_ips() {
                if ip.is_loopback() {
                    continue;
                }
                urls.push(match ip {
                    IpAddr::V4(ip) => format!("http://{}:{}/", ip, port),
                    IpAddr::V6(ip) => format!("http://[{}]:{}/", ip, port),
                });
            }
        }
        IpAddr::V4(ip) => {
            urls.push(format!("http://{}:{}/", ip, port));
        }
        IpAddr::V6(ip) => {
            urls.push(format!("http://[{}]:{}/", ip, port));
        }
    }

    dedupe_urls(urls)
}

fn detect_advertisable_ips() -> Vec<IpAddr> {
    let mut ips = Vec::new();
    if let Ok(output) = std::process::Command::new("/bin/hostname")
        .arg("-I")
        .output()
    {
        if output.status.success() {
            let stdout = String::from_utf8_lossy(&output.stdout);
            for part in stdout.split_whitespace() {
                if let Ok(ip) = part.parse::<IpAddr>() {
                    ips.push(ip);
                }
            }
        }
    }
    if ips.is_empty() {
        ips.push("127.0.0.1".parse().unwrap());
    }
    ips
}

fn dedupe_urls(urls: Vec<String>) -> Vec<String> {
    let mut seen = BTreeSet::new();
    let mut deduped = Vec::new();
    for url in urls {
        if seen.insert(url.clone()) {
            deduped.push(url);
        }
    }
    deduped
}

/// Another process owns this data directory.
///
/// This process's host lock is the proof: leftover coordinates do not keep
/// plans while it holds the lock. A second flock in this process does not
/// take that lock. With no host lock, coordinates count only when their
/// update generation and kernel start name the live process. A bare pid does
/// not. When the lock cannot be read, plans are left unchanged.
fn another_live_gateway_owner(data_dir: &std::path::Path) -> bool {
    #[cfg(not(unix))]
    {
        let _ = data_dir;
        return false;
    }
    #[cfg(unix)]
    {
        match crate::host_lock::active_host_process(data_dir) {
            Ok(Some(info)) if info.pid == std::process::id() => false,
            Ok(Some(_)) => true,
            Ok(None) => crate::runtime_control::gateway_children::Owner::read(data_dir)
                .is_ok_and(|owner| owner.names_another_live_process()),
            Err(_) => true,
        }
    }
}

pub(crate) fn shutdown_signal(
) -> anyhow::Result<impl std::future::Future<Output = ()> + Send + 'static> {
    #[cfg(unix)]
    {
        use tokio::signal::unix::SignalKind;
        // Register synchronously so TERM during startup remains queued for drain.
        let mut stop = crate::stop_request::StopSignals::listen()?;
        let mut repair = crate::update_controller::subscribe_home_repair_drain();
        crate::update_controller::arm_home_restart_signal()?;
        Ok(async move {
            let stopped = tokio::select! {
                // A user's stop takes priority over a queued repair drain.
                biased;
                kind = stop.recv() => Some(kind),
                // It came while this Home was still starting.
                () = crate::stop_request::asked() => Some(SignalKind::terminate()),
                changed = repair.changed() => {
                    let repair = changed.is_ok() && *repair.borrow();
                    (!repair).then(SignalKind::terminate)
                }
            };
            match stopped {
                Some(kind) => crate::update_controller::home_shutdown_started(kind),
                None => crate::update_controller::home_repair_drain_started(),
            }
            // Keep OS stops live through drain and exec. Repair no longer
            // sends SIGTERM, so a later TERM or INT is an external stop.
            tokio::spawn(async move {
                let kind = stop.recv().await;
                crate::update_controller::home_shutdown_started(kind);
            });
        })
    }
    #[cfg(not(unix))]
    {
        Ok(async {
            let _ = tokio::signal::ctrl_c().await;
        })
    }
}

#[cfg(test)]
mod trusted_gateway_tests {
    use super::*;
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    use elastos_common::test_process::TestCommand as _;
    #[cfg(unix)]
    use std::sync::Mutex;
    #[cfg(unix)]
    use std::time::Duration;
    #[cfg(unix)]
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    #[cfg(unix)]
    use tokio::sync::oneshot;

    // Each server owns its callback. Exit before readiness closes the channel.
    #[cfg(unix)]
    tokio::task_local! {
        static READY_URL: std::cell::Cell<Option<oneshot::Sender<String>>>;
    }

    #[cfg(unix)]
    fn control_ready(url: &str) {
        READY_URL.with(|tx| tx.take().unwrap().send(url.into()).unwrap());
    }

    #[cfg(unix)]
    static LIVE_OWNER_READY: Mutex<Option<oneshot::Sender<()>>> = Mutex::new(None);

    #[cfg(unix)]
    fn record_ready(url: &str) {
        let parsed = url::Url::parse(url).unwrap();
        // The callback must run after a listener exists, even before HTTP is polled.
        std::net::TcpStream::connect((parsed.host_str().unwrap(), parsed.port().unwrap())).unwrap();
        control_ready(url);
    }

    fn unexpected_ready(_: &str) {
        panic!("failed gateway startup must not open Home");
    }

    #[cfg(unix)]
    fn record_live_owner_ready(_: &str) {
        LIVE_OWNER_READY
            .lock()
            .unwrap()
            .take()
            .expect("live owner ready sender")
            .send(())
            .unwrap();
    }

    /// Home's sockets on a port of their own. They are open from here on, so no
    /// other test or program can take the port before the gateway serves it.
    /// The second value holds the port beyond that, for the next gateway.
    async fn own_gateway() -> (GatewayListeners, Vec<tokio::net::TcpSocket>) {
        loop {
            let (addr, held) = own_port();
            match bind_gateway(&addr).await {
                // Another program was quicker. It keeps that port.
                Err(error) if error.kind() == io::ErrorKind::AddrInUse => {}
                bound => return (bound.unwrap(), held),
            }
        }
    }

    /// A port of "localhost" for a start that binds by itself. On Linux nobody
    /// else is given the port while these sockets live. They do not listen, so
    /// Home can, and a copy of them in a starting program keeps nothing busy.
    /// Other systems allow one socket for each address: there the port is let go.
    fn own_port() -> (String, Vec<tokio::net::TcpSocket>) {
        use tokio::net::TcpSocket;
        loop {
            let v4 = TcpSocket::new_v4().unwrap();
            v4.set_reuseaddr(true).unwrap();
            v4.bind("127.0.0.1:0".parse().unwrap()).unwrap();
            let port = v4.local_addr().unwrap().port();
            let v6 = TcpSocket::new_v6().and_then(|v6| {
                v6.set_reuseaddr(true)?;
                v6.bind(SocketAddr::new(std::net::Ipv6Addr::LOCALHOST.into(), port))?;
                Ok(v6)
            });
            let mut held = vec![v4];
            match v6 {
                Ok(v6) => held.push(v6),
                Err(error) if ipv6_unavailable(&error) => {}
                Err(_) => continue, // Only this half is taken.
            }
            if !cfg!(target_os = "linux") {
                held.clear();
            }
            return (format!("localhost:{port}"), held);
        }
    }

    /// Whether the gateway answers. Its sockets are open before its start is
    /// over, so a connection alone does not say so.
    #[cfg(unix)]
    async fn answers<T>(addr: &str, server: &tokio::task::JoinHandle<T>) -> bool {
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let health = format!("http://{addr}/healthz");
        tokio::time::timeout(Duration::from_secs(20), async {
            while !server.is_finished() {
                if client.get(&health).send().await.is_ok() {
                    return true;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            false
        })
        .await
        .unwrap_or(false)
    }

    #[cfg(unix)]
    fn assert_port_in_use(error: &anyhow::Error, port: u16) {
        assert_eq!(
            error.downcast_ref::<std::io::Error>().unwrap().kind(),
            std::io::ErrorKind::AddrInUse
        );
        assert_eq!(
            error.to_string(),
            format!("Port {port} is in use, perhaps by another Home on this computer. Stop that one, or start this one with another address.")
        );
    }

    #[cfg(unix)]
    async fn assert_home_health(address: SocketAddr) {
        // Target one socket while sending the same Host header as the browser.
        let response = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(5))
            .resolve("localhost", address)
            .build()
            .unwrap()
            .get(format!("http://localhost:{}/healthz", address.port()))
            .send()
            .await
            .unwrap();
        assert_eq!(response.remote_addr(), Some(address));
        assert_eq!(response.status(), reqwest::StatusCode::OK);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn unavailable_ipv6_loopback_keeps_ipv4_but_a_busy_one_refuses() {
        let v4: SocketAddr = "127.0.0.1:8090".parse().unwrap();
        let v6: SocketAddr = "[::1]:8090".parse().unwrap();
        // Simulate a resolver that still lists ::1 on an IPv4-only machine.
        // The IPv4 socket is real, with a test-local ephemeral port.
        for code in [
            libc::EADDRNOTAVAIL,
            libc::EAFNOSUPPORT,
            libc::EPROTONOSUPPORT,
            libc::EADDRINUSE,
            libc::EACCES,
        ] {
            let mut attempts = Vec::new();
            let result = bind_resolved(&[v6, v4, v4], async |address| {
                attempts.push(address);
                if address == v6 {
                    Err(io::Error::from_raw_os_error(code))
                } else {
                    TcpListener::bind("127.0.0.1:0").await
                }
            })
            .await;
            assert_eq!(attempts, [v4, v6]);
            if matches!(code, libc::EADDRINUSE | libc::EACCES) {
                assert_eq!(result.unwrap_err().raw_os_error(), Some(code));
            } else {
                let listeners = result.unwrap();
                assert_eq!(listeners.len(), 1);
                let address = listeners[0].local_addr().unwrap();
                assert!(address.is_ipv4());
                let root = tempfile::tempdir().unwrap();
                let addr = format!("localhost:{}", address.port());
                serve_gateway(
                    GatewayListeners {
                        addr,
                        listeners,
                        browser_home: false,
                    },
                    None,
                    GatewayCollaborationContext::default(),
                    root.path().join("cache"),
                    root.path().to_owned(),
                    None,
                    assert_home_health(address),
                )
                .await
                .unwrap();
            }
        }
    }

    /// A program that another part of Home starts can hold a copy of the
    /// listener for a moment. A Home that has stopped listens in no copy.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_stopped_home_frees_its_port_while_another_program_holds_a_copy() {
        use std::os::fd::AsFd as _;
        let own = crate::supervisor::claim_lifecycle_tests::OwnGateway::new().await;
        let root = tempfile::tempdir().unwrap();
        let bound = bind_gateway(&own.addr).await.unwrap();
        let address = bound.listeners[0].local_addr().unwrap();
        let copy = bound.listeners[0].as_fd().try_clone_to_owned().unwrap();
        serve_gateway(
            bound,
            None,
            GatewayCollaborationContext::default(),
            root.path().join("cache"),
            root.path().to_owned(),
            None,
            assert_home_health(address),
        )
        .await
        .unwrap();
        std::net::TcpListener::bind(address).unwrap();
        drop(copy);
    }

    /// Home keeps its port from every program that starts. The browser front
    /// starts too, and gets the port all the same.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[tokio::test]
    async fn the_browser_front_gets_the_port_that_home_keeps_from_other_programs() {
        let own = crate::supervisor::claim_lifecycle_tests::OwnGateway::new().await;
        let root = tempfile::tempdir().unwrap();
        let mut bound = bind_gateway(&own.addr).await.unwrap();
        bound.browser_home = true;
        let address = bound.listeners[0].local_addr().unwrap();
        serve_gateway(
            bound,
            None,
            GatewayCollaborationContext::default(),
            root.path().join("cache"),
            root.path().to_owned(),
            None,
            assert_home_health(address),
        )
        .await
        .unwrap();
    }

    /// Home can have no room for one more open file. It starts all the same,
    /// without the second handle on its port, and that port answers. In a
    /// process of its own, whose limit no other test meets.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_home_without_room_for_a_second_handle_keeps_its_port_open() {
        #[derive(Clone, Default)]
        struct Log(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);
        impl std::io::Write for Log {
            fn write(&mut self, line: &[u8]) -> std::io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(line);
                Ok(line.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }

        const CHILD: &str = "ELASTOS_TEST_PORT_WITHOUT_A_SECOND_HANDLE";
        if std::env::var_os(CHILD).is_none() {
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    std::thread::current().name().unwrap(),
                    "--nocapture",
                ])
                .env(CHILD, "1")
                .test_status()
                .unwrap();
            assert!(status.success());
            return;
        }

        let bound = bind_gateway("127.0.0.1:0").await.unwrap();
        let address = bound.listeners[0].local_addr().unwrap();
        let second = OpenPorts::of(&bound.listeners);
        assert_eq!(second.0.len(), 1);
        let mut limit = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        let log = Log::default();
        let writer = log.clone();
        let logged = tracing_subscriber::fmt()
            .with_writer(move || writer.clone())
            .finish();
        // SAFETY: these calls only read and write the structs we own.
        let refused = unsafe {
            assert_eq!(libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit), 0);
            let full = libc::rlimit {
                rlim_cur: 0,
                ..limit
            };
            assert_eq!(libc::setrlimit(libc::RLIMIT_NOFILE, &full), 0);
            let refused =
                tracing::subscriber::with_default(logged, || OpenPorts::of(&bound.listeners));
            assert_eq!(libc::setrlimit(libc::RLIMIT_NOFILE, &limit), 0);
            refused
        };
        assert!(refused.0.is_empty(), "there was room for a second handle");
        let log = String::from_utf8(log.0.lock().unwrap().clone()).unwrap();
        assert!(
            log.contains("WARN") && log.contains("Home's port may stay in use for a moment"),
            "{log}"
        );
        drop(refused);
        std::net::TcpStream::connect(address).unwrap();
        // The handle that Home could keep does close the port.
        drop(second);
        std::net::TcpStream::connect(address).unwrap_err();
    }

    /// The same with a real program: it has begun and does not run its own code
    /// before the port is looked at. In a process of its own, so that it holds
    /// nothing of another test.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[tokio::test]
    async fn a_stopped_home_frees_its_port_while_a_program_still_starts() {
        use std::io::Read as _;
        use std::os::{fd::AsRawFd as _, unix::process::CommandExt as _};
        use std::process::Command;
        const CHILD: &str = "ELASTOS_TEST_PORT_WHILE_A_PROGRAM_STARTS";
        if std::env::var_os(CHILD).is_none() {
            let status = Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    std::thread::current().name().unwrap(),
                    "--nocapture",
                ])
                .env(CHILD, "1")
                .test_status()
                .unwrap();
            assert!(status.success());
            return;
        }

        #[cfg(target_os = "linux")]
        let free_at_once = true;
        // Asked of a socket of the test, not of Home's.
        #[cfg(target_os = "macos")]
        let free_at_once = {
            let socket = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
            // SAFETY: `socket` is open during both calls.
            unsafe {
                libc::fcntl(socket.as_raw_fd(), libc::F_SETFD, NOT_IN_NEW_PROGRAMS);
                libc::fcntl(socket.as_raw_fd(), libc::F_GETFD) == NOT_IN_NEW_PROGRAMS
            }
        };
        let own = crate::supervisor::claim_lifecycle_tests::OwnGateway::new().await;
        let root = tempfile::tempdir().unwrap();
        let bound = bind_gateway(&own.addr).await.unwrap();
        let address = bound.listeners[0].local_addr().unwrap();
        let (mut begun, begins) = std::io::pipe().unwrap();
        let (waits, go) = std::io::pipe().unwrap();
        let fds = [go.as_raw_fd(), begins.as_raw_fd(), waits.as_raw_fd()];
        let mut program = Command::new("true");
        // SAFETY: the closure uses only descriptors that the new process holds.
        unsafe {
            program.pre_exec(move || {
                let [go, begins, waits] = fds;
                let mut byte = 0u8;
                libc::close(go);
                libc::write(begins, (&raw const byte).cast(), 1);
                libc::read(waits, (&raw mut byte).cast(), 1);
                Ok(())
            });
        }
        let program = std::thread::spawn(move || {
            let ended = program.status();
            drop((begins, waits));
            ended
        });
        begun.read_exact(&mut [0]).unwrap();
        serve_gateway(
            bound,
            None,
            GatewayCollaborationContext::default(),
            root.path().join("cache"),
            root.path().to_owned(),
            None,
            assert_home_health(address),
        )
        .await
        .unwrap();
        let again = std::net::TcpListener::bind(address);
        assert_eq!(again.is_ok(), free_at_once, "{again:?}");
        drop((again, go));
        assert!(program.join().unwrap().unwrap().success());
        std::net::TcpListener::bind(address).unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn a_start_refused_with_another_one_asks_again_and_a_busy_port_stays_refused() {
        for (refusals, wins) in [(1, true), (PORT_TRIES - 1, true), (PORT_TRIES, false)] {
            let mut asked = 0;
            let result = asking_again(|| {
                asked += 1;
                std::future::ready(match asked <= refusals {
                    true => Err(io::ErrorKind::AddrInUse.into()),
                    false => Ok(asked),
                })
            })
            .await;
            match result {
                Ok(asked) => assert!(wins && asked == refusals + 1, "{refusals}"),
                Err(error) => {
                    assert!(!wins, "{refusals}");
                    assert_eq!(error.kind(), io::ErrorKind::AddrInUse);
                }
            }
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn port_zero_uses_one_real_address_and_numeric_binds_stay_single() {
        for name in ["localhost", "LOCALHOST", "LocalHost", "127.0.0.1"] {
            let bound = bind_gateway(&format!("{name}:0")).await.unwrap();
            assert_eq!(bound.listeners.len(), 1);
            let address = bound.listeners[0].local_addr().unwrap();
            assert_ne!(address.port(), 0);
            assert_eq!(bound.addr, address.to_string());
            assert_eq!(
                trusted_gateway_api_url(&bound.addr).unwrap(),
                format!("http://{address}")
            );
        }
        let v4 = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = format!("[::1]:{}", v4.local_addr().unwrap().port());
        match bind_gateway(&addr).await {
            Err(error) if ipv6_unavailable(&error) => {}
            result => {
                let bound = result.unwrap();
                assert_eq!(bound.listeners.len(), 1);
                assert_eq!(bound.addr, addr);
                assert_eq!(
                    trusted_gateway_api_url(&addr).unwrap(),
                    format!("http://{addr}")
                );
            }
        }
    }

    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn two_simultaneous_home_starts_have_one_winner() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static READY: AtomicUsize = AtomicUsize::new(0);

        for round in 1..=20 {
            let root = tempfile::tempdir().unwrap();
            let (addr, _held) = own_port();
            let port = addr.rsplit_once(':').unwrap().1.parse().unwrap();
            let barrier = Arc::new(tokio::sync::Barrier::new(2));
            let (stop, _) = tokio::sync::watch::channel(());
            let mut starts = tokio::task::JoinSet::new();
            for name in ["first", "second"] {
                let addr = addr.clone();
                let data = root.path().join(name);
                std::fs::create_dir(&data).unwrap();
                let barrier = barrier.clone();
                let mut stopped = stop.subscribe();
                starts.spawn(async move {
                    barrier.wait().await;
                    start_gateway_server_with_shutdown(
                        &addr,
                        None,
                        GatewayCollaborationContext::default(),
                        data.join("cache"),
                        data,
                        Some(|_| {
                            READY.fetch_add(1, Ordering::SeqCst);
                        }),
                        async move {
                            let _ = stopped.changed().await;
                        },
                    )
                    .await
                });
            }
            // Keep the winner running until the other start refuses. The 20 s
            // join budget includes the server's 2 s connection drain.
            let wait = Duration::from_secs(20);
            let first = tokio::time::timeout(wait, starts.join_next()).await;
            let _ = stop.send(());
            let rest = tokio::time::timeout(wait, starts.join_all()).await.unwrap();
            let refused = first.expect("neither start refused").unwrap().unwrap();
            assert_port_in_use(&refused.unwrap_err(), port);
            assert_eq!(rest.len(), 1);
            rest.into_iter().next().unwrap().unwrap();
            assert_eq!(READY.load(Ordering::SeqCst), round);
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn occupied_loopback_refuses_home_and_releases_its_other_sockets() {
        let addresses = tokio::net::lookup_host("localhost:0")
            .await
            .unwrap()
            .filter(|a| a.ip().is_loopback())
            .collect::<BTreeSet<_>>();
        assert!(!addresses.is_empty());
        for &held in &addresses {
            let listener = match TcpListener::bind(held).await {
                Err(error) if held.is_ipv6() && ipv6_unavailable(&error) => continue,
                result => result.unwrap(),
            };
            let port = listener.local_addr().unwrap().port();
            let root = tempfile::tempdir().unwrap();
            let error = start_gateway_server_with_shutdown(
                &format!("localhost:{port}"),
                Some(Arc::new(ProviderRegistry::new())),
                GatewayCollaborationContext::default(),
                root.path().join("cache"),
                root.path().to_owned(),
                Some(unexpected_ready),
                async {},
            )
            .await
            .unwrap_err();
            assert_port_in_use(&error, port);
            assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 0);
            for &other in &addresses {
                if other != held {
                    match TcpListener::bind((other.ip(), port)).await {
                        Err(error) if other.is_ipv6() && ipv6_unavailable(&error) => continue,
                        result => drop(result.unwrap()),
                    }
                }
            }
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn term_drains_gateway_streams_and_separate_owned_child_groups() {
        use crate::update_controller::child::OwnedChild;
        use std::process::Stdio;

        let temp = tempfile::tempdir().unwrap();
        let fixture = format!(
            "{}::gateway_term_fixture",
            module_path!().split_once("::").unwrap().1
        );
        let mut command = tokio::process::Command::new(std::env::current_exe().unwrap());
        command
            .args(["--exact", &fixture, "--ignored", "--nocapture"])
            .env("ELASTOS_GATEWAY_TERM_FIXTURE_ROOT", temp.path())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let mut child = OwnedChild::spawn(&mut command).unwrap();
        let pid = child.pid();
        let root = temp.path().to_path_buf();
        let journey = tokio::spawn(async move {
            let wait_limit = Duration::from_secs(30);
            let ready_deadline = tokio::time::Instant::now() + wait_limit;
            let pids_path = root.join("owned-pids.json");
            while !pids_path.exists() {
                assert!(
                    crate::update_controller::child::observe_exit(pid)
                        .unwrap()
                        .is_none(),
                    "gateway fixture exited before readiness"
                );
                assert!(
                    tokio::time::Instant::now() < ready_deadline,
                    "gateway fixture {pid} did not publish owned child readiness at {} within {wait_limit:?}",
                    pids_path.display()
                );
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            let pids: Vec<u32> =
                serde_json::from_slice(&std::fs::read(pids_path).unwrap()).unwrap();
            let home = std::fs::read_to_string(root.join("home-url")).unwrap();
            let coords_path = crate::runtime_control::gateway_runtime_coord_path(&root);
            let coords: crate::runtime_control::RuntimeCoords =
                serde_json::from_slice(&std::fs::read(&coords_path).unwrap()).unwrap();
            assert_eq!(coords.pid, pid);
            assert_eq!(coords.home_url, home);
            let home = url::Url::parse(&home).unwrap();
            let public_authority = home.authority();
            let control_authority = coords.api_url.strip_prefix("http://").unwrap();
            let public = tokio::net::TcpStream::connect(public_authority)
                .await
                .unwrap();
            let control = tokio::net::TcpStream::connect(control_authority)
                .await
                .unwrap();
            let mut streams = [public, control];
            let requests = [
                format!("POST /api/auth/passkey/register/begin HTTP/1.1\r\nHost: {public_authority}\r\nOrigin: {}\r\nContent-Type: application/json\r\nContent-Length: 1000\r\nExpect: 100-continue\r\n\r\n", home.origin().ascii_serialization()),
                format!("POST /api/auth/attach HTTP/1.1\r\nHost: {control_authority}\r\nContent-Type: application/json\r\nContent-Length: 1000\r\nExpect: 100-continue\r\n\r\n"),
            ];
            let mut buffer = [0; 128];
            for (index, (stream, request)) in streams.iter_mut().zip(requests).enumerate() {
                stream.write_all(request.as_bytes()).await.unwrap();
                let count = tokio::time::timeout(wait_limit, stream.read(&mut buffer))
                    .await
                    .unwrap_or_else(|_| {
                        panic!("gateway stream {index} (0=public, 1=control) still pending 100 Continue after {wait_limit:?}")
                    })
                    .unwrap();
                assert!(
                    String::from_utf8_lossy(&buffer[..count]).starts_with("HTTP/1.1 100 Continue")
                );
                stream.write_all(b"{").await.unwrap();
            }
            assert_eq!(unsafe { libc::kill(pid as libc::pid_t, libc::SIGTERM) }, 0);
            // Startup consumes none of the drain budget. Completion includes the
            // HTTP drain and cleanup of children in separate process groups.
            let drain_deadline = tokio::time::Instant::now() + wait_limit;
            let status = loop {
                if let Some(status) = crate::update_controller::child::observe_exit(pid).unwrap() {
                    break status;
                }
                assert!(
                    tokio::time::Instant::now() < drain_deadline,
                    "TERM did not finish gateway drain within {wait_limit:?}: gateway fixture {pid} still running; owned child pids: {pids:?}; coordinates pending: {}",
                    coords_path.exists()
                );
                tokio::time::sleep(Duration::from_millis(10)).await;
            };
            assert!(status.success(), "gateway TERM fixture failed: {status}");
            assert!(!coords_path.exists());
            for pid in pids {
                assert_eq!(unsafe { libc::kill(pid as libc::pid_t, 0) }, -1);
                assert_eq!(
                    std::io::Error::last_os_error().raw_os_error(),
                    Some(libc::ESRCH)
                );
            }
            for (index, stream) in streams.iter_mut().enumerate() {
                let closed = tokio::time::timeout_at(drain_deadline, stream.read(&mut buffer))
                    .await
                    .unwrap_or_else(|_| {
                        panic!("TERM left gateway stream {index} (0=public, 1=control) pending EOF at the {wait_limit:?} drain deadline")
                    });
                assert!(matches!(closed, Ok(0)) || closed.is_err());
            }
        });
        let result = journey.await;
        // Keep the child and test Home alive through cleanup, including assertion panic.
        child.stop().await.unwrap();
        result.unwrap();
    }

    #[cfg(unix)]
    fn gateway_term_ready(url: &str) {
        let root = PathBuf::from(std::env::var_os("ELASTOS_GATEWAY_TERM_FIXTURE_ROOT").unwrap());
        // The journey reads it whole.
        std::fs::write(root.join("home-url.pending"), url).unwrap();
        std::fs::rename(root.join("home-url.pending"), root.join("home-url")).unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    #[ignore = "isolated subprocess fixture for term_drains_gateway_streams_and_separate_owned_child_groups"]
    async fn gateway_term_fixture() {
        let root = PathBuf::from(std::env::var_os("ELASTOS_GATEWAY_TERM_FIXTURE_ROOT").unwrap());
        let shutdown = shutdown_signal().unwrap();
        crate::update_controller::watch_parent().unwrap();
        let helper = crate::api::server::HostHelperProcess {
            name: "TERM drain fixture helper",
            child: std::process::Command::new("sleep")
                .arg("60")
                .spawn()
                .unwrap()
                .into(),
        };
        let helper_pid = helper.child.id();
        let child_root = root.clone();
        let managed = tokio::spawn(async move {
            let coords_path = crate::runtime_control::gateway_runtime_coord_path(&child_root);
            let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
            // Home says where it is only after it has written its coordinates.
            let home_url = child_root.join("home-url");
            while !coords_path.exists() || !home_url.exists() {
                assert!(
                    tokio::time::Instant::now() < deadline,
                    "gateway fixture did not publish its address and runtime coordinates at {} within 30s",
                    coords_path.display()
                );
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            let owner = crate::runtime_control::gateway_children::Owner::read(&child_root).unwrap();
            let (mut child, descendant_pid) = crate::runtime_control::gateway_children::test_child(
                &owner,
                &child_root.join("managed-runtime.json"),
            )
            .await;
            let pid = child.child.id();
            child.ready();
            drop(child);
            let pids_pending = child_root.join("owned-pids.pending");
            std::fs::write(
                &pids_pending,
                serde_json::to_vec(&[helper_pid, pid, descendant_pid]).unwrap(),
            )
            .unwrap();
            // The parent treats this path as readiness; publish only complete JSON.
            std::fs::rename(pids_pending, child_root.join("owned-pids.json")).unwrap();
        });
        start_gateway_server_with_shutdown(
            "127.0.0.1:0",
            Some(Arc::new(ProviderRegistry::new())),
            GatewayCollaborationContext::default(),
            root.join("cache"),
            root,
            Some(gateway_term_ready),
            shutdown,
        )
        .await
        .unwrap();
        managed.await.unwrap();
        drop(helper);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn browser_home_ready_serves_router_and_shutdown_releases_resources() {
        let _permit = crate::test_support::enter_heavy_test().await;
        let temp = tempfile::tempdir().unwrap();
        // The next gateway takes the same port, so it stays held until then.
        let (bound, _held) = own_gateway().await;
        let addr = bound.addr.clone();
        let (ready_tx, ready_rx) = oneshot::channel();
        let (stop_tx, stop_rx) = oneshot::channel();
        let data = temp.path().to_path_buf();
        let task_data = data.clone();
        // Match the real gateway caller's owned child guard. Even an open HTTP
        // body must let gateway shutdown return so this guard can reap its child.
        let helper = crate::api::server::HostHelperProcess {
            name: "gateway shutdown test",
            child: std::process::Command::new("sleep")
                .arg("60")
                .spawn()
                .unwrap()
                .into(),
        };
        let helper_pid = helper.child.id();
        let ready = std::cell::Cell::new(Some(ready_tx));
        let server = tokio::spawn(READY_URL.scope(ready, async move {
            let _helper = helper;
            serve_gateway(
                bound,
                Some(Arc::new(ProviderRegistry::new())),
                GatewayCollaborationContext::default(),
                task_data.join("cache"),
                task_data,
                Some(record_ready),
                async {
                    let _ = stop_rx.await;
                },
            )
            .await
        }));
        let journey_data = data.clone();
        let journey_addr = addr.clone();
        // A joined task returns assertion failures so gateway cleanup still runs.
        let journey = tokio::spawn(async move {
            let data = journey_data;
            let addr = journey_addr;
            let home = tokio::time::timeout(Duration::from_secs(5), ready_rx)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(home, format!("http://{addr}/home/"));
            let home_url = url::Url::parse(&home).unwrap();
            let authority = home_url.authority();
            let origin = home_url.origin().ascii_serialization();
            let owner = crate::runtime_control::gateway_children::Owner::read(&data).unwrap();
            let managed_coords_path = data.join("runtime-coords-home.json");
            let (mut managed, managed_helper_pid) =
                crate::runtime_control::gateway_children::test_child(&owner, &managed_coords_path)
                    .await;
            let managed_pid = managed.child.id();
            managed.ready();
            drop(managed);
            let unrelated = crate::api::server::HostHelperProcess {
                name: "unrelated runtime fixture",
                child: std::process::Command::new("sleep")
                    .arg("60")
                    .spawn()
                    .unwrap()
                    .into(),
            };
            let response = reqwest::Client::builder()
                .no_proxy()
                .timeout(Duration::from_secs(5))
                .build()
                .unwrap()
                .get(home_url.join("/healthz").unwrap())
                .send()
                .await
                .unwrap();
            assert_eq!(response.status(), reqwest::StatusCode::OK);
            // Exercise each socket directly. A request to the name alone can
            // succeed even when one family has no router.
            for address in tokio::net::lookup_host(&addr).await.unwrap() {
                if address.is_ipv6() {
                    if let Err(error) = TcpListener::bind((address.ip(), 0)).await {
                        assert!(ipv6_unavailable(&error));
                        continue;
                    }
                }
                assert_home_health(address).await;
            }

            // A late startup failure after binding must still leave the callback untouched.
            let owned_coords_path = crate::runtime_control::gateway_runtime_coord_path(&data);
            let owned_coords = std::fs::read(&owned_coords_path).unwrap();
            let duplicate = start_gateway_server_with_ready(
                "127.0.0.1:0",
                Some(Arc::new(ProviderRegistry::new())),
                GatewayCollaborationContext::default(),
                data.join("cache"),
                data.clone(),
                Some(unexpected_ready),
            )
            .await
            .unwrap_err();
            assert!(duplicate
                .to_string()
                .contains("already running for this data root"));
            assert_eq!(std::fs::read(&owned_coords_path).unwrap(), owned_coords);

            // Expect:100 proves Axum started reading this streaming request body.
            // Keep it incomplete while shutdown begins, as an SSE/WebSocket client
            // likewise keeps an in-flight connection alive after the listener closes.
            let mut streaming = tokio::net::TcpStream::connect(authority).await.unwrap();
            streaming
                .write_all(format!(
                    "POST /api/auth/passkey/register/begin HTTP/1.1\r\nHost: {authority}\r\nOrigin: {origin}\r\nContent-Type: application/json\r\nContent-Length: 1000\r\nExpect: 100-continue\r\n\r\n"
                ).as_bytes())
                .await
                .unwrap();
            let mut interim = [0; 128];
            let length = tokio::time::timeout(Duration::from_secs(2), streaming.read(&mut interim))
                .await
                .unwrap()
                .unwrap();
            assert!(String::from_utf8_lossy(&interim[..length]).starts_with("HTTP/1.1 100 Continue"));
            streaming.write_all(b"{").await.unwrap();
            let coords_path = data.join("gateway-runtime-coords.json");
            assert!(coords_path.is_file());
            let coords: crate::runtime_control::RuntimeCoords =
                serde_json::from_slice(&std::fs::read(&coords_path).unwrap()).unwrap();
            assert_eq!(coords.home_url, home);
            assert_eq!(
                coords.binary_sha256,
                crate::runtime_control::sha256_file(&std::env::current_exe().unwrap()).unwrap()
            );
            let control_addr = coords.api_url.strip_prefix("http://").unwrap();
            let mut control_stream = tokio::net::TcpStream::connect(control_addr).await.unwrap();
            control_stream.write_all(format!("POST /api/auth/attach HTTP/1.1\r\nHost: {control_addr}\r\nContent-Type: application/json\r\nContent-Length: 1000\r\nExpect: 100-continue\r\n\r\n").as_bytes()).await.unwrap();
            let length =
                tokio::time::timeout(Duration::from_secs(2), control_stream.read(&mut interim))
                    .await
                    .unwrap()
                    .unwrap();
            assert!(String::from_utf8_lossy(&interim[..length]).starts_with("HTTP/1.1 100 Continue"));

            (
                streaming,
                control_stream,
                interim,
                coords_path,
                managed_pid,
                managed_helper_pid,
                unrelated,
            )
        })
        .await;

        let _ = stop_tx.send(());
        let mut server = server;
        let stopped = tokio::time::timeout(Duration::from_secs(5), &mut server).await;
        if stopped.is_err() {
            server.abort();
            let _ = server.await;
            panic!("gateway shutdown waited for a client stream to close");
        }
        stopped.unwrap().unwrap().unwrap();
        let (
            mut streaming,
            mut control_stream,
            mut interim,
            coords_path,
            managed_pid,
            managed_helper_pid,
            unrelated,
        ) = journey.unwrap();
        let control_closed =
            tokio::time::timeout(Duration::from_secs(1), control_stream.read(&mut interim))
                .await
                .unwrap();
        assert!(matches!(control_closed, Ok(0)) || control_closed.is_err());
        assert_eq!(unsafe { libc::kill(managed_pid as i32, 0) }, -1);
        assert_eq!(unsafe { libc::kill(managed_helper_pid as i32, 0) }, -1);
        assert_eq!(unsafe { libc::kill(unrelated.child.id() as i32, 0) }, 0);
        let closed = tokio::time::timeout(Duration::from_secs(1), streaming.read(&mut interim))
            .await
            .expect("shutdown must close the held client connection");
        assert!(matches!(closed, Ok(0)) || closed.is_err());
        // Completing the body after shutdown cannot resume its request handler.
        let remainder = format!("}}{}", " ".repeat(998));
        let _ = streaming.write_all(remainder.as_bytes()).await;
        let after_write =
            tokio::time::timeout(Duration::from_secs(1), streaming.read(&mut interim))
                .await
                .expect("the closed connection must remain closed");
        assert!(matches!(after_write, Ok(0)) || after_write.is_err());
        assert!(
            !coords_path.exists(),
            "local control ownership must be released"
        );
        #[cfg(unix)]
        {
            assert_eq!(unsafe { libc::kill(helper_pid as i32, 0) }, -1);
            assert_eq!(
                std::io::Error::last_os_error().raw_os_error(),
                Some(libc::ESRCH)
            );
        }
        // An upload that an earlier process left does not outlive this start.
        let left = data.join("Runtime/ObjectUploadSessions/object-upload-1-1");
        std::fs::create_dir_all(&left).unwrap();
        std::fs::write(left.join("payload.bin"), b"plain").unwrap();
        // On Linux a stopped Home listens in no copy of its socket. Elsewhere a
        // program that another test starts keeps a copy until its own code runs.
        // That is short; the gateway itself let go.
        #[cfg(not(target_os = "linux"))]
        {
            use crate::api::gateway::gateway_tests;
            let limit = Duration::from_millis(250);
            let let_go = gateway_tests::comes_without_a_later_look(limit, async || {
                for address in tokio::net::lookup_host(&addr).await.unwrap() {
                    match TcpListener::bind(address).await {
                        Err(error) if error.kind() == io::ErrorKind::AddrInUse => return false,
                        Err(error) => assert!(ipv6_unavailable(&error), "{error}"),
                        Ok(_) => {}
                    }
                }
                true
            });
            assert!(let_go.await, "the stopped gateway still has its port");
        }
        // Reusing both the address and data root proves listener/reconciler cleanup.
        start_gateway_server_with_shutdown(
            &addr,
            None,
            GatewayCollaborationContext::default(),
            data.join("cache"),
            data,
            None,
            async {},
        )
        .await
        .unwrap();
        assert!(!left.exists());
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn late_busy_bind_explains_the_fixed_port_only_for_browser_home() {
        let held = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = held.local_addr().unwrap();
        let mut output = Vec::new();
        for ready in [None, Some(unexpected_ready as fn(&str))] {
            let Err(error) = bind_direct_gateway(&addr.to_string(), ready, &mut output).await
            else {
                panic!("the held port must refuse the direct bind");
            };
            assert_port_in_use(&error.into(), addr.port());
            if ready.is_none() {
                assert!(output.is_empty());
            }
        }
        assert_eq!(
            String::from_utf8(output).unwrap(),
            "elastos home --browser uses port 8090. For another address, use elastos gateway --addr localhost:8091.\n"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn browser_home_ready_is_skipped_when_port_is_occupied() {
        let temp = tempfile::tempdir().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let error = start_gateway_server_with_ready(
            &listener.local_addr().unwrap().to_string(),
            None,
            GatewayCollaborationContext::default(),
            temp.path().join("cache"),
            temp.path().to_path_buf(),
            Some(unexpected_ready),
        )
        .await
        .unwrap_err();
        assert_port_in_use(&error, listener.local_addr().unwrap().port());
        assert_eq!(
            error.downcast_ref::<std::io::Error>().unwrap().kind(),
            std::io::ErrorKind::AddrInUse
        );
        assert!(!crate::runtime_control::gateway_runtime_coord_path(temp.path()).exists());
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn browser_home_ready_is_skipped_when_auth_setup_fails() {
        let temp = tempfile::tempdir().unwrap();
        let path = crate::auth::auth_state_path(temp.path()).unwrap();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, b"invalid auth state").unwrap();
        let error = start_gateway_server_with_ready(
            "127.0.0.1:0",
            None,
            GatewayCollaborationContext::default(),
            temp.path().join("cache"),
            temp.path().to_path_buf(),
            Some(unexpected_ready),
        )
        .await
        .unwrap_err();
        let error = error.to_string();
        assert!(
            error.starts_with("Home did not start. ")
                && error
                    .contains("The audit record cannot be read. Its file was changed or damaged."),
            "{error}"
        );
        assert!(!crate::runtime_control::gateway_runtime_coord_path(temp.path()).exists());
    }

    #[test]
    fn trusted_gateway_api_url_preserves_operator_localhost() {
        assert_eq!(
            trusted_gateway_api_url("localhost:61180").unwrap(),
            "http://localhost:61180"
        );
    }

    #[test]
    fn trusted_gateway_api_url_replaces_unspecified_bind_address() {
        assert_eq!(
            trusted_gateway_api_url("0.0.0.0:8090").unwrap(),
            "http://localhost:8090"
        );
    }

    /// Gateway A is the live Home. A plan written after it is up stays
    /// `dispatching` when a second start on this data dir is refused.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_refused_second_gateway_keeps_a_dispatching_plan() {
        let temp = tempfile::tempdir().unwrap();
        let data = temp.path().to_path_buf();
        let bound = own_gateway().await.0;
        let (stop_tx, stop_rx) = oneshot::channel();
        let task_data = data.clone();
        let server = tokio::spawn(async move {
            serve_gateway(
                bound,
                Some(Arc::new(ProviderRegistry::new())),
                GatewayCollaborationContext::default(),
                task_data.join("cache"),
                task_data,
                None,
                async {
                    let _ = stop_rx.await;
                },
            )
            .await
        });
        let coords = crate::runtime_control::gateway_runtime_coord_path(&data);
        let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
        while !coords.is_file() {
            if server.is_finished() || tokio::time::Instant::now() >= deadline {
                let _ = stop_tx.send(());
                let joined = tokio::time::timeout(Duration::from_secs(5), server).await;
                panic!("gateway A did not become the live Home: {joined:?}");
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        let owner = "person:owner";
        let requester = "agent:v2:0123456789abcdef0123456789abcdef";
        let capsule = "capsule:agent-host";
        let session = "session:agent-1";
        let plan = serde_json::json!({
            "steps": [{ "scheme": "availability", "operation": "status", "request": {} }]
        });
        let created = super::super::submit_pending_agent_plan(
            &data, owner, requester, capsule, session, &plan, 1,
        )
        .unwrap();
        let id = created["request_id"].as_str().unwrap().to_string();
        let path = data.join("inspect-actions").join(format!("{id}.json"));
        let mut value: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        value["status"] = serde_json::json!("dispatching");
        std::fs::write(&path, serde_json::to_vec_pretty(&value).unwrap()).unwrap();

        let duplicate = start_gateway_server_with_ready(
            "127.0.0.1:0",
            Some(Arc::new(ProviderRegistry::new())),
            GatewayCollaborationContext::default(),
            data.join("cache"),
            data.clone(),
            Some(unexpected_ready),
        )
        .await
        .unwrap_err();
        let stored: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        let status = stored["status"].as_str().unwrap().to_string();
        let _ = stop_tx.send(());
        let _ = tokio::time::timeout(Duration::from_secs(20), server).await;
        assert!(
            duplicate
                .to_string()
                .contains("already running for this data root"),
            "{duplicate}"
        );
        assert_eq!(
            status, "dispatching",
            "a refused second start rewrote the live gateway's plan to {status}"
        );
    }

    /// Coordinates that name another process by its update generation and
    /// kernel start are a live owner. This start does not hold the host lock,
    /// so it must not rewrite that owner's plan.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_live_owner_with_another_pid_keeps_a_dispatching_plan() {
        let temp = tempfile::tempdir().unwrap();
        let data = temp.path().to_path_buf();
        let mut held = std::process::Command::new("sleep")
            .arg("60")
            .spawn()
            .unwrap();
        let pid = held.id();
        let start = crate::update_controller::child::process_start(pid)
            .expect("the owner process has a kernel start");
        let coords = crate::runtime_control::RuntimeCoords {
            api_url: "http://127.0.0.1:9".to_string(),
            attach_secret: "secret".to_string(),
            pid,
            runtime_kind: crate::runtime_control::RUNTIME_KIND_GATEWAY.to_string(),
            binary_sha256: String::new(),
            policy_sha256: String::new(),
            dependency_sha256: String::new(),
            generation: "owner-generation".to_string(),
            process_start: start,
            home_url: String::new(),
        };
        crate::runtime_control::write_runtime_coords(
            &crate::runtime_control::gateway_runtime_coord_path(&data),
            &coords,
        )
        .unwrap();
        let owner = "person:owner";
        let requester = "agent:v2:0123456789abcdef0123456789abcdef";
        let capsule = "capsule:agent-host";
        let session = "session:agent-1";
        let plan = serde_json::json!({
            "steps": [{ "scheme": "availability", "operation": "status", "request": {} }]
        });
        let created = super::super::submit_pending_agent_plan(
            &data, owner, requester, capsule, session, &plan, 1,
        )
        .unwrap();
        let id = created["request_id"].as_str().unwrap().to_string();
        let path = data.join("inspect-actions").join(format!("{id}.json"));
        let mut value: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        value["status"] = serde_json::json!("dispatching");
        std::fs::write(&path, serde_json::to_vec_pretty(&value).unwrap()).unwrap();

        let (ready_tx, ready_rx) = oneshot::channel();
        *LIVE_OWNER_READY.lock().unwrap() = Some(ready_tx);
        let (stop_tx, stop_rx) = oneshot::channel();
        let bound = own_gateway().await.0;
        let task_data = data.clone();
        let server = tokio::spawn(async move {
            serve_gateway(
                bound,
                None,
                GatewayCollaborationContext::default(),
                task_data.join("cache"),
                task_data,
                Some(record_live_owner_ready),
                async {
                    let _ = stop_rx.await;
                },
            )
            .await
        });
        let ready = tokio::time::timeout(Duration::from_secs(20), ready_rx).await;
        let stored: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        let status = stored["status"].as_str().unwrap().to_string();
        let _ = stop_tx.send(());
        let _ = tokio::time::timeout(Duration::from_secs(20), server).await;
        let _ = held.kill();
        let _ = held.wait();
        assert!(ready.is_ok(), "gateway did not become ready: {ready:?}");
        assert_eq!(
            status, "dispatching",
            "a start beside a live owner rewrote the plan to {status}"
        );
    }

    #[cfg(unix)]
    fn plant_dispatching_plan(data: &std::path::Path) -> std::path::PathBuf {
        let owner = "person:owner";
        let requester = "agent:v2:0123456789abcdef0123456789abcdef";
        let capsule = "capsule:agent-host";
        let session = "session:agent-1";
        let plan = serde_json::json!({
            "steps": [{ "scheme": "availability", "operation": "status", "request": {} }]
        });
        let created = super::super::submit_pending_agent_plan(
            data, owner, requester, capsule, session, &plan, 1,
        )
        .unwrap();
        let id = created["request_id"].as_str().unwrap().to_string();
        let path = data.join("inspect-actions").join(format!("{id}.json"));
        let mut value: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        value["status"] = serde_json::json!("dispatching");
        std::fs::write(&path, serde_json::to_vec_pretty(&value).unwrap()).unwrap();
        path
    }

    #[cfg(unix)]
    fn write_gateway_coords(
        data: &std::path::Path,
        pid: u32,
        generation: &str,
        process_start: &str,
    ) {
        let coords = crate::runtime_control::RuntimeCoords {
            api_url: "http://127.0.0.1:9".to_string(),
            attach_secret: "secret".to_string(),
            pid,
            runtime_kind: crate::runtime_control::RUNTIME_KIND_GATEWAY.to_string(),
            binary_sha256: String::new(),
            policy_sha256: String::new(),
            dependency_sha256: String::new(),
            generation: generation.to_string(),
            process_start: process_start.to_string(),
            home_url: String::new(),
        };
        crate::runtime_control::write_runtime_coords(
            &crate::runtime_control::gateway_runtime_coord_path(data),
            &coords,
        )
        .unwrap();
    }

    #[cfg(unix)]
    async fn status_after_gateway_listens(
        data: std::path::PathBuf,
        plan: &std::path::Path,
    ) -> (bool, String) {
        let bound = own_gateway().await.0;
        let addr = bound.addr.clone();
        let (stop_tx, stop_rx) = oneshot::channel();
        let task_data = data.clone();
        let server = tokio::spawn(async move {
            serve_gateway(
                bound,
                None,
                GatewayCollaborationContext::default(),
                task_data.join("cache"),
                task_data,
                None,
                async {
                    let _ = stop_rx.await;
                },
            )
            .await
        });
        let listened = answers(&addr, &server).await;
        let stored: serde_json::Value =
            serde_json::from_slice(&std::fs::read(plan).unwrap()).unwrap();
        let status = stored["status"].as_str().unwrap().to_string();
        let _ = stop_tx.send(());
        let _ = tokio::time::timeout(Duration::from_secs(20), server).await;
        (listened, status)
    }

    /// Leftover coordinates name a live foreign pid, and this process holds
    /// the data directory host lock. The stranded plan is settled.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_locked_restart_settles_a_plan_named_by_a_live_foreign_pid() {
        let temp = tempfile::tempdir().unwrap();
        let data = temp.path().to_path_buf();
        let _host = crate::host_lock::acquire_host_process_lock(&data, "gateway", "127.0.0.1:9")
            .expect("this process holds the host lock");
        let mut held = std::process::Command::new("sleep")
            .arg("60")
            .spawn()
            .unwrap();
        let start = crate::update_controller::child::process_start(held.id()).unwrap_or_default();
        write_gateway_coords(&data, held.id(), "owner-generation", &start);
        let plan = plant_dispatching_plan(&data);
        let (listened, status) = status_after_gateway_listens(data, &plan).await;
        let _ = held.kill();
        let _ = held.wait();
        assert!(listened, "gateway did not listen");
        assert_eq!(
            status, "unresolved",
            "a locked restart left the stranded plan {status}"
        );
    }

    /// A live pid with neither an update generation nor a kernel start is not
    /// an owner. The stranded plan is settled.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_live_foreign_pid_without_generation_and_start_is_settled() {
        let temp = tempfile::tempdir().unwrap();
        let data = temp.path().to_path_buf();
        let mut held = std::process::Command::new("sleep")
            .arg("60")
            .spawn()
            .unwrap();
        write_gateway_coords(&data, held.id(), "", "");
        let plan = plant_dispatching_plan(&data);
        let (listened, status) = status_after_gateway_listens(data, &plan).await;
        let _ = held.kill();
        let _ = held.wait();
        assert!(listened, "gateway did not listen");
        assert_eq!(status, "unresolved", "a bare pid kept the plan {status}");
    }

    /// Another process holds the data directory host lock. Its plan stays
    /// dispatching.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_host_lock_held_by_another_process_keeps_a_dispatching_plan() {
        let temp = tempfile::tempdir().unwrap();
        let data = temp.path().to_path_buf();
        let lock_path = data.join("host-process.lock");
        let ready = data.join("lock-ready");
        let mut holder = std::process::Command::new("python3")
            .arg("-c")
            .arg(
                "import fcntl,json,os,sys,time\n\
                 path,ready=sys.argv[1],sys.argv[2]\n\
                 os.makedirs(os.path.dirname(path), exist_ok=True)\n\
                 handle=open(path,'a+')\n\
                 fcntl.flock(handle.fileno(), fcntl.LOCK_EX)\n\
                 handle.seek(0); handle.truncate()\n\
                 handle.write(json.dumps({'pid':os.getpid(),'role':'gateway','addr':'127.0.0.1:9','generation':'owner'}))\n\
                 handle.flush(); os.fsync(handle.fileno())\n\
                 flag=open(ready,'w')\n\
                 flag.write('1'); flag.flush(); os.fsync(flag.fileno())\n\
                 time.sleep(60)\n",
            )
            .arg(&lock_path)
            .arg(&ready)
            .spawn()
            .expect("python3 holds the host lock");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !ready.is_file() {
            if holder.try_wait().unwrap().is_some() || std::time::Instant::now() >= deadline {
                let _ = holder.kill();
                let _ = holder.wait();
                panic!("the other process did not take the host lock");
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let plan = plant_dispatching_plan(&data);
        let (listened, status) = status_after_gateway_listens(data, &plan).await;
        let _ = holder.kill();
        let _ = holder.wait();
        assert!(listened, "gateway did not listen");
        assert_eq!(
            status, "dispatching",
            "a start beside the lock holder rewrote the plan to {status}"
        );
    }

    /// Approved and dispatching agent plans survive a crash. A gateway start
    /// must settle them to unknown. Today they stay as written, so the
    /// requester's result call has nothing to answer.
    #[cfg(unix)]
    #[tokio::test]
    async fn stranded_agent_plan_is_unknown_after_gateway_start() {
        let temp = tempfile::tempdir().unwrap();
        let owner = "person:owner";
        let requester = "agent:v2:0123456789abcdef0123456789abcdef";
        let capsule = "capsule:agent-host";
        let session = "session:agent-1";
        let plan = serde_json::json!({
            "steps": [{ "scheme": "availability", "operation": "status", "request": {} }]
        });
        let mut ids = Vec::new();
        for now in [1_u64, 2, 3] {
            let created = super::super::submit_pending_agent_plan(
                temp.path(),
                owner,
                requester,
                capsule,
                session,
                &plan,
                now,
            )
            .unwrap();
            ids.push(created["request_id"].as_str().unwrap().to_string());
        }
        for (id, status) in [(&ids[0], "approved"), (&ids[1], "dispatching")] {
            let path = temp
                .path()
                .join("inspect-actions")
                .join(format!("{id}.json"));
            let mut value: serde_json::Value =
                serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
            value["status"] = serde_json::json!(status);
            std::fs::write(&path, serde_json::to_vec_pretty(&value).unwrap()).unwrap();
        }
        let bound = own_gateway().await.0;
        let addr = bound.addr.clone();
        let (stop_tx, stop_rx) = oneshot::channel();
        let data = temp.path().to_path_buf();
        let task_data = data.clone();
        let server = tokio::spawn(async move {
            serve_gateway(
                bound,
                None,
                GatewayCollaborationContext::default(),
                task_data.join("cache"),
                task_data,
                None,
                async {
                    let _ = stop_rx.await;
                },
            )
            .await
        });
        let listened = answers(&addr, &server).await;
        let read_deadline = tokio::time::Instant::now() + Duration::from_secs(20);
        let statuses = loop {
            let statuses: Vec<String> = ids
                .iter()
                .map(|id| {
                    let path = data.join("inspect-actions").join(format!("{id}.json"));
                    let value: serde_json::Value =
                        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
                    value["status"].as_str().unwrap().to_string()
                })
                .collect();
            if statuses == ["unresolved", "unresolved", "instance ended"]
                || server.is_finished()
                || tokio::time::Instant::now() >= read_deadline
            {
                break statuses;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        };
        let result = super::super::agent_plan_result_for_requester(
            &data, &ids[0], owner, requester, capsule, session,
        );
        let state = super::super::GatewayState {
            provider_registry: None,
            collaboration_chat_product_port: None,
            collaboration_presence_product_port: None,
            carrier_endpoint: None,
            collaboration_discovery_service: None,
            browser_internet: Default::default(),
            walletconnect: Default::default(),
            identity_manager: Arc::new(std::sync::OnceLock::new()),
            cache_dir: data.join("cache"),
            data_dir: data.clone(),
        };
        let context = super::super::HomeLaunchTokenContext::for_test(
            owner,
            "session:owner",
            None,
            "grant:owner",
            crate::auth::PrincipalKind::Human,
        );
        let dispatch = super::super::gateway_inspect_actions::dispatch_approved_agent_plan(
            &state, &context, &ids[0],
        )
        .await;
        let after = {
            let path = data
                .join("inspect-actions")
                .join(format!("{}.json", ids[0]));
            let value: serde_json::Value =
                serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
            value["status"].as_str().unwrap().to_string()
        };
        let _ = stop_tx.send(());
        let joined = tokio::time::timeout(Duration::from_secs(20), server).await;
        let result_text = match &result {
            Ok(value) => value.to_string(),
            Err(error) => error.to_string(),
        };
        let dispatch_text = match &dispatch {
            Ok(value) => format!("dispatched: {value}"),
            Err(error) => error.to_string(),
        };
        assert!(
            listened
                && statuses == ["unresolved", "unresolved", "instance ended"]
                && result.as_ref().is_ok_and(|value| {
                    value["status"] == "unresolved"
                        && value["dispatch_result"]["reason"]
                            == "a dispatch cannot survive a restart"
                })
                && dispatch_text.contains("not approved")
                && after == "unresolved",
            "stranded plans stayed {statuses:?}; result {result_text}; dispatch {dispatch_text}; after {after}; listened {listened}; server {joined:?}"
        );
    }

    #[cfg(unix)]
    static REFUSED_START_READY: Mutex<Option<oneshot::Sender<()>>> = Mutex::new(None);

    #[cfg(unix)]
    fn record_refused_start_ready(_: &str) {
        if let Some(ready) = REFUSED_START_READY.lock().unwrap().take() {
            let _ = ready.send(());
        }
    }

    #[cfg(unix)]
    fn inspect_action_files(data: &std::path::Path) -> Vec<(std::ffi::OsString, Vec<u8>)> {
        let mut files: Vec<_> = std::fs::read_dir(data.join("inspect-actions"))
            .unwrap()
            .map(|entry| {
                let entry = entry.unwrap();
                (entry.file_name(), std::fs::read(entry.path()).unwrap())
            })
            .collect();
        files.sort();
        files
    }

    /// A refused file prepare leaves `ElastOS` unmade, so the owner can move the
    /// five encrypted roots aside and recover. Home still starts. Its agent start
    /// steps make no `ElastOS` and leave the plan files as they were.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_refused_file_prepare_start_leaves_elastos_and_plans_unchanged() {
        let temp = tempfile::tempdir().unwrap();
        let data = temp.path().to_path_buf();
        plant_dispatching_plan(&data);
        assert!(
            !data.join("ElastOS").exists(),
            "planting a plan made ElastOS"
        );
        let before = inspect_action_files(&data);
        crate::local_apps::set_local_apps_refusal(
            &data,
            Some("the local file key does not match".to_string()),
        );
        assert!(crate::local_apps::refusal_leaves_elastos_unmade(&data));
        let (ready_tx, ready_rx) = oneshot::channel();
        *REFUSED_START_READY.lock().unwrap() = Some(ready_tx);
        let (stop_tx, stop_rx) = oneshot::channel();
        let bound = own_gateway().await.0;
        let task_data = data.clone();
        let server = tokio::spawn(async move {
            serve_gateway(
                bound,
                None,
                GatewayCollaborationContext::default(),
                task_data.join("cache"),
                task_data,
                Some(record_refused_start_ready),
                async {
                    let _ = stop_rx.await;
                },
            )
            .await
        });
        let ready = tokio::time::timeout(Duration::from_secs(20), ready_rx).await;
        let made_at_start = data.join("ElastOS").exists();
        let after_start = inspect_action_files(&data);
        let _ = stop_tx.send(());
        let joined = tokio::time::timeout(Duration::from_secs(20), server).await;
        let made_at_stop = data.join("ElastOS").exists();
        let after_stop = inspect_action_files(&data);
        crate::local_apps::set_local_apps_refusal(&data, None);
        assert!(
            ready.is_ok_and(|sent| sent.is_ok()),
            "a refused prepare start did not open Home: {joined:?}"
        );
        assert!(
            !made_at_start && !made_at_stop,
            "a refused prepare start made ElastOS (start {made_at_start}, stop {made_at_stop})"
        );
        assert!(
            after_start == before && after_stop == before,
            "a refused prepare start changed inspect-actions/"
        );
    }

    #[cfg(all(unix, feature = "passphrase-unlock"))]
    #[tokio::test]
    async fn final_lock_follows_local_unlock_even_when_drain_fails() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path();
        elastos_identity::load_or_create_did(dir).unwrap();
        let tasks = crate::api::home_lock_gateway::KeyTasks::default();
        let drain = async {
            let cancel = crate::home_key_custody::CancellationFlag::new();
            assert!(crate::api::gateway_local_control::home_security_command(
                dir.into(),
                "wrap-keys".into(),
                zeroize::Zeroizing::new(b"twelve chars".to_vec()),
                Some(&cancel),
            )
            .unwrap());
            ((), Err(anyhow::anyhow!("local drain failed")))
        };
        let result = finish_key_shutdown(&tasks, dir, None, drain, |()| async { Ok(()) }).await;
        assert_eq!(result.unwrap_err().to_string(), "local drain failed");
        assert!(
            !crate::HomeKeyVault::is_unlocked(dir),
            "late local unlock survived shutdown"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn gateway_starts_local_control_when_provider_registry_is_none() {
        let _permit = crate::test_support::enter_heavy_test().await;
        let temp = tempfile::tempdir().unwrap();
        let bound = own_gateway().await.0;
        let (ready_tx, ready_rx) = oneshot::channel();
        let (stop_tx, stop_rx) = oneshot::channel();
        let data = temp.path().to_path_buf();
        let task_data = data.clone();
        let ready = std::cell::Cell::new(Some(ready_tx));
        let server = tokio::spawn(READY_URL.scope(ready, async move {
            serve_gateway(
                bound,
                None,
                GatewayCollaborationContext::default(),
                task_data.join("cache"),
                task_data,
                Some(control_ready),
                async {
                    let _ = stop_rx.await;
                },
            )
            .await
        }));
        let home = tokio::time::timeout(Duration::from_secs(20), ready_rx)
            .await
            .unwrap()
            .unwrap();
        let coords = crate::runtime_control::gateway_runtime_coord_path(&data);
        assert!(
            coords.is_file(),
            "GatewayLocalControl did not publish coordinates for {home}"
        );
        assert!(
            crate::api::home_door::services_of(&data).is_some(),
            "an app of this Home reaches no service of it"
        );
        let client = reqwest::Client::new();
        let health = client
            .get(format!(
                "{}/api/health",
                crate::runtime_control::read_attachable_runtime_coords(
                    &data,
                    crate::runtime_control::AttachableRuntimeKind::Gateway,
                )
                .await
                .expect("gateway local control answers")
                .api_url
            ))
            .send()
            .await
            .unwrap();
        assert!(health.status().is_success());
        #[cfg(feature = "passphrase-unlock")]
        let still_open = {
            elastos_identity::load_or_create_did(&data).unwrap();
            let coords = crate::runtime_control::read_attachable_runtime_coords(
                &data,
                crate::runtime_control::AttachableRuntimeKind::Gateway,
            )
            .await
            .unwrap();
            let tokens = crate::runtime_control::attach_to_runtime(&coords)
                .await
                .unwrap();
            for action in ["wrap-keys", "lock", "unlock"] {
                let response = client
                    .post(format!("{}/api/security/{action}", coords.api_url))
                    .bearer_auth(&tokens.shell_token)
                    .timeout(Duration::from_secs(10))
                    .body(if action == "lock" { "" } else { "twelve chars" })
                    .send()
                    .await
                    .unwrap();
                assert!(
                    response.status().is_success(),
                    "{action}: {}",
                    response.status()
                );
                assert_eq!(
                    response
                        .json::<crate::api::gateway_local_control::LocalHomeState>()
                        .await
                        .unwrap()
                        .open,
                    action != "lock"
                );
            }
            // Let the real one-second session watcher run before reading the key.
            tokio::time::sleep(Duration::from_millis(1500)).await;
            crate::auth::reads::load_existing_recovery_archive_key(&data).is_ok()
        };
        let _ = stop_tx.send(());
        tokio::time::timeout(Duration::from_secs(20), server)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        #[cfg(feature = "passphrase-unlock")]
        assert!(still_open, "session watcher closed the operator vault");
        assert!(!crate::HomeKeyVault::is_unlocked(&data));
    }

    #[cfg(all(unix, feature = "passphrase-unlock"))]
    #[tokio::test]
    async fn gateway_shutdown_cleans_up_after_unconfirmed_wallet_lock() {
        use crate::api::gateway::gateway_tests::wallet_key_custody::shutdown_wallet;
        let home = tempfile::tempdir().unwrap();
        let dir = home.path();
        elastos_identity::load_or_create_did(dir).unwrap();
        let (registry, _) = shutdown_wallet(dir, true).await;
        crate::HomeKeyVault::unlock_for_test(dir).unwrap();
        let mut cleaned = false;
        let tasks = Default::default();
        let drain = async { ((), Ok(())) };
        let result = finish_key_shutdown(&tasks, dir, Some(&registry), drain, |()| async {
            assert!(!crate::HomeKeyVault::is_unlocked(dir));
            cleaned = true;
            Ok(())
        })
        .await;
        assert!(cleaned);
        assert_eq!(
            result.unwrap_err().to_string(),
            "The wallet provider did not confirm the lock."
        );
    }

    #[cfg(all(unix, feature = "passphrase-unlock"))]
    #[tokio::test]
    async fn gateway_shutdown_locks_the_home_wallet() {
        check_shutdown(false).await;
    }

    #[cfg(all(unix, feature = "passphrase-unlock"))]
    #[tokio::test]
    async fn gateway_shutdown_returns_wallet_lock_failure_after_cleanup() {
        check_shutdown(true).await;
    }

    #[cfg(all(unix, feature = "passphrase-unlock"))]
    async fn check_shutdown(fail: bool) {
        use crate::api::gateway::gateway_tests::wallet_key_custody::shutdown_wallet;
        use std::os::unix::fs::PermissionsExt;
        let temp = tempfile::tempdir().unwrap();
        let data = temp.path().to_path_buf();
        std::fs::set_permissions(&data, std::fs::Permissions::from_mode(0o700)).unwrap();
        elastos_identity::load_or_create_did(&data).unwrap();
        crate::home_key_custody::HomeKeyVault::unlock_with_kek(
            &data,
            zeroize::Zeroizing::new("test Home passphrase".into()),
        )
        .unwrap();
        assert!(crate::home_key_custody::HomeKeyVault::is_unlocked(&data));
        let (registry, locked) = shutdown_wallet(&data, fail).await;
        let bound = own_gateway().await.0;
        let addr = bound.addr.clone();
        let (stop_tx, stop_rx) = oneshot::channel();
        let (draining, started) = oneshot::channel();
        let task_data = data.clone();
        let server = tokio::spawn(async move {
            serve_gateway(
                bound,
                Some(registry),
                GatewayCollaborationContext::default(),
                task_data.join("cache"),
                task_data,
                None,
                async {
                    let _ = stop_rx.await;
                    let _ = draining.send(());
                },
            )
            .await
        });
        assert!(
            answers(&addr, &server).await,
            "gateway did not listen on {addr}"
        );
        let mut stream = tokio::net::TcpStream::connect(&addr).await.unwrap();
        // The gateway drains an in-flight body for up to 2 s. The outer
        // 20 s join also covers provider shutdown and gateway cleanup.
        stream.write_all(format!("POST /api/auth/passkey/register/begin HTTP/1.1\r\nHost: {addr}\r\nOrigin: http://{addr}\r\nContent-Type: application/json\r\nContent-Length: 2\r\nExpect: 100-continue\r\n\r\n").as_bytes()).await.unwrap();
        let mut interim = [0; 25];
        tokio::time::timeout(Duration::from_secs(2), stream.read_exact(&mut interim))
            .await
            .unwrap()
            .unwrap();
        assert!(interim.starts_with(b"HTTP/1.1 100 Continue"));
        let coordinates = crate::runtime_control::gateway_runtime_coord_path(&data);
        assert!(coordinates.exists());
        assert!(crate::home_key_custody::HomeKeyVault::is_unlocked(&data));
        let _ = stop_tx.send(());
        tokio::time::timeout(Duration::from_secs(2), started)
            .await
            .unwrap()
            .unwrap();
        assert!(
            crate::HomeKeyVault::is_unlocked(&data),
            "locked before HTTP drain"
        );
        stream.write_all(b"{}").await.unwrap();
        drop(stream);
        let result = tokio::time::timeout(Duration::from_secs(20), server)
            .await
            .unwrap()
            .unwrap();
        assert!(
            !coordinates.exists(),
            "gateway left its control coordinates"
        );
        crate::auth::verify_auth_audit_chain_ready(&data).unwrap();
        let state = crate::auth::load_auth_state(&data).unwrap();
        let row = state
            .audit
            .iter()
            .rev()
            .find(|row| row.event_type == "auth.home.locked")
            .unwrap();
        assert_eq!(row.result, if fail { "failed" } else { "ok" });
        if fail {
            assert_eq!(
                result.unwrap_err().to_string(),
                "The wallet provider did not confirm the lock."
            );
        } else {
            result.unwrap();
            assert!(locked());
        }
        assert!(!crate::home_key_custody::HomeKeyVault::is_unlocked(&data));
    }
}
