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

use crate::resource_bridge::{
    handle_component_resource_request, handle_remote_request, BridgeContext,
};
use crate::start_census_tests::{code_only, enclosing_fn, without_test_items};

const EXPECTED_DIRECT_ADDRESSING_REFUSAL: &str =
    "direct TCP/IP or URL addressing is refused; address peers by DID";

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
        "elastos://peer/did:443",
        "elastos://peer/DID:443",
        "elastos://carrier/did:443/echo",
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
            message.contains(EXPECTED_DIRECT_ADDRESSING_REFUSAL),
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
        "elastos://peer/did:443",
        "elastos://peer/DID:443",
        "elastos://carrier/did:443/echo",
    ] {
        let response =
            handle_component_resource_request(&peer_invoke_line(3, uri), bridge_context())
                .await
                .expect("bridge returns a JSON envelope");
        let message = response["response"]["message"].as_str().unwrap_or("");
        assert!(
            message.contains(EXPECTED_DIRECT_ADDRESSING_REFUSAL),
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

fn approved_loopback_client_statement() -> String {
    needle(&[
        "let client = crate::tls_provider::",
        "req",
        "west_client();",
    ])
}

fn normalized_statement_at(code: &str, at: usize) -> Option<String> {
    let start = code[..at].rfind([';', '{', '}']).map_or(0, |idx| idx + 1);
    let end = at + code[at..].find(';')? + 1;
    let normalized = code[start..end]
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    Some(normalized)
}

fn is_approved_loopback_reqwest_site(code: &str) -> bool {
    let reqwest = needle(&["req", "west"]);
    if code.matches(reqwest.as_str()).count() != 1 {
        return false;
    }
    let Some(at) = code.find(reqwest.as_str()) else {
        return false;
    };
    if enclosing_fn(code, at) != "handle_remote_request_with_audit_dir" {
        return false;
    }
    let Some(fn_at) = code[..at].rfind("fn handle_remote_request_with_audit_dir") else {
        return false;
    };
    if !code[fn_at..at].contains("LoopbackHttpBaseUrl::parse(") {
        return false;
    }
    normalized_statement_at(code, at).as_deref()
        == Some(approved_loopback_client_statement().as_str())
}

fn allow_loopback_reqwest(path: &Path, raw: &str, found: &mut Vec<String>) {
    let reqwest = needle(&["req", "west"]);
    if !path.ends_with("resource_bridge.rs") || !found.iter().any(|hit| hit == &reqwest) {
        return;
    }
    let code = code_only(&without_test_items(raw));
    if is_approved_loopback_reqwest_site(&code) {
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

struct ManifestDep {
    package: String,
    features: Vec<String>,
}

fn normalize_crate_name(name: &str) -> String {
    name.trim().to_ascii_lowercase().replace('_', "-")
}

fn collect_deps_table(table: &toml::Value, out: &mut Vec<ManifestDep>) {
    let Some(deps) = table
        .as_table()
        .and_then(|root| root.get("dependencies"))
        .and_then(toml::Value::as_table)
    else {
        return;
    };
    for (key, spec) in deps {
        let package = spec
            .as_table()
            .and_then(|entry| entry.get("package"))
            .and_then(toml::Value::as_str)
            .unwrap_or(key.as_str());
        let features = spec
            .as_table()
            .and_then(|entry| entry.get("features"))
            .and_then(toml::Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(toml::Value::as_str)
                    .map(|feat| feat.trim().to_ascii_lowercase())
                    .collect()
            })
            .unwrap_or_default();
        out.push(ManifestDep {
            package: normalize_crate_name(package),
            features,
        });
    }
}

fn production_dependencies(manifest: &str) -> Vec<ManifestDep> {
    let value: toml::Value = toml::from_str(manifest).unwrap_or_else(|err| {
        panic!("Cargo.toml parse failed: {err}");
    });
    let mut out = Vec::new();
    collect_deps_table(&value, &mut out);
    if let Some(targets) = value
        .as_table()
        .and_then(|root| root.get("target"))
        .and_then(toml::Value::as_table)
    {
        for spec in targets.values() {
            collect_deps_table(spec, &mut out);
        }
    }
    out
}

fn manifest_hits(manifest: &str) -> Vec<String> {
    let forbidden_crates = forbidden_manifest_crates();
    let forbidden_features = forbidden_manifest_features();
    let mut hits = Vec::new();
    for dep in production_dependencies(manifest) {
        if forbidden_crates.contains(&dep.package) {
            hits.push(dep.package.clone());
        }
        for (crate_name, disallowed) in &forbidden_features {
            if *crate_name == dep.package {
                for feat in &dep.features {
                    if disallowed.contains(&feat.as_str()) {
                        hits.push(format!("{}:{feat}", dep.package));
                    }
                }
            }
        }
    }
    hits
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

    for name in [
        "elastos-compute/Cargo.toml",
        "elastos-component-worker/Cargo.toml",
    ] {
        let path = crates.join(name);
        let text = fs::read_to_string(&path).unwrap_or_else(|err| panic!("read {name}: {err}"));
        let found = manifest_hits(&text);
        assert!(
            found.is_empty(),
            "{name} production dependencies name forbidden crates or features: {found:?}"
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
        }
    }
}

/// The attached-bridge loopback client is the one allowed `reqwest` site,
/// pinned to its exact `crate::tls_provider::reqwest_client()` expression
/// after `LoopbackHttpBaseUrl::parse`.
#[test]
fn census_pins_one_loopback_reqwest_client() {
    let path = crates_dir().join("elastos-server/src/resource_bridge.rs");
    let raw =
        fs::read_to_string(&path).unwrap_or_else(|err| panic!("read resource_bridge.rs: {err}"));
    let production = without_test_items(&raw.replace("\r\n", "\n"));
    let code = code_only(&production);
    assert!(
        is_approved_loopback_reqwest_site(&code),
        "resource_bridge.rs must keep the single approved loopback client expression in handle_remote_request_with_audit_dir"
    );

    let direct_client = concat!(
        "async fn handle_remote_request_with_audit_dir(api_url: &str) {\n",
        "    let _ = LoopbackHttpBaseUrl::parse(api_url);\n",
        "    let client = req",
        "west::Client::new();\n",
        "}\n",
    );
    assert!(
        !is_approved_loopback_reqwest_site(&code_only(direct_client)),
        "raw reqwest::Client::new() inside handle_remote_request_with_audit_dir must not pass"
    );

    let direct_get = concat!(
        "async fn handle_remote_request_with_audit_dir(api_url: &str) {\n",
        "    let _ = LoopbackHttpBaseUrl::parse(api_url);\n",
        "    let _ = req",
        "west::get(\"http://example.invalid\").await;\n",
        "}\n",
    );
    assert!(
        !is_approved_loopback_reqwest_site(&code_only(direct_get)),
        "reqwest::get inside handle_remote_request_with_audit_dir must not pass"
    );

    let without_loopback_parse = concat!(
        "async fn handle_remote_request_with_audit_dir() {\n",
        "    let client = crate::tls_provider::req",
        "west_client();\n",
        "}\n",
    );
    assert!(
        !is_approved_loopback_reqwest_site(&code_only(without_loopback_parse)),
        "client without LoopbackHttpBaseUrl::parse must not pass"
    );

    let wrong_fn = concat!(
        "async fn other_handler(api_url: &str) {\n",
        "    let _ = LoopbackHttpBaseUrl::parse(api_url);\n",
        "    let client = crate::tls_provider::req",
        "west_client();\n",
        "}\n",
    );
    assert!(
        !is_approved_loopback_reqwest_site(&code_only(wrong_fn)),
        "approved expression outside handle_remote_request_with_audit_dir must not pass"
    );

    let approved = concat!(
        "async fn handle_remote_request_with_audit_dir(api_url: &str) {\n",
        "    let _ = LoopbackHttpBaseUrl::parse(api_url);\n",
        "    let client = crate::tls_provider::req",
        "west_client();\n",
        "}\n",
    );
    assert!(
        is_approved_loopback_reqwest_site(&code_only(approved)),
        "approved loopback client expression must pass"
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
