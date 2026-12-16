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

    #[test]
    fn unavailable_refuses_seal_and_unseal() {
        let did = "did:key:z6MktwupdmLXVVqTzCw4i46r4uGyosGXRnR3XjN4Zq7oMMsw";
        assert_eq!(probe_platform_kek(), PlatformKekAvailability::Unavailable);
        assert!(seal_or_unseal_platform_kek(did, Some(&Key::default())).is_err());
        assert!(seal_or_unseal_platform_kek(did, None).is_err());
    }
}

pub use platform::{probe_platform_kek, seal_or_unseal_platform_kek};

#[cfg(all(target_os = "macos", not(elastos_unsupported_os_check)))]
mod platform {
    use super::*;
    use anyhow::{ensure, Context};
    use core_foundation::base::TCFType;
    use nix::unistd::{Uid, User};
    use security_framework::{base::Error, os::macos::keychain::SecKeychain};
    use security_framework_sys::base::SecKeychainRef;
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
        let keychain = SecKeychain::open(user.dir.join("Library/Keychains/login.keychain-db"))?;
        let mut status = 0;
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
            let login = login_keychain(new.is_some())?;
            if let Some(key) = new {
                // Add only. The setter would overwrite an existing Home key.
                login.add_generic_password(self.0, did, key.as_ref())?;
            }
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
        if login_keychain(true).is_ok() {
            PlatformKekAvailability::Available
        } else {
            PlatformKekAvailability::Unavailable
        }
    }

    /// Some creates a new entry and verifies it. None only reads an existing entry.
    pub fn seal_or_unseal_platform_kek(did: &str, new: Option<&Key>) -> Result<Key> {
        anyhow::ensure!(
            !elastos_identity::object_helper_process(),
            "only Runtime can access Home keys"
        );
        HOME.seal_or_unseal(did, new)
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use rand::RngCore;
        use security_framework_sys::base::errSecItemNotFound;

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
            let service = format!("{}.test.{:032x}", HOME.0, rand::random::<u128>());
            let dids = homes();
            let login = login_keychain(true)?;
            let backend = MacOsKeychainKekBackend(&service);
            let fixture = Fixture {
                login: &login,
                service: &service,
                dids: &dids,
            };
            for did in &dids {
                ensure!(
                    backend.seal_or_unseal(did, None).is_err(),
                    "created on read"
                );
            }
            round_trip(&dids, |did, key| backend.seal_or_unseal(did, key))?;
            for did in &dids {
                let (password, _) = login.find_generic_password(&service, did)?;
                let stored = backend.seal_or_unseal(did, None)?;
                ensure!(
                    password.as_ref() == &stored[..],
                    "wrong login Keychain item"
                );
            }
            drop(fixture);
            for did in dids {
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
    }
}
