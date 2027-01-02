//! Exit configuration parser shared by the provider and Runtime startup.
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::net::IpAddr;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::time::{Duration, Instant};
use url::Url;

#[path = "../../../elastos/crates/elastos-common/src/public_ip.rs"]
mod public_ip;

pub const DEFAULT_REMOTE_CARRIER_EXIT_SERVICE: &str = "elastos://exit/open_stream";
pub const REMOTE_EXIT_QUOTA_MESSAGE: &str = "Remote Carrier Exit active stream quota is exhausted";
pub const REMOTE_EXIT_DENIED_MESSAGE: &str =
    "Remote Carrier Exit is not permitted for this principal";
pub const REMOTE_EXIT_EXPIRED_MESSAGE: &str = "Remote Carrier Exit grant is expired";
const MAX_CARRIER_CONNECT_TICKET_BYTES: usize = 8192;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExitConfig {
    #[serde(default)]
    pub backends: Vec<ExitBackendConfig>,
    #[serde(default)]
    pub remote_carrier_exits: Vec<RemoteCarrierExitConfig>,
    #[serde(default = "default_timeout_secs")]
    pub timeout_secs: u64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExitBackendConfig {
    pub id: String,
    pub kind: ExitBackendKind,
    pub allowed_hosts: Vec<String>,
    #[serde(default)]
    pub allowed_schemes: Vec<String>,
    #[serde(default)]
    pub allowed_ports: Vec<u16>,
    #[serde(default)]
    pub allow_private_targets: bool,
    #[serde(default)]
    pub allowed_private_targets: Vec<PrivateTargetConfig>,
    #[serde(default = "default_max_body_bytes")]
    pub max_body_bytes: usize,
    #[serde(default)]
    pub adapter_ipc: Option<AdapterIpcConfig>,
    #[serde(default)]
    pub relay_ipc: Option<RelayIpcConfig>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PrivateTargetConfig {
    pub host: String,
    pub ports: Vec<u16>,
    #[serde(default)]
    pub schemes: Vec<String>,
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct RemoteCarrierExitConfig {
    pub id: String,
    pub grant_id: String,
    pub peer_did: String,
    #[serde(default = "default_remote_carrier_service")]
    pub carrier_service: String,
    pub allowed_principals: Vec<String>,
    pub allowed_hosts: Vec<String>,
    #[serde(default)]
    pub allowed_schemes: Vec<String>,
    #[serde(default)]
    pub allowed_ports: Vec<u16>,
    #[serde(default = "default_max_active_remote_streams")]
    pub max_active_streams: u64,
    #[serde(default)]
    pub max_active_streams_per_principal: Option<u64>,
    #[serde(default)]
    pub expires_at: Option<u64>,
    #[serde(default)]
    pub connect_ticket: Option<String>,
}

impl RemoteCarrierExitConfig {
    pub fn allows_target(&self, target: &Url) -> bool {
        let Some(host) = target.host_str() else {
            return false;
        };
        let host = host.trim_matches(['[', ']']).to_ascii_lowercase();
        let host_allowed = self.allowed_hosts.iter().any(|allowed| {
            let allowed = allowed.to_ascii_lowercase();
            if allowed == "*" {
                return true;
            }
            if let Some(suffix) = allowed.strip_prefix("*.") {
                host.ends_with(&format!(".{suffix}"))
            } else {
                host == allowed
            }
        });
        host_allowed
            && self.allows_scheme(target.scheme())
            && self.allows_port(target.port_or_known_default())
    }

    pub fn allows_scheme(&self, scheme: &str) -> bool {
        if self.allowed_schemes.is_empty() {
            return matches!(scheme, "tcp" | "tls");
        }
        self.allowed_schemes.iter().any(|allowed| allowed == scheme)
    }

    pub fn allows_port(&self, port: Option<u16>) -> bool {
        let Some(port) = port else {
            return false;
        };
        self.allowed_ports.is_empty() || self.allowed_ports.contains(&port)
    }

    pub fn allows_principal(&self, principal_id: Option<&str>) -> bool {
        let Some(principal_id) = principal_id else {
            return false;
        };
        self.allowed_principals
            .iter()
            .any(|allowed| allowed == "*" || allowed == principal_id)
    }

    pub fn is_expired(&self, now: u64) -> bool {
        self.expires_at
            .map(|expires_at| expires_at <= now)
            .unwrap_or(false)
    }

    pub fn state(&self, now: u64) -> &'static str {
        if self.is_expired(now) {
            "expired"
        } else {
            "active"
        }
    }

    pub fn max_active_streams_per_principal(&self) -> u64 {
        self.max_active_streams_per_principal
            .unwrap_or(self.max_active_streams)
    }
}

impl ExitBackendConfig {
    pub fn allows_target(&self, target: &Url) -> bool {
        if self.allows_private_target(target) {
            return true;
        }
        let Some(host) = target.host_str() else {
            return false;
        };
        let host = host.trim_matches(['[', ']']).to_ascii_lowercase();
        let host_allowed = self.allowed_hosts.iter().any(|allowed| {
            let allowed = allowed.to_ascii_lowercase();
            if allowed == "*" {
                return true;
            }
            if let Some(suffix) = allowed.strip_prefix("*.") {
                host.ends_with(&format!(".{suffix}"))
            } else {
                host == allowed
            }
        });
        host_allowed
            && self.allows_scheme(target.scheme())
            && self.allows_port(target.port_or_known_default())
    }

    pub fn allows_scheme(&self, scheme: &str) -> bool {
        if self.allowed_schemes.is_empty() {
            return match self.kind {
                ExitBackendKind::StreamRelay => matches!(scheme, "tcp" | "tls"),
                ExitBackendKind::HttpFetch => matches!(scheme, "http" | "https"),
            };
        }
        self.allowed_schemes.iter().any(|allowed| allowed == scheme)
    }

    pub fn allows_port(&self, port: Option<u16>) -> bool {
        let Some(port) = port else {
            return false;
        };
        self.allowed_ports.is_empty() || self.allowed_ports.contains(&port)
    }

    pub fn allows_private_target(&self, target: &Url) -> bool {
        let Some(host) = target.host_str() else {
            return false;
        };
        let Some(port) = target.port_or_known_default() else {
            return false;
        };
        let host = host.trim_matches(['[', ']']).to_ascii_lowercase();
        self.allowed_private_targets.iter().any(|private| {
            private
                .host
                .trim_matches(['[', ']'])
                .eq_ignore_ascii_case(&host)
                && private.ports.contains(&port)
                && (private.schemes.is_empty()
                    || private
                        .schemes
                        .iter()
                        .any(|scheme| scheme == target.scheme()))
        })
    }
}

#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ExitBackendKind {
    HttpFetch,
    StreamRelay,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AdapterIpcConfig {
    pub kind: AdapterIpcKind,
    pub path: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RelayIpcConfig {
    pub kind: RelayIpcKind,
    pub path: String,
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AdapterIpcKind {
    UnixSocket,
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RelayIpcKind {
    UnixSocket,
}

/// The Home owner binds one exact number. Preserve leading zeros and group boundaries.
#[derive(Default)]
pub struct ExitBinding(Option<String>);

impl ExitBinding {
    pub fn numbered(number: &str) -> Result<Self, String> {
        if number.len() > 32
            || !number.contains('-')
            || !number
                .split('-')
                .all(|group| !group.is_empty() && group.bytes().all(|b| b.is_ascii_digit()))
        {
            return Err("browser_exit_number requires digit groups separated by single dashes, up to 32 bytes".into());
        }
        Ok(Self(Some(number.to_owned())))
    }

    pub fn service(&self) -> String {
        match &self.0 {
            Some(number) => format!("elastos://exit:{number}/open_stream"),
            None => default_remote_carrier_service(),
        }
    }

    pub fn accepts(&self, service: &str) -> bool {
        service == DEFAULT_REMOTE_CARRIER_EXIT_SERVICE || service == self.service()
    }

    /// Only Runtime builds this envelope, after reading the separate Home setting.
    pub fn envelope(&self, config: Value) -> Value {
        match &self.0 {
            Some(number) => json!({"browser_exit_number":number,"exit_config":config}),
            None => config,
        }
    }
}

pub fn parse_provider_config(config: Value) -> Result<ExitConfig, String> {
    let envelope = config.get("extra").unwrap_or(&config);
    if envelope.get("browser_exit_number").is_none() {
        return parse_config(config);
    }
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct BoundConfig {
        browser_exit_number: String,
        exit_config: Value,
    }
    let bound: BoundConfig = serde_json::from_value(envelope.clone()).map_err(|e| e.to_string())?;
    let binding = ExitBinding::numbered(&bound.browser_exit_number)?;
    parse_bound_config(bound.exit_config, &binding)
}

pub fn parse_config(config: Value) -> Result<ExitConfig, String> {
    parse_bound_config(config, &ExitBinding::default())
}

fn parse_bound_config(config: Value, binding: &ExitBinding) -> Result<ExitConfig, String> {
    let mut config = match config.get("extra") {
        Some(extra) if extra.is_null() => json!({}),
        Some(extra) => extra.clone(),
        None if looks_like_bridge_provider_config(&config) => json!({}),
        None => config,
    };
    // Services previously stamped the local relay schema on provider config.
    // Accept that exact released mistake only for a remote-grant config; all
    // remaining fields still pass the strict provider parser.
    if config.get("schema").and_then(Value::as_str) == Some("elastos.browser.local-exit.config/v1")
        && config
            .get("remote_carrier_exits")
            .is_some_and(Value::is_array)
    {
        config
            .as_object_mut()
            .expect("config with fields is an object")
            .remove("schema");
    }
    let mut config = serde_json::from_value::<ExitConfig>(config).map_err(|err| err.to_string())?;
    if config.timeout_secs == 0 || config.timeout_secs > 60 {
        return Err("exit-provider timeout_secs must be between 1 and 60".to_string());
    }
    for backend in &config.backends {
        validate_backend(backend)?;
    }
    let mut ids = std::collections::BTreeSet::new();
    let mut grants = std::collections::BTreeSet::new();
    let mut usable = Vec::new();
    let mut refused = Vec::new();
    for exit in config.remote_carrier_exits {
        let mut copy = exit.clone();
        copy.carrier_service = default_remote_carrier_service();
        validate_remote_carrier_exit(&copy)?;
        let supported = supported_service(&exit.carrier_service, binding)?;
        if !ids.insert(copy.id) || !grants.insert(copy.grant_id) {
            return Err("remote Carrier Exit ids and grant ids must be unique".to_string());
        }
        if supported {
            usable.push(exit);
        } else {
            refused.push(exit.id);
        }
    }
    config.remote_carrier_exits = usable;
    report_refusals(&refused);
    Ok(config)
}

pub fn looks_like_bridge_provider_config(config: &Value) -> bool {
    config.get("base_path").is_some()
        || config.get("allowed_paths").is_some()
        || config.get("read_only").is_some()
        || config.get("encryption_key").is_some()
}

pub fn validate_backend(backend: &ExitBackendConfig) -> Result<(), String> {
    if !is_safe_id(&backend.id) {
        return Err("exit backend id must be a safe identifier".to_string());
    }
    if backend.allowed_hosts.is_empty() {
        return Err(format!(
            "exit backend '{}' must declare at least one allowed host",
            backend.id
        ));
    }
    if backend.max_body_bytes == 0 || backend.max_body_bytes > 1024 * 1024 {
        return Err(format!(
            "exit backend '{}' max_body_bytes must be between 1 and 1048576",
            backend.id
        ));
    }
    if let Some(adapter_ipc) = &backend.adapter_ipc {
        if backend.kind != ExitBackendKind::StreamRelay {
            return Err(format!(
                "exit backend '{}' adapter_ipc is only valid for stream_relay backends",
                backend.id
            ));
        }
        validate_adapter_ipc(adapter_ipc)?;
    }
    if let Some(relay_ipc) = &backend.relay_ipc {
        if backend.kind != ExitBackendKind::StreamRelay {
            return Err(format!(
                "exit backend '{}' relay_ipc is only valid for stream_relay backends",
                backend.id
            ));
        }
        if backend.adapter_ipc.is_none() {
            return Err(format!(
                "exit backend '{}' relay_ipc requires adapter_ipc",
                backend.id
            ));
        }
        validate_relay_ipc(relay_ipc)?;
    }
    if let (Some(adapter_ipc), Some(relay_ipc)) = (&backend.adapter_ipc, &backend.relay_ipc) {
        if adapter_ipc.path == relay_ipc.path {
            return Err(format!(
                "exit backend '{}' adapter_ipc and relay_ipc paths must differ",
                backend.id
            ));
        }
    }
    for host in &backend.allowed_hosts {
        validate_allowed_host(host)?;
    }
    for scheme in &backend.allowed_schemes {
        validate_allowed_scheme(backend.kind, scheme)?;
    }
    for port in &backend.allowed_ports {
        if *port == 0 {
            return Err(format!(
                "exit backend '{}' allowed_ports must contain TCP ports between 1 and 65535",
                backend.id
            ));
        }
    }
    for target in &backend.allowed_private_targets {
        validate_private_target(&backend.id, backend.kind, target)?;
    }
    Ok(())
}

pub fn validate_private_target(
    backend_id: &str,
    backend_kind: ExitBackendKind,
    target: &PrivateTargetConfig,
) -> Result<(), String> {
    let host = target.host.trim();
    if host.is_empty() || host == "*" || host.starts_with("*.") {
        return Err(format!(
            "exit backend '{backend_id}' allowed_private_targets host must be an exact host"
        ));
    }
    validate_host_shape(host)?;
    if target.ports.is_empty() {
        return Err(format!(
            "exit backend '{backend_id}' allowed_private_targets ports must not be empty"
        ));
    }
    for port in &target.ports {
        if *port == 0 {
            return Err(format!(
                "exit backend '{backend_id}' allowed_private_targets ports must contain TCP ports between 1 and 65535"
            ));
        }
    }
    for scheme in &target.schemes {
        validate_allowed_scheme(backend_kind, scheme)?;
    }
    Ok(())
}

pub fn validate_remote_carrier_exit(exit: &RemoteCarrierExitConfig) -> Result<(), String> {
    if !is_safe_id(&exit.id) {
        return Err("remote Carrier Exit id must be a safe identifier".to_string());
    }
    if !is_safe_id(&exit.grant_id) {
        return Err("remote Carrier Exit grant_id must be a safe identifier".to_string());
    }
    validate_plain_token("remote Carrier Exit peer_did", &exit.peer_did)?;
    validate_carrier_service(&exit.carrier_service)?;
    if exit.allowed_principals.is_empty() {
        return Err(format!(
            "remote Carrier Exit '{}' must declare at least one allowed principal",
            exit.id
        ));
    }
    for principal in &exit.allowed_principals {
        if principal != "*" {
            validate_plain_token("remote Carrier Exit allowed_principals", principal)?;
        }
    }
    if exit.allowed_hosts.is_empty() {
        return Err(format!(
            "remote Carrier Exit '{}' must declare at least one allowed host",
            exit.id
        ));
    }
    for host in &exit.allowed_hosts {
        validate_allowed_host(host)?;
    }
    for scheme in &exit.allowed_schemes {
        validate_allowed_scheme(ExitBackendKind::StreamRelay, scheme)?;
    }
    for port in &exit.allowed_ports {
        if *port == 0 {
            return Err(format!(
                "remote Carrier Exit '{}' allowed_ports must contain TCP ports between 1 and 65535",
                exit.id
            ));
        }
    }
    if exit.max_active_streams == 0 || exit.max_active_streams > 1024 {
        return Err(format!(
            "remote Carrier Exit '{}' max_active_streams must be between 1 and 1024",
            exit.id
        ));
    }
    let max_active_streams_per_principal = exit.max_active_streams_per_principal();
    if max_active_streams_per_principal == 0
        || max_active_streams_per_principal > exit.max_active_streams
    {
        return Err(format!(
            "remote Carrier Exit '{}' max_active_streams_per_principal must be between 1 and max_active_streams",
            exit.id
        ));
    }
    if exit.expires_at == Some(0) {
        return Err(format!(
            "remote Carrier Exit '{}' expires_at must be a positive Unix timestamp",
            exit.id
        ));
    }
    // P2-9: the stream dials the peer DID; a ticket is optional. A ticket the
    // grant still carries only adds addresses for that DID, so it is checked
    // when present and never required.
    if let Some(connect_ticket) = &exit.connect_ticket {
        validate_carrier_connect_ticket(connect_ticket)?;
    }
    Ok(())
}

pub fn validate_allowed_scheme(kind: ExitBackendKind, scheme: &str) -> Result<(), String> {
    let valid = match kind {
        ExitBackendKind::StreamRelay => matches!(scheme, "tcp" | "tls"),
        ExitBackendKind::HttpFetch => matches!(scheme, "http" | "https"),
    };
    if valid {
        Ok(())
    } else {
        Err(format!(
            "{kind:?} backend allowed_schemes may not contain '{scheme}'"
        ))
    }
}

pub fn validate_plain_token(label: &str, value: &str) -> Result<(), String> {
    if value.trim().is_empty() || value.trim() != value {
        return Err(format!("{label} must not be empty or padded"));
    }
    if value
        .bytes()
        .any(|byte| byte.is_ascii_whitespace() || byte == b'\0')
    {
        return Err(format!("{label} must not contain whitespace or NUL"));
    }
    Ok(())
}

pub fn validate_carrier_service(service: &str) -> Result<(), String> {
    if supported_service(service, &ExitBinding::default())? {
        return Ok(());
    }
    Err("remote Carrier Exit carrier_service must be elastos://exit/open_stream".into())
}

fn supported_service(service: &str, binding: &ExitBinding) -> Result<bool, String> {
    validate_plain_token("remote Carrier Exit carrier_service", service)?;
    if !service.starts_with("elastos://") {
        return Err("remote Carrier Exit carrier_service must use elastos://".to_string());
    }
    Ok(binding.accepts(service))
}

#[cfg(test)]
use tests::{now, FAILED_WRITES};
#[cfg(not(test))]
static FAILED_WRITES: AtomicUsize = AtomicUsize::new(0);
static PENDING: AtomicUsize = AtomicUsize::new(0);

#[cfg(not(test))]
fn now() -> Instant {
    Instant::now()
}

fn report_refusals(ids: &[String]) {
    let deadline = now() + Duration::from_millis(50);
    let pending = PENDING.load(Relaxed);
    let notice = "Exit warning logging failed during an earlier config load.\n";
    if pending != 0 && attempt(false, notice, deadline) {
        // Preserve any new failure recorded during this write.
        let _ = PENDING.compare_exchange(pending, 0, Relaxed, Relaxed);
    }
    for (i, id) in ids.iter().enumerate() {
        if now() >= deadline {
            FAILED_WRITES.fetch_add(2 * (ids.len() - i), Relaxed);
            PENDING.fetch_add(1, Relaxed);
            break;
        }
        const PREFIX: &str = "Exit warning write failed on standard error. ";
        let line = format!("{PREFIX}Warning: Remote exit '{id}' refused because carrier_service is unsupported. Set carrier_service to {DEFAULT_REMOTE_CARRIER_EXIT_SERVICE} and reload the exit config.\n");
        if !attempt(false, &line[PREFIX.len()..], deadline) && !attempt(true, &line, deadline) {
            PENDING.fetch_add(1, Relaxed);
        }
    }
}

fn attempt(log: bool, line: &str, deadline: Instant) -> bool {
    if now() < deadline && write_warning(log, line, deadline).ok() == Some(line.len()) {
        return true;
    }
    FAILED_WRITES.fetch_add(1, Relaxed);
    false
}

#[cfg(not(unix))]
fn write_warning(_: bool, _: &str, _: Instant) -> std::io::Result<usize> {
    Err(std::io::ErrorKind::Unsupported.into())
}

#[cfg(unix)]
fn write_warning(log: bool, line: &str, deadline: Instant) -> std::io::Result<usize> {
    use std::io::{self, ErrorKind, Write};
    use std::os::{
        fd::{AsFd, AsRawFd},
        unix::{fs::FileTypeExt, net::UnixDatagram},
    };
    #[cfg(test)]
    if let Some(result) = tests::intercept(log, line) {
        return result;
    }
    let remaining = || (now() < deadline).then_some(()).ok_or(ErrorKind::TimedOut);
    if log {
        #[cfg(all(not(test), target_os = "macos"))]
        let path = "/var/run/syslog";
        #[cfg(all(not(test), not(target_os = "macos")))]
        let path = "/dev/log";
        let socket = UnixDatagram::unbound()?;
        socket.set_nonblocking(true)?;
        #[cfg(test)]
        let path = tests::syslog_destination(&socket);
        remaining()?;
        return socket.send_to(line.as_bytes(), path);
    }
    let file = std::fs::File::from(io::stderr().as_fd().try_clone_to_owned()?);
    let kind = file.metadata()?.file_type();
    let fd = file.as_raw_fd();
    if kind.is_socket() {
        remaining()?;
        // The owned descriptor and the line both outlive this single send.
        let flags = libc::MSG_DONTWAIT | libc::MSG_NOSIGNAL;
        let n = unsafe { libc::send(fd, line.as_ptr().cast(), line.len(), flags) };
        return usize::try_from(n).map_err(|_| io::Error::last_os_error());
    }
    if !kind.is_fifo() {
        return Err(ErrorKind::Unsupported.into());
    }
    // A dup shares status flags. Only Linux can reopen this pipe independently.
    #[cfg(target_os = "linux")]
    let file = {
        use std::os::unix::fs::OpenOptionsExt;
        remaining()?;
        std::fs::OpenOptions::new()
            .write(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(format!("/proc/self/fd/{fd}"))?
    };
    #[cfg(not(target_os = "linux"))]
    {
        let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
        if flags < 0 || flags & libc::O_NONBLOCK == 0 {
            return Err(ErrorKind::WouldBlock.into());
        }
    }
    remaining()?;
    (&file).write(line.as_bytes())
}

pub fn validate_carrier_connect_ticket(ticket: &str) -> Result<(), String> {
    validate_plain_token("remote Carrier Exit connect_ticket", ticket)?;
    if ticket.len() > MAX_CARRIER_CONNECT_TICKET_BYTES {
        return Err(format!(
            "remote Carrier Exit connect_ticket must be at most {MAX_CARRIER_CONNECT_TICKET_BYTES} bytes"
        ));
    }
    Ok(())
}

pub fn validate_remote_exit_selection(value: Option<&str>) -> Result<Option<&str>, String> {
    let Some(value) = value.map(str::trim).filter(|value| !value.is_empty()) else {
        return Ok(None);
    };
    if value.len() > 128 || !is_safe_id(value) {
        return Err("remote_exit_id must be a safe identifier up to 128 bytes".to_string());
    }
    Ok(Some(value))
}

pub fn validate_adapter_ipc(adapter_ipc: &AdapterIpcConfig) -> Result<(), String> {
    validate_ipc_path("adapter_ipc", &adapter_ipc.path)
}

pub fn validate_relay_ipc(relay_ipc: &RelayIpcConfig) -> Result<(), String> {
    validate_ipc_path("relay_ipc", &relay_ipc.path)
}

pub fn validate_ipc_path(label: &str, path: &str) -> Result<(), String> {
    if path.is_empty() {
        return Err(format!("{label} path must not be empty"));
    }
    if !path.starts_with('/') {
        return Err(format!("{label} path must be absolute"));
    }
    if path
        .bytes()
        .any(|byte| byte.is_ascii_whitespace() || byte == b'\0')
    {
        return Err(format!("{label} path must not contain whitespace or NUL"));
    }
    Ok(())
}

pub fn validate_allowed_host(host: &str) -> Result<(), String> {
    let host = host.trim();
    if host.is_empty() {
        return Err("allowed host must not be empty".to_string());
    }
    if host == "*" {
        return Ok(());
    }
    let host = host.strip_prefix("*.").unwrap_or(host);
    validate_public_host_shape(host)
}

pub fn validate_public_host(host: &str) -> Result<(), String> {
    let host = host.trim().trim_matches(['[', ']']);
    validate_public_host_shape(host)?;
    if let Ok(ip) = host.parse::<IpAddr>() {
        return validate_public_ip(ip).map_err(|_| format!("private IP blocked: {host}"));
    }
    Ok(())
}

pub fn validate_public_host_shape(host: &str) -> Result<(), String> {
    validate_host_shape(host)?;
    let lower = host.trim_end_matches('.').to_ascii_lowercase();
    if lower == "localhost" || lower.ends_with(".localhost") || lower.ends_with(".local") {
        return Err(format!("private host blocked: {host}"));
    }
    Ok(())
}

pub fn validate_host_shape(host: &str) -> Result<(), String> {
    if host.is_empty() {
        return Err("host must not be empty".to_string());
    }
    if host
        .bytes()
        .any(|byte| byte.is_ascii_whitespace() || matches!(byte, b'/' | b'\\' | b'\0'))
    {
        return Err(format!("invalid host: {host}"));
    }
    Ok(())
}

pub fn validate_public_ip(ip: IpAddr) -> Result<(), &'static str> {
    public_ip::is_public_ip(ip)
        .then_some(())
        .ok_or("private IP blocked")
}

pub fn is_safe_id(value: &str) -> bool {
    !value.is_empty()
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b':' | b'-' | b'_'))
}

pub fn default_timeout_secs() -> u64 {
    10
}

pub fn default_max_body_bytes() -> usize {
    64 * 1024
}

pub fn default_max_active_remote_streams() -> u64 {
    8
}

pub fn default_remote_carrier_service() -> String {
    DEFAULT_REMOTE_CARRIER_EXIT_SERVICE.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    pub(super) static FAILED_WRITES: AtomicUsize = AtomicUsize::new(0);

    thread_local! {
        static CLOCK: std::cell::Cell<Instant> = std::cell::Cell::new(Instant::now());
    }

    /// The clock of the warnings. It moves only when a stand-in writer takes
    /// time, so a machine that stands still does not use up their 50 ms.
    pub(super) fn now() -> Instant {
        CLOCK.get()
    }

    const ALIAS: &str = "elastos://exit/open_stream";
    const REFUSED: [(&str, &str); 3] = [
        ("approval-key", "elastos://peer/browser-exit"),
        ("numbered", "elastos://exit:1234-5678/open_stream"),
        ("other-service", "elastos://net/http_fetch"),
    ];

    fn remote(id: &str, service: &str) -> Value {
        json!({"id": id, "grant_id": format!("grant-{id}"), "carrier_service": service,
               "peer_did":"did:elastos:server", "connect_ticket":"carrier-ticket-server-exit-alice",
               "allowed_principals":["person:local:alice"], "allowed_hosts":["example.com"],
               "max_active_streams":2})
    }

    fn mixed() -> Value {
        let mut exits = vec![remote("approved", ALIAS)];
        exits.extend(REFUSED.map(|(id, service)| remote(id, service)));
        json!({"backends":[{"id":"local-relay","kind":"stream_relay","allowed_hosts":["example.com"]}],
               "remote_carrier_exits":exits})
    }

    fn check_loaded(value: Value, ids: &[&str]) {
        let config = parse_config(value).unwrap();
        assert_eq!(config.backends.len(), 1);
        assert_eq!(config.backends[0].id, "local-relay");
        let exits = config.remote_carrier_exits;
        assert_eq!(exits.iter().map(|e| e.id.as_str()).collect::<Vec<_>>(), ids);
        assert!(exits.iter().all(|e| e.carrier_service == ALIAS));
    }

    #[test]
    fn numbered_exit_requires_the_exact_bound_service() {
        let limit = format!("1-{}", "0".repeat(30));
        assert!(ExitBinding::numbered(&limit).is_ok());
        assert!(ExitBinding::numbered(&format!("{limit}0")).is_err());
        for bad in ["", "12", "-1", "1-", "1--2", "1-a", "1-２", "1-2 ", "1-2\0"] {
            assert!(ExitBinding::numbered(bad).is_err(), "{bad:?}");
        }
        let binding = ExitBinding::numbered("01-02-3").unwrap();
        for service in [
            "elastos://exit:1-02-3/open_stream",
            "elastos://EXIT:01-02-3/open_stream",
            "elastos://exit:01-02-3/open_stream/",
            "elastos://exit:01-02-3/open_stream?",
            "elastos://exit:01-02-3/open_stream#",
            "elastos://exit:01--02-3/open_stream",
        ] {
            assert!(!binding.accepts(service));
        }
        let exits = json!({"remote_carrier_exits":[remote("approved", ALIAS),
            remote("bound", "elastos://exit:01-02-3/open_stream"),
            remote("other", "elastos://exit:1-02-3/open_stream")]});
        let parsed = parse_bound_config(exits, &binding).unwrap();
        assert_eq!(parsed.remote_carrier_exits.len(), 2);
        assert_eq!(parsed.remote_carrier_exits[1].id, "bound");
    }

    #[test]
    fn carrier_service_accepts_only_the_v2_browser_exit_alias() {
        assert_eq!(validate_carrier_service(ALIAS), Ok(()));
        assert_eq!(
            validate_carrier_service("https://example.com/").unwrap_err(),
            "remote Carrier Exit carrier_service must use elastos://"
        );
        for (_, service) in REFUSED {
            assert_eq!(
                validate_carrier_service(service).unwrap_err(),
                "remote Carrier Exit carrier_service must be elastos://exit/open_stream"
            );
        }
    }

    #[test]
    fn mixed_config_keeps_the_local_backend_and_the_wire_alias_exit() {
        #[cfg(unix)]
        let _syslog = bind_syslog();
        check_loaded(mixed(), &["approved"]);
        let mut config = mixed();
        let mut defaulted = remote("services-default", ALIAS);
        defaulted.as_object_mut().unwrap().remove("carrier_service");
        config["remote_carrier_exits"] = json!([defaulted, config["remote_carrier_exits"][1]]);
        check_loaded(config, &["services-default"]);

        let mut config = mixed();
        let exits = config["remote_carrier_exits"].as_array_mut().unwrap();
        exits.push(remote("scheme-rejected", "https://example.com/"));
        let error = parse_config(config).unwrap_err();
        assert!(error.contains("must use elastos://"));
        for (field, value, reason) in [
            ("allowed_hosts", json!([]), "allowed host"),
            ("id", json!("approved"), "unique"),
            ("carrier_service", json!("elastos://a b"), "whitespace"),
        ] {
            let mut config = mixed();
            config["remote_carrier_exits"][2][field] = value;
            assert!(parse_config(config).unwrap_err().contains(reason));
        }
    }

    #[cfg(unix)]
    use std::{
        io::{self, BufRead, Read, Write},
        os::{fd::AsRawFd, unix::net::UnixDatagram},
        path::PathBuf,
        sync::atomic::Ordering::Relaxed,
        time::{Duration, Instant},
    };

    #[cfg(unix)]
    fn warnings(prefix: &str) -> String {
        REFUSED.iter().map(|(id, _)| format!(
            "{prefix}Warning: Remote exit '{id}' refused because carrier_service is unsupported. Set carrier_service to {ALIAS} and reload the exit config.\n"
        )).collect()
    }

    #[cfg(unix)]
    fn capture_pipe(full: bool) -> (io::PipeReader, io::PipeWriter) {
        let (reader, mut writer) = io::pipe().unwrap();
        let fd = writer.as_raw_fd();
        // Only this fixture owns the new pipe until spawn.
        let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
        let set = |mode: i32| assert_eq!(unsafe { libc::fcntl(fd, libc::F_SETFL, mode) }, 0);
        set(flags | libc::O_NONBLOCK);
        if full {
            for bytes in [&[0; 4096][..], &[0]] {
                while writer.write(bytes).is_ok() {}
                let error = writer.write(bytes).unwrap_err();
                assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
            }
        }
        if full || cfg!(target_os = "linux") {
            set(flags);
        }
        (reader, writer)
    }

    #[cfg(unix)]
    fn child_case(test: &str, case: &str, full: bool, expected: &str) {
        use std::process::{Command, Stdio};
        let (mut reader, writer) = capture_pipe(full);
        let flags = || unsafe { libc::fcntl(writer.as_raw_fd(), libc::F_GETFL) };
        let before = flags();
        let mut child = Command::new(std::env::current_exe().unwrap())
            .arg(test)
            .args(["--exact", "--nocapture"])
            .env("EXIT_WARNING_FIXTURE", case)
            .stdout(Stdio::piped())
            .stderr(writer.try_clone().unwrap())
            .spawn()
            .unwrap();
        // The second is for the config load. It begins when the child has begun.
        let mut stdout = io::BufReader::new(child.stdout.take().unwrap());
        let mut out = String::new();
        while !out.contains("running 1 test") && stdout.read_line(&mut out).unwrap() > 0 {}
        let start = Instant::now();
        while child.try_wait().unwrap().is_none() {
            if start.elapsed() >= Duration::from_secs(1) {
                child.kill().unwrap();
                child.wait().unwrap();
                panic!("blocked child {case}");
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(flags() & libc::O_NONBLOCK, before & libc::O_NONBLOCK);
        drop(writer);
        stdout.read_to_string(&mut out).unwrap();
        let passed = child.wait().unwrap().success() && out.contains("1 passed");
        assert!(passed, "{case} {out}");
        assert!(!out.contains("Warning") && !out.contains("Exit warning"));
        for token in ["carrier-ticket", "did:elastos:", "person:local:", "grant-"]
            .into_iter()
            .chain(REFUSED.map(|(_, service)| service))
        {
            assert!(!out.contains(token));
        }
        let mut err = String::new();
        reader.read_to_string(&mut err).unwrap();
        assert_eq!(err.trim_start_matches('\0'), expected);
    }

    #[cfg(unix)]
    #[test]
    fn remote_exit_refusal_names_each_id_and_the_fix() {
        match std::env::var("EXIT_WARNING_FIXTURE").as_deref() {
            Ok("plain") => drop(parse_config(mixed()).unwrap()),
            Ok("extra") => drop(parse_config(json!({"extra":mixed()})).unwrap()),
            Ok("bound") => {
                let config = parse_provider_config(json!({"extra":{
                    "browser_exit_number":"1234-5678", "exit_config":mixed()
                }}))
                .unwrap();
                let exits = config.remote_carrier_exits;
                assert_eq!(config.backends.len(), 1);
                assert_eq!(exits.len(), 2);
                assert_eq!(exits[0].carrier_service, ALIAS);
                assert_eq!(exits[1].carrier_service, REFUSED[1].1);
            }
            Ok("corrected") => check_loaded(corrected(), &ALL_IDS),
            Ok("duplicate") => {
                let mut config = mixed();
                config["remote_carrier_exits"][2]["grant_id"] = json!("grant-approved");
                assert!(parse_config(config).unwrap_err().contains("unique"));
            }
            _ => {
                let test = "tests::remote_exit_refusal_names_each_id_and_the_fix";
                child_case(test, "plain", false, &warnings(""));
                child_case(test, "extra", false, &warnings(""));
                let expected: String = warnings("")
                    .split_inclusive('\n')
                    .filter(|line| !line.contains("'numbered'"))
                    .collect();
                child_case(test, "bound", false, &expected);
                child_case(test, "corrected", false, "");
                child_case(test, "duplicate", false, "");
            }
        }
    }

    #[cfg(unix)]
    const ALL_IDS: [&str; 4] = ["approved", "approval-key", "numbered", "other-service"];

    #[cfg(unix)]
    fn corrected() -> Value {
        let mut config = mixed();
        let exits = config["remote_carrier_exits"].as_array_mut().unwrap();
        exits[0].as_object_mut().unwrap().remove("carrier_service");
        for exit in &mut exits[1..] {
            exit["carrier_service"] = json!(ALIAS);
        }
        config
    }

    #[cfg(unix)]
    #[derive(Default)]
    struct Writers {
        stderr: String,
        log: String,
        broken: bool,
        full: bool,
        slow: bool,
        active: bool,
    }

    #[cfg(unix)]
    thread_local! {
        static WRITERS: std::cell::RefCell<Writers> = Default::default();
        static SYSLOG: std::cell::RefCell<TestSyslog> = std::cell::RefCell::new(TestSyslog::new());
    }

    #[cfg(unix)]
    struct TestSyslog(PathBuf);

    #[cfg(unix)]
    impl TestSyslog {
        fn new() -> Self {
            use std::os::unix::fs::DirBuilderExt;
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let id = NEXT.fetch_add(1, Relaxed);
            let dir = std::env::temp_dir().join(format!("exit-{}-{id}", std::process::id()));
            std::fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
            Self(dir.join("log"))
        }
    }

    #[cfg(unix)]
    impl Drop for TestSyslog {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
            let _ = std::fs::remove_dir(self.0.parent().unwrap());
        }
    }

    #[cfg(unix)]
    pub(super) fn syslog_destination(sender: &UnixDatagram) -> PathBuf {
        // A send to an empty queue succeeds even with a blocking sender.
        assert!(sender.local_addr().unwrap().is_unnamed());
        let flags = unsafe { libc::fcntl(sender.as_raw_fd(), libc::F_GETFL) };
        assert!(flags >= 0);
        assert_ne!(flags & libc::O_NONBLOCK, 0);
        SYSLOG.with(|log| log.borrow().0.clone())
    }

    #[cfg(unix)]
    struct SyslogGuard {
        receiver: UnixDatagram,
        path: PathBuf,
    }

    #[cfg(unix)]
    impl Drop for SyslogGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.path);
            WRITERS.with_borrow_mut(|w| w.broken = false);
            SYSLOG.with(|syslog| *syslog.borrow_mut() = TestSyslog::new());
        }
    }

    #[cfg(unix)]
    impl std::ops::Deref for SyslogGuard {
        type Target = UnixDatagram;

        fn deref(&self) -> &UnixDatagram {
            &self.receiver
        }
    }

    #[cfg(unix)]
    fn bind_syslog() -> SyslogGuard {
        let path = SYSLOG.with(|log| log.borrow().0.clone());
        let receiver = UnixDatagram::bind(&path).unwrap();
        receiver.set_nonblocking(true).unwrap();
        WRITERS.with_borrow_mut(|w| w.broken = true);
        SyslogGuard { receiver, path }
    }

    #[cfg(unix)]
    #[test]
    fn broken_stderr_delivers_each_refusal_to_syslog() {
        let receiver = bind_syslog();
        check_loaded(mixed(), &["approved"]);
        let mut buf = [0; 512];
        let expected = warnings("Exit warning write failed on standard error. ");
        for line in expected.split_inclusive('\n') {
            let n = receiver.recv(&mut buf).unwrap();
            assert_eq!(&buf[..n], line.as_bytes());
        }
        assert_eq!(
            receiver.recv(&mut buf).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
    }

    #[cfg(unix)]
    #[test]
    fn missing_syslog_socket_returns_a_write_error() {
        let deadline = Instant::now() + Duration::from_secs(1);
        let error = write_warning(true, "warning\n", deadline).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
    }

    #[cfg(unix)]
    pub(super) fn intercept(log: bool, line: &str) -> Option<io::Result<usize>> {
        WRITERS.with_borrow_mut(|w| {
            if log && w.active {
                w.log.push_str(line);
                return Some(if w.full {
                    Err(io::ErrorKind::WouldBlock.into())
                } else {
                    Ok(line.len())
                });
            }
            if !log && w.broken {
                w.stderr.push_str(line);
                if w.slow {
                    CLOCK.set(now() + Duration::from_millis(55));
                    return Some(Ok(1));
                }
                return Some(Err(io::ErrorKind::BrokenPipe.into()));
            }
            None
        })
    }

    #[cfg(unix)]
    fn exercise_failure(test: &str, blocked: bool) {
        let Ok(case) = std::env::var("EXIT_WARNING_FIXTURE") else {
            for case in ["plain", "extra", "plain-full", "extra-full"] {
                child_case(test, case, blocked, "");
            }
            return;
        };
        std::panic::set_hook(Box::new(|error| println!("{error}")));
        let full = case.ends_with("full");
        let extra = case.starts_with("extra");
        let wrap = |v: Value| if extra { json!({"extra":v}) } else { v };
        WRITERS.with_borrow_mut(|w| {
            w.broken = !blocked;
            w.full = full;
            w.active = true;
        });
        let notice = "Exit warning logging failed during an earlier config load.\n";
        let fallback = warnings("Exit warning write failed on standard error. ");
        for pass in 0..=usize::from(blocked) {
            let owed = PENDING.load(Relaxed);
            let before = FAILED_WRITES.load(Relaxed);
            let start = Instant::now();
            check_loaded(wrap(mixed()), &["approved"]);
            let mut took = start.elapsed();
            let failed = FAILED_WRITES.load(Relaxed) - before;
            assert_eq!(failed, if full { 6 + pass } else { 3 });
            WRITERS.with_borrow_mut(|w| {
                assert_eq!(std::mem::take(&mut w.log), fallback);
                if !blocked {
                    assert_eq!(std::mem::take(&mut w.stderr), warnings(""));
                }
            });
            // A load that waits takes long every time. One load alone can also take
            // long because the machine stood still: then the same load is timed again.
            let left = PENDING.load(Relaxed);
            for _ in 0..20 {
                if took < Duration::from_millis(50) {
                    break;
                }
                PENDING.store(owed, Relaxed);
                let start = Instant::now();
                check_loaded(wrap(mixed()), &["approved"]);
                took = took.min(start.elapsed());
                WRITERS.with_borrow_mut(|w| (w.log.clear(), w.stderr.clear()));
            }
            PENDING.store(left, Relaxed);
            assert!(took < Duration::from_millis(50), "{took:?}");
        }
        if !blocked && full {
            check_loaded(wrap(corrected()), &ALL_IDS);
            WRITERS.with_borrow_mut(|w| assert_eq!(std::mem::take(&mut w.stderr), notice));
        }
        if !blocked && !full {
            WRITERS.with_borrow_mut(|w| w.slow = true);
            let before = FAILED_WRITES.load(Relaxed);
            check_loaded(wrap(mixed()), &["approved"]);
            WRITERS.with_borrow(|w| {
                assert!(w.log.is_empty());
                assert_eq!(w.stderr.lines().count(), 1);
            });
            assert_eq!(FAILED_WRITES.load(Relaxed) - before, 6);
        }
        WRITERS.with_borrow_mut(|w| *w = Writers::default());
        let (mut read, write) = std::os::unix::net::UnixStream::pair().unwrap();
        // Replace only this isolated child's stderr for the recovery check.
        assert_eq!(unsafe { libc::dup2(write.as_raw_fd(), 2) }, 2);
        for _ in 0..2 {
            parse_config(wrap(corrected())).unwrap();
        }
        read.set_nonblocking(true).unwrap();
        let mut seen = String::new();
        let error = read.read_to_string(&mut seen).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
        assert_eq!(seen, if full || !blocked { notice } else { "" });

        // A disconnected socket must also reach the fallback with SIGPIPE enabled.
        drop(read);
        unsafe { libc::signal(libc::SIGPIPE, libc::SIG_DFL) };
        WRITERS.with_borrow_mut(|w| w.active = true);
        check_loaded(wrap(mixed()), &["approved"]);
        WRITERS.with_borrow(|w| assert_eq!(w.log, fallback));
    }

    #[cfg(unix)]
    #[test]
    fn warning_write_failure_keeps_both_working_exits() {
        exercise_failure(
            "tests::warning_write_failure_keeps_both_working_exits",
            false,
        );
    }

    #[cfg(unix)]
    #[test]
    fn blocked_stderr_keeps_both_working_exits() {
        exercise_failure("tests::blocked_stderr_keeps_both_working_exits", true);
    }

    #[test]
    fn services_installed_legacy_config_parses_without_accepting_unknown_schema() {
        let mut config = json!({"remote_carrier_exits":[{
            "id":"services-bob", "grant_id":"services-grant-bob", "peer_did":"did:elastos:bob",
            "connect_ticket":"private-ticket", "allowed_principals":["person:alice"],
            "allowed_hosts":["*"], "allowed_schemes":["tcp","tls"], "allowed_ports":[80,443],
            "max_active_streams":1, "max_active_streams_per_principal":1
        }]});
        config["schema"] = json!("elastos.browser.local-exit.config/v1");
        assert!(
            parse_config(config.clone()).is_ok(),
            "released Services config must parse"
        );
        config["schema"] = json!("elastos.exit.unrecognized/v1");
        assert!(parse_config(config).is_err());
    }

    #[test]
    fn backend_config_rejects_invalid_adapter_ipc() {
        assert!(parse_config(json!({
            "backends": [{
                "id": "bad-http-ipc",
                "kind": "http_fetch",
                "allowed_hosts": ["glidefinance.io"],
                "adapter_ipc": {
                    "kind": "unix_socket",
                    "path": "/tmp/elastos-browser-stream.sock"
                }
            }]
        }))
        .is_err());
        assert!(parse_config(json!({
            "backends": [{
                "id": "bad-http-relay",
                "kind": "http_fetch",
                "allowed_hosts": ["glidefinance.io"],
                "relay_ipc": {
                    "kind": "unix_socket",
                    "path": "/tmp/elastos-exit-relay.sock"
                }
            }]
        }))
        .is_err());
        assert!(parse_config(json!({
            "backends": [{
                "id": "bad-relay-without-adapter",
                "kind": "stream_relay",
                "allowed_hosts": ["glidefinance.io"],
                "relay_ipc": {
                    "kind": "unix_socket",
                    "path": "/tmp/elastos-exit-relay.sock"
                }
            }]
        }))
        .is_err());
        assert!(parse_config(json!({
            "backends": [{
                "id": "bad-shared-ipc",
                "kind": "stream_relay",
                "allowed_hosts": ["glidefinance.io"],
                "adapter_ipc": {
                    "kind": "unix_socket",
                    "path": "/tmp/elastos-browser-stream.sock"
                },
                "relay_ipc": {
                    "kind": "unix_socket",
                    "path": "/tmp/elastos-browser-stream.sock"
                }
            }]
        }))
        .is_err());
        assert!(parse_config(json!({
            "backends": [{
                "id": "bad-relative-ipc",
                "kind": "stream_relay",
                "allowed_hosts": ["glidefinance.io"],
                "adapter_ipc": {
                    "kind": "unix_socket",
                    "path": "relative.sock"
                }
            }]
        }))
        .is_err());
    }

    #[test]
    fn remote_carrier_exit_config_rejects_missing_permission_and_hidden_fields() {
        let valid = json!({"remote_carrier_exits": [{
            "id": "server-exit",
            "grant_id": "operator-grant:server-exit:alice",
            "peer_did": "did:elastos:server",
            "connect_ticket": "carrier-ticket-server-exit-alice",
            "allowed_principals": ["person:local:alice"],
            "allowed_hosts": ["example.com"],
            "max_active_streams": 2
        }]});
        assert!(parse_config(valid.clone()).is_ok());
        // A ticket is optional (P2-9: a grant without one dials the peer DID).
        for field in ["grant_id", "allowed_principals"] {
            let mut config = valid.clone();
            config["remote_carrier_exits"][0]
                .as_object_mut()
                .unwrap()
                .remove(field);
            assert!(parse_config(config).unwrap_err().contains(field));
        }
        for (field, value, expected) in [
            ("raw_socket", json!(true), "unknown field"),
            ("connect_ticket", json!(" ticket-with-padding"), "padded"),
            (
                "max_active_streams_per_principal",
                json!(0),
                "max_active_streams_per_principal",
            ),
            (
                "max_active_streams_per_principal",
                json!(3),
                "max_active_streams_per_principal",
            ),
            ("expires_at", json!(0), "expires_at"),
        ] {
            let mut config = valid.clone();
            config["remote_carrier_exits"][0][field] = value;
            assert!(parse_config(config).unwrap_err().contains(expected));
        }
    }

    #[test]
    fn backend_config_rejects_hidden_fields() {
        let response = parse_config(json!({
            "backends": [{
                "id": "bad",
                "kind": "http_fetch",
                "allowed_hosts": ["example.com"],
                "raw_socket": true
            }]
        }));
        assert!(response.unwrap_err().contains("unknown field"));
    }
}
