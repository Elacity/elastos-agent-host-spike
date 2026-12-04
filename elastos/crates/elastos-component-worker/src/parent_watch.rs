use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

/// Home is this process's direct parent. The PID is read here.
/// No environment entry, argument, or file carries it.
pub fn watch_home() -> io::Result<()> {
    let parent = unsafe { libc::getppid() };
    arm(
        parent,
        #[cfg(test)]
        || {},
        #[cfg(test)]
        || {},
        #[cfg(test)]
        || {},
    )
}

fn arm(
    parent: libc::pid_t,
    #[cfg(test)] before_register: impl FnOnce(),
    #[cfg(test)] after_register: impl FnOnce(),
    #[cfg(test)] before_thread: impl FnOnce(),
) -> io::Result<()> {
    // PID 1 is launchd, never Home. Do not watch it.
    if parent <= 1 {
        unsafe { libc::_exit(1) };
    }
    #[cfg(test)]
    before_register();
    let raw = unsafe { libc::kqueue() };
    if raw < 0 {
        return Err(io::Error::last_os_error());
    }
    let queue = unsafe { OwnedFd::from_raw_fd(raw) };
    if unsafe { libc::fcntl(raw, libc::F_SETFD, libc::FD_CLOEXEC) } < 0 {
        return Err(io::Error::last_os_error());
    }
    let change = libc::kevent {
        ident: parent as libc::uintptr_t,
        filter: libc::EVFILT_PROC,
        flags: libc::EV_ADD | libc::EV_ONESHOT,
        fflags: libc::NOTE_EXIT,
        data: 0,
        udata: std::ptr::null_mut(),
    };
    if unsafe { libc::kevent(raw, &change, 1, std::ptr::null_mut(), 0, std::ptr::null()) } < 0 {
        return Err(io::Error::last_os_error());
    }
    #[cfg(test)]
    after_register();
    // An exit before registration produces no event. Reparenting closes that
    // race, including registration on a reused numeric PID.
    if unsafe { libc::getppid() } != parent {
        // No locks, unwinding or destructors on the parent-loss path.
        unsafe { libc::_exit(1) };
    }
    #[cfg(test)]
    before_thread();
    std::thread::Builder::new()
        .name("worker-home-watch".into())
        .spawn(move || loop {
            let mut event = std::mem::MaybeUninit::<libc::kevent>::uninit();
            let count = unsafe {
                libc::kevent(
                    queue.as_raw_fd(),
                    std::ptr::null(),
                    0,
                    event.as_mut_ptr(),
                    1,
                    std::ptr::null(),
                )
            };
            if count < 0 && io::Error::last_os_error().raw_os_error() == Some(libc::EINTR) {
                continue;
            }
            // This private queue contains only Home's exit watch. Any other
            // result is a supervision failure and also ends the worker.
            unsafe { libc::_exit(1) };
        })?;
    Ok(())
}

#[cfg(test)]
#[path = "parent_watch_tests.rs"]
mod tests;
