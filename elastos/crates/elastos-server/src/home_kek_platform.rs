//! A platform KEK belongs to one Home DID. Only an explicit seal can create it.
use anyhow::Result;
use zeroize::Zeroizing;

pub(crate) type Key = Zeroizing<[u8; 32]>;

#[derive(Debug, PartialEq, Eq)]
pub enum PlatformKekAvailability {
    Available,
    Unavailable,
}

#[cfg(any(not(target_os = "macos"), elastos_unsupported_os_check))]
mod platform {
    use super::*;

    pub fn probe_platform_kek() -> PlatformKekAvailability {
        PlatformKekAvailability::Unavailable
    }

    pub fn seal_or_unseal_platform_kek(_: &str, _: Option<&Key>) -> Result<Key> {
        anyhow::bail!("Home platform key storage is unavailable")
    }

    #[cfg(test)]
    #[test]
    fn unavailable_refuses_seal_and_unseal() {
        let did = "did:key:z6MktwupdmLXVVqTzCw4i46r4uGyosGXRnR3XjN4Zq7oMMsw";
        assert_eq!(probe_platform_kek(), PlatformKekAvailability::Unavailable);
        assert!(seal_or_unseal_platform_kek(did, Some(&Key::default())).is_err());
        assert!(seal_or_unseal_platform_kek(did, None).is_err());
    }
}

pub use platform::{probe_platform_kek, seal_or_unseal_platform_kek};

#[cfg(all(test, target_os = "macos", not(elastos_unsupported_os_check)))]
pub(crate) fn hold_keychain_tests() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[cfg(all(target_os = "macos", not(elastos_unsupported_os_check)))]
mod platform {
    use super::*;
    use anyhow::{ensure, Context};
    use core_foundation::base::{Boolean, TCFType};
    use nix::unistd::{Uid, User};
    use security_framework::{base::Error, os::macos::keychain::SecKeychain};
    use security_framework_sys::base::{errSecSuccess, SecKeychainRef};
    use security_framework_sys::keychain::{
        SecKeychainGetUserInteractionAllowed, SecKeychainSetUserInteractionAllowed,
    };
    #[cfg(test)]
    use std::sync::atomic::{AtomicUsize, Ordering};
    use subtle::ConstantTimeEq;

    // Security.framework's AuthSession.h and SecKeychain.h. The Rust bindings
    // expose file-based password operations but omit these two status queries.
    unsafe extern "C" {
        fn SessionGetInfo(session: u32, id: *mut u32, attributes: *mut u32) -> i32;
        fn SecKeychainGetStatus(keychain: SecKeychainRef, status: *mut u32) -> i32;
    }

    const SESSION_IS_ROOT: u32 = 1;
    const SESSION_HAS_GRAPHIC_ACCESS: u32 = 0x10;
    const UNLOCKED: u32 = 1;
    const READABLE: u32 = 2;
    const WRITABLE: u32 = 4;

    #[cfg(test)]
    static KEYCHAIN_ATTEMPTS: AtomicUsize = AtomicUsize::new(0);

    #[cfg(test)]
    fn note_keychain_attempt() {
        assert!(
            !SecKeychain::user_interaction_allowed().expect("read Keychain prompt state"),
            "Keychain operation would run with prompts enabled"
        );
        KEYCHAIN_ATTEMPTS.fetch_add(1, Ordering::SeqCst);
    }

    #[cfg(test)]
    fn keychain_attempts() -> usize {
        KEYCHAIN_ATTEMPTS.load(Ordering::SeqCst)
    }

    struct PromptGate {
        depth: u32,
        previous: bool,
    }

    fn prompt_gate() -> std::sync::MutexGuard<'static, PromptGate> {
        static GATE: std::sync::Mutex<PromptGate> = std::sync::Mutex::new(PromptGate {
            depth: 0,
            previous: false,
        });
        GATE.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn prompts_allowed() -> Result<bool> {
        let mut state: Boolean = 0;
        // SAFETY: `state` is a live Boolean out-parameter for this call only.
        let result = unsafe { SecKeychainGetUserInteractionAllowed(&mut state) };
        if result != errSecSuccess {
            return Err(Error::from_code(result)).context("Keychain prompt state is unreadable");
        }
        Ok(state != 0)
    }

    fn set_prompts_allowed(allowed: bool) -> Result<()> {
        let state: Boolean = if allowed { 1 } else { 0 };
        // SAFETY: Apple's Boolean is 1 when interaction is allowed and 0 when it is refused.
        let result = unsafe { SecKeychainSetUserInteractionAllowed(state) };
        if result != errSecSuccess {
            return Err(Error::from_code(result)).context("Keychain prompts cannot be changed");
        }
        Ok(())
    }

    // A locked login Keychain, or an item ACL that does not match this binary,
    // otherwise waits on a SecurityAgent dialog. The guard turns interaction
    // off for this call and puts the previous setting back on drop, including
    // when the call returns an error. An inner call keeps interaction off
    // until the outer guard drops, so one call cannot turn prompts back on
    // under another.
    #[must_use = "Keychain prompts return to their previous setting when this guard drops"]
    struct KeychainPromptGuard;

    impl Drop for KeychainPromptGuard {
        fn drop(&mut self) {
            let mut gate = prompt_gate();
            if gate.depth == 0 {
                return;
            }
            gate.depth -= 1;
            if gate.depth == 0 {
                let previous = gate.previous;
                let _ = set_prompts_allowed(previous);
            }
        }
    }

    fn refuse_keychain_prompts() -> Result<KeychainPromptGuard> {
        let mut gate = prompt_gate();
        if gate.depth == 0 {
            gate.previous = prompts_allowed()?;
            set_prompts_allowed(false)?;
        } else if prompts_allowed()? {
            set_prompts_allowed(false)?;
        }
        let depth = gate
            .depth
            .checked_add(1)
            .context("too many nested Keychain calls")?;
        gate.depth = depth;
        Ok(KeychainPromptGuard)
    }

    fn runtime_may_access_home_keys() -> Result<()> {
        anyhow::ensure!(
            !elastos_identity::object_helper_process(),
            "only Runtime can access Home keys"
        );
        Ok(())
    }

    fn check_session(attributes: u32) -> Result<()> {
        ensure!(
            attributes & (SESSION_IS_ROOT | SESSION_HAS_GRAPHIC_ACCESS)
                == SESSION_HAS_GRAPHIC_ACCESS,
            "Home keys require a macOS login session"
        );
        Ok(())
    }

    fn check_status(status: u32, writing: bool) -> Result<()> {
        let required = UNLOCKED | READABLE | if writing { WRITABLE } else { 0 };
        ensure!(
            status & required == required,
            "login Keychain is locked or inaccessible"
        );
        Ok(())
    }

    fn login_keychain(writing: bool) -> Result<SecKeychain> {
        open_login_keychain(writing, &refuse_keychain_prompts()?)
    }

    fn open_login_keychain(writing: bool, _quiet: &KeychainPromptGuard) -> Result<SecKeychain> {
        let mut attributes = 0;
        // SAFETY: callerSecuritySession is -1. Only the attributes output is requested.
        let result = unsafe { SessionGetInfo(u32::MAX, std::ptr::null_mut(), &mut attributes) };
        if result != 0 {
            return Err(Error::from_code(result).into());
        }
        check_session(attributes)?;

        // Runtime can set HOME to a data directory. Resolve the OS account instead.
        // Pin reads and inserts to login even if the default Keychain changes.
        let user = User::from_uid(Uid::effective())?.context("missing login account")?;
        #[cfg(test)]
        note_keychain_attempt();
        let keychain = SecKeychain::open(user.dir.join("Library/Keychains/login.keychain-db"))?;
        let mut status = 0;
        #[cfg(test)]
        note_keychain_attempt();
        // SAFETY: the owned Keychain and status output live through the call.
        let result = unsafe { SecKeychainGetStatus(keychain.as_concrete_TypeRef(), &mut status) };
        if result != 0 {
            return Err(Error::from_code(result)).context("cannot check login Keychain status");
        }
        check_status(status, writing)?;
        Ok(keychain)
    }

    const HOME: MacOsKeychainKekBackend<'static> =
        MacOsKeychainKekBackend("org.elastos.runtime.home-kek");

    struct MacOsKeychainKekBackend<'a>(&'a str);

    impl MacOsKeychainKekBackend<'_> {
        fn decode(data: &[u8]) -> Result<Key> {
            let mut key = Key::default();
            ensure!(data.len() == key.len(), "invalid Home key length");
            key.copy_from_slice(data);
            Ok(key)
        }

        fn seal_or_unseal(&self, did: &str, new: Option<&Key>) -> Result<Key> {
            elastos_identity::decode_did_key(did)?;
            let quiet = refuse_keychain_prompts()?;
            let login = open_login_keychain(new.is_some(), &quiet)?;
            if let Some(key) = new {
                // Add only. The setter would overwrite an existing Home key.
                #[cfg(test)]
                note_keychain_attempt();
                login.add_generic_password(self.0, did, key.as_ref())?;
            }
            #[cfg(test)]
            note_keychain_attempt();
            let (password, _) = login.find_generic_password(self.0, did)?;
            let stored = Self::decode(&password)?;
            if let Some(key) = new {
                ensure!(
                    bool::from(key.ct_eq(&*stored)),
                    "Home key verification failed"
                );
            }
            Ok(stored)
        }
    }

    /// Check session and Keychain status without reading any Home key.
    pub fn probe_platform_kek() -> PlatformKekAvailability {
        if runtime_may_access_home_keys().is_err() {
            return PlatformKekAvailability::Unavailable;
        }
        if login_keychain(true).is_ok() {
            PlatformKekAvailability::Available
        } else {
            PlatformKekAvailability::Unavailable
        }
    }

    /// Some creates a new entry and verifies it. None only reads an existing entry.
    pub fn seal_or_unseal_platform_kek(did: &str, new: Option<&Key>) -> Result<Key> {
        runtime_may_access_home_keys()?;
        HOME.seal_or_unseal(did, new)
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use rand::RngCore;
        use security_framework_sys::base::errSecItemNotFound;
        use std::os::unix::process::CommandExt;

        struct RestorePromptFlag(bool);

        impl Drop for RestorePromptFlag {
            fn drop(&mut self) {
                let _ = set_prompts_allowed(self.0);
            }
        }

        fn random_key() -> Key {
            let mut key = Key::default();
            rand::rngs::OsRng.fill_bytes(&mut *key);
            key
        }

        fn round_trip(
            dids: &[String; 2],
            mut access: impl FnMut(&str, Option<&Key>) -> Result<Key>,
        ) -> Result<()> {
            let keys = [random_key(), random_key()];
            ensure!(keys[0] != keys[1]);
            for (did, key) in dids.iter().zip(&keys) {
                let stored = access(did, Some(key))?;
                ensure!(stored == *key, "seal returned a different key");
            }
            ensure!(access(&dids[0], Some(&keys[1])).is_err(), "replaced a key");
            for (did, key) in dids.iter().zip(&keys) {
                let loaded = access(did, None)?;
                ensure!(loaded == *key, "wrong key for Home");
            }
            Ok(())
        }

        struct Fixture<'a> {
            login: &'a SecKeychain,
            service: &'a str,
            dids: &'a [String; 2],
        }

        impl Drop for Fixture<'_> {
            fn drop(&mut self) {
                let Ok(_quiet) = refuse_keychain_prompts() else {
                    return;
                };
                for did in self.dids {
                    if let Ok((_, item)) = self.login.find_generic_password(self.service, did) {
                        item.delete();
                    }
                }
            }
        }

        fn homes() -> [String; 2] {
            [1, 2].map(|id| elastos_identity::derive_did(&[id; 32]).1)
        }

        #[test]
        fn keychain_round_trip_isolates_homes_and_deletes_on_drop() -> Result<()> {
            let _serial = hold_keychain_tests();
            let _restore = RestorePromptFlag(prompts_allowed()?);
            set_prompts_allowed(true)?;
            let service = format!("{}.test.{:032x}", HOME.0, rand::random::<u128>());
            let dids = homes();
            let login = login_keychain(true)?;
            let backend = MacOsKeychainKekBackend(&service);
            let fixture = Fixture {
                login: &login,
                service: &service,
                dids: &dids,
            };
            let access = |did: &str, new: Option<&Key>| {
                assert!(prompts_allowed().expect("read initial prompt state"));
                let attempts = keychain_attempts();
                let result = backend.seal_or_unseal(did, new);
                // Open, status, then find or add. A successful add also reads back.
                let expected = if new.is_some() && result.is_ok() {
                    4
                } else {
                    3
                };
                assert_eq!(keychain_attempts() - attempts, expected);
                assert!(prompts_allowed().expect("read restored prompt state"));
                result
            };
            for did in &dids {
                ensure!(access(did, None).is_err(), "created on read");
            }
            round_trip(&dids, access)?;
            for did in &dids {
                let (password, _) = {
                    let _quiet = refuse_keychain_prompts()?;
                    login.find_generic_password(&service, did)?
                };
                let stored = access(did, None)?;
                ensure!(
                    password.as_ref() == &stored[..],
                    "wrong login Keychain item"
                );
            }
            drop(fixture);
            for did in dids {
                let _quiet = refuse_keychain_prompts()?;
                let result = login.find_generic_password(&service, &did);
                assert!(result.is_err_and(|e| e.code() == errSecItemNotFound));
            }
            Ok(())
        }

        #[test]
        fn round_trip_rejects_unavailable_and_static_keys() {
            let dids = homes();
            assert!(round_trip(&dids, |_, _| anyhow::bail!("unavailable")).is_err());
            assert!(round_trip(&dids, |_, _| Ok(Key::default())).is_err());
            let mut sealed = std::collections::HashSet::new();
            let result = round_trip(&dids, |did, new| {
                if let Some(key) = new {
                    ensure!(sealed.insert(did.to_owned()), "duplicate");
                    return Ok(key.clone());
                }
                Ok(Key::default())
            });
            assert!(result.is_err_and(|e| e.to_string() == "wrong key for Home"));
        }

        #[test]
        fn login_keychain_requires_user_session_and_unlocked_access() {
            assert_eq!(HOME.0, "org.elastos.runtime.home-kek");
            assert!(check_session(0).is_err());
            assert!(check_session(SESSION_IS_ROOT | SESSION_HAS_GRAPHIC_ACCESS).is_err());
            assert!(check_session(SESSION_HAS_GRAPHIC_ACCESS).is_ok());
            assert!(check_status(READABLE | WRITABLE, false).is_err());
            assert!(check_status(UNLOCKED | WRITABLE, false).is_err());
            assert!(check_status(UNLOCKED | READABLE, true).is_err());
            assert!(check_status(UNLOCKED | READABLE, false).is_ok());
            assert!(check_status(UNLOCKED | READABLE | WRITABLE, true).is_ok());
            assert!(MacOsKeychainKekBackend::decode(&[0; 31]).is_err());
            assert!(MacOsKeychainKekBackend::decode(&[0; 33]).is_err());
        }

        fn did_for_key_bytes(bytes: [u8; 32]) -> String {
            let mut encoded = vec![0xed, 0x01];
            encoded.extend(bytes);
            format!("did:key:z{}", bs58::encode(encoded).into_string())
        }

        struct RejectedDidCleanup<'a> {
            service: &'a str,
            dids: &'a [String],
        }

        impl Drop for RejectedDidCleanup<'_> {
            fn drop(&mut self) {
                let Ok(login) = login_keychain(true) else {
                    return;
                };
                let Ok(_quiet) = refuse_keychain_prompts() else {
                    return;
                };
                for did in self.dids {
                    if let Ok((_, item)) = login.find_generic_password(self.service, did) {
                        item.delete();
                    }
                }
            }
        }

        #[test]
        fn keychain_prompts_stay_off_only_during_the_call() -> Result<()> {
            let _serial = hold_keychain_tests();
            let before = prompts_allowed()?;
            let _restore = RestorePromptFlag(before);
            set_prompts_allowed(true)?;
            {
                let outer = refuse_keychain_prompts()?;
                ensure!(!prompts_allowed()?);
                let inner = refuse_keychain_prompts()?;
                ensure!(!prompts_allowed()?);
                drop(inner);
                ensure!(
                    !prompts_allowed()?,
                    "inner Keychain call re-enabled prompts"
                );
                drop(outer);
            }
            ensure!(prompts_allowed()?);
            set_prompts_allowed(false)?;
            {
                let _quiet = refuse_keychain_prompts()?;
                ensure!(!prompts_allowed()?);
            }
            ensure!(!prompts_allowed()?, "Keychain call turned prompts on");
            set_prompts_allowed(true)?;
            ensure!(prompts_allowed()?);
            let attempts = keychain_attempts();
            let _opened = login_keychain(true);
            assert_eq!(keychain_attempts() - attempts, 2, "open and status");
            ensure!(prompts_allowed()?);
            Ok(())
        }

        #[test]
        fn seal_rejects_invalid_and_noncanonical_dids_before_keychain() -> Result<()> {
            let _serial = hold_keychain_tests();
            let canonical = elastos_identity::derive_did(&[7; 32]).1;
            ensure!(elastos_identity::decode_did_key(&canonical).is_ok());
            let rejected = [
                "not-a-did".to_string(),
                canonical.to_ascii_uppercase(),
                canonical[..canonical.len() - 1].to_string(),
                format!("{canonical}x"),
                did_for_key_bytes([
                    0xf0, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
                    0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
                    0xff, 0xff, 0xff, 0xff, 0xff, 0x7f,
                ]),
            ];
            let service = format!("{}.test.{:032x}", HOME.0, rand::random::<u128>());
            let backend = MacOsKeychainKekBackend(&service);
            let _cleanup = RejectedDidCleanup {
                service: &service,
                dids: &rejected,
            };
            let attempts = keychain_attempts();
            for did in &rejected {
                let expected = elastos_identity::decode_did_key(did)
                    .expect_err("fixture DID must be rejected")
                    .to_string();
                let read = backend.seal_or_unseal(did, None).unwrap_err().to_string();
                let write = backend
                    .seal_or_unseal(did, Some(&Key::default()))
                    .unwrap_err()
                    .to_string();
                ensure!(
                    read == expected && write == expected,
                    "{did}: {read} / {write}"
                );
            }
            ensure!(keychain_attempts() == attempts);
            Ok(())
        }

        #[test]
        fn object_helper_refuses_probe_and_seal() -> Result<()> {
            const MARK: &str = "TEST_HOME_KEK_HELPER_REFUSAL";
            if std::env::var_os(MARK).is_some() {
                ensure!(elastos_identity::object_helper_process());
                let attempts = keychain_attempts();
                ensure!(probe_platform_kek() == PlatformKekAvailability::Unavailable);
                let did = homes()[0].clone();
                for new in [None, Some(&Key::default())] {
                    let error = seal_or_unseal_platform_kek(&did, new).unwrap_err();
                    ensure!(error.to_string() == "only Runtime can access Home keys");
                }
                ensure!(keychain_attempts() == attempts);
                return Ok(());
            }
            let output = std::process::Command::new(std::env::current_exe()?)
                .arg0("object-provider")
                .env("ELASTOS_OBJECT_HELPER", "1")
                .env(MARK, "1")
                .arg("object_helper_refuses_probe_and_seal")
                .output()?;
            let stdout = String::from_utf8_lossy(&output.stdout);
            let stderr = String::from_utf8_lossy(&output.stderr);
            ensure!(
                output.status.success()
                    && stdout.contains("object_helper_refuses_probe_and_seal")
                    && stdout.contains("1 passed"),
                "helper status {}\n{stdout}\n{stderr}",
                output.status
            );
            Ok(())
        }
    }
}
