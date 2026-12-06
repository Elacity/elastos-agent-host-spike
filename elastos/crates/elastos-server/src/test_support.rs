//! Helpers shared by the library and binary test targets.

use std::io::Write as _;
use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;
use std::process::{Command, Stdio};

/// Pin the bytes of an isolated executable fixture for provider start tests.
pub(crate) fn fixture_executable(path: &Path) -> elastos_runtime::provider::CheckedExecutable {
    use sha2::Digest as _;
    let bytes = std::fs::read(path).unwrap_or_default();
    let pin = format!("sha256:{}", hex::encode(sha2::Sha256::digest(bytes)));
    elastos_runtime::provider::CheckedExecutable::pinned(path, &pin)
        .unwrap()
        .with_home_data_dir(path.parent().expect("fixture executable has a parent"))
}

/// Writes a fixture that a test later executes, from a child process, then
/// sets `mode`. A writer fd held by the test process is copied into any child
/// that another test thread forks meanwhile; until that child execs, exec of
/// the fixture fails with ETXTBSY. Here only the short-lived `cat` holds it.
pub(crate) fn write_from_child(path: &Path, contents: impl AsRef<[u8]>, mode: u32) {
    let mut writer = Command::new("/bin/sh")
        .args(["-c", "cat > \"$1\"", "sh"])
        .arg(path)
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    writer
        .stdin
        .take()
        .unwrap()
        .write_all(contents.as_ref())
        .unwrap();
    assert!(writer.wait().unwrap().success());
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
}

/// Guard the production spawn even when its target-specific branch cannot run here.
pub(crate) fn assert_prepared_spawn(source: &str, function: &str) {
    let signature = format!("fn {function}(");
    let body = source
        .split_once(&signature)
        .expect("production function")
        .1;
    let body = body.split_once("\n}").expect("function end").0;
    assert!(
        body.contains("Command::new(prepared.exec_path())"),
        "{function} must start the prepared executable"
    );
    assert!(
        body.contains("prepared.configure_command(&mut command)"),
        "{function} must retain the script descriptor on Linux"
    );
}

/// One admission shared by all fixtures on a current-thread test executor.
/// Enter on the test's root executor; spawned work receives a cloned permit.
/// Synchronous tests enter before starting worker runtimes. Multi-thread runtime
/// entry is rejected because thread-local deduplication requires a stable thread.
/// Give asynchronous cleanup resources to `keep_until_released`.
#[derive(Clone)]
#[must_use = "keep the admission alive until the test's resources have settled"]
pub(crate) struct HeavyTestPermit(std::sync::Arc<PermitSlot>);

struct PermitSlot {
    permit: Option<tokio::sync::OwnedSemaphorePermit>,
    cleanup: std::sync::Mutex<Vec<TestCleanup>>,
    keep_alive: std::sync::Mutex<Vec<Box<dyn std::any::Any + Send>>>,
    cleanup_failures: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    gate: std::sync::Arc<tokio::sync::Semaphore>,
    state: std::sync::Arc<CleanupState>,
}

// Cleanup owns its resource handles and runs on an independent executor. The
// test executor can finish (or unwind) while admission still covers reaping.
type TestCleanup = std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>>;

impl HeavyTestPermit {
    pub(crate) fn cleanup_failure_counter(&self) -> std::sync::Arc<std::sync::atomic::AtomicUsize> {
        self.0.cleanup_failures.clone()
    }

    /// Retain fixture storage until every cleanup task has drained, including
    /// panicking siblings and cleanup registered by re-entrant guards.
    pub(crate) fn keep_until_released(&self, resource: impl Send + 'static) {
        self.0
            .keep_alive
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .push(Box::new(resource));
    }

    pub(crate) fn on_release(
        &self,
        cleanup: impl std::future::Future<Output = ()> + Send + 'static,
    ) {
        self.0
            .cleanup
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .push(Box::pin(cleanup));
    }
}

/// Provider pipes and reaping share an executor that outlives each test.
fn provider_io_runtime() -> &'static tokio::runtime::Runtime {
    static RUNTIME: std::sync::OnceLock<tokio::runtime::Runtime> = std::sync::OnceLock::new();
    RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .expect("test I/O runtime")
    })
}

/// Poll setup under the persistent runtime's context so I/O and spawned tasks
/// belong to it, even when setup borrows a fixture on a short-lived executor.
pub(crate) async fn on_provider_runtime<F: std::future::Future>(future: F) -> F::Output {
    let mut future = std::pin::pin!(future);
    std::future::poll_fn(|cx| {
        let _context = provider_io_runtime().enter();
        future.as_mut().poll(cx)
    })
    .await
}

/// Spawn cleanup without suspending the caller before it registers admission coverage.
pub(crate) fn spawn_on_provider_runtime<F>(future: F) -> tokio::task::JoinHandle<F::Output>
where
    F: std::future::Future + Send + 'static,
    F::Output: Send + 'static,
{
    provider_io_runtime().spawn(future)
}

impl Drop for PermitSlot {
    fn drop(&mut self) {
        let cleanup = std::mem::take(
            self.cleanup
                .get_mut()
                .unwrap_or_else(|error| error.into_inner()),
        );
        let keep_alive = std::mem::take(
            self.keep_alive
                .get_mut()
                .unwrap_or_else(|error| error.into_inner()),
        );
        if cleanup.is_empty() {
            drop(keep_alive);
            return;
        }
        let permit = self.permit.take();
        let failures = self.cleanup_failures.clone();
        let completion = self.state.begin();
        provider_io_runtime().spawn(finish_cleanups(
            cleanup, keep_alive, permit, failures, completion,
        ));
    }
}

async fn finish_cleanups(
    cleanup: Vec<TestCleanup>,
    keep_alive: Vec<Box<dyn std::any::Any + Send>>,
    permit: Option<tokio::sync::OwnedSemaphorePermit>,
    failures: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    completion: CleanupCompletion,
) {
    let mut tasks = tokio::task::JoinSet::new();
    for cleanup in cleanup {
        tasks.spawn(cleanup);
    }
    let mut errors = Vec::new();
    while let Some(result) = tasks.join_next().await {
        if let Err(error) = result {
            failures.fetch_add(1, std::sync::atomic::Ordering::Release);
            completion.0.record(&error.to_string());
            errors.push(error);
        }
    }
    drop(keep_alive);
    drop(permit);
    assert!(
        errors.is_empty(),
        "heavy test cleanup failed: {}",
        errors
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n")
    );
}

const HEAVY_TEST_PERMITS: usize = 2;

#[derive(Default)]
struct CleanupReport {
    pending: usize,
    errors: Vec<String>,
    overflow: usize,
}

#[derive(Default)]
struct CleanupState {
    report: std::sync::Mutex<CleanupReport>,
    settled: std::sync::Condvar,
}

struct CleanupCompletion(std::sync::Arc<CleanupState>);

impl Drop for CleanupCompletion {
    fn drop(&mut self) {
        let mut report = self.0.report.lock().unwrap_or_else(|e| e.into_inner());
        report.pending -= 1;
        self.0.settled.notify_all();
    }
}

impl CleanupState {
    fn begin(self: &std::sync::Arc<Self>) -> CleanupCompletion {
        self.report
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pending += 1;
        CleanupCompletion(self.clone())
    }

    fn record(&self, message: &str) {
        let mut report = self.report.lock().unwrap_or_else(|e| e.into_inner());
        if report.errors.len() < 64 {
            report.errors.push(message.chars().take(2048).collect());
        } else {
            report.overflow = report.overflow.saturating_add(1);
        }
    }

    fn failures(&self, drain: bool) -> Vec<String> {
        let mut report = self.report.lock().unwrap_or_else(|e| e.into_inner());
        let mut errors = if drain {
            std::mem::take(&mut report.errors)
        } else {
            report.errors.clone()
        };
        if report.overflow > 0 {
            errors.push(format!("{} further cleanup failures", report.overflow));
        }
        if drain {
            report.overflow = 0;
        }
        errors
    }

    // Wait on the caller thread while the independent executor drains cleanup.
    // A deadline also bounds shutdown when a cleanup never returns.
    fn wait(&self) -> bool {
        let report = self.report.lock().unwrap_or_else(|e| e.into_inner());
        let (report, _) = self
            .settled
            .wait_timeout_while(report, std::time::Duration::from_secs(15), |report| {
                report.pending != 0
            })
            .unwrap_or_else(|e| e.into_inner());
        report.pending == 0
    }
}

pub(crate) struct HeavyTestGate(
    std::sync::Arc<tokio::sync::Semaphore>,
    usize,
    std::sync::Arc<CleanupState>,
);

thread_local! {
    static HELD_TEST_LOCKS: std::sync::Arc<std::sync::atomic::AtomicUsize> =
        std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    // Weak ownership lets the last guard release admission, including on unwind
    // or when the guard is dropped on another thread.
    static CURRENT_HEAVY_TEST: std::cell::RefCell<std::sync::Weak<PermitSlot>> =
        const { std::cell::RefCell::new(std::sync::Weak::new()) };
}

/// Tracks a lower test lock on its originating executor, even across thread drops.
pub(crate) struct HeldTestLockGuard(std::sync::Arc<std::sync::atomic::AtomicUsize>);

impl Drop for HeldTestLockGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}

pub(crate) fn record_held_test_lock() -> HeldTestLockGuard {
    HELD_TEST_LOCKS.with(|held| {
        held.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        HeldTestLockGuard(held.clone())
    })
}

impl HeavyTestGate {
    fn new(permits: usize) -> Self {
        Self(
            std::sync::Arc::new(tokio::sync::Semaphore::new(permits)),
            permits,
            std::sync::Arc::new(CleanupState::default()),
        )
    }

    pub(crate) fn isolated(permits: usize) -> Self {
        Self::new(permits)
    }

    pub(crate) fn take_cleanup_failures(&self) -> Vec<String> {
        assert!(self.2.wait(), "heavy test cleanup timed out");
        self.2.failures(true)
    }

    fn capacity(&self) -> usize {
        self.1
    }

    fn current(&self) -> Option<HeavyTestPermit> {
        CURRENT_HEAVY_TEST.with(|current| {
            current.borrow().upgrade().and_then(|slot| {
                std::sync::Arc::ptr_eq(&slot.gate, &self.0).then_some(HeavyTestPermit(slot))
            })
        })
    }

    pub(crate) async fn enter(&self) -> HeavyTestPermit {
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            assert_eq!(
                handle.runtime_flavor(),
                tokio::runtime::RuntimeFlavor::CurrentThread,
                "heavy-test admission requires a current-thread runtime; pass a cloned permit to spawned work"
            );
        }
        if let Some(current) = self.current() {
            return current;
        }
        assert_eq!(
            HELD_TEST_LOCKS.with(|held| held.load(std::sync::atomic::Ordering::SeqCst)),
            0,
            "heavy-test permit must be acquired before any lower test lock"
        );
        let permit = self.0.clone().acquire_owned().await.unwrap();
        let errors = self.2.failures(false);
        assert!(
            errors.is_empty(),
            "heavy test cleanup failed: {}",
            errors.join("\n")
        );
        // Another fixture on this test's executor may have entered while this
        // future waited. Its admission also covers this fixture.
        if let Some(current) = self.current() {
            return current;
        }
        let slot = std::sync::Arc::new(PermitSlot {
            permit: Some(permit),
            cleanup: std::sync::Mutex::new(Vec::new()),
            keep_alive: std::sync::Mutex::new(Vec::new()),
            cleanup_failures: std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            gate: self.0.clone(),
            state: self.2.clone(),
        });
        CURRENT_HEAVY_TEST.with(|current| *current.borrow_mut() = std::sync::Arc::downgrade(&slot));
        HeavyTestPermit(slot)
    }

    fn enter_blocking(&self) -> HeavyTestPermit {
        futures_lite::future::block_on(self.enter())
    }
}

static GLOBAL_GATE: std::sync::OnceLock<HeavyTestGate> = std::sync::OnceLock::new();

extern "C" fn drain_global_heavy_test_gate_on_exit() {
    // Keep every Rust panic inside the FFI boundary, including output failures.
    let result = std::panic::catch_unwind(|| {
        let Some(gate) = GLOBAL_GATE.get() else {
            return true;
        };
        let settled = gate.2.wait();
        let errors = gate.2.failures(false);
        if !settled || !errors.is_empty() {
            let _ = writeln!(
                std::io::stderr(),
                "heavy test cleanup failed (settled={settled}): {}",
                errors.join("\n")
            );
            let _ = std::io::stderr().flush();
            return false;
        }
        true
    });
    if !matches!(result, Ok(true)) {
        // End the process directly; exit handlers cannot recursively call exit.
        unsafe { libc::_exit(101) };
    }
}

fn heavy_test_gate() -> &'static HeavyTestGate {
    GLOBAL_GATE.get_or_init(|| {
        assert_eq!(
            unsafe { libc::atexit(drain_global_heavy_test_gate_on_exit) },
            0
        );
        HeavyTestGate::new(HEAVY_TEST_PERMITS)
    })
}

pub(crate) async fn enter_heavy_test() -> HeavyTestPermit {
    let gate = heavy_test_gate();
    debug_assert_eq!(gate.capacity(), HEAVY_TEST_PERMITS);
    gate.enter().await
}

pub(crate) fn enter_heavy_test_blocking() -> HeavyTestPermit {
    heavy_test_gate().enter_blocking()
}

#[cfg(test)]
mod heavy_gate_tests {
    use super::*;
    use std::sync::{mpsc, Arc, Barrier};

    #[test]
    #[should_panic(expected = "heavy-test admission requires a current-thread runtime")]
    fn heavy_admission_rejects_multi_thread_runtime() {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let gate = HeavyTestGate::new(1);
        runtime.block_on(async {
            let _permit = gate.enter().await;
        });
    }

    #[test]
    #[should_panic(expected = "heavy-test permit must be acquired before any lower test lock")]
    fn heavy_admission_rejects_lower_lock_first() {
        let gate = HeavyTestGate::new(1);
        let _lock = record_held_test_lock();
        let _heavy = gate.enter_blocking();
    }

    #[test]
    fn lower_lock_allows_reentry_and_resets_after_unwind_and_thread_drop() {
        let gate = HeavyTestGate::new(1);
        let heavy = gate.enter_blocking();
        let counter = HELD_TEST_LOCKS.with(Clone::clone);
        {
            let _lock = record_held_test_lock();
            let nested = gate.enter_blocking();
            assert!(Arc::ptr_eq(&heavy.0, &nested.0));
            assert_eq!(counter.load(std::sync::atomic::Ordering::SeqCst), 1);
            assert_eq!(gate.0.available_permits(), 0);
        }
        assert_eq!(counter.load(std::sync::atomic::Ordering::SeqCst), 0);
        assert!(std::panic::catch_unwind(|| {
            let _lock = record_held_test_lock();
            panic!("unwind a lower test lock");
        })
        .is_err());
        assert_eq!(counter.load(std::sync::atomic::Ordering::SeqCst), 0);
        let lock = record_held_test_lock();
        std::thread::spawn(move || drop(lock)).join().unwrap();
        assert_eq!(counter.load(std::sync::atomic::Ordering::SeqCst), 0);
        drop(heavy);
        assert_eq!(gate.0.available_permits(), 1);
    }

    #[test]
    fn fixture_storage_outlives_shutdown_and_panicking_siblings() {
        // The isolated gate tests ordering; global admission covers its real child.
        let _heavy = enter_heavy_test_blocking();
        struct ReleaseOrderProbe {
            gate: Arc<tokio::sync::Semaphore>,
            temp: Option<Arc<tempfile::TempDir>>,
            done: mpsc::Sender<bool>,
        }
        impl Drop for ReleaseOrderProbe {
            fn drop(&mut self) {
                let root = self.temp.as_ref().unwrap().path().to_path_buf();
                let held = self.gate.available_permits() == 0 && root.exists();
                drop(self.temp.take());
                let _ = self.done.send(held && !root.exists());
            }
        }
        for (unwind, sibling_panic) in [(false, false), (true, false), (true, true)] {
            let gate = HeavyTestGate::new(1);
            let permit = gate.enter_blocking();
            let nested = gate.enter_blocking();
            let failures = permit.cleanup_failure_counter();
            let temp = Arc::new(tempfile::tempdir().unwrap());
            let root = temp.path().to_path_buf();
            let binary = root.join("provider");
            let log = root.join("requests");
            write_from_child(&binary, format!(
                "#!/bin/sh\nset -eu\nwhile IFS= read -r line; do\nprintf '%s\\n' \"$line\" >> '{}'\nprintf '%s\\n' '{{\"status\":\"ok\"}}'\ncase \"$line\" in *'\"op\":\"shutdown\"'*) exit 0 ;; esac\ndone\n",
                log.display()), 0o700);
            let bridge = provider_io_runtime().block_on(async {
                elastos_runtime::provider::ProviderBridge::spawn(
                    &fixture_executable(&binary),
                    Default::default(),
                )
                .await
                .unwrap()
            });
            let (ordered, observed_order) = mpsc::channel();
            permit.keep_until_released(ReleaseOrderProbe {
                gate: gate.0.clone(),
                temp: Some(temp.clone()),
                done: ordered,
            });
            let (release, wait) = tokio::sync::oneshot::channel();
            permit.on_release(async move {
                wait.await.unwrap();
                bridge.shutdown().await.unwrap();
                let requests = std::fs::read_to_string(log).unwrap();
                assert!(requests.contains(r#""op":"shutdown""#), "{requests}");
            });
            if sibling_panic {
                nested.on_release(async { panic!("planted sibling cleanup panic") });
            }
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
                drop(temp);
                drop(nested);
                let _permit = permit;
                if unwind {
                    panic!("planted fixture panic");
                }
            }));
            assert_eq!(result.is_err(), unwind);
            assert!(
                root.exists(),
                "storage survives pending cleanup on exit and panic"
            );
            assert_eq!(gate.0.available_permits(), 0);
            release.send(()).unwrap();
            // No admission waiter exists yet, so an early release cannot be
            // hidden by another caller immediately acquiring the semaphore.
            assert!(observed_order
                .recv_timeout(std::time::Duration::from_secs(5))
                .unwrap());
            assert_eq!(
                gate.take_cleanup_failures().len(),
                usize::from(sibling_panic)
            );
            let next = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(async {
                    tokio::time::timeout(std::time::Duration::from_secs(5), gate.enter())
                        .await
                        .unwrap()
                });
            assert!(
                !root.exists(),
                "storage is removed before the next admission"
            );
            assert_eq!(
                failures.load(std::sync::atomic::Ordering::Acquire),
                usize::from(sibling_panic)
            );
            drop(next);
        }
    }

    #[test]
    fn cleanup_reports_all_failures_after_storage_and_admission_release() {
        struct ReleaseProbe {
            released_before_panic: Arc<std::sync::atomic::AtomicBool>,
            gate: Arc<tokio::sync::Semaphore>,
            root: std::path::PathBuf,
        }
        impl Drop for ReleaseProbe {
            fn drop(&mut self) {
                self.released_before_panic.store(
                    !std::thread::panicking()
                        && self.gate.available_permits() == 0
                        && !self.root.exists(),
                    std::sync::atomic::Ordering::Release,
                );
            }
        }
        let gate = HeavyTestGate::new(1);
        let permit = gate.0.clone().try_acquire_owned().unwrap();
        let failures = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().to_path_buf();
        let released_before_panic = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let probe = ReleaseProbe {
            released_before_panic: released_before_panic.clone(),
            gate: gate.0.clone(),
            root: root.clone(),
        };
        let cleanup: Vec<TestCleanup> = vec![
            Box::pin(async { panic!("first cleanup refusal") }),
            Box::pin(async { panic!("second cleanup refusal") }),
        ];
        let result = provider_io_runtime().block_on(async {
            spawn_on_provider_runtime(finish_cleanups(
                cleanup,
                vec![Box::new(temp), Box::new(probe)],
                Some(permit),
                failures.clone(),
                gate.2.begin(),
            ))
            .await
        });
        assert!(released_before_panic.load(std::sync::atomic::Ordering::Acquire));
        let panic = result.unwrap_err().into_panic();
        let message = panic.downcast_ref::<String>().unwrap();
        assert!(message.contains("first cleanup refusal"), "{message}");
        assert!(message.contains("second cleanup refusal"), "{message}");
        assert_eq!(failures.load(std::sync::atomic::Ordering::Acquire), 2);
        assert!(
            !root.exists(),
            "storage is released before reporting failure"
        );
        assert_eq!(gate.0.available_permits(), 1);
    }

    #[test]
    fn cleanup_failure_storage_is_bounded() {
        let state = CleanupState::default();
        for _ in 0..70 {
            state.record(&"x".repeat(4096));
        }
        let failures = state.failures(false);
        assert_eq!(failures.len(), 65);
        assert!(failures[..64].iter().all(|message| message.len() == 2048));
        assert_eq!(failures[64], "6 further cleanup failures");
        assert_eq!(state.failures(true), failures);
        assert!(state.failures(false).is_empty());
    }

    #[test]
    fn next_admission_reports_cleanup_failure() {
        let gate = HeavyTestGate::isolated(1);
        let permit = gate.enter_blocking();
        permit.on_release(async { panic!("next admission cleanup refusal") });
        drop(permit);
        let panic =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| gate.enter_blocking()))
                .err()
                .expect("next admission must report the failed cleanup");
        let message = panic.downcast_ref::<String>().unwrap();
        assert!(
            message.contains("next admission cleanup refusal"),
            "{message}"
        );
        assert_eq!(gate.take_cleanup_failures().len(), 1);
        let _next = gate.enter_blocking();
    }

    #[test]
    fn final_cleanup_drains_before_process_exit() {
        const CHILD: &str = "ELASTOS_TEST_FINAL_CLEANUP_MARKER";
        if let Some(marker) = std::env::var_os(CHILD) {
            let permit = enter_heavy_test_blocking();
            permit.on_release(async move {
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                std::fs::write(marker, "settled").unwrap();
            });
            drop(permit);
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let marker = temp.path().join("settled");
        let output = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "test_support::heavy_gate_tests::final_cleanup_drains_before_process_exit",
                "--nocapture",
            ])
            .env(CHILD, &marker)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(std::fs::read_to_string(marker).unwrap(), "settled");
    }

    #[test]
    fn final_cleanup_failure_fails_process() {
        const CHILD: &str = "ELASTOS_TEST_FINAL_CLEANUP_FAILURE";
        if std::env::var_os(CHILD).is_some() {
            let permit = enter_heavy_test_blocking();
            permit.on_release(async { panic!("lone cleanup refusal") });
            drop(permit);
            return;
        }
        let output = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "test_support::heavy_gate_tests::final_cleanup_failure_fails_process",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .output()
            .unwrap();
        assert!(
            !output.status.success(),
            "failed final cleanup must fail the process"
        );
        assert_eq!(output.status.code(), Some(101));
        assert!(String::from_utf8_lossy(&output.stderr).contains("lone cleanup refusal"));
    }

    #[test]
    fn global_gate_capacity_is_two() {
        assert_eq!(heavy_test_gate().capacity(), 2);
    }

    #[test]
    fn panicking_cleanup_keeps_sibling_and_admission_alive() {
        let gate = HeavyTestGate::new(1);
        let permit = gate.enter_blocking();
        let failures = permit.cleanup_failure_counter();
        let observed_failures = failures.clone();
        let (panicking, panicked) = mpsc::channel();
        let (release, wait) = tokio::sync::oneshot::channel();
        let (done, completed) = mpsc::channel();
        permit.on_release(async move {
            panic!("deliberate cleanup panic");
        });
        permit.on_release(async move {
            while observed_failures.load(std::sync::atomic::Ordering::Acquire) == 0 {
                tokio::time::sleep(std::time::Duration::from_millis(1)).await;
            }
            panicking.send(()).unwrap();
            wait.await.unwrap();
            done.send(()).unwrap();
        });
        drop(permit);
        panicked
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap();
        assert_eq!(failures.load(std::sync::atomic::Ordering::Acquire), 1);
        assert_eq!(gate.0.available_permits(), 0);
        release.send(()).unwrap();
        completed
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap();
        assert_eq!(gate.take_cleanup_failures().len(), 1);
        let _next = gate.enter_blocking();
        assert_eq!(gate.0.available_permits(), 0);
    }

    #[test]
    fn poisoned_cleanup_list_still_registers_and_reaps() {
        let gate = HeavyTestGate::new(1);
        let permit = gate.enter_blocking();
        assert!(std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _list = permit.0.cleanup.lock().unwrap();
            panic!("poison the cleanup list");
        }))
        .is_err());
        let (done, completed) = mpsc::channel();
        permit.on_release(async move {
            done.send(()).unwrap();
        });
        drop(permit);
        completed
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap();
        let _next = gate.enter_blocking();
    }

    #[test]
    fn stopped_provider_is_reaped_after_its_test_executor_exits() {
        use elastos_runtime::provider::bridge::{ProviderBridge, ProviderConfig};
        let _heavy = enter_heavy_test_blocking();
        let gate = HeavyTestGate::new(1);
        let temp = tempfile::tempdir().unwrap();
        let binary = temp.path().join("pipe-provider");
        let pid_path = temp.path().join("pid");
        write_from_child(&binary, format!(
            "#!/bin/sh\necho $$ > '{}'\nwhile IFS= read -r line; do\n echo '{{\"status\":\"ok\"}}'\n case \"$line\" in *shutdown*) exit 0;; esac\ndone\n", pid_path.display()), 0o700);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (done, completed) = mpsc::channel();
        runtime.block_on(async {
            let permit = gate.enter().await;
            let bridge = on_provider_runtime(ProviderBridge::spawn(
                &fixture_executable(&binary),
                ProviderConfig::default(),
            ))
            .await
            .unwrap();
            let pid: i32 = std::fs::read_to_string(&pid_path)
                .unwrap()
                .trim()
                .parse()
                .unwrap();
            assert_eq!(unsafe { libc::kill(pid, libc::SIGSTOP) }, 0);
            permit.on_release(async move {
                let result = bridge.shutdown().await;
                done.send(result).unwrap();
            });
        });
        drop(runtime);
        // The one I/O worker must remain able to service timers while shutdown
        // waits on the stopped child's pipe. A separate thread always resumes
        // the fixture, including when a regression starves that worker.
        let (beat, heartbeat) = mpsc::channel();
        provider_io_runtime().spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            beat.send(()).unwrap();
        });
        let responsive = heartbeat.recv_timeout(std::time::Duration::from_secs(2));
        let pid: i32 = std::fs::read_to_string(&pid_path)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        assert_eq!(gate.0.available_permits(), 0);
        assert_eq!(unsafe { libc::kill(pid, libc::SIGCONT) }, 0);
        let result = completed
            .recv_timeout(std::time::Duration::from_secs(10))
            .unwrap();
        let _next = gate.enter_blocking();
        assert!(
            responsive.is_ok(),
            "provider I/O worker spun instead of yielding"
        );
        result.unwrap();
        assert_eq!(unsafe { libc::kill(pid, 0) }, -1, "provider was reaped");
        assert_eq!(
            std::io::Error::last_os_error().raw_os_error(),
            Some(libc::ESRCH)
        );
    }

    #[test]
    fn two_holders_block_a_third_until_one_releases() {
        let gate = Arc::new(HeavyTestGate::new(2));
        let ready = Arc::new(Barrier::new(3));
        std::thread::scope(|scope| {
            let (release, released) = mpsc::channel();
            let (held, holders) = mpsc::channel();
            let gate1 = gate.clone();
            let ready1 = ready.clone();
            scope.spawn(move || {
                let _permit = gate1.enter_blocking();
                ready1.wait();
                released.recv().unwrap();
            });
            let gate2 = gate.clone();
            let ready2 = ready.clone();
            scope.spawn(move || {
                let _permit = futures_lite::future::block_on(gate2.enter());
                ready2.wait();
                holders.recv().unwrap();
            });
            ready.wait();
            assert_eq!(gate.0.available_permits(), 0);
            // Poll the actual third acquisition while both holders are alive.
            // A pending future proves refusal without a timing-based assertion.
            let third = gate.enter();
            futures_lite::pin!(third);
            assert!(
                futures_lite::future::block_on(futures_lite::future::poll_once(&mut third))
                    .is_none()
            );
            release.send(()).unwrap();
            let _third = futures_lite::future::block_on(third);
            assert_eq!(gate.0.available_permits(), 0);
            held.send(()).unwrap();
        });
        assert_eq!(gate.0.available_permits(), 2);
    }

    #[test]
    fn nested_async_and_sync_entries_share_one_admission_until_last_drop() {
        let gate = HeavyTestGate::new(2);
        let first = gate.enter_blocking();
        let nested = futures_lite::future::block_on(gate.enter());
        assert!(Arc::ptr_eq(&first.0, &nested.0));
        assert_eq!(gate.0.available_permits(), 1);
        drop(first);
        assert_eq!(gate.0.available_permits(), 1);
        // A Send + Sync guard can finish on a different thread.
        fn assert_send_sync<T: Send + Sync>(_: &T) {}
        assert_send_sync(&nested);
        std::thread::spawn(move || drop(nested)).join().unwrap();
        assert_eq!(gate.0.available_permits(), 2);
        let _next = gate.enter_blocking();
        assert_eq!(gate.0.available_permits(), 1);
    }

    #[test]
    fn unwind_releases_admission() {
        let gate = HeavyTestGate::new(2);
        // The gate is only read after the unwind to count permits, so a
        // half-updated state cannot be observed.
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _permit = gate.enter_blocking();
            panic!("fixture failed");
        }));
        assert!(result.is_err());
        assert_eq!(gate.0.available_permits(), 2);
    }

    #[test]
    fn admission_covers_cleanup_after_the_last_guard_drops() {
        let gate = HeavyTestGate::new(2);
        let permit = gate.enter_blocking();
        let (release, wait) = tokio::sync::oneshot::channel();
        let (done, completed) = mpsc::channel();
        permit.on_release(async move {
            wait.await.unwrap();
            done.send(()).unwrap();
        });
        drop(permit);
        assert_eq!(gate.0.available_permits(), 1);
        release.send(()).unwrap();
        completed
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap();
        // Acquiring both slots also waits for cleanup's executor to release
        // its admission after the completion notification.
        let both = futures_lite::future::block_on(gate.0.clone().acquire_many_owned(2)).unwrap();
        drop(both);
        assert_eq!(gate.0.available_permits(), 2);
    }

    #[test]
    fn spawned_cleanup_keeps_admission_after_waiter_and_executor_drop() {
        let gate = HeavyTestGate::new(1);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (release, wait) = tokio::sync::oneshot::channel();
        let (done, completed) = tokio::sync::oneshot::channel();
        runtime.block_on(async {
            let permit = gate.enter().await;
            let task = spawn_on_provider_runtime(async move {
                wait.await.unwrap();
                // The waiter (and its receiver) is dropped below, so the send may find no receiver.
                let _ = done.send(());
            });
            permit.on_release(async move {
                task.await.unwrap();
            });
            let mut waiter = Box::pin(async move {
                let _permit = permit;
                completed.await.unwrap();
            });
            assert!(futures_lite::future::poll_once(&mut waiter).await.is_none());
            drop(waiter);
        });
        drop(runtime);
        assert_eq!(gate.0.available_permits(), 0);
        release.send(()).unwrap();
        let next = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                tokio::time::timeout(std::time::Duration::from_secs(5), gate.enter())
                    .await
                    .unwrap()
            });
        drop(next);
        assert_eq!(gate.0.available_permits(), 1);
    }

    #[test]
    fn global_async_and_blocking_paths_share_admission() {
        let first = futures_lite::future::block_on(enter_heavy_test());
        let nested = enter_heavy_test_blocking();
        assert!(Arc::ptr_eq(&first.0, &nested.0));
    }
}
