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
    code_only, enclosing_fn, production_sources_from, without_test_items,
};

const EXPECTED_DIRECT_ADDRESSING_REFUSAL: &str =
    "direct TCP/IP or URL addressing is refused; address peers by DID";

fn crates_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crates directory")
        .to_path_buf()
}

fn read_crate_manifest(crate_dir: &Path) -> toml::Value {
    let path = crate_dir.join("Cargo.toml");
    let text =
        fs::read_to_string(&path).unwrap_or_else(|err| panic!("read {}: {err}", path.display()));
    toml::from_str(&text).unwrap_or_else(|err| panic!("parse {}: {err}", path.display()))
}

fn package_flag(manifest: &toml::Value, key: &str, default: bool) -> bool {
    manifest
        .get("package")
        .and_then(|package| package.get(key))
        .and_then(toml::Value::as_bool)
        .unwrap_or(default)
}

fn push_existing_root(roots: &mut BTreeSet<PathBuf>, path: PathBuf) {
    if path.is_file() {
        roots.insert(path);
    }
}

fn push_required_root(roots: &mut BTreeSet<PathBuf>, path: PathBuf) {
    if !path.is_file() {
        panic!("missing {}", path.display());
    }
    roots.insert(path);
}

fn default_bin_path(crate_dir: &Path, name: &str) -> PathBuf {
    let named = crate_dir.join("src/bin").join(format!("{name}.rs"));
    if named.is_file() {
        return named;
    }
    let nested = crate_dir.join("src/bin").join(name).join("main.rs");
    if nested.is_file() {
        return nested;
    }
    let package_main = crate_dir.join("src/main.rs");
    if package_main.is_file() {
        return package_main;
    }
    named
}

fn collect_auto_bins(crate_dir: &Path, roots: &mut BTreeSet<PathBuf>) {
    push_existing_root(roots, crate_dir.join("src/main.rs"));
    let bin_dir = crate_dir.join("src/bin");
    if !bin_dir.is_dir() {
        return;
    }
    let entries =
        fs::read_dir(&bin_dir).unwrap_or_else(|err| panic!("read {}: {err}", bin_dir.display()));
    for entry in entries {
        let entry = entry.unwrap_or_else(|err| panic!("read {} entry: {err}", bin_dir.display()));
        let path = entry.path();
        if path.is_file() && path.extension().and_then(|ext| ext.to_str()) == Some("rs") {
            roots.insert(path);
        } else if path.is_dir() {
            push_existing_root(roots, path.join("main.rs"));
        }
    }
}

/// Library, binary, `src/bin`, and explicit Cargo target roots for one crate.
fn crate_production_roots(crate_dir: &Path) -> Vec<PathBuf> {
    let manifest = read_crate_manifest(crate_dir);
    let mut roots = BTreeSet::new();
    if let Some(lib) = manifest.get("lib") {
        if let Some(path) = lib.get("path").and_then(toml::Value::as_str) {
            push_required_root(&mut roots, crate_dir.join(path));
        } else {
            // Cargo uses src/lib.rs when [lib] omits path, even if autolib is false.
            push_required_root(&mut roots, crate_dir.join("src/lib.rs"));
        }
    } else if package_flag(&manifest, "autolib", true) {
        push_existing_root(&mut roots, crate_dir.join("src/lib.rs"));
    }
    if let Some(bins) = manifest.get("bin").and_then(toml::Value::as_array) {
        for bin in bins {
            if let Some(path) = bin.get("path").and_then(toml::Value::as_str) {
                push_required_root(&mut roots, crate_dir.join(path));
            } else if let Some(name) = bin.get("name").and_then(toml::Value::as_str) {
                push_required_root(&mut roots, default_bin_path(crate_dir, name));
            }
        }
    }
    if package_flag(&manifest, "autobins", true) {
        collect_auto_bins(crate_dir, &mut roots);
    }
    if roots.is_empty() {
        panic!("no production roots in {}", crate_dir.display());
    }
    roots.into_iter().collect()
}

fn tripwire_production_roots(crates: &Path) -> Vec<PathBuf> {
    let mut roots = crate_production_roots(&crates.join("elastos-compute"));
    roots.extend(crate_production_roots(
        &crates.join("elastos-component-worker"),
    ));
    roots.extend([
        crates.join("elastos-server/src/component.rs"),
        crates.join("elastos-server/src/resource_bridge.rs"),
        crates.join("elastos-server/src/provider_resource.rs"),
    ]);
    roots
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
        "elastos:///peer/127.0.0.1:8080",
        "elastos://./peer/127.0.0.1:8080",
        "elastos:////./peer/[::1]:443",
        "elastos://./carrier/127.0.0.1:8080/echo",
        "elastos://./peer/http://example.invalid/x",
        "elastos:///peer?http://127.0.0.1:8080",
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

#[tokio::test]
async fn resource_invoke_on_remote_bridge_refuses_direct_addressing() {
    for uri in [
        "elastos://peer/127.0.0.1:8080",
        "elastos:///peer/127.0.0.1:8080",
        "elastos://./peer/127.0.0.1:8080",
        "elastos:////./peer/[::1]:443",
        "elastos://./carrier/127.0.0.1:8080/echo",
        "elastos://./peer/http://example.invalid/x",
        "elastos:///peer?http://127.0.0.1:8080",
    ] {
        let response = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            handle_remote_request(
                &peer_invoke_line(9, uri),
                "http://127.0.0.1:9",
                "client-token",
                "tripwire-capsule",
                &[elastos_common::AuthorityBound::from("elastos://peer/*")],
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
    let mut hits = BTreeMap::new();
    for (file, production) in sources {
        let mut found = production_source_hits(production, needles);
        allow_loopback_reqwest(file, production, &mut found);
        if !found.is_empty() {
            hits.insert(file.clone(), found);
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

fn allow_loopback_reqwest(file: &str, production: &str, found: &mut Vec<String>) {
    let reqwest = needle(&["req", "west"]);
    if file != "elastos-server/src/resource_bridge.rs" || !found.contains(&reqwest) {
        return;
    }
    let code = code_only(production);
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
    key: String,
    package: String,
    features: Vec<String>,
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
    ManifestDep {
        key: normalize_crate_name(key),
        package: normalize_crate_name(&spec_package(key, inherited)),
        features,
    }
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
        out.push(ManifestDep {
            key: normalize_crate_name(key),
            package: normalize_crate_name(&spec_package(key, spec)),
            features: spec_features(spec),
        });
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
    deps.iter()
        .find(|dep| dep.key == name || dep.package == name)
}

fn feature_forward(item: &str) -> (String, Option<String>) {
    let item = item.trim();
    let item = item.strip_prefix("dep:").unwrap_or(item);
    if let Some((dep, feat)) = item.split_once('/') {
        let dep = dep.strip_suffix('?').unwrap_or(dep);
        (
            normalize_crate_name(dep),
            Some(feat.trim().to_ascii_lowercase()),
        )
    } else {
        (normalize_crate_name(item), None)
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
            let (dep_name, feat) = feature_forward(text);
            let package = resolve_feature_dep(deps, &dep_name)
                .map(|dep| dep.package.clone())
                .unwrap_or(dep_name);
            if forbidden_crates.contains(&package) {
                push_unique(hits, package.clone());
            }
            if let Some(feat) = feat {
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
    collect_feature_hits(&value, &deps, &mut hits);
    hits
}

#[test]
fn no_tcp_tripwire_source_census() {
    let crates = crates_dir();
    let sources = production_sources_from(&crates, tripwire_production_roots(&crates));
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
    let hits = scan_production_sources(&sources, &forbidden_source_needles());
    assert!(
        hits.is_empty(),
        "raw TCP/IP or HTTP client primitives in capsule-facing sources: {hits:?}"
    );

    let workspace_path = crates
        .parent()
        .expect("workspace directory")
        .join("Cargo.toml");
    let workspace = fs::read_to_string(&workspace_path)
        .unwrap_or_else(|err| panic!("read {}: {err}", workspace_path.display()));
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

    let sources = production_sources_from(&crate_dir, roots);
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
        let linked = crate_dir.join("src/bin/linked.rs");
        std::os::unix::fs::symlink("sidecar.rs", &linked).expect("symlink bin");
        let linked_roots = crate_production_roots(&crate_dir);
        assert!(
            linked_roots.iter().any(|path| path.ends_with("linked.rs")),
            "symlinked src/bin target missing: {linked_roots:?}"
        );
        let linked_sources = production_sources_from(&crate_dir, linked_roots);
        let linked_hits = scan_production_sources(&linked_sources, &forbidden_source_needles());
        assert!(
            linked_hits.contains_key("src/bin/linked.rs")
                || linked_hits
                    .keys()
                    .any(|file| file.ends_with("sidecar.rs") || file.ends_with("linked.rs")),
            "symlinked bin socket use must trip the census: {linked_hits:?}"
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
    let sources = production_sources_from(&crate_dir, roots);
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
    let sources = production_sources_from(&crate_dir, roots);
    let hits = scan_production_sources(&sources, &forbidden_source_needles());
    let lib = hits
        .get("src/lib.rs")
        .expect("pathless [lib] socket use must trip the census");
    assert!(
        lib.contains(&needle(&["Tcp", "Stream"])),
        "expected TcpStream hit in pathless lib, got {lib:?}"
    );
}

fn ident_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

fn skip_ws(text: &str, mut at: usize) -> usize {
    let bytes = text.as_bytes();
    while at < bytes.len() && bytes[at].is_ascii_whitespace() {
        at += 1;
    }
    at
}

fn parse_ident(text: &str, at: usize) -> Option<(usize, &str)> {
    let bytes = text.as_bytes();
    if at >= bytes.len() || !(bytes[at].is_ascii_alphabetic() || bytes[at] == b'_') {
        return None;
    }
    let mut end = at + 1;
    while end < bytes.len() && ident_byte(bytes[end]) {
        end += 1;
    }
    Some((end, &text[at..end]))
}

fn join_use_path(prefix: &str, name: &str) -> String {
    if prefix.is_empty() {
        name.to_string()
    } else if name == "self" {
        prefix.to_string()
    } else {
        format!("{prefix}::{name}")
    }
}

fn parse_use_tree(text: &str, at: usize, prefix: &str, out: &mut Vec<String>) -> Option<usize> {
    let mut cursor = skip_ws(text, at);
    let bytes = text.as_bytes();
    if bytes.get(cursor) == Some(&b'{') {
        cursor += 1;
        loop {
            cursor = skip_ws(text, cursor);
            if bytes.get(cursor) == Some(&b'}') {
                return Some(cursor + 1);
            }
            cursor = parse_use_tree(text, cursor, prefix, out)?;
            cursor = skip_ws(text, cursor);
            if bytes.get(cursor) == Some(&b',') {
                cursor += 1;
                continue;
            }
            if bytes.get(cursor) == Some(&b'}') {
                return Some(cursor + 1);
            }
            return None;
        }
    }
    if bytes.get(cursor) == Some(&b'*') {
        if !prefix.is_empty() {
            out.push(prefix.to_string());
        }
        return Some(cursor + 1);
    }
    let (mut cursor, first) = parse_ident(text, cursor)?;
    let mut path = join_use_path(prefix, first);
    loop {
        cursor = skip_ws(text, cursor);
        if text[cursor..].starts_with("as")
            && text
                .as_bytes()
                .get(cursor + 2)
                .is_none_or(|byte| !ident_byte(*byte))
        {
            cursor = skip_ws(text, cursor + 2);
            cursor = parse_ident(text, cursor)?.0;
            cursor = skip_ws(text, cursor);
        }
        if text[cursor..].starts_with("::") {
            cursor = skip_ws(text, cursor + 2);
            if bytes.get(cursor) == Some(&b'{') || bytes.get(cursor) == Some(&b'*') {
                return parse_use_tree(text, cursor, &path, out);
            }
            let (next, name) = parse_ident(text, cursor)?;
            path = join_use_path(&path, name);
            cursor = next;
            continue;
        }
        if bytes.get(cursor) == Some(&b'{') {
            return parse_use_tree(text, cursor, &path, out);
        }
        out.push(path);
        return Some(cursor);
    }
}

fn parse_use_statement(text: &str, use_at: usize) -> Option<(usize, Vec<String>)> {
    let mut cursor = skip_ws(text, use_at + 3);
    let mut paths = Vec::new();
    cursor = parse_use_tree(text, cursor, "", &mut paths)?;
    cursor = skip_ws(text, cursor);
    if text.as_bytes().get(cursor) != Some(&b';') {
        return None;
    }
    Some((cursor + 1, paths))
}

fn use_keyword_at(text: &str, at: usize) -> bool {
    if !text[at..].starts_with("use") {
        return false;
    }
    let bytes = text.as_bytes();
    let before_ok = at == 0 || !ident_byte(bytes[at - 1]);
    let after = at + 3;
    let after_ok = after >= bytes.len() || !ident_byte(bytes[after]);
    before_ok && after_ok
}

fn use_statement_has_group(text: &str, use_at: usize) -> bool {
    let rest = &text[use_at..];
    let end = rest.find(';').unwrap_or(rest.len());
    rest[..end].contains('{')
}

/// Expand grouped `use` trees so `use tokio::net::{lookup_host}` still names
/// `tokio::net::lookup_host`. Deleting this expansion fails
/// `census_sees_grouped_tokio_and_libc_imports`.
fn expand_use_paths(code: &str) -> String {
    let mut out = String::new();
    let mut at = 0;
    while at < code.len() {
        let Some(rel) = code[at..].find("use") else {
            break;
        };
        let use_at = at + rel;
        if use_keyword_at(code, use_at) {
            match parse_use_statement(code, use_at) {
                Some((end, paths)) => {
                    for path in paths {
                        out.push_str(&path);
                        out.push('\n');
                    }
                    at = end;
                    continue;
                }
                None if use_statement_has_group(code, use_at) => {
                    panic!("unparsed use tree");
                }
                None => {}
            }
        }
        at = use_at + 3;
    }
    out
}

fn production_source_hits(production: &str, needles: &[String]) -> Vec<String> {
    let code = code_only(production);
    let expanded = expand_use_paths(&code);
    let mut rust_haystack = code;
    rust_haystack.push('\n');
    rust_haystack.push_str(&expanded);
    let literals = comments_keep_strings(production);
    let mut found = Vec::new();
    for needle in needles {
        let haystack = if needle.starts_with("wasi:") {
            literals.as_str()
        } else {
            rust_haystack.as_str()
        };
        if haystack.contains(needle.as_str()) {
            found.push(needle.clone());
        }
    }
    found
}

fn source_hits(raw: &str, needles: &[String]) -> Vec<String> {
    let production = without_test_items(raw);
    production_source_hits(&production, needles)
}
