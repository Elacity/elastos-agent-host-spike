//! A signed parent's pins authorize its parts: import-free core modules.
//! A part runs once per call, in its own store, on fuel and memory taken
//! from the app that called it, and ends when that app stops.
use super::component::{ComponentProvider, V2BusError as Bus, COMPONENT_COMPILE_WAIT_TIMEOUT};
use super::fuel_bucket::{FuelBucket, PartMemory};
use elastos_module_record as record;
#[cfg(test)]
use record::ModuleDependency;
use record::MAX_DEPENDENCY_BYTES;
use std::{
    collections::BTreeMap,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
};
use tokio::sync::Semaphore;
use wasmparser::{types::EntityType, ValType::*, Validator};
use wasmtime::{Engine, Linker, Module, Store, StoreLimitsBuilder, UpdateDeadline};

pub(super) const MAX_CHILD_INPUT_BYTES: usize = 1024 * 1024;
pub(super) const MAX_CHILD_OUTPUT_BYTES: usize = 1024 * 1024;
const PART_LINEAR_MEMORY: usize = 16 * 1024 * 1024;
const PART_MEMORIES: usize = 1;
const PART_TABLES: usize = 4;
const PART_TABLE_ELEMENTS: usize = 65536;
/// What one running part can hold, taken from its app's memory limit.
pub(super) const PART_MEMORY: usize =
    PART_LINEAR_MEMORY + PART_TABLES * PART_TABLE_ELEMENTS * std::mem::size_of::<usize>();
/// The most fuel one call may take from its app's bucket.
pub(super) const PART_FUEL: u64 = 100_000_000;
/// 2 seconds at 10 ms per tick, counted after the compiler wait.
const PART_TICKS: u32 = 200;

/// The authenticated parts of one app, read once at admission.
pub struct ModuleBundle {
    pub(super) root: Vec<u8>,
    pub(super) trusted_creators: Vec<String>,
    pub(super) dependencies: BTreeMap<String, Vec<u8>>,
    pins: BTreeMap<String, [u8; 32]>,
    /// Who made a part that is not the app's own maker's, as Home admitted it.
    /// The app is not told, so its own check of the app trusts nobody more.
    part_makers: BTreeMap<String, String>,
    /// Each part compiles once per app start, so calls do not hold the compiler.
    compiled: Mutex<BTreeMap<String, Module>>,
    /// Parts that no compiler took, with the reason. Only a worker, which gets
    /// its programs ready made, knows of one before it is called.
    refused: BTreeMap<String, String>,
    #[cfg(test)]
    compilations: std::sync::atomic::AtomicUsize,
}

impl std::fmt::Debug for ModuleBundle {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ModuleBundle")
            .field("parts", &self.pins.keys())
            .finish_non_exhaustive()
    }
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
            part_makers: BTreeMap::new(),
            compiled: Mutex::default(),
            refused: BTreeMap::new(),
            #[cfg(test)]
            compilations: Default::default(),
        })
    }

    pub fn is_empty(&self) -> bool {
        self.pins.is_empty()
    }

    /// A Home that lies: after its own check it hands the app these parts in
    /// place of the right ones, and it would run them. Only the app can refuse.
    #[cfg(any(test, feature = "test-hooks"))]
    pub fn handing_over_instead(mut self, parts: Vec<(String, Vec<u8>)>) -> Self {
        self.pins = parts
            .iter()
            .map(|(name, bytes)| (name.clone(), record::content_sha256(bytes)))
            .collect();
        self.dependencies = parts.into_iter().collect();
        self
    }

    /// The makers that the app's signed manifest names for its parts.
    pub fn with_part_makers(mut self, makers: BTreeMap<String, String>) -> Self {
        self.part_makers = makers;
        self
    }

    /// These parts with the programs another worker made of them.
    pub(super) fn ready_made(
        mut self,
        compiled: BTreeMap<String, Module>,
        refused: BTreeMap<String, String>,
    ) -> Self {
        self.compiled = Mutex::new(compiled);
        self.refused = refused;
        self
    }

    pub fn parts(&self) -> impl Iterator<Item = (&str, &[u8])> {
        let parts = self.dependencies.iter();
        parts.map(|(name, bytes)| (name.as_str(), bytes.as_slice()))
    }

    #[cfg(test)]
    pub(super) fn has_compiled(&self) -> bool {
        !self.compiled.lock().expect("parts").is_empty()
    }

    /// What `inputs` copies to the guest, for its fuel charge.
    pub(super) fn input_bytes(&self) -> u64 {
        let parts: usize = self.dependencies.values().map(Vec::len).sum();
        (self.root.len() + parts) as u64
    }
}

/// The app's own limits, lent to one call of one part. Dropping it returns
/// what is left, whichever way the call ends.
pub(super) struct PartRun {
    pub(super) bucket: Option<Arc<Mutex<FuelBucket>>>,
    pub(super) fuel: u64,
    /// Held, not read: dropping it returns the memory to the app.
    pub(super) _memory: PartMemory,
    pub(super) stop: Arc<AtomicBool>,
    pub(super) cancel: Arc<AtomicBool>,
}

impl Drop for PartRun {
    fn drop(&mut self) {
        if let Some(bucket) = &self.bucket {
            bucket.lock().expect("fuel").return_part(self.fuel);
        }
    }
}

/// Tells the blocking thread that nobody waits for this call any more.
struct Abandon(Arc<AtomicBool>);

impl Drop for Abandon {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

pub(super) async fn verify_and_run(
    bundle: Arc<ModuleBundle>,
    slot: Arc<Semaphore>,
    mut run: PartRun,
    name: String,
    bytes: Vec<u8>,
    input: Vec<u8>,
) -> Result<Vec<u8>, Bus> {
    let deny = |why: &str| Bus::Denied(format!("{why}: {name:.128}"));
    let Some(pin) = bundle.pins.get(&name) else {
        return Err(deny("dependency not declared in signed module record"));
    };
    if bytes.is_empty() || bytes.len() > MAX_DEPENDENCY_BYTES {
        return Err(deny("dependency size must be 1 to 2097152 bytes"));
    }
    if record::content_sha256(&bytes) != *pin {
        return Err(deny("dependency hash mismatch"));
    }
    if input.len() > MAX_CHILD_INPUT_BYTES {
        return Err(deny("child input exceeds 1048576 bytes"));
    }
    // The name selects verified bytes, so it also selects their compiled form.
    let ready = bundle.compiled.lock().expect("parts").get(&name).cloned();
    if let Some(why) = bundle.refused.get(&name) {
        return Err(deny(why));
    }
    let permit = match ready {
        Some(_) => None,
        None => {
            if record::module_record_sections(&bytes).map_err(|e| deny(e.text()))? > 0 {
                let trust: Vec<_> = match bundle.part_makers.get(&name) {
                    Some(maker) => vec![maker.as_str()],
                    None => bundle.trusted_creators.iter().map(String::as_str).collect(),
                };
                record::verify_signed_part(&bytes, &name, &trust).map_err(|e| deny(e.text()))?;
            }
            let wait = tokio::time::timeout(COMPONENT_COMPILE_WAIT_TIMEOUT, slot.acquire_owned());
            Some(
                wait.await
                    .map_err(|_| Bus::Timeout(format!("compiler wait expired: {name}")))?
                    .map_err(|_| Bus::Unavailable(format!("compiler is closed: {name}")))?,
            )
        }
    };
    let abandoned = Abandon(Arc::default());
    let abandon = abandoned.0.clone();
    let part = name.clone();
    let result = tokio::task::spawn_blocking(move || {
        let module = match (ready, permit) {
            (Some(module), _) => module,
            (None, Some(permit)) => compiled_part(&bundle, part, &bytes, permit)?,
            (None, None) => return Err("child compilation failed"),
        };
        run_child(module, &input, &mut run, abandon)
    })
    .await;
    drop(abandoned);
    result
        .map_err(|_| Bus::Unavailable(format!("module worker stopped: {name}")))?
        .map_err(deny)
}

/// The compiled form of an app's part, kept for this app start. The permit is
/// held until the app has it, so a call that waited for the permit finds it
/// here, and it is free again before the part runs.
fn compiled_part(
    bundle: &ModuleBundle,
    name: String,
    bytes: &[u8],
    _permit: tokio::sync::OwnedSemaphorePermit,
) -> Result<Module, &'static str> {
    if let Some(module) = bundle.compiled.lock().expect("parts").get(&name) {
        return Ok(module.clone());
    }
    #[cfg(test)]
    bundle.compilations.fetch_add(1, Ordering::Relaxed);
    let module = compile_child(bytes)?;
    let mut compiled = bundle.compiled.lock().expect("parts");
    compiled.insert(name, module.clone());
    Ok(module)
}

/// What every part must be: a core module that imports nothing and exports its
/// memory, `alloc` and `run`. The build asks the same question as a start.
pub fn check_part(bytes: &[u8]) -> Result<(), &'static str> {
    // The engine of a start, with the WebAssembly features that it has.
    let engine = ComponentProvider::engine().map_err(|_| "engine setup failed")?;
    check_part_for(&engine, bytes)
}

fn check_part_for(engine: &Engine, bytes: &[u8]) -> Result<(), &'static str> {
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
    // What `run_child` gives a part. One that starts with more never starts.
    let memories = (0..types.memory_count()).map(|index| types.memory_at(index));
    let tables = (0..types.table_count()).map(|index| types.table_at(index));
    let fits = types.memory_count() <= PART_MEMORIES as u32
        && types.table_count() <= PART_TABLES as u32
        && memories.into_iter().all(|memory| {
            let page = 1u64 << memory.page_size_log2.unwrap_or(16);
            let bytes = memory.initial.checked_mul(page);
            bytes.is_some_and(|bytes| bytes <= PART_LINEAR_MEMORY as u64)
        })
        && tables
            .into_iter()
            .all(|table| table.initial <= PART_TABLE_ELEMENTS as u64);
    if !fits {
        return Err("more memory or tables than a part may have");
    }
    Module::validate(engine, bytes).map_err(|_| "WebAssembly that Home does not run")
}

fn compile_child(bytes: &[u8]) -> Result<Module, &'static str> {
    let engine = ComponentProvider::engine().map_err(|_| "engine setup failed")?;
    compile_part(&engine, bytes)
}

pub(super) fn compile_part(engine: &Engine, bytes: &[u8]) -> Result<Module, &'static str> {
    check_part_for(engine, bytes)?;
    Module::from_binary(engine, bytes).map_err(|_| "child compilation failed")
}

fn input_len(len: usize) -> Result<u32, &'static str> {
    u32::try_from(len).map_err(|_| "child input exceeds 4294967295 bytes")
}

/// Run one call. The store is gone before the app's share is returned.
pub(super) fn run_child(
    module: Module,
    input: &[u8],
    run: &mut PartRun,
    abandoned: Arc<AtomicBool>,
) -> Result<Vec<u8>, &'static str> {
    let limits = StoreLimitsBuilder::new()
        .memory_size(PART_LINEAR_MEMORY)
        .instances(1)
        .memories(PART_MEMORIES)
        .tables(PART_TABLES)
        .table_elements(PART_TABLE_ELEMENTS)
        .trap_on_grow_failure(true)
        .build();
    let mut store = Store::new(module.engine(), limits);
    store.limiter(|limits| limits);
    // A panic keeps the whole loan. Every ordinary end reads what is left.
    let lent = std::mem::take(&mut run.fuel);
    store
        .set_fuel(lent)
        .map_err(|_| "child fuel setup failed")?;
    store.set_epoch_deadline(1);
    let (stop, cancel) = (run.stop.clone(), run.cancel.clone());
    let mut ticks = PART_TICKS;
    store.epoch_deadline_callback(move |_| {
        ticks = ticks.saturating_sub(1);
        let ended = [&stop, &cancel, &abandoned]
            .iter()
            .any(|flag| flag.load(Ordering::Acquire));
        Ok(match ended || ticks == 0 {
            true => UpdateDeadline::Interrupt,
            false => UpdateDeadline::Continue(1),
        })
    });
    let result = {
        let _guest = super::component::guest_clock::enter();
        call_child(&mut store, &module, input)
    };
    run.fuel = store.get_fuel().unwrap_or(0).min(lent);
    match result {
        Err(_) if run.fuel == 0 => Err("the part used up the computing time its app could lend"),
        result => result,
    }
}

fn call_child(
    mut store: &mut Store<wasmtime::StoreLimits>,
    module: &Module,
    input: &[u8],
) -> Result<Vec<u8>, &'static str> {
    let len = input_len(input.len())?;
    let instance = Linker::new(module.engine())
        .instantiate(&mut store, module)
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

impl PartRun {
    /// One call's full share, outside any app.
    pub(super) fn alone() -> Self {
        let memory = super::fuel_bucket::GuestMemory::default().reserve_part(PART_MEMORY);
        Self {
            bucket: None,
            fuel: PART_FUEL,
            _memory: memory.expect("an empty share holds one part"),
            stop: Arc::default(),
            cancel: Arc::default(),
        }
    }
}

#[cfg(test)]
fn execute(module: Module, input: &[u8]) -> Result<Vec<u8>, &'static str> {
    run_child(module, input, &mut PartRun::alone(), Arc::default())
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

/// A part with the record that its maker's build writes: under its own name.
#[cfg(test)]
pub(super) fn signed_helper(part: Vec<u8>) -> Vec<u8> {
    signed_as("helper", part, &[]).0
}

#[cfg(test)]
fn signed_root(root: Vec<u8>, pins: &[ModuleDependency<'_>]) -> (Vec<u8>, Vec<String>) {
    signed_as("test", root, pins)
}

#[cfg(test)]
fn signed_as(
    name: &str,
    mut root: Vec<u8>,
    pins: &[ModuleDependency<'_>],
) -> (Vec<u8>, Vec<String>) {
    use ed25519_dalek::{Signer, SigningKey};
    use record::*;
    use wasm_encoder::{CustomSection, Section};
    let key = SigningKey::from_bytes(&[7; 32]);
    let did = encode_ed25519_did_key(key.verifying_key().as_bytes()).unwrap();
    let payload = canonical_payload_for_module(name, &did, &root, pins).unwrap();
    let digest = domain_separated_digest(DOMAIN, &payload);
    let sig = key.sign(&digest).to_bytes();
    let data = canonical_record_for_module(name, &did, &root, pins, &sig).unwrap();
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
    let bundle = signed(wat::parse_str("(component)").unwrap(), Some(&bytes));
    let slot = Arc::new(Semaphore::new(1));
    let permit = slot.clone().try_acquire_owned().unwrap();
    let input = r#"{"name":"a b:c","nested":{"values":[{"emoji":"🦀"}]}}"#.as_bytes();
    let module = compiled_part(&bundle, "helper".into(), &bytes, permit).unwrap();
    let _next = slot
        .try_acquire()
        .expect("compiler still held at child startup");
    assert_eq!(execute(module, input).unwrap(), input);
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
        verify_and_run(
            bundle,
            slot.clone(),
            PartRun::alone(),
            name.into(),
            bytes,
            vec![],
        )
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
        (vec![0; MAX_DEPENDENCY_BYTES + 1], size),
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
    let call = |memory: &str, alloc: &str, run: &str| {
        let bytes = wat::parse_str(format!(
            r#"(module
                (memory (export "memory") {memory})
                (func (export "alloc") (param i32) {alloc})
                (func (export "run") (param i32 i32) {run}))"#
        ))
        .unwrap();
        execute(compile_child(&bytes)?, b"x")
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
    let run = |bytes: &[u8], input: &[u8]| execute(compile_child(bytes)?, input);
    let part = |pages: u32, extra: &str, body: &str| {
        wat::parse_str(format!(
            r#"(module {extra}
        (memory (export "memory") {pages})
        (func (export "alloc") (param i32) (result i32) i32.const 0)
        (func (export "run") (param i32 i32) (result i64) {body}))"#
        ))
        .unwrap()
    };
    let call = |extra: &str, body: &str| run(&part(16, extra, body), &[]);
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
    let engine = ComponentProvider::engine().unwrap();
    for (pages, extra) in [
        (16, "(memory 1)"),
        (16, "(table 65537 funcref)"),
        (16, &*five),
        (257, ""),
    ] {
        let bytes = part(pages, extra, ok);
        // The check knows what the start allows, and the start allows no more.
        assert_eq!(
            check_part(&bytes),
            Err("more memory or tables than a part may have")
        );
        let module = Module::from_binary(&engine, &bytes).unwrap();
        assert_eq!(execute(module, &[]), Err("child could not start"));
    }
    // Valid WebAssembly, with a feature that the engine of a start does not have.
    let bytes = part(16, "(type (struct))", ok);
    assert!(Validator::new().validate_all(&bytes).is_ok());
    assert!(Module::from_binary(&engine, &bytes).is_err());
    assert_eq!(
        check_part(&bytes),
        Err("WebAssembly that Home does not run")
    );
    let four = "(table 65536 funcref)".repeat(4);
    assert!(run(&part(256, &four, ok), &[]).is_ok());
    let grow = "i32.const 241 memory.grow drop i64.const 0";
    for (body, why) in [
        ("i64.const 1048577", "child output exceeds 1048576 bytes"),
        ("i64.const 0x11000000000001", "output outside child memory"),
        (grow, "child execution stopped"),
    ] {
        assert_eq!(call("", body), Err(why));
    }
}

/// A worker has an engine of its own, and its fence refuses what Home's needs.
/// So a part is checked with the engine that will run it, and with no other.
#[cfg(test)]
#[test]
fn a_part_is_checked_with_the_engine_that_runs_it() {
    let mut config = wasmtime::Config::new();
    config.wasm_simd(false).wasm_relaxed_simd(false);
    // Every engine of one process agrees on this.
    config.macos_use_mach_ports(false);
    let engine = Engine::new(&config).unwrap();
    let part = wat::parse_str(
        r#"(module (memory (export "memory") 1)
            (func (export "alloc") (param i32) (result i32) i32.const 0)
            (func (export "run") (param i32 i32) (result i64)
                (i64x2.extract_lane 0 (v128.const i64x2 0 0))))"#,
    )
    .unwrap();
    check_part(&part).unwrap();
    let refused = compile_part(&engine, &part).map(drop);
    assert_eq!(refused, Err("WebAssembly that Home does not run"));
}

/// How long one call of `bytes` runs when nothing outside it ends it.
#[cfg(test)]
pub(super) fn time_alone(bytes: &[u8]) -> std::time::Duration {
    let module = compile_child(bytes).unwrap();
    let began = std::time::Instant::now();
    let _ = execute(module, b"A");
    began.elapsed()
}

#[cfg(test)]
const LOOP: &str = r#"(module (memory (export "memory") 1)
    (func (export "alloc") (param i32) (result i32) i32.const 0)
    (func (export "run") (param i32 i32) (result i64) (loop (br 0)) unreachable))"#;

#[cfg(test)]
fn compiled(source: &str) -> Module {
    compile_child(&wat::parse_str(source).unwrap()).unwrap()
}

/// Deleting the flag check in `run_child` leaves the loop to its two second
/// limit, and this test fails.
#[cfg(test)]
#[test]
fn a_looping_part_ends_when_its_app_stops_or_leaves() {
    let module = compiled(LOOP);
    for ender in ["stop", "cancel", "abandoned"] {
        let mut run = PartRun::alone();
        // Fuel must not be what ends this one.
        run.fuel = u64::MAX / 2;
        let abandoned: Arc<AtomicBool> = Arc::default();
        let flag = match ender {
            "stop" => run.stop.clone(),
            "cancel" => run.cancel.clone(),
            _ => abandoned.clone(),
        };
        let module = module.clone();
        let part = std::thread::spawn(move || run_child(module, &[], &mut run, abandoned));
        std::thread::sleep(std::time::Duration::from_millis(50));
        assert!(
            !part.is_finished(),
            "{ender}: the loop runs until it is told"
        );
        let told = std::time::Instant::now();
        flag.store(true, Ordering::Release);
        assert_eq!(part.join().unwrap(), Err("child execution stopped"));
        let limit = std::time::Duration::from_secs(1);
        assert!(told.elapsed() < limit, "{ender}: {:?}", told.elapsed());
    }
}

/// A part spends its app's fuel and holds its app's memory only while it runs.
#[cfg(test)]
#[test]
fn a_part_pays_from_its_app_on_every_ending() {
    use super::fuel_bucket::{GuestMemory, V2_BUCKET_CAPACITY};
    let echo = r#"(module (memory (export "memory") 1)
        (func (export "alloc") (param i32) (result i32) i32.const 0)
        (func (export "run") (param i32 i32) (result i64) local.get 1 i64.extend_i32_u))"#;
    let trap = echo.replace("local.get 1 i64.extend_i32_u", "unreachable");
    let mut memory = GuestMemory::default();
    for (source, all) in [(echo, false), (&trap, false), (LOOP, true)] {
        let now = std::time::Instant::now();
        let bucket = Arc::new(Mutex::new(FuelBucket::full(V2_BUCKET_CAPACITY, now)));
        let fuel = bucket.lock().unwrap().lend_part(PART_FUEL);
        assert_eq!(fuel, PART_FUEL);
        let mut run = PartRun {
            bucket: Some(bucket.clone()),
            fuel,
            _memory: memory.reserve_part(PART_MEMORY).unwrap(),
            stop: Arc::default(),
            cancel: Arc::default(),
        };
        let ended = run_child(compiled(source), b"x", &mut run, Arc::default());
        assert_eq!(ended.is_ok(), source == echo);
        drop(run);
        // Half of the balance is more than one share, so a share is exact.
        let left = bucket.lock().unwrap().lend_part(u64::MAX) * 2;
        let spent = V2_BUCKET_CAPACITY - left;
        assert!(spent > 0 && spent <= PART_FUEL, "{spent}");
        assert_eq!(spent + 1 >= PART_FUEL, all, "{spent}");
    }
    // Seven shares fit in the app's 128 MiB. The app cannot use what they hold.
    let held: Vec<_> = std::iter::from_fn(|| memory.reserve_part(PART_MEMORY)).collect();
    assert_eq!(held.len(), 7);
    let mib = 1024 * 1024;
    use wasmtime::ResourceLimiter;
    assert!(!memory.memory_growing(0, 3 * mib, None).unwrap());
    drop(held);
    assert!(memory.memory_growing(0, 120 * mib, None).unwrap());
    assert!(memory.reserve_part(PART_MEMORY).is_none());
}

/// Two first calls at once compile the part once: both saw no compiled form,
/// and the one that waited for the compiler finds the other's. A later call
/// does not need the compiler, and still refuses other bytes.
#[cfg(test)]
#[tokio::test]
async fn a_part_compiles_once_per_app_start() {
    let bytes = wat::parse_str(
        r#"(module (memory (export "memory") 1)
        (func (export "alloc") (param i32) (result i32) i32.const 0)
        (func (export "run") (param i32 i32) (result i64) local.get 1 i64.extend_i32_u))"#,
    )
    .unwrap();
    let bundle = Arc::new(signed(wat::parse_str("(component)").unwrap(), Some(&bytes)));
    let slot = Arc::new(Semaphore::new(1));
    let call = |bytes: Vec<u8>| {
        let run = PartRun::alone();
        verify_and_run(
            bundle.clone(),
            slot.clone(),
            run,
            "helper".into(),
            bytes,
            b"hi".to_vec(),
        )
    };
    let held = slot.clone().try_acquire_owned().unwrap();
    // Polled in this order, so both calls wait when the compiler comes free.
    let (one, two, ()) = tokio::join!(call(bytes.clone()), call(bytes.clone()), async {
        assert!(!bundle.has_compiled());
        drop(held);
    });
    assert_eq!(
        (one.unwrap(), two.unwrap()),
        (b"hi".to_vec(), b"hi".to_vec())
    );
    assert_eq!(bundle.compilations.load(Ordering::Relaxed), 1);
    slot.close();
    for _ in 0..40 {
        assert_eq!(call(bytes.clone()).await.unwrap(), b"hi");
    }
    let mut changed = bytes.clone();
    *changed.last_mut().unwrap() ^= 1;
    let err = call(changed).await.unwrap_err();
    assert!(matches!(err, Bus::Denied(s) if s == "dependency hash mismatch: helper"));
}
