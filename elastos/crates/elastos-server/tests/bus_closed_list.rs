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
    if !matches!(columns[1], "wit" | "mapped") {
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
    let table = contract
        .lines()
        .skip_while(|line| !line.starts_with("| Layer |"));
    for row in table.take_while(|line| line.starts_with('|')) {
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

fn package(pin: &str) -> &'static str {
    let package = elastos_common::pinned_wit_package(pin).expect("a pinned package");
    std::str::from_utf8(package.wit_bytes).unwrap()
}

/// Every package that an app can name, as its text stands here.
fn packages() -> Vec<(&'static str, String)> {
    let all = elastos_common::PINNED_WIT_PACKAGES.iter();
    all.map(|it| (it.pin_id, package(it.pin_id).to_owned()))
        .collect()
}

/// The functions of each interface of `packages`, by its whole name.
///
/// A right and a person are the two resources: only Home makes one. Another one
/// (with its constructor and static functions) would be a second way into the
/// host, so it is an error. So is a function in an interface
/// `types`, and a world other than the one of core, which says what every app
/// exports, and the one that names all of the larger screen in one line.
fn wit_operations(
    packages: &[(&str, String)],
) -> Result<BTreeMap<String, BTreeSet<String>>, String> {
    // Start with the encoder's WIT resolver and an empty component.
    let component = wit_component::decode(&wasm_encoder::Component::HEADER).unwrap();
    let mut resolve = component.resolve().clone();
    let mut interfaces = BTreeMap::new();
    for (pin, wit) in packages {
        let package = resolve
            .push_str("package.wit", wit)
            .map_err(|error| format!("{pin}: {error}"))?;
        let worlds: Vec<_> = resolve.packages[package].worlds.keys().cloned().collect();
        let expected: &[&str] = match *pin {
            "elastos:core@0.1" => &["core"],
            "elastos:ui@0.3" => &["app-screen"],
            _ => &[],
        };
        if worlds != expected {
            return Err(format!("unexpected world in {pin}"));
        }
        for (name, id) in &resolve.packages[package].interfaces {
            let interface = &resolve.interfaces[*id];
            for (item, ty) in &interface.types {
                let handle = *pin == "elastos:core@0.1" && name == "handles";
                let agreed = handle && matches!(item.as_str(), "grant" | "person");
                if resolve.types[*ty].kind.as_str() == "resource" && !agreed {
                    return Err(format!("unexpected resource {name}.{item} in {pin}"));
                }
            }
            if name == "types" && !interface.functions.is_empty() {
                return Err(format!("the types of {pin} contain a function"));
            }
            interfaces.insert(
                resolve.id_of(*id).unwrap(),
                interface.functions.keys().cloned().collect(),
            );
        }
    }
    Ok(interfaces)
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

/// The packages with one of them changed.
fn with_change(pin: &str, from: &str, to: &str) -> Vec<(&'static str, String)> {
    let mut all = packages();
    let (_, wit) = all.iter_mut().find(|(id, _)| *id == pin).unwrap();
    assert!(wit.contains(from), "{pin} has no {from:?}");
    *wit = wit.replacen(from, to, 1);
    all
}

#[test]
fn a_package_rejects_an_added_world() {
    wit_operations(&packages()).unwrap();
    let start = "interface inbox {";
    let changed = with_change(
        "elastos:messaging@0.1",
        start,
        &format!("world extra {{ import inbox; }} {start}"),
    );
    assert_eq!(
        wit_operations(&changed).unwrap_err(),
        "unexpected world in elastos:messaging@0.1"
    );
}

/// An extra function changes the list. A resource, its static functions and a
/// function beside the types never get that far, in any package.
#[test]
fn packages_reject_unlisted_items() {
    let expected = closed_list("wit");
    for (pin, interface) in [
        ("elastos:messaging@0.1", "inbox"),
        ("elastos:core@0.1", "clock"),
        ("elastos:core@0.1", "handles"),
        ("elastos:ui@0.2", "ui"),
    ] {
        let start = format!("interface {interface} {{");
        let extra = with_change(pin, &start, &format!("{start} extra: func();"));
        let extra = wit_operations(&extra).unwrap();
        assert!(!check_closed(&extra, "wit"), "{pin}");
        let name = |name: &&String| name.contains(&format!("/{interface}@"));
        let name = extra.keys().find(name).unwrap();
        assert_ne!(extra[name], expected[name]);

        let resource = "resource handle { constructor(); open: static func() -> handle; }";
        let changed = with_change(pin, &start, &format!("{start} {resource}"));
        assert_eq!(
            wit_operations(&changed).unwrap_err(),
            format!("unexpected resource {interface}.handle in {pin}")
        );
    }
    // An app that could make a right would need no yes.
    let start = "resource grant {";
    let made = format!("{start} constructor();");
    let made = wit_operations(&with_change("elastos:core@0.1", start, &made)).unwrap();
    assert!(!check_closed(&made, "wit"));
    for pin in ["elastos:messaging@0.1", "elastos:core@0.1"] {
        let start = "interface types {";
        let changed = with_change(pin, start, &format!("{start} extra: async func();"));
        assert_eq!(
            wit_operations(&changed).unwrap_err(),
            format!("the types of {pin} contain a function")
        );
        let changed = with_change(pin, start, &format!("{start} resource handle;"));
        assert_eq!(
            wit_operations(&changed).unwrap_err(),
            format!("unexpected resource types.handle in {pin}")
        );
    }
}

#[test]
fn layer_1_interfaces_and_operations_closed() {
    let mut actual = wit_operations(&packages()).expect("the pinned packages");
    // Home calls this one. An app cannot import it.
    let lifecycle = actual.remove("elastos:core/lifecycle@0.1.0").unwrap();
    assert_eq!(lifecycle, BTreeSet::from(["run".to_owned()]));
    // What may be imported is the table that build, install and start read.
    let importable: BTreeSet<_> = elastos_common::PINNED_WIT_PACKAGES
        .iter()
        .flat_map(|it| {
            let (package, version) = it.package_name.split_once('@').unwrap();
            it.imports
                .iter()
                .map(move |name| format!("{package}/{name}@{version}"))
        })
        .collect();
    assert_eq!(importable, actual.keys().cloned().collect());
    // Types alone reach nothing, so the list has no row for them.
    let types: Vec<_> = (actual.iter().filter(|(_, calls)| calls.is_empty()))
        .map(|(name, _)| name.split(['/', '@']).nth(1).unwrap().to_owned())
        .collect();
    assert_eq!(types, ["types", "types", "elements", "types"]);
    actual.retain(|_, calls| !calls.is_empty());
    assert!(!actual.keys().any(|name| name.contains("credentials")));
    assert!(check_closed(&actual, "wit"), "WIT drift: {actual:?}");
}

/// The list of names in docs/BUS_V2.md and the one that Home goes by.
#[test]
fn the_general_call_reaches_what_the_contract_says() {
    let contract = bus_v2_contract();
    let (_, section) = contract
        .split_once("## What the general call reaches")
        .expect("the section about the general call");
    let (section, _) = section.split_once("\n## ").unwrap();
    let rows = section.lines().filter(|line| line.starts_with("| `"));
    let names: BTreeSet<&str> = rows
        .flat_map(|row| table_columns(row)[1].split('`').skip(1).step_by(2))
        .filter(|name| !name.contains(':'))
        .collect();
    assert_eq!(names.len(), 15, "{names:?}");
    let reached = |name: &str| {
        let written = [
            format!("localhost://{name}/x"),
            format!("elastos://{name}/x"),
        ];
        written.map(|uri| elastos_common::localhost::is_in_the_general_call(&uri))
    };
    for name in &names {
        assert!(reached(name).contains(&true), "{name}");
    }
    // Everything else that the resource map knows, and what has an interface.
    let others = mapped_pairs().into_keys().filter(|name| {
        !names.contains(name.as_str()) && !matches!(name.as_str(), "localhost" | "webspace")
    });
    for name in others.chain(["core", "ui", "modules", "ElastOS", "MyWebSite"].map(String::from)) {
        assert_eq!(reached(&name), [false, false], "{name}");
    }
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

/// Addressing is defined, and both the interface and resource map include the call.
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

    let decision = doc_section(&doc, "Addressing decision").join("\n");
    for needle in [
        "Runtime resolves the address. A short number is an alias, not a destination.",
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
        // The app has a handle and Home the DID.
        "an app holds a person as a handle, and Home knows whose it is",
        "Grants\n  and audit record the DID",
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
    // Each planned operation needs a check here that fails when it ships.
    assert!(
        !planned.iter().any(|line| line.starts_with(['-', '|'])),
        "an operation is planned, and nothing here notices when it ships: {planned:?}"
    );
    // The one that was planned has shipped: the table has it in both layers.
    let shipped = BTreeSet::from(["ask", "next", "answer"].map(str::to_owned));
    let wit = wit_operations(&packages()).expect("the pinned packages");
    assert_eq!(wit["elastos:carrier/call@0.1.0"], shipped);
    assert_eq!(mapped_pairs()["connections"], shipped);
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
    // The Runtime owns messaging send, next_event, look_up and shown, and the three
    // calls between two people's apps, so no manifest does.
    // Home answers services list and change itself, for its own Sharing app,
    // system look and change for its own System app, the ten of people for
    // its own People app and the 30 of chat for its own Chat app. It owns launch
    // load and keep too: the saved games of one start. `object/buy_offer` of 2.1 is
    // in no manifest either.
    assert_eq!(mapped_only.len(), 104);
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

/// Count file operations against every other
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
    // So are load and keep of a saved game.
    assert_eq!(file.len(), 67);
    // Assistant get and put operate on the caller's workspace, outside WebSpace.
    // The four of messaging are about a person and a message, not a file. So are the
    // three calls between two people's apps.
    // Services list and change are about what a person shares, system look and
    // change about how a Home is set up, the ten of people about whom they
    // know, and the 30 of chat about a conversation. None names a file.
    // `object/buy_offer` pays for one item of a seller; it is no file either.
    assert_eq!(all.len() - file.len(), 148);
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
        "chat",
        "connections",
        "launch",
        "content",
        "inspect",
        "messaging",
        "peer",
        "people",
        "services",
        "system",
    ];
    assert!(!first_party.contains_key("assistant"));
    assert!(!first_party.contains_key("chat"));
    assert!(!first_party.contains_key("connections"));
    assert!(!first_party.contains_key("messaging"));
    assert!(!first_party.contains_key("people"));
    assert!(!first_party.contains_key("services"));
    assert!(!first_party.contains_key("system"));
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
/// Of the 61 pairs, `assistant/get` and `assistant/put` use the local workspace
/// bridge directly. The generic builder cannot dispatch either operation. Nor
/// can it dispatch `services/list`, `services/change`, `system/look`,
/// `system/change` or the nine of `people` or the 30 of `chat`: Home answers those itself,
/// for its own Sharing, System, People and Chat apps.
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
/// pair count is 212.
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
            "chat",
            [
                "access",
                "access_change",
                "access_link",
                "add_contact",
                "cancel_invite",
                "delete_message",
                "file_keep",
                "file_look",
                "file_part",
                "file_post",
                "file_read",
                "file_send",
                "file_start",
                "find",
                "friend_file",
                "keep_text",
                "mark_unread",
                "news",
                "person_id",
                "place",
                "quiet_hours",
                "refuse_guest",
                "remove_guest",
                "rows",
                "send",
                "shared_get",
                "shared_look",
                "show_me",
                "unsent",
                "web_door",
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
            "people",
            [
                "add", "confirm", "look", "profile", "public", "refresh", "remove", "request",
                "summary", "unblock",
            ]
            .as_slice(),
        ),
        ("services", ["change", "list"].as_slice()),
        ("system", ["change", "look"].as_slice()),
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
    // local Assistant bridge dispatches assistant/get and assistant/put. The
    // bridge dispatches the three calls between two people's apps.
    assert_eq!(pairs(&table).len(), 215);
    assert_eq!(total, 62);
    assert_eq!(gap, expected);
}
