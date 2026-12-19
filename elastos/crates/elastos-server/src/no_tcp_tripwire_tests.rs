//! No-TCP/IP tripwire for capsule-facing Bus paths.
//!
//! Peer and carrier resource URIs that carry a host, port, or URL are refused
//! before any provider call. Production sources in the component worker,
//! compute crate, and the three Bus modules must not name raw socket or HTTP
//! client primitives.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::provider_resource::{refuse_direct_tcp_addressing, DIRECT_ADDRESSING_REFUSAL};
use crate::resource_bridge::{
    handle_component_resource_request, handle_remote_request, BridgeContext,
};
use crate::start_census_tests::{code_only, without_test_items};

fn crates_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crates directory")
        .to_path_buf()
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

fn peer_invoke_line(id: u64, uri: &str) -> String {
    serde_json::json!({
        "id": id,
        "request": {
            "type": "resource_invoke",
            "uri": uri,
            "operation": "list_peers",
            "token": "unused",
            "body": {}
        }
    })
    .to_string()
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
        "elastos://peer?http://127.0.0.1:8080",
        "elastos://peer/list_peers?url=http://127.0.0.1:8080",
    ]
}

fn assert_capability_refusal(response: &serde_json::Value, resource: &str) {
    let message = response["response"]["message"].as_str().unwrap_or("");
    assert!(
        message.contains(DIRECT_ADDRESSING_REFUSAL),
        "resource {resource} must refuse direct addressing, got {response}"
    );
    assert_eq!(
        response["response"]["code"].as_str(),
        Some("direct_addressing_refused"),
        "{resource} {response}"
    );
}

/// Failing-first for BUS-2.2: IP literals in `elastos://peer/...` must be
/// refused by name before any provider call.
#[tokio::test]
async fn peer_uri_with_ip_literal_is_refused_before_provider() {
    for (id, uri) in [
        (1u64, "elastos://peer/127.0.0.1:8080"),
        (2u64, "elastos://peer/[::1]:443"),
    ] {
        let response =
            handle_component_resource_request(&peer_invoke_line(id, uri), bridge_context())
                .await
                .expect("bridge returns a JSON envelope");
        let message = response["response"]["message"].as_str().unwrap_or("");
        assert!(
            message.contains(DIRECT_ADDRESSING_REFUSAL),
            "uri {uri} must refuse direct addressing, got {response}"
        );
        assert_eq!(
            response["response"]["code"].as_str(),
            Some("invalid_resource_invoke"),
            "{response}"
        );
    }
}

/// Both bridge `request_capability` arms must refuse before a provider call.
/// Deleting either guard fails the arm that lost it.
#[tokio::test]
async fn request_capability_on_component_bridge_refuses_direct_addressing() {
    for resource in direct_address_uris() {
        let response = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            handle_component_resource_request(&capability_line(7, resource), bridge_context()),
        )
        .await
        .unwrap_or_else(|_| panic!("component bridge hung on {resource}"))
        .expect("bridge returns a JSON envelope");
        assert_capability_refusal(&response, resource);
    }
}

#[tokio::test]
async fn request_capability_on_remote_bridge_refuses_direct_addressing() {
    for resource in direct_address_uris() {
        let response = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            handle_remote_request(
                &capability_line(8, resource),
                "http://127.0.0.1:9",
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
    }
}

#[tokio::test]
async fn peer_and_carrier_uris_refuse_url_schemes_and_host_ports() {
    for uri in [
        "elastos://peer/http://example.invalid/x",
        "elastos://peer/https://example.invalid",
        "elastos://peer/tcp://10.0.0.1:9",
        "elastos://peer/udp://10.0.0.1:9",
        "elastos://peer/example.invalid:443",
        "elastos://carrier/127.0.0.1:8080/echo",
        "elastos://carrier/https://example.invalid/echo",
    ] {
        let response =
            handle_component_resource_request(&peer_invoke_line(3, uri), bridge_context())
                .await
                .expect("bridge returns a JSON envelope");
        let message = response["response"]["message"].as_str().unwrap_or("");
        assert!(
            message.contains(DIRECT_ADDRESSING_REFUSAL),
            "uri {uri} must refuse direct addressing, got {response}"
        );
    }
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
        needle(&["req", "west"]),
        needle(&["wasi", ":", "sockets"]),
        needle(&["wasi", ":", "http"]),
    ]
}

fn forbidden_manifest_needles() -> Vec<String> {
    vec![
        needle(&["req", "west"]),
        needle(&["hyp", "er"]),
        needle(&["wasmtime", "-", "wasi", "-", "http"]),
        needle(&["socket", "2"]),
    ]
}

fn walk_rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(_) => return,
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let file_type = match entry.file_type() {
            Ok(file_type) => file_type,
            Err(_) => continue,
        };
        if file_type.is_dir() {
            let name = entry.file_name();
            if name == ".git" || name == "target" || name == "target-build" {
                continue;
            }
            walk_rust_files(&path, out);
        } else if file_type.is_file() && path.extension().is_some_and(|ext| ext == "rs") {
            out.push(path);
        }
    }
}

fn production_text(path: &Path) -> String {
    let raw = fs::read_to_string(path)
        .unwrap_or_else(|err| panic!("read {}: {err}", path.display()))
        .replace("\r\n", "\n");
    code_only(&without_test_items(&raw))
}

fn scan_sources(paths: &[PathBuf], needles: &[String]) -> BTreeMap<String, Vec<String>> {
    let mut hits = BTreeMap::new();
    for path in paths {
        let code = production_text(path);
        let mut found = Vec::new();
        for needle in needles {
            if code.contains(needle.as_str()) {
                found.push(needle.clone());
            }
        }
        if !found.is_empty() {
            hits.insert(path.display().to_string(), found);
        }
    }
    hits
}

fn dependency_sections(manifest: &str) -> String {
    let mut out = String::new();
    let mut rest = manifest;
    while let Some(at) = rest.find("dependencies]") {
        let after = &rest[at + "dependencies]".len()..];
        let end = after.find("\n[").unwrap_or(after.len());
        out.push_str(&after[..end]);
        rest = &after[end..];
    }
    out
}

#[test]
fn no_tcp_tripwire_source_census() {
    let crates = crates_dir();
    let mut paths = Vec::new();
    walk_rust_files(&crates.join("elastos-compute/src"), &mut paths);
    walk_rust_files(&crates.join("elastos-component-worker/src"), &mut paths);
    for name in [
        "elastos-server/src/component.rs",
        "elastos-server/src/resource_bridge.rs",
        "elastos-server/src/provider_resource.rs",
    ] {
        paths.push(crates.join(name));
    }
    let hits = scan_sources(&paths, &forbidden_source_needles());
    assert!(
        hits.is_empty(),
        "raw TCP/IP or HTTP client primitives in capsule-facing sources: {hits:?}"
    );

    let manifest_needles = forbidden_manifest_needles();
    for name in [
        "elastos-compute/Cargo.toml",
        "elastos-component-worker/Cargo.toml",
    ] {
        let path = crates.join(name);
        let text = fs::read_to_string(&path).unwrap_or_else(|err| panic!("read {name}: {err}"));
        let deps = dependency_sections(&text).to_ascii_lowercase();
        let found: Vec<_> = manifest_needles
            .iter()
            .filter(|needle| deps.contains(needle.as_str()))
            .cloned()
            .collect();
        assert!(
            found.is_empty(),
            "{name} dependency sections name forbidden crates: {found:?}"
        );
    }
}

#[test]
fn refuse_direct_tcp_addressing_unit_cases() {
    for uri in [
        "elastos://peer/list_peers",
        "elastos://peer/gossip_join",
        "elastos://peer/*",
        "elastos://Peer/list_peers",
        "elastos://peer/invite?token=abc-123",
        "elastos://carrier/did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK/echo",
        "elastos://carrier/DID:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK/echo",
        "elastos://object/read",
        "elastos://object/read?http://127.0.0.1:8080",
        "localhost://Local/a",
    ] {
        assert_eq!(refuse_direct_tcp_addressing(uri), Ok(()), "{uri}");
    }
    for uri in [
        "elastos://peer/127.0.0.1:8080",
        "elastos://Peer/127.0.0.1:8080",
        "elastos://peer/[::1]:443",
        "elastos://peer/::1",
        "elastos://carrier/2001:db8::1/echo",
        "elastos://peer?http://127.0.0.1:8080",
        "elastos://PEER?TCP://10.0.0.1:9",
        "elastos://peer/list_peers?url=http://127.0.0.1:8080",
        "elastos://peer/invite?token=http://127.0.0.1:8080",
        "elastos://peer/invite?token=127.0.0.1",
        "elastos://peer/http://example.invalid",
        "elastos://carrier/10.0.0.2:9/echo",
    ] {
        assert_eq!(
            refuse_direct_tcp_addressing(uri),
            Err(DIRECT_ADDRESSING_REFUSAL.to_string()),
            "{uri}"
        );
    }
}
