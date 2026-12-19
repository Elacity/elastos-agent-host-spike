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
        "elastos://peer/user@[::1]:443",
        "elastos://carrier/user@[::1]:443/echo",
        "elastos://peer/user@127.0.0.1",
        "elastos://peer/127.0.0.1 ",
        "elastos://peer/ [::1]:443",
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
    let entries =
        fs::read_dir(dir).unwrap_or_else(|err| panic!("read_dir {}: {err}", dir.display()));
    for entry in entries {
        let entry =
            entry.unwrap_or_else(|err| panic!("read_dir entry in {}: {err}", dir.display()));
        let path = entry.path();
        let file_type = entry
            .file_type()
            .unwrap_or_else(|err| panic!("file_type {}: {err}", path.display()));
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

fn scan_sources(paths: &[PathBuf], needles: &[String]) -> BTreeMap<String, Vec<String>> {
    let mut hits = BTreeMap::new();
    for path in paths {
        let raw = fs::read_to_string(path)
            .unwrap_or_else(|err| panic!("read {}: {err}", path.display()))
            .replace("\r\n", "\n");
        let mut found = source_hits(&raw, needles);
        allow_loopback_reqwest(path, &raw, &mut found);
        if !found.is_empty() {
            hits.insert(path.display().to_string(), found);
        }
    }
    hits
}

fn allow_loopback_reqwest(path: &Path, raw: &str, found: &mut Vec<String>) {
    let reqwest = needle(&["req", "west"]);
    if !path.ends_with("resource_bridge.rs") || !found.iter().any(|hit| hit == &reqwest) {
        return;
    }
    let code = code_only(&without_test_items(raw));
    if code.matches(reqwest.as_str()).count() != 1 {
        return;
    }
    let Some(at) = code.find(reqwest.as_str()) else {
        return;
    };
    if enclosing_fn_name(&code, at) == "handle_remote_request_with_audit_dir" {
        found.retain(|hit| hit != &reqwest);
    }
}

fn comments_keep_strings(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = bytes.to_vec();
    let mut i = 0;
    while i < bytes.len() {
        let start = i;
        if bytes[i..].starts_with(b"//") {
            i = start
                + bytes[start..]
                    .iter()
                    .position(|byte| *byte == b'\n')
                    .unwrap_or(bytes.len() - start);
        } else if bytes[i..].starts_with(b"/*") {
            i += 2;
            let mut depth = 1;
            while i + 1 < bytes.len() && depth > 0 {
                if bytes[i..].starts_with(b"/*") {
                    depth += 1;
                    i += 2;
                } else if bytes[i..].starts_with(b"*/") {
                    depth -= 1;
                    i += 2;
                } else {
                    i += 1;
                }
            }
        } else {
            let raw = if bytes[i] == b'r' {
                Some(i)
            } else if bytes[i..].starts_with(b"br") {
                Some(i + 1)
            } else {
                None
            };
            let mut hashes = 0;
            if let Some(r) = raw {
                while bytes.get(r + 1 + hashes) == Some(&b'#') {
                    hashes += 1;
                }
                if bytes.get(r + 1 + hashes) == Some(&b'"') {
                    i = r + 2 + hashes;
                    while i < bytes.len() {
                        if bytes[i] == b'"'
                            && (0..hashes).all(|n| bytes.get(i + 1 + n) == Some(&b'#'))
                        {
                            i += 1 + hashes;
                            break;
                        }
                        i += 1;
                    }
                }
            }
            if i == start && (bytes[i] == b'"' || bytes[i..].starts_with(b"b\"")) {
                i += if bytes[i] == b'b' { 2 } else { 1 };
                while i < bytes.len() {
                    if bytes[i] == b'\\' {
                        i += 2;
                    } else if bytes[i] == b'"' {
                        i += 1;
                        break;
                    } else {
                        i += 1;
                    }
                }
            }
            if i == start && bytes[i] == b'\'' {
                let close = if bytes.get(i + 1) == Some(&b'\\') {
                    i + 3
                } else {
                    i + 2
                };
                if bytes.get(close) == Some(&b'\'') {
                    i = close + 1;
                }
            }
        }
        if i == start {
            i += 1;
        } else if bytes[start..].starts_with(b"//") || bytes[start..].starts_with(b"/*") {
            for byte in &mut out[start..i.min(bytes.len())] {
                if *byte != b'\n' {
                    *byte = b' ';
                }
            }
        }
    }
    String::from_utf8(out).expect("comment mask keeps UTF-8")
}

fn collect_dependency_names(value: &toml::Value, names: &mut Vec<String>) {
    let Some(table) = value.as_table() else {
        return;
    };
    for key in ["dependencies", "dev-dependencies", "build-dependencies"] {
        if let Some(deps) = table.get(key).and_then(toml::Value::as_table) {
            for (name, spec) in deps {
                names.push(name.clone());
                names.push(spec.to_string());
            }
        }
    }
    if let Some(targets) = table.get("target").and_then(toml::Value::as_table) {
        for spec in targets.values() {
            collect_dependency_names(spec, names);
        }
    }
}

fn dependency_sections(manifest: &str) -> String {
    let value: toml::Value = toml::from_str(manifest).unwrap_or_else(|err| {
        panic!("Cargo.toml parse failed: {err}");
    });
    let mut names = Vec::new();
    collect_dependency_names(&value, &mut names);
    names.join("\n")
}

#[test]
fn no_tcp_tripwire_source_census() {
    let crates = crates_dir();
    let mut paths = Vec::new();
    for dir_name in ["elastos-compute/src", "elastos-component-worker/src"] {
        let before = paths.len();
        walk_rust_files(&crates.join(dir_name), &mut paths);
        assert!(
            paths.len() > before,
            "{dir_name} must contain at least one Rust source file"
        );
    }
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
#[should_panic(expected = "read_dir")]
fn walk_rust_files_panics_on_missing_directory() {
    let dir = tempfile::tempdir().expect("tempdir");
    let missing = dir.path().join("missing-crate-src");
    let mut paths = Vec::new();
    walk_rust_files(&missing, &mut paths);
}

#[test]
fn refuse_direct_tcp_addressing_unit_cases() {
    for uri in [
        "elastos://peer/list_peers",
        "elastos://peer/gossip_join",
        "elastos://peer/*",
        "elastos://Peer/list_peers",
        "elastos://CARRIER/did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK/echo",
        "elastos://peer/invite?token=abc-123",
        "elastos://peer/listPeers",
        "elastos://peer/list peers",
        "elastos://peer/room: general",
        "elastos://peer/alice@example.invalid",
        "elastos://peer/invite?token=emoji-🎉",
        "elastos://peer/",
        "elastos://peer/.",
        "elastos://peer/..",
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
        "elastos://CARRIER/127.0.0.1:8080/echo",
        "elastos://peer/[::1]:443",
        "elastos://peer/::1",
        "elastos://peer/[::1",
        "elastos://peer/fe80::1%lo0",
        "elastos://peer/::ffff:127.0.0.1",
        "elastos://carrier/2001:db8::1/echo",
        "elastos://peer?http://127.0.0.1:8080",
        "elastos://PEER?TCP://10.0.0.1:9",
        "elastos://peer/list_peers?url=http://127.0.0.1:8080",
        "elastos://peer/list_peers#http://127.0.0.1:8080",
        "elastos://peer/invite?token=http://127.0.0.1:8080",
        "elastos://peer/invite?token=127.0.0.1",
        "elastos://peer/list_peers?127.0.0.1=x",
        "elastos://peer/./127.0.0.1",
        "elastos://peer/../127.0.0.1:9",
        "elastos://peer/http://example.invalid",
        "elastos://carrier/10.0.0.2:9/echo",
        "elastos://peer/user@[::1]:443",
        "elastos://carrier/user@[::1]:443/echo",
        "elastos://peer/user@127.0.0.1",
        "elastos://peer/user:pass@127.0.0.1:8080",
        "elastos://peer/127.0.0.1 ",
        "elastos://peer/ [::1]:443",
        "elastos://peer/\t127.0.0.1\n",
        "elastos://peer/did:key:abc@127.0.0.1",
        "elastos://peer/did:key:abc 127.0.0.1",
        "elastos://peer:8080",
        "elastos://peer@127.0.0.1",
        "elastos://carrier:443/echo",
        "elastos://peer/list_peers?peers=127.0.0.1,10.0.0.1",
        "elastos://peer/list_peers;127.0.0.1",
    ] {
        assert_eq!(
            refuse_direct_tcp_addressing(uri),
            Err(DIRECT_ADDRESSING_REFUSAL.to_string()),
            "{uri}"
        );
    }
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

/// Dotted TOML tables such as `[dependencies.reqwest]` must be visible.
#[test]
fn census_manifest_sees_dotted_dependency_tables() {
    let dotted = "[dependencies.reqwest]\nversion = \"0.12\"\n";
    let nested = "[target.'cfg(unix)'.dependencies.socket2]\nversion = \"0.5\"\n";
    let renamed = "[dependencies]\nhttp = { package = \"reqwest\", version = \"0.12\" }\n";
    let dev = "[dev-dependencies]\nreqwest = \"0.12\"\n";
    let dotted_deps = dependency_sections(dotted).to_ascii_lowercase();
    let nested_deps = dependency_sections(nested).to_ascii_lowercase();
    let renamed_deps = dependency_sections(renamed).to_ascii_lowercase();
    let dev_deps = dependency_sections(dev).to_ascii_lowercase();
    assert!(
        dotted_deps.contains("reqwest"),
        "dotted [dependencies.reqwest] must be scanned, got {dotted_deps:?}"
    );
    assert!(
        nested_deps.contains("socket2"),
        "dotted target dependency table must be scanned, got {nested_deps:?}"
    );
    assert!(
        renamed_deps.contains("reqwest"),
        "package rename to reqwest must be scanned, got {renamed_deps:?}"
    );
    assert!(
        dev_deps.contains("reqwest"),
        "[dev-dependencies] must be scanned, got {dev_deps:?}"
    );
}

/// Every manifest needle must fire on a planted dotted table.
#[test]
fn census_manifest_needles_each_fire() {
    for needle in forbidden_manifest_needles() {
        let planted = format!("[dependencies.{needle}]\nversion = \"1\"\n");
        let deps = dependency_sections(&planted).to_ascii_lowercase();
        assert!(
            deps.contains(needle.as_str()),
            "manifest needle {needle} did not fire on {planted:?}, got {deps:?}"
        );
    }
}

/// The HTTP crate alias that hid `reqwest_client` from the census is gone.
#[test]
fn census_forbids_https_client_alias() {
    let path = crates_dir().join("elastos-server/src/tls_provider.rs");
    let raw = fs::read_to_string(&path).unwrap_or_else(|err| panic!("read tls_provider.rs: {err}"));
    let production = without_test_items(&raw.replace("\r\n", "\n"));
    assert!(
        !production.contains("fn https_client"),
        "tls_provider.rs must not alias reqwest_client as https_client"
    );
}

/// The attached-bridge loopback client is the one allowed `reqwest` site.
#[test]
fn census_pins_one_loopback_reqwest_client() {
    let path = crates_dir().join("elastos-server/src/resource_bridge.rs");
    let raw =
        fs::read_to_string(&path).unwrap_or_else(|err| panic!("read resource_bridge.rs: {err}"));
    let production = without_test_items(&raw.replace("\r\n", "\n"));
    let code = code_only(&production);
    let needle = needle(&["req", "west"]);
    let count = code.matches(needle.as_str()).count();
    assert_eq!(
        count, 1,
        "resource_bridge.rs must name reqwest once, in the loopback client"
    );
    let at = code
        .find(needle.as_str())
        .expect("loopback reqwest_client site");
    let function = enclosing_fn_name(&code, at);
    assert_eq!(
        function, "handle_remote_request_with_audit_dir",
        "reqwest must sit only in handle_remote_request_with_audit_dir, got {function}"
    );
}

fn source_hits(raw: &str, needles: &[String]) -> Vec<String> {
    let production = without_test_items(raw);
    let code = code_only(&production);
    let literals = comments_keep_strings(&production);
    let mut found = Vec::new();
    for needle in needles {
        let haystack = if needle.starts_with("wasi:") {
            literals.as_str()
        } else {
            code.as_str()
        };
        if haystack.contains(needle.as_str()) {
            found.push(needle.clone());
        }
    }
    found
}

fn enclosing_fn_name(code: &str, at: usize) -> String {
    let before = &code[..at.min(code.len())];
    let Some(fn_at) = before.rfind("fn ") else {
        return String::new();
    };
    let rest = &before[fn_at + 3..];
    rest.split(|ch: char| !(ch.is_ascii_alphanumeric() || ch == '_'))
        .next()
        .unwrap_or("")
        .to_string()
}
