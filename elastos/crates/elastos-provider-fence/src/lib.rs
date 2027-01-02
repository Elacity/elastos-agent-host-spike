//! Host-side provider supervision.
#![cfg(unix)]

#[cfg(all(feature = "test-hooks", not(debug_assertions)))]
compile_error!("elastos-provider-fence feature `test-hooks` is forbidden in release builds");

mod process_end;
#[cfg(target_os = "macos")]
pub use process_end::ChildAndOwner;
pub use process_end::ProcessEnd;
pub mod process_group;
mod stdio;
pub use process_group::{signal_provider_tree, ForkChild, ForkStartError, GroupChild, ProviderPid};
pub use stdio::{FencePlan, HelperGrants};

pub const CONFINEMENT_REFUSAL: &str = "provider start is refused: confinement cannot be applied, so the provider binary does not start";

/// The folder of the disks on which Browser keeps each person's sign-ins to
/// websites. A Mac's rules name them inside `Users`. On Linux an empty folder
/// covers all of `Users`, also for who comes later, so they stand beside it.
pub fn browser_disks(home: &std::path::Path) -> std::path::PathBuf {
    if cfg!(target_os = "linux") {
        home.join("browser-profiles").join("Users")
    } else {
        home.join("Users")
    }
}

/// The folder beside a Home's own that holds one half of the key with which this
/// Home opens by itself: `<data folder>-opens-by-itself`.
pub fn key_beside(home: &std::path::Path) -> Option<std::path::PathBuf> {
    let mut name = home.file_name()?.to_owned();
    name.push("-opens-by-itself");
    Some(home.with_file_name(name))
}

/// The folder in which an earlier Home keeps its signed release, and the two files.
/// Everybody may read them, and Browser's machine checks its programs against them.
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) const SIGNED_RELEASE: (&str, [&str; 2]) = (
    "ElastOS/SystemServices/Publisher",
    ["release-head.json", "release.json"],
);

/// The folder in which a Home of today keeps them. Browser's machine changes neither place.
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) const INSTALLED_RELEASE: &str = "installation";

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
        RwLock, RwLockReadGuard, RwLockWriteGuard,
    };

    static OVERRIDE_LOCK: RwLock<()> = RwLock::new(());
    static FORCE_UNAVAILABLE: AtomicBool = AtomicBool::new(false);

    #[must_use = "the confinement override ends when the guard drops"]
    pub struct ForceConfinementUnavailable {
        _lock: RwLockWriteGuard<'static, ()>,
    }

    #[must_use = "another test may force refusal once this drops"]
    pub struct ConfinementAvailable {
        _lock: RwLockReadGuard<'static, ()>,
    }

    impl Drop for ForceConfinementUnavailable {
        fn drop(&mut self) {
            FORCE_UNAVAILABLE.store(false, Ordering::Release);
        }
    }

    /// Force refusal on every thread in this process while the guard lives.
    pub fn force_confinement_unavailable() -> ForceConfinementUnavailable {
        let lock = OVERRIDE_LOCK
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        FORCE_UNAVAILABLE.store(true, Ordering::Release);
        ForceConfinementUnavailable { _lock: lock }
    }

    /// Keep another test from forcing refusal while this guard lives.
    pub fn keep_confinement_available() -> ConfinementAvailable {
        ConfinementAvailable {
            _lock: OVERRIDE_LOCK
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        }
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
