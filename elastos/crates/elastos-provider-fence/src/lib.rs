//! Host-side provider supervision.
#![cfg(unix)]

#[cfg(all(feature = "test-hooks", not(debug_assertions)))]
compile_error!("elastos-provider-fence feature `test-hooks` is forbidden in release builds");

pub mod process_group;
mod stdio;
pub use process_group::{signal_provider_tree, ForkChild, ForkStartError, GroupChild, ProviderPid};
pub use stdio::FencePlan;

pub const CONFINEMENT_REFUSAL: &str = "provider start is refused: confinement cannot be applied, so the provider binary does not start";

/// Apply the test override before the launcher checks real host capability.
pub fn check_test_confinement_available() -> Result<(), &'static str> {
    #[cfg(any(test, feature = "test-hooks"))]
    if test_hooks::forced_unavailable() {
        return Err(CONFINEMENT_REFUSAL);
    }
    #[cfg(feature = "test-hooks")]
    if std::env::var_os("ELASTOS_TEST_FORCE_CONFINEMENT_UNAVAILABLE").as_deref()
        == Some(std::ffi::OsStr::new("1"))
    {
        return Err(CONFINEMENT_REFUSAL);
    }
    Ok(())
}

#[cfg(any(test, feature = "test-hooks"))]
pub mod test_hooks {
    pub use crate::process_group::test_hooks::*;
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        Mutex, MutexGuard,
    };

    static OVERRIDE_LOCK: Mutex<()> = Mutex::new(());
    static FORCE_UNAVAILABLE: AtomicBool = AtomicBool::new(false);

    #[must_use = "the confinement override ends when the guard drops"]
    pub struct ForceConfinementUnavailable {
        _lock: MutexGuard<'static, ()>,
    }

    impl Drop for ForceConfinementUnavailable {
        fn drop(&mut self) {
            FORCE_UNAVAILABLE.store(false, Ordering::Release);
        }
    }

    /// Force refusal on every thread in this process while the guard lives.
    pub fn force_confinement_unavailable() -> ForceConfinementUnavailable {
        let lock = OVERRIDE_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        FORCE_UNAVAILABLE.store(true, Ordering::Release);
        ForceConfinementUnavailable { _lock: lock }
    }

    pub(super) fn forced_unavailable() -> bool {
        FORCE_UNAVAILABLE.load(Ordering::Acquire)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn forced_unavailability_applies_on_worker_threads_until_guard_drops() {
        let guard = super::test_hooks::force_confinement_unavailable();
        assert_eq!(
            std::thread::spawn(super::check_test_confinement_available)
                .join()
                .unwrap(),
            Err("provider start is refused: confinement cannot be applied, so the provider binary does not start")
        );
        drop(guard);
        assert!(!super::test_hooks::forced_unavailable());
    }
}
