use std::io;
use std::os::fd::OwnedFd;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::time::Duration;
use tokio::net::{UnixListener, UnixStream};

pub(super) struct WwwChainListener {
    listener: UnixListener,
    path: std::path::PathBuf,
    dir: tempfile::TempDir,
}

fn runtime_peer(pid: libc::pid_t, expected: u32) -> bool {
    pid > 0 && pid as u32 == expected
}

impl WwwChainListener {
    pub(super) fn bind_private() -> io::Result<Self> {
        let dir = tempfile::Builder::new()
            .prefix("ec-")
            .permissions(std::fs::Permissions::from_mode(0o700))
            .tempdir()?;
        let meta = dir.path().symlink_metadata()?;
        if !meta.is_dir()
            || meta.uid() != unsafe { libc::geteuid() }
            || meta.mode() & 0o7777 != 0o700
        {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let path = dir.path().canonicalize()?.join("www-chain.sock");
        if path.as_os_str().len() >= 104 {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let listener = UnixListener::bind(&path)?;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
        Ok(Self {
            listener,
            path,
            dir,
        })
    }

    async fn accept_checked(&self) -> io::Result<UnixStream> {
        let (stream, _) = self.listener.accept().await?;
        #[cfg(target_os = "macos")]
        let pid = super::local_model_broker::peer_pid(&stream)? as libc::pid_t;
        #[cfg(target_os = "linux")]
        let pid = {
            let cred = stream.peer_cred()?; // SO_PEERCRED
            if cred.uid() != unsafe { libc::geteuid() } {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            cred.pid().unwrap_or_default()
        };
        if !runtime_peer(pid, std::process::id()) {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        Ok(stream)
    }

    pub(super) async fn connect_verified(self) -> io::Result<(UnixStream, OwnedFd)> {
        // Bound the connect as well as the accepts, even with a full queue.
        tokio::time::timeout(Duration::from_secs(2), async {
            let client = UnixStream::connect(&self.path).await?.into_std()?;
            client.set_nonblocking(false)?;
            for _ in 0..8 {
                match self.accept_checked().await {
                    Err(e) if e.kind() == io::ErrorKind::PermissionDenied => continue,
                    Err(e) => return Err(e),
                    Ok(server) => {
                        drop(self.listener);
                        self.dir.close()?;
                        return Ok((server, client.into()));
                    }
                }
            }
            Err(io::ErrorKind::PermissionDenied.into())
        })
        .await?
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::fd::AsRawFd;
    use tokio::io::AsyncReadExt;

    #[test]
    fn www_chain_requires_a_valid_matching_pid() {
        assert!(!runtime_peer(0, 0));
        assert!(runtime_peer(1, 1));
        assert!(!runtime_peer(42, 43));
        assert!(runtime_peer(42, 42));
    }

    #[tokio::test]
    async fn www_chain_private_until_runtime_connects() {
        let socket = WwwChainListener::bind_private().unwrap();
        let path = socket.path.clone();
        for (file, mode) in [(path.parent().unwrap(), 0o700), (path.as_path(), 0o600)] {
            let meta = file.symlink_metadata().unwrap();
            assert_eq!(meta.uid(), unsafe { libc::geteuid() });
            assert_eq!(meta.mode() & 0o7777, mode);
        }
        let (_server, client) = socket.connect_verified().await.unwrap();
        assert!(!path.parent().unwrap().try_exists().unwrap());
        assert_eq!(
            unsafe { libc::fcntl(client.as_raw_fd(), libc::F_GETFD) },
            libc::FD_CLOEXEC
        );
    }

    #[tokio::test]
    async fn www_chain_skips_foreign_peers_for_at_most_eight_accepts() {
        use std::io::Write;
        use std::process::Stdio;

        const PATH: &str = "WWW_CHAIN_QUEUE_PATH";
        const COUNT: &str = "WWW_CHAIN_QUEUE_COUNT";
        if let Some(path) = std::env::var_os(PATH) {
            let count: usize = std::env::var(COUNT).unwrap().parse().unwrap();
            let mut peers = Vec::new();
            for _ in 0..count {
                peers.push(UnixStream::connect(&path).await.unwrap());
            }
            // Signal only after every foreign connection is ahead of the Runtime.
            std::io::stderr().write_all(b"Q").unwrap();
            for mut peer in peers {
                assert_eq!(peer.read(&mut [0]).await.unwrap(), 0);
            }
            return;
        }

        for count in [1, 7, 8] {
            let socket = WwwChainListener::bind_private().unwrap();
            let mut child = tokio::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", std::thread::current().name().unwrap()])
                .env(PATH, &socket.path)
                .env(COUNT, count.to_string())
                .stderr(Stdio::piped())
                .kill_on_drop(true)
                .spawn()
                .unwrap();
            tokio::time::timeout(Duration::from_secs(5), async {
                let mut ready = [0];
                child
                    .stderr
                    .as_mut()
                    .unwrap()
                    .read_exact(&mut ready)
                    .await
                    .unwrap();
                assert_eq!(ready, *b"Q");
                let result = socket.connect_verified().await;
                if count == 8 {
                    assert_eq!(result.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
                } else {
                    let (mut server, client) = result.unwrap();
                    std::os::unix::net::UnixStream::from(client)
                        .write_all(b"R")
                        .unwrap();
                    assert_eq!(server.read_u8().await.unwrap(), b'R');
                }
                assert!(child.wait().await.unwrap().success());
            })
            .await
            .unwrap();
        }
    }

    #[tokio::test]
    async fn www_chain_refuses_another_process() {
        const PEER: &str = "WWW_CHAIN_TEST_PEER";
        if let Some(path) = std::env::var_os(PEER) {
            let mut peer = UnixStream::connect(path).await.unwrap();
            let n = tokio::time::timeout(Duration::from_secs(5), peer.read(&mut [0]))
                .await
                .unwrap()
                .unwrap();
            assert_eq!(n, 0);
            return;
        }
        let socket = WwwChainListener::bind_private().unwrap();
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "provider::chain_socket::tests::www_chain_refuses_another_process",
            ])
            .env(PEER, &socket.path)
            .spawn()
            .unwrap();
        let result = tokio::time::timeout(Duration::from_secs(5), socket.accept_checked()).await;
        let status = child.wait().unwrap();
        assert_eq!(
            result.unwrap().unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
        assert!(status.success());
        socket.connect_verified().await.unwrap();
    }
}
