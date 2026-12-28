//! Freeze both capsule call layers against docs/BUS_V2.md. Legacy entries
//! preserve v1 behavior; refused entries grant no Bus v2 scope.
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
        } else if let Some((name, _)) = elastos_common::localhost::parse_local_service_uri(provides)
        {
            name.to_owned()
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

fn bus_v2_contract() -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../docs/BUS_V2.md");
    fs::read_to_string(&path).unwrap_or_else(|error| panic!("read {}: {error}", path.display()))
}

fn table_columns(row: &str) -> Vec<&str> {
    row.split('|').map(str::trim).collect()
}

fn is_markdown_rule_cell(cell: &str) -> bool {
    let core = cell.trim_matches(':');
    !core.is_empty() && core.bytes().all(|byte| byte == b'-')
}

/// The column titles and the markdown rule row are not operation rows.
fn is_closed_list_header(columns: &[&str]) -> bool {
    columns
        .get(1)
        .is_some_and(|cell| *cell == "Layer" || is_markdown_rule_cell(cell))
}

fn two_digits(bytes: &[u8]) -> Option<u32> {
    if bytes.len() == 2 && bytes[0].is_ascii_digit() && bytes[1].is_ascii_digit() {
        Some(u32::from(bytes[0] - b'0') * 10 + u32::from(bytes[1] - b'0'))
    } else {
        None
    }
}

/// A legacy reason starts with `YYYY-MM-DD`. The month and day are in range.
fn starts_with_iso_date(text: &str) -> bool {
    let bytes = text.as_bytes();
    if bytes.len() < 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return false;
    }
    let Some(month) = two_digits(&bytes[5..7]) else {
        return false;
    };
    let Some(day) = two_digits(&bytes[8..10]) else {
        return false;
    };
    bytes[..4].iter().all(|byte| byte.is_ascii_digit())
        && (1..=12).contains(&month)
        && (1..=31).contains(&day)
}

/// A data row uses layer `wit` or `mapped`, names at least one operation, and
/// starts a `legacy` reason with the inventory date.
fn closed_list_row_error(columns: &[&str], row: &str) -> Option<String> {
    if columns.len() != 8 {
        return Some(format!("invalid closed-list row: {row}"));
    }
    if columns[1] != "wit" && columns[1] != "mapped" {
        return Some(format!("closed-list layer must be wit or mapped: {row}"));
    }
    if !matches!(
        columns[2],
        "file" | "carrier" | "internal" | "legacy" | "refused"
    ) {
        return Some(format!("invalid closed-list class: {row}"));
    }
    if columns[3].is_empty() {
        return Some(format!("missing owner/reason: {row}"));
    }
    if columns[2] == "legacy" && !starts_with_iso_date(columns[3]) {
        return Some(format!("legacy reason must start with YYYY-MM-DD: {row}"));
    }
    if columns[6].split_whitespace().next().is_none() {
        return Some(format!("closed-list row has no operations: {row}"));
    }
    None
}

/// Each row names every operation, its action, class and owner/reason.
fn closed_list(layer: &str) -> BTreeMap<String, BTreeSet<String>> {
    let contract = bus_v2_contract();
    let mut result = BTreeMap::<String, BTreeSet<String>>::new();
    for row in contract.lines().filter(|line| line.starts_with('|')) {
        let columns = table_columns(row);
        if is_closed_list_header(&columns) {
            continue;
        }
        if let Some(error) = closed_list_row_error(&columns, row) {
            panic!("{error}");
        }
        if columns[1] != layer {
            continue;
        }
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

fn bus_v2_wit() -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../wit-bus-v2/elastos-bus-v2.wit");
    fs::read_to_string(&path).unwrap_or_else(|error| panic!("read {}: {error}", path.display()))
}

fn world_imports(wit: &str) -> Result<BTreeSet<String>, String> {
    let Some(after) = wit.split("world product-capsule-v2 {").nth(1) else {
        return Err("missing world product-capsule-v2".to_owned());
    };
    let world = after.split('}').next().unwrap();
    let mut imports = BTreeSet::new();
    for part in world.split("import ").skip(1) {
        let name = part.split(';').next().unwrap_or("").trim();
        if name.is_empty() {
            return Err("world import has no interface name".to_owned());
        }
        if !imports.insert(name.to_owned()) {
            return Err(format!("duplicate world import {name}"));
        }
    }
    if imports.is_empty() {
        return Err("world product-capsule-v2 imports nothing".to_owned());
    }
    Ok(imports)
}

/// `%resource` is an escaped field name. `resource-uri` is one identifier
/// split at the hyphen. Neither is a resource, constructor, static, func, or
/// async item.
fn is_bare_wit_keyword(body: &[Token], index: usize, keyword: &str) -> bool {
    let token = &body[index];
    if token.quoted || token.value != keyword {
        return false;
    }
    if index > 0 {
        let previous = body[index - 1].value.as_str();
        if previous == "%" || previous == "-" {
            return false;
        }
    }
    body.get(index + 1).is_none_or(|next| next.value != "-")
}

fn wit_item_errors(interface: &str, body: &[Token], keywords: &[&str]) -> Vec<String> {
    let mut errors = Vec::new();
    for (index, _) in body.iter().enumerate() {
        for keyword in keywords {
            if is_bare_wit_keyword(body, index, keyword) {
                errors.push(format!(
                    "interface {interface} has `{keyword}` outside the closed list"
                ));
            }
        }
    }
    errors
}

fn wit_function_names(body: &[Token]) -> BTreeSet<String> {
    let mut functions = BTreeSet::new();
    for (index, token) in body.iter().enumerate() {
        if token.value == ":"
            && body
                .get(index + 1)
                .is_some_and(|next| next.value == "func" || next.value == "async")
        {
            let start = (0..index)
                .rev()
                .find(|cursor| matches!(body[*cursor].value.as_str(), ";" | "}" | "{"))
                .map_or(0, |cursor| cursor + 1);
            assert!(functions.insert(
                body[start..index]
                    .iter()
                    .map(|token| token.value.as_str())
                    .collect::<String>()
            ));
        }
    }
    functions
}

/// Functions of each world import.
///
/// A `resource`, `constructor`, or `static` item in an imported interface is
/// an error. A callable item in `interface types` (`func`, `async`, `static`,
/// `resource`, or `constructor`) is an error. The caller compares a successful
/// map with the `wit` rows.
fn wit_operations(wit: &str) -> Result<BTreeMap<String, BTreeSet<String>>, String> {
    let imports = world_imports(wit)?;
    let input = tokens(wit);
    let mut actual = BTreeMap::new();
    let mut errors = Vec::new();
    let mut saw_types = false;
    for (index, part) in input.windows(3).enumerate() {
        if part[0].value != "interface" {
            continue;
        }
        let name = &part[1].value;
        if name != "types" && !imports.contains(name) {
            continue;
        }
        let body = enclosed(&input, index + 2, "{", "}");
        if name == "types" {
            if saw_types {
                errors.push("duplicate interface types".to_owned());
            }
            saw_types = true;
            errors.extend(wit_item_errors(
                name,
                body,
                &["func", "async", "static", "resource", "constructor"],
            ));
            continue;
        }
        let form_errors = wit_item_errors(name, body, &["resource", "constructor", "static"]);
        if !form_errors.is_empty() {
            errors.extend(form_errors);
            continue;
        }
        let functions = wit_function_names(body);
        if actual.insert(name.clone(), functions).is_some() {
            errors.push(format!("duplicate imported interface {name}"));
        }
    }
    if errors.is_empty() {
        for name in &imports {
            if !actual.contains_key(name) {
                errors.push(format!("imported interface {name} was not found"));
            }
        }
        if !saw_types {
            errors.push("missing interface types".to_owned());
        }
    }
    if errors.is_empty() {
        Ok(actual)
    } else {
        Err(errors.join("; "))
    }
}

#[test]
fn closed_inventory_has_zero_open_rows() {
    let contract = bus_v2_contract();
    let open: Vec<_> = contract
        .lines()
        .filter(|row| row.starts_with('|'))
        .filter(|row| table_columns(row).get(2) == Some(&"open"))
        .collect();
    assert!(open.is_empty(), "open host-call rows: {open:?}");
    let row = "| mapped | open | undecided | peer | Message | gossip_send |";
    assert!(closed_list_row_error(&table_columns(row), row).is_some());
}

fn messaging_wit() -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../wit-bus-v2/deps/elastos-messaging-0.1.0/package.wit");
    fs::read_to_string(path).unwrap()
}

fn messaging_interfaces(wit: &str) -> Result<BTreeMap<String, BTreeSet<String>>, String> {
    // Start with the encoder's WIT resolver and an empty component. This
    // dependency package has no world of its own.
    let component = wit_component::decode(&wasm_encoder::Component::HEADER).unwrap();
    let mut resolve = component.resolve().clone();
    let package = resolve
        .push_str("package.wit", wit)
        .map_err(|e| e.to_string())?;
    if !resolve.packages[package].worlds.is_empty() {
        return Err("unexpected world in messaging package".to_owned());
    }
    let mut interfaces = BTreeMap::new();
    for (name, id) in &resolve.packages[package].interfaces {
        let interface = &resolve.interfaces[*id];
        for (item, ty) in &interface.types {
            if resolve.types[*ty].kind.as_str() == "resource" {
                return Err(format!("unexpected messaging resource {name}.{item}"));
            }
        }
        if name == "types" && !interface.functions.is_empty() {
            return Err("messaging types contains a function".to_owned());
        }
        interfaces.insert(
            resolve.id_of(*id).unwrap(),
            interface.functions.keys().cloned().collect(),
        );
    }
    Ok(interfaces)
}

#[test]
fn messaging_rejects_an_added_world() {
    let wit = messaging_wit();
    messaging_interfaces(&wit).unwrap();
    let changed = format!("{wit}\nworld extra {{ import inbox; }}");
    assert_eq!(
        messaging_interfaces(&changed).unwrap_err(),
        "unexpected world in messaging package"
    );
}

#[test]
fn messaging_rejects_unlisted_items() {
    let wit = messaging_wit();
    let inbox = "elastos:messaging/inbox@0.1.0";
    let expected = closed_list("wit");
    assert_eq!(messaging_interfaces(&wit).unwrap()[inbox], expected[inbox]);
    let extra = wit.replace("interface inbox {", "interface inbox { extra: func();");
    assert_ne!(
        messaging_interfaces(&extra).unwrap()[inbox],
        expected[inbox]
    );
    for (interface, item, error) in [
        (
            "types",
            "extra: async func();",
            "messaging types contains a function",
        ),
        (
            "types",
            "resource handle;",
            "unexpected messaging resource types.handle",
        ),
        (
            "inbox",
            "resource handle { open: static func(); }",
            "unexpected messaging resource inbox.handle",
        ),
    ] {
        let start = format!("interface {interface} {{");
        let changed = wit.replace(&start, &format!("{start} {item}"));
        assert_eq!(messaging_interfaces(&changed).unwrap_err(), error);
    }
}

#[test]
fn layer_1_interfaces_and_operations_closed() {
    let wit = bus_v2_wit();
    let imports = world_imports(&wit).expect("world product-capsule-v2 imports");
    let mut expected = closed_list("wit");
    assert!(!imports.contains("credentials"));
    assert!(!expected.contains_key("credentials"));
    assert!(!tokens(&wit)
        .iter()
        .any(|token| token.value == "credentials"));
    // KIT-2 unit 1 adds the world interface `modules` with two operations.
    // `inputs` returns the admitted bundle bytes: root, dependencies, and
    // trusted creators. `instantiate` takes one child-module name, its bytes,
    // and an input. The closed inventory names `inputs` and `instantiate`.
    // The host answers only for an app whose signed parts it admitted. This row
    // records that interface.
    let mut messaging = messaging_interfaces(&messaging_wit()).expect("messaging WIT");
    assert_eq!(
        messaging.remove("elastos:messaging/types@0.1.0"),
        Some(BTreeSet::new())
    );
    let mut callable = imports.clone();
    callable.extend(messaging.keys().cloned());
    assert_eq!(callable, expected.keys().cloned().collect());
    // Only the Bus interfaces belong to the product-capsule-v2 world.
    expected.remove("elastos:messaging/inbox@0.1.0");
    assert_eq!(imports, expected.keys().cloned().collect());
    let mut actual = wit_operations(&wit).expect("wit operations");
    actual.extend(messaging);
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

/// An unlisted resource constructor and a static func are host items. The
/// same parser Layer 1 uses must reject them, and it must reject a callable
/// item inside `interface types`.
#[test]
fn extra_wit_resource_and_static_fail_closed_list() {
    let wit = bus_v2_wit();
    assert!(wit_operations(&wit).is_ok());
    let changed = wit.replacen(
        "interface clock {",
        "interface clock { resource handle { constructor(); open: static func() -> handle; }",
        1,
    );
    assert_ne!(changed, wit);
    let error = match wit_operations(&changed) {
        Ok(actual) => {
            panic!("unlisted resource constructor and static func were skipped: {actual:?}")
        }
        Err(error) => error,
    };
    assert!(
        error.contains("resource"),
        "resource item was skipped: {error}"
    );
    assert!(
        error.contains("constructor"),
        "resource constructor was skipped: {error}"
    );
    assert!(error.contains("static"), "static func was skipped: {error}");
    let types_changed = wit.replacen(
        "interface types {",
        "interface types { resource handle { constructor(); open: static async func(); }",
        1,
    );
    assert_ne!(types_changed, wit);
    let types_error = match wit_operations(&types_changed) {
        Ok(actual) => panic!("callable item in interface types was skipped: {actual:?}"),
        Err(error) => error,
    };
    for keyword in ["func", "async", "static", "resource", "constructor"] {
        assert!(
            types_error.contains(keyword),
            "interface types callable `{keyword}` was skipped: {types_error}"
        );
    }
}

#[test]
fn closed_list_rejects_bad_rows() {
    let bad_layer = "| extra | internal | owner | runtime | - | info |";
    let empty_ops = "| wit | internal | owner | runtime | - |  |";
    let undated = "| mapped | legacy | v1 compatibility | webspace | Read | ping |";
    let bad_month = "| mapped | legacy | 2026-13-01 v1 compatibility | webspace | Read | ping |";
    let dated = "| mapped | legacy | 2026-12-03 v1 compatibility | webspace | Read | ping |";
    for (row, needle) in [
        (bad_layer, "wit or mapped"),
        (empty_ops, "no operations"),
        (undated, "YYYY-MM-DD"),
        (bad_month, "YYYY-MM-DD"),
    ] {
        let error = closed_list_row_error(&table_columns(row), row)
            .unwrap_or_else(|| panic!("row was accepted: {row}"));
        assert!(
            error.contains(needle),
            "error {error:?} for {row} does not mention {needle}"
        );
    }
    assert!(closed_list_row_error(&table_columns(dated), dated).is_none());
}

/// The lines of the `## {title}` section, up to the next `## ` heading.
fn doc_section<'a>(doc: &'a str, title: &str) -> Vec<&'a str> {
    let heading = format!("## {title}");
    doc.lines()
        .skip_while(|line| *line != heading)
        .skip(1)
        .take_while(|line| !line.starts_with("## "))
        .collect()
}

/// P2-3 (8 Dec 2026): Sash and the CTO decided Bus addressing, so the doc keeps
/// it off the OPEN list, records the decision, and names `carrier` / `call`
/// as planned: not shipped, so neither the WIT nor the resource map has it.
#[test]
fn bus_v2_doc_lists_no_open_addressing_decision() {
    let doc = bus_v2_contract();
    let open: Vec<&str> = doc
        .lines()
        .skip_while(|line| *line != "The following decisions remain OPEN:")
        .skip(1)
        .skip_while(|line| line.is_empty())
        .take_while(|line| line.starts_with("- "))
        .collect();
    assert!(
        open.iter()
            .any(|item| item.contains("audio") && item.contains("streams")),
        "audio and streams must stay OPEN: {open:?}"
    );
    assert!(
        open.iter().any(|item| item.contains("edge-adapter")),
        "the provider edge-adapter boundary must stay OPEN: {open:?}"
    );
    for item in &open {
        let lower = item.to_ascii_lowercase();
        let addressing = lower
            .split(|c: char| !c.is_ascii_alphanumeric())
            .any(|word| matches!(word, "did" | "dids" | "number" | "numbers"))
            || lower.contains("address");
        assert!(!addressing, "addressing is decided, not OPEN: {item}");
    }

    let decision = doc_section(&doc, "Addressing decision (8 December 2026)").join("\n");
    for needle in [
        "Sash and the CTO",
        "any issuer",
        "shape only",
        "resolver chosen by the DID method",
        "`did:key` only",
        "Elastos Number",
        "alias",
        "grants no authority",
        "checked against that key",
        "endpoint_matches_peer",
        "Routing addresses never reach the guest",
        "The capsule keeps the DID; grants and audit record it",
        "Agent ids are not Bus addresses",
        "Home's DID",
    ] {
        assert!(
            decision.contains(needle),
            "addressing decision does not say {needle:?}"
        );
    }
    // The cited peer-key check must still exist where the doc says it is.
    let route = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/carrier_peer_route.rs");
    let route = fs::read_to_string(&route)
        .unwrap_or_else(|error| panic!("read {}: {error}", route.display()));
    assert!(
        route.contains("fn endpoint_matches_peer("),
        "BUS_V2.md cites endpoint_matches_peer in carrier_peer_route.rs; update both"
    );

    let planned = doc_section(&doc, "Planned operations");
    assert!(
        planned
            .iter()
            .any(|line| line.starts_with("- `carrier` / `call`") && line.contains("2026-12-08")),
        "planned carrier call row is missing: {planned:?}"
    );
    assert!(
        !planned.iter().any(|line| line.starts_with('|')),
        "planned operations are bullets, not closed-inventory rows"
    );
    let wit = wit_operations(&bus_v2_wit()).expect("wit operations");
    assert!(
        !wit.get("carrier").is_some_and(|ops| ops.contains("call")),
        "carrier call shipped in WIT: move it to the closed inventory"
    );
    assert!(
        !mapped_pairs()
            .get("carrier")
            .is_some_and(|ops| ops.contains("call")),
        "carrier call is mapped: move it to the closed inventory"
    );
}

/// OPEN (P2-3 and P2-10): report both directions of manifest/action drift.
/// The manifest scan walks the repository (see `manifests`); today it finds
/// 15 first-party provider manifests (v2.0.2 deleted the four legacy
/// decrypt, drm, key and rights provider manifests), including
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
    // v2.0.2: the 24 mapped-only legacy decrypt/drm/key/rights pairs left
    // with their schemes; `object/download_owned_copy` is new and mapped-only.
    // archive_entries, archive_preview_entry, and archive_extract_entries are
    // mapped and absent from the object-provider manifest.
    // The local Assistant bridge owns get and put without a provider manifest.
    // The Runtime owns messaging send and next_event, so no manifest does.
    // Home answers services list and change itself, for its own Sharing app,
    // and the eight of people, for its own People app.
    // `object/buy_offer` of 2.1 is in no manifest either.
    assert_eq!(mapped_only.len(), 63);
}

fn is_file_operation(scheme: &str, op: &str) -> bool {
    match scheme {
        "localhost" | "webspace" => op != "ping",
        "object" => !matches!(
            op,
            "status" | "events" | "buy" | "buy_offer" | "list_runtime_custody"
        ),
        "content" => op != "status",
        // `ensure_started` starts the IPFS node; it reads or stores no file.
        "ipfs" => !matches!(op, "status" | "health" | "ensure_started"),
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
    // v2.0.2: `object/download_owned_copy` joins the file operations;
    // `ipfs/ensure_started` and the 36 retired legacy pairs are not file
    // operations. The three archive object operations are file operations.
    assert_eq!(file.len(), 65);
    // Assistant get and put operate on the caller's workspace, outside WebSpace.
    // Messaging send and next_event name a person, not a file.
    // Services list and change are about what a person shares, not a file, and
    // the eight of people are about whom they know.
    // `object/buy_offer` pays for one item of a seller; it is no file either.
    assert_eq!(all.len() - file.len(), 109);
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
    let internal = [
        "assistant",
        "launch",
        "content",
        "inspect",
        "messaging",
        "peer",
        "people",
        "services",
    ];
    assert!(!first_party.contains_key("assistant"));
    assert!(!first_party.contains_key("messaging"));
    assert!(!first_party.contains_key("people"));
    assert!(!first_party.contains_key("services"));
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
/// Of the 28 pairs, `assistant/get` and `assistant/put` use the local workspace
/// bridge directly. The generic builder cannot dispatch either operation. Nor
/// can it dispatch `services/list` and `services/change` or the eight of
/// `people`: Home answers those itself, for its own Sharing and People apps.
/// Retiring `drm` (7), `key` (7), `decrypt` (6) and `rights` (4) previously
/// reduced the gap from 40 to 16. Those schemes shared the nine-operation
/// `read_only_provider_action` helper with smaller builders. `did` 6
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
/// not name them. `list_peers` stays on that list. The three archive object
/// operations are dispatchable, so they stay outside this gap. The mapped
/// pair count is 173.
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
        ("assistant", ["get", "put"].as_slice()),
        ("browser-engine", ["readiness"].as_slice()),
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
            "people",
            [
                "add", "look", "profile", "public", "refresh", "remove", "request", "summary",
            ]
            .as_slice(),
        ),
        ("services", ["change", "list"].as_slice()),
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
    // object_resource dispatches all three archive operations. Only the
    // local Assistant bridge dispatches assistant/get and assistant/put.
    assert_eq!(pairs(&table).len(), 174);
    assert_eq!(total, 28);
    assert_eq!(gap, expected);
}
