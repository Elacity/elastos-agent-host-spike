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
/// Keep this guard after the resources it protects in a fixture's field order.
#[derive(Clone)]
#[must_use = "keep the admission alive until the test's resources have settled"]
pub(crate) struct HeavyTestPermit(std::sync::Arc<PermitSlot>);

struct PermitSlot {
    permit: Option<tokio::sync::OwnedSemaphorePermit>,
    cleanup: std::sync::Mutex<Vec<TestCleanup>>,
    gate: std::sync::Arc<tokio::sync::Semaphore>,
}

// Cleanup owns its resource handles and runs on an independent executor. The
// test executor can finish (or unwind) while admission still covers reaping.
type TestCleanup = std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>>;

impl HeavyTestPermit {
    pub(crate) fn on_release(
        &self,
        cleanup: impl std::future::Future<Output = ()> + Send + 'static,
    ) {
        self.0.cleanup.lock().unwrap().push(Box::pin(cleanup));
    }
}

impl Drop for PermitSlot {
    fn drop(&mut self) {
        let cleanup = std::mem::take(self.cleanup.get_mut().unwrap());
        if cleanup.is_empty() {
            return;
        }
        let permit = self.permit.take();
        std::thread::spawn(move || {
            let _permit = permit;
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(async move {
                    let mut tasks = tokio::task::JoinSet::new();
                    for cleanup in cleanup {
                        tasks.spawn(cleanup);
                    }
                    while let Some(result) = tasks.join_next().await {
                        result.unwrap();
                    }
                });
        });
    }
}

struct HeavyTestGate(std::sync::Arc<tokio::sync::Semaphore>);

thread_local! {
    // Weak ownership lets the last guard release admission, including on unwind
    // or when the guard is dropped on another thread.
    static CURRENT_HEAVY_TEST: std::cell::RefCell<std::sync::Weak<PermitSlot>> =
        const { std::cell::RefCell::new(std::sync::Weak::new()) };
}

impl HeavyTestGate {
    fn new(permits: usize) -> Self {
        Self(std::sync::Arc::new(tokio::sync::Semaphore::new(permits)))
    }

    fn current(&self) -> Option<HeavyTestPermit> {
        CURRENT_HEAVY_TEST.with(|current| {
            current.borrow().upgrade().and_then(|slot| {
                std::sync::Arc::ptr_eq(&slot.gate, &self.0).then_some(HeavyTestPermit(slot))
            })
        })
    }

    async fn enter(&self) -> HeavyTestPermit {
        if let Some(current) = self.current() {
            return current;
        }
        let permit = self.0.clone().acquire_owned().await.unwrap();
        // Another fixture on this test's executor may have entered while this
        // future waited. Its admission also covers this fixture.
        if let Some(current) = self.current() {
            return current;
        }
        let slot = std::sync::Arc::new(PermitSlot {
            permit: Some(permit),
            cleanup: std::sync::Mutex::new(Vec::new()),
            gate: self.0.clone(),
        });
        CURRENT_HEAVY_TEST.with(|current| *current.borrow_mut() = std::sync::Arc::downgrade(&slot));
        HeavyTestPermit(slot)
    }

    fn enter_blocking(&self) -> HeavyTestPermit {
        futures_lite::future::block_on(self.enter())
    }
}

fn heavy_test_gate() -> &'static HeavyTestGate {
    static GATE: std::sync::OnceLock<HeavyTestGate> = std::sync::OnceLock::new();
    GATE.get_or_init(|| HeavyTestGate::new(2))
}

pub(crate) async fn enter_heavy_test() -> HeavyTestPermit {
    heavy_test_gate().enter().await
}

pub(crate) fn enter_heavy_test_blocking() -> HeavyTestPermit {
    heavy_test_gate().enter_blocking()
}

#[cfg(test)]
mod heavy_gate_tests {
    use super::*;
    use std::sync::{mpsc, Arc, Barrier};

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
    fn global_async_and_blocking_paths_share_admission() {
        let first = futures_lite::future::block_on(enter_heavy_test());
        let nested = enter_heavy_test_blocking();
        assert!(Arc::ptr_eq(&first.0, &nested.0));
    }
}
