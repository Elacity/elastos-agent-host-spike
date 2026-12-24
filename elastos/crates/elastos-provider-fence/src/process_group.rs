#[cfg(any(target_os = "linux", target_os = "macos"))]
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
#[cfg(target_os = "macos")]
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tokio::process::Child;
use tokio::sync::oneshot;

#[derive(Debug)]
pub struct ForkStartError(&'static str);
impl std::fmt::Display for ForkStartError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}
impl std::error::Error for ForkStartError {}
/// The field is private to this module, so `ProviderPid::new` is the only way
/// to make one, and `sigkill` is the only `kill` it reaches.
mod provider_pid {
    /// A pid a provider signal may name: above 1, not this process, and not
    /// this process's group. Its group signal is never `kill(-1)` (every
    /// process this user may signal) or `kill(0)` (the Runtime's own group).
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct ProviderPid(libc::pid_t);

    impl ProviderPid {
        pub fn new(pid: libc::pid_t) -> Option<Self> {
            let own = unsafe { libc::getpid() };
            let own_group = unsafe { libc::getpgrp() };
            (pid > 1 && pid != own && pid != own_group).then_some(Self(pid))
        }

        /// A tokio child's id. One above `pid_t::MAX` is refused, not wrapped.
        pub fn from_child_id(id: Option<u32>) -> Option<Self> {
            Self::new(libc::pid_t::try_from(id?).ok()?)
        }

        pub fn get(self) -> libc::pid_t {
            self.0
        }
    }

    /// The only `kill` a provider signal makes: `pid`, or `-pid` for its group.
    pub fn sigkill(pid: ProviderPid, group: bool) {
        let target = if group { -pid.0 } else { pid.0 };
        if test_lets_signal(target) {
            let _ = unsafe { libc::kill(target, libc::SIGKILL) };
        }
    }

    /// Tests log each target and hold back one that names every process or
    /// this test run. A product build always sends.
    #[cfg(any(test, feature = "test-hooks"))]
    fn test_lets_signal(target: libc::pid_t) -> bool {
        super::test_hooks::record_sigkill(target)
    }

    #[cfg(not(any(test, feature = "test-hooks")))]
    fn test_lets_signal(_target: libc::pid_t) -> bool {
        true
    }
}
use provider_pid::sigkill;
pub use provider_pid::ProviderPid;

/// SIGKILL every member of the provider's process group when `pid` leads it,
/// then SIGKILL `pid`. A pid that is not the leader is signalled alone, so
/// another group stays untouched. Callers run this only while `pid` is still
/// the unreaped leader: a zombie keeps that process-group id reserved, so the
/// group can only be the one this provider made.
pub fn signal_provider_tree(pid: ProviderPid) {
    if leads_own_group(pid.get()) {
        sigkill(pid, true);
    }
    sigkill(pid, false);
}

/// Linux `getpgid` answers for a zombie. macOS fails it with ESRCH, so there
/// a leader that exited by itself counts once `waitid` finds it is still our
/// unreaped child. Only that pid can have made a group with its number, so a
/// zombie that never led one is not in another group's way: the group signal
/// finds nothing. A pid that was already reaped gets no group signal.
fn leads_own_group(pid: libc::pid_t) -> bool {
    let group = unsafe { libc::getpgid(pid) };
    if group >= 0 {
        return group == pid;
    }
    std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
        && exited_unreaped_child(pid)
}

/// `true` when `pid` has exited and is still this process's unreaped child.
/// It looks without reaping, so the pid stays reserved.
fn exited_unreaped_child(pid: libc::pid_t) -> bool {
    observe_child_exit(pid).unwrap_or(false)
}

/// macOS `waitid` reports a stopped child under `WEXITED`. Only an exit code
/// counts, so a stop leaves the leader alive.
fn observe_child_exit(pid: libc::pid_t) -> std::io::Result<bool> {
    let id =
        libc::id_t::try_from(pid).map_err(|_| std::io::Error::from_raw_os_error(libc::EINVAL))?;
    loop {
        let mut info = std::mem::MaybeUninit::<libc::siginfo_t>::zeroed();
        let flags = libc::WEXITED | libc::WNOHANG | libc::WNOWAIT;
        if unsafe { libc::waitid(libc::P_PID, id, info.as_mut_ptr(), flags) } == 0 {
            let info = unsafe { info.assume_init() };
            let code = info.si_code;
            let exited =
                code == libc::CLD_EXITED || code == libc::CLD_KILLED || code == libc::CLD_DUMPED;
            return Ok(unsafe { info.si_pid() } == pid && exited);
        }
        let error = std::io::Error::last_os_error();
        if error.raw_os_error() != Some(libc::EINTR) {
            return Err(error);
        }
    }
}

/// The reaper reserves the numeric pid under this lock before waiting.
/// Signals use only a pidfd once claiming starts, including after pid reuse.
struct ForkReap {
    reaped: bool,
    claiming: bool,
    status: i32,
}

fn lock_reap(reap: &std::sync::Mutex<ForkReap>) -> std::sync::MutexGuard<'_, ForkReap> {
    reap.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Observe exit while retaining the leader's identity. Linux waits on an
/// owned duplicate pidfd; macOS registers its exit event under the reap lock
/// so a reaped numeric pid is never inspected again.
fn wait_for_leader(
    reap: &std::sync::Mutex<ForkReap>,
    done: &std::sync::Condvar,
    pid: libc::pid_t,
    #[cfg(target_os = "linux")] pidfd: &OwnedFd,
) -> bool {
    #[cfg(target_os = "macos")]
    let mut exit_queue = match unsafe { libc::kqueue() } {
        fd if fd >= 0 => Some(unsafe { OwnedFd::from_raw_fd(fd) }),
        _ => None,
    };
    loop {
        let guard = wait_for_claim(reap, done);
        if guard.reaped {
            return false;
        }
        #[cfg(target_os = "linux")]
        {
            // The duplicated handle remains bound to this leader even if
            // force_kill reaps it after the lock is released.
            drop(guard);
            let mut info = std::mem::MaybeUninit::<libc::siginfo_t>::zeroed();
            let result = unsafe {
                libc::waitid(
                    libc::P_PIDFD,
                    pidfd.as_raw_fd() as libc::id_t,
                    info.as_mut_ptr(),
                    libc::WEXITED | libc::WNOWAIT,
                )
            };
            if result == 0 {
                return true;
            }
            if std::io::Error::last_os_error().raw_os_error() == Some(libc::ECHILD) {
                return false;
            }
            let _ = pid;
        }
        #[cfg(not(target_os = "linux"))]
        {
            match observe_child_exit(pid) {
                Ok(true) => return true,
                Err(error) if error.raw_os_error() == Some(libc::ECHILD) => return false,
                _ => {}
            }
            #[cfg(target_os = "macos")]
            if let Some(queue) = exit_queue.as_ref() {
                let event = libc::kevent {
                    ident: pid as libc::uintptr_t,
                    filter: libc::EVFILT_PROC,
                    flags: libc::EV_ADD | libc::EV_ONESHOT,
                    fflags: libc::NOTE_EXIT,
                    data: 0,
                    udata: std::ptr::null_mut(),
                };
                // The unreaped child reserves this pid throughout registration.
                let registered = unsafe {
                    libc::kevent(
                        queue.as_raw_fd(),
                        &event,
                        1,
                        std::ptr::null_mut(),
                        0,
                        std::ptr::null(),
                    )
                };
                if registered == 0 {
                    drop(guard);
                    let mut event = event;
                    let timeout = libc::timespec {
                        tv_sec: 0,
                        tv_nsec: 25_000_000,
                    };
                    let ready = unsafe {
                        libc::kevent(
                            queue.as_raw_fd(),
                            std::ptr::null(),
                            0,
                            &mut event,
                            1,
                            &timeout,
                        )
                    };
                    if ready < 0
                        && std::io::Error::last_os_error().raw_os_error() != Some(libc::EINTR)
                        || ready > 0 && event.flags & libc::EV_ERROR != 0
                    {
                        exit_queue = None;
                    }
                    continue;
                }
                exit_queue = None;
            }
            drop(guard);
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

fn reap_leader_status(pid: libc::pid_t) -> i32 {
    #[cfg(any(test, feature = "test-hooks"))]
    pause_before_waitpid(pid);
    let mut status = 0;
    loop {
        let waited = unsafe { libc::waitpid(pid, &mut status, 0) };
        if waited == pid
            || (waited < 0 && std::io::Error::last_os_error().raw_os_error() != Some(libc::EINTR))
        {
            return status;
        }
    }
}

fn signal_pidfd(fd: i32) {
    #[cfg(target_os = "linux")]
    {
        let _ = unsafe { libc::syscall(libc::SYS_pidfd_send_signal, fd, libc::SIGKILL, 0, 0) };
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = fd;
    }
}

fn wait_for_claim<'a>(
    reap: &'a std::sync::Mutex<ForkReap>,
    done: &std::sync::Condvar,
) -> std::sync::MutexGuard<'a, ForkReap> {
    let mut guard = lock_reap(reap);
    while guard.claiming && !guard.reaped {
        guard = done
            .wait(guard)
            .unwrap_or_else(|poison| poison.into_inner());
    }
    guard
}

fn signal_leader(reap: &std::sync::Mutex<ForkReap>, pid: ProviderPid, pidfd: Option<i32>) {
    let guard = lock_reap(reap);
    if !guard.claiming && !guard.reaped {
        signal_provider_tree(pid);
    }
    if let Some(fd) = pidfd {
        signal_pidfd(fd);
    }
}

/// Signal the group, then the Linux pidfd, then reap. A caller that finds the
/// leader already reaped signals only through the pidfd. One lock covers the
/// check and the group signal, so the pid cannot be reused in between.
fn claim_leader(
    reap: &std::sync::Mutex<ForkReap>,
    done: &std::sync::Condvar,
    pid: ProviderPid,
    pidfd: Option<i32>,
) -> bool {
    let mut guard = wait_for_claim(reap, done);
    if guard.reaped {
        if let Some(fd) = pidfd {
            signal_pidfd(fd);
        }
        return false;
    }
    signal_provider_tree(pid);
    if let Some(fd) = pidfd {
        signal_pidfd(fd);
    }
    guard.claiming = true;
    drop(guard);
    let status = reap_leader_status(pid.get());
    let mut guard = lock_reap(reap);
    guard.status = status;
    guard.reaped = true;
    done.notify_all();
    true
}

/// A provider child. Drop kills its process group while the pid is still the
/// one `id` names, before the inner child is reaped.
pub struct GroupChild {
    inner: Child,
}

impl GroupChild {
    pub fn new(inner: Child) -> Self {
        Self { inner }
    }

    pub fn take_stdin(&mut self) -> Option<tokio::process::ChildStdin> {
        self.inner.stdin.take()
    }

    pub fn take_stdout(&mut self) -> Option<tokio::process::ChildStdout> {
        self.inner.stdout.take()
    }

    pub fn start_kill(&mut self) -> std::io::Result<()> {
        if let Some(pid) = ProviderPid::from_child_id(self.inner.id()) {
            signal_provider_tree(pid);
        }
        self.inner.start_kill()
    }

    /// Observe with WNOWAIT, signal the still-reserved group, then reap.
    pub fn try_wait(&mut self) -> std::io::Result<Option<std::process::ExitStatus>> {
        if let Some(pid) = ProviderPid::from_child_id(self.inner.id()) {
            if !observe_child_exit(pid.get())? {
                return Ok(None);
            }
            signal_provider_tree(pid);
        }
        self.inner.try_wait()
    }

    pub async fn wait(&mut self) -> std::io::Result<std::process::ExitStatus> {
        // Match Child::wait: close our stdin so an EOF-driven provider exits.
        self.inner.stdin.take();
        // Poll without registering Tokio's reaping future. Cancellation leaves
        // ownership here, and Drop can still signal the reserved group.
        loop {
            if let Some(status) = self.try_wait()? {
                return Ok(status);
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    }
}

impl Drop for GroupChild {
    fn drop(&mut self) {
        if let Some(pid) = ProviderPid::from_child_id(self.inner.id()) {
            signal_provider_tree(pid);
        }
    }
}

impl std::ops::Deref for GroupChild {
    type Target = Child;

    fn deref(&self) -> &Self::Target {
        &self.inner
    }
}

/// A forked provider the Runtime owns. The background task and `force_kill`
/// share `reap`: the group is signalled only while the leader is unreaped,
/// then one of them reaps it.
pub struct ForkChild {
    pid: ProviderPid,
    reap: Arc<std::sync::Mutex<ForkReap>>,
    reap_done: Arc<std::sync::Condvar>,
    /// Opened before the wait. A later signal names this process, including
    /// after the numeric pid has been reused.
    #[cfg(target_os = "linux")]
    pidfd: OwnedFd,
    status: oneshot::Receiver<i32>,
    exit_status: tokio::sync::watch::Receiver<Option<i32>>,
    /// True once this owner has observed `status`. Drop then does not wait.
    reaped: bool,
    /// Set by the waitpid task once it has reaped this child. The confined
    /// macOS copy watcher reads it while the bridge is still held.
    #[cfg(target_os = "macos")]
    exited: Arc<AtomicBool>,
}

#[cfg(target_os = "linux")]
fn open_pidfd(pid: libc::pid_t) -> Result<OwnedFd, ForkStartError> {
    let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) };
    if fd < 0 {
        Err(ForkStartError(
            "provider start is refused: the process handle could not be opened",
        ))
    } else {
        Ok(unsafe { OwnedFd::from_raw_fd(fd as i32) })
    }
}

/// The child is still ours: it has not been waited on, so the pid cannot have
/// been reused. Reap it and refuse the start.
#[cfg(any(test, feature = "test-hooks", target_os = "linux"))]
fn reap_refused_child(pid: ProviderPid) {
    signal_provider_tree(pid);
    let mut status = 0;
    loop {
        let waited = unsafe { libc::waitpid(pid.get(), &mut status, 0) };
        if waited == pid.get()
            || (waited < 0 && std::io::Error::last_os_error().raw_os_error() != Some(libc::EINTR))
        {
            break;
        }
    }
}

#[cfg(any(test, feature = "test-hooks", target_os = "linux"))]
fn refuse_child_without_process_handle(pid: ProviderPid) -> ForkStartError {
    reap_refused_child(pid);
    ForkStartError("provider start is refused: the process handle could not be opened")
}

#[cfg(any(test, feature = "test-hooks"))]
static WAITPID_HOLD_PID: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);

#[cfg(any(test, feature = "test-hooks"))]
fn pause_before_waitpid(pid: libc::pid_t) {
    while test_hooks::waitpid_hold_pid() == pid {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

#[cfg(any(test, feature = "test-hooks"))]
static REAP_HOLD_PID: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);

/// Tests can hold the reaper for one pid. Production returns at once.
#[cfg(any(test, feature = "test-hooks"))]
fn pause_before_reap(pid: libc::pid_t) {
    while REAP_HOLD_PID.load(std::sync::atomic::Ordering::Acquire) == pid {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

#[cfg(not(any(test, feature = "test-hooks")))]
fn pause_before_reap(_pid: libc::pid_t) {}

#[cfg(any(test, feature = "test-hooks"))]
static REAP_WAIT_STARTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[cfg(any(test, feature = "test-hooks"))]
fn note_reap_wait() {
    REAP_WAIT_STARTED.store(true, std::sync::atomic::Ordering::Release);
}

#[cfg(not(any(test, feature = "test-hooks")))]
fn note_reap_wait() {}

impl ForkChild {
    pub fn pid(&self) -> ProviderPid {
        self.pid
    }
    /// Observe the reaped status even after the bridge takes or drops this handle.
    pub fn exit_watch(&self) -> tokio::sync::watch::Receiver<Option<i32>> {
        self.exit_status.clone()
    }
    pub fn status_mut(&mut self) -> &mut oneshot::Receiver<i32> {
        &mut self.status
    }
    pub fn mark_reaped(&mut self) {
        self.reaped = true;
    }
    pub fn is_reaped(&self) -> bool {
        self.reaped
    }
    #[cfg(target_os = "macos")]
    pub fn exited_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.exited)
    }

    pub fn start(pid: libc::pid_t) -> Result<Self, ForkStartError> {
        Self::start_with_guard(pid, ())
    }

    /// Hold launch resources until the background task has finished reaping.
    /// The caller owns their type; supervision owns their release time.
    pub fn start_with_guard<T: Send + 'static>(
        pid: libc::pid_t,
        guard: T,
    ) -> Result<Self, ForkStartError> {
        // 0, 1, this process, or its group: none of them is a child to signal.
        let Some(leader) = ProviderPid::new(pid) else {
            return Err(ForkStartError(
                "provider start is refused: the child pid is not ours",
            ));
        };
        #[cfg(target_os = "linux")]
        let pidfd = match open_pidfd(pid) {
            Ok(pidfd) => pidfd,
            Err(_) => return Err(refuse_child_without_process_handle(leader)),
        };
        #[cfg(target_os = "linux")]
        let wait_pidfd = match pidfd.try_clone() {
            Ok(fd) => fd,
            Err(_) => return Err(refuse_child_without_process_handle(leader)),
        };
        let (sender, status) = oneshot::channel();
        let (exit_sender, exit_status) = tokio::sync::watch::channel(None);
        let reap = Arc::new(std::sync::Mutex::new(ForkReap {
            reaped: false,
            claiming: false,
            status: 0,
        }));
        let waiter = Arc::clone(&reap);
        let reap_done = Arc::new(std::sync::Condvar::new());
        let done = Arc::clone(&reap_done);
        #[cfg(target_os = "macos")]
        let exited = Arc::new(AtomicBool::new(false));
        #[cfg(target_os = "macos")]
        let exited_flag = Arc::clone(&exited);
        tokio::task::spawn_blocking(move || {
            pause_before_reap(pid);
            // Leave the zombie in place until the group signal. `force_kill`
            // may win the lock and reap first; this task then must not signal.
            if wait_for_leader(
                &waiter,
                &done,
                pid,
                #[cfg(target_os = "linux")]
                &wait_pidfd,
            ) {
                pause_before_reap(pid);
                let _ = claim_leader(&waiter, &done, leader, None);
            } else {
                let mut guard = wait_for_claim(&waiter, &done);
                if !guard.reaped {
                    // The pid is already gone. Signalling it could hit a reuse.
                    guard.reaped = true;
                }
            }
            let word = {
                let guard = lock_reap(&waiter);
                #[cfg(target_os = "macos")]
                if guard.reaped {
                    exited_flag.store(true, Ordering::Release);
                }
                guard.status
            };
            drop(guard);
            let _ = exit_sender.send(Some(word));
            let _ = sender.send(word);
        });
        Ok(Self {
            pid: leader,
            reap,
            reap_done,
            #[cfg(target_os = "linux")]
            pidfd,
            status,
            exit_status,
            reaped: false,
            #[cfg(target_os = "macos")]
            exited,
        })
    }

    /// Send the stop signal while the background reaper owns the wait.
    pub fn signal_kill(&self) {
        #[cfg(target_os = "linux")]
        let pidfd = Some(self.pidfd.as_raw_fd());
        #[cfg(not(target_os = "linux"))]
        let pidfd = None;
        signal_leader(&self.reap, self.pid, pidfd);
    }

    pub fn force_kill(&self) {
        #[cfg(target_os = "linux")]
        let pidfd = Some(self.pidfd.as_raw_fd());
        #[cfg(not(target_os = "linux"))]
        let pidfd = None;
        let _ = claim_leader(&self.reap, &self.reap_done, self.pid, pidfd);
        #[cfg(target_os = "macos")]
        self.exited.store(true, Ordering::Release);
    }
}

fn fresh_status() -> oneshot::Receiver<i32> {
    let (_sender, status) = oneshot::channel();
    status
}

/// `blocking_recv` panics on a runtime thread, so the wait runs on its own thread.
fn wait_for_reaper(status: oneshot::Receiver<i32>) {
    note_reap_wait();
    let waiting = std::thread::spawn(move || {
        let _ = status.blocking_recv();
    });
    let _ = waiting.join();
}

impl Drop for ForkChild {
    fn drop(&mut self) {
        // A received status means the waitpid task already reaped the pid.
        if self.reaped {
            return;
        }
        let pending = match self.status.try_recv() {
            Ok(_) => {
                self.reaped = true;
                false
            }
            Err(oneshot::error::TryRecvError::Closed) => {
                // The reaper ended without sending. One that never ran (a
                // runtime shutting down drops it) left the leader unreaped;
                // `force_kill` ends and reaps it, and does nothing otherwise.
                self.force_kill();
                self.reaped = true;
                false
            }
            Err(oneshot::error::TryRecvError::Empty) => true,
        };
        if pending {
            self.force_kill();
            let status = std::mem::replace(&mut self.status, fresh_status());
            wait_for_reaper(status);
            self.reaped = true;
        }
    }
}

#[cfg(any(test, feature = "test-hooks"))]
pub mod test_hooks {
    use super::*;
    pub fn set_waitpid_hold_pid(pid: libc::pid_t) {
        WAITPID_HOLD_PID.store(pid, std::sync::atomic::Ordering::Release);
    }
    pub fn waitpid_hold_pid() -> libc::pid_t {
        WAITPID_HOLD_PID.load(std::sync::atomic::Ordering::Acquire)
    }
    pub fn set_reap_hold_pid(pid: libc::pid_t) {
        REAP_HOLD_PID.store(pid, std::sync::atomic::Ordering::Release);
    }
    pub fn reap_hold_pid() -> libc::pid_t {
        REAP_HOLD_PID.load(std::sync::atomic::Ordering::Acquire)
    }
    pub fn reset_reap_wait_started() {
        REAP_WAIT_STARTED.store(false, std::sync::atomic::Ordering::Release);
    }
    pub fn reap_wait_started() -> bool {
        REAP_WAIT_STARTED.load(std::sync::atomic::Ordering::Acquire)
    }
    pub fn refuse_child_without_process_handle(pid: ProviderPid) -> ForkStartError {
        super::refuse_child_without_process_handle(pid)
    }
    pub use super::provider_pid::sigkill;
    thread_local! {
        static SIGKILLS: std::cell::RefCell<Vec<libc::pid_t>> =
            const { std::cell::RefCell::new(Vec::new()) };
    }

    /// The test side of `sigkill`: every target is logged for this thread.
    /// 0, 1, -1, this process, and its group (either sign) are logged and not
    /// sent, so a row that reaches one shows it instead of killing the user's
    /// processes or the test run.
    pub(super) fn record_sigkill(target: libc::pid_t) -> bool {
        SIGKILLS.with(|log| log.borrow_mut().push(target));
        let own = unsafe { libc::getpid() };
        let own_group = unsafe { libc::getpgrp() };
        target
            .checked_abs()
            .is_some_and(|pid| pid > 1 && pid != own && pid != own_group)
    }

    /// This thread's SIGKILL targets since the last call.
    pub fn take_sigkills() -> Vec<libc::pid_t> {
        SIGKILLS.with(|log| std::mem::take(&mut *log.borrow_mut()))
    }
}

#[cfg(test)]
mod tests {
    use super::test_hooks::take_sigkills;
    use super::*;
    #[tokio::test]
    async fn exit_watch_retains_status_and_releases_guard_after_reaping() {
        struct Guard {
            pid: libc::pid_t,
            released: Arc<std::sync::atomic::AtomicBool>,
        }
        impl Drop for Guard {
            fn drop(&mut self) {
                let mut status = 0;
                assert_eq!(
                    unsafe { libc::waitpid(self.pid, &mut status, libc::WNOHANG) },
                    -1
                );
                assert_eq!(
                    std::io::Error::last_os_error().raw_os_error(),
                    Some(libc::ECHILD)
                );
                self.released
                    .store(true, std::sync::atomic::Ordering::Release);
            }
        }
        for killed in [false, true] {
            let pid = unsafe { libc::fork() };
            if pid == 0 {
                if killed {
                    loop {
                        unsafe { libc::pause() };
                    }
                }
                unsafe { libc::_exit(23) };
            }
            assert!(pid > 0, "fork");
            let released = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let child = ForkChild::start_with_guard(
                pid,
                Guard {
                    pid,
                    released: Arc::clone(&released),
                },
            )
            .expect("own the child");
            let mut watch = child.exit_watch();
            let owner = if killed {
                child.force_kill();
                drop(child);
                None
            } else {
                Some(child)
            };
            tokio::time::timeout(std::time::Duration::from_secs(5), async {
                while watch.borrow_and_update().is_none() {
                    watch
                        .changed()
                        .await
                        .expect("the reaper publishes its status");
                }
            })
            .await
            .expect("exit is reported");
            let status = watch.borrow().expect("retained exit status");
            if killed {
                assert!(libc::WIFSIGNALED(status));
                assert_eq!(libc::WTERMSIG(status), libc::SIGKILL);
            } else {
                assert!(libc::WIFEXITED(status));
                assert_eq!(libc::WEXITSTATUS(status), 23);
            }
            assert!(released.load(std::sync::atomic::Ordering::Acquire));
            drop(owner);
        }
    }

    #[cfg(unix)]
    fn assert_pid_reaped(pid: libc::pid_t, role: &str) {
        let mut errno = 0;
        for _ in 0..100 {
            if unsafe { libc::kill(pid, 0) } != 0 {
                errno = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
                if errno == libc::ESRCH {
                    return;
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("{role} pid {pid} is still present after the provider stopped (errno {errno})");
    }

    /// Kills a provider that outlived the assertion so a red row cannot hold
    /// the test output pipe open. It signals through `sigkill`, so a leader
    /// it may not signal is `None` and is never sent a group kill.
    #[cfg(unix)]
    struct ReapProviderTree {
        leader: Option<ProviderPid>,
        grandchild: Option<ProviderPid>,
    }

    #[cfg(unix)]
    impl ReapProviderTree {
        fn new(leader: Option<ProviderPid>, grandchild: libc::pid_t) -> Self {
            Self {
                leader,
                grandchild: ProviderPid::new(grandchild),
            }
        }
    }

    #[cfg(unix)]
    impl ReapProviderTree {
        /// The row has proved both pids reaped, so either number may already
        /// name another process. Drop without signalling, and show it.
        fn release_reaped(mut self) {
            self.leader = None;
            self.grandchild = None;
            let _ = take_sigkills();
            drop(self);
            assert_eq!(
                take_sigkills(),
                Vec::<libc::pid_t>::new(),
                "the test reaper signalled a pid the row had reaped"
            );
        }
    }

    #[cfg(unix)]
    impl Drop for ReapProviderTree {
        fn drop(&mut self) {
            if let Some(leader) = self.leader {
                signal_provider_tree(leader);
            }
            if let Some(grandchild) = self.grandchild {
                sigkill(grandchild, false);
            }
        }
    }

    /// Waits until the fork reaper has reaped the leader.
    #[cfg(unix)]
    fn wait_until_reaped(reap: &std::sync::Mutex<ForkReap>) {
        for _ in 0..500 {
            if lock_reap(reap).reaped {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("the reaper must reap the exited leader");
    }

    /// The signal comes back at once, and before the held waitpid ends. A
    /// thread that lost its processor in the middle asks again: a signal that
    /// waits would wait every time.
    fn assert_prompt_signal(owned: &ForkChild) {
        let mut took = (0..5).map(|_| {
            let began = std::time::Instant::now();
            owned.signal_kill();
            began.elapsed()
        });
        let limit = std::time::Duration::from_millis(50);
        assert!(took.any(|took| took < limit));
        assert_eq!(test_hooks::waitpid_hold_pid(), owned.pid().get());
        assert!(!lock_reap(&owned.reap).reaped);
    }

    #[tokio::test]
    async fn signal_kill_stays_prompt_while_waitpid_is_held_and_skips_reused_pid() {
        let mut fds = [0; 2];
        assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0, "pipe");
        let size = std::mem::size_of::<libc::pid_t>();
        let leader = unsafe { libc::fork() };
        if leader == 0 {
            // Only async-signal-safe calls between fork and _exit.
            unsafe {
                libc::close(fds[0]);
                libc::setpgid(0, 0);
                let child = libc::fork();
                if child == 0 {
                    loop {
                        libc::pause();
                    }
                }
                let _ = libc::write(fds[1], (&child as *const libc::pid_t).cast(), size);
                loop {
                    libc::pause();
                }
            }
        }
        unsafe { libc::close(fds[1]) };
        assert!(leader > 0, "fork");
        let mut child: libc::pid_t = 0;
        let read = unsafe { libc::read(fds[0], (&mut child as *mut libc::pid_t).cast(), size) };
        unsafe { libc::close(fds[0]) };
        assert_eq!(usize::try_from(read).ok(), Some(size), "read the child pid");
        assert!(child > 0, "the leader could not start its child");
        struct Unhold(
            Option<std::sync::mpsc::Sender<()>>,
            Option<std::thread::JoinHandle<()>>,
        );
        impl Drop for Unhold {
            fn drop(&mut self) {
                let _ = self.0.take().unwrap().send(());
                self.1.take().unwrap().join().unwrap();
            }
        }
        test_hooks::set_waitpid_hold_pid(leader);
        let (done, pending) = std::sync::mpsc::channel();
        let watchdog = std::thread::spawn(move || {
            let _ = pending.recv_timeout(std::time::Duration::from_secs(3));
            test_hooks::set_waitpid_hold_pid(0);
        });
        let _unhold = Unhold(Some(done), Some(watchdog));
        let mut owned = ForkChild::start(leader).unwrap();
        let cleanup = ReapProviderTree::new(None, child);
        assert_prompt_signal(&owned);
        for _ in 0..500 {
            if lock_reap(&owned.reap).claiming {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(2)).await;
        }
        assert!(lock_reap(&owned.reap).claiming, "waitpid was never entered");
        let _ = take_sigkills();
        assert_prompt_signal(&owned);
        assert!(
            take_sigkills().is_empty(),
            "claiming pid received a numeric signal"
        );
        assert_pid_reaped(child, "grandchild");
        test_hooks::set_waitpid_hold_pid(0);
        owned.status_mut().await.unwrap();
        owned.mark_reaped();
        let _ = take_sigkills();
        owned.signal_kill();
        assert!(
            take_sigkills().is_empty(),
            "reaped pid received a numeric signal"
        );
        assert_pid_reaped(leader, "leader");
        cleanup.release_reaped();
    }

    /// The leader leads its own group, starts a child that keeps running, and
    /// exits by itself. The reaper finds the exited leader before reaping it
    /// and must still kill the group, so the child is gone. macOS `getpgid`
    /// fails for that unreaped leader; Linux answers for it.
    #[cfg(unix)]
    #[tokio::test]
    async fn provider_group_leader_exit_kills_surviving_child() {
        let mut fds = [0; 2];
        assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0, "pipe");
        let size = std::mem::size_of::<libc::pid_t>();
        let leader = unsafe { libc::fork() };
        if leader == 0 {
            // Only async-signal-safe calls between fork and _exit.
            unsafe {
                libc::close(fds[0]);
                libc::setpgid(0, 0);
                let child = libc::fork();
                if child == 0 {
                    loop {
                        libc::pause();
                    }
                }
                let _ = libc::write(fds[1], (&child as *const libc::pid_t).cast(), size);
                libc::_exit(0);
            }
        }
        unsafe { libc::close(fds[1]) };
        assert!(leader > 0, "fork");
        let mut child: libc::pid_t = 0;
        let read = unsafe { libc::read(fds[0], (&mut child as *mut libc::pid_t).cast(), size) };
        unsafe { libc::close(fds[0]) };
        assert_eq!(usize::try_from(read).ok(), Some(size), "read the child pid");
        assert!(child > 0, "the leader could not start its child");
        // The leader is reaped by the reaper below, so only the child is
        // cleaned up here when the row is red.
        let reap = ReapProviderTree::new(None, child);
        let fork_child = match ForkChild::start(leader) {
            Ok(fork_child) => fork_child,
            Err(error) => {
                unsafe { libc::kill(leader, libc::SIGKILL) };
                let mut status = 0;
                let _ = unsafe { libc::waitpid(leader, &mut status, 0) };
                panic!("the child could not be owned: {error}");
            }
        };
        wait_until_reaped(&fork_child.reap);
        assert_pid_reaped(leader, "leader");
        assert_pid_reaped(child, "surviving child");
        reap.release_reaped();
    }

    async fn group_child_exit_cleans_tree(poll: bool) {
        use std::io::BufRead;
        use std::os::fd::FromRawFd;
        let mut fds = [0; 2];
        assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0);
        let reader = unsafe { std::fs::File::from_raw_fd(fds[0]) };
        let writer = unsafe { std::fs::File::from_raw_fd(fds[1]) };
        let mut command = tokio::process::Command::new("/bin/sh");
        command
            .args(["-c", "sleep 600 & echo $!"])
            .process_group(0)
            .stdout(writer)
            .stderr(std::process::Stdio::null());
        let mut child = GroupChild::new(command.spawn().expect("start provider"));
        let leader = child.id().unwrap() as libc::pid_t;
        let mut line = String::new();
        std::io::BufReader::new(reader)
            .read_line(&mut line)
            .unwrap();
        let grandchild = line.trim().parse().expect("grandchild pid");
        let cleanup = ReapProviderTree::new(None, grandchild);
        let status = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            if poll {
                loop {
                    if let Some(status) = child.try_wait().unwrap() {
                        break status;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                }
            } else {
                child.wait().await.unwrap()
            }
        })
        .await
        .expect("provider exits");
        assert!(status.success());
        assert!(child.try_wait().unwrap().unwrap().success());
        assert!(child.wait().await.unwrap().success());
        assert_pid_reaped(leader, "leader");
        assert_pid_reaped(grandchild, "grandchild after GroupChild wait");
        cleanup.release_reaped();
    }

    #[tokio::test]
    async fn group_child_wait_kills_looping_grandchild() {
        group_child_exit_cleans_tree(false).await;
    }

    #[tokio::test]
    async fn group_child_try_wait_kills_looping_grandchild() {
        group_child_exit_cleans_tree(true).await;
    }

    #[tokio::test]
    async fn group_child_wait_closes_stdin() {
        let mut command = tokio::process::Command::new("/bin/cat");
        command
            .process_group(0)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null());
        let mut child = GroupChild::new(command.spawn().unwrap());
        let status = tokio::time::timeout(std::time::Duration::from_secs(2), child.wait())
            .await
            .expect("wait closes stdin so the provider can exit")
            .unwrap();
        assert!(status.success());
    }

    #[test]
    fn exit_observation_reports_a_non_child() {
        let error = observe_child_exit(unsafe { libc::getpid() }).unwrap_err();
        assert_eq!(error.raw_os_error(), Some(libc::ECHILD));
    }

    /// macOS `waitid` names a stopped child under `WEXITED`. That stop is not
    /// an exit, and the leader stays alive for the caller that stopped it.
    #[test]
    fn exit_observation_ignores_a_stopped_child() {
        let pid = unsafe { libc::fork() };
        if pid == 0 {
            loop {
                unsafe { libc::pause() };
            }
        }
        assert!(pid > 0, "fork the stopped child");
        let _reap = StoppedChild(pid);
        assert_eq!(unsafe { libc::kill(pid, libc::SIGSTOP) }, 0);
        let mut stopped = false;
        for _ in 0..100 {
            let mut info = std::mem::MaybeUninit::<libc::siginfo_t>::zeroed();
            let ready = unsafe {
                libc::waitid(
                    libc::P_PID,
                    libc::id_t::try_from(pid).unwrap(),
                    info.as_mut_ptr(),
                    libc::WSTOPPED | libc::WNOHANG | libc::WNOWAIT,
                )
            };
            if ready == 0 {
                let info = unsafe { info.assume_init() };
                if unsafe { info.si_pid() } == pid && info.si_code == libc::CLD_STOPPED {
                    stopped = true;
                    break;
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(stopped, "the child did not stop");
        assert!(!observe_child_exit(pid).unwrap());
        assert_eq!(unsafe { libc::kill(pid, 0) }, 0);
    }

    struct StoppedChild(libc::pid_t);

    impl Drop for StoppedChild {
        fn drop(&mut self) {
            unsafe {
                libc::kill(self.0, libc::SIGKILL);
                let mut status = 0;
                libc::waitpid(self.0, &mut status, 0);
            }
        }
    }

    #[test]
    fn reaped_fork_skips_wait_on_live_stand_in() {
        use std::os::unix::process::CommandExt;
        let mut stand_in = StopStandIn(
            std::process::Command::new("/bin/sleep")
                .arg("600")
                .process_group(0)
                .spawn()
                .unwrap(),
        );
        let pid = stand_in.0.id() as libc::pid_t;
        let reap = std::sync::Mutex::new(ForkReap {
            reaped: true,
            claiming: false,
            status: 0,
        });
        let _ = take_sigkills();
        signal_leader(&reap, ProviderPid::new(pid).unwrap(), None);
        assert!(take_sigkills().is_empty());
        #[cfg(target_os = "linux")]
        let fd = open_pidfd(pid).unwrap();
        // A bounded stop makes a regression fail instead of hanging the suite.
        let stopper_pid = pid;
        let (done, pending) = std::sync::mpsc::channel();
        let stopper = std::thread::spawn(move || {
            if pending
                .recv_timeout(std::time::Duration::from_secs(2))
                .is_err()
            {
                unsafe { libc::kill(stopper_pid, libc::SIGKILL) };
            }
        });
        let start = std::time::Instant::now();
        assert!(!wait_for_leader(
            &reap,
            &std::sync::Condvar::new(),
            pid,
            #[cfg(target_os = "linux")]
            &fd,
        ));
        let _ = done.send(());
        stopper.join().unwrap();
        assert!(start.elapsed() < std::time::Duration::from_secs(1));
        assert!(stand_in_alive(&mut stand_in));
    }

    /// No pid that names every process, init, or the Runtime's own process
    /// or group can become a provider pid, and a fork owner refuses one
    /// without signalling it.
    #[cfg(unix)]
    #[test]
    fn provider_pid_refuses_every_process_and_own_group() {
        let own = unsafe { libc::getpid() };
        let own_group = unsafe { libc::getpgrp() };
        for pid in [libc::pid_t::MIN, -1, 0, 1, own, own_group] {
            assert_eq!(ProviderPid::new(pid), None, "pid {pid}");
        }
        assert_eq!(ProviderPid::from_child_id(Some(u32::MAX)), None);
        let _ = take_sigkills();
        for pid in [-1, 0, 1, own, own_group] {
            assert!(ForkChild::start(pid).is_err(), "pid {pid}");
        }
        assert_eq!(take_sigkills(), Vec::<libc::pid_t>::new());
    }

    /// A runtime shutting down can drop the reaper task before it runs. Drop
    /// then finds the status channel closed and must still kill and reap the
    /// leader.
    #[cfg(unix)]
    #[test]
    fn fork_child_drop_kills_leader_whose_reaper_never_ran() {
        let leader = unsafe { libc::fork() };
        if leader == 0 {
            loop {
                unsafe { libc::pause() };
            }
        }
        assert!(leader > 0, "fork");
        let pid = ProviderPid::new(leader).expect("a forked child is a provider pid");
        let fork_child = ForkChild {
            pid,
            reap: std::sync::Arc::new(std::sync::Mutex::new(ForkReap {
                reaped: false,
                claiming: false,
                status: 0,
            })),
            reap_done: Arc::new(std::sync::Condvar::new()),
            #[cfg(target_os = "linux")]
            pidfd: open_pidfd(leader).expect("open the leader's pidfd"),
            status: fresh_status(),
            exit_status: tokio::sync::watch::channel(None).1,
            reaped: false,
            #[cfg(target_os = "macos")]
            exited: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        };
        drop(fork_child);
        let mut status = 0;
        let waited = unsafe { libc::waitpid(leader, &mut status, libc::WNOHANG) };
        if waited == 0 {
            unsafe { libc::kill(leader, libc::SIGKILL) };
            let _ = unsafe { libc::waitpid(leader, &mut status, 0) };
            panic!("drop left the leader running");
        }
        assert_eq!(waited, -1, "drop must already have reaped the leader");
    }

    /// Stops the stand-in when the row ends, red or green.
    #[cfg(unix)]
    struct StopStandIn(std::process::Child);

    #[cfg(unix)]
    impl Drop for StopStandIn {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    #[cfg(unix)]
    fn stand_in_alive(stand_in: &mut StopStandIn) -> bool {
        std::thread::sleep(std::time::Duration::from_millis(100));
        matches!(stand_in.0.try_wait(), Ok(None))
    }

    /// The leader exits and is reaped. The row then points the fork's pid at
    /// a live stand-in that leads its own process group, which is what a
    /// reused number looks like to `force_kill`. Neither `force_kill` nor
    /// `drop` may signal it. The pid space is never cycled, so the row is the
    /// same on any `pid_max`.
    #[cfg(unix)]
    #[tokio::test]
    async fn provider_group_reused_pid_is_not_signalled() {
        use std::os::unix::process::CommandExt as _;
        let leader = unsafe { libc::fork() };
        if leader == 0 {
            unsafe { libc::_exit(0) };
        }
        assert!(leader > 0, "fork");
        let mut fork_child = match ForkChild::start(leader) {
            Ok(child) => child,
            Err(error) => {
                unsafe { libc::kill(leader, libc::SIGKILL) };
                let mut status = 0;
                let _ = unsafe { libc::waitpid(leader, &mut status, 0) };
                panic!("the child could not be owned: {error}");
            }
        };
        for _ in 0..500 {
            if lock_reap(&fork_child.reap).reaped {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(
            lock_reap(&fork_child.reap).reaped,
            "the reaper must reap the exited leader"
        );
        assert_pid_reaped(leader, "leader");
        let mut stand_in = StopStandIn(
            std::process::Command::new("/bin/sleep")
                .arg("600")
                .process_group(0)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .expect("start the stand-in"),
        );
        let stand_in_pid = ProviderPid::from_child_id(Some(stand_in.0.id()))
            .expect("the stand-in is a pid a provider signal may name");
        assert_eq!(
            unsafe { libc::getpgid(stand_in_pid.get()) },
            stand_in_pid.get(),
            "the stand-in must lead its own process group"
        );
        fork_child.pid = stand_in_pid;
        let _ = take_sigkills();
        fork_child.force_kill();
        assert_eq!(
            take_sigkills(),
            Vec::<libc::pid_t>::new(),
            "force_kill signalled the reused process group"
        );
        assert!(
            stand_in_alive(&mut stand_in),
            "force_kill killed the stand-in"
        );
        // Drop calls force_kill when the status is not visible yet. The
        // reaper has already sent, so replace that receiver and release the
        // wait from another thread.
        let (sender, status) = tokio::sync::oneshot::channel();
        fork_child.status = status;
        fork_child.reaped = false;
        let releaser = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(100));
            let _ = sender.send(0);
        });
        drop(fork_child);
        releaser.join().unwrap();
        assert_eq!(
            take_sigkills(),
            Vec::<libc::pid_t>::new(),
            "drop signalled the reused process group"
        );
        assert!(stand_in_alive(&mut stand_in), "drop killed the stand-in");
    }
    /// A process-handle refusal ends the still-owned group before reaping
    /// its leader, including a grandchild started before the refusal.
    #[cfg(unix)]
    #[tokio::test]
    async fn refused_process_handle_kills_looping_grandchild() {
        let mut fds = [0; 2];
        assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0, "pipe");
        let size = std::mem::size_of::<libc::pid_t>();
        let leader = unsafe { libc::fork() };
        if leader == 0 {
            // Only async-signal-safe calls between fork and _exit.
            unsafe {
                libc::close(fds[0]);
                libc::setpgid(0, 0);
                let child = libc::fork();
                if child == 0 {
                    loop {
                        libc::pause();
                    }
                }
                let _ = libc::write(fds[1], (&child as *const libc::pid_t).cast(), size);
                loop {
                    libc::pause();
                }
            }
        }
        unsafe { libc::close(fds[1]) };
        assert!(leader > 0, "fork");
        let mut child: libc::pid_t = 0;
        let read = unsafe { libc::read(fds[0], (&mut child as *mut libc::pid_t).cast(), size) };
        unsafe { libc::close(fds[0]) };
        assert_eq!(usize::try_from(read).ok(), Some(size), "read the child pid");
        assert!(child > 0, "the leader could not start its child");
        // The leader is reaped by the reaper below, so only the child is
        // cleaned up here when the row is red.
        let reap = ReapProviderTree::new(None, child);
        let error = super::refuse_child_without_process_handle(ProviderPid::new(leader).unwrap());
        assert!(error
            .to_string()
            .contains("process handle could not be opened"));
        assert_pid_reaped(leader, "leader");
        assert_pid_reaped(child, "surviving child");
        reap.release_reaped();
    }
    #[test]
    fn a_start_without_a_process_handle_reaps_the_child() {
        let pid = unsafe { libc::fork() };
        if pid == 0 {
            unsafe { libc::_exit(0) };
        }
        assert!(pid > 0, "fork");
        let error = refuse_child_without_process_handle(ProviderPid::new(pid).unwrap());
        assert_eq!(
            error.to_string(),
            "provider start is refused: the process handle could not be opened"
        );
        let mut status = 0;
        assert_eq!(
            unsafe { libc::waitpid(pid, &mut status, libc::WNOHANG) },
            -1
        );
        assert_eq!(
            std::io::Error::last_os_error().raw_os_error(),
            Some(libc::ECHILD)
        );
    }
}
