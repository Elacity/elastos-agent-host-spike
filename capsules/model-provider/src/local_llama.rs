use crate::config::LocalLlamaSettings;
pub(crate) use elastos_common::local_engine::LocalLlamaFault;
use std::{
    collections::BTreeMap,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::{
    sync::{watch, Mutex, OwnedSemaphorePermit, RwLock, Semaphore},
    time::sleep,
};
const IDLE_RELEASE_DELAY: Duration = Duration::from_secs(60);
const PRESSURE_CHECK_INTERVAL: Duration = Duration::from_secs(1);
pub(crate) enum LocalTimingStage {
    EngineReady,
    EngineTimeout,
    EngineFailed,
    RunStarted,
    InputTokensStarted,
    InputTokensCompleted,
    GenerationStarted,
    FirstDelta,
    StreamCompleted,
    GenerationCompleted,
    TerminalApplied,
    RunTimeout,
    RunFailed,
}

pub(crate) struct LocalTiming(Instant);

impl LocalTiming {
    fn enabled() -> bool {
        std::env::var_os("ELASTOS_MODEL_TIMING_DIAGNOSTICS").as_deref()
            == Some(std::ffi::OsStr::new("1"))
    }

    pub(crate) fn acknowledgement(&self, terminal: bool, outcome: &str, started: Instant) {
        if Self::enabled() {
            let kind = if terminal { "terminal" } else { "delta" };
            let duration_ms = started.elapsed().as_millis();
            let elapsed_ms = self.0.elapsed().as_millis();
            eprintln!(
                "[model-provider] local acknowledgement kind={kind} outcome={outcome} elapsed_ms={elapsed_ms} duration_ms={duration_ms}"
            );
        }
    }

    pub(crate) fn start() -> Self {
        Self(Instant::now())
    }

    pub(crate) fn record(&self, stage: LocalTimingStage) {
        if !Self::enabled() {
            return;
        }
        let name = match stage {
            LocalTimingStage::EngineReady => "engine_ready",
            LocalTimingStage::EngineTimeout => "engine_timeout",
            LocalTimingStage::EngineFailed => "engine_failed",
            LocalTimingStage::RunStarted => "run_started",
            LocalTimingStage::InputTokensStarted => "input_tokens_started",
            LocalTimingStage::InputTokensCompleted => "input_tokens_completed",
            LocalTimingStage::GenerationStarted => "generation_started",
            LocalTimingStage::FirstDelta => "first_delta",
            LocalTimingStage::StreamCompleted => "stream_completed",
            LocalTimingStage::GenerationCompleted => "generation_completed",
            LocalTimingStage::TerminalApplied => "terminal_applied",
            LocalTimingStage::RunTimeout => "run_timeout",
            LocalTimingStage::RunFailed => "run_failed",
        };
        eprintln!(
            "[model-provider] local timing stage={name} elapsed_ms={}",
            self.0.elapsed().as_millis()
        );
    }
}

const REST_CHECK: Duration = Duration::from_secs(5);
const MAX_REST: Duration = Duration::from_secs(600);

#[derive(Default)]
struct Reading {
    run_id: String,
    last: Option<tokio::time::Instant>,
    until: Option<tokio::time::Instant>,
    resting: bool,
}

impl Reading {
    fn active(&self) -> bool {
        let now = tokio::time::Instant::now();
        self.last
            .is_some_and(|at| now - at < Duration::from_secs(35))
            && self.until.is_some_and(|until| now < until)
    }
}

/// Local engines, at most one running at a time. Runs are serialized. A
/// visible answer may keep its engine ready past the usual idle release.
#[derive(Clone)]
pub(crate) struct LocalLlamaEngines {
    engines: Arc<Mutex<BTreeMap<String, String>>>,
    runtime_sockets: Arc<RwLock<BTreeMap<String, String>>>,
    runtime_aliases: Arc<RwLock<BTreeMap<String, String>>>,
    pub(crate) execution: Arc<Semaphore>,
    exit_fault: Arc<std::sync::Mutex<Option<LocalLlamaFault>>>,
    idle_release: Arc<std::sync::Mutex<Option<tokio::task::JoinHandle<()>>>>,
    reading: Arc<std::sync::Mutex<Reading>>,
    idle_delay: Duration,
    read_memory_pressure: crate::local_memory::MemoryPressureReader,
    pressure_interval: Duration,
}
impl Default for LocalLlamaEngines {
    fn default() -> Self {
        Self::with_runtime_sockets(BTreeMap::new(), BTreeMap::new())
    }
}
/// Held for the whole of one local run. Dropping it arms the idle release.
pub(crate) struct LocalRun {
    engines: LocalLlamaEngines,
    pressure: PressureWatch,
    _permit: OwnedSemaphorePermit,
}

impl LocalRun {
    pub(crate) async fn exit_fault(&self) -> Option<LocalLlamaFault> {
        // Release owns this lock before publishing its cause and ending I/O.
        // Wait for that owner before classifying a concurrent engine exit.
        let _engines = self.engines.engines.lock().await;
        *self
            .engines
            .exit_fault
            .lock()
            .unwrap_or_else(|p| p.into_inner())
    }

    /// The run's pressure watch, for its loading and generating waits.
    pub(crate) fn pressure(&mut self) -> &mut PressureWatch {
        &mut self.pressure
    }
}

impl Drop for LocalRun {
    fn drop(&mut self) {
        self.engines.schedule_idle_release();
    }
}

/// Checks the host's memory pressure for one local run: at its first wait,
/// then about once per interval. The run owns it and no task runs it, so no
/// check outlives the run.
pub(crate) struct PressureWatch {
    /// None once the platform has shown it reports no level.
    read: Option<crate::local_memory::MemoryPressureReader>,
    ticks: tokio::time::Interval,
    due: bool,
}

impl PressureWatch {
    fn new(read: crate::local_memory::MemoryPressureReader, interval: Duration) -> Self {
        let mut ticks = tokio::time::interval_at(tokio::time::Instant::now() + interval, interval);
        ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        Self {
            read: Some(read),
            ticks,
            due: true,
        }
    }

    /// Resolves once the host reports critical pressure, never where the
    /// platform reports no level. Cancel-safe: the only await is the tick, and
    /// a select that drops it and calls it again keeps the interval.
    pub(crate) async fn critical(&mut self) {
        use crate::local_memory::MemoryPressure;
        while let Some(read) = self.read {
            if std::mem::take(&mut self.due) {
                match read() {
                    MemoryPressure::Critical => {
                        self.due = true;
                        return;
                    }
                    MemoryPressure::NotReported => {
                        self.read = None;
                        continue;
                    }
                    MemoryPressure::Normal | MemoryPressure::Warning => {}
                }
            }
            self.ticks.tick().await;
            self.due = true;
        }
        std::future::pending::<()>().await
    }
}

/// Pending forever without a watch, so callers outside a run never stop on it.
pub(crate) async fn critical_pressure(watch: Option<&mut PressureWatch>) {
    match watch {
        Some(watch) => watch.critical().await,
        None => std::future::pending::<()>().await,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LocalLlamaEndpoint {
    pub api_url: String,
    pub unix_socket: Option<String>,
    pub model: String,
    pub enable_thinking: bool,
}

impl LocalLlamaEngines {
    pub(crate) fn with_runtime_sockets(
        sockets: BTreeMap<String, String>,
        aliases: BTreeMap<String, String>,
    ) -> Self {
        Self {
            engines: Arc::new(Mutex::new(BTreeMap::new())),
            runtime_sockets: Arc::new(RwLock::new(sockets)),
            runtime_aliases: Arc::new(RwLock::new(aliases)),
            execution: Arc::new(Semaphore::new(1)),
            exit_fault: Arc::new(std::sync::Mutex::new(None)),
            idle_release: Arc::new(std::sync::Mutex::new(None)),
            reading: Arc::default(),
            idle_delay: IDLE_RELEASE_DELAY,
            read_memory_pressure: crate::local_memory::memory_pressure,
            pressure_interval: PRESSURE_CHECK_INTERVAL,
        }
    }
    #[cfg(test)]
    pub(crate) fn with_memory_pressure(
        mut self,
        read: crate::local_memory::MemoryPressureReader,
        interval: Duration,
    ) -> Self {
        self.read_memory_pressure = read;
        self.pressure_interval = interval;
        self
    }
    pub(crate) async fn update_runtime_sockets(
        &self,
        sockets: BTreeMap<String, String>,
        aliases: BTreeMap<String, String>,
    ) {
        *self.runtime_sockets.write().await = sockets;
        *self.runtime_aliases.write().await = aliases;
    }
    pub(crate) async fn begin_turn(&self, permit: OwnedSemaphorePermit) -> LocalRun {
        self.cancel_idle_release();
        {
            let _engines = self.engines.lock().await;
            *self.exit_fault.lock().unwrap_or_else(|p| p.into_inner()) = None;
        }
        LocalRun {
            engines: self.clone(),
            pressure: PressureWatch::new(self.read_memory_pressure, self.pressure_interval),
            _permit: permit,
        }
    }
    fn cancel_idle_release(&self) {
        if let Some(task) = self
            .idle_release
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take()
        {
            task.abort();
        }
    }
    pub(crate) fn start_answer(&self, run_id: &str) {
        *self.reading.lock().unwrap_or_else(|p| p.into_inner()) = Reading {
            run_id: run_id.into(),
            ..Reading::default()
        };
    }

    pub(crate) fn looked_at(&self, view: &serde_json::Value) {
        let data = &view["data"];
        let mut reading = self.reading.lock().unwrap_or_else(|p| p.into_inner());
        if data["terminal"]["status"] == "completed" && data["run_id"] == reading.run_id {
            let now = tokio::time::Instant::now();
            reading.last = Some(now);
            reading.until.get_or_insert(now + MAX_REST);
        }
    }

    pub(crate) async fn end_rest_for_new_model(&self, sockets: &serde_json::Value) {
        let known = self.runtime_sockets.read().await;
        if !sockets
            .as_object()
            .is_some_and(|map| map.keys().any(|id| !known.contains_key(id)))
        {
            return;
        }
        drop(known);
        // The coordinator has no workers and serializes this refresh with new runs.
        // Leave the idle task alive until the broker confirms the stop.
        let mut engines = self.engines.lock().await;
        {
            let mut reading = self.reading.lock().unwrap_or_else(|p| p.into_inner());
            if !reading.resting {
                return;
            }
            reading.until = None;
            reading.run_id.clear();
        }
        let ids: Vec<_> = engines.keys().cloned().collect();
        for id in ids {
            // An unconfirmed stop stays owned and the idle task retries it.
            let _ = release(&mut engines, &id, "switch").await;
        }
    }

    fn schedule_idle_release(&self) {
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let mut task = self.idle_release.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(task) = task.take() {
            task.abort();
        }
        let engines = self.engines.clone();
        let execution = self.execution.clone();
        let delay = self.idle_delay;
        let reading = self.reading.clone();
        reading.lock().unwrap_or_else(|p| p.into_inner()).until =
            Some(tokio::time::Instant::now() + MAX_REST);
        *task = Some(runtime.spawn(async move {
            sleep(delay).await;
            loop {
                {
                    // Keep the turn until Runtime replies. The next question queues
                    // behind the release, then cancels this timer when it starts.
                    let Ok(_permit) = execution.try_acquire() else {
                        return;
                    };
                    let mut engines = engines.lock().await;
                    let read = reading.lock().unwrap_or_else(|p| p.into_inner()).active();
                    let reason = if read { "rest" } else { "idle" };
                    let ids: Vec<_> = engines.keys().cloned().collect();
                    for id in ids {
                        let _ = release(&mut engines, &id, reason).await;
                    }
                    if engines.is_empty() {
                        return;
                    }
                    reading.lock().unwrap_or_else(|p| p.into_inner()).resting = true;
                }
                sleep(REST_CHECK).await;
            }
        }));
    }
    pub(crate) async fn retains_artifacts(&self) -> bool {
        !self.engines.lock().await.is_empty()
    }
    pub(crate) async fn endpoint_with_timeout(
        &self,
        offer: &str,
        settings: &LocalLlamaSettings,
        timeout: Duration,
        cancel: Option<&mut watch::Receiver<bool>>,
        pressure: Option<&mut PressureWatch>,
    ) -> Result<LocalLlamaEndpoint, LocalLlamaFault> {
        let socket = self
            .runtime_sockets
            .read()
            .await
            .get(offer)
            .cloned()
            .ok_or(LocalLlamaFault::StartFailed)?;
        let alias = self
            .runtime_aliases
            .read()
            .await
            .get(offer)
            .cloned()
            .ok_or(LocalLlamaFault::StartFailed)?;
        // Ownership remains recorded if cancellation drops the HTTP connection.
        let mut engines = self.engines.lock().await;
        let ids: Vec<_> = engines.keys().filter(|id| *id != offer).cloned().collect();
        for id in ids {
            release(&mut engines, &id, "switch")
                .await
                .map_err(|_| LocalLlamaFault::StopUnconfirmed)?;
        }
        engines.insert(offer.into(), socket.clone());
        drop(engines);
        let client = client(&socket)?;
        let ensure = async {
            let request = client.get("http://localhost/v1/models");
            let response = crate::runtime_socket::send(request, Some(&socket), REQUEST_LIMIT)
                .await
                .map_err(ensure_transport_fault)?;
            if !response.status().is_success() {
                let fault = response
                    .json::<elastos_common::local_engine::StartRefusal>()
                    .await
                    .ok()
                    .and_then(|reason| reason.fault)
                    .filter(|fault| {
                        matches!(
                            fault,
                            LocalLlamaFault::Timeout
                                | LocalLlamaFault::StopUnconfirmed
                                | LocalLlamaFault::UserNamespacesRestricted { .. }
                                | LocalLlamaFault::MemoryUnavailable { .. }
                                | LocalLlamaFault::MemoryObservationUnavailable
                                | LocalLlamaFault::MemoryPressureCritical
                        )
                    })
                    .unwrap_or(LocalLlamaFault::StartFailed);
                return Err(fault);
            }
            Ok(LocalLlamaEndpoint {
                api_url: "http://localhost/v1/chat/completions".into(),
                unix_socket: Some(socket),
                model: alias,
                enable_thinking: settings.enable_thinking,
            })
        };
        let mut cancelled = false;
        let result = tokio::select! {
            biased;
            _ = stop_requested(cancel) => { cancelled = true; Err(LocalLlamaFault::Failed) },
            _ = critical_pressure(pressure) => Err(LocalLlamaFault::StoppedForMemoryPressure),
            result = tokio::time::timeout(timeout, ensure) => result.unwrap_or(Err(LocalLlamaFault::Timeout)),
        };
        LocalTiming::start().record(match &result {
            Ok(_) => LocalTimingStage::EngineReady,
            Err(LocalLlamaFault::Timeout) => LocalTimingStage::EngineTimeout,
            Err(_) => LocalTimingStage::EngineFailed,
        });
        if let Err(fault) = result {
            // Cleanup can end pending engine I/O or fail itself. Keep the
            // startup cause before either path can classify that exit.
            if fault != LocalLlamaFault::Failed
                && fault != LocalLlamaFault::StoppedForMemoryPressure
            {
                let _engines = self.engines.lock().await;
                self.exit_fault
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .get_or_insert(fault);
            }
            // The worker owns pressure settlement and reports an unconfirmed
            // release as settlement_unknown, retaining the engine artifacts.
            if fault != LocalLlamaFault::StoppedForMemoryPressure {
                self.close_offer_reason(offer, if cancelled { "stop" } else { "fault" })
                    .await
                    .map_err(|_| fault)?;
            }
            return Err(fault);
        }
        result
    }
    pub(crate) async fn close_offer(&self, offer: &str) -> Result<(), LocalLlamaFault> {
        self.close_offer_reason(offer, "stop").await
    }
    pub(crate) async fn close_offer_reason(
        &self,
        offer: &str,
        reason: &str,
    ) -> Result<(), LocalLlamaFault> {
        let mut engines = self.engines.lock().await;
        // Publish the cause before release can close a pending request's stream.
        if reason == "pressure" && engines.contains_key(offer) {
            self.exit_fault
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .get_or_insert(LocalLlamaFault::StoppedForMemoryPressure);
        }
        release(&mut engines, offer, reason).await
    }
    pub(crate) async fn shutdown(&self) -> Result<(), LocalLlamaFault> {
        self.cancel_idle_release();
        let mut engines = self.engines.lock().await;
        let ids: Vec<_> = engines.keys().cloned().collect();
        for id in ids {
            release(&mut engines, &id, "shutdown").await?;
        }
        Ok(())
    }
}
fn ensure_transport_fault(err: reqwest::Error) -> LocalLlamaFault {
    if err.is_timeout() {
        LocalLlamaFault::Timeout
    } else {
        LocalLlamaFault::StartFailed
    }
}
const REQUEST_LIMIT: Duration = Duration::from_secs(125);
fn client(socket: &str) -> Result<reqwest::Client, LocalLlamaFault> {
    let builder = reqwest::Client::builder()
        .no_proxy()
        .timeout(REQUEST_LIMIT)
        .use_preconfigured_tls(crate::outbound_tls::outbound_https_config());
    #[cfg(unix)]
    let builder = builder.unix_socket(socket);
    #[cfg(not(unix))]
    {
        let _ = (builder, socket);
        Err(LocalLlamaFault::Failed)
    }
    #[cfg(unix)]
    builder.build().map_err(|_| LocalLlamaFault::Failed)
}
async fn release(
    engines: &mut BTreeMap<String, String>,
    id: &str,
    reason: &str,
) -> Result<(), LocalLlamaFault> {
    if let Some(socket) = engines.get(id) {
        let request = client(socket)?
            .post("http://localhost/release")
            .json(&serde_json::json!({"reason": reason}));
        let response = crate::runtime_socket::send(request, Some(socket), REQUEST_LIMIT)
            .await
            .map_err(|_| LocalLlamaFault::Failed)?;
        if reason == "rest" && response.status() == reqwest::StatusCode::ACCEPTED {
            return Ok(());
        }
        if response.status() != reqwest::StatusCode::NO_CONTENT {
            return Err(LocalLlamaFault::Failed);
        }
        engines.remove(id);
    }
    Ok(())
}
async fn stop_requested(cancel: Option<&mut watch::Receiver<bool>>) {
    match cancel {
        Some(cancel) => {
            let _ = cancel.wait_for(|cancelled| *cancelled).await;
        }
        None => std::future::pending::<()>().await,
    }
}

#[cfg(all(test, unix))]
pub(crate) fn runtime_fixture_maps(
    offers: &[crate::config::ConfiguredOffer],
) -> (
    std::collections::BTreeMap<String, String>,
    std::collections::BTreeMap<String, String>,
) {
    let mut sockets = std::collections::BTreeMap::new();
    let mut aliases = std::collections::BTreeMap::new();
    for offer in offers {
        if let crate::config::AdapterConfig::LocalLlamaCppText { engine, model, .. } =
            &offer.adapter
        {
            crate::test_support::start_fake_runtime(
                std::path::Path::new(&engine.path),
                std::path::Path::new(&model.path),
            );
            let mut socket =
                crate::test_support::fixture_socket_path(std::path::Path::new(&model.path))
                    .to_string_lossy()
                    .into_owned();
            if sockets.values().any(|value| *value == socket) {
                // An additional offer gets a distinct reserved Runtime slot.
                // The same fixture engine serves that slot, so a later run can use it.
                socket = format!(
                    "{}.{}.sock",
                    socket.trim_end_matches(".sock"),
                    sockets.len()
                );
                crate::test_support::start_fake_runtime_socket(
                    std::path::Path::new(&engine.path),
                    std::path::Path::new(&model.path),
                    std::path::Path::new(&socket),
                );
            }
            sockets.insert(offer.id.clone(), socket);
            aliases.insert(offer.id.clone(), "fixture-runtime-alias".into());
        }
    }
    (sockets, aliases)
}

#[cfg(all(test, unix))]
pub(crate) fn fixture_engines(
    model: &crate::config::LocalArtifactConfig,
) -> crate::local_llama::LocalLlamaEngines {
    let model_path = std::path::Path::new(&model.path);
    let engine = model_path
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("bin/fake-llama-server");
    crate::test_support::start_fake_runtime(&engine, model_path);
    crate::local_llama::LocalLlamaEngines::with_runtime_sockets(
        std::collections::BTreeMap::from([(
            "local-text".into(),
            crate::test_support::fixture_socket_path(std::path::Path::new(&model.path))
                .to_string_lossy()
                .into_owned(),
        )]),
        std::collections::BTreeMap::from([("local-text".into(), "fixture-runtime-alias".into())]),
    )
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[tokio::test]
    async fn r42_broker_health_timeout_preserves_cause_and_releases() {
        let root = tempfile::tempdir_in("/tmp").unwrap();
        let socket = root.path().join("broker.sock");
        let listener = tokio::net::UnixListener::bind(&socket).unwrap();
        let engines = LocalLlamaEngines::with_runtime_sockets(
            BTreeMap::from([("a".into(), socket.to_string_lossy().into_owned())]),
            BTreeMap::from([("a".into(), "runtime-alias".into())]),
        );
        let run = engines.begin_run().await.unwrap();
        let broker = async {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut headers = Vec::new();
            while !headers.ends_with(b"\r\n\r\n") {
                headers.push(stream.read_u8().await.unwrap());
            }
            assert!(headers.starts_with(b"GET /v1/models "));
            let body = serde_json::to_string(&elastos_common::local_engine::StartRefusal::from(
                LocalLlamaFault::Timeout,
            ))
            .unwrap();
            stream.write_all(format!("HTTP/1.1 503 Service Unavailable\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes()).await.unwrap();
            drop(stream);
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut headers = Vec::new();
            while !headers.ends_with(b"\r\n\r\n") {
                headers.push(stream.read_u8().await.unwrap());
            }
            let headers = String::from_utf8(headers).unwrap();
            assert!(headers.starts_with("POST /release "));
            let length = headers
                .lines()
                .find_map(|line| {
                    line.to_ascii_lowercase()
                        .strip_prefix("content-length:")
                        .map(|n| n.trim().parse::<usize>().unwrap())
                })
                .unwrap();
            let mut body = vec![0; length];
            stream.read_exact(&mut body).await.unwrap();
            assert_eq!(
                serde_json::from_slice::<serde_json::Value>(&body).unwrap()["reason"],
                "fault"
            );
            stream
                .write_all(b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\n\r\n")
                .await
                .unwrap();
        };
        let settings = LocalLlamaSettings {
            context_size: 256,
            parallel: 1,
            threads: 1,
            batch_threads: 1,
            gpu_layers: 0,
            health_timeout_ms: 200,
            shutdown_timeout_ms: 1000,
            enable_thinking: false,
        };
        let (result, ()) = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(
                engines.endpoint_with_timeout("a", &settings, Duration::from_secs(5), None, None),
                broker
            )
        })
        .await
        .unwrap();
        assert_eq!(result, Err(LocalLlamaFault::Timeout));
        assert_eq!(run.exit_fault().await, Some(LocalLlamaFault::Timeout));
        assert!(!engines.retains_artifacts().await);
    }

    #[tokio::test]
    async fn r42_elapsed_transport_deadline_maps_to_timeout() {
        let root = tempfile::tempdir_in("/tmp").unwrap();
        let socket = root.path().join("closed.sock");
        let client = reqwest::Client::builder()
            .no_proxy()
            .unix_socket(socket.to_string_lossy().into_owned())
            .timeout(Duration::from_millis(20))
            .use_preconfigured_tls(crate::outbound_tls::outbound_https_config())
            .build()
            .unwrap();
        // Reqwest starts its deadline when send constructs the request future.
        // Let that deadline expire before polling I/O: this also works when
        // the host refuses Unix listener creation.
        let request = client.get("http://localhost/v1/models").send();
        tokio::time::sleep(Duration::from_millis(40)).await;
        let err = request.await.unwrap_err();
        assert!(err.is_timeout());
        assert_eq!(ensure_transport_fault(err), LocalLlamaFault::Timeout);
        let err = client
            .get("http://localhost/v1/models")
            .send()
            .await
            .unwrap_err();
        assert!(!err.is_timeout());
        assert_eq!(ensure_transport_fault(err), LocalLlamaFault::StartFailed);
    }

    #[tokio::test]
    async fn r42_ensure_transport_timeout_is_distinct_from_closed_socket() {
        let root = tempfile::tempdir_in("/tmp").unwrap();
        let socket = root.path().join("silent.sock");
        let listener = tokio::net::UnixListener::bind(&socket).unwrap();
        let client = reqwest::Client::builder()
            .no_proxy()
            .unix_socket(socket.to_string_lossy().into_owned())
            .timeout(Duration::from_millis(30))
            .use_preconfigured_tls(crate::outbound_tls::outbound_https_config())
            .build()
            .unwrap();
        let silent = async {
            let (_stream, _) = listener.accept().await.unwrap();
            std::future::pending::<()>().await;
        };
        let request = client.get("http://localhost/v1/models").send();
        let err = tokio::select! {
            result = request => result.unwrap_err(),
            () = silent => unreachable!(),
        };
        assert!(err.is_timeout());
        let timeout_fault = ensure_transport_fault(err);
        drop(listener);
        let err = client
            .get("http://localhost/v1/models")
            .send()
            .await
            .unwrap_err();
        assert!(!err.is_timeout());
        assert_eq!(ensure_transport_fault(err), LocalLlamaFault::StartFailed);
        assert_eq!(timeout_fault, LocalLlamaFault::Timeout);
    }
    #[tokio::test]
    async fn critical_pressure_exit_waits_for_release_owner_to_publish_cause() {
        let engines = LocalLlamaEngines::default();
        let run = engines.begin_run().await.unwrap();
        let release_owner = engines.engines.lock().await;
        let exit = run.exit_fault();
        tokio::pin!(exit);
        tokio::select! {
            biased;
            cause = &mut exit => panic!("exit classified before release owner: {cause:?}"),
            () = std::future::ready(()) => {},
        }
        // The release owner records its cause before it closes engine I/O.
        *engines.exit_fault.lock().unwrap() = Some(LocalLlamaFault::StoppedForMemoryPressure);
        drop(release_owner);
        assert_eq!(exit.await, Some(LocalLlamaFault::StoppedForMemoryPressure));
    }

    #[tokio::test]
    async fn critical_pressure_cause_is_recorded_before_release_and_reset_for_next_run() {
        let engines = LocalLlamaEngines::default();
        let run = engines.begin_run().await.unwrap();
        // An invalid socket makes release fail before it can send a request.
        // The cause must already be visible, even across that failure.
        engines
            .engines
            .lock()
            .await
            .insert("a".into(), String::new());
        assert_eq!(run.exit_fault().await, None);
        assert!(engines.close_offer_reason("a", "pressure").await.is_err());
        assert_eq!(
            run.exit_fault().await,
            Some(LocalLlamaFault::StoppedForMemoryPressure)
        );
        engines.engines.lock().await.clear();
        drop(run);
        let next = engines.begin_run().await.unwrap();
        assert_eq!(next.exit_fault().await, None);
    }

    #[tokio::test]
    async fn local_engine_start_failure_is_recorded_before_release() {
        for fault in [
            LocalLlamaFault::StartFailed,
            LocalLlamaFault::StopUnconfirmed,
            LocalLlamaFault::UserNamespacesRestricted { apparmor: true },
            LocalLlamaFault::UserNamespacesRestricted { apparmor: false },
        ] {
            assert_start_failure_is_recorded_before_release(fault).await;
        }
    }

    async fn assert_start_failure_is_recorded_before_release(fault: LocalLlamaFault) {
        let root = tempfile::tempdir_in("/tmp").unwrap();
        let socket = root.path().join("broker.sock");
        let listener = tokio::net::UnixListener::bind(&socket).unwrap();
        let engines = LocalLlamaEngines::with_runtime_sockets(
            BTreeMap::from([("a".into(), socket.to_string_lossy().into_owned())]),
            BTreeMap::from([("a".into(), "runtime-alias".into())]),
        );
        let run = engines.begin_run().await.unwrap();
        let broker = async {
            for expected in ["GET /v1/models ", "POST /release "] {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut headers = Vec::new();
                while !headers.ends_with(b"\r\n\r\n") {
                    headers.push(stream.read_u8().await.unwrap());
                }
                let headers = String::from_utf8(headers).unwrap();
                assert!(headers.starts_with(expected), "{headers}");
                if expected.starts_with("POST") {
                    // The release request owns the engine lock here. Observe
                    // publication directly, before replying to that owner.
                    assert_eq!(*engines.exit_fault.lock().unwrap(), Some(fault));
                }
                let length = headers
                    .lines()
                    .find_map(|line| {
                        line.to_ascii_lowercase()
                            .strip_prefix("content-length:")
                            .map(|n| n.trim().parse::<usize>().unwrap())
                    })
                    .unwrap_or(0);
                stream.read_exact(&mut vec![0; length]).await.unwrap();
                if expected.starts_with("GET") && fault != LocalLlamaFault::StartFailed {
                    let body = serde_json::to_vec(
                        &elastos_common::local_engine::StartRefusal::from(fault),
                    )
                    .unwrap();
                    stream.write_all(format!("HTTP/1.1 503 Service Unavailable\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n", body.len()).as_bytes()).await.unwrap();
                    stream.write_all(&body).await.unwrap();
                    continue;
                }
                stream
                    .write_all(b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 2\r\n\r\n{}")
                    .await
                    .unwrap();
            }
        };
        let settings = LocalLlamaSettings {
            context_size: 256,
            parallel: 1,
            threads: 1,
            batch_threads: 1,
            gpu_layers: 0,
            health_timeout_ms: 1000,
            shutdown_timeout_ms: 1000,
            enable_thinking: false,
        };
        let start =
            engines.endpoint_with_timeout("a", &settings, Duration::from_secs(5), None, None);
        let (result, ()) =
            tokio::time::timeout(crate::test_support::FIXTURE_EVENT_TIMEOUT, async {
                tokio::join!(start, broker)
            })
            .await
            .unwrap();
        // Release failed, but its generic fault cannot replace startup's cause.
        assert_eq!(result, Err(fault));
        assert_eq!(run.exit_fault().await, Some(fault));
        assert!(engines.retains_artifacts().await);
        engines.engines.lock().await.clear();
        drop(run);
        let next = engines.begin_run().await.unwrap();
        assert_eq!(next.exit_fault().await, None);
    }

    type Broker = (
        tempfile::TempDir,
        LocalLlamaEngines,
        tokio::sync::mpsc::UnboundedReceiver<String>,
        tokio::task::JoinHandle<()>,
    );

    async fn broker(health_reply: bool) -> Broker {
        broker_with_release_failure(health_reply, false).await
    }

    async fn broker_with_release_failure(health_reply: bool, fail_first_stop: bool) -> Broker {
        use std::sync::atomic::{AtomicBool, Ordering};

        let fail_first_stop = Arc::new(AtomicBool::new(fail_first_stop));
        let root = tempfile::tempdir_in("/tmp").unwrap();
        let socket = root.path().join("broker.sock");
        let listener = tokio::net::UnixListener::bind(&socket).unwrap();
        let (send, receive) = tokio::sync::mpsc::unbounded_channel();
        let task = tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let send = send.clone();
                let fail_first_stop = fail_first_stop.clone();
                tokio::spawn(async move {
                    let mut request = Vec::new();
                    while !request.ends_with(b"\r\n\r\n") {
                        request.push(stream.read_u8().await.unwrap());
                    }
                    let headers = String::from_utf8(request.clone()).unwrap();
                    let length = headers
                        .lines()
                        .find_map(|line| {
                            line.to_ascii_lowercase()
                                .strip_prefix("content-length:")
                                .map(|n| n.trim().parse::<usize>().unwrap())
                        })
                        .unwrap_or(0);
                    let mut body = vec![0; length];
                    stream.read_exact(&mut body).await.unwrap();
                    if headers.starts_with("POST /release ") {
                        let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
                        let reason = body["reason"].as_str().unwrap();
                        send.send(reason.into()).unwrap();
                        let response: &[u8] = if reason == "rest" {
                            b"HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\n\r\n"
                        } else if fail_first_stop.swap(false, Ordering::Relaxed) {
                            b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\n\r\n"
                        } else {
                            b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\n\r\n"
                        };
                        stream.write_all(response).await.unwrap();
                    } else {
                        if !health_reply {
                            std::future::pending::<()>().await;
                        }
                        stream
                            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}")
                            .await
                            .unwrap();
                    }
                });
            }
        });
        let engines = LocalLlamaEngines::with_runtime_sockets(
            BTreeMap::from([("a".into(), socket.to_string_lossy().into_owned())]),
            BTreeMap::from([("a".into(), "runtime-alias".into())]),
        );
        (root, engines, receive, task)
    }

    async fn warm(engines: &LocalLlamaEngines) {
        let endpoint = engines
            .endpoint_with_timeout(
                "a",
                &LocalLlamaSettings {
                    context_size: 256,
                    parallel: 1,
                    threads: 1,
                    batch_threads: 1,
                    gpu_layers: 0,
                    health_timeout_ms: 1000,
                    shutdown_timeout_ms: 1000,
                    enable_thinking: false,
                },
                Duration::from_secs(5),
                None,
                None,
            )
            .await
            .unwrap();
        assert_eq!(endpoint.model, "runtime-alias");
        assert!(endpoint.unix_socket.is_some());
    }

    fn settings() -> LocalLlamaSettings {
        LocalLlamaSettings {
            context_size: 256,
            parallel: 1,
            threads: 1,
            batch_threads: 1,
            gpu_layers: 0,
            health_timeout_ms: 1000,
            shutdown_timeout_ms: 1000,
            enable_thinking: false,
        }
    }

    #[tokio::test]
    async fn failed_switch_reports_stop_unconfirmed_and_retains_only_the_previous_engine() {
        let (root, engines, mut reasons, broker) = broker_with_release_failure(true, true).await;
        warm(&engines).await;
        let previous = engines.engines.lock().await["a"].clone();
        engines
            .update_runtime_sockets(
                BTreeMap::from([("b".into(), root.path().join("b.sock").display().to_string())]),
                BTreeMap::from([("b".into(), "other-alias".into())]),
            )
            .await;

        assert_eq!(
            engines
                .endpoint_with_timeout("b", &settings(), Duration::from_secs(5), None, None)
                .await,
            Err(LocalLlamaFault::StopUnconfirmed)
        );
        assert_eq!(reasons.try_recv().unwrap(), "switch");
        assert_eq!(
            *engines.engines.lock().await,
            BTreeMap::from([("a".into(), previous)])
        );
        broker.abort();
    }

    #[tokio::test]
    async fn s3_l_timeout_releases_loading_engine_before_returning() {
        let (_root, engines, mut reasons, broker) = broker(false).await;
        assert_eq!(
            engines
                .endpoint_with_timeout("a", &settings(), Duration::from_millis(20), None, None)
                .await,
            Err(LocalLlamaFault::Timeout)
        );
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(2), reasons.recv())
                .await
                .expect("Runtime release acknowledgement timed out")
                .unwrap(),
            "fault"
        );
        assert!(!engines.retains_artifacts().await);
        broker.abort();
    }

    #[tokio::test]
    async fn r19_cancel_during_load_releases_with_stop_reason() {
        let (_root, engines, mut reasons, broker) = broker(false).await;
        let settings = LocalLlamaSettings {
            context_size: 256,
            parallel: 1,
            threads: 1,
            batch_threads: 1,
            gpu_layers: 0,
            health_timeout_ms: 1000,
            shutdown_timeout_ms: 1000,
            enable_thinking: false,
        };
        let (send, mut cancel) = watch::channel(false);
        let endpoint = engines.endpoint_with_timeout(
            "a",
            &settings,
            Duration::from_secs(5),
            Some(&mut cancel),
            None,
        );
        tokio::pin!(endpoint);
        assert!(
            tokio::time::timeout(Duration::from_millis(20), &mut endpoint)
                .await
                .is_err()
        );
        send.send(true).unwrap();
        assert_eq!(endpoint.await, Err(LocalLlamaFault::Failed));
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(2), reasons.recv())
                .await
                .expect("Runtime release acknowledgement timed out")
                .unwrap(),
            "stop"
        );
        assert!(!engines.retains_artifacts().await);
        broker.abort();
    }

    #[tokio::test]
    async fn s3_l_execution_permit_serializes_runs_and_cancellation_preserves_owner() {
        let engines = LocalLlamaEngines::default();
        let first = engines.begin_run().await.unwrap();
        assert!(
            tokio::time::timeout(Duration::from_millis(20), engines.begin_run())
                .await
                .is_err()
        );
        assert_eq!(engines.execution.available_permits(), 0);
        drop(first);
        let second = engines.begin_run().await.unwrap();
        assert_eq!(engines.execution.available_permits(), 0);
        drop(second);
        engines.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn s3_l_idle_releases_at_60_seconds_and_a_new_run_cancels_it() {
        let (_root, engines, mut reasons, broker) = broker(true).await;
        warm(&engines).await;
        tokio::time::pause();
        let run = engines.begin_run().await.unwrap();
        drop(run);
        tokio::task::yield_now().await;
        tokio::time::advance(Duration::from_secs(59)).await;
        assert!(reasons.try_recv().is_err());
        assert!(engines.retains_artifacts().await);
        let run = engines.begin_run().await.unwrap();
        assert!(
            engines.idle_release.lock().unwrap().is_none(),
            "begin_run cancels the prior idle timer"
        );
        tokio::time::advance(Duration::from_secs(1)).await;
        assert!(reasons.try_recv().is_err());
        drop(run);
        tokio::task::yield_now().await;
        tokio::time::advance(Duration::from_secs(59)).await;
        assert!(reasons.try_recv().is_err());
        tokio::time::advance(Duration::from_secs(1)).await;
        tokio::time::resume();
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(2), reasons.recv())
                .await
                .unwrap()
                .unwrap(),
            "idle"
        );
        // The timer's task ends when the acknowledged release removed ownership.
        let idle = engines.idle_release.lock().unwrap().take().unwrap();
        tokio::time::timeout(Duration::from_secs(2), idle)
            .await
            .unwrap()
            .unwrap();
        assert!(!engines.retains_artifacts().await);
        let next = engines.begin_run().await.unwrap();
        warm(&engines).await;
        drop(next);
        engines.cancel_idle_release();
        broker.abort();
    }

    #[tokio::test]
    async fn unconfirmed_idle_and_switch_releases_retry_after_five_seconds() {
        for reason in ["idle", "switch"] {
            let (_root, engines, mut reasons, broker) =
                broker_with_release_failure(true, true).await;
            warm(&engines).await;
            let run = engines.begin_run().await.unwrap();
            engines.start_answer("one");
            tokio::time::pause();
            drop(run);
            tokio::task::yield_now().await;
            tokio::time::advance(Duration::from_secs(40)).await;
            if reason == "switch" {
                engines.looked_at(
                    &serde_json::json!({"data":{"run_id":"one","terminal":{"status":"completed"}}}),
                );
            }
            tokio::time::advance(Duration::from_secs(20)).await;
            tokio::time::resume();
            tokio::time::timeout(Duration::from_secs(2), async {
                if reason == "switch" {
                    assert_eq!(reasons.recv().await.unwrap(), "rest");
                    engines
                        .end_rest_for_new_model(&serde_json::json!({"b":"new"}))
                        .await;
                }
                assert_eq!(reasons.recv().await.unwrap(), reason);
                assert!(engines.retains_artifacts().await, "503 lost ownership");
            })
            .await
            .unwrap();

            // A retry takes the permit before it can reach the locked map.
            tokio::time::pause();
            let held = engines.engines.lock().await;
            tokio::time::sleep(Duration::from_secs(4)).await;
            assert_eq!(engines.execution.available_permits(), 1);
            assert!(reasons.is_empty());
            tokio::time::sleep(Duration::from_secs(1)).await;
            tokio::task::yield_now().await;
            assert_eq!(engines.execution.available_permits(), 0);
            tokio::time::resume();
            drop(held);
            let idle = engines.idle_release.lock().unwrap().take().unwrap();
            tokio::time::timeout(Duration::from_secs(2), idle)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(reasons.try_recv().unwrap(), "idle");
            assert!(!engines.retains_artifacts().await);
            broker.abort();
        }
    }

    #[tokio::test]
    async fn a_visible_answer_rests_and_a_new_model_ends_the_rest() {
        let (_root, engines, mut reasons, broker) = broker(true).await;
        warm(&engines).await;
        let run = engines.begin_run().await.unwrap();
        engines.start_answer("one");
        tokio::time::pause();
        drop(run);
        tokio::task::yield_now().await;
        tokio::time::advance(Duration::from_secs(40)).await;
        engines.looked_at(
            &serde_json::json!({"data":{"run_id":"one","terminal":{"status":"completed"}}}),
        );
        tokio::time::advance(Duration::from_secs(20)).await;
        tokio::time::resume();
        tokio::time::timeout(Duration::from_secs(2), async {
            assert_eq!(reasons.recv().await.unwrap(), "rest");
            assert!(engines.retains_artifacts().await);
            let sockets = serde_json::json!({"a":"same", "b":"new"});
            engines.end_rest_for_new_model(&sockets).await;
            assert_eq!(reasons.recv().await.unwrap(), "switch");
            assert!(!engines.retains_artifacts().await);
        })
        .await
        .unwrap();
        engines.cancel_idle_release();
        broker.abort();
    }

    #[tokio::test]
    async fn a_question_waits_for_the_previous_release_to_finish() {
        let (_root, engines, mut reasons, broker) = broker(true).await;
        warm(&engines).await;
        // Hold the release after it takes the permit, before the broker sees it.
        let held = engines.engines.lock().await;
        tokio::time::pause();
        engines.schedule_idle_release();
        tokio::task::yield_now().await;
        tokio::time::advance(IDLE_RELEASE_DELAY).await;
        tokio::time::resume();
        tokio::time::timeout(Duration::from_secs(2), async {
            while engines.execution.available_permits() > 0 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        let place = engines.stand_in_line();
        assert!(place.waits());
        drop(held);
        let next = tokio::time::timeout(Duration::from_secs(2), engines.turn_of(place))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(reasons.try_recv().unwrap(), "idle");
        assert!(!engines.retains_artifacts().await);
        drop(next);
        engines.cancel_idle_release();
        broker.abort();
    }

    #[tokio::test(start_paused = true)]
    async fn only_the_last_completed_run_can_keep_an_engine_for_ten_minutes() {
        let engines = LocalLlamaEngines::default();
        engines.start_answer("current");
        let look = |id: &str, status: &str| {
            engines.looked_at(
                &serde_json::json!({"data":{"run_id":id, "terminal":{"status":status}}}),
            );
        };
        let reading = || engines.reading.lock().unwrap().active();
        look("prior", "completed");
        for status in ["failed", "cancelled", "settlement_unknown", "running"] {
            look("current", status);
            assert!(!reading());
        }
        for _ in 0..30 {
            look("current", "completed");
            assert!(reading());
            tokio::time::advance(Duration::from_secs(20)).await;
        }
        look("current", "completed");
        assert!(!reading());
        engines.start_answer("next");
        look("next", "completed");
        assert!(reading());
        tokio::time::advance(Duration::from_secs(35)).await;
        assert!(!reading());
    }

    #[tokio::test]
    async fn idle_release_skips_when_run_permit_is_held() {
        let (_root, engines, mut reasons, broker) = broker(true).await;
        warm(&engines).await;
        tokio::time::pause();
        let run = engines.begin_run().await.unwrap();
        engines.schedule_idle_release();
        let idle = engines.idle_release.lock().unwrap().take().unwrap();
        tokio::task::yield_now().await;
        tokio::time::advance(Duration::from_secs(60)).await;
        tokio::time::resume();
        tokio::time::timeout(Duration::from_secs(2), idle)
            .await
            .unwrap()
            .unwrap();
        assert!(reasons.try_recv().is_err());
        assert!(engines.retains_artifacts().await);
        drop(run);
        engines.cancel_idle_release();
        broker.abort();
    }

    #[test]
    fn engine_argument_vector_is_exact() {
        use elastos_common::local_engine::Settings;
        use std::{ffi::OsString, path::Path};

        let settings = Settings {
            context_size: 4096,
            parallel: 1,
            threads: 1,
            batch_threads: 1,
            gpu_layers: 99,
            health_timeout_ms: 1000,
            shutdown_timeout_ms: 1000,
            enable_thinking: false,
        };
        let expected: Vec<OsString> = [
            "-m",
            "model.gguf",
            "--host",
            "engine.sock",
            "--ctx-size",
            "4096",
            "--no-context-shift",
            "--parallel",
            "1",
            "--batch-size",
            "512",
            "--ubatch-size",
            "512",
            "--cache-ram",
            "0",
            "--threads",
            "1",
            "--threads-batch",
            "1",
            "--gpu-layers",
            "99",
            "--fit",
            "off",
            "--alias",
            "alias",
        ]
        .into_iter()
        .map(OsString::from)
        .collect();
        assert_eq!(
            settings.arguments(Path::new("model.gguf"), Path::new("engine.sock"), "alias"),
            expected
        );
    }

    #[tokio::test]
    async fn s3_l_stop_pressure_and_shutdown_use_runtime_release_acknowledgements() {
        let (_root, engines, mut reasons, broker) = broker(true).await;
        for reason in ["stop", "pressure", "shutdown"] {
            warm(&engines).await;
            assert!(engines.retains_artifacts().await);
            engines.close_offer_reason("a", reason).await.unwrap();
            assert_eq!(
                tokio::time::timeout(Duration::from_secs(2), reasons.recv())
                    .await
                    .expect("Runtime release acknowledgement timed out")
                    .unwrap(),
                reason
            );
            assert!(!engines.retains_artifacts().await);
            engines.close_offer("a").await.unwrap();
            assert!(reasons.try_recv().is_err());
        }
        broker.abort();
    }
}
