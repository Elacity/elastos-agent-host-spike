//! How a request reaches one of Runtime's own sockets.
//!
//! On macOS the box names the sockets, and the client opens them by path. A
//! Linux box refuses every `connect`; there Runtime opens the connection and
//! hands it over on the channel that Init names.
use std::time::Duration;

/// Send `request`, and end with a timeout `limit` after this call: also while
/// the answer still arrives.
pub(crate) async fn send(
    request: reqwest::RequestBuilder,
    socket: Option<&str>,
    limit: Duration,
) -> reqwest::Result<reqwest::Response> {
    #[cfg(target_os = "linux")]
    if let (Some(socket), Some(channel)) = (socket, handed::CHANNEL.get()) {
        return handed::send(channel, request, socket, limit).await;
    }
    #[cfg(not(target_os = "linux"))]
    let _ = socket;
    request.timeout(limit).send().await
}

#[cfg(target_os = "linux")]
pub(crate) use handed::take_channel;

#[cfg(target_os = "linux")]
mod handed {
    use hyper::body::{Body, Bytes, Frame, Incoming, SizeHint};
    use std::future::Future as _;
    use std::os::fd::{AsFd as _, FromRawFd as _, OwnedFd};
    use std::path::PathBuf;
    use std::pin::Pin;
    use std::sync::{Mutex, OnceLock};
    use std::task::{Context, Poll};
    use std::time::Duration;
    use tokio::task::JoinSet;
    use tokio::time::{Instant, Sleep};

    type Fault = Box<dyn std::error::Error + Send + Sync>;

    pub(super) static CHANNEL: OnceLock<Mutex<OwnedFd>> = OnceLock::new();

    /// The channel that Runtime left open for this program. A later Init names
    /// the same one, so only the first counts.
    pub(crate) fn take_channel(descriptor: i32) {
        CHANNEL.get_or_init(|| {
            // SAFETY: Runtime opened this descriptor for this program alone.
            Mutex::new(unsafe { OwnedFd::from_raw_fd(descriptor) })
        });
    }

    pub(super) async fn send(
        channel: &'static Mutex<OwnedFd>,
        request: reqwest::RequestBuilder,
        socket: &str,
        limit: Duration,
    ) -> reqwest::Result<reqwest::Response> {
        let deadline = Instant::now() + limit;
        let request = hyper::Request::try_from(request.build()?)?;
        let sent = tokio::time::timeout_at(
            deadline,
            exchange(channel, request, socket.into(), deadline),
        );
        let fault = match sent.await {
            Ok(Ok(response)) => return Ok(response),
            Ok(Err(fault)) => fault,
            Err(_) => timed_out(),
        };
        // The client's own error type has no other public way in.
        let failed: hyper::Response<reqwest::Body> =
            hyper::Response::new(reqwest::Body::wrap(Failed(Some(fault))));
        reqwest::Response::from(failed)
            .bytes()
            .await
            .map(|body| hyper::Response::new(body).into())
    }

    async fn exchange(
        channel: &'static Mutex<OwnedFd>,
        mut request: hyper::Request<reqwest::Body>,
        socket: PathBuf,
        deadline: Instant,
    ) -> Result<reqwest::Response, Fault> {
        let stream = tokio::task::spawn_blocking(move || {
            let channel = channel.lock().unwrap_or_else(|poison| poison.into_inner());
            elastos_common::handed_socket::ask(channel.as_fd(), &socket)
        })
        .await??;
        let stream = tokio::net::UnixStream::from_std(stream)?;
        let (mut sender, connection) =
            hyper::client::conn::http1::handshake(hyper_util::rt::TokioIo::new(stream)).await?;
        let mut open = JoinSet::new();
        open.spawn(connection);
        // One connection carries one request: a path, and the host beside it.
        let host = request.uri().host().unwrap_or_default().parse()?;
        request.headers_mut().insert(hyper::header::HOST, host);
        *request.uri_mut() = request
            .uri()
            .path_and_query()
            .ok_or("the request names no path")?
            .clone()
            .into();
        let response = sender.send_request(request).await?;
        Ok(response
            .map(|body| {
                reqwest::Body::wrap(Answer {
                    body,
                    end: Box::pin(tokio::time::sleep_until(deadline)),
                    _open: open,
                })
            })
            .into())
    }

    fn timed_out() -> Fault {
        std::io::Error::from(std::io::ErrorKind::TimedOut).into()
    }

    /// The rest of an answer. Dropping it closes the connection, and that is how
    /// Runtime learns that nobody waits any more.
    struct Answer {
        body: Incoming,
        end: Pin<Box<Sleep>>,
        _open: JoinSet<hyper::Result<()>>,
    }

    impl Body for Answer {
        type Data = Bytes;
        type Error = Fault;
        fn poll_frame(
            mut self: Pin<&mut Self>,
            cx: &mut Context<'_>,
        ) -> Poll<Option<Result<Frame<Bytes>, Fault>>> {
            if let Poll::Ready(frame) = Pin::new(&mut self.body).poll_frame(cx) {
                return Poll::Ready(frame.map(|frame| frame.map_err(Into::into)));
            }
            self.end.as_mut().poll(cx).map(|()| Some(Err(timed_out())))
        }
        fn is_end_stream(&self) -> bool {
            self.body.is_end_stream()
        }
        fn size_hint(&self) -> SizeHint {
            self.body.size_hint()
        }
    }

    struct Failed(Option<Fault>);

    impl Body for Failed {
        type Data = Bytes;
        type Error = Fault;
        fn poll_frame(
            mut self: Pin<&mut Self>,
            _: &mut Context<'_>,
        ) -> Poll<Option<Result<Frame<Bytes>, Fault>>> {
            Poll::Ready(self.0.take().map(Err))
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::io::{Read as _, Write as _};
        use std::os::unix::net::{UnixListener, UnixStream};

        const LIMIT: Duration = Duration::from_secs(20);

        /// A Runtime that hands out one socket, and what it does with each peer.
        fn runtime(
            serve: impl Fn(UnixStream) + Send + 'static,
        ) -> (tempfile::TempDir, String, &'static Mutex<OwnedFd>) {
            let folder = tempfile::tempdir().unwrap();
            let socket = folder.path().join("0.sock");
            let listener = UnixListener::bind(&socket).unwrap();
            let theirs = elastos_common::handed_socket::serve(vec![socket.clone()]).unwrap();
            std::thread::spawn(move || {
                for peer in listener.incoming() {
                    serve(peer.unwrap());
                }
            });
            let channel = Box::leak(Box::new(Mutex::new(theirs)));
            (folder, socket.to_str().unwrap().into(), channel)
        }

        fn head(peer: &mut UnixStream) -> String {
            let mut head = Vec::new();
            let mut byte = [0];
            while !head.ends_with(b"\r\n\r\n") {
                peer.read_exact(&mut byte).unwrap();
                head.push(byte[0]);
            }
            String::from_utf8(head).unwrap().to_ascii_lowercase()
        }

        fn post() -> reqwest::RequestBuilder {
            reqwest::Client::builder()
                .use_preconfigured_tls(crate::outbound_https_config())
                .build()
                .unwrap()
                .post("http://localhost/release")
                .json(&serde_json::json!({"reason": "stop"}))
        }

        #[tokio::test]
        async fn a_request_arrives_in_the_form_the_broker_takes() {
            let (told, heard) = std::sync::mpsc::channel();
            let (_folder, socket, channel) = runtime(move |mut peer| {
                let head = head(&mut peer);
                let mut body = [0; 17];
                peer.read_exact(&mut body).unwrap();
                told.send((head, String::from_utf8(body.to_vec()).unwrap()))
                    .unwrap();
                peer.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok")
                    .unwrap();
            });
            for _ in 0..2 {
                let response = send(channel, post(), &socket, LIMIT).await.unwrap();
                assert_eq!(response.status(), 200);
                assert_eq!(response.bytes().await.unwrap(), "ok");
                let (head, body) = heard.recv().unwrap();
                assert!(head.starts_with("post /release http/1.1\r\n"), "{head}");
                assert!(head.contains("\r\nhost: localhost\r\n"), "{head}");
                assert!(head.contains("\r\ncontent-length: 17\r\n"), "{head}");
                assert!(!head.contains("transfer-encoding"), "{head}");
                assert!(!head.contains("connection:"), "{head}");
                assert_eq!(body, r#"{"reason":"stop"}"#);
            }
        }

        /// Runtime refuses a request to an online model that carries any other
        /// header, or another host.
        #[tokio::test]
        async fn a_request_to_an_online_model_carries_only_what_runtime_reads() {
            let (told, heard) = std::sync::mpsc::channel();
            let (_folder, socket, channel) = runtime(move |mut peer| {
                told.send(head(&mut peer)).unwrap();
                peer.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n")
                    .unwrap();
            });
            let client = reqwest::Client::builder()
                .use_preconfigured_tls(crate::outbound_https_config())
                .build()
                .unwrap();
            let names = ["offer-id", "run-id", "request-id", "effect"];
            let mut request = client.post("http://runtime.invalid/v1/hosted-effect");
            for name in names {
                request = request.header(format!("x-elastos-{name}"), "fixture");
            }
            let request = request
                .header("content-type", "application/json")
                .json(&serde_json::json!({}));
            send(channel, request, &socket, LIMIT).await.unwrap();
            let head = heard.recv().unwrap();
            let mut lines = head.trim_end().split("\r\n");
            assert_eq!(lines.next(), Some("post /v1/hosted-effect http/1.1"));
            let mut sent: Vec<_> = lines.map(|line| line.split_once(':').unwrap().0).collect();
            sent.sort_unstable();
            let known = [
                "content-length",
                "content-type",
                "host",
                "x-elastos-effect",
                "x-elastos-offer-id",
                "x-elastos-request-id",
                "x-elastos-run-id",
            ];
            assert_eq!(sent, known);
            assert!(head.contains("\r\nhost: runtime.invalid\r\n"), "{head}");
        }

        #[tokio::test]
        async fn a_silent_answer_ends_as_a_timeout() {
            let limit = Duration::from_millis(300);
            let (_folder, socket, channel) = runtime(std::mem::forget);
            let error = send(channel, post(), &socket, limit).await.unwrap_err();
            assert!(error.is_timeout(), "{error:?}");
            // The same when it falls silent after its first words.
            let (_folder, socket, channel) = runtime(|mut peer| {
                head(&mut peer);
                peer.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\nok")
                    .unwrap();
                std::mem::forget(peer);
            });
            let mut response = send(channel, post(), &socket, limit).await.unwrap();
            assert_eq!(response.chunk().await.unwrap().unwrap(), "ok");
            let error = response.chunk().await.unwrap_err();
            assert!(error.is_timeout(), "{error:?}");
        }

        #[tokio::test]
        async fn a_dropped_answer_closes_the_connection() {
            let (told, heard) = std::sync::mpsc::channel();
            let (_folder, socket, channel) = runtime(move |mut peer| {
                head(&mut peer);
                peer.read_exact(&mut [0; 17]).unwrap();
                peer.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\nok")
                    .unwrap();
                peer.set_read_timeout(Some(LIMIT)).unwrap();
                told.send(peer.read(&mut [0]).map_err(|error| error.kind()))
                    .unwrap();
            });
            let response = send(channel, post(), &socket, LIMIT).await.unwrap();
            drop(response);
            let ended = tokio::task::spawn_blocking(move || heard.recv().unwrap());
            assert_eq!(ended.await.unwrap(), Ok(0));
        }

        #[tokio::test]
        async fn a_socket_that_is_not_runtimes_is_a_failure_and_no_timeout() {
            let (folder, _, channel) = runtime(|_| {});
            let other = folder.path().join("other.sock");
            let _other = UnixListener::bind(&other).unwrap();
            let error = send(channel, post(), other.to_str().unwrap(), LIMIT)
                .await
                .unwrap_err();
            assert!(!error.is_timeout(), "{error:?}");
        }
    }
}
