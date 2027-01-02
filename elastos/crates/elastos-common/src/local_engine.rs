//! Admission of a local GGUF engine against the host's room for it and its
//! memory pressure, checked right before the engine starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "code", rename_all = "snake_case")]
pub enum LocalLlamaFault {
    Failed,
    /// The engine could not be spawned or exited before it became ready.
    StartFailed,
    /// The owner still holds the previous generation for cleanup.
    StopUnconfirmed,
    /// Linux host policy refused the namespaces required for engine isolation.
    UserNamespacesRestricted {
        apparmor: bool,
    },
    Timeout,
    /// The host's room does not cover this model; nothing was started. The
    /// bytes of room the host had and the bytes the model needs.
    MemoryUnavailable {
        available: u64,
        required: u64,
    },
    /// Runtime could not observe the host's memory limits; nothing was started.
    MemoryObservationUnavailable,
    /// macOS reported critical memory pressure; nothing was started.
    MemoryPressureCritical,
    /// macOS reported critical memory pressure while the model loaded or
    /// generated. The caller stops the engine to release its memory.
    StoppedForMemoryPressure,
}

/// Runtime's broker carries admission refusals without losing the memory values.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct StartRefusal {
    pub refusal: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fault: Option<LocalLlamaFault>,
}
impl From<String> for StartRefusal {
    fn from(refusal: String) -> Self {
        Self {
            refusal,
            fault: None,
        }
    }
}
impl From<&str> for StartRefusal {
    fn from(refusal: &str) -> Self {
        refusal.to_string().into()
    }
}
impl From<LocalLlamaFault> for StartRefusal {
    fn from(fault: LocalLlamaFault) -> Self {
        Self {
            refusal: match fault {
                LocalLlamaFault::UserNamespacesRestricted { apparmor: true } =>
                    "engine start refused: AppArmor restricts unprivileged user namespaces; see docs/MODEL_PROVIDER.md",
                LocalLlamaFault::UserNamespacesRestricted { apparmor: false } =>
                    "engine start refused: Linux restricts unprivileged user namespaces; see docs/MODEL_PROVIDER.md",
                LocalLlamaFault::Timeout => "engine ensure refused: health timeout",
                _ => "engine admission refused",
            }
            .into(),
            fault: Some(fault),
        }
    }
}
impl std::fmt::Display for StartRefusal {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.write_str(&self.refusal)
    }
}

use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;

const MIB: u64 = 1024 * 1024;
const MAX_METADATA_BYTES: u64 = 64 * MIB;
// CPU launch bounds, including a virtual Mac.
pub const BATCH_SIZE: u64 = 128;
pub const UBATCH_SIZE: u64 = 128;
// Graphics uses this width for both the batch and the microbatch.
const GRAPHICS_BATCH_SIZE: u64 = 4 * UBATCH_SIZE;
const BASE_SCRATCH: u64 = 512 * MIB;
const MIN_HEADROOM: u64 = 1024 * MIB;

pub use crate::host_memory::{in_virtual_mac, HostMemory, MemoryPressure};

fn fits(host: HostMemory, required: u64) -> bool {
    required <= host.available && host.pressure != MemoryPressure::Critical
}

/// On a Mac, the graphics compiler can stall before the socket opens.
/// A slow machine gets the full interval after one retry, until a quick start.
#[derive(Default)]
pub struct Startup {
    silent: Option<std::time::Duration>,
    fallback: Option<std::time::Duration>,
    patient: bool,
}

impl Startup {
    pub fn begin(&mut self, limit: Option<std::time::Duration>, retry_with_copy: bool) {
        self.silent = limit.map(|time| time * 2 / 3);
        // Only a second silent start with kept code can trigger a fallback.
        // Reserve half the remaining time for starting without the copy.
        self.fallback = limit.filter(|_| retry_with_copy).map(|time| time / 2);
    }

    pub fn hung(&self, remaining: std::time::Duration) -> bool {
        self.fallback
            .is_some_and(|threshold| remaining <= threshold)
    }

    pub fn retry(&mut self, remaining: std::time::Duration, listening: bool) -> bool {
        let Some(threshold) = self.silent else {
            return false;
        };
        if listening {
            self.silent = None;
            self.fallback = None;
            self.patient &= remaining <= threshold;
        } else if !self.patient && remaining <= threshold && !remaining.is_zero() {
            self.patient = true;
            return true;
        }
        false
    }
}

/// The closed set of requests to release or retain a local model.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Release {
    reason: ReleaseReason,
}
#[derive(serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReleaseReason {
    Stop,
    Idle,
    Rest,
    Pressure,
    Shutdown,
    Switch,
    Fault,
}
pub fn release_reason(body: &[u8]) -> io::Result<ReleaseReason> {
    let release: Release = serde_json::from_slice(body)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid release reason"))?;
    Ok(release.reason)
}

/// Only the process hosting Home can confirm it is still open.
static HOME_OPEN: std::sync::OnceLock<fn(&Path) -> bool> = std::sync::OnceLock::new();

pub fn set_home_open_check(check: fn(&Path) -> bool) {
    let _ = HOME_OPEN.set(check);
}

fn room_for_idle_model(memory: Result<HostMemory, LocalLlamaFault>) -> bool {
    memory.is_ok_and(|host| {
        matches!(
            host.pressure,
            MemoryPressure::Normal | MemoryPressure::NotReported
        ) && host.available >= (host.total / 5).max(2 * MIN_HEADROOM)
    })
}

pub fn may_keep_model(home: &Path, memory: Result<HostMemory, LocalLlamaFault>) -> bool {
    HOME_OPEN.get().is_some_and(|open| open(home)) && room_for_idle_model(memory)
}

pub type HostMemoryReader = fn() -> Result<HostMemory, LocalLlamaFault>;
/// What Runtime asks this machine before it starts an engine. Tests answer for another one.
#[derive(Clone, Copy)]
pub struct EngineHost {
    pub memory: HostMemoryReader,
    pub virtual_mac: fn() -> bool,
    /// Where a Mac engine's compiled graphics code can be kept, `None` elsewhere.
    #[cfg(unix)]
    pub graphics: fn() -> Option<graphics::GraphicsHost>,
}
impl EngineHost {
    pub const THIS_MACHINE: Self = Self {
        memory: host_memory,
        virtual_mac: in_virtual_mac,
        #[cfg(unix)]
        graphics: graphics::this_mac,
    };
}

pub type MemoryPressureReader = fn() -> MemoryPressure;

#[derive(Debug, PartialEq, Eq)]
struct MemoryPlan {
    weights: u64,
    kv_cache: u64,
    scratch: u64,
    headroom: u64,
}

impl MemoryPlan {
    fn required(&self) -> Option<u64> {
        self.weights
            .checked_add(self.kv_cache)?
            .checked_add(self.scratch)?
            .checked_add(self.headroom)
    }
}

/// Refuses with `MemoryObservationUnavailable` when Runtime cannot read the host
/// limits, with `MemoryPressureCritical` when macOS reports critical pressure
/// (or none can be read), and with `MemoryUnavailable` unless the host's room
/// fits the model weights, its KV cache at `context`, compute scratch, and a
/// headroom of max(10% of RAM, 1 GiB) left for the rest of the device. That
/// refusal carries the room it saw and the need, so the person sees both (#98).
pub fn admit(
    model: &Path,
    context: u32,
    parallel: u32,
    read_host: HostMemoryReader,
) -> Result<(), LocalLlamaFault> {
    let host = read_host()?;
    let mut file = std::fs::File::open(model).map_err(|_| LocalLlamaFault::Failed)?;
    admit_opened(host, &mut file, context, parallel, 0)
}

/// Admit the held model inode, retaining the caller's ownership through launch.
pub fn admit_file(
    file: &mut std::fs::File,
    settings: &Settings,
    virtual_mac: bool,
    read_host: HostMemoryReader,
) -> Result<(), LocalLlamaFault> {
    admit_opened(
        read_host()?,
        file,
        settings.context_size,
        settings.parallel,
        settings.layers(virtual_mac),
    )
}

fn admit_opened(
    host: HostMemory,
    file: &mut std::fs::File,
    context: u32,
    parallel: u32,
    gpu_layers: u32,
) -> Result<(), LocalLlamaFault> {
    let weights = file.metadata().map_err(|_| LocalLlamaFault::Failed)?.len();
    file.seek(SeekFrom::Start(0))
        .map_err(|_| LocalLlamaFault::Failed)?;
    let plan = memory_plan(file, weights, context, parallel, host.total, gpu_layers)?;
    // A plan too large to add up never fits.
    let required = plan.required().unwrap_or(u64::MAX);
    if fits(host, required) {
        Ok(())
    } else if host.pressure == MemoryPressure::Critical {
        Err(LocalLlamaFault::MemoryPressureCritical)
    } else {
        Err(LocalLlamaFault::MemoryUnavailable {
            available: host.available,
            required,
        })
    }
}

fn memory_plan(
    reader: impl Read,
    weights: u64,
    context: u32,
    parallel: u32,
    total: u64,
    gpu_layers: u32,
) -> Result<MemoryPlan, LocalLlamaFault> {
    let fail = LocalLlamaFault::Failed;
    let Metadata {
        architecture,
        numbers,
        keys,
        vocabulary,
    } = metadata(reader).map_err(|_| fail)?;
    let number = |suffix: &str| {
        numbers
            .get(&format!("{architecture}.{suffix}"))
            .copied()
            .ok_or(fail)
    };
    let optional = |suffix: &str, default| {
        if keys.contains(&format!("{architecture}.{suffix}")) {
            number(suffix)
        } else {
            Ok(default)
        }
    };
    let layers = number("block_count")?;
    let embedding = number("embedding_length")?;
    let heads = number("attention.head_count")?;
    let kv_heads = optional("attention.head_count_kv", heads)?;
    let feed_forward = number("feed_forward_length")?;
    let vocabulary = vocabulary.ok_or(fail)?;
    if layers == 0
        || layers > 512
        || heads == 0
        || kv_heads == 0
        || kv_heads > heads
        || embedding == 0
        || embedding > 131_072
        || embedding % heads != 0
        || feed_forward == 0
        || feed_forward > 1_048_576
        || context == 0
        || parallel == 0
        || parallel > 64
    {
        return Err(fail);
    }
    let key = optional("attention.key_length", embedding / heads)?;
    let value = optional("attention.value_length", embedding / heads)?;
    if key == 0 || value == 0 || key > 131_072 || value > 131_072 {
        return Err(fail);
    }
    // f16 K/V cache over the total --ctx-size, padded per slot to 256 cells.
    let padded_context = u64::from(context)
        .div_ceil(u64::from(parallel))
        .div_ceil(256)
        .checked_mul(256)
        .and_then(|n| n.checked_mul(u64::from(parallel)))
        .ok_or(fail)?;
    let kv_cache = (key + value)
        .checked_mul(kv_heads)
        .and_then(|n| n.checked_mul(layers))
        .and_then(|n| n.checked_mul(padded_context))
        .and_then(|n| n.checked_mul(2))
        .ok_or(fail)?;
    // Attention and activations use the microbatch. Logits use the full batch.
    let (batch, ubatch) = batch_sizes(gpu_layers);
    // Weights are counted once, in `weights`: Metal and mmap share the pages.
    let attention = padded_context
        .checked_mul(ubatch)
        .and_then(|n| n.checked_mul(heads))
        .and_then(|n| n.checked_mul(4 * 4))
        .ok_or(fail)?;
    let logits = vocabulary
        .checked_mul(batch)
        .and_then(|n| n.checked_mul(4))
        .ok_or(fail)?;
    let activation = (heads * key.max(value))
        .max(embedding)
        .checked_add(feed_forward)
        .and_then(|n| n.checked_mul(ubatch))
        .and_then(|n| n.checked_mul(4 * 16))
        .ok_or(fail)?;
    let scratch = BASE_SCRATCH
        .checked_add(attention)
        .and_then(|n| n.checked_add(logits))
        .and_then(|n| n.checked_add(activation))
        .ok_or(fail)?;
    Ok(MemoryPlan {
        weights,
        kv_cache,
        scratch,
        headroom: (total / 10).max(MIN_HEADROOM),
    })
}

// GGUF v2/v3 metadata layout: https://github.com/ggml-org/ggml/blob/master/docs/gguf.md
// Only bounded metadata is read; tensor payloads stay on disk.
struct Metadata {
    architecture: String,
    numbers: BTreeMap<String, u64>,
    keys: BTreeSet<String>,
    vocabulary: Option<u64>,
}

fn read_u32(reader: &mut impl Read) -> std::io::Result<u32> {
    let mut bytes = [0; 4];
    reader.read_exact(&mut bytes)?;
    Ok(u32::from_le_bytes(bytes))
}

fn read_u64(reader: &mut impl Read) -> std::io::Result<u64> {
    let mut bytes = [0; 8];
    reader.read_exact(&mut bytes)?;
    Ok(u64::from_le_bytes(bytes))
}

fn invalid() -> std::io::Error {
    std::io::ErrorKind::InvalidData.into()
}

fn string(reader: &mut impl Read, max: u64) -> std::io::Result<String> {
    let len = read_u64(reader)?;
    if len > max {
        return Err(invalid());
    }
    let mut bytes = vec![0; len as usize];
    reader.read_exact(&mut bytes)?;
    String::from_utf8(bytes).map_err(|_| invalid())
}

fn skip(reader: &mut impl Read, bytes: u64) -> std::io::Result<()> {
    if bytes > MAX_METADATA_BYTES
        || std::io::copy(&mut reader.take(bytes), &mut std::io::sink())? != bytes
    {
        return Err(invalid());
    }
    Ok(())
}

fn skip_value(reader: &mut impl Read, kind: u32, in_array: bool) -> std::io::Result<()> {
    match kind {
        0 | 1 | 7 => skip(reader, 1),
        2 | 3 => skip(reader, 2),
        4..=6 => skip(reader, 4),
        10..=12 => skip(reader, 8),
        8 => {
            let len = read_u64(reader)?;
            skip(reader, len)
        }
        9 if !in_array => {
            let kind = read_u32(reader)?;
            let count = read_u64(reader)?;
            if count > 1_048_576 {
                return Err(invalid());
            }
            for _ in 0..count {
                skip_value(reader, kind, true)?;
            }
            Ok(())
        }
        _ => Err(invalid()),
    }
}

fn metadata(reader: impl Read) -> std::io::Result<Metadata> {
    let mut reader = std::io::BufReader::new(reader.take(MAX_METADATA_BYTES));
    let mut magic = [0; 4];
    reader.read_exact(&mut magic)?;
    if &magic != b"GGUF" || !matches!(read_u32(&mut reader)?, 2 | 3) {
        return Err(invalid());
    }
    let _tensors = read_u64(&mut reader)?;
    let count = read_u64(&mut reader)?;
    if count > 4096 {
        return Err(invalid());
    }
    let mut architecture = None;
    let mut numbers = BTreeMap::new();
    let mut keys = BTreeSet::new();
    let mut vocabulary = None;
    for _ in 0..count {
        let key = string(&mut reader, 512)?;
        if !keys.insert(key.clone()) {
            return Err(invalid());
        }
        let kind = read_u32(&mut reader)?;
        match (key.as_str(), kind) {
            ("general.architecture", 8) => architecture = Some(string(&mut reader, 64)?),
            ("general.architecture", _) => return Err(invalid()),
            ("tokenizer.ggml.tokens", 9) => {
                if read_u32(&mut reader)? != 8 {
                    return Err(invalid());
                }
                let count = read_u64(&mut reader)?;
                if count == 0 || count > 1_048_576 {
                    return Err(invalid());
                }
                for _ in 0..count {
                    skip_value(&mut reader, 8, true)?;
                }
                vocabulary = Some(count);
            }
            ("tokenizer.ggml.tokens", _) => return Err(invalid()),
            (_, 0) => {
                let mut value = [0; 1];
                reader.read_exact(&mut value)?;
                numbers.insert(key, u64::from(value[0]));
            }
            (_, 2) => {
                let mut value = [0; 2];
                reader.read_exact(&mut value)?;
                numbers.insert(key, u64::from(u16::from_le_bytes(value)));
            }
            (_, 4) => {
                numbers.insert(key, u64::from(read_u32(&mut reader)?));
            }
            (_, 10) => {
                numbers.insert(key, read_u64(&mut reader)?);
            }
            _ => skip_value(&mut reader, kind, false)?,
        }
    }
    Ok(Metadata {
        architecture: architecture.ok_or_else(invalid)?,
        numbers,
        keys,
        vocabulary,
    })
}

/// Provider process fixtures may inject a fixed reading in debug builds.
/// Runtime Get always calls the common observer directly.
pub fn host_memory() -> Result<HostMemory, LocalLlamaFault> {
    #[cfg(debug_assertions)]
    if let Some(bytes) = test_free_memory() {
        return Ok(HostMemory {
            total: bytes,
            available: bytes,
            pressure: MemoryPressure::NotReported,
        });
    }
    observed_memory(crate::host_memory::observe_host_memory(
        std::env::consts::OS,
    ))
}

/// The level a running local model watches; a fixed fixture reading reports none.
pub fn memory_pressure() -> MemoryPressure {
    #[cfg(debug_assertions)]
    if test_free_memory().is_some() {
        return MemoryPressure::NotReported;
    }
    crate::host_memory::observe_memory_pressure(std::env::consts::OS)
}

#[cfg(debug_assertions)]
fn test_free_memory() -> Option<u64> {
    std::env::var("ELASTOS_MODEL_PROVIDER_TEST_FREE_MEMORY")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
}

fn observed_memory(
    observation: std::io::Result<HostMemory>,
) -> Result<HostMemory, LocalLlamaFault> {
    observation.map_err(|_| LocalLlamaFault::MemoryObservationUnavailable)
}

/// Live input plus a repeated prefix. A zero prefix leaves the live count.
/// Overflow refuses instead of wrapping.
pub fn counted_input_tokens(live: u64, cached_prefix: u64) -> Option<u64> {
    live.checked_add(cached_prefix)
}

/// Ample fixed memory, so test engines never depend on the host's load.
#[cfg(test)]
pub fn test_host_memory() -> Result<HostMemory, LocalLlamaFault> {
    Ok(HostMemory {
        total: 8 * 1024 * MIB,
        available: 6 * 1024 * MIB,
        pressure: MemoryPressure::NotReported,
    })
}

/// No level, so test runs never stop on the host's pressure.
#[cfg(test)]
pub fn test_memory_pressure() -> MemoryPressure {
    MemoryPressure::NotReported
}

#[cfg(test)]
mod tests {
    use super::*;
    pub(crate) fn fake_gguf(
        layers: u32,
        embedding: u32,
        heads: u32,
        kv_heads: u32,
        feed_forward: u32,
        vocabulary: u64,
    ) -> Vec<u8> {
        fn string(out: &mut Vec<u8>, value: &str) {
            out.extend((value.len() as u64).to_le_bytes());
            out.extend(value.as_bytes());
        }
        let numbers = [
            ("llama.block_count", layers),
            ("llama.embedding_length", embedding),
            ("llama.attention.head_count", heads),
            ("llama.attention.head_count_kv", kv_heads),
            ("llama.feed_forward_length", feed_forward),
        ];
        let mut out = b"GGUF".to_vec();
        out.extend(3_u32.to_le_bytes());
        out.extend(0_u64.to_le_bytes());
        out.extend((numbers.len() as u64 + 2).to_le_bytes());
        string(&mut out, "general.architecture");
        out.extend(8_u32.to_le_bytes());
        string(&mut out, "llama");
        for (key, value) in numbers {
            string(&mut out, key);
            out.extend(4_u32.to_le_bytes());
            out.extend(value.to_le_bytes());
        }
        string(&mut out, "tokenizer.ggml.tokens");
        out.extend(9_u32.to_le_bytes());
        out.extend(8_u32.to_le_bytes());
        out.extend(vocabulary.to_le_bytes());
        for _ in 0..vocabulary {
            string(&mut out, "t");
        }
        out
    }

    const GIB: u64 = 1024 * MIB;

    #[test]
    fn r42_engine_threads_clamp_to_host_parallelism() {
        let available = std::thread::available_parallelism()
            .map(|n| n.get() as u32)
            .unwrap_or(1);
        for (threads, batch_threads, expected) in [
            (
                available.saturating_add(4),
                available.saturating_add(8),
                available,
            ),
            (1, 1, 1),
        ] {
            let settings = Settings {
                context_size: 256,
                parallel: 1,
                threads,
                batch_threads,
                gpu_layers: 0,
                health_timeout_ms: 200,
                shutdown_timeout_ms: 1000,
                enable_thinking: false,
            };
            let args =
                settings.arguments(Path::new("model.gguf"), Path::new("engine.sock"), "alias");
            for flag in ["--threads", "--threads-batch"] {
                let value = args.windows(2).find(|pair| pair[0] == flag).unwrap();
                assert_eq!(value[1], std::ffi::OsString::from(expected.to_string()));
            }
        }
    }

    fn mac_settings() -> Settings {
        Settings {
            context_size: 4096,
            parallel: 1,
            threads: 1,
            batch_threads: 1,
            gpu_layers: 99,
            health_timeout_ms: 1000,
            shutdown_timeout_ms: 1000,
            enable_thinking: false,
        }
    }

    #[test]
    fn a_virtual_mac_runs_the_engine_on_its_processor() {
        let settings = mac_settings();
        let (weight, socket) = (Path::new("model.gguf"), Path::new("engine.sock"));
        let real = settings.launch_arguments(false, weight, socket, "alias");
        assert_eq!(real, settings.arguments(weight, socket, "alias"));
        let mut expected = real.clone();
        for (flag, gpu, cpu) in [
            ("--gpu-layers", "99", "0"),
            ("--batch-size", "512", "128"),
            ("--ubatch-size", "512", "128"),
        ] {
            let at = real.iter().position(|arg| arg == flag).unwrap() + 1;
            assert_eq!(real[at], gpu);
            expected[at] = cpu.into();
        }
        assert!(real
            .windows(2)
            .any(|args| args[0] == "--fit" && args[1] == "off"));
        expected.extend(["--device".into(), "none".into()]);
        assert_eq!(
            settings.launch_arguments(true, weight, socket, "alias"),
            expected
        );
    }

    #[test]
    fn this_machine_is_asked_itself() {
        let host = EngineHost::THIS_MACHINE;
        assert!(std::ptr::fn_addr_eq(
            host.memory,
            host_memory as HostMemoryReader
        ));
        assert!(std::ptr::fn_addr_eq(
            host.virtual_mac,
            in_virtual_mac as fn() -> bool
        ));
        #[cfg(unix)]
        assert!(std::ptr::fn_addr_eq(
            host.graphics,
            graphics::this_mac as fn() -> Option<graphics::GraphicsHost>
        ));
    }

    #[test]
    fn r42_health_timeout_refusal_names_the_cause() {
        let refusal = StartRefusal::from(LocalLlamaFault::Timeout);
        assert_eq!(refusal.fault, Some(LocalLlamaFault::Timeout));
        assert_eq!(refusal.refusal, "engine ensure refused: health timeout");
    }

    #[test]
    fn admission_counts_a_repeated_prefix() {
        assert_eq!(counted_input_tokens(100, 0), Some(100));
        assert_eq!(counted_input_tokens(100, 24), Some(124));
        assert_eq!(counted_input_tokens(u64::MAX, 1), None);
    }

    #[test]
    fn unavailable_memory_refuses_before_opening_model_with_typed_cause() {
        fn unavailable() -> Result<HostMemory, LocalLlamaFault> {
            observed_memory(Err(std::io::ErrorKind::PermissionDenied.into()))
        }
        for kind in [
            std::io::ErrorKind::PermissionDenied,
            std::io::ErrorKind::NotFound,
            std::io::ErrorKind::InvalidData,
            std::io::ErrorKind::Unsupported,
        ] {
            assert_eq!(
                observed_memory(Err(kind.into())),
                Err(LocalLlamaFault::MemoryObservationUnavailable)
            );
        }
        assert_eq!(
            admit(
                Path::new("memory-refused-unopened-model.gguf"),
                4096,
                1,
                unavailable
            ),
            Err(LocalLlamaFault::MemoryObservationUnavailable)
        );
    }

    #[test]
    fn admit_file_rewinds_and_retains_unlinked_model() {
        fn room() -> Result<HostMemory, LocalLlamaFault> {
            Ok(HostMemory {
                total: 16 * GIB,
                available: 16 * GIB,
                pressure: MemoryPressure::NotReported,
            })
        }
        fn unavailable() -> Result<HostMemory, LocalLlamaFault> {
            Err(LocalLlamaFault::MemoryObservationUnavailable)
        }
        let temporary = tempfile::tempdir().unwrap();
        let model = temporary.path().join("weights.gguf");
        let bytes = fake_gguf(28, 1536, 12, 2, 8960, 1000);
        std::fs::write(&model, &bytes).unwrap();
        let mut file = std::fs::File::open(&model).unwrap();
        let mut read = Vec::new();
        file.read_to_end(&mut read).unwrap();
        assert_eq!(read, bytes);
        std::fs::remove_file(&model).unwrap();
        std::fs::write(&model, b"invalid replacement").unwrap();
        assert_eq!(
            admit_file(&mut file, &mac_settings(), false, unavailable),
            Err(LocalLlamaFault::MemoryObservationUnavailable)
        );
        assert_eq!(file.stream_position().unwrap(), bytes.len() as u64);
        assert_eq!(admit_file(&mut file, &mac_settings(), false, room), Ok(()));
        file.rewind().unwrap();
        read.clear();
        file.read_to_end(&mut read).unwrap();
        assert_eq!(read, bytes);
        assert_eq!(admit(&model, 4096, 1, room), Err(LocalLlamaFault::Failed));
    }

    #[test]
    fn plan_counts_weights_once_plus_kv_scratch_and_headroom() {
        // Qwen2.5-1.5B-Instruct geometry: 28 layers, 1536 wide, 12/2 heads.
        let gguf = fake_gguf(28, 1536, 12, 2, 8960, 1000);
        let weights = 1_117_320_736;
        let plan = memory_plan(gguf.as_slice(), weights, 4096, 1, 16 * GIB, 0).unwrap();
        assert_eq!(plan.weights, weights);
        assert_eq!(plan.kv_cache, 112 * MIB);
        assert!(plan.scratch >= BASE_SCRATCH && plan.scratch < weights);
        assert_eq!(plan.headroom, 16 * GIB / 10);
        // Small RAM still keeps the 1 GiB floor.
        let small = memory_plan(gguf.as_slice(), weights, 4096, 1, 4 * GIB, 0).unwrap();
        assert_eq!(small.headroom, GIB);
        // A longer context needs more.
        let long = memory_plan(gguf.as_slice(), weights, 8192, 1, 16 * GIB, 0).unwrap();
        assert_eq!(long.kv_cache, 2 * plan.kv_cache);
        assert!(long.required() > plan.required());
    }

    #[test]
    fn plan_covers_graphics_batches_without_fused_attention() {
        for (layers, width, heads, feed, vocab) in [
            (28, 1536, 12, 8960, 151_936_u64),
            (32, 4096, 32, 12_288, 248_320),
            (30, 576, 9, 1536, 49_152),
        ] {
            let gguf = fake_gguf(layers, width, heads, heads, feed, vocab);
            let plan = memory_plan(gguf.as_slice(), GIB, 4096, 1, 16 * GIB, 99).unwrap();
            // Keep the same margin per token for both kinds of engine.
            let scores = 4 * u64::from(4096 * heads);
            let activations = 16 * u64::from(width + feed);
            assert_eq!(
                plan.scratch - BASE_SCRATCH,
                512 * 4 * (scores + activations + vocab)
            );
        }
    }

    #[test]
    fn admission_uses_the_batch_launched_on_this_mac() {
        fn room() -> Result<HostMemory, LocalLlamaFault> {
            Ok(HostMemory {
                total: 16 * GIB,
                available: 5 * GIB,
                pressure: MemoryPressure::Normal,
            })
        }
        let bytes = fake_gguf(32, 4096, 32, 32, 12_288, 248_320);
        let mut file = tempfile::tempfile().unwrap();
        std::io::Write::write_all(&mut file, &bytes).unwrap();
        let settings = mac_settings();
        assert_eq!(admit_file(&mut file, &settings, true, room), Ok(()));
        assert!(matches!(admit_file(&mut file, &settings, false, room),
            Err(LocalLlamaFault::MemoryUnavailable { available, required }) if available == 5 * GIB && required > available));
    }

    #[test]
    fn only_a_second_silent_copy_can_trigger_fallback() {
        use std::time::Duration;
        let seconds = Duration::from_secs;
        let mut startup = Startup::default();
        startup.begin(Some(seconds(9)), false);
        assert!(startup.retry(seconds(6), false));
        assert!(!startup.hung(seconds(6)));
        startup.begin(Some(seconds(6)), true);
        assert!(!startup.hung(seconds(4)));
        assert!(startup.hung(seconds(3)));
        assert!(!startup.retry(seconds(3), true));
        assert!(!startup.hung(seconds(1)));
        // A quick start re-enables the normal retry. An engine without
        // graphics must still get its full interval.
        startup.begin(Some(seconds(9)), false);
        assert!(!startup.retry(seconds(8), true));
        startup.begin(None, false);
        assert!(!startup.retry(seconds(1), false));
        assert!(!startup.hung(seconds(1)));
    }

    #[test]
    fn only_one_silent_start_is_retried_until_a_fast_connection() {
        use std::time::Duration;
        let mut startup = Startup::default();
        let probe = |startup: &mut Startup, seconds, listening| {
            startup.retry(Duration::from_secs(seconds), listening)
        };
        startup.begin(Some(Duration::from_secs(9)), false);
        assert!(!probe(&mut startup, 7, false));
        assert!(probe(&mut startup, 6, false));
        startup.begin(Some(Duration::from_secs(9)), false);
        assert!(!probe(&mut startup, 5, false));
        assert!(!probe(&mut startup, 4, true));
        startup.begin(Some(Duration::from_secs(9)), false);
        assert!(!probe(&mut startup, 5, false));
        startup.begin(Some(Duration::from_secs(9)), false);
        assert!(!probe(&mut startup, 8, true));
        // A server still loading its weights once it listened gets all its time.
        assert!(!probe(&mut startup, 4, false));
        startup.begin(Some(Duration::from_secs(9)), false);
        assert!(probe(&mut startup, 5, false));
    }

    #[test]
    fn keeping_an_idle_model_requires_memory_to_spare() {
        for total in [8 * GIB, 16 * GIB] {
            let minimum = (total / 5).max(2 * GIB);
            let mut memory = HostMemory {
                total,
                available: minimum,
                pressure: MemoryPressure::Normal,
            };
            assert!(room_for_idle_model(Ok(memory)));
            memory.available -= 1;
            assert!(!room_for_idle_model(Ok(memory)));
            memory.available = total;
            for pressure in [MemoryPressure::Warning, MemoryPressure::Critical] {
                memory.pressure = pressure;
                assert!(!room_for_idle_model(Ok(memory)));
            }
        }
        assert!(!room_for_idle_model(Err(
            LocalLlamaFault::MemoryObservationUnavailable
        )));
    }

    #[test]
    fn signed_minimum_still_requires_the_full_execution_memory_plan() {
        fn one_gib() -> Result<HostMemory, LocalLlamaFault> {
            Ok(HostMemory {
                total: GIB,
                available: GIB,
                pressure: MemoryPressure::NotReported,
            })
        }
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path();
        std::fs::create_dir_all(root).unwrap();
        let model = root.join("weights.gguf");
        std::fs::write(&model, fake_gguf(28, 1536, 12, 2, 8960, 1000)).unwrap();
        assert_eq!(
            crate::host_memory::model_memory_fit(512, Some(one_gib().unwrap())),
            crate::host_memory::ModelMemoryFit::Fits
        );
        assert!(matches!(
            admit(&model, 4096, 1, one_gib),
            Err(LocalLlamaFault::MemoryUnavailable { available, required })
                if available == GIB && required > GIB
        ));
    }

    #[test]
    fn malformed_metadata_is_not_admitted() {
        for gguf in [
            fake_gguf(0, 1536, 12, 2, 8960, 10),
            fake_gguf(28, 1536, 12, 13, 8960, 10),
            fake_gguf(28, 1537, 12, 2, 8960, 10),
            b"GGUF".to_vec(),
            b"healthy".to_vec(),
        ] {
            assert_eq!(
                memory_plan(gguf.as_slice(), MIB, 4096, 1, 16 * GIB, 0),
                Err(LocalLlamaFault::Failed)
            );
        }
    }

    #[test]
    fn admission_needs_room_and_no_critical_pressure() {
        use MemoryPressure::{Critical, Normal, NotReported, Warning};
        let host = |available, total, pressure| HostMemory {
            total,
            available,
            pressure,
        };
        // A need equal to the room fits at every level but critical.
        for pressure in [NotReported, Normal, Warning] {
            assert!(fits(host(4 * GIB, 24 * GIB, pressure), 4 * GIB));
            assert!(!fits(host(4 * GIB, 24 * GIB, pressure), 4 * GIB + 1));
        }
        // Busy 24 GiB Mac (19 Oct): ordinary warning pressure, 10,307,928,064 B
        // beside wired and compressed memory; Qwen2.5 1.5B needs 4399 MiB.
        assert!(fits(host(10_307_928_064, 24 * GIB, Warning), 4399 * MIB));
        // Critical pressure refuses even with room, even a 0-byte need.
        assert!(!fits(host(10_307_928_064, 24 * GIB, Critical), 4399 * MIB));
        assert!(!fits(host(24 * GIB, 24 * GIB, Critical), 0));
        // Normal pressure no longer admits past the room (the 40%-of-RAM rule).
        assert!(!fits(host(3 * GIB, 24 * GIB, Normal), 4_613_050_297));
        assert!(!fits(host(GIB, 8 * GIB, Normal), 3_040_000_000));
        // Linux reports no level, so room alone decides, as before: a need
        // under 40% of RAM but over the room was never admitted there.
        assert!(fits(host(3 * GIB, 8 * GIB, NotReported), 3 * GIB));
        assert!(!fits(host(GIB, 8 * GIB, NotReported), 3_040_000_000));
    }

    #[test]
    fn critical_pressure_refusal_names_pressure_not_room() {
        fn host(available: u64, pressure: MemoryPressure) -> Result<HostMemory, LocalLlamaFault> {
            Ok(HostMemory {
                total: 24 * GIB,
                available,
                pressure,
            })
        }
        fn critical_with_room() -> Result<HostMemory, LocalLlamaFault> {
            host(24 * GIB, MemoryPressure::Critical)
        }
        fn critical_without_room() -> Result<HostMemory, LocalLlamaFault> {
            host(GIB, MemoryPressure::Critical)
        }
        fn warning_with_room() -> Result<HostMemory, LocalLlamaFault> {
            host(10_307_928_064, MemoryPressure::Warning)
        }
        fn warning_without_room() -> Result<HostMemory, LocalLlamaFault> {
            host(GIB, MemoryPressure::Warning)
        }
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path();
        std::fs::create_dir_all(root).unwrap();
        let model = root.join("weights.gguf");
        std::fs::write(&model, fake_gguf(28, 1536, 12, 2, 8960, 1000)).unwrap();
        for read in [critical_with_room, critical_without_room] {
            assert_eq!(
                admit(&model, 4096, 1, read),
                Err(LocalLlamaFault::MemoryPressureCritical)
            );
        }
        assert_eq!(admit(&model, 4096, 1, warning_with_room), Ok(()));
        assert!(matches!(
            admit(&model, 4096, 1, warning_without_room),
            Err(LocalLlamaFault::MemoryUnavailable { available, required })
                if available == GIB && required > GIB
        ));
    }
}

/// The trusted supervisor owns engine arguments; requests select only an offer.
#[derive(Clone, Debug, serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    pub context_size: u32,
    pub parallel: u32,
    pub threads: u32,
    pub batch_threads: u32,
    pub gpu_layers: u32,
    pub health_timeout_ms: u64,
    pub shutdown_timeout_ms: u64,
    pub enable_thinking: bool,
}

fn batch_sizes(gpu_layers: u32) -> (u64, u64) {
    if gpu_layers == 0 {
        (BATCH_SIZE, UBATCH_SIZE)
    } else {
        (GRAPHICS_BATCH_SIZE, GRAPHICS_BATCH_SIZE)
    }
}

impl Settings {
    fn layers(&self, virtual_mac: bool) -> u32 {
        if virtual_mac {
            0
        } else {
            self.gpu_layers
        }
    }

    pub fn validate(&self) -> Result<(), String> {
        if !(1..=32768).contains(&self.context_size)
            || !(1..=64).contains(&self.parallel)
            || !(1..=512).contains(&self.threads)
            || !(1..=512).contains(&self.batch_threads)
            || self.gpu_layers > 4096
            || !(1..=120000).contains(&self.health_timeout_ms)
            || !(1..=30000).contains(&self.shutdown_timeout_ms)
        {
            return Err("engine start refused: invalid settings".into());
        }
        Ok(())
    }

    /// What Runtime starts the engine with; `virtual_mac` is `host_memory::in_virtual_mac`.
    /// On GitHub's virtual Mac the graphics device gave a 135M model only a few tokens
    /// a second, so a long answer met the run's time limit. A virtual Mac uses the
    /// processor instead. Zero layers alone would still offer prompt batches to the
    /// graphics device, so no device is named either.
    pub fn launch_arguments(
        &self,
        virtual_mac: bool,
        weight: &Path,
        socket: &Path,
        alias: &str,
    ) -> Vec<std::ffi::OsString> {
        let gpu_layers = self.layers(virtual_mac);
        let available = std::thread::available_parallelism()
            .map(|n| n.get() as u32)
            .unwrap_or(1);
        let (batch, ubatch) = batch_sizes(gpu_layers);
        let mut arguments = vec![
            "-m".into(),
            weight.into(),
            "--host".into(),
            socket.into(),
            "--ctx-size".into(),
            self.context_size.to_string().into(),
            "--no-context-shift".into(),
            "--parallel".into(),
            self.parallel.to_string().into(),
            "--batch-size".into(),
            batch.to_string().into(),
            "--ubatch-size".into(),
            ubatch.to_string().into(),
            // Admission covers the live context only, without cached prompts.
            "--cache-ram".into(),
            "0".into(),
            "--threads".into(),
            self.threads.min(available).to_string().into(),
            "--threads-batch".into(),
            self.batch_threads.min(available).to_string().into(),
            "--gpu-layers".into(),
            gpu_layers.to_string().into(),
            // Runtime has already checked the model, context size and layer count.
            "--fit".into(),
            "off".into(),
            "--alias".into(),
            alias.into(),
        ];
        if virtual_mac {
            arguments.extend(["--device".into(), "none".into()]);
        }
        arguments
    }

    pub fn arguments(&self, weight: &Path, socket: &Path, alias: &str) -> Vec<std::ffi::OsString> {
        self.launch_arguments(false, weight, socket, alias)
    }
}

/// The checked launch arguments in the form used by the local process.
#[cfg(unix)]
pub fn engine_args(
    offer: &Offer,
    socket: &Path,
    virtual_mac: bool,
) -> Result<Vec<std::ffi::CString>, String> {
    use std::os::unix::ffi::OsStrExt;
    offer
        .settings
        .launch_arguments(virtual_mac, &offer.weight.path, socket, &offer.alias)
        .iter()
        .map(|arg| {
            std::ffi::CString::new(arg.as_bytes())
                .map_err(|_| "engine start refused: invalid argv".to_string())
        })
        .collect()
}

#[cfg(unix)]
mod admission;
#[cfg(unix)]
pub mod graphics;
pub mod processor;
#[cfg(all(unix, feature = "test-hooks"))]
pub use admission::test_hooks::{install_admission_hash_chunk_hook, AdmissionHashChunkHook};
#[cfg(unix)]
pub use admission::{ready_response, Artifact, Offer};

#[cfg(test)]
mod r24_buffer_tests {
    use super::*;
    #[test]
    fn r24_metadata_buffers_small_fields() {
        struct Count<'a> {
            bytes: &'a [u8],
            calls: usize,
        }
        impl Read for Count<'_> {
            fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
                self.calls += 1;
                self.bytes.read(out)
            }
        }
        let mut data = b"GGUF".to_vec();
        data.extend(3u32.to_le_bytes());
        data.extend(0u64.to_le_bytes());
        data.extend(0u64.to_le_bytes());
        let mut reader = Count {
            bytes: &data,
            calls: 0,
        };
        let _ = metadata(&mut reader);
        assert_eq!(
            reader.calls, 1,
            "metadata fields should share one buffered read"
        );
    }
}
