//! Source and admission tripwires for the current app-capsule boundary.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use elastos_server::{validate_component_imports, ALLOWED_BUS_IMPORTS};
use serde_json::Value;

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(3)
        .unwrap()
        .to_path_buf()
}

fn read(relative: &str) -> String {
    fs::read_to_string(repo().join(relative)).unwrap()
}

fn parts(items: &[&str]) -> String {
    items.concat()
}

fn walk(dir: &Path, name: &str, found: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).unwrap() {
        let entry = entry.unwrap();
        let path = entry.path();
        let kind = entry.file_type().unwrap();
        if kind.is_dir() {
            let basename = entry.file_name();
            if basename != ".git" && basename != "target" && basename != "target-build" {
                walk(&path, name, found);
            }
        } else if kind.is_file() && entry.file_name() == name {
            found.push(path);
        }
    }
}

fn walk_rust(dir: &Path, found: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).unwrap() {
        let entry = entry.unwrap();
        let path = entry.path();
        let kind = entry.file_type().unwrap();
        if kind.is_dir() {
            let basename = entry.file_name();
            if basename != ".git" && basename != "target" && basename != "target-build" {
                walk_rust(&path, found);
            }
        } else if kind.is_file() && path.extension().is_some_and(|ext| ext == "rs") {
            found.push(path);
        }
    }
}

fn strings_with_scheme(value: &Value, schemes: &[String]) -> bool {
    let names_scheme = |text: &str| {
        schemes
            .iter()
            .any(|scheme| text == scheme.trim_end_matches('/') || text.starts_with(scheme))
    };
    match value {
        Value::String(text) => names_scheme(text),
        Value::Array(items) => items.iter().any(|item| strings_with_scheme(item, schemes)),
        Value::Object(items) => items
            .iter()
            .any(|(key, item)| names_scheme(key) || strings_with_scheme(item, schemes)),
        _ => false,
    }
}

fn manifest_inventory() -> (usize, BTreeSet<String>) {
    let mut paths = Vec::new();
    walk(&repo(), "capsule.json", &mut paths);
    // A local service has two spellings. Both name it.
    let schemes = [parts(&["n", "et"]), parts(&["ex", "it"])]
        .map(|name| ["elastos", "localhost"].map(|scheme| format!("{scheme}://{name}/")))
        .concat();
    let mut naming = BTreeSet::new();
    let mut providers = BTreeSet::new();
    for path in &paths {
        let value: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
        if let Some(provides) = value.get("provides").and_then(Value::as_str) {
            if strings_with_scheme(&Value::String(provides.to_string()), &schemes) {
                providers.insert(path.strip_prefix(repo()).unwrap().display().to_string());
            }
        }
        if strings_with_scheme(&value, &schemes) {
            naming.insert(path.strip_prefix(repo()).unwrap().display().to_string());
        }
    }
    let expected_providers = [
        "capsules/net-provider/capsule.json",
        "capsules/exit-provider/capsule.json",
    ]
    .into_iter()
    .map(String::from)
    .collect();
    assert_eq!(providers, expected_providers, "scheme providers changed");
    (paths.len(), naming)
}

#[test]
fn row_1_manifest_resources() {
    let (scanned, naming) = manifest_inventory();
    let expected = [
        "capsules/net-provider/capsule.json",
        "capsules/exit-provider/capsule.json",
    ]
    .into_iter()
    .map(String::from)
    .collect();
    assert_eq!(naming, expected, "manifest resource set changed");
    println!(
        "manifests scanned={scanned}, naming net/exit={}",
        naming.len()
    );
}

fn source_list(source: &str, name: &str) -> Vec<String> {
    let declaration = format!("const {name}:");
    let start = source.find(&declaration).unwrap();
    let table = source[start..].split_once("];").unwrap().0;
    table
        .split('"')
        .skip(1)
        .step_by(2)
        .map(str::to_string)
        .collect()
}

fn expected_bus_imports(version: &str, names: &[&str]) -> Vec<String> {
    names
        .iter()
        .map(|name| format!("elastos:bus/{name}@{version}"))
        .collect()
}

fn expected_core_builtins() -> Vec<String> {
    let mut pairs = Vec::new();
    for name in [
        "[backpressure-inc]",
        "[backpressure-dec]",
        "[waitable-set-new]",
        "[waitable-set-wait]",
        "[waitable-set-poll]",
        "[waitable-set-drop]",
        "[waitable-join]",
        "[thread-yield]",
        "[subtask-drop]",
        "[subtask-cancel]",
        "[context-get-0]",
        "[context-set-0]",
    ] {
        pairs.extend(["$root".to_string(), name.to_string()]);
    }
    pairs.extend(["[export]$root".to_string(), "[task-cancel]".to_string()]);
    for name in [
        "[task-return]run",
        "[stream-new-0]run",
        "[stream-cancel-read-0]run",
        "[stream-cancel-write-0]run",
        "[stream-drop-readable-0]run",
        "[stream-drop-writable-0]run",
        "[async-lower][stream-read-0]run",
        "[async-lower][stream-write-0]run",
    ] {
        pairs.extend([
            "[export]elastos:bus/lifecycle@2.0.0".to_string(),
            name.to_string(),
        ]);
    }
    pairs
}

fn expected_core_markers() -> Vec<String> {
    [
        parts(&["wa", "si"]),
        "env".to_string(),
        "preopen".to_string(),
        parts(&["sock", "et"]),
        "sock".to_string(),
        "fifo".to_string(),
        "fd_".to_string(),
        "path_".to_string(),
        parts(&["ht", "tp"]),
        "tcp".to_string(),
        "udp".to_string(),
        "ELASTOS_API".to_string(),
        "ELASTOS_TOKEN".to_string(),
        "ELASTOS_CARRIER_FIFOS".to_string(),
        "_carrier".to_string(),
    ]
    .into()
}

fn admission_inventory() -> Vec<Vec<String>> {
    let source = read("elastos/crates/elastos-server/src/component.rs");
    let core_start = source.find("fn validate_core_import(").unwrap();
    let core_end = source[core_start..].find("\n#[cfg(test)]").unwrap() + core_start;
    let core_rules = &source[core_start..core_end];
    let pinned_core_rules = r#"fn validate_core_import(
    module: &str,
    name: &str,
    allowed: &[&str],
    builtins: &[(&str, &str)],
    modular: bool,
) -> std::result::Result<(), String> {
    let lower = format!("{module}::{name}").to_ascii_lowercase();
    if FORBIDDEN_AUTHORITY_MARKERS
        .iter()
        .any(|marker| lower.contains(&marker.to_ascii_lowercase()))
    {
        return Err(format!(
            "component core module import \"{module}::{name}\" is forbidden"
        ));
    }

    if builtins.iter().any(|&(builtin, function)| {
        let expected = match (modular, builtin) {
            (true, "[export]elastos:bus/lifecycle@2.0.0") => "[export]elastos:core/lifecycle@0.1.0",
            _ => builtin,
        };
        expected == module && function == name
    }) {
        return Ok(());
    }
    if allowed.contains(&module) {
        return Ok(());
    }
    if module.is_empty() && (name == "$imports" || name.bytes().all(|byte| byte.is_ascii_digit())) {
        return Ok(());
    }

    Err(format!(
        "component core module import \"{module}::{name}\" is not allowed; use elastos:bus component imports only"
    ))
}"#;
    assert_eq!(
        core_rules.trim(),
        pinned_core_rules,
        "component core import allowance rules changed"
    );
    // An app with pinned interfaces names its own start function under
    // `elastos:core` instead of `elastos:bus`. No other name is translated.
    assert_eq!(
        core_rules
            .lines()
            .filter(|line| line.contains("=> \""))
            .map(str::trim)
            .collect::<Vec<_>>(),
        [
            r#"(true, "[export]elastos:bus/lifecycle@2.0.0") => "[export]elastos:core/lifecycle@0.1.0","#
        ],
        "elastos:core/lifecycle@0.1.0 is the only renamed core import"
    );
    // KIT-2 unit 1 adds the admission string `elastos:bus/modules@2.0.0`.
    // Bus v2 admits 9 strings: eight world imports and `types`. Messaging is not among them:
    // an app gets it only with its own pin.
    // Bus v1 stays 5. Core builtins stay at 21 pairs (42 strings). Forbidden markers stay 15.
    // With `modules` an app can load its own checked parts and nothing else:
    // `child_admission`, `modules_require_a_bundle` and
    // `modules_guest_runs_only_pinned_helper` in elastos-compute refuse any
    // other name, any other bytes, and an app that brought no signed parts.
    // `inputs` and `instantiate` are the operations of `modules`. The closed
    // inventory names them. This list names the interface.
    let expected = [
        expected_bus_imports(
            "1.0.0",
            &["types", "runtime", "identity", "capabilities", "providers"],
        ),
        expected_bus_imports(
            "2.0.0",
            &[
                "types",
                "runtime",
                "identity",
                "capabilities",
                "providers",
                "clock",
                "random",
                "ui",
                "modules",
            ],
        ),
        expected_core_builtins(),
        expected_core_markers(),
    ];
    let names = [
        "ALLOWED_BUS_IMPORTS",
        "ALLOWED_BUS_V2_IMPORTS",
        "ALLOWED_V2_CORE_BUILTINS",
        "FORBIDDEN_AUTHORITY_MARKERS",
    ];
    let counts = [5, 9, 42, 15];
    let mut actual = Vec::new();
    for ((name, pinned), count) in names.into_iter().zip(expected).zip(counts) {
        let list = source_list(&source, name);
        assert_eq!(list.len(), count, "{name} count changed");
        assert_eq!(list, pinned, "{name} content changed");
        actual.push(list);
    }
    assert_eq!(
        actual[0],
        ALLOWED_BUS_IMPORTS
            .iter()
            .map(|s| s.to_string())
            .collect::<Vec<_>>(),
        "source and compiled Bus v1 admission lists differ"
    );
    actual
}

#[test]
fn row_2_component_admission() {
    let forbidden = [
        parts(&["sock", "et"]),
        parts(&["net", "work"]),
        parts(&["ht", "tp"]),
        parts(&["d", "ns"]),
        parts(&["i", "p"]),
    ];
    let lists = admission_inventory();
    for (index, list) in lists.iter().take(3).enumerate() {
        for entry in list {
            assert!(
                !forbidden
                    .iter()
                    .any(|word| entry.to_ascii_lowercase().contains(word)),
                "forbidden admission entry in list {index}: {entry}"
            );
        }
    }
    for name in [
        parts(&["wasi:", "sockets/", "tcp"]),
        parts(&["wasi:", "sockets/", "udp"]),
        parts(&["wasi:", "sockets/", "ip-name-lookup"]),
        parts(&["wasi:", "http/", "outgoing-handler"]),
    ] {
        let bytes = wat::parse_str(format!("(component (import \"{name}\" (instance)))")).unwrap();
        let error = validate_component_imports(&bytes).unwrap_err();
        assert!(error.contains(&name), "{name}: {error}");
    }
    println!(
        "admission lists=4; Bus v1={}, Bus v2={}, v2 core pairs={}, core markers={}",
        lists[0].len(),
        lists[1].len(),
        lists[2].len() / 2,
        lists[3].len()
    );
}

fn forbidden_wit_name_part(part: &str) -> bool {
    let lower = part.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "host"
            | "port"
            | "address"
            | "addr"
            | "localhost"
            | "ip"
            | "socket"
            | "ticket"
            | "dns"
            | "tcp"
            | "udp"
    ) || ["src", "dst", "peer", "remote"]
        .iter()
        .any(|prefix| lower == format!("{prefix}ip"))
}

/// The world declaration: a non-comment line whose first token is `world_name`.
fn world_tail<'a>(code: &'a str, world_name: &str) -> Result<&'a str, String> {
    let mut offset = 0;
    for line in code.lines() {
        let trimmed = line.trim_start();
        if let Some(rest) = trimmed.strip_prefix(world_name) {
            if rest.is_empty() || rest.starts_with([' ', '{', '\t']) {
                let column = line.len() - trimmed.len();
                return Ok(&code[offset + column + world_name.len()..]);
            }
        }
        offset += line.len() + 1;
    }
    Err("world missing".to_string())
}

fn check_wit(text: &str, world_name: &str, expected: &[&str]) -> Result<usize, String> {
    let code = text
        .lines()
        .filter(|line| !line.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    let world = world_tail(&code, world_name)?;
    let body = world
        .split_once('{')
        .and_then(|(_, tail)| tail.split_once('}'))
        .ok_or_else(|| "world body missing".to_string())?
        .0;
    let imports: Vec<_> = body
        .split(';')
        .filter_map(|part| part.trim().strip_prefix("import "))
        .map(str::trim)
        .collect();
    assert_eq!(imports, expected, "{world_name} imports changed");
    check_wit_names(&code)?;
    Ok(imports.len())
}

fn check_wit_names(code: &str) -> Result<(), String> {
    for part in code.split(|c: char| !c.is_ascii_alphanumeric()) {
        if forbidden_wit_name_part(part) {
            return Err(format!("forbidden WIT name part: {part}"));
        }
    }
    Ok(())
}

#[test]
fn messaging_locator_names_are_refused() {
    for name in [
        "host",
        "port",
        "address",
        "addr",
        "localhost",
        "ip",
        "socket",
        "ticket",
        "dns",
        "tcp",
        "udp",
        "srcIP",
        "dstIp",
        "peerIp",
        "remoteIP",
        "IP",
        "TiCkEt",
    ] {
        let field = format!("record route {{ {name}: string }}");
        assert_eq!(
            check_wit_names(&field).unwrap_err(),
            format!("forbidden WIT name part: {name}")
        );
    }
    check_wit_names("record receipt { person: string, message-id: string }").unwrap();
}

#[test]
fn row_3_wit_world() {
    let v1 = read("elastos/wit/elastos-bus-v1.wit");
    let v2 = read("elastos/wit-bus-v2/elastos-bus-v2.wit");
    let v1_count = check_wit(
        &v1,
        "world product-capsule-v1",
        &["runtime", "identity", "capabilities", "providers"],
    )
    .unwrap();
    // `product-capsule-v2` imports eight interfaces. Unit 1 adds `modules`
    // after `ui`. `inputs` and `instantiate` are operations of that
    // interface, named in the closed inventory. This list is the eight
    // import names.
    let v2_count = check_wit(
        &v2,
        "world product-capsule-v2",
        &[
            "runtime",
            "identity",
            "capabilities",
            "providers",
            "clock",
            "random",
            "ui",
            "modules",
        ],
    )
    .unwrap();
    for root in ["elastos/wit-bus-v2", "examples/bus2-proof/wit"] {
        let package = read(&format!("{root}/deps/elastos-messaging-0.1.0/package.wit"));
        check_wit_names(&package).unwrap();
    }
    println!("world imports: Bus v1={v1_count}, Bus v2={v2_count}");
}

#[test]
fn row_3_scratch_wit_when_supplied() {
    if let Ok(path) = std::env::var("M3_TRIPWIRE_SCRATCH_WIT") {
        // Same eight world imports as `row_3_wit_world`, including `modules`.
        // `inputs` and `instantiate` are the operations of that interface,
        // named in the closed inventory.
        check_wit(
            &fs::read_to_string(path).unwrap(),
            "world product-capsule-v2",
            &[
                "runtime",
                "identity",
                "capabilities",
                "providers",
                "clock",
                "random",
                "ui",
                "modules",
            ],
        )
        .unwrap();
    }
}

#[test]
fn row_4_guest_sdk_open_inventory() {
    let mut paths = Vec::new();
    walk_rust(&repo().join("elastos/crates/elastos-guest/src"), &mut paths);
    let needles = [
        parts(&["std::", "net"]),
        parts(&["Tcp", "Stream"]),
        parts(&["Udp", "Socket"]),
        parts(&["sock", "et"]),
    ];
    let manifest = read("elastos/crates/elastos-guest/Cargo.toml");
    let manifest: toml::Value = manifest.parse().unwrap();
    fn network_deps(value: &toml::Value, found: &mut Vec<String>) {
        let Some(table) = value.as_table() else {
            return;
        };
        for (key, child) in table {
            if key == "dependencies" || key == "dev-dependencies" || key == "build-dependencies" {
                if let Some(deps) = child.as_table() {
                    for (name, spec) in deps {
                        let lower = name.to_ascii_lowercase();
                        let known =
                            ["reqwest", "hyper", "socket2", "mio"].contains(&lower.as_str());
                        let tokio_net = lower == "tokio"
                            && spec
                                .get("features")
                                .and_then(toml::Value::as_array)
                                .is_some_and(|features| {
                                    features
                                        .iter()
                                        .filter_map(toml::Value::as_str)
                                        .any(|feature| {
                                            feature.eq_ignore_ascii_case("net")
                                                || feature.eq_ignore_ascii_case("full")
                                        })
                                });
                        if known || tokio_net {
                            found.push(name.clone());
                        }
                    }
                }
            }
            network_deps(child, found);
        }
    }
    let mut dependency_hits = Vec::new();
    network_deps(&manifest, &mut dependency_hits);
    assert!(
        dependency_hits.is_empty(),
        "guest SDK network client dependency changed: {dependency_hits:?}"
    );
    let mut hits = Vec::new();
    for path in paths {
        let source = fs::read_to_string(&path).unwrap();
        for (number, line) in source.lines().enumerate() {
            for needle in &needles {
                if line
                    .to_ascii_lowercase()
                    .contains(&needle.to_ascii_lowercase())
                {
                    hits.push(format!(
                        "{}:{}:{needle}",
                        path.file_name().unwrap().to_string_lossy(),
                        number + 1
                    ));
                }
            }
        }
    }
    assert_eq!(hits.len(), 7, "guest SDK inventory changed: {hits:?}");
    assert!(
        hits.iter().all(|hit| hit.starts_with("runtime.rs:")),
        "{hits:?}"
    );
    println!(
        "OPEN: guest SDK runtime.rs has {} raw-network name hits; M2 KT3 owns migration",
        hits.len()
    );
}

#[test]
fn row_5_component_linker() {
    let root = repo().join("elastos/crates/elastos-compute/src");
    let mut paths = Vec::new();
    walk_rust(&root, &mut paths);
    paths.sort();
    let mut calls = Vec::new();
    let mut wrappers = Vec::new();
    for path in &paths {
        let source = fs::read_to_string(path).unwrap();
        for (number, line) in source.lines().enumerate() {
            let active = line.split_once("//").map_or(line, |(code, _)| code);
            if active.to_ascii_lowercase().contains(&parts(&["wa", "si"])) {
                panic!(
                    "component host added a WASI reference: {}:{}",
                    path.display(),
                    number + 1
                );
            }
            if active.contains(&parts(&["add_to_", "linker"])) {
                let file = path.strip_prefix(&root).unwrap();
                calls.push(format!("{}: {}", file.display(), active.trim()));
            }
            if ["func_wrap", "func_new"]
                .iter()
                .any(|needle| active.contains(needle))
            {
                wrappers.push(format!(
                    "{}:{}:{}",
                    path.display(),
                    number + 1,
                    active.trim()
                ));
            }
            for forbidden in [
                parts(&["wasi_", "sockets"]),
                parts(&["wasi_", "http"]),
                parts(&["wasi::", "sockets"]),
                parts(&["wasi::", "http"]),
                parts(&["enable_", "network"]),
            ] {
                assert!(
                    !active.contains(&forbidden),
                    "component host names {forbidden}: {}:{}",
                    path.display(),
                    number + 1
                );
            }
        }
    }
    // Every line that links an interface into an app, whole and in order: the
    // proof a paid app asks Home for, the pinned interfaces, the two Bus worlds.
    let link = parts(&["add_to_", "linker"]);
    let (host, proof) = ("providers/component.rs", "providers/component/access.rs");
    assert_eq!(
        calls,
        [
            format!("{proof}: pub(super) fn {link}(linker: &mut Linker<ComponentState>) -> wasmtime::Result<()> {{"),
            format!("{proof}: proof::{link}::<_, HasSelf<_>>(linker, |state| state)"),
            format!("{host}: bus::$module::{link}_instance::<_, HasSelf<_>>("),
            format!("{host}: elastos::ui::ui::{link}::<_, HasSelf<_>>(&mut linker, |s| s)?"),
            format!("{host}: messaging::types::{link}::<_, HasSelf<_>>(&mut linker, |s| s)?"),
            format!("{host}: messaging::inbox::{link}::<_, HasSelf<_>>(&mut linker, |s| s)?"),
            format!("{host}: ProductCapsuleV1::{link}::<_, HasSelf<_>>(linker, |state| state)"),
            format!("{host}: v2::ProductCapsuleV2::{link}::<_, HasSelf<_>>(linker, |state| state)"),
            format!("{host}: access::{link}(linker)"),
        ],
        "the interfaces linked into an app changed"
    );
    // Only an app whose signed manifest names a paid item gets the proof, in
    // this process and in a worker.
    let source = fs::read_to_string(root.join(host)).unwrap();
    let worker = fs::read_to_string(root.join("providers/component/worker.rs")).unwrap();
    let worker = worker.split("mod tests {").next().unwrap();
    assert!(source.contains("if state.paid {\n            link_access(&mut linker)"));
    assert!(worker
        .contains("match state.paid {\n                true => super::link_access(&mut linker)"));
    assert_eq!(source.matches("link_access(").count(), 2);
    assert_eq!(worker.matches("link_access(").count(), 1);
    assert!(
        wrappers.is_empty(),
        "host function wrappers changed: {wrappers:?}"
    );
    println!(
        "component host Rust files={}; linked WASI interfaces=0; linked host interfaces={}; host wrappers={}",
        paths.len(), calls.len() - 2, wrappers.len()
    );
}

#[test]
fn row_6_owner_only_anchor() {
    let source = read("elastos/crates/elastos-server/src/api/handlers/provider.rs");
    let name = parts(&["review559_existing_network_", "tokens_are_owner_only"]);
    assert!(
        source.contains(&format!("async fn {name}()")),
        "owner-only test missing"
    );
}

#[test]
fn summary() {
    let (scanned, naming) = manifest_inventory();
    let v1 = read("elastos/wit/elastos-bus-v1.wit");
    let v2 = read("elastos/wit-bus-v2/elastos-bus-v2.wit");
    let lists = admission_inventory();
    // Unit 1 adds `elastos:bus/modules@2.0.0` (Bus v2 admission count 9) and
    // the world import `modules` (eight imports). `inputs` and `instantiate`
    // stay named in the closed inventory.
    println!(
        "tripwire summary: manifests scanned={scanned}, naming net/exit={}, lists={}, Bus v1 imports={}, Bus v2 imports={}",
        naming.len(),
        lists.len(),
        check_wit(&v1, "world product-capsule-v1", &["runtime", "identity", "capabilities", "providers"]).unwrap(),
        check_wit(
            &v2,
            "world product-capsule-v2",
            &[
                "runtime",
                "identity",
                "capabilities",
                "providers",
                "clock",
                "random",
                "ui",
                "modules",
            ],
        )
        .unwrap()
    );
}
