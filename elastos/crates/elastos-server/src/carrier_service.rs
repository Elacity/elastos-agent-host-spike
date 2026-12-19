//! Carrier-plane service bridge for host-process provider capsules.
//!
//! Carrier services are explicit host-plane exceptions for providers whose
//! contract fundamentally depends on host networking or host integration.
//! When a capsule declares `permissions.host_process: true`, Runtime may run it
//! directly on the host while preserving the same line-delimited JSON provider
//! contract exposed by VM-backed providers. Callers still see provider/resource
//! semantics, not host process or transport details.

use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::setup::verified_executable::VerifiedExecutable;
use elastos_runtime::provider::{
    EntryType, Provider, ProviderError, ResourceAction, ResourceEntry, ResourceRequest,
    ResourceResponse,
};

struct ChildIo {
    reader: BufReader<std::process::ChildStdout>,
    writer: std::process::ChildStdin,
}

const CARRIER_SERVICE_READ_TIMEOUT: Duration = Duration::from_secs(15);

struct CarrierServiceBridge {
    init_config: serde_json::Value,
    io: Mutex<Option<ChildIo>>,
    binary_path: PathBuf,
    data_dir: PathBuf,
    component: String,
    env_vars: Vec<(String, String)>,
    child: Mutex<Option<(Child, VerifiedExecutable)>>,
}

impl CarrierServiceBridge {
    fn refused(error: anyhow::Error) -> ProviderError {
        ProviderError::Provider(format!("carrier service executable refused: {error:#}"))
    }

    #[cfg(unix)]
    fn new(
        binary_path: PathBuf,
        data_dir: PathBuf,
        component: String,
        env_vars: Vec<(String, String)>,
        init_config: serde_json::Value,
    ) -> Self {
        Self {
            init_config,
            io: Mutex::new(None),
            binary_path,
            data_dir,
            component,
            env_vars,
            child: Mutex::new(None),
        }
    }

    fn spawn(&self) -> Result<ChildIo, ProviderError> {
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
        for (k, v) in &self.env_vars {
            cmd.env(k, v);
        }
        prepared
            .attach_std(&mut cmd, false)
            .map_err(Self::refused)?;
        let mut child = cmd.spawn().map_err(|e| {
            ProviderError::Provider(format!(
                "failed to spawn carrier service '{}': {}",
                self.binary_path.display(),
                e
            ))
        })?;

        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| ProviderError::Provider("carrier service stdin unavailable".into()))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| ProviderError::Provider("carrier service stdout unavailable".into()))?;

        if let Ok(mut guard) = self.child.lock() {
            *guard = Some((child, prepared));
        }

        Ok(ChildIo {
            reader: BufReader::new(stdout),
            writer: stdin,
        })
    }

    fn send_raw_blocking(
        &self,
        request: &serde_json::Value,
    ) -> Result<serde_json::Value, ProviderError> {
        let mut guard = self
            .io
            .lock()
            .map_err(|_| ProviderError::Provider("carrier service bridge mutex poisoned".into()))?;

        if guard.is_none() {
            *guard = Some(self.spawn()?);
            let io = guard.as_mut().unwrap();
            // Send init message.
            let init_req = serde_json::json!({
                "op": "init",
                "config": self.init_config.clone()
            });
            let init_resp = Self::send_line_and_read_json(io, &init_req).map_err(|e| {
                *guard = None;
                ProviderError::Provider(format!("carrier service init failed: {e}"))
            })?;
            let init_ok = init_resp
                .get("status")
                .and_then(|v| v.as_str())
                .map(|s| s == "ok")
                .unwrap_or(false);
            if !init_ok {
                *guard = None;
                return Err(ProviderError::Provider(format!(
                    "carrier service init rejected: {}",
                    init_resp
                )));
            }
            tracing::info!(
                "carrier service '{}' initialized",
                self.binary_path.display()
            );
        }

        let io = guard
            .as_mut()
            .ok_or_else(|| ProviderError::Provider("carrier service bridge unavailable".into()))?;

        match Self::send_line_and_read_json(io, request) {
            Ok(v) => Ok(v),
            Err(e) => {
                *guard = None;
                Err(e)
            }
        }
    }

    fn send_line_and_read_json(
        io: &mut ChildIo,
        request: &serde_json::Value,
    ) -> Result<serde_json::Value, ProviderError> {
        let payload = serde_json::to_string(request)
            .map_err(|e| ProviderError::Provider(format!("serialize failed: {e}")))?;
        io.writer
            .write_all(payload.as_bytes())
            .map_err(|e| ProviderError::Provider(format!("write failed: {e}")))?;
        io.writer
            .write_all(b"\n")
            .map_err(|e| ProviderError::Provider(format!("write newline failed: {e}")))?;
        io.writer
            .flush()
            .map_err(|e| ProviderError::Provider(format!("flush failed: {e}")))?;

        // Read response lines, skip non-JSON.
        let mut line = String::new();
        let deadline = std::time::Instant::now() + CARRIER_SERVICE_READ_TIMEOUT;
        for _ in 0..256 {
            if std::time::Instant::now() > deadline {
                return Err(ProviderError::Provider(
                    "timed out waiting for carrier service response".into(),
                ));
            }
            line.clear();
            let n = io
                .reader
                .read_line(&mut line)
                .map_err(|e| ProviderError::Provider(format!("read failed: {e}")))?;
            if n == 0 {
                return Err(ProviderError::Provider(
                    "carrier service closed stdout".into(),
                ));
            }
            if line.len() > 1_048_576 {
                return Err(ProviderError::Provider(
                    "carrier service response too large (max 1MB)".into(),
                ));
            }
            let trimmed = line.trim();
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
}

impl Drop for CarrierServiceBridge {
    fn drop(&mut self) {
        if let Ok(mut child_guard) = self.child.lock() {
            if let Some((child, _prepared)) = child_guard.as_mut() {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }
}

/// Carrier-plane provider that runs a capsule binary directly on the host.
pub struct CarrierServiceProvider {
    scheme: &'static str,
    bridge: Arc<CarrierServiceBridge>,
}

impl CarrierServiceProvider {
    #[cfg(unix)]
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

#[cfg(all(test, unix))]
mod checked_start_tests {
    use super::CarrierServiceProvider;
    use elastos_runtime::provider::Provider;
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
        let manifest = crate::setup::release_closure_tests::supervisor_carrier_manifest(SERVICE);
        crate::setup::release_closure_tests::install_supervisor_capsules(
            data,
            &[manifest],
            Some(script),
        );
        service_path(data)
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

    async fn check_frame_refusal(script: &[u8], expected: &str) {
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
        check_frame_refusal(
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
}
