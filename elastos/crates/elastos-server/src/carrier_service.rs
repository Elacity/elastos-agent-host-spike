//! Carrier-plane service bridge for host-process provider capsules.
//!
//! Carrier services are explicit host-plane exceptions for providers whose
//! contract fundamentally depends on host networking or host integration.
//! When a capsule declares `permissions.host_process: true`, Runtime may run it
//! directly on the host while preserving the same line-delimited JSON provider
//! contract exposed by VM-backed providers. Callers still see provider/resource
//! semantics, not host process or transport details.

#[cfg(any(unix, test))]
use std::path::PathBuf;
#[cfg(all(
    not(elastos_unsupported_os_check),
    any(target_os = "linux", target_os = "macos")
))]
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
#[cfg(all(
    not(elastos_unsupported_os_check),
    any(target_os = "linux", target_os = "macos")
))]
use std::sync::Mutex;
#[cfg(all(
    not(elastos_unsupported_os_check),
    any(target_os = "linux", target_os = "macos")
))]
use std::time::{Duration, Instant};

#[cfg(all(
    not(elastos_unsupported_os_check),
    any(target_os = "linux", target_os = "macos")
))]
use crate::setup::verified_executable::VerifiedExecutable;
#[cfg(all(
    not(elastos_unsupported_os_check),
    any(target_os = "linux", target_os = "macos")
))]
use elastos_common::bounded_line::NonBlockingFd;
#[cfg(all(
    not(elastos_unsupported_os_check),
    any(target_os = "linux", target_os = "macos")
))]
use elastos_common::bounded_line::{
    CapMode, FrameOutcome, FramePolicy, FrameRead, IdlePolicy, OversizePolicy, SyncFrameReader,
};
use elastos_runtime::provider::{
    EntryType, Provider, ProviderError, ResourceAction, ResourceEntry, ResourceRequest,
    ResourceResponse,
};

/// Wire line cap, including the trailing newline.
#[cfg(all(
    not(elastos_unsupported_os_check),
    any(target_os = "linux", target_os = "macos")
))]
const MAX_CARRIER_SERVICE_LINE_BYTES: usize = 1_048_576;

#[cfg(all(
    not(elastos_unsupported_os_check),
    any(target_os = "linux", target_os = "macos")
))]
const CARRIER_SERVICE_READ_TIMEOUT: Duration = Duration::from_secs(15);

/// Stdin writes share the reply timeout so a child that stops reading cannot
/// hold the session lock.
#[cfg(all(
    not(elastos_unsupported_os_check),
    any(target_os = "linux", target_os = "macos")
))]
const CARRIER_SERVICE_WRITE_TIMEOUT: Duration = CARRIER_SERVICE_READ_TIMEOUT;

#[cfg(all(
    not(elastos_unsupported_os_check),
    any(target_os = "linux", target_os = "macos")
))]
const POLICY: FramePolicy = FramePolicy {
    max_bytes: MAX_CARRIER_SERVICE_LINE_BYTES,
    cap_mode: CapMode::WireIncludingNewline,
    frame_timeout: CARRIER_SERVICE_READ_TIMEOUT,
    idle_policy: IdlePolicy::UseFrameDeadline,
    oversize_policy: OversizePolicy::FailImmediately,
};

#[cfg(all(
    not(elastos_unsupported_os_check),
    any(target_os = "linux", target_os = "macos")
))]
fn timed_out() -> ProviderError {
    ProviderError::Provider("timed out waiting for carrier service response".into())
}

#[cfg(all(
    not(elastos_unsupported_os_check),
    any(target_os = "linux", target_os = "macos")
))]
fn map_frame(outcome: FrameOutcome) -> Result<Vec<u8>, ProviderError> {
    match outcome {
        FrameOutcome::Frame(bytes) => Ok(bytes),
        FrameOutcome::TooLarge => Err(ProviderError::Provider(
            "service response too large (max 1 MiB)".into(),
        )),
        FrameOutcome::Incomplete => Err(ProviderError::Provider(
            "service response ended before newline".into(),
        )),
        FrameOutcome::Timeout => Err(timed_out()),
        FrameOutcome::Eof => Err(ProviderError::Provider("service closed stdout".into())),
        FrameOutcome::Io(kind) => Err(ProviderError::Provider(format!(
            "service response read failed: {kind}"
        ))),
    }
}

#[cfg(all(
    not(elastos_unsupported_os_check),
    any(target_os = "linux", target_os = "macos")
))]
fn read_carrier_line<R: FrameRead>(
    reader: &mut SyncFrameReader<R>,
    exchange_deadline: Instant,
) -> Result<Vec<u8>, ProviderError> {
    map_frame(reader.next_frame_until(&POLICY, Some(exchange_deadline)))
}

/// Owns the child, its pipes, and the timestamped stdout reader. Dropping the
/// session closes the pipes and reaps the process group.
#[cfg(all(
    not(elastos_unsupported_os_check),
    any(target_os = "linux", target_os = "macos")
))]
struct ChildSession {
    reader: Option<SyncFrameReader<NonBlockingFd<std::process::ChildStdout>>>,
    writer: Option<NonBlockingFd<std::process::ChildStdin>>,
    child: Child,
    _prepared: VerifiedExecutable,
}

#[cfg(all(
    not(elastos_unsupported_os_check),
    any(target_os = "linux", target_os = "macos")
))]
impl ChildSession {
    fn read_response_line(&mut self, exchange_deadline: Instant) -> Result<Vec<u8>, ProviderError> {
        let reader = self
            .reader
            .as_mut()
            .ok_or_else(|| ProviderError::Provider("carrier service stdout unavailable".into()))?;
        read_carrier_line(reader, exchange_deadline)
    }

    fn write_request(&mut self, payload: &[u8]) -> Result<(), ProviderError> {
        let writer = self
            .writer
            .as_mut()
            .ok_or_else(|| ProviderError::Provider("carrier service stdin unavailable".into()))?;
        let deadline = Instant::now() + CARRIER_SERVICE_WRITE_TIMEOUT;
        writer
            .write_all_deadline(payload, deadline)
            .map_err(|error| {
                if error.kind() == std::io::ErrorKind::TimedOut {
                    ProviderError::Provider("timed out writing carrier service request".into())
                } else {
                    ProviderError::Provider(format!("write failed: {error}"))
                }
            })?;
        writer.write_all_deadline(b"\n", deadline).map_err(|error| {
            if error.kind() == std::io::ErrorKind::TimedOut {
                ProviderError::Provider("timed out writing carrier service request".into())
            } else {
                ProviderError::Provider(format!("write newline failed: {error}"))
            }
        })
    }
}

#[cfg(all(
    not(elastos_unsupported_os_check),
    any(target_os = "linux", target_os = "macos")
))]
impl Drop for ChildSession {
    fn drop(&mut self) {
        self.writer.take();
        self.reader.take();
        CarrierServiceBridge::kill_and_wait(&mut self.child);
    }
}

#[cfg(all(
    not(elastos_unsupported_os_check),
    any(target_os = "linux", target_os = "macos")
))]
struct ChildGuard(Option<Child>);

#[cfg(all(
    not(elastos_unsupported_os_check),
    any(target_os = "linux", target_os = "macos")
))]
impl Drop for ChildGuard {
    fn drop(&mut self) {
        if let Some(child) = self.0.as_mut() {
            CarrierServiceBridge::kill_and_wait(child);
        }
    }
}

struct CarrierServiceBridge {
    #[cfg(all(
        not(elastos_unsupported_os_check),
        any(target_os = "linux", target_os = "macos")
    ))]
    init_config: serde_json::Value,
    #[cfg(all(
        not(elastos_unsupported_os_check),
        any(target_os = "linux", target_os = "macos")
    ))]
    io: Mutex<Option<ChildSession>>,
    #[cfg(all(
        not(elastos_unsupported_os_check),
        any(target_os = "linux", target_os = "macos")
    ))]
    binary_path: PathBuf,
    #[cfg(all(
        not(elastos_unsupported_os_check),
        any(target_os = "linux", target_os = "macos")
    ))]
    data_dir: PathBuf,
    #[cfg(all(
        not(elastos_unsupported_os_check),
        any(target_os = "linux", target_os = "macos")
    ))]
    component: String,
    #[cfg(all(
        not(elastos_unsupported_os_check),
        any(target_os = "linux", target_os = "macos")
    ))]
    env_vars: Vec<(String, String)>,
}

impl CarrierServiceBridge {
    #[cfg(all(
        not(elastos_unsupported_os_check),
        any(target_os = "linux", target_os = "macos")
    ))]
    fn refused(error: anyhow::Error) -> ProviderError {
        ProviderError::Provider(format!("carrier service executable refused: {error:#}"))
    }

    #[cfg(any(unix, test))]
    fn new(
        binary_path: PathBuf,
        data_dir: PathBuf,
        component: String,
        env_vars: Vec<(String, String)>,
        init_config: serde_json::Value,
    ) -> Self {
        #[cfg(any(
            elastos_unsupported_os_check,
            not(any(target_os = "linux", target_os = "macos"))
        ))]
        {
            let _ = (binary_path, data_dir, component, env_vars, init_config);
            Self {}
        }
        #[cfg(all(
            not(elastos_unsupported_os_check),
            any(target_os = "linux", target_os = "macos")
        ))]
        {
            Self {
                init_config,
                io: Mutex::new(None),
                binary_path,
                data_dir,
                component,
                env_vars,
            }
        }
    }

    #[cfg(all(
        not(elastos_unsupported_os_check),
        any(target_os = "linux", target_os = "macos")
    ))]
    fn spawn(&self) -> Result<ChildSession, ProviderError> {
        let capsule_dir = self.data_dir.join("capsules").join(&self.component);
        crate::setup::verify_installed_release_capsule(
            &self.data_dir,
            &self.component,
            &capsule_dir,
        )
        .map_err(Self::refused)?;
        if self.binary_path != capsule_dir.join(&self.component) {
            return Err(Self::refused(anyhow::anyhow!(
                "carrier executable is outside its signed capsule destination"
            )));
        }
        let prepared = crate::setup::verify_installed_component_start(
            &self.data_dir,
            &self.component,
            &self.binary_path,
        )
        .map_err(Self::refused)?;
        // A source Home's dev_mode start is held but has no signed digest.
        prepared.signed_checksum().map_err(Self::refused)?;
        let mut cmd = Command::new(prepared.exec_path());
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit());
        {
            use std::os::unix::process::CommandExt;
            cmd.process_group(0);
        }
        for (k, v) in &self.env_vars {
            cmd.env(k, v);
        }
        prepared
            .attach_std(&mut cmd, false)
            .map_err(Self::refused)?;
        let child = cmd.spawn().map_err(|e| {
            ProviderError::Provider(format!(
                "failed to spawn carrier service '{}': {}",
                self.binary_path.display(),
                e
            ))
        })?;
        let mut guard = ChildGuard(Some(child));
        let child = guard.0.as_mut().expect("spawned child");
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| ProviderError::Provider("carrier service stdin unavailable".into()))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| ProviderError::Provider("carrier service stdout unavailable".into()))?;
        let writer = NonBlockingFd::new(stdin).map_err(|e| {
            ProviderError::Provider(format!("carrier service stdin nonblocking: {e}"))
        })?;
        let stdout = NonBlockingFd::new(stdout).map_err(|e| {
            ProviderError::Provider(format!("carrier service stdout nonblocking: {e}"))
        })?;
        let child = guard.0.take().expect("spawned child");
        Ok(ChildSession {
            reader: Some(SyncFrameReader::new(stdout)),
            writer: Some(writer),
            child,
            _prepared: prepared,
        })
    }

    fn send_raw_blocking(
        &self,
        request: &serde_json::Value,
    ) -> Result<serde_json::Value, ProviderError> {
        #[cfg(any(
            elastos_unsupported_os_check,
            not(any(target_os = "linux", target_os = "macos"))
        ))]
        {
            // Non-Unix platforms (including Windows) refuse carrier service
            // requests here. The Windows `NonBlockingPipe` framing adapter is
            // a follow-up (DECISIONS.md, 21 Dec); Windows acceptance for this
            // unit is compilation with warnings denied (tests included) plus
            // this explicit refusal.
            // Test: carrier_service_unsupported_platform_refuses_request
            let _ = request;
            return Err(ProviderError::Provider(
                "carrier service is unsupported on this platform; only macOS and Linux are supported"
                    .into(),
            ));
        }
        #[cfg(all(
            not(elastos_unsupported_os_check),
            any(target_os = "linux", target_os = "macos")
        ))]
        {
            // A poisoned lock is recovered only to drop the session. The
            // request stays refused. Test:
            // carrier_poisoned_lock_refuses_request_and_discards_session
            let mut guard = match self.io.lock() {
                Ok(guard) => guard,
                Err(poisoned) => {
                    let mut guard = poisoned.into_inner();
                    *guard = None;
                    return Err(ProviderError::Provider(
                        "carrier service bridge mutex poisoned".into(),
                    ));
                }
            };

            if guard.is_none() {
                *guard = Some(self.spawn()?);
                let io = guard.as_mut().unwrap();
                // Send init message.
                let init_req = serde_json::json!({
                    "op": "init",
                    "config": self.init_config.clone()
                });
                let init_resp = Self::send_line_and_read_json(io, &init_req).map_err(|e| {
                    self.abandon(&mut guard);
                    ProviderError::Provider(format!("carrier service init failed: {e}"))
                })?;
                let init_ok = init_resp
                    .get("status")
                    .and_then(|v| v.as_str())
                    .map(|s| s == "ok")
                    .unwrap_or(false);
                if !init_ok {
                    self.abandon(&mut guard);
                    return Err(ProviderError::Provider(format!(
                        "service init rejected: {}",
                        init_resp
                    )));
                }
                tracing::info!(
                    "carrier service '{}' initialized",
                    self.binary_path.display()
                );
            }

            let io = guard.as_mut().ok_or_else(|| {
                ProviderError::Provider("carrier service bridge unavailable".into())
            })?;

            match Self::send_line_and_read_json(io, request) {
                Ok(v) => Ok(v),
                Err(e) => {
                    self.abandon(&mut guard);
                    Err(e)
                }
            }
        }
    }

    #[cfg(all(
        not(elastos_unsupported_os_check),
        any(target_os = "linux", target_os = "macos")
    ))]
    fn send_line_and_read_json(
        io: &mut ChildSession,
        request: &serde_json::Value,
    ) -> Result<serde_json::Value, ProviderError> {
        let payload = serde_json::to_string(request)
            .map_err(|e| ProviderError::Provider(format!("serialize failed: {e}")))?;
        io.write_request(payload.as_bytes())?;

        // One CARRIER_SERVICE_READ_TIMEOUT covers every skipped noise line.
        // The session reader keeps leftover observation time across exchanges.
        let deadline = Instant::now() + CARRIER_SERVICE_READ_TIMEOUT;
        for _ in 0..256 {
            let line = io.read_response_line(deadline)?;
            let text = std::str::from_utf8(&line).map_err(|_| {
                ProviderError::Provider("service response contains invalid UTF-8".into())
            })?;
            let trimmed = text.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(trimmed) {
                return Ok(v);
            }
        }
        Err(ProviderError::Provider(
            "did not receive JSON response from carrier service".into(),
        ))
    }

    #[cfg(all(
        not(elastos_unsupported_os_check),
        any(target_os = "linux", target_os = "macos")
    ))]
    fn abandon(&self, guard: &mut Option<ChildSession>) {
        *guard = None;
    }

    #[cfg(all(
        not(elastos_unsupported_os_check),
        any(target_os = "linux", target_os = "macos")
    ))]
    fn kill_and_wait(child: &mut Child) {
        if let Some(pid) = libc::pid_t::try_from(child.id())
            .ok()
            .filter(|&pid| pid > 0)
        {
            unsafe {
                libc::killpg(pid, libc::SIGKILL);
            }
        }
        let _ = child.kill();
        let _ = child.wait();
    }
}

#[cfg(all(
    not(elastos_unsupported_os_check),
    any(target_os = "linux", target_os = "macos")
))]
impl Drop for CarrierServiceBridge {
    fn drop(&mut self) {
        let mut guard = self.io.lock().unwrap_or_else(|error| error.into_inner());
        *guard = None;
    }
}

/// Carrier-plane provider that runs a capsule binary directly on the host.
pub struct CarrierServiceProvider {
    scheme: &'static str,
    bridge: Arc<CarrierServiceBridge>,
}

impl CarrierServiceProvider {
    #[cfg(any(unix, test))]
    pub(crate) fn new(
        scheme: impl Into<String>,
        binary_path: PathBuf,
        data_dir: PathBuf,
        component: String,
        env_vars: Vec<(String, String)>,
        init_config: serde_json::Value,
    ) -> Self {
        let scheme = scheme.into().to_ascii_lowercase();
        let scheme: &'static str = Box::leak(scheme.into_boxed_str());
        Self {
            scheme,
            bridge: Arc::new(CarrierServiceBridge::new(
                binary_path,
                data_dir,
                component,
                env_vars,
                init_config,
            )),
        }
    }

    fn to_raw_request(request: &ResourceRequest) -> serde_json::Value {
        match request.action {
            ResourceAction::Read => serde_json::json!({
                "op": "read", "path": request.path,
            }),
            ResourceAction::Write => serde_json::json!({
                "op": "write", "path": request.path,
                "content": request.content.clone().unwrap_or_default(), "append": false,
            }),
            ResourceAction::Delete => serde_json::json!({
                "op": "delete", "path": request.path,
                "recursive": request.recursive,
            }),
            ResourceAction::List => serde_json::json!({
                "op": "list", "path": request.path,
            }),
            ResourceAction::Stat => serde_json::json!({
                "op": "stat", "path": request.path,
            }),
            ResourceAction::Mkdir => serde_json::json!({
                "op": "mkdir", "path": request.path,
                "parents": true,
            }),
            ResourceAction::Exists => serde_json::json!({
                "op": "exists", "path": request.path,
            }),
        }
    }

    fn to_resource_response(
        action: ResourceAction,
        response: serde_json::Value,
    ) -> Result<ResourceResponse, ProviderError> {
        let status = response
            .get("status")
            .and_then(|v| v.as_str())
            .unwrap_or("error");
        if status != "ok" {
            let code = response
                .get("code")
                .and_then(|v| v.as_str())
                .unwrap_or("provider_error");
            let message = response
                .get("message")
                .and_then(|v| v.as_str())
                .unwrap_or("unknown provider error");
            if message.contains("not found") || message.contains("No such file") {
                return Err(ProviderError::NotFound(message.to_string()));
            }
            if message.contains("Permission denied") || message.contains("escapes") {
                return Err(ProviderError::PermissionDenied(message.to_string()));
            }
            return Err(ProviderError::Provider(format!("[{}] {}", code, message)));
        }

        let data = response.get("data").cloned();
        match action {
            ResourceAction::Read => {
                let data =
                    data.ok_or_else(|| ProviderError::Provider("read: missing data".into()))?;
                let content = data
                    .get("content")
                    .and_then(|v| v.as_array())
                    .ok_or_else(|| ProviderError::Provider("read: missing content".into()))?
                    .iter()
                    .map(|v| v.as_u64().unwrap_or(0) as u8)
                    .collect();
                Ok(ResourceResponse::Data(content))
            }
            ResourceAction::Write => {
                let bytes = data
                    .and_then(|d| d.get("bytes_written").and_then(|v| v.as_u64()))
                    .unwrap_or(0) as usize;
                Ok(ResourceResponse::Written { bytes })
            }
            ResourceAction::Delete => Ok(ResourceResponse::Deleted),
            ResourceAction::List => {
                let data =
                    data.ok_or_else(|| ProviderError::Provider("list: missing data".into()))?;
                let entries: Vec<serde_json::Value> = serde_json::from_value(data)
                    .map_err(|e| ProviderError::Provider(format!("parse list: {}", e)))?;
                let resource_entries = entries
                    .iter()
                    .map(|e| ResourceEntry {
                        name: e
                            .get("name")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string(),
                        is_directory: e.get("is_dir").and_then(|v| v.as_bool()).unwrap_or(false),
                        size: e.get("size").and_then(|v| v.as_u64()),
                        modified: None,
                    })
                    .collect();
                Ok(ResourceResponse::List(resource_entries))
            }
            ResourceAction::Stat => {
                let data =
                    data.ok_or_else(|| ProviderError::Provider("stat: missing data".into()))?;
                let is_dir = data
                    .get("is_dir")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let size = data.get("size").and_then(|v| v.as_u64()).unwrap_or(0);
                let modified = data.get("modified").and_then(|v| v.as_u64()).unwrap_or(0);
                let entry_type = if is_dir {
                    EntryType::Directory
                } else {
                    EntryType::File
                };
                Ok(ResourceResponse::Metadata {
                    size,
                    entry_type,
                    modified,
                })
            }
            ResourceAction::Mkdir => Ok(ResourceResponse::Created),
            ResourceAction::Exists => {
                let exists = data
                    .and_then(|d| d.get("exists").and_then(|v| v.as_bool()))
                    .unwrap_or(false);
                Ok(ResourceResponse::Exists(exists))
            }
        }
    }
}

#[async_trait::async_trait]
impl Provider for CarrierServiceProvider {
    async fn handle(&self, request: ResourceRequest) -> Result<ResourceResponse, ProviderError> {
        let action = request.action;
        let raw_req = Self::to_raw_request(&request);
        let raw_resp = self.send_raw(&raw_req).await?;
        Self::to_resource_response(action, raw_resp)
    }

    fn schemes(&self) -> Vec<&'static str> {
        vec![self.scheme]
    }

    fn name(&self) -> &'static str {
        "carrier-service-provider"
    }

    async fn send_raw(
        &self,
        request: &serde_json::Value,
    ) -> Result<serde_json::Value, ProviderError> {
        let bridge = Arc::clone(&self.bridge);
        let request = request.clone();
        tokio::task::spawn_blocking(move || bridge.send_raw_blocking(&request))
            .await
            .map_err(|e| {
                ProviderError::Provider(format!("carrier service bridge task join failed: {e}"))
            })?
    }
}

#[cfg(all(
    test,
    not(elastos_unsupported_os_check),
    any(target_os = "linux", target_os = "macos")
))]
mod checked_start_tests {
    use super::CarrierServiceProvider;
    use elastos_runtime::provider::Provider;
    use sha2::Digest;
    use std::path::{Path, PathBuf};

    const SERVICE: &str = "carrier-service";
    const SERVICE_SCRIPT: &[u8] = br#"#!/bin/sh
while IFS= read -r line; do
printf x >> "$REQUESTS"
printf '%s\n' '{"status":"ok"}'
done
"#;
    const SWAPPED_SCRIPT: &[u8] = br#"#!/bin/sh
printf x >> "$REQUESTS"
printf '%s\n' '{"status":"ok"}'
"#;

    fn home() -> (tempfile::TempDir, PathBuf) {
        let root = tempfile::tempdir().unwrap();
        let data = std::fs::canonicalize(root.path()).unwrap();
        (root, data)
    }

    fn service_path(data: &Path) -> PathBuf {
        data.join("capsules").join(SERVICE).join(SERVICE)
    }

    fn install_signed(data: &Path, script: &[u8]) -> PathBuf {
        // Pack the Carrier record with the executable before signing the fixture.
        let binary = service_path(data);
        let folder = binary.parent().unwrap();
        std::fs::create_dir_all(folder).unwrap();
        let digest = hex::encode(sha2::Sha256::digest(script));
        let publisher = crate::installed_release::tests::test_install_key();
        let creator = crate::crypto::encode_signing_key_did(&publisher);
        let record =
            crate::bundle_start_tests::module_record(SERVICE, &creator, &digest, &publisher);
        std::fs::write(folder.join("record.json"), record).unwrap();
        let mut manifest =
            crate::setup::release_closure_tests::supervisor_carrier_manifest(SERVICE);
        manifest["provides"] = "elastos://carrier/*".into();
        manifest["authority"] = serde_json::json!({
            "reason": "Fixture for signed Carrier service start",
            "capabilities": [{
                "resource": "elastos://carrier/*",
                "actions": ["execute"],
                "operations": ["ping"]
            }],
            "audit_events": ["carrier.fixture"]
        });
        crate::setup::release_closure_tests::install_supervisor_capsules(
            data,
            &[manifest],
            Some(script),
        );
        binary
    }

    fn provider(data: &Path, binary: &Path, requests: &Path) -> CarrierServiceProvider {
        CarrierServiceProvider::new(
            "carrier",
            binary.to_path_buf(),
            data.to_path_buf(),
            SERVICE.to_string(),
            vec![("REQUESTS".into(), requests.display().to_string())],
            serde_json::json!({}),
        )
    }

    async fn check_frame_refusal(script: &[u8], expected: &str) -> std::time::Duration {
        let (_root, data) = home();
        let binary = install_signed(&data, script);
        let pid_file = data.join("pid");
        let service = provider(&data, &binary, &pid_file);
        let start = std::time::Instant::now();
        let result = service.send_raw(&serde_json::json!({"op":"ping"})).await;
        let elapsed = start.elapsed();
        assert!(
            elapsed < super::CARRIER_SERVICE_READ_TIMEOUT + std::time::Duration::from_secs(3),
            "read took {elapsed:?}"
        );
        let error = result.unwrap_err().to_string();
        assert!(error.contains(expected), "{error}");
        assert!(service.bridge.io.lock().unwrap().is_none());
        let pid = std::fs::read_to_string(pid_file)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        // A live child returns 0 and a zombie returns its PID. Only a reaped child is gone.
        assert_eq!(
            unsafe { libc::waitpid(pid, std::ptr::null_mut(), libc::WNOHANG) },
            -1
        );
        assert_eq!(
            std::io::Error::last_os_error().raw_os_error(),
            Some(libc::ECHILD)
        );
        elapsed
    }

    fn read_process_group_pids(pid_file: &Path) -> (libc::pid_t, libc::pid_t) {
        let text = std::fs::read_to_string(pid_file).unwrap();
        let mut parts = text.split_whitespace();
        let shell_pid: libc::pid_t = parts.next().unwrap().parse().unwrap();
        let child_pid: libc::pid_t = parts.next().unwrap().parse().unwrap();
        (shell_pid, child_pid)
    }

    fn assert_process_group_reaped(shell_pid: libc::pid_t, child_pid: libc::pid_t) {
        // A live child returns 0 and a zombie returns its PID. Only a reaped child is gone.
        assert_eq!(
            unsafe { libc::waitpid(shell_pid, std::ptr::null_mut(), libc::WNOHANG) },
            -1
        );
        assert_eq!(
            std::io::Error::last_os_error().raw_os_error(),
            Some(libc::ECHILD)
        );
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        let mut child_gone = false;
        while std::time::Instant::now() < deadline {
            if unsafe { libc::kill(child_pid, 0) } == -1
                && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
            {
                child_gone = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        if !child_gone {
            unsafe {
                libc::kill(child_pid, libc::SIGKILL);
            }
        }
        assert!(
            child_gone,
            "service grandchild {child_pid} survived process-group kill"
        );
    }

    /// After a separate init exchange, the first ordinary reply and a partial
    /// next frame arrive in one chunk. The caller waits 0.6T before the second
    /// request; that buffered leftover must keep the observation time from the
    /// first reply's read instead of receiving a fresh 15 s deadline. Unlike
    /// `carrier_multi_frame_single_chunk`, which packs init, a complete reply,
    /// and a partial reply into one initial chunk, this isolates observation
    /// time carried across two ordinary request exchanges after a refill.
    #[tokio::test]
    async fn carrier_cross_exchange_buffered_observation_time() {
        let (_root, data) = home();
        let binary = install_signed(
            &data,
            br#"#!/bin/sh
echo $$ > "$REQUESTS"
read -r init
printf '{"status":"ok"}\n'
read -r request
printf '{"status":"ok"}\n{"status":'
exec sleep 60
"#,
        );
        let pid_file = data.join("pid");
        let service = provider(&data, &binary, &pid_file);
        let first = service
            .send_raw(&serde_json::json!({"op":"ping"}))
            .await
            .unwrap();
        assert_eq!(first["status"], "ok");
        std::thread::sleep(super::CARRIER_SERVICE_READ_TIMEOUT.mul_f32(0.6));
        let start = std::time::Instant::now();
        let result = service.send_raw(&serde_json::json!({"op":"ping"})).await;
        let elapsed = start.elapsed();
        let error = result.unwrap_err().to_string();
        assert!(error.contains("timed out"), "{error}");
        assert!(
            elapsed >= super::CARRIER_SERVICE_READ_TIMEOUT.mul_f32(0.3),
            "timed out too soon: {elapsed:?}"
        );
        assert!(
            elapsed < super::CARRIER_SERVICE_READ_TIMEOUT.mul_f32(0.6),
            "leftover after the previous reply got a fresh deadline: {elapsed:?}"
        );
        assert!(service.bridge.io.lock().unwrap().is_none());
        let pid = std::fs::read_to_string(pid_file)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        assert_eq!(
            unsafe { libc::waitpid(pid, std::ptr::null_mut(), libc::WNOHANG) },
            -1
        );
        assert_eq!(
            std::io::Error::last_os_error().raw_os_error(),
            Some(libc::ECHILD)
        );
    }

    #[tokio::test]
    async fn frame_limit_stops_oversized_init_before_eof() {
        check_frame_refusal(
            br#"#!/bin/sh
echo $$ > "$REQUESTS"
read -r init
printf '%1048577s' ''
exec sleep 21
"#,
            "too large",
        )
        .await;
    }

    #[tokio::test]
    async fn frame_limit_times_out_during_partial_reply() {
        let elapsed = check_frame_refusal(
            br#"#!/bin/sh
echo $$ > "$REQUESTS"
read -r init
printf 'ready\n{"status":"ok"}\n'
read -r request
printf '{"status":"ok"}'
exec sleep 21
"#,
            "timed out",
        )
        .await;
        assert!(
            elapsed >= super::CARRIER_SERVICE_READ_TIMEOUT,
            "timed out too soon: {elapsed:?}"
        );
    }

    #[tokio::test]
    async fn frame_limit_timeout_kills_service_process_group() {
        let (_root, data) = home();
        let binary = install_signed(
            &data,
            br#"#!/bin/sh
read -r init
printf '{"status":"ok"}\n'
read -r request
printf '{"status":"ok"}'
sleep 21 &
printf '%s %s\n' "$$" "$!" > "$REQUESTS"
wait
"#,
        );
        let pid_file = data.join("pids");
        let service = provider(&data, &binary, &pid_file);
        let start = std::time::Instant::now();
        let result = service.send_raw(&serde_json::json!({"op":"ping"})).await;
        let elapsed = start.elapsed();
        assert!(
            elapsed >= super::CARRIER_SERVICE_READ_TIMEOUT,
            "timed out too soon: {elapsed:?}"
        );
        assert!(
            elapsed < super::CARRIER_SERVICE_READ_TIMEOUT + std::time::Duration::from_secs(3),
            "read took {elapsed:?}"
        );
        let error = result.unwrap_err().to_string();
        assert!(error.contains("timed out"), "{error}");
        let (shell_pid, child_pid) = read_process_group_pids(&pid_file);
        assert_process_group_reaped(shell_pid, child_pid);
    }

    #[test]
    fn frame_limit_rejects_reply_finished_after_deadline() {
        // The wait returns at once, then the read itself outlasts the deadline.
        struct SlowRead(Option<&'static [u8]>);
        impl std::io::Read for SlowRead {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                let Some(payload) = self.0.take() else {
                    return Ok(0);
                };
                std::thread::sleep(std::time::Duration::from_millis(300));
                buf[..payload.len()].copy_from_slice(payload);
                Ok(payload.len())
            }
        }
        impl super::FrameRead for SlowRead {
            fn wait_readable(
                &mut self,
                _deadline: Option<std::time::Instant>,
            ) -> std::io::Result<()> {
                Ok(())
            }
        }
        let mut reader = super::SyncFrameReader::new(SlowRead(Some(b"{\"status\":\"ok\"}\n")));
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(100);
        let res = super::read_carrier_line(&mut reader, deadline);
        let error = res.unwrap_err().to_string();
        assert!(error.contains("timed out"), "{error}");
    }

    #[test]
    fn frame_limit_retries_interrupted_fill_buf() {
        struct InterruptedOnce {
            interrupted: bool,
            payload: &'static [u8],
            offset: usize,
        }
        impl std::io::Read for InterruptedOnce {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                if !self.interrupted {
                    self.interrupted = true;
                    return Err(std::io::Error::from(std::io::ErrorKind::Interrupted));
                }
                let remaining = &self.payload[self.offset..];
                let take = remaining.len().min(buf.len());
                buf[..take].copy_from_slice(&remaining[..take]);
                self.offset += take;
                Ok(take)
            }
        }

        impl super::FrameRead for InterruptedOnce {
            fn wait_readable(
                &mut self,
                _deadline: Option<std::time::Instant>,
            ) -> std::io::Result<()> {
                Ok(())
            }
        }
        let mut reader = super::SyncFrameReader::new(InterruptedOnce {
            interrupted: false,
            payload: b"{\"status\":\"ok\"}\n",
            offset: 0,
        });
        let deadline = std::time::Instant::now() + super::CARRIER_SERVICE_READ_TIMEOUT;
        let line = super::read_carrier_line(&mut reader, deadline).unwrap();
        assert_eq!(line, b"{\"status\":\"ok\"}\n");
    }

    #[test]
    fn frame_limit_retains_at_most_one_mib() {
        let (_root, data) = home();
        let binary = install_signed(&data, b"#!/bin/sh\nprintf '%2097152s' ''\n");
        let service = provider(&data, &binary, &data.join("requests"));
        let mut io = service.bridge.spawn().unwrap();
        let result =
            io.read_response_line(std::time::Instant::now() + super::CARRIER_SERVICE_READ_TIMEOUT);
        let reader = io.reader.as_ref().expect("stdout reader");
        let peak_len = reader.last_frame_peak_len();
        let peak_cap = reader.last_frame_peak_capacity();
        assert!(
            peak_len > 1_048_576 - elastos_common::bounded_line::READ_BUF_BYTES,
            "framing buffer peak {peak_len} did not reflect accumulation up to the 1 MiB cap"
        );
        assert!(peak_len <= 1_048_576, "retained {peak_len} bytes");
        assert!(
            peak_cap <= 1_048_576,
            "framing buffer capacity {peak_cap} exceeded 1 MiB"
        );
        assert!(
            peak_cap >= peak_len,
            "capacity {peak_cap} below len {peak_len}"
        );
        assert_eq!(
            result.unwrap_err().to_string(),
            "provider error: service response too large (max 1 MiB)"
        );
    }

    #[tokio::test]
    async fn frame_limit_reaps_rejected_init_and_truncated_reply() {
        check_frame_refusal(
            br#"#!/bin/sh
echo $$ > "$REQUESTS"
read -r init
printf '{"status":"error"}\n'
"#,
            r#"service init rejected: {"status":"error"}"#,
        )
        .await;
        check_frame_refusal(
            br#"#!/bin/sh
echo $$ > "$REQUESTS"
read -r init
printf '{"status":"ok"}\n'
read -r request
printf '{"status":"ok"}'
"#,
            "service response ended before newline",
        )
        .await;
    }

    #[tokio::test]
    async fn frame_limit_accepts_full_wire_line_after_buffered_noise() {
        let (_root, data) = home();
        let binary = install_signed(
            &data,
            r#"#!/bin/sh
read -r init
printf 'ready\n{"status":"ok"}\n'
read -r request
printf '%1048575s\n' '{"status":"ok","data":{"name":"A B: 🌏"}}'
"#
            .as_bytes(),
        );
        let service = provider(&data, &binary, &data.join("requests"));
        let reply = service
            .send_raw(&serde_json::json!({"op":"ping"}))
            .await
            .unwrap();
        assert_eq!(reply["data"]["name"], "A B: 🌏");
    }

    #[tokio::test]
    async fn frame_limit_reaps_invalid_utf8_and_oversized_reply() {
        for (reply, error) in [
            (
                "printf '\\377\\n'",
                "service response contains invalid UTF-8",
            ),
            (
                "printf '%1048576s\\n' ''",
                "service response too large (max 1 MiB)",
            ),
            ("exit 0", "service closed stdout"),
        ] {
            let script = format!("#!/bin/sh\necho $$ > \"$REQUESTS\"\nread -r init\necho '{{\"status\":\"ok\"}}'\nread -r request\n{reply}\n");
            check_frame_refusal(script.as_bytes(), error).await;
        }
    }

    #[tokio::test]
    async fn swapped_bytes_after_admission_make_zero_service_requests() {
        let (_root, data) = home();
        let binary = install_signed(&data, SERVICE_SCRIPT);
        let admitted = data.join("admitted-requests");
        let started = provider(&data, &binary, &admitted);
        let response = started
            .send_raw(&serde_json::json!({"op": "ping"}))
            .await
            .unwrap();
        assert_eq!(response["status"], "ok");
        assert_eq!(std::fs::read(&admitted).unwrap(), b"xx");
        drop(started);

        let swapped = data.join("swapped-requests");
        crate::test_support::write_from_child(&binary, SWAPPED_SCRIPT, 0o755);
        let error = provider(&data, &binary, &swapped)
            .send_raw(&serde_json::json!({"op": "ping"}))
            .await
            .unwrap_err();
        assert!(error.to_string().contains("bundle_cid_mismatch"), "{error}");
        assert!(error.to_string().contains("differs"), "{error}");
        assert!(!swapped.exists(), "swapped service handled a request");
    }

    #[tokio::test]
    async fn lazy_carrier_start_and_respawn_check_capsule_bytes() {
        for respawn in [false, true] {
            let (_root, data) = home();
            let binary = install_signed(&data, SERVICE_SCRIPT);
            let requests = data.join("requests");
            let service = provider(&data, &binary, &requests);
            let ping = serde_json::json!({"op": "ping"});
            if respawn {
                assert_eq!(service.send_raw(&ping).await.unwrap()["status"], "ok");
                assert_eq!(std::fs::read(&requests).unwrap(), b"xx");
                // Lost pipes make the next request enter the normal spawn path.
                *service.bridge.io.lock().unwrap() = None;
            }
            let manifest = binary.with_file_name("capsule.json");
            let mut bytes = std::fs::read(&manifest).unwrap();
            // Keep the executable and the signed native digest intact.
            bytes.push(b' ');
            std::fs::write(&manifest, bytes).unwrap();
            let error = service.send_raw(&ping).await.unwrap_err();
            assert!(error.to_string().contains("bundle_cid_mismatch"), "{error}");
            if respawn {
                assert_eq!(std::fs::read(&requests).unwrap(), b"xx");
            } else {
                assert!(
                    !requests.exists(),
                    "the service started after its capsule changed"
                );
            }
        }
    }

    #[tokio::test]
    async fn source_home_dev_mode_makes_zero_service_requests() {
        let (_root, data) = home();
        std::fs::write(data.join("config.toml"), "dev_mode = true\n").unwrap();
        let binary = service_path(&data);
        std::fs::create_dir_all(binary.parent().unwrap()).unwrap();
        crate::test_support::write_from_child(&binary, SERVICE_SCRIPT, 0o755);
        let requests = data.join("dev-requests");
        let error = provider(&data, &binary, &requests)
            .send_raw(&serde_json::json!({"op": "ping"}))
            .await
            .unwrap_err();
        assert!(error.to_string().contains("bundle_unsigned"), "{error}");
        assert!(!requests.exists());
    }

    #[test]
    fn carrier_policy_matches_security_claims() {
        use elastos_common::bounded_line::{
            CapMode, FramePolicy, IdlePolicy, OversizePolicy, READ_BUF_BYTES,
        };
        use std::time::Duration;

        let security_md = std::fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../SECURITY.md"),
        )
        .expect("read SECURITY.md");

        fn matches_security_doc(
            doc: &str,
            policy: &FramePolicy,
            write_timeout: Duration,
            read_buf_bytes: usize,
        ) -> bool {
            if policy.max_bytes == 0
                || !policy.max_bytes.is_multiple_of(1024 * 1024)
                || policy.frame_timeout.subsec_nanos() != 0
                || write_timeout.subsec_nanos() != 0
                || read_buf_bytes == 0
                || !read_buf_bytes.is_multiple_of(1024)
            {
                return false;
            }
            let Some(after) = doc.split_once("### I/O bridge line reads are bounded while reading")
            else {
                return false;
            };
            let section = after.1.split("\n### ").next().unwrap_or(after.1);
            let normalized = section.split_whitespace().collect::<Vec<_>>().join(" ");
            let expected_policy = format!(
                "An incomplete host-process service reply (`{:?}`, `{:?}`, `{:?}`, {} seconds, {} MiB of wire bytes)",
                policy.cap_mode,
                policy.idle_policy,
                policy.oversize_policy,
                policy.frame_timeout.as_secs(),
                policy.max_bytes / (1024 * 1024),
            );
            let expected_write = format!(
                "Stdin writes use the same {} second bound.",
                write_timeout.as_secs()
            );
            let expected_buf = format!("The owned {} KiB buffer", read_buf_bytes / 1024);
            normalized.contains(&expected_policy)
                && normalized.contains(&expected_write)
                && normalized.contains(&expected_buf)
        }

        // Independent literal checks matching SECURITY.md (not the module constants).
        assert_eq!(super::POLICY.max_bytes, 1_048_576);
        assert_eq!(super::POLICY.cap_mode, CapMode::WireIncludingNewline);
        assert_eq!(super::POLICY.frame_timeout, Duration::from_secs(15));
        assert_eq!(super::POLICY.idle_policy, IdlePolicy::UseFrameDeadline);
        assert_eq!(
            super::POLICY.oversize_policy,
            OversizePolicy::FailImmediately
        );
        assert_eq!(
            super::CARRIER_SERVICE_WRITE_TIMEOUT,
            Duration::from_secs(15)
        );
        assert_eq!(READ_BUF_BYTES, 8 * 1024);

        assert!(matches_security_doc(
            &security_md,
            &super::POLICY,
            super::CARRIER_SERVICE_WRITE_TIMEOUT,
            READ_BUF_BYTES,
        ));
        // Self-test: drift in either code or SECURITY.md fails the check.
        assert!(!matches_security_doc(
            &security_md,
            &FramePolicy {
                frame_timeout: Duration::from_secs(16),
                ..super::POLICY
            },
            super::CARRIER_SERVICE_WRITE_TIMEOUT,
            READ_BUF_BYTES,
        ));
        assert!(!matches_security_doc(
            &security_md,
            &FramePolicy {
                max_bytes: 2 * 1_048_576,
                ..super::POLICY
            },
            super::CARRIER_SERVICE_WRITE_TIMEOUT,
            READ_BUF_BYTES,
        ));
        assert!(!matches_security_doc(
            &security_md,
            &super::POLICY,
            Duration::from_secs(16),
            READ_BUF_BYTES,
        ));
        assert!(!matches_security_doc(
            &security_md.replace(
                "15 seconds, 1 MiB of wire bytes",
                "30 seconds, 1 MiB of wire bytes",
            ),
            &super::POLICY,
            super::CARRIER_SERVICE_WRITE_TIMEOUT,
            READ_BUF_BYTES,
        ));
    }

    #[tokio::test]
    async fn carrier_stalled_stdin_write_times_out_and_reaps() {
        let (_root, data) = home();
        let binary = install_signed(
            &data,
            br#"#!/bin/sh
sleep 60 </dev/null >/dev/null 2>&1 &
printf '%s %s\n' "$$" "$!" > "$REQUESTS"
read -r init
printf '{"status":"ok"}\n'
exec sleep 60
"#,
        );
        let pid_file = data.join("pid");
        let service = provider(&data, &binary, &pid_file);
        let payload = "x".repeat(256 * 1024);
        let start = std::time::Instant::now();
        let result = service
            .send_raw(&serde_json::json!({"op":"ping","pad": payload}))
            .await;
        let elapsed = start.elapsed();
        let error = result.unwrap_err().to_string();
        assert!(
            error.contains("timed out writing") || error.contains("write"),
            "{error}"
        );
        assert!(
            elapsed < super::CARRIER_SERVICE_WRITE_TIMEOUT + std::time::Duration::from_secs(3),
            "{elapsed:?}"
        );
        assert!(service.bridge.io.lock().unwrap().is_none());
        let (shell_pid, child_pid) = read_process_group_pids(&pid_file);
        assert_process_group_reaped(shell_pid, child_pid);
    }

    #[tokio::test]
    async fn carrier_poisoned_lock_still_reaps_child() {
        let (_root, data) = home();
        let binary = install_signed(
            &data,
            br#"#!/bin/sh
sleep 60 </dev/null >/dev/null 2>&1 &
printf '%s %s\n' "$$" "$!" > "$REQUESTS"
while IFS= read -r line; do
printf '%s\n' '{"status":"ok"}'
done
"#,
        );
        let pid_file = data.join("pid");
        let service = provider(&data, &binary, &pid_file);
        service
            .send_raw(&serde_json::json!({"op":"ping"}))
            .await
            .unwrap();
        let (shell_pid, child_pid) = read_process_group_pids(&pid_file);
        assert_eq!(
            unsafe { libc::kill(child_pid, 0) },
            0,
            "service grandchild {child_pid} must be running before drop"
        );
        let bridge = std::sync::Arc::clone(&service.bridge);
        let poisoned = std::thread::spawn(move || {
            let _guard = bridge.io.lock().unwrap();
            panic!("poison carrier session lock");
        });
        assert!(poisoned.join().is_err());
        drop(service);
        assert_process_group_reaped(shell_pid, child_pid);
    }

    #[tokio::test]
    async fn carrier_poisoned_lock_refuses_request_and_discards_session() {
        let (_root, data) = home();
        let binary = install_signed(
            &data,
            br#"#!/bin/sh
sleep 60 </dev/null >/dev/null 2>&1 &
printf '%s %s\n' "$$" "$!" > "$REQUESTS"
while IFS= read -r line; do
printf '%s\n' '{"status":"ok"}'
done
"#,
        );
        let pid_file = data.join("pid");
        let service = provider(&data, &binary, &pid_file);
        service
            .send_raw(&serde_json::json!({"op":"ping"}))
            .await
            .unwrap();
        let (shell_pid, child_pid) = read_process_group_pids(&pid_file);
        assert_eq!(
            unsafe { libc::kill(child_pid, 0) },
            0,
            "service grandchild {child_pid} must be running before poison refusal"
        );
        let bridge = std::sync::Arc::clone(&service.bridge);
        let poisoned = std::thread::spawn(move || {
            let _guard = bridge.io.lock().unwrap();
            panic!("poison carrier session lock");
        });
        assert!(poisoned.join().is_err());
        let error = service
            .send_raw(&serde_json::json!({"op":"ping"}))
            .await
            .unwrap_err()
            .to_string();
        assert_eq!(
            error,
            "provider error: carrier service bridge mutex poisoned"
        );
        assert!(service.bridge.io.is_poisoned());
        assert!(service
            .bridge
            .io
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .is_none());
        assert_process_group_reaped(shell_pid, child_pid);
        // Subsequent requests stay refused and do not respawn a child.
        let second = service
            .send_raw(&serde_json::json!({"op":"ping"}))
            .await
            .unwrap_err()
            .to_string();
        assert_eq!(
            second,
            "provider error: carrier service bridge mutex poisoned"
        );
        assert!(service
            .bridge
            .io
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .is_none());
    }

    #[tokio::test]
    async fn carrier_session_replacement_reaps_previous_child() {
        let (_root, data) = home();
        let binary = install_signed(
            &data,
            br#"#!/bin/sh
sleep 60 </dev/null >/dev/null 2>&1 &
printf '%s %s\n' "$$" "$!" > "$REQUESTS"
while IFS= read -r line; do
printf '%s\n' '{"status":"ok"}'
done
"#,
        );
        let pid_file = data.join("pid");
        let service = provider(&data, &binary, &pid_file);
        service
            .send_raw(&serde_json::json!({"op":"ping"}))
            .await
            .unwrap();
        let (first_shell, first_child) = read_process_group_pids(&pid_file);
        assert_eq!(
            unsafe { libc::kill(first_child, 0) },
            0,
            "first service grandchild {first_child} must be running before replacement"
        );
        *service.bridge.io.lock().unwrap() = None;
        assert_process_group_reaped(first_shell, first_child);
        service
            .send_raw(&serde_json::json!({"op":"ping"}))
            .await
            .unwrap();
        let (second_shell, second_child) = read_process_group_pids(&pid_file);
        assert_ne!(second_shell, first_shell);
        assert_eq!(
            unsafe { libc::kill(second_child, 0) },
            0,
            "replacement service grandchild {second_child} must be running before drop"
        );
        drop(service);
        assert_process_group_reaped(second_shell, second_child);
    }

    /// Frame 1 completes on a refill that also starts Frame 2. Frame 2 then
    /// finishes after Frame 1's original deadline and before the refill deadline.
    #[tokio::test]
    async fn carrier_refill_provenance() {
        let (_root, data) = home();
        let binary = install_signed(
            &data,
            br#"#!/bin/sh
echo $$ > "$REQUESTS"
read -r init
printf '{"status":"ok"}\n'
read -r request
printf '{"status":"ok","n":1'
sleep 10.5
printf '}\n{"status":'
read -r request
sleep 9
printf '"ok","n":2}\n'
"#,
        );
        let pid_file = data.join("pid");
        let service = provider(&data, &binary, &pid_file);
        let first = service
            .send_raw(&serde_json::json!({"op":"ping"}))
            .await
            .unwrap();
        assert_eq!(first["n"], 1);
        let second = service
            .send_raw(&serde_json::json!({"op":"ping"}))
            .await
            .unwrap();
        assert_eq!(second["n"], 2);
    }

    /// One write carries the init reply, a complete first reply, and a partial
    /// second reply. After 0.6T the complete leftover must still be accepted
    /// and the partial leftover must time out from the original observation.
    #[tokio::test]
    async fn carrier_multi_frame_single_chunk() {
        let (_root, data) = home();
        let binary = install_signed(
            &data,
            br#"#!/bin/sh
echo $$ > "$REQUESTS"
read -r init
printf '{"status":"ok"}\n{"status":"ok","n":1}\n{"status":'
read -r request
read -r request
exec sleep 60
"#,
        );
        let pid_file = data.join("pid");
        let service = provider(&data, &binary, &pid_file);
        let first = service
            .send_raw(&serde_json::json!({"op":"ping"}))
            .await
            .unwrap();
        assert_eq!(first["n"], 1);
        std::thread::sleep(super::CARRIER_SERVICE_READ_TIMEOUT.mul_f32(0.6));
        let start = std::time::Instant::now();
        let result = service.send_raw(&serde_json::json!({"op":"ping"})).await;
        let elapsed = start.elapsed();
        let error = result.unwrap_err().to_string();
        assert!(error.contains("timed out"), "{error}");
        assert!(
            elapsed < super::CARRIER_SERVICE_READ_TIMEOUT.mul_f32(0.6),
            "partial leftover got a fresh deadline: {elapsed:?}"
        );
        assert!(service.bridge.io.lock().unwrap().is_none());
    }

    #[test]
    fn carrier_nonblocking_pipe_readiness_race() {
        use std::io::{Read as _, Write as _};
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::{mpsc, Arc};

        struct ReadinessRacePipe {
            fd: super::NonBlockingFd<std::io::PipeReader>,
            drain: super::NonBlockingFd<std::io::PipeReader>,
            trigger: Option<mpsc::Sender<()>>,
            wakeups: Arc<AtomicUsize>,
            would_blocks_after_wakeup: Arc<AtomicUsize>,
            just_woke: bool,
        }

        impl std::io::Read for ReadinessRacePipe {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                let result = self.fd.read(buf);
                if self.just_woke {
                    self.just_woke = false;
                    if let Err(ref error) = result {
                        if error.kind() == std::io::ErrorKind::WouldBlock {
                            self.would_blocks_after_wakeup
                                .fetch_add(1, Ordering::SeqCst);
                        }
                    }
                }
                result
            }
        }

        impl super::FrameRead for ReadinessRacePipe {
            fn wait_readable(
                &mut self,
                deadline: Option<std::time::Instant>,
            ) -> std::io::Result<()> {
                let armed = self.trigger.take();
                if let Some(tx) = armed.as_ref() {
                    let _ = tx.send(());
                }
                self.fd.wait_readable(deadline)?;
                if armed.is_some() {
                    let mut byte = [0u8; 1];
                    assert_eq!(
                        self.drain.read(&mut byte).unwrap(),
                        1,
                        "synthetic wakeup byte must be drained before read"
                    );
                    self.wakeups.fetch_add(1, Ordering::SeqCst);
                    self.just_woke = true;
                }
                Ok(())
            }
        }

        let (read, mut write) = std::io::pipe().unwrap();
        let drain = super::NonBlockingFd::new(read.try_clone().unwrap()).unwrap();
        let fd = super::NonBlockingFd::new(read).unwrap();
        let (trigger_tx, trigger_rx) = mpsc::channel();
        let (done_tx, done_rx) = mpsc::channel();
        let wakeups = Arc::new(AtomicUsize::new(0));
        let would_blocks = Arc::new(AtomicUsize::new(0));
        let feeder = std::thread::spawn(move || {
            if trigger_rx
                .recv_timeout(std::time::Duration::from_secs(2))
                .is_ok()
            {
                std::thread::sleep(std::time::Duration::from_millis(200));
                let _ = write.write_all(b"x");
            }
            let _ = done_rx.recv_timeout(std::time::Duration::from_secs(2));
            drop(write);
        });
        let mut reader = super::SyncFrameReader::new(ReadinessRacePipe {
            fd,
            drain,
            trigger: Some(trigger_tx),
            wakeups: wakeups.clone(),
            would_blocks_after_wakeup: would_blocks.clone(),
            just_woke: false,
        });
        let start = std::time::Instant::now();
        let deadline = start + std::time::Duration::from_millis(400);
        let error = super::read_carrier_line(&mut reader, deadline)
            .unwrap_err()
            .to_string();
        let elapsed = start.elapsed();
        let _ = done_tx.send(());
        drop(reader);
        feeder.join().unwrap();
        assert!(error.contains("timed out"), "{error}");
        assert_eq!(wakeups.load(Ordering::SeqCst), 1);
        assert_eq!(would_blocks.load(Ordering::SeqCst), 1);
        assert!(
            elapsed >= std::time::Duration::from_millis(400),
            "{elapsed:?}"
        );
        assert!(
            elapsed < std::time::Duration::from_millis(560),
            "{elapsed:?}"
        );
    }
}

#[cfg(all(
    test,
    any(
        elastos_unsupported_os_check,
        not(any(target_os = "linux", target_os = "macos"))
    )
))]
mod unsupported_os_tests {
    use super::CarrierServiceProvider;
    use elastos_runtime::provider::{Provider, ResourceAction, ResourceRequest};
    use std::path::PathBuf;

    #[tokio::test]
    async fn carrier_service_unsupported_platform_refuses_request() {
        let service = CarrierServiceProvider::new(
            "carrier",
            PathBuf::from("/nonexistent/carrier-service"),
            PathBuf::from("/nonexistent"),
            "carrier-service".to_string(),
            Vec::new(),
            serde_json::json!({}),
        );
        let expected =
            "provider error: carrier service is unsupported on this platform; only macOS and Linux are supported";
        let error = service
            .send_raw(&serde_json::json!({"op": "ping"}))
            .await
            .unwrap_err()
            .to_string();
        assert_eq!(error, expected);
        let handle_error = service
            .handle(ResourceRequest {
                uri: "carrier://ping".to_string(),
                _scheme: "carrier".to_string(),
                path: "ping".to_string(),
                _capsule_id: "test".to_string(),
                action: ResourceAction::Read,
                content: None,
                recursive: false,
            })
            .await
            .unwrap_err()
            .to_string();
        assert_eq!(handle_error, expected);
    }
}
