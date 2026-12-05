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
const HEADER_TIMEOUT: Duration = Duration::from_secs(2);
// Model-provider admits runs up to one hour; allow a small close-out margin.
const CONNECTION_TIMEOUT: Duration = Duration::from_secs(3605);

pub(super) fn start(
    broker_path: &str,
    owner: super::engine_owner::EngineOwner,
    provider_pid: Arc<AtomicU32>,
    provider_birth: Arc<AtomicU64>,
) -> io::Result<JoinHandle<()>> {
    let listener = UnixListener::bind(broker_path)?;
    let slot = broker_path.to_string();
    Ok(tokio::spawn(async move {
        let mut connections = JoinSet::new();
        let permits = Arc::new(Semaphore::new(MAX_CONNECTIONS));
        let mut monitor = tokio::time::interval(Duration::from_secs(1));
        loop {
            tokio::select! {
                accepted = listener.accept() => {
                    let Ok((mut client, _)) = accepted else { break };
                    let Ok(permit) = permits.clone().try_acquire_owned() else { continue };
                    let owner = owner.clone();
                    let slot = slot.clone();
                    let provider_pid = provider_pid.clone();
                    let provider_birth = provider_birth.clone();
                    connections.spawn(async move {
                        let _permit = permit;
                        let result = tokio::time::timeout(
                            CONNECTION_TIMEOUT,
                            forward(&mut client, &slot, &owner, &provider_pid, &provider_birth),
                        ).await.unwrap_or_else(|_| Err(io::Error::new(io::ErrorKind::TimedOut, "model connection timeout")));
                        if let Err(error) = result { let _ = refusal(&mut client, &error.to_string()).await; }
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

async fn forward(
    client: &mut UnixStream,
    slot: &str,
    owner: &super::engine_owner::EngineOwner,
    provider_pid: &AtomicU32,
    provider_birth: &AtomicU64,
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
    let mut request = Vec::with_capacity(1024);
    tokio::time::timeout(HEADER_TIMEOUT, async {
        let mut byte = [0u8; 1];
        while !request.ends_with(b"\r\n\r\n") {
            if request.len() >= MAX_HEADER_BYTES || client.read_exact(&mut byte).await.is_err() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "invalid model request",
                ));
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
    if route == b"POST /release HTTP/1.1" {
        let mut body = vec![0; body_length];
        tokio::time::timeout(HEADER_TIMEOUT, client.read_exact(&mut body))
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "model release body timeout"))??;
        let _reason = release_reason(&body)?;
        return match owner.release(Some(slot)).await {
            Ok(()) => {
                client
                    .write_all(b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\n\r\n")
                    .await
            }
            Err(reason) => refusal(client, &reason).await,
        };
    }
    let payload = request_payload(client, body_length).await?;
    let mut disconnect = [0; 1];
    let ensure = tokio::select! {
        result = owner.ensure(slot) => result,
        _ = client.read(&mut disconnect) => return Err(io::Error::new(io::ErrorKind::ConnectionAborted, "engine ensure cancelled: client disconnected or pipelined")),
    };
    let (engine_path, generation) = match ensure {
        Ok(engine) => engine,
        Err(reason) => return start_refusal(client, &reason).await,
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
    engine.write_all(&request[..request.len() - 2]).await?;
    engine.write_all(b"Connection: close\r\n\r\n").await?;
    engine.write_all(&payload).await?;
    // A pipelined second request remains on the provider connection.
    tokio::io::copy(&mut engine, client).await?;
    Ok(())
}

fn request_body_length(headers: &[u8], route: &[u8]) -> io::Result<usize> {
    let header = std::str::from_utf8(headers)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid model headers"))?;
    let mut length = None;
    let mut json_type = false;
    for line in header.split("\r\n").skip(1).filter(|line| !line.is_empty()) {
        let (name, value) = line
            .split_once(':')
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "invalid model header"))?;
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

fn peer_pid(stream: &UnixStream) -> io::Result<u32> {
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
        if status != 0 || size as usize != size_of::<libc::pid_t>() || pid <= 1 {
            return Err(io::Error::last_os_error());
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

async fn request_payload(
    client: &mut (impl tokio::io::AsyncRead + Unpin),
    length: usize,
) -> io::Result<Vec<u8>> {
    let mut payload = vec![0; length];
    tokio::time::timeout(HEADER_TIMEOUT, client.read_exact(&mut payload))
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "model request body timeout"))??;
    Ok(payload)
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
            request_payload(&mut reader, MAX_REQUEST_BODY_BYTES),
        )
        .await
        .expect("body read held a connection past the deadline");
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::TimedOut);
    }

    #[tokio::test]
    async fn r9_excess_provider_connections_are_closed_without_new_tasks() {
        let root = tempfile::tempdir_in("/tmp").unwrap();
        let path = root.path().join("broker.sock");
        let pid = std::process::id();
        let authority =
            serde_json::from_str::<elastos_common::CapsuleManifest>(include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../../capsules/model-provider/capsule.json"
            )))
            .unwrap()
            .authority
            .unwrap();
        let owner = super::super::engine_owner::EngineOwner::new(authority);
        let task = start(
            path.to_str().unwrap(),
            owner.clone(),
            Arc::new(AtomicU32::new(pid)),
            Arc::new(AtomicU64::new(process_birth(pid).unwrap())),
        )
        .unwrap();
        let mut clients = Vec::new();
        for _ in 0..MAX_CONNECTIONS {
            clients.push(UnixStream::connect(&path).await.unwrap());
        }
        let mut extra = UnixStream::connect(&path).await.unwrap();
        let mut byte = [0];
        assert_eq!(
            tokio::time::timeout(Duration::from_millis(500), extra.read(&mut byte))
                .await
                .unwrap()
                .unwrap(),
            0
        );
        task.abort();
        let _ = task.await;
        owner.release(None).await.unwrap();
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
