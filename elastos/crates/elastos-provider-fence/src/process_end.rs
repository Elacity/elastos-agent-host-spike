//! Waits for the end of a process without looking again and again.
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
#[cfg(target_os = "macos")]
use std::ptr::{null, null_mut};
use std::time::Duration;

/// The end of one process, which need not be a child.
pub struct ProcessEnd {
    /// A kqueue on macOS and a pidfd on Linux.
    handle: OwnedFd,
}

impl ProcessEnd {
    /// `None` when no process has this number now. The caller checks after
    /// this call that the number still names the process it means.
    pub fn of(pid: libc::pid_t) -> std::io::Result<Option<Self>> {
        #[cfg(target_os = "macos")]
        let opened = queue().and_then(|handle| {
            add(
                &handle,
                &event(pid as usize, libc::EVFILT_PROC, libc::NOTE_EXIT),
            )?;
            Ok(handle)
        });
        #[cfg(not(target_os = "macos"))]
        let opened = match unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) } {
            fd if fd >= 0 => Ok(unsafe { OwnedFd::from_raw_fd(fd as i32) }),
            _ => Err(std::io::Error::last_os_error()),
        };
        match opened {
            Ok(handle) => Ok(Some(Self { handle })),
            Err(error) if error.raw_os_error() == Some(libc::ESRCH) => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// Sleeps until the process ended, which is `true`, or `limit` passed.
    pub fn wait(&self, limit: Duration) -> std::io::Result<bool> {
        let mut ready = libc::pollfd {
            fd: self.handle.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        let limit = i32::try_from(limit.as_millis()).unwrap_or(i32::MAX);
        // SAFETY: one initialised entry. A kqueue with an event can be read.
        match unsafe { libc::poll(&mut ready, 1, limit) } {
            0 => Ok(false),
            found if found > 0 => Ok(true),
            _ => match std::io::Error::last_os_error() {
                error if error.kind() == std::io::ErrorKind::Interrupted => Ok(false),
                error => Err(error),
            },
        }
    }
}

#[cfg(target_os = "macos")]
fn queue() -> std::io::Result<OwnedFd> {
    match unsafe { libc::kqueue() } {
        queue if queue >= 0 => Ok(unsafe { OwnedFd::from_raw_fd(queue) }),
        _ => Err(std::io::Error::last_os_error()),
    }
}

/// Registers one event. A process that is ending is refused with ESRCH.
#[cfg(target_os = "macos")]
fn add(queue: &OwnedFd, event: &libc::kevent) -> std::io::Result<()> {
    // SAFETY: one initialised event goes in and none comes out.
    match unsafe { libc::kevent(queue.as_raw_fd(), event, 1, null_mut(), 0, null()) } {
        0 => Ok(()),
        _ => Err(std::io::Error::last_os_error()),
    }
}

/// What the macOS watcher of one child waits for: that child and the pipe of
/// its owner. Linux binds a child to its owner in the kernel, without a watcher.
#[cfg(target_os = "macos")]
pub struct ChildAndOwner {
    queue: OwnedFd,
    gone: bool,
}

#[cfg(target_os = "macos")]
fn event(ident: usize, filter: i16, fflags: u32) -> libc::kevent {
    libc::kevent {
        ident,
        filter,
        flags: libc::EV_ADD,
        fflags,
        data: 0,
        udata: null_mut(),
    }
}

#[cfg(target_os = "macos")]
impl ChildAndOwner {
    /// `child` is not reaped yet, so its number names no other process. One
    /// that already ended is reported by the first `child_ended`.
    pub fn watch(child: libc::pid_t, owner: std::os::fd::RawFd) -> std::io::Result<Self> {
        let queue = queue()?;
        add(&queue, &event(owner as usize, libc::EVFILT_READ, 0))?;
        let gone = match add(
            &queue,
            &event(child as usize, libc::EVFILT_PROC, libc::NOTE_EXIT),
        ) {
            Err(error) if error.raw_os_error() == Some(libc::ESRCH) => true,
            added => added.map(|()| false)?,
        };
        Ok(Self { queue, gone })
    }

    /// Sleeps until the child ended, which is `true`, or the owner's pipe can
    /// be read. After the child's end a blocking `waitpid` has its status, a
    /// moment later at most.
    pub fn child_ended(&mut self) -> std::io::Result<bool> {
        while !self.gone {
            let mut news = event(0, 0, 0);
            // SAFETY: room for one event, and no limit to the wait.
            let come =
                unsafe { libc::kevent(self.queue.as_raw_fd(), null(), 0, &mut news, 1, null()) };
            if come > 0 {
                self.gone = news.filter == libc::EVFILT_PROC;
                return Ok(self.gone);
            }
            let error = std::io::Error::last_os_error();
            if come < 0 && error.kind() != std::io::ErrorKind::Interrupted {
                return Err(error);
            }
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Command, Stdio};

    fn child() -> std::process::Child {
        Command::new("/bin/cat")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .unwrap()
    }

    #[test]
    fn the_end_of_a_process_is_told_and_a_limit_is_not_an_end() {
        let mut child = child();
        let pid = child.id() as i32;
        let end = ProcessEnd::of(pid).unwrap().expect("it runs");
        assert!(!end.wait(Duration::from_millis(1)).unwrap(), "it runs on");
        drop(child.stdin.take());
        assert!(end.wait(Duration::from_secs(60)).unwrap(), "it ended");
        assert!(end.wait(Duration::ZERO).unwrap(), "an end stays an end");
        assert!(child.wait().unwrap().success());
        assert!(
            ProcessEnd::of(pid).unwrap().is_none(),
            "nobody has the number"
        );
    }

    #[cfg(target_os = "macos")]
    mod owner {
        use super::*;
        use std::io::{Read, Write};

        #[test]
        fn the_end_of_the_child_and_a_word_of_the_owner_are_told_apart() {
            let (mut owner, mut home) = std::io::pipe().unwrap();
            let mut child = child();
            let mut ends = ChildAndOwner::watch(child.id() as i32, owner.as_raw_fd()).unwrap();
            home.write_all(b"1").unwrap();
            assert!(!ends.child_ended().unwrap(), "the owner wrote");
            owner.read_exact(&mut [0]).unwrap();
            drop(child.stdin.take());
            assert!(ends.child_ended().unwrap(), "the child ended");
            assert!(child.wait().unwrap().success());
            assert!(ends.child_ended().unwrap(), "an end stays an end");
        }

        #[test]
        fn an_owner_that_goes_away_is_told_while_the_child_runs() {
            let (mut owner, home) = std::io::pipe().unwrap();
            let mut child = child();
            let mut ends = ChildAndOwner::watch(child.id() as i32, owner.as_raw_fd()).unwrap();
            drop(home);
            assert!(!ends.child_ended().unwrap());
            assert_eq!(owner.read(&mut [0]).unwrap(), 0);
            child.kill().unwrap();
            child.wait().unwrap();
        }

        /// The child may end before anybody listens. That end is not lost.
        #[test]
        fn a_child_that_already_ended_is_told_at_once() {
            for _ in 0..50 {
                let (owner, _home) = std::io::pipe().unwrap();
                let mut child = Command::new("/usr/bin/true").spawn().unwrap();
                let mut ends = ChildAndOwner::watch(child.id() as i32, owner.as_raw_fd()).unwrap();
                assert!(ends.child_ended().unwrap());
                assert!(child.wait().unwrap().success());
            }
        }
    }
}
