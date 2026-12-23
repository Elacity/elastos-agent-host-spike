use std::path::Path;

use elastos_common::{
    enforce_bus_v1_sunset_for_today, CapsuleManifest, ElastosError, Result,
    ELASTOS_BUS_V1_CONTRACT, ELASTOS_BUS_V2_CONTRACT,
};
use wasmparser::{ComponentTypeRef, Encoding, Parser, Payload};

/// The component imports this Runtime admits. Exported so the capsule kit's
/// host tests read this table instead of keeping a copy (kit item A2).
pub const ALLOWED_BUS_IMPORTS: &[&str] = &[
    "elastos:bus/types@1.0.0",
    "elastos:bus/runtime@1.0.0",
    "elastos:bus/identity@1.0.0",
    "elastos:bus/capabilities@1.0.0",
    "elastos:bus/providers@1.0.0",
];

const ALLOWED_BUS_V2_IMPORTS: &[&str] = &[
    "elastos:bus/types@2.0.0",
    "elastos:bus/runtime@2.0.0",
    "elastos:bus/identity@2.0.0",
    "elastos:bus/capabilities@2.0.0",
    "elastos:bus/providers@2.0.0",
    "elastos:bus/clock@2.0.0",
    "elastos:bus/random@2.0.0",
    "elastos:bus/ui@2.0.0",
    "elastos:bus/modules@2.0.0",
];

/// The proof interface is separate from the free Bus world. Its core module
/// exposes only what wit-bindgen makes of `holder` and the asynchronous `check`.
pub const ELASTOS_ACCESS_IMPORT: &str = "elastos:access/proof@0.1.0";
const ACCESS_CORE_BUILTINS: &[(&str, &str)] = &[
    (ELASTOS_ACCESS_IMPORT, "holder"),
    (ELASTOS_ACCESS_IMPORT, "[async-lower]check"),
];

/// Exact core builtins for the generated Bus v2 async guest, by module and name.
/// wit-component 0.254.2 `src/dummy.rs:423-438` supplies the root names;
/// wit-bindgen 0.60 `src/interface.rs:732-745` supplies the lifecycle stream
/// names. wit-component `src/dummy.rs:262-274` defers synchronous stream
/// read/write. Unit-stream imports require wit-bindgen's inter-task-wakeup
/// feature, which this guest does not enable.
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

/// Parse caps: bounds on the work the compiler is asked to do, checked in the
/// same pass as the imports. The largest component in this repository
/// (agent-host) has 896 functions and a largest body of 88,523 bytes.
const MAX_COMPONENT_FUNCTIONS: u32 = 20_000;
const MAX_FUNCTION_BODY_BYTES: usize = 512 * 1024;
/// The same component's largest function declares 35 locals, and it has 5
/// canonical functions (the lifts and lowers between the component and its
/// core module, each of which the engine compiles a trampoline for). The
/// generated Bus v2 async shape has 36.
const MAX_FUNCTION_LOCALS: u32 = 1_000;
const MAX_CANONICAL_FUNCTIONS: u32 = 64;

/// The custom section that holds a module's signed record (P2-12). A
/// component may carry at most one, counted over its whole parse, so no
/// reader can pick a different record than another.
const MODULE_RECORD_SECTION: &str = "elastos.module.v1";

const FORBIDDEN_AUTHORITY_MARKERS: &[&str] = &[
    "wasi",
    "env",
    "preopen",
    "socket",
    "sock",
    "fifo",
    "fd_",
    "path_",
    "http",
    "tcp",
    "udp",
    "ELASTOS_API",
    "ELASTOS_TOKEN",
    "ELASTOS_CARRIER_FIFOS",
    "_carrier",
];

/// Reads a component capsule's entrypoint once, under the size cap. The
/// signature check, the import check and the compiler all use these bytes.
pub(crate) async fn read_admitted_entrypoint(
    capsule_dir: &Path,
    manifest: &CapsuleManifest,
) -> Result<Vec<u8>> {
    let entrypoint = capsule_dir.join(&manifest.entrypoint);
    let bytes = elastos_compute::providers::ComponentProvider::read_component(&entrypoint)
        .await
        .map_err(|err| {
            ElastosError::InvalidManifest(format!(
                "failed to read component entrypoint {}: {}",
                manifest.entrypoint, err
            ))
        })?;
    #[cfg(test)]
    AFTER_ENTRYPOINT_READ.with(|hook| hook.borrow().iter().for_each(|hook| hook(&entrypoint)));
    Ok(bytes)
}

#[cfg(test)]
type EntrypointHook = Option<Box<dyn Fn(&Path)>>;

#[cfg(test)]
thread_local! {
    /// Test hook: runs right after the one read of a component entrypoint, so a
    /// test can replace the file and show that nothing reads it again.
    pub(crate) static AFTER_ENTRYPOINT_READ: std::cell::RefCell<EntrypointHook> =
        const { std::cell::RefCell::new(None) };
}

/// The stored blocks of one resident when `caller` presented that frame.
/// An image block still carries its grant id. The frame route's JSON leaves that out.
#[cfg(test)]
pub(crate) async fn read_v2_frame_for_home(
    provider: &elastos_compute::providers::HostState,
    caller: Option<&str>,
    id: &str,
) -> Option<Vec<elastos_compute::providers::bus2_ui::Block>> {
    provider.read_v2_frame(caller, id).map(|frame| frame.nodes)
}

/// A legal stored frame fits under this. A larger answer is refused.
pub const V2_FRAME_ANSWER_MAX: usize = elastos_compute::providers::bus2_ui::MAX_ANSWER_BYTES;

/// JSON nodes for one principal's resident. Media bytes omit grant IDs and paths.
pub fn v2_frame_answer(
    frame: &elastos_compute::providers::bus2_ui::Frame,
) -> std::result::Result<Vec<u8>, &'static str> {
    let bytes = elastos_compute::providers::bus2_ui::encode_frame(frame);
    if bytes.len() > V2_FRAME_ANSWER_MAX {
        return Err("frame answer is over the bound");
    }
    Ok(bytes)
}

/// The public v1 component admission check for capsule kit host tests (kit
/// item A2). Capsule and bundle starts use the manifest-aware check below.
pub fn validate_component_imports(bytes: &[u8]) -> std::result::Result<(), String> {
    validate_component_imports_for_contract(bytes, ELASTOS_BUS_V1_CONTRACT)
}

pub(crate) fn validate_component_imports_for_manifest(
    bytes: &[u8],
    manifest: &CapsuleManifest,
) -> std::result::Result<(), String> {
    if manifest.is_modular_bus() {
        manifest.validate()?;
        return validate_modular_component_imports(bytes, &manifest.wit_interfaces);
    }
    let contract = manifest
        .bus_contract
        .as_deref()
        .unwrap_or(ELASTOS_BUS_V1_CONTRACT);
    if contract == ELASTOS_BUS_V1_CONTRACT {
        enforce_bus_v1_sunset_for_today()?;
    }
    validate_imports(bytes, contract, manifest.access.is_some())
}

/// The first interface the app itself imports that is not in `provided`. The
/// imports of a component inside it are satisfied inside it.
#[cfg(unix)]
pub(crate) fn interface_outside(bytes: &[u8], provided: &[&str]) -> Option<String> {
    let mut depth = 0usize;
    for payload in Parser::new(0).parse_all(bytes).map_while(|part| part.ok()) {
        match payload {
            Payload::ModuleSection { .. } | Payload::ComponentSection { .. } => depth += 1,
            Payload::End(_) => depth = depth.saturating_sub(1),
            Payload::ComponentImportSection(section) if depth == 0 => {
                for import in section.into_iter().flatten() {
                    let name = import.name.name;
                    if matches!(import.ty, ComponentTypeRef::Instance(_))
                        && !provided.contains(&name)
                    {
                        return Some(name.to_owned());
                    }
                }
            }
            _ => {}
        }
    }
    None
}

fn validate_modular_component_imports(
    bytes: &[u8],
    pins: &std::collections::BTreeMap<String, String>,
) -> std::result::Result<(), String> {
    // Manifest validation bounds this list to the compiled registry (eight imports).
    let mut names = Vec::new();
    for pin in pins
        .keys()
        .filter_map(|id| elastos_common::pinned_wit_package(id))
    {
        let (package, version) = pin.package_name.split_once('@').expect("versioned pin");
        for interface in pin.imports {
            names.push(format!("{package}/{interface}@{version}"));
        }
    }
    let allowed: Vec<_> = names.iter().map(String::as_str).collect();
    check_imports(bytes, &allowed, true, true, false)
}

pub fn validate_component_imports_for_contract(
    bytes: &[u8],
    contract: &str,
) -> std::result::Result<(), String> {
    validate_imports(bytes, contract, false)
}

fn validate_imports(
    bytes: &[u8],
    contract: &str,
    has_access: bool,
) -> std::result::Result<(), String> {
    let allowed = match contract {
        ELASTOS_BUS_V1_CONTRACT => ALLOWED_BUS_IMPORTS,
        ELASTOS_BUS_V2_CONTRACT => ALLOWED_BUS_V2_IMPORTS,
        _ => return Err(format!("unsupported component bus contract {contract:?}")),
    };
    let (mut v1, mut v2) = (false, false);
    for payload in Parser::new(0).parse_all(bytes) {
        if let Ok(Payload::ComponentImportSection(section)) = payload {
            for import in section.into_iter().flatten() {
                let name = import.name.name;
                if name.starts_with("elastos:bus/") {
                    v1 |= name.ends_with("@1.0.0");
                    v2 |= name.ends_with("@2.0.0");
                }
            }
        }
    }
    if v1 && v2 {
        return Err("component mixes Bus v1 and Bus v2 imports".to_string());
    }

    let v2 = contract == ELASTOS_BUS_V2_CONTRACT;
    check_imports(bytes, allowed, v2, false, v2 && has_access)
}

fn check_imports(
    bytes: &[u8],
    allowed: &[&str],
    v2: bool,
    modular: bool,
    paid_v2: bool,
) -> std::result::Result<(), String> {
    let mut depth = 0usize;
    let mut lifecycle = false;
    let mut saw_root_header = false;
    let mut functions: u32 = 0;
    let mut canonical_functions: u32 = 0;
    let mut saw_module_record = false;

    for payload in Parser::new(0).parse_all(bytes) {
        match payload.map_err(|err| format!("failed to parse component entrypoint: {err}"))? {
            Payload::Version { encoding, .. } if !saw_root_header => {
                saw_root_header = true;
                if encoding != Encoding::Component {
                    return Err("component entrypoint must be a WebAssembly component".to_string());
                }
            }
            Payload::ModuleSection { .. } | Payload::ComponentSection { .. } => depth += 1,
            Payload::End(_) if depth > 0 => depth -= 1,
            Payload::ComponentExportSection(exports) if modular && depth == 0 => {
                for export in exports {
                    let export = export.map_err(|e| e.to_string())?;
                    lifecycle |= export.name.name == "elastos:core/lifecycle@0.1.0"
                        && export.kind == wasmparser::ComponentExternalKind::Instance;
                }
            }
            Payload::ComponentImportSection(section) => {
                for import in section {
                    let import = import.map_err(|err| {
                        format!("failed to parse component import section: {err}")
                    })?;
                    let name = import.name.name;
                    let generated = !modular || depth > 0;
                    if generated && name.starts_with("import-type-") {
                        if !matches!(import.ty, ComponentTypeRef::Type(_)) {
                            return Err(format!(
                                "component generated type import \"{}\" must be a type import",
                                name
                            ));
                        }
                        continue;
                    }
                    if generated && name == "import-func-run" {
                        if !matches!(import.ty, ComponentTypeRef::Func(_)) {
                            return Err("component generated run import must be a function import"
                                .to_string());
                        }
                        continue;
                    }
                    if !(allowed.contains(&name) || paid_v2 && name == ELASTOS_ACCESS_IMPORT) {
                        let mut interfaces = allowed.join(", ");
                        if paid_v2 {
                            interfaces.push_str(", ");
                            interfaces.push_str(ELASTOS_ACCESS_IMPORT);
                        }
                        return Err(format!(
                            "component import \"{name}\" is not allowed; allowed imports: {interfaces}"
                        ));
                    }
                    if !matches!(import.ty, ComponentTypeRef::Instance(_)) {
                        return Err(format!(
                            "component import \"{}\" must be an interface instance import",
                            name
                        ));
                    }
                }
            }
            Payload::CodeSectionStart { count, .. } => {
                functions = functions.saturating_add(count);
                if functions > MAX_COMPONENT_FUNCTIONS {
                    return Err(format!(
                        "component has more than {MAX_COMPONENT_FUNCTIONS} functions"
                    ));
                }
            }
            Payload::CodeSectionEntry(body) => {
                let len = body.range().len();
                if len > MAX_FUNCTION_BODY_BYTES {
                    return Err(format!(
                        "component function body of {len} bytes is over the {MAX_FUNCTION_BODY_BYTES} byte limit"
                    ));
                }
                let mut locals: u32 = 0;
                let declared = body
                    .get_locals_reader()
                    .map_err(|err| format!("failed to parse component function locals: {err}"))?;
                for local in declared {
                    let (count, _) = local.map_err(|err| {
                        format!("failed to parse component function locals: {err}")
                    })?;
                    locals = locals.saturating_add(count);
                }
                if locals > MAX_FUNCTION_LOCALS {
                    return Err(format!(
                        "component function declares {locals} locals, over the {MAX_FUNCTION_LOCALS} limit"
                    ));
                }
            }
            Payload::ComponentCanonicalSection(section) => {
                canonical_functions = canonical_functions.saturating_add(section.count());
                if canonical_functions > MAX_CANONICAL_FUNCTIONS {
                    return Err(format!(
                        "component has more than {MAX_CANONICAL_FUNCTIONS} canonical functions"
                    ));
                }
            }
            Payload::ImportSection(section) => {
                // Flattens wasmparser's grouped (compact) imports into one per item.
                for import in section.into_imports() {
                    let import = import.map_err(|err| {
                        format!("failed to parse component core import section: {err}")
                    })?;
                    // Keep proof operations out of the module-wide Bus allowlist.
                    let builtins = if paid_v2 && import.module == ELASTOS_ACCESS_IMPORT {
                        ACCESS_CORE_BUILTINS
                    } else if v2 {
                        ALLOWED_V2_CORE_BUILTINS
                    } else {
                        &[]
                    };
                    validate_core_import(import.module, import.name, allowed, builtins, modular)
                        .map_err(|err| {
                            match err.strip_suffix("use elastos:bus component imports only") {
                                Some(reason) if paid_v2 => format!(
                                "{reason}use elastos:bus component imports or the proof interface"
                            ),
                                _ => err,
                            }
                        })?;
                }
            }
            Payload::CustomSection(section) if section.name() == MODULE_RECORD_SECTION => {
                if saw_module_record {
                    return Err(format!(
                        "component contains more than one {MODULE_RECORD_SECTION} section"
                    ));
                }
                saw_module_record = true;
            }
            _ => {}
        }
    }

    if modular && !lifecycle {
        return Err("component must export elastos:core/lifecycle@0.1.0".into());
    }
    if !saw_root_header {
        return Err("component entrypoint is empty".to_string());
    }

    Ok(())
}

fn validate_core_import(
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
}

#[cfg(test)]
mod tests {
    use super::*;
    use wasm_encoder::{
        Component, ComponentImportSection, ComponentTypeRef as EncodedComponentTypeRef,
        ComponentTypeSection, InstanceType, PrimitiveValType,
    };

    #[test]
    fn embedded_bus_v2_loader_digest_is_compiled_into_server() {
        use sha2::{Digest, Sha256};

        let bytes = include_bytes!("../../../../capsules/home/browser/home-frame.js");
        let digest = hex::encode(Sha256::digest(bytes));
        assert_eq!(
            option_env!("ELASTOS_EMBEDDED_HOME_FRAME_SHA256"),
            Some(digest.as_str())
        );
    }

    #[tokio::test]
    async fn v2_frame_read_returns_nodes_and_grant_ids() {
        use elastos_compute::providers::bus2_ui::{present_blocks, Block, GrantBook};
        use elastos_compute::providers::ComponentProvider;

        let mut book = GrantBook::default();
        let photo = "localhost://Users/self/Pictures/a.png";
        book.hold("g1", photo, "read");
        book.note_bytes("g1", b"\x89PNG\r\n\x1a\n");
        let replaced =
            present_blocks(vec![Block::text("two"), Block::image("g1", "")], &book, 0).unwrap();
        let nodes = replaced.nodes;
        assert_eq!(nodes, vec![Block::text("two"), Block::image("g1", photo)]);
        let provider = ComponentProvider::new();
        assert!(
            super::read_v2_frame_for_home(provider.host_state().as_ref(), None, "other")
                .await
                .is_none()
        );
    }

    #[tokio::test]
    async fn v2_frame_answer_disables_a_revoked_button_grant() {
        use elastos_compute::providers::bus2_ui::{Block, Span};
        use elastos_compute::providers::ComponentProvider;

        let provider = ComponentProvider::new();
        let bytes = wat::parse_str(include_str!(
            "../../../tests/fixtures/components/v2-resident.wat"
        ))
        .unwrap();
        let manifest_path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures/components/bus-v1/capsule.json");
        let mut manifest: CapsuleManifest =
            serde_json::from_slice(&std::fs::read(manifest_path).unwrap()).unwrap();
        manifest.bus_contract = Some(ELASTOS_BUS_V2_CONTRACT.into());
        manifest.wit_world_sha256 = Some(elastos_common::elastos_bus_v2_wit_sha256());
        let handle = provider.load_admitted(bytes, manifest).await.unwrap();
        provider
            .testing_hold_grant(&handle.id, "write", "localhost://note", "write")
            .await;
        provider.testing_store_v2_frame(
            handle.id.as_str(),
            Some("owner"),
            vec![Block::Button {
                action: "save".into(),
                spans: vec![Span::Plain("Save".into())],
                grant: Some("write".into()),
                disabled: false,
            }],
        );
        let host_state = provider.host_state();
        let frame = host_state.read_v2_frame(Some("owner"), handle.id.as_str());
        let answer = v2_frame_answer(&frame.unwrap()).unwrap();
        let answer: serde_json::Value = serde_json::from_slice(&answer).unwrap();
        assert_eq!(answer["nodes"][0]["disabled"], false);
        host_state.revoke_grant(&handle.id, "write");
        let frame = host_state.read_v2_frame(Some("owner"), handle.id.as_str());
        let answer = v2_frame_answer(&frame.unwrap()).unwrap();
        let answer: serde_json::Value = serde_json::from_slice(&answer).unwrap();
        assert_eq!(answer["nodes"][0]["disabled"], true);
    }

    /// A guest reads an object it holds and calls ui.present. Home's frame
    /// read returns that frame. A second guest's frame stays its own.
    #[tokio::test]
    async fn v2_guest_present_reaches_the_home_frame_read() {
        use elastos_compute::providers::bus2_ui::Block;
        use elastos_compute::providers::ComponentProvider;
        use elastos_compute::ComputeProvider;
        use std::collections::HashMap;
        use std::sync::{Arc, Mutex};
        use std::time::Duration;

        let object_a = b"A".to_vec();
        let object_b = b"B".to_vec();
        let docs = Arc::new(Mutex::new(HashMap::<String, Vec<u8>>::new()));
        let lines = Arc::new(Mutex::new(Vec::<(String, String)>::new()));
        let provider = ComponentProvider::new();
        let docs_for_call = docs.clone();
        let lines_for_call = lines.clone();
        provider.set_bus_hostcall(Arc::new(move |line, capsule, _principal| {
            lines_for_call
                .lock()
                .expect("lines")
                .push((capsule.to_string(), line.to_string()));
            let value: serde_json::Value =
                serde_json::from_str(line).map_err(|err| err.to_string())?;
            let body = &value["request"]["body"];
            let offset = body["offset"].as_u64().ok_or("offset")? as usize;
            let length = body["length"].as_u64().ok_or("length")? as usize;
            let doc = docs_for_call
                .lock()
                .expect("docs")
                .get(capsule)
                .cloned()
                .ok_or_else(|| format!("no object for {capsule}"))?;
            let start = offset.min(doc.len());
            let end = start.saturating_add(length).min(doc.len());
            let window = doc[start..end].to_vec();
            let text = String::from_utf8(window.clone()).map_err(|err| err.to_string())?;
            Ok(serde_json::json!({
                "id": 1,
                "response": {
                    "type": "resource_result",
                    "result": {
                        "status": "ok",
                        "data": { "content": text, "size": window.len() }
                    },
                    "audit": "read-1"
                }
            })
            .to_string())
        }));

        let bytes = wat::parse_str(include_str!(
            "../../../tests/fixtures/components/v2-present.wat"
        ))
        .expect("v2-present.wat parses");
        let manifest_path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures/components/bus-v1/capsule.json");
        let mut manifest: CapsuleManifest =
            serde_json::from_slice(&std::fs::read(manifest_path).unwrap()).unwrap();
        manifest.bus_contract = Some(ELASTOS_BUS_V2_CONTRACT.into());
        manifest.wit_world_sha256 = Some(elastos_common::elastos_bus_v2_wit_sha256());
        let first = provider
            .load_admitted(bytes.clone(), manifest.clone())
            .await
            .expect("first guest loads");
        let second = provider
            .load_admitted(bytes, manifest)
            .await
            .expect("second guest loads");
        docs.lock()
            .expect("docs")
            .insert(first.id.as_str().to_string(), object_a);
        docs.lock()
            .expect("docs")
            .insert(second.id.as_str().to_string(), object_b);

        provider
            .set_bridge_principal(&first.id, Some("person:local:a".into()))
            .await;
        for id in [&first.id, &second.id] {
            provider
                .testing_hold_grant(
                    id,
                    "grant-token",
                    "localhost://Users/self/Documents/note.bin",
                    "read",
                )
                .await;
        }
        provider.start(&first).await.expect("first guest starts");
        provider.start(&second).await.expect("second guest starts");

        let frame_of = |id: &str, caller: Option<&'static str>| {
            let provider = &provider;
            let id = id.to_string();
            async move {
                tokio::time::timeout(Duration::from_secs(3), async {
                    loop {
                        if let Some(nodes) =
                            read_v2_frame_for_home(provider.host_state().as_ref(), caller, &id)
                                .await
                        {
                            return nodes;
                        }
                        tokio::time::sleep(Duration::from_millis(10)).await;
                    }
                })
                .await
                .unwrap_or_else(|_| panic!("home frame read stayed empty for {id}"))
            }
        };
        let nodes_a = frame_of(first.id.as_str(), Some("person:local:a")).await;
        let nodes_b = frame_of(second.id.as_str(), None).await;
        assert_eq!(nodes_a, vec![Block::text("A")]);
        assert_eq!(nodes_b, vec![Block::text("B")]);
        assert_eq!(
            read_v2_frame_for_home(
                provider.host_state().as_ref(),
                Some("person:local:a"),
                first.id.as_str()
            )
            .await,
            Some(vec![Block::text("A")]),
            "the second guest does not replace the first frame"
        );
        assert!(
            read_v2_frame_for_home(provider.host_state().as_ref(), None, first.id.as_str())
                .await
                .is_none()
        );
        assert!(read_v2_frame_for_home(
            provider.host_state().as_ref(),
            Some("person:local:a"),
            second.id.as_str()
        )
        .await
        .is_none());
        assert!(
            read_v2_frame_for_home(provider.host_state().as_ref(), None, "other-guest")
                .await
                .is_none()
        );

        let seen = lines.lock().expect("lines").clone();
        assert_eq!(seen.len(), 2, "each guest reads its object once: {seen:?}");
        for (capsule, line) in &seen {
            let value: serde_json::Value = serde_json::from_str(line).unwrap();
            let request = &value["request"];
            assert_eq!(request["type"], "resource_invoke");
            assert_eq!(request["operation"], "read");
            assert_eq!(request["token"], "grant-token");
            assert_eq!(request["uri"], "localhost://Users/self/Documents/note.bin");
            assert!(
                capsule == first.id.as_str() || capsule == second.id.as_str(),
                "{capsule}"
            );
        }
        let mut callers: Vec<&str> = seen.iter().map(|(capsule, _)| capsule.as_str()).collect();
        callers.sort();
        let mut ids = vec![first.id.as_str(), second.id.as_str()];
        ids.sort();
        assert_eq!(callers, ids);

        provider.stop(&first).await.unwrap();
        provider.stop(&second).await.unwrap();
        assert!(read_v2_frame_for_home(
            provider.host_state().as_ref(),
            Some("person:local:a"),
            first.id.as_str()
        )
        .await
        .is_none());
        assert!(
            read_v2_frame_for_home(provider.host_state().as_ref(), None, second.id.as_str())
                .await
                .is_none()
        );
    }

    /// A v2 guest asks on the real bridge. The owner grants that pending
    /// request. The guest's read carries the token from that grant. A token
    /// the bridge did not sign is refused, and a denial keeps the owner's text.
    #[tokio::test(flavor = "multi_thread")]
    async fn v2_guest_obtains_a_grant_and_reads_with_that_token() {
        use crate::resource_bridge::{handle_component_resource_request, BridgeContext};
        use elastos_common::AuthorityBound;
        use elastos_compute::providers::{ActivationOutcome, ComponentProvider};
        use elastos_compute::{ComputeProvider, ResidentLifecycle};
        use elastos_runtime::capability::pending::PendingRequestStore;
        use elastos_runtime::capability::{
            Action, CapabilityManager, CapabilityStore, GrantDuration, RequestStatus, Settler,
            TokenConstraints,
        };
        use elastos_runtime::primitives::audit::AuditLog;
        use elastos_runtime::primitives::metrics::MetricsManager;
        use elastos_runtime::provider::{
            Provider, ProviderError, ProviderRegistry, ResourceRequest, ResourceResponse,
        };
        use std::sync::{Arc, Mutex};
        use std::time::{Duration, Instant};

        const RESOURCE: &str = "localhost://Local/SharedByLocalUsersAndBots/Home/note.txt";

        struct NoteProvider {
            calls: Arc<Mutex<Vec<serde_json::Value>>>,
            note: Vec<u8>,
        }

        #[async_trait::async_trait]
        impl Provider for NoteProvider {
            async fn handle(
                &self,
                _: ResourceRequest,
            ) -> std::result::Result<ResourceResponse, ProviderError> {
                Err(ProviderError::Provider("raw only".into()))
            }

            fn schemes(&self) -> Vec<&'static str> {
                vec!["localhost"]
            }

            fn name(&self) -> &'static str {
                "note"
            }

            async fn send_raw(
                &self,
                request: &serde_json::Value,
            ) -> std::result::Result<serde_json::Value, ProviderError> {
                self.calls.lock().expect("calls").push(request.clone());
                let offset = request["offset"].as_u64().unwrap_or(0) as usize;
                let length = request["length"].as_u64().unwrap_or(0) as usize;
                let start = offset.min(self.note.len());
                let end = start.saturating_add(length).min(self.note.len());
                Ok(serde_json::json!({
                    "status": "ok",
                    "data": { "content": String::from_utf8_lossy(&self.note[start..end]) }
                }))
            }
        }

        let audit = Arc::new(AuditLog::new());
        let manager = Arc::new(CapabilityManager::new(
            Arc::new(CapabilityStore::new()),
            audit.clone(),
            Arc::new(MetricsManager::new()),
        ));
        let pending = Arc::new(PendingRequestStore::new(audit));
        let registry = Arc::new(ProviderRegistry::new());
        let calls = Arc::new(Mutex::new(Vec::new()));
        crate::provider_claims::replace_builtin(
            &registry,
            "test",
            Arc::new(NoteProvider {
                calls: calls.clone(),
                note: b"note".to_vec(),
            }),
        )
        .await
        .expect("test provider claim");
        let lines = Arc::new(Mutex::new(Vec::<String>::new()));
        let provider = ComponentProvider::new();
        {
            let registry = registry.clone();
            let manager = manager.clone();
            let pending = pending.clone();
            let lines = lines.clone();
            provider.set_bus_hostcall_async(Arc::new(move |line, capsule, principal| {
                lines.lock().expect("lines").push(line.to_string());
                let ctx = BridgeContext {
                    provider_registry: registry.clone(),
                    capability_manager: manager.clone(),
                    pending_store: pending.clone(),
                    capsule_id: capsule.to_string(),
                    session_id: capsule.to_string(),
                    principal_did: None,
                    principal_id: principal.map(str::to_string),
                    manifest_capabilities: vec![AuthorityBound::from(
                        "localhost://Local/SharedByLocalUsersAndBots/Home/*".to_string(),
                    )],
                    data_dir: None,
                    launch: None,
                    model_token_ceiling: None,
                    model_budget: None,
                    stop: None,
                    host_state: None,
                    plan_book: None,
                };
                let line = line.to_string();
                Box::pin(async move {
                    let response = handle_component_resource_request(&line, ctx)
                        .await
                        .map_err(|err| err.to_string())?;
                    serde_json::to_string(&response).map_err(|err| err.to_string())
                })
                    as std::pin::Pin<
                        Box<
                            dyn std::future::Future<Output = std::result::Result<String, String>>
                                + Send,
                        >,
                    >
            }));
        }

        let bytes = wat::parse_str(include_str!(
            "../../../tests/fixtures/components/v2-grant.wat"
        ))
        .expect("v2-grant.wat parses");
        let manifest_path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures/components/bus-v1/capsule.json");
        let mut manifest: CapsuleManifest =
            serde_json::from_slice(&std::fs::read(manifest_path).unwrap()).unwrap();
        manifest.bus_contract = Some(ELASTOS_BUS_V2_CONTRACT.into());
        manifest.wit_world_sha256 = Some(elastos_common::elastos_bus_v2_wit_sha256());
        let handle = provider
            .load_admitted(bytes, manifest)
            .await
            .expect("grant guest loads");
        let mut resident = provider
            .start_resident(&handle)
            .await
            .expect("grant guest starts");

        let started = Instant::now();
        let request = loop {
            if let Some(request) = pending.list_pending().await.into_iter().next() {
                break request;
            }
            if let Some(outcome) = resident.outcome() {
                panic!("guest ended before a pending request: {outcome:?}");
            }
            if started.elapsed() > Duration::from_secs(5) {
                panic!(
                    "no pending request; lines: {:?}",
                    lines.lock().expect("lines")
                );
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        };
        assert_eq!(request.resource.as_str(), RESOURCE);
        assert_eq!(request.reason, "to read");
        assert_eq!(request.action, Action::Read);
        assert!(matches!(request.status, RequestStatus::Pending));
        let token = manager.grant(
            request.session_id.as_str(),
            request.resource.clone(),
            request.action,
            TokenConstraints::default(),
            None,
        );
        let encoded = crate::app_grant_id::id_for_app(&token).expect("the app's id");
        pending
            .grant_request(request.id.as_str(), token, GrantDuration::Session)
            .await
            .expect("owner grants");

        let outcome = tokio::time::timeout(Duration::from_secs(10), resident.ended())
            .await
            .expect("guest timed out");
        assert_eq!(outcome, ActivationOutcome::Returned, "guest ending");
        let seen = lines.lock().expect("lines").clone();
        let reads: Vec<serde_json::Value> = seen
            .iter()
            .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
            .filter(|value| value["request"]["type"] == "resource_invoke")
            .collect();
        assert_eq!(reads.len(), 1, "one read: {seen:?}");
        assert_eq!(reads[0]["request"]["token"], encoded);
        assert_eq!(reads[0]["request"]["uri"], RESOURCE);
        let dispatched = calls.lock().expect("calls").clone();
        assert_eq!(
            dispatched.len(),
            1,
            "the bridge dispatched the granted read"
        );
        assert_eq!(dispatched[0]["op"], "read");
        assert_eq!(dispatched[0]["path"], RESOURCE);

        let bad = handle_component_resource_request(
            &serde_json::json!({
                "id": 2,
                "request": {
                    "type": "resource_invoke",
                    "uri": RESOURCE,
                    "operation": "read",
                    "body": { "path": RESOURCE, "offset": 0, "length": 8 },
                    "token": "grant-token"
                }
            })
            .to_string(),
            BridgeContext {
                provider_registry: registry.clone(),
                capability_manager: manager.clone(),
                pending_store: pending.clone(),
                capsule_id: handle.id.0.clone(),
                session_id: handle.id.0.clone(),
                principal_did: None,
                principal_id: None,
                manifest_capabilities: vec![AuthorityBound::from(
                    "localhost://Local/SharedByLocalUsersAndBots/Home/*".to_string(),
                )],
                data_dir: None,
                launch: None,
                model_token_ceiling: None,
                model_budget: None,
                stop: None,
                host_state: None,
                plan_book: None,
            },
        )
        .await
        .expect("bad token call");
        assert_eq!(bad["response"]["code"], "invalid_token");
        assert_eq!(
            calls.lock().expect("calls").len(),
            1,
            "an ungranted token never reaches the provider"
        );

        let deny_line = serde_json::json!({
            "id": 3,
            "request": {
                "type": "request_capability",
                "resource": RESOURCE,
                "action": "read",
                "reason": "because"
            }
        })
        .to_string();
        let deny_ctx = BridgeContext {
            provider_registry: registry,
            capability_manager: manager,
            pending_store: pending.clone(),
            capsule_id: handle.id.0.clone(),
            session_id: handle.id.0.clone(),
            principal_did: None,
            principal_id: None,
            manifest_capabilities: vec![AuthorityBound::from(
                "localhost://Local/SharedByLocalUsersAndBots/Home/*".to_string(),
            )],
            data_dir: None,
            launch: None,
            model_token_ceiling: None,
            model_budget: None,
            stop: None,
            host_state: None,
            plan_book: None,
        };
        let deny_pending = pending.clone();
        let waiting = tokio::spawn(async move {
            handle_component_resource_request(&deny_line, deny_ctx)
                .await
                .expect("denial call")
        });
        let started = Instant::now();
        let denied = loop {
            if let Some(request) = deny_pending.list_pending().await.into_iter().next() {
                break request;
            }
            if started.elapsed() > Duration::from_secs(5) {
                panic!("denial left no pending request");
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        };
        deny_pending
            .deny_request_by(denied.id.as_str(), "not now", Settler::Shell)
            .await
            .expect("owner denies");
        let denied = waiting.await.expect("denial task");
        assert_eq!(denied["response"]["code"], "denied");
        assert_eq!(denied["response"]["message"], "not now");

        provider.stop(&handle).await.unwrap();
    }

    /// One guest requests, reads, and presents. Home reads that frame. A
    /// grant-revoked event then reaches the running guest, and its next
    /// present is denied.
    #[tokio::test(flavor = "multi_thread")]
    async fn v2_guest_presents_then_a_revoked_grant_denies_the_next_present() {
        presents_until_the_grant_is_revoked(false).await;
    }

    /// The pinned UI stores the same frame and checks the same grants.
    #[tokio::test(flavor = "multi_thread")]
    async fn pinned_guest_presents_then_a_revoked_grant_denies_the_next_present() {
        presents_until_the_grant_is_revoked(true).await;
    }

    /// The journey guest under the names of the pinned packages. The pinned
    /// UI has no table, card or status badge.
    fn pinned_journey(wat: &str) -> String {
        let start = wat.find("    (type $table-record").unwrap();
        let end = wat.find("    (type $block-record").unwrap();
        let extra = r#"
      (case "table" $table) (case "card" $card) (case "status-badge" $badge)"#;
        assert!(wat.contains(extra));
        format!("{}{}", &wat[..start], &wat[end..])
            .replace(extra, "")
            .replace("elastos:bus/ui@2.0.0", "elastos:ui/ui@0.2.0")
            .replace("elastos:bus/", "elastos:core/")
            .replace("@2.0.0", "@0.1.0")
    }

    async fn presents_until_the_grant_is_revoked(pinned: bool) {
        use crate::resource_bridge::{handle_component_resource_request, BridgeContext};
        use elastos_common::AuthorityBound;
        use elastos_compute::providers::bus2_ui::Block;
        use elastos_compute::providers::{ActivationOutcome, ComponentProvider};
        use elastos_compute::{ComputeProvider, ResidentLifecycle};
        use elastos_runtime::capability::pending::PendingRequestStore;
        use elastos_runtime::capability::{
            Action, CapabilityManager, CapabilityStore, GrantDuration, RequestStatus,
            TokenConstraints,
        };
        use elastos_runtime::primitives::audit::AuditLog;
        use elastos_runtime::primitives::metrics::MetricsManager;
        use elastos_runtime::provider::{
            Provider, ProviderError, ProviderRegistry, ResourceRequest, ResourceResponse,
        };
        use std::sync::{Arc, Mutex};
        use std::time::{Duration, Instant};

        const RESOURCE: &str = "localhost://Local/SharedByLocalUsersAndBots/Home/note.txt";

        struct NoteProvider {
            calls: Arc<Mutex<u32>>,
            note: Vec<u8>,
        }

        #[async_trait::async_trait]
        impl Provider for NoteProvider {
            async fn handle(
                &self,
                _: ResourceRequest,
            ) -> std::result::Result<ResourceResponse, ProviderError> {
                Err(ProviderError::Provider("raw only".into()))
            }

            fn schemes(&self) -> Vec<&'static str> {
                vec!["localhost"]
            }

            fn name(&self) -> &'static str {
                "note"
            }

            async fn send_raw(
                &self,
                request: &serde_json::Value,
            ) -> std::result::Result<serde_json::Value, ProviderError> {
                *self.calls.lock().expect("calls") += 1;
                let offset = request["offset"].as_u64().unwrap_or(0) as usize;
                let length = request["length"].as_u64().unwrap_or(0) as usize;
                let start = offset.min(self.note.len());
                let end = start.saturating_add(length).min(self.note.len());
                Ok(serde_json::json!({
                    "status": "ok",
                    "data": { "content": {
                        "b64": base64::Engine::encode(
                            &base64::engine::general_purpose::STANDARD,
                            &self.note[start..end],
                        )
                    } }
                }))
            }
        }

        let audit = Arc::new(AuditLog::new());
        let store = Arc::new(CapabilityStore::new());
        let manager = Arc::new(CapabilityManager::new(
            store.clone(),
            audit.clone(),
            Arc::new(MetricsManager::new()),
        ));
        let pending = Arc::new(PendingRequestStore::new(audit.clone()));
        let registry = Arc::new(ProviderRegistry::new());
        let calls = Arc::new(Mutex::new(0u32));
        crate::provider_claims::replace_builtin(
            &registry,
            "test",
            Arc::new(NoteProvider {
                calls: calls.clone(),
                note: b"\x89PNG\r\n\x1a\n".to_vec(),
            }),
        )
        .await
        .expect("test provider claim");
        let lines = Arc::new(Mutex::new(Vec::<String>::new()));
        let provider = Arc::new(ComponentProvider::new());
        {
            let registry = registry.clone();
            let manager = manager.clone();
            let pending = pending.clone();
            let lines = lines.clone();
            provider.set_bus_hostcall_async(Arc::new(move |line, capsule, principal| {
                lines.lock().expect("lines").push(line.to_string());
                let ctx = BridgeContext {
                    provider_registry: registry.clone(),
                    capability_manager: manager.clone(),
                    pending_store: pending.clone(),
                    capsule_id: capsule.to_string(),
                    session_id: capsule.to_string(),
                    principal_did: None,
                    principal_id: principal.map(str::to_string),
                    manifest_capabilities: vec![AuthorityBound::from(
                        "localhost://Local/SharedByLocalUsersAndBots/Home/*".to_string(),
                    )],
                    data_dir: None,
                    launch: None,
                    model_token_ceiling: None,
                    model_budget: None,
                    stop: None,
                    host_state: None,
                    plan_book: None,
                };
                let line = line.to_string();
                Box::pin(async move {
                    let response = handle_component_resource_request(&line, ctx)
                        .await
                        .map_err(|err| err.to_string())?;
                    serde_json::to_string(&response).map_err(|err| err.to_string())
                })
                    as std::pin::Pin<
                        Box<
                            dyn std::future::Future<Output = std::result::Result<String, String>>
                                + Send,
                        >,
                    >
            }));
        }

        let journey = include_str!("../../../tests/fixtures/components/v2-journey.wat");
        let journey = if pinned {
            pinned_journey(journey)
        } else {
            journey.to_string()
        };
        let bytes = wat::parse_str(journey).expect("v2-journey.wat parses");
        let manifest_path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures/components/bus-v1/capsule.json");
        let mut manifest: CapsuleManifest =
            serde_json::from_slice(&std::fs::read(manifest_path).unwrap()).unwrap();
        if pinned {
            manifest.bus_contract = None;
            manifest.wit_world_sha256 = None;
            for id in ["elastos:core@0.1", "elastos:ui@0.2"] {
                let digest = elastos_common::wit_interface_sha256(id).unwrap();
                manifest.wit_interfaces.insert(id.to_string(), digest);
            }
        } else {
            manifest.bus_contract = Some(ELASTOS_BUS_V2_CONTRACT.into());
            manifest.wit_world_sha256 = Some(elastos_common::elastos_bus_v2_wit_sha256());
        }
        let handle = provider
            .load_admitted(bytes, manifest)
            .await
            .expect("journey guest loads");
        let mut resident = provider
            .start_resident(&handle)
            .await
            .expect("journey guest starts");

        let started = Instant::now();
        let request = loop {
            if let Some(request) = pending.list_pending().await.into_iter().next() {
                break request;
            }
            if let Some(outcome) = resident.outcome() {
                panic!("guest ended before a pending request: {outcome:?}");
            }
            if started.elapsed() > Duration::from_secs(5) {
                panic!("no pending request");
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        };
        assert!(matches!(request.status, RequestStatus::Pending));
        assert_eq!(request.action, Action::Read);
        let token = manager.grant(
            request.session_id.as_str(),
            request.resource.clone(),
            request.action,
            TokenConstraints::default(),
            None,
        );
        let encoded = crate::app_grant_id::id_for_app(&token).expect("the app's id");
        pending
            .grant_request(request.id.as_str(), token, GrantDuration::Session)
            .await
            .expect("owner grants");

        let started = Instant::now();
        let nodes = loop {
            if let Some(nodes) =
                read_v2_frame_for_home(provider.host_state().as_ref(), None, handle.id.as_str())
                    .await
            {
                break nodes;
            }
            if let Some(outcome) = resident.outcome() {
                panic!("guest ended before a frame: {outcome:?}");
            }
            if started.elapsed() > Duration::from_secs(8) {
                panic!("no frame; lines {:?}", lines.lock().expect("lines"));
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        };
        assert!(
            matches!(
                nodes.as_slice(),
                [Block::Image {
                    grant,
                    resource,
                    empty: false,
                    ..
                }] if grant == &encoded && resource == RESOURCE
            ),
            "{nodes:?}"
        );
        assert_eq!(
            *calls.lock().expect("calls"),
            1,
            "the read reached the provider"
        );
        let seen = lines.lock().expect("lines").clone();
        assert!(
            seen.iter().any(|line| {
                serde_json::from_str::<serde_json::Value>(line)
                    .ok()
                    .is_some_and(|value| value["request"]["token"] == encoded)
            }),
            "the read used the granted token"
        );

        use tower::ServiceExt;
        let session_registry = Arc::new(elastos_runtime::session::SessionRegistry::new(audit));
        let shell = session_registry
            .create_session(elastos_runtime::session::SessionType::Shell, None)
            .await;
        let state = crate::api::handlers::CapabilityState {
            pending_store: pending.clone(),
            capability_manager: manager.clone(),
            capability_store: store,
            policy_evaluator: Arc::new(elastos_runtime::capability::PolicyEvaluator::new(
                Box::new(elastos_runtime::capability::evaluator::ShellPassthroughVerifier),
                Arc::new(AuditLog::new()),
            )),
            host_state: Some(provider.host_state()),
            v2_guests: Some(provider.clone()),
        };
        let app = crate::api::server::shell_capability_routes(
            crate::api::middleware::ApiState { session_registry },
            state,
        );
        let revoked = app
            .oneshot(
                axum::http::Request::delete(format!("/api/capability/{}", request.id.as_str()))
                    .header(
                        axum::http::header::AUTHORIZATION,
                        format!("Bearer {}", shell.token),
                    )
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .expect("the revoke route answers");
        assert_eq!(revoked.status(), axum::http::StatusCode::OK);
        // A successful second present would have ended the guest with an error.
        // It is still up, so that present was denied, and the picture is a
        // named empty place until stop.
        assert!(
            resident.outcome().is_none(),
            "the denied present leaves the guest up"
        );
        let after =
            read_v2_frame_for_home(provider.host_state().as_ref(), None, handle.id.as_str())
                .await
                .expect("the frame stays as a named empty place");
        assert!(
            matches!(
                after.as_slice(),
                [Block::Image {
                    empty: true,
                    resource,
                    ..
                }] if resource == RESOURCE
            ),
            "{after:?}"
        );
        provider.stop(&handle).await.unwrap();
        let outcome = tokio::time::timeout(Duration::from_secs(8), resident.ended())
            .await
            .expect("guest timed out");
        assert_eq!(
            outcome,
            ActivationOutcome::Stopped,
            "stop ends the guest after the denied present"
        );
    }

    fn wat_imports(names: &[&str]) -> Vec<u8> {
        let imports = names
            .iter()
            .map(|name| format!("(import \"{name}\" (instance))"))
            .collect::<Vec<_>>()
            .join(" ");
        wat::parse_str(format!("(component {imports})")).unwrap()
    }

    /// KIT-2 unit 1: Bus v2 admits the `modules` host interface instance.
    /// Fails by assertion until `ALLOWED_BUS_V2_IMPORTS` lists
    /// `elastos:bus/modules@2.0.0`.
    #[test]
    fn v2_admits_the_modules_host_interface() {
        let bytes = component_with_imports(&[(
            "elastos:bus/modules@2.0.0",
            EncodedComponentTypeRef::Instance(0),
        )]);
        validate_component_imports_for_contract(&bytes, ELASTOS_BUS_V2_CONTRACT)
            .expect("Bus v2 must admit elastos:bus/modules@2.0.0");
    }

    /// Messages have an interface of their own. The Bus v2 contract does not
    /// pin it, so it does not bring it.
    #[test]
    fn v2_refuses_what_it_does_not_pin() {
        for name in [
            "elastos:messaging/types@0.1.0",
            "elastos:messaging/inbox@0.1.0",
            "elastos:carrier/call@0.1.0",
        ] {
            let err = validate_component_imports_for_contract(
                &wat_imports(&["elastos:bus/types@2.0.0", name]),
                ELASTOS_BUS_V2_CONTRACT,
            )
            .unwrap_err();
            assert!(err.contains(name), "{name} was refused as: {err}");
        }
    }

    #[test]
    fn v2_refuses_the_removed_credentials_interface() {
        let err = validate_component_imports_for_contract(
            &wat_imports(&["elastos:bus/credentials@2.0.0"]),
            ELASTOS_BUS_V2_CONTRACT,
        )
        .unwrap_err();
        assert!(err.contains("elastos:bus/credentials@2.0.0"), "{err}");
        let err = validate_component_imports_for_contract(
            &v2_generated_shape(0, &[("elastos:bus/credentials@2.0.0", "presented")]),
            ELASTOS_BUS_V2_CONTRACT,
        )
        .unwrap_err();
        assert!(
            err.contains("elastos:bus/credentials@2.0.0::presented"),
            "{err}"
        );
    }

    #[test]
    fn v2_refuses_a_mix_with_v1() {
        let v2_imports = &[
            "elastos:bus/types@2.0.0",
            "elastos:bus/runtime@2.0.0",
            "elastos:bus/identity@2.0.0",
            "elastos:bus/capabilities@2.0.0",
            "elastos:bus/providers@2.0.0",
            "elastos:bus/clock@2.0.0",
            "elastos:bus/random@2.0.0",
            "elastos:bus/ui@2.0.0",
            "elastos:bus/modules@2.0.0",
        ];
        assert_eq!(ALLOWED_BUS_V2_IMPORTS, v2_imports);
        validate_component_imports_for_contract(&wat_imports(v2_imports), ELASTOS_BUS_V2_CONTRACT)
            .unwrap();
        let err = validate_component_imports_for_contract(
            &wat_imports(&["elastos:bus/runtime@1.0.0", "elastos:bus/ui@2.0.0"]),
            ELASTOS_BUS_V2_CONTRACT,
        )
        .unwrap_err();
        assert_eq!(err, "component mixes Bus v1 and Bus v2 imports");
        let err = validate_component_imports_for_contract(
            &wat_imports(&["elastos:bus/runtime@1.0.0"]),
            ELASTOS_BUS_V2_CONTRACT,
        )
        .unwrap_err();
        assert!(err.contains("runtime@1.0.0"), "{err}");
    }

    /// Interface-instance and fixup imports observed in the generated guest.
    /// The exact builtin list is independently pinned in the test below.
    const V2_GENERATED_OTHER_CORE_IMPORTS: &[(&str, &str)] = &[
        ("elastos:bus/providers@2.0.0", "[async-lower]invoke"),
        (
            "elastos:bus/providers@2.0.0",
            "[stream-drop-readable-0]invoke",
        ),
        (
            "elastos:bus/providers@2.0.0",
            "[async-lower][future-write-2]invoke",
        ),
        (
            "elastos:bus/providers@2.0.0",
            "[async-lower][future-read-2]invoke",
        ),
        (
            "elastos:bus/providers@2.0.0",
            "[future-cancel-write-2]invoke",
        ),
        (
            "elastos:bus/providers@2.0.0",
            "[future-cancel-read-2]invoke",
        ),
        (
            "elastos:bus/providers@2.0.0",
            "[future-drop-writable-2]invoke",
        ),
        (
            "elastos:bus/providers@2.0.0",
            "[future-drop-readable-2]invoke",
        ),
        ("elastos:bus/providers@2.0.0", "[future-new-2]invoke"),
        (
            "elastos:bus/providers@2.0.0",
            "[async-lower][stream-write-0]invoke",
        ),
        (
            "elastos:bus/providers@2.0.0",
            "[async-lower][stream-read-0]invoke",
        ),
        (
            "elastos:bus/providers@2.0.0",
            "[stream-cancel-write-0]invoke",
        ),
        (
            "elastos:bus/providers@2.0.0",
            "[stream-cancel-read-0]invoke",
        ),
        (
            "elastos:bus/providers@2.0.0",
            "[stream-drop-writable-0]invoke",
        ),
        ("elastos:bus/providers@2.0.0", "[stream-new-0]invoke"),
        ("elastos:bus/capabilities@2.0.0", "[async-lower]request"),
        ("elastos:bus/ui@2.0.0", "[async-lower]present"),
        ("", "0"),
        ("", "1"),
        ("", "2"),
        ("", "3"),
        ("", "4"),
        ("", "5"),
        ("", "6"),
        ("", "7"),
        ("", "8"),
        ("", "9"),
        ("", "10"),
        ("", "11"),
        ("", "$imports"),
    ];

    /// The generated shape as a WAT component: the bus instances, the nested
    /// generated `import-type-*` / `import-func-run` imports, the core builtins
    /// and `canonical` canonical functions.
    fn v2_generated_shape(canonical: usize, extra_core: &[(&str, &str)]) -> Vec<u8> {
        let mut wat = String::from("(component\n  (type $inst (instance))\n");
        for name in [
            "elastos:bus/types@2.0.0",
            "elastos:bus/capabilities@2.0.0",
            "elastos:bus/providers@2.0.0",
            "elastos:bus/ui@2.0.0",
        ] {
            wat.push_str(&format!("  (import \"{name}\" (instance))\n"));
        }
        for name in [
            "import-type-grant-id",
            "import-type-event",
            "import-type-bus-error",
            "import-type-event0",
            "import-type-bus-error0",
        ] {
            wat.push_str(&format!("  (import \"{name}\" (type (eq $inst)))\n"));
        }
        wat.push_str("  (import \"import-func-run\" (func))\n");
        wat.push_str("  (core module $guest\n");
        for (module, name) in ALLOWED_V2_CORE_BUILTINS
            .iter()
            .chain(V2_GENERATED_OTHER_CORE_IMPORTS)
            .chain(extra_core)
        {
            wat.push_str(&format!("    (import \"{module}\" \"{name}\" (func))\n"));
        }
        wat.push_str("    (func (export \"run\")))\n");
        for index in 0..canonical {
            wat.push_str(&format!(
                "  (core func $f{index} (canon waitable-set.new))\n"
            ));
        }
        wat.push(')');
        wat::parse_str(&wat).unwrap()
    }

    #[test]
    fn v2_admits_generated_imports_with_kind_checks() {
        // The names are admitted for v2 now, but the kind checks stay: a type
        // import must be a type and the run import must be a function.
        let type_import = component_with_imports(&[(
            "import-type-event",
            EncodedComponentTypeRef::Type(wasm_encoder::TypeBounds::Eq(0)),
        )]);
        validate_component_imports_for_contract(&type_import, ELASTOS_BUS_V2_CONTRACT).unwrap();

        let wrong_kind =
            component_with_imports(&[("import-type-event", EncodedComponentTypeRef::Func(0))]);
        let err = validate_component_imports_for_contract(&wrong_kind, ELASTOS_BUS_V2_CONTRACT)
            .unwrap_err();
        assert!(err.contains("must be a type import"), "{err}");

        let run_import =
            component_with_imports(&[("import-func-run", EncodedComponentTypeRef::Func(0))]);
        validate_component_imports_for_contract(&run_import, ELASTOS_BUS_V2_CONTRACT).unwrap();
        let wrong_run = component_with_imports(&[(
            "import-func-run",
            EncodedComponentTypeRef::Type(wasm_encoder::TypeBounds::Eq(0)),
        )]);
        for contract in [ELASTOS_BUS_V1_CONTRACT, ELASTOS_BUS_V2_CONTRACT] {
            let err = validate_component_imports_for_contract(&wrong_run, contract).unwrap_err();
            assert_eq!(
                err,
                "component generated run import must be a function import"
            );
        }
    }

    #[test]
    fn v2_builtin_pairs_are_exactly_the_toolchain_set() {
        assert_eq!(
            ALLOWED_V2_CORE_BUILTINS,
            &[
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
                    "[stream-cancel-read-0]run"
                ),
                (
                    "[export]elastos:bus/lifecycle@2.0.0",
                    "[stream-cancel-write-0]run"
                ),
                (
                    "[export]elastos:bus/lifecycle@2.0.0",
                    "[stream-drop-readable-0]run"
                ),
                (
                    "[export]elastos:bus/lifecycle@2.0.0",
                    "[stream-drop-writable-0]run"
                ),
                (
                    "[export]elastos:bus/lifecycle@2.0.0",
                    "[async-lower][stream-read-0]run"
                ),
                (
                    "[export]elastos:bus/lifecycle@2.0.0",
                    "[async-lower][stream-write-0]run"
                ),
            ]
        );
    }

    #[test]
    fn v2_admits_the_generated_async_shape_and_nothing_more() {
        let shape = v2_generated_shape(36, &[]);
        validate_component_imports_for_contract(&shape, ELASTOS_BUS_V2_CONTRACT).unwrap();

        for (module, name) in [
            ("$root", "[not-a-builtin]"),
            ("[export]$root", "[not-a-builtin]"),
            ("[export]elastos:bus/lifecycle@2.0.0", "[not-a-builtin]"),
            ("[export]elastos:bus/lifecycle@2.0.0", "[stream-read-0]run"),
            ("[export]elastos:bus/lifecycle@2.0.0", "[stream-write-0]run"),
            ("evil", "[waitable-set-new]"),
            ("[export]elastos:bus/lifecycle@2.0.1", "[task-return]run"),
        ] {
            let err = validate_component_imports_for_contract(
                &v2_generated_shape(36, &[(module, name)]),
                ELASTOS_BUS_V2_CONTRACT,
            )
            .unwrap_err();
            assert!(err.contains(&format!("{module}::{name}")), "{err}");
            assert!(err.contains("not allowed"), "{err}");
        }

        // The generated shape's 36 canonical functions fit; 65 do not.
        let err = validate_component_imports_for_contract(
            &v2_generated_shape(65, &[]),
            ELASTOS_BUS_V2_CONTRACT,
        )
        .unwrap_err();
        assert_eq!(err, "component has more than 64 canonical functions");
    }

    #[test]
    fn v1_refuses_ui_v2() {
        let err = validate_component_imports(&wat_imports(&["elastos:bus/ui@2.0.0"])).unwrap_err();
        assert!(err.contains("not allowed"), "{err}");
        assert!(err.contains("elastos:bus/ui@2.0.0"), "{err}");
    }

    #[test]
    fn v1_refuses_v2_root_builtin() {
        // A single v2 builtin checks the v1 contract without mixed bus imports.
        let component = wat::parse_str(
            "(component (core module (import \"$root\" \"[waitable-set-new]\" (func))))",
        )
        .unwrap();
        let err = validate_component_imports(&component).unwrap_err();
        assert!(err.contains("$root::[waitable-set-new]"), "{err}");
        assert!(err.contains("not allowed"), "{err}");
    }

    fn component_with_imports(imports: &[(&str, EncodedComponentTypeRef)]) -> Vec<u8> {
        let mut types = ComponentTypeSection::new();
        types.instance(&InstanceType::new());

        let mut import_section = ComponentImportSection::new();
        for (name, ty) in imports {
            import_section.import(*name, *ty);
        }

        let mut component = Component::new();
        component.section(&types);
        component.section(&import_section);
        component.finish()
    }

    #[test]
    fn accepts_allowed_component_imports() {
        let bytes = component_with_imports(&[
            (
                "elastos:bus/runtime@1.0.0",
                EncodedComponentTypeRef::Instance(0),
            ),
            (
                "elastos:bus/providers@1.0.0",
                EncodedComponentTypeRef::Instance(0),
            ),
        ]);

        validate_component_imports(&bytes).unwrap();
    }

    fn bus_manifest(contract: Option<&str>) -> CapsuleManifest {
        let mut value = serde_json::json!({
            "schema": elastos_common::SCHEMA_V1,
            "version": "0.1.0",
            "name": "sunset-capsule",
            "role": "app",
            "type": "wasm",
            "runtime_abi": "elastos.component/v1",
            "execution": "component",
            "entrypoint": "main.component.wasm",
        });
        if let Some(contract) = contract {
            value["bus_contract"] = contract.into();
        }
        serde_json::from_value(value).unwrap()
    }

    fn paid_v2_manifest() -> CapsuleManifest {
        let mut manifest: CapsuleManifest = serde_json::from_str(include_str!(
            "../../../tests/fixtures/components/bus-v2/capsule.json"
        ))
        .unwrap();
        manifest.access = Some(elastos_common::AccessPolicy {
            chain: "base-mainnet".into(),
            contract: format!("0x{}", "ab".repeat(20)),
            item_id: "7".into(),
        });
        manifest.validate().unwrap();
        manifest
    }

    #[test]
    fn access_proof_requires_a_paid_bus_v2_manifest() {
        let name = "elastos:access/proof@0.1.0";
        let wasm = wat_imports(&[name]);
        let mut manifest = paid_v2_manifest();
        assert_eq!(
            validate_component_imports_for_manifest(&wasm, &manifest),
            Ok(())
        );

        let refusal = |allowed: &[&str]| {
            format!(
                "component import \"{name}\" is not allowed; allowed imports: {}",
                allowed.join(", ")
            )
        };
        manifest.access = None;
        manifest.validate().unwrap();
        assert_eq!(
            validate_component_imports_for_manifest(&wasm, &manifest),
            Err(refusal(ALLOWED_BUS_V2_IMPORTS))
        );
        assert_eq!(
            validate_component_imports_for_contract(&wasm, ELASTOS_BUS_V2_CONTRACT),
            Err(refusal(ALLOWED_BUS_V2_IMPORTS))
        );
        elastos_common::with_utc_ymd_override("2027-03-30", || {
            for contract in [Some(ELASTOS_BUS_V1_CONTRACT), None] {
                for mut v1 in [bus_manifest(contract), paid_v2_manifest()] {
                    v1.bus_contract = contract.map(String::from);
                    assert_eq!(
                        validate_component_imports_for_manifest(&wasm, &v1),
                        Err(refusal(ALLOWED_BUS_IMPORTS))
                    );
                }
            }
        });
    }

    #[test]
    fn access_proof_requires_the_exact_interface_instance() {
        let paid = paid_v2_manifest();
        let wrong_kind = component_with_imports(&[(
            "elastos:access/proof@0.1.0",
            EncodedComponentTypeRef::Func(0),
        )]);
        assert_eq!(
            validate_component_imports_for_manifest(&wrong_kind, &paid).unwrap_err(),
            "component import \"elastos:access/proof@0.1.0\" must be an interface instance import"
        );
        for name in [
            "ELASTOS:ACCESS/PROOF@0.1.0",
            "elastos:access/Proof@0.1.0",
            "elastos:access/proofs@0.1.0",
            "elastos:access/proofCheck@0.1.0",
            "elastos:access/proof@0.1.1",
            "elastos:access/proof@0.1.0?",
            "elastos:access/proof@0.1.0#",
            "elastos:access//proof@0.1.0",
            "elastos:access/./proof@0.1.0",
            "elastos:access/../proof@0.1.0",
            "[::1]",
            "",
        ] {
            let wasm = component_with_imports(&[(name, EncodedComponentTypeRef::Instance(0))]);
            assert_eq!(
                validate_component_imports_for_manifest(&wasm, &paid).unwrap_err(),
                format!(
                    "component import \"{name}\" is not allowed; allowed imports: {}, elastos:access/proof@0.1.0",
                    ALLOWED_BUS_V2_IMPORTS.join(", ")
                )
            );
        }
    }

    #[test]
    fn access_proof_core_import_requires_the_exact_paid_async_lower() {
        let module = "elastos:access/proof@0.1.0";
        let core = |module: &str, name: &str| {
            wat::parse_str(format!(
                r#"(component (core module (import "{module}" "{name}" (func))))"#
            ))
            .unwrap()
        };
        let check = "[async-lower]check";
        let wasm = core(module, check);
        let paid = paid_v2_manifest();
        for wasm in [&wasm, &core(module, "holder")] {
            assert_eq!(validate_component_imports_for_manifest(wasm, &paid), Ok(()));
        }
        for (module, name) in [
            (module, "Holder"),
            (module, "holders"),
            (module, "[async-lower]holder"),
            ("elastos:access/proof@0.1.1", "holder"),
            (module, "check"),
            (module, "[async-lower]Check"),
            (module, "[async-lower]checks"),
            (module, "[async-lower]check-now"),
            ("elastos:access/proof@0.1.1", check),
            ("elastos:access/proofs@0.1.0", check),
        ] {
            assert_eq!(
                validate_component_imports_for_manifest(&core(module, name), &paid).unwrap_err(),
                format!("component core module import \"{module}::{name}\" is not allowed; use elastos:bus component imports or the proof interface")
            );
        }
        let refusal = format!("component core module import \"{module}::{check}\" is not allowed; use elastos:bus component imports only");
        let free = bus_manifest(Some(ELASTOS_BUS_V2_CONTRACT));
        assert_eq!(
            validate_component_imports_for_manifest(&wasm, &free).unwrap_err(),
            refusal
        );
        assert_eq!(
            validate_component_imports_for_contract(&wasm, ELASTOS_BUS_V2_CONTRACT).unwrap_err(),
            refusal
        );
        let mut v1 = paid;
        v1.bus_contract = Some(ELASTOS_BUS_V1_CONTRACT.into());
        elastos_common::with_utc_ymd_override("2027-03-30", || {
            assert_eq!(
                validate_component_imports_for_manifest(&wasm, &v1).unwrap_err(),
                refusal
            );
        });
    }

    #[test]
    fn access_proof_keeps_bus_v2_builtins_and_forbidden_import_checks() {
        let paid = paid_v2_manifest();
        let module = "elastos:access/proof@0.1.0";
        let guest = v2_generated_shape(36, &[(module, "[async-lower]check")]);
        assert_eq!(
            validate_component_imports_for_manifest(&guest, &paid),
            Ok(())
        );

        let forbidden = v2_generated_shape(36, &[(module, "fd_read")]);
        assert_eq!(
            validate_component_imports_for_manifest(&forbidden, &paid).unwrap_err(),
            "component core module import \"elastos:access/proof@0.1.0::fd_read\" is forbidden"
        );
    }

    #[test]
    fn validate_component_imports_for_manifest_admits_bus_v1_before_removal_and_refuses_on_or_after(
    ) {
        let v1_bytes = component_with_imports(&[
            (
                "elastos:bus/runtime@1.0.0",
                EncodedComponentTypeRef::Instance(0),
            ),
            (
                "elastos:bus/providers@1.0.0",
                EncodedComponentTypeRef::Instance(0),
            ),
        ]);
        let v2_bytes = component_with_imports(&[(
            "elastos:bus/runtime@2.0.0",
            EncodedComponentTypeRef::Instance(0),
        )]);
        let explicit = bus_manifest(Some(ELASTOS_BUS_V1_CONTRACT));
        let defaulted = bus_manifest(None);
        for manifest in [&explicit, &defaulted] {
            elastos_common::with_utc_ymd_override("2027-03-30", || {
                validate_component_imports_for_manifest(&v1_bytes, manifest).unwrap();
            });
            for date in [elastos_common::BUS_V1_REMOVAL_DATE, "2027-04-01"] {
                let err = elastos_common::with_utc_ymd_override(date, || {
                    validate_component_imports_for_manifest(&v1_bytes, manifest).unwrap_err()
                });
                assert!(err.contains("was removed"), "{date}: {err}");
                assert!(err.contains(elastos_common::BUS_V1_REMOVAL_DATE), "{err}");
                assert!(err.contains(ELASTOS_BUS_V1_CONTRACT), "{err}");
                assert!(err.contains(ELASTOS_BUS_V2_CONTRACT), "{err}");
            }
        }
        let v2 = bus_manifest(Some(ELASTOS_BUS_V2_CONTRACT));
        elastos_common::with_utc_ymd_override(elastos_common::BUS_V1_REMOVAL_DATE, || {
            validate_component_imports_for_manifest(&v2_bytes, &v2).unwrap();
        });
    }

    #[test]
    fn validate_component_imports_for_manifest_refuses_bus_v1_when_the_clock_is_before_unix_epoch()
    {
        let bytes = component_with_imports(&[(
            "elastos:bus/runtime@1.0.0",
            EncodedComponentTypeRef::Instance(0),
        )]);
        let before = std::time::UNIX_EPOCH
            .checked_sub(std::time::Duration::from_secs(1))
            .expect("one second before 1970-01-01");
        for manifest in [
            bus_manifest(Some(ELASTOS_BUS_V1_CONTRACT)),
            bus_manifest(None),
        ] {
            let err = elastos_common::with_system_time_override(before, || {
                validate_component_imports_for_manifest(&bytes, &manifest).unwrap_err()
            });
            assert!(err.contains("1970-01-01"), "{err}");
            assert!(err.contains("refused"), "{err}");
        }
    }

    #[test]
    fn rejects_core_wasm_module() {
        let err = validate_component_imports(b"\0asm\x01\0\0\0").unwrap_err();
        assert!(err.contains("must be a WebAssembly component"));
    }

    #[test]
    fn rejects_extra_component_import() {
        let bytes = component_with_imports(&[(
            "wasi:filesystem/types@0.2.0",
            EncodedComponentTypeRef::Instance(0),
        )]);

        let err = validate_component_imports(&bytes).unwrap_err();
        assert!(err.contains("not allowed"));
        assert!(err.contains("elastos:bus/runtime@1.0.0"));
    }

    #[test]
    fn rejects_unimplemented_bus_import() {
        let bytes = component_with_imports(&[(
            "elastos:bus/streams@1.0.0",
            EncodedComponentTypeRef::Instance(0),
        )]);

        let err = validate_component_imports(&bytes).unwrap_err();
        assert!(err.contains("not allowed"));
        assert!(err.contains("elastos:bus/streams@1.0.0"));
    }

    #[test]
    fn rejects_nested_core_module_imports() {
        let mut module = wasm_encoder::Module::new();
        let mut types = wasm_encoder::TypeSection::new();
        types.ty().function([], []);
        module.section(&types);
        let mut imports = wasm_encoder::ImportSection::new();
        imports.import(
            "wasi_snapshot_preview1",
            "fd_write",
            wasm_encoder::EntityType::Function(0),
        );
        module.section(&imports);

        let mut component = Component::new();
        component.section(&wasm_encoder::ModuleSection(&module));

        let err = validate_component_imports(&component.finish()).unwrap_err();
        assert!(err.contains("core module import"));
        assert!(err.contains("wasi_snapshot_preview1::fd_write"));
    }

    /// A component holding core modules, one per entry of `modules`; each
    /// module has that many functions, each a body of `body_len` bytes.
    fn component_with_functions(modules: &[u32], body_len: usize) -> Vec<u8> {
        let mut component = Component::new();
        for count in modules {
            let mut module = wasm_encoder::Module::new();
            let mut types = wasm_encoder::TypeSection::new();
            types.ty().function([], []);
            module.section(&types);
            let mut functions = wasm_encoder::FunctionSection::new();
            let mut code = wasm_encoder::CodeSection::new();
            // A body is its locals count (one byte), its instructions, and `end`.
            let mut body = wasm_encoder::Function::new([]);
            for _ in 0..body_len - 2 {
                body.instruction(&wasm_encoder::Instruction::Nop);
            }
            body.instruction(&wasm_encoder::Instruction::End);
            for _ in 0..*count {
                functions.function(0);
                code.function(&body);
            }
            module.section(&functions);
            module.section(&code);
            component.section(&wasm_encoder::ModuleSection(&module));
        }
        component.finish()
    }

    #[test]
    fn a_component_may_hold_twenty_thousand_functions_and_no_more() {
        // The count is over every core module of the component together.
        validate_component_imports(&component_with_functions(&[12_000, 8_000], 2)).unwrap();
        let err =
            validate_component_imports(&component_with_functions(&[12_000, 8_001], 2)).unwrap_err();
        assert_eq!(err, "component has more than 20000 functions");
    }

    #[test]
    fn a_function_body_may_be_512_kib_and_no_more() {
        validate_component_imports(&component_with_functions(&[1], 512 * 1024)).unwrap();
        let err = validate_component_imports(&component_with_functions(&[1], 512 * 1024 + 1))
            .unwrap_err();
        assert_eq!(
            err,
            "component function body of 524289 bytes is over the 524288 byte limit"
        );
    }

    /// A component with one core module of one function that declares its
    /// locals in the given groups.
    fn component_with_locals(groups: &[u32]) -> Vec<u8> {
        let mut module = wasm_encoder::Module::new();
        let mut types = wasm_encoder::TypeSection::new();
        types.ty().function([], []);
        module.section(&types);
        let mut functions = wasm_encoder::FunctionSection::new();
        functions.function(0);
        module.section(&functions);
        let mut body =
            wasm_encoder::Function::new(groups.iter().map(|n| (*n, wasm_encoder::ValType::I32)));
        body.instruction(&wasm_encoder::Instruction::End);
        let mut code = wasm_encoder::CodeSection::new();
        code.function(&body);
        module.section(&code);
        let mut component = Component::new();
        component.section(&wasm_encoder::ModuleSection(&module));
        component.finish()
    }

    #[test]
    fn a_function_may_declare_a_thousand_locals_and_no_more() {
        // The count is over all of a function's local groups together.
        validate_component_imports(&component_with_locals(&[600, 400])).unwrap();
        let err = validate_component_imports(&component_with_locals(&[600, 401])).unwrap_err();
        assert_eq!(
            err,
            "component function declares 1001 locals, over the 1000 limit"
        );
    }

    /// A component with canonical-function sections of the given sizes.
    fn component_with_canonical_functions(sections: &[u32]) -> Vec<u8> {
        let mut component = Component::new();
        for count in sections {
            let mut canonical = wasm_encoder::CanonicalFunctionSection::new();
            for index in 0..*count {
                canonical.lower(index, []);
            }
            component.section(&canonical);
        }
        component.finish()
    }

    #[test]
    fn a_component_may_hold_sixty_four_canonical_functions_and_no_more() {
        // The count is over every canonical section of the component together.
        validate_component_imports(&component_with_canonical_functions(&[40, 24])).unwrap();
        let err =
            validate_component_imports(&component_with_canonical_functions(&[40, 25])).unwrap_err();
        assert_eq!(err, "component has more than 64 canonical functions");
    }

    #[test]
    fn v2_random_fill_guest_passes_the_product_import_gate() {
        let source = include_str!("../../../tests/fixtures/components/v2-random.wat");
        for len in [64, 65_536, 65_537, 131_072] {
            let bytes = wat::parse_str(source.replace("$requested", &len.to_string())).unwrap();
            validate_component_imports_for_contract(&bytes, ELASTOS_BUS_V2_CONTRACT).unwrap();
        }
    }

    /// The committed paid app is the program its policy lets in. Without the
    /// policy the same bytes are refused for the proof interface by name.
    #[test]
    fn the_built_paid_fixture_needs_its_policy_to_pass_import_check() {
        let wasm = include_bytes!(
            "../../../tests/fixtures/components/bus-v2-paid/bus-v2-paid.component.wasm"
        );
        let mut manifest: CapsuleManifest = serde_json::from_str(include_str!(
            "../../../tests/fixtures/components/bus-v2-paid/capsule.json"
        ))
        .unwrap();
        manifest.validate().unwrap();
        assert_eq!(
            validate_component_imports_for_manifest(wasm, &manifest),
            Ok(())
        );
        manifest.access = None;
        manifest.validate().unwrap();
        let refusal = validate_component_imports_for_manifest(wasm, &manifest).unwrap_err();
        assert!(
            refusal.starts_with("component import \"elastos:access/proof@0.1.0\" is not allowed"),
            "{refusal}"
        );
    }

    #[test]
    fn the_repository_fixture_is_far_under_the_parse_caps() {
        let bytes = include_bytes!(
            "../../../tests/fixtures/components/bus-v1/bus-v1-conformance.component.wasm"
        );
        validate_component_imports(bytes).unwrap();
    }

    /// KT3 c. The built Bus v2 fixture is not just a manifest hash: the
    /// runtime's own import validator takes its bytes, and the v2 engine
    /// loads and runs the same bytes as a resident, which drains its event
    /// stream until the host closes it.
    #[tokio::test]
    async fn the_built_bus_v2_fixture_passes_import_check_and_loads_on_v2_engine() {
        use elastos_compute::providers::{ActivationOutcome, ComponentProvider};
        use elastos_compute::{ComputeProvider, ResidentLifecycle};
        use std::time::Duration;

        let bytes = include_bytes!(
            "../../../tests/fixtures/components/bus-v2/bus-v2-conformance.component.wasm"
        );
        validate_component_imports_for_contract(bytes, ELASTOS_BUS_V2_CONTRACT).unwrap();

        let manifest_path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures/components/bus-v2/capsule.json");
        let manifest: CapsuleManifest =
            serde_json::from_slice(&std::fs::read(manifest_path).unwrap()).unwrap();
        manifest.validate().unwrap();

        let provider = ComponentProvider::new();
        let handle = provider
            .load_admitted(bytes.to_vec(), manifest)
            .await
            .expect("bus v2 fixture loads on the v2 engine");
        let mut resident = provider
            .start_resident(&handle)
            .await
            .expect("bus v2 fixture starts as a resident");
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(
            resident.outcome().is_none(),
            "the resident stays up until the host closes its event stream"
        );
        provider.stop(&handle).await.expect("fixture stops cleanly");
        let outcome = tokio::time::timeout(Duration::from_secs(10), resident.ended())
            .await
            .expect("the fixture timed out after its stop");
        assert!(
            matches!(
                outcome,
                ActivationOutcome::Returned | ActivationOutcome::Stopped
            ),
            "the stopped resident ends well: {outcome:?}"
        );
    }

    #[test]
    fn rejects_a_forbidden_import_inside_a_nested_component() {
        // The walk must reach a component nested inside the one being checked.
        let inner = component_with_imports(&[(
            "wasi:filesystem/types@0.2.0",
            EncodedComponentTypeRef::Instance(0),
        )]);
        let mut outer = Component::new();
        outer.section(&wasm_encoder::RawSection {
            id: wasm_encoder::ComponentSectionId::Component.into(),
            data: &inner,
        });
        let err = validate_component_imports(&outer.finish()).unwrap_err();
        assert!(err.contains("not allowed"), "{err}");
        assert!(err.contains("wasi:filesystem/types@0.2.0"), "{err}");
    }

    /// A component with custom sections named `top` at its top level, `core`
    /// in an embedded core module, and `nested` in a nested component.
    fn component_with_sections(top: &[&str], core: &[&str], nested: &[&str]) -> Vec<u8> {
        let section = |name: &str| wasm_encoder::CustomSection {
            name: name.to_string().into(),
            data: b"record".as_slice().into(),
        };
        let mut component = Component::new();
        for name in top {
            component.section(&section(name));
        }
        if !core.is_empty() {
            let mut module = wasm_encoder::Module::new();
            for name in core {
                module.section(&section(name));
            }
            component.section(&wasm_encoder::ModuleSection(&module));
        }
        if !nested.is_empty() {
            let mut inner = Component::new();
            for name in nested {
                inner.section(&section(name));
            }
            component.section(&wasm_encoder::RawSection {
                id: wasm_encoder::ComponentSectionId::Component.into(),
                data: &inner.finish(),
            });
        }
        component.finish()
    }

    /// P2-12 slice P12-a: a module carries at most one `elastos.module.v1`
    /// record, counted over the whole parse (top level, embedded core
    /// modules, nested components), for both Bus contracts. Zero or one
    /// passes as before; other custom sections may repeat.
    #[test]
    fn component_with_two_module_records_is_refused() {
        const RECORD: &str = "elastos.module.v1";
        let none: &[&str] = &[];
        for contract in [ELASTOS_BUS_V1_CONTRACT, ELASTOS_BUS_V2_CONTRACT] {
            let check = |bytes: &[u8]| validate_component_imports_for_contract(bytes, contract);
            let near = [
                "elastos.module.v1 ",
                "Elastos.module.v1",
                "elastos.module.v2",
            ];
            for (top, core, nested) in [
                (none, none, none),
                (&["producers", "producers"][..], none, none),
                (&["producers", RECORD, "producers"][..], none, none),
                (none, &[RECORD][..], none),
                (none, none, &[RECORD][..]),
                (
                    &[RECORD, near[0], near[1], near[2]][..],
                    &near[..],
                    &near[..],
                ),
            ] {
                check(&component_with_sections(top, core, nested))
                    .unwrap_or_else(|err| panic!("{contract} {top:?} {core:?} {nested:?}: {err}"));
            }
            for (top, core, nested) in [
                (&[RECORD, RECORD][..], none, none),
                (&[RECORD, "producers", RECORD][..], none, none),
                (none, &[RECORD, RECORD][..], none),
                (none, none, &[RECORD, RECORD][..]),
                (&[RECORD][..], &[RECORD][..], none),
                (&[RECORD][..], none, &[RECORD][..]),
                (none, &[RECORD][..], &[RECORD][..]),
            ] {
                let err = check(&component_with_sections(top, core, nested)).unwrap_err();
                assert!(
                    err.contains("more than one") && err.contains(RECORD),
                    "{contract} {top:?} {core:?} {nested:?}: {err}"
                );
            }
            // Two records with empty data are refused the same way.
            let mut component = Component::new();
            for _ in 0..2 {
                component.section(&wasm_encoder::CustomSection {
                    name: RECORD.into(),
                    data: (&[][..]).into(),
                });
            }
            let err = check(&component.finish()).unwrap_err();
            assert!(err.contains(RECORD), "{contract}: {err}");
        }

        // A core module with two records keeps its own refusal.
        let mut module = wasm_encoder::Module::new();
        for _ in 0..2 {
            module.section(&wasm_encoder::CustomSection {
                name: RECORD.into(),
                data: (&b"record"[..]).into(),
            });
        }
        let err = validate_component_imports(&module.finish()).unwrap_err();
        assert!(err.contains("must be a WebAssembly component"), "{err}");
    }

    #[test]
    fn rejects_allowed_name_with_wrong_import_kind() {
        let mut types = ComponentTypeSection::new();
        types
            .function()
            .params(std::iter::empty::<(&str, PrimitiveValType)>())
            .result(None);

        let mut imports = ComponentImportSection::new();
        imports.import(
            "elastos:bus/runtime@1.0.0",
            EncodedComponentTypeRef::Func(0),
        );

        let mut component = Component::new();
        component.section(&types);
        component.section(&imports);

        let err = validate_component_imports(&component.finish()).unwrap_err();
        assert!(err.contains("must be an interface instance import"));
    }

    #[test]
    fn modular_manifest_limits_imports_to_its_pins() {
        let mut manifest = bus_manifest(None);
        let core = "elastos:core@0.1";
        let digest = elastos_common::wit_interface_sha256(core).unwrap();
        manifest.wit_interfaces.insert(core.into(), digest);
        manifest.validate().unwrap();
        let check = |body: &str| {
            let bytes = wat::parse_str(format!("(component {body})")).unwrap();
            validate_component_imports_for_manifest(&bytes, &manifest)
        };
        let export = r#"(instance $life) (export "elastos:core/lifecycle@0.1.0" (instance $life))"#;
        let import = |name: &str| check(&format!(r#"(import "{name}" (instance)) {export}"#));
        assert_eq!(import("elastos:core/runtime@0.1.0"), Ok(()));
        for name in [
            "elastos:ui/ui@0.2.0",
            "elastos:core/runtime@0.1.1",
            "elastos:core/lifecycle@0.1.0",
            "elastos:bus/runtime@2.0.0",
            "elastos:CORE/runtime@0.1.0",
            "elastos:core/runTime@0.1.0",
            "elastos:core/runtimes@0.1.0",
            "import-func-run",
            "elastos:core/runtime@0.1.0?",
            "elastos:core/runtime@0.1.0#",
            "",
            ".",
            "..",
            "[::1]",
        ] {
            let prefix = format!("component import \"{name}\" is not allowed");
            assert!(import(name).unwrap_err().starts_with(&prefix), "{name}");
        }
        let builtin = |module: &str| {
            check(&format!(
                r#"(core module (import "{module}" "[task-return]run" (func))) {export}"#
            ))
        };
        assert_eq!(builtin("[export]elastos:core/lifecycle@0.1.0"), Ok(()));
        for near in [
            "[export]elastos:core/lifecycle@0.1.1",
            "[export]elastos:core/lifecycle@0.2.0",
            "[export]elastos:core/lifecycle",
            "[export]elastos:core/anything-else@0.1.0",
            "[export]elastos:core/runtime@0.1.0",
            "elastos:core/lifecycle@0.1.0",
            "[Export]elastos:core/lifecycle@0.1.0",
            "[export]elastos:Core/lifecycle@0.1.0",
            "[export]elastos:core/Lifecycle@0.1.0",
            "[export]elastos:core/wasi:cli/environment@0.1.0",
            "[export]elastos:core/lifecycle@0.1.0/wasi:sockets",
            "[export]wasi:core/lifecycle@0.1.0",
        ] {
            assert!(builtin(near).unwrap_err().contains(near), "{near}");
        }
        // The new name does not open the older contract either.
        let renamed = r#"(component (core module
            (import "[export]elastos:core/lifecycle@0.1.0" "[task-return]run" (func))))"#;
        let bytes = wat::parse_str(renamed).unwrap();
        let refusal = validate_component_imports_for_contract(&bytes, ELASTOS_BUS_V2_CONTRACT);
        assert!(refusal
            .unwrap_err()
            .contains("[export]elastos:core/lifecycle@0.1.0"));
        let legacy = "[export]elastos:bus/lifecycle@2.0.0";
        assert!(builtin(legacy).unwrap_err().contains(legacy));
        let generated = r#"(import "import-func-run" (func))"#;
        assert!(check(&format!("{generated} {export}")).is_err());
        assert_eq!(check(&format!("(component {generated}) {export}")), Ok(()));
        let missing = "component must export elastos:core/lifecycle@0.1.0";
        assert_eq!(check("").unwrap_err(), missing);
        assert_eq!(
            check(&format!("(component {export})")).unwrap_err(),
            missing
        );
        manifest.wit_interfaces.insert(core.into(), "0".repeat(64));
        let bytes = wat::parse_str(format!("(component {export})")).unwrap();
        let result = validate_component_imports_for_manifest(&bytes, &manifest);
        assert_eq!(result, manifest.validate());
    }

    /// A validated modular manifest must not fall through to the Bus v1
    /// import table. Deleting the `is_modular_bus` guard lets this v1
    /// fixture pass.
    #[test]
    fn modular_manifest_is_refused_before_bus_v1_import_fallback() {
        let core = elastos_common::wit_interface_sha256("elastos:core@0.1").expect("core pin");
        let raw = format!(
            r#"{{
            "schema": "elastos.capsule/v1",
            "version": "0.1.0",
            "name": "modular-capsule",
            "role": "app",
            "type": "wasm",
            "runtime_abi": "elastos.component/v1",
            "execution": "component",
            "entrypoint": "main.component.wasm",
            "wit_interfaces": {{ "elastos:core@0.1": "{core}" }}
        }}"#
        );
        let manifest: CapsuleManifest = serde_json::from_str(&raw).unwrap();
        manifest.validate().unwrap();
        assert!(manifest.is_modular_bus());
        let bytes = include_bytes!(
            "../../../tests/fixtures/components/bus-v1/bus-v1-conformance.component.wasm"
        );
        let err = validate_component_imports_for_manifest(bytes, &manifest).unwrap_err();
        assert_eq!(
            err.split(';').next().unwrap(),
            r#"component import "elastos:bus/types@1.0.0" is not allowed"#
        );

        let v1_path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures/components/bus-v1/capsule.json");
        let v1: CapsuleManifest = serde_json::from_slice(&std::fs::read(v1_path).unwrap()).unwrap();
        validate_component_imports_for_manifest(bytes, &v1).unwrap();
    }
}
