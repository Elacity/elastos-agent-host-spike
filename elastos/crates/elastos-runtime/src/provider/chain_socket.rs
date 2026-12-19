use std::io;
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::Path;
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

/// Linux `SO_PEERCRED` reports the connecting uid. A second process cannot
/// share this Runtime's pid, so the uid rule is checked on its own.
#[cfg(any(test, target_os = "linux"))]
fn runtime_user(uid: u32) -> bool {
    uid == unsafe { libc::geteuid() }
}

fn socket_error(kind: io::ErrorKind, cause: &'static str) -> io::Error {
    io::Error::new(kind, cause)
}

/// A setgid parent stores mode 02700 on `mkdir`. Open `path` with
/// `O_DIRECTORY | O_NOFOLLOW`, require this user's uid, `fchmod` the
/// directory to 0700, and read that mode back from the same descriptor.
fn tighten_private_dir(path: &Path) -> io::Result<()> {
    let dir = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(path)
        .map_err(|err| socket_error(err.kind(), "www-chain socket: dir mode"))?;
    let meta = dir.metadata()?;
    if meta.uid() != unsafe { libc::geteuid() } {
        return Err(socket_error(
            io::ErrorKind::PermissionDenied,
            "www-chain socket: directory owner",
        ));
    }
    if unsafe { libc::fchmod(dir.as_raw_fd(), 0o700) } < 0 {
        return Err(socket_error(
            io::Error::last_os_error().kind(),
            "www-chain socket: dir mode",
        ));
    }
    let meta = dir.metadata()?;
    if meta.mode() & 0o7777 != 0o700 {
        return Err(socket_error(
            io::ErrorKind::PermissionDenied,
            "www-chain socket: dir mode",
        ));
    }
    Ok(())
}

impl WwwChainListener {
    pub(super) fn bind_private() -> io::Result<Self> {
        Self::bind_in(None)
    }

    fn bind_in(parent: Option<&Path>) -> io::Result<Self> {
        let mut builder = tempfile::Builder::new();
        builder
            .prefix("ec-")
            .permissions(std::fs::Permissions::from_mode(0o700));
        let dir = match parent {
            Some(parent) => builder.tempdir_in(parent)?,
            None => builder.tempdir()?,
        };
        tighten_private_dir(dir.path())?;
        let path = dir.path().canonicalize()?.join("www-chain.sock");
        if path.as_os_str().len() >= 104 {
            return Err(socket_error(
                io::ErrorKind::InvalidInput,
                "www-chain socket: path length",
            ));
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
            if !runtime_user(cred.uid()) {
                return Err(socket_error(
                    io::ErrorKind::PermissionDenied,
                    "www-chain socket: foreign peer",
                ));
            }
            cred.pid().unwrap_or_default()
        };
        if !runtime_peer(pid, std::process::id()) {
            return Err(socket_error(
                io::ErrorKind::PermissionDenied,
                "www-chain socket: foreign peer",
            ));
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
            Err(socket_error(
                io::ErrorKind::PermissionDenied,
                "www-chain socket: accept cap",
            ))
        })
        .await?
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    use std::path::Path;
    use tokio::io::AsyncReadExt;

    #[test]
    fn www_chain_requires_a_valid_matching_pid() {
        assert!(!runtime_peer(0, 0));
        assert!(runtime_peer(1, 1));
        assert!(!runtime_peer(42, 43));
        assert!(runtime_peer(42, 42));
    }

    /// The Runtime pid with another uid is refused. The foreign-process row
    /// uses a different pid, so it cannot stand in for this uid rule.
    #[test]
    fn www_chain_requires_the_runtime_user() {
        let uid = unsafe { libc::geteuid() };
        assert!(runtime_user(uid));
        assert!(!runtime_user(uid ^ 1));
        assert!(!runtime_user(uid.wrapping_add(1)));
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
                    let error = result.unwrap_err();
                    assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
                    assert_eq!(error.to_string(), "www-chain socket: accept cap");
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
        let error = result.unwrap().unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(error.to_string(), "www-chain socket: foreign peer");
        assert!(status.success());
        socket.connect_verified().await.unwrap();
    }

    fn foreign_owned_directory() -> &'static Path {
        for candidate in ["/usr", "/bin", "/etc", "/var", "/"] {
            let path = Path::new(candidate);
            let Ok(meta) = std::fs::symlink_metadata(path) else {
                continue;
            };
            if meta.file_type().is_dir() && meta.uid() != unsafe { libc::geteuid() } {
                return path;
            }
        }
        panic!("this row needs a directory owned by another user");
    }

    fn assert_refuses_foreign_owner() {
        let path = foreign_owned_directory();
        let before = std::fs::symlink_metadata(path).unwrap();
        let error = super::tighten_private_dir(path).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(error.to_string(), "www-chain socket: directory owner");
        let after = std::fs::symlink_metadata(path).unwrap();
        assert_eq!(after.mode(), before.mode());
        assert_eq!(after.uid(), before.uid());
    }

    #[test]
    fn www_chain_tightens_mode_2700_to_0700() {
        let parent = tempfile::tempdir().unwrap();
        let path = parent.path().join("private");
        std::fs::create_dir(&path).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o2700)).unwrap();
        assert_eq!(
            std::fs::symlink_metadata(&path).unwrap().mode() & 0o7777,
            0o2700,
            "the setgid bit has to be stored or this row proves nothing"
        );
        super::tighten_private_dir(&path).unwrap();
        assert_eq!(
            std::fs::symlink_metadata(&path).unwrap().mode() & 0o7777,
            0o700
        );
    }

    #[test]
    fn www_chain_names_a_path_that_is_not_a_directory() {
        let parent = tempfile::tempdir().unwrap();
        let file = parent.path().join("not-a-directory");
        std::fs::write(&file, b"x").unwrap();
        let error = super::tighten_private_dir(&file).unwrap_err();
        assert_eq!(error.to_string(), "www-chain socket: dir mode");
    }

    #[test]
    fn www_chain_names_a_socket_path_that_is_too_long() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path().canonicalize().unwrap();
        let sample = root.join("ec-XXXXXX").join("www-chain.sock");
        let short_by = 104usize.saturating_sub(sample.as_os_str().len());
        let parent = if short_by == 0 {
            root
        } else {
            let name_len = short_by.saturating_sub(1).max(1) + 8;
            let parent = root.join("n".repeat(name_len));
            std::fs::create_dir(&parent).unwrap();
            parent
        };
        let predicted = parent.join("ec-XXXXXX").join("www-chain.sock");
        assert!(
            predicted.as_os_str().len() >= 104,
            "predicted path is {} bytes: {}",
            predicted.as_os_str().len(),
            predicted.display()
        );
        let Err(error) = WwwChainListener::bind_in(Some(&parent)) else {
            panic!("a long socket path has to be refused");
        };
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        assert_eq!(error.to_string(), "www-chain socket: path length");
    }

    #[test]
    fn www_chain_refuses_a_directory_owned_by_another_user() {
        assert_refuses_foreign_owner();
    }

    /// Linux `mkdir` in a setgid directory stores 02700. Startup has to clear
    /// that bit. A directory owned by another user is still refused, and this
    /// row does not change its mode.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn www_chain_setgid_parent_starts_at_0700_and_refuses_another_owner() {
        use std::os::unix::fs::DirBuilderExt;
        let parent = tempfile::tempdir().unwrap();
        std::fs::set_permissions(parent.path(), std::fs::Permissions::from_mode(0o2700)).unwrap();
        assert_eq!(
            parent.path().symlink_metadata().unwrap().mode() & 0o7777,
            0o2700,
            "the parent has to keep setgid or this row proves nothing"
        );
        let probe = parent.path().join("probe");
        let mut made = std::fs::DirBuilder::new();
        made.mode(0o700);
        made.create(&probe).unwrap();
        assert_eq!(
            probe.symlink_metadata().unwrap().mode() & 0o7777,
            0o2700,
            "a setgid parent stores 02700; without that this row proves nothing"
        );
        let socket = WwwChainListener::bind_in(Some(parent.path())).unwrap();
        let private = socket.path.parent().unwrap();
        assert_eq!(private.symlink_metadata().unwrap().mode() & 0o7777, 0o700);
        assert_eq!(private.symlink_metadata().unwrap().uid(), unsafe {
            libc::geteuid()
        });
        socket.connect_verified().await.unwrap();
        assert_refuses_foreign_owner();
    }
}
