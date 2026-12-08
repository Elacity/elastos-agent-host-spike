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
            if exit.borrow().is_some() {
                return;
            }
            let (mut local_read, mut local_write) = self.0.split();
            let (mut tcp_read, mut tcp_write) = self.1.split();
            let local_fd = local_read.as_ref().as_raw_fd();
            // Tokio copy has one fixed 8 KiB buffer per direction. A full Unix
            // close also cancels blocked TCP writes; exit cancels silent peers.
            tokio::select! {
                _ = tokio::io::copy(&mut local_read, &mut tcp_write) => {},
                _ = tokio::io::copy(&mut tcp_read, &mut local_write) => {},
                _ = exit.changed() => {},
                _ = async {
                    let mut fd = libc::pollfd { fd: local_fd, events: 0, revents: 0 };
                    while unsafe { libc::poll(&mut fd, 1, 0) } == 0 {
                        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                    }
                } => {},
            }
        });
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
}
