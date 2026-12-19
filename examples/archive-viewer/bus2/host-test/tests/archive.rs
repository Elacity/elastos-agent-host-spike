//! Bus v2 host tests for Archive Manager: the resident archive reader in the
//! Bus v2 proof's stub host (`examples/bus2-proof/host`). It reads one archive
//! by grant under its cap, lists ZIP and ustar tar entries through the shared
//! `archive-viewer` core, renders typed UI blocks with `ui.present`, stops when
//! its events close, refuses missing grants with a named `bus-error` and no
//! rendered frame, and shows the refusal reason with no entries for corrupt
//! archives.
// The Bus v2 proof's own test helpers (`guest`, `within`, `sha256_hex`), used
// as they are.
#[path = "../../../../bus2-proof/host/tests/common/mod.rs"]
mod common;

use std::time::Duration;

use bus2_host::{
    run_resident, BusError, Ending, Event, HostState, Limits, ListItem, Node, Outcome, StubObject,
    Ticker,
};
use wasmparser::{Encoding, Parser, Payload};
use wasmtime::component::Component;

const ZIP_URI: &str = "localhost://Users/self/Documents/trip.zip";
const TAR_URI: &str = "localhost://Users/self/Documents/trip.tar";
const EXACT_ZIP_URI: &str = "localhost://Users/self/Documents/exact.zip";
const CORRUPT_RAW_URI: &str = "localhost://Users/self/Documents/corrupt.bin";
const CORRUPT_ZIP_URI: &str = "localhost://Users/self/Documents/truncated.zip";
const CORRUPT_TAR_URI: &str = "localhost://Users/self/Documents/bad-checksum.tar";
const APPDATA_URI: &str = "localhost://Users/self/.AppData/App/archive-viewer/view.json";
const BAD_NAME_URI: &str = "localhost://Users/self/Documents/a\u{0001}.zip";
const GUEST_CAP: usize = 1024 * 1024;

fn parse_archive(bytes: &[u8]) -> Result<Vec<u8>, BusError> {
    Ok(archive_parser::codec_of(bytes))
}

fn state_with(objects: &[(&str, Vec<u8>)]) -> HostState {
    let mut state = HostState::default();
    for (uri, bytes) in objects {
        state
            .policy
            .push(((*uri).to_string(), vec!["read".to_string()]));
        state
            .objects
            .insert((*uri).to_string(), StubObject::new(bytes.clone()));
    }
    state.policy.push((
        "elastos://archive-parser/bus2-proof-guest".to_string(),
        vec!["execute".to_string()],
    ));
    state.parser = Some(parse_archive);
    state
}

fn assert_read_then_execute(outcome: &Outcome, uri: &str) {
    assert_eq!(outcome.state.grants.len(), 2);
    assert_eq!(outcome.state.grants[0].resource, uri);
    assert_eq!(outcome.state.grants[0].actions, ["read"]);
    assert_eq!(
        outcome.state.grants[1].resource,
        "elastos://archive-parser/bus2-proof-guest"
    );
    assert_eq!(outcome.state.grants[1].actions, ["execute"]);
}

fn run_guest(state: HostState, uris: Vec<&'static str>, hold: Duration) -> Outcome {
    common::within(Duration::from_secs(30), async move {
        let engine = bus2_host::engine().unwrap();
        let _ticker = Ticker::start(&engine, Duration::from_millis(10));
        let component = Component::new(&engine, common::guest("archive_bus2_guest")).unwrap();
        run_resident(
            &engine,
            &component,
            state,
            Limits::default(),
            async move |events| {
                for uri in uris {
                    events.send(Event::Message(uri.as_bytes().to_vec()));
                }
                tokio::time::sleep(hold).await;
            },
        )
        .await
        .unwrap()
    })
}

fn piece_text(spans: &[bus2_host::Piece]) -> String {
    spans.iter().map(|span| span.text.as_str()).collect()
}

fn list_items(nodes: &[Node]) -> Vec<String> {
    nodes
        .iter()
        .filter_map(|node| match node {
            Node::List { items, .. } => Some(items),
            Node::Heading { .. }
            | Node::Paragraph { .. }
            | Node::Code { .. }
            | Node::Quote { .. }
            | Node::Rule
            | Node::Button { .. }
            | Node::Image { .. } => None,
        })
        .flatten()
        .map(|item| match item {
            ListItem::Spans(spans) => piece_text(spans),
            ListItem::Blocks(_) => panic!("archive listing rows are spans, not nested blocks"),
        })
        .collect()
}

fn all_text(nodes: &[Node]) -> Vec<String> {
    let mut out = Vec::new();
    for node in nodes {
        match node {
            Node::Heading { spans, .. }
            | Node::Paragraph { spans }
            | Node::Button { spans, .. } => {
                out.push(piece_text(spans));
            }
            Node::List { items, .. } => {
                for item in items {
                    if let ListItem::Spans(spans) = item {
                        out.push(piece_text(spans));
                    }
                }
            }
            Node::Code { text } => out.push(text.clone()),
            Node::Quote { paragraphs } => {
                for paragraph in paragraphs {
                    out.push(piece_text(paragraph));
                }
            }
            Node::Rule => out.push("—".to_string()),
            Node::Image { alt, .. } => out.push(alt.clone()),
        }
    }
    out
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &byte in bytes {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

/// Builds a stored (method 0) ZIP archive byte by byte.
fn build_zip(entries: &[(&str, &[u8], u16)]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut offsets = Vec::with_capacity(entries.len());
    for (name, data, flags) in entries {
        offsets.push(out.len() as u32);
        let name_bytes = name.as_bytes();
        let crc = crc32(data);
        out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&flags.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(name_bytes);
        out.extend_from_slice(data);
    }
    let directory_offset = out.len() as u32;
    for ((name, data, flags), offset) in entries.iter().zip(&offsets) {
        let name_bytes = name.as_bytes();
        let crc = crc32(data);
        out.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&flags.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&offset.to_le_bytes());
        out.extend_from_slice(name_bytes);
    }
    let directory_size = out.len() as u32 - directory_offset;
    out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&directory_size.to_le_bytes());
    out.extend_from_slice(&directory_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

/// Builds a ustar tar archive byte by byte: one 512-byte header per entry,
/// padded payload, and two trailing zero blocks.
fn build_tar(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    for (name, data) in entries {
        let mut block = vec![0u8; 512];
        block[..name.len()].copy_from_slice(name.as_bytes());
        block[100..108].copy_from_slice(b"0000644\0");
        block[108..116].copy_from_slice(b"0000000\0");
        block[116..124].copy_from_slice(b"0000000\0");
        block[124..136].copy_from_slice(format!("{:011o}\0", data.len()).as_bytes());
        block[136..148].copy_from_slice(b"00000000000\0");
        block[148..156].copy_from_slice(b"        ");
        block[156] = if name.ends_with('/') { b'5' } else { b'0' };
        block[257..263].copy_from_slice(b"ustar\0");
        block[263..265].copy_from_slice(b"00");
        let sum: u64 = block.iter().map(|&byte| u64::from(byte)).sum();
        block[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
        out.extend_from_slice(&block);
        out.extend_from_slice(data);
        out.resize(out.len() + (512 - data.len() % 512) % 512, 0);
    }
    out.extend([0u8; 1024]);
    out
}

/// Host interfaces in the sealed `product-capsule-v2` world (no `credentials`,
/// no `wasi:*`, no Bus v1 `@1.0.0`).
const ALLOWED_BUS_V2_IMPORTS: &[&str] = &[
    "elastos:bus/types@2.0.0",
    "elastos:bus/runtime@2.0.0",
    "elastos:bus/identity@2.0.0",
    "elastos:bus/capabilities@2.0.0",
    "elastos:bus/providers@2.0.0",
    "elastos:bus/clock@2.0.0",
    "elastos:bus/random@2.0.0",
    "elastos:bus/ui@2.0.0",
];

/// Exact Component Model async core builtins emitted by `wit-bindgen 0.60` /
/// `wit-component 0.254.2` for `product-capsule-v2` (mirrors
/// `elastos/crates/elastos-server/src/component.rs`).
const ALLOWED_V2_CORE_BUILTINS: &[(&str, &str)] = &[
    ("$root", "[backpressure-inc]"),
    ("$root", "[backpressure-dec]"),
    ("$root", "[waitable-set-new]"),
    ("$root", "[waitable-set-wait]"),
    ("$root", "[waitable-set-poll]"),
    ("$root", "[waitable-set-drop]"),
    ("$root", "[waitable-join]"),
    ("$root", "[thread-yield]"),
    ("$root", "[subtask-drop]"),
    ("$root", "[subtask-cancel]"),
    ("$root", "[context-get-0]"),
    ("$root", "[context-set-0]"),
    ("[export]$root", "[task-cancel]"),
    ("[export]elastos:bus/lifecycle@2.0.0", "[task-return]run"),
    ("[export]elastos:bus/lifecycle@2.0.0", "[stream-new-0]run"),
    (
        "[export]elastos:bus/lifecycle@2.0.0",
        "[stream-cancel-read-0]run",
    ),
    (
        "[export]elastos:bus/lifecycle@2.0.0",
        "[stream-cancel-write-0]run",
    ),
    (
        "[export]elastos:bus/lifecycle@2.0.0",
        "[stream-drop-readable-0]run",
    ),
    (
        "[export]elastos:bus/lifecycle@2.0.0",
        "[stream-drop-writable-0]run",
    ),
    (
        "[export]elastos:bus/lifecycle@2.0.0",
        "[async-lower][stream-read-0]run",
    ),
    (
        "[export]elastos:bus/lifecycle@2.0.0",
        "[async-lower][stream-write-0]run",
    ),
];

fn check_core_import(module: &str, name: &str, allow_component_shims: bool) -> Result<(), String> {
    if ALLOWED_BUS_V2_IMPORTS.contains(&module) {
        return Ok(());
    }
    if ALLOWED_V2_CORE_BUILTINS
        .iter()
        .any(|(m, n)| *m == module && *n == name)
    {
        return Ok(());
    }
    if allow_component_shims
        && module.is_empty()
        && (name == "$imports" || name.bytes().all(|byte| byte.is_ascii_digit()))
    {
        return Ok(());
    }
    let why = format!("core import {module:?}::{name:?} is outside the sealed Bus v2 world");
    Err(why)
}

fn check_sealed_core_module(core: &[u8]) -> Result<Vec<(String, String)>, String> {
    let mut saw_header = false;
    let mut imports = Vec::new();
    for payload in Parser::new(0).parse_all(core) {
        let payload = payload.map_err(|err| format!("parse core wasm: {err}"))?;
        match payload {
            Payload::Version { encoding, .. } if !saw_header => {
                saw_header = true;
                if encoding != Encoding::Module {
                    return Err("expected a core WebAssembly module".to_string());
                }
            }
            Payload::ImportSection(section) => {
                for import in section.into_imports() {
                    let import = import.map_err(|err| format!("parse import: {err}"))?;
                    check_core_import(import.module, import.name, false)?;
                    let module = import.module.to_string();
                    let name = import.name.to_string();
                    imports.push((module, name));
                }
            }
            Payload::ExportSection(section) => {
                for export in section {
                    let export = export.map_err(|err| format!("parse export: {err}"))?;
                    if export.name.contains("@1.")
                        || (export.name.starts_with("elastos:bus/")
                            && !export.name.starts_with("elastos:bus/lifecycle@2.0.0"))
                    {
                        let name = export.name;
                        return Err(format!("core export {name:?} is outside Bus v2"));
                    }
                }
            }
            _ => {}
        }
    }
    if !saw_header {
        return Err("core WebAssembly module is empty".to_string());
    }
    Ok(imports)
}

#[test]
fn the_guest_core_module_has_no_bus_v1_or_foreign_imports() {
    // Prove the checker itself refuses Bus v1 and WASI core imports.
    let v1_wat = r#"(module (import "elastos:bus/providers@1.0.0" "invoke" (func)))"#;
    let v1_core = wat::parse_str(v1_wat).unwrap();
    assert!(check_sealed_core_module(&v1_core).is_err());

    let wasi_wat = r#"(module (import "wasi:io/streams@0.2.0" "read" (func)))"#;
    let wasi_core = wat::parse_str(wasi_wat).unwrap();
    assert!(check_sealed_core_module(&wasi_core).is_err());

    let core_path = common::root()
        .join("target/wasm32-unknown-unknown/release")
        .join("archive_bus2_guest.wasm");
    let core =
        std::fs::read(&core_path).unwrap_or_else(|err| panic!("{}: {err}", core_path.display()));
    let core_imports = check_sealed_core_module(&core)
        .unwrap_or_else(|err| panic!("{}: {err}", core_path.display()));
    for used in ["capabilities", "providers", "ui", "identity"] {
        let module = format!("elastos:bus/{used}@2.0.0");
        assert!(
            core_imports.iter().any(|(m, _)| *m == module),
            "missing core import {module}: {core_imports:?}"
        );
    }

    // Also check the componentized guest's top-level and embedded core imports.
    let component = bus2_host::componentize(&core).unwrap();
    let component_imports = bus2_host::admission::check_imports(&component).unwrap();
    assert!(
        component_imports
            .iter()
            .all(|name| ALLOWED_BUS_V2_IMPORTS.contains(&name.as_str())),
        "unexpected component import: {component_imports:?}"
    );
    for payload in Parser::new(0).parse_all(&component) {
        let payload = payload.unwrap();
        if let Payload::ImportSection(section) = payload {
            for import in section.into_imports() {
                let import = import.unwrap();
                let (module, name) = (import.module, import.name);
                check_core_import(module, name, true).unwrap();
            }
        }
    }
}

#[test]
fn the_guest_imports_only_the_bus_v2_interfaces_it_uses() {
    let bytes = common::guest("archive_bus2_guest");
    let imports = bus2_host::admission::check_imports(&bytes).unwrap();
    assert!(imports
        .iter()
        .all(|name| name.starts_with("elastos:bus/") && name.ends_with("@2.0.0")));
    for used in ["capabilities", "providers", "ui", "identity"] {
        assert!(
            imports.contains(&format!("elastos:bus/{used}@2.0.0")),
            "missing expected import {used}: {imports:?}"
        );
    }
    assert!(
        !imports.contains(&"elastos:bus/credentials@2.0.0".to_string()),
        "product Bus v2 component must not import test-only credentials: {imports:?}"
    );
    let engine = bus2_host::engine().unwrap();
    bus2_host::admission::admit(&engine, &bytes).unwrap();
}

#[test]
fn the_capsule_manifest_passes_bus_v2_checks() {
    let root = common::root();
    let manifest_path = root.join("guests/archive/capsule.json");
    let wit_path = root.join("../../../elastos/wit-bus-v2/elastos-bus-v2.wit");
    let manifest: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&manifest_path).unwrap()).unwrap();
    let object = manifest.as_object().expect("manifest must be an object");

    let field = |key| object.get(key).and_then(|v| v.as_str());
    assert_eq!(field("schema"), Some("elastos.capsule/v1"));
    assert_eq!(field("name"), Some("archive-manager"));
    assert_eq!(field("role"), Some("app"));
    assert_eq!(field("type"), Some("wasm"));
    assert_eq!(field("runtime_abi"), Some("elastos.component/v1"));
    assert_eq!(field("bus_contract"), Some("elastos:bus@2.0.0"));
    assert_eq!(field("execution"), Some("component"));
    assert_eq!(
        field("entrypoint"),
        Some("archive-bus2-guest.component.wasm")
    );

    let wit_sha256 = common::sha256_hex(&std::fs::read(&wit_path).unwrap());
    assert_eq!(
        field("wit_world_sha256"),
        Some(wit_sha256.as_str()),
        "wit_world_sha256 must match elastos/wit-bus-v2/elastos-bus-v2.wit"
    );

    // No agent, no access, no network, no provider authority.
    for forbidden in [
        "agent",
        "access",
        "provides",
        "authority",
        "permissions",
        "microvm",
    ] {
        assert!(
            !object.contains_key(forbidden),
            "manifest must not declare {forbidden}"
        );
    }

    // Only known CapsuleManifest keys.
    let allowed_keys = [
        "schema",
        "version",
        "name",
        "description",
        "author",
        "role",
        "type",
        "runtime_abi",
        "bus_contract",
        "wit_world_sha256",
        "execution",
        "entrypoint",
        "asks",
        "resources",
    ];
    for key in object.keys() {
        assert!(
            allowed_keys.contains(&key.as_str()),
            "unexpected manifest key {key:?}"
        );
    }

    let asks = object
        .get("asks")
        .and_then(|v| v.as_array())
        .expect("asks must be a list");
    assert_eq!(asks.len(), 1);
    assert_eq!(
        asks[0].get("resource").and_then(|v| v.as_str()),
        Some("localhost://Users/self/*")
    );
    assert_eq!(
        asks[0].get("actions").and_then(|v| v.as_array()),
        Some(&vec![serde_json::json!("read")])
    );
}

#[test]
fn a_granted_zip_archive_renders_its_heading_and_entries() {
    let zip = build_zip(&[
        ("notes.txt", b"pack boots\n", 0),
        ("docs/", b"", 0),
        ("docs/map.md", b"# Trail\n", 0),
    ]);
    let outcome = run_guest(
        state_with(&[(ZIP_URI, zip)]),
        vec![ZIP_URI],
        Duration::from_millis(100),
    );
    assert_eq!(outcome.ending, Ending::Stopped);
    assert_eq!(outcome.state.frames.len(), 1);

    let nodes = &outcome.state.frames[0].nodes;
    assert!(
        matches!(
            &nodes[0],
            Node::Heading { level: 1, spans } if piece_text(spans).contains(ZIP_URI)
        ),
        "{nodes:?}"
    );
    let rows = list_items(nodes);
    assert_eq!(rows.len(), 3, "{rows:?}");
    assert!(
        rows[0].contains("notes.txt") && rows[0].contains("file"),
        "{rows:?}"
    );
    assert!(
        rows[1].contains("docs/") && rows[1].contains("directory"),
        "{rows:?}"
    );
    assert!(
        rows[2].contains("docs/map.md") && rows[2].contains("file"),
        "{rows:?}"
    );

    assert_read_then_execute(&outcome, ZIP_URI);
}

#[test]
fn a_granted_tar_archive_renders_its_heading_and_entries() {
    let tar = build_tar(&[
        ("hello.txt", b"hello tar\n"),
        ("nested/", b""),
        ("nested/info.txt", b"ustar"),
    ]);
    let outcome = run_guest(
        state_with(&[(TAR_URI, tar)]),
        vec![TAR_URI],
        Duration::from_millis(100),
    );
    assert_eq!(outcome.ending, Ending::Stopped);
    assert_eq!(outcome.state.frames.len(), 1);

    let nodes = &outcome.state.frames[0].nodes;
    assert!(
        matches!(
            &nodes[0],
            Node::Heading { level: 1, spans } if piece_text(spans).contains(TAR_URI)
        ),
        "{nodes:?}"
    );
    let rows = list_items(nodes);
    assert_eq!(rows.len(), 3, "{rows:?}");
    assert!(
        rows[0].contains("hello.txt") && rows[0].contains("file"),
        "{rows:?}"
    );
    assert!(
        rows[1].contains("nested/") && rows[1].contains("directory"),
        "{rows:?}"
    );
    assert!(
        rows[2].contains("nested/info.txt") && rows[2].contains("file"),
        "{rows:?}"
    );

    assert_read_then_execute(&outcome, TAR_URI);
}

#[test]
fn a_resident_guest_lists_zip_then_tar_and_stops_when_events_close() {
    let zip = build_zip(&[("alpha.txt", b"one", 0)]);
    let tar = build_tar(&[("beta.txt", b"two")]);
    let outcome = run_guest(
        state_with(&[(ZIP_URI, zip), (TAR_URI, tar)]),
        vec![ZIP_URI, TAR_URI],
        Duration::from_millis(100),
    );
    assert_eq!(outcome.ending, Ending::Stopped);
    assert_eq!(outcome.state.frames.len(), 2);
    assert!(list_items(&outcome.state.frames[0].nodes)[0].contains("alpha.txt"));
    assert!(list_items(&outcome.state.frames[1].nodes)[0].contains("beta.txt"));
}

#[test]
fn no_grant_returns_a_denied_bus_error_and_renders_nothing() {
    let zip = build_zip(&[("secret.txt", b"hidden", 0)]);
    let mut state = state_with(&[(ZIP_URI, zip)]);
    state.policy.clear();

    let outcome = run_guest(state, vec![ZIP_URI], Duration::from_millis(50));
    match &outcome.ending {
        Ending::ReturnedError(BusError::Denied(why)) => {
            assert!(why.contains(ZIP_URI), "expected denied URI: {why}");
        }
        other => panic!("expected ReturnedError(Denied), got {other:?}"),
    }
    assert!(
        outcome.state.frames.is_empty(),
        "nothing may be rendered without a grant: {:?}",
        outcome.state.frames
    );
    assert!(
        outcome.state.reads.is_empty(),
        "no read may start without a grant"
    );
}

#[test]
fn a_revoked_grant_stops_the_read_and_renders_nothing() {
    let zip = build_zip(&[("secret.txt", b"hidden", 0)]);
    let mut state = state_with(&[(ZIP_URI, zip)]);
    state.revoked.push("grant:1".to_string());

    let outcome = run_guest(state, vec![ZIP_URI], Duration::from_millis(50));
    match &outcome.ending {
        Ending::ReturnedError(BusError::Denied(why)) => {
            assert!(why.contains("grant:1"), "expected grant:1: {why}");
        }
        other => panic!("expected ReturnedError(Denied), got {other:?}"),
    }
    assert_eq!(outcome.state.grants.len(), 1);
    assert!(
        outcome.state.frames.is_empty(),
        "nothing may be rendered when providers.invoke is denied: {:?}",
        outcome.state.frames
    );
    assert!(
        outcome.state.reads.is_empty(),
        "no read may start when the grant is revoked"
    );
}

#[test]
fn a_denied_read_trailer_stops_the_run_and_renders_nothing() {
    let zip = build_zip(&[("secret.txt", b"hidden", 0)]);
    let mut state = state_with(&[(ZIP_URI, zip)]);
    state.deny_next_read_trailer = Some("grant:1 was revoked during read".to_string());

    let outcome = run_guest(state, vec![ZIP_URI], Duration::from_millis(50));
    match &outcome.ending {
        Ending::ReturnedError(BusError::Denied(why)) => {
            assert!(why.contains("grant:1"), "expected grant:1: {why}");
        }
        other => panic!("expected ReturnedError(Denied), got {other:?}"),
    }
    assert_eq!(outcome.state.grants.len(), 1);
    assert_eq!(outcome.state.reads.len(), 1);
    assert!(matches!(
        &outcome.state.reads[0].result,
        Err(BusError::Denied(why)) if why.contains("grant:1")
    ));
    assert!(
        outcome.state.frames.is_empty(),
        "nothing may be rendered when the read trailer is denied: {:?}",
        outcome.state.frames
    );
    assert!(
        outcome.state.handoffs.is_empty(),
        "a denied trailer must not leave a handoff execute can use"
    );
}

#[test]
fn a_corrupt_archive_shows_the_reason_and_lists_no_entries() {
    // Non-archive bytes, a truncated ZIP, and a ustar tar with a broken
    // header checksum, followed by a valid ZIP to prove the guest continues.
    let raw = b"not a zip or tar archive".to_vec();
    let truncated_zip = b"PK\x03\x04truncated".to_vec();
    let mut bad_tar = build_tar(&[("a.txt", b"ok")]);
    bad_tar[0] = b'X';
    let good_zip = build_zip(&[("kept.txt", b"ok", 0)]);

    let outcome = run_guest(
        state_with(&[
            (CORRUPT_RAW_URI, raw),
            (CORRUPT_ZIP_URI, truncated_zip),
            (CORRUPT_TAR_URI, bad_tar),
            (ZIP_URI, good_zip),
        ]),
        vec![CORRUPT_RAW_URI, CORRUPT_ZIP_URI, CORRUPT_TAR_URI, ZIP_URI],
        Duration::from_millis(150),
    );
    assert_eq!(outcome.ending, Ending::Stopped);
    assert_eq!(outcome.state.frames.len(), 4);

    for (index, expected_code) in [
        (0, "unknown_format"),
        (1, "end_record_missing"),
        (2, "header_checksum"),
    ] {
        let nodes = &outcome.state.frames[index].nodes;
        assert!(
            list_items(nodes).is_empty(),
            "corrupt archive {index} must list no entries: {nodes:?}"
        );
        let text = all_text(nodes).join("\n");
        assert!(
            text.contains(expected_code),
            "corrupt archive {index} must name {expected_code}, got: {text}"
        );
    }
    assert!(list_items(&outcome.state.frames[3].nodes)[0].contains("kept.txt"));
}

#[test]
fn blocked_entries_including_control_chars_render_safely_as_blocked() {
    let utf8_flag = 1u16 << 11;
    let zip = build_zip(&[
        ("../escape.txt", b"bad", 0),
        ("bad\u{0001}name.txt", b"bad", utf8_flag),
        ("ok.txt", b"good", 0),
    ]);
    let outcome = run_guest(
        state_with(&[(ZIP_URI, zip)]),
        vec![ZIP_URI],
        Duration::from_millis(100),
    );
    assert_eq!(outcome.ending, Ending::Stopped);
    assert_eq!(outcome.state.frames.len(), 1);
    let rows = list_items(&outcome.state.frames[0].nodes);
    assert_eq!(rows.len(), 3, "{rows:?}");
    assert!(rows[0].contains("blocked: dot_segment"), "{rows:?}");
    assert!(rows[1].contains("blocked: control_character"), "{rows:?}");
    assert!(!rows[1].contains('\u{0001}'), "{rows:?}");
    assert!(
        rows[2].contains("ok.txt") && !rows[2].contains("blocked"),
        "{rows:?}"
    );
}

#[test]
fn the_guest_refuses_an_oversize_or_growing_read_without_showing_entries() {
    let mut state = state_with(&[(ZIP_URI, vec![b'a'; GUEST_CAP + 1])]);
    state.ignore_guest_cap = true;
    let outcome = run_guest(state, vec![ZIP_URI], Duration::from_millis(100));
    assert_eq!(outcome.ending, Ending::Stopped);
    assert_eq!(outcome.state.frames.len(), 1);
    assert!(list_items(&outcome.state.frames[0].nodes).is_empty());
    let text = all_text(&outcome.state.frames[0].nodes).join("\n");
    assert!(
        text.contains(&format!("sent more than the {GUEST_CAP} bytes asked for")),
        "{text}"
    );

    let mut growing = state_with(&[(ZIP_URI, build_zip(&[("late.txt", b"x", 0)]))]);
    growing.objects.get_mut(ZIP_URI).unwrap().grows_by = GUEST_CAP;
    let outcome = run_guest(growing, vec![ZIP_URI], Duration::from_millis(100));
    assert_eq!(outcome.ending, Ending::Stopped);
    assert_eq!(outcome.state.frames.len(), 1);
    assert!(list_items(&outcome.state.frames[0].nodes).is_empty());
    let text = all_text(&outcome.state.frames[0].nodes).join("\n");
    assert!(text.contains("grew past the cap"), "{text}");
    assert!(!text.contains("late.txt"), "{text}");
}

#[test]
fn the_kit_read_limit_accepts_an_exact_cap_archive_and_refuses_one_extra_byte() {
    let overhead = build_zip(&[("boundary.txt", b"", 0)]).len();
    let mut payload = vec![b'x'; GUEST_CAP - overhead];
    let exact = build_zip(&[("boundary.txt", &payload, 0)]);
    assert_eq!(exact.len(), GUEST_CAP);
    payload.push(b'x');
    let over = build_zip(&[("boundary.txt", &payload, 0)]);
    assert_eq!(over.len(), GUEST_CAP + 1);

    let mut state = state_with(&[(ZIP_URI, over), (EXACT_ZIP_URI, exact)]);
    // Let both valid objects reach the guest, even though it requests a cap.
    state.ignore_guest_cap = true;
    let outcome = run_guest(
        state,
        vec![ZIP_URI, EXACT_ZIP_URI],
        Duration::from_millis(100),
    );
    assert_eq!(outcome.ending, Ending::Stopped);
    let frames = &outcome.state.frames;
    assert_eq!(frames.len(), 2);
    assert!(list_items(&frames[0].nodes).is_empty());
    assert_eq!(
        all_text(&frames[0].nodes),
        [format!(
            "Not shown: {ZIP_URI} sent more than the {GUEST_CAP} bytes asked for; none are used"
        )],
    );
    assert!(list_items(&frames[1].nodes)[0].contains("boundary.txt"));
}

#[test]
fn an_archive_with_many_entries_is_cut_to_the_host_frame_cap() {
    let names: Vec<String> = (0..40).map(|n| format!("entry-{n:02}.txt")).collect();
    let specs: Vec<(&str, &[u8], u16)> = names
        .iter()
        .map(|name| (name.as_str(), b"x".as_slice(), 0))
        .collect();
    let zip = build_zip(&specs);
    let outcome = run_guest(
        state_with(&[(ZIP_URI, zip)]),
        vec![ZIP_URI],
        Duration::from_millis(150),
    );
    assert_eq!(outcome.ending, Ending::Stopped);
    assert_eq!(outcome.state.frames.len(), 1);
    let nodes = &outcome.state.frames[0].nodes;
    let rows = list_items(nodes);
    assert_eq!(rows.len(), 32, "host frame cap is 32 list items");
    let text = all_text(nodes).join("\n");
    assert_eq!(
        text.matches("… more content is not shown").count(),
        1,
        "{text}"
    );
}

#[test]
fn appdata_and_control_character_uris_are_refused_without_a_grant() {
    let zip = build_zip(&[("kept.txt", b"ok", 0)]);
    let mut state = state_with(&[(ZIP_URI, zip.clone()), (APPDATA_URI, zip)]);
    state
        .policy
        .push((BAD_NAME_URI.to_string(), vec!["read".to_string()]));
    let outcome = run_guest(
        state,
        vec![APPDATA_URI, BAD_NAME_URI, ZIP_URI],
        Duration::from_millis(100),
    );
    assert_eq!(outcome.ending, Ending::Stopped);
    assert_eq!(outcome.state.frames.len(), 3);
    assert!(all_text(&outcome.state.frames[0].nodes)
        .join("\n")
        .contains(".AppData"));
    let bad_text = all_text(&outcome.state.frames[1].nodes).join("\n");
    assert!(bad_text.contains("control character"), "{bad_text}");
    assert!(!bad_text.contains('\u{0001}'), "{bad_text}");
    assert!(list_items(&outcome.state.frames[2].nodes)[0].contains("kept.txt"));
    assert_read_then_execute(&outcome, ZIP_URI);
}

#[test]
fn malformed_object_uris_are_refused_without_a_grant() {
    let bad_uris = [
        "localhost://Users/other/Documents/trip.zip",
        "localhost://Users/self/",
        "localhost://Users/self/Documents/",
        "localhost://Users/self/Documents/../trip.zip",
        "localhost://Users/self/./trip.zip",
        "localhost://Users/self//trip.zip",
        "localhost://Users/self/Documents/trip.zip?x=1",
        "localhost://Users/self/Documents/trip.zip#frag",
        "localhost://Users/self/Documents\\trip.zip",
    ];
    let zip = build_zip(&[("kept.txt", b"ok", 0)]);
    let mut state = state_with(&[(ZIP_URI, zip)]);
    for uri in bad_uris {
        state
            .policy
            .push((uri.to_string(), vec!["read".to_string()]));
    }
    let mut uris = bad_uris.to_vec();
    uris.push(ZIP_URI);

    let outcome = run_guest(state, uris, Duration::from_millis(150));
    assert_eq!(outcome.ending, Ending::Stopped);
    assert_eq!(outcome.state.frames.len(), bad_uris.len() + 1);
    for (index, uri) in bad_uris.iter().enumerate() {
        let nodes = &outcome.state.frames[index].nodes;
        assert!(list_items(nodes).is_empty(), "bad URI {uri:?}: {nodes:?}");
        let text = all_text(nodes).join("\n");
        assert!(
            text.contains("is not a valid archive URI"),
            "bad URI {uri:?}: {text}"
        );
    }
    let last = &outcome.state.frames[bad_uris.len()].nodes;
    assert!(list_items(last)[0].contains("kept.txt"));
    assert_read_then_execute(&outcome, ZIP_URI);
}

#[test]
fn a_missing_parser_names_archive_parser_and_lists_nothing() {
    let zip = build_zip(&[("notes.txt", b"pack boots\n", 0)]);
    let mut state = state_with(&[(ZIP_URI, zip)]);
    state.parser = None;
    let outcome = run_guest(state, vec![ZIP_URI], Duration::from_millis(100));
    assert_eq!(outcome.ending, Ending::Stopped);
    assert_eq!(outcome.state.frames.len(), 1);
    let text = all_text(&outcome.state.frames[0].nodes).join("\n");
    assert!(text.contains("archive-parser"), "{text}");
    assert!(!text.contains("notes.txt"), "{text}");
    assert!(
        list_items(&outcome.state.frames[0].nodes).is_empty(),
        "{text}"
    );
    assert_read_then_execute(&outcome, ZIP_URI);
}

#[test]
fn the_parser_module_lists_a_zip_above_its_initial_pages() {
    let path = common::root()
        .join("target/wasm32-unknown-unknown/release")
        .join("archive_parser.wasm");
    let bytes = std::fs::read(&path).unwrap_or_else(|err| {
        panic!(
            "build archive-parser first (cargo build --release --target wasm32-unknown-unknown -p archive-parser): {}: {err}",
            path.display()
        )
    });
    let mut saw_import = false;
    let mut saw_start = false;
    for payload in Parser::new(0).parse_all(&bytes) {
        match payload.unwrap() {
            Payload::ImportSection(section) => {
                saw_import = section.into_imports().next().is_some();
            }
            Payload::StartSection { .. } => saw_start = true,
            _ => {}
        }
    }
    assert!(!saw_import, "archive-parser imports a host function");
    assert!(!saw_start, "archive-parser has a start section");

    let mut config = wasmtime::Config::new();
    config.wasm_component_model(false).consume_fuel(true);
    let engine = wasmtime::Engine::new(&config).unwrap();
    let module = wasmtime::Module::new(&engine, &bytes).unwrap();
    assert!(module.imports().next().is_none());
    let wasmtime::ExternType::Memory(memory_ty) = module.get_export("memory").unwrap() else {
        panic!("memory export is missing");
    };
    assert!(!memory_ty.is_shared());
    assert!(!memory_ty.is_64());
    assert_eq!(memory_ty.page_size(), 65_536);

    let zip = build_zip(&[("notes.txt", b"pack boots\n", 0)]);
    let expected = archive_parser::codec_of(&zip);
    let mut store = wasmtime::Store::new(&engine, ());
    store.set_fuel(50_000_000).unwrap();
    let instance = wasmtime::Instance::new(&mut store, &module, &[]).unwrap();
    let memory = instance.get_memory(&mut store, "memory").unwrap();
    let page = 65_536usize;
    let initial = usize::try_from(memory.size(&store)).unwrap() * page;
    let in_ptr = initial;
    let out_ptr = (in_ptr + zip.len() + 7) & !7;
    let result_cap = 256 * 1024;
    let end = out_ptr + result_cap;
    let need = end.div_ceil(page);
    let have = usize::try_from(memory.size(&store)).unwrap();
    if need > have {
        memory
            .grow(&mut store, u64::try_from(need - have).unwrap())
            .unwrap();
    }
    memory.write(&mut store, in_ptr, &zip).unwrap();
    let parse = instance
        .get_typed_func::<(i32, i32, i32, i32), i32>(&mut store, "parse")
        .unwrap();
    let written = parse
        .call(
            &mut store,
            (
                i32::try_from(in_ptr).unwrap(),
                i32::try_from(zip.len()).unwrap(),
                i32::try_from(out_ptr).unwrap(),
                i32::try_from(result_cap).unwrap(),
            ),
        )
        .unwrap();
    assert!(written >= 0, "{written}");
    let mut out = vec![0u8; usize::try_from(written).unwrap()];
    memory.read(&mut store, out_ptr, &mut out).unwrap();
    assert_eq!(out, expected);

    let overlap = parse
        .call(
            &mut store,
            (
                i32::try_from(in_ptr).unwrap(),
                i32::try_from(zip.len()).unwrap(),
                i32::try_from(in_ptr).unwrap(),
                i32::try_from(result_cap).unwrap(),
            ),
        )
        .unwrap();
    assert!(
        expected.len() > 8 && expected.len() <= result_cap,
        "overlap must be refused by the region guard, not by a short buffer"
    );
    assert_eq!(overlap, -1);
}
