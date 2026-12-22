//! The streams between one Runtime and the Home process it started. Runtime
//! creates every pair, and Home inherits its ends across exec.
use crate::server_infra::managed::Endpoint;
use anyhow::{ensure, Context, Result};
use elastos_server::{
    managed::{Peer, Role},
    setup::verified_executable::VerifiedExecutable,
};
use serde::{Deserialize, Serialize};
use std::{
    num::NonZeroU64,
    os::fd::{AsFd, AsRawFd, FromRawFd, RawFd},
    os::unix::fs::FileTypeExt,
    os::unix::net::UnixStream,
    path::Path,
    time::Duration,
};

const INHERITED: &str = "ELASTOS_MANAGED_HOME_CHANNEL";
const COUNT: usize = 9;

/// One stream per claim. Each operation consumes its own stream, so none can
/// be reused for another request or generation.
pub(super) struct Links {
    pub check: Endpoint,
    pub localhost: Endpoint,
    pub decrypt: Endpoint,
    pub object: Endpoint,
    pub chain: Endpoint,
    pub did: Endpoint,
    pub carrier: Endpoint,
    pub credentials: Endpoint,
    pub life: Endpoint,
}

impl Links {
    fn new(peer: Peer, streams: Vec<UnixStream>) -> Result<Self> {
        let streams: [UnixStream; COUNT] = streams
            .try_into()
            .map_err(|_| anyhow::anyhow!("wrong number of Home streams"))?;
        let [check, localhost, decrypt, object, chain, did, carrier, credentials, life] =
            streams.map(|stream| Endpoint { peer, stream });
        Ok(Self {
            check,
            localhost,
            decrypt,
            object,
            chain,
            did,
            carrier,
            credentials,
            life,
        })
    }

    pub(super) fn each(&self) -> [&Endpoint; COUNT] {
        [
            &self.check,
            &self.localhost,
            &self.decrypt,
            &self.object,
            &self.chain,
            &self.did,
            &self.carrier,
            &self.credentials,
            &self.life,
        ]
    }

    #[cfg(test)]
    pub(super) fn each_mut(&mut self) -> [&mut Endpoint; COUNT] {
        [
            &mut self.check,
            &mut self.localhost,
            &mut self.decrypt,
            &mut self.object,
            &mut self.chain,
            &mut self.did,
            &mut self.carrier,
            &mut self.credentials,
            &mut self.life,
        ]
    }

    pub(super) fn check_peers(&self, local: Peer) -> Result<()> {
        self.each()
            .into_iter()
            .try_for_each(|end| match local.role {
                Role::Runtime => Peer::check_pair(local, end.peer),
                Role::Home => Peer::check_pair(end.peer, local),
            })
    }
}

/// A new pair of roles. A stream from an earlier start cannot match it.
pub(super) fn generation(install: NonZeroU64) -> Result<(Peer, Peer)> {
    let runtime = Peer {
        install,
        generation: NonZeroU64::new(rand::random()).context("Open Home again.")?,
        role: Role::Runtime,
    };
    let home = Peer {
        role: Role::Home,
        ..runtime
    };
    Ok((runtime, home))
}

pub(super) fn pairs(runtime: Peer, home: Peer) -> Result<(Links, Links)> {
    let (mut ours, mut theirs) = (Vec::new(), Vec::new());
    // Bound each blocking request on both ends before the exchange starts. The
    // limits stay with the socket, and Home cannot set them after exec: macOS
    // refuses that on a stream whose other end is already closed.
    let limit = Some(Duration::from_secs(5));
    for _ in 0..COUNT {
        let (a, b) = UnixStream::pair()?;
        for end in [&a, &b] {
            end.set_read_timeout(limit)?;
            end.set_write_timeout(limit)?;
        }
        ours.push(a);
        theirs.push(b);
    }
    Ok((Links::new(home, ours)?, Links::new(runtime, theirs)?))
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Inherited {
    home: Peer,
    streams: Vec<RawFd>,
}

/// Start Home from the same installed program. Runtime's copies of Home's
/// ends close when this returns, so each side notices when the other is gone.
pub(super) fn spawn_home(
    root: &Path,
    no_open: bool,
    home: Peer,
    links: Links,
) -> Result<(tokio::process::Child, VerifiedExecutable)> {
    // Home runs only the bytes that the signed release names.
    let admitted = elastos_server::binaries::checked_running_runtime(root)?;
    admitted.signed_checksum()?;
    let prepared = admitted.prepare()?;
    let streams: Vec<RawFd> = links.each().map(|end| end.stream.as_raw_fd()).to_vec();
    let inherited = serde_json::to_string(&Inherited {
        home,
        streams: streams.clone(),
    })?;
    let mut command = tokio::process::Command::new(prepared.exec_path());
    command
        .args(["home", "--browser"])
        .args(no_open.then_some("--no-open"))
        .env(INHERITED, inherited)
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true);
    // SAFETY: fcntl is async-signal-safe and the closure allocates nothing.
    unsafe {
        command.pre_exec(move || {
            for fd in &streams {
                if libc::fcntl(*fd, libc::F_SETFD, 0) == -1 {
                    return Err(std::io::Error::last_os_error());
                }
            }
            Ok(())
        });
    }
    // Attach last: Linux starts the checked file itself from here.
    prepared.attach_tokio(&mut command, false)?;
    let child = command.spawn().context("Runtime could not start Home")?;
    drop(links);
    Ok((child, prepared))
}

/// Home's side. The variable names streams and grants nothing: a process that
/// invents it finds no Runtime on the other end and stops.
pub(super) fn inherited() -> Result<Option<(Peer, Links)>> {
    let Some(value) = std::env::var_os(INHERITED) else {
        return Ok(None);
    };
    let refused = "Home was not started by its Runtime. Open Home again.";
    let Inherited { home, streams } =
        serde_json::from_str(value.to_str().context(refused)?).context(refused)?;
    ensure!(home.role == Role::Home && streams.len() == COUNT, refused);
    let mut seen = std::collections::BTreeSet::new();
    for fd in &streams {
        ensure!(*fd > 2 && seen.insert(*fd), refused);
        // Helpers this process starts must not inherit a Runtime stream.
        // SAFETY: fcntl takes a plain descriptor and an invalid one errors.
        ensure!(
            unsafe { libc::fcntl(*fd, libc::F_SETFD, libc::FD_CLOEXEC) } != -1,
            refused
        );
    }
    // SAFETY: each descriptor is open, distinct and owned by this process
    // since exec. Nothing else in Home refers to it.
    let streams: Vec<UnixStream> = streams
        .into_iter()
        .map(|fd| unsafe { UnixStream::from_raw_fd(fd) })
        .collect();
    for stream in &streams {
        // Runtime may already have closed an end it does not need, and macOS
        // then refuses socket queries. The descriptor's type stays readable.
        let file = std::fs::File::from(stream.as_fd().try_clone_to_owned()?);
        ensure!(file.metadata()?.file_type().is_socket(), refused);
    }
    let runtime = Peer {
        role: Role::Runtime,
        ..home
    };
    Ok(Some((home, Links::new(runtime, streams)?)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::fd::IntoRawFd;

    // The variable belongs to the whole process, so give the check its own.
    #[test]
    fn home_accepts_a_closed_stream_and_refuses_other_descriptors() {
        const CASE: &str = "ELASTOS_TEST_INHERITED_CASE";
        let runtime = Peer {
            install: NonZeroU64::MIN,
            generation: NonZeroU64::MIN,
            role: Role::Runtime,
        };
        let home = Peer {
            role: Role::Home,
            ..runtime
        };
        let Some(case) = std::env::var_os(CASE) else {
            for case in ["closed", "file", "few", "repeated", "runtime"] {
                let status = std::process::Command::new(std::env::current_exe().unwrap())
                    .args([
                        "--exact",
                        &format!(
                            "{}::home_accepts_a_closed_stream_and_refuses_other_descriptors",
                            module_path!().split_once("::").unwrap().1
                        ),
                    ])
                    .env(CASE, case)
                    .status()
                    .unwrap();
                assert!(status.success(), "{case}");
            }
            return;
        };
        let (ours, theirs) = pairs(runtime, home).unwrap();
        // Keep the descriptors open but unowned, as they are after exec.
        let mut streams: Vec<RawFd> = theirs
            .each()
            .map(|end| end.stream.try_clone().unwrap().into_raw_fd())
            .to_vec();
        drop((ours, theirs));
        let mut sender = home;
        match case.to_str().unwrap() {
            "closed" => {}
            "file" => {
                streams[2] = std::fs::File::open("/dev/null").unwrap().into_raw_fd();
            }
            "few" => {
                streams.pop();
            }
            "repeated" => streams[1] = streams[0],
            "runtime" => sender = runtime,
            other => panic!("{other}"),
        }
        let value = serde_json::to_string(&Inherited {
            home: sender,
            streams,
        });
        std::env::set_var(INHERITED, value.unwrap());
        let result = inherited();
        if case == "closed" {
            let (local, links) = result.unwrap().unwrap();
            assert_eq!(local, home);
            links.check_peers(home).unwrap();
        } else {
            assert_eq!(
                result.err().unwrap().to_string(),
                "Home was not started by its Runtime. Open Home again."
            );
        }
    }
}
