//! A platform KEK belongs to one Home DID. Only an explicit seal can create it.
use anyhow::Result;
use zeroize::Zeroizing;

pub(crate) type Key = Zeroizing<[u8; 32]>;

#[derive(Debug, PartialEq, Eq)]
pub enum PlatformKekAvailability {
    Available,
    Unavailable,
    Unsupported,
}

#[cfg(all(target_os = "linux", not(elastos_unsupported_os_check)))]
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

// Windows and every other host have no Home key backend in this unit.
// The unsupported-os check compiles this same refusal on macOS and Linux.
#[cfg(any(
    elastos_unsupported_os_check,
    not(any(target_os = "macos", target_os = "linux"))
))]
mod platform {
    use super::*;

    pub fn probe_platform_kek() -> PlatformKekAvailability {
        PlatformKekAvailability::Unsupported
    }

    pub fn seal_or_unseal_platform_kek(_: &str, _: Option<&Key>) -> Result<Key> {
        anyhow::bail!("Home platform key storage is unsupported")
    }

    #[cfg(test)]
    #[test]
    fn unsupported_refuses_seal_and_unseal() {
        let did = "did:key:z6MktwupdmLXVVqTzCw4i46r4uGyosGXRnR3XjN4Zq7oMMsw";
        assert_eq!(probe_platform_kek(), PlatformKekAvailability::Unsupported);
        assert!(seal_or_unseal_platform_kek(did, Some(&Key::default())).is_err());
        assert!(seal_or_unseal_platform_kek(did, None).is_err());
    }
}

pub use platform::{probe_platform_kek, seal_or_unseal_platform_kek};

#[cfg(all(target_os = "macos", not(elastos_unsupported_os_check)))]
pub(crate) use platform::{commit_platform_kek, existing_platform_kek};

#[cfg(all(unix, any(not(target_os = "macos"), elastos_unsupported_os_check)))]
pub(crate) fn existing_platform_kek(did: &str) -> Result<Option<Key>> {
    seal_or_unseal_platform_kek(did, None).map(Some)
}

#[cfg(all(unix, any(not(target_os = "macos"), elastos_unsupported_os_check)))]
pub(crate) fn commit_platform_kek(did: &str, key: &Key) -> Result<()> {
    seal_or_unseal_platform_kek(did, Some(key)).map(drop)
}

#[cfg(all(test, unix, feature = "passphrase-unlock"))]
pub(crate) fn delete_stored_home_kek_for_test(did: &str) {
    #[cfg(all(target_os = "macos", not(elastos_unsupported_os_check)))]
    platform::delete_stored_home_kek_for_test(did);
    #[cfg(not(all(target_os = "macos", not(elastos_unsupported_os_check))))]
    let _ = did;
}

#[cfg(all(test, target_os = "macos", not(elastos_unsupported_os_check)))]
pub(crate) fn hold_keychain_tests() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[cfg(all(target_os = "macos", not(elastos_unsupported_os_check)))]
mod platform {
    use super::*;
    use anyhow::{ensure, Context};
    use core_foundation::array::{CFArrayGetCount, CFArrayGetValueAtIndex, CFArrayRef};
    use core_foundation::base::{Boolean, CFRelease, CFTypeRef, TCFType};
    use core_foundation::string::{CFString, CFStringRef};
    use nix::unistd::{Uid, User};
    use security_framework::{
        base::Error,
        os::macos::{
            access::SecAccess, keychain::SecKeychain, keychain_item::SecKeychainItem,
            passwords::SecKeychainItemPassword,
        },
    };
    use security_framework_sys::base::{
        errSecDuplicateItem, errSecItemNotFound, errSecSuccess, SecAccessRef, SecKeychainAttribute,
        SecKeychainAttributeList, SecKeychainItemRef, SecKeychainRef,
    };
    use security_framework_sys::keychain::{
        SecKeychainGetUserInteractionAllowed, SecKeychainSetUserInteractionAllowed,
    };
    #[cfg(test)]
    use std::sync::atomic::{AtomicUsize, Ordering};
    use subtle::ConstantTimeEq;
    use zeroize::Zeroize;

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

    // SecKeychainItem.h four-character codes.
    const GENERIC_PASSWORD: u32 = u32::from_be_bytes(*b"genp");
    const SERVICE_ATTR: u32 = u32::from_be_bytes(*b"svce");
    const ACCOUNT_ATTR: u32 = u32::from_be_bytes(*b"acct");
    // SecACL.h. Set when a reader must type the keychain password.
    const PROMPT_FOR_PASSPHRASE: u16 = 0x0001;

    unsafe extern "C" {
        static kSecACLAuthorizationDecrypt: CFStringRef;

        fn SecAccessCreate(
            descriptor: CFStringRef,
            trusted_list: CFArrayRef,
            access: *mut SecAccessRef,
        ) -> i32;

        fn SecAccessCopyMatchingACLList(
            access: SecAccessRef,
            authorization: CFTypeRef,
        ) -> CFArrayRef;

        fn SecACLCopyContents(
            acl: *const std::ffi::c_void,
            applications: *mut CFArrayRef,
            description: *mut CFStringRef,
            prompt: *mut u16,
        ) -> i32;

        fn SecACLSetContents(
            acl: *const std::ffi::c_void,
            applications: CFArrayRef,
            description: CFStringRef,
            prompt: u16,
        ) -> i32;

        fn SecKeychainItemCreateFromContent(
            item_class: u32,
            attributes: *mut SecKeychainAttributeList,
            length: u32,
            data: *const std::ffi::c_void,
            keychain: SecKeychainRef,
            initial_access: SecAccessRef,
            item: *mut SecKeychainItemRef,
        ) -> i32;

        fn SecKeychainItemSetAccess(item: SecKeychainItemRef, access: SecAccessRef) -> i32;
    }

    #[cfg(test)]
    unsafe extern "C" {
        static kSecACLAuthorizationPartitionID: CFStringRef;
        fn SecACLCopyAuthorizations(acl: CFTypeRef) -> CFArrayRef;

        fn SecKeychainItemCopyAccess(item: SecKeychainItemRef, access: *mut SecAccessRef) -> i32;

        fn SecAccessCopyACLList(access: SecAccessRef, acl_list: *mut CFArrayRef) -> i32;
    }

    fn release_cf(value: CFTypeRef) {
        if !value.is_null() {
            unsafe { CFRelease(value) };
        }
    }

    fn status_error(status: i32, context: &'static str) -> anyhow::Error {
        Err::<(), _>(Error::from_code(status))
            .context(context)
            .expect_err("status is an error")
    }

    // A null application list is "any application" (SecACLSetContents). The
    // default list is only the binary that created the item, so a rebuilt
    // binary cannot read it while prompts are disabled.
    fn allow_any_application(access: &SecAccess, authorization: CFStringRef) -> Result<()> {
        let list = unsafe {
            SecAccessCopyMatchingACLList(access.as_concrete_TypeRef(), authorization as CFTypeRef)
        };
        if list.is_null() {
            anyhow::bail!("Home key access entry is missing");
        }
        let count = unsafe { CFArrayGetCount(list) };
        if count < 1 {
            release_cf(list as CFTypeRef);
            anyhow::bail!("Home key access entry is missing");
        }
        let acl = unsafe { CFArrayGetValueAtIndex(list, 0) };
        let mut applications: CFArrayRef = std::ptr::null();
        let mut description: CFStringRef = std::ptr::null();
        let mut prompt = 0u16;
        let copied =
            unsafe { SecACLCopyContents(acl, &mut applications, &mut description, &mut prompt) };
        if copied != errSecSuccess {
            release_cf(list as CFTypeRef);
            return Err(status_error(copied, "cannot read Home key access"));
        }
        prompt &= !PROMPT_FOR_PASSPHRASE;
        let updated = unsafe { SecACLSetContents(acl, std::ptr::null(), description, prompt) };
        release_cf(applications as CFTypeRef);
        release_cf(description as CFTypeRef);
        release_cf(list as CFTypeRef);
        if updated != errSecSuccess {
            return Err(status_error(updated, "cannot set Home key access"));
        }
        Ok(())
    }

    fn access_for_updated_binary() -> Result<SecAccess> {
        let label = CFString::from_static_string("ElastOS Home key");
        let mut raw: SecAccessRef = std::ptr::null_mut();
        let created =
            unsafe { SecAccessCreate(label.as_concrete_TypeRef(), std::ptr::null(), &mut raw) };
        if created != errSecSuccess {
            return Err(status_error(created, "cannot create Home key access"));
        }
        let access = unsafe { SecAccess::wrap_under_create_rule(raw) };
        allow_any_application(&access, unsafe { kSecACLAuthorizationDecrypt })?;
        Ok(access)
    }

    fn insert_generic_password(
        login: &SecKeychain,
        service: &str,
        account: &str,
        key: &[u8],
        access: &SecAccess,
    ) -> Result<SecKeychainItem> {
        let mut attributes = [
            SecKeychainAttribute {
                tag: SERVICE_ATTR,
                length: u32::try_from(service.len())
                    .context("Home key service name is too long")?,
                data: service.as_ptr().cast_mut().cast(),
            },
            SecKeychainAttribute {
                tag: ACCOUNT_ATTR,
                length: u32::try_from(account.len())
                    .context("Home key account name is too long")?,
                data: account.as_ptr().cast_mut().cast(),
            },
        ];
        let mut list = SecKeychainAttributeList {
            count: 2,
            attr: attributes.as_mut_ptr(),
        };
        let mut item: SecKeychainItemRef = std::ptr::null_mut();
        // SAFETY: the attribute list, service, account, and key bytes stay
        // alive through this call. The lengths do not include a trailing NUL.
        // The keychain and access objects are retained by their wrappers.
        let status = unsafe {
            SecKeychainItemCreateFromContent(
                GENERIC_PASSWORD,
                &mut list,
                u32::try_from(key.len()).expect("Home key is 32 bytes"),
                key.as_ptr().cast(),
                login.as_concrete_TypeRef(),
                access.as_concrete_TypeRef(),
                &mut item,
            )
        };
        if status != errSecSuccess {
            return Err(status_error(status, "cannot store Home key"));
        }
        Ok(unsafe { SecKeychainItem::wrap_under_create_rule(item) })
    }

    // securityd may stamp a partition on insertion. Publish the envelope
    // only after the access replacement and the readback both succeed.
    fn replace_item_access(item: &SecKeychainItem) -> Result<()> {
        let tightened = access_for_updated_binary()?;
        let replaced = unsafe {
            SecKeychainItemSetAccess(item.as_concrete_TypeRef(), tightened.as_concrete_TypeRef())
        };
        #[cfg(test)]
        let replaced = ACCESS_STATUS_OVERRIDE.take().unwrap_or(replaced);
        if replaced != errSecSuccess {
            return Err(status_error(replaced, "cannot set Home key access"));
        }
        Ok(())
    }

    fn store_home_key(login: &SecKeychain, service: &str, account: &str, key: &[u8]) -> Result<()> {
        let created = access_for_updated_binary()?;
        let item = insert_generic_password(login, service, account, key, &created)?;
        replace_item_access(&item)
    }

    #[cfg(test)]
    thread_local! {
        static ACCESS_STATUS_OVERRIDE: std::cell::Cell<Option<i32>> = const { std::cell::Cell::new(None) };
    }

    // The public API always refuses duplicate inserts. Only first-seal
    // recovery under the Auth lock can retry an interrupted ACL change.
    fn finish_store(login: &SecKeychain, service: &str, did: &str, key: &Key) -> Result<()> {
        if let Err(error) = store_home_key(login, service, did, key.as_ref()) {
            if error
                .downcast_ref::<Error>()
                .is_none_or(|e| e.code() != errSecDuplicateItem)
            {
                return Err(error);
            }
            #[cfg(test)]
            note_keychain_attempt();
            let (password, item) = login.find_generic_password(service, did)?;
            let stored = MacOsKeychainKekBackend::take_key(&password)?;
            ensure!(bool::from(key.ct_eq(&*stored)), "cannot store Home key");
            replace_item_access(&item)?;
        }
        #[cfg(test)]
        note_keychain_attempt();
        let (password, _) = login.find_generic_password(service, did)?;
        let stored = MacOsKeychainKekBackend::take_key(&password)?;
        ensure!(
            bool::from(key.ct_eq(&*stored)),
            "Home key verification failed"
        );
        Ok(())
    }

    const HOME_KEK_SERVICE: &str = "org.elastos.runtime.home-kek";
    #[cfg(test)]
    const HOME: MacOsKeychainKekBackend<'static> =
        MacOsKeychainKekBackend("org.elastos.runtime.home-kek.test");
    #[cfg(not(test))]
    const HOME: MacOsKeychainKekBackend<'static> = MacOsKeychainKekBackend(HOME_KEK_SERVICE);

    struct MacOsKeychainKekBackend<'a>(&'a str);

    impl MacOsKeychainKekBackend<'_> {
        fn decode(data: &[u8]) -> Result<Key> {
            let mut key = Key::default();
            ensure!(data.len() == key.len(), "invalid Home key length");
            key.copy_from_slice(data);
            Ok(key)
        }

        // The binding frees this buffer in Drop and does not wipe it.
        // Copy the key out, then wipe the framework buffer before that free.
        fn wipe_copied_password(password: &SecKeychainItemPassword) {
            let len = password.len();
            if len == 0 {
                return;
            }
            // SAFETY: SecKeychainFindGenericPassword allocated this buffer for
            // the caller. It stays writable until SecKeychainItemFreeContent
            // runs from the password value's Drop.
            unsafe {
                std::slice::from_raw_parts_mut(password.as_ptr().cast_mut(), len).zeroize();
            }
        }

        fn take_key(password: &SecKeychainItemPassword) -> Result<Key> {
            let key = Self::decode(password);
            Self::wipe_copied_password(password);
            key
        }

        fn seal_or_unseal(&self, did: &str, new: Option<&Key>) -> Result<Key> {
            elastos_identity::decode_did_key(did)?;
            let quiet = refuse_keychain_prompts()?;
            let login = open_login_keychain(new.is_some(), &quiet)?;
            if let Some(key) = new {
                // Add only. The setter would overwrite an existing Home key.
                #[cfg(test)]
                note_keychain_attempt();
                store_home_key(&login, self.0, did, key.as_ref())?;
            }
            #[cfg(test)]
            note_keychain_attempt();
            let (password, _item) = login.find_generic_password(self.0, did)?;
            let stored = Self::take_key(&password)?;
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

    pub(crate) fn existing_platform_kek(did: &str) -> Result<Option<Key>> {
        runtime_may_access_home_keys()?;
        elastos_identity::decode_did_key(did)?;
        let quiet = refuse_keychain_prompts()?;
        let login = open_login_keychain(false, &quiet)?;
        #[cfg(test)]
        note_keychain_attempt();
        match login.find_generic_password(HOME.0, did) {
            Ok((password, _)) => Ok(Some(MacOsKeychainKekBackend::take_key(&password)?)),
            Err(error) if error.code() == errSecItemNotFound => Ok(None),
            Err(error) => Err(error).context("cannot read Home key"),
        }
    }

    pub(crate) fn commit_platform_kek(did: &str, key: &Key) -> Result<()> {
        runtime_may_access_home_keys()?;
        elastos_identity::decode_did_key(did)?;
        let quiet = refuse_keychain_prompts()?;
        let login = open_login_keychain(true, &quiet)?;
        #[cfg(test)]
        note_keychain_attempt();
        finish_store(&login, HOME.0, did, key)
    }

    // The caller holds `hold_keychain_tests` for this whole cleanup. Taking that
    // lock again here would deadlock.
    #[cfg(all(test, feature = "passphrase-unlock"))]
    pub(crate) fn delete_stored_home_kek_for_test(did: &str) {
        let Ok(quiet) = refuse_keychain_prompts() else {
            return;
        };
        let Ok(login) = open_login_keychain(true, &quiet) else {
            return;
        };
        if let Ok((password, item)) = login.find_generic_password(HOME.0, did) {
            MacOsKeychainKekBackend::wipe_copied_password(&password);
            item.delete();
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use rand::RngCore;
        use sha2::Digest;
        use std::os::unix::process::CommandExt;

        struct RestorePromptFlag(bool);

        impl Drop for RestorePromptFlag {
            fn drop(&mut self) {
                let _ = set_prompts_allowed(self.0);
            }
        }

        fn isolated_service() -> String {
            format!("{}.{:032x}", HOME.0, rand::random::<u128>())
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
            ensure!(
                access(&dids[0], Some(&keys[0])).is_err(),
                "accepted duplicate insert"
            );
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
                    if let Ok((password, item)) =
                        self.login.find_generic_password(self.service, did)
                    {
                        MacOsKeychainKekBackend::wipe_copied_password(&password);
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
            let service = isolated_service();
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
                let matches = password.as_ref() == &stored[..];
                MacOsKeychainKekBackend::wipe_copied_password(&password);
                ensure!(matches, "wrong login Keychain item");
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
            assert_eq!(HOME_KEK_SERVICE, "org.elastos.runtime.home-kek");
            assert_eq!(HOME.0, "org.elastos.runtime.home-kek.test");
            assert_ne!(HOME.0, HOME_KEK_SERVICE);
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
                    if let Ok((password, item)) = login.find_generic_password(self.service, did) {
                        MacOsKeychainKekBackend::wipe_copied_password(&password);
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
            let service = isolated_service();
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

        fn code_directory_hash(path: &std::path::Path) -> Result<String> {
            let output = std::process::Command::new("/usr/bin/codesign")
                .args(["-d", "--verbose=2"])
                .arg(path)
                .output()?;
            let text = String::from_utf8_lossy(&output.stderr);
            text.lines()
                .find(|line| line.trim_start().starts_with("CDHash="))
                .map(|line| line.trim().to_owned())
                .context("codesign did not report a code directory hash")
        }

        struct StoredItem {
            service: String,
            did: String,
        }

        impl Drop for StoredItem {
            fn drop(&mut self) {
                let Ok(quiet) = refuse_keychain_prompts() else {
                    return;
                };
                let Ok(login) = open_login_keychain(true, &quiet) else {
                    return;
                };
                if let Ok((password, item)) = login.find_generic_password(&self.service, &self.did)
                {
                    MacOsKeychainKekBackend::wipe_copied_password(&password);
                    item.delete();
                }
            }
        }

        #[test]
        fn updated_binary_reads_the_keychain_item_with_prompts_disabled() -> Result<()> {
            const MARK: &str = "TEST_HOME_KEK_UPDATED_BINARY";
            if std::env::var_os(MARK).is_some() {
                let _restore = RestorePromptFlag(prompts_allowed()?);
                set_prompts_allowed(false)?;
                let service = std::env::var("TEST_HOME_KEK_SERVICE").context("missing service")?;
                let did = std::env::var("TEST_HOME_KEK_DID").context("missing did")?;
                let expect = std::env::var("TEST_HOME_KEK_SHA256").context("missing digest")?;
                ensure!(!prompts_allowed()?);
                let loaded = MacOsKeychainKekBackend(&service).seal_or_unseal(&did, None)?;
                let digest = hex::encode(sha2::Sha256::digest(&loaded[..]));
                ensure!(digest == expect, "updated binary read a different Home key");
                ensure!(!prompts_allowed()?, "read restored prompts");
                return Ok(());
            }

            let _serial = hold_keychain_tests();
            let _restore = RestorePromptFlag(prompts_allowed()?);
            let service = isolated_service();
            let did = homes()[0].clone();
            let key = random_key();
            let cleanup = StoredItem {
                service: service.clone(),
                did: did.clone(),
            };
            MacOsKeychainKekBackend(&service).seal_or_unseal(&did, Some(&key))?;
            let exe = std::env::current_exe()?;
            let dir = tempfile::tempdir()?;
            let copy = dir.path().join("elastos-updated");
            std::fs::copy(&exe, &copy)?;
            let signed = std::process::Command::new("/usr/bin/codesign")
                .args([
                    "-f",
                    "-s",
                    "-",
                    "--identifier",
                    "org.elastos.runtime.home-kek.updated",
                ])
                .arg(&copy)
                .output()?;
            ensure!(
                signed.status.success(),
                "codesign {}",
                String::from_utf8_lossy(&signed.stderr)
            );
            ensure!(code_directory_hash(&exe)? != code_directory_hash(&copy)?);
            let digest = hex::encode(sha2::Sha256::digest(&key[..]));
            let output = std::process::Command::new(&copy)
                .env(MARK, "1")
                .env("TEST_HOME_KEK_SERVICE", &service)
                .env("TEST_HOME_KEK_DID", &did)
                .env("TEST_HOME_KEK_SHA256", &digest)
                .arg("updated_binary_reads_the_keychain_item_with_prompts_disabled")
                .output()?;
            let stdout = String::from_utf8_lossy(&output.stdout);
            let stderr = String::from_utf8_lossy(&output.stderr);
            ensure!(
                output.status.success() && stdout.contains("1 passed"),
                "updated binary status {}\n{stdout}\n{stderr}",
                output.status
            );
            drop(cleanup);
            Ok(())
        }

        fn copied_access(item: &SecKeychainItem) -> Result<SecAccess> {
            let mut raw: SecAccessRef = std::ptr::null_mut();
            let copied = unsafe { SecKeychainItemCopyAccess(item.as_concrete_TypeRef(), &mut raw) };
            if copied != errSecSuccess {
                return Err(status_error(copied, "cannot read Home key access"));
            }
            ensure!(!raw.is_null(), "missing Home key access");
            Ok(unsafe { SecAccess::wrap_under_create_rule(raw) })
        }

        fn has_partition_stamp(item: &SecKeychainItem) -> Result<bool> {
            let access = copied_access(item)?;
            let mut all: CFArrayRef = std::ptr::null();
            let status = unsafe { SecAccessCopyACLList(access.as_concrete_TypeRef(), &mut all) };
            if status != errSecSuccess {
                return Err(status_error(status, "cannot list Home key access"));
            }
            ensure!(!all.is_null(), "missing access list");
            // Inspect each authorization, independent of the code signatures
            // used by the updated-binary test. A failed query is not evidence
            // that the partition was cleared.
            use core_foundation::{array::CFArray, base::CFEqual};
            let entries: CFArray = unsafe { CFArray::wrap_under_create_rule(all) };
            ensure!(!entries.is_empty(), "empty access list");
            for entry in entries.get_all_values() {
                let tags = unsafe { SecACLCopyAuthorizations(entry) };
                ensure!(!tags.is_null(), "cannot inspect partition authorization");
                let tags: CFArray = unsafe { CFArray::wrap_under_create_rule(tags) };
                for tag in tags.get_all_values() {
                    if unsafe { CFEqual(tag, kSecACLAuthorizationPartitionID as CFTypeRef) } != 0 {
                        return Ok(true);
                    }
                }
            }
            Ok(false)
        }

        #[test]
        fn store_home_key_returns_the_access_replacement_error() -> Result<()> {
            let _serial = hold_keychain_tests();
            let _quiet = refuse_keychain_prompts()?;
            let service = isolated_service();
            let did = homes()[0].clone();
            let login = login_keychain(true)?;
            let cleanup = StoredItem {
                service: service.clone(),
                did: did.clone(),
            };
            let key = random_key();
            // errSecInteractionNotAllowed. The real call may succeed; the test
            // replaces that status so a swallowed result cannot pass.
            ACCESS_STATUS_OVERRIDE.set(Some(-25308));
            let error = store_home_key(&login, &service, &did, key.as_ref())
                .unwrap_err()
                .to_string();
            assert!(error.contains("cannot set Home key access"), "{error}");
            {
                let _quiet = refuse_keychain_prompts()?;
                let (password, _) = login.find_generic_password(&service, &did)?;
                MacOsKeychainKekBackend::wipe_copied_password(&password);
            }
            assert!(finish_store(&login, &service, &did, &random_key()).is_err());
            finish_store(&login, &service, &did, &key)?;
            drop(cleanup);
            Ok(())
        }

        #[test]
        fn stored_home_key_clears_the_partition_stamp() -> Result<()> {
            let _serial = hold_keychain_tests();
            let _quiet = refuse_keychain_prompts()?;
            let service = isolated_service();
            let dids = homes();
            let login = login_keychain(true)?;
            let fixture = Fixture {
                login: &login,
                service: &service,
                dids: &dids,
            };
            let created = access_for_updated_binary()?;
            let untouched = insert_generic_password(
                &login,
                &service,
                &dids[0],
                random_key().as_ref(),
                &created,
            )?;
            ensure!(
                has_partition_stamp(&untouched)?,
                "insert without access replacement had no partition stamp"
            );
            store_home_key(&login, &service, &dids[1], random_key().as_ref())?;
            let (password, stored) = {
                let _quiet = refuse_keychain_prompts()?;
                login.find_generic_password(&service, &dids[1])?
            };
            MacOsKeychainKekBackend::wipe_copied_password(&password);
            ensure!(
                !has_partition_stamp(&stored)?,
                "replaced access kept a partition stamp"
            );
            drop(fixture);
            Ok(())
        }
    }
}
