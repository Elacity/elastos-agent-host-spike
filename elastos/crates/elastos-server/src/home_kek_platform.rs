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

#[cfg(all(test, target_os = "macos", not(elastos_unsupported_os_check)))]
pub(crate) use platform::TestKeychain;

#[cfg(all(test, target_os = "macos", not(elastos_unsupported_os_check)))]
fn hold_keychain_tests() -> std::sync::MutexGuard<'static, ()> {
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
        os::macos::{access::SecAccess, keychain::SecKeychain, keychain_item::SecKeychainItem},
    };
    use security_framework_sys::base::{
        errSecDuplicateItem, errSecItemNotFound, errSecSuccess, SecAccessRef, SecKeychainAttribute,
        SecKeychainAttributeList, SecKeychainItemRef, SecKeychainRef,
    };
    use security_framework_sys::keychain::{
        SecKeychainFindGenericPassword, SecKeychainGetUserInteractionAllowed,
        SecKeychainSetUserInteractionAllowed,
    };
    use security_framework_sys::keychain_item::SecKeychainItemFreeContent;
    use std::path::PathBuf;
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
    static PROMPT_GUARD_ATTEMPTS: AtomicUsize = AtomicUsize::new(0);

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
        #[cfg(test)]
        PROMPT_GUARD_ATTEMPTS.fetch_add(1, Ordering::SeqCst);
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

    // Tests supply only the OS outputs. Keep all decisions about those
    // outputs on the same path for disposable and account Keychains.
    #[derive(Default)]
    struct MacOs {
        #[cfg(test)]
        fixture: Option<TestLogin>,
    }

    impl MacOs {
        fn session_attributes(&self) -> (i32, u32) {
            #[cfg(test)]
            if let Some(login) = &self.fixture {
                return login.session;
            }
            let mut attributes = 0;
            // SAFETY: callerSecuritySession is -1. Only the attributes output is requested.
            let result = unsafe { SessionGetInfo(u32::MAX, std::ptr::null_mut(), &mut attributes) };
            (result, attributes)
        }

        fn account_home(&self, uid: Uid) -> Result<PathBuf> {
            #[cfg(test)]
            if let Some(login) = &self.fixture {
                assert_eq!(uid, Uid::effective());
                return login.home.clone().context("missing login account");
            }
            Ok(User::from_uid(uid)?.context("missing login account")?.dir)
        }

        fn keychain_status(&self, keychain: &SecKeychain) -> (i32, u32) {
            #[cfg(test)]
            if let Some(status) = self.fixture.as_ref().and_then(|login| login.status) {
                return status;
            }
            let mut status = 0;
            // SAFETY: the owned Keychain and status output live through the call.
            let result =
                unsafe { SecKeychainGetStatus(keychain.as_concrete_TypeRef(), &mut status) };
            (result, status)
        }
    }

    fn keychain_path(login: &MacOs) -> Result<PathBuf> {
        let (result, attributes) = login.session_attributes();
        if result != errSecSuccess {
            return Err(status_error(result, "session query failed"));
        }
        check_session(attributes)?;
        // Runtime can redirect HOME. Pin reads and inserts to the effective
        // account's login Keychain even if the default Keychain changes.
        let home = login.account_home(Uid::effective())?;
        Ok(home.join("Library/Keychains/login.keychain-db"))
    }

    fn open_login_keychain(writing: bool, _quiet: &KeychainPromptGuard) -> Result<SecKeychain> {
        let login = MacOs {
            #[cfg(test)]
            fixture: Some(
                TEST_LOGIN
                    .with_borrow(Clone::clone)
                    .context("missing test Keychain")?,
            ),
        };
        let path = keychain_path(&login)?;
        #[cfg(test)]
        note_keychain_attempt();
        let keychain = SecKeychain::open(path)?;
        #[cfg(test)]
        note_keychain_attempt();
        let (result, status) = login.keychain_status(&keychain);
        if result != errSecSuccess {
            return Err(status_error(result, "cannot check login Keychain status"));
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

    fn default_access() -> Result<SecAccess> {
        let label = CFString::from_static_string("ElastOS Home key");
        let mut raw: SecAccessRef = std::ptr::null_mut();
        let created =
            unsafe { SecAccessCreate(label.as_concrete_TypeRef(), std::ptr::null(), &mut raw) };
        if created != errSecSuccess {
            return Err(status_error(created, "cannot create Home key access"));
        }
        ensure!(!raw.is_null(), "missing Home key access");
        Ok(unsafe { SecAccess::wrap_under_create_rule(raw) })
    }

    fn access_for_updated_binary() -> Result<SecAccess> {
        let access = default_access()?;
        allow_any_application(&access, unsafe { kSecACLAuthorizationDecrypt })?;
        Ok(access)
    }

    fn check_item_result(
        status: i32,
        item: SecKeychainItemRef,
        context: &'static str,
    ) -> Result<()> {
        if status != errSecSuccess {
            return Err(status_error(status, context));
        }
        ensure!(!item.is_null(), "missing Home key item");
        Ok(())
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
        check_item_result(status, item, "cannot store Home key")?;
        Ok(unsafe { SecKeychainItem::wrap_under_create_rule(item) })
    }

    // securityd may stamp a partition on insertion. Publish the envelope
    // only after the access replacement and the readback both succeed.
    fn replace_item_access(item: &SecKeychainItem) -> Result<()> {
        #[cfg(test)]
        if let Some(status) = ACCESS_STATUS_OVERRIDE.take() {
            return Err(status_error(status, "cannot set Home key access"));
        }
        let tightened = access_for_updated_binary()?;
        let replaced = unsafe {
            SecKeychainItemSetAccess(item.as_concrete_TypeRef(), tightened.as_concrete_TypeRef())
        };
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
        static FIND_STATUS_OVERRIDE: std::cell::Cell<Option<i32>> = const { std::cell::Cell::new(None) };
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

    fn has_partition_stamp(access: &SecAccess) -> Result<bool> {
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

    struct CopiedPassword {
        data: *mut std::ffi::c_void,
        len: u32,
        #[cfg(test)]
        observe_release: Option<unsafe fn(*mut std::ffi::c_void)>,
    }

    impl CopiedPassword {
        fn take_key(self) -> Result<Key> {
            ensure!(!self.data.is_null(), "missing Home key data");
            // SAFETY: the allocation lives until this owner drops.
            let bytes = unsafe { std::slice::from_raw_parts(self.data.cast(), self.len as usize) };
            MacOsKeychainKekBackend::decode(bytes)
        }
    }

    impl Drop for CopiedPassword {
        fn drop(&mut self) {
            if !self.data.is_null() {
                // SAFETY: this is the original writable framework allocation.
                // All read borrows have ended. Wipe even a malformed password.
                unsafe {
                    std::slice::from_raw_parts_mut(self.data.cast::<u8>(), self.len as usize)
                        .zeroize();
                    #[cfg(test)]
                    if let Some(observe) = self.observe_release {
                        return observe(self.data);
                    }
                    SecKeychainItemFreeContent(std::ptr::null_mut(), self.data);
                }
            }
        }
    }

    fn find_password(
        login: &SecKeychain,
        service: &str,
        account: &str,
    ) -> Result<(CopiedPassword, SecKeychainItem)> {
        // A test supplies the OS read result. The caller still decides what it means.
        #[cfg(test)]
        if let Some(status) = FIND_STATUS_OVERRIDE.take() {
            return Err(status_error(status, "cannot read Home key"));
        }
        let mut password = CopiedPassword {
            data: std::ptr::null_mut(),
            len: 0,
            #[cfg(test)]
            observe_release: None,
        };
        let mut item = std::ptr::null_mut();
        // SAFETY: the explicit Keychain, UTF-8 inputs and separate outputs
        // live through the call. The guard owns any returned password.
        let status = unsafe {
            SecKeychainFindGenericPassword(
                login.as_CFTypeRef(),
                service.len().try_into()?,
                service.as_ptr().cast(),
                account.len().try_into()?,
                account.as_ptr().cast(),
                &mut password.len,
                &mut password.data,
                &mut item,
            )
        };
        check_item_result(status, item, "cannot read Home key")?;
        Ok((password, unsafe {
            SecKeychainItem::wrap_under_create_rule(item)
        }))
    }

    // A new binary can decrypt a completed item but may lack ChangeACL.
    // Only repair an interrupted insertion. An inspection error stops recovery.
    fn repair_access(access: &SecAccess, replace: impl FnOnce() -> Result<()>) -> Result<()> {
        use core_foundation::array::CFArray;
        if has_partition_stamp(access)? {
            return replace();
        }
        let list = unsafe {
            SecAccessCopyMatchingACLList(
                access.as_concrete_TypeRef(),
                kSecACLAuthorizationDecrypt as CFTypeRef,
            )
        };
        ensure!(!list.is_null(), "cannot inspect Home key decrypt access");
        let list: CFArray = unsafe { CFArray::wrap_under_create_rule(list) };
        for entry in list.get_all_values() {
            let mut applications = std::ptr::null();
            let mut description = std::ptr::null();
            let mut prompt = 0;
            let status = unsafe {
                SecACLCopyContents(entry, &mut applications, &mut description, &mut prompt)
            };
            let ready = applications.is_null() && prompt & PROMPT_FOR_PASSPHRASE == 0;
            release_cf(applications as CFTypeRef);
            release_cf(description as CFTypeRef);
            if status != errSecSuccess {
                return Err(status_error(status, "cannot read Home key access"));
            }
            if ready {
                return Ok(());
            }
        }
        replace()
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
            let (password, item) = find_password(login, service, did)?;
            let stored = password.take_key()?;
            ensure!(bool::from(key.ct_eq(&*stored)), "cannot store Home key");
            repair_access(&copied_access(&item)?, || replace_item_access(&item))?;
        }
        #[cfg(test)]
        note_keychain_attempt();
        let (password, _) = find_password(login, service, did)?;
        let stored = password.take_key()?;
        ensure!(
            bool::from(key.ct_eq(&*stored)),
            "Home key verification failed"
        );
        Ok(())
    }

    const HOME_KEK_SERVICE: &str = "org.elastos.runtime.home-kek";
    const HOME: MacOsKeychainKekBackend<'static> = MacOsKeychainKekBackend(if cfg!(test) {
        "org.elastos.runtime.home-kek.test"
    } else {
        HOME_KEK_SERVICE
    });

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
                store_home_key(&login, self.0, did, key.as_ref())?;
            }
            #[cfg(test)]
            note_keychain_attempt();
            let (password, _item) = find_password(&login, self.0, did)?;
            let stored = password.take_key()?;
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
        match find_password(&login, HOME.0, did) {
            Ok((password, _)) => Ok(Some(password.take_key()?)),
            Err(error)
                if error
                    .downcast_ref::<Error>()
                    .is_some_and(|e| e.code() == errSecItemNotFound) =>
            {
                Ok(None)
            }
            Err(error) => Err(error),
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

    #[cfg(test)]
    #[derive(Clone)]
    struct TestLogin {
        session: (i32, u32),
        home: Option<PathBuf>,
        status: Option<(i32, u32)>,
    }

    #[cfg(test)]
    impl TestLogin {
        fn graphical(home: &std::path::Path) -> Self {
            Self {
                session: (errSecSuccess, SESSION_HAS_GRAPHIC_ACCESS),
                home: Some(home.to_owned()),
                status: None,
            }
        }

        fn path(&self) -> Result<PathBuf> {
            keychain_path(&MacOs {
                fixture: Some(self.clone()),
            })
        }
    }

    #[cfg(test)]
    thread_local! {
        static TEST_LOGIN: std::cell::RefCell<Option<TestLogin>> = const { std::cell::RefCell::new(None) };
    }

    #[cfg(test)]
    pub(crate) struct TestKeychain {
        keychain: SecKeychain,
        dir: tempfile::TempDir,
        _serial: std::sync::MutexGuard<'static, ()>,
    }

    #[cfg(test)]
    impl TestKeychain {
        pub(crate) fn new() -> Result<Self> {
            use rand::RngCore;
            use security_framework_sys::keychain::SecKeychainCreate;
            use std::os::unix::ffi::OsStrExt;

            let serial = hold_keychain_tests();
            let _quiet = refuse_keychain_prompts()?;
            let dir = tempfile::tempdir()?;
            let login = TestLogin::graphical(dir.path());
            let path = login.path()?;
            ensure!(path.starts_with(dir.path()), "Keychain outside test home");
            std::fs::create_dir_all(path.parent().context("missing Keychain directory")?)?;
            let name = std::ffi::CString::new(path.as_os_str().as_bytes())?;
            let mut random = Key::default();
            rand::rngs::OsRng.fill_bytes(&mut *random);
            let password = Zeroizing::new(hex::encode(&random[..]));
            let mut raw = std::ptr::null_mut();
            // SAFETY: name and UTF-8 password outlive the call. Supply the
            // password directly, with promptUser false and a fresh output.
            let status = unsafe {
                SecKeychainCreate(
                    name.as_ptr(),
                    password.len().try_into()?,
                    password.as_ptr().cast(),
                    0,
                    std::ptr::null_mut(),
                    &mut raw,
                )
            };
            if status != errSecSuccess {
                return Err(status_error(status, "cannot create test Keychain"));
            }
            ensure!(!raw.is_null(), "missing test Keychain");
            let mut fixture = Self {
                keychain: unsafe { SecKeychain::wrap_under_create_rule(raw) },
                dir,
                _serial: serial,
            };
            fixture.keychain.unlock(Some(&password))?;
            TEST_LOGIN.set(Some(login));
            Ok(fixture)
        }
    }

    #[cfg(test)]
    impl Drop for TestKeychain {
        fn drop(&mut self) {
            unsafe extern "C" {
                fn SecKeychainDelete(keychain: SecKeychainRef) -> i32;
            }
            TEST_LOGIN.set(None);
            let _quiet = refuse_keychain_prompts().expect("disable test Keychain prompts");
            // SAFETY: only the creator owns this handle. The wrapper and
            // temporary directory live through deletion, even on unwind.
            let status = unsafe { SecKeychainDelete(self.keychain.as_concrete_TypeRef()) };
            assert_eq!(status, errSecSuccess, "cannot delete test Keychain");
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use rand::RngCore;
        use sha2::Digest;
        use std::os::unix::process::CommandExt;

        #[test]
        fn copied_password_wipes_valid_and_invalid_lengths_before_release() {
            // The test owns the allocation. Record the first byte at release
            // and check the entire buffer afterwards.
            thread_local! { static FIRST: std::cell::Cell<Option<u8>> = const { std::cell::Cell::new(None) }; }
            unsafe fn observe(data: *mut std::ffi::c_void) {
                FIRST.set(Some(unsafe { *data.cast::<u8>() }));
            }
            for len in [31, 32, 33] {
                let mut bytes = vec![0x5au8; len];
                let password = CopiedPassword {
                    data: bytes.as_mut_ptr().cast(),
                    len: len as u32,
                    observe_release: Some(observe),
                };
                let result = password.take_key();
                assert_eq!(result.is_ok(), len == 32);
                if let Ok(key) = result {
                    assert!(key[..] == [0x5a; 32]);
                }
                assert_eq!(FIRST.take(), Some(0));
                assert!(bytes.iter().all(|&b| b == 0));
            }
        }

        #[test]
        fn resume_keeps_prompt_free_decrypt_without_a_partition() -> Result<()> {
            let _serial = hold_keychain_tests();
            let _quiet = refuse_keychain_prompts()?;
            let mut repaired = false;
            repair_access(&default_access()?, || {
                repaired = true;
                Ok(())
            })?;
            assert!(repaired, "kept a creator-only decrypt ACL");
            let access = access_for_updated_binary()?;
            repair_access(&access, || {
                anyhow::bail!("requested ChangeACL on a clean item")
            })
        }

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
                    if let Ok((password, item)) = find_password(self.login, self.service, did) {
                        drop(password);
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
            let _fixture = TestKeychain::new()?;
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
                    find_password(&login, &service, did)?
                };
                let stored = access(did, None)?;
                let matches = password.take_key()? == stored;
                ensure!(matches, "wrong login Keychain item");
            }
            drop(fixture);
            for did in dids {
                let _quiet = refuse_keychain_prompts()?;
                let result = find_password(&login, &service, &did);
                assert!(result.is_err_and(|e| e
                    .downcast_ref::<Error>()
                    .is_some_and(|e| e.code() == errSecItemNotFound)));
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

        struct ResetLogin;

        impl Drop for ResetLogin {
            fn drop(&mut self) {
                TEST_LOGIN.set(None);
                FIND_STATUS_OVERRIDE.set(None);
            }
        }

        fn injected_login(home: &std::path::Path, code: i32, bits: u32) -> Result<TestLogin> {
            let mut login = TestLogin::graphical(home);
            let path = login.path()?;
            ensure!(path.starts_with(home), "Keychain outside test home");
            std::fs::create_dir_all(path.parent().context("missing test directory")?)?;
            login.status = Some((code, bits));
            Ok(login)
        }

        #[test]
        fn login_keychain_refuses_locked_status_before_home_key_access() -> Result<()> {
            use crate::{HomeKeyVault, MacosKeychainKek};
            let _serial = hold_keychain_tests();
            let _reset = ResetLogin;
            let _restore = RestorePromptFlag(prompts_allowed()?);
            set_prompts_allowed(true)?;
            let home = tempfile::tempdir()?;
            let dir = home.path();
            let did = elastos_identity::load_or_create_did(dir)?.1;
            let plain = dir.join("ElastOS/System/Auth/recovery-archive.key");
            let full = UNLOCKED | READABLE | WRITABLE;
            // SecBase.h. Even plausible output bits are invalid after an OS error.
            for (code, bits) in [
                (errSecSuccess, READABLE | WRITABLE),
                (errSecSuccess, 0),
                (-25308, full), // errSecInteractionNotAllowed
                (-67869, full), // errSecDatabaseLocked
                (-25315, full), // errSecInteractionRequired
                (-25293, full), // errSecAuthFailed
                (-25291, full), // errSecNotAvailable
            ] {
                TEST_LOGIN.set(Some(injected_login(dir, code, bits)?));
                let attempts = keychain_attempts();
                assert_eq!(probe_platform_kek(), PlatformKekAvailability::Unavailable);
                assert!(prompts_allowed()?);
                for new in [None, Some(&random_key())] {
                    let error = seal_or_unseal_platform_kek(&did, new).unwrap_err();
                    if code == errSecSuccess {
                        assert_eq!(
                            error.to_string(),
                            "login Keychain is locked or inaccessible"
                        );
                    } else {
                        assert_eq!(error.downcast_ref::<Error>().map(|e| e.code()), Some(code));
                    }
                    assert!(prompts_allowed()?);
                }
                assert!(HomeKeyVault::unlock_with_kek(dir, MacosKeychainKek).is_err());
                assert!(!HomeKeyVault::is_unlocked(dir));
                assert!(!plain.try_exists()?);
                assert!(!plain.with_extension("key.enc").try_exists()?);
                assert!(!plain
                    .with_file_name(".recovery-archive.key.enc.pending")
                    .try_exists()?);
                assert!(prompts_allowed()?);
                assert_eq!(
                    keychain_attempts() - attempts,
                    8,
                    "only open and status per call"
                );
            }
            Ok(())
        }

        #[test]
        fn login_keychain_checks_session_result_before_open() -> Result<()> {
            let _serial = hold_keychain_tests();
            let _reset = ResetLogin;
            let home = tempfile::tempdir()?;
            let attempts = keychain_attempts();
            for (code, bits) in [
                (-60500, SESSION_HAS_GRAPHIC_ACCESS),
                (0, 0),
                (0, SESSION_IS_ROOT | SESSION_HAS_GRAPHIC_ACCESS),
            ] {
                let mut login = injected_login(home.path(), 0, UNLOCKED | READABLE | WRITABLE)?;
                login.session = (code, bits);
                TEST_LOGIN.set(Some(login));
                assert_eq!(probe_platform_kek(), PlatformKekAvailability::Unavailable);
                assert_eq!(keychain_attempts(), attempts);
                let error = login_keychain(false)
                    .err()
                    .context("accepted invalid session")?;
                if code == errSecSuccess {
                    assert_eq!(error.to_string(), "Home keys require a macOS login session");
                } else {
                    assert_eq!(error.downcast_ref::<Error>().map(|e| e.code()), Some(code));
                }
                assert_eq!(keychain_attempts(), attempts);
            }
            Ok(())
        }

        #[test]
        fn login_keychain_checks_status_for_each_access_mode() -> Result<()> {
            let _serial = hold_keychain_tests();
            let _reset = ResetLogin;
            let home = tempfile::tempdir()?;
            for (bits, read, write) in [
                (UNLOCKED | READABLE | WRITABLE, true, true),
                (UNLOCKED | READABLE, true, false),
                (UNLOCKED | WRITABLE, false, false),
                (READABLE | WRITABLE, false, false),
            ] {
                TEST_LOGIN.set(Some(injected_login(home.path(), errSecSuccess, bits)?));
                assert_eq!(login_keychain(false).is_ok(), read);
                assert_eq!(login_keychain(true).is_ok(), write);
                assert_eq!(
                    probe_platform_kek() == PlatformKekAvailability::Available,
                    write
                );
            }
            Ok(())
        }

        fn home_key_read_contexts(error: &anyhow::Error) -> usize {
            format!("{error:#}").matches("cannot read Home key").count()
        }

        #[test]
        fn existing_platform_kek_returns_the_keychain_read_error_once() -> Result<()> {
            let _serial = hold_keychain_tests();
            let _reset = ResetLogin;
            let _restore = RestorePromptFlag(prompts_allowed()?);
            let home = tempfile::tempdir()?;
            let did = elastos_identity::derive_did(&[9; 32]).1;
            TEST_LOGIN.set(Some(injected_login(
                home.path(),
                errSecSuccess,
                UNLOCKED | READABLE,
            )?));
            FIND_STATUS_OVERRIDE.set(Some(errSecItemNotFound));
            assert!(existing_platform_kek(&did)?.is_none());
            // errSecAuthFailed. find_password already records this context.
            FIND_STATUS_OVERRIDE.set(Some(-25293));
            let error = existing_platform_kek(&did).expect_err("read error became a key");
            assert_eq!(
                error.downcast_ref::<Error>().map(|item| item.code()),
                Some(-25293)
            );
            assert_eq!(home_key_read_contexts(&error), 1, "{error:#}");
            Ok(())
        }

        #[test]
        fn login_keychain_path_uses_the_account_home() -> Result<()> {
            use std::path::Path;
            for (home, expected) in [
                (
                    "/Users/alice",
                    "/Users/alice/Library/Keychains/login.keychain-db",
                ),
                (
                    "/Volumes/Home Data/bob",
                    "/Volumes/Home Data/bob/Library/Keychains/login.keychain-db",
                ),
            ] {
                let login = TestLogin::graphical(Path::new(home));
                assert_eq!(login.path()?, Path::new(expected));
            }

            // Exercise the real account lookup with HOME redirected, without
            // changing the environment of any other test or opening a Keychain.
            const CHILD: &str = "TEST_HOME_KEK_ACCOUNT";
            if std::env::var_os(CHILD).is_some() {
                let uid = Uid::effective();
                let expected = User::from_uid(uid)?.context("missing test account")?.dir;
                let redirected = std::env::var_os("HOME").context("missing test HOME")?;
                assert!(expected != Path::new(&redirected));
                let os = MacOs::default();
                assert!(os.account_home(uid)? == expected);
                // Compare the adapter with the caller's actual session, including
                // on a headless test host. This query opens no login Keychain.
                let mut attributes = 0;
                // SAFETY: request only the attributes of the calling session.
                let code =
                    unsafe { SessionGetInfo(u32::MAX, std::ptr::null_mut(), &mut attributes) };
                assert_eq!(os.session_attributes(), (code, attributes));
                assert_eq!(
                    keychain_path(&os).is_ok(),
                    code == errSecSuccess && check_session(attributes).is_ok()
                );
                return Ok(());
            }
            let home = tempfile::tempdir()?;
            let output = std::process::Command::new(std::env::current_exe()?)
                .env(CHILD, "1")
                .env("HOME", home.path())
                .arg("--exact")
                .arg(
                    "home_kek_platform::platform::tests::login_keychain_path_uses_the_account_home",
                )
                .output()?;
            assert!(
                output.status.success()
                    && String::from_utf8_lossy(&output.stdout).contains("1 passed"),
                "effective account lookup failed with a redirected HOME"
            );
            Ok(())
        }

        #[test]
        fn successful_keychain_call_requires_an_item() {
            let error =
                check_item_result(errSecSuccess, std::ptr::null_mut(), "cannot store Home key")
                    .expect_err("accepted a missing item");
            assert_eq!(error.to_string(), "missing Home key item");
        }

        #[test]
        fn login_keychain_requires_user_session_and_unlocked_access() {
            let _serial = hold_keychain_tests();
            assert!(login_keychain(false).is_err_and(|e| e.to_string() == "missing test Keychain"));
            assert_eq!(HOME_KEK_SERVICE, "org.elastos.runtime.home-kek");
            assert_eq!(HOME.0, "org.elastos.runtime.home-kek.test");
            assert_ne!(HOME.0, HOME_KEK_SERVICE);
            let refused = "Home keys require a macOS login session";
            for (session, expected) in [
                ((-60500, 0), "session query failed"),
                ((errSecSuccess, 0), refused),
                (
                    (errSecSuccess, SESSION_IS_ROOT | SESSION_HAS_GRAPHIC_ACCESS),
                    refused,
                ),
            ] {
                let login = TestLogin {
                    session,
                    home: Some("/Users/alice".into()),
                    status: None,
                };
                let error = login.path().expect_err("accepted an invalid session");
                assert_eq!(error.to_string(), expected);
            }
            let missing = TestLogin {
                session: (errSecSuccess, SESSION_HAS_GRAPHIC_ACCESS),
                home: None,
                status: None,
            };
            assert!(missing.path().is_err());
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

        #[test]
        fn keychain_prompts_stay_off_only_during_the_call() -> Result<()> {
            let _fixture = TestKeychain::new()?;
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
            let _opened = login_keychain(true)?;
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
                // A missing fixture also returns Unavailable. The helper must
                // stop before even reading the process-wide prompt setting.
                assert_eq!(PROMPT_GUARD_ATTEMPTS.load(Ordering::SeqCst), 0);
                let did = homes()[0].clone();
                for new in [None, Some(&Key::default())] {
                    let error = seal_or_unseal_platform_kek(&did, new).unwrap_err();
                    ensure!(error.to_string() == "only Runtime can access Home keys");
                }
                ensure!(keychain_attempts() == attempts);
                assert_eq!(PROMPT_GUARD_ATTEMPTS.load(Ordering::SeqCst), 0);
                return Ok(());
            }
            let output = std::process::Command::new(std::env::current_exe()?)
                .arg0("object-provider")
                .env("ELASTOS_OBJECT_HELPER", "1")
                .env(MARK, "1")
                .arg("--exact")
                .arg("home_kek_platform::platform::tests::object_helper_refuses_probe_and_seal")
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
                // The signed copy lives next to the parent's unlocked fixture.
                let exe = std::env::current_exe()?;
                TEST_LOGIN.set(Some(TestLogin::graphical(
                    exe.parent().context("missing fixture home")?,
                )));
                let loaded = MacOsKeychainKekBackend(&service).seal_or_unseal(&did, None)?;
                let digest = hex::encode(sha2::Sha256::digest(&loaded[..]));
                ensure!(digest == expect, "updated binary read a different Home key");
                let login = login_keychain(true)?;
                ACCESS_STATUS_OVERRIDE.set(Some(-25308));
                finish_store(&login, &service, &did, &loaded)?;
                assert_eq!(
                    ACCESS_STATUS_OVERRIDE.take(),
                    Some(-25308),
                    "changed a clean ACL"
                );
                ensure!(!prompts_allowed()?, "read restored prompts");
                return Ok(());
            }

            let fixture = TestKeychain::new()?;
            let _restore = RestorePromptFlag(prompts_allowed()?);
            let service = isolated_service();
            let did = homes()[0].clone();
            let key = random_key();
            MacOsKeychainKekBackend(&service).seal_or_unseal(&did, Some(&key))?;
            let exe = std::env::current_exe()?;
            let copy = fixture.dir.path().join("elastos-updated");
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
                .arg("--exact")
                .arg("home_kek_platform::platform::tests::updated_binary_reads_the_keychain_item_with_prompts_disabled")
                .output()?;
            let stdout = String::from_utf8_lossy(&output.stdout);
            let stderr = String::from_utf8_lossy(&output.stderr);
            ensure!(
                output.status.success() && stdout.contains("1 passed"),
                "updated binary status {}\n{stdout}\n{stderr}",
                output.status
            );
            Ok(())
        }

        #[test]
        fn store_home_key_returns_the_access_replacement_error() -> Result<()> {
            let _fixture = TestKeychain::new()?;
            let _quiet = refuse_keychain_prompts()?;
            let service = isolated_service();
            let did = homes()[0].clone();
            let login = login_keychain(true)?;
            let key = random_key();
            // Fail before securityd can remove the partition stamp.
            ACCESS_STATUS_OVERRIDE.set(Some(-25308));
            let error = store_home_key(&login, &service, &did, key.as_ref())
                .unwrap_err()
                .to_string();
            assert!(error.contains("cannot set Home key access"), "{error}");
            {
                let _quiet = refuse_keychain_prompts()?;
                let (password, item) = find_password(&login, &service, &did)?;
                drop(password);
                assert!(
                    has_partition_stamp(&copied_access(&item)?)?,
                    "failed write changed the ACL"
                );
            }
            assert!(finish_store(&login, &service, &did, &random_key()).is_err());
            finish_store(&login, &service, &did, &key)?;
            let (password, item) = find_password(&login, &service, &did)?;
            drop(password);
            assert!(!has_partition_stamp(&copied_access(&item)?)?);
            Ok(())
        }

        #[test]
        fn stored_home_key_clears_the_partition_stamp() -> Result<()> {
            let _fixture = TestKeychain::new()?;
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
                has_partition_stamp(&copied_access(&untouched)?)?,
                "insert without access replacement had no partition stamp"
            );
            store_home_key(&login, &service, &dids[1], random_key().as_ref())?;
            let (password, stored) = {
                let _quiet = refuse_keychain_prompts()?;
                find_password(&login, &service, &dids[1])?
            };
            drop(password);
            ensure!(
                !has_partition_stamp(&copied_access(&stored)?)?,
                "replaced access kept a partition stamp"
            );
            drop(fixture);
            Ok(())
        }
    }
}

#[cfg(test)]
mod login_keychain_ci {
    #[test]
    fn macos_lab_gate_runs_the_login_keychain_fact_tests() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../.github/workflows/ci.yml");
        let text = std::fs::read_to_string(&path)
            .unwrap_or_else(|error| panic!("read {}: {error}", path.display()));
        let marker = "name: macOS Home key module without a login session";
        let start = text.find(marker).expect("Home key CI step");
        let step = &text[start..];
        let guard_at = step.find("test result: ok").expect("Home key result guard");
        let guard_end = step[guard_at..]
            .find('\n')
            .map(|offset| guard_at + offset)
            .unwrap_or(step.len());
        let body = &step[..guard_end];
        assert!(
            body.contains("--exact"),
            "Home key CI step is not an exact list"
        );
        let selected: Vec<&str> = body
            .lines()
            .filter_map(|line| {
                let name = line.trim().trim_end_matches('\\').trim();
                name.contains("::").then_some(name)
            })
            .collect();
        let required = [
            "home_kek_platform::platform::tests::existing_platform_kek_returns_the_keychain_read_error_once",
            "home_kek_platform::platform::tests::login_keychain_checks_session_result_before_open",
            "home_kek_platform::platform::tests::login_keychain_checks_status_for_each_access_mode",
            "home_kek_platform::platform::tests::login_keychain_refuses_locked_status_before_home_key_access",
        ];
        for name in required {
            let hits = selected.iter().filter(|item| **item == name).count();
            assert_eq!(hits, 1, "CI selection {selected:?} has {hits} of {name}");
        }
        let guard = body.lines().last().expect("guard line");
        let at = guard.find(" passed").expect("passed count");
        let digits_at = guard[..at]
            .rfind(|ch: char| !ch.is_ascii_digit())
            .map(|index| index + 1)
            .unwrap_or(0);
        let count: usize = guard[digits_at..at].parse().expect("passed count");
        assert_eq!(
            count,
            selected.len(),
            "CI guard does not match the exact list"
        );
    }
}
