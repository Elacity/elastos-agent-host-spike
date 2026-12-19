//! Runs the signed `archive-parser` dependency in its own Wasmtime store.
//!
//! [`load_signed_wasm_dependencies`](elastos_module_record::load_signed_wasm_dependencies)
//! is the only source of code bytes. The host grows the guest memory and writes
//! the archive at the first byte above the module's initial pages. The output
//! starts on the next 8-byte boundary and does not overlap the archive. The
//! guest exports `memory` and `parse(in_ptr, in_len, out_ptr, out_cap) -> i32`.
//! `-1` means the output region was too small. There is no allocator export.

use std::collections::BTreeMap;
#[cfg(any(test, feature = "test-hooks"))]
use std::sync::atomic::{AtomicU64, Ordering};
#[cfg(any(test, feature = "test-hooks"))]
use std::sync::Mutex;
use std::sync::{Arc, OnceLock};

use elastos_module_record::{load_signed_wasm_dependencies, ModuleLoadError};
use tokio::sync::{watch, OwnedSemaphorePermit, Semaphore};
use wasmtime::{
    Config, Engine, ExternType, Instance, Module, ResourceLimiter, Store, ValType, WasmFeatures,
};

use super::{COMPONENT_COMPILE_WAIT_TIMEOUT, COMPONENT_MAX_BYTES, DEADLINE_TICK};

/// Dependency name this runner will compile. Any other name is refused.
pub const PARSER_NAME: &str = "archive-parser";
/// Largest `archive-parser` buffer accepted before the hash or the compiler.
pub const PARSER_BUFFER_MAX: usize = 512 * 1024;
/// Largest archive the guest may read. One byte more never creates a store.
pub const PARSER_ARCHIVE_MAX: usize = 1024 * 1024;
/// Largest output region. One byte more never creates a store.
pub const PARSER_RESULT_MAX: usize = 256 * 1024;
/// Shared byte cap for all linear memories and table slots in one parser store.
pub const PARSER_MEMORY_MAX: usize = 16 * 1024 * 1024;
/// Instruction budget for one call. Fuel is consumed; it is not renewed.
pub const PARSER_FUEL: u64 = 50_000_000;
/// Epoch ticks for one call. Each tick is 10 ms, so this is 1 s.
pub const PARSER_EPOCH_TICKS: u64 = 100;

const WASM_PAGE: usize = 65_536;
const IMPORT_SECTION: u8 = 2;
const START_SECTION: u8 = 8;
const PARSE_PARAMS: [ValType; 4] = [ValType::I32, ValType::I32, ValType::I32, ValType::I32];

/// Why one parser call did not return a listing.
#[derive(Debug)]
pub enum ParserRunError {
    Load(ModuleLoadError),
    RootTooLarge,
    ParserTooLarge(String),
    ArchiveTooLarge,
    ResultTooLarge,
    NameRefused(String),
    ImportRefused(String),
    StartRefused,
    ExportRefused(String),
    NotWasm,
    Placement,
    Compile(String),
    Engine(String),
    Unavailable,
    Dropped,
    Trap(String),
    ShortOutput,
    ResultRefused,
}

impl std::fmt::Display for ParserRunError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Load(error) => error.fmt(formatter),
            Self::RootTooLarge => write!(
                formatter,
                "component is larger than the {COMPONENT_MAX_BYTES} byte limit"
            ),
            Self::ParserTooLarge(name) => write!(
                formatter,
                "{name} is larger than the {PARSER_BUFFER_MAX} byte limit"
            ),
            Self::ArchiveTooLarge => write!(
                formatter,
                "archive is larger than the {PARSER_ARCHIVE_MAX} byte limit"
            ),
            Self::ResultTooLarge => write!(
                formatter,
                "parser result is larger than the {PARSER_RESULT_MAX} byte limit"
            ),
            Self::NameRefused(name) => write!(formatter, "parser name refused: {name}"),
            Self::ImportRefused(name) => write!(formatter, "parser import refused: {name}"),
            Self::StartRefused => formatter.write_str("parser start refused"),
            Self::ExportRefused(name) => write!(formatter, "parser export refused: {name}"),
            Self::NotWasm => formatter.write_str("module is not wasm"),
            Self::Placement => formatter.write_str("parser memory refused"),
            Self::Compile(text) => write!(formatter, "parser compile refused: {text}"),
            Self::Engine(text) => write!(formatter, "parser engine refused: {text}"),
            Self::Unavailable => formatter.write_str("unavailable"),
            Self::Dropped => formatter.write_str("parser result dropped"),
            Self::Trap(text) => write!(formatter, "parser trap: {text}"),
            Self::ShortOutput => formatter.write_str("parser output short"),
            Self::ResultRefused => formatter.write_str("parser result refused"),
        }
    }
}

impl std::error::Error for ParserRunError {}

/// Stop, cancel, and the execute grant. A set flag drops the listing.
#[derive(Clone, Debug)]
pub struct ParserControl {
    flags: Arc<watch::Sender<RunFlags>>,
}

#[derive(Clone, Copy, Debug)]
struct RunFlags {
    stop: bool,
    cancel: bool,
    grant_open: bool,
}

impl RunFlags {
    fn open() -> Self {
        Self {
            stop: false,
            cancel: false,
            grant_open: true,
        }
    }

    fn is_dropped(&self) -> bool {
        self.stop || self.cancel || !self.grant_open
    }
}

impl ParserControl {
    /// A call that may return a listing.
    pub fn open() -> Self {
        let (sender, _) = watch::channel(RunFlags::open());
        Self {
            flags: Arc::new(sender),
        }
    }

    /// The execute grant is closed. A finished listing is dropped.
    pub fn close_grant(&self) {
        self.flags.send_modify(|flags| flags.grant_open = false);
    }

    /// Stop won. A finished listing is dropped.
    pub fn request_stop(&self) {
        self.flags.send_modify(|flags| flags.stop = true);
    }

    /// The caller cancelled. A finished listing is dropped.
    pub fn cancel(&self) {
        self.flags.send_modify(|flags| flags.cancel = true);
    }

    fn is_dropped(&self) -> bool {
        self.flags.borrow().is_dropped()
    }

    fn subscribe(&self) -> watch::Receiver<RunFlags> {
        self.flags.subscribe()
    }
}

/// One parser call. `root` and `dependencies` are host-held. `archive` is data.
#[derive(Debug)]
pub struct ParserRun {
    pub root: Vec<u8>,
    pub dependencies: Vec<(String, Vec<u8>)>,
    pub trusted_creator_dids: Vec<String>,
    pub archive: Vec<u8>,
    pub result_cap: usize,
    pub control: ParserControl,
}

struct AdmittedRun {
    parser: Vec<u8>,
    archive: Vec<u8>,
    result_cap: usize,
    control: ParserControl,
}

struct ParserLimits {
    remaining: usize,
}

impl ParserLimits {
    fn charge(&mut self, bytes: usize, cause: &'static str) -> wasmtime::Result<bool> {
        self.remaining = self
            .remaining
            .checked_sub(bytes)
            .ok_or_else(|| wasmtime::Error::msg(cause))?;
        Ok(true)
    }
}

impl ResourceLimiter for ParserLimits {
    fn memory_growing(
        &mut self,
        current: usize,
        desired: usize,
        _: Option<usize>,
    ) -> wasmtime::Result<bool> {
        self.charge(
            desired - current,
            "parser memory growth exceeds the 16 MiB store limit",
        )
    }

    fn table_growing(
        &mut self,
        current: usize,
        desired: usize,
        _: Option<usize>,
    ) -> wasmtime::Result<bool> {
        // Wasmtime stores one pointer per slot. Overflow exceeds any parser budget.
        self.charge(
            (desired - current).saturating_mul(size_of::<usize>()),
            "parser table growth exceeds the 16 MiB store limit",
        )
    }

    // Wasmtime checks declared maxima after the callbacks above. Propagate
    // allocation failures as traps so the call ends and its store is dropped.
    fn memory_grow_failed(&mut self, error: wasmtime::Error) -> wasmtime::Result<()> {
        Err(error)
    }

    fn table_grow_failed(&mut self, error: wasmtime::Error) -> wasmtime::Result<()> {
        Err(error)
    }

    fn instances(&self) -> usize {
        16
    }

    fn memories(&self) -> usize {
        4
    }

    fn tables(&self) -> usize {
        32
    }
}

/// Synchronous parser engine. Component model, async, and concurrency stay off.
pub(crate) fn parser_engine() -> Result<Engine, ParserRunError> {
    static ENGINE: OnceLock<Result<Engine, String>> = OnceLock::new();
    ENGINE
        .get_or_init(build_parser_engine)
        .clone()
        .map_err(ParserRunError::Engine)
}

fn build_parser_engine() -> Result<Engine, String> {
    let mut config = Config::new();
    config.wasm_component_model(false);
    config.wasm_component_model_async(false);
    config.concurrency_support(false);
    config.consume_fuel(true);
    config.epoch_interruption(true);
    config.wasm_features(
        WasmFeatures::THREADS
            | WasmFeatures::SHARED_EVERYTHING_THREADS
            | WasmFeatures::GC
            | WasmFeatures::STACK_SWITCHING,
        false,
    );
    config.macos_use_mach_ports(false);
    let engine = Engine::new(&config).map_err(|err| err.to_string())?;
    let ticker = engine.clone();
    std::thread::Builder::new()
        .name("parser-deadline-tick".into())
        .spawn(move || loop {
            std::thread::sleep(DEADLINE_TICK);
            ticker.increment_epoch();
        })
        .map_err(|err| format!("deadline ticker: {err}"))?;
    Ok(engine)
}

fn parser_compile_slot() -> &'static Arc<Semaphore> {
    static SLOT: OnceLock<Arc<Semaphore>> = OnceLock::new();
    SLOT.get_or_init(|| Arc::new(Semaphore::new(1)))
}

async fn acquire_parser_permit() -> Result<OwnedSemaphorePermit, ParserRunError> {
    match tokio::time::timeout(
        COMPONENT_COMPILE_WAIT_TIMEOUT,
        parser_compile_slot().clone().acquire_owned(),
    )
    .await
    {
        Ok(Ok(permit)) => Ok(permit),
        Ok(Err(_)) | Err(_) => Err(ParserRunError::Unavailable),
    }
}

async fn wait_until_dropped(watch: &mut watch::Receiver<RunFlags>) {
    loop {
        if watch.borrow().is_dropped() {
            return;
        }
        if watch.changed().await.is_err() {
            return;
        }
    }
}

/// Compile and call the admitted `archive-parser`, or refuse by name.
pub async fn run_archive_parser(run: ParserRun) -> Result<Vec<u8>, ParserRunError> {
    screen_sizes(&run)?;
    let parser = admit_parser(&run.root, run.dependencies, &run.trusted_creator_dids)?;
    refuse_imports_and_start(&parser)?;
    if run.control.is_dropped() {
        return Err(ParserRunError::Dropped);
    }
    let control = run.control.clone();
    let mut flags = control.subscribe();
    let permit = tokio::select! {
        biased;
        () = wait_until_dropped(&mut flags) => return Err(ParserRunError::Dropped),
        permit = acquire_parser_permit() => permit?,
    };
    let admitted = AdmittedRun {
        parser,
        archive: run.archive,
        result_cap: run.result_cap,
        control: run.control,
    };
    let task = tokio::task::spawn_blocking(move || execute(admitted, permit));
    tokio::select! {
        biased;
        () = wait_until_dropped(&mut flags) => Err(ParserRunError::Dropped),
        joined = task => joined.map_err(|_| ParserRunError::Unavailable)?,
    }
}

fn screen_sizes(run: &ParserRun) -> Result<(), ParserRunError> {
    if run.root.len() > COMPONENT_MAX_BYTES {
        return Err(ParserRunError::RootTooLarge);
    }
    for (name, bytes) in &run.dependencies {
        if bytes.len() > PARSER_BUFFER_MAX {
            return Err(ParserRunError::ParserTooLarge(name.clone()));
        }
    }
    if run.archive.len() > PARSER_ARCHIVE_MAX {
        return Err(ParserRunError::ArchiveTooLarge);
    }
    if run.result_cap > PARSER_RESULT_MAX {
        return Err(ParserRunError::ResultTooLarge);
    }
    Ok(())
}

/// The host gate. A hash mismatch returns here, before `Module::new`.
fn admit_parser(
    root: &[u8],
    dependencies: Vec<(String, Vec<u8>)>,
    trusted: &[String],
) -> Result<Vec<u8>, ParserRunError> {
    let trusted_refs: Vec<&str> = trusted.iter().map(String::as_str).collect();
    let loaded = match load_signed_wasm_dependencies(root, dependencies, &trusted_refs) {
        Ok(loaded) => loaded,
        Err(error) => return Err(ParserRunError::Load(error)),
    };
    take_parser(loaded)
}

fn take_parser(loaded: BTreeMap<String, Vec<u8>>) -> Result<Vec<u8>, ParserRunError> {
    let mut parser = None;
    for (name, bytes) in loaded {
        if name != PARSER_NAME {
            return Err(ParserRunError::NameRefused(name));
        }
        parser = Some(bytes);
    }
    parser.ok_or_else(|| ParserRunError::NameRefused(PARSER_NAME.to_string()))
}

fn refuse_imports_and_start(wasm: &[u8]) -> Result<(), ParserRunError> {
    for (id, body) in wasm_sections(wasm)? {
        if id == IMPORT_SECTION {
            if let Some(name) = first_import_name(&wasm[body])? {
                return Err(ParserRunError::ImportRefused(name));
            }
        }
        if id == START_SECTION {
            return Err(ParserRunError::StartRefused);
        }
    }
    Ok(())
}

fn wasm_sections(wasm: &[u8]) -> Result<Vec<(u8, std::ops::Range<usize>)>, ParserRunError> {
    if wasm.len() < 8 || &wasm[..4] != b"\0asm" {
        return Err(ParserRunError::NotWasm);
    }
    let mut index = 8usize;
    let mut sections = Vec::new();
    while index < wasm.len() {
        let id = *wasm.get(index).ok_or(ParserRunError::NotWasm)?;
        let (size, body) = read_uleb(wasm, index + 1)?;
        let end = body.checked_add(size).ok_or(ParserRunError::NotWasm)?;
        if end > wasm.len() {
            return Err(ParserRunError::NotWasm);
        }
        sections.push((id, body..end));
        index = end;
    }
    Ok(sections)
}

fn first_import_name(body: &[u8]) -> Result<Option<String>, ParserRunError> {
    let (count, next) = read_uleb(body, 0)?;
    if count == 0 {
        return Ok(None);
    }
    let (module, field_at) = read_wasm_name(body, next)?;
    let (field, _) = read_wasm_name(body, field_at)?;
    Ok(Some(format!("{module}.{field}")))
}

fn read_wasm_name(bytes: &[u8], at: usize) -> Result<(String, usize), ParserRunError> {
    let (len, next) = read_uleb(bytes, at)?;
    let end = next.checked_add(len).ok_or(ParserRunError::NotWasm)?;
    if end > bytes.len() {
        return Err(ParserRunError::NotWasm);
    }
    let name = std::str::from_utf8(&bytes[next..end]).map_err(|_| ParserRunError::NotWasm)?;
    Ok((name.to_string(), end))
}

fn read_uleb(bytes: &[u8], at: usize) -> Result<(usize, usize), ParserRunError> {
    let mut value = 0u32;
    for count in 0..5 {
        let byte = *bytes.get(at + count).ok_or(ParserRunError::NotWasm)?;
        if count == 4 && byte > 0x0f {
            return Err(ParserRunError::NotWasm);
        }
        value |= u32::from(byte & 0x7f) << (7 * count);
        if byte & 0x80 == 0 {
            return Ok((value as usize, at + count + 1));
        }
    }
    Err(ParserRunError::NotWasm)
}

fn execute(admitted: AdmittedRun, permit: OwnedSemaphorePermit) -> Result<Vec<u8>, ParserRunError> {
    let _held = permit;
    if admitted.control.is_dropped() {
        return Err(ParserRunError::Dropped);
    }
    let engine = parser_engine()?;
    let module = Module::from_binary(&engine, &admitted.parser)
        .map_err(|error| ParserRunError::Compile(guest_text(&error)))?;
    if let Some(import) = module.imports().next() {
        return Err(ParserRunError::ImportRefused(format!(
            "{}.{}",
            import.module(),
            import.name()
        )));
    }
    require_exports(&module)?;
    declared_placement(&module, admitted.archive.len(), admitted.result_cap)?;
    if admitted.control.is_dropped() {
        return Err(ParserRunError::Dropped);
    }
    note_store();
    let mut store = parser_store(&engine);
    store.set_epoch_deadline(PARSER_EPOCH_TICKS);
    store.epoch_deadline_trap();
    store
        .set_fuel(PARSER_FUEL)
        .map_err(|error| ParserRunError::Trap(guest_text(&error)))?;
    note_budget(store.get_fuel().unwrap_or(0));
    let instance = Instance::new(&mut store, &module, &[])
        .map_err(|error| ParserRunError::Trap(guest_text(&error)))?;
    note_instantiation();
    let memory = instance
        .get_memory(&mut store, "memory")
        .ok_or_else(|| ParserRunError::ExportRefused("memory".to_string()))?;
    let (in_ptr, out_ptr) =
        place_regions(&memory, &mut store, &admitted.archive, admitted.result_cap)?;
    let parse = instance
        .get_typed_func::<(i32, i32, i32, i32), i32>(&mut store, "parse")
        .map_err(|error| ParserRunError::ExportRefused(guest_text(&error)))?;
    let written = match parse.call(
        &mut store,
        (
            i32_fit(in_ptr)?,
            i32_fit(admitted.archive.len())?,
            i32_fit(out_ptr)?,
            i32_fit(admitted.result_cap)?,
        ),
    ) {
        Ok(written) => written,
        Err(error) => {
            note_remaining(&store);
            if admitted.control.is_dropped() {
                return Err(ParserRunError::Dropped);
            }
            return Err(ParserRunError::Trap(guest_text(&error)));
        }
    };
    note_remaining(&store);
    let output = take_output(&memory, &store, out_ptr, admitted.result_cap, written)?;
    before_deliver(&admitted.control);
    if admitted.control.is_dropped() {
        return Err(ParserRunError::Dropped);
    }
    Ok(output)
}

fn require_exports(module: &Module) -> Result<(), ParserRunError> {
    match module.get_export("memory") {
        Some(ExternType::Memory(memory))
            if !memory.is_shared() && !memory.is_64() && memory.page_size() == WASM_PAGE as u64 => {
        }
        _ => return Err(ParserRunError::ExportRefused("memory".to_string())),
    }
    match module.get_export("parse") {
        Some(ExternType::Func(func)) if parse_type_matches(&func) => Ok(()),
        _ => Err(ParserRunError::ExportRefused("parse".to_string())),
    }
}

fn parse_type_matches(func: &wasmtime::FuncType) -> bool {
    let params: Vec<ValType> = func.params().collect();
    let results: Vec<ValType> = func.results().collect();
    params.len() == PARSE_PARAMS.len()
        && params
            .iter()
            .zip(PARSE_PARAMS)
            .all(|(found, expected)| ValType::eq(found, &expected))
        && results.len() == 1
        && results
            .first()
            .is_some_and(|found| ValType::eq(found, &ValType::I32))
}

fn declared_placement(
    module: &Module,
    archive_len: usize,
    result_cap: usize,
) -> Result<(), ParserRunError> {
    let Some(ExternType::Memory(memory)) = module.get_export("memory") else {
        return Err(ParserRunError::ExportRefused("memory".to_string()));
    };
    let pages = usize::try_from(memory.minimum()).map_err(|_| ParserRunError::Placement)?;
    let initial = pages
        .checked_mul(WASM_PAGE)
        .ok_or(ParserRunError::Placement)?;
    regions(initial, archive_len, result_cap).map(|_| ())
}

fn parser_store(engine: &Engine) -> Store<ParserLimits> {
    let mut store = Store::new(
        engine,
        ParserLimits {
            remaining: PARSER_MEMORY_MAX,
        },
    );
    store.limiter(|limits| limits);
    store
}

fn place_regions(
    memory: &wasmtime::Memory,
    store: &mut Store<ParserLimits>,
    archive: &[u8],
    result_cap: usize,
) -> Result<(usize, usize), ParserRunError> {
    let have = usize::try_from(memory.size(&*store)).map_err(|_| ParserRunError::Placement)?;
    let initial = have
        .checked_mul(WASM_PAGE)
        .ok_or(ParserRunError::Placement)?;
    let (in_ptr, out_ptr, end) = regions(initial, archive.len(), result_cap)?;
    let need = end.div_ceil(WASM_PAGE);
    if need > have {
        let extra = u64::try_from(need - have).map_err(|_| ParserRunError::Placement)?;
        memory
            .grow(&mut *store, extra)
            .map_err(|_| ParserRunError::Placement)?;
    }
    memory
        .write(&mut *store, in_ptr, archive)
        .map_err(|error| ParserRunError::Trap(error.to_string()))?;
    Ok((in_ptr, out_ptr))
}

fn regions(
    initial: usize,
    archive_len: usize,
    result_cap: usize,
) -> Result<(usize, usize, usize), ParserRunError> {
    let in_end = initial
        .checked_add(archive_len)
        .ok_or(ParserRunError::Placement)?;
    let aligned = in_end.checked_add(7).ok_or(ParserRunError::Placement)?;
    let out_ptr = aligned & !7usize;
    let end = out_ptr
        .checked_add(result_cap)
        .ok_or(ParserRunError::Placement)?;
    if end > PARSER_MEMORY_MAX {
        return Err(ParserRunError::Placement);
    }
    Ok((initial, out_ptr, end))
}

fn guest_text(error: &wasmtime::Error) -> String {
    let mut chain: Vec<String> = error.chain().map(|link| link.to_string()).collect();
    let cause = chain.pop().unwrap_or_default();
    let context: String = chain.iter().map(|outer| format!("\n{outer}")).collect();
    format!("{cause}{context}")
}

fn i32_fit(value: usize) -> Result<i32, ParserRunError> {
    i32::try_from(value).map_err(|_| ParserRunError::Placement)
}

fn take_output(
    memory: &wasmtime::Memory,
    store: &Store<ParserLimits>,
    out_ptr: usize,
    result_cap: usize,
    written: i32,
) -> Result<Vec<u8>, ParserRunError> {
    if written == -1 {
        return Err(ParserRunError::ShortOutput);
    }
    if written < 0 {
        return Err(ParserRunError::ResultRefused);
    }
    let len = usize::try_from(written).map_err(|_| ParserRunError::ResultRefused)?;
    if len > result_cap {
        return Err(ParserRunError::ResultRefused);
    }
    let mut out = vec![0u8; len];
    memory
        .read(store, out_ptr, &mut out)
        .map_err(|error| ParserRunError::Trap(error.to_string()))?;
    Ok(out)
}

fn before_deliver(control: &ParserControl) {
    #[cfg(any(test, feature = "test-hooks"))]
    {
        let hook = {
            let slot = BEFORE_DELIVER.lock().expect("parser deliver hook");
            *slot
        };
        if let Some(hook) = hook {
            hook(control);
        }
    }
    #[cfg(not(any(test, feature = "test-hooks")))]
    {
        let _ = control;
    }
}

fn note_store() {
    #[cfg(any(test, feature = "test-hooks"))]
    PARSER_STORES.fetch_add(1, Ordering::Relaxed);
}

fn note_instantiation() {
    #[cfg(any(test, feature = "test-hooks"))]
    PARSER_INSTANTIATIONS.fetch_add(1, Ordering::Relaxed);
}

fn note_budget(fuel: u64) {
    #[cfg(any(test, feature = "test-hooks"))]
    FUEL_BUDGET.store(fuel, Ordering::Relaxed);
    #[cfg(not(any(test, feature = "test-hooks")))]
    let _ = fuel;
}

fn note_remaining(store: &Store<ParserLimits>) {
    #[cfg(any(test, feature = "test-hooks"))]
    if let Ok(fuel) = store.get_fuel() {
        LAST_FUEL.store(fuel, Ordering::Relaxed);
    }
    #[cfg(not(any(test, feature = "test-hooks")))]
    let _ = store;
}

#[cfg(any(test, feature = "test-hooks"))]
static PARSER_STORES: AtomicU64 = AtomicU64::new(0);
#[cfg(any(test, feature = "test-hooks"))]
static PARSER_INSTANTIATIONS: AtomicU64 = AtomicU64::new(0);
#[cfg(any(test, feature = "test-hooks"))]
static FUEL_BUDGET: AtomicU64 = AtomicU64::new(0);
#[cfg(any(test, feature = "test-hooks"))]
static LAST_FUEL: AtomicU64 = AtomicU64::new(0);
#[cfg(any(test, feature = "test-hooks"))]
static BEFORE_DELIVER: Mutex<Option<fn(&ParserControl)>> = Mutex::new(None);

/// Stores created since the last [`reset_parser_witness`].
#[cfg(any(test, feature = "test-hooks"))]
pub fn parser_stores() -> u64 {
    PARSER_STORES.load(Ordering::Relaxed)
}

/// Instantiations since the last [`reset_parser_witness`].
#[cfg(any(test, feature = "test-hooks"))]
pub fn parser_instantiations() -> u64 {
    PARSER_INSTANTIATIONS.load(Ordering::Relaxed)
}

/// Fuel observed just after the fixed budget was installed.
#[cfg(any(test, feature = "test-hooks"))]
pub fn parser_fuel_budget() -> u64 {
    FUEL_BUDGET.load(Ordering::Relaxed)
}

/// Fuel left after the guest call.
#[cfg(any(test, feature = "test-hooks"))]
pub fn last_parser_fuel() -> u64 {
    LAST_FUEL.load(Ordering::Relaxed)
}

/// Clears the witness counters and the deliver hook.
#[cfg(any(test, feature = "test-hooks"))]
pub fn reset_parser_witness() {
    PARSER_STORES.store(0, Ordering::Relaxed);
    PARSER_INSTANTIATIONS.store(0, Ordering::Relaxed);
    FUEL_BUDGET.store(0, Ordering::Relaxed);
    LAST_FUEL.store(0, Ordering::Relaxed);
    *BEFORE_DELIVER.lock().expect("parser deliver hook") = None;
}

/// Runs after a listing is read and before it is returned.
#[cfg(any(test, feature = "test-hooks"))]
pub fn set_parser_deliver_hook(hook: Option<fn(&ParserControl)>) {
    *BEFORE_DELIVER.lock().expect("parser deliver hook") = hook;
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};
    use elastos_module_record::{
        canonical_payload_for_module, canonical_record_for_module, domain_separated_digest,
        encode_ed25519_did_key, ModuleDependency, SCHEMA,
    };
    use std::time::Duration;

    fn lock() -> impl std::future::Future<Output = tokio::sync::MutexGuard<'static, ()>> {
        static LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
        LOCK.lock()
    }

    async fn begin() -> tokio::sync::MutexGuard<'static, ()> {
        let guard = lock().await;
        reset_parser_witness();
        guard
    }

    struct ClearHook;

    impl Drop for ClearHook {
        fn drop(&mut self) {
            set_parser_deliver_hook(None);
        }
    }

    fn parser_module(marker: &str) -> Vec<u8> {
        let bytes = marker.as_bytes();
        assert_eq!(bytes.len(), 4);
        let text = format!(
            r#"(module
                (memory (export "memory") 1)
                (data (i32.const 0) "KEEP")
                (func (export "parse")
                  (param $in i32) (param $n i32) (param $out i32) (param $cap i32) (result i32)
                  (if (i32.lt_u (local.get $cap) (i32.const 5))
                    (then (return (i32.const -1))))
                  (if (i32.eqz (local.get $n))
                    (then (return (i32.const -1))))
                  (if (i32.or
                        (i32.or
                          (i32.ne (i32.load8_u (i32.const 0)) (i32.const 75))
                          (i32.ne (i32.load8_u (i32.const 1)) (i32.const 69)))
                        (i32.or
                          (i32.ne (i32.load8_u (i32.const 2)) (i32.const 69))
                          (i32.ne (i32.load8_u (i32.const 3)) (i32.const 80))))
                    (then (return (i32.const -1))))
                  (i32.store8 (local.get $out) (i32.const {b0}))
                  (i32.store8 (i32.add (local.get $out) (i32.const 1)) (i32.const {b1}))
                  (i32.store8 (i32.add (local.get $out) (i32.const 2)) (i32.const {b2}))
                  (i32.store8 (i32.add (local.get $out) (i32.const 3)) (i32.const {b3}))
                  (i32.store8
                    (i32.add (local.get $out) (i32.const 4))
                    (i32.load8_u (local.get $in)))
                  (i32.const 5)))"#,
            b0 = bytes[0],
            b1 = bytes[1],
            b2 = bytes[2],
            b3 = bytes[3],
        );
        wat::parse_str(&text).expect("parser wat")
    }

    fn listing(marker: &str, archive: &[u8]) -> Vec<u8> {
        let mut out = marker.as_bytes().to_vec();
        out.push(archive[0]);
        out
    }

    fn sign_module(deps: &[(&str, &[u8])]) -> (Vec<u8>, String) {
        let key = SigningKey::from_bytes(&[7u8; 32]);
        let did = encode_ed25519_did_key(key.verifying_key().as_bytes()).expect("creator did");
        let module: &[u8] = b"\0asm\x01\0\0\0";
        let pinned: Vec<ModuleDependency<'_>> = deps
            .iter()
            .map(|(name, bytes)| ModuleDependency { name, bytes })
            .collect();
        let payload =
            canonical_payload_for_module("archive-root", &did, module, &pinned).expect("payload");
        let digest = domain_separated_digest(elastos_module_record::DOMAIN, &payload);
        let signature = key.sign(&digest);
        let signature_bytes = signature.to_bytes();
        let record =
            canonical_record_for_module("archive-root", &did, module, &pinned, &signature_bytes)
                .expect("record");
        (append_custom_section(module, SCHEMA, &record), did)
    }

    fn append_custom_section(module: &[u8], name: &str, data: &[u8]) -> Vec<u8> {
        let mut payload = Vec::new();
        write_uleb(&mut payload, name.len());
        payload.extend_from_slice(name.as_bytes());
        payload.extend_from_slice(data);
        let mut out = module.to_vec();
        out.push(0);
        write_uleb(&mut out, payload.len());
        out.extend_from_slice(&payload);
        out
    }

    fn write_uleb(out: &mut Vec<u8>, mut value: usize) {
        loop {
            let mut byte = (value & 0x7f) as u8;
            value >>= 7;
            if value != 0 {
                byte |= 0x80;
            }
            out.push(byte);
            if value == 0 {
                break;
            }
        }
    }

    fn signed_parser(marker: &str) -> (Vec<u8>, String, Vec<u8>) {
        let parser = parser_module(marker);
        let (root, did) = sign_module(&[(PARSER_NAME, &parser)]);
        (root, did, parser)
    }

    fn open_run(
        root: Vec<u8>,
        did: String,
        dependencies: Vec<(String, Vec<u8>)>,
        archive: Vec<u8>,
        result_cap: usize,
    ) -> ParserRun {
        ParserRun {
            root,
            dependencies,
            trusted_creator_dids: vec![did],
            archive,
            result_cap,
            control: ParserControl::open(),
        }
    }

    async fn run_marker(
        marker: &str,
        archive: &[u8],
        result_cap: usize,
    ) -> Result<Vec<u8>, ParserRunError> {
        let (root, did, parser) = signed_parser(marker);
        run_archive_parser(open_run(
            root,
            did,
            vec![(PARSER_NAME.to_string(), parser)],
            archive.to_vec(),
            result_cap,
        ))
        .await
    }

    #[tokio::test]
    async fn changed_parser_bytes_are_refused_before_entry() {
        let _guard = begin().await;
        let (root, did, good) = signed_parser("list");
        let replacement = parser_module("fake");
        assert_ne!(replacement, good);
        let result = run_archive_parser(open_run(
            root,
            did,
            vec![(PARSER_NAME.to_string(), replacement)],
            b"Zed".to_vec(),
            64,
        ))
        .await;
        match result {
            Ok(bytes) => panic!("listing returned: {bytes:?}"),
            Err(error) => {
                assert_eq!(
                    error.to_string(),
                    "dependency hash mismatch: archive-parser"
                )
            }
        }
        assert_eq!(parser_instantiations(), 0, "the parser was instantiated");
        assert_eq!(parser_stores(), 0, "a store was created");
    }

    #[tokio::test]
    async fn a_clean_signed_parser_returns_its_listing() {
        let _guard = begin().await;
        let archive = b"Zed";
        let result = run_marker("list", archive, 64).await.expect("listing");
        assert_eq!(result, listing("list", archive));
        assert_eq!(parser_instantiations(), 1);
        assert_eq!(parser_stores(), 1);
        assert_eq!(parser_fuel_budget(), PARSER_FUEL);
        let left = last_parser_fuel();
        assert!(left < PARSER_FUEL, "fuel was not consumed, {left} left");
        assert!(
            left > PARSER_FUEL - 1_000_000,
            "a short parse burned the budget down to {left}"
        );
    }

    #[tokio::test]
    async fn archive_bytes_are_data_and_are_not_compiled() {
        let _guard = begin().await;
        let (root, did, parser) = signed_parser("list");
        let archive = parser_module("fake");
        let result = run_archive_parser(open_run(
            root,
            did,
            vec![(PARSER_NAME.to_string(), parser)],
            archive.clone(),
            64,
        ))
        .await
        .expect("listing");
        assert_eq!(result, listing("list", &archive));
        assert_ne!(result, listing("fake", &archive));
    }

    #[tokio::test]
    async fn an_import_is_refused_before_a_store() {
        let _guard = begin().await;
        let wasm = wat::parse_str(
            r#"(module
                (import "env" "host" (func))
                (memory (export "memory") 1)
                (func (export "parse") (param i32 i32 i32 i32) (result i32)
                  (i32.const 0)))"#,
        )
        .expect("import wat");
        let (root, did) = sign_module(&[(PARSER_NAME, &wasm)]);
        let error = run_archive_parser(open_run(
            root,
            did,
            vec![(PARSER_NAME.to_string(), wasm)],
            b"Z".to_vec(),
            64,
        ))
        .await
        .expect_err("import");
        assert_eq!(error.to_string(), "parser import refused: env.host");
        assert_eq!(parser_instantiations(), 0);
        assert_eq!(parser_stores(), 0);
    }

    #[tokio::test]
    async fn a_start_section_is_refused_before_a_store() {
        let _guard = begin().await;
        let wasm = wat::parse_str(
            r#"(module
                (memory (export "memory") 1)
                (func $start unreachable)
                (start $start)
                (func (export "parse") (param i32 i32 i32 i32) (result i32)
                  (i32.const 0)))"#,
        )
        .expect("start wat");
        let (root, did) = sign_module(&[(PARSER_NAME, &wasm)]);
        let error = run_archive_parser(open_run(
            root,
            did,
            vec![(PARSER_NAME.to_string(), wasm)],
            b"Z".to_vec(),
            64,
        ))
        .await
        .expect_err("start");
        assert_eq!(error.to_string(), "parser start refused");
        assert_eq!(parser_instantiations(), 0);
        assert_eq!(parser_stores(), 0);
    }

    #[tokio::test]
    async fn a_different_dependency_name_is_refused_before_entry() {
        let _guard = begin().await;
        let wasm = parser_module("list");
        let (root, did) = sign_module(&[("other-parser", &wasm)]);
        let error = run_archive_parser(open_run(
            root,
            did,
            vec![("other-parser".to_string(), wasm)],
            b"Z".to_vec(),
            64,
        ))
        .await
        .expect_err("name");
        assert_eq!(error.to_string(), "parser name refused: other-parser");
        assert_eq!(parser_instantiations(), 0);
        assert_eq!(parser_stores(), 0);
    }

    #[tokio::test]
    async fn a_root_with_no_parser_is_refused_by_name() {
        let _guard = begin().await;
        let (root, did) = sign_module(&[]);
        let error = run_archive_parser(open_run(root, did, Vec::new(), b"Z".to_vec(), 64))
            .await
            .expect_err("missing name");
        assert_eq!(error.to_string(), "parser name refused: archive-parser");
        assert_eq!(parser_stores(), 0);
    }

    #[tokio::test]
    async fn an_untrusted_creator_is_refused_before_entry() {
        let _guard = begin().await;
        let (root, _did, parser) = signed_parser("list");
        let other = SigningKey::from_bytes(&[8u8; 32]);
        let other_did =
            encode_ed25519_did_key(other.verifying_key().as_bytes()).expect("other did");
        let error = run_archive_parser(open_run(
            root,
            other_did,
            vec![(PARSER_NAME.to_string(), parser)],
            b"Z".to_vec(),
            64,
        ))
        .await
        .expect_err("untrusted");
        assert_eq!(error.to_string(), "untrusted creator");
        assert_eq!(parser_stores(), 0);
    }

    #[tokio::test]
    async fn an_empty_trust_set_is_refused_before_entry() {
        let _guard = begin().await;
        let (root, _did, parser) = signed_parser("list");
        let mut run = open_run(
            root,
            String::new(),
            vec![(PARSER_NAME.to_string(), parser)],
            b"Z".to_vec(),
            64,
        );
        run.trusted_creator_dids.clear();
        let error = run_archive_parser(run).await.expect_err("empty trust");
        assert_eq!(error.to_string(), "empty trusted creator set");
        assert_eq!(parser_stores(), 0);
    }

    #[tokio::test]
    async fn a_duplicate_parser_buffer_is_refused_before_entry() {
        let _guard = begin().await;
        let (root, did, parser) = signed_parser("list");
        let error = run_archive_parser(open_run(
            root,
            did,
            vec![
                (PARSER_NAME.to_string(), parser.clone()),
                (PARSER_NAME.to_string(), parser),
            ],
            b"Z".to_vec(),
            64,
        ))
        .await
        .expect_err("duplicate");
        assert_eq!(
            error.to_string(),
            "duplicate supplied dependency: archive-parser"
        );
        assert_eq!(parser_stores(), 0);
    }

    #[tokio::test]
    async fn one_byte_over_the_parser_buffer_never_creates_a_store() {
        let _guard = begin().await;
        let (root, did, _) = signed_parser("list");
        let error = run_archive_parser(open_run(
            root,
            did,
            vec![(PARSER_NAME.to_string(), vec![0; PARSER_BUFFER_MAX + 1])],
            b"Z".to_vec(),
            64,
        ))
        .await
        .expect_err("oversize buffer");
        assert_eq!(
            error.to_string(),
            format!("{PARSER_NAME} is larger than the {PARSER_BUFFER_MAX} byte limit")
        );
        assert_eq!(parser_stores(), 0);
        assert_eq!(parser_instantiations(), 0);
    }

    #[tokio::test]
    async fn a_full_parser_buffer_still_reaches_the_hash_gate() {
        let _guard = begin().await;
        let (root, did, _) = signed_parser("list");
        let error = run_archive_parser(open_run(
            root,
            did,
            vec![(PARSER_NAME.to_string(), vec![0; PARSER_BUFFER_MAX])],
            b"Z".to_vec(),
            64,
        ))
        .await
        .expect_err("full buffer");
        assert_eq!(
            error.to_string(),
            "dependency hash mismatch: archive-parser"
        );
        assert_eq!(parser_stores(), 0);
    }

    #[tokio::test]
    async fn one_byte_over_the_root_never_creates_a_store() {
        let _guard = begin().await;
        let (_root, did, parser) = signed_parser("list");
        let error = run_archive_parser(open_run(
            vec![0; COMPONENT_MAX_BYTES + 1],
            did,
            vec![(PARSER_NAME.to_string(), parser)],
            b"Z".to_vec(),
            64,
        ))
        .await
        .expect_err("oversize root");
        assert_eq!(
            error.to_string(),
            format!("component is larger than the {COMPONENT_MAX_BYTES} byte limit")
        );
        assert_eq!(parser_stores(), 0);
    }

    #[tokio::test]
    async fn a_root_at_the_byte_cap_is_not_refused_for_size() {
        let _guard = begin().await;
        let error = run_archive_parser(open_run(
            vec![0; COMPONENT_MAX_BYTES],
            "did:key:unused".into(),
            Vec::new(),
            b"Z".to_vec(),
            64,
        ))
        .await
        .expect_err("full root");
        assert_eq!(error.to_string(), "module is not wasm");
        assert_eq!(parser_stores(), 0);
    }

    #[tokio::test]
    async fn one_byte_over_the_archive_never_creates_a_store() {
        let _guard = begin().await;
        let (root, did, parser) = signed_parser("list");
        let error = run_archive_parser(open_run(
            root,
            did,
            vec![(PARSER_NAME.to_string(), parser)],
            vec![b'Z'; PARSER_ARCHIVE_MAX + 1],
            64,
        ))
        .await
        .expect_err("oversize archive");
        assert_eq!(
            error.to_string(),
            format!("archive is larger than the {PARSER_ARCHIVE_MAX} byte limit")
        );
        assert_eq!(parser_stores(), 0);
        assert_eq!(parser_instantiations(), 0);
    }

    #[tokio::test]
    async fn an_archive_at_the_byte_cap_is_parsed() {
        let _guard = begin().await;
        let archive = vec![b'Z'; PARSER_ARCHIVE_MAX];
        let result = run_marker("list", &archive, 64)
            .await
            .expect("full archive");
        assert_eq!(result, listing("list", &archive));
        assert_eq!(parser_stores(), 1);
    }

    #[tokio::test]
    async fn one_byte_over_the_result_cap_never_creates_a_store() {
        let _guard = begin().await;
        let error = run_marker("list", b"Zed", PARSER_RESULT_MAX + 1)
            .await
            .expect_err("oversize result");
        assert_eq!(
            error.to_string(),
            format!("parser result is larger than the {PARSER_RESULT_MAX} byte limit")
        );
        assert_eq!(parser_stores(), 0);
        assert_eq!(parser_instantiations(), 0);
    }

    #[tokio::test]
    async fn a_result_cap_at_the_limit_is_accepted() {
        let _guard = begin().await;
        let archive = b"Zed";
        let result = run_marker("list", archive, PARSER_RESULT_MAX)
            .await
            .expect("max result");
        assert_eq!(result, listing("list", archive));
        assert_eq!(parser_stores(), 1);
    }

    async fn run_guest(declarations: &str, body: &str) -> Result<Vec<u8>, ParserRunError> {
        let wasm = wat::parse_str(format!(
            r#"(module
                (memory (export "memory") 1)
                {declarations}
                (func (export "parse") (param i32 i32 i32 i32) (result i32)
                  {body}))"#
        ))
        .expect("parser wat");
        let (root, did) = sign_module(&[(PARSER_NAME, &wasm)]);
        run_archive_parser(open_run(
            root,
            did,
            vec![(PARSER_NAME.to_owned(), wasm)],
            b"Z".to_vec(),
            64,
        ))
        .await
    }

    async fn expect_limit_trap(declarations: &str, body: &str, cause: &str) {
        let error = run_guest(declarations, body)
            .await
            .expect_err("store limit");
        let ParserRunError::Trap(text) = error else {
            panic!("expected a parser trap, got {error}");
        };
        assert_eq!(text.lines().next(), Some(cause));
        assert_eq!(parser_compile_slot().available_permits(), 1);
    }

    #[tokio::test]
    async fn parser_memory_growth_counts_all_memories_and_host_regions() {
        let _guard = begin().await;
        // One initial page, one host page and 254 private pages fill the store.
        let grow = "(drop (memory.grow (i32.const 1))) (i32.const 0)";
        expect_limit_trap(
            "(memory 254)",
            grow,
            "parser memory growth exceeds the 16 MiB store limit",
        )
        .await;
        expect_limit_trap(
            "",
            "(drop (memory.grow (i32.const 255))) (i32.const 0)",
            "parser memory growth exceeds the 16 MiB store limit",
        )
        .await;
        assert_eq!(parser_instantiations(), 2);
        assert_eq!(run_guest("(memory 253)", grow).await.unwrap(), b"");
    }

    #[tokio::test]
    async fn parser_table_growth_shares_the_last_page_with_memory() {
        let _guard = begin().await;
        let slots = WASM_PAGE / size_of::<usize>();
        // The second memory leaves one page for two tables, including their minima.
        let declarations = format!(
            "(memory 253) (table 1 funcref) (table {} funcref)",
            slots - 2
        );
        let grow =
            |n: usize| format!("(drop (table.grow (ref.null func) (i32.const {n}))) (i32.const 0)");
        expect_limit_trap(
            &declarations,
            &grow(2),
            "parser table growth exceeds the 16 MiB store limit",
        )
        .await;
        assert_eq!(parser_instantiations(), 1);
        assert_eq!(run_guest(&declarations, &grow(1)).await.unwrap(), b"");
    }

    #[tokio::test]
    async fn parser_store_retains_memory_and_table_counts() {
        let _guard = begin().await;
        let body = "(i32.const 0)";
        expect_limit_trap(
            &"(memory 0)".repeat(4),
            body,
            "resource limit exceeded: memory count too high at 5",
        )
        .await;
        expect_limit_trap(
            &"(table 0 funcref)".repeat(33),
            body,
            "resource limit exceeded: table count too high at 33",
        )
        .await;
        assert_eq!(parser_instantiations(), 0);
        let declarations = "(memory 0)".repeat(3) + &"(table 0 funcref)".repeat(32);
        assert_eq!(run_guest(&declarations, body).await.unwrap(), b"");
    }

    #[test]
    fn parser_store_retains_instance_limit() {
        let engine = parser_engine().unwrap();
        let wasm = wat::parse_str("(module)").unwrap();
        let module = Module::from_binary(&engine, &wasm).unwrap();
        let mut store = parser_store(&engine);
        for _ in 0..16 {
            Instance::new(&mut store, &module, &[]).unwrap();
        }
        let error = Instance::new(&mut store, &module, &[]).unwrap_err();
        assert_eq!(
            error.to_string(),
            "resource limit exceeded: instance count too high at 17"
        );
    }

    #[test]
    fn parser_rejected_growth_preserves_the_last_byte() {
        let mut store = parser_store(&parser_engine().unwrap());
        let limits = store.data_mut();
        assert!(limits
            .memory_growing(0, PARSER_MEMORY_MAX - 1, None)
            .unwrap());
        let memory_error = limits.memory_growing(0, 2, None).unwrap_err();
        assert_eq!(
            memory_error.to_string(),
            "parser memory growth exceeds the 16 MiB store limit"
        );
        let slots = usize::MAX / size_of::<usize>() + 1;
        let table_error = limits.table_growing(0, slots, None).unwrap_err();
        assert_eq!(
            table_error.to_string(),
            "parser table growth exceeds the 16 MiB store limit"
        );
        assert!(limits.memory_growing(0, 1, None).unwrap());
    }

    #[tokio::test]
    async fn parser_declared_growth_limits_still_trap() {
        let _guard = begin().await;
        expect_limit_trap(
            "(memory 1 1)",
            "(drop (memory.grow 1 (i32.const 1))) (i32.const 0)",
            "Memory maximum size exceeded",
        )
        .await;
        expect_limit_trap(
            "(table 1 1 funcref)",
            "(drop (table.grow (ref.null func) (i32.const 1))) (i32.const 0)",
            "Table maximum size exceeded",
        )
        .await;
    }

    #[tokio::test]
    async fn parser_initial_allocations_and_placement_share_the_store_limit() {
        let _guard = begin().await;
        expect_limit_trap(
            "(memory 256)",
            "(i32.const 0)",
            "parser memory growth exceeds the 16 MiB store limit",
        )
        .await;
        assert_eq!(parser_instantiations(), 0);
        let error = run_guest("(memory 254) (table 1 funcref)", "(i32.const 0)")
            .await
            .expect_err("no room for host buffers");
        assert!(matches!(error, ParserRunError::Placement));
        assert_eq!(error.to_string(), "parser memory refused");
        assert_eq!(parser_instantiations(), 1);
        assert_eq!(parser_compile_slot().available_permits(), 1);
    }

    #[tokio::test]
    async fn parser_result_lengths_outside_the_output_region_are_refused() {
        let _guard = begin().await;
        for written in [-2, 65, i32::MAX] {
            let error = run_guest("", &format!("(i32.const {written})"))
                .await
                .expect_err("invalid parser result length");
            assert!(
                matches!(error, ParserRunError::ResultRefused),
                "{written}: {error}"
            );
            assert_eq!(error.to_string(), "parser result refused");
            assert_eq!(parser_compile_slot().available_permits(), 1);
        }
        assert_eq!(run_guest("", "(i32.const 0)").await.unwrap(), b"");
        assert_eq!(run_guest("", "(local.get 3)").await.unwrap(), [0; 64]);
    }

    #[test]
    fn parser_deadline_interrupts_with_fuel_left() {
        let engine = parser_engine().unwrap();
        let wasm = wat::parse_str(r#"(module (func (export "probe")))"#).unwrap();
        let module = Module::from_binary(&engine, &wasm).unwrap();
        let started = std::time::Instant::now();
        let mut store = parser_store(&engine);
        store.set_epoch_deadline(PARSER_EPOCH_TICKS);
        store.epoch_deadline_trap();
        store.set_fuel(PARSER_FUEL).unwrap();
        let instance = Instance::new(&mut store, &module, &[]).unwrap();
        let probe = instance
            .get_typed_func::<(), ()>(&mut store, "probe")
            .unwrap();
        probe
            .call(&mut store, ())
            .expect("deadline starts in the future");
        // The store has a 1 s deadline. Allow up to 500 ten-ms sleeps (5 s)
        // for scheduler delay. Tiny calls avoid a CPU-speed race against fuel.
        for _ in 0..500 {
            std::thread::sleep(DEADLINE_TICK);
            if let Err(error) = probe.call(&mut store, ()) {
                assert_eq!(
                    error.downcast_ref::<wasmtime::Trap>(),
                    Some(&wasmtime::Trap::Interrupt)
                );
                assert!(store.get_fuel().unwrap() > 0);
                // The shared ticker can be partway through its first tick.
                assert!(started.elapsed() >= DEADLINE_TICK * 99);
                return;
            }
        }
        panic!("the parser ticker did not interrupt the store");
    }

    #[tokio::test]
    async fn a_short_output_region_is_refused_without_a_listing() {
        let _guard = begin().await;
        let error = run_marker("list", b"Zed", 4).await.expect_err("short");
        assert_eq!(error.to_string(), "parser output short");
        assert_eq!(parser_instantiations(), 1);
        assert_eq!(parser_stores(), 1);
    }

    #[tokio::test]
    async fn a_missing_parse_export_is_refused_before_a_store() {
        let _guard = begin().await;
        let wasm = wat::parse_str(
            r#"(module
                (memory (export "memory") 1)
                (func (export "other") (param i32 i32 i32 i32) (result i32)
                  (i32.const 0)))"#,
        )
        .expect("export wat");
        let (root, did) = sign_module(&[(PARSER_NAME, &wasm)]);
        let error = run_archive_parser(open_run(
            root,
            did,
            vec![(PARSER_NAME.to_string(), wasm)],
            b"Z".to_vec(),
            64,
        ))
        .await
        .expect_err("export");
        assert_eq!(error.to_string(), "parser export refused: parse");
        assert_eq!(parser_stores(), 0);
        assert_eq!(parser_instantiations(), 0);
    }

    #[tokio::test]
    async fn a_closed_grant_drops_the_call_before_a_store() {
        let _guard = begin().await;
        let (root, did, parser) = signed_parser("list");
        let run = open_run(
            root,
            did,
            vec![(PARSER_NAME.to_string(), parser)],
            b"Zed".to_vec(),
            64,
        );
        run.control.close_grant();
        let error = run_archive_parser(run).await.expect_err("closed");
        assert_eq!(error.to_string(), "parser result dropped");
        assert_eq!(parser_stores(), 0);
        assert_eq!(parser_instantiations(), 0);
    }

    #[tokio::test]
    async fn a_stop_drops_the_call_before_a_store() {
        let _guard = begin().await;
        let (root, did, parser) = signed_parser("list");
        let run = open_run(
            root,
            did,
            vec![(PARSER_NAME.to_string(), parser)],
            b"Zed".to_vec(),
            64,
        );
        run.control.request_stop();
        let error = run_archive_parser(run).await.expect_err("stop");
        assert_eq!(error.to_string(), "parser result dropped");
        assert_eq!(parser_stores(), 0);
    }

    #[tokio::test]
    async fn a_cancel_drops_the_call_before_a_store() {
        let _guard = begin().await;
        let (root, did, parser) = signed_parser("list");
        let run = open_run(
            root,
            did,
            vec![(PARSER_NAME.to_string(), parser)],
            b"Zed".to_vec(),
            64,
        );
        run.control.cancel();
        let error = run_archive_parser(run).await.expect_err("cancel");
        assert_eq!(error.to_string(), "parser result dropped");
        assert_eq!(parser_stores(), 0);
    }

    #[tokio::test]
    async fn a_grant_closed_after_the_parse_drops_the_listing() {
        let _guard = begin().await;
        let _hook = ClearHook;
        set_parser_deliver_hook(Some(ParserControl::close_grant));
        let error = run_marker("list", b"Zed", 64)
            .await
            .expect_err("late close");
        assert_eq!(error.to_string(), "parser result dropped");
        assert_eq!(parser_instantiations(), 1);
        assert_eq!(parser_stores(), 1);
    }

    #[tokio::test]
    async fn a_stop_after_the_parse_drops_the_listing() {
        let _guard = begin().await;
        let _hook = ClearHook;
        set_parser_deliver_hook(Some(ParserControl::request_stop));
        let error = run_marker("list", b"Zed", 64).await.expect_err("late stop");
        assert_eq!(error.to_string(), "parser result dropped");
        assert_eq!(parser_instantiations(), 1);
    }

    #[tokio::test]
    async fn a_cancel_after_the_parse_drops_the_listing() {
        let _guard = begin().await;
        let _hook = ClearHook;
        set_parser_deliver_hook(Some(ParserControl::cancel));
        let error = run_marker("list", b"Zed", 64)
            .await
            .expect_err("late cancel");
        assert_eq!(error.to_string(), "parser result dropped");
        assert_eq!(parser_instantiations(), 1);
    }

    #[tokio::test]
    async fn the_parser_slot_is_not_the_capsule_slot() {
        let _guard = begin().await;
        let provider = super::super::ComponentProvider::new();
        let held = provider.compile_slot.clone().acquire_owned().await.unwrap();
        let archive = b"Zed";
        let result = run_marker("list", archive, 64).await.expect("own slot");
        drop(held);
        assert_eq!(result, listing("list", archive));
    }

    #[tokio::test(start_paused = true)]
    async fn a_busy_parser_slot_is_unavailable() {
        let _guard = begin().await;
        let held = parser_compile_slot().clone().acquire_owned().await.unwrap();
        let (root, did, parser) = signed_parser("list");
        let run = open_run(
            root,
            did,
            vec![(PARSER_NAME.to_string(), parser)],
            b"Zed".to_vec(),
            64,
        );
        let mut loading = tokio::spawn(run_archive_parser(run));
        let result = tokio::time::timeout(Duration::from_secs(31), &mut loading).await;
        drop(held);
        let error = result
            .expect("inner timeout")
            .expect("joined")
            .expect_err("unavailable");
        assert_eq!(error.to_string(), "unavailable");
        assert_eq!(parser_stores(), 0);
        assert_eq!(parser_instantiations(), 0);
        assert_eq!(parser_compile_slot().available_permits(), 1);
    }

    #[tokio::test]
    async fn a_runaway_parser_is_stopped_without_a_listing() {
        let _guard = begin().await;
        let wasm = wat::parse_str(
            r#"(module
                (memory (export "memory") 1)
                (func (export "parse") (param i32 i32 i32 i32) (result i32)
                  (loop $again (br $again))
                  (i32.const 0)))"#,
        )
        .expect("loop wat");
        let (root, did) = sign_module(&[(PARSER_NAME, &wasm)]);
        let error = run_archive_parser(open_run(
            root,
            did,
            vec![(PARSER_NAME.to_string(), wasm)],
            b"Z".to_vec(),
            64,
        ))
        .await
        .expect_err("runaway");
        let text = error.to_string();
        assert!(
            text.starts_with("parser trap:")
                && (text.contains("fuel") || text.contains("interrupt")),
            "a runaway parser must hit fuel or the epoch, got {text}"
        );
        assert_eq!(parser_instantiations(), 1);
        assert_ne!(text, "listZ");
    }

    #[test]
    fn the_parser_engine_is_synchronous_and_bounded() {
        let engine = parser_engine().expect("parser engine");
        assert!(engine.get_consume_fuel());
        assert!(engine.get_epoch_interruption());
        assert!(!engine.get_concurrency_support());
        assert_eq!(PARSER_EPOCH_TICKS, 100);
        assert_eq!(super::super::DEADLINE_TICK, Duration::from_millis(10));
        assert_eq!(PARSER_FUEL, 50_000_000);
        assert_eq!(PARSER_MEMORY_MAX, 16 * 1024 * 1024);
        let blocked = WasmFeatures::THREADS
            | WasmFeatures::SHARED_EVERYTHING_THREADS
            | WasmFeatures::GC
            | WasmFeatures::STACK_SWITCHING;
        assert_eq!(engine.get_wasm_features() & blocked, WasmFeatures::empty());
        let component = wat::parse_str("(component)").expect("component text");
        assert!(
            wasmtime::component::Component::new(&engine, &component).is_err(),
            "the parser engine keeps the component model off"
        );
        let v1 = super::super::ComponentProvider::engine().expect("v1 engine");
        let v2 = super::super::ComponentProvider::v2_engine().expect("v2 engine");
        assert!(!Engine::same(&engine, &v1));
        assert!(!Engine::same(&engine, &v2));
    }

    #[test]
    fn the_parser_engine_uses_signal_traps() {
        let source = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/src/providers/component/dependency_run.rs"
        ))
        .expect("parser runner source");
        let production = source
            .split("#[cfg(test)]\nmod tests {")
            .next()
            .expect("test module");
        assert_eq!(production.matches("macos_use_mach_ports(false)").count(), 1);
        let set = production
            .find("macos_use_mach_ports(false)")
            .expect("setting");
        let built = production.find("Engine::new").expect("Engine::new");
        assert!(set < built, "the setting must precede Engine::new");
    }
}
