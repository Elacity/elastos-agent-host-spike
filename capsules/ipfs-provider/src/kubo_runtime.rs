//! Typed Kubo runtime lifecycle state and RAII startup guard.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Child;
use std::time::{Duration, Instant};

use crate::public_store::{public_coord_path, PublicCoord};
use crate::startup_lock::StartupLock;
use crate::{coord_file_path, CoordFile, KuboState};

/// The least time a kill gets to reap, even past a deadline.
pub(crate) const MIN_REAP_WAIT: Duration = Duration::from_millis(200);
pub(crate) const CHILD_POLL_INTERVAL: Duration = Duration::from_millis(20);

/// Unified runtime state of the provider's Kubo instance, collapsing the
/// previously separate `state`, `kubo_child`, `api_port`, `gateway_port`,
/// `lock`, and `last_start_error` fields so `Ready` without ports or `Cold`
/// with a lingering child/lock are unrepresentable.
pub(crate) enum KuboRuntime {
    Cold {
        wire_state: KuboState,
        last_error: Option<String>,
    },
    /// Owned child that failed to reap within its timeout bound. Preserves
    /// child + startup lock ownership while surfacing `KuboState::Error` and
    /// `is_ready() == false` so the daemon and flock are never leaked.
    Unreaped {
        child: Child,
        last_error: Option<String>,
        _lock: Option<StartupLock>,
    },
    Ready {
        child: Option<Child>,
        /// The private engine whose orderly shutdown we can take over.
        borrowed: Option<Box<CoordFile>>,
        api_port: u16,
        gateway_port: u16,
        /// Held open for flock lifetime while this provider owns Kubo.
        _lock: Option<StartupLock>,
    },
}

impl KuboRuntime {
    pub(crate) fn cold() -> Self {
        Self::Cold {
            wire_state: KuboState::Cold,
            last_error: None,
        }
    }

    pub(crate) fn cold_with_error(message: impl Into<String>) -> Self {
        Self::Cold {
            wire_state: KuboState::Cold,
            last_error: Some(message.into()),
        }
    }

    pub(crate) fn error(message: impl Into<String>) -> Self {
        Self::Cold {
            wire_state: KuboState::Error,
            last_error: Some(message.into()),
        }
    }

    pub(crate) fn error_without_detail() -> Self {
        Self::Cold {
            wire_state: KuboState::Error,
            last_error: None,
        }
    }

    pub(crate) fn ready(
        child: Option<Child>,
        api_port: u16,
        gateway_port: u16,
        _lock: Option<StartupLock>,
    ) -> Self {
        Self::Ready {
            child,
            borrowed: None,
            api_port,
            gateway_port,
            _lock,
        }
    }

    pub(crate) fn wire_state(&self) -> KuboState {
        match self {
            Self::Cold { wire_state, .. } => *wire_state,
            Self::Unreaped { .. } => KuboState::Error,
            Self::Ready { .. } => KuboState::Ready,
        }
    }

    pub(crate) fn is_ready(&self) -> bool {
        matches!(self, Self::Ready { .. })
    }

    pub(crate) fn is_unreaped(&self) -> bool {
        matches!(self, Self::Unreaped { .. })
    }

    pub(crate) fn api_port(&self) -> u16 {
        match self {
            Self::Ready { api_port, .. } => *api_port,
            Self::Cold { .. } | Self::Unreaped { .. } => 0,
        }
    }

    pub(crate) fn gateway_port(&self) -> u16 {
        match self {
            Self::Ready { gateway_port, .. } => *gateway_port,
            Self::Cold { .. } | Self::Unreaped { .. } => 0,
        }
    }

    pub(crate) fn child_pid(&self) -> Option<u32> {
        match self {
            Self::Ready {
                child: Some(child), ..
            }
            | Self::Unreaped { child, .. } => Some(child.id()),
            _ => None,
        }
    }

    pub(crate) fn last_error(&self) -> Option<&str> {
        match self {
            Self::Cold { last_error, .. } | Self::Unreaped { last_error, .. } => {
                last_error.as_deref()
            }
            Self::Ready { .. } => None,
        }
    }

    pub(crate) fn borrowed(coord: &CoordFile) -> Self {
        Self::Ready {
            child: None,
            borrowed: Some(Box::new(coord.clone())),
            api_port: coord.api_port,
            gateway_port: coord.gateway_port,
            _lock: None,
        }
    }

    pub(crate) fn follow(&mut self, coord: &CoordFile) {
        if let Self::Ready {
            child,
            borrowed,
            api_port,
            gateway_port,
            ..
        } = self
        {
            if child.is_none() {
                *borrowed = Some(Box::new(coord.clone()));
            }
            *api_port = coord.api_port;
            *gateway_port = coord.gateway_port;
        }
    }

    pub(crate) fn child_mut(&mut self) -> Option<&mut Child> {
        match self {
            Self::Ready { child, .. } => child.as_mut(),
            Self::Unreaped { child, .. } => Some(child),
            Self::Cold { .. } => None,
        }
    }

    /// Leaves `Ready` after a look that found no Kubo to use. An own child that
    /// has finished is waited for here, which takes no time. One that still runs
    /// stays in its place: the next `ensure_kubo` waits for it, within its bound,
    /// before it starts another. A borrowed Kubo is not this provider's child.
    pub(crate) fn leave_ready(&mut self) {
        let still_runs = |child: &mut Child| matches!(child.try_wait(), Ok(None));
        if !self.child_mut().is_some_and(still_runs) {
            *self = Self::cold();
        }
    }

    pub(crate) fn take_child(&mut self) -> Option<Child> {
        match self {
            Self::Ready { child, .. } => child.take(),
            Self::Unreaped { .. } => {
                let prev = std::mem::replace(self, Self::error_without_detail());
                match prev {
                    Self::Unreaped {
                        child,
                        last_error,
                        _lock,
                    } => {
                        *self = Self::Ready {
                            child: None,
                            borrowed: None,
                            api_port: 0,
                            gateway_port: 0,
                            _lock,
                        };
                        if let Self::Ready { .. } = self {
                            // Keep last_error across restore via helper below.
                            let _ = last_error;
                        }
                        Some(child)
                    }
                    _ => unreachable!(),
                }
            }
            Self::Cold { .. } => None,
        }
    }

    /// Stops and reaps any owned `Ready`/`Unreaped` child (removing its owned
    /// coord) before transitioning to `Error`. If reaping fails in `bound`,
    /// preserves ownership of `child` and `_lock` in `Unreaped` and returns `false`.
    pub(crate) fn stop_and_transition_to_error(
        &mut self,
        coord_path: &Path,
        is_public: bool,
        bound: Instant,
        detail: Option<&str>,
    ) -> bool {
        let prev = std::mem::replace(self, Self::error_without_detail());
        match prev {
            Self::Ready {
                child: Some(mut owned),
                _lock,
                ..
            }
            | Self::Unreaped {
                child: mut owned,
                _lock,
                ..
            } => {
                let pid = owned.id();
                if stop_and_reap_child(&mut owned, Duration::ZERO, bound) {
                    remove_owned_coord(coord_path, is_public, pid);
                } else {
                    *self = Self::Unreaped {
                        child: owned,
                        last_error: detail.map(str::to_string),
                        _lock,
                    };
                    return false;
                }
            }
            Self::Ready { child: None, .. } | Self::Cold { .. } => {}
        }
        *self = match detail {
            Some(msg) => Self::error(msg),
            None => Self::error_without_detail(),
        };
        true
    }

    pub(crate) fn restore_unreaped_child(
        &mut self,
        owned: Child,
        detail: Option<&str>,
        lock: Option<StartupLock>,
    ) {
        let existing_lock = match std::mem::replace(self, Self::error_without_detail()) {
            Self::Ready { _lock, .. } | Self::Unreaped { _lock, .. } => _lock,
            Self::Cold { .. } => None,
        };
        *self = Self::Unreaped {
            child: owned,
            last_error: detail.map(str::to_string),
            _lock: lock.or(existing_lock),
        };
    }

    #[cfg(test)]
    pub(crate) fn set_child_for_test(&mut self, next: Child) {
        if let Self::Ready { child, .. } = self {
            *child = Some(next);
        }
    }

    #[cfg(test)]
    pub(crate) fn set_ports_for_test(&mut self, next_api: u16, next_gateway: u16) {
        match self {
            Self::Ready {
                api_port,
                gateway_port,
                ..
            } => {
                *api_port = next_api;
                *gateway_port = next_gateway;
            }
            Self::Cold { .. } => {
                *self = Self::ready(None, next_api, next_gateway, None);
            }
            Self::Unreaped { .. } => {}
        }
    }
}

/// RAII guard for a freshly spawned Kubo child during startup.
///
/// Unless `.commit_ready(...)` is called, `Drop` kills and reaps the child and
/// removes its coord file if that coord still names this child's PID.
pub(crate) struct StartingChild {
    child: Option<Child>,
    coord_path: PathBuf,
    is_public_coord: bool,
    api_port: u16,
    gateway_port: u16,
    reap_bound: Duration,
}

impl StartingChild {
    pub(crate) fn new_public(child: Child, data_dir: &Path, api_port: u16) -> Self {
        Self {
            child: Some(child),
            coord_path: public_coord_path(data_dir),
            is_public_coord: true,
            api_port,
            gateway_port: 0,
            reap_bound: MIN_REAP_WAIT,
        }
    }

    pub(crate) fn new_private(
        child: Child,
        data_dir: &Path,
        api_port: u16,
        gateway_port: u16,
    ) -> Self {
        Self {
            child: Some(child),
            coord_path: coord_file_path(data_dir),
            is_public_coord: false,
            api_port,
            gateway_port,
            reap_bound: MIN_REAP_WAIT,
        }
    }

    pub(crate) fn pid(&self) -> u32 {
        self.child
            .as_ref()
            .expect("StartingChild still owns child")
            .id()
    }

    pub(crate) fn api_port(&self) -> u16 {
        self.api_port
    }

    pub(crate) fn set_reap_deadline(&mut self, deadline: Instant) {
        let bound = deadline
            .max(Instant::now() + MIN_REAP_WAIT)
            .saturating_duration_since(Instant::now());
        self.reap_bound = bound.max(MIN_REAP_WAIT);
    }

    pub(crate) fn try_wait_exited(
        &mut self,
    ) -> Result<Option<std::process::ExitStatus>, std::io::Error> {
        match self.child.as_mut() {
            Some(child) => child.try_wait(),
            None => Ok(None),
        }
    }

    pub(crate) fn take_stderr(&mut self) -> Option<std::process::ChildStderr> {
        self.child.as_mut().and_then(|child| child.stderr.take())
    }

    pub(crate) fn kill_and_reap(&mut self, bound: Instant) -> bool {
        let Some(mut child) = self.child.take() else {
            return true;
        };
        let pid = child.id();
        let reaped = stop_and_reap_child(&mut child, Duration::ZERO, bound);
        if reaped {
            remove_owned_coord(&self.coord_path, self.is_public_coord, pid);
        } else {
            tracing::warn!(pid, "starting Kubo was not reaped in its bound; coord kept");
            self.child = Some(child);
        }
        reaped
    }

    pub(crate) fn into_unreaped(
        mut self,
        _lock: Option<StartupLock>,
        detail: impl Into<String>,
    ) -> KuboRuntime {
        let message = detail.into();
        match self.child.take() {
            Some(child) => KuboRuntime::Unreaped {
                child,
                last_error: Some(message),
                _lock,
            },
            None => KuboRuntime::error(message),
        }
    }

    #[cfg(test)]
    pub(crate) fn has_child(&self) -> bool {
        self.child.is_some()
    }

    pub(crate) fn commit_ready(mut self, _lock: Option<StartupLock>) -> KuboRuntime {
        let child = self.child.take();
        KuboRuntime::ready(child, self.api_port, self.gateway_port, _lock)
    }
}

impl Drop for StartingChild {
    fn drop(&mut self) {
        if self.child.is_some() {
            let bound = Instant::now() + self.reap_bound;
            let _ = self.kill_and_reap(bound);
        }
    }
}

pub(crate) fn stop_and_reap_child(child: &mut Child, term_wait: Duration, bound: Instant) -> bool {
    // Only Ok(None) still proves that this PID is our live child. In
    // particular, ECHILD must not fall through to a signal by number.
    fn exited(child: &mut Child, until: Instant) -> std::io::Result<bool> {
        while child.try_wait()?.is_none() {
            let Some(left) = until.checked_duration_since(Instant::now()) else {
                return Ok(false);
            };
            std::thread::sleep(left.min(CHILD_POLL_INTERVAL));
        }
        Ok(true)
    }
    match child.try_wait() {
        Ok(Some(_)) => return true,
        Err(_) => return false,
        Ok(None) => {}
    }
    if !term_wait.is_zero() {
        crate::ask_kubo_to_stop(child.id());
        match exited(child, (Instant::now() + term_wait).min(bound)) {
            Ok(true) => return true,
            Err(_) => return false,
            Ok(false) => {}
        }
    }
    // A concurrent exit can make kill fail; the poll still reaps it. Where the
    // confinement plan refuses the signal, the engine is let go instead.
    if child.kill().is_err() && matches!(child.try_wait(), Ok(None)) {
        crate::ask_kubo_to_stop(child.id());
    }
    exited(child, bound).unwrap_or(false)
}

pub(crate) fn remove_owned_coord(coord_path: &Path, is_public: bool, pid: u32) {
    let Ok(bytes) = fs::read(coord_path) else {
        return;
    };
    let ours = if is_public {
        serde_json::from_slice::<PublicCoord>(&bytes).is_ok_and(|coord| coord.pid == pid)
    } else {
        serde_json::from_slice::<CoordFile>(&bytes).is_ok_and(|coord| coord.kubo_pid == pid)
    };
    if ours && is_public {
        crate::public_store::drop_public_coord(coord_path);
    } else if ours {
        // Another provider can start a replacement as soon as our child exits.
        let Some(data) = coord_path.parent().and_then(Path::parent) else {
            return;
        };
        let Ok(lock) = crate::open_startup_lock(data) else {
            return;
        };
        if crate::try_flock_exclusive(&lock)
            && !crate::is_pid_alive(pid)
            && fs::read(coord_path).is_ok_and(|current| current == bytes)
        {
            let _ = fs::remove_file(coord_path);
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use rustix::fs::{flock, FlockOperation};
    use std::fs::File;
    use std::process::Command;

    #[test]
    fn unreaped_state_preserves_child_and_lock_while_reporting_error() {
        let dir = tempfile::tempdir().unwrap();
        let lock_path = dir.path().join("public.lock");
        let lock_file = File::options()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(&lock_path)
            .unwrap();
        flock(&lock_file, FlockOperation::NonBlockingLockExclusive).unwrap();

        let child = Command::new("sleep").arg("30").spawn().unwrap();
        let pid = child.id();
        let mut starting = StartingChild::new_public(child, dir.path(), 5001);
        starting.set_reap_deadline(Instant::now() + MIN_REAP_WAIT);

        // Simulate a reap-timeout transition via `into_unreaped`: runtime must
        // report `Error` and `!is_ready()` while retaining child + exclusive flock.
        let mut runtime = starting.into_unreaped(Some(StartupLock(lock_file)), "reap timed out");
        assert_eq!(runtime.wire_state(), KuboState::Error);
        assert!(!runtime.is_ready());
        assert!(runtime.is_unreaped());
        assert_eq!(runtime.child_pid(), Some(pid));

        let contender = File::options()
            .read(true)
            .write(true)
            .open(&lock_path)
            .unwrap();
        assert!(
            flock(&contender, FlockOperation::NonBlockingLockExclusive).is_err(),
            "startup flock must stay held while Unreaped child is still owned"
        );

        let coord_path = public_coord_path(dir.path());
        assert!(runtime.stop_and_transition_to_error(
            &coord_path,
            true,
            Instant::now() + Duration::from_secs(5),
            Some("stopped"),
        ));
        assert_eq!(runtime.wire_state(), KuboState::Error);
        assert!(runtime.child_pid().is_none());
        // At once, also while another test starts a program: the lock itself ends.
        assert!(
            flock(&contender, FlockOperation::NonBlockingLockExclusive).is_ok(),
            "startup flock must release once Unreaped child is reaped"
        );
    }
}
