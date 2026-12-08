//! Runtime owns one TCP connection; the confined child receives only its stream.
use std::os::fd::{AsRawFd, OwnedFd};

pub(in crate::provider) struct Relay(tokio::net::UnixStream, tokio::net::TcpStream);

pub(in super::super) fn prepare(
    port: Option<u16>,
) -> Result<(Option<Relay>, Option<OwnedFd>), String> {
    let Some(port) = port else {
        return Ok((None, None));
    };
    let setup = || -> std::io::Result<_> {
        // Rust creates this socketpair with close-on-exec on both ends.
        let (local, child) = std::os::unix::net::UnixStream::pair()?;
        let child = super::super::os_entry::failure_record::relocate_fd(child.as_raw_fd())
            .map_err(std::io::Error::other)?;
        let tcp = std::net::TcpStream::connect_timeout(
            &std::net::SocketAddr::from(([127, 0, 0, 1], port)),
            std::time::Duration::from_secs(2),
        )?;
        local.set_nonblocking(true)?;
        tcp.set_nonblocking(true)?;
        Ok((
            Some(Relay(
                tokio::net::UnixStream::from_std(local)?,
                tokio::net::TcpStream::from_std(tcp)?,
            )),
            Some(child),
        ))
    };
    setup()
        .map_err(|e| format!("child start refused: local-service relay for 127.0.0.1:{port}: {e}"))
}

impl Relay {
    pub(super) fn start(mut self, mut exit: tokio::sync::watch::Receiver<Option<i32>>) {
        tokio::spawn(async move {
            use tokio::io::AsyncWriteExt;
            let local_fd = self.0.as_raw_fd();
            let (mut local_read, mut local_write) = self.0.split();
            let (mut tcp_read, mut tcp_write) = self.1.split();
            // Tokio copy has one fixed 8 KiB buffer per direction. Each EOF is passed
            // on as a write shutdown, so either end may half-close and still read.
            // Hangup is checked only after the child's EOF (its bytes drained): Linux
            // then reports POLLHUP once the child fully closes or both directions are
            // shut down. Child exit ends every other case.
            tokio::select! {
                _ = async {
                    if tokio::io::copy(&mut local_read, &mut tcp_write).await.is_err() {
                        // The service stopped taking bytes: the child's writes now fail
                        // with EPIPE, while it can still read any reply.
                        unsafe { libc::shutdown(local_fd, libc::SHUT_RD) };
                    }
                    let _ = tcp_write.shutdown().await;
                    hung_up(local_fd).await;
                } => {},
                _ = async {
                    let _ = tokio::io::copy(&mut tcp_read, &mut local_write).await;
                    let _ = local_write.shutdown().await;
                    std::future::pending::<()>().await;
                } => {},
                _ = async {
                    let _ = exit.wait_for(Option::is_some).await;
                    // An exited child whose end hung up may have left bytes queued:
                    // the first branch drains them for at most 2 s. A child end still
                    // open elsewhere ends the relay at once.
                    if hangup(local_fd) {
                        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
                    }
                } => {},
            }
        });
    }
}

fn hangup(fd: std::os::fd::RawFd) -> bool {
    let mut poll = libc::pollfd {
        fd,
        events: 0,
        revents: 0,
    };
    loop {
        // Timeout 0 never blocks; EINTR retries at once.
        match unsafe { libc::poll(&mut poll, 1, 0) } {
            -1 if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted => {}
            n => {
                return n == 1
                    && poll.revents & (libc::POLLHUP | libc::POLLERR | libc::POLLNVAL) != 0
            }
        }
    }
}

async fn hung_up(fd: std::os::fd::RawFd) {
    while !hangup(fd) {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::AsyncReadExt;

    #[tokio::test]
    async fn child_exit_closes_a_silent_peer_even_with_child_fd_still_open() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let (relay, child) = prepare(Some(listener.local_addr().unwrap().port())).unwrap();
        let (peer, _) = listener.accept().unwrap();
        peer.set_nonblocking(true).unwrap();
        let mut peer = tokio::net::TcpStream::from_std(peer).unwrap();
        let child = child.unwrap();
        assert!(child.as_raw_fd() > super::super::LOCAL_SERVICE_FD);
        assert_ne!(
            unsafe { libc::fcntl(child.as_raw_fd(), libc::F_GETFD) } & libc::FD_CLOEXEC,
            0
        );
        let (exit, watch) = tokio::sync::watch::channel(None);
        relay.unwrap().start(watch);
        tokio::task::yield_now().await;
        exit.send(Some(0)).unwrap();
        assert_eq!(
            tokio::time::timeout(std::time::Duration::from_secs(2), peer.read(&mut [0]))
                .await
                .unwrap()
                .unwrap(),
            0
        );
        drop(child);
    }

    #[tokio::test]
    async fn tcp_eof_closes_the_child_stream() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let (relay, child) = prepare(Some(listener.local_addr().unwrap().port())).unwrap();
        let (peer, _) = listener.accept().unwrap();
        let child = std::os::unix::net::UnixStream::from(child.unwrap());
        child.set_nonblocking(true).unwrap();
        let mut child = tokio::net::UnixStream::from_std(child).unwrap();
        let (_exit, watch) = tokio::sync::watch::channel(None);
        relay.unwrap().start(watch);
        drop(peer);
        assert_eq!(
            tokio::time::timeout(std::time::Duration::from_secs(2), child.read(&mut [0]))
                .await
                .unwrap()
                .unwrap(),
            0
        );
    }

    #[tokio::test]
    async fn child_close_right_after_a_large_write_delivers_every_byte() {
        use std::io::Write;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let (relay, child) = prepare(Some(listener.local_addr().unwrap().port())).unwrap();
        let (peer, _) = listener.accept().unwrap();
        peer.set_nonblocking(true).unwrap();
        let mut peer = tokio::net::TcpStream::from_std(peer).unwrap();
        let sent: Vec<u8> = (0..32 * 1024).map(|n| n as u8).collect();
        // Queued, then the child exits (closing fd 3) before the relay runs: POLLHUP
        // and an exit status, with every byte still unread.
        let mut child = std::os::unix::net::UnixStream::from(child.unwrap());
        child.write_all(&sent).unwrap();
        drop(child);
        let (exit, watch) = tokio::sync::watch::channel(None);
        exit.send(Some(0)).unwrap();
        relay.unwrap().start(watch);
        let mut got = Vec::new();
        tokio::time::timeout(
            std::time::Duration::from_secs(5),
            peer.read_to_end(&mut got),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(
            got == sent,
            "service received {} of {} bytes",
            got.len(),
            sent.len()
        );
    }

    #[tokio::test]
    async fn child_half_close_still_reads_the_service_reply() {
        use tokio::io::AsyncWriteExt;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let (relay, child) = prepare(Some(listener.local_addr().unwrap().port())).unwrap();
        let (peer, _) = listener.accept().unwrap();
        peer.set_nonblocking(true).unwrap();
        let mut peer = tokio::net::TcpStream::from_std(peer).unwrap();
        let child = std::os::unix::net::UnixStream::from(child.unwrap());
        child.set_nonblocking(true).unwrap();
        let mut child = tokio::net::UnixStream::from_std(child).unwrap();
        let (_exit, watch) = tokio::sync::watch::channel(None);
        relay.unwrap().start(watch);
        let wait = std::time::Duration::from_secs(5);
        child.write_all(b"request").await.unwrap();
        child.shutdown().await.unwrap(); // shutdown(3, SHUT_WR)
        let mut request = Vec::new();
        tokio::time::timeout(wait, peer.read_to_end(&mut request))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(request, b"request");
        peer.write_all(b"reply").await.unwrap();
        drop(peer);
        let mut reply = Vec::new();
        tokio::time::timeout(wait, child.read_to_end(&mut reply))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(reply, b"reply");
    }

    #[tokio::test]
    async fn a_closed_service_fails_a_large_child_write_with_broken_pipe() {
        use tokio::io::AsyncWriteExt;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let (relay, child) = prepare(Some(listener.local_addr().unwrap().port())).unwrap();
        let (peer, _) = listener.accept().unwrap();
        let child = std::os::unix::net::UnixStream::from(child.unwrap());
        child.set_nonblocking(true).unwrap();
        let mut child = tokio::net::UnixStream::from_std(child).unwrap();
        let (_exit, watch) = tokio::sync::watch::channel(None);
        relay.unwrap().start(watch);
        let write = tokio::spawn(async move { child.write_all(&vec![7; 512 * 1024]).await });
        drop(peer);
        let error = tokio::time::timeout(std::time::Duration::from_secs(5), write)
            .await
            .expect("the child's write must not block forever")
            .unwrap()
            .unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::BrokenPipe);
    }

    #[tokio::test]
    async fn peer_half_close_still_takes_the_child_data() {
        use tokio::io::AsyncWriteExt;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let (relay, child) = prepare(Some(listener.local_addr().unwrap().port())).unwrap();
        let (peer, _) = listener.accept().unwrap();
        peer.set_nonblocking(true).unwrap();
        let mut peer = tokio::net::TcpStream::from_std(peer).unwrap();
        let child = std::os::unix::net::UnixStream::from(child.unwrap());
        child.set_nonblocking(true).unwrap();
        let mut child = tokio::net::UnixStream::from_std(child).unwrap();
        let (_exit, watch) = tokio::sync::watch::channel(None);
        relay.unwrap().start(watch);
        let wait = std::time::Duration::from_secs(5);
        peer.write_all(b"banner").await.unwrap();
        peer.shutdown().await.unwrap(); // shutdown(SHUT_WR) on the service side
        let mut banner = Vec::new();
        tokio::time::timeout(wait, child.read_to_end(&mut banner))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(banner, b"banner");
        child.write_all(b"data").await.unwrap();
        child.shutdown().await.unwrap();
        let mut data = Vec::new();
        tokio::time::timeout(wait, peer.read_to_end(&mut data))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(data, b"data");
    }
}
