//! The login Keychain of the account that runs Home.
//!
//! macOS gives the key to the program that saved it and asks the person about
//! every other one. Home never lets it ask: a program in the background would
//! only put a window in front of somebody. So an updated program is refused, the
//! owner types the passphrase once, and Home saves a new key for it.
//!
//! [`System`] is everything that macOS decides, so the decisions made from it
//! are the same in a test. Test builds do not contain [`Security`].

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use zeroize::Zeroizing;

use super::{Store, Trouble, ITEM_LABEL, SERVICE};
use crate::home_key_custody::Key;

// Security/SecBase.h
const ITEM_NOT_FOUND: i32 = -25300;
const NO_SUCH_KEYCHAIN: i32 = -25294;
const INVALID_KEYCHAIN: i32 = -25295;
const NOT_AVAILABLE: i32 = -25291;
const NO_DEFAULT_KEYCHAIN: i32 = -25307;
const READ_ONLY: i32 = -25292;
const WRITE_PERMISSION: i32 = -61;
const AUTH_FAILED: i32 = -25293;
const DUPLICATE_ITEM: i32 = -25299;
const INTERACTION_NOT_ALLOWED: i32 = -25308;
const INTERACTION_REQUIRED: i32 = -25315;
const USER_CANCELED: i32 = -128;
// Security/AuthSession.h
const SESSION_IS_ROOT: u32 = 0x0001;
const SESSION_HAS_GRAPHIC_ACCESS: u32 = 0x0010;
// Security/SecKeychain.h
const UNLOCKED: u32 = 1;
const READABLE: u32 = 2;
const WRITABLE: u32 = 4;

/// What macOS answers. An error is its own number for it.
pub(super) trait System: Send + Sync {
    fn session(&self) -> Result<u32, i32>;
    /// The home folder of the account, never the one that `HOME` names.
    fn account_home(&self) -> Option<PathBuf>;
    /// Whether macOS may ask the person. Returns what it was.
    fn let_it_ask(&self, allowed: bool) -> Result<bool, i32>;
    fn status(&self, keychain: &Path) -> Result<u32, i32>;
    fn add(&self, keychain: &Path, name: Name<'_>, key: &[u8]) -> Result<(), i32>;
    fn find(&self, keychain: &Path, name: Name<'_>) -> Result<Zeroizing<Vec<u8>>, i32>;
    fn delete(&self, keychain: &Path, name: Name<'_>) -> Result<(), i32>;
}

#[derive(Clone, Copy)]
pub(super) struct Name<'a> {
    pub(super) label: &'a str,
    pub(super) service: &'a str,
    pub(super) account: &'a str,
}

fn name(item: &str) -> Name<'_> {
    Name {
        label: ITEM_LABEL,
        service: SERVICE,
        account: item,
    }
}

fn trouble(status: i32) -> Trouble {
    match status {
        ITEM_NOT_FOUND => Trouble::Gone,
        NO_SUCH_KEYCHAIN | INVALID_KEYCHAIN | NOT_AVAILABLE | NO_DEFAULT_KEYCHAIN | READ_ONLY
        | WRITE_PERMISSION => Trouble::Absent,
        // The Keychain is open, as its state said, and would ask the person.
        AUTH_FAILED
        | DUPLICATE_ITEM
        | INTERACTION_NOT_ALLOWED
        | INTERACTION_REQUIRED
        | USER_CANCELED => Trouble::Refused,
        _ => Trouble::Silent,
    }
}

pub(super) struct Login<S>(pub(super) S);

/// macOS asks nobody while this lives. The setting belongs to the whole
/// program, so one question at a time holds it.
struct Quiet<'a, S: System> {
    system: &'a S,
    before: bool,
    _one: std::sync::MutexGuard<'static, ()>,
}

impl<'a, S: System> Quiet<'a, S> {
    fn new(system: &'a S) -> Result<Self, Trouble> {
        static ONE: Mutex<()> = Mutex::new(());
        let one = ONE.lock().unwrap_or_else(|error| error.into_inner());
        let before = system.let_it_ask(false).map_err(trouble)?;
        Ok(Self {
            system,
            before,
            _one: one,
        })
    }
}

impl<S: System> Drop for Quiet<'_, S> {
    fn drop(&mut self) {
        let _ = self.system.let_it_ask(self.before);
    }
}

impl<S: System> Login<S> {
    /// A Home that runs for nobody who is signed in at the screen, for example
    /// one started over a remote terminal, has no open login Keychain.
    fn at_the_screen(&self) -> bool {
        self.0.session().is_ok_and(|session| {
            session & (SESSION_IS_ROOT | SESSION_HAS_GRAPHIC_ACCESS) == SESSION_HAS_GRAPHIC_ACCESS
        })
    }

    fn with_open_keychain<T>(
        &self,
        writes: bool,
        act: impl FnOnce(&S, &Path) -> Result<T, i32>,
    ) -> Result<T, Trouble> {
        if !self.at_the_screen() {
            return Err(Trouble::Absent);
        }
        let home = self.0.account_home().ok_or(Trouble::Absent)?;
        let keychain = home.join("Library/Keychains/login.keychain-db");
        let quiet = Quiet::new(&self.0)?;
        let status = self.0.status(&keychain).map_err(trouble)?;
        if status & UNLOCKED == 0 {
            return Err(Trouble::Locked);
        }
        let needed = if writes {
            READABLE | WRITABLE
        } else {
            READABLE
        };
        if status & needed != needed {
            return Err(Trouble::Absent);
        }
        let done = act(&self.0, &keychain).map_err(trouble);
        drop(quiet);
        done
    }
}

impl<S: System> Store for Login<S> {
    fn offered(&self) -> bool {
        self.at_the_screen()
    }

    fn create(&self, item: &str, key: &Key) -> Result<(), Trouble> {
        self.with_open_keychain(true, |system, keychain| {
            system.add(keychain, name(item), &key[..])
        })
    }

    fn read(&self, item: &str) -> Result<Key, Trouble> {
        let bytes =
            self.with_open_keychain(false, |system, keychain| system.find(keychain, name(item)))?;
        Key::from_slice(&bytes, "a Home key has 32 bytes").map_err(|_| Trouble::Refused)
    }

    fn remove(&self, item: &str) -> Result<(), Trouble> {
        let removed =
            self.with_open_keychain(true, |system, keychain| system.delete(keychain, name(item)));
        match removed {
            Err(Trouble::Gone) => Ok(()),
            other => other,
        }
    }
}

#[cfg(all(target_os = "macos", not(test)))]
pub(super) use framework::Security;

/// Security.framework, called directly. The file-based login Keychain is the one
/// that a program without an entitlement can use.
#[cfg(all(target_os = "macos", not(test)))]
mod framework {
    use super::{Name, System};
    use std::ffi::{c_char, c_void, CString};
    use std::os::unix::ffi::OsStrExt;
    use std::path::{Path, PathBuf};
    use std::ptr;
    use zeroize::{Zeroize, Zeroizing};

    #[repr(C)]
    struct Attribute {
        tag: u32,
        length: u32,
        data: *mut c_void,
    }

    #[repr(C)]
    struct AttributeList {
        count: u32,
        attributes: *mut Attribute,
    }

    type Ref = *mut c_void;

    #[link(name = "Security", kind = "framework")]
    unsafe extern "C" {
        fn SessionGetInfo(session: u32, id: *mut u32, attributes: *mut u32) -> i32;
        fn SecKeychainGetUserInteractionAllowed(state: *mut u8) -> i32;
        fn SecKeychainSetUserInteractionAllowed(state: u8) -> i32;
        fn SecKeychainOpen(path: *const c_char, keychain: *mut Ref) -> i32;
        fn SecKeychainGetStatus(keychain: Ref, status: *mut u32) -> i32;
        fn SecKeychainItemCreateFromContent(
            class: u32,
            attributes: *mut AttributeList,
            length: u32,
            data: *const c_void,
            keychain: Ref,
            access: Ref,
            item: *mut Ref,
        ) -> i32;
        fn SecKeychainFindGenericPassword(
            keychain: Ref,
            service_length: u32,
            service: *const c_char,
            account_length: u32,
            account: *const c_char,
            length: *mut u32,
            data: *mut *mut c_void,
            item: *mut Ref,
        ) -> i32;
        fn SecKeychainItemFreeContent(attributes: *mut AttributeList, data: *mut c_void) -> i32;
        fn SecKeychainItemDelete(item: Ref) -> i32;
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFRelease(object: *const c_void);
    }

    const THIS_SESSION: u32 = u32::MAX;
    const GENERIC_PASSWORD: u32 = u32::from_be_bytes(*b"genp");
    const LABEL: u32 = u32::from_be_bytes(*b"labl");
    const SERVICE: u32 = u32::from_be_bytes(*b"svce");
    const ACCOUNT: u32 = u32::from_be_bytes(*b"acct");
    const NO_SUCH_KEYCHAIN: i32 = super::NO_SUCH_KEYCHAIN;

    /// One object that macOS handed over. It is let go once.
    struct Owned(Ref);

    impl Drop for Owned {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: a create or copy call returned this object to us.
                unsafe { CFRelease(self.0) };
            }
        }
    }

    fn checked(status: i32) -> Result<(), i32> {
        if status == 0 {
            Ok(())
        } else {
            Err(status)
        }
    }

    fn length(text: &[u8]) -> u32 {
        u32::try_from(text.len()).expect("a name and a key are short")
    }

    fn open(path: &Path) -> Result<Owned, i32> {
        let path = CString::new(path.as_os_str().as_bytes()).map_err(|_| NO_SUCH_KEYCHAIN)?;
        let mut keychain = Owned(ptr::null_mut());
        // SAFETY: the path and the place for the object live through the call.
        checked(unsafe { SecKeychainOpen(path.as_ptr(), &mut keychain.0) })?;
        if keychain.0.is_null() {
            return Err(NO_SUCH_KEYCHAIN);
        }
        Ok(keychain)
    }

    /// The key when `wanted`, and the object that names it.
    fn find(
        keychain: &Path,
        name: Name<'_>,
        wanted: bool,
    ) -> Result<(Zeroizing<Vec<u8>>, Owned), i32> {
        let keychain = open(keychain)?;
        let mut item = Owned(ptr::null_mut());
        let (mut size, mut data) = (0u32, ptr::null_mut::<c_void>());
        let (size_out, data_out): (*mut u32, *mut *mut c_void) = if wanted {
            (&mut size, &mut data)
        } else {
            // Without a place for the key macOS does not open the item.
            (ptr::null_mut(), ptr::null_mut())
        };
        // SAFETY: the names live through the call, with their exact lengths, and
        // every place for an answer is ours or null.
        checked(unsafe {
            SecKeychainFindGenericPassword(
                keychain.0,
                length(name.service.as_bytes()),
                name.service.as_ptr().cast(),
                length(name.account.as_bytes()),
                name.account.as_ptr().cast(),
                size_out,
                data_out,
                &mut item.0,
            )
        })?;
        let mut key = Zeroizing::new(Vec::new());
        if !data.is_null() {
            // SAFETY: macOS returned `size` bytes there, and only we have them.
            let bytes = unsafe { std::slice::from_raw_parts_mut(data.cast::<u8>(), size as usize) };
            key.extend_from_slice(bytes);
            bytes.zeroize();
            // SAFETY: the content of the call above, let go once.
            let _ = unsafe { SecKeychainItemFreeContent(ptr::null_mut(), data) };
        }
        Ok((key, item))
    }

    pub(in crate::home_key_store) struct Security;

    impl System for Security {
        fn session(&self) -> Result<u32, i32> {
            let mut attributes = 0;
            // SAFETY: only the attributes are asked for, and they are ours.
            checked(unsafe { SessionGetInfo(THIS_SESSION, ptr::null_mut(), &mut attributes) })?;
            Ok(attributes)
        }

        fn account_home(&self) -> Option<PathBuf> {
            let account = nix::unistd::User::from_uid(nix::unistd::Uid::effective());
            account.ok().flatten().map(|account| account.dir)
        }

        fn let_it_ask(&self, allowed: bool) -> Result<bool, i32> {
            let mut before = 0u8;
            // SAFETY: the place for the answer is ours. The other call takes a
            // plain value.
            checked(unsafe { SecKeychainGetUserInteractionAllowed(&mut before) })?;
            checked(unsafe { SecKeychainSetUserInteractionAllowed(u8::from(allowed)) })?;
            Ok(before != 0)
        }

        fn status(&self, keychain: &Path) -> Result<u32, i32> {
            let keychain = open(keychain)?;
            let mut status = 0;
            // SAFETY: the open Keychain and the place for its state are ours.
            checked(unsafe { SecKeychainGetStatus(keychain.0, &mut status) })?;
            Ok(status)
        }

        fn add(&self, keychain: &Path, name: Name<'_>, key: &[u8]) -> Result<(), i32> {
            let keychain = open(keychain)?;
            let attribute = |tag, text: &str| Attribute {
                tag,
                length: length(text.as_bytes()),
                data: text.as_ptr().cast_mut().cast(),
            };
            let mut attributes = [
                attribute(LABEL, name.label),
                attribute(SERVICE, name.service),
                attribute(ACCOUNT, name.account),
            ];
            let mut list = AttributeList {
                count: attributes.len() as u32,
                attributes: attributes.as_mut_ptr(),
            };
            let mut item = Owned(ptr::null_mut());
            // SAFETY: the list, the names and the key live through the call with
            // their exact lengths. No access object means the default one: only
            // the program that saves the key can read it without a question.
            checked(unsafe {
                SecKeychainItemCreateFromContent(
                    GENERIC_PASSWORD,
                    &mut list,
                    length(key),
                    key.as_ptr().cast(),
                    keychain.0,
                    ptr::null_mut(),
                    &mut item.0,
                )
            })
        }

        fn find(&self, keychain: &Path, name: Name<'_>) -> Result<Zeroizing<Vec<u8>>, i32> {
            find(keychain, name, true).map(|(key, _)| key)
        }

        fn delete(&self, keychain: &Path, name: Name<'_>) -> Result<(), i32> {
            let (_, item) = find(keychain, name, false)?;
            // SAFETY: the item that the call above returned.
            checked(unsafe { SecKeychainItemDelete(item.0) })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    /// macOS as these tests need it.
    struct Pretend(Mutex<Answers>);

    struct Answers {
        session: Result<u32, i32>,
        home: Option<PathBuf>,
        may_ask: bool,
        status: Result<u32, i32>,
        fails: Option<i32>,
        items: BTreeMap<String, Vec<u8>>,
        asked_of: Vec<PathBuf>,
    }

    impl Pretend {
        fn new() -> Self {
            Self(Mutex::new(Answers {
                session: Ok(SESSION_HAS_GRAPHIC_ACCESS),
                home: Some("/Users/alice".into()),
                may_ask: true,
                status: Ok(UNLOCKED | READABLE | WRITABLE),
                fails: None,
                items: BTreeMap::new(),
                asked_of: Vec::new(),
            }))
        }

        fn with<T>(&self, act: impl FnOnce(&mut Answers) -> T) -> T {
            act(&mut self.0.lock().unwrap())
        }

        fn item<T>(
            &self,
            keychain: &Path,
            name: Name<'_>,
            act: impl FnOnce(&mut BTreeMap<String, Vec<u8>>) -> Result<T, i32>,
        ) -> Result<T, i32> {
            assert_eq!(
                (name.label, name.service),
                ("ElastOS Home key", "org.elastos.runtime.home-key")
            );
            self.with(|answers| {
                assert!(!answers.may_ask, "macOS could ask the person");
                answers.asked_of.push(keychain.into());
                match answers.fails {
                    Some(status) => Err(status),
                    None => act(&mut answers.items),
                }
            })
        }
    }

    impl System for Pretend {
        fn session(&self) -> Result<u32, i32> {
            self.with(|answers| answers.session)
        }
        fn account_home(&self) -> Option<PathBuf> {
            self.with(|answers| answers.home.clone())
        }
        fn let_it_ask(&self, allowed: bool) -> Result<bool, i32> {
            self.with(|answers| Ok(std::mem::replace(&mut answers.may_ask, allowed)))
        }
        fn status(&self, _: &Path) -> Result<u32, i32> {
            self.with(|answers| {
                assert!(!answers.may_ask, "macOS could ask the person");
                answers.status
            })
        }
        fn add(&self, keychain: &Path, name: Name<'_>, key: &[u8]) -> Result<(), i32> {
            self.item(keychain, name, |items| {
                if items.contains_key(name.account) {
                    return Err(DUPLICATE_ITEM);
                }
                items.insert(name.account.into(), key.into());
                Ok(())
            })
        }
        fn find(&self, keychain: &Path, name: Name<'_>) -> Result<Zeroizing<Vec<u8>>, i32> {
            self.item(keychain, name, |items| {
                let key = items.get(name.account).ok_or(ITEM_NOT_FOUND)?;
                Ok(Zeroizing::new(key.clone()))
            })
        }
        fn delete(&self, keychain: &Path, name: Name<'_>) -> Result<(), i32> {
            self.item(keychain, name, |items| {
                items.remove(name.account).map(drop).ok_or(ITEM_NOT_FOUND)
            })
        }
    }

    #[test]
    fn a_key_goes_into_the_login_keychain_of_the_account_and_out_again() {
        let login = Login(Pretend::new());
        assert!(login.offered());
        let key = Key::new([5; 32]);
        login.create("one", &key).unwrap();
        assert!(login.read("one").unwrap() == key);
        assert_eq!(login.create("one", &key), Err(Trouble::Refused));
        login.remove("one").unwrap();
        login.remove("one").unwrap();
        assert_eq!(login.read("one").err(), Some(Trouble::Gone));
        login.0.with(|answers| {
            assert!(answers.may_ask, "what other parts of Home set comes back");
            let place = Path::new("/Users/alice/Library/Keychains/login.keychain-db");
            assert!(answers.asked_of.iter().all(|asked| asked == place));
            // A key of another length is not taken for a Home key.
            answers.items.insert("short".into(), vec![1; 31]);
        });
        assert_eq!(login.read("short").err(), Some(Trouble::Refused));
    }

    #[test]
    fn nobody_at_the_screen_or_no_account_means_no_keychain() {
        for session in [
            Ok(0),
            Ok(SESSION_IS_ROOT),
            Ok(SESSION_IS_ROOT | SESSION_HAS_GRAPHIC_ACCESS),
            Err(-60500),
        ] {
            let login = Login(Pretend::new());
            login.0.with(|answers| answers.session = session);
            assert!(!login.offered());
            assert_eq!(login.read("one").err(), Some(Trouble::Absent));
            assert_eq!(
                login.create("one", &Key::new([1; 32])),
                Err(Trouble::Absent)
            );
            login.0.with(|answers| assert!(answers.asked_of.is_empty()));
        }
        let login = Login(Pretend::new());
        login.0.with(|answers| answers.home = None);
        assert_eq!(login.read("one").err(), Some(Trouble::Absent));
    }

    #[test]
    fn the_state_of_the_keychain_is_checked_before_the_key() {
        for (status, trouble) in [
            (Ok(0), Trouble::Locked),
            (Ok(READABLE | WRITABLE), Trouble::Locked),
            (Ok(UNLOCKED), Trouble::Absent),
            (Ok(UNLOCKED | READABLE), Trouble::Absent),
            (Err(NO_SUCH_KEYCHAIN), Trouble::Absent),
            (Err(-1), Trouble::Silent),
        ] {
            let login = Login(Pretend::new());
            login.0.with(|answers| answers.status = status);
            assert_eq!(login.create("one", &Key::new([1; 32])), Err(trouble));
            login.0.with(|answers| {
                assert!(answers.asked_of.is_empty());
                assert!(answers.may_ask);
            });
        }
        // Reading needs no right to write.
        let login = Login(Pretend::new());
        login.create("one", &Key::new([1; 32])).unwrap();
        login
            .0
            .with(|answers| answers.status = Ok(UNLOCKED | READABLE));
        assert!(login.read("one").is_ok());
    }

    #[test]
    fn an_updated_program_is_refused_and_never_asks_the_person() {
        for (status, trouble) in [
            (INTERACTION_NOT_ALLOWED, Trouble::Refused),
            (AUTH_FAILED, Trouble::Refused),
            (USER_CANCELED, Trouble::Refused),
            (INTERACTION_REQUIRED, Trouble::Refused),
            (NOT_AVAILABLE, Trouble::Absent),
            (-34018, Trouble::Silent),
        ] {
            let login = Login(Pretend::new());
            login.0.with(|answers| answers.fails = Some(status));
            assert_eq!(login.read("one").err(), Some(trouble));
            assert_eq!(login.remove("one"), Err(trouble));
            login.0.with(|answers| assert!(answers.may_ask));
        }
    }
}
