//! Private providers can share one repo. A lock covers the operation, including
//! its response body. Linux also ends the engine when its owner exits, so a
//! borrower between reads needs a way to take over the prepared repo.

use super::*;
use startup_lock::StartupLock;

pub(super) use elastos_common::SHARED_READ_CUT_OFF as INTERRUPTED;

/// The person reads one sentence. Whoever helps them finds the cause in the log.
pub(super) fn cut_off(cause: impl std::fmt::Display) -> String {
    eprintln!("ipfs-provider: a read was cut off: {cause}");
    INTERRUPTED.into()
}

/// Check completion before the caller can commit a destination or return
/// bytes. With a close-delimited body, EOF alone cannot prove completion
/// after the engine that supplied it has gone.
struct CatBody<'a> {
    reader: Box<dyn Read>,
    remaining: Option<u64>,
    borrowed: Option<&'a CoordFile>,
}

impl Read for CatBody<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.reader.read(buf)?;
        if !buf.is_empty() && n == 0 {
            let short = match self.remaining {
                Some(left) => left != 0,
                None => self.borrowed.is_some_and(|coord| !coord.live()),
            };
            if short {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
        }
        if let Some(left) = &mut self.remaining {
            *left = left
                .checked_sub(n as u64)
                .ok_or(io::ErrorKind::InvalidData)?;
        }
        Ok(n)
    }
}

fn open_activity(data: &Path) -> io::Result<StartupLock> {
    let folder = data.join("ipfs-coord");
    if !folder.is_dir() {
        fs::create_dir_all(&folder)?;
    }
    Ok(StartupLock(
        fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(folder.join("activity.lock"))?,
    ))
}

fn activity(data: &Path, exclusive: bool, until: Instant) -> io::Result<StartupLock> {
    let lock = open_activity(data)?;
    loop {
        let result = if exclusive {
            lock.try_lock()
        } else {
            lock.try_lock_shared()
        };
        match result {
            Ok(()) => return Ok(lock),
            Err(fs::TryLockError::Error(error)) => return Err(error),
            Err(fs::TryLockError::WouldBlock) => pause(until)?,
        }
    }
}

fn pause(until: Instant) -> io::Result<()> {
    let left = until
        .checked_duration_since(Instant::now())
        .ok_or(io::ErrorKind::TimedOut)?;
    std::thread::sleep(left.min(kubo_runtime::CHILD_POLL_INTERVAL));
    Ok(())
}

pub(super) fn using(data: &Path, until: Instant) -> io::Result<StartupLock> {
    activity(data, false, until)
}

pub(super) fn stopping(data: &Path, until: Instant) -> io::Result<StartupLock> {
    activity(data, true, until)
}

fn handover(data: &Path) -> PathBuf {
    data.join("ipfs-coord/handover.json")
}

pub(super) fn started(data: &Path) {
    let _ = fs::remove_file(handover(data));
}

/// Under the startup lock. The two names can belong to different engines.
pub(super) fn remove_matching(data: &Path, seen: &CoordFile) {
    let current = coord_file_path(data);
    if read_coord_at(&current).as_ref() == Some(seen) {
        // A handover beside a current record predates that record.
        started(data);
        let _ = fs::remove_file(current);
    }
    let legacy = legacy_coord_file_path(data);
    if read_coord_at(&legacy).as_ref() == Some(seen) {
        let _ = fs::remove_file(legacy);
    }
}

/// Move only our own record out of circulation after reaping the child.
/// Neither an idle stop nor a crash leaves this invitation to take over.
pub(super) fn ended(data: &Path, pid: u32) {
    let Ok(lock) = open_startup_lock(data) else {
        return;
    };
    if !try_flock_exclusive(&lock) || is_pid_alive(pid) {
        return;
    }
    let path = coord_file_path(data);
    if let Some(coord) = read_coord_at(&path).filter(|coord| coord.kubo_pid == pid) {
        if coord.is_current() {
            let _ = fs::rename(&path, handover(data));
        } else {
            let _ = fs::remove_file(path);
        }
    }
}

impl IpfsProvider {
    pub(super) fn cat_body(&self, response: ureq::Response) -> impl Read + '_ {
        let remaining = response
            .header("Content-Length")
            .and_then(|n| n.parse().ok());
        let borrowed = match &self.runtime {
            KuboRuntime::Ready { borrowed, .. } => borrowed.as_deref(),
            _ => None,
        };
        CatBody {
            reader: response.into_reader(),
            remaining,
            borrowed,
        }
    }

    pub(super) fn shutdown_by(&mut self, bound: Instant) -> Response {
        if self.public.is_some() {
            return self.public_shutdown();
        }
        if let Some(pid) = self.runtime.child_pid() {
            let until = bound - kubo_runtime::MIN_REAP_WAIT;
            let Ok(_stop) = stopping(&self.data_dir, until) else {
                return Response::error("stop_pending", "Kubo is still in use");
            };
            if let Some(mut child) = self.runtime.take_child() {
                let term_wait = until
                    .saturating_duration_since(Instant::now())
                    .min(PUBLIC_TERM_WAIT);
                if !kubo_runtime::stop_and_reap_child(&mut child, term_wait, bound) {
                    self.runtime.restore_unreaped_child(child, None, None);
                    return Response::error("stop_pending", "Kubo was not reaped in time");
                }
                ended(&self.data_dir, pid);
            }
        }
        self.runtime = KuboRuntime::cold();
        Response::ok(serde_json::json!({"message": "ipfs-provider shutting down"}))
    }

    /// Stop once on shutdown, EOF or a broken pipe. Leave room inside the
    /// caller's five seconds for the final poll and process exit.
    pub(super) fn wire_shutdown(
        &mut self,
        activity: &Mutex<()>,
        reply: bool,
        out: &mut impl Write,
    ) {
        let start = Instant::now();
        let bound = start + KUBO_STOP_TIMEOUT - kubo_runtime::MIN_REAP_WAIT;
        let _idle = loop {
            if let Ok(guard) = activity.try_lock() {
                break guard;
            }
            // The idle watcher can be signalling our child. Keep its PID
            // reserved until the watcher lets go, even on the timeout path.
            if pause(bound).is_err() {
                self.keep_child();
                if reply {
                    let pending = Response::error("stop_pending", "Kubo is still in use");
                    let _ = write_response(out, &pending);
                }
                return;
            }
        };
        // An engine that already crashed is not an orderly handover.
        if self.runtime.child_pid().is_some() {
            self.settle_ended_engine();
        }
        let response = self.shutdown_by(start + PUBLIC_SHUTDOWN_BOUND);
        if reply {
            let _ = write_response(out, &response);
        }
        self.finish_shutdown(bound);
    }

    fn keep_child(&mut self) {
        if let Some(child) = self.runtime.take_child() {
            eprintln!("ipfs-provider: unconfirmed Kubo exit, pid {}", child.id());
            self.runtime.restore_unreaped_child(child, None, None);
        }
    }

    /// Give short reads the rest of their time. A longer read gets a retry
    /// message on its own pipe. Only a confirmed exit permits a handover.
    pub(super) fn finish_shutdown(&mut self, bound: Instant) {
        let Some(child) = self.runtime.child_mut() else {
            return;
        };
        let _stop = if self.public.is_none() {
            stopping(&self.data_dir, bound - kubo_runtime::MIN_REAP_WAIT).ok()
        } else {
            None
        };
        let pid = child.id();
        let reaped = match child.try_wait() {
            Ok(Some(_)) => true,
            Ok(None) => kubo_runtime::stop_and_reap_child(child, Duration::ZERO, bound),
            #[cfg(unix)]
            Err(error) if error.raw_os_error() == Some(libc::ECHILD) => {
                // Someone already waited for it. The PID could be reused.
                if self.public.is_some() {
                    self.public_running();
                } else {
                    self.runtime = KuboRuntime::cold();
                }
                return;
            }
            Err(_) => false,
        };
        if !reaped {
            self.keep_child();
        } else if self.public.is_some() {
            self.public_running();
        } else {
            ended(&self.data_dir, pid);
            self.runtime = KuboRuntime::cold();
        }
    }

    /// Called under the shared activity lock. Only a ready borrower of this
    /// exact daemon may replace it, and only within the original read budget.
    pub(super) fn bounded_backend(&mut self, deadline: Instant) -> Result<(), String> {
        if let Some(coord) = read_coord_file(&self.data_dir) {
            return self.use_current(&coord, deadline);
        }
        let KuboRuntime::Ready {
            child: None,
            borrowed: Some(seen),
            ..
        } = &self.runtime
        else {
            return Err("no borrowed engine".into());
        };
        let lock = open_startup_lock(&self.data_dir)?;
        while !try_flock_exclusive(&lock) {
            pause(deadline).map_err(|e| e.to_string())?;
        }
        // Another provider may already have taken over.
        if let Some(coord) = read_coord_file(&self.data_dir) {
            return self.use_current(&coord, deadline);
        }
        let bytes = fs::read(handover(&self.data_dir)).map_err(|e| e.to_string())?;
        let mut retired: CoordFile = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
        // Reads by other providers change only this timestamp.
        retired.last_used = seen.last_used;
        if retired != **seen
            || !retired.is_current()
            || !repo_lock_is_free(&self.repo_dir)
            || !missing_setup_files(&self.repo_dir).is_empty()
            || repo_peer(&self.repo_dir).is_none()
        {
            return Err("the borrowed repo is not ready for handover".into());
        }
        // Startup itself verifies the peer of the new API.
        self.start_kubo(Some(deadline))
    }

    fn use_current(&mut self, coord: &CoordFile, deadline: Instant) -> Result<(), String> {
        if !coord.can_borrow(
            &self.repo_dir,
            deadline.saturating_duration_since(Instant::now()),
        ) {
            return Err("bounded read backend is not ready".into());
        }
        self.runtime.follow(coord);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_end_of_a_body_without_a_length_counts_only_while_its_engine_lives() {
        let engine = |birth: Option<&str>| -> CoordFile {
            serde_json::from_value(serde_json::json!({
                "kubo_pid": std::process::id(), "kubo_birth": birth,
                "api_port": 1, "gateway_port": 1, "started_at": 1, "last_used": 1,
            }))
            .unwrap()
        };
        let read = |borrowed: Option<&CoordFile>| {
            let mut read = Vec::new();
            let mut body = CatBody {
                reader: Box::new(&b"89"[..]),
                remaining: None,
                borrowed,
            };
            body.read_to_end(&mut read).map(|_| read)
        };
        // Our own engine, and one of another helper that still lives.
        assert_eq!(read(None).unwrap(), b"89");
        assert_eq!(read(Some(&engine(None))).unwrap(), b"89");
        // The number of that engine belongs to another program by now.
        let ended = read(Some(&engine(Some("another program")))).unwrap_err();
        assert_eq!(ended.kind(), io::ErrorKind::UnexpectedEof);
    }
}
