//! Freeze both capsule call layers against docs/BUS_V2.md. Legacy and open
//! entries preserve existing behavior; they grant no new Bus v2 scope.
//! The independent no_tcpip_tripwire.rs keeps the no-TCP/IP boundary.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug)]
struct Token {
    value: String,
    quoted: bool,
}

fn tokens(source: &str) -> Vec<Token> {
    let bytes = source.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i].is_ascii_whitespace() {
            i += 1;
        } else if bytes[i..].starts_with(b"//") {
            i = bytes[i..]
                .iter()
                .position(|b| *b == b'\n')
                .map_or(bytes.len(), |n| i + n);
        } else if bytes[i..].starts_with(b"/*") {
            i += 2;
            while i + 1 < bytes.len() && !bytes[i..].starts_with(b"*/") {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
        } else if bytes[i] == b'"' {
            i += 1;
            let start = i;
            while i < bytes.len() {
                if bytes[i] == b'\\' {
                    i += 2;
                } else if bytes[i] == b'"' {
                    break;
                } else {
                    i += 1;
                }
            }
            out.push(Token {
                value: source[start..i].to_owned(),
                quoted: true,
            });
            i = (i + 1).min(bytes.len());
        } else if bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_' {
            let start = i;
            i += 1;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            out.push(Token {
                value: source[start..i].to_owned(),
                quoted: false,
            });
        } else {
            let value = if bytes[i..].starts_with(b"=>") {
                i += 2;
                "=>"
            } else {
                let start = i;
                i += 1;
                &source[start..i]
            };
            out.push(Token {
                value: value.to_owned(),
                quoted: false,
            });
        }
    }
    out
}

fn enclosed<'a>(input: &'a [Token], open: usize, left: &str, right: &str) -> &'a [Token] {
    assert_eq!(input[open].value, left);
    let mut depth = 0;
    for (i, token) in input.iter().enumerate().skip(open) {
        if token.value == left {
            depth += 1;
        } else if token.value == right {
            depth -= 1;
            if depth == 0 {
                return &input[open + 1..i];
            }
        }
    }
    panic!("unclosed source group at token {open}");
}

fn function_body<'a>(input: &'a [Token], name: &str) -> &'a [Token] {
    let start = input
        .windows(2)
        .position(|pair| pair[0].value == "fn" && pair[1].value == name)
        .unwrap_or_else(|| panic!("missing function {name}"));
    let open = (start + 2..input.len())
        .find(|i| input[*i].value == "{")
        .unwrap();
    enclosed(input, open, "{", "}")
}

fn quoted(input: &[Token]) -> BTreeSet<String> {
    input
        .iter()
        .filter(|token| token.quoted)
        .map(|token| token.value.clone())
        .collect()
}

fn source_tokens(file: &str) -> Vec<Token> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("src").join(file);
    tokens(&fs::read_to_string(path).unwrap())
}

fn localhost_operations(input: &[Token]) -> BTreeSet<String> {
    let name = ["LOCALHOST", "OPERATIONS"].join("_");
    let start = input.iter().position(|token| token.value == name).unwrap();
    let equals = (start..input.len())
        .find(|i| input[*i].value == "=")
        .unwrap();
    let open = (equals..input.len())
        .find(|i| input[*i].value == "[")
        .unwrap();
    let table = enclosed(input, open, "[", "]");
    let row_ctor = ["localhost", "op"].join("_");
    table
        .windows(3)
        .filter(|part| part[0].value == row_ctor && part[1].value == "(" && part[2].quoted)
        .map(|part| part[2].value.clone())
        .collect()
}

/// Split the arms of `match <scrutinee> { ... }` into (pattern, body) pairs.
/// A scrutinee that does not occur in the body yields no arms.
fn match_arms<'a>(body: &'a [Token], scrutinee: &str) -> Vec<(&'a [Token], &'a [Token])> {
    let Some(open) = body
        .windows(3)
        .position(|part| {
            part[0].value == "match" && part[1].value == scrutinee && part[2].value == "{"
        })
        .map(|i| i + 2)
    else {
        return Vec::new();
    };
    let input = enclosed(body, open, "{", "}");
    let mut arms = Vec::new();
    let mut start = 0;
    let mut depth = 0;
    for (i, token) in input.iter().enumerate() {
        match token.value.as_str() {
            "{" | "(" | "[" => depth += 1,
            "}" | ")" | "]" => {
                depth -= 1;
                // Rust permits a block arm without a trailing comma.
                if token.value == "}"
                    && depth == 0
                    && input
                        .get(i + 1)
                        .is_some_and(|next| next.quoted || next.value == "_")
                {
                    let arm = &input[start..=i];
                    if let Some(arrow) = arm.iter().position(|item| item.value == "=>") {
                        arms.push((&arm[..arrow], &arm[arrow + 1..]));
                    }
                    start = i + 1;
                }
            }
            "," if depth == 0 => {
                let arm = &input[start..i];
                if let Some(arrow) = arm.iter().position(|token| token.value == "=>") {
                    arms.push((&arm[..arrow], &arm[arrow + 1..]));
                }
                start = i + 1;
            }
            _ => {}
        }
    }
    arms
}

fn mapped_pairs() -> BTreeMap<String, BTreeSet<String>> {
    mapped_pairs_from(&source_tokens("provider_resource.rs"))
}

fn mapped_pairs_from(source: &[Token]) -> BTreeMap<String, BTreeSet<String>> {
    let map_name = ["provider", "operation", "action"].join("_");
    let body = function_body(source, &map_name);
    let mut result = BTreeMap::new();
    for (pattern, action) in match_arms(body, "scheme") {
        let schemes = quoted(pattern);
        if schemes.is_empty() {
            // A scheme arm without a string literal must be the one-token
            // wildcard arm. A named const would silently hide a scheme from
            // this count, so anything else is an error, not a skip.
            assert!(
                pattern.len() == 1 && pattern[0].value == "_",
                "scheme arm has no string literal and is not the wildcard arm: {pattern:?}"
            );
            continue;
        }
        let helper = action
            .windows(2)
            .find(|part| part[0].value.ends_with("_action") && part[1].value == "(")
            .map(|part| part[0].value.as_str());
        let localhost_helper = ["localhost", "op", "required", "action"].join("_");
        let mut ops = match helper {
            Some(name) if name == localhost_helper => localhost_operations(source),
            Some(name) => quoted(function_body(source, name)),
            None => quoted(action),
        };
        ops.extend(quoted(action));
        assert!(
            !ops.is_empty(),
            "mapping arm has no operations: {schemes:?}"
        );
        for scheme in schemes {
            assert!(result.insert(scheme, ops.clone()).is_none());
        }
    }
    result
}

/// First-party provider manifests live in more than one folder (today
/// `capsules/` and `elastos/capsules/`), so the scan walks the repository at
/// run time. The walk skips VCS data, dependency caches and build output
/// (`.git`, `node_modules`, `target`, `target-build`), the `lab/` and
/// `examples/` trees, and test fixture folders (`fixtures`, `testdata`):
/// those carry no shipping first-party provider. A manifest joins the count
/// only with `role: "provider"` and `author: "elastos"`. The manifests used
/// are printed, one per line, with the scheme each declares.
fn manifests() -> BTreeMap<String, BTreeSet<String>> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let mut paths = Vec::new();
    collect_manifest_paths(&root, &mut paths);
    paths.sort();
    let mut result: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut used = Vec::new();
    for path in &paths {
        let manifest: serde_json::Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
        if manifest["role"] != "provider" || manifest["author"] != "elastos" {
            continue;
        }
        let Some(capabilities) = manifest
            .pointer("/authority/capabilities")
            .and_then(|v| v.as_array())
        else {
            continue;
        };
        let Some(provides) = manifest.get("provides").and_then(|v| v.as_str()) else {
            continue;
        };
        let scheme = if let Some(rest) = provides.strip_prefix("elastos://") {
            rest.split('/').next().unwrap().to_owned()
        } else if provides.starts_with("localhost://WebSpaces/") {
            "webspace".to_owned()
        } else if provides == "localhost://*" {
            "localhost".to_owned()
        } else {
            panic!("unknown first-party provider scheme in {}", path.display());
        };
        used.push(format!(
            "{} -> {scheme}",
            path.strip_prefix(&root).unwrap().display()
        ));
        let ops = result.entry(scheme).or_default();
        for capability in capabilities {
            for op in capability["operations"].as_array().unwrap() {
                ops.insert(op.as_str().unwrap().to_owned());
            }
        }
    }
    println!("first-party provider manifests used ({}):", used.len());
    for entry in &used {
        println!("  {entry}");
    }
    result
}

fn collect_manifest_paths(dir: &Path, out: &mut Vec<PathBuf>) {
    const SKIP: [&str; 8] = [
        ".git",
        "node_modules",
        "target",
        "target-build",
        "lab",
        "examples",
        "fixtures",
        "testdata",
    ];
    for entry in fs::read_dir(dir).unwrap() {
        let entry = entry.unwrap();
        let name = entry.file_name();
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_dir() {
            if SKIP.contains(&name.to_str().unwrap_or("")) {
                continue;
            }
            collect_manifest_paths(&entry.path(), out);
        } else if kind.is_file() && name == "capsule.json" {
            out.push(entry.path());
        }
    }
}

fn pairs(table: &BTreeMap<String, BTreeSet<String>>) -> BTreeSet<(String, String)> {
    table
        .iter()
        .flat_map(|(scheme, ops)| ops.iter().map(|op| (scheme.clone(), op.clone())))
        .collect()
}

fn print_table(table: &BTreeMap<String, BTreeSet<String>>) {
    for (scheme, ops) in table {
        println!("{scheme}: {}", ops.len());
    }
    println!(
        "TOTAL: {} schemes, {} pairs",
        table.len(),
        pairs(table).len()
    );
}

/// Each row names every operation, its action, class and owner/reason.
fn closed_list(layer: &str) -> BTreeMap<String, BTreeSet<String>> {
    let contract = include_str!("../../../../docs/BUS_V2.md");
    let mut result = BTreeMap::<String, BTreeSet<String>>::new();
    for row in contract.lines().filter(|line| line.starts_with('|')) {
        let columns: Vec<_> = row.split('|').map(str::trim).collect();
        if columns.get(1) != Some(&layer) {
            continue;
        }
        assert_eq!(columns.len(), 8, "invalid closed-list row: {row}");
        assert!(matches!(
            columns[2],
            "file" | "carrier" | "internal" | "legacy" | "open"
        ));
        assert!(!columns[3].is_empty(), "missing owner/reason: {row}");
        for op in columns[6].split_whitespace() {
            assert!(
                result
                    .entry(columns[4].to_owned())
                    .or_default()
                    .insert(op.to_owned()),
                "duplicate operation: {row}"
            );
            if layer == "mapped" {
                let action =
                    elastos_server::provider_resource::provider_operation_action(columns[4], op);
                assert_eq!(
                    action.map(|value| format!("{value:?}")),
                    Some(columns[5].to_owned()),
                    "action drift: {}/{op}",
                    columns[4]
                );
            }
        }
    }
    assert!(!result.is_empty(), "empty closed list: {layer}");
    result
}

fn check_closed(actual: &BTreeMap<String, BTreeSet<String>>, layer: &str) -> bool {
    *actual == closed_list(layer)
}

#[test]
fn layer_1_interfaces_and_operations_closed() {
    let wit = fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../wit-bus-v2/elastos-bus-v2.wit"),
    )
    .unwrap();
    let world = wit
        .split("world product-capsule-v2 {")
        .nth(1)
        .unwrap()
        .split('}')
        .next()
        .unwrap();
    let imports: BTreeSet<_> = world
        .split("import ")
        .skip(1)
        .map(|part| part.split(';').next().unwrap().trim().to_owned())
        .collect();
    let expected = closed_list("wit");
    assert_eq!(imports, expected.keys().cloned().collect());
    let input = tokens(&wit);
    let mut actual = BTreeMap::new();
    for (index, part) in input.windows(3).enumerate() {
        if part[0].value != "interface" || !imports.contains(&part[1].value) {
            continue;
        }
        let body = enclosed(&input, index + 2, "{", "}");
        let mut functions = BTreeSet::new();
        for (i, token) in body.iter().enumerate() {
            if token.value == ":"
                && body
                    .get(i + 1)
                    .is_some_and(|t| t.value == "func" || t.value == "async")
            {
                let start = (0..i)
                    .rev()
                    .find(|j| matches!(body[*j].value.as_str(), ";" | "}" | "{"))
                    .map_or(0, |j| j + 1);
                assert!(functions.insert(
                    body[start..i]
                        .iter()
                        .map(|t| t.value.as_str())
                        .collect::<String>()
                ));
            }
        }
        assert!(actual.insert(part[1].value.clone(), functions).is_none());
    }
    assert!(check_closed(&actual, "wit"), "WIT drift: {actual:?}");
    let source = source_tokens("component.rs");
    let start = source
        .iter()
        .position(|t| t.value == "ALLOWED_BUS_V2_IMPORTS")
        .unwrap();
    let open = (start..source.len())
        .find(|i| source[*i].value == "[")
        .unwrap();
    // Skip the type's [&str] group and read the initializer.
    let open = (open + 1..source.len())
        .find(|i| source[*i].value == "[")
        .unwrap();
    let mut admitted: BTreeSet<_> = imports
        .iter()
        .map(|name| format!("elastos:bus/{name}@2.0.0"))
        .collect();
    admitted.insert("elastos:bus/types@2.0.0".to_owned());
    assert_eq!(quoted(enclosed(&source, open, "[", "]")), admitted);
}

#[test]
fn layer_2_operations_closed() {
    let table = mapped_pairs();
    print_table(&table);
    assert!(
        check_closed(&table, "mapped"),
        "mapped operation drift: {table:?}"
    );
}

#[test]
fn extra_mapped_operation_fails_closed_list() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/provider_resource.rs");
    let source = fs::read_to_string(path).unwrap();
    let changed = source.replacen(
        "\"status\" => Some(Action::Read)",
        "\"outside_contract\" | \"status\" => Some(Action::Read)",
        1,
    );
    assert_ne!(changed, source);
    let table = mapped_pairs_from(&tokens(&changed));
    assert!(table["availability"].contains("outside_contract"));
    assert!(!check_closed(&table, "mapped"));
    let mut missing = mapped_pairs();
    missing.get_mut("availability").unwrap().remove("status");
    assert!(!check_closed(&missing, "mapped"));
}

/// OPEN (P2-3 and P2-10): report both directions of manifest/action drift.
/// The manifest scan walks the repository (see `manifests`); today it finds
/// 19 first-party provider manifests, including
/// `elastos/capsules/localhost-provider/capsule.json` with its seven
/// localhost operations.
#[test]
fn declared_versus_mapped_open() {
    let declared = pairs(&manifests());
    let mapped = pairs(&mapped_pairs());
    let declared_only: Vec<_> = declared.difference(&mapped).collect();
    let mapped_only: Vec<_> = mapped.difference(&declared).collect();
    println!(
        "OPEN declared-only {}: {declared_only:?}",
        declared_only.len()
    );
    println!("OPEN mapped-only {}: {mapped_only:?}", mapped_only.len());
    assert_eq!(declared_only.len(), 0);
    // connect, get_ticket, and remember_peer are crate-private and unmapped.
    assert_eq!(mapped_only.len(), 68);
}

fn is_file_operation(scheme: &str, op: &str) -> bool {
    match scheme {
        "localhost" | "webspace" => op != "ping",
        "object" => !matches!(op, "status" | "events" | "buy" | "list_runtime_custody"),
        "content" => op != "status",
        "ipfs" => !matches!(op, "status" | "health"),
        "block-graph" | "operator-drive-adapter" => op != "status",
        "launch" => true,
        _ => false,
    }
}

/// Rong's WebSpace-files question: count file operations against every other
/// Runtime-owned pair. This is a measured share, not an ABI decision.
#[test]
fn file_operations_first() {
    let all = pairs(&mapped_pairs());
    let file: Vec<_> = all
        .iter()
        .filter(|(scheme, op)| is_file_operation(scheme, op))
        .collect();
    println!(
        "file operations {} / {}; other {}",
        file.len(),
        all.len(),
        all.len() - file.len()
    );
    assert_eq!(file.len(), 61);
    assert_eq!(all.len() - file.len(), 129);
}

/// OPEN (P2-10): today the proxy refuses a scheme/operation without a Runtime
/// action mapping. A signed third-party manifest plus user approval should
/// admit its DID-addressed pair with no Runtime source edit. A signature only
/// admits bytes; the user's grant supplies authority; a built-in scheme stays
/// owned by its existing provider.
#[test]
fn third_party_operation_open() {
    let map = mapped_pairs();
    let first_party = manifests();
    // Mapped schemes with no first-party manifest. `localhost` has one
    // (elastos/capsules/localhost-provider), found by the repository walk.
    let internal = ["launch", "content", "inspect", "peer"];
    for scheme in map.keys() {
        assert!(
            first_party.contains_key(scheme) || internal.contains(&scheme.as_str()),
            "unclassified mapped scheme: {scheme}"
        );
    }
    let raw = fs::read_to_string(
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/provider_resource.rs"),
    )
    .unwrap();
    let raw_tokens = tokens(&raw);
    let body = function_body(&raw_tokens, &["provider", "operation", "action"].join("_"));
    for needle in [
        ["nep", "tune"].concat(),
        ["third", "party"].join("_"),
        ["stand", "in"].join("_"),
    ] {
        assert!(
            !quoted(body).contains(&needle),
            "third-party scheme entered Runtime map: {needle}"
        );
    }
    let proxy = fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("src/api/handlers/provider.rs"),
    )
    .unwrap();
    let action = ["provider", "operation", "action"].join("_");
    let refusal = ["Unsupported provider operation", "action mapping"].join(" ");
    let map_pos = proxy.find(&action).unwrap();
    assert!(proxy[map_pos..].contains(&refusal));
    println!("OPEN P2-10: proxy refuses an unmapped operation before provider dispatch");
}

fn is_network_verb(scheme: &str, op: &str) -> bool {
    (op == "connect" && scheme != "peer")
        || op == "stream"
        || op == "http"
        || matches!(op, "open_stream" | "close_stream")
        || op.starts_with("http_")
        || op == "discover_remote_carrier_exits"
        || (scheme == "net" && op == "resolve")
}

/// Network-locator verbs belong to the Runtime's Net and Exit providers.
/// DID and WebSpace `resolve` name identities and files, so they are separate.
///
/// Operations outside net/exit that have a network effect are not counted as
/// network verbs, each for its own reason: `browser-engine/attach_stream` and
/// `browser-engine/webrtc_signal` attach and signal the engine's own WebRTC
/// session, whose network path belongs to the browser-engine contract, not to
/// Net/Exit; `tunnel/start` and `tunnel/stop` are tunnel lifecycle verbs
/// under the tunnel scheme's Admin action, not data-path verbs;
/// `connect`, `get_ticket`, and `remember_peer` are crate-private Carrier
/// handlers. They are absent from the action map, so they are not network
/// verbs in this count. `did/resolve` names an identity and `webspace/resolve`
/// names a WebSpace file. The list is pinned in the test below: a new
/// operation with a network effect outside net/exit needs an explicit decision
/// there.
#[test]
fn network_verbs_stay_with_network_providers() {
    let all = pairs(&mapped_pairs());
    let network: Vec<_> = all
        .iter()
        .filter(|(scheme, op)| is_network_verb(scheme, op))
        .collect();
    println!("network verbs {}: {network:?}", network.len());
    for (scheme, op) in &network {
        assert!(
            scheme == "net" || scheme == "exit",
            "network verb elsewhere: {scheme}/{op}"
        );
    }
    assert_eq!(network.len(), 8);
    // Pinned: the network-effect operations outside net/exit named in the doc
    // comment, with the reason each is not counted as a network verb.
    let exclusions = [
        (
            "browser-engine",
            "attach_stream",
            "attaches the engine's own WebRTC session",
        ),
        (
            "browser-engine",
            "webrtc_signal",
            "signals the engine's own WebRTC session",
        ),
        (
            "tunnel",
            "start",
            "tunnel lifecycle under the Admin action, not a data-path verb",
        ),
        (
            "tunnel",
            "stop",
            "tunnel lifecycle under the Admin action, not a data-path verb",
        ),
        ("did", "resolve", "names an identity, not a network locator"),
        (
            "webspace",
            "resolve",
            "names a WebSpace file, not a network locator",
        ),
    ];
    println!(
        "network-effect operations outside net/exit, not counted as network verbs ({}):",
        exclusions.len()
    );
    for (scheme, op, reason) in exclusions {
        let pair = (scheme.to_owned(), op.to_owned());
        assert!(
            all.contains(&pair),
            "pinned network-effect operation unmapped: {scheme}/{op}"
        );
        assert!(
            !is_network_verb(scheme, op),
            "pinned network-effect operation counted as a network verb: {scheme}/{op}"
        );
        println!("  {scheme}/{op}: {reason}");
    }
    for op in ["connect", "get_ticket", "remember_peer"] {
        assert!(
            !all.contains(&("peer".to_owned(), op.to_owned())),
            "private Carrier operation is mapped: peer/{op}"
        );
    }
}

/// Operations the capability resource builder can build for `scheme`, read
/// from `build_capability_resource` and its helpers at run time: literal
/// `match op` arms, `op == "..."` comparisons, and the supported-operations
/// arrays of `simple_elastos_resource` and `ensure_supported_operation`
/// calls. A scheme with no builder arm builds nothing: WebSpace requests are
/// addressed as `localhost://WebSpaces/` URIs and dispatched under the
/// `localhost` scheme, so the bare `webspace` scheme has no arm by design.
fn builder_ops(source: &[Token], scheme: &str) -> BTreeSet<String> {
    let builder_name = ["build", "capability", "resource"].join("_");
    let body = function_body(source, &builder_name);
    let arm = match_arms(body, "scheme")
        .into_iter()
        .find(|(pattern, _)| quoted(pattern).contains(scheme));
    let Some((_, action)) = arm else {
        return BTreeSet::new();
    };
    ops_in_builder(source, action, 0)
}

fn ops_in_builder(source: &[Token], body: &[Token], depth: usize) -> BTreeSet<String> {
    assert!(depth < 4, "resource builder delegation is too deep");
    let mut ops = BTreeSet::new();
    for (pattern, arm) in match_arms(body, "op") {
        let names = quoted(pattern);
        if names.is_empty() {
            // As in the action map, a literal-less pattern must be the
            // one-token wildcard arm, not a named const.
            assert!(
                pattern.len() == 1 && pattern[0].value == "_",
                "builder pattern has no string literal and is not the wildcard arm: {pattern:?}"
            );
            continue;
        }
        assert!(
            arm.iter()
                .any(|token| token.value == "Ok" || token.value == "Some"),
            "literal builder arm must build or map its pattern: {names:?}"
        );
        ops.extend(names);
    }
    // `op == "name"` guards name an accepted operation. The tokenizer keeps
    // `==` as two `=` tokens, so the window is four tokens wide.
    for part in body.windows(4) {
        if part[0].value == "op" && part[1].value == "=" && part[2].value == "=" && part[3].quoted {
            ops.insert(part[3].value.clone());
        }
    }
    for helper in [
        ["simple", "elastos", "resource"].join("_"),
        ["ensure", "supported", "operation"].join("_"),
    ] {
        for (offset, part) in body.windows(2).enumerate() {
            if part[0].value == helper && part[1].value == "(" {
                let group = enclosed(body, offset + 1, "(", ")");
                let open = group
                    .iter()
                    .position(|token| token.value == "[")
                    .unwrap_or_else(|| panic!("{helper} call names no supported-operations array"));
                let names = quoted(enclosed(group, open, "[", "]"));
                assert!(
                    !names.is_empty(),
                    "{helper} call names no supported operations"
                );
                ops.extend(names);
            }
        }
    }
    if !ops.is_empty() {
        return ops;
    }
    let localhost_operation = ["localhost", "operation"].join("_");
    if body.iter().any(|token| token.value == localhost_operation) {
        // The localhost builder accepts exactly the LOCALHOST_OPERATIONS table.
        return localhost_operations(source);
    }
    let delegated = body.windows(2).find(|part| {
        part[1].value == "("
            && (part[0].value.ends_with("_resource") || part[0].value.ends_with("_action"))
    });
    let Some(call) = delegated else {
        panic!("resource builder arm has no operations and no delegation");
    };
    ops_in_builder(source, function_body(source, &call[0].value), depth + 1)
}

/// Pairs the action map knows but the capability resource builder cannot
/// build today, per scheme.
fn not_dispatchable(
    mapped: &BTreeMap<String, BTreeSet<String>>,
) -> BTreeMap<String, BTreeSet<String>> {
    let source = source_tokens("provider_resource.rs");
    let mut gap = BTreeMap::new();
    for (scheme, ops) in mapped {
        let missing: BTreeSet<String> = ops
            .difference(&builder_ops(&source, scheme))
            .cloned()
            .collect();
        if !missing.is_empty() {
            gap.insert(scheme.clone(), missing);
        }
    }
    gap
}

/// The action map names what the Runtime can authorize; the capability
/// resource builder names what the generic provider path can dispatch. This
/// row counts pairs the action map knows but `build_capability_resource`
/// cannot build today, derived at run time from the resource builders in
/// provider_resource.rs, and prints the count next to layer 2's total so the
/// headline number is not over-read.
///
/// Today's 40: `drm` 7, `key` 7, `decrypt` 6 and `rights` 4 share the
/// nine-operation `read_only_provider_action` helper, but each scheme's
/// builder accepts fewer (provider_resource.rs:808-846) — 24 pairs. `did` 6
/// are operations in `execute_op_required_action` that `did_resource` does
/// not build (chat_completions, health, list_backends, list_models, ping,
/// status); the did manifest declares only the eight buildable ones.
/// `browser-engine` 1 is `readiness`, mapped and manifest-declared but
/// without a `browser_engine_resource` arm (provider_resource.rs:754-768).
/// `webspace` 9 has no builder arm at all: WebSpace requests are addressed
/// as `localhost://WebSpaces/` URIs and dispatched under the `localhost`
/// scheme, and provider_resource.rs pins the bare-scheme refusal in its own
/// tests. `connect`, `get_ticket`, and `remember_peer` are not in this gap:
/// the action map does not classify them, and the Message grant list does
/// not name them. `list_peers` stays on that list.
#[test]
fn mapped_but_not_dispatchable_today() {
    let table = mapped_pairs();
    let gap = not_dispatchable(&table);
    let total: usize = gap.values().map(BTreeSet::len).sum();
    println!(
        "mapped {} pairs; dispatchable {}; mapped but not dispatchable {total}",
        pairs(&table).len(),
        pairs(&table).len() - total
    );
    for (scheme, ops) in &gap {
        println!(
            "  {scheme} {}: {}",
            ops.len(),
            ops.iter()
                .map(String::as_str)
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
    let expected: BTreeMap<String, BTreeSet<String>> = [
        ("browser-engine", ["readiness"].as_slice()),
        (
            "decrypt",
            [
                "can_download",
                "can_stream",
                "has_access_by_content_id",
                "is_subscription_active",
                "open",
                "release",
            ]
            .as_slice(),
        ),
        (
            "did",
            [
                "chat_completions",
                "health",
                "list_backends",
                "list_models",
                "ping",
                "status",
            ]
            .as_slice(),
        ),
        (
            "drm",
            [
                "can_download",
                "can_stream",
                "has_access_by_content_id",
                "is_subscription_active",
                "open_session",
                "release",
                "render",
            ]
            .as_slice(),
        ),
        (
            "key",
            [
                "can_download",
                "can_stream",
                "has_access_by_content_id",
                "is_subscription_active",
                "open",
                "open_session",
                "render",
            ]
            .as_slice(),
        ),
        (
            "rights",
            ["open", "open_session", "release", "render"].as_slice(),
        ),
        (
            "webspace",
            [
                "delete", "exists", "list", "mkdir", "ping", "read", "resolve", "stat", "write",
            ]
            .as_slice(),
        ),
    ]
    .into_iter()
    .map(|(scheme, ops)| {
        (
            scheme.to_owned(),
            ops.iter().map(|op| op.to_string()).collect(),
        )
    })
    .collect();
    assert_eq!(pairs(&table).len(), 190);
    assert_eq!(total, 40);
    assert_eq!(gap, expected);
}
