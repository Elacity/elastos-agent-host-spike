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
    code_only, declared_sources_from, enclosing_fn, production_sources_from, start_census_roots,
    without_test_items,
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
    scan_production_sources_with(sources, needles, &Bindings::new())
}

/// Scan with every alias the census files declare, plus `seed` (manifest
/// renames), so `pub use tokio::net as n;` in one file still resolves where
/// another file writes `crate::a::n::TcpSocket`.
fn scan_production_sources_with(
    sources: &BTreeMap<String, String>,
    needles: &[String],
    seed: &Bindings,
) -> BTreeMap<String, Vec<String>> {
    let mut bindings = seed.clone();
    for production in sources.values() {
        collect_bindings(&code_only(production), &mut bindings);
    }
    let bindings = networking_bindings(&bindings, needles);
    let mut hits = BTreeMap::new();
    for (file, production) in sources {
        let mut found = production_source_hits_with(production, needles, &bindings);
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

fn is_approved_loopback_reqwest_site(source: &str) -> bool {
    let code = code_only(source);
    let reqwest = needle(&["req", "west"]);
    if code.matches(reqwest.as_str()).count() != 1 {
        return false;
    }
    let Some(at) = code.find(reqwest.as_str()) else {
        return false;
    };
    if enclosing_fn(&code, at) != "handle_remote_request_with_audit_dir" {
        return false;
    }
    let Some(fn_at) = code[..at].rfind("fn handle_remote_request_with_audit_dir") else {
        return false;
    };
    if normalized_statement_at(&code, at).as_deref()
        != Some(approved_loopback_client_statement().as_str())
    {
        return false;
    }
    let Some(open) = code[fn_at..at].find('{').map(|rel| fn_at + rel) else {
        return false;
    };
    let Some(close) = closing_brace(&code, open) else {
        return false;
    };
    // Join arguments live in string literals, which `code_only` masks.
    // Keep those literals so the destination check can read them.
    let kept = comments_keep_strings(source);
    loopback_base_is_enforced(&kept[open..=close], at - open)
}

/// The `}` that closes the `{` at `open`.
fn closing_brace(code: &str, open: usize) -> Option<usize> {
    let mut depth = 0usize;
    for (i, byte) in code.bytes().enumerate().skip(open) {
        match byte {
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
    }
    None
}

/// Positions where `name` stands alone as an identifier in `text`.
fn token_positions(text: &str, name: &str) -> Vec<usize> {
    text.match_indices(name)
        .map(|(at, _)| at)
        .filter(|at| keyword_at(text, *at, name))
        .collect()
}

/// The end of the statement that starts at or after `from`: its `;` at
/// bracket depth zero, or the end of `text`.
fn statement_end(text: &str, from: usize) -> usize {
    let mut depth = 0i32;
    for (i, byte) in text.bytes().enumerate().skip(from) {
        match byte {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => {
                if depth == 0 {
                    return i;
                }
                depth -= 1;
            }
            b';' if depth == 0 => return i,
            _ => {}
        }
    }
    text.len()
}

fn squeezed(text: &str) -> String {
    text.split_whitespace().collect()
}

/// The contents of a `"..."` literal, or `None` when the text is not one
/// plain literal. Escapes fail closed: a join path in this census is ASCII.
fn quoted_ascii_literal(text: &str) -> Option<&str> {
    let inner = text.strip_prefix('"')?;
    let end = inner.find('"')?;
    if end + 1 != inner.len() {
        return None;
    }
    let path = &inner[..end];
    (!path.contains('\\')).then_some(path)
}

/// The first `"..."` literal in `text`, used for `format!("...", ...)`.
fn quoted_ascii_literal_prefix(text: &str) -> Option<&str> {
    let inner = text.strip_prefix('"')?;
    let end = inner.find('"')?;
    let path = &inner[..end];
    (!path.contains('\\')).then_some(path)
}

/// True when a join path cannot replace the validated loopback host.
/// `LoopbackHttpBaseUrl::join` forwards to `Url::join`, which treats a
/// scheme or a `//` prefix as a new destination. A format hole with no
/// relative prefix (`"{}"`) is refused because the runtime value is unknown.
fn relative_join_path(path: &str) -> bool {
    if path.contains(':') || path.contains('\\') || path.starts_with("//") {
        return false;
    }
    let trimmed = path.trim_start_matches('/');
    if trimmed.is_empty() {
        return true;
    }
    if trimmed == "{}" || trimmed.starts_with("{}") {
        return false;
    }
    true
}

/// True when `inner` is a relative path literal or a `format!` whose
/// literal prefix cannot leave the loopback base.
fn join_destination_stays_on_base(inner: &str) -> bool {
    let inner = inner.trim();
    let inner = inner.strip_prefix('&').unwrap_or(inner).trim();
    if let Some(path) = quoted_ascii_literal(inner) {
        return relative_join_path(path);
    }
    let Some(rest) = inner.strip_prefix("format!(") else {
        return false;
    };
    quoted_ascii_literal_prefix(rest.trim_start()).is_some_and(relative_join_path)
}

/// True when `arg` is exactly `base.join(..)`, with an optional `?`, and
/// the join argument is a relative path that stays on the loopback base.
/// Deleting the destination check fails `census_pins_one_loopback_reqwest_client`.
fn is_base_join(arg: &str, base: &str) -> bool {
    let call = format!("{base}.join(");
    let Some(rest) = arg.strip_prefix(&call) else {
        return false;
    };
    let mut depth = 1i32;
    for (i, c) in rest.char_indices() {
        match c {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return matches!(&rest[i + 1..], "" | "?")
                        && join_destination_stays_on_base(&rest[..i]);
                }
            }
            _ => {}
        }
    }
    false
}

/// True when `rhs` is `base.join(..)?`, or a `match base.join(..)` whose `Ok`
/// arm yields the URL and whose `Err` arm returns.
fn is_joined_url(rhs: &str, base: &str) -> bool {
    if is_base_join(rhs, base) {
        return true;
    }
    let Some(scrutinee) = rhs.strip_prefix("match") else {
        return false;
    };
    let Some(arms_at) = scrutinee.find("{Ok(") else {
        return false;
    };
    if !is_base_join(&scrutinee[..arms_at], base) {
        return false;
    }
    let arms = &scrutinee[arms_at..];
    let Some((ok_name, rest)) = arms["{Ok(".len()..].split_once(")=>") else {
        return false;
    };
    let Some(err_arm) = rest.strip_prefix(&format!("{ok_name},Err(")) else {
        return false;
    };
    err_arm.contains("return") && err_arm.matches("=>").count() == 1
}

/// The census keeps the property the loopback exception rests on: the one
/// client sends only to URLs joined from the bound `LoopbackHttpBaseUrl`.
/// The parse result must be bound and kept, every later binding of that name
/// must come from it, and every client call must take `base.join(..)` or a
/// URL bound from it. Accepting a discarded parse fails
/// `census_pins_one_loopback_reqwest_client`.
fn loopback_base_is_enforced(body: &str, client_at: usize) -> bool {
    let parse = "LoopbackHttpBaseUrl::parse(";
    if body.matches(parse).count() != 1 {
        return false;
    }
    let Some(parse_at) = body.find(parse) else {
        return false;
    };
    let start = body[..parse_at].rfind([';', '{', '}']).map_or(0, |i| i + 1);
    let binding = body[start..parse_at].split_whitespace().collect::<Vec<_>>();
    let base = match binding.as_slice() {
        ["let", name, "="] if parse_at < client_at => *name,
        _ => return false,
    };
    if base.starts_with('_') || parse_ident(base, 0).map(|(end, _)| end) != Some(base.len()) {
        return false;
    }
    base_uses_are_derived(body, base) && client_calls_use_base(body, base, client_at)
}

/// Every place `base` appears reads the validated value or rebinds the name
/// from it. Any other shape (a closure or tuple pattern, a function argument,
/// an `Ok(base)` pattern on another value) fails closed.
fn base_uses_are_derived(body: &str, base: &str) -> bool {
    let parse = "LoopbackHttpBaseUrl::parse(";
    token_positions(body, base).into_iter().all(|at| {
        let before = body[..at].trim_end();
        let after = body[at + base.len()..].trim_start();
        if before.ends_with("let") && after.starts_with('=') && !after.starts_with("==") {
            let rhs_at = at + base.len() + body[at + base.len()..].find('=').unwrap_or(0) + 1;
            let rhs = squeezed(&body[rhs_at..statement_end(body, rhs_at)]);
            return rhs.starts_with(parse)
                || (!token_positions(&rhs, base).is_empty()
                    && !rhs.contains("::parse(")
                    && token_positions(&rhs, "Url").is_empty());
        }
        if before.ends_with("Ok(") && after.starts_with(')') {
            let arrow = after[1..].trim_start().starts_with("=>");
            let scrutinee = before.rfind("match").map(|m| squeezed(&before[m + 5..]));
            return arrow && scrutinee.as_deref() == Some(&format!("{base}{{Ok(")[..]);
        }
        after.starts_with(".join(")
            || after.starts_with('?')
            || (before.ends_with('{') && after.starts_with('}'))
            || (before.ends_with("=>") && (after.starts_with(',') || after.starts_with('}')))
            || (before.ends_with("match") && after.starts_with('{'))
    })
}

/// Every use of `client` after its binding is one request call whose URL is
/// `base.join(..)` or a name bound only from it.
fn client_calls_use_base(body: &str, base: &str, client_at: usize) -> bool {
    let Some(binding_end) = body[client_at..].find(';').map(|rel| client_at + rel) else {
        return false;
    };
    let calls: Vec<usize> = token_positions(body, "client")
        .into_iter()
        .filter(|at| *at > binding_end)
        .collect();
    !calls.is_empty()
        && calls.into_iter().all(|at| {
            let after = squeezed(&body[at + "client".len()..statement_end(body, at)]);
            let Some(call) = [".get(", ".post(", ".put(", ".patch(", ".delete(", ".head("]
                .iter()
                .find_map(|method| after.strip_prefix(method))
            else {
                return false;
            };
            let Some(arg_end) = closing_paren(call) else {
                return false;
            };
            let arg = &call[..arg_end];
            is_base_join(arg, base) || url_is_bound_from_base(body, arg, base)
        })
}

/// The index of the `)` that closes a call whose `(` was just consumed.
fn closing_paren(text: &str) -> Option<usize> {
    let mut depth = 1i32;
    for (i, c) in text.char_indices() {
        match c {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
    }
    None
}

/// True when `name` is bound in `body` only by `let name = <base.join(..)>`
/// and otherwise appears only as a method argument or inside that binding.
fn url_is_bound_from_base(body: &str, name: &str, base: &str) -> bool {
    if parse_ident(name, 0).map(|(end, _)| end) != Some(name.len()) {
        return false;
    }
    let mut bindings = Vec::new();
    for at in token_positions(body, name) {
        if bindings.iter().any(|(start, end)| at > *start && at < *end) {
            continue;
        }
        let before = body[..at].trim_end();
        let after = body[at + name.len()..].trim_start();
        if before.ends_with("let") && after.starts_with('=') && !after.starts_with("==") {
            let rhs_at = at + name.len() + body[at + name.len()..].find('=').unwrap_or(0) + 1;
            let end = statement_end(body, rhs_at);
            if !is_joined_url(&squeezed(&body[rhs_at..end]), base) {
                return false;
            }
            bindings.push((at, end));
            continue;
        }
        // Only a method argument such as `.post(url)` reads the URL; a
        // pattern such as `Some(url) =>` would rebind it and fails closed.
        let method = before.strip_suffix('(').map(str::trim_end).unwrap_or("");
        let receiver_dot = method.trim_end_matches(|c: char| c.is_ascii_alphanumeric() || c == '_');
        if !(after.starts_with(')')
            && receiver_dot.trim_end().ends_with('.')
            && receiver_dot.len() < method.len())
        {
            return false;
        }
    }
    !bindings.is_empty()
}

fn allow_loopback_reqwest(file: &str, production: &str, found: &mut Vec<String>) {
    let reqwest = needle(&["req", "west"]);
    if file != "elastos-server/src/resource_bridge.rs" || !found.contains(&reqwest) {
        return;
    }
    if is_approved_loopback_reqwest_site(production) {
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
    let workspace_path = crates
        .parent()
        .expect("workspace directory")
        .join("Cargo.toml");
    let workspace = fs::read_to_string(&workspace_path)
        .unwrap_or_else(|err| panic!("read {}: {err}", workspace_path.display()));
    // A renamed dependency is an alias too: `t = { package = "tokio" }`
    // makes `t::net` mean `tokio::net` in that crate's files.
    let mut renames = Bindings::new();
    for name in [
        "elastos-server/Cargo.toml",
        "elastos-compute/Cargo.toml",
        "elastos-component-worker/Cargo.toml",
    ] {
        let path = crates.join(name);
        let text = fs::read_to_string(&path).unwrap_or_else(|err| panic!("read {name}: {err}"));
        manifest_rename_bindings(&text, Some(&workspace), &mut renames);
    }
    let hits = scan_production_sources_with(&sources, &forbidden_source_needles(), &renames);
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
        let linked_sources = production_sources_from(&crate_dir, linked_roots);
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
    assert!(
        is_approved_loopback_reqwest_site(&production),
        "resource_bridge.rs must keep the single approved loopback client expression in handle_remote_request_with_audit_dir"
    );

    let client_line = concat!(
        "    let client = crate::tls_provider::req",
        "west_client();\n"
    );
    let site = |body: &str| {
        format!("async fn handle_remote_request_with_audit_dir(api_url: &str) {{\n{body}}}\n")
    };
    let passes = |body: &str| is_approved_loopback_reqwest_site(&site(body));

    let direct_client = concat!(
        "    let api_base = LoopbackHttpBaseUrl::parse(api_url)?;\n",
        "    let client = req",
        "west::Client::new();\n",
        "    let _ = client.post(api_base.join(\"/x\")?);\n",
    );
    assert!(
        !passes(direct_client),
        "raw reqwest::Client::new() inside handle_remote_request_with_audit_dir must not pass"
    );

    let direct_get = concat!(
        "    let api_base = LoopbackHttpBaseUrl::parse(api_url)?;\n",
        "    let _ = req",
        "west::get(\"http://example.invalid\").await;\n",
    );
    assert!(
        !passes(direct_get),
        "reqwest::get inside handle_remote_request_with_audit_dir must not pass"
    );

    let without_loopback_parse =
        format!("{client_line}    let _ = client.post(api_base.join(\"/x\")?);\n");
    assert!(
        !passes(&without_loopback_parse),
        "client without LoopbackHttpBaseUrl::parse must not pass"
    );

    let approved_body = format!(
        concat!(
            "    let api_base = LoopbackHttpBaseUrl::parse(api_url)?;\n",
            "{}",
            "    let url = match api_base.join(\"/api/provider\") {{\n",
            "        Ok(url) => url,\n",
            "        Err(err) => {{\n",
            "            return Err(err);\n",
            "        }}\n",
            "    }};\n",
            "    let _ = client\n",
            "        .post(url)\n",
            "        .send()\n",
            "        .await;\n",
            "    let _ = client.get(api_base.join(\"/api/capability\")?).send().await;\n",
        ),
        client_line
    );
    assert!(passes(&approved_body), "approved loopback client must pass");

    let wrong_fn =
        site(&approved_body).replace("handle_remote_request_with_audit_dir", "other_handler");
    assert!(
        !is_approved_loopback_reqwest_site(&wrong_fn),
        "approved expression outside handle_remote_request_with_audit_dir must not pass"
    );

    // The parse must be bound and enforced. Each case is a client that can
    // reach a URL the validated base did not produce.
    let parse = "    let api_base = LoopbackHttpBaseUrl::parse(api_url)?;\n";
    let unenforced = [
        (
            "discarded parse result",
            format!(
                "    let _ = LoopbackHttpBaseUrl::parse(api_url);\n{client_line}    let _ = client.get(\"http://example.invalid\");\n"
            ),
        ),
        (
            "discarded parse result with no request",
            format!("    let _ = LoopbackHttpBaseUrl::parse(api_url);\n{client_line}"),
        ),
        (
            "bound base never used",
            format!("{parse}{client_line}    let _ = client.get(\"http://example.invalid\");\n"),
        ),
        (
            "URL from another parser",
            format!(
                "{parse}{client_line}    let url = Url::parse(\"http://example.invalid\")?;\n    let _ = client.post(url);\n"
            ),
        ),
        (
            "base rebound to another value",
            format!(
                "{parse}    let api_base = Url::parse(\"http://example.invalid\")?;\n{client_line}    let _ = client.post(api_base.join(\"/x\")?);\n"
            ),
        ),
        (
            "base rebound by a pattern",
            format!(
                "{parse}{client_line}    if let Some(api_base) = other {{\n        let _ = client.post(api_base.join(\"/x\")?);\n    }}\n"
            ),
        ),
        (
            "joined URL replaced by a pattern",
            format!(
                "{parse}{client_line}    let url = api_base.join(\"/x\")?;\n    if let Some(url) = other {{\n        let _ = client.post(url);\n    }}\n"
            ),
        ),
        (
            "joined URL joined again",
            format!(
                "{parse}{client_line}    let _ = client.post(api_base.join(\"/x\")?.join(\"http://example.invalid\")?);\n"
            ),
        ),
        (
            "client handed away",
            format!(
                "{parse}{client_line}    send_anywhere(&client);\n    let _ = client.post(api_base.join(\"/x\")?);\n"
            ),
        ),
        (
            "parse after the client",
            format!(
                "{client_line}{parse}    let _ = client.post(api_base.join(\"/x\")?);\n"
            ),
        ),
        (
            "mutable base",
            format!(
                "    let mut api_base = LoopbackHttpBaseUrl::parse(api_url)?;\n{client_line}    let _ = client.post(api_base.join(\"/x\")?);\n"
            ),
        ),
        (
            "absolute join argument",
            format!(
                "{parse}{client_line}    let _ = client.post(api_base.join(\"http://example.invalid\")?);\n"
            ),
        ),
        (
            "mixed-case absolute join argument",
            format!(
                "{parse}{client_line}    let _ = client.post(api_base.join(\"HTTP://example.invalid\")?);\n"
            ),
        ),
        (
            "scheme-relative join argument",
            format!(
                "{parse}{client_line}    let _ = client.post(api_base.join(\"//example.invalid/x\")?);\n"
            ),
        ),
        (
            "format join of an absolute URL",
            format!(
                "{parse}{client_line}    let _ = client.post(api_base.join(&format!(\"http://{{}}\", host))?);\n"
            ),
        ),
        (
            "IPv6 absolute join argument",
            format!(
                "{parse}{client_line}    let _ = client.post(api_base.join(\"http://[::1]/x\")?);\n"
            ),
        ),
        (
            "scheme-relative IPv6 join argument",
            format!(
                "{parse}{client_line}    let _ = client.post(api_base.join(\"//[::1]/x\")?);\n"
            ),
        ),
        (
            "bare format hole join argument",
            format!(
                "{parse}{client_line}    let _ = client.post(api_base.join(&format!(\"{{}}\", path))?);\n"
            ),
        ),
        (
            "backslash join argument",
            format!(
                "{parse}{client_line}    let _ = client.post(api_base.join(\"\\\\example.invalid\")?);\n"
            ),
        ),
    ];
    for (case, body) in unenforced {
        assert!(!passes(&body), "{case} must not pass:\n{body}");
    }

    // Relative joins stay on the validated loopback host, including query,
    // fragment, dot segments, empty path, and mixed-case path text.
    let relative_ok = [
        ("empty join path", "\"\""),
        ("slash join path", "\"/\""),
        ("dot join path", "\".\""),
        ("dot-dot join path", "\"..\""),
        ("query join path", "\"?x=1\""),
        ("fragment join path", "\"#frag\""),
        ("mixed-case relative join path", "\"/Api/Foo\""),
        (
            "relative format join",
            "&format!(\"/api/provider/{}/{}\", scheme, operation)",
        ),
    ];
    for (case, arg) in relative_ok {
        let body = format!("{parse}{client_line}    let _ = client.post(api_base.join({arg})?);\n");
        assert!(passes(&body), "{case} must pass:\n{body}");
    }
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
    if at >= bytes.len() {
        return None;
    }
    // Same tokens as the module walker: `r#name` is stored without `r#`.
    let start = if bytes[at] == b'r'
        && bytes.get(at + 1) == Some(&b'#')
        && bytes
            .get(at + 2)
            .is_some_and(|b| b.is_ascii_alphabetic() || *b == b'_')
    {
        at + 2
    } else if bytes[at].is_ascii_alphabetic() || bytes[at] == b'_' {
        at
    } else {
        return None;
    };
    let mut end = start + 1;
    while end < bytes.len() && ident_byte(bytes[end]) {
        end += 1;
    }
    Some((end, &text[start..end]))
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

/// One name a `use` tree brings in: its full path, and the local name it
/// binds (`None` for a glob or `as _`).
struct UseItem {
    path: String,
    binding: Option<String>,
    glob: bool,
}

fn parse_use_tree(text: &str, at: usize, prefix: &str, out: &mut Vec<UseItem>) -> Option<usize> {
    let mut cursor = skip_ws(text, at);
    let bytes = text.as_bytes();
    if prefix.is_empty() && text[cursor..].starts_with("::") {
        cursor = skip_ws(text, cursor + 2);
    }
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
            out.push(UseItem {
                path: prefix.to_string(),
                binding: None,
                glob: true,
            });
        }
        return Some(cursor + 1);
    }
    let (mut cursor, first) = parse_ident(text, cursor)?;
    let mut path = join_use_path(prefix, first);
    loop {
        cursor = skip_ws(text, cursor);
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
        // The local name: the alias after `as`, else the last segment. An
        // alias must be kept, or `use tokio::net as n; n::TcpSocket` hides.
        let mut binding = path.rsplit("::").next().map(str::to_string);
        if text[cursor..].starts_with("as") && bytes.get(cursor + 2).is_none_or(|b| !ident_byte(*b))
        {
            let (next, alias) = parse_ident(text, skip_ws(text, cursor + 2))?;
            binding = (alias != "_").then(|| alias.to_string());
            cursor = next;
        }
        out.push(UseItem {
            path,
            binding,
            glob: false,
        });
        return Some(cursor);
    }
}

fn parse_use_statement(text: &str, use_at: usize) -> Option<(usize, Vec<UseItem>)> {
    let mut cursor = skip_ws(text, use_at + 3);
    let mut items = Vec::new();
    cursor = parse_use_tree(text, cursor, "", &mut items)?;
    cursor = skip_ws(text, cursor);
    if text.as_bytes().get(cursor) != Some(&b';') {
        return None;
    }
    Some((cursor + 1, items))
}

fn keyword_at(text: &str, at: usize, word: &str) -> bool {
    if !text[at..].starts_with(word) {
        return false;
    }
    let bytes = text.as_bytes();
    let before_ok = at == 0 || (!ident_byte(bytes[at - 1]) && !text[..at].ends_with("r#"));
    let after = at + word.len();
    let after_ok = after >= bytes.len() || !ident_byte(bytes[after]);
    before_ok && after_ok
}

/// Every name every `use` statement in `code` brings in. A `use` that this
/// parser cannot read panics, so no import form can hide a path. Deleting the
/// expansion fails `census_sees_grouped_tokio_and_libc_imports`; going back
/// to skipping unread statements fails `census_panics_on_unparsed_use`.
fn use_items(code: &str) -> Vec<UseItem> {
    let mut out = Vec::new();
    let mut at = 0;
    while let Some(rel) = code[at..].find("use") {
        let use_at = at + rel;
        at = use_at + 3;
        if !keyword_at(code, use_at, "use") {
            continue;
        }
        // `impl Trait + use<'a>` captures lifetimes; it imports nothing.
        if code.as_bytes().get(skip_ws(code, at)) == Some(&b'<') {
            continue;
        }
        let (end, items) = parse_use_statement(code, use_at)
            .unwrap_or_else(|| panic!("unparsed use tree at byte {use_at}"));
        out.extend(items);
        at = end;
    }
    out
}

/// `extern crate name as alias;` bindings in `code`.
fn extern_crate_bindings(code: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut at = 0;
    while let Some(rel) = code[at..].find("extern") {
        let extern_at = at + rel;
        at = extern_at + "extern".len();
        let crate_at = skip_ws(code, at);
        if !keyword_at(code, extern_at, "extern") || !keyword_at(code, crate_at, "crate") {
            continue;
        }
        let (end, name) = parse_ident(code, skip_ws(code, crate_at + "crate".len()))
            .unwrap_or_else(|| unparsed_extern_crate(extern_at));
        let mut cursor = skip_ws(code, end);
        let mut alias = name;
        if keyword_at(code, cursor, "as") {
            let (next, local) = parse_ident(code, skip_ws(code, cursor + 2))
                .unwrap_or_else(|| unparsed_extern_crate(extern_at));
            alias = local;
            cursor = skip_ws(code, next);
        }
        if code.as_bytes().get(cursor) != Some(&b';') {
            unparsed_extern_crate(extern_at);
        }
        let target = if name == "self" { "crate" } else { name };
        out.push((alias.to_string(), target.to_string()));
        at = cursor + 1;
    }
    out
}

fn unparsed_extern_crate(at: usize) -> ! {
    panic!("unparsed extern crate at byte {at}")
}

/// Local names and the paths they stand for, from `use`, `extern crate`
/// and Cargo dependency renames.
type Bindings = BTreeMap<String, BTreeSet<String>>;

fn collect_bindings(code: &str, bindings: &mut Bindings) {
    for item in use_items(code) {
        if let (false, Some(name)) = (item.glob, item.binding) {
            bindings.entry(name).or_default().insert(item.path);
        }
    }
    for (alias, target) in extern_crate_bindings(code) {
        bindings.entry(alias).or_default().insert(target);
    }
}

/// Production dependencies renamed in a manifest, as Rust names: a
/// `net2 = { package = "tokio" }` entry makes `net2::net` mean `tokio::net`.
fn manifest_rename_bindings(manifest: &str, workspace: Option<&str>, bindings: &mut Bindings) {
    let value: toml::Value = toml::from_str(manifest).expect("Cargo.toml parses");
    let workspace: Option<toml::Value> =
        workspace.map(|text| toml::from_str(text).expect("workspace Cargo.toml parses"));
    for dep in production_dependencies(&value, workspace.as_ref()) {
        if dep.key != dep.package {
            bindings
                .entry(dep.key.replace('-', "_"))
                .or_default()
                .insert(dep.package.replace('-', "_"));
        }
    }
}

fn joined_path(head: &str, tail: &[&str]) -> String {
    std::iter::once(head)
        .chain(tail.iter().copied())
        .collect::<Vec<_>>()
        .join("::")
}

/// Alias passes before resolution must have settled. Each pass doubles the
/// chain length it follows, so a real tree settles in a handful.
const ALIAS_PASSES: usize = 64;

/// Targets one name may resolve to before resolution counts as runaway.
const ALIAS_TARGETS: usize = 1024;

/// The bindings that can name a forbidden path: their target, after alias
/// chains such as `use tokio as t; use t::net as n;` are followed to a fixed
/// point, is a prefix of a path needle. Every other binding is dropped,
/// which keeps the rewrite below small. A name never rewrites its own
/// target (`use log::log;` names the crate), and resolution that has not
/// settled after `ALIAS_PASSES` panics with the names still changing, so a
/// cycle or an over-long chain fails instead of passing half-resolved.
/// Stopping early fails `census_follows_long_alias_chains_to_a_fixed_point`
/// and `census_panics_on_cyclic_aliases`.
fn networking_bindings(bindings: &Bindings, needles: &[String]) -> Bindings {
    let path_needles: Vec<&String> = needles.iter().filter(|n| n.contains("::")).collect();
    let names_a_needle = |target: &String| {
        let module = format!("{target}::");
        path_needles.iter().any(|n| n.starts_with(&module))
    };
    let mut resolved = bindings.clone();
    let mut changing = Vec::new();
    for _ in 0..ALIAS_PASSES {
        // A later segment is a name inside a module, so only a networking
        // re-export (`pub use tokio::net as n;`) may stand for it there.
        let networking: BTreeSet<String> = resolved
            .iter()
            .filter(|(_, targets)| targets.iter().any(names_a_needle))
            .map(|(name, _)| name.clone())
            .collect();
        let mut next = resolved.clone();
        for (name, targets) in next.iter_mut() {
            let mut grown = targets.clone();
            for target in targets.iter() {
                let segments: Vec<&str> = target.split("::").collect();
                for (k, segment) in segments.iter().enumerate() {
                    if *segment == name.as_str() || (k > 0 && !networking.contains(*segment)) {
                        continue;
                    }
                    for head in resolved.get(*segment).into_iter().flatten() {
                        grown.insert(joined_path(head, &segments[k + 1..]));
                    }
                }
            }
            *targets = grown;
        }
        changing = next
            .iter()
            .filter(|(name, targets)| resolved.get(*name) != Some(*targets))
            .map(|(name, _)| name.clone())
            .collect();
        resolved = next;
        if changing.is_empty() {
            break;
        }
        // A cycle grows its targets without end; stop it before it fills
        // memory and report it the same way as a chain that never settles.
        let runaway = resolved.values().any(|targets| {
            targets.len() > ALIAS_TARGETS
                || targets
                    .iter()
                    .any(|t| t.matches("::").count() >= ALIAS_PASSES)
        });
        if runaway {
            break;
        }
    }
    if !changing.is_empty() {
        panic!(
            "alias resolution did not settle within {ALIAS_PASSES} passes and {ALIAS_TARGETS} targets: {changing:?}"
        );
    }
    resolved
        .into_iter()
        .filter_map(|(name, targets)| {
            let kept: BTreeSet<String> = targets.into_iter().filter(names_a_needle).collect();
            (!kept.is_empty()).then_some((name, kept))
        })
        .collect()
}

/// Every `a::b::c` path in `code`, with any space around `::` removed.
fn code_paths(code: &str) -> Vec<Vec<&str>> {
    let bytes = code.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if i > 0 && ident_byte(bytes[i - 1]) {
            i += 1;
            continue;
        }
        let Some((mut end, first)) = parse_ident(code, i) else {
            i += 1;
            continue;
        };
        let mut segments = vec![first];
        loop {
            let after = skip_ws(code, end);
            if !code[after..].starts_with("::") {
                break;
            }
            let Some((next, name)) = parse_ident(code, skip_ws(code, after + 2)) else {
                break;
            };
            segments.push(name);
            end = next;
        }
        if segments.len() > 1 {
            out.push(segments);
        }
        i = end;
    }
    out
}

/// `segments` joined, plus each rewrite of a networking binding in it.
fn resolved_paths(segments: &[&str], bindings: &Bindings) -> Vec<String> {
    let mut out = vec![segments.join("::")];
    for (k, segment) in segments.iter().enumerate() {
        for head in bindings.get(*segment).into_iter().flatten() {
            out.push(joined_path(head, &segments[k + 1..]));
        }
    }
    out
}

/// Paths the code names once aliases are followed, one per line. A glob
/// import of a module that holds a path needle adds that needle.
fn resolved_use_text(code: &str, bindings: &Bindings, needles: &[String]) -> String {
    let items = use_items(code);
    let mut paths: Vec<Vec<&str>> = code_paths(code);
    paths.extend(items.iter().map(|item| item.path.split("::").collect()));
    let mut out = String::new();
    for segments in &paths {
        for path in resolved_paths(segments, bindings) {
            out.push_str(&path);
            out.push('\n');
        }
    }
    for item in items.iter().filter(|item| item.glob) {
        let segments: Vec<&str> = item.path.split("::").collect();
        for path in resolved_paths(&segments, bindings) {
            let module = format!("{path}::");
            for hit in needles.iter().filter(|n| n.starts_with(&module)) {
                out.push_str(hit);
                out.push('\n');
            }
        }
    }
    out
}

fn production_source_hits(production: &str, needles: &[String]) -> Vec<String> {
    let mut bindings = Bindings::new();
    collect_bindings(&code_only(production), &mut bindings);
    production_source_hits_with(
        production,
        needles,
        &networking_bindings(&bindings, needles),
    )
}

/// Source hits with the census-wide networking bindings, so an alias
/// re-exported from one file still resolves in another. Deleting the alias
/// rewrite fails `census_resolves_networking_aliases`.
fn production_source_hits_with(
    production: &str,
    needles: &[String],
    bindings: &Bindings,
) -> Vec<String> {
    let code = code_only(production);
    let resolved = resolved_use_text(&code, bindings, needles);
    let mut rust_haystack = code;
    rust_haystack.push('\n');
    rust_haystack.push_str(&resolved);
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
/// walk that does not depend on the module walk. A symlinked folder panics:
/// this walk follows nothing clever.
fn rust_files_on_disk(path: &Path, out: &mut BTreeSet<PathBuf>) {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return;
    };
    if meta.file_type().is_symlink() && path.is_dir() {
        panic!("symlinked folder in a census tree: {}", path.display());
    }
    if path.is_dir() {
        let entries =
            fs::read_dir(path).unwrap_or_else(|err| panic!("read {}: {err}", path.display()));
        for entry in entries {
            let entry = entry.unwrap_or_else(|err| panic!("read {}: {err}", path.display()));
            rust_files_on_disk(&entry.path(), out);
        }
    } else if path.extension().and_then(|ext| ext.to_str()) == Some("rs") {
        out.insert(
            fs::canonicalize(path).unwrap_or_else(|err| panic!("{}: {err}", path.display())),
        );
    }
}

/// Path of `to_file` relative to the folder that holds `from_file`.
fn relative_from_file(from_file: &str, to_file: &str) -> String {
    let from_dir: Vec<&str> = from_file
        .rsplit_once('/')
        .map(|(dir, _)| dir.split('/').collect())
        .unwrap_or_default();
    let to_parts: Vec<&str> = to_file.split('/').collect();
    let mut shared = 0;
    while shared < from_dir.len() && shared < to_parts.len() && from_dir[shared] == to_parts[shared]
    {
        shared += 1;
    }
    let mut parts = vec![".."; from_dir.len() - shared];
    parts.extend_from_slice(&to_parts[shared..]);
    parts.join("/")
}

/// True when `text` holds `path` as a quoted load name.
fn text_quotes_path(text: &str, path: &str) -> bool {
    !path.is_empty() && text.contains(&format!("\"{path}\""))
}

/// True when a production source names `file` as a loadable path. Comments
/// are ignored; string literals stay, because `include!` and `#[path]`
/// carry the file name there. The match uses the path relative to each
/// production file, so `agent_plan.rs` in another folder is a different file.
fn production_names_file(reached: &BTreeMap<String, String>, file: &str) -> bool {
    reached.iter().any(|(from, production)| {
        let text = comments_keep_strings(production);
        let relative = relative_from_file(from, file);
        text_quotes_path(&text, file)
            || text_quotes_path(&text, &relative)
            || text_quotes_path(&text, &format!("./{relative}"))
    })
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
    let mut gaps = Vec::new();
    for file in &on_disk {
        let in_production = reached.contains_key(file);
        let test_only =
            !in_production && declared.contains_key(file) && !production_names_file(reached, file);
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
        let unreached =
            on_disk.contains(file) && !reached.contains_key(file) && !declared.contains_key(file);
        let outside = reached.contains_key(file) && !on_disk.contains(file);
        if !unreached && !outside {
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
    let roots = tripwire_production_roots(&crates);
    let mut trees = vec![
        crates.join("elastos-compute/src"),
        crates.join("elastos-component-worker/src"),
    ];
    for module in ["component", "resource_bridge", "provider_resource"] {
        trees.push(server.join(format!("{module}.rs")));
        trees.push(server.join(module));
    }
    assert_census_complete(
        &crates,
        &trees,
        &production_sources_from(&crates, roots.clone()),
        &declared_sources_from(&crates, roots),
        TRIPWIRE_PINS,
    );

    let roots = start_census_roots(&crates);
    let trees: Vec<PathBuf> = [
        "elastos-server",
        "elastos-runtime",
        "elastos-vz",
        "elastos-crosvm",
    ]
    .iter()
    .map(|name| crates.join(name).join("src"))
    .collect();
    assert_census_complete(
        &crates,
        &trees,
        &production_sources_from(&crates, roots.clone()),
        &declared_sources_from(&crates, roots),
        START_CENSUS_PINS,
    );
}

/// A module the walk cannot see makes the completeness check fail with that
/// file's path. Here `include!` is reached through an alias the walk does not
/// follow, so `src/hidden.rs` is never read.
#[test]
#[should_panic(expected = "unreached source file src/hidden.rs")]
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
    assert!(!reached.contains_key("src/hidden.rs"), "{reached:?}");
    assert_census_complete(
        dir.path(),
        &[src],
        &reached,
        &declared_sources_from(dir.path(), roots),
        &[],
    );
}

/// A file declared only through `#[cfg(test)]` is not independent evidence
/// that production cannot include it. The aliased `include!` here is the
/// same walker gap as `census_completeness_names_a_file_the_walk_skips`;
/// the test module would otherwise make completeness accept the file
/// without scanning its production contents.
/// Failing-first: `census_completeness_rejects_test_module_covering_a_missed_include`.
#[test]
#[should_panic(expected = "unreached source file src/hidden.rs")]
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
    assert!(!reached.contains_key("src/hidden.rs"), "{reached:?}");
    let declared = declared_sources_from(dir.path(), roots);
    assert!(declared.contains_key("src/hidden.rs"), "{declared:?}");
    assert_census_complete(dir.path(), &[src], &reached, &declared, &[]);
}

/// The same missed include written as `./hidden.rs` is still a production
/// load of that file. Completeness must refuse it even when a test module
/// also declares `hidden`.
#[test]
#[should_panic(expected = "unreached source file src/hidden.rs")]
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
    assert!(!reached.contains_key("src/hidden.rs"), "{reached:?}");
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
    assert!(stale.is_err(), "a stale pin must fail the check");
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
