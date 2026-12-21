//! No-TCP/IP tripwire for capsule-facing Bus paths.
//!
//! Peer and carrier resource URIs that carry a host, port, or URL are refused
//! before any provider call. Production sources in the component worker,
//! compute crate (including Cargo `src/bin` targets), and the three Bus
//! modules must not name raw socket or HTTP client primitives.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::resource_bridge::{
    handle_component_resource_request, handle_remote_request, BridgeContext,
};
use crate::start_census_tests::{
    census_extern_crates, census_use_items, code_only, collect_file_scope_and_data,
    crate_production_roots, crate_target_roots, declared_sources_from,
    declared_sources_from_crates, decoded_strings, in_memory_file_links, inferred_mod_path,
    parse_census_file, production_sources_from, production_sources_from_crates,
    start_census_crate_roots, walk_production_target, without_test_items, CensusBindings,
    CensusUseItem, FileScanData, ModPath, ResolvedScopeGraph, ScopeGraph,
};
use elastos_runtime::capability::token::{ResourceId, TokenConstraints};
use elastos_runtime::capability::Action;
use elastos_runtime::provider::{Provider, ProviderError, ResourceRequest, ResourceResponse};

const EXPECTED_DIRECT_ADDRESSING_REFUSAL: &str =
    "direct TCP/IP or URL addressing is refused; address peers by DID";

fn crates_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crates directory")
        .to_path_buf()
}

/// Completeness trees for one crate: `src/` plus every production root
/// outside `src/`, and the folder that holds an explicit out-of-tree root
/// so a sibling such as `tools/orphan.rs` cannot escape the disk walk.
fn crate_completeness_trees(crate_dir: &Path) -> Vec<PathBuf> {
    let mut trees = vec![crate_dir.join("src")];
    for root in crate_production_roots(crate_dir) {
        if root.starts_with(crate_dir.join("src")) {
            continue;
        }
        if root.exists() {
            trees.push(root.clone());
        }
        if root.is_file() {
            if let Some(parent) = root.parent() {
                if parent != crate_dir && parent.starts_with(crate_dir) {
                    trees.push(parent.to_path_buf());
                }
            }
        }
    }
    trees
}

fn tripwire_crate_specs(crates: &Path) -> Vec<(&'static str, Vec<PathBuf>)> {
    let mut specs = Vec::new();
    for (manifest, crate_name) in [
        ("elastos-compute/Cargo.toml", "elastos-compute"),
        (
            "elastos-component-worker/Cargo.toml",
            "elastos-component-worker",
        ),
    ] {
        for target_roots in crate_target_roots(&crates.join(crate_name)) {
            specs.push((manifest, target_roots));
        }
    }
    specs.push((
        "elastos-server/Cargo.toml",
        vec![
            crates.join("elastos-server/src/component.rs"),
            crates.join("elastos-server/src/resource_bridge.rs"),
            crates.join("elastos-server/src/provider_resource.rs"),
        ],
    ));
    specs
}

fn tripwire_crate_roots(crates: &Path) -> Vec<Vec<PathBuf>> {
    tripwire_crate_specs(crates)
        .into_iter()
        .map(|(_, roots)| roots)
        .collect()
}

fn tripwire_production_roots(crates: &Path) -> Vec<PathBuf> {
    tripwire_crate_roots(crates).into_iter().flatten().collect()
}

fn bridge_context() -> BridgeContext {
    let audit_log = Arc::new(elastos_runtime::primitives::audit::AuditLog::new());
    let store = Arc::new(elastos_runtime::capability::CapabilityStore::new());
    let metrics = Arc::new(elastos_runtime::primitives::metrics::MetricsManager::new());
    let capability_manager = Arc::new(elastos_runtime::capability::CapabilityManager::new(
        store,
        audit_log.clone(),
        metrics,
    ));
    BridgeContext {
        provider_registry: Arc::new(elastos_runtime::provider::ProviderRegistry::new()),
        capability_manager,
        pending_store: Arc::new(
            elastos_runtime::capability::pending::PendingRequestStore::new(audit_log),
        ),
        capsule_id: "tripwire-capsule".to_string(),
        session_id: "tripwire-session".to_string(),
        principal_id: None,
        manifest_capabilities: vec![elastos_common::AuthorityBound::from("elastos://peer/*")],
        data_dir: None,
        launch: None,
        model_token_ceiling: None,
        model_budget: None,
        stop: None,
        host_state: None,
        plan_book: None,
    }
}

fn peer_invoke_line_with_token(id: u64, uri: &str, token: &str) -> String {
    serde_json::json!({
        "id": id,
        "request": {
            "type": "resource_invoke",
            "uri": uri,
            "operation": "list_peers",
            "token": token,
            "body": {}
        }
    })
    .to_string()
}

fn tripwire_token(ctx: &BridgeContext, resource: &str) -> String {
    let token = ctx.capability_manager.grant(
        &ctx.capsule_id,
        ResourceId::new(resource),
        Action::Message,
        TokenConstraints::default(),
        None,
    );
    token.to_base64().unwrap_or_default()
}

#[derive(Default)]
struct CountingProvider {
    calls: std::sync::atomic::AtomicUsize,
    scheme: &'static str,
}

#[async_trait::async_trait]
impl Provider for CountingProvider {
    async fn handle(&self, _request: ResourceRequest) -> Result<ResourceResponse, ProviderError> {
        self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Err(ProviderError::Provider(
            "counting fixture does not implement ResourceRequest".to_string(),
        ))
    }

    fn schemes(&self) -> Vec<&'static str> {
        vec![self.scheme]
    }

    fn name(&self) -> &'static str {
        "counting-provider"
    }

    async fn send_raw(
        &self,
        _request: &serde_json::Value,
    ) -> Result<serde_json::Value, ProviderError> {
        self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(serde_json::json!({
            "status": "ok",
            "data": { "peers": [] }
        }))
    }
}

async fn counting_bridge_context() -> (BridgeContext, Arc<CountingProvider>, Arc<CountingProvider>)
{
    let peer = Arc::new(CountingProvider {
        scheme: "peer",
        ..CountingProvider::default()
    });
    let carrier = Arc::new(CountingProvider {
        scheme: "carrier",
        ..CountingProvider::default()
    });
    let mut ctx = bridge_context();
    ctx.provider_registry
        .register_sub_provider("peer", peer.clone())
        .await
        .expect("register counting peer");
    ctx.provider_registry
        .register("tripwire-carrier", carrier.clone(), false)
        .await
        .expect("register counting carrier");
    ctx.manifest_capabilities = vec![
        elastos_common::AuthorityBound::from("elastos://peer/*"),
        elastos_common::AuthorityBound::from("elastos://carrier/*"),
    ];
    (ctx, peer, carrier)
}

async fn counting_loopback_api() -> (
    String,
    Arc<std::sync::atomic::AtomicUsize>,
    tokio::task::JoinHandle<()>,
) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind counting loopback");
    let addr = listener.local_addr().expect("counting addr");
    let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let hits_clone = hits.clone();
    let task = tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            hits_clone.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let mut buf = vec![0u8; 4096];
            let _ = tokio::io::AsyncReadExt::read(&mut stream, &mut buf).await;
            let body = r#"{"token":"tripwire-token","status":"ok","data":{"peers":[]},"request_id":"tripwire"}"#;
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = tokio::io::AsyncWriteExt::write_all(&mut stream, response.as_bytes()).await;
        }
    });
    (format!("http://{addr}"), hits, task)
}

fn capability_line(id: u64, resource: &str) -> String {
    serde_json::json!({
        "id": id,
        "request": {
            "type": "request_capability",
            "resource": resource,
            "action": "message",
            "reason": "tripwire"
        }
    })
    .to_string()
}

fn direct_address_uris() -> &'static [&'static str] {
    &[
        "elastos://peer/127.0.0.1:8080",
        "elastos://peer/[::1]:443",
        "elastos://peer/::1",
        "elastos://carrier/2001:db8::1/echo",
        "elastos://peer/2001:db8::192.0.2.1",
        "elastos://carrier/2001:db8::192.0.2.1/echo",
        "elastos://peer/::ffff:192.0.2.1",
        "elastos://peer?http://127.0.0.1:8080",
        "elastos://peer/list_peers?url=http://127.0.0.1:8080",
        "elastos://Peer/127.0.0.1:8080",
        "elastos://CARRIER/127.0.0.1:8080/echo",
        "elastos://peer/list_peers#http://127.0.0.1:8080",
        "elastos://peer/list_peers?127.0.0.1=x",
        "elastos://peer/user@[::1]:443",
        "elastos://carrier/user@[::1]:443/echo",
        "elastos://peer/user@127.0.0.1",
        "elastos://peer/127.0.0.1 ",
        "elastos://peer/ [::1]:443",
        "elastos://peer:8080",
        "elastos://peer@127.0.0.1",
        "elastos://peer/did:443",
        "elastos://peer/DID:443",
        "elastos://carrier/did:443/echo",
        "elastos:///peer/127.0.0.1:8080",
        "elastos://./peer/127.0.0.1:8080",
        "elastos:////./peer/[::1]:443",
        "elastos://./carrier/127.0.0.1:8080/echo",
        "elastos:///./Peer/127.0.0.1:8080",
        "elastos://./peer/http://example.invalid/x",
        "elastos:///peer?http://127.0.0.1:8080",
        "elastos://./peer:8080",
        "elastos:///peer@127.0.0.1",
        "ELASTOS://peer/127.0.0.1:8080",
        "Elastos://carrier/10.0.0.2:9/echo",
        "ELASTOS://x/../peer/127.0.0.1:8080",
        "elastos://x/../peer/http://example.invalid/y",
        "elastos://x/../carrier/ws://example.invalid/x",
    ]
}

fn assert_capability_refusal(response: &serde_json::Value, resource: &str) {
    let message = response["response"]["message"].as_str().unwrap_or("");
    assert!(
        message.contains(EXPECTED_DIRECT_ADDRESSING_REFUSAL),
        "resource {resource} must refuse direct addressing, got {response}"
    );
    assert_eq!(
        response["response"]["code"].as_str(),
        Some("direct_addressing_refused"),
        "{resource} {response}"
    );
}

/// Both bridge `request_capability` arms must refuse before a provider call.
/// Deleting either guard fails the arm that lost it.
#[tokio::test]
async fn request_capability_on_component_bridge_refuses_direct_addressing() {
    let ctx = bridge_context();
    for resource in direct_address_uris() {
        let response = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            handle_component_resource_request(&capability_line(7, resource), ctx.clone()),
        )
        .await
        .unwrap_or_else(|_| panic!("component bridge hung on {resource}"))
        .expect("bridge returns a JSON envelope");
        assert_capability_refusal(&response, resource);
        assert!(
            ctx.pending_store.list_pending().await.is_empty(),
            "{resource} must leave the pending store empty"
        );
    }
    // Observe the pending record while the request is active, then settle it.
    // Awaiting the request with no actor waits for the 30 s approval timeout.
    // Inner wait is 2 s; the bridge poll interval is 100 ms. Deleting this
    // settle path fails `request_capability_on_component_bridge_refuses_direct_addressing`.
    let pending = ctx.pending_store.clone();
    let control_ctx = ctx.clone();
    let started = std::time::Instant::now();
    let task = tokio::spawn(async move {
        handle_component_resource_request(
            &capability_line(7, "elastos://peer/list_peers"),
            control_ctx,
        )
        .await
    });
    let deadline = started + std::time::Duration::from_secs(2);
    let request_id = loop {
        if let Some(request) = pending.list_pending().await.first() {
            break request.id.as_str().to_string();
        }
        if task.is_finished() || std::time::Instant::now() >= deadline {
            panic!("valid peer capability request must create one pending record");
        }
        tokio::task::yield_now().await;
    };
    pending
        .deny_request_by(
            &request_id,
            "tripwire control done",
            elastos_runtime::capability::pending::Settler::Shell,
        )
        .await
        .expect("deny control request");
    let control = task
        .await
        .expect("control task")
        .expect("bridge returns a JSON envelope");
    assert!(
        started.elapsed() < std::time::Duration::from_secs(5),
        "capability control must settle without waiting for the approval timeout: {control}"
    );
    assert!(
        pending.list_pending().await.is_empty(),
        "denied control must leave the pending store empty: {control}"
    );
}

#[tokio::test]
async fn request_capability_on_remote_bridge_refuses_direct_addressing() {
    let (api_url, hits, task) = counting_loopback_api().await;
    for resource in direct_address_uris() {
        let response = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            handle_remote_request(
                &capability_line(8, resource),
                &api_url,
                "client-token",
                "tripwire-capsule",
                &[elastos_common::AuthorityBound::from("elastos://peer/*")],
                None,
            ),
        )
        .await
        .unwrap_or_else(|_| panic!("remote bridge hung on {resource}"))
        .expect("bridge returns a JSON envelope");
        assert_capability_refusal(&response, resource);
        assert_eq!(
            hits.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "{resource} must not reach the loopback HTTP server"
        );
    }
    let control = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        handle_remote_request(
            &capability_line(8, "elastos://peer/list_peers"),
            &api_url,
            "client-token",
            "tripwire-capsule",
            &[elastos_common::AuthorityBound::from("elastos://peer/*")],
            None,
        ),
    )
    .await
    .expect("remote control hung")
    .expect("bridge returns a JSON envelope");
    assert_eq!(
        hits.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "valid peer capability request must hit the loopback HTTP server once: {control}"
    );
    task.abort();
}

#[tokio::test]
async fn peer_and_carrier_uris_refuse_url_schemes_and_host_ports() {
    let (ctx, peer, carrier) = counting_bridge_context().await;
    let peer_token = tripwire_token(&ctx, "elastos://peer/*");
    let carrier_token = tripwire_token(&ctx, "elastos://carrier/*");
    for uri in [
        "elastos://peer/http://example.invalid/x",
        "elastos://peer/https://example.invalid",
        "elastos://peer/tcp://10.0.0.1:9",
        "elastos://peer/udp://10.0.0.1:9",
        "elastos://peer/example.invalid:443",
        "elastos://carrier/127.0.0.1:8080/echo",
        "elastos://carrier/https://example.invalid/echo",
        "elastos://peer/user@[::1]:443",
        "elastos://carrier/user@[::1]:443/echo",
        "elastos://peer/user@127.0.0.1",
        "elastos://peer/127.0.0.1 ",
        "elastos://peer/ [::1]:443",
        "elastos://peer/did:443",
        "elastos://peer/DID:443",
        "elastos://carrier/did:443/echo",
        "elastos:///peer/127.0.0.1:8080",
        "elastos://./peer/127.0.0.1:8080",
        "elastos:////./peer/[::1]:443",
        "elastos://./carrier/127.0.0.1:8080/echo",
        "elastos://./peer/http://example.invalid/x",
        "elastos:///peer?http://127.0.0.1:8080",
        "ELASTOS://peer/127.0.0.1:8080",
        "Elastos://carrier/10.0.0.2:9/echo",
        "ELASTOS://x/../peer/127.0.0.1:8080",
    ] {
        let token = if uri.contains("carrier") {
            carrier_token.as_str()
        } else {
            peer_token.as_str()
        };
        let response = handle_component_resource_request(
            &peer_invoke_line_with_token(3, uri, token),
            ctx.clone(),
        )
        .await
        .expect("bridge returns a JSON envelope");
        let message = response["response"]["message"].as_str().unwrap_or("");
        assert!(
            message.contains(EXPECTED_DIRECT_ADDRESSING_REFUSAL),
            "uri {uri} must refuse direct addressing, got {response}"
        );
        assert_eq!(
            response["response"]["code"].as_str(),
            Some("invalid_resource_invoke"),
            "{uri} {response}"
        );
        assert_eq!(
            peer.calls.load(std::sync::atomic::Ordering::SeqCst)
                + carrier.calls.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "uri {uri} must not reach a provider, got {response}"
        );
    }
    let control = handle_component_resource_request(
        &peer_invoke_line_with_token(3, "elastos://peer/list_peers", &peer_token),
        ctx.clone(),
    )
    .await
    .expect("bridge returns a JSON envelope");
    assert_eq!(
        peer.calls.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "authorized control request must increment the peer counter: {control}"
    );
    assert_eq!(
        carrier.calls.load(std::sync::atomic::Ordering::SeqCst),
        0,
        "peer control must not increment the carrier counter: {control}"
    );
    // Carrier resource dispatch belongs to unit 6. Prove the registered
    // fixture counter through the registry. Deleting this control fails
    // `counting_carrier_provider_increments_when_dispatched`.
    let dispatched = ctx
        .provider_registry
        .send_raw("carrier", &serde_json::json!({ "op": "tripwire-control" }))
        .await
        .expect("registered carrier fixture must accept a raw dispatch");
    assert_eq!(
        dispatched["status"].as_str(),
        Some("ok"),
        "carrier fixture dispatch: {dispatched}"
    );
    assert_eq!(
        carrier.calls.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "carrier fixture counter must increment on dispatch: {dispatched}"
    );
}

#[tokio::test]
async fn resource_invoke_on_remote_bridge_refuses_direct_addressing() {
    let (api_url, hits, task) = counting_loopback_api().await;
    for uri in [
        "elastos://peer/127.0.0.1:8080",
        "elastos:///peer/127.0.0.1:8080",
        "elastos://./peer/127.0.0.1:8080",
        "elastos:////./peer/[::1]:443",
        "elastos://./carrier/127.0.0.1:8080/echo",
        "elastos://./peer/http://example.invalid/x",
        "elastos:///peer?http://127.0.0.1:8080",
        "ELASTOS://peer/127.0.0.1:8080",
        "Elastos://carrier/10.0.0.2:9/echo",
        "ELASTOS://x/../peer/127.0.0.1:8080",
    ] {
        let response = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            handle_remote_request(
                &peer_invoke_line_with_token(9, uri, "authorized-looking"),
                &api_url,
                "client-token",
                "tripwire-capsule",
                &[
                    elastos_common::AuthorityBound::from("elastos://peer/*"),
                    elastos_common::AuthorityBound::from("elastos://carrier/*"),
                ],
                None,
            ),
        )
        .await
        .unwrap_or_else(|_| panic!("remote bridge hung on {uri}"))
        .expect("bridge returns a JSON envelope");
        let message = response["response"]["message"].as_str().unwrap_or("");
        assert!(
            message.contains(EXPECTED_DIRECT_ADDRESSING_REFUSAL),
            "uri {uri} must refuse direct addressing, got {response}"
        );
        assert_eq!(
            response["response"]["code"].as_str(),
            Some("invalid_resource_invoke"),
            "{uri} {response}"
        );
        assert_eq!(
            hits.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "uri {uri} must not reach the loopback HTTP server"
        );
    }
    let control = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        handle_remote_request(
            &peer_invoke_line_with_token(9, "elastos://peer/list_peers", "authorized-looking"),
            &api_url,
            "client-token",
            "tripwire-capsule",
            &[elastos_common::AuthorityBound::from("elastos://peer/*")],
            None,
        ),
    )
    .await
    .expect("remote control hung")
    .expect("bridge returns a JSON envelope");
    assert_eq!(
        hits.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "valid remote invoke must hit the loopback HTTP server once: {control}"
    );
    task.abort();
}

fn needle(parts: &[&str]) -> String {
    parts.concat()
}

fn forbidden_source_needles() -> Vec<String> {
    vec![
        needle(&["Tcp", "Stream"]),
        needle(&["Tcp", "Listener"]),
        needle(&["Udp", "Socket"]),
        needle(&["Socket", "Addr"]),
        needle(&["ToSocket", "Addrs"]),
        needle(&["std", "::", "net"]),
        needle(&["tokio", "::", "net", "::", "Tcp"]),
        needle(&["tokio", "::", "net", "::", "Udp"]),
        needle(&["tokio", "::", "net", "::", "lookup_host"]),
        needle(&["rustix", "::", "net"]),
        needle(&["libc", "::", "socket"]),
        needle(&["libc", "::", "connect"]),
        needle(&["libc", "::", "bind"]),
        needle(&["libc", "::", "listen"]),
        needle(&["libc", "::", "accept"]),
        needle(&["libc", "::", "sendto"]),
        needle(&["libc", "::", "recvfrom"]),
        needle(&["libc", "::", "sendmsg"]),
        needle(&["libc", "::", "recvmsg"]),
        needle(&["libc", "::", "syscall"]),
        needle(&["SYS_", "socket"]),
        needle(&["SYS_", "connect"]),
        needle(&["AF_", "INET"]),
        needle(&["PF_", "INET"]),
        needle(&["SOCK_", "STREAM"]),
        needle(&["SOCK_", "DGRAM"]),
        needle(&["sockaddr_", "in"]),
        needle(&["getaddr", "info"]),
        needle(&["req", "west"]),
        needle(&["tokio", "_", "tungstenite"]),
        needle(&["ir", "oh"]),
        needle(&["ir", "oh", "_", "relay"]),
        needle(&["ir", "oh", "_", "gossip"]),
        needle(&["ax", "um", "_", "server"]),
        needle(&["no", "q"]),
        needle(&["wasi", ":", "sockets"]),
        needle(&["wasi", ":", "http"]),
    ]
}

fn forbidden_manifest_crates() -> Vec<String> {
    vec![
        needle(&["req", "west"]),
        needle(&["hyp", "er"]),
        needle(&["hyp", "er-util"]),
        needle(&["hyp", "er-rustls"]),
        needle(&["hyp", "er-tls"]),
        needle(&["ur", "eq"]),
        needle(&["su", "rf"]),
        needle(&["isa", "hc"]),
        needle(&["atto", "httpc"]),
        needle(&["ax", "um"]),
        needle(&["ax", "um-server"]),
        needle(&["to", "nic"]),
        needle(&["h", "2"]),
        needle(&["h", "3"]),
        needle(&["wa", "rp"]),
        needle(&["actix", "-web"]),
        needle(&["wasmtime", "-", "wasi"]),
        needle(&["wasmtime", "-", "wasi", "-", "http"]),
        needle(&["socket", "2"]),
        needle(&["mi", "o"]),
        needle(&["net", "2"]),
        needle(&["async", "-net"]),
        needle(&["async", "-io"]),
        needle(&["sm", "ol"]),
        needle(&["tokio", "-tungstenite"]),
        needle(&["tung", "stenite"]),
        needle(&["tokio", "-rustls"]),
        needle(&["tokio", "-native-tls"]),
        needle(&["native", "-tls"]),
        needle(&["qui", "nn"]),
        needle(&["no", "q"]),
        needle(&["ir", "oh"]),
        needle(&["ir", "oh-relay"]),
        needle(&["ir", "oh-gossip"]),
        needle(&["hickory", "-resolver"]),
        needle(&["trust", "-dns-resolver"]),
        needle(&["dns", "-lookup"]),
        needle(&["pn", "et"]),
        needle(&["tu", "n"]),
        needle(&["boring", "tun"]),
    ]
}

fn forbidden_manifest_features() -> Vec<(String, Vec<&'static str>)> {
    vec![
        (needle(&["tok", "io"]), vec!["net", "full"]),
        (needle(&["ni", "x"]), vec!["net", "socket"]),
        // rustix `net` exposes sockets. `io_uring` and `all-apis` enable `net`.
        (needle(&["rust", "ix"]), vec!["net", "io_uring", "all-apis"]),
    ]
}

fn scan_production_sources(
    sources: &BTreeMap<String, String>,
    needles: &[String],
) -> BTreeMap<String, Vec<String>> {
    scan_production_sources_with(sources, needles, &Bindings::new())
}

fn merge_source_hits(
    hits: &mut BTreeMap<String, Vec<String>>,
    more: BTreeMap<String, Vec<String>>,
) {
    for (file, found) in more {
        let entry = hits.entry(file).or_default();
        for hit in found {
            push_unique(entry, hit);
        }
    }
}

/// Scan each crate with only that crate's Cargo rename map. A rename in
/// crate A must not rewrite a local name in crate B. Every reached
/// production file must have a scanning owner; deleting the coverage
/// assertion fails `census_prefixed_scan_panics_on_unowned_production_file`.
fn scan_tripwire_prefixed_sources(
    sources: &BTreeMap<String, String>,
    crates: &[(&str, &str)],
    workspace: Option<&str>,
) -> BTreeMap<String, Vec<String>> {
    let mut hits = BTreeMap::new();
    let mut scanned = BTreeSet::new();
    for (prefix, manifest) in crates {
        let crate_sources: BTreeMap<String, String> = sources
            .iter()
            .filter(|(file, _)| file.starts_with(prefix))
            .map(|(file, text)| (file.clone(), text.clone()))
            .collect();
        scanned.extend(crate_sources.keys().cloned());
        let mut renames = Bindings::new();
        manifest_rename_bindings(manifest, workspace, &mut renames);
        merge_source_hits(
            &mut hits,
            scan_production_sources_with(&crate_sources, &forbidden_source_needles(), &renames),
        );
    }
    let reached: BTreeSet<String> = sources.keys().cloned().collect();
    let unowned: Vec<&String> = reached.difference(&scanned).collect();
    assert!(
        unowned.is_empty(),
        "reached production source files have no scanning owner: {unowned:?}"
    );
    assert_eq!(
        scanned, reached,
        "scanned production source set must cover the reached set"
    );
    hits
}

/// Scan each crate's walked production roots with only that crate's Cargo
/// rename map, and assert that the scanned set covers every file in
/// `reached`. Canonical files reached through symlinks or `#[path]` outside
/// a crate's folder stay owned by the compiling crate, and each file keeps
/// the exact Rust module/include scope established during the target walk.
/// Deleting the coverage assertion fails
/// `census_crate_scan_covers_canonical_files_and_refuses_unowned`.
fn scan_tripwire_crate_roots(
    base: &Path,
    reached: &BTreeMap<String, String>,
    crates: &[(Vec<PathBuf>, &str)],
    workspace: Option<&str>,
) -> BTreeMap<String, Vec<String>> {
    let needles = forbidden_source_needles();
    let mut hits = BTreeMap::new();
    let mut scanned = BTreeSet::new();
    for (roots, manifest) in crates {
        let mut target = walk_production_target(base, roots);
        scanned.extend(target.sources.keys().cloned());
        let mut renames = Bindings::new();
        manifest_rename_bindings(manifest, workspace, &mut renames);
        target.graph.add_extern_renames(&renames);
        let resolved = target.graph.resolve_for_targets(&needles);
        merge_source_hits(
            &mut hits,
            scan_resolved_target(&target.sources, &target.file_scans, &resolved, &needles),
        );
    }
    let reached_keys: BTreeSet<String> = reached.keys().cloned().collect();
    let unowned: Vec<&String> = reached_keys.difference(&scanned).collect();
    assert!(
        unowned.is_empty(),
        "reached production source files have no scanning owner: {unowned:?}"
    );
    assert_eq!(
        scanned, reached_keys,
        "scanned production source set must cover the reached set"
    );
    hits
}

fn resolve_in_memory_key(from_file: &str, relative: &str) -> String {
    let from = Path::new(from_file);
    let candidate = from
        .parent()
        .unwrap_or_else(|| Path::new(""))
        .join(relative.replace('\\', "/"));
    lexical_normalize_path(&candidate)
        .to_string_lossy()
        .replace('\\', "/")
}

/// Scan production sources with Rust module-, visibility-, and block-scoped
/// alias resolution plus `seed` (manifest renames). A private or unimported
/// alias in one module does not rewrite unrelated local names in sibling
/// modules, while visible re-exports (`pub use tokio::net as n;` in `a.rs`
/// referenced as `crate::a::n::TcpSocket` in `b.rs`) still resolve.
/// Deleting per-module scoping fails
/// `census_keeps_aliases_isolated_across_sibling_modules`.
fn scan_production_sources_with(
    sources: &BTreeMap<String, String>,
    needles: &[String],
    seed: &Bindings,
) -> BTreeMap<String, Vec<String>> {
    let parsed_files: BTreeMap<String, syn::File> = sources
        .iter()
        .map(|(file, text)| (file.clone(), parse_census_file(text)))
        .collect();
    let mut mod_paths: BTreeMap<String, ModPath> = sources
        .keys()
        .map(|file| (file.clone(), inferred_mod_path(file)))
        .collect();
    let file_links: BTreeMap<String, _> = parsed_files
        .iter()
        .map(|(file, parsed)| (file.clone(), in_memory_file_links(parsed)))
        .collect();
    for (file, links) in &file_links {
        let base_mod = mod_paths[file].clone();
        for (inline, mod_name, rel) in &links.path_mods {
            let target_key = resolve_in_memory_key(file, rel);
            if mod_paths.contains_key(&target_key) {
                let mut child_mod = base_mod.clone();
                child_mod.extend(inline.iter().cloned());
                child_mod.push(mod_name.clone());
                mod_paths.insert(target_key, child_mod);
            }
        }
    }
    let mut include_links: Vec<(ModPath, String)> = Vec::new();
    for (file, links) in &file_links {
        let base_mod = mod_paths[file].clone();
        for (inline, rel) in &links.includes {
            let target_key = resolve_in_memory_key(file, rel);
            if sources.contains_key(&target_key) {
                let mut host_mod = base_mod.clone();
                host_mod.extend(inline.iter().cloned());
                include_links.push((host_mod, target_key));
            }
        }
    }
    for (host_mod, target_key) in include_links {
        mod_paths.insert(target_key, host_mod);
    }

    let mut graph = ScopeGraph::new(seed);
    let mut file_scans: BTreeMap<String, Vec<FileScanData>> = BTreeMap::new();
    for (file, parsed) in &parsed_files {
        let scope = graph.ensure_module_scope(&mod_paths[file]);
        let scan = collect_file_scope_and_data(parsed, scope, &mut graph);
        file_scans.entry(file.clone()).or_default().push(scan);
    }
    let resolved = graph.resolve_for_targets(needles);
    scan_resolved_target(sources, &file_scans, &resolved, needles)
}

struct ManifestDep {
    dep_key: String,
    rust_ident: String,
    package_rust_ident: String,
    canonical_package: String,
    features: Vec<String>,
}

fn rust_ident_from_key(name: &str) -> String {
    name.trim().replace('-', "_")
}

fn manifest_dep(key: &str, package: &str, features: Vec<String>) -> ManifestDep {
    ManifestDep {
        dep_key: key.to_string(),
        rust_ident: rust_ident_from_key(key),
        package_rust_ident: rust_ident_from_key(package),
        canonical_package: normalize_crate_name(package),
        features,
    }
}

fn normalize_crate_name(name: &str) -> String {
    name.trim().to_ascii_lowercase().replace('_', "-")
}

fn spec_features(spec: &toml::Value) -> Vec<String> {
    spec.as_table()
        .and_then(|entry| entry.get("features"))
        .and_then(toml::Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(toml::Value::as_str)
                .map(|feat| feat.trim().to_ascii_lowercase())
                .collect()
        })
        .unwrap_or_default()
}

fn spec_package(key: &str, spec: &toml::Value) -> String {
    spec.as_table()
        .and_then(|entry| entry.get("package"))
        .and_then(toml::Value::as_str)
        .unwrap_or(key)
        .to_string()
}

fn inherits_workspace(spec: &toml::Value) -> bool {
    spec.as_table()
        .and_then(|entry| entry.get("workspace"))
        .and_then(toml::Value::as_bool)
        .unwrap_or(false)
}

fn workspace_dependency_table(
    workspace: &toml::Value,
) -> Option<&toml::map::Map<String, toml::Value>> {
    workspace
        .get("workspace")
        .and_then(|table| table.get("dependencies"))
        .and_then(toml::Value::as_table)
}

fn resolve_inherited_dep(
    key: &str,
    spec: &toml::Value,
    workspace: Option<&toml::Value>,
) -> ManifestDep {
    let workspace = workspace.unwrap_or_else(|| {
        panic!("unresolved workspace dependency {key}");
    });
    let table = workspace_dependency_table(workspace).unwrap_or_else(|| {
        panic!("unresolved workspace dependency {key}");
    });
    let inherited = table.get(key).unwrap_or_else(|| {
        panic!("unresolved workspace dependency {key}");
    });
    let mut features = spec_features(inherited);
    features.extend(spec_features(spec));
    features.sort();
    features.dedup();
    manifest_dep(key, &spec_package(key, inherited), features)
}

fn collect_deps_table(
    table: &toml::Value,
    workspace: Option<&toml::Value>,
    out: &mut Vec<ManifestDep>,
) {
    let Some(deps) = table
        .as_table()
        .and_then(|root| root.get("dependencies"))
        .and_then(toml::Value::as_table)
    else {
        return;
    };
    for (key, spec) in deps {
        if inherits_workspace(spec) {
            // Workspace inheritance must keep the real package and features.
            // Deleting this resolution fails
            // `census_manifest_resolves_workspace_inherited_tokio_net`.
            out.push(resolve_inherited_dep(key, spec, workspace));
            continue;
        }
        out.push(manifest_dep(
            key,
            &spec_package(key, spec),
            spec_features(spec),
        ));
    }
}

fn production_dependencies(
    value: &toml::Value,
    workspace: Option<&toml::Value>,
) -> Vec<ManifestDep> {
    let mut out = Vec::new();
    collect_deps_table(value, workspace, &mut out);
    if let Some(targets) = value
        .as_table()
        .and_then(|root| root.get("target"))
        .and_then(toml::Value::as_table)
    {
        for spec in targets.values() {
            collect_deps_table(spec, workspace, &mut out);
        }
    }
    out
}

fn resolve_feature_dep<'a>(deps: &'a [ManifestDep], name: &str) -> Option<&'a ManifestDep> {
    // Cargo feature forwarding names the dependency key. Matching a package
    // name or a Rust ident first fails
    // `census_manifest_resolves_feature_forward_by_exact_dep_key`.
    deps.iter().find(|dep| dep.dep_key == name)
}

struct FeatureForward {
    dep_name: String,
    feat: Option<String>,
    explicit_dep: bool,
}

fn feature_forward(item: &str) -> FeatureForward {
    let item = item.trim();
    let (explicit_dep_prefix, item) = match item.strip_prefix("dep:") {
        Some(rest) => (true, rest.trim()),
        None => (false, item),
    };
    if let Some((dep, feat)) = item.split_once('/') {
        let dep = dep.strip_suffix('?').unwrap_or(dep);
        FeatureForward {
            dep_name: dep.trim().to_string(),
            feat: Some(feat.trim().to_ascii_lowercase()),
            explicit_dep: true,
        }
    } else {
        FeatureForward {
            dep_name: item.to_string(),
            feat: None,
            explicit_dep: explicit_dep_prefix,
        }
    }
}

fn push_unique(hits: &mut Vec<String>, hit: String) {
    if !hits.contains(&hit) {
        hits.push(hit);
    }
}

fn collect_feature_hits(manifest: &toml::Value, deps: &[ManifestDep], hits: &mut Vec<String>) {
    let Some(features) = manifest.get("features").and_then(toml::Value::as_table) else {
        return;
    };
    let forbidden_crates = forbidden_manifest_crates();
    let forbidden_features = forbidden_manifest_features();
    for (feature_name, list) in features {
        let Some(items) = list.as_array() else {
            panic!("Cargo.toml feature {feature_name} must be an array");
        };
        for item in items {
            let Some(text) = item.as_str() else {
                panic!("Cargo.toml feature {feature_name} entries must be strings");
            };
            let forward = feature_forward(text);
            // A bare feature item with no matching dependency key names a local
            // Cargo feature, not a crate dependency. Removing this guard fails
            // `census_manifest_distinguishes_local_feature_names_from_dependencies`.
            let package = match resolve_feature_dep(deps, &forward.dep_name) {
                Some(dep) => dep.canonical_package.clone(),
                None if forward.explicit_dep => normalize_crate_name(&forward.dep_name),
                None => continue,
            };
            if forbidden_crates.contains(&package) {
                push_unique(hits, package.clone());
            }
            if let Some(feat) = forward.feat {
                for (crate_name, disallowed) in &forbidden_features {
                    if *crate_name == package && disallowed.contains(&feat.as_str()) {
                        push_unique(hits, format!("{package}:{feat}"));
                    }
                }
            }
        }
    }
}

fn manifest_hits(manifest: &str) -> Vec<String> {
    manifest_hits_resolved(manifest, None)
}

fn manifest_hits_resolved(manifest: &str, workspace: Option<&str>) -> Vec<String> {
    let value: toml::Value = toml::from_str(manifest).unwrap_or_else(|err| {
        panic!("Cargo.toml parse failed: {err}");
    });
    let workspace_value = workspace.map(|text| {
        toml::from_str(text).unwrap_or_else(|err| {
            panic!("workspace Cargo.toml parse failed: {err}");
        })
    });
    let forbidden_crates = forbidden_manifest_crates();
    let forbidden_features = forbidden_manifest_features();
    let deps = production_dependencies(&value, workspace_value.as_ref());
    let mut hits = Vec::new();
    for dep in &deps {
        if forbidden_crates.contains(&dep.canonical_package) {
            hits.push(dep.canonical_package.clone());
        }
        for (crate_name, disallowed) in &forbidden_features {
            if *crate_name == dep.canonical_package {
                for feat in &dep.features {
                    if disallowed.contains(&feat.as_str()) {
                        hits.push(format!("{}:{feat}", dep.canonical_package));
                    }
                }
            }
        }
    }
    collect_feature_hits(&value, &deps, &mut hits);
    hits
}

#[test]
fn no_tcp_tripwire_source_census() {
    let crates = crates_dir();
    let sources = production_sources_from_crates(&crates, &tripwire_crate_roots(&crates));
    for expected in [
        "elastos-compute/src/lib.rs",
        "elastos-compute/src/providers/component.rs",
        "elastos-component-worker/src/main.rs",
        "elastos-component-worker/src/load.rs",
        "elastos-server/src/component.rs",
        "elastos-server/src/resource_bridge.rs",
        "elastos-server/src/provider_resource.rs",
    ] {
        assert!(
            sources.contains_key(expected),
            "production module traversal must include {expected}"
        );
    }
    assert!(
        !sources
            .keys()
            .any(|file| file.ends_with("no_tcp_tripwire_tests.rs")),
        "tripwire test file must not be in the production set"
    );
    let workspace_path = crates
        .parent()
        .expect("workspace directory")
        .join("Cargo.toml");
    let workspace = fs::read_to_string(&workspace_path)
        .unwrap_or_else(|err| panic!("read {}: {err}", workspace_path.display()));
    // A renamed dependency is an alias too: `t = { package = "tokio" }`
    // makes `t::net` mean `tokio::net` in that crate's files. Each crate
    // keeps its own rename map so one crate cannot rewrite another, and
    // walking per crate preserves ownership across canonicalized symlinks
    // and `#[path]` links. Merging the maps fails
    // `census_does_not_apply_foreign_crate_renames`.
    let crate_manifests: Vec<(Vec<PathBuf>, String)> = tripwire_crate_specs(&crates)
        .into_iter()
        .map(|(manifest_name, roots)| {
            let path = crates.join(manifest_name);
            let text = fs::read_to_string(&path)
                .unwrap_or_else(|err| panic!("read {manifest_name}: {err}"));
            (roots, text)
        })
        .collect();
    let crate_inputs: Vec<(Vec<PathBuf>, &str)> = crate_manifests
        .iter()
        .map(|(roots, text)| (roots.clone(), text.as_str()))
        .collect();
    let hits = scan_tripwire_crate_roots(&crates, &sources, &crate_inputs, Some(&workspace));
    assert!(
        hits.is_empty(),
        "raw TCP/IP or HTTP client primitives in capsule-facing sources: {hits:?}"
    );

    for name in [
        "elastos-compute/Cargo.toml",
        "elastos-component-worker/Cargo.toml",
    ] {
        let path = crates.join(name);
        let text = fs::read_to_string(&path).unwrap_or_else(|err| panic!("read {name}: {err}"));
        let found = manifest_hits_resolved(&text, Some(&workspace));
        assert!(
            found.is_empty(),
            "{name} production dependencies name forbidden crates or features: {found:?}"
        );
    }
}

#[test]
#[should_panic(expected = "missing")]
fn production_sources_from_panics_on_missing_root() {
    let dir = tempfile::tempdir().expect("tempdir");
    let missing = dir.path().join("missing-crate-src/lib.rs");
    let _ = production_sources_from(dir.path(), vec![missing]);
}

/// Separate Rust files referenced only via `#[cfg(test)] mod ...;` stay out of
/// the production scan, while production child modules are traversed and
/// checked.
#[test]
fn production_sources_from_skips_test_only_child_modules_and_scans_prod_children() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("lib.rs");
    fs::write(
        &root,
        "mod prod_child;\n#[cfg(test)]\nmod test_only_child;\n",
    )
    .expect("write lib.rs");
    fs::write(dir.path().join("prod_child.rs"), "pub fn ok() {}\n").expect("write prod_child.rs");
    fs::write(
        dir.path().join("test_only_child.rs"),
        concat!(
            "pub fn fixture() {\n",
            "    let _ = std::net::Tcp",
            "Stream::connect(\"127.0.0.1:1\");\n",
            "    let _ = unsafe { libc::soc",
            "ket(libc::AF_",
            "INET, libc::SOCK_",
            "STREAM, 0) };\n",
            "}\n",
        ),
    )
    .expect("write test_only_child.rs");

    let sources = production_sources_from(dir.path(), vec![root.clone()]);
    assert!(sources.contains_key("lib.rs"));
    assert!(sources.contains_key("prod_child.rs"));
    assert!(
        !sources.contains_key("test_only_child.rs"),
        "test-only child module must not enter production sources: {:?}",
        sources.keys().collect::<Vec<_>>()
    );
    let hits = scan_production_sources(&sources, &forbidden_source_needles());
    assert!(hits.is_empty(), "test-only fixture caused hits: {hits:?}");

    fs::write(
        dir.path().join("prod_child.rs"),
        concat!(
            "pub fn dial() {\n",
            "    let _ = unsafe { libc::soc",
            "ket(libc::AF_",
            "INET, libc::SOCK_",
            "STREAM, 0) };\n",
            "}\n",
        ),
    )
    .expect("rewrite prod_child.rs");
    let prod_sources = production_sources_from(dir.path(), vec![root]);
    let prod_hits = scan_production_sources(&prod_sources, &forbidden_source_needles());
    let child_hits = prod_hits
        .get("prod_child.rs")
        .expect("production child socket use must trip the census");
    assert!(
        child_hits.contains(&needle(&["libc", "::", "socket"])),
        "expected libc socket hit, got {child_hits:?}"
    );
}

/// Native `libc` socket primitives trip the source census while the worker's
/// legitimate process-hardening and pipe-polling `libc` calls stay allowed.
#[test]
fn census_detects_native_libc_socket_primitives() {
    let cases = [
        (
            concat!(
                "fn dial() { let _ = unsafe { libc::soc",
                "ket(libc::AF_",
                "INET, libc::SOCK_",
                "STREAM, 0) }; }\n",
            ),
            vec![
                needle(&["libc", "::", "socket"]),
                needle(&["AF_", "INET"]),
                needle(&["SOCK_", "STREAM"]),
            ],
        ),
        (
            concat!(
                "fn dial6() { let _ = unsafe { libc::soc",
                "ket(libc::AF_",
                "INET6, libc::SOCK_",
                "DGRAM, 0) }; }\n",
            ),
            vec![
                needle(&["libc", "::", "socket"]),
                needle(&["AF_", "INET"]),
                needle(&["SOCK_", "DGRAM"]),
            ],
        ),
        (
            concat!(
                "fn conn(fd: i32, a: *const libc::sockaddr_",
                "in) { let _ = unsafe { libc::con",
                "nect(fd, a.cast(), 16) }; }\n",
            ),
            vec![
                needle(&["sockaddr_", "in"]),
                needle(&["libc", "::", "connect"]),
            ],
        ),
        (
            concat!(
                "fn resolve() { let _ = unsafe { libc::getaddr",
                "info(std::ptr::null(), std::ptr::null(), ",
                "std::ptr::null(), std::ptr::null_mut()) }; }\n",
            ),
            vec![needle(&["getaddr", "info"])],
        ),
        (
            concat!(
                "fn raw_sys() { let _ = unsafe { libc::sys",
                "call(libc::SYS_",
                "socket, 2, 1, 0) }; }\n",
            ),
            vec![
                needle(&["libc", "::", "syscall"]),
                needle(&["SYS_", "socket"]),
            ],
        ),
    ];
    let needles = forbidden_source_needles();
    for (snippet, expected) in cases {
        let hits = source_hits(snippet, &needles);
        for want in expected {
            assert!(
                hits.contains(&want),
                "native socket snippet {snippet:?} must hit {want}, got {hits:?}"
            );
        }
    }

    let worker_legit = concat!(
        "fn harden() {\n",
        "    let _ = unsafe { libc::prctl(libc::PR_SET_DUMPABLE, 0, 0, 0, 0) };\n",
        "    let _ = unsafe { libc::ptrace(libc::PT_DENY_ATTACH, 0, std::ptr::null_mut(), 0) };\n",
        "    let _ = unsafe { libc::fcntl(libc::STDIN_FILENO, libc::F_SETFL, libc::O_NONBLOCK) };\n",
        "    let mut p = libc::pollfd { fd: 0, events: libc::POLLIN, revents: 0 };\n",
        "    let _ = unsafe { libc::poll(&mut p, 1, 100) };\n",
        "}\n",
    );
    let legit_hits = source_hits(worker_legit, &needles);
    assert!(
        legit_hits.is_empty(),
        "legitimate worker libc calls must stay allowed, got {legit_hits:?}"
    );
}

/// WIT import names live in string literals, so the scanner must keep those
/// literals. `code_only` blanks them and would make the needles inert.
#[test]
fn census_scan_sees_wasi_in_string_literals() {
    let planted = concat!(
        "fn link() {\n",
        "    let _ = \"wasi:sockets/tcp@0.2.0\";\n",
        "    let _ = \"wasi:http/outgoing-handler@0.2.0\";\n",
        "}\n",
    );
    assert!(
        !code_only(planted).contains("wasi:sockets"),
        "code_only must still blank string literals"
    );
    let hits = source_hits(planted, &forbidden_source_needles());
    assert!(
        hits.iter().any(|hit| hit.contains("wasi:sockets")),
        "wasi:sockets string literal must trip the census, got {hits:?}"
    );
    assert!(
        hits.iter().any(|hit| hit.contains("wasi:http")),
        "wasi:http string literal must trip the census, got {hits:?}"
    );
}

/// Every identifier and WIT needle must fire on a planted production snippet.
#[test]
fn census_needles_each_fire() {
    for needle in forbidden_source_needles() {
        let is_wit = needle.starts_with("wasi:");
        let planted = if is_wit {
            format!("fn link() {{ let _ = \"{needle}/tcp@0.2.0\"; }}\n")
        } else {
            format!("fn dial() {{ let _ = {needle}; }}\n")
        };
        let hits = source_hits(&planted, &forbidden_source_needles());
        assert!(
            hits.iter().any(|hit| hit == &needle),
            "needle {needle} did not fire on {planted:?}, got {hits:?}"
        );
        if !is_wit {
            let literal_only = format!("fn note() {{ let _ = \"{needle}\"; }}\n");
            let literal_hits = source_hits(&literal_only, &forbidden_source_needles());
            assert!(
                !literal_hits.iter().any(|hit| hit == &needle),
                "Rust needle {needle} must scan code, not string literals: {literal_hits:?}"
            );
        }
    }
}

/// Production dependency tables (including dotted, target, renamed, and
/// networking feature forms) are scanned; dev and build dependencies stay out
/// of scope.
#[test]
fn census_manifest_sees_dotted_dependency_tables() {
    let dotted = "[dependencies.reqwest]\nversion = \"0.12\"\n";
    let nested = "[target.'cfg(unix)'.dependencies.socket2]\nversion = \"0.5\"\n";
    let renamed = "[dependencies]\nhttp = { package = \"reqwest\", version = \"0.12\" }\n";
    let mio_net = "[dependencies]\nmio = { version = \"1\", features = [\"net\"] }\n";
    let renamed_mio =
        "[dependencies]\npoller = { package = \"mio\", version = \"1\", features = [\"net\"] }\n";
    let underscore = "[dependencies]\nwasmtime_wasi_http = \"48\"\n";
    let tokio_net = "[dependencies]\ntokio = { version = \"1\", features = [\"net\"] }\n";
    let tokio_full = "[dependencies]\ntokio = { version = \"1\", features = [\"full\"] }\n";
    let rustix_net = "[dependencies]\nrustix = { version = \"1.1.4\", features = [\"net\"] }\n";
    let rustix_all =
        "[dependencies]\nrustix = { version = \"1.1.4\", features = [\"all-apis\"] }\n";
    let rustix_uring =
        "[dependencies]\nrustix = { version = \"1.1.4\", features = [\"io_uring\"] }\n";
    let renamed_rustix =
        "[dependencies]\nsys = { package = \"rustix\", version = \"1.1.4\", features = [\"NET\"] }\n";
    let dotted_rustix = "[dependencies.rustix]\nversion = \"1.1.4\"\nfeatures = [\"net\"]\n";
    let rustix_process =
        "[dependencies]\nrustix = { version = \"1.1.4\", features = [\"process\"] }\n";
    let dev = concat!(
        "[dev-dependencies]\n",
        "reqwest = \"0.12\"\n",
        "mio = { version = \"1\", features = [\"net\"] }\n",
        "tokio = { version = \"1\", features = [\"full\"] }\n",
    );
    let build = "[build-dependencies]\nsocket2 = \"0.5\"\nreqwest = \"0.12\"\n";
    let allowed = concat!(
        "[dependencies]\n",
        "elastos-common = { path = \"../elastos-common\" }\n",
        "tokio = { version = \"1\", features = [\"macros\", \"sync\", \"time\"] }\n",
    );

    assert_eq!(manifest_hits(dotted), vec!["reqwest"]);
    assert_eq!(manifest_hits(nested), vec!["socket2"]);
    assert_eq!(manifest_hits(renamed), vec!["reqwest"]);
    assert_eq!(manifest_hits(mio_net), vec!["mio"]);
    assert_eq!(manifest_hits(renamed_mio), vec!["mio"]);
    assert_eq!(manifest_hits(underscore), vec!["wasmtime-wasi-http"]);
    assert_eq!(manifest_hits(tokio_net), vec!["tokio:net"]);
    assert_eq!(manifest_hits(tokio_full), vec!["tokio:full"]);
    assert_eq!(manifest_hits(rustix_net), vec!["rustix:net"]);
    assert_eq!(manifest_hits(rustix_all), vec!["rustix:all-apis"]);
    assert_eq!(manifest_hits(rustix_uring), vec!["rustix:io_uring"]);
    assert_eq!(manifest_hits(renamed_rustix), vec!["rustix:net"]);
    assert_eq!(manifest_hits(dotted_rustix), vec!["rustix:net"]);
    assert!(
        manifest_hits(rustix_process).is_empty(),
        "rustix without a socket feature must pass"
    );
    assert!(
        manifest_hits(dev).is_empty(),
        "dev-dependencies stay outside production manifest scope"
    );
    assert!(
        manifest_hits(build).is_empty(),
        "build-dependencies stay outside production manifest scope"
    );
    assert!(
        manifest_hits(allowed).is_empty(),
        "ordinary non-network production dependencies must pass"
    );
}

/// Every manifest crate and networking feature rule must fire on a planted
/// production dependency.
#[test]
fn census_manifest_needles_each_fire() {
    for crate_name in forbidden_manifest_crates() {
        let planted = format!("[dependencies.{crate_name}]\nversion = \"1\"\n");
        let hits = manifest_hits(&planted);
        assert!(
            hits.contains(&crate_name),
            "manifest crate {crate_name} did not fire on {planted:?}, got {hits:?}"
        );
    }
    for (crate_name, features) in forbidden_manifest_features() {
        for feat in features {
            let planted = format!(
                "[dependencies]\n{crate_name} = {{ version = \"1\", features = [\"{feat}\"] }}\n"
            );
            let expected = format!("{crate_name}:{feat}");
            let hits = manifest_hits(&planted);
            assert!(
                hits.contains(&expected),
                "manifest feature {expected} did not fire on {planted:?}, got {hits:?}"
            );
            let forwarded = format!(
                "[dependencies]\n{crate_name} = {{ version = \"1\" }}\n\n[features]\ndefault = [\"{crate_name}/{feat}\"]\n"
            );
            let forwarded_hits = manifest_hits(&forwarded);
            assert!(
                forwarded_hits.contains(&expected),
                "forwarded feature {expected} did not fire on {forwarded:?}, got {forwarded_hits:?}"
            );
            let weak = format!(
                "[dependencies]\n{crate_name} = {{ version = \"1\", optional = true }}\n\n[features]\ndefault = [\"{crate_name}?/{feat}\"]\n"
            );
            let weak_hits = manifest_hits(&weak);
            assert!(
                weak_hits.contains(&expected),
                "weak feature {expected} did not fire on {weak:?}, got {weak_hits:?}"
            );
        }
    }
}

/// Cargo compiles `src/bin` targets apart from `lib.rs` / `main.rs`. The
/// tripwire roots must include those files so a socket call there fails.
#[test]
fn crate_production_roots_include_src_bin_targets() {
    let dir = tempfile::tempdir().expect("tempdir");
    let crate_dir = dir.path().join("elastos-compute");
    fs::create_dir_all(crate_dir.join("src/bin/helper")).expect("mkdir crate");
    fs::write(
        crate_dir.join("Cargo.toml"),
        "[package]\nname = \"elastos-compute\"\nversion = \"0.0.0\"\nedition = \"2021\"\n",
    )
    .expect("write Cargo.toml");
    fs::write(crate_dir.join("src/lib.rs"), "pub fn ok() {}\n").expect("write lib.rs");
    fs::write(
        crate_dir.join("src/bin/sidecar.rs"),
        concat!(
            "fn main() {\n",
            "    let _ = std::net::Tcp",
            "Stream::connect(\"127.0.0.1:1\");\n",
            "}\n",
        ),
    )
    .expect("write sidecar.rs");
    fs::write(
        crate_dir.join("src/bin/helper/main.rs"),
        concat!(
            "fn main() {\n",
            "    let _ = rustix::",
            "net::socket();\n",
            "}\n",
        ),
    )
    .expect("write helper/main.rs");

    let roots = crate_production_roots(&crate_dir);
    let root_names: Vec<String> = roots
        .iter()
        .map(|path| {
            path.strip_prefix(&crate_dir)
                .expect("root under crate")
                .to_string_lossy()
                .replace('\\', "/")
        })
        .collect();
    assert!(
        root_names.iter().any(|name| name == "src/lib.rs"),
        "library root missing: {root_names:?}"
    );
    assert!(
        root_names.iter().any(|name| name == "src/bin/sidecar.rs"),
        "src/bin/sidecar.rs missing from production roots: {root_names:?}"
    );
    assert!(
        root_names
            .iter()
            .any(|name| name == "src/bin/helper/main.rs"),
        "src/bin/helper/main.rs missing from production roots: {root_names:?}"
    );

    let sources = production_sources_from_crates(&crate_dir, &crate_target_roots(&crate_dir));
    let hits = scan_production_sources(&sources, &forbidden_source_needles());
    let sidecar = hits
        .get("src/bin/sidecar.rs")
        .expect("src/bin sidecar socket use must trip the census");
    assert!(
        sidecar.contains(&needle(&["Tcp", "Stream"])),
        "expected TcpStream hit in sidecar, got {sidecar:?}"
    );
    let helper = hits
        .get("src/bin/helper/main.rs")
        .expect("nested src/bin socket use must trip the census");
    assert!(
        helper.contains(&needle(&["rustix", "::", "net"])),
        "expected rustix::net hit in helper bin, got {helper:?}"
    );

    #[cfg(unix)]
    {
        // The forbidden use lives only in the link's target, outside src/bin,
        // so the hit can only come from following the link.
        let target_dir = crate_dir.join("linked_target");
        fs::create_dir_all(&target_dir).expect("mkdir linked_target");
        fs::write(
            target_dir.join("only_here.rs"),
            concat!(
                "fn main() {\n",
                "    let _ = std::net::Udp",
                "Socket::bind(\"127.0.0.1:0\");\n",
                "}\n",
            ),
        )
        .expect("write link target");
        assert!(
            !hits.contains_key("linked_target/only_here.rs"),
            "the link target is not scanned before the link exists: {hits:?}"
        );
        let linked = crate_dir.join("src/bin/linked.rs");
        std::os::unix::fs::symlink("../../linked_target/only_here.rs", &linked)
            .expect("symlink bin");
        let linked_roots = crate_production_roots(&crate_dir);
        assert!(
            linked_roots.iter().any(|path| path.ends_with("linked.rs")),
            "symlinked src/bin target missing: {linked_roots:?}"
        );
        let linked_sources =
            production_sources_from_crates(&crate_dir, &crate_target_roots(&crate_dir));
        let linked_hits = scan_production_sources(&linked_sources, &forbidden_source_needles());
        let through_link = linked_hits
            .get("linked_target/only_here.rs")
            .expect("the symlinked bin's target must be scanned through the link");
        assert!(
            through_link.contains(&needle(&["Udp", "Socket"])),
            "expected UdpSocket hit in the link target, got {linked_hits:?}"
        );
    }
}

/// An explicit `[[bin]] path` outside `src/bin` is still a production target.
#[test]
fn crate_production_roots_include_explicit_bin_path() {
    let dir = tempfile::tempdir().expect("tempdir");
    let crate_dir = dir.path().join("elastos-component-worker");
    fs::create_dir_all(crate_dir.join("src")).expect("mkdir src");
    fs::create_dir_all(crate_dir.join("tools")).expect("mkdir tools");
    fs::write(
        crate_dir.join("Cargo.toml"),
        concat!(
            "[package]\nname = \"elastos-component-worker\"\n",
            "version = \"0.0.0\"\nedition = \"2021\"\nautobins = false\n\n",
            "[[bin]]\nname = \"tool\"\npath = \"tools/tool.rs\"\n",
        ),
    )
    .expect("write Cargo.toml");
    fs::write(crate_dir.join("src/main.rs"), "fn main() {}\n").expect("write main.rs");
    fs::write(
        crate_dir.join("tools/tool.rs"),
        concat!(
            "fn main() {\n",
            "    let _ = std::net::Tcp",
            "Listener::bind(\"127.0.0.1:0\");\n",
            "}\n",
        ),
    )
    .expect("write tool.rs");

    let roots = crate_production_roots(&crate_dir);
    assert!(
        roots.iter().any(|path| path.ends_with("tools/tool.rs")),
        "explicit [[bin]] path missing: {roots:?}"
    );
    assert!(
        !roots.iter().any(|path| path.ends_with("src/main.rs")),
        "autobins = false must not add src/main.rs: {roots:?}"
    );
    let sources = production_sources_from_crates(&crate_dir, &crate_target_roots(&crate_dir));
    let hits = scan_production_sources(&sources, &forbidden_source_needles());
    let tool = hits
        .get("tools/tool.rs")
        .expect("explicit bin socket use must trip the census");
    assert!(
        tool.contains(&needle(&["Tcp", "Listener"])),
        "expected TcpListener hit in explicit bin, got {tool:?}"
    );
}

/// Live tripwire roots follow each crate's Cargo production targets, not a
/// fixed pair of library/binary files.
#[test]
fn tripwire_production_roots_cover_compute_and_worker_targets() {
    let crates = crates_dir();
    let roots = tripwire_production_roots(&crates);
    for crate_name in ["elastos-compute", "elastos-component-worker"] {
        for root in crate_production_roots(&crates.join(crate_name)) {
            assert!(
                roots.contains(&root),
                "{crate_name} production root {} missing from tripwire roots",
                root.display()
            );
        }
    }
}

/// rustix `net` is a raw socket dependency even when Tokio and Nix stay clean.
#[test]
fn census_manifest_rejects_rustix_net_feature() {
    let planted = "[dependencies]\nrustix = { version = \"1.1.4\", features = [\"net\"] }\n";
    let hits = manifest_hits(planted);
    assert_eq!(
        hits,
        vec!["rustix:net"],
        "rustix net feature must trip the manifest census, got {hits:?}"
    );
    let allowed =
        "[dependencies]\nrustix = { version = \"1.1.4\", features = [\"fs\", \"process\"] }\n";
    assert!(
        manifest_hits(allowed).is_empty(),
        "rustix fs/process features must stay allowed"
    );
}

/// The attached bridge holds the loopback origin in `LoopbackHttpClient`.
/// Any `reqwest` token in `resource_bridge.rs` production text fails the
/// census. Deleting that zero-`reqwest` rule fails this test.
#[test]
fn census_pins_one_loopback_reqwest_client() {
    let path = crates_dir().join("elastos-server/src/resource_bridge.rs");
    let raw =
        fs::read_to_string(&path).unwrap_or_else(|err| panic!("read resource_bridge.rs: {err}"));
    let production = without_test_items(&raw.replace("\r\n", "\n"));
    let hits = source_hits(&production, &forbidden_source_needles());
    assert!(
        !hits
            .iter()
            .any(|hit| hit.contains("reqwest") || hit == &needle(&["req", "west"])),
        "resource_bridge.rs must name no reqwest client, got {hits:?}"
    );

    let planted = concat!(
        "async fn handle_remote_request_with_audit_dir(api_url: &str) {\n",
        "    let api_base = LoopbackHttpBaseUrl::parse(api_url)?;\n",
        "    let client = crate::tls_provider::req",
        "west_client();\n",
        "    let _ = client.post(api_base.join(\"/x\")?);\n",
        "}\n",
    );
    let planted_hits = source_hits(planted, &forbidden_source_needles());
    assert!(
        planted_hits
            .iter()
            .any(|hit| hit == &needle(&["req", "west"])),
        "a reqwest client in resource_bridge.rs must trip the census, got {planted_hits:?}"
    );
}

/// A `mod name;` line with a trailing comment is still a production child.
/// Deleting the comment-aware parser fails this test.
#[test]
fn production_sources_from_follows_mod_decl_with_trailing_comment() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("lib.rs");
    fs::write(
        &root,
        "mod prod_child; // socket helper\nmod block_child; /* also live */\n",
    )
    .expect("write lib.rs");
    fs::write(
        dir.path().join("prod_child.rs"),
        concat!(
            "pub fn dial() {\n",
            "    let _ = std::net::Tcp",
            "Stream::connect(\"127.0.0.1:1\");\n",
            "}\n",
        ),
    )
    .expect("write prod_child.rs");
    fs::write(
        dir.path().join("block_child.rs"),
        concat!(
            "pub fn dial() {\n",
            "    let _ = tokio::net::lookup",
            "_host(\"127.0.0.1:1\");\n",
            "}\n",
        ),
    )
    .expect("write block_child.rs");

    let sources = production_sources_from(dir.path(), vec![root]);
    assert!(
        sources.contains_key("prod_child.rs"),
        "trailing line comment must not hide a production module: {:?}",
        sources.keys().collect::<Vec<_>>()
    );
    assert!(
        sources.contains_key("block_child.rs"),
        "trailing block comment must not hide a production module: {:?}",
        sources.keys().collect::<Vec<_>>()
    );
    let hits = scan_production_sources(&sources, &forbidden_source_needles());
    let child = hits
        .get("prod_child.rs")
        .expect("commented module socket use must trip the census");
    assert!(
        child.contains(&needle(&["Tcp", "Stream"])),
        "expected TcpStream hit, got {child:?}"
    );
    let block = hits
        .get("block_child.rs")
        .expect("block-commented module lookup_host must trip the census");
    assert!(
        block.contains(&needle(&["tokio", "::", "net", "::", "lookup_host"])),
        "expected lookup_host hit, got {block:?}"
    );
}

/// A declared production module whose file is missing fails closed.
#[test]
#[should_panic(expected = "missing module")]
fn production_sources_from_panics_on_missing_module() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("lib.rs");
    fs::write(&root, "mod missing_child;\n").expect("write lib.rs");
    let _ = production_sources_from(dir.path(), vec![root]);
}

/// `[features]` forwarding `tokio/net` is a production networking enable.
#[test]
fn census_manifest_rejects_forwarded_tokio_net_feature() {
    let planted = concat!(
        "[dependencies]\n",
        "tokio = { version = \"1\", features = [\"macros\"] }\n",
        "\n[features]\n",
        "default = [\"tokio/net\"]\n",
    );
    assert_eq!(
        manifest_hits(planted),
        vec!["tokio:net"],
        "forwarded tokio/net must trip the manifest census"
    );
    let weak = concat!(
        "[dependencies]\n",
        "tokio = { version = \"1\", optional = true }\n",
        "\n[features]\n",
        "default = [\"tokio?/net\"]\n",
    );
    assert_eq!(manifest_hits(weak), vec!["tokio:net"]);
    let renamed = concat!(
        "[dependencies]\n",
        "rt = { package = \"tokio\", version = \"1\" }\n",
        "\n[features]\n",
        "default = [\"rt/net\"]\n",
    );
    assert_eq!(manifest_hits(renamed), vec!["tokio:net"]);
    let allowed = concat!(
        "[dependencies]\n",
        "tokio = { version = \"1\", features = [\"macros\", \"sync\"] }\n",
        "\n[features]\n",
        "default = [\"tokio/macros\"]\n",
        "test-hooks = []\n",
    );
    assert!(
        manifest_hits(allowed).is_empty(),
        "non-network feature forwards must pass: {:?}",
        manifest_hits(allowed)
    );
}

/// A computed `include!` path cannot hide a production file. Deleting the
/// unresolved-include panic fails this test.
/// Failing-first: `production_sources_from_panics_on_unresolved_include`.
#[test]
#[should_panic(expected = "unresolved include")]
fn production_sources_from_panics_on_unresolved_include() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("lib.rs");
    fs::write(&root, "include!(concat!(\"prod\", \"_child.rs\"));\n").expect("write lib.rs");
    fs::write(
        dir.path().join("prod_child.rs"),
        concat!(
            "pub fn dial() {\n",
            "    let _ = std::net::Tcp",
            "Stream::connect(\"127.0.0.1:1\");\n",
            "}\n",
        ),
    )
    .expect("write prod_child.rs");
    let _ = production_sources_from(dir.path(), vec![root]);
}

/// A literal `include!` still pulls the named production file into the census.
#[test]
fn production_sources_from_follows_literal_include() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("lib.rs");
    fs::write(&root, "include!(\"prod_child.rs\");\n").expect("write lib.rs");
    fs::write(
        dir.path().join("prod_child.rs"),
        concat!(
            "pub fn dial() {\n",
            "    let _ = std::net::Tcp",
            "Stream::connect(\"127.0.0.1:1\");\n",
            "}\n",
        ),
    )
    .expect("write prod_child.rs");
    let sources = production_sources_from(dir.path(), vec![root]);
    assert!(
        sources.contains_key("prod_child.rs"),
        "literal include must enter production sources: {:?}",
        sources.keys().collect::<Vec<_>>()
    );
    let hits = scan_production_sources(&sources, &forbidden_source_needles());
    let child = hits
        .get("prod_child.rs")
        .expect("included socket use must trip the census");
    assert!(
        child.contains(&needle(&["Tcp", "Stream"])),
        "expected TcpStream hit in included file, got {child:?}"
    );
}

/// Brace and bracket `include!` delimiters still pull the named production
/// file into the census. Skipping those delimiters fails this test.
/// Failing-first: `production_sources_from_follows_brace_and_bracket_include`.
#[test]
fn production_sources_from_follows_brace_and_bracket_include() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("lib.rs");
    fs::write(
        &root,
        "include! { \"brace_child.rs\" }\ninclude![\"bracket_child.rs\"];\n",
    )
    .expect("write lib.rs");
    fs::write(
        dir.path().join("brace_child.rs"),
        concat!(
            "pub fn dial() {\n",
            "    let _ = std::net::Tcp",
            "Stream::connect(\"127.0.0.1:1\");\n",
            "}\n",
        ),
    )
    .expect("write brace_child.rs");
    fs::write(
        dir.path().join("bracket_child.rs"),
        concat!(
            "pub fn dial() {\n",
            "    let _ = tokio::net::lookup",
            "_host(\"127.0.0.1:1\");\n",
            "}\n",
        ),
    )
    .expect("write bracket_child.rs");
    let sources = production_sources_from(dir.path(), vec![root]);
    assert!(
        sources.contains_key("brace_child.rs"),
        "brace include must enter production sources: {:?}",
        sources.keys().collect::<Vec<_>>()
    );
    assert!(
        sources.contains_key("bracket_child.rs"),
        "bracket include must enter production sources: {:?}",
        sources.keys().collect::<Vec<_>>()
    );
    let hits = scan_production_sources(&sources, &forbidden_source_needles());
    let brace = hits
        .get("brace_child.rs")
        .expect("brace-included socket use must trip the census");
    assert!(
        brace.contains(&needle(&["Tcp", "Stream"])),
        "expected TcpStream hit in brace include, got {brace:?}"
    );
    let bracket = hits
        .get("bracket_child.rs")
        .expect("bracket-included lookup_host must trip the census");
    assert!(
        bracket.contains(&needle(&["tokio", "::", "net", "::", "lookup_host"])),
        "expected lookup_host hit in bracket include, got {bracket:?}"
    );
}

/// A computed brace `include!` cannot hide a production file.
/// Failing-first: `production_sources_from_panics_on_unresolved_brace_include`.
#[test]
#[should_panic(expected = "unresolved include")]
fn production_sources_from_panics_on_unresolved_brace_include() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("lib.rs");
    fs::write(&root, "include! { concat!(\"prod\", \"_child.rs\") }\n").expect("write lib.rs");
    fs::write(
        dir.path().join("prod_child.rs"),
        concat!(
            "pub fn dial() {\n",
            "    let _ = std::net::Tcp",
            "Stream::connect(\"127.0.0.1:1\");\n",
            "}\n",
        ),
    )
    .expect("write prod_child.rs");
    let _ = production_sources_from(dir.path(), vec![root]);
}

/// A `mod name;` inside a block comment or a string is not a production
/// module. Discovering modules on unmasked text fails this test.
/// Failing-first: `production_sources_from_ignores_mod_decl_in_comment_or_string`.
#[test]
fn production_sources_from_ignores_mod_decl_in_comment_or_string() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("lib.rs");
    fs::write(
        &root,
        concat!(
            "/*\nmod missing_from_comment;\n*/\n",
            "const NOTE: &str = \"\nmod missing_from_string;\n\";\n",
            "mod prod_child;\n",
        ),
    )
    .expect("write lib.rs");
    fs::write(
        dir.path().join("prod_child.rs"),
        concat!(
            "pub fn dial() {\n",
            "    let _ = std::net::Tcp",
            "Stream::connect(\"127.0.0.1:1\");\n",
            "}\n",
        ),
    )
    .expect("write prod_child.rs");
    let sources = production_sources_from(dir.path(), vec![root]);
    assert!(
        sources.contains_key("prod_child.rs"),
        "live module must still enter production sources: {:?}",
        sources.keys().collect::<Vec<_>>()
    );
    assert!(
        !sources.keys().any(|file| file.contains("missing_from_")),
        "commented or quoted module names must stay out: {:?}",
        sources.keys().collect::<Vec<_>>()
    );
    let hits = scan_production_sources(&sources, &forbidden_source_needles());
    let child = hits
        .get("prod_child.rs")
        .expect("live child socket use must trip the census");
    assert!(
        child.contains(&needle(&["Tcp", "Stream"])),
        "expected TcpStream hit, got {child:?}"
    );
}

/// Inherited workspace dependencies keep their package name and features.
/// Deleting workspace resolution fails this test.
/// Failing-first: `census_manifest_resolves_workspace_inherited_tokio_net`.
#[test]
fn census_manifest_resolves_workspace_inherited_tokio_net() {
    let workspace = concat!(
        "[workspace]\n",
        "members = [\"compute\"]\n",
        "\n[workspace.dependencies]\n",
        "tokio = { version = \"1\", features = [\"net\"] }\n",
        "http = { package = \"reqwest\", version = \"0.12\" }\n",
    );
    let inherited_net = "[dependencies]\ntokio = { workspace = true }\n";
    assert_eq!(
        manifest_hits_resolved(inherited_net, Some(workspace)),
        vec!["tokio:net"],
        "workspace tokio net feature must trip the manifest census"
    );
    let inherited_reqwest = "[dependencies]\nhttp = { workspace = true }\n";
    assert_eq!(
        manifest_hits_resolved(inherited_reqwest, Some(workspace)),
        vec!["reqwest"],
        "workspace renamed reqwest package must trip the manifest census"
    );
    let crate_adds_net = concat!(
        "[dependencies]\n",
        "tokio = { workspace = true, features = [\"net\"] }\n",
    );
    let workspace_macros = concat!(
        "[workspace]\n",
        "members = [\"compute\"]\n",
        "\n[workspace.dependencies]\n",
        "tokio = { version = \"1\", features = [\"macros\"] }\n",
    );
    assert_eq!(
        manifest_hits_resolved(crate_adds_net, Some(workspace_macros)),
        vec!["tokio:net"],
        "crate features on an inherited tokio dep must still trip"
    );
    let allowed = "[dependencies]\ntokio = { workspace = true }\n";
    assert!(
        manifest_hits_resolved(allowed, Some(workspace_macros)).is_empty(),
        "inherited tokio macros must pass: {:?}",
        manifest_hits_resolved(allowed, Some(workspace_macros))
    );
}

/// Grouped imports of Tokio, libc, and rustix networking primitives trip the
/// census the same way qualified paths do. Deleting use-tree expansion fails
/// this test.
/// Failing-first: `census_sees_grouped_tokio_and_libc_imports`.
#[test]
fn census_sees_grouped_tokio_and_libc_imports() {
    let grouped_lookup = "use tokio::net::{lookup_host};\n";
    let nested_lookup = "use tokio::{net::{lookup_host}};\n";
    let grouped_tcp = "use tokio::net::{TcpStream, TcpListener};\n";
    let grouped_libc = "use libc::{socket, AF_INET, SOCK_STREAM};\n";
    let grouped_rustix = "use rustix::{net::socket};\n";
    let qualified = "use tokio::net::lookup_host;\n";
    let allowed = "use tokio::sync::{Mutex, RwLock};\nuse std::io::{Read, Write};\n";
    let needles = forbidden_source_needles();

    let lookup = needle(&["tokio", "::", "net", "::", "lookup_host"]);
    for snippet in [grouped_lookup, nested_lookup, qualified] {
        let hits = source_hits(snippet, &needles);
        assert!(
            hits.contains(&lookup),
            "grouped or qualified lookup_host must trip, snippet {snippet:?} got {hits:?}"
        );
    }
    let tcp_hits = source_hits(grouped_tcp, &needles);
    assert!(
        tcp_hits.contains(&needle(&["Tcp", "Stream"])),
        "grouped TcpStream must trip, got {tcp_hits:?}"
    );
    let libc_hits = source_hits(grouped_libc, &needles);
    assert!(
        libc_hits.contains(&needle(&["libc", "::", "socket"])),
        "grouped libc socket must trip, got {libc_hits:?}"
    );
    assert!(
        libc_hits.contains(&needle(&["AF_", "INET"])),
        "grouped AF_INET must trip, got {libc_hits:?}"
    );
    let rustix_hits = source_hits(grouped_rustix, &needles);
    assert!(
        rustix_hits.contains(&needle(&["rustix", "::", "net"])),
        "grouped rustix net must trip, got {rustix_hits:?}"
    );
    let allowed_hits = source_hits(allowed, &needles);
    assert!(
        allowed_hits.is_empty(),
        "ordinary grouped imports must pass, got {allowed_hits:?}"
    );
}

/// A pathless `[lib]` still names `src/lib.rs`, even when `autolib = false`.
#[test]
fn crate_production_roots_include_lib_without_path() {
    let dir = tempfile::tempdir().expect("tempdir");
    let crate_dir = dir.path().join("elastos-compute");
    fs::create_dir_all(crate_dir.join("src")).expect("mkdir src");
    fs::write(
        crate_dir.join("Cargo.toml"),
        concat!(
            "[package]\nname = \"elastos-compute\"\n",
            "version = \"0.0.0\"\nedition = \"2021\"\nautolib = false\n\n",
            "[lib]\ncrate-type = [\"lib\"]\n",
        ),
    )
    .expect("write Cargo.toml");
    fs::write(
        crate_dir.join("src/lib.rs"),
        concat!(
            "pub fn dial() {\n",
            "    let _ = std::net::Tcp",
            "Stream::connect(\"127.0.0.1:1\");\n",
            "}\n",
        ),
    )
    .expect("write lib.rs");

    let roots = crate_production_roots(&crate_dir);
    assert!(
        roots.iter().any(|path| path.ends_with("src/lib.rs")),
        "pathless [lib] must include src/lib.rs: {roots:?}"
    );
    let sources = production_sources_from_crates(&crate_dir, &crate_target_roots(&crate_dir));
    let hits = scan_production_sources(&sources, &forbidden_source_needles());
    let lib = hits
        .get("src/lib.rs")
        .expect("pathless [lib] socket use must trip the census");
    assert!(
        lib.contains(&needle(&["Tcp", "Stream"])),
        "expected TcpStream hit in pathless lib, got {lib:?}"
    );
}

fn use_items(code: &str) -> Vec<CensusUseItem> {
    census_use_items(code)
}

fn extern_crate_bindings(code: &str) -> Vec<(String, String)> {
    census_extern_crates(code)
}

/// Local names and the paths they stand for, from `use`, `extern crate`
/// and Cargo dependency renames.
type Bindings = CensusBindings;

/// Production dependencies renamed in a manifest, as Rust names: a
/// `net2 = { package = "tokio" }` entry makes `net2::net` mean `tokio::net`.
fn manifest_rename_bindings(manifest: &str, workspace: Option<&str>, bindings: &mut Bindings) {
    let value: toml::Value = toml::from_str(manifest).expect("Cargo.toml parses");
    let workspace: Option<toml::Value> =
        workspace.map(|text| toml::from_str(text).expect("workspace Cargo.toml parses"));
    for dep in production_dependencies(&value, workspace.as_ref()) {
        if dep.rust_ident != dep.package_rust_ident {
            bindings
                .entry(dep.rust_ident.clone())
                .or_default()
                .insert(dep.package_rust_ident.clone());
        }
        let canonical_ident = dep.canonical_package.replace('-', "_");
        if dep.rust_ident != canonical_ident {
            bindings
                .entry(dep.rust_ident.clone())
                .or_default()
                .insert(canonical_ident);
        }
    }
}

fn ident_matches_needle(ident: &str, needle: &str) -> bool {
    if ident == needle {
        return true;
    }
    if needle == "SocketAddr" {
        return matches!(ident, "SocketAddrV4" | "SocketAddrV6");
    }
    if needle == "AF_INET" {
        return ident == "AF_INET6";
    }
    if needle == "PF_INET" {
        return ident == "PF_INET6";
    }
    if needle == "sockaddr_in" {
        return ident == "sockaddr_in6";
    }
    if needle == "reqwest" {
        return ident.starts_with("reqwest_");
    }
    false
}

fn resolved_path_matches_needle(segments: &[&str], needle: &str) -> bool {
    let needle_segs: Vec<&str> = needle.split("::").collect();
    if needle_segs.len() > 1 {
        if segments.len() < needle_segs.len() {
            return false;
        }
        let prefix_len = needle_segs.len() - 1;
        if segments[..prefix_len] != needle_segs[..prefix_len] {
            return false;
        }
        let last_seg = segments[prefix_len];
        let last_needle = needle_segs[prefix_len];
        return match needle_segs.as_slice() {
            ["tokio", "net", "Tcp"] => last_seg.starts_with("Tcp"),
            ["tokio", "net", "Udp"] => last_seg.starts_with("Udp"),
            ["libc", "accept"] => last_seg == "accept" || last_seg == "accept4",
            _ => last_seg == last_needle,
        };
    }
    segments
        .iter()
        .any(|&seg| ident_matches_needle(seg, needle))
}

fn production_source_hits(production: &str, needles: &[String]) -> Vec<String> {
    let mut sources = BTreeMap::new();
    sources.insert("lib.rs".to_string(), production.to_string());
    scan_production_sources_with(&sources, needles, &Bindings::new())
        .remove("lib.rs")
        .unwrap_or_default()
}

/// Evaluate collected file scans against a resolved `ScopeGraph`, matching
/// `syn`-parsed paths, identifiers, `use` trees, and decoded literals
/// structurally inside each item's Rust scope. Deleting the alias rewrite fails
/// `census_resolves_networking_aliases`; reverting to substring matching fails
/// `census_scan_matches_rust_identifiers_structurally_without_substrings`.
fn scan_resolved_target(
    sources: &BTreeMap<String, String>,
    file_scans: &BTreeMap<String, Vec<FileScanData>>,
    resolved: &ResolvedScopeGraph,
    needles: &[String],
) -> BTreeMap<String, Vec<String>> {
    let mut hits = BTreeMap::new();
    for (file, production) in sources {
        let Some(scans) = file_scans.get(file) else {
            continue;
        };
        let mut resolved_rust_paths: Vec<Vec<String>> = Vec::new();
        let mut glob_hits: BTreeSet<String> = BTreeSet::new();
        for scan in scans {
            for (scope, raw_path) in &scan.paths {
                resolved_rust_paths.extend(resolved.resolve_path(*scope, raw_path));
            }
            for &scope in &scan.scopes {
                for ext in resolved.scope_external_globs(scope) {
                    let module = format!("{}::", ext.join("::"));
                    for hit in needles.iter().filter(|n| n.starts_with(&module)) {
                        glob_hits.insert(hit.clone());
                    }
                }
            }
        }
        let literals = decoded_strings(production);
        let mut found = Vec::new();
        for needle in needles {
            let matched = if needle.starts_with("wasi:") {
                literals.iter().any(|lit| lit.contains(needle.as_str()))
            } else {
                glob_hits.contains(needle)
                    || resolved_rust_paths.iter().any(|segs| {
                        let seg_refs: Vec<&str> = segs.iter().map(String::as_str).collect();
                        resolved_path_matches_needle(&seg_refs, needle)
                    })
            };
            if matched {
                found.push(needle.clone());
            }
        }
        if !found.is_empty() {
            hits.insert(file.clone(), found);
        }
    }
    hits
}

fn source_hits(raw: &str, needles: &[String]) -> Vec<String> {
    let production = without_test_items(raw);
    production_source_hits(&production, needles)
}

fn planted_tcp_child() -> &'static str {
    concat!(
        "pub fn dial() {\n",
        "    let _ = std::net::Tcp",
        "Stream::connect(\"127.0.0.1:1\");\n",
        "}\n",
    )
}

/// Every valid way to declare a file module enters the census: after an
/// attribute on the same line, after another item, split over lines, inside
/// an inline module, and through each `cfg_attr` path. The line walk this
/// replaces skipped the first two, panicked on the third and read a decoy
/// for the fourth.
/// Failing-first: `production_sources_from_follows_every_mod_form`.
#[test]
fn production_sources_from_follows_every_mod_form() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("lib.rs");
    fs::write(
        &root,
        concat!(
            "#[cfg(unix)] mod transport;\n",
            "#[cfg(not(unix))] #[cfg(feature = \"x\")] pub(crate) mod other_side;\n",
            "fn helper() {} mod late;\n",
            "pub(crate)\nmod split\n;\n",
            "pub mod outer {\n    pub mod inner;\n}\n",
            "#[cfg_attr(unix, path = \"unix_imp.rs\")]\n",
            "#[cfg_attr(windows, path = \"win_imp.rs\")]\n",
            "mod imp;\n",
        ),
    )
    .expect("write lib.rs");
    fs::create_dir(dir.path().join("outer")).expect("outer folder");
    let expected = [
        "transport.rs",
        "other_side.rs",
        "late.rs",
        "split.rs",
        "outer/inner.rs",
        "unix_imp.rs",
        "win_imp.rs",
        "imp.rs",
    ];
    for file in expected {
        fs::write(dir.path().join(file), planted_tcp_child()).expect("write child");
    }
    // A decoy where a walk that ignores the inline module would look.
    fs::write(dir.path().join("inner.rs"), "pub fn quiet() {}\n").expect("write decoy");

    let sources = production_sources_from(dir.path(), vec![root]);
    assert!(
        !sources.contains_key("inner.rs"),
        "a file module inside `mod outer` lives under outer/: {:?}",
        sources.keys().collect::<Vec<_>>()
    );
    let hits = scan_production_sources(&sources, &forbidden_source_needles());
    for file in expected {
        assert!(
            sources.contains_key(file),
            "{file} must enter production sources: {:?}",
            sources.keys().collect::<Vec<_>>()
        );
        assert!(
            hits.get(file)
                .is_some_and(|found| found.contains(&needle(&["Tcp", "Stream"]))),
            "planted socket in {file} must trip the census, got {hits:?}"
        );
    }
}

/// A `cfg_attr` path that names no file fails closed.
#[test]
#[should_panic(expected = "missing module")]
fn production_sources_from_panics_on_missing_cfg_attr_path() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("lib.rs");
    fs::write(&root, "#[cfg_attr(unix, path = \"gone.rs\")]\nmod imp;\n").expect("write lib.rs");
    fs::write(dir.path().join("imp.rs"), "pub fn quiet() {}\n").expect("write imp.rs");
    let _ = production_sources_from(dir.path(), vec![root]);
}

/// A module name the walk cannot read, such as one a macro supplies, fails
/// closed. The line walk skipped it.
/// Failing-first: `production_sources_from_panics_on_macro_generated_mod`.
#[test]
#[should_panic(expected = "unparsed module declaration")]
fn production_sources_from_panics_on_macro_generated_mod() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("lib.rs");
    fs::write(
        &root,
        "macro_rules! hidden {\n    ($name:ident) => {\n        mod $name;\n    };\n}\n",
    )
    .expect("write lib.rs");
    let _ = production_sources_from(dir.path(), vec![root]);
}

/// A `#[path]` on an inline module moves its children; the walk does not
/// model that, so it fails closed.
#[test]
#[should_panic(expected = "unparsed module declaration")]
fn production_sources_from_panics_on_path_attribute_on_inline_mod() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("lib.rs");
    fs::write(
        &root,
        "#[path = \"elsewhere\"]\nmod outer {\n    mod inner;\n}\n",
    )
    .expect("write lib.rs");
    let _ = production_sources_from(dir.path(), vec![root]);
}

/// Aliases and spacing cannot hide a networking path: module aliases,
/// crate aliases, chained aliases, `extern crate` renames, spaced `::`,
/// globs, aliases re-exported from another file, and Cargo renames.
/// Failing-first: `census_resolves_networking_aliases`.
#[test]
fn census_resolves_networking_aliases() {
    let needles = forbidden_source_needles();
    let tcp = needle(&["tokio", "::", "net", "::", "Tcp"]);
    let lookup = needle(&["tokio", "::", "net", "::", "lookup_host"]);
    let std_net = needle(&["std", "::", "net"]);
    let socket = needle(&["Tcp", "Socket"]);
    let cases = [
        (
            format!("use tokio::net as net2;\nfn f() {{ let _ = net2::{socket}::new_v4(); }}\n"),
            &tcp,
        ),
        (
            format!("use tokio::net;\nfn f() {{ let _ = net::{socket}::new_v4(); }}\n"),
            &tcp,
        ),
        (
            format!("use tokio::{{net as n}};\nfn f() {{ let _ = n::{socket}::new_v4(); }}\n"),
            &tcp,
        ),
        (
            format!("use ::tokio::net as n;\nfn f() {{ let _ = n::{socket}::new_v4(); }}\n"),
            &tcp,
        ),
        (
            "use tokio as t;\nfn f() { let _ = t::net::lookup_host(\"x\"); }\n".to_string(),
            &lookup,
        ),
        (
            format!(
                "use tokio as t;\nuse t::net as n;\nfn f() {{ let _ = n::{socket}::new_v4(); }}\n"
            ),
            &tcp,
        ),
        (
            format!(
                "extern crate tokio as tk;\nfn f() {{ let _ = tk::net::{socket}::new_v4(); }}\n"
            ),
            &tcp,
        ),
        (
            "fn f() { let _ = tokio :: net :: lookup_host(\"x\"); }\n".to_string(),
            &lookup,
        ),
        (
            format!("use tokio::net::*;\nfn f() {{ let _ = {socket}::new_v4(); }}\n"),
            &tcp,
        ),
        (
            "use std as s;\nfn f() { let _ = s::net::Ipv4Addr::LOCALHOST; }\n".to_string(),
            &std_net,
        ),
        (
            "fn f() { let _ = std::r#net::Ipv4Addr::LOCALHOST; }\n".to_string(),
            &std_net,
        ),
        (
            "use std::r#net as n;\nfn f() { let _ = n::Ipv4Addr::LOCALHOST; }\n".to_string(),
            &std_net,
        ),
    ];
    for (snippet, expected) in &cases {
        let hits = source_hits(snippet, &needles);
        assert!(
            hits.contains(expected),
            "{expected} must trip on {snippet:?}, got {hits:?}"
        );
    }

    let mut sources = BTreeMap::new();
    sources.insert(
        "a.rs".to_string(),
        "pub use tokio::net as tnet;\n".to_string(),
    );
    sources.insert(
        "b.rs".to_string(),
        format!("fn f() {{ let _ = crate::a::tnet::{socket}::new_v4(); }}\n"),
    );
    let hits = scan_production_sources(&sources, &needles);
    assert!(
        hits.get("b.rs").is_some_and(|found| found.contains(&tcp)),
        "an alias re-exported from a.rs must resolve in b.rs, got {hits:?}"
    );

    let manifest = format!(
        "[package]\nname = \"x\"\n[dependencies]\nnet_io = {{ package = \"{}\", version = \"1\" }}\n",
        needle(&["tok", "io"])
    );
    let mut renames = Bindings::new();
    manifest_rename_bindings(&manifest, None, &mut renames);
    let mut renamed = BTreeMap::new();
    renamed.insert(
        "c.rs".to_string(),
        format!("fn f() {{ let _ = net_io::net::{socket}::new_v4(); }}\n"),
    );
    assert!(
        scan_production_sources(&renamed, &needles).is_empty(),
        "without the manifest the renamed crate is unknown"
    );
    let hits = scan_production_sources_with(&renamed, &needles, &renames);
    assert!(
        hits.get("c.rs").is_some_and(|found| found.contains(&tcp)),
        "a Cargo rename of the networking crate must resolve, got {hits:?}"
    );

    for allowed in [
        "use tokio::net as n;\nfn f() { let _ = n::UnixStream::connect(\"/tmp/x\"); }\n",
        "use tokio::sync as s;\nfn f() { let _ = s::Mutex::new(()); }\n",
        "use super::*;\nfn f() { let _ = helper(); }\n",
    ] {
        let hits = source_hits(allowed, &needles);
        assert!(hits.is_empty(), "{allowed:?} must pass, got {hits:?}");
    }
}

/// Raw identifiers resolve to the same path as the plain name.
/// Failing-first: `census_sees_raw_identifier_network_paths`.
#[test]
fn census_sees_raw_identifier_network_paths() {
    let needles = forbidden_source_needles();
    let std_net = needle(&["std", "::", "net"]);
    for snippet in [
        "fn f() { let _ = std::r#net::Ipv4Addr::LOCALHOST; }\n",
        "use std::r#net as n;\nfn f() { let _ = n::Ipv4Addr::LOCALHOST; }\n",
        "fn f() { let _ = std::net::Ipv4Addr::LOCALHOST; }\n",
        "fn f() { let _ = std :: r#net :: Ipv4Addr::LOCALHOST; }\n",
        "fn f() { let _ = r#std::r#net::Ipv4Addr::LOCALHOST; }\n",
    ] {
        let hits = source_hits(snippet, &needles);
        assert!(
            hits.contains(&std_net),
            "{std_net} must trip on {snippet:?}, got {hits:?}"
        );
    }
    let allowed = "fn f() { let r#type = 1; let _ = r#type; }\n";
    let hits = source_hits(allowed, &needles);
    assert!(hits.is_empty(), "{allowed:?} must pass, got {hits:?}");
}

/// A `use` the parser cannot read fails closed instead of being skipped.
/// Failing-first: `census_panics_on_unparsed_use`.
#[test]
#[should_panic(expected = "unparsed use tree")]
fn census_panics_on_unparsed_use() {
    let snippet = "macro_rules! m {\n    () => {\n        use $crate::net as n;\n    };\n}\n";
    let _ = source_hits(snippet, &forbidden_source_needles());
}

/// Every `.rs` file under `path` (a file or a folder), by a plain directory
/// walk that does not depend on the module walk. A missing optional tree is
/// skipped. Any other inspection error panics. A symlinked folder panics:
/// this walk follows nothing clever. Deleting the inspection panic fails
/// `census_disk_walk_panics_when_inspection_fails`.
fn rust_files_on_disk(path: &Path, out: &mut BTreeSet<PathBuf>) {
    collect_rust_files_on_disk(path, out, true);
}

fn collect_rust_files_on_disk(path: &Path, out: &mut BTreeSet<PathBuf>, missing_ok: bool) {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(err) if missing_ok && err.kind() == std::io::ErrorKind::NotFound => return,
        Err(err) => panic!("inspect {}: {err}", path.display()),
    };
    if meta.file_type().is_symlink() && path.is_dir() {
        panic!("symlinked folder in a census tree: {}", path.display());
    }
    if path.is_dir() {
        let entries =
            fs::read_dir(path).unwrap_or_else(|err| panic!("read {}: {err}", path.display()));
        for entry in entries {
            let entry = entry.unwrap_or_else(|err| panic!("read {}: {err}", path.display()));
            collect_rust_files_on_disk(&entry.path(), out, false);
        }
    } else if path.extension().and_then(|ext| ext.to_str()) == Some("rs") {
        out.insert(
            fs::canonicalize(path).unwrap_or_else(|err| panic!("{}: {err}", path.display())),
        );
    }
}

/// True when `path` cannot name an existing file: missing, a non-directory
/// prefix, or a spelling the OS refuses as a file name. Permission and I/O
/// errors stay inspection failures. Deleting the target `ENAMETOOLONG` check
/// or matching foreign OS error numbers fails
/// `census_candidate_path_absent_uses_target_enametoolong`.
fn candidate_path_absent(err: &std::io::Error) -> bool {
    let name_too_long = {
        #[cfg(unix)]
        {
            err.raw_os_error() == Some(libc::ENAMETOOLONG)
        }
        #[cfg(not(unix))]
        {
            false
        }
    };
    matches!(
        err.kind(),
        std::io::ErrorKind::NotFound
            | std::io::ErrorKind::NotADirectory
            | std::io::ErrorKind::InvalidFilename
            | std::io::ErrorKind::InvalidInput
    ) || name_too_long
}

/// Canonical path of an existing entry. A missing path is `None`. Any other
/// inspection or canonicalization error panics. Deleting the canonicalize
/// panic fails `census_reference_collector_panics_when_canonicalize_fails`.
fn canonical_existing_path(path: &Path) -> Option<PathBuf> {
    canonical_inspected_path(path, false)
}

/// Like `canonical_existing_path`, but a decoded string that cannot be a
/// file name is absent rather than a census fault. A long ordinary literal
/// must still pass `census_sources_cover_every_file_on_disk`.
fn canonical_referenced_path(path: &Path) -> Option<PathBuf> {
    canonical_inspected_path(path, true)
}

fn canonical_inspected_path(path: &Path, absent_unusable: bool) -> Option<PathBuf> {
    match fs::symlink_metadata(path) {
        Ok(_) => Some(
            fs::canonicalize(path)
                .unwrap_or_else(|err| panic!("canonicalize {}: {err}", path.display())),
        ),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
        Err(err) if absent_unusable && candidate_path_absent(&err) => None,
        Err(err) => panic!("inspect {}: {err}", path.display()),
    }
}

/// Normalize `.` and `..` segments lexically without touching the filesystem.
fn lexical_normalize_path(path: &Path) -> PathBuf {
    use std::path::Component;
    let mut normalized = PathBuf::new();
    let mut has_root = false;
    let mut normal_depth = 0usize;
    for component in path.components() {
        match component {
            Component::Prefix(prefix) => normalized.push(prefix.as_os_str()),
            Component::RootDir => {
                has_root = true;
                normalized.push(component.as_os_str());
            }
            Component::CurDir => {}
            Component::ParentDir => {
                if normal_depth > 0 {
                    normalized.pop();
                    normal_depth -= 1;
                } else if !has_root {
                    normalized.push(component.as_os_str());
                }
            }
            Component::Normal(part) => {
                normalized.push(part);
                normal_depth += 1;
            }
        }
    }
    normalized
}

/// True when `candidate` stays inside the census base lexically, so arbitrary
/// absolute or escaping host paths (such as Linux `/proc/self/ns/net`) are not
/// probed or canonicalized outside the source tree. Deleting this guard fails
/// `census_reference_collector_skips_paths_outside_census_base`.
fn candidate_within_base(candidate: &Path, canonical_base: &Path, lexical_base: &Path) -> bool {
    let normalized = lexical_normalize_path(candidate);
    normalized.starts_with(canonical_base)
        || (lexical_base.is_absolute() && normalized.starts_with(lexical_base))
}

/// Canonical paths named by decoded string literals in reached production
/// files. Each candidate is resolved beside the file that quotes it and
/// against the owning crate root, staying within `base`.
fn production_referenced_paths(
    base: &Path,
    reached: &BTreeMap<String, String>,
) -> BTreeSet<PathBuf> {
    let canonical_base = fs::canonicalize(base)
        .unwrap_or_else(|err| panic!("canonicalize {}: {err}", base.display()));
    let lexical_base = lexical_normalize_path(base);
    let mut found = BTreeSet::new();
    for (from, production) in reached {
        let from_path = canonical_base.join(from);
        let parent = from_path.parent().unwrap_or(canonical_base.as_path());
        let crate_root = from
            .split('/')
            .next()
            .map(|name| canonical_base.join(name))
            .unwrap_or_else(|| canonical_base.clone());
        for value in decoded_strings(production) {
            let normalized = value.replace('\\', "/");
            if normalized.is_empty() {
                continue;
            }
            for root in [parent, crate_root.as_path(), canonical_base.as_path()] {
                let candidate = root.join(&normalized);
                if !candidate_within_base(&candidate, &canonical_base, &lexical_base) {
                    continue;
                }
                if let Some(canonical) = canonical_referenced_path(&candidate) {
                    found.insert(canonical);
                }
            }
        }
    }
    found
}

fn canonical_of(base: &Path, file: &str) -> PathBuf {
    let path = base.join(file);
    canonical_existing_path(&path)
        .unwrap_or_else(|| panic!("missing census file {}", path.display()))
}

/// Fail with every path the census cannot account for:
/// - a `.rs` file under `trees` that the production walk does not reach,
///   unless a `#[cfg(test)]` walk reaches it and no production source names
///   it, or a pin names it;
/// - a scanned file outside every tree (an `include!` or `#[path]` that
///   leaves the crate), unless pinned;
/// - a pin that no longer names either kind of file.
///
/// A file the walk cannot see, in any spelling, lands in the first list, so
/// a walker gap fails here instead of letting the file escape. A test-only
/// declaration is not independent evidence that production cannot include
/// the same file.
fn assert_census_complete(
    base: &Path,
    trees: &[PathBuf],
    reached: &BTreeMap<String, String>,
    declared: &BTreeMap<String, String>,
    pinned: &[(&str, &str)],
) {
    let raw_base = base;
    let base = fs::canonicalize(base).expect("census base");
    let mut on_disk = BTreeSet::new();
    for tree in trees {
        rust_files_on_disk(tree, &mut on_disk);
    }
    let on_disk: BTreeSet<String> = on_disk
        .iter()
        .map(|file| {
            file.strip_prefix(&base)
                .unwrap_or_else(|_| panic!("{} outside {}", file.display(), base.display()))
                .to_string_lossy()
                .replace('\\', "/")
        })
        .collect();
    let pins: BTreeSet<&str> = pinned.iter().map(|(file, _)| *file).collect();
    let referenced = production_referenced_paths(raw_base, reached);
    let mut gaps = Vec::new();
    for file in &on_disk {
        let in_production = reached.contains_key(file);
        let named = referenced.contains(&canonical_of(&base, file));
        let test_only = !in_production && declared.contains_key(file) && !named;
        let seen = in_production || test_only;
        if !seen && !pins.contains(file.as_str()) {
            gaps.push(format!("unreached source file {file}"));
        }
    }
    for file in reached.keys() {
        if !on_disk.contains(file) && !pins.contains(file.as_str()) {
            gaps.push(format!("scanned file outside the census trees {file}"));
        }
    }
    for file in pins {
        let named = referenced.contains(&canonical_of(&base, file));
        let needs_pin = on_disk.contains(file)
            && !reached.contains_key(file)
            && (!declared.contains_key(file) || named);
        let outside = reached.contains_key(file) && !on_disk.contains(file);
        if !needs_pin && !outside {
            gaps.push(format!("stale census pin {file}"));
        }
    }
    assert!(gaps.is_empty(), "census misses files:\n{}", gaps.join("\n"));
}

/// Files the no-TCP census trees hold that no walk reaches, each with why.
const TRIPWIRE_PINS: &[(&str, &str)] = &[];

/// Files the start census trees hold that no walk reaches, each with why.
const START_CENSUS_PINS: &[(&str, &str)] = &[];

/// Both censuses account for every `.rs` file on disk in the trees they
/// cover, independently of how the module walk reads Rust.
#[test]
fn census_sources_cover_every_file_on_disk() {
    let crates = crates_dir();
    let server = crates.join("elastos-server/src");
    let crate_roots = tripwire_crate_roots(&crates);
    let mut trees = Vec::new();
    for crate_name in ["elastos-compute", "elastos-component-worker"] {
        trees.extend(crate_completeness_trees(&crates.join(crate_name)));
    }
    for module in ["component", "resource_bridge", "provider_resource"] {
        trees.push(server.join(format!("{module}.rs")));
        trees.push(server.join(module));
    }
    assert_census_complete(
        &crates,
        &trees,
        &production_sources_from_crates(&crates, &crate_roots),
        &declared_sources_from_crates(&crates, &crate_roots),
        TRIPWIRE_PINS,
    );

    let crate_roots = start_census_crate_roots(&crates);
    let mut trees = Vec::new();
    for crate_name in [
        "elastos-server",
        "elastos-runtime",
        "elastos-vz",
        "elastos-crosvm",
    ] {
        trees.extend(crate_completeness_trees(&crates.join(crate_name)));
    }
    assert_census_complete(
        &crates,
        &trees,
        &production_sources_from_crates(&crates, &crate_roots),
        &declared_sources_from_crates(&crates, &crate_roots),
        START_CENSUS_PINS,
    );
}

/// An aliased `include!` is a production load. The walk follows it, so
/// completeness sees `src/hidden.rs` as reached.
#[test]
fn census_completeness_names_a_file_the_walk_skips() {
    let dir = tempfile::tempdir().expect("tempdir");
    let src = dir.path().join("src");
    fs::create_dir_all(&src).expect("mkdir src");
    fs::write(
        src.join("lib.rs"),
        "mod seen;\nuse std::include as pull;\npull!(\"hidden.rs\");\n",
    )
    .expect("write lib.rs");
    fs::write(src.join("seen.rs"), "pub fn quiet() {}\n").expect("write seen.rs");
    fs::write(src.join("hidden.rs"), planted_tcp_child()).expect("write hidden.rs");
    let roots = vec![src.join("lib.rs")];
    let reached = production_sources_from(dir.path(), roots.clone());
    assert!(reached.contains_key("src/hidden.rs"), "{reached:?}");
    let hits = scan_production_sources(&reached, &forbidden_source_needles());
    assert!(
        hits.get("src/hidden.rs")
            .is_some_and(|found| found.contains(&needle(&["Tcp", "Stream"]))),
        "{hits:?}"
    );
    assert_census_complete(
        dir.path(),
        &[src],
        &reached,
        &declared_sources_from(dir.path(), roots),
        &[],
    );
}

/// A file declared only through `#[cfg(test)]` is not independent evidence
/// that production cannot include it. The aliased `include!` is followed, so
/// the file is production-reached and scanned.
/// Failing-first: `census_completeness_rejects_test_module_covering_a_missed_include`.
#[test]
fn census_completeness_rejects_test_module_covering_a_missed_include() {
    let dir = tempfile::tempdir().expect("tempdir");
    let src = dir.path().join("src");
    fs::create_dir_all(&src).expect("mkdir src");
    fs::write(
        src.join("lib.rs"),
        "mod seen;\nuse std::include as pull;\npull!(\"hidden.rs\");\n#[cfg(test)]\nmod hidden;\n",
    )
    .expect("write lib.rs");
    fs::write(src.join("seen.rs"), "pub fn quiet() {}\n").expect("write seen.rs");
    fs::write(src.join("hidden.rs"), planted_tcp_child()).expect("write hidden.rs");
    let roots = vec![src.join("lib.rs")];
    let reached = production_sources_from(dir.path(), roots.clone());
    assert!(reached.contains_key("src/hidden.rs"), "{reached:?}");
    let declared = declared_sources_from(dir.path(), roots);
    assert!(declared.contains_key("src/hidden.rs"), "{declared:?}");
    let hits = scan_production_sources(&reached, &forbidden_source_needles());
    assert!(
        hits.get("src/hidden.rs")
            .is_some_and(|found| found.contains(&needle(&["Tcp", "Stream"]))),
        "{hits:?}"
    );
    assert_census_complete(dir.path(), &[src], &reached, &declared, &[]);
}

/// The same missed include written as `./hidden.rs` is still a production
/// load of that file. Completeness must refuse it even when a test module
/// also declares `hidden`.
#[test]
fn census_completeness_rejects_dot_slash_include_covered_by_a_test_module() {
    let dir = tempfile::tempdir().expect("tempdir");
    let src = dir.path().join("src");
    fs::create_dir_all(&src).expect("mkdir src");
    fs::write(
        src.join("lib.rs"),
        "mod seen;\nuse std::include as pull;\npull!(\"./hidden.rs\");\n#[cfg(test)]\nmod hidden;\n",
    )
    .expect("write lib.rs");
    fs::write(src.join("seen.rs"), "pub fn quiet() {}\n").expect("write seen.rs");
    fs::write(src.join("hidden.rs"), planted_tcp_child()).expect("write hidden.rs");
    let roots = vec![src.join("lib.rs")];
    let reached = production_sources_from(dir.path(), roots.clone());
    assert!(reached.contains_key("src/hidden.rs"), "{reached:?}");
    let declared = declared_sources_from(dir.path(), roots);
    assert!(declared.contains_key("src/hidden.rs"), "{declared:?}");
    assert_census_complete(dir.path(), &[src], &reached, &declared, &[]);
}

/// A file that only a `#[cfg(test)]` module names stays accounted for.
#[test]
fn census_completeness_accepts_a_test_only_file() {
    let dir = tempfile::tempdir().expect("tempdir");
    let src = dir.path().join("src");
    fs::create_dir_all(&src).expect("mkdir src");
    fs::write(src.join("lib.rs"), "mod seen;\n#[cfg(test)]\nmod tests;\n").expect("write lib.rs");
    fs::write(src.join("seen.rs"), "pub fn quiet() {}\n").expect("write seen.rs");
    fs::write(src.join("tests.rs"), planted_tcp_child()).expect("write tests.rs");
    let roots = vec![src.join("lib.rs")];
    let reached = production_sources_from(dir.path(), roots.clone());
    let declared = declared_sources_from(dir.path(), roots);
    assert!(!reached.contains_key("src/tests.rs"), "{reached:?}");
    assert!(declared.contains_key("src/tests.rs"), "{declared:?}");
    assert_census_complete(dir.path(), &[src], &reached, &declared, &[]);
}

/// A pin explains an unreached file, and a pin that explains nothing fails.
#[test]
fn census_completeness_pins_must_be_live() {
    let dir = tempfile::tempdir().expect("tempdir");
    let src = dir.path().join("src");
    fs::create_dir_all(&src).expect("mkdir src");
    fs::write(src.join("lib.rs"), "mod seen;\n").expect("write lib.rs");
    fs::write(src.join("seen.rs"), "pub fn quiet() {}\n").expect("write seen.rs");
    fs::write(src.join("orphan.rs"), "pub fn quiet() {}\n").expect("write orphan.rs");
    let roots = vec![src.join("lib.rs")];
    let reached = production_sources_from(dir.path(), roots.clone());
    let declared = declared_sources_from(dir.path(), roots);
    let trees = [src];
    assert_census_complete(
        dir.path(),
        &trees,
        &reached,
        &declared,
        &[("src/orphan.rs", "not compiled")],
    );
    let stale = std::panic::catch_unwind(|| {
        assert_census_complete(
            dir.path(),
            &trees,
            &reached,
            &declared,
            &[
                ("src/orphan.rs", "not compiled"),
                ("src/seen.rs", "reached, so this pin is stale"),
            ],
        )
    });
    let message = expect_panic_with(
        stale,
        &["stale census pin src/seen.rs"],
        "a stale pin must fail the check",
    );
    assert!(
        !message.contains("src/orphan.rs"),
        "live pin src/orphan.rs must not be reported as stale, got {message}"
    );
}

/// `include ! (..)`, a path-qualified `include!` and a comment between the
/// tokens are all the same macro to the compiler.
/// Failing-first: `production_sources_from_follows_spaced_include`.
#[test]
fn production_sources_from_follows_spaced_include() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("lib.rs");
    fs::write(
        &root,
        concat!(
            "include ! ( \"inc_paren.rs\" );\n",
            "std :: include ! [ \"inc_bracket.rs\" ];\n",
            "include /* note */ ! { \"inc_brace.rs\" }\n",
        ),
    )
    .expect("write lib.rs");
    let expected = ["inc_paren.rs", "inc_bracket.rs", "inc_brace.rs"];
    for file in expected {
        fs::write(dir.path().join(file), planted_tcp_child()).expect("write include");
    }
    let sources = production_sources_from(dir.path(), vec![root]);
    let hits = scan_production_sources(&sources, &forbidden_source_needles());
    for file in expected {
        assert!(
            hits.get(file)
                .is_some_and(|found| found.contains(&needle(&["Tcp", "Stream"]))),
            "{file} must be included and scanned: {:?}",
            sources.keys().collect::<Vec<_>>()
        );
    }
}

/// A comment inside a `cfg_attr` path attribute does not hide the file the
/// compiler selects.
/// Failing-first: `production_sources_from_reads_attributes_as_tokens`.
#[test]
fn production_sources_from_reads_attributes_as_tokens() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("lib.rs");
    fs::write(
        &root,
        concat!(
            "# [ path = \"plain_imp.rs\" ] mod plain;\n",
            "#[cfg_attr(unix, /* chosen on unix */ path /* , ] */ = \"unix_imp.rs\")]\n",
            "mod imp;\n",
        ),
    )
    .expect("write lib.rs");
    fs::write(dir.path().join("imp.rs"), "pub fn quiet() {}\n").expect("write imp.rs");
    for file in ["unix_imp.rs", "plain_imp.rs"] {
        fs::write(dir.path().join(file), planted_tcp_child()).expect("write child");
    }
    let sources = production_sources_from(dir.path(), vec![root]);
    let hits = scan_production_sources(&sources, &forbidden_source_needles());
    for file in ["unix_imp.rs", "plain_imp.rs"] {
        assert!(
            hits.get(file)
                .is_some_and(|found| found.contains(&needle(&["Tcp", "Stream"]))),
            "{file} must be read through its attribute: {:?}",
            sources.keys().collect::<Vec<_>>()
        );
    }
}

/// A long alias chain resolves fully. The six-deep chain is the plain case;
/// the 24-deep one is past what four passes could follow.
/// Failing-first: `census_follows_long_alias_chains_to_a_fixed_point`.
#[test]
fn census_follows_long_alias_chains_to_a_fixed_point() {
    let tcp = needle(&["tokio", "::", "net", "::", "Tcp"]);
    let socket = needle(&["Tcp", "Socket"]);
    for depth in [6, 24] {
        let mut snippet = String::from("use tokio as a1;\n");
        for level in 2..depth {
            snippet.push_str(&format!("use a{} as a{level};\n", level - 1));
        }
        snippet.push_str(&format!(
            "use a{}::net as a{depth};\nfn f() {{ let _ = a{depth}::{socket}::new_v4(); }}\n",
            depth - 1
        ));
        let hits = source_hits(&snippet, &forbidden_source_needles());
        assert!(
            hits.contains(&tcp),
            "a {depth}-deep alias chain must resolve, got {hits:?}"
        );
    }
}

/// Aliases that never settle fail instead of passing half-resolved.
/// Failing-first: `census_panics_on_cyclic_aliases`.
#[test]
#[should_panic(expected = "alias resolution did not settle")]
fn census_panics_on_cyclic_aliases() {
    let snippet = "use second::x as first;\nuse first::y as second;\n";
    let _ = source_hits(snippet, &forbidden_source_needles());
}

fn plant_and_scan(lib: &str, files: &[(&str, &str)]) -> BTreeMap<String, Vec<String>> {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("lib.rs");
    fs::write(&root, lib).expect("write lib.rs");
    fs::create_dir_all(dir.path().join("sub")).expect("mkdir sub");
    for (name, body) in files {
        let path = dir.path().join(name);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("mkdir");
        }
        fs::write(path, body).expect("write child");
    }
    let sources = production_sources_from(dir.path(), vec![root]);
    scan_production_sources(&sources, &forbidden_source_needles())
}

/// Failing-first: `production_sources_from_follows_raw_include_and_path`.
#[test]
fn production_sources_from_follows_raw_include_and_path() {
    let tcp = planted_tcp_child();
    for (lib, file) in [
        ("r#include!(\"hidden.rs\");\n", "hidden.rs"),
        ("std::r#include!(\"hidden.rs\");\n", "hidden.rs"),
        ("#[r#path = \"hidden.rs\"] mod m;\n", "hidden.rs"),
        (
            "#[r#cfg_attr(unix, r#path = \"hidden.rs\")] mod m;\n",
            "hidden.rs",
        ),
        ("include!(\"\\x68idden.rs\");\n", "hidden.rs"),
        ("#[path = \"\\u{68}idden.rs\"] mod m;\n", "hidden.rs"),
    ] {
        let hits = plant_and_scan(lib, &[(file, tcp)]);
        assert!(
            hits.get(file)
                .is_some_and(|found| found.contains(&needle(&["Tcp", "Stream"]))),
            "{lib} must reach {file}, got {hits:?}"
        );
    }
}

/// A chained include alias must resolve to a fixed point.
/// Failing-first: `production_sources_from_follows_chained_include_alias`.
#[test]
fn production_sources_from_follows_chained_include_alias() {
    let tcp = planted_tcp_child();
    let hits = plant_and_scan(
        "use std::include as pull;\nuse pull as push;\npush!(\"hidden.rs\");\n#[cfg(test)]\nmod hidden;\n",
        &[("hidden.rs", tcp)],
    );
    assert!(
        hits.get("hidden.rs")
            .is_some_and(|found| found.contains(&needle(&["Tcp", "Stream"]))),
        "chained include alias must follow hidden.rs, got {hits:?}"
    );
}

/// A `macro_rules!` body that names `include!` fails closed.
/// Failing-first: `production_sources_from_panics_on_macro_rules_body_include`.
#[test]
#[should_panic(expected = "unparsed module declaration")]
fn production_sources_from_panics_on_macro_rules_body_include() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("lib.rs");
    fs::write(
        &root,
        "macro_rules! hidden {\n    () => {\n        include!(\"hidden.rs\");\n    };\n}\n",
    )
    .expect("write lib.rs");
    fs::write(dir.path().join("hidden.rs"), planted_tcp_child()).expect("write hidden.rs");
    let _ = production_sources_from(dir.path(), vec![root]);
}

/// Failing-first: `production_sources_from_follows_include_aliases`.
#[test]
fn production_sources_from_follows_include_aliases() {
    let tcp = planted_tcp_child();
    for lib in [
        "use std::include as pull;\npull!(\"hidden.rs\");\n#[cfg(test)]\nmod hidden;\n",
        "use core::include as pull;\npull!(\"sub/../hidden.rs\");\n#[cfg(test)]\nmod hidden;\n",
        "use std::{include as pull};\npull!(\"hidden.rs\");\n#[cfg(test)]\nmod hidden;\n",
    ] {
        let hits = plant_and_scan(lib, &[("hidden.rs", tcp)]);
        assert!(
            hits.get("hidden.rs")
                .is_some_and(|found| found.contains(&needle(&["Tcp", "Stream"]))),
            "{lib} must follow the include alias, got {hits:?}"
        );
    }
}

/// Failing-first: `production_sources_from_panics_on_aliased_concat_include`.
#[test]
#[should_panic(expected = "unresolved include")]
fn production_sources_from_panics_on_aliased_concat_include() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("lib.rs");
    fs::write(
        &root,
        "use std::include as pull;\npull!(concat!(\"hid\", \"den.rs\"));\n#[cfg(test)]\nmod hidden;\n",
    )
    .expect("write lib.rs");
    fs::write(dir.path().join("hidden.rs"), planted_tcp_child()).expect("write hidden.rs");
    let _ = production_sources_from(dir.path(), vec![root]);
}

/// Failing-first: `census_completeness_rejects_equivalent_production_path_spellings`.
#[test]
fn census_completeness_rejects_equivalent_production_path_spellings() {
    for spelling in [
        "././hidden.rs",
        "sub/../hidden.rs",
        "../src/hidden.rs",
        "sub//hidden.rs",
        "sub\\\\hidden.rs",
        "\\x68idden.rs",
    ] {
        let dir = tempfile::tempdir().expect("tempdir");
        let src = dir.path().join("src");
        fs::create_dir_all(src.join("sub")).expect("mkdir");
        let named = if spelling.contains("\\x68") {
            "hidden.rs".to_string()
        } else {
            spelling.replace("\\\\", "/").replace('\\', "/")
        };
        let mut resolved = PathBuf::from("src");
        for segment in named.split('/') {
            if segment.is_empty() || segment == "." {
                continue;
            }
            if segment == ".." {
                resolved.pop();
                continue;
            }
            resolved.push(segment);
        }
        let hidden = dir.path().join(&resolved);
        if let Some(parent) = hidden.parent() {
            fs::create_dir_all(parent).expect("mkdir hidden parent");
        }
        let declared_mod = if resolved == Path::new("src/hidden.rs") {
            "#[cfg(test)]\nmod hidden;\n".to_string()
        } else {
            format!(
                "#[cfg(test)]\n#[path = \"{}\"]\nmod hidden;\n",
                resolved
                    .strip_prefix("src")
                    .expect("under src")
                    .to_string_lossy()
                    .replace('\\', "/")
            )
        };
        fs::write(
            src.join("lib.rs"),
            format!("mod seen;\nconst LOAD: &str = \"{spelling}\";\n{declared_mod}"),
        )
        .expect("write lib.rs");
        fs::write(src.join("seen.rs"), "pub fn quiet() {}\n").expect("write seen.rs");
        fs::write(&hidden, planted_tcp_child()).expect("write hidden.rs");
        let roots = vec![src.join("lib.rs")];
        let reached = production_sources_from(dir.path(), roots.clone());
        let declared = declared_sources_from(dir.path(), roots);
        let failed = std::panic::catch_unwind(|| {
            assert_census_complete(
                dir.path(),
                std::slice::from_ref(&src),
                &reached,
                &declared,
                &[],
            );
        });
        let expected_file = resolved.to_string_lossy().replace('\\', "/");
        let expected_gap = format!("unreached source file {expected_file}");
        let message = expect_panic_with(
            failed,
            &[expected_gap.as_str()],
            &format!("spelling {spelling} must keep {expected_file} unreached"),
        );
        assert!(
            !message.contains("src/seen.rs"),
            "spelling {spelling} must not report reached src/seen.rs, got {message}"
        );
    }
}

/// Failing-first: `census_scan_sees_escaped_wasi_strings`.
#[test]
fn census_scan_sees_escaped_wasi_strings() {
    for planted in [
        "fn link() { let _ = \"wasi\\x3asockets/tcp@0.2.0\"; }\n",
        "fn link() { let _ = \"wasi:\\u{73}ockets/tcp@0.2.0\"; }\n",
        "fn link() { let _ = \"wasi:\\\nsockets/tcp@0.2.0\"; }\n",
    ] {
        let hits = source_hits(planted, &forbidden_source_needles());
        assert!(
            hits.iter().any(|hit| hit.contains("wasi:sockets")),
            "{planted:?} must report wasi:sockets, got {hits:?}"
        );
    }
}

/// Failing-first: `census_sees_unicode_network_alias`.
#[test]
fn census_sees_unicode_network_alias() {
    let snippet = "use tokio::net as α;\nfn f() { let _ = α::TcpSocket::new_v4(); }\n";
    let hits = source_hits(snippet, &forbidden_source_needles());
    assert!(
        hits.contains(&needle(&["tokio", "::", "net", "::", "Tcp"])),
        "unicode alias must resolve, got {hits:?}"
    );
}

/// Failing-first: `census_resolves_case_preserving_cargo_renames`.
#[test]
fn census_resolves_case_preserving_cargo_renames() {
    let tcp = needle(&["tokio", "::", "net", "::", "Tcp"]);
    for (manifest, snippet) in [
        (
            "[dependencies]\nNetIo = { package = \"tokio\", version = \"1\" }\n",
            "fn f() { let _ = NetIo::net::TcpSocket::new_v4(); }\n",
        ),
        (
            "[dependencies]\nTokio = { package = \"tokio\", version = \"1\" }\n",
            "fn f() { let _ = Tokio::net::TcpSocket::new_v4(); }\n",
        ),
    ] {
        let mut renames = Bindings::new();
        manifest_rename_bindings(manifest, None, &mut renames);
        let mut sources = BTreeMap::new();
        sources.insert("lib.rs".to_string(), snippet.to_string());
        let hits = scan_production_sources_with(&sources, &forbidden_source_needles(), &renames);
        assert!(
            hits.get("lib.rs").is_some_and(|found| found.contains(&tcp)),
            "{manifest} must resolve, got {hits:?}"
        );
    }
}

/// Failing-first: `census_resolves_reqwest_rename_and_alias`.
#[test]
fn census_resolves_reqwest_rename_and_alias() {
    let reqwest = needle(&["req", "west"]);
    let manifest = "[dependencies]\nhttp = { package = \"reqwest\", version = \"0.12\" }\n";
    let mut renames = Bindings::new();
    manifest_rename_bindings(manifest, None, &mut renames);

    // Direct renamed-dependency use without any `use` alias.
    let mut direct = BTreeMap::new();
    direct.insert(
        "lib.rs".to_string(),
        "fn f() { let _ = http::Client::new(); }\n".to_string(),
    );
    let direct_hits = scan_production_sources_with(&direct, &forbidden_source_needles(), &renames);
    assert!(
        direct_hits
            .get("lib.rs")
            .is_some_and(|found| found.contains(&reqwest)),
        "direct renamed dep must report reqwest, got {direct_hits:?}"
    );

    // Separate the import (`a.rs`) from the alias use (`b.rs`) so `b.rs`
    // cannot pass via the import line alone, while an unimported local `hc`
    // in sibling `c.rs` stays clean.
    let mut split = BTreeMap::new();
    split.insert("lib.rs".to_string(), "mod a;\nmod b;\nmod c;\n".to_string());
    split.insert("a.rs".to_string(), "pub use http as hc;\n".to_string());
    split.insert(
        "b.rs".to_string(),
        "fn f() { let _ = crate::a::hc::get(\"x\"); }\n".to_string(),
    );
    split.insert(
        "c.rs".to_string(),
        "mod hc { pub fn get(_: &str) {} }\nfn f() { hc::get(\"x\"); }\n".to_string(),
    );
    let split_hits = scan_production_sources_with(&split, &forbidden_source_needles(), &renames);
    assert!(
        split_hits
            .get("a.rs")
            .is_some_and(|found| found.contains(&reqwest)),
        "re-export import in a.rs must report reqwest, got {split_hits:?}"
    );
    assert!(
        split_hits
            .get("b.rs")
            .is_some_and(|found| found.contains(&reqwest)),
        "resolved alias use in b.rs must report reqwest independently of the import, got {split_hits:?}"
    );
    assert!(
        !split_hits.contains_key("c.rs"),
        "sibling c.rs must not inherit a.rs's hc alias, got {split_hits:?}"
    );

    // Independent same-file alias-use proof with a benign-import rename:
    // `use net_io::net as n;` alone triggers no needle (`UnixStream` is
    // allowed), so only resolving `n::lookup_host` can produce the hit.
    let tokio_manifest = format!(
        "[dependencies]\nnet_io = {{ package = \"{}\", version = \"1\" }}\n",
        needle(&["tok", "io"])
    );
    let mut tokio_renames = Bindings::new();
    manifest_rename_bindings(&tokio_manifest, None, &mut tokio_renames);
    let lookup = needle(&["tokio", "::", "net", "::", "lookup_host"]);

    let mut benign = BTreeMap::new();
    benign.insert(
        "lib.rs".to_string(),
        "use net_io::net as n;\nfn f() { let _ = n::UnixStream::connect(\"/tmp/x\"); }\n"
            .to_string(),
    );
    let benign_hits =
        scan_production_sources_with(&benign, &forbidden_source_needles(), &tokio_renames);
    assert!(
        benign_hits.is_empty(),
        "benign alias import with UnixStream use must not hit, got {benign_hits:?}"
    );

    let mut bad_use = BTreeMap::new();
    bad_use.insert(
        "lib.rs".to_string(),
        "use net_io::net as n;\nfn f() { let _ = n::lookup_host(\"x\"); }\n".to_string(),
    );
    let bad_hits =
        scan_production_sources_with(&bad_use, &forbidden_source_needles(), &tokio_renames);
    assert!(
        bad_hits
            .get("lib.rs")
            .is_some_and(|found| found.contains(&lookup)),
        "renamed dep alias use must resolve to tokio::net::lookup_host, got {bad_hits:?}"
    );
}

/// Cargo feature forwarding names the dependency key, not the package.
/// Failing-first: `census_manifest_resolves_feature_forward_by_exact_dep_key`.
#[test]
fn census_manifest_resolves_feature_forward_by_exact_dep_key() {
    // `netio` sorts before `tokio`. A package-name match would bind
    // `tokio/net` to `netio` and miss that the key `tokio` is serde.
    let planted = "[dependencies]\nnetio = { package = \"tokio\", version = \"1\" }\ntokio = { package = \"serde\", version = \"1\" }\n[features]\ndefault = [\"tokio/net\"]\n";
    let hits = manifest_hits(planted);
    assert!(
        !hits.iter().any(|hit| hit == "tokio:net" || hit == "tokio"),
        "tokio/net must follow the exact dependency key, got {hits:?}"
    );
    let keyed = "[dependencies]\nnetio = { package = \"tokio\", version = \"1\" }\ntokio = { package = \"serde\", version = \"1\" }\n[features]\ndefault = [\"netio/net\"]\n";
    let keyed_hits = manifest_hits(keyed);
    assert!(
        keyed_hits.iter().any(|hit| hit == "tokio:net"),
        "netio/net must report tokio:net, got {keyed_hits:?}"
    );
}

/// Failing-first: `census_manifest_sees_case_preserving_feature_forward`.
#[test]
fn census_manifest_sees_case_preserving_feature_forward() {
    // `MYTOKIO` sorts before `MyTokio`. Case-folding both keys to `mytokio`
    // makes a first-match lookup bind the serde decoy and miss `tokio:net`.
    let planted = "[dependencies]\nMYTOKIO = { package = \"serde\", version = \"1\" }\nMyTokio = { package = \"tokio\", version = \"1\" }\n[features]\ndefault = [\"MyTokio/net\"]\n";
    let hits = manifest_hits(planted);
    assert!(
        hits.iter().any(|hit| hit == "tokio:net"),
        "MyTokio/net must report tokio:net, got {hits:?}"
    );
    assert!(
        !hits.iter().any(|hit| hit == "serde:net" || hit == "serde"),
        "MyTokio/net must not resolve through the case-folded MYTOKIO key, got {hits:?}"
    );
}

/// A local Cargo feature whose name happens to match a forbidden crate must
/// not trigger a dependency finding when no such dependency is declared.
/// Failing-first: `census_manifest_distinguishes_local_feature_names_from_dependencies`.
#[test]
fn census_manifest_distinguishes_local_feature_names_from_dependencies() {
    let local_only = concat!(
        "[dependencies]\n",
        "serde = \"1\"\n",
        "\n[features]\n",
        "hyper = []\n",
        "reqwest = []\n",
        "default = [\"hyper\", \"reqwest\"]\n",
    );
    assert!(
        manifest_hits(local_only).is_empty(),
        "local feature names without matching dependencies must not hit, got {:?}",
        manifest_hits(local_only)
    );

    let explicit_dep = "[features]\ndefault = [\"dep:hyper\"]\n";
    assert_eq!(
        manifest_hits(explicit_dep),
        vec!["hyper"],
        "dep:hyper is an explicit dependency reference"
    );

    let forwarded_dep = "[features]\ndefault = [\"tokio/net\"]\n";
    assert_eq!(
        manifest_hits(forwarded_dep),
        vec!["tokio:net"],
        "tokio/net is an explicit dependency feature forward"
    );

    let optional_dep = concat!(
        "[dependencies]\n",
        "client = { package = \"hyper\", version = \"1\", optional = true }\n",
        "\n[features]\n",
        "default = [\"client\"]\n",
    );
    assert_eq!(
        manifest_hits(optional_dep),
        vec!["hyper"],
        "declared optional dependency referenced by feature must still hit"
    );
}

/// Failing-first: `census_does_not_apply_foreign_crate_renames`.
#[test]
fn census_does_not_apply_foreign_crate_renames() {
    let manifest_a = "[dependencies]\nhttp = { package = \"reqwest\", version = \"0.12\" }\n";
    let manifest_b = "[dependencies]\n";
    let mut sources = BTreeMap::new();
    sources.insert(
        "crate-a/src/lib.rs".to_string(),
        "fn f() { let _ = http::Client::new(); }\n".to_string(),
    );
    sources.insert(
        "crate-b/src/lib.rs".to_string(),
        "fn f() { http::ok(); }\n".to_string(),
    );
    let hits = scan_tripwire_prefixed_sources(
        &sources,
        &[("crate-a/", manifest_a), ("crate-b/", manifest_b)],
        None,
    );
    assert!(
        hits.get("crate-a/src/lib.rs")
            .is_some_and(|found| found.contains(&needle(&["req", "west"]))),
        "crate A must resolve its own reqwest rename, got {hits:?}"
    );
    assert!(
        !hits.contains_key("crate-b/src/lib.rs"),
        "crate B must not inherit crate A's manifest rename, got {hits:?}"
    );
}

/// Failing-first: `census_needles_include_server_network_crates`.
#[test]
fn census_needles_include_server_network_crates() {
    for name in [
        needle(&["tokio", "_", "tungstenite"]),
        needle(&["ir", "oh"]),
        needle(&["ir", "oh", "_", "relay"]),
        needle(&["ir", "oh", "_", "gossip"]),
        needle(&["ax", "um", "_", "server"]),
        needle(&["no", "q"]),
    ] {
        let planted = format!("fn f() {{ let _ = {name}::connect(); }}\n");
        let hits = source_hits(&planted, &forbidden_source_needles());
        assert!(
            hits.iter().any(|hit| hit == &name),
            "{name} must trip the census, got {hits:?}"
        );
    }
}

/// Failing-first: `census_extern_crate_underscore_is_not_a_binding`.
#[test]
fn census_extern_crate_underscore_is_not_a_binding() {
    let snippet = concat!(
        "extern crate tokio as _;\n",
        "use tokio as _;\n",
        "wrap! { extern crate tokio as _; }\n",
        "fn f() { let _ = 1; }\n",
    );
    assert!(
        extern_crate_bindings(snippet).is_empty(),
        "extern crate tokio as _ must not produce an extern binding, got {:?}",
        extern_crate_bindings(snippet)
    );
    let items = use_items(snippet);
    assert_eq!(
        items.len(),
        1,
        "use tokio as _ must still be parsed as a use item"
    );
    assert_eq!(items[0].path, "tokio");
    assert!(!items[0].glob);
    assert!(
        items[0].binding.is_none(),
        "use tokio as _ must not produce a binding"
    );
    let mut graph = ScopeGraph::new(&Bindings::new());
    let parsed = parse_census_file(snippet);
    let _ = collect_file_scope_and_data(&parsed, 0, &mut graph);
    assert!(
        !graph.has_binding_named("_"),
        "underscore rename must not enter scope bindings, got {graph:?}"
    );
    let resolved = graph.resolve_for_targets(&forbidden_source_needles());
    assert!(
        !resolved.has_binding_named("_"),
        "underscore rename must not enter resolved bindings, got {resolved:?}"
    );
    let hits = source_hits(snippet, &forbidden_source_needles());
    assert!(
        !hits
            .iter()
            .any(|hit| hit.contains("tokio") || hit.contains("Tcp")),
        "extern crate tokio as _ must not bind `_`, got {hits:?}"
    );
    // Positive control: named extern crate and use renames still bind.
    let named =
        "extern crate tokio as tk;\nwrap! { extern crate tokio as tk2; }\nuse tokio as t;\n";
    assert_eq!(
        extern_crate_bindings(named),
        vec![
            ("tk".to_string(), "tokio".to_string()),
            ("tk2".to_string(), "tokio".to_string()),
        ]
    );
    let mut named_graph = ScopeGraph::new(&Bindings::new());
    let named_parsed = parse_census_file(named);
    let _ = collect_file_scope_and_data(&named_parsed, 0, &mut named_graph);
    assert!(named_graph.has_binding_named("tk"), "{named_graph:?}");
    assert!(named_graph.has_binding_named("tk2"), "{named_graph:?}");
    assert!(named_graph.has_binding_named("t"), "{named_graph:?}");
}

/// Failing-first: `census_completeness_accepts_explicit_bin_outside_src`.
#[test]
fn census_completeness_accepts_explicit_bin_outside_src() {
    let dir = tempfile::tempdir().expect("tempdir");
    fs::create_dir_all(dir.path().join("src")).expect("src");
    fs::create_dir_all(dir.path().join("tools")).expect("tools");
    fs::write(
        dir.path().join("Cargo.toml"),
        "[package]\nname = \"x\"\n[[bin]]\nname = \"tool\"\npath = \"tools/tool.rs\"\n",
    )
    .expect("manifest");
    fs::write(dir.path().join("src/lib.rs"), "pub fn quiet() {}\n").expect("lib");
    fs::write(dir.path().join("tools/tool.rs"), "fn main() {}\n").expect("tool");
    fs::write(dir.path().join("tools/orphan.rs"), "pub fn quiet() {}\n").expect("orphan");
    let target_roots = crate_target_roots(dir.path());
    let reached = production_sources_from_crates(dir.path(), &target_roots);
    let declared = declared_sources_from_crates(dir.path(), &target_roots);
    assert!(
        reached.keys().any(|file| file.ends_with("tools/tool.rs")),
        "explicit bin tools/tool.rs must be a production root, got {reached:?}"
    );
    let trees = crate_completeness_trees(dir.path());
    let failed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        assert_census_complete(dir.path(), &trees, &reached, &declared, &[]);
    }));
    let message = expect_panic_with(
        failed,
        &["unreached source file tools/orphan.rs"],
        "tools/orphan.rs must be reported unreached",
    );
    assert!(
        !message.contains("tools/tool.rs"),
        "explicit bin tools/tool.rs must be accepted without a pin, got {message}"
    );
    fs::remove_file(dir.path().join("tools/orphan.rs")).expect("remove orphan");
    assert_census_complete(dir.path(), &trees, &reached, &declared, &[]);
}

fn panic_message(payload: Box<dyn std::any::Any + Send>) -> String {
    if let Some(text) = payload.downcast_ref::<String>() {
        return text.clone();
    }
    if let Some(text) = payload.downcast_ref::<&str>() {
        return (*text).to_string();
    }
    "non-string panic".to_string()
}

/// Assert that a planted case panicked for its intended diagnostic and
/// affected filename, not an unrelated parse or filesystem failure.
/// Failing-first: `census_panic_assertion_rejects_unrelated_panic`.
fn expect_panic_with<T>(
    result: std::thread::Result<T>,
    expected_parts: &[&str],
    context: &str,
) -> String {
    assert!(
        !expected_parts.is_empty(),
        "{context}: expected_parts must not be empty"
    );
    let payload = result.err().unwrap_or_else(|| panic!("{context}"));
    let message = panic_message(payload);
    for part in expected_parts {
        assert!(
            message.contains(part),
            "{context}: expected panic containing {part:?}, got {message}"
        );
    }
    message
}

/// Deleting the diagnostic check in `expect_panic_with` lets an unrelated
/// panic satisfy planted cases.
/// Failing-first: `census_panic_assertion_rejects_unrelated_panic`.
#[test]
fn census_panic_assertion_rejects_unrelated_panic() {
    let unrelated = std::panic::catch_unwind(|| {
        let wrong: std::thread::Result<()> =
            Err(Box::new("unrelated filesystem error".to_string()));
        let _ = expect_panic_with(wrong, &["stale census pin src/seen.rs"], "stale pin check");
    });
    let unrelated_msg = panic_message(
        unrelated.expect_err("an unrelated panic must not satisfy a planted-case assertion"),
    );
    assert!(
        unrelated_msg.contains("expected panic containing \"stale census pin src/seen.rs\""),
        "expected diagnostic mismatch message, got {unrelated_msg}"
    );
    let wrong_file = std::panic::catch_unwind(|| {
        let wrong: std::thread::Result<()> = Err(Box::new(
            "census misses files:\nstale census pin src/other.rs".to_string(),
        ));
        let _ = expect_panic_with(wrong, &["stale census pin src/seen.rs"], "stale pin check");
    });
    let wrong_file_msg = panic_message(
        wrong_file
            .expect_err("a panic naming the wrong file must not satisfy a planted-case assertion"),
    );
    assert!(
        wrong_file_msg.contains("expected panic containing \"stale census pin src/seen.rs\""),
        "expected filename mismatch message, got {wrong_file_msg}"
    );
    let intended: std::thread::Result<()> = Err(Box::new(
        "census misses files:\nstale census pin src/seen.rs".to_string(),
    ));
    let message = expect_panic_with(
        intended,
        &["stale census pin src/seen.rs"],
        "stale pin check",
    );
    assert!(message.contains("stale census pin src/seen.rs"));
}

/// Failing-first: `census_completeness_keeps_live_pin_for_dual_referenced_file`.
#[test]
fn census_completeness_keeps_live_pin_for_dual_referenced_file() {
    let dir = tempfile::tempdir().expect("tempdir");
    let src = dir.path().join("src");
    fs::create_dir_all(&src).expect("src");
    fs::write(
        src.join("lib.rs"),
        "mod seen;\nconst LOAD: &str = \"hidden.rs\";\n#[cfg(test)]\nmod hidden;\n",
    )
    .expect("lib");
    fs::write(src.join("seen.rs"), "pub fn quiet() {}\n").expect("seen");
    fs::write(src.join("hidden.rs"), "pub fn quiet() {}\n").expect("hidden");
    let roots = vec![src.join("lib.rs")];
    let reached = production_sources_from(dir.path(), roots.clone());
    let declared = declared_sources_from(dir.path(), roots);
    assert_census_complete(
        dir.path(),
        std::slice::from_ref(&src),
        &reached,
        &declared,
        &[("src/hidden.rs", "named by production and declared for test")],
    );
    fs::write(src.join("lib.rs"), "mod seen;\n#[cfg(test)]\nmod hidden;\n").expect("rewrite");
    let roots = vec![src.join("lib.rs")];
    let reached = production_sources_from(dir.path(), roots.clone());
    let declared = declared_sources_from(dir.path(), roots);
    let stale = std::panic::catch_unwind(|| {
        assert_census_complete(
            dir.path(),
            &[src],
            &reached,
            &declared,
            &[("src/hidden.rs", "named by production and declared for test")],
        );
    });
    let message = expect_panic_with(
        stale,
        &["stale census pin src/hidden.rs"],
        "pin must go stale after the production name is removed",
    );
    assert!(
        !message.contains("unreached source file"),
        "test-only src/hidden.rs must fail only as a stale pin, got {message}"
    );
}

/// Failing-first: `census_filter_keeps_tcp_after_comma_less_cfg_test_constructs`.
#[test]
fn census_filter_keeps_tcp_after_comma_less_cfg_test_constructs() {
    let tcp = needle(&["Tcp", "Stream"]);
    for source in [
        "fn prod(a: u8, #[cfg(test)] b: u8) { let _ = std::net::TcpStream::connect(\"127.0.0.1:1\"); }\n",
        "fn prod() { if check(1, #[cfg(test)] 2) { let _ = std::net::TcpStream::connect(\"127.0.0.1:1\"); } }\n",
        "fn prod() { match (1, #[cfg(test)] 2) { _ => { let _ = std::net::TcpStream::connect(\"127.0.0.1:1\"); } } }\n",
        "fn prod(x: [u8; 2]) { if x == [1, #[cfg(test)] 2] { let _ = std::net::TcpStream::connect(\"127.0.0.1:1\"); } }\n",
        "fn prod() { let _ = |a: i32, #[cfg(test)] b: i32| { let _ = std::net::TcpStream::connect(\"127.0.0.1:1\"); }; }\n",
        "fn prod<'r#async>(_: &'r#async str) { let _ = ('\\x22', '\\u{7b}', 'é', b'\\''); let _ = c\"{\"; let _ = cr#\"{\"#; let _ = std::net::TcpStream::connect(\"127.0.0.1:1\"); }\n",
    ] {
        let hits = source_hits(source, &forbidden_source_needles());
        assert!(
            hits.iter().any(|hit| hit == &tcp),
            "production TcpStream must survive the test filter:\n{source}\n{hits:?}"
        );
    }
}

/// Failing-first: `census_filter_strips_cfg_test_if_else_and_inner_cfg`.
#[test]
fn census_filter_strips_cfg_test_if_else_and_inner_cfg() {
    for source in [
        "fn prod(c: bool) { #[cfg(test)] if c { hidden(); } else { let _ = std::net::TcpStream::connect(\"127.0.0.1:1\"); } }\n",
        "#![cfg(test)]\nfn t() { let _ = std::net::TcpStream::connect(\"127.0.0.1:1\"); }\n",
    ] {
        let hits = source_hits(source, &forbidden_source_needles());
        assert!(
            hits.is_empty(),
            "test-only TcpStream must be stripped, got {hits:?} from {source}"
        );
    }
}

/// Failing-first: `census_completeness_rejects_symlink_to_production_named_file`.
#[cfg(unix)]
#[test]
fn census_completeness_rejects_symlink_to_production_named_file() {
    let dir = tempfile::tempdir().expect("tempdir");
    let src = dir.path().join("src");
    fs::create_dir_all(&src).expect("mkdir src");
    fs::write(
        src.join("lib.rs"),
        "mod seen;\nconst LOAD: &str = \"alias.rs\";\n#[cfg(test)]\nmod hidden;\n",
    )
    .expect("write lib.rs");
    fs::write(src.join("seen.rs"), "pub fn quiet() {}\n").expect("write seen.rs");
    fs::write(src.join("hidden.rs"), planted_tcp_child()).expect("write hidden.rs");
    std::os::unix::fs::symlink("hidden.rs", src.join("alias.rs")).expect("symlink");
    let roots = vec![src.join("lib.rs")];
    let reached = production_sources_from(dir.path(), roots.clone());
    let declared = declared_sources_from(dir.path(), roots);
    let failed = std::panic::catch_unwind(|| {
        assert_census_complete(dir.path(), &[src], &reached, &declared, &[]);
    });
    let message = expect_panic_with(
        failed,
        &["unreached source file src/hidden.rs"],
        "a production symlink to hidden.rs must keep that file unreached",
    );
    assert!(
        !message.contains("src/seen.rs"),
        "reached src/seen.rs must not be reported unreached, got {message}"
    );
}

/// A missing optional census tree is skipped. An existing `.rs` file is kept.
/// Failing-first: `census_disk_walk_skips_missing_optional_directory`.
#[test]
fn census_disk_walk_skips_missing_optional_directory() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut out = BTreeSet::new();
    rust_files_on_disk(&dir.path().join("component"), &mut out);
    assert!(
        out.is_empty(),
        "a missing optional directory must add no files, got {out:?}"
    );
    fs::write(dir.path().join("kept.rs"), "pub fn quiet() {}\n").expect("write kept.rs");
    rust_files_on_disk(dir.path(), &mut out);
    assert_eq!(
        out.len(),
        1,
        "an existing source file must still be collected, got {out:?}"
    );
}

/// An existing entry that cannot be inspected fails closed regardless of
/// process privileges. Both a non-directory path prefix (`ENOTDIR`) and a
/// symlink loop (`ELOOP`) make `symlink_metadata` return a non-`NotFound`
/// error even under root or `CAP_DAC_OVERRIDE`.
/// Failing-first: `census_disk_walk_panics_when_inspection_fails`.
#[cfg(unix)]
#[test]
fn census_disk_walk_panics_when_inspection_fails() {
    let dir = tempfile::tempdir().expect("tempdir");
    let regular = dir.path().join("not_a_dir");
    fs::write(&regular, "pub fn quiet() {}\n").expect("write regular file");
    let under_file = regular.join("hidden.rs");

    let loop_a = dir.path().join("loop_a");
    let loop_b = dir.path().join("loop_b");
    std::os::unix::fs::symlink("loop_b", &loop_a).expect("symlink loop_a");
    std::os::unix::fs::symlink("loop_a", &loop_b).expect("symlink loop_b");
    let under_loop = loop_a.join("hidden.rs");

    for (label, bad_path) in [
        ("non-directory prefix", under_file),
        ("symlink loop", under_loop),
    ] {
        let failed = std::panic::catch_unwind(|| {
            let mut out = BTreeSet::new();
            rust_files_on_disk(&bad_path, &mut out);
        });
        let bad_display = bad_path.display().to_string();
        let _ = expect_panic_with(
            failed,
            &["inspect", bad_display.as_str()],
            &format!("{label} must panic in rust_files_on_disk"),
        );
    }
}

/// A referenced path that exists but cannot be canonicalized fails closed.
/// Failing-first: `census_reference_collector_panics_when_canonicalize_fails`.
#[cfg(unix)]
#[test]
fn census_reference_collector_panics_when_canonicalize_fails() {
    let dir = tempfile::tempdir().expect("tempdir");
    let src = dir.path().join("src");
    fs::create_dir_all(&src).expect("mkdir src");
    fs::write(src.join("lib.rs"), "const LOAD: &str = \"dangling.rs\";\n").expect("write lib.rs");
    std::os::unix::fs::symlink("missing.rs", src.join("dangling.rs")).expect("dangling symlink");
    let reached = production_sources_from(dir.path(), vec![src.join("lib.rs")]);
    let failed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        production_referenced_paths(dir.path(), &reached)
    }));
    let _ = expect_panic_with(
        failed,
        &["canonicalize", "dangling.rs"],
        "a dangling production path must panic",
    );
}

/// The registered Carrier fixture counter increments on a raw dispatch.
/// Carrier resource_invoke stays unit 6. Failing-first:
/// `counting_carrier_provider_increments_when_dispatched`.
#[tokio::test]
async fn counting_carrier_provider_increments_when_dispatched() {
    let (ctx, peer, carrier) = counting_bridge_context().await;
    assert_eq!(
        carrier.calls.load(std::sync::atomic::Ordering::SeqCst),
        0,
        "carrier counter starts at zero"
    );
    let dispatched = ctx
        .provider_registry
        .send_raw("carrier", &serde_json::json!({ "op": "tripwire-control" }))
        .await
        .expect("registered carrier fixture must accept a raw dispatch");
    assert_eq!(
        dispatched["status"].as_str(),
        Some("ok"),
        "carrier fixture dispatch: {dispatched}"
    );
    assert_eq!(
        carrier.calls.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "carrier fixture counter must increment on dispatch: {dispatched}"
    );
    assert_eq!(
        peer.calls.load(std::sync::atomic::Ordering::SeqCst),
        0,
        "carrier dispatch must not increment the peer counter"
    );
}

/// A decoded string that is too long to be a file name is not a census path.
/// Failing-first: `census_reference_collector_skips_unusable_path_spellings`.
#[test]
fn census_reference_collector_skips_unusable_path_spellings() {
    let dir = tempfile::tempdir().expect("tempdir");
    let src = dir.path().join("src");
    fs::create_dir_all(&src).expect("mkdir src");
    let too_long = "a".repeat(300);
    fs::write(
        src.join("lib.rs"),
        format!("const NOTE: &str = \"{too_long}\";\nconst LOAD: &str = \"kept.rs\";\n"),
    )
    .expect("write lib.rs");
    fs::write(src.join("kept.rs"), "pub fn quiet() {}\n").expect("write kept.rs");
    let reached = production_sources_from(dir.path(), vec![src.join("lib.rs")]);
    let referenced = production_referenced_paths(dir.path(), &reached);
    let kept = fs::canonicalize(src.join("kept.rs")).expect("kept.rs");
    assert!(
        referenced.contains(&kept),
        "an ordinary existing file name must still be collected, got {referenced:?}"
    );
}

/// Decoded strings pointing outside the census base — including Linux procfs
/// namespace links such as `/proc/self/ns/net` whose symlink targets are not
/// real paths — must not fail canonicalization, while paths inside the base
/// (both relative and absolute) are still collected.
/// Failing-first: `census_reference_collector_skips_paths_outside_census_base`.
#[cfg(unix)]
#[test]
fn census_reference_collector_skips_paths_outside_census_base() {
    let outer = tempfile::tempdir().expect("tempdir");
    let base = outer.path().join("workspace");
    let src = base.join("src");
    let outside = outer.path().join("outside");
    fs::create_dir_all(&src).expect("mkdir src");
    fs::create_dir_all(&outside).expect("mkdir outside");

    // Same shape as Linux `/proc/self/ns/net`: symlink exists, target is a
    // namespace identifier so `canonicalize` fails with `ENOENT`.
    let outside_ns = outside.join("ns_net");
    std::os::unix::fs::symlink("net:[4026531992]", &outside_ns).expect("symlink outside ns_net");
    fs::write(src.join("kept.rs"), "pub fn quiet() {}\n").expect("write kept.rs");
    fs::write(src.join("abs_kept.rs"), "pub fn quiet() {}\n").expect("write abs_kept.rs");
    fs::write(src.join("tests.rs"), planted_tcp_child()).expect("write tests.rs");

    let abs_inside_raw = src.join("abs_kept.rs");
    let abs_inside_canon = fs::canonicalize(&abs_inside_raw).expect("canonical abs_kept.rs");
    fs::write(
        src.join("lib.rs"),
        format!(
            concat!(
                "const LINUX_NS: &str = \"/proc/self/ns/net\";\n",
                "const OUTSIDE_ABS: &str = \"{}\";\n",
                "const OUTSIDE_REL: &str = \"../../outside/ns_net\";\n",
                "const INSIDE_REL: &str = \"kept.rs\";\n",
                "const INSIDE_ABS_RAW: &str = \"{}\";\n",
                "const INSIDE_ABS_CANON: &str = \"{}\";\n",
                "#[cfg(test)]\n",
                "mod tests;\n",
            ),
            outside_ns.display(),
            abs_inside_raw.display(),
            abs_inside_canon.display(),
        ),
    )
    .expect("write lib.rs");

    let roots = vec![src.join("lib.rs")];
    let reached = production_sources_from(&base, roots.clone());
    let declared = declared_sources_from(&base, roots);
    let referenced = production_referenced_paths(&base, &reached);
    let kept = fs::canonicalize(src.join("kept.rs")).expect("canonical kept.rs");
    let tests = fs::canonicalize(src.join("tests.rs")).expect("canonical tests.rs");
    assert!(
        referenced.contains(&kept),
        "relative inside-base path must still be collected, got {referenced:?}"
    );
    assert!(
        referenced.contains(&abs_inside_canon),
        "absolute inside-base path must still be collected, got {referenced:?}"
    );
    assert!(
        !referenced.contains(&tests),
        "unreferenced test-only file must not be in referenced, got {referenced:?}"
    );
    assert_census_complete(
        &base,
        &[src],
        &reached,
        &declared,
        &[
            ("src/kept.rs", "referenced relative fixture"),
            ("src/abs_kept.rs", "referenced absolute fixture"),
        ],
    );
}

/// Every reached production file must have a scanning owner; a canonical file
/// outside every declared crate prefix must fail closed instead of being
/// silently skipped.
/// Failing-first: `census_prefixed_scan_panics_on_unowned_production_file`.
#[test]
fn census_prefixed_scan_panics_on_unowned_production_file() {
    let manifest = "[dependencies]\n";
    let mut sources = BTreeMap::new();
    sources.insert(
        "crate-a/src/lib.rs".to_string(),
        "pub fn ok() {}\n".to_string(),
    );
    sources.insert(
        "shared/sneaky.rs".to_string(),
        planted_tcp_child().to_string(),
    );
    let failed = std::panic::catch_unwind(|| {
        scan_tripwire_prefixed_sources(&sources, &[("crate-a/", manifest)], None)
    });
    let message =
        panic_message(failed.expect_err("unowned production file shared/sneaky.rs must panic"));
    assert!(
        message.contains("no scanning owner") && message.contains("shared/sneaky.rs"),
        "expected unowned-file panic naming shared/sneaky.rs, got {message}"
    );
    let owned_hits = scan_tripwire_prefixed_sources(
        &sources,
        &[("crate-a/", manifest), ("shared/", manifest)],
        None,
    );
    assert!(
        owned_hits
            .get("shared/sneaky.rs")
            .is_some_and(|found| found.contains(&needle(&["Tcp", "Stream"]))),
        "once owned, shared/sneaky.rs must be scanned, got {owned_hits:?}"
    );
}

/// The shared literal visitor must inspect attribute token lists, `Verbatim`
/// token streams, ABI strings, and byte/C-string literals (both top-level and
/// inside macro bodies).
/// Failing-first: `census_scan_sees_literals_in_attributes_verbatim_abi_and_byte_c_strings`.
#[test]
fn census_scan_sees_literals_in_attributes_verbatim_abi_and_byte_c_strings() {
    let cases = [
        (
            "meta list positional",
            "#[custom_attr(\"wasi:sockets/tcp@0.2.0\")]\nfn f() {}\n",
            "wasi:sockets",
        ),
        (
            "meta list key-value",
            "#[bindgen(world = \"wasi:http/outgoing-handler@0.2.0\")]\nfn f() {}\n",
            "wasi:http",
        ),
        (
            "cfg_attr link_name",
            "#[cfg_attr(unix, link_name = \"wasi:sockets/tcp@0.2.0\")]\nfn f() {}\n",
            "wasi:sockets",
        ),
        (
            "cfg_attr nested list",
            "#[cfg_attr(unix, custom_attr(\"wasi:http/outgoing-handler@0.2.0\"))]\nfn f() {}\n",
            "wasi:http",
        ),
        (
            "byte string",
            "const A: &[u8] = b\"wasi:sockets/tcp@0.2.0\";\n",
            "wasi:sockets",
        ),
        (
            "raw byte string",
            "const B: &[u8] = br#\"wasi:http/outgoing-handler@0.2.0\"#;\n",
            "wasi:http",
        ),
        (
            "escaped byte string",
            "const C: &[u8] = b\"wasi\\x3asockets/tcp@0.2.0\";\n",
            "wasi:sockets",
        ),
        (
            "c string",
            "const D: &core::ffi::CStr = c\"wasi:sockets/tcp@0.2.0\";\n",
            "wasi:sockets",
        ),
        (
            "raw c string",
            "const E: &core::ffi::CStr = cr#\"wasi:http/outgoing-handler@0.2.0\"#;\n",
            "wasi:http",
        ),
        (
            "macro byte string",
            "wrap!(b\"wasi:sockets/tcp@0.2.0\");\n",
            "wasi:sockets",
        ),
        (
            "macro c string",
            "wrap!(c\"wasi:http/outgoing-handler@0.2.0\");\n",
            "wasi:http",
        ),
        (
            "abi string",
            "extern \"wasi:sockets/tcp@0.2.0\" fn f() {}\n",
            "wasi:sockets",
        ),
        (
            "expr verbatim become",
            "fn f() { become \"wasi:sockets/tcp@0.2.0\"; }\n",
            "wasi:sockets",
        ),
        (
            "item verbatim macro2",
            "pub macro m() { \"wasi:http/outgoing-handler@0.2.0\" }\n",
            "wasi:http",
        ),
    ];
    // Confirm the `Verbatim` test inputs actually produce `syn::Expr::Verbatim`
    // and `syn::Item::Verbatim` so the test proves the verbatim visitor arms
    // rather than ordinary AST nodes.
    let parsed_become = syn::parse_file("fn f() { become \"wasi:sockets/tcp@0.2.0\"; }\n")
        .expect("become parses in syn");
    let syn::Item::Fn(item_fn) = &parsed_become.items[0] else {
        panic!("expected fn item");
    };
    let syn::Stmt::Expr(syn::Expr::Verbatim(_), _) = &item_fn.block.stmts[0] else {
        panic!("expected syn::Expr::Verbatim for become expression");
    };
    let parsed_macro2 = syn::parse_file("pub macro m() { \"wasi:http/outgoing-handler@0.2.0\" }\n")
        .expect("macro 2.0 parses in syn");
    assert!(
        matches!(&parsed_macro2.items[0], syn::Item::Verbatim(_)),
        "expected syn::Item::Verbatim for macro 2.0 item"
    );

    let needles = forbidden_source_needles();
    for (label, snippet, expected) in cases {
        let hits = source_hits(snippet, &needles);
        assert!(
            hits.iter().any(|hit| hit == expected),
            "{label} must report {expected}, got {hits:?} for {snippet:?}"
        );
    }
}

/// Documentation comments and `doc` attributes are not production literals and
/// must not trigger false positives, while production literals beside them
/// still trip the census.
/// Failing-first: `census_scan_ignores_doc_attributes_and_doc_comments`.
#[test]
fn census_scan_ignores_doc_attributes_and_doc_comments() {
    let needles = forbidden_source_needles();
    for (label, snippet) in [
        (
            "outer line doc",
            "/// Never allow wasi:sockets/tcp@0.2.0 here.\nfn ok() {}\n",
        ),
        (
            "inner line doc",
            "//! Module forbids wasi:http/outgoing-handler@0.2.0.\nfn ok() {}\n",
        ),
        (
            "block doc",
            "/** Block doc mentioning wasi:sockets/tcp@0.2.0 */\nfn ok() {}\n",
        ),
        (
            "explicit doc attr",
            "#[doc = \"wasi:sockets/tcp@0.2.0\"]\nfn ok() {}\n",
        ),
        (
            "doc alias attr",
            "#[doc(alias = \"wasi:http/outgoing-handler@0.2.0\")]\nfn ok() {}\n",
        ),
        (
            "cfg_attr doc",
            "#[cfg_attr(unix, doc = \"wasi:sockets/tcp@0.2.0\")]\nfn ok() {}\n",
        ),
        (
            "macro doc comment",
            "wrap! { /// wasi:sockets/tcp@0.2.0\n fn ok() {} }\n",
        ),
        (
            "macro doc attr",
            "wrap! { #[doc = \"wasi:http/outgoing-handler@0.2.0\"] fn ok() {} }\n",
        ),
    ] {
        let hits = source_hits(snippet, &needles);
        assert!(
            hits.is_empty(),
            "{label} must not trigger false positives, got {hits:?}"
        );
    }

    // Positive control: a doc comment must not mask a real production literal
    // right beside it, including inside the same `cfg_attr`.
    let mixed = concat!(
        "/// Doc comment mentioning wasi:sockets/tcp@0.2.0.\n",
        "#[cfg_attr(unix, doc = \"wasi:sockets/tcp@0.2.0\", custom_attr(\"wasi:http/outgoing-handler@0.2.0\"))]\n",
        "fn bad() { let _ = \"wasi:http/outgoing-handler@0.2.0\"; }\n",
    );
    let mixed_hits = source_hits(mixed, &needles);
    assert!(
        mixed_hits.iter().any(|hit| hit == "wasi:http"),
        "real production literal must still trip, got {mixed_hits:?}"
    );
    assert!(
        !mixed_hits.iter().any(|hit| hit == "wasi:sockets"),
        "doc comment next to production literal must stay excluded, got {mixed_hits:?}"
    );
    let cfg_attr_only = "#[cfg_attr(unix, doc = \"wasi:sockets/tcp@0.2.0\", custom_attr(\"wasi:http/outgoing-handler@0.2.0\"))]\nfn only_attr() {}\n";
    let cfg_attr_hits = source_hits(cfg_attr_only, &needles);
    assert!(
        cfg_attr_hits.iter().any(|hit| hit == "wasi:http"),
        "non-doc attr beside doc in cfg_attr must trip, got {cfg_attr_hits:?}"
    );
    assert!(
        !cfg_attr_hits.iter().any(|hit| hit == "wasi:sockets"),
        "doc arm inside cfg_attr must stay excluded, got {cfg_attr_hits:?}"
    );

    // Completeness negative control: a doc comment naming a test-only file does
    // not turn that file into a production reference.
    let dir = tempfile::tempdir().expect("tempdir");
    let src = dir.path().join("src");
    fs::create_dir_all(&src).expect("mkdir src");
    fs::write(
        src.join("lib.rs"),
        "/// See tests.rs for examples.\nmod seen;\n#[cfg(test)]\nmod tests;\n",
    )
    .expect("write lib.rs");
    fs::write(src.join("seen.rs"), "pub fn quiet() {}\n").expect("write seen.rs");
    fs::write(src.join("tests.rs"), planted_tcp_child()).expect("write tests.rs");
    let roots = vec![src.join("lib.rs")];
    let reached = production_sources_from(dir.path(), roots.clone());
    let declared = declared_sources_from(dir.path(), roots);
    assert_census_complete(dir.path(), &[src], &reached, &declared, &[]);
}

/// Root-owned crate scanning follows canonical paths outside a crate's folder
/// (both `#[path]` and Unix symlinks) with the compiling crate's Cargo rename
/// map, preserves isolation for unrelated crates, and fails closed when a
/// reached file has no scanning owner.
/// Failing-first: `census_crate_scan_covers_canonical_files_and_refuses_unowned`.
#[test]
fn census_crate_scan_covers_canonical_files_and_refuses_unowned() {
    let dir = tempfile::tempdir().expect("tempdir");
    let crate_a = dir.path().join("crate-a/src");
    let crate_b = dir.path().join("crate-b/src");
    let shared = dir.path().join("shared");
    fs::create_dir_all(&crate_a).expect("mkdir crate-a");
    fs::create_dir_all(&crate_b).expect("mkdir crate-b");
    fs::create_dir_all(&shared).expect("mkdir shared");

    let manifest_a = "[dependencies]\nhttp = { package = \"reqwest\", version = \"0.12\" }\n";
    let manifest_b = "[dependencies]\n";

    #[cfg(unix)]
    let lib_a = concat!(
        "#[path = \"../../shared/sneaky.rs\"]\nmod sneaky;\n",
        "#[path = \"../../crate-b/src/cross.rs\"]\nmod cross;\n",
        "mod linked;\n",
    );
    #[cfg(not(unix))]
    let lib_a = concat!(
        "#[path = \"../../shared/sneaky.rs\"]\nmod sneaky;\n",
        "#[path = \"../../crate-b/src/cross.rs\"]\nmod cross;\n",
    );
    fs::write(crate_a.join("lib.rs"), lib_a).expect("write crate-a/lib.rs");
    fs::write(
        shared.join("sneaky.rs"),
        "pub fn f() { let _ = http::Client::new(); }\n",
    )
    .expect("write shared/sneaky.rs");
    fs::write(
        crate_b.join("cross.rs"),
        "pub fn f() { let _ = http::Client::new(); }\n",
    )
    .expect("write crate-b/cross.rs");
    fs::write(crate_b.join("lib.rs"), "pub fn f() { http::ok(); }\n")
        .expect("write crate-b/lib.rs");
    #[cfg(unix)]
    {
        fs::write(
            shared.join("linked_target.rs"),
            "pub fn f() { let _ = http::Client::new(); }\n",
        )
        .expect("write shared/linked_target.rs");
        std::os::unix::fs::symlink("../../shared/linked_target.rs", crate_a.join("linked.rs"))
            .expect("symlink linked.rs");
    }

    let roots_a = vec![crate_a.join("lib.rs")];
    let roots_b = vec![crate_b.join("lib.rs")];
    let reached = production_sources_from_crates(dir.path(), &[roots_a.clone(), roots_b.clone()]);
    assert!(reached.contains_key("shared/sneaky.rs"), "{reached:?}");
    assert!(reached.contains_key("crate-b/src/cross.rs"), "{reached:?}");
    #[cfg(unix)]
    assert!(
        reached.contains_key("shared/linked_target.rs"),
        "{reached:?}"
    );

    let hits = scan_tripwire_crate_roots(
        dir.path(),
        &reached,
        &[(roots_a.clone(), manifest_a), (roots_b, manifest_b)],
        None,
    );
    let reqwest = needle(&["req", "west"]);
    assert!(
        hits.get("shared/sneaky.rs")
            .is_some_and(|found| found.contains(&reqwest)),
        "canonical file outside crate-a prefix must be scanned with crate-a renames, got {hits:?}"
    );
    assert!(
        hits.get("crate-b/src/cross.rs")
            .is_some_and(|found| found.contains(&reqwest)),
        "file under crate-b compiled by crate-a must be scanned with crate-a renames, got {hits:?}"
    );
    #[cfg(unix)]
    assert!(
        hits.get("shared/linked_target.rs")
            .is_some_and(|found| found.contains(&reqwest)),
        "symlink target outside crate-a prefix must be scanned with crate-a renames, got {hits:?}"
    );
    assert!(
        !hits.contains_key("crate-b/src/lib.rs"),
        "crate-b must not inherit crate-a's Cargo renames, got {hits:?}"
    );

    // Omitting crate-b from scanning owners must fail closed.
    let failed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        scan_tripwire_crate_roots(dir.path(), &reached, &[(roots_a, manifest_a)], None)
    }));
    let message = panic_message(
        failed.expect_err("omitting a crate owner for reached crate-b/src/lib.rs must panic"),
    );
    assert!(
        message.contains("no scanning owner") && message.contains("crate-b/src/lib.rs"),
        "expected unowned-file panic naming crate-b/src/lib.rs, got {message}"
    );
}

/// Qualified aliases (`use std as s; s::include!`), `extern crate` aliases,
/// prelude aliases, cross-file re-exports, glob re-exports, and macro-wrapped
/// includes must all share crate-wide fixed-point binding resolution.
/// Failing-first: `production_sources_from_follows_qualified_and_reexported_include_aliases`.
#[test]
fn production_sources_from_follows_qualified_and_reexported_include_aliases() {
    type IncludeAliasCase<'a> = (&'a str, &'a str, &'a [(&'a str, &'a str)]);
    let tcp = planted_tcp_child();
    let cases: &[IncludeAliasCase<'_>] = &[
        (
            "qualified std alias",
            "use std as s;\ns::include!(\"hidden.rs\");\n#[cfg(test)]\nmod hidden;\n",
            &[("hidden.rs", tcp)],
        ),
        (
            "extern crate core alias",
            "extern crate core as c;\nc::include!(\"hidden.rs\");\n#[cfg(test)]\nmod hidden;\n",
            &[("hidden.rs", tcp)],
        ),
        (
            "chained qualified std alias",
            "use std as s;\nuse s::include as pull;\npull!(\"hidden.rs\");\n#[cfg(test)]\nmod hidden;\n",
            &[("hidden.rs", tcp)],
        ),
        (
            "prelude module alias",
            "use std::prelude::v1 as p;\np::include!(\"hidden.rs\");\n#[cfg(test)]\nmod hidden;\n",
            &[("hidden.rs", tcp)],
        ),
        (
            "cross-file re-exported include",
            "mod a;\na::pull!(\"hidden.rs\");\n#[cfg(test)]\nmod hidden;\n",
            &[
                ("a.rs", "pub use std::include as pull;\n"),
                ("hidden.rs", tcp),
            ],
        ),
        (
            "cross-file re-exported std alias",
            "mod a;\ncrate::a::s::include!(\"hidden.rs\");\n#[cfg(test)]\nmod hidden;\n",
            &[("a.rs", "pub use std as s;\n"), ("hidden.rs", tcp)],
        ),
        (
            "cross-file chained re-export",
            "mod a;\nmod b;\nb::grab!(\"hidden.rs\");\n#[cfg(test)]\nmod hidden;\n",
            &[
                ("a.rs", "pub use std::include as pull;\n"),
                ("b.rs", "pub use crate::a::pull as grab;\n"),
                ("hidden.rs", tcp),
            ],
        ),
        (
            "cross-file glob re-export",
            "mod a;\na::include!(\"hidden.rs\");\n#[cfg(test)]\nmod hidden;\n",
            &[("a.rs", "pub use std::*;\n"), ("hidden.rs", tcp)],
        ),
        (
            "qualified include inside macro invocation",
            "mod a;\nwrap! { a::pull!(\"hidden.rs\"); }\n#[cfg(test)]\nmod hidden;\n",
            &[
                ("a.rs", "pub use std::include as pull;\n"),
                ("hidden.rs", tcp),
            ],
        ),
    ];

    for (label, lib, files) in cases {
        let dir = tempfile::tempdir().expect("tempdir");
        let src = dir.path().join("src");
        fs::create_dir_all(&src).expect("mkdir src");
        fs::write(src.join("lib.rs"), lib).expect("write lib.rs");
        for (name, body) in *files {
            fs::write(src.join(name), body).expect("write child");
        }
        let roots = vec![src.join("lib.rs")];
        let reached = production_sources_from(dir.path(), roots.clone());
        assert!(
            reached.contains_key("src/hidden.rs"),
            "{label}: hidden.rs must be reached, got {:?}",
            reached.keys().collect::<Vec<_>>()
        );
        let hits = scan_production_sources(&reached, &forbidden_source_needles());
        assert!(
            hits.get("src/hidden.rs")
                .is_some_and(|found| found.contains(&needle(&["Tcp", "Stream"]))),
            "{label}: hidden.rs must be scanned for TcpStream, got {hits:?}"
        );
        let declared = declared_sources_from(dir.path(), roots);
        assert_census_complete(dir.path(), &[src], &reached, &declared, &[]);
    }

    // A computed include via a cross-file re-export must fail closed even when
    // a `#[cfg(test)] mod hidden;` also exists, so completeness cannot classify
    // `hidden.rs` as test-only.
    let dir = tempfile::tempdir().expect("tempdir");
    let src = dir.path().join("src");
    fs::create_dir_all(&src).expect("mkdir src");
    fs::write(
        src.join("lib.rs"),
        "mod a;\na::pull!(concat!(\"hid\", \"den.rs\"));\n#[cfg(test)]\nmod hidden;\n",
    )
    .expect("write lib.rs");
    fs::write(src.join("a.rs"), "pub use std::include as pull;\n").expect("write a.rs");
    fs::write(src.join("hidden.rs"), tcp).expect("write hidden.rs");
    let failed = std::panic::catch_unwind(|| {
        let _ = production_sources_from(dir.path(), vec![src.join("lib.rs")]);
    });
    let _ = expect_panic_with(
        failed,
        &["unresolved include"],
        "cross-file aliased computed include must panic",
    );

    // A `macro_rules!` body naming a cross-file re-exported include alias must
    // also fail closed.
    let dir2 = tempfile::tempdir().expect("tempdir");
    let src2 = dir2.path().join("src");
    fs::create_dir_all(&src2).expect("mkdir src");
    fs::write(
        src2.join("lib.rs"),
        "mod a;\nmacro_rules! m { () => { a::pull!(\"hidden.rs\"); }; }\n",
    )
    .expect("write lib.rs");
    fs::write(src2.join("a.rs"), "pub use std::include as pull;\n").expect("write a.rs");
    fs::write(src2.join("hidden.rs"), tcp).expect("write hidden.rs");
    let failed_mac = std::panic::catch_unwind(|| {
        let _ = production_sources_from(dir2.path(), vec![src2.join("lib.rs")]);
    });
    let _ = expect_panic_with(
        failed_mac,
        &["unparsed module declaration"],
        "macro_rules! naming cross-file include alias must panic",
    );
}

/// Grouped imports with leading `::` parse as `syn::Item::Verbatim`, and
/// `become` / macro 2.0 parse as `Expr::Verbatim` / `Item::Verbatim`. The
/// binding, include, and path visitors must inspect those token streams rather
/// than skipping them.
/// Failing-first: `census_handles_verbatim_grouped_absolute_imports_and_paths`.
#[test]
fn census_handles_verbatim_grouped_absolute_imports_and_paths() {
    // Prove the inputs actually hit `syn::Item::Verbatim` and `syn::Expr::Verbatim`.
    let parsed_use = syn::parse_file("use {::tokio::net as n};\n").expect("grouped :: use parses");
    assert!(
        matches!(&parsed_use.items[0], syn::Item::Verbatim(_)),
        "expected syn::Item::Verbatim for grouped absolute use"
    );
    let parsed_become = syn::parse_file("fn f() { become tokio::net::lookup_host(\"x\"); }\n")
        .expect("become parses");
    let syn::Item::Fn(item_fn) = &parsed_become.items[0] else {
        panic!("expected fn item");
    };
    assert!(
        matches!(
            &item_fn.block.stmts[0],
            syn::Stmt::Expr(syn::Expr::Verbatim(_), _)
        ),
        "expected syn::Expr::Verbatim for become"
    );

    let needles = forbidden_source_needles();
    let tcp = needle(&["tokio", "::", "net", "::", "Tcp"]);
    let lookup = needle(&["tokio", "::", "net", "::", "lookup_host"]);
    let std_net = needle(&["std", "::", "net"]);
    let socket = needle(&["Tcp", "Socket"]);

    let cases = [
        (
            "grouped absolute alias",
            format!("use {{::tokio::net as n}};\nfn f() {{ let _ = n::{socket}::new_v4(); }}\n"),
            &tcp,
        ),
        (
            "pub grouped nested absolute alias",
            "pub use {::tokio::{net as n, sync::Mutex}};\nfn f() { let _ = n::lookup_host(\"x\"); }\n"
                .to_string(),
            &lookup,
        ),
        (
            "grouped absolute glob",
            format!("use {{::tokio::net::*}};\nfn f() {{ let _ = {socket}::new_v4(); }}\n"),
            &tcp,
        ),
        (
            "grouped absolute direct item",
            "use {::std::net::TcpStream};\n".to_string(),
            &std_net,
        ),
        (
            "expr verbatim path",
            "fn f() { become tokio::net::lookup_host(\"x\"); }\n".to_string(),
            &lookup,
        ),
        (
            "item verbatim macro2 path",
            "pub macro m() { tokio::net::lookup_host(\"x\") }\n".to_string(),
            &lookup,
        ),
        (
            "expr verbatim with grouped absolute use",
            format!("fn f() {{ become {{ use {{::tokio::net as n}}; n::{socket}::new_v4() }}; }}\n"),
            &tcp,
        ),
    ];
    for (label, snippet, expected) in &cases {
        let hits = source_hits(snippet, &needles);
        assert!(
            hits.contains(expected),
            "{label}: {expected} must trip on {snippet:?}, got {hits:?}"
        );
    }

    // Grouped absolute import of `include` must also feed include resolution.
    let hits = plant_and_scan(
        "use {::std::include as pull};\npull!(\"hidden.rs\");\n#[cfg(test)]\nmod hidden;\n",
        &[("hidden.rs", planted_tcp_child())],
    );
    assert!(
        hits.get("hidden.rs")
            .is_some_and(|found| found.contains(&needle(&["Tcp", "Stream"]))),
        "grouped absolute include alias must follow hidden.rs, got {hits:?}"
    );

    // Ordinary non-networking grouped absolute import stays allowed.
    let benign =
        "use {::tokio::net as n};\nfn f() { let _ = n::UnixStream::connect(\"/tmp/x\"); }\n";
    let benign_hits = source_hits(benign, &needles);
    assert!(
        benign_hits.is_empty(),
        "benign grouped absolute import must stay allowed, got {benign_hits:?}"
    );

    // Unparseable grouped absolute use inside a macro fails closed.
    let bad = std::panic::catch_unwind(|| {
        let _ = source_hits(
            "macro_rules! m { () => { use {::$crate::net as n}; }; }\n",
            &needles,
        );
    });
    let _ = expect_panic_with(
        bad,
        &["unparsed use tree"],
        "invalid grouped absolute use must fail closed",
    );
}

/// Test-only generic parameters and test-only `syn::*::Verbatim` items (such as
/// grouped absolute imports, macro 2.0 items, and `become` expressions) must
/// not trigger false positives in the production census, while adjacent
/// production code and non-test-only forms must still trip.
/// Failing-first: `census_excludes_test_only_generics_and_verbatim_items`.
#[test]
fn census_excludes_test_only_generics_and_verbatim_items() {
    let needles = forbidden_source_needles();
    let tcp = needle(&["Tcp", "Stream"]);
    let lookup = needle(&["tokio", "::", "net", "::", "lookup_host"]);

    let test_only_cases = [
        (
            "cfg(test) type generic default",
            "struct S<#[cfg(test)] T = std::net::TcpStream, U = ()>(U);\n",
        ),
        (
            "cfg(test) comma-less last generic param",
            "struct S<U, #[cfg(test)] T = std::net::TcpStream>(U);\n",
        ),
        (
            "cfg(test) fn generic bound",
            "fn f<#[cfg(test)] T: From<std::net::TcpStream>, U>(u: U) -> U { u }\n",
        ),
        (
            "cfg(test) const generic expression",
            "struct C<#[cfg(test)] const N: usize = { let _ = std::net::TcpStream::connect(\"127.0.0.1:1\"); 1 }, const M: usize = 2>;\n",
        ),
        (
            "cfg(test) grouped absolute alias beside local module",
            concat!(
                "#[cfg(test)]\n",
                "use {::tokio::net as n};\n",
                "mod n { pub fn lookup_host(_: &str) {} }\n",
                "fn prod() { n::lookup_host(\"local\"); }\n",
            ),
        ),
        (
            "cfg(test) grouped absolute direct import",
            "#[cfg(test)]\nuse {::std::net::TcpStream};\nfn prod() {}\n",
        ),
        (
            "cfg(test) macro 2.0 verbatim item",
            "#[cfg(test)]\npub macro m() { std::net::TcpStream::connect(\"127.0.0.1:1\") }\nfn prod() {}\n",
        ),
        (
            "cfg(test) become verbatim expression",
            "fn prod() { #[cfg(test)] become tokio::net::lookup_host(\"x\"); }\n",
        ),
    ];
    for (label, snippet) in test_only_cases {
        let hits = source_hits(snippet, &needles);
        assert!(
            hits.is_empty(),
            "{label} must not trigger production census hits, got {hits:?}"
        );
    }

    // Adjacent production code must still trip after test-only generic params
    // or verbatim items are stripped.
    let adjacent_cases = [
        (
            "production TcpStream after cfg(test) generic param",
            "struct S<#[cfg(test)] T = u8, U = ()>(U);\nfn prod() { let _ = std::net::TcpStream::connect(\"127.0.0.1:1\"); }\n",
            &tcp,
        ),
        (
            "production TcpStream after cfg(test) grouped absolute use",
            "#[cfg(test)]\nuse {::tokio::net as n};\nfn prod() { let _ = std::net::TcpStream::connect(\"127.0.0.1:1\"); }\n",
            &tcp,
        ),
        (
            "cfg(not(test)) generic param stays in production",
            "struct S<#[cfg(not(test))] T = std::net::TcpStream>;\n",
            &tcp,
        ),
        (
            "cfg(not(test)) grouped absolute alias stays in production",
            "#[cfg(not(test))]\nuse {::tokio::net as n};\nfn prod() { let _ = n::lookup_host(\"x\"); }\n",
            &lookup,
        ),
    ];
    for (label, snippet, expected) in adjacent_cases {
        let hits = source_hits(snippet, &needles);
        assert!(
            hits.contains(expected),
            "{label} must still trip {expected}, got {hits:?}"
        );
    }

    // A `#[cfg(test)]` grouped absolute include alias — and an include alias
    // declared inside a test-only module — must not rewrite an unrelated
    // production macro with the same name in either the production walk or the
    // declared completeness walk, while still following includes inside
    // `#[cfg(test)]` code.
    let dir = tempfile::tempdir().expect("tempdir");
    let src = dir.path().join("src");
    fs::create_dir_all(&src).expect("mkdir src");
    fs::write(
        src.join("lib.rs"),
        concat!(
            "#[cfg(test)]\n",
            "use {::std::include as pull};\n",
            "#[cfg(test)]\n",
            "pull!(\"test_fixture.rs\");\n",
            "#[cfg(test)]\n",
            "mod tests;\n",
            "macro_rules! pull { ($x:expr) => { $x }; }\n",
            "macro_rules! wrap_pull { () => { pull!(\"not_a_file\") }; }\n",
            "macro_rules! grab { ($x:expr) => { $x }; }\n",
            "pub fn ok() -> (&'static str, &'static str, &'static str) {\n",
            "    (pull!(concat!(\"not\", \"_a_file\")), wrap_pull!(), grab!(concat!(\"not\", \"_a_file\")))\n",
            "}\n",
        ),
    )
    .expect("write lib.rs");
    fs::write(src.join("test_fixture.rs"), planted_tcp_child()).expect("write test_fixture.rs");
    fs::write(
        src.join("tests.rs"),
        "use std::include as grab;\ngrab!(\"test_helper.rs\");\n",
    )
    .expect("write tests.rs");
    fs::write(src.join("test_helper.rs"), planted_tcp_child()).expect("write test_helper.rs");
    let roots = vec![src.join("lib.rs")];
    let reached = production_sources_from(dir.path(), roots.clone());
    assert!(reached.contains_key("src/lib.rs"), "{reached:?}");
    assert!(
        !reached.contains_key("src/test_fixture.rs")
            && !reached.contains_key("src/tests.rs")
            && !reached.contains_key("src/test_helper.rs"),
        "test-only files must stay out of production walk, got {reached:?}"
    );
    let declared = declared_sources_from(dir.path(), roots);
    assert!(
        declared.contains_key("src/lib.rs")
            && declared.contains_key("src/test_fixture.rs")
            && declared.contains_key("src/tests.rs")
            && declared.contains_key("src/test_helper.rs"),
        "declared walk must follow test-only aliased includes without misreading production macros, got {:?}",
        declared.keys().collect::<Vec<_>>()
    );
    let prod_hits = scan_production_sources(&reached, &needles);
    assert!(
        prod_hits.is_empty(),
        "test-only TcpStream fixtures must not trip production scan, got {prod_hits:?}"
    );
    assert_census_complete(dir.path(), &[src], &reached, &declared, &[]);
}

/// Include-alias resolution must stay inside each compiling crate: an include
/// alias declared in crate A must not reinterpret an unrelated macro with the
/// same name in crate B, while each crate still follows its own include aliases.
/// Failing-first: `census_keeps_include_aliases_isolated_per_crate`.
#[test]
fn census_keeps_include_aliases_isolated_per_crate() {
    let dir = tempfile::tempdir().expect("tempdir");
    let crate_a = dir.path().join("crate-a");
    let crate_b = dir.path().join("crate-b");
    fs::create_dir_all(crate_a.join("src")).expect("mkdir crate-a/src");
    fs::create_dir_all(crate_b.join("src")).expect("mkdir crate-b/src");

    let manifest_a = "[package]\nname = \"crate-a\"\nversion = \"0.0.0\"\nedition = \"2021\"\n";
    let manifest_b = "[package]\nname = \"crate-b\"\nversion = \"0.0.0\"\nedition = \"2021\"\n";
    fs::write(crate_a.join("Cargo.toml"), manifest_a).expect("write crate-a/Cargo.toml");
    fs::write(crate_b.join("Cargo.toml"), manifest_b).expect("write crate-b/Cargo.toml");

    fs::write(
        crate_a.join("src/lib.rs"),
        concat!(
            "pub use std::include as pull;\n",
            "pull!(\"a_hidden.rs\");\n",
            "#[cfg(test)]\n",
            "mod a_hidden;\n",
        ),
    )
    .expect("write crate-a/src/lib.rs");
    fs::write(crate_a.join("src/a_hidden.rs"), planted_tcp_child())
        .expect("write crate-a/src/a_hidden.rs");

    fs::write(
        crate_b.join("src/lib.rs"),
        concat!(
            "macro_rules! pull { ($x:expr) => { $x }; }\n",
            "macro_rules! wrap_pull { () => { pull!(\"not_a_file\") }; }\n",
            "pub fn ok() -> &'static str {\n",
            "    let _ = pull!(concat!(\"not\", \"_a_file\"));\n",
            "    let _ = pull!(\"missing_file.rs\");\n",
            "    let _ = pull!(\"test_only.rs\");\n",
            "    wrap_pull!()\n",
            "}\n",
            "use core::include as grab;\n",
            "grab!(\"b_hidden.rs\");\n",
            "#[cfg(test)]\n",
            "mod test_only;\n",
            "#[cfg(test)]\n",
            "mod pure_test;\n",
            "#[cfg(test)]\n",
            "mod b_hidden;\n",
        ),
    )
    .expect("write crate-b/src/lib.rs");
    fs::write(crate_b.join("src/test_only.rs"), planted_tcp_child())
        .expect("write crate-b/src/test_only.rs");
    fs::write(crate_b.join("src/pure_test.rs"), planted_tcp_child())
        .expect("write crate-b/src/pure_test.rs");
    fs::write(crate_b.join("src/b_hidden.rs"), planted_tcp_child())
        .expect("write crate-b/src/b_hidden.rs");

    let roots_a = vec![crate_a.join("src/lib.rs")];
    let roots_b = vec![crate_b.join("src/lib.rs")];
    let crate_roots = vec![roots_a.clone(), roots_b.clone()];

    let reached = production_sources_from_crates(dir.path(), &crate_roots);
    assert!(
        reached.contains_key("crate-a/src/a_hidden.rs"),
        "crate-a's own include alias must reach a_hidden.rs, got {:?}",
        reached.keys().collect::<Vec<_>>()
    );
    assert!(
        reached.contains_key("crate-b/src/b_hidden.rs"),
        "crate-b's own include alias must reach b_hidden.rs, got {:?}",
        reached.keys().collect::<Vec<_>>()
    );
    assert!(
        !reached.contains_key("crate-b/src/test_only.rs")
            && !reached.contains_key("crate-b/src/pure_test.rs"),
        "crate-a's include alias must not pull crate-b's test-only files into production, got {:?}",
        reached.keys().collect::<Vec<_>>()
    );

    let declared = declared_sources_from_crates(dir.path(), &crate_roots);
    assert!(
        declared.contains_key("crate-b/src/test_only.rs")
            && declared.contains_key("crate-b/src/pure_test.rs"),
        "declared walk must still find crate-b's test-only files without misreading pull!"
    );

    let hits = scan_tripwire_crate_roots(
        dir.path(),
        &reached,
        &[(roots_a.clone(), manifest_a), (roots_b.clone(), manifest_b)],
        None,
    );
    let tcp = needle(&["Tcp", "Stream"]);
    assert!(
        hits.get("crate-a/src/a_hidden.rs")
            .is_some_and(|found| found.contains(&tcp)),
        "crate-a/src/a_hidden.rs must report TcpStream, got {hits:?}"
    );
    assert!(
        hits.get("crate-b/src/b_hidden.rs")
            .is_some_and(|found| found.contains(&tcp)),
        "crate-b/src/b_hidden.rs must report TcpStream, got {hits:?}"
    );
    assert!(
        !hits.contains_key("crate-b/src/lib.rs")
            && !hits.contains_key("crate-b/src/test_only.rs")
            && !hits.contains_key("crate-b/src/pure_test.rs"),
        "crate-b's unrelated pull! macro must not trigger false positives, got {hits:?}"
    );

    // Exercise the full completeness check across both crates:
    // - `crate-b/src/test_only.rs` is named by a production string literal in
    //   `pull!("test_only.rs")`, so completeness must report it unreached
    //   unless explicitly pinned;
    // - `a_hidden.rs` and `b_hidden.rs` are reached in production, and
    //   `pure_test.rs` is accounted for as test-only with no pin.
    let mut trees = crate_completeness_trees(&crate_a);
    trees.extend(crate_completeness_trees(&crate_b));
    let unpinned = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        assert_census_complete(dir.path(), &trees, &reached, &declared, &[]);
    }));
    let unpinned_msg = expect_panic_with(
        unpinned,
        &["unreached source file crate-b/src/test_only.rs"],
        "production string literal naming test_only.rs must require a pin in completeness",
    );
    assert!(
        !unpinned_msg.contains("a_hidden.rs")
            && !unpinned_msg.contains("b_hidden.rs")
            && !unpinned_msg.contains("pure_test.rs"),
        "only crate-b/src/test_only.rs should require a pin, got {unpinned_msg}"
    );
    assert_census_complete(
        dir.path(),
        &trees,
        &reached,
        &declared,
        &[(
            "crate-b/src/test_only.rs",
            "named by ordinary production macro argument, not an include",
        )],
    );

    // Passing roots from two distinct Cargo crates to the single-crate walker
    // must fail closed instead of silently sharing include aliases.
    let mut mixed = roots_a;
    mixed.extend(roots_b);
    let failed_prod = std::panic::catch_unwind(|| {
        let _ = production_sources_from(dir.path(), mixed.clone());
    });
    let _ = expect_panic_with(
        failed_prod,
        &["multiple crates"],
        "single-crate production walk must reject roots from multiple crates",
    );
    let failed_decl = std::panic::catch_unwind(|| {
        let _ = declared_sources_from(dir.path(), mixed);
    });
    let _ = expect_panic_with(
        failed_decl,
        &["multiple crates"],
        "single-crate declared walk must reject roots from multiple crates",
    );
}

/// Include and networking alias resolution must stay separate for each Rust
/// compilation target (library, `src/main.rs`, `src/bin/*`, explicit `[[bin]]`)
/// even within the same Cargo package, while Cargo dependency renames from the
/// package manifest still apply to every target in that package.
/// Failing-first: `census_keeps_aliases_isolated_across_same_package_targets`.
#[test]
fn census_keeps_aliases_isolated_across_same_package_targets() {
    // Live start-census root groups must keep each library and binary target
    // in its own walker group.
    let live_crates = crates_dir();
    let live_start_groups = start_census_crate_roots(&live_crates);
    for (lib, bin) in [
        ("elastos-server/src/lib.rs", "elastos-server/src/main.rs"),
        (
            "elastos-vz/src/lib.rs",
            "elastos-vz/src/bin/browser-vz-engine-supervisor.rs",
        ),
    ] {
        let lib_path = live_crates.join(lib);
        let bin_path = live_crates.join(bin);
        assert!(
            live_start_groups
                .iter()
                .any(|group| group == std::slice::from_ref(&lib_path)),
            "{lib} must be walked in its own target group, got {live_start_groups:?}"
        );
        assert!(
            live_start_groups
                .iter()
                .any(|group| group == std::slice::from_ref(&bin_path)),
            "{bin} must be walked in its own target group, got {live_start_groups:?}"
        );
    }

    let live_tripwire_specs = tripwire_crate_specs(&live_crates);
    for (manifest, roots) in &live_tripwire_specs {
        if *manifest != "elastos-server/Cargo.toml" {
            assert_eq!(
                roots.len(),
                1,
                "tripwire target spec for {manifest} must isolate each target root, got {roots:?}"
            );
        }
    }

    let dir = tempfile::tempdir().expect("tempdir");
    let pkg = dir.path().join("pkg-one");
    fs::create_dir_all(pkg.join("src/bin")).expect("mkdir src/bin");
    fs::create_dir_all(pkg.join("tools")).expect("mkdir tools");
    let manifest = concat!(
        "[package]\n",
        "name = \"pkg-one\"\n",
        "version = \"0.0.0\"\n",
        "edition = \"2021\"\n\n",
        "[[bin]]\n",
        "name = \"tool\"\n",
        "path = \"tools/tool.rs\"\n\n",
        "[dependencies]\n",
        "http = { package = \"reqwest\", version = \"0.12\" }\n",
    );
    fs::write(pkg.join("Cargo.toml"), manifest).expect("write Cargo.toml");

    fs::write(
        pkg.join("src/lib.rs"),
        concat!(
            "pub use std::include as pull;\n",
            "pull!(\"lib_hidden.rs\");\n",
            "pub use tokio::net as n;\n",
            "pub mod part_a;\n",
            "pub mod part_b;\n",
            "#[cfg(test)]\n",
            "mod lib_hidden;\n",
        ),
    )
    .expect("write src/lib.rs");
    fs::write(pkg.join("src/lib_hidden.rs"), planted_tcp_child()).expect("write lib_hidden.rs");
    fs::write(pkg.join("src/part_a.rs"), "pub fn a() {}\n").expect("write part_a.rs");
    fs::write(pkg.join("src/part_b.rs"), "pub fn b() {}\n").expect("write part_b.rs");

    fs::write(
        pkg.join("src/main.rs"),
        concat!(
            "macro_rules! pull { ($x:expr) => { $x }; }\n",
            "macro_rules! wrap_pull { () => { pull!(\"not_a_file\") }; }\n",
            "mod n { pub fn lookup_host(_: &str) {} }\n",
            "fn main() {\n",
            "    let _ = pull!(concat!(\"not\", \"_a_file\"));\n",
            "    let _ = pull!(\"missing_file.rs\");\n",
            "    let _ = pull!(\"main_test_only.rs\");\n",
            "    let _ = wrap_pull!();\n",
            "    n::lookup_host(\"local\");\n",
            "}\n",
            "use core::include as grab;\n",
            "grab!(\"main_hidden.rs\");\n",
            "#[cfg(test)]\n",
            "mod main_test_only;\n",
            "#[cfg(test)]\n",
            "mod main_hidden;\n",
        ),
    )
    .expect("write src/main.rs");
    fs::write(pkg.join("src/main_test_only.rs"), planted_tcp_child())
        .expect("write main_test_only.rs");
    fs::write(pkg.join("src/main_hidden.rs"), planted_tcp_child()).expect("write main_hidden.rs");

    fs::write(
        pkg.join("src/bin/sidecar.rs"),
        concat!(
            "macro_rules! pull { ($x:expr) => { $x }; }\n",
            "fn main() {\n",
            "    let _ = pull!(concat!(\"side\", \"car\"));\n",
            "    let _ = http::Client::new();\n",
            "}\n",
        ),
    )
    .expect("write src/bin/sidecar.rs");

    fs::write(
        pkg.join("tools/tool.rs"),
        concat!(
            "macro_rules! pull { ($x:expr) => { $x }; }\n",
            "fn main() {\n",
            "    let _ = pull!(\"not_a_file\");\n",
            "}\n",
        ),
    )
    .expect("write tools/tool.rs");

    let target_roots = crate_target_roots(&pkg);
    assert_eq!(
        target_roots.len(),
        4,
        "expected lib + 3 bin targets: {target_roots:?}"
    );

    let reached = production_sources_from_crates(dir.path(), &target_roots);
    assert!(
        reached.contains_key("pkg-one/src/lib_hidden.rs"),
        "{reached:?}"
    );
    assert!(
        reached.contains_key("pkg-one/src/main_hidden.rs"),
        "{reached:?}"
    );
    assert!(
        !reached.contains_key("pkg-one/src/main_test_only.rs"),
        "lib include alias must not pull main.rs's test-only file into production: {:?}",
        reached.keys().collect::<Vec<_>>()
    );

    let declared = declared_sources_from_crates(dir.path(), &target_roots);
    assert!(declared.contains_key("pkg-one/src/main_test_only.rs"));

    let scan_specs: Vec<(Vec<PathBuf>, &str)> = target_roots
        .iter()
        .map(|roots| (roots.clone(), manifest))
        .collect();
    let hits = scan_tripwire_crate_roots(dir.path(), &reached, &scan_specs, None);
    let tcp = needle(&["Tcp", "Stream"]);
    let reqwest = needle(&["req", "west"]);
    assert!(
        hits.get("pkg-one/src/lib_hidden.rs")
            .is_some_and(|found| found.contains(&tcp)),
        "lib_hidden.rs must report TcpStream, got {hits:?}"
    );
    assert!(
        hits.get("pkg-one/src/main_hidden.rs")
            .is_some_and(|found| found.contains(&tcp)),
        "main_hidden.rs must report TcpStream, got {hits:?}"
    );
    assert!(
        hits.get("pkg-one/src/bin/sidecar.rs")
            .is_some_and(|found| found.contains(&reqwest)),
        "package Cargo rename must still apply to binary target sidecar.rs, got {hits:?}"
    );
    assert!(
        !hits.contains_key("pkg-one/src/main.rs")
            && !hits.contains_key("pkg-one/tools/tool.rs")
            && !hits.contains_key("pkg-one/src/main_test_only.rs"),
        "lib aliases must not leak into sibling binary targets, got {hits:?}"
    );

    let trees = crate_completeness_trees(&pkg);
    assert_census_complete(
        dir.path(),
        &trees,
        &reached,
        &declared,
        &[(
            "pkg-one/src/main_test_only.rs",
            "named by ordinary production macro argument in main.rs, not an include",
        )],
    );

    // Passing multiple targets from the SAME Cargo package into the
    // single-target walker must fail closed instead of sharing aliases.
    for (label, mixed) in [
        (
            "lib + main",
            vec![pkg.join("src/lib.rs"), pkg.join("src/main.rs")],
        ),
        (
            "lib + src/bin",
            vec![pkg.join("src/lib.rs"), pkg.join("src/bin/sidecar.rs")],
        ),
        (
            "lib + explicit [[bin]]",
            vec![pkg.join("src/lib.rs"), pkg.join("tools/tool.rs")],
        ),
        (
            "src/bin + explicit [[bin]]",
            vec![pkg.join("src/bin/sidecar.rs"), pkg.join("tools/tool.rs")],
        ),
    ] {
        let failed_prod = std::panic::catch_unwind(|| {
            let _ = production_sources_from(dir.path(), mixed.clone());
        });
        let _ = expect_panic_with(
            failed_prod,
            &["multiple crates"],
            &format!("{label}: single-target production walk must reject multiple targets"),
        );
        let failed_decl = std::panic::catch_unwind(|| {
            let _ = declared_sources_from(dir.path(), mixed);
        });
        let _ = expect_panic_with(
            failed_decl,
            &["multiple crates"],
            &format!("{label}: single-target declared walk must reject multiple targets"),
        );
    }

    // Positive control: multiple non-target submodule roots of the same target
    // (the shape used for elastos-server's three Bus modules) remain allowed.
    let partial = production_sources_from(
        dir.path(),
        vec![pkg.join("src/part_a.rs"), pkg.join("src/part_b.rs")],
    );
    assert!(partial.contains_key("pkg-one/src/part_a.rs"));
    assert!(partial.contains_key("pkg-one/src/part_b.rs"));
}

/// Rust production-source scanning must match `syn`-parsed identifiers and
/// paths structurally rather than running substring matches over lexed text,
/// so unrelated identifiers that contain a forbidden crate or primitive name
/// as a substring stay allowed while genuine primitives still trip.
/// Failing-first: `census_scan_matches_rust_identifiers_structurally_without_substrings`.
#[test]
fn census_scan_matches_rust_identifiers_structurally_without_substrings() {
    let needles = forbidden_source_needles();

    // Unrelated identifiers whose spelling contains a forbidden needle as a
    // substring must not produce false positives.
    for (label, snippet) in [
        ("noq substring", "fn noqueue_policy() { let noq_note = 1; }\n"),
        ("iroh substring", "struct Viroh; fn mirohost_status() {}\n"),
        (
            "TcpStream substring",
            "struct MyTcpStreamNote; fn fake_TcpListener() {}\n",
        ),
        (
            "std::net prefix substring",
            "mod my_std { pub mod net { pub fn ok() {} } }\nfn f() { my_std::net::ok(); }\n",
        ),
        (
            "libc::socket prefix/suffix substring",
            "mod my_libc { pub fn socket_helper() {} }\nfn f() { my_libc::socket_helper(); let _ = libc::socketpair; }\n",
        ),
        (
            "reqwest substring",
            "fn my_unreqwested_note() { let not_reqwest = 1; }\n",
        ),
        (
            "sockaddr_in and getaddrinfo substrings",
            "fn sockaddr_in_notes() { let getaddrinfo_doc = 1; }\n",
        ),
        (
            "crate-name substrings",
            "fn axum_server_notes() { let tokio_tungstenite_notes = 1; let iroh_relay_doc = 1; let iroh_gossip_doc = 1; }\n",
        ),
        (
            "comments and non-wasi strings",
            "// noq::connect()\nconst S: &str = \"std::net::TcpStream\";\nfn ok() {}\n",
        ),
    ] {
        let hits = source_hits(snippet, &needles);
        assert!(
            hits.is_empty(),
            "{label} must not trigger false positives, got {hits:?} for {snippet:?}"
        );
    }

    // Positive controls: real forbidden paths, families, raw idents, macro
    // bodies, and attribute token lists must still trip.
    for (label, snippet, expected) in [
        (
            "noq crate path",
            "fn f() { let _ = noq::connect(); }\n",
            needle(&["no", "q"]),
        ),
        (
            "raw ident noq",
            "fn f() { let _ = r#noq::connect(); }\n",
            needle(&["no", "q"]),
        ),
        (
            "macro body noq",
            "wrap! { noq::connect() }\n",
            needle(&["no", "q"]),
        ),
        (
            "attribute token list path",
            "#[custom_attr(std::net::TcpStream)]\nfn f() {}\n",
            needle(&["std", "::", "net"]),
        ),
        (
            "SocketAddrV4 family",
            "fn f(a: SocketAddrV4) { let _ = a; }\n",
            needle(&["Socket", "Addr"]),
        ),
        (
            "SocketAddrV6 family",
            "fn f(a: SocketAddrV6) { let _ = a; }\n",
            needle(&["Socket", "Addr"]),
        ),
        (
            "AF_INET6 family",
            "fn f() { let _ = libc::AF_INET6; }\n",
            needle(&["AF_", "INET"]),
        ),
        (
            "PF_INET6 family",
            "fn f() { let _ = libc::PF_INET6; }\n",
            needle(&["PF_", "INET"]),
        ),
        (
            "sockaddr_in6 family",
            "fn f(_: *const libc::sockaddr_in6) {}\n",
            needle(&["sockaddr_", "in"]),
        ),
        (
            "libc::accept4 family",
            "fn f() { let _ = libc::accept4; }\n",
            needle(&["libc", "::", "accept"]),
        ),
        (
            "reqwest_client helper",
            "fn f() { let _ = crate::tls_provider::reqwest_client(); }\n",
            needle(&["req", "west"]),
        ),
    ] {
        let hits = source_hits(snippet, &needles);
        assert!(
            hits.contains(&expected),
            "{label} must trip {expected}, got {hits:?}"
        );
    }
}

/// Alias resolution must preserve Rust module, visibility, and block scope
/// within a single compilation target: a private or unimported alias in one
/// module (file, inline `mod`, or function block) must not rewrite unrelated
/// local names or macros in a sibling module, while visible re-exports,
/// child-module `super::` access, `pub(super)` sibling access, and spliced
/// `include!` files must still resolve.
/// Failing-first: `census_keeps_aliases_isolated_across_sibling_modules`.
#[test]
fn census_keeps_aliases_isolated_across_sibling_modules() {
    let needles = forbidden_source_needles();
    let tcp = needle(&["Tcp", "Stream"]);
    let tokio_tcp = needle(&["tokio", "::", "net", "::", "Tcp"]);
    let lookup = needle(&["tokio", "::", "net", "::", "lookup_host"]);
    let socket = needle(&["Tcp", "Socket"]);

    // 1. Sibling file modules within ONE target: both networking and include
    //    aliases stay isolated across modules unless explicitly imported with
    //    sufficient visibility.
    let dir = tempfile::tempdir().expect("tempdir");
    let src = dir.path().join("src");
    fs::create_dir_all(src.join("a")).expect("mkdir src/a");
    fs::create_dir_all(src.join("outer")).expect("mkdir src/outer");
    fs::write(
        dir.path().join("Cargo.toml"),
        "[package]\nname = \"scoped\"\nversion = \"0.0.0\"\nedition = \"2021\"\n",
    )
    .expect("write Cargo.toml");

    fs::write(
        src.join("lib.rs"),
        "mod a;\nmod b;\nmod c;\nmod d;\nmod e;\nmod outer;\n",
    )
    .expect("write lib.rs");

    // `a` declares private and public aliases, an `include!` spliced into `a`,
    // and a child module `a::child` that can legally see `a`'s private alias.
    fs::write(
        src.join("a.rs"),
        concat!(
            "use tokio::net as priv_net;\n",
            "pub use tokio::net as pub_net;\n",
            "use std::include as pull;\n",
            "pub use core::include as pub_pull;\n",
            "mod child;\n",
            "pull!(\"a_hidden.rs\");\n",
            "include!(\"a_part.rs\");\n",
            "pub fn ok() {\n",
            "    let _ = priv_net::UnixStream::connect(\"/tmp/x\");\n",
            "    let _ = pub_net::UnixStream::connect(\"/tmp/x\");\n",
            "}\n",
            "#[cfg(test)]\n",
            "#[path = \"a_hidden.rs\"]\n",
            "mod a_hidden;\n",
        ),
    )
    .expect("write a.rs");
    fs::write(src.join("a_hidden.rs"), planted_tcp_child()).expect("write a_hidden.rs");
    fs::write(
        src.join("a_part.rs"),
        format!("pub fn spliced() {{ let _ = priv_net::{socket}::new_v4(); }}\n"),
    )
    .expect("write a_part.rs");
    fs::write(
        src.join("a/child.rs"),
        format!("pub fn from_child() {{ let _ = super::priv_net::{socket}::new_v4(); }}\n"),
    )
    .expect("write a/child.rs");

    // Sibling `b` defines unrelated local modules and macros with the exact
    // same names (`priv_net`, `pub_net`, `pull!`, `pub_pull!`). Neither `a`'s
    // private aliases nor `a`'s unimported `pub` aliases may rewrite `b`.
    fs::write(
        src.join("b.rs"),
        concat!(
            "mod priv_net { pub fn lookup_host(_: &str) {} }\n",
            "mod pub_net { pub fn lookup_host(_: &str) {} }\n",
            "macro_rules! pull { ($x:expr) => { $x }; }\n",
            "macro_rules! pub_pull { ($x:expr) => { $x }; }\n",
            "macro_rules! wrap_pull { () => { pull!(\"not_a_file\"); pub_pull!(\"not_a_file\"); }; }\n",
            "pub fn ok() -> &'static str {\n",
            "    priv_net::lookup_host(\"local\");\n",
            "    pub_net::lookup_host(\"local\");\n",
            "    let _ = pull!(concat!(\"not\", \"_a_file\"));\n",
            "    let _ = pub_pull!(concat!(\"not\", \"_a_file\"));\n",
            "    let _ = pull!(\"missing_file.rs\");\n",
            "    let _ = pull!(\"b_test_only.rs\");\n",
            "    wrap_pull!();\n",
            "    \"ok\"\n",
            "}\n",
            "#[cfg(test)]\n",
            "#[path = \"b_test_only.rs\"]\n",
            "mod b_test_only;\n",
        ),
    )
    .expect("write b.rs");
    fs::write(src.join("b_test_only.rs"), planted_tcp_child()).expect("write b_test_only.rs");

    // Sibling `c` glob-imports `crate::a::*`, which brings in `pub_net` (not
    // called dangerously here) and must NOT bring in `a`'s private `priv_net`,
    // nor may `crate::a::priv_net` or `crate::outer::inner_a::semi_net`
    // (`pub(super)` to `outer`) resolve from outside their visibility root.
    fs::write(
        src.join("c.rs"),
        concat!(
            "use crate::a::*;\n",
            "mod priv_net { pub fn lookup_host(_: &str) {} }\n",
            "pub fn ok() {\n",
            "    priv_net::lookup_host(\"local\");\n",
            "    crate::a::priv_net::lookup_host(\"local\");\n",
            "    crate::outer::inner_a::semi_net::lookup_host(\"local\");\n",
            "}\n",
        ),
    )
    .expect("write c.rs");

    // Positive controls in siblings `d` and `e`: visible `pub` re-exports from
    // `a` via `super::` and `use crate::a::*;` MUST resolve for both includes
    // and networking paths.
    fs::write(
        src.join("d.rs"),
        concat!(
            "super::a::pub_pull!(\"d_hidden.rs\");\n",
            "pub fn bad() { let _ = super::a::pub_net::lookup_host(\"x\"); }\n",
            "#[cfg(test)]\n",
            "#[path = \"d_hidden.rs\"]\n",
            "mod d_hidden;\n",
        ),
    )
    .expect("write d.rs");
    fs::write(src.join("d_hidden.rs"), planted_tcp_child()).expect("write d_hidden.rs");

    fs::write(
        src.join("e.rs"),
        concat!(
            "use crate::a::*;\n",
            "pub fn bad() { let _ = pub_net::lookup_host(\"x\"); }\n",
        ),
    )
    .expect("write e.rs");

    // `pub(super)` visibility inside `outer`: `outer::inner_b` sees
    // `outer::inner_a`'s `pub(super)` alias while `c` outside `outer` does not.
    fs::write(src.join("outer.rs"), "pub mod inner_a;\nmod inner_b;\n").expect("write outer.rs");
    fs::write(
        src.join("outer/inner_a.rs"),
        "pub(super) use tokio::net as semi_net;\n",
    )
    .expect("write outer/inner_a.rs");
    fs::write(
        src.join("outer/inner_b.rs"),
        format!("pub fn bad() {{ let _ = super::inner_a::semi_net::{socket}::new_v4(); }}\n"),
    )
    .expect("write outer/inner_b.rs");

    let roots = vec![src.join("lib.rs")];
    let reached = production_sources_from(dir.path(), roots.clone());
    assert!(
        reached.contains_key("src/a_hidden.rs"),
        "a's private include alias must reach a_hidden.rs: {:?}",
        reached.keys().collect::<Vec<_>>()
    );
    assert!(
        reached.contains_key("src/a_part.rs"),
        "a's literal include must reach a_part.rs: {:?}",
        reached.keys().collect::<Vec<_>>()
    );
    assert!(
        reached.contains_key("src/d_hidden.rs"),
        "d's call to super::a::pub_pull! must reach d_hidden.rs: {:?}",
        reached.keys().collect::<Vec<_>>()
    );
    assert!(
        !reached.contains_key("src/b_test_only.rs"),
        "a's include aliases must not pull b's test-only file into production: {:?}",
        reached.keys().collect::<Vec<_>>()
    );

    let declared = declared_sources_from(dir.path(), roots.clone());
    assert!(declared.contains_key("src/b_test_only.rs"));
    assert_census_complete(
        dir.path(),
        std::slice::from_ref(&src),
        &reached,
        &declared,
        &[(
            "src/b_test_only.rs",
            "named by ordinary production macro argument in b.rs, not an include",
        )],
    );

    let manifest = "[package]\nname = \"scoped\"\nversion = \"0.0.0\"\nedition = \"2021\"\n";
    let hits = scan_tripwire_crate_roots(dir.path(), &reached, &[(roots, manifest)], None);
    assert!(
        hits.get("src/a_hidden.rs")
            .is_some_and(|found| found.contains(&tcp)),
        "src/a_hidden.rs must report TcpStream, got {hits:?}"
    );
    assert!(
        hits.get("src/d_hidden.rs")
            .is_some_and(|found| found.contains(&tcp)),
        "src/d_hidden.rs must report TcpStream, got {hits:?}"
    );
    assert!(
        hits.get("src/a_part.rs")
            .is_some_and(|found| found.contains(&tokio_tcp)),
        "spliced include src/a_part.rs must inherit a.rs's private alias, got {hits:?}"
    );
    assert!(
        hits.get("src/a/child.rs")
            .is_some_and(|found| found.contains(&tokio_tcp)),
        "child module src/a/child.rs must see parent a.rs's private alias via super::, got {hits:?}"
    );
    assert!(
        hits.get("src/d.rs")
            .is_some_and(|found| found.contains(&lookup)),
        "src/d.rs using super::a::pub_net must report lookup_host, got {hits:?}"
    );
    assert!(
        hits.get("src/e.rs")
            .is_some_and(|found| found.contains(&lookup)),
        "src/e.rs glob-importing crate::a::* must resolve pub_net, got {hits:?}"
    );
    assert!(
        hits.get("src/outer/inner_b.rs")
            .is_some_and(|found| found.contains(&tokio_tcp)),
        "src/outer/inner_b.rs must see pub(super) alias from outer::inner_a, got {hits:?}"
    );
    for clean in ["src/a.rs", "src/b.rs", "src/c.rs", "src/lib.rs"] {
        assert!(
            !hits.contains_key(clean),
            "{clean} must have no false positives from sibling aliases, got {hits:?}"
        );
    }

    // 2. Inline sibling modules and function-local `use` bindings in a single
    //    file must stay isolated to their own lexical/module scope.
    let inline_clean = concat!(
        "mod a {\n",
        "    use tokio::net as n;\n",
        "    pub fn ok() { let _ = n::UnixStream::connect(\"/tmp/x\"); }\n",
        "}\n",
        "mod b {\n",
        "    mod n { pub fn lookup_host(_: &str) {} }\n",
        "    pub fn ok() { n::lookup_host(\"local\"); }\n",
        "}\n",
        "fn f1() {\n",
        "    use tokio::net as fn_net;\n",
        "    let _ = fn_net::UnixStream::connect(\"/tmp/x\");\n",
        "}\n",
        "mod fn_net { pub fn lookup_host(_: &str) {} }\n",
        "fn f2() {\n",
        "    fn_net::lookup_host(\"local\");\n",
        "}\n",
    );
    let inline_clean_hits = source_hits(inline_clean, &needles);
    assert!(
        inline_clean_hits.is_empty(),
        "inline sibling modules and fn-local uses must not leak, got {inline_clean_hits:?}"
    );

    // Positive controls for inline modules and fn-local uses.
    for (label, snippet, expected) in [
        (
            "child inline mod using super::* on parent private alias",
            format!(
                "mod a {{\n    use tokio::net as n;\n    mod child {{\n        use super::*;\n        pub fn bad() {{ let _ = n::{socket}::new_v4(); }}\n    }}\n}}\n"
            ),
            &tokio_tcp,
        ),
        (
            "fn-local alias used in same function",
            format!("fn bad() {{\n    use tokio::net as fn_net;\n    let _ = fn_net::{socket}::new_v4();\n}}\n"),
            &tokio_tcp,
        ),
    ] {
        let found = source_hits(&snippet, &needles);
        assert!(
            found.contains(expected),
            "{label} must trip {expected}, got {found:?}"
        );
    }
}

/// `step_internal` must fail closed when internal alias traversal reaches the
/// hop limit instead of returning silently with partial results.
/// Failing-first: `census_panics_when_internal_alias_hops_exceed_limit`.
#[test]
fn census_panics_when_internal_alias_hops_exceed_limit() {
    let needles = forbidden_source_needles();
    let lookup = needle(&["tokio", "::", "net", "::", "lookup_host"]);

    // 1. A 65-hop internal re-export chain hides `tokio::net::lookup_host` past
    //    the 64-hop `ALIAS_PASSES` limit. Each hop settles in `resolve_for_targets`
    //    in one pass, so only `step_internal` sees the exhaustion.
    let mut deep_chain = String::new();
    for i in 0..64 {
        deep_chain.push_str(&format!(
            "mod m{i:02} {{ pub use crate::m{:02} as n; }}\n",
            i + 1
        ));
    }
    deep_chain.push_str("mod m64 { pub use tokio::net as n; }\n");
    deep_chain.push_str("pub fn f() { let _ = crate::m00");
    for _ in 0..65 {
        deep_chain.push_str("::n");
    }
    deep_chain.push_str("::lookup_host(\"x\"); }\n");

    let deep_result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        source_hits(&deep_chain, &needles)
    }));
    expect_panic_with(
        deep_result,
        &["alias resolution did not settle within 64 internal hops"],
        "65-hop internal re-export chain must fail closed instead of silently truncating",
    );

    // 2. Mutual cyclic internal module aliases settle in `resolve_for_targets`
    //    in two passes because the set of internal targets is finite, then
    //    ping-pong inside `step_internal`.
    let mutual_cycle = concat!(
        "mod a { pub use crate::b::x as x; }\n",
        "mod b { pub use crate::a::x as x; }\n",
        "pub fn f() { let _ = crate::a::x::y(); }\n",
    );
    let cycle_result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        source_hits(mutual_cycle, &needles)
    }));
    expect_panic_with(
        cycle_result,
        &["alias resolution did not settle within 64 internal hops"],
        "mutual cyclic internal module aliases must fail closed at the traversal limit",
    );

    // 3. Positive control well below the hop limit still resolves without
    //    panicking and catches `tokio::net::lookup_host`.
    let mut short_chain = String::new();
    for i in 0..8 {
        short_chain.push_str(&format!(
            "mod m{i:02} {{ pub use crate::m{:02} as n; }}\n",
            i + 1
        ));
    }
    short_chain.push_str("mod m08 { pub use tokio::net as n; }\n");
    short_chain.push_str("pub fn f() { let _ = crate::m00");
    for _ in 0..9 {
        short_chain.push_str("::n");
    }
    short_chain.push_str("::lookup_host(\"x\"); }\n");
    let hits = source_hits(&short_chain, &needles);
    assert!(
        hits.contains(&lookup),
        "short internal re-export chain must resolve to lookup_host, got {hits:?}"
    );
}

/// Unconditional inner lexical bindings (`use`, inline `mod`, `extern crate`)
/// must shadow identically named outer bindings and `extern_prelude` entries
/// without false positives, while `#[cfg]`-gated inner bindings, leading `::`,
/// and inner dangerous re-shadowing still fail closed.
/// Failing-first: `census_inner_bindings_shadow_outer_bindings`.
#[test]
fn census_inner_bindings_shadow_outer_bindings() {
    let needles = forbidden_source_needles();
    let lookup = needle(&["tokio", "::", "net", "::", "lookup_host"]);
    let tokio_tcp = needle(&["tokio", "::", "net", "::", "Tcp"]);
    let socket = needle(&["Tcp", "Socket"]);
    let reqwest = needle(&["req", "west"]);

    // 1. Harmless inner bindings shadowing an outer benign `use tokio::net as n;`
    //    must produce zero false positives across direct paths, chained inner
    //    aliases (`expand_target_once`), nested blocks, globs, and block-local
    //    inline modules.
    let shadowed_clean = concat!(
        "mod safe_mod { pub fn lookup_host(_: &str) {} }\n",
        "use tokio::net as n;\n",
        "pub fn outer_ok() {\n",
        "    let _ = n::UnixStream::connect(\"/tmp/x\");\n",
        "}\n",
        "pub fn f_ext_use() {\n",
        "    use harmless::safe_mod as n;\n",
        "    n::lookup_host(\"local\");\n",
        "}\n",
        "pub fn f_crate_use() {\n",
        "    use crate::safe_mod as n;\n",
        "    n::lookup_host(\"local\");\n",
        "}\n",
        "pub fn f_chained_inner() {\n",
        "    use harmless::safe_mod as n;\n",
        "    use n as m;\n",
        "    m::lookup_host(\"local\");\n",
        "}\n",
        "pub fn f_nested_block() {\n",
        "    use harmless::safe_mod as n;\n",
        "    {\n",
        "        use std::fmt as fmt_alias;\n",
        "        let _ = fmt_alias::Error;\n",
        "        n::lookup_host(\"local\");\n",
        "    }\n",
        "}\n",
        "pub fn f_block_mod() {\n",
        "    mod n {\n",
        "        pub fn lookup_host(_: &str) {}\n",
        "    }\n",
        "    n::lookup_host(\"local\");\n",
        "}\n",
        "pub fn f_glob_shadowed() {\n",
        "    use harmless::safe_mod as n;\n",
        "    use n::*;\n",
        "    lookup_host(\"local\");\n",
        "}\n",
    );
    let clean_hits = source_hits(shadowed_clean, &needles);
    assert!(
        clean_hits.is_empty(),
        "unconditional inner bindings must shadow outer tokio::net alias, got {clean_hits:?}"
    );

    // 2. Harmless inner binding shadows Cargo rename in `extern_prelude`, while
    //    unshadowed callers and leading `::http::` still resolve to `reqwest`.
    let manifest = "[dependencies]\nhttp = { package = \"reqwest\", version = \"0.12\" }\n";
    let mut renames = Bindings::new();
    manifest_rename_bindings(manifest, None, &mut renames);
    let mut ext_shadow_clean = BTreeMap::new();
    ext_shadow_clean.insert(
        "lib.rs".to_string(),
        concat!(
            "pub fn ok() {\n",
            "    use harmless::client as http;\n",
            "    let _ = http::get(\"local\");\n",
            "}\n",
        )
        .to_string(),
    );
    let ext_clean_hits = scan_production_sources_with(&ext_shadow_clean, &needles, &renames);
    assert!(
        ext_clean_hits.is_empty(),
        "inner binding must shadow extern_prelude rename, got {ext_clean_hits:?}"
    );

    let mut ext_leading_colon = BTreeMap::new();
    ext_leading_colon.insert(
        "lib.rs".to_string(),
        concat!(
            "pub fn bad() {\n",
            "    use harmless::client as http;\n",
            "    let _ = ::http::get(\"x\");\n",
            "}\n",
        )
        .to_string(),
    );
    let ext_abs_hits = scan_production_sources_with(&ext_leading_colon, &needles, &renames);
    assert!(
        ext_abs_hits
            .get("lib.rs")
            .is_some_and(|found| found.contains(&reqwest)),
        "leading `::http` must bypass local shadow and hit reqwest, got {ext_abs_hits:?}"
    );

    // 3. Harmless inner binding shadows outer `include!` alias so a non-include
    //    macro call does not pull a test-only file into production.
    let dir = tempfile::tempdir().expect("tempdir");
    let src = dir.path().join("src");
    fs::create_dir_all(&src).expect("mkdir src");
    fs::write(
        src.join("lib.rs"),
        concat!(
            "use std::include as pull;\n",
            "pub fn ok() {\n",
            "    use harmless::pull;\n",
            "    let _ = pull!(\"test_only.rs\");\n",
            "}\n",
            "#[cfg(test)]\n",
            "mod test_only;\n",
        ),
    )
    .expect("write lib.rs");
    fs::write(src.join("test_only.rs"), planted_tcp_child()).expect("write test_only.rs");
    let reached = production_sources_from(dir.path(), vec![src.join("lib.rs")]);
    assert!(
        !reached.contains_key("src/test_only.rs"),
        "inner binding shadowing outer include alias must not pull test_only.rs, got {:?}",
        reached.keys().collect::<Vec<_>>()
    );

    // 4. Positive / fail-closed controls:
    //    - inner dangerous shadows outer harmless
    //    - 3-level re-shadowing (dangerous -> harmless -> dangerous)
    //    - block-local inline module (and nested block-local module) re-exporting tokio::net
    //    - #[cfg]-gated inner binding cannot shadow outer networking alias
    //    - self-referential `use n::TcpSocket as n;` still resolves outer `n`
    for (label, snippet, expected) in [
        (
            "inner dangerous shadows outer harmless",
            "mod n { pub fn lookup_host(_: &str) {} }\npub fn bad() { use tokio::net as n; let _ = n::lookup_host(\"x\"); }\n".to_string(),
            &lookup,
        ),
        (
            "three-level re-shadowing back to dangerous",
            concat!(
                "use tokio::net as n;\n",
                "pub fn bad() {\n",
                "    use harmless::safe as n;\n",
                "    {\n",
                "        use tokio::net as n;\n",
                "        let _ = n::lookup_host(\"x\");\n",
                "    }\n",
                "}\n",
            )
            .to_string(),
            &lookup,
        ),
        (
            "block-local inline mod re-exporting tokio::net",
            concat!(
                "pub fn bad() {\n",
                "    mod n { pub use tokio::net as inner; }\n",
                "    let _ = n::inner::lookup_host(\"x\");\n",
                "}\n",
            )
            .to_string(),
            &lookup,
        ),
        (
            "nested block-local inline mod re-exporting tokio::net",
            concat!(
                "pub fn bad() {\n",
                "    mod n { pub mod m { pub use tokio::net as inner; } }\n",
                "    let _ = n::m::inner::lookup_host(\"x\");\n",
                "}\n",
            )
            .to_string(),
            &lookup,
        ),
        (
            "self:: inside block-local inline mod resolves local alias",
            concat!(
                "pub fn bad() {\n",
                "    mod n {\n",
                "        pub use tokio::net as inner;\n",
                "        pub fn call() {\n",
                "            use std::fmt as _f;\n",
                "            let _ = self::inner::lookup_host(\"x\");\n",
                "        }\n",
                "    }\n",
                "}\n",
            )
            .to_string(),
            &lookup,
        ),
        (
            "self:: bypasses block-local shadow to reach module alias",
            concat!(
                "mod outer {\n",
                "    pub use tokio::net as n;\n",
                "    pub fn bad() {\n",
                "        use harmless::safe as n;\n",
                "        let _ = self::n::lookup_host(\"x\");\n",
                "    }\n",
                "}\n",
            )
            .to_string(),
            &lookup,
        ),
        (
            "cfg-gated inner binding fails closed and does not shadow outer alias",
            concat!(
                "use tokio::net as n;\n",
                "pub fn bad() {\n",
                "    #[cfg(windows)]\n",
                "    use harmless::safe as n;\n",
                "    let _ = n::lookup_host(\"x\");\n",
                "}\n",
            )
            .to_string(),
            &lookup,
        ),
        (
            "self-referential inner use resolves RHS from outer scope",
            format!(
                "use tokio::net as n;\npub fn bad() {{\n    use n::{socket} as n;\n    let _ = n::new_v4();\n}}\n"
            ),
            &tokio_tcp,
        ),
    ] {
        let found = source_hits(&snippet, &needles);
        assert!(
            found.contains(expected),
            "{label} must trip {expected}, got {found:?}"
        );
    }
}

/// `candidate_path_absent` must use the target platform's symbolic
/// `ENAMETOOLONG` constant rather than hardcoding both Linux (36) and macOS
/// (63) numbers on every OS.
/// Failing-first: `census_candidate_path_absent_uses_target_enametoolong`.
#[test]
fn census_candidate_path_absent_uses_target_enametoolong() {
    for kind in [
        std::io::ErrorKind::NotFound,
        std::io::ErrorKind::NotADirectory,
        std::io::ErrorKind::InvalidFilename,
        std::io::ErrorKind::InvalidInput,
    ] {
        assert!(
            candidate_path_absent(&std::io::Error::new(kind, "absent")),
            "{kind:?} must count as absent"
        );
    }
    assert!(
        !candidate_path_absent(&std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "denied"
        )),
        "PermissionDenied must remain an inspection error"
    );
    #[cfg(unix)]
    {
        assert!(
            candidate_path_absent(&std::io::Error::from_raw_os_error(libc::ENAMETOOLONG)),
            "target ENAMETOOLONG must count as absent"
        );
        assert!(
            !candidate_path_absent(&std::io::Error::from_raw_os_error(libc::EACCES)),
            "EACCES must remain an inspection error"
        );
        assert!(
            !candidate_path_absent(&std::io::Error::from_raw_os_error(libc::EINPROGRESS)),
            "EINPROGRESS must remain an inspection error"
        );
        let foreign_code = if libc::ENAMETOOLONG == 36 { 63 } else { 36 };
        assert!(
            !candidate_path_absent(&std::io::Error::from_raw_os_error(foreign_code)),
            "foreign platform errno {foreign_code} must not be treated as ENAMETOOLONG"
        );
    }
}
