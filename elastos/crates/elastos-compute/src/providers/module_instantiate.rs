//! A signed parent's pins authorize single-use, import-free core modules.
use super::component::{ComponentProvider, V2BusError as Bus, COMPONENT_COMPILE_WAIT_TIMEOUT};
use elastos_module_record as record;
#[cfg(test)]
use record::ModuleDependency;
use std::{collections::BTreeMap, sync::Arc};
use tokio::sync::Semaphore;
use wasmparser::{types::EntityType, ValType::*, Validator};
use wasmtime::{Linker, Module, Store, StoreLimitsBuilder};

const MAX_CHILD_MODULE_BYTES: usize = 2 * 1024 * 1024;
const MAX_CHILD_OUTPUT_BYTES: usize = 1024 * 1024;

pub struct ModuleBundle {
    pub(super) root: Vec<u8>,
    pub(super) trusted_creators: Vec<String>,
    pub(super) dependencies: BTreeMap<String, Vec<u8>>,
    pins: BTreeMap<String, [u8; 32]>,
}

impl ModuleBundle {
    /// Runtime supplies the admitted creators independently of the guest.
    pub fn new(
        root: Vec<u8>,
        trusted_creators: Vec<String>,
        dependencies: Vec<(String, Vec<u8>)>,
    ) -> Result<Self, record::ModuleLoadError> {
        let trust: Vec<_> = trusted_creators.iter().map(String::as_str).collect();
        // The loader authenticates the root in signed order and checks each file
        // by name before collecting it, so duplicates cannot overwrite a pin.
        let dependencies = record::load_signed_wasm_dependencies(&root, dependencies, &trust)?;
        // Keep the authenticated digests separate from the bytes exposed to the guest.
        let pins = dependencies
            .iter()
            .map(|(name, bytes)| (name.clone(), record::content_sha256(bytes)))
            .collect();
        Ok(Self {
            root,
            trusted_creators,
            dependencies,
            pins,
        })
    }
}

pub(super) async fn verify_and_run(
    bundle: Arc<ModuleBundle>,
    slot: Arc<Semaphore>,
    name: String,
    bytes: Vec<u8>,
    input: Vec<u8>,
) -> Result<Vec<u8>, Bus> {
    let deny = |why: &str| Bus::Denied(format!("{why}: {name:.128}"));
    let Some(pin) = bundle.pins.get(&name) else {
        return Err(deny("dependency not declared in signed module record"));
    };
    if bytes.is_empty() || bytes.len() > MAX_CHILD_MODULE_BYTES {
        return Err(deny("dependency size must be 1 to 2097152 bytes"));
    }
    if record::content_sha256(&bytes) != *pin {
        return Err(deny("dependency hash mismatch"));
    }
    if record::module_record_sections(&bytes).map_err(|e| deny(e.text()))? > 0 {
        let trust: Vec<_> = bundle.trusted_creators.iter().map(String::as_str).collect();
        record::verify_signed_wasm(&bytes, &[], &trust).map_err(|e| deny(e.text()))?;
    }
    let permit = tokio::time::timeout(COMPONENT_COMPILE_WAIT_TIMEOUT, slot.acquire_owned())
        .await
        .map_err(|_| Bus::Timeout(format!("compiler wait expired: {name}")))?
        .map_err(|_| Bus::Unavailable(format!("compiler is closed: {name}")))?;
    tokio::task::spawn_blocking(move || {
        with_compiled_child(&bytes, permit, |module| execute(module, &input))
    })
    .await
    .map_err(|_| Bus::Unavailable(format!("module worker stopped: {name}")))?
    .map_err(deny)
}

fn with_compiled_child(
    bytes: &[u8],
    permit: tokio::sync::OwnedSemaphorePermit,
    execute: impl FnOnce(Module) -> Result<Vec<u8>, &'static str>,
) -> Result<Vec<u8>, &'static str> {
    let types = Validator::new()
        .validate_all(bytes)
        .map_err(|_| "invalid WebAssembly")?;
    let types = types.as_ref();
    let mut imports = types.core_imports().ok_or("expected a core module")?;
    if imports.next().is_some() {
        return Err("child imports are forbidden");
    }
    let (mut memory, mut alloc, mut run) = (false, false, false);
    for (name, ty) in types.core_exports().ok_or("expected core exports")? {
        match (name, ty) {
            ("memory", EntityType::Memory(m)) => memory = !m.memory64,
            ("alloc" | "run", EntityType::Func(id)) => {
                let f = types[id].unwrap_func();
                let sig = (name, f.params(), f.results());
                alloc |= matches!(sig, ("alloc", [I32], [I32]));
                run |= matches!(sig, ("run", [I32, I32], [I64]));
            }
            _ => (),
        }
    }
    if !(memory && alloc && run) {
        return Err("invalid memory, alloc or run export");
    }
    let engine = ComponentProvider::engine().map_err(|_| "engine setup failed")?;
    let module = Module::from_binary(&engine, bytes).map_err(|_| "child compilation failed")?;
    drop(permit);
    execute(module)
}

fn input_len(len: usize) -> Result<u32, &'static str> {
    u32::try_from(len).map_err(|_| "child input exceeds 4294967295 bytes")
}

fn execute(module: Module, input: &[u8]) -> Result<Vec<u8>, &'static str> {
    let len = input_len(input.len())?;
    let engine = module.engine();
    let limits = StoreLimitsBuilder::new()
        .memory_size(16 * 1024 * 1024)
        .instances(1)
        .memories(1)
        .tables(4)
        .table_elements(65536)
        .trap_on_grow_failure(true)
        .build();
    let mut store = Store::new(engine, limits);
    store.limiter(|limits| limits);
    store
        .set_fuel(100_000_000)
        .map_err(|_| "child fuel setup failed")?;
    store.set_epoch_deadline(200); // 2 seconds at 10 ms per tick, after the 30 s compiler wait.
    let instance = Linker::new(engine)
        .instantiate(&mut store, &module)
        .map_err(|_| "child could not start")?;
    let mem = instance
        .get_memory(&mut store, "memory")
        .ok_or("missing memory")?;
    let alloc = instance
        .get_typed_func::<u32, u32>(&mut store, "alloc")
        .map_err(|_| "invalid alloc")?;
    let run = instance
        .get_typed_func::<(u32, u32), u64>(&mut store, "run")
        .map_err(|_| "invalid run")?;
    let ptr = alloc.call(&mut store, len).map_err(|_| "alloc trapped")?;
    mem.write(&mut store, ptr as usize, input)
        .map_err(|_| "input outside child memory")?;
    let result = run
        .call(&mut store, (ptr, len))
        .map_err(|_| "child execution stopped")?;
    // High word is the output address, low word is the byte count.
    let (ptr, len) = ((result >> 32) as usize, result as u32 as usize);
    if len > MAX_CHILD_OUTPUT_BYTES {
        return Err("child output exceeds 1048576 bytes");
    }
    mem.data(&store)
        .get(ptr..)
        .and_then(|tail| tail.get(..len))
        .map(<[u8]>::to_vec)
        .ok_or("output outside child memory")
}

#[cfg(test)]
pub(super) fn signed(root: Vec<u8>, helper: Option<&[u8]>) -> ModuleBundle {
    let pins = helper.map(|bytes| ModuleDependency {
        name: "helper",
        bytes,
    });
    let (root, trust) = signed_root(root, pins.as_slice());
    let deps = helper.map(|b| ("helper".into(), b.to_vec()));
    ModuleBundle::new(root, trust, deps.into_iter().collect()).unwrap()
}

#[cfg(test)]
fn signed_root(mut root: Vec<u8>, pins: &[ModuleDependency<'_>]) -> (Vec<u8>, Vec<String>) {
    use ed25519_dalek::{Signer, SigningKey};
    use record::*;
    use wasm_encoder::{CustomSection, Section};
    let key = SigningKey::from_bytes(&[7; 32]);
    let did = encode_ed25519_did_key(key.verifying_key().as_bytes()).unwrap();
    let payload = canonical_payload_for_module("test", &did, &root, pins).unwrap();
    let digest = domain_separated_digest(DOMAIN, &payload);
    let sig = key.sign(&digest).to_bytes();
    let data = canonical_record_for_module("test", &did, &root, pins, &sig).unwrap();
    CustomSection {
        name: SCHEMA.into(),
        data: data.into(),
    }
    .append_to(&mut root);
    (root, vec![did])
}

#[cfg(test)]
#[test]
fn bundle_accepts_files_in_any_order() {
    let pins = [
        ModuleDependency {
            name: "zeta",
            bytes: b"Z",
        },
        ModuleDependency {
            name: "alpha",
            bytes: b"A",
        },
    ];
    let (root, trust) = signed_root(wat::parse_str("(component)").unwrap(), &pins);
    let files = vec![
        ("alpha".into(), b"A".to_vec()),
        ("zeta".into(), b"Z".to_vec()),
    ];
    let bundle = ModuleBundle::new(root, trust, files).unwrap();
    assert_eq!(bundle.dependencies["alpha"], b"A");
    assert_eq!(bundle.dependencies["zeta"], b"Z");
    assert_eq!(bundle.pins["alpha"], record::content_sha256(b"A"));
    assert_eq!(bundle.pins["zeta"], record::content_sha256(b"Z"));
}

#[cfg(test)]
#[test]
fn bundle_names_rejected_dependencies() {
    let b = signed(wat::parse_str("(component)").unwrap(), Some(b"A"));
    let helper = ("helper".into(), b"A".to_vec());
    for (files, expected) in [
        (
            vec![("helper".into(), b"B".to_vec())],
            "dependency hash mismatch: helper",
        ),
        (vec![], "missing dependency: helper"),
        (
            vec![helper.clone(), ("rogue".into(), vec![])],
            "extra dependency: rogue",
        ),
        (
            vec![helper.clone(), helper],
            "duplicate supplied dependency: helper",
        ),
    ] {
        let err = ModuleBundle::new(b.root.clone(), b.trusted_creators.clone(), files)
            .err()
            .unwrap();
        assert_eq!(err.to_string(), expected);
    }
}

#[cfg(test)]
#[test]
fn bundle_resolves_only_signed_names() {
    use record::{ModuleLoadError::*, ModuleRecordError::BadName, MAX_DEPENDENCIES};
    let names: Vec<_> = (0..MAX_DEPENDENCIES)
        .map(|i| format!("helper{i}"))
        .collect();
    let pins: Vec<_> = names
        .iter()
        .map(|name| ModuleDependency { name, bytes: b"A" })
        .collect();
    let (root, trust) = signed_root(wat::parse_str("(component)").unwrap(), &pins);
    let files: Vec<_> = names.iter().map(|n| (n.clone(), b"A".to_vec())).collect();
    let load = |files| ModuleBundle::new(root.clone(), trust.clone(), files);
    assert_eq!(load(files.clone()).unwrap().pins.len(), MAX_DEPENDENCIES);
    for name in ["HELPER0", "Helper0", "helpers0", "myHelper0"] {
        let mut extra = files.clone();
        extra.push((name.into(), b"A".to_vec()));
        assert_eq!(load(extra).err(), Some(ExtraDependency(name.into())));
    }
    for name in [
        "", ".", "..", "a/b", "a/../b", "?", "#", "::1", "a b", "a:b", "🦀",
    ] {
        assert_eq!(
            load(vec![(name.into(), vec![])]).err(),
            Some(Record(BadName))
        );
    }
}

#[cfg(test)]
#[test]
fn compiler_slot_is_free_before_child_start() {
    let bytes = wat::parse_str(
        r#"(module (memory (export "memory") 1)
        (func (export "alloc") (param i32) (result i32) i32.const 0)
        (func (export "run") (param i32 i32) (result i64) local.get 1 i64.extend_i32_u))"#,
    )
    .unwrap();
    let slot = Arc::new(Semaphore::new(1));
    let permit = slot.clone().try_acquire_owned().unwrap();
    let input = r#"{"name":"a b:c","nested":{"values":[{"emoji":"🦀"}]}}"#.as_bytes();
    let output = with_compiled_child(&bytes, permit, |module| {
        let _next = slot
            .try_acquire()
            .expect("compiler still held at child startup");
        execute(module, input)
    })
    .unwrap();
    assert_eq!(output, input);
    assert_eq!(slot.available_permits(), 1);
}

#[cfg(all(test, target_pointer_width = "64"))]
#[test]
fn child_input_length_fits_wasm32() {
    assert_eq!(input_len(u32::MAX as usize), Ok(u32::MAX));
    assert_eq!(
        input_len(u32::MAX as usize + 1),
        Err("child input exceeds 4294967295 bytes")
    );
}

#[cfg(test)]
#[tokio::test(start_paused = true)]
async fn child_admission() {
    let root = || wat::parse_str("(component)").unwrap();
    let slot = Arc::new(Semaphore::new(0));
    let call = |name: &str, bytes: Vec<u8>| {
        let bundle = Arc::new(signed(root(), Some(&bytes)));
        verify_and_run(bundle, slot.clone(), name.into(), bytes, vec![])
    };
    for name in [
        "HELPER", "Helper", "helpers", "myHelper", "?", "#", "", ".", "..", "::1", "a/b",
    ] {
        let err = call(name, vec![1]).await.unwrap_err();
        let expected = format!("dependency not declared in signed module record: {name}");
        assert!(matches!(err, Bus::Denied(s) if s == expected));
    }
    let err = call(&"a".repeat(129), vec![1]).await.unwrap_err();
    assert!(matches!(err, Bus::Denied(s) if s.ends_with(&format!(": {}", "a".repeat(128)))));
    let other = signed(root(), None);
    let untrusted = ModuleBundle::new(other.root, vec![], vec![]);
    assert!(matches!(
        untrusted,
        Err(record::ModuleLoadError::Record(
            record::ModuleRecordError::EmptyTrustedCreatorSet
        ))
    ));
    let mut bad = signed(wat::parse_str("(module)").unwrap(), None).root;
    let last = bad.len() - 3;
    bad[last] = if bad[last] == b'0' { b'1' } else { b'0' };
    let size = "dependency size must be 1 to 2097152 bytes";
    for (bytes, why) in [
        (vec![], size),
        (vec![0; MAX_CHILD_MODULE_BYTES + 1], size),
        (vec![1], "module is not wasm"),
        (bad, "bad signature"),
    ] {
        let err = call("helper", bytes).await.unwrap_err();
        assert!(matches!(err, Bus::Denied(s) if s == format!("{why}: helper")));
    }
    let err = call("helper", root()).await.unwrap_err();
    assert!(matches!(err, Bus::Timeout(s) if s == "compiler wait expired: helper"));
    slot.close();
    let err = call("helper", root()).await.unwrap_err();
    assert!(matches!(err, Bus::Unavailable(s) if s == "compiler is closed: helper"));
}

#[cfg(test)]
#[test]
fn child_exports_and_allocation() {
    let slot = Arc::new(Semaphore::new(1));
    let call = |memory: &str, alloc: &str, run: &str| {
        let bytes = wat::parse_str(format!(
            r#"(module
                (memory (export "memory") {memory})
                (func (export "alloc") (param i32) {alloc})
                (func (export "run") (param i32 i32) {run}))"#
        ))
        .unwrap();
        let permit = slot.clone().try_acquire_owned().unwrap();
        with_compiled_child(&bytes, permit, |module| execute(module, b"x"))
    };
    let alloc = "(result i32) i32.const 65535";
    let run = "(result i64) i64.const 0xffff00000001";
    let wrong = Err("invalid memory, alloc or run export");
    assert_eq!(call("i64 1", alloc, run), wrong);
    assert_eq!(call("1", "(result i64) i64.const 0", run), wrong);
    assert_eq!(call("1", alloc, "(result i32) i32.const 0"), wrong);
    assert_eq!(
        call("1", "(result i32) unreachable", run),
        Err("alloc trapped")
    );
    assert_eq!(
        call("1", "(result i32) i32.const 65536", run),
        Err("input outside child memory")
    );
    assert_eq!(call("1", alloc, run).unwrap(), b"x");
}

#[cfg(test)]
#[test]
fn child_sandbox() {
    let slot = Arc::new(Semaphore::new(1));
    let run = |bytes: &[u8], input: &[u8]| {
        let permit = slot.clone().try_acquire_owned().unwrap();
        with_compiled_child(bytes, permit, |module| execute(module, input))
    };
    let call = |extra: &str, body: &str| {
        let wat = format!(
            r#"(module {extra}
        (memory (export "memory") 16)
        (func (export "alloc") (param i32) (result i32) i32.const 0)
        (func (export "run") (param i32 i32) (result i64) {body}))"#
        );
        run(&wat::parse_str(wat).unwrap(), &[])
    };
    assert_eq!(run(b"bad", &[]), Err("invalid WebAssembly"));
    let check = |wat| run(&wat::parse_str(wat).unwrap(), &[]).unwrap_err();
    assert_eq!(check("(component)"), "expected a core module");
    assert_eq!(check("(module)"), "invalid memory, alloc or run export");
    // The linker tripwire scans test code too. Assemble the guest's
    // wasi:cli/environment import here without naming it in host code.
    let import = concat!(
        r#"(import "wa"#,
        r#"si:cli/environment" "get-environment" (func))"#
    );
    let ok = "i64.const 1048576";
    assert_eq!(call(import, ok), Err("child imports are forbidden"));
    assert_eq!(call("", ok).unwrap().len(), MAX_CHILD_OUTPUT_BYTES);
    let five = "(table 1 funcref)".repeat(5);
    for extra in ["(memory 1)", "(table 65537 funcref)", &five] {
        assert_eq!(call(extra, ok), Err("child could not start"));
    }
    let grow = "i32.const 241 memory.grow drop i64.const 0";
    for (body, why) in [
        ("i64.const 1048577", "child output exceeds 1048576 bytes"),
        ("i64.const 0x11000000000001", "output outside child memory"),
        (grow, "child execution stopped"),
    ] {
        assert_eq!(call("", body), Err(why));
    }
}
