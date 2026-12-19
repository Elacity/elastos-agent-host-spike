//! Runtime forwards closed model requests to its exact owned engine generation.

use std::io;
use std::mem::size_of;
#[cfg(target_os = "macos")]
use std::mem::MaybeUninit;
use std::os::fd::AsRawFd;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::Semaphore;
use tokio::task::{JoinHandle, JoinSet};

const MAX_HEADER_BYTES: usize = 16 * 1024;
const MAX_REQUEST_BODY_BYTES: usize = 4 * 1024 * 1024;
// Offer policy admits up to 64 concurrent runs. Leave room for model health
// checks and close-out requests while bounding idle or hostile connections.
const MAX_CONNECTIONS: usize = 68;
const COPY_BUFFER_BYTES: usize = 8 * 1024;
const HEADER_BUDGET_STEP: usize = 1024;
const MAX_SHARED_BUFFER_BYTES: usize = 1024 * 1024;

#[derive(Clone)]
pub(super) struct BrokerBudget {
    connections: Arc<Semaphore>,
    bytes: Arc<Semaphore>,
}
impl BrokerBudget {
    pub(super) fn new() -> Self {
        Self::with_limits(MAX_CONNECTIONS, MAX_SHARED_BUFFER_BYTES)
    }
    fn with_limits(connections: usize, bytes: usize) -> Self {
        Self {
            connections: Arc::new(Semaphore::new(connections)),
            bytes: Arc::new(Semaphore::new(bytes)),
        }
    }
    fn reserve(&self, bytes: usize) -> io::Result<tokio::sync::OwnedSemaphorePermit> {
        self.bytes
            .clone()
            .try_acquire_many_owned(bytes as u32)
            .map_err(|_| {
                io::Error::new(
                    io::ErrorKind::OutOfMemory,
                    "model broker byte budget exceeded",
                )
            })
    }
}

const HEADER_TIMEOUT: Duration = Duration::from_secs(2);
// Model-provider admits runs up to one hour; allow a small close-out margin.
const CONNECTION_TIMEOUT: Duration = Duration::from_secs(3605);

pub(super) fn start(
    broker_path: &str,
    owner: super::engine_owner::EngineOwner,
    provider_pid: Arc<AtomicU32>,
    provider_birth: Arc<AtomicU64>,
    budget: BrokerBudget,
) -> io::Result<JoinHandle<()>> {
    let listener = UnixListener::bind(broker_path)?;
    let slot = broker_path.to_string();
    Ok(tokio::spawn(async move {
        let mut connections = JoinSet::new();
        let mut monitor = tokio::time::interval(Duration::from_secs(1));
        loop {
            tokio::select! {
                accepted = listener.accept() => {
                    let (mut client, _) = match accepted {
                        Ok(client) => client,
                        Err(error) if transient_accept_error(&error) => {
                            tokio::time::sleep(Duration::from_millis(25)).await;
                            continue;
                        }
                        Err(_) => break,
                    };
                    if owner.assigned(&slot).await.is_err() { continue; }
                    let Ok(permit) = budget.connections.clone().try_acquire_owned() else { continue };
                    let budget = budget.clone();
                    let owner = owner.clone();
                    let slot = slot.clone();
                    let provider_pid = provider_pid.clone();
                    let provider_birth = provider_birth.clone();
                    connections.spawn(async move {
                        let _permit = permit;
                        let mut response_started = false;
                        let result = tokio::time::timeout(
                            CONNECTION_TIMEOUT,
                            forward(&mut client, &slot, &owner, &provider_pid, &provider_birth, &budget, &mut response_started),
                        ).await.unwrap_or_else(|_| Err(io::Error::new(io::ErrorKind::TimedOut, "model connection timeout")));
                        finish_response(&mut client, result, response_started).await;
                    });
                }
                Some(_) = connections.join_next(), if !connections.is_empty() => {}
                _ = monitor.tick() => {
                    let pid = provider_pid.load(Ordering::Acquire);
                    if pid != 0 && process_birth(pid) != Some(provider_birth.load(Ordering::Acquire)) {
                        owner.provider_exited().await;
                        break;
                    }
                }
            }
        }
    }))
}

fn transient_accept_error(error: &io::Error) -> bool {
    matches!(
        error.raw_os_error(),
        Some(libc::EMFILE | libc::ENFILE | libc::ECONNABORTED | libc::EINTR)
    ) || error.kind() == io::ErrorKind::WouldBlock
}

async fn finish_response(client: &mut UnixStream, result: io::Result<()>, response_started: bool) {
    if let Err(error) = result {
        if !response_started {
            let _ = refusal(client, &error.to_string()).await;
        }
    }
}

async fn forward(
    client: &mut UnixStream,
    slot: &str,
    owner: &super::engine_owner::EngineOwner,
    provider_pid: &AtomicU32,
    provider_birth: &AtomicU64,
    budget: &BrokerBudget,
    response_started: &mut bool,
) -> io::Result<()> {
    let expected = provider_pid.load(Ordering::Acquire);
    if expected == 0
        || peer_pid(client)? != expected
        || process_birth(expected) != Some(provider_birth.load(Ordering::Acquire))
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "wrong model client",
        ));
    }
    let mut request = Vec::new();
    let mut header_permits = Vec::new();
    tokio::time::timeout(HEADER_TIMEOUT, async {
        let mut byte = [0u8; 1];
        while !request.ends_with(b"\r\n\r\n") {
            if request.len() >= MAX_HEADER_BYTES || client.read_exact(&mut byte).await.is_err() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "invalid model request",
                ));
            }
            if request.len() % HEADER_BUDGET_STEP == 0 {
                header_permits.push(budget.reserve(HEADER_BUDGET_STEP)?);
                request.reserve_exact(HEADER_BUDGET_STEP);
            }
            request.push(byte[0]);
        }
        Ok(())
    })
    .await
    .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "model request timeout"))??;
    let line_end = request
        .windows(2)
        .position(|window| window == b"\r\n")
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "missing model route"))?;
    let route = &request[..line_end];
    if !matches!(
        route,
        b"GET /v1/models HTTP/1.1"
            | b"POST /v1/chat/completions HTTP/1.1"
            | b"POST /v1/chat/completions/input_tokens HTTP/1.1"
            | b"POST /release HTTP/1.1"
    ) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "model route denied",
        ));
    }
    let body_length = request_body_length(&request, route)?;
    owner.assigned(slot).await.map_err(io::Error::other)?;
    if route == b"POST /release HTTP/1.1" {
        let mut body = [0u8; 64];
        let body = &mut body[..body_length];
        tokio::time::timeout(HEADER_TIMEOUT, client.read_exact(body))
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "model release body timeout"))??;
        let _reason = release_reason(body)?;
        let result = owner.release(Some(slot)).await;
        *response_started = true;
        return match result {
            Ok(()) => {
                client
                    .write_all(b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\n\r\n")
                    .await
            }
            Err(reason) => refusal(client, &reason).await,
        };
    }
    let _activity = owner.activity();
    let mut disconnect = [0; 1];
    let ensure = tokio::select! {
        result = owner.ensure(slot) => result,
        _ = client.read(&mut disconnect), if body_length == 0 => return Err(io::Error::new(io::ErrorKind::ConnectionAborted, "engine ensure cancelled: client disconnected or pipelined")),
    };
    let (engine_path, generation) = match ensure {
        Ok(engine) => engine,
        Err(reason) => {
            *response_started = true;
            return start_refusal(client, &reason).await;
        }
    };
    let mut engine = UnixStream::connect(engine_path).await?;
    if !matches_generation(&engine, generation) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "wrong model engine",
        ));
    }
    // Make the engine close after this response so the stream has an exact
    // boundary, while keeping the request side open for SSE generation.
    let serialization_permit = budget.reserve(request.len() + 32)?;
    engine
        .write_all(&serialized_request(&request, route)?)
        .await?;
    drop(serialization_permit);
    drop(request);
    drop(header_permits);
    let _copy_permit = budget.reserve(COPY_BUFFER_BYTES)?;
    let mut buffer = vec![0u8; COPY_BUFFER_BYTES];
    copy_request_body(client, &mut engine, body_length, &mut buffer).await?;
    copy_response(&mut engine, client, &mut buffer, response_started).await?;
    Ok(())
}

fn serialized_request(headers: &[u8], route: &[u8]) -> io::Result<Vec<u8>> {
    request_body_length(headers, route)?;
    let mut result = Vec::with_capacity(headers.len() + 32);
    result.extend_from_slice(route);
    result.extend_from_slice(b"\r\n");
    for line in std::str::from_utf8(headers)
        .map_err(io::Error::other)?
        .split("\r\n")
        .skip(1)
        .filter(|line| !line.is_empty())
    {
        let (name, value) = line
            .split_once(':')
            .ok_or_else(|| io::Error::other("invalid header"))?;
        if ["host", "content-type", "content-length", "accept"]
            .iter()
            .any(|allowed| name.eq_ignore_ascii_case(allowed))
        {
            result.extend_from_slice(name.as_bytes());
            result.extend_from_slice(b":");
            result.extend_from_slice(value.as_bytes());
            result.extend_from_slice(b"\r\n");
        }
    }
    result.extend_from_slice(b"Connection: close\r\n\r\n");
    Ok(result)
}

fn request_body_length(headers: &[u8], route: &[u8]) -> io::Result<usize> {
    for (index, byte) in headers.iter().copied().enumerate() {
        let valid = match byte {
            b'\r' => headers.get(index + 1) == Some(&b'\n'),
            b'\n' => index > 0 && headers[index - 1] == b'\r',
            0..=31 | 127 => false,
            _ => true,
        };
        if !valid {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid header byte",
            ));
        }
    }
    let header = std::str::from_utf8(headers)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid model headers"))?;
    let mut length = None;
    let mut json_type = false;
    for line in header.split("\r\n").skip(1).filter(|line| !line.is_empty()) {
        let (name, value) = line
            .split_once(':')
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "invalid model header"))?;
        if name.is_empty()
            || !name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid header name",
            ));
        }
        if name.eq_ignore_ascii_case("transfer-encoding") {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "chunked model request denied",
            ));
        }
        if name.eq_ignore_ascii_case("connection") {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "model connection header denied",
            ));
        }
        if name.eq_ignore_ascii_case("content-type") && route == b"POST /release HTTP/1.1" {
            if json_type || value.trim() != "application/json" {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "invalid release content type",
                ));
            }
            json_type = true;
        }
        if name.eq_ignore_ascii_case("content-length") {
            if length.is_some() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "duplicate model length",
                ));
            }
            length =
                Some(value.trim().parse::<usize>().map_err(|_| {
                    io::Error::new(io::ErrorKind::InvalidData, "invalid model length")
                })?);
        }
    }
    if route == b"POST /release HTTP/1.1"
        && (!json_type || length.is_none_or(|n| !(1..=64).contains(&n)))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid release length or content type",
        ));
    }
    let length = length.unwrap_or(0);
    if length > MAX_REQUEST_BODY_BYTES
        || (route == b"GET /v1/models HTTP/1.1" && length != 0)
        || (matches!(
            route,
            b"POST /v1/chat/completions HTTP/1.1"
                | b"POST /v1/chat/completions/input_tokens HTTP/1.1"
        ) && length == 0)
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "model body length denied",
        ));
    }
    Ok(length)
}

pub(super) fn peer_pid(stream: &UnixStream) -> io::Result<u32> {
    #[cfg(target_os = "macos")]
    {
        let mut pid: libc::pid_t = 0;
        let mut size = size_of::<libc::pid_t>() as libc::socklen_t;
        let status = unsafe {
            libc::getsockopt(
                stream.as_raw_fd(),
                libc::SOL_LOCAL,
                libc::LOCAL_PEERPID,
                (&mut pid as *mut libc::pid_t).cast(),
                &mut size,
            )
        };
        if status != 0 || size as usize != size_of::<libc::pid_t>() {
            return Err(io::Error::last_os_error());
        }
        if pid <= 1 {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        Ok(pid as u32)
    }
    #[cfg(target_os = "linux")]
    {
        let mut credentials = std::mem::MaybeUninit::<libc::ucred>::zeroed();
        let mut size = size_of::<libc::ucred>() as libc::socklen_t;
        let status = unsafe {
            libc::getsockopt(
                stream.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_PEERCRED,
                credentials.as_mut_ptr().cast(),
                &mut size,
            )
        };
        if status != 0 || size as usize != size_of::<libc::ucred>() {
            return Err(io::Error::last_os_error());
        }
        let pid = unsafe { credentials.assume_init() }.pid;
        (pid > 1)
            .then_some(pid as u32)
            .ok_or_else(|| io::Error::new(io::ErrorKind::PermissionDenied, "invalid peer pid"))
    }
}

pub(super) fn matches_generation(stream: &UnixStream, generation: (u32, u64)) -> bool {
    peer_pid(stream).ok() == Some(generation.0) && process_birth(generation.0) == Some(generation.1)
}

async fn refusal(client: &mut UnixStream, reason: &str) -> io::Result<()> {
    start_refusal(
        client,
        &elastos_common::local_engine::StartRefusal::from(reason),
    )
    .await
}

async fn start_refusal(
    client: &mut UnixStream,
    reason: &elastos_common::local_engine::StartRefusal,
) -> io::Result<()> {
    let body = serde_json::to_vec(reason)?;
    client.write_all(format!("HTTP/1.1 503 Service Unavailable\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n", body.len()).as_bytes()).await?;
    client.write_all(&body).await
}

async fn copy_request_body(
    client: &mut (impl tokio::io::AsyncRead + Unpin),
    engine: &mut (impl tokio::io::AsyncWrite + Unpin),
    mut remaining: usize,
    buffer: &mut [u8],
) -> io::Result<()> {
    let deadline = tokio::time::Instant::now() + HEADER_TIMEOUT;
    while remaining > 0 {
        let size = remaining.min(buffer.len());
        let count = tokio::time::timeout_at(deadline, client.read(&mut buffer[..size]))
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "model request body timeout"))??;
        if count == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "truncated model body",
            ));
        }
        engine.write_all(&buffer[..count]).await?;
        remaining -= count;
    }
    Ok(())
}

async fn copy_response(
    engine: &mut (impl tokio::io::AsyncRead + Unpin),
    client: &mut (impl tokio::io::AsyncWrite + Unpin),
    buffer: &mut [u8],
    response_started: &mut bool,
) -> io::Result<()> {
    loop {
        let count = engine.read(buffer).await?;
        if count == 0 {
            return Ok(());
        }
        *response_started = true;
        client.write_all(&buffer[..count]).await?;
    }
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Release {
    reason: ReleaseReason,
}
#[derive(serde::Deserialize)]
#[serde(rename_all = "snake_case")]
enum ReleaseReason {
    Stop,
    Idle,
    Pressure,
    Shutdown,
    Switch,
    Fault,
}
fn release_reason(body: &[u8]) -> io::Result<ReleaseReason> {
    let release: Release = serde_json::from_slice(body)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid release reason"))?;
    Ok(release.reason)
}

#[cfg(target_os = "macos")]
pub(super) fn process_birth(pid: u32) -> Option<u64> {
    let info = process_info(pid)?;
    Some((info.pbi_start_tvsec << 20) | info.pbi_start_tvusec)
}

#[cfg(all(target_os = "macos", not(elastos_unsupported_os_check)))]
pub(super) fn child_birth(pid: u32, parent: u32) -> Option<u64> {
    let info = process_info(pid)?;
    (info.pbi_ppid == parent).then_some((info.pbi_start_tvsec << 20) | info.pbi_start_tvusec)
}

#[cfg(target_os = "linux")]
pub(super) fn process_birth(pid: u32) -> Option<u64> {
    Some(linux_process_info(pid)?.1)
}

#[cfg(target_os = "linux")]
fn linux_process_info(pid: u32) -> Option<(u32, u64)> {
    // The comm field is parenthesized and may contain spaces or ')' itself.
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let fields: Vec<_> = stat.rsplit_once(") ")?.1.split_whitespace().collect();
    if fields.first().copied() == Some("Z") || fields.first().copied() == Some("X") {
        return None;
    }
    Some((fields.get(1)?.parse().ok()?, fields.get(19)?.parse().ok()?))
}

#[cfg(target_os = "macos")]
fn process_info(pid: u32) -> Option<libc::proc_bsdinfo> {
    let mut info = MaybeUninit::<libc::proc_bsdinfo>::zeroed();
    let size = size_of::<libc::proc_bsdinfo>();
    let result = unsafe {
        libc::proc_pidinfo(
            pid as libc::c_int,
            libc::PROC_PIDTBSDINFO,
            0,
            info.as_mut_ptr().cast(),
            size as libc::c_int,
        )
    };
    if result != size as libc::c_int {
        return None;
    }
    let info = unsafe { info.assume_init() };
    (info.pbi_pid == pid && info.pbi_status != libc::SZOMB).then_some(info)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn r10_closed_routes_refuse_before_forwarding_any_bytes() {
        use super::super::engine_owner::tests::{broker_sink_owner, Fixture};
        let fixture = Fixture::new();
        let root = tempfile::tempdir_in("/tmp").unwrap();
        let socket = root.path().join("broker.sock");
        let engine = root.path().join("engine.sock");
        let listener = UnixListener::bind(&engine).unwrap();
        let owner = broker_sink_owner(&fixture, socket.to_str().unwrap(), engine).await;
        let pid = std::process::id();
        let birth = process_birth(pid).unwrap();
        // Check policy independently of the OS's close-with-unread-body behavior.
        let policy_socket = root.path().join("policy.sock");
        let policy_listener = UnixListener::bind(&policy_socket).unwrap();
        for route in ["GET /props", "POST /elsewhere", "POST /tokenize"] {
            let mut client = UnixStream::connect(&policy_socket).await.unwrap();
            let (mut accepted, _) = policy_listener.accept().await.unwrap();
            client
                .write_all(format!("{route} HTTP/1.1\r\nContent-Length: 2\r\n\r\n{{}}").as_bytes())
                .await
                .unwrap();
            let result = tokio::time::timeout(
                Duration::from_secs(1),
                forward(
                    &mut accepted,
                    socket.to_str().unwrap(),
                    &owner,
                    &AtomicU32::new(pid),
                    &AtomicU64::new(birth),
                    &BrokerBudget::new(),
                    &mut false,
                ),
            )
            .await
            .unwrap_or_else(|_| panic!("{route}: closed route waited for an engine"));
            let error = result.expect_err("closed route reached the engine");
            assert_eq!(
                error.kind(),
                io::ErrorKind::PermissionDenied,
                "{route}: {error:?}"
            );
            assert_eq!(
                error.to_string(),
                "model route denied",
                "{route}: {error:?}"
            );
        }
        let (sent, mut observed) = tokio::sync::mpsc::unbounded_channel();
        let sink = tokio::spawn(async move {
            loop {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut bytes = vec![0; 4096];
                let count = stream.read(&mut bytes).await.unwrap();
                sent.send(count).unwrap();
                stream
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n")
                    .await
                    .unwrap();
            }
        });
        let task = start(
            socket.to_str().unwrap(),
            owner.clone(),
            Arc::new(AtomicU32::new(pid)),
            Arc::new(AtomicU64::new(process_birth(pid).unwrap())),
            BrokerBudget::new(),
        )
        .unwrap();
        // Positive control proves this assigned route reaches the owned sink.
        let mut client = UnixStream::connect(&socket).await.unwrap();
        client
            .write_all(b"GET /v1/models HTTP/1.1\r\nHost: localhost\r\n\r\n")
            .await
            .unwrap();
        let mut reply = String::new();
        client.read_to_string(&mut reply).await.unwrap();
        assert!(reply.starts_with("HTTP/1.1 200"), "{reply}");
        assert!(observed.recv().await.unwrap() > 0);
        for route in ["GET /props", "POST /elsewhere", "POST /tokenize"] {
            let mut client = UnixStream::connect(&socket).await.unwrap();
            client
                .write_all(format!("{route} HTTP/1.1\r\nContent-Length: 2\r\n\r\n{{}}").as_bytes())
                .await
                .unwrap();
            let mut reply = String::new();
            let result =
                tokio::time::timeout(Duration::from_secs(1), client.read_to_string(&mut reply))
                    .await
                    .unwrap();
            // Denial closes before reading the untrusted body. Linux may
            // surface ECONNRESET or EACCES instead of an HTTP refusal.
            #[cfg(target_os = "linux")]
            {
                if let Err(error) = &result {
                    assert!(
                        matches!(error.raw_os_error(), Some(libc::ECONNRESET | libc::EACCES)),
                        "{route}: unexpected refusal {error:?}, reply={reply:?}"
                    );
                    continue;
                }
            }
            #[cfg(not(target_os = "linux"))]
            {
                result
                    .as_ref()
                    .expect("macOS closed route returns an HTTP refusal");
            }
            assert!(
                reply.starts_with("HTTP/1.1 503"),
                "{route}: expected HTTP 503, observed result={result:?}, reply={reply:?}"
            );
            let (headers, body) = reply.split_once("\r\n\r\n").unwrap();
            let length = headers
                .lines()
                .find_map(|line| line.strip_prefix("Content-Length: "))
                .unwrap()
                .parse::<usize>()
                .unwrap();
            assert_eq!(body.len(), length, "truncated refusal: {reply}");
            let refusal: elastos_common::local_engine::StartRefusal =
                serde_json::from_str(body).unwrap();
            assert_eq!(refusal.refusal, "model route denied");
        }
        assert!(
            tokio::time::timeout(Duration::from_millis(100), observed.recv())
                .await
                .is_err(),
            "denied routes forwarded bytes"
        );
        task.abort();
        sink.abort();
        let _ = task.await;
        let _ = sink.await;
        owner.release(None).await.unwrap();
    }

    #[test]
    fn r9_inference_bodies_reject_oversize_and_chunking() {
        for route in [
            "POST /v1/chat/completions HTTP/1.1",
            "POST /v1/chat/completions/input_tokens HTTP/1.1",
        ] {
            for headers in [
                "Content-Length: 4194305",
                "Transfer-Encoding: chunked",
                "Content-Length: 2\r\nTransfer-Encoding: chunked",
                "Content-Length: 2\r\nContent-Length: 2",
            ] {
                let bytes = format!("{route}\r\n{headers}\r\n\r\n");
                assert!(
                    request_body_length(bytes.as_bytes(), route.as_bytes()).is_err(),
                    "{headers}"
                );
            }
            let bytes = format!("{route}\r\nContent-Length: 4194304\r\n\r\n");
            assert_eq!(
                request_body_length(bytes.as_bytes(), route.as_bytes()).unwrap(),
                MAX_REQUEST_BODY_BYTES
            );
        }
    }

    #[tokio::test]
    async fn r9_inference_body_read_has_a_short_deadline() {
        let (mut reader, _writer) = tokio::io::duplex(64);
        let result = tokio::time::timeout(
            HEADER_TIMEOUT + Duration::from_secs(1),
            copy_request_body(
                &mut reader,
                &mut tokio::io::sink(),
                MAX_REQUEST_BODY_BYTES,
                &mut [0; COPY_BUFFER_BYTES],
            ),
        )
        .await
        .expect("body read held a connection past the deadline");
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::TimedOut);
    }

    #[tokio::test]
    async fn r9_excess_provider_connections_are_closed_without_new_tasks() {
        let root = tempfile::tempdir_in("/tmp").unwrap();
        let pid = std::process::id();
        let fixture = super::super::engine_owner::tests::Fixture::new();
        let budget = BrokerBudget::new();
        let mut brokers = Vec::new();
        let mut owners = Vec::new();
        let mut paths = Vec::new();
        for index in 0..8 {
            let path = root.path().join(format!("broker-{index}.sock"));
            let owner = super::super::engine_owner::tests::broker_sink_owner(
                &fixture,
                path.to_str().unwrap(),
                root.path().join("engine.sock"),
            )
            .await;
            brokers.push(
                start(
                    path.to_str().unwrap(),
                    owner.clone(),
                    Arc::new(AtomicU32::new(pid)),
                    Arc::new(AtomicU64::new(process_birth(pid).unwrap())),
                    budget.clone(),
                )
                .unwrap(),
            );
            paths.push(path);
            owners.push(owner);
        }
        let mut clients = Vec::new();
        for index in 0..MAX_CONNECTIONS {
            clients.push(
                UnixStream::connect(&paths[index % paths.len()])
                    .await
                    .unwrap(),
            );
        }
        tokio::time::timeout(Duration::from_millis(500), async {
            while budget.connections.available_permits() != 0 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        let mut extra = UnixStream::connect(&paths[7]).await.unwrap();
        let mut byte = [0];
        assert_eq!(
            tokio::time::timeout(Duration::from_millis(500), extra.read(&mut byte))
                .await
                .unwrap()
                .unwrap(),
            0
        );
        for broker in &brokers {
            broker.abort();
        }
        for broker in brokers {
            let _ = broker.await;
        }
        tokio::time::timeout(Duration::from_millis(500), async {
            while budget.connections.available_permits() != MAX_CONNECTIONS {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        for owner in owners {
            owner.release(None).await.unwrap();
        }
    }

    #[tokio::test]
    async fn r23_vacant_slot_refuses_without_body_or_permits() {
        use super::super::engine_owner::tests::{broker_sink_owner, Fixture};
        let fixture = Fixture::new();
        let root = tempfile::tempdir_in("/tmp").unwrap();
        let assigned = root.path().join("assigned.sock");
        let vacant = root.path().join("vacant.sock");
        let owner = broker_sink_owner(
            &fixture,
            assigned.to_str().unwrap(),
            root.path().join("engine.sock"),
        )
        .await;
        let budget = BrokerBudget::new();
        let pid = std::process::id();
        let birth = process_birth(pid).unwrap();
        let task = start(
            vacant.to_str().unwrap(),
            owner.clone(),
            Arc::new(AtomicU32::new(pid)),
            Arc::new(AtomicU64::new(birth)),
            budget.clone(),
        )
        .unwrap();
        let mut client = UnixStream::connect(&vacant).await.unwrap();
        assert_eq!(
            tokio::time::timeout(Duration::from_millis(100), client.read(&mut [0]))
                .await
                .unwrap()
                .unwrap(),
            0
        );
        assert_eq!(budget.connections.available_permits(), MAX_CONNECTIONS);
        assert_eq!(budget.bytes.available_permits(), MAX_SHARED_BUFFER_BYTES);
        task.abort();
        let _ = task.await;
        owner.release(None).await.unwrap();
    }

    #[tokio::test]
    async fn r23_vacant_forward_refuses_before_reading_body() {
        use super::super::engine_owner::tests::{broker_sink_owner, Fixture};
        let fixture = Fixture::new();
        let root = tempfile::tempdir_in("/tmp").unwrap();
        let assigned = root.path().join("assigned.sock");
        let vacant = root.path().join("vacant.sock");
        let owner = broker_sink_owner(
            &fixture,
            assigned.to_str().unwrap(),
            root.path().join("engine.sock"),
        )
        .await;
        let budget = BrokerBudget::new();
        let pid = std::process::id();
        let birth = process_birth(pid).unwrap();
        let (mut client, mut accepted) = UnixStream::pair().unwrap();
        client
            .write_all(b"POST /v1/chat/completions HTTP/1.1\r\nContent-Length: 4194304\r\n\r\n")
            .await
            .unwrap();
        let error = tokio::time::timeout(
            Duration::from_millis(100),
            forward(
                &mut accepted,
                vacant.to_str().unwrap(),
                &owner,
                &AtomicU32::new(pid),
                &AtomicU64::new(birth),
                &budget,
                &mut false,
            ),
        )
        .await
        .unwrap()
        .unwrap_err();
        assert!(error.to_string().contains("vacant slot"), "{error}");
        assert_eq!(budget.bytes.available_permits(), MAX_SHARED_BUFFER_BYTES);
        owner.provider_exited().await;
    }

    const R40_REQUEST: &[u8] = b"GET /v1/models HTTP/1.1\r\nHost: localhost\r\n\r\n";

    /// A live process that is not this one, with its true birth.
    fn r40_other_process() -> (u32, u64) {
        let parent = unsafe { libc::getppid() } as u32;
        (parent, process_birth(parent).unwrap())
    }

    // The broker serves one provider process. A peer with another PID, or
    // the right PID after its birth changed, is refused before the broker
    // reads the request, asks the owner or connects to the engine.
    #[tokio::test]
    async fn r40_wrong_provider_client_is_refused_before_request_bytes() {
        use super::super::engine_owner::tests::{broker_sink_owner, Fixture};
        let fixture = Fixture::new();
        let root = tempfile::tempdir_in("/tmp").unwrap();
        let path = root.path().join("assigned.sock");
        let engine_path = root.path().join("engine.sock");
        let engine = UnixListener::bind(&engine_path).unwrap();
        let owner = broker_sink_owner(&fixture, path.to_str().unwrap(), engine_path).await;
        let pid = std::process::id();
        let birth = process_birth(pid).unwrap();
        let other = r40_other_process();
        for (label, expected) in [
            ("another process", other),
            ("a stale birth", (pid, birth + 1)),
            ("no provider", (0, birth)),
        ] {
            let (mut client, mut accepted) = UnixStream::pair().unwrap();
            client.write_all(R40_REQUEST).await.unwrap();
            let result = tokio::time::timeout(
                Duration::from_secs(2),
                forward(
                    &mut accepted,
                    path.to_str().unwrap(),
                    &owner,
                    &AtomicU32::new(expected.0),
                    &AtomicU64::new(expected.1),
                    &BrokerBudget::new(),
                    &mut false,
                ),
            )
            .await;
            let reached = tokio::time::timeout(Duration::from_millis(50), engine.accept()).await;
            assert!(reached.is_err(), "{label}: the broker reached the engine");
            let error = result
                .unwrap_or_else(|_| panic!("{label}: the broker served the request"))
                .expect_err(label);
            assert_eq!(error.kind(), io::ErrorKind::PermissionDenied, "{label}");
            assert_eq!(error.to_string(), "wrong model client", "{label}");
            let mut unread = vec![0; R40_REQUEST.len()];
            accepted.read_exact(&mut unread).await.unwrap();
            assert_eq!(unread, R40_REQUEST, "{label}: request bytes were consumed");
        }
        owner.provider_exited().await;
    }

    // Ensure names one engine generation. A listener at that socket that is
    // another process, or the named PID with another birth, gets no request
    // bytes: the broker checks the connected peer first.
    #[tokio::test]
    async fn r40_wrong_engine_generation_is_refused_before_request_bytes() {
        use super::super::engine_owner::tests::{broker_sink_owner_naming, Fixture};
        let fixture = Fixture::new();
        let root = tempfile::tempdir_in("/tmp").unwrap();
        let path = root.path().join("assigned.sock");
        let pid = std::process::id();
        let birth = process_birth(pid).unwrap();
        for (label, named) in [
            ("another process", r40_other_process()),
            ("a stale birth", (pid, birth + 1)),
        ] {
            // This test process listens at the engine socket, so the peer the
            // broker connects to is (pid, birth) and never the named one.
            let engine_path = root.path().join(format!("engine-{}.sock", named.0));
            let _ = std::fs::remove_file(&engine_path);
            let engine = UnixListener::bind(&engine_path).unwrap();
            let received = tokio::spawn(async move {
                let (mut stream, _) = engine.accept().await.unwrap();
                let mut bytes = Vec::new();
                let _ = stream.read_to_end(&mut bytes).await;
                bytes
            });
            let owner =
                broker_sink_owner_naming(&fixture, path.to_str().unwrap(), engine_path, named)
                    .await;
            let (mut client, mut accepted) = UnixStream::pair().unwrap();
            client.write_all(R40_REQUEST).await.unwrap();
            let result = tokio::time::timeout(
                Duration::from_secs(2),
                forward(
                    &mut accepted,
                    path.to_str().unwrap(),
                    &owner,
                    &AtomicU32::new(pid),
                    &AtomicU64::new(birth),
                    &BrokerBudget::new(),
                    &mut false,
                ),
            )
            .await;
            // A dropped or finished forward closes its engine stream.
            let received = tokio::time::timeout(Duration::from_secs(2), received)
                .await
                .unwrap()
                .unwrap();
            assert!(
                received.is_empty(),
                "{label}: {} request bytes reached the wrong engine",
                received.len()
            );
            let error = result
                .unwrap_or_else(|_| panic!("{label}: the broker served the request"))
                .expect_err(label);
            assert_eq!(error.kind(), io::ErrorKind::PermissionDenied, "{label}");
            assert_eq!(error.to_string(), "wrong model engine", "{label}");
            owner.provider_exited().await;
        }
    }

    #[tokio::test]
    async fn r23_post_body_is_preserved_while_ensure_waits() {
        use super::super::engine_owner::tests::{broker_sink_owner, Fixture};
        let fixture = Fixture::new();
        let root = tempfile::tempdir_in("/tmp").unwrap();
        let path = root.path().join("assigned.sock");
        let owner = broker_sink_owner(
            &fixture,
            path.to_str().unwrap(),
            root.path().join("missing-engine.sock"),
        )
        .await;
        let (mut client, mut accepted) = UnixStream::pair().unwrap();
        client
            .write_all(b"POST /v1/chat/completions HTTP/1.1\r\nContent-Length: 2\r\n\r\n{}")
            .await
            .unwrap();
        let pid = std::process::id();
        let error = forward(
            &mut accepted,
            path.to_str().unwrap(),
            &owner,
            &AtomicU32::new(pid),
            &AtomicU64::new(process_birth(pid).unwrap()),
            &BrokerBudget::new(),
            &mut false,
        )
        .await
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
        let mut body = [0; 2];
        tokio::time::timeout(Duration::from_millis(100), accepted.read_exact(&mut body))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(&body, b"{}");
        owner.provider_exited().await;
    }

    #[tokio::test]
    async fn r23_shared_byte_budget_rejects_headers_before_body() {
        use super::super::engine_owner::tests::{broker_sink_owner, Fixture};
        let fixture = Fixture::new();
        let root = tempfile::tempdir_in("/tmp").unwrap();
        let path = root.path().join("assigned.sock");
        let owner = broker_sink_owner(
            &fixture,
            path.to_str().unwrap(),
            root.path().join("engine.sock"),
        )
        .await;
        let budget = BrokerBudget::with_limits(MAX_CONNECTIONS, HEADER_BUDGET_STEP);
        let held = budget.reserve(HEADER_BUDGET_STEP).unwrap();
        let (mut client, mut accepted) = UnixStream::pair().unwrap();
        client
            .write_all(b"POST /v1/chat/completions HTTP/1.1\r\nContent-Length: 4194304\r\n\r\n")
            .await
            .unwrap();
        let pid = std::process::id();
        let error = tokio::time::timeout(
            Duration::from_millis(100),
            forward(
                &mut accepted,
                path.to_str().unwrap(),
                &owner,
                &AtomicU32::new(pid),
                &AtomicU64::new(process_birth(pid).unwrap()),
                &budget.clone(),
                &mut false,
            ),
        )
        .await
        .unwrap()
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::OutOfMemory);
        assert_eq!(budget.bytes.available_permits(), 0);
        drop(held);
        assert_eq!(budget.bytes.available_permits(), HEADER_BUDGET_STEP);
        owner.provider_exited().await;
    }

    #[tokio::test]
    async fn r23_many_slots_share_streaming_byte_budget() {
        use super::super::engine_owner::tests::{broker_sink_owner, Fixture};
        let fixture = Fixture::new();
        let root = tempfile::tempdir_in("/tmp").unwrap();
        let limit = 2 * COPY_BUFFER_BYTES + HEADER_BUDGET_STEP;
        let budget = BrokerBudget::with_limits(MAX_CONNECTIONS, limit);
        let pid = std::process::id();
        let mut tasks = JoinSet::new();
        let mut paths = Vec::new();
        let mut owners = Vec::new();
        let mut brokers = Vec::new();
        for index in 0..8 {
            let path = root.path().join(format!("{index}.sock"));
            let engine = root.path().join(format!("engine-{index}.sock"));
            let listener = UnixListener::bind(&engine).unwrap();
            let owner = broker_sink_owner(&fixture, path.to_str().unwrap(), engine).await;
            tasks.spawn(async move {
                loop {
                    let (mut stream, _) = listener.accept().await.unwrap();
                    let mut header = Vec::new();
                    while !header.ends_with(b"\r\n\r\n") {
                        let mut byte = [0];
                        if stream.read_exact(&mut byte).await.is_err() {
                            break;
                        }
                        header.push(byte[0]);
                    }
                    if !header.ends_with(b"\r\n\r\n") {
                        continue;
                    }
                    let mut body = (&mut stream).take(MAX_REQUEST_BODY_BYTES as u64);
                    if tokio::io::copy(&mut body, &mut tokio::io::sink())
                        .await
                        .unwrap_or(0)
                        != MAX_REQUEST_BODY_BYTES as u64
                    {
                        continue;
                    }
                    stream
                        .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n")
                        .await
                        .unwrap();
                }
            });
            let broker = start(
                path.to_str().unwrap(),
                owner.clone(),
                Arc::new(AtomicU32::new(pid)),
                Arc::new(AtomicU64::new(process_birth(pid).unwrap())),
                budget.clone(),
            )
            .unwrap();
            brokers.push(broker);
            paths.push(path);
            owners.push(owner);
        }
        let mut oversized = JoinSet::new();
        for path in &paths {
            let path = path.clone();
            oversized.spawn(async move {
                let mut stream = UnixStream::connect(path).await.unwrap();
                stream
                    .write_all(
                        b"POST /v1/chat/completions HTTP/1.1\r\nContent-Length: 4194305\r\n\r\n",
                    )
                    .await
                    .unwrap();
                let mut reply = String::new();
                tokio::time::timeout(
                    Duration::from_millis(500),
                    stream.read_to_string(&mut reply),
                )
                .await
                .unwrap()
                .unwrap();
                assert!(reply.starts_with("HTTP/1.1 503"), "{reply}");
            });
        }
        while let Some(result) = oversized.join_next().await {
            result.unwrap();
        }
        let mut clients = Vec::new();
        for path in &paths[..2] {
            let mut client = UnixStream::connect(path).await.unwrap();
            client
                .write_all(b"POST /v1/chat/completions HTTP/1.1\r\nContent-Length: 4194304\r\n\r\n")
                .await
                .unwrap();
            clients.push(client);
        }
        tokio::time::timeout(Duration::from_millis(500), async {
            while budget.bytes.available_permits() != HEADER_BUDGET_STEP {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        let mut refused = UnixStream::connect(&paths[2]).await.unwrap();
        refused
            .write_all(b"POST /v1/chat/completions HTTP/1.1\r\nContent-Length: 4194304\r\n\r\n")
            .await
            .unwrap();
        let mut reply = String::new();
        tokio::time::timeout(
            Duration::from_millis(500),
            refused.read_to_string(&mut reply),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(
            reply.contains("model broker byte budget exceeded"),
            "{reply}"
        );
        let mut sending = JoinSet::new();
        for mut client in clients {
            sending.spawn(async move {
                for _ in 0..MAX_REQUEST_BODY_BYTES / COPY_BUFFER_BYTES {
                    client.write_all(&[42; COPY_BUFFER_BYTES]).await.unwrap();
                }
                let mut reply = String::new();
                client.read_to_string(&mut reply).await.unwrap();
                assert!(reply.starts_with("HTTP/1.1 200"), "{reply}");
            });
        }
        while let Some(result) = sending.join_next().await {
            result.unwrap();
        }
        tokio::time::timeout(Duration::from_millis(500), async {
            while budget.bytes.available_permits() != limit
                || budget.connections.available_permits() != MAX_CONNECTIONS
            {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        for broker in &brokers {
            broker.abort();
        }
        for broker in brokers {
            let _ = broker.await;
        }
        tasks.abort_all();
        while tasks.join_next().await.is_some() {}
        for owner in owners {
            owner.provider_exited().await;
        }
    }

    struct ResetResponse(bool);
    impl tokio::io::AsyncRead for ResetResponse {
        fn poll_read(
            mut self: std::pin::Pin<&mut Self>,
            _: &mut std::task::Context<'_>,
            buffer: &mut tokio::io::ReadBuf<'_>,
        ) -> std::task::Poll<io::Result<()>> {
            if self.0 {
                return std::task::Poll::Ready(Err(io::Error::from(
                    io::ErrorKind::ConnectionReset,
                )));
            }
            self.0 = true;
            buffer.put_slice(b"HTTP/1.1 200 OK\r\n\r\npartial");
            std::task::Poll::Ready(Ok(()))
        }
    }

    #[tokio::test]
    async fn r23_response_reset_preserves_started_state() {
        for already_reset in [false, true] {
            let mut engine = ResetResponse(already_reset);
            let (mut client, mut peer) = UnixStream::pair().unwrap();
            let mut started = false;
            let result = copy_response(
                &mut engine,
                &mut client,
                &mut [0; COPY_BUFFER_BYTES],
                &mut started,
            )
            .await;
            assert_eq!(
                result.as_ref().unwrap_err().kind(),
                io::ErrorKind::ConnectionReset
            );
            assert_eq!(started, !already_reset);
            finish_response(&mut client, result, started).await;
            drop(client);
            let mut received = String::new();
            peer.read_to_string(&mut received).await.unwrap();
            if already_reset {
                assert!(received.starts_with("HTTP/1.1 503"), "{received}");
            } else {
                assert_eq!(received, "HTTP/1.1 200 OK\r\n\r\npartial");
            }
        }
    }

    #[tokio::test]
    async fn r23_response_timeout_and_engine_drop_close_partial_response() {
        for timeout in [false, true] {
            let (mut engine, mut writer) = UnixStream::pair().unwrap();
            writer
                .write_all(b"HTTP/1.1 200 OK\r\n\r\npartial")
                .await
                .unwrap();
            let (mut client, mut peer) = UnixStream::pair().unwrap();
            let mut started = false;
            let mut buffer = [0; COPY_BUFFER_BYTES];
            let result = if timeout {
                assert!(tokio::time::timeout(
                    Duration::from_millis(20),
                    copy_response(&mut engine, &mut client, &mut buffer, &mut started)
                )
                .await
                .is_err());
                Err(io::Error::from(io::ErrorKind::TimedOut))
            } else {
                drop(writer);
                copy_response(&mut engine, &mut client, &mut buffer, &mut started).await
            };
            assert!(started);
            finish_response(&mut client, result, started).await;
            drop(client);
            let mut received = String::new();
            peer.read_to_string(&mut received).await.unwrap();
            assert_eq!(received, "HTTP/1.1 200 OK\r\n\r\npartial");
        }
    }

    #[tokio::test]
    async fn r23_streaming_body_stops_at_length_and_truncation() {
        let mut input = &b"bodyNEXT"[..];
        let mut output = Vec::new();
        copy_request_body(&mut input, &mut output, 4, &mut [0; 2])
            .await
            .unwrap();
        assert_eq!(output, b"body");
        assert_eq!(input, b"NEXT");
        let error = copy_request_body(&mut &b"short"[..], &mut tokio::io::sink(), 6, &mut [0; 2])
            .await
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof);
    }

    #[tokio::test]
    async fn r23_slow_trickle_uses_one_body_deadline() {
        let (mut reader, mut writer) = tokio::io::duplex(64);
        let trickle = tokio::spawn(async move {
            loop {
                if writer.write_all(b"x").await.is_err() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        });
        let start = tokio::time::Instant::now();
        let error = copy_request_body(
            &mut reader,
            &mut tokio::io::sink(),
            MAX_REQUEST_BODY_BYTES,
            &mut [0; COPY_BUFFER_BYTES],
        )
        .await
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert!(start.elapsed() < HEADER_TIMEOUT + Duration::from_millis(500));
        trickle.abort();
        let _ = trickle.await;
    }

    #[test]
    fn release_has_one_closed_reason_and_exact_headers() {
        for reason in ["stop", "idle", "pressure", "shutdown", "switch", "fault"] {
            assert!(release_reason(format!(r#"{{"reason":"{reason}"}}"#).as_bytes()).is_ok());
        }
        for body in [
            r#"{"reason":"other"}"#,
            r#"{"reason":"stop","extra":1}"#,
            r#"{"reason":"stop","reason":"idle"}"#,
            "{}",
            "[]",
        ] {
            assert!(release_reason(body.as_bytes()).is_err(), "{body}");
        }
        let route = b"POST /release HTTP/1.1";
        assert_eq!(request_body_length(b"POST /release HTTP/1.1\r\nContent-Type: application/json\r\nContent-Length: 17\r\n\r\n", route).unwrap(), 17);
        for headers in ["Content-Length: 0\r\nContent-Type: application/json", "Content-Length: 65\r\nContent-Type: application/json", "Content-Type: application/json", "Content-Length: 17", "Content-Length: 17\r\nContent-Length: 17\r\nContent-Type: application/json", "Content-Length: 17\r\nContent-Type: application/json\r\nConnection: close", "Content-Length: 17\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked", "Content-Length: 17\r\nContent-Type: application/json\r\nContent-Type: application/json"] {
            assert!(request_body_length(format!("POST /release HTTP/1.1\r\n{headers}\r\n\r\n").as_bytes(), route).is_err(), "{headers}");
        }
    }
}

#[cfg(test)]
mod r24_tests {
    use super::*;
    #[test]
    fn r24_rejects_lf_smuggling_and_invalid_header_names() {
        for bad in [
            "X: a\n\r\nGET /props?x=: HTTP/1.1",
            "X: a\rb",
            "X: a\0b",
            "X : b",
            "X(): b",
            ": b",
            "X: a\u{7f}",
        ] {
            let request = format!("GET /v1/models HTTP/1.1\r\n{bad}\r\n\r\n");
            assert!(
                request_body_length(request.as_bytes(), b"GET /v1/models HTTP/1.1").is_err(),
                "{bad:?}"
            );
        }
        let headers = b"GET /v1/models HTTP/1.1\r\nHost: localhost\r\nX-Hidden: foo\r\nAccept: application/json\r\n\r\n";
        assert_eq!(serialized_request(headers, b"GET /v1/models HTTP/1.1").unwrap(), b"GET /v1/models HTTP/1.1\r\nHost: localhost\r\nAccept: application/json\r\nConnection: close\r\n\r\n");
    }
    #[test]
    fn r24_accept_resource_pressure_is_recoverable() {
        for errno in [libc::EMFILE, libc::ENFILE, libc::ECONNABORTED, libc::EINTR] {
            assert!(transient_accept_error(&io::Error::from_raw_os_error(errno)));
        }
        assert!(!transient_accept_error(&io::Error::from_raw_os_error(
            libc::EBADF
        )));
    }
}
