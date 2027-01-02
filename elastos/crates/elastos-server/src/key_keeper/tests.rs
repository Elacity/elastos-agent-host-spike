//! The keeper as a process of its own, beside the test that plays Home.

use std::ffi::OsString;

const ARGUMENTS: &str = "ELASTOS_TEST_KEY_KEEPER";
const TEST: &str = "key_keeper::tests::the_test_program_as_keeper";
#[cfg(all(feature = "passphrase-unlock", target_os = "linux"))]
const RESTED: &str = "ELASTOS_TEST_KEY_KEEPER_RESTED";
/// The passphrase of every Home in the tests.
const PHRASE: &str = "test Home passphrase";

/// The library's tests start Homes in the test program, which has no `main` of
/// `elastos`. It becomes the keeper in this module's own test instead.
fn ask_the_test_program(command: &mut std::process::Command, arguments: &[OsString]) {
    command
        .args(["--exact", TEST, "--nocapture"])
        .env(ARGUMENTS, arguments.join(" ".as_ref()));
}

mod wallet;

/// The test program, as the keeper of a Home.
fn this_test_program() -> super::Program {
    super::Program {
        path: std::env::current_exe().unwrap(),
        tell: ask_the_test_program,
    }
}

/// The keeper of a Home that another module tests. It ends with this value.
pub(crate) struct Kept(std::sync::Arc<super::Keeper>, std::path::PathBuf);

/// From here on nothing in this process opens a key of the Home in this folder. A
/// Home that a test has opened is open again, with its keys there.
pub(crate) fn keep(home: &std::path::Path) -> Kept {
    use crate::home_key_custody::HomeKeyVault;
    let was_open = HomeKeyVault::is_unlocked(home);
    HomeKeyVault::lock(home);
    let keeper = super::Keeper::start(this_test_program(), home).unwrap();
    keeper.take_up();
    if was_open {
        let phrase = zeroize::Zeroizing::new(PHRASE.to_string());
        HomeKeyVault::unlock_existing(home, phrase, None).unwrap();
    }
    Kept(keeper, home.to_path_buf())
}

impl Drop for Kept {
    fn drop(&mut self) {
        crate::home_key_custody::HomeKeyVault::lock(&self.1);
        self.0.lay_down();
    }
}

/// Stops a child of this test, and returns when it stands still. A signal needs
/// a moment: on a busy computer the child may still answer a question meanwhile.
#[cfg(any(feature = "passphrase-unlock", feature = "product-bundle"))]
pub(crate) fn stop_child(child: u32) {
    // SAFETY: a plain signal to a child of the caller, and a wait for it.
    assert_eq!(unsafe { libc::kill(child as i32, libc::SIGSTOP) }, 0);
    let mut news = std::mem::MaybeUninit::<libc::siginfo_t>::zeroed();
    // Leaves the news of the stop, and of an end, to whoever waits for the child.
    let options = libc::WSTOPPED | libc::WNOWAIT;
    let told = unsafe { libc::waitid(libc::P_PID, child, news.as_mut_ptr(), options) };
    assert_eq!(told, 0, "{}", std::io::Error::last_os_error());
}

/// The account in the stand-in for Wallet, and its key.
pub(crate) const ACCOUNT: &str = "wallet:eip155:20:0x4242424242424242424242424242424242424242";
pub(crate) const COIN: &str = "4242424242424242424242424242424242424242424242424242424242424242";

/// What a person takes with their Kit, and what they bring back with it.
fn with_a_kit(request: &serde_json::Value) -> serde_json::Value {
    use elastos_wallet_contract::{
        WalletProviderOperationV2 as Operation, WalletProviderRequestV2, WalletProviderResponseV2,
        WalletResultV2, MANAGED_RECOVERY_SET_SCHEMA,
    };
    use serde_json::json;
    let bytes = serde_json::to_vec(request).unwrap();
    let asked = WalletProviderRequestV2::decode_at(&bytes, crate::auth::now_ts()).unwrap();
    let data = match &asked.operation {
        Operation::ExportManagedRecoverySet {} => json!({
            "schema": MANAGED_RECOVERY_SET_SCHEMA,
            "keys": [{"account_id": ACCOUNT, "recovery_key": {
                "schema": "elastos.wallet.recovery-key/v1",
                "account_id": ACCOUNT,
                "chain_namespace": "eip155:20",
                "address": "0x4242424242424242424242424242424242424242",
                "secret_type": "secp256k1_private_key_hex",
                "private_key_hex": COIN,
            }}],
        }),
        Operation::ImportManagedRecoverySet { recovery_set } => {
            let mut keys = recovery_set.keys.iter();
            let right = keys.all(|key| key.recovery_key["private_key_hex"] == COIN);
            json!({"imported": right, "accounts": [{"account_id": ACCOUNT}]})
        }
        _ => json!({"accounts": []}),
    };
    let answer = WalletProviderResponseV2::for_request(&asked, WalletResultV2::Ok { data });
    json!({"status": "ok", "data": answer})
}

/// A Wallet, and local apps whose files are at `LOCAL`.
struct Helpers;

const LOCAL: &str = "the files of local apps";

impl super::HelperStarts for Helpers {
    fn prepare_local_apps(&self, _: &std::path::Path) -> anyhow::Result<()> {
        Ok(())
    }
    fn other_local_apps_marker(&self, _: &std::path::Path) -> bool {
        false
    }
    fn bring_up_local_apps(
        &self,
        _: &std::path::Path,
        _: &[u8; 32],
    ) -> Result<elastos_runtime::provider::BridgeProviderConfig, String> {
        Ok(elastos_runtime::provider::BridgeProviderConfig {
            base_path: LOCAL.into(),
            ..Default::default()
        })
    }
    fn start(
        &self,
        helper: super::Helper,
        _: std::path::PathBuf,
        _: zeroize::Zeroizing<[u8; 32]>,
        config: Option<elastos_runtime::provider::BridgeProviderConfig>,
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<
                    Output = anyhow::Result<
                        std::sync::Arc<elastos_runtime::provider::ProviderBridge>,
                    >,
                > + Send,
        >,
    > {
        Box::pin(async move {
            let files = config.as_ref().map(|config| config.base_path.as_str());
            match (helper, files) {
                (super::Helper::Wallet, None) | (super::Helper::LocalApps, Some(LOCAL)) => {
                    Ok(wallet::stand_in())
                }
                _ => anyhow::bail!("no {helper:?} with {files:?} here"),
            }
        })
    }
}

#[test]
fn the_test_program_as_keeper() {
    if let Ok(arguments) = std::env::var(ARGUMENTS) {
        let arguments = arguments.split(' ').map(OsString::from);
        super::keep::be_the_keeper(arguments, std::sync::Arc::new(Helpers)).unwrap();
        #[cfg(all(feature = "passphrase-unlock", target_os = "linux"))]
        if let Some(file) = std::env::var_os(RESTED) {
            std::fs::write(file, crate::rest::watching().to_string()).unwrap();
        }
    }
}

#[cfg(feature = "passphrase-unlock")]
mod beside_home {
    use std::io::Write as _;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use elastos_identity::{KeyRef, Person, Sealing, Signable};
    use zeroize::Zeroizing;

    use super::super::home::Keeper;
    use super::super::{token, What};
    use super::PHRASE;
    use crate::auth::{self, FilesKey as _, RootDataKey};
    use crate::home_key_custody::{
        HomeKeyState, HomeKeyVault, HomeLockedError, HomePassphraseMismatch,
    };

    pub(super) const ADA: &str = "person:local:ada";

    fn phrase() -> Zeroizing<String> {
        Zeroizing::new(PHRASE.to_string())
    }

    /// A Home with an owner's protected root, closed, and then with a keeper.
    pub(super) struct Home {
        folder: tempfile::TempDir,
        keeper: Option<Arc<Keeper>>,
    }

    impl Home {
        fn new() -> Self {
            use std::os::unix::fs::PermissionsExt as _;
            let folder = tempfile::tempdir().unwrap();
            let dir = folder.path();
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).unwrap();
            elastos_identity::load_or_create_did(dir).unwrap();
            HomeKeyVault::unlock_with_kek(dir, phrase()).unwrap();
            auth::store_test_principal_root_protection(dir, ADA);
            HomeKeyVault::lock(dir);
            Self {
                folder,
                keeper: None,
            }
        }

        /// As an update finds a Home whose owner has not set a passphrase.
        pub(super) fn without_passphrase() -> Self {
            let home = Self::new();
            let dir = home.dir();
            home.unlock();
            let archive = HomeKeyVault::archive_key(dir).unwrap();
            HomeKeyVault::lock(dir);
            let plain = home.old_key_file();
            std::fs::remove_file(plain.with_extension("key.enc")).unwrap();
            let mut file = crate::auth_state_files::open_new_secret_file(&plain).unwrap();
            std::io::Write::write_all(&mut file, archive.as_slice()).unwrap();
            assert!(matches!(
                HomeKeyVault::inspect(dir).unwrap(),
                HomeKeyState::NoPassphrase(_)
            ));
            home
        }

        fn old_key_file(&self) -> PathBuf {
            self.dir().join("ElastOS/System/Auth/recovery-archive.key")
        }

        /// The Wallet's key as an older version wrote it.
        pub(super) fn old_wallet_key(&self) {
            let path = self
                .dir()
                .join("ElastOS/SystemServices/Wallet/wallet-key.hex");
            let mut folders = std::fs::DirBuilder::new();
            std::os::unix::fs::DirBuilderExt::mode(folders.recursive(true), 0o700);
            folders.create(path.parent().unwrap()).unwrap();
            let mut file = crate::auth_state_files::open_new_secret_file(&path).unwrap();
            writeln!(file, "{}", hex::encode([5; 32])).unwrap();
        }

        pub(super) fn kept() -> Self {
            let mut home = Self::new();
            home.keep();
            home
        }

        pub(super) fn dir(&self) -> &Path {
            self.folder.path()
        }

        pub(super) fn keep(&mut self) {
            let keeper = Keeper::start(super::this_test_program(), self.dir()).unwrap();
            keeper.take_up();
            self.keeper = Some(keeper);
        }

        pub(super) fn keeper(&self) -> &Arc<Keeper> {
            self.keeper.as_ref().unwrap()
        }

        /// From here on this process has the keys itself, as without a keeper.
        fn end_keeper(&mut self) {
            HomeKeyVault::lock(self.dir());
            self.keeper.take().unwrap().lay_down();
        }

        pub(super) fn unlock(&self) {
            HomeKeyVault::unlock_existing(self.dir(), phrase(), None).unwrap();
        }

        fn note(&self) -> (String, String, PathBuf) {
            let root = auth::principal_localhost_root(ADA);
            let uri = format!("{root}/notes.md");
            let path =
                elastos_common::localhost::rooted_localhost_fs_path(self.dir(), &uri).unwrap();
            (root, uri, path)
        }

        fn write(&self, text: &[u8]) -> anyhow::Result<()> {
            let (root, uri, path) = self.note();
            auth::write_protected_principal_root_object(self.dir(), ADA, &root, &uri, &path, text)
        }

        fn read(&self) -> anyhow::Result<Vec<u8>> {
            let (root, uri, path) = self.note();
            auth::read_principal_root_object(self.dir(), ADA, &root, &uri, &path)
        }
    }

    impl Drop for Home {
        fn drop(&mut self) {
            if let Some(keeper) = self.keeper.take() {
                HomeKeyVault::lock(self.dir());
                keeper.lay_down();
            }
        }
    }

    pub(super) fn until(what: &str, mut done: impl FnMut() -> bool) {
        let end = Instant::now() + Duration::from_secs(30);
        while !done() {
            assert!(Instant::now() < end, "{what}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn a_home_signs_without_its_key() {
        let mut home = Home::new();
        let did = elastos_identity::runtime_did(home.dir()).unwrap();
        home.keep();
        // Nothing in this process opens the key any more.
        assert!(elastos_identity::load_or_create_did(home.dir()).is_err());
        assert!(elastos_identity::load_or_create_device_key(home.dir()).is_err());
        let signer = elastos_identity::runtime_signer(home.dir()).unwrap();
        assert!(signer.did() == did && signer.key_here().is_none());

        // A row of the record, as every sign-in writes it.
        let event = auth::sign_audit_event(
            home.dir(),
            elastos_runtime::auth::RuntimeAuditEventV1 {
                schema: elastos_runtime::auth::RuntimeAuditEventV1::SCHEMA.to_string(),
                event_id: "audit:test".into(),
                event_type: "test".into(),
                principal_id: Some(ADA.into()),
                proof_binding_id: None,
                session_id: None,
                challenge_id: None,
                capsule_id: None,
                result: "ok".into(),
                reason: "test".into(),
                occurred_at: 1,
                signer_did: None,
                signature: None,
            },
        )
        .unwrap();
        assert_eq!(event.signer_did.as_deref(), Some(did.as_str()));
        auth::append_audit_event(home.dir(), event).unwrap();
        auth::verify_auth_audit_chain_ready(home.dir()).unwrap();

        // What is not in the list, or is about somebody else.
        let sign = |signer: &elastos_identity::DidSigner, domain, payload: &[u8]| {
            signer.sign(Signable::Domain { domain, payload })
        };
        assert!(sign(&signer, "elastos.release.head.v1", b"{}").is_err());
        let about_ben = br#"{"principal_id":"person:local:ben"}"#;
        assert!(sign(&signer.for_person(ADA), "elastos.audit.event.v1", about_ben).is_err());
        let digest = Signable::Carrier(&[7; 32]);
        assert!(signer.sign(digest).is_err());

        // The stored sign-in keys open and close there.
        let identity = || elastos_identity::IdentityManager::new(home.dir().to_path_buf());
        assert!(identity().unwrap().credentials().is_empty());
        let holder = elastos_identity::key_holder(home.dir()).unwrap();
        let sealed = holder.seal_credentials(b"sign-ins").unwrap();
        assert!(!sealed.windows(8).any(|part| part == b"sign-ins"));
        assert_eq!(&holder.open_credentials(&sealed).unwrap()[..], b"sign-ins");
        assert_eq!(elastos_identity::load_nickname(home.dir()).unwrap(), None);
    }

    #[test]
    fn files_open_only_while_the_home_is_open_and_stay_as_they_were() {
        let mut home = Home::new();
        HomeKeyVault::unlock_existing(home.dir(), phrase(), None).unwrap();
        home.write(b"written the old way").unwrap();
        HomeKeyVault::lock(home.dir());
        home.keep();

        assert!(home.read().unwrap_err().is::<HomeLockedError>());
        assert!(home.write(b"x").unwrap_err().is::<HomeLockedError>());
        let wrong = Zeroizing::new("wrong Home passphrase".to_string());
        let refused = HomeKeyVault::unlock_existing(home.dir(), wrong, None).unwrap_err();
        assert!(refused.is::<HomePassphraseMismatch>(), "{refused:#}");
        assert!(!HomeKeyVault::is_unlocked(home.dir()));

        home.unlock();
        assert!(matches!(
            HomeKeyVault::inspect(home.dir()).unwrap(),
            HomeKeyState::Kept { passphrase: true }
        ));
        // Neither the passphrase key nor the archive key is here.
        assert!(HomeKeyVault::passphrase_kek(home.dir()).is_err());
        assert!(HomeKeyVault::archive_key(home.dir()).is_err());
        assert_eq!(home.read().unwrap(), b"written the old way");
        home.write(b"written the new way").unwrap();

        // What stands in for the key says which key it is, and dies with the lock.
        let (root, ..) = home.note();
        let protection = auth::load_principal_root_protection(home.dir(), ADA, &root)
            .unwrap()
            .unwrap();
        let key = auth::principal_root_data_key_from_protection(home.dir(), &protection).unwrap();
        assert!(key.here().is_err() && key.key_id() == protection.data_key_id);
        let expected = auth::PrincipalRootObjectExpectation {
            principal_id: ADA,
            localhost_root: &root,
            object_uri: &home.note().1,
            data_key_id: Some(&protection.data_key_id),
        };
        let sealed = std::fs::read(home.note().2).unwrap();
        assert_eq!(
            &key.open(&expected, &sealed).unwrap()[..],
            b"written the new way"
        );
        // Not for another person, and not for a file of another name.
        for other in [
            auth::PrincipalRootObjectExpectation {
                principal_id: "person:local:ben",
                ..expected
            },
            auth::PrincipalRootObjectExpectation {
                object_uri: &format!("{root}/other.md"),
                ..expected
            },
        ] {
            assert!(key.open(&other, &sealed).is_err());
        }
        HomeKeyVault::lock(home.dir());
        assert!(key.open(&expected, &sealed).is_err());
        home.unlock();
        assert!(key.open(&expected, &sealed).is_err(), "it is an old word");
        assert_eq!(home.read().unwrap(), b"written the new way");

        // The way back: the program without a keeper reads the same Home.
        home.end_keeper();
        HomeKeyVault::unlock_existing(home.dir(), phrase(), None).unwrap();
        assert_eq!(home.read().unwrap(), b"written the new way");
        HomeKeyVault::lock(home.dir());
    }

    /// The keeper asks the key store of this computer itself, and it gives the Home
    /// another passphrase. No key of the Home comes to the process of its pages.
    #[test]
    fn the_key_store_and_a_new_passphrase_are_the_keepers_work() {
        use crate::home_key_custody::StoreOfKeeper;
        use crate::home_key_slot::{self as slot, Problem};
        let home = Home::kept();
        let dir = home.dir();
        home.unlock();
        home.write(b"a note").unwrap();
        let open_by_store = || {
            HomeKeyVault::lock(dir);
            HomeKeyVault::unlock_existing(dir, StoreOfKeeper, None)
        };
        let problem = |result: anyhow::Result<()>| {
            let error = result.expect_err("the store opened Home");
            *error.downcast_ref::<Problem>().expect("another refusal")
        };
        let mismatch = |result: anyhow::Result<()>| {
            let error = result.expect_err("another passphrase was taken");
            assert!(error.is::<HomePassphraseMismatch>(), "{error:#}");
        };
        let (yes, no) = (|| Ok(()), || anyhow::bail!("Home owner changed"));
        let next = || Zeroizing::new("another Home passphrase".to_string());

        assert_eq!(problem(open_by_store()), Problem::Off);
        mismatch(slot::check(dir, next()));
        mismatch(slot::let_open(dir, next(), &yes));
        let refused = slot::let_open(dir, phrase(), &no).unwrap_err();
        assert!(refused.to_string().contains("Home owner changed"));
        assert!(!slot::state(dir).on);

        slot::let_open(dir, phrase(), &yes).unwrap();
        assert!(slot::state(dir).on && slot::state(dir).problem.is_none());
        open_by_store().unwrap();
        assert_eq!(home.read().unwrap(), b"a note");
        assert!(HomeKeyVault::passphrase_kek(dir).is_err());

        mismatch(HomeKeyVault::set_new_passphrase(
            dir,
            Some(next()),
            next(),
            &yes,
        ));
        assert!(HomeKeyVault::set_new_passphrase(dir, Some(phrase()), next(), &no).is_err());
        slot::check(dir, phrase()).unwrap();
        HomeKeyVault::set_new_passphrase(dir, Some(phrase()), next(), &yes).unwrap();
        assert_eq!(home.read().unwrap(), b"a note", "Home stays open");
        mismatch(slot::check(dir, phrase()));

        // The store has the key from before until the new passphrase opened Home.
        assert_eq!(problem(open_by_store()), Problem::Stale);
        HomeKeyVault::unlock_existing(dir, next(), None).unwrap();
        slot::renew_open(dir);
        open_by_store().unwrap();
        assert_eq!(home.read().unwrap(), b"a note");

        assert!(!slot::turn_off(dir).unwrap(), "the store kept an entry");
        assert!(!slot::state(dir).on);
        assert_eq!(problem(open_by_store()), Problem::Off);
    }

    /// Home cannot know what a keeper wrote before it ended, so it does not say that
    /// nothing changed. One of the two passphrases opens everything.
    #[test]
    fn a_keeper_that_ends_in_the_middle_of_a_new_passphrase_leaves_no_false_answer() {
        let home = Home::kept();
        let dir = home.dir();
        home.unlock();
        home.write(b"a note").unwrap();
        let next = Zeroizing::new("another Home passphrase".to_string());
        let end = || {
            let first = home.keeper().process().unwrap();
            // SAFETY: the keeper is a child of this test.
            assert_eq!(unsafe { libc::kill(first as i32, libc::SIGKILL) }, 0);
            Ok(())
        };
        let changed = HomeKeyVault::set_new_passphrase(dir, Some(phrase()), next.clone(), &end);
        assert_eq!(
            changed.unwrap_err().to_string(),
            auth::archive_custody::CHANGE_UNSURE
        );
        until("the Home stayed open without its keys", || {
            !HomeKeyVault::is_unlocked(dir)
        });
        let opens = |with| HomeKeyVault::unlock_existing(dir, with, None).is_ok();
        assert!(opens(phrase()) || opens(next));
        assert_eq!(home.read().unwrap(), b"a note");
    }

    #[test]
    fn a_keeper_that_ends_locks_the_home_and_has_a_successor() {
        let home = Home::kept();
        home.unlock();
        home.write(b"before").unwrap();
        let first = home.keeper().process().unwrap();
        // SAFETY: the keeper is a child of this test.
        assert_eq!(unsafe { libc::kill(first as i32, libc::SIGKILL) }, 0);
        // Nobody has to ask anything for this.
        until("the Home stayed open without its keys", || {
            !HomeKeyVault::is_unlocked(home.dir())
        });
        until("nobody took the place of the keeper", || {
            home.keeper().process().is_some_and(|now| now != first)
        });
        until("nobody was told that the open Home closed", || {
            home.keeper().take_lost_open()
        });
        assert!(!home.keeper().take_lost_open());
        let signer = elastos_identity::runtime_signer(home.dir()).unwrap();
        let state = br#"{"schema":"elastos.audit.chain-state/v1"}"#;
        let what = Signable::Domain {
            domain: "elastos.audit.chain-state.v1",
            payload: state,
        };
        signer.sign(what).unwrap();
        assert!(home.read().unwrap_err().is::<HomeLockedError>());
        home.unlock();
        assert_eq!(home.read().unwrap(), b"before");
    }

    /// Home brings the files of local apps up once, at its start. Their helper works
    /// again after the keeper that did it has ended.
    #[test]
    fn local_apps_go_on_with_the_next_keeper() {
        use super::super::Helper;
        let home = Home::kept();
        let starts = || home.keeper().start_helper(Helper::LocalApps, None);
        let what = What::LocalApps {
            step: super::super::LocalAppsStep::BringUp,
        };
        home.keeper().ask_for_test(Person::Home, what).unwrap();
        assert!(starts().unwrap().is_some());
        let first = home.keeper().process().unwrap();
        // SAFETY: the keeper is a child of this test.
        assert_eq!(unsafe { libc::kill(first as i32, libc::SIGKILL) }, 0);
        until("nobody took the place of the keeper", || {
            home.keeper().process().is_some_and(|now| now != first)
        });
        assert!(starts().unwrap().is_some());
    }

    /// The word that a keeper has ended comes a moment later. It ends the keys that
    /// this keeper had, and not the Home that a person has opened again since then.
    #[test]
    fn the_end_of_a_keeper_closes_no_home_that_the_next_one_opened() {
        let home = Home::kept();
        home.unlock();
        home.write(b"a note").unwrap();
        let first = home.keeper().process().unwrap();
        // SAFETY: the keeper is a child of this test.
        assert_eq!(unsafe { libc::kill(first as i32, libc::SIGKILL) }, 0);
        until("nobody was told that the open Home closed", || {
            home.keeper().take_lost_open()
        });
        until("nobody took the place of the keeper", || {
            home.keeper().process().is_some_and(|now| now != first)
        });
        home.unlock();
        HomeKeyVault::lost(home.dir(), 1);
        assert_eq!(home.read().unwrap(), b"a note");
        assert!(!home.keeper().take_lost_open());
        HomeKeyVault::lost(home.dir(), 2);
        assert!(!HomeKeyVault::is_unlocked(home.dir()));
        assert!(home.keeper().take_lost_open());
    }

    /// The keeper ends when it has published a Home and the program of Home has not
    /// yet. Nobody finds this Home open: its keys are gone.
    #[test]
    fn a_home_that_opens_while_its_keeper_ends_stays_closed() {
        let home = Arc::new(Home::kept());
        let dir = home.dir().to_path_buf();
        let candidate = HomeKeyVault::wallet_candidate(&dir, phrase(), &|| Ok(())).unwrap();
        let ending = Arc::clone(&home);
        crate::home_key_custody::AFTER_PUBLISH.set(Some(Box::new(move || {
            let first = ending.keeper().process().unwrap();
            // SAFETY: the keeper is a child of this test.
            assert_eq!(unsafe { libc::kill(first as i32, libc::SIGKILL) }, 0);
            until("nobody took the place of the keeper", || {
                let now = ending.keeper().process();
                now.is_some_and(|now| now != first)
            });
            // What hears of the end has looked by now.
            std::thread::sleep(Duration::from_millis(300));
        })));
        let opened = candidate.publish_wallet(&dir, || Ok("a session".into()));
        opened.unwrap();
        until("the Home stayed open without its keys", || {
            !HomeKeyVault::is_unlocked(&dir)
        });
        home.unlock();
        home.write(b"a note").unwrap();
        assert_eq!(home.read().unwrap(), b"a note");
    }

    /// Home hears of the end of a helper only when it asks. Whoever opens Home after
    /// that has their Wallet, whether it went with its keeper or alone, and whether
    /// Home was open then or closed.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_wallet_that_has_ended_is_there_when_its_person_opens_home() {
        use crate::wallet_key_custody as wallet;
        use elastos_runtime::provider::{CapsuleProvider, ProviderRegistry};
        use serde_json::json;
        let home = tokio::task::spawn_blocking(Home::kept).await.unwrap();
        let dir = home.dir();
        let registry = Arc::new(ProviderRegistry::new());
        let bridge = crate::key_keeper::helper_of(dir, crate::key_keeper::Helper::Wallet);
        let bridge = bridge.unwrap().unwrap();
        let provider = CapsuleProvider::with_scheme(Arc::clone(&bridge), "wallet");
        let registered = registry.register_sub_provider("wallet", Arc::new(provider));
        registered.await.unwrap();
        wallet::remember_wallet_bridge(dir, bridge);

        let open = async || {
            let (dir, registry) = (dir.to_path_buf(), Arc::clone(&registry));
            let opened = tokio::task::spawn_blocking(move || {
                let owner = || Ok((ADA.to_string(), "session".to_string()));
                wallet::open_home_wallet(&dir, Some(&registry), phrase(), None, &|| Ok(()), owner)
            });
            opened.await.unwrap().unwrap();
        };
        let works = async || {
            let answer = registry.send_raw("wallet", &json!({"op": "sign"})).await;
            answer.is_ok_and(|answer| answer["status"] == "ok")
        };
        let lock = async || {
            wallet::lock_home_wallet(dir, Some(&registry))
                .await
                .unwrap()
        };
        for (goes, while_open) in [
            ("the keeper", true),
            ("the keeper", false),
            ("the wallet", true),
            ("the wallet", false),
        ] {
            let what = format!("{goes} ended, Home was open: {while_open}");
            open().await;
            assert!(works().await, "before {what}");
            if !while_open {
                lock().await;
            }
            if goes == "the keeper" {
                let first = home.keeper().process().unwrap();
                // SAFETY: the keeper is a child of this test.
                assert_eq!(unsafe { libc::kill(first as i32, libc::SIGKILL) }, 0);
                until("nobody took the place of the keeper", || {
                    home.keeper().process().is_some_and(|now| now != first)
                });
            } else {
                let end = registry.send_raw("wallet", &json!({"op": "end"})).await;
                assert!(end.is_err(), "{end:?}");
            }
            if while_open && goes == "the keeper" {
                until("nobody was told that the open Home closed", || {
                    home.keeper().take_lost_open()
                });
                let locked = wallet::lock_after_loss(dir, Some(Arc::clone(&registry)));
                locked.await.expect(&what);
            } else if while_open {
                lock().await;
            }
            assert!(!wallet::lock_is_unfinished(dir), "{what}");
            open().await;
            assert_eq!(wallet::closed_reason(dir), None, "{what}");
            assert!(works().await, "{what}");
            lock().await;
            assert!(!works().await, "{what}: a lock left the Wallet open");
        }
    }

    #[test]
    fn a_question_in_the_middle_of_a_keepers_end_is_answered_by_the_next() {
        let home = Home::kept();
        let signer = elastos_identity::runtime_signer(home.dir()).unwrap();
        let first = home.keeper().process().unwrap();
        super::stop_child(first);
        let asked = std::thread::spawn(move || {
            signer.sign(Signable::Domain {
                domain: "elastos.audit.chain-state.v1",
                payload: br#"{"schema":"elastos.audit.chain-state/v1"}"#,
            })
        });
        until("the question was not on its way", || home.keeper().busy());
        // SAFETY: the keeper is a child of this test.
        assert_eq!(unsafe { libc::kill(first as i32, libc::SIGKILL) }, 0);
        asked.join().unwrap().unwrap();
    }

    #[test]
    fn many_questions_at_once_wait_for_each_other_and_all_get_answers() {
        let home = Home::kept();
        home.unlock();
        let large = vec![b'x'; 8 * 1024 * 1024];
        home.write(&large).unwrap();
        let answered = AtomicUsize::new(0);
        let signer = elastos_identity::runtime_signer(home.dir()).unwrap();
        std::thread::scope(|threads| {
            for _ in 0..12 {
                threads.spawn(|| {
                    assert!(home.read().unwrap() == large);
                    answered.fetch_add(1, Ordering::SeqCst);
                });
            }
            for _ in 0..40 {
                threads.spawn(|| {
                    for _ in 0..25 {
                        let what = Signable::Domain {
                            domain: "elastos.audit.chain-state.v1",
                            payload: br#"{"schema":"elastos.audit.chain-state/v1"}"#,
                        };
                        signer.sign(what).unwrap();
                        answered.fetch_add(1, Ordering::SeqCst);
                    }
                });
            }
        });
        assert_eq!(answered.into_inner(), 12 + 40 * 25);
        assert_eq!(home.read().unwrap().len(), large.len());
    }

    #[test]
    fn a_kit_shows_its_phrase_only_to_the_person_who_takes_it() {
        let mut home = Home::kept();
        home.unlock();
        let root = auth::principal_localhost_root(ADA);
        let kit = auth::new_recovery_kit(home.dir(), ADA, &root, 5).unwrap();
        elastos_runtime::auth::validate_recovery_kit(&kit).unwrap();
        assert!(token::from_phrase(&kit.recovery_phrase).is_some());
        let key = auth::verify_recovery_kit_material(&kit).unwrap();
        assert_eq!(key.key_id(), kit.data_key_id);
        let stored = auth::recovery_archive_from_kit(home.dir(), &kit).unwrap();
        let again = auth::stored_recovery_kit(home.dir(), ADA, &stored).unwrap();
        assert!(auth::same_kit(&again, &kit) && again != kit);
        assert!(auth::stored_recovery_kit(home.dir(), "person:local:ben", &stored).is_err());

        let record = |kit: &elastos_runtime::auth::RecoveryKitV1| {
            serde_json::json!({
                "schema": "elastos.full-recovery-bundle/v1",
                "bundle_id": "bundle:test", "principal_id": ADA, "localhost_root": root,
                "data_kit": kit, "wallet_recovery_keys": [], "created_at": 5,
            })
        };
        let taken = auth::hand_over(home.dir(), ADA, record(&kit).into(), None).unwrap();
        let phrase = taken["data_kit"]["recovery_phrase"].as_str().unwrap();
        assert_eq!(phrase.split('-').count(), 10);
        let sealed =
            auth::hand_over(home.dir(), ADA, record(&kit).into(), Some("a password")).unwrap();
        assert!(!sealed.to_string().contains(phrase));
        // Nobody takes the Kit of another person, and a text of theirs stays one.
        let ben = auth::hand_over(home.dir(), "person:local:ben", record(&kit).into(), None);
        assert!(ben.is_err());
        let mut named = record(&kit);
        named["people_identity"] = serde_json::json!({
            "display_name": "kept|a|seed|v1|c|d", "about": kit.recovery_phrase,
        });
        let texts = named["people_identity"].clone();
        let named = auth::hand_over(home.dir(), ADA, named.into(), None).unwrap();
        assert_eq!(named["people_identity"], texts);
        assert_eq!(named["data_kit"]["recovery_phrase"], phrase);
        // Brought back, open or under the password: the same record, without it.
        for (bundle, package) in [(Some(&*taken), None), (None, Some(&*sealed))] {
            let password = package.map(|_| "a password");
            let (back, digest) = auth::take_back(home.dir(), bundle, package, password).unwrap();
            assert!(!back.to_string().contains(phrase));
            let (_, plain) =
                crate::api::auth_gateway::opened_from_person(Some(&taken), None, None).unwrap();
            assert_eq!(digest, plain);
            let kit = serde_json::from_value(back["data_kit"].clone()).unwrap();
            auth::verify_recovery_kit_material(&kit).unwrap();
        }
        // A person's own Kit works without a keeper.
        let own: elastos_runtime::auth::RecoveryKitV1 =
            serde_json::from_value(taken["data_kit"].clone()).unwrap();
        home.end_keeper();
        assert!(auth::verify_recovery_kit_material(&own)
            .unwrap()
            .here()
            .is_ok());
    }

    /// Without this nobody gets a Recovery Kit out of a Home whose keys are in a
    /// process of their own: each kit takes the backups of a Creator along.
    #[test]
    fn a_creators_backups_go_into_the_kit_without_the_key() {
        use crate::protected_content_runtime as creators;
        let mut home = Home::kept();
        home.unlock();
        let out = creators::export_creator_recovery_wraps_with_budget(home.dir(), ADA, 1 << 20);
        assert_eq!(out.unwrap(), Vec::<serde_json::Value>::new());
        creators::a_backup_goes_out_as_it_came(home.dir(), ADA);
        // Nobody else's, and nothing while the Home is closed.
        let root = auth::principal_localhost_root(ADA);
        let kit = auth::new_recovery_kit(home.dir(), ADA, &root, 5).unwrap();
        let key = auth::recovery_kit_data_key(&kit).unwrap();
        assert!(key.here().is_err(), "the key is here");
        let ask = |person: &str| key.creator_public_key(person, &root);
        assert!(ask(ADA).is_ok());
        HomeKeyVault::lock(home.dir());
        assert!(ask(ADA).is_err());
        // The same backups without a keeper.
        home.unlock();
        home.end_keeper();
        home.unlock();
        let out = creators::export_creator_recovery_wraps_with_budget(home.dir(), ADA, 1 << 20);
        assert_eq!(out.unwrap().len(), 1);
    }

    /// What Creator does with the key of a person's files gives the same answers
    /// wherever that key is.
    #[test]
    fn a_published_key_is_wrapped_and_checked_without_the_key_of_the_files() {
        use elastos_protected_content_contracts::{CanonicalContract as _, Digest32};
        use elastos_protected_content_custody as custody;
        let home = Home::kept();
        home.unlock();
        let root = auth::principal_localhost_root(ADA);
        let kit = auth::new_recovery_kit(home.dir(), ADA, &root, 5).unwrap();
        let kept = auth::verify_recovery_kit_material(&kit).unwrap();
        assert!(kept.here().is_err());
        let record = serde_json::json!({ "data_kit": kit });
        let taken = auth::hand_over(home.dir(), ADA, record.into(), None).unwrap();
        let own: elastos_runtime::auth::RecoveryKitV1 =
            serde_json::from_value(taken["data_kit"].clone()).unwrap();
        let own = auth::verify_recovery_kit_material(&own).unwrap();
        assert!(own.here().is_ok());

        let public = kept.creator_public_key(ADA, &root).unwrap();
        assert!(public == own.creator_public_key(ADA, &root).unwrap());
        let (mut sealer, prefix) = custody::PayloadSealerV1::open("text/plain", 1).unwrap();
        sealer.seal_chunk(0, b"x").unwrap();
        let sealed = sealer.finish_unprovisioned().unwrap();
        let commitment = Digest32::new(prefix[prefix.len() - 32..].try_into().unwrap());
        let wrap =
            custody::wrap_creator_backup_cek_with_os_rng(sealed.content_key(), commitment, &public)
                .unwrap();
        let (mint, bytes) = (Digest32::new([5; 32]), wrap.canonical_bytes().unwrap());
        for key in [&kept, &own] {
            assert!(key
                .opens_creator_wrap(ADA, &root, commitment, &wrap)
                .unwrap());
            for (person, about) in [
                ("person:local:ben", commitment),
                (ADA, Digest32::new([6; 32])),
            ] {
                assert!(!key.opens_creator_wrap(person, &root, about, &wrap).unwrap());
            }
        }
        let mark = |key: &RootDataKey, person| key.creator_wrap_mark(person, &root, mint, &bytes);
        assert_eq!(mark(&kept, ADA).unwrap(), mark(&own, ADA).unwrap());
        assert_ne!(
            mark(&kept, "person:local:ben").unwrap(),
            mark(&own, ADA).unwrap()
        );

        // "Nobody could look" is not "it does not open".
        HomeKeyVault::lock(home.dir());
        assert!(kept
            .opens_creator_wrap(ADA, &root, commitment, &wrap)
            .is_err());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_keeper_gives_memory_back_at_rest() {
        static FILE: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
        let home = Home::new();
        let file = FILE.get_or_init(|| home.dir().join("rested"));
        let program = super::super::Program {
            path: std::env::current_exe().unwrap(),
            tell: |command, arguments| {
                super::ask_the_test_program(command, arguments);
                command.env(super::RESTED, FILE.get().unwrap());
            },
        };
        Keeper::start(program, home.dir()).unwrap().lay_down();
        assert_eq!(std::fs::read_to_string(file).unwrap(), "true");
    }

    /// Only a later version can bring these back. The person reads that, and not that
    /// their password is wrong.
    /// As on a system where Home cannot keep other programs out of its keeper.
    #[test]
    fn a_keeper_that_others_could_read_opens_no_key_and_says_why() {
        let home = Home::new();
        let program = super::super::Program {
            path: std::env::current_exe().unwrap(),
            tell: |command, arguments| {
                super::ask_the_test_program(command, arguments);
                command.env(super::super::keep::STAYS_OPEN, "1");
            },
        };
        let refused = Keeper::start(program, home.dir()).err().unwrap();
        let refused = format!("{refused:#}");
        assert!(refused.contains("stays readable"), "{refused}");
    }

    #[test]
    fn a_kit_of_a_later_version_says_so_through_the_keeper() {
        use crate::api::recovery_note::KitOfALaterVersion;
        let home = Home::kept();
        let root = auth::principal_localhost_root(ADA);
        let ours = "elastos.full-recovery-bundle.package/v1";
        let package = serde_json::json!({
            "schema": ours, "principal_id": ADA, "localhost_root": root,
            "bundle_id": "bundle:test",
            "protection": {"cipher": "aes-256-gcm", "kdf": "argon2id"},
        });
        let later = "elastos.full-recovery-bundle.package/v2";
        for (path, value) in [
            ("/schema", later),
            ("/protection/cipher", "of-tomorrow"),
            ("/protection/kdf", "of-tomorrow"),
        ] {
            for named in [true, false] {
                let mut package = package.clone();
                *package.pointer_mut(path).unwrap() = value.into();
                if !named && path == "/schema" {
                    package.as_object_mut().unwrap().remove("principal_id");
                }
                let refused = auth::take_back(home.dir(), None, Some(&package), Some("a password"));
                let error = refused.err().unwrap();
                assert!(error.is::<KitOfALaterVersion>(), "{path}: {error:#}");
            }
        }
        // One of this version that is damaged is no later one.
        let refused = auth::take_back(home.dir(), None, Some(&package), Some("a password"));
        assert!(!refused.err().unwrap().is::<KitOfALaterVersion>());
    }

    #[test]
    fn a_seed_in_a_protected_file_is_only_named_to_home() {
        let mut home = Home::kept();
        home.unlock();
        let (root, ..) = home.note();
        let uri = format!("{root}/.AppData/ElastOS/Profile/profile-authority.json");
        let path = elastos_common::localhost::rooted_localhost_fs_path(home.dir(), &uri).unwrap();
        let (seed, signer) = auth::new_signing_seed(home.dir(), auth::SeedOf::Profile).unwrap();
        assert!(token::is_token(&seed) && signer.key_here().is_none());
        let document = serde_json::json!({
            "schema": "elastos.profile-document/v1", "profile_did": signer.did(),
        });
        let document = serde_json::to_vec(&document).unwrap();
        let what = Signable::Domain {
            domain: "elastos.profile-document.v1",
            payload: &document,
        };
        signer.for_person(signer.did()).sign(what).unwrap();
        // It signs its own Profile and nothing for Home.
        let state = br#"{"schema":"elastos.audit.chain-state/v1"}"#;
        assert!(signer
            .sign(Signable::Domain {
                domain: "elastos.audit.chain-state.v1",
                payload: state,
            })
            .is_err());

        // What a person calls themselves is their text, whatever it looks like.
        let name = "kept|a|seed|v1|c|d";
        assert!(token::is_token(name));
        let bundle = serde_json::json!({
            "profile_signing_seed_hex": &*seed, "display_name": name, "also": [&*seed],
        });
        let bytes = serde_json::to_vec(&bundle).unwrap();
        let write = |bytes: &[u8]| {
            auth::write_protected_principal_root_object(home.dir(), ADA, &root, &uri, &path, bytes)
        };
        let mut folders = std::fs::DirBuilder::new();
        std::os::unix::fs::DirBuilderExt::mode(folders.recursive(true), 0o700);
        folders.create(path.parent().unwrap()).unwrap();
        write(&bytes).unwrap();
        let read = |dir: &Path| {
            let bytes = auth::read_principal_root_object(dir, ADA, &root, &uri, &path).unwrap();
            let record: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(record["display_name"], name);
            // The word goes into no other place than its own.
            assert_eq!(record["also"][0], *seed);
            record["profile_signing_seed_hex"]
                .as_str()
                .unwrap()
                .to_string()
        };
        let named = read(home.dir());
        assert!(token::is_token(&named));
        assert_eq!(auth::seed_signer(&named).unwrap().did(), signer.did());
        // The file itself holds the key, as an older program expects it.
        home.end_keeper();
        HomeKeyVault::unlock_existing(home.dir(), phrase(), None).unwrap();
        let plain = read(home.dir());
        assert_eq!(plain.len(), 64);
        assert_eq!(auth::seed_signer(&plain).unwrap().did(), signer.did());
        HomeKeyVault::lock(home.dir());
    }

    /// Everything that is sealed with a key which this process does not have. The
    /// other ends have theirs, and are as they always were. Falsifiers: put another
    /// key into the keeper's own place in `keys_of`, or take a keeper that cannot be
    /// asked for a letter that is not for this person.
    #[tokio::test]
    async fn a_home_seals_and_opens_without_its_key() {
        use crate::sealed::{letter, stream, NotForThisKey};
        use ed25519_dalek::SigningKey;
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
        let home = Home::kept();
        home.unlock();
        let ours = elastos_identity::runtime_signer(home.dir()).unwrap();
        assert!(ours.key_here().is_none());
        let theirs = elastos_identity::DidSigner::from(SigningKey::from_bytes(&[4; 32]));
        for (caller, answerer) in [(&ours, &theirs), (&theirs, &ours)] {
            let (near, far) = tokio::io::duplex(1 << 16);
            let (read, write) = tokio::io::split(near);
            let to = answerer.verifying_key();
            let (mut ask, mut answer) = stream::call(write, read, caller.clone(), &to).unwrap();
            ask.write_all(b"a question").await.unwrap();
            ask.shutdown().await.unwrap();
            let (read, write) = tokio::io::split(far);
            let from = caller.verifying_key();
            let arrived = stream::answer(write, read, answerer.clone(), &from).await;
            let Ok(stream::Arrived::Sealed(mut reply, mut asked)) = arrived else {
                panic!("a sealed stream is opened as one");
            };
            let (mut question, mut said) = (Vec::new(), Vec::new());
            asked.read_to_end(&mut question).await.unwrap();
            reply.write_all(b"an answer").await.unwrap();
            reply.shutdown().await.unwrap();
            answer.read_to_end(&mut said).await.unwrap();
            assert_eq!(
                (&question[..], &said[..]),
                (&b"a question"[..], &b"an answer"[..])
            );
        }

        let new = || {
            auth::new_signing_seed(home.dir(), auth::SeedOf::Profile)
                .unwrap()
                .1
        };
        let (ada, ben) = (new(), new());
        let (letter, answer) = letter::seal(&ada.verifying_key(), "call", b"for Ada").unwrap();
        let open = |who: &elastos_identity::DidSigner, purpose: &str| {
            letter::open_as(who, purpose, &letter)
        };
        let (words, reply) = open(&ada, "call").unwrap().unwrap();
        assert_eq!(words, b"for Ada");
        let said = reply.seal(b"from Ada").unwrap();
        assert_eq!(answer.open(&said).unwrap(), b"from Ada");
        for other in [open(&ben, "call"), open(&ada, "contact")] {
            assert_eq!(other.unwrap().err(), Some(NotForThisKey));
        }
        // A closed Home gives no key for a letter, and does not say whose it is.
        HomeKeyVault::lock(home.dir());
        assert!(open(&ada, "call").is_err());
    }

    /// Falsifiers, each alone: leave out one part of `check_seal`.
    #[test]
    fn a_seal_is_made_with_the_right_key_for_the_right_person_only() {
        use elastos_identity::DidSigner;
        let home = Home::kept();
        home.unlock();
        let own = elastos_identity::runtime_signer(home.dir()).unwrap();
        let profile = auth::new_signing_seed(home.dir(), auth::SeedOf::Profile)
            .unwrap()
            .1;
        let other = ed25519_dalek::SigningKey::from_bytes(&[4; 32]).verifying_key();
        let other = other.as_bytes();
        // Its secret half is of no use here: the keeper asks for none.
        let once = &x25519_dalek::PublicKey::from([9; 32]).to_bytes();
        let shared = &[3; 32];
        let call = Sealing::Call {
            other,
            once,
            shared,
        };
        let called = Sealing::Called {
            other,
            once,
            answer: once,
            both: shared,
        };
        let answered = Sealing::Answered {
            other,
            once,
            shared,
            answer: once,
            both: shared,
        };
        let letter = |purpose| Sealing::Letter { purpose, once };
        let ask = |signer: &DidSigner, who: Person, what| {
            let (holder, key) = signer.holder().unwrap();
            holder.seal_keys(&who, key, what)
        };
        let named = |signer: &DidSigner| Person::Named(signer.did().to_string());
        for (what, keys) in [(call, 1), (called, 2), (answered, 1)] {
            let given = ask(&own, Person::Home, what).unwrap().unwrap();
            assert_eq!(given.len(), 32 * keys);
            assert!(ask(&own, named(&own), what).is_err());
            assert!(ask(&profile, Person::Home, what).is_err());
            assert!(ask(&profile, named(&profile), what).is_err());
        }
        for purpose in ["call", "contact"] {
            let given = ask(&profile, named(&profile), letter(purpose)).unwrap();
            assert_eq!(given.unwrap().len(), 64);
        }
        assert!(ask(&profile, named(&profile), letter("backup")).is_err());
        for who in [Person::Home, Person::Named(ADA.into()), named(&own)] {
            assert!(ask(&profile, who, letter("call")).is_err());
        }
        for who in [Person::Home, named(&own)] {
            assert!(ask(&own, who, letter("call")).is_err());
        }
        // A key that shares the same secret with everybody gives no seal, and that is
        // an answer, not a failure.
        let nobody = Sealing::Letter {
            purpose: "call",
            once: &[0; 32],
        };
        assert!(ask(&profile, named(&profile), nobody).unwrap().is_none());
    }

    #[test]
    fn a_home_without_a_passphrase_works_with_its_key_and_sets_one() {
        let mut home = Home::without_passphrase();
        let plain = home.old_key_file();
        home.keep();
        assert!(matches!(
            HomeKeyVault::inspect(home.dir()).unwrap(),
            HomeKeyState::Kept { passphrase: false }
        ));
        home.write(b"no passphrase yet").unwrap();
        assert!(!HomeKeyVault::is_unlocked(home.dir()));

        HomeKeyVault::wrap_keys(home.dir(), phrase(), None).unwrap();
        assert!(!plain.exists() && plain.with_extension("key.enc").exists());
        assert!(HomeKeyVault::is_unlocked(home.dir()));
        assert_eq!(home.read().unwrap(), b"no passphrase yet");
        HomeKeyVault::lock(home.dir());
        assert!(home.read().unwrap_err().is::<HomeLockedError>());
    }

    #[test]
    fn the_keys_of_the_pool_and_of_a_publisher_sign_only_their_own() {
        use crate::{protected_content_config as pools, publisher_key as publishers};
        let mut home = Home::new();
        home.unlock();
        let known = publishers::open_publisher_key(home.dir()).unwrap();
        HomeKeyVault::lock(home.dir());
        home.keep();
        assert!(publishers::open_publisher_key(home.dir()).is_err());
        let locked = publishers::publisher_signer(home.dir()).err().unwrap();
        assert!(locked.is::<HomeLockedError>(), "{locked:#}");
        home.unlock();
        let publisher = publishers::publisher_signer(home.dir()).unwrap();
        assert_eq!(publisher.did(), known.did());

        let path = crate::custody_pool_setup::policy_authority_key_path(home.dir());
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        pools::create_policy_authority_key(&path).unwrap();
        let pool = pools::read_policy_authority_key(&path).unwrap();
        let stored = pools::read_policy_authority_secret(&path).unwrap();
        assert_eq!(pool.verifying_key(), stored.verifying_key());

        let own = elastos_identity::runtime_signer(home.dir()).unwrap();
        let notice = Signable::Domain {
            domain: "elastos.marketplace.capsule-announcement.v1",
            payload: br#"{"schema":"elastos.marketplace.capsule-announcement/v1"}"#,
        };
        let epoch = Signable::Statement(
            b"elastos.protected-content.custody-epoch-statement/v1\0and what follows",
        );
        for (signer, signs_notice, signs_epoch) in [
            (&publisher, true, false),
            (&pool, false, true),
            (&own, false, false),
        ] {
            assert!(signer.key_here().is_none());
            assert_eq!(signer.sign(notice).is_ok(), signs_notice);
            assert_eq!(signer.sign(epoch).is_ok(), signs_epoch);
        }
    }

    /// The relay and the other Home each ask for a signature of their own kind, and
    /// a Home that calls is asked for another one than a Home that is called.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_home_meets_another_one_without_its_key() {
        use iroh::{endpoint::presets, Endpoint, EndpointAddr, RelayMode, SecretKey};
        const TALK: &[u8] = b"elastos/test/0";
        const LONG: Duration = Duration::from_secs(60);
        let home = tokio::task::spawn_blocking(Home::kept).await.unwrap();
        let signer = elastos_identity::runtime_signer(home.dir()).unwrap();
        let kept = crate::carrier::carrier_secret_key(&signer).unwrap();
        assert!(signer.key_here().is_none() && kept.to_bytes() == [0; 32]);
        let (relays, relay, _running) =
            iroh::test_utils::run_relay_server_with(true).await.unwrap();
        // The relay is the only way between the two.
        let open = |key: SecretKey| {
            Endpoint::builder(presets::Minimal)
                .secret_key(key)
                .relay_mode(RelayMode::Custom(relays.clone()))
                .ca_tls_config(iroh_relay::tls::CaTlsConfig::insecure_skip_verify())
                .alpns(vec![TALK.to_vec()])
                .clear_ip_transports()
                .bind()
        };
        let ours = open(kept).await.unwrap();
        let theirs = open(SecretKey::from_bytes(&[9; 32])).await.unwrap();
        assert_eq!(ours.id().as_bytes(), signer.verifying_key().as_bytes());
        for home in [&ours, &theirs] {
            tokio::time::timeout(LONG, home.online()).await.unwrap();
        }
        for (calls, called) in [(&ours, &theirs), (&theirs, &ours)] {
            let answers = called.clone();
            let answered =
                tokio::spawn(async move { answers.accept().await.unwrap().await.unwrap() });
            let address = EndpointAddr::new(called.id()).with_relay_url(relay.clone());
            let connection = tokio::time::timeout(LONG, calls.connect(address, TALK))
                .await
                .unwrap()
                .unwrap();
            let answered = tokio::time::timeout(LONG, answered).await.unwrap().unwrap();
            assert_eq!(connection.remote_id(), called.id());
            assert_eq!(answered.remote_id(), calls.id());
            connection.close(0u32.into(), b"done");
        }
        ours.close().await;
        theirs.close().await;
    }

    /// Home gives apps their permissions, and only the keeper can sign one. The key
    /// stays where it was, so the version before and the one after read the same file.
    #[tokio::test(flavor = "multi_thread")]
    async fn permissions_are_signed_by_the_keeper_alone() {
        use elastos_runtime::capability::{
            Action, CapabilityManager, CapabilityToken, ResourceId, TokenConstraints,
        };
        let resource = || ResourceId::new("localhost://Users/notes");
        let issue = |manager: &CapabilityManager| {
            let limits = TokenConstraints::default();
            manager.issue("notes-app", resource(), Action::Read, limits, None)
        };
        async fn works(manager: &CapabilityManager, token: &CapabilityToken) -> bool {
            let resource = ResourceId::new("localhost://Users/notes");
            manager
                .validate(token, "notes-app", Action::Read, &resource, None)
                .await
                .is_ok()
        }
        let mut home = Home::new();
        let older = |dir: &Path| {
            CapabilityManager::load_or_generate(dir, Arc::default(), Arc::default(), Arc::default())
        };
        let before = older(home.dir()).unwrap();
        let first = issue(&before).unwrap();
        home.keep();
        assert!(older(home.dir()).is_err(), "Home opened the key");
        let kept = |home: &Home| {
            crate::key_keeper::permissions(
                home.dir(),
                Arc::default(),
                Arc::default(),
                Arc::default(),
            )
            .unwrap()
        };
        let manager = kept(&home).unwrap();
        assert_eq!(manager.public_key_bytes(), before.public_key_bytes());
        let second = issue(&manager).unwrap();
        for token in [&first, &second] {
            assert!(works(&manager, token).await && works(&before, token).await);
        }

        // It signs a permission that names its key, and nothing else.
        let sign = |bytes: &[u8]| home.keeper().ask_with_bytes(What::SignPermission, bytes);
        let of = |issuer: [u8; 32]| {
            CapabilityToken::new(
                "notes-app".into(),
                issuer,
                resource(),
                Action::Read,
                TokenConstraints::default(),
                elastos_common::SecureTimestamp::now(),
                None,
            )
            .to_bytes()
            .unwrap()
        };
        assert!(sign(&of(manager.public_key_bytes())).is_ok());
        assert!(sign(&of([7; 32])).is_err());
        assert!(sign(b"something else").is_err());

        // The next keeper signs with the same key. With another one in its place
        // nobody signs, and there is no permission that would fail later.
        let end = || {
            let first = home.keeper().process().unwrap();
            // SAFETY: the keeper is a child of this test.
            assert_eq!(unsafe { libc::kill(first as i32, libc::SIGKILL) }, 0);
            until("nobody took the place of the keeper", || {
                home.keeper().process().is_some_and(|now| now != first)
            });
        };
        end();
        assert!(works(&manager, &issue(&manager).unwrap()).await);
        let file = home.dir().join("signing_key");
        let key = std::fs::read(&file).unwrap();
        std::fs::write(&file, [9; 32]).unwrap();
        end();
        assert!(issue(&manager).is_err() && manager.can_issue().is_err());
        std::fs::write(&file, key).unwrap();
        home.end_keeper();
        assert!(
            works(&older(home.dir()).unwrap(), &second).await,
            "the way back"
        );

        // A new Home gets its key from the keeper: at its start, and never in the middle.
        let new = Home::kept();
        let looks = What::PermissionKey { make: false };
        assert!(new.keeper().ask_for_test(Person::Home, looks).is_err());
        assert!(!new.dir().join("signing_key").exists());
        let manager = kept(&new).unwrap();
        assert!(works(&manager, &issue(&manager).unwrap()).await);
        assert_eq!(
            std::fs::read(new.dir().join("signing_key")).unwrap().len(),
            32
        );
    }

    /// The keys for online AI, the ones that sign a maker's apps and links, and the disk
    /// of Browser are under the lock too. Home asks the keeper for each and has none of
    /// the keys that cover them. The files are the same as without a keeper.
    #[tokio::test(flavor = "multi_thread")]
    async fn what_the_lock_covers_is_the_keepers_work() {
        use crate::home_secrets::{self as secrets, tests as covered};
        let mut home = Home::without_passphrase();
        let dir = home.dir().canonicalize().unwrap();
        let keys = covered::earlier_home(&dir);
        home.keep();
        // Without a passphrase all of it stays as it was, and works.
        secrets::seal_what_is_readable(&dir);
        assert_eq!(
            covered::hosted_key(&dir).unwrap(),
            covered::job_key(&dir)
                .unwrap()
                .and(covered::hosted_key(&dir).unwrap())
        );
        assert!(!covered::readable(&dir, &keys.0).is_empty());
        HomeKeyVault::wrap_keys(&dir, phrase(), None).unwrap();
        home.unlock();
        secrets::seal_what_is_readable(&dir);
        assert_eq!(secrets::not_covered(&dir), None);
        covered::nothing_readable(&dir, &keys, "with a keeper");

        // Home uses each of them, and has no key that opens the others.
        assert!(covered::hosted_key(&dir).unwrap().is_some());
        assert!(covered::job_key(&dir).unwrap().is_some());
        for purpose in [secrets::AI_KEY, secrets::BROWSER_DISK] {
            assert!(secrets::own_key(&dir, purpose).is_err(), "{purpose}");
        }
        assert!(crate::publisher_key::open_publisher_key(&dir).is_err());
        let signer = crate::publisher_key::publisher_signer(&dir).unwrap();
        let own = ed25519_dalek::SigningKey::from_bytes(&keys.0);
        assert_eq!(signer.did(), elastos_identity::encode_signing_key_did(&own));
        assert!(signer.key_here().is_none());
        let notice = Signable::Domain {
            domain: "elastos.marketplace.capsule-announcement.v1",
            payload: br#"{"schema":"elastos.marketplace.capsule-announcement/v1"}"#,
        };
        signer.sign(notice).unwrap();
        // A command in a terminal gets the one signing key that it asks for.
        let file = std::fs::read(crate::publisher_key::publisher_key_path(&dir)).unwrap();
        let ask = |purpose: &str| {
            let asked = serde_json::json!({"purpose": purpose, "name": "signing.key",
                "open": crate::auth::b64_url(&file)});
            let asked = serde_json::from_value(asked).unwrap();
            let answer = secrets::answer_command(&dir, &asked)?;
            anyhow::Ok(serde_json::to_value(answer)?)
        };
        let text = crate::auth::b64_url(hex::encode(keys.0).as_bytes());
        assert_eq!(ask(secrets::APP_SIGNING_KEY).unwrap()["content"], text);
        assert!(ask(secrets::AI_KEY).is_err());
        // Each disk of Browser has a key of its own.
        let keeper = home.keeper();
        let disk = [1, 2].map(|salt| keeper.disk_key([salt; 32]).unwrap().to_vec());
        assert!(disk[0] != disk[1]);

        // With the lock every one of them ends, also the words from before.
        HomeKeyVault::lock(&dir);
        let closed = |error: anyhow::Error| assert!(error.is::<HomeLockedError>(), "{error:#}");
        closed(covered::hosted_key(&dir).unwrap_err());
        closed(covered::job_key(&dir).unwrap_err());
        closed(crate::publisher_key::publisher_signer(&dir).err().unwrap());
        closed(ask(secrets::APP_SIGNING_KEY).unwrap_err());
        closed(home.keeper().disk_key([1; 32]).unwrap_err());
        assert!(signer.sign(notice).is_err(), "it is an old word");

        // The way back to a Home without a keeper, and to its version before.
        home.end_keeper();
        home.unlock();
        covered::everything_works(&dir, &keys, "without the keeper again");
        let root = secrets::own_key(&dir, secrets::BROWSER_DISK)
            .unwrap()
            .unwrap();
        let here = crate::api::sealed_disk::key_bytes(&root, &[1; 32]);
        assert!(here.to_vec() == disk[0]);
        HomeKeyVault::lock(&dir);
    }

    /// The half beside the folder is not in it.
    struct Off(PathBuf);
    impl Drop for Off {
        fn drop(&mut self) {
            let _ = crate::home_opens_itself::turn_off(&self.0);
        }
    }

    /// A server that its owner lets open by itself: the keeper puts the halves together,
    /// at the start and after it had to start again. Nobody has to be there. When
    /// somebody has locked Home it stays locked.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_home_that_opens_by_itself_does_so_with_its_keeper() {
        use crate::home_opens_itself as itself;
        use crate::wallet_key_custody as wallet;
        let home = Home::kept();
        let dir = home.dir().canonicalize().unwrap();
        let _off = Off(dir.clone());
        assert!(itself::turn_on(&dir).is_err(), "a locked Home has no key");
        assert!(!itself::is_on(&dir));
        home.unlock();
        home.write(b"a note").unwrap();
        itself::turn_on(&dir).unwrap();
        assert!(itself::is_on(&dir));
        let start = || itself::open_at_start(dir.clone(), None);
        HomeKeyVault::lock(&dir);
        start().await;
        assert_eq!(home.read().unwrap(), b"a note");
        assert!(
            HomeKeyVault::passphrase_kek(&dir).is_err(),
            "it is not here"
        );

        // The keeper ends in the open Home, and the next one opens it again.
        let end = || {
            let first = home.keeper().process().unwrap();
            // SAFETY: the keeper is a child of this test.
            assert_eq!(unsafe { libc::kill(first as i32, libc::SIGKILL) }, 0);
            until("the Home stayed open without its keys", || {
                !HomeKeyVault::is_unlocked(&dir)
            });
        };
        end();
        until("nobody noticed", || home.keeper().is_lost_open());
        assert!(home.read().is_err());
        wallet::lock_after_loss(&dir, None).await.unwrap();
        assert_eq!(home.read().unwrap(), b"a note");
        // An owner locks it by hand just then: it is locked, and stays so.
        end();
        std::thread::sleep(Duration::from_millis(200));
        let auth = dir.clone();
        tokio::task::block_in_place(|| {
            wallet::lock_under_gate(&dir, &auth, None, None, "owner locked home").unwrap();
        });
        assert!(!home.keeper().take_lost_open());
        assert!(home.read().is_err());

        // Another passphrase makes the half anew. An older one opens nothing.
        home.unlock();
        let half = dir.join("ElastOS/System/Auth/opens-by-itself.enc");
        let older = std::fs::read(&half).unwrap();
        let next = Zeroizing::new("another Home passphrase".to_string());
        HomeKeyVault::set_new_passphrase(&dir, Some(phrase()), next, &|| Ok(())).unwrap();
        itself::renew(&dir).unwrap();
        HomeKeyVault::lock(&dir);
        start().await;
        assert_eq!(home.read().unwrap(), b"a note");
        assert_eq!(itself::why_locked(&dir), None);
        HomeKeyVault::lock(&dir);
        std::fs::write(&half, older).unwrap();
        start().await;
        assert!(home.read().is_err() && itself::why_locked(&dir).is_some());
    }

    /// A Wallet that answers `waits_at` only when `lets_go` closes, and at once then.
    struct SlowWallet {
        waits_at: &'static str,
        unlocks: AtomicUsize,
        asked: tokio::sync::Notify,
        lets_go: tokio::sync::Semaphore,
    }

    #[async_trait::async_trait]
    impl elastos_runtime::provider::Provider for SlowWallet {
        async fn handle(
            &self,
            _: elastos_runtime::provider::ResourceRequest,
        ) -> Result<
            elastos_runtime::provider::ResourceResponse,
            elastos_runtime::provider::ProviderError,
        > {
            Err(elastos_runtime::provider::ProviderError::Provider(
                "raw only".into(),
            ))
        }
        fn schemes(&self) -> Vec<&'static str> {
            vec!["wallet"]
        }
        fn name(&self) -> &'static str {
            "slow-wallet"
        }
        async fn send_raw(
            &self,
            request: &serde_json::Value,
        ) -> Result<serde_json::Value, elastos_runtime::provider::ProviderError> {
            if request["op"] == "unlock" {
                self.unlocks.fetch_add(1, Ordering::SeqCst);
            }
            if request["op"] == self.waits_at {
                self.asked.notify_one();
                let _ = self.lets_go.acquire().await;
            }
            Ok(serde_json::json!({"status": "ok"}))
        }
    }

    /// An owner chooses Lock Screen, and the keeper ends while the lock still waits
    /// for the Wallet. The owner's word counts: Home stays locked, and its record says
    /// who locked it. The watcher of Home may have seen the end already, and then it
    /// waits for its turn behind the lock. Without such a word the same end opens
    /// Home again.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_lock_by_hand_holds_when_the_keeper_ends_in_the_middle_of_it() {
        use crate::wallet_key_custody as wallet;
        for the_watcher_waits in [true, false] {
            let home = Home::kept();
            let dir = home.dir().canonicalize().unwrap();
            let _off = Off(dir.clone());
            home.unlock();
            home.write(b"a note").unwrap();
            crate::home_opens_itself::turn_on(&dir).unwrap();
            let slow = Arc::new(SlowWallet {
                waits_at: "lock",
                unlocks: Default::default(),
                asked: Default::default(),
                lets_go: tokio::sync::Semaphore::new(0),
            });
            let registry = Arc::new(elastos_runtime::provider::ProviderRegistry::new());
            let provider = Arc::clone(&slow);
            let added = registry.register_sub_provider("wallet", provider).await;
            added.unwrap();
            let some = Some(Arc::clone(&registry));
            let watcher = crate::home_key_custody::watch_sessions(dir.clone(), some);
            let watcher = tokio::spawn(watcher);
            let locks = |reason: &str| {
                let audit = auth::load_auth_state(&dir).unwrap().audit;
                let lock = |row: &&elastos_runtime::auth::RuntimeAuditEventV1| {
                    row.event_type == "auth.home.locked" && row.reason == reason
                };
                audit.iter().filter(lock).count()
            };
            let end = || {
                let first = home.keeper().process().unwrap();
                // SAFETY: the keeper is a child of this test.
                assert_eq!(unsafe { libc::kill(first as i32, libc::SIGKILL) }, 0);
                until("the Home stayed open without its keys", || {
                    !HomeKeyVault::is_unlocked(&dir)
                });
                until("nobody took the place of the keeper", || {
                    home.keeper().process().is_some_and(|now| now != first)
                });
            };
            let lock = {
                let (dir, registry) = (dir.clone(), Some(Arc::clone(&registry)));
                let lock =
                    async move { wallet::lock_for_sign_out(&dir, registry, None, true).await };
                tokio::spawn(lock)
            };
            slow.asked.notified().await;
            end();
            if the_watcher_waits {
                // It looks once in a second.
                tokio::time::sleep(Duration::from_millis(1500)).await;
            }
            slow.lets_go.close();
            lock.await.unwrap().unwrap();
            tokio::time::sleep(Duration::from_millis(2500)).await;
            drop(wallet::operation(&dir).lock().await);
            assert!(
                !HomeKeyVault::is_unlocked(&dir) && home.read().is_err(),
                "a lock by hand was undone, the watcher waits: {the_watcher_waits}"
            );
            assert_eq!(locks("owner locked home"), 1);

            // The same end, and nobody has locked it.
            home.unlock();
            end();
            until("a Home that opens by itself stayed locked", || {
                HomeKeyVault::is_unlocked(&dir)
            });
            assert_eq!(home.read().unwrap(), b"a note");
            assert_eq!(locks("the keys were closed"), 1);
            assert_eq!(locks("owner locked home"), 1);
            watcher.abort();
        }
    }

    /// An owner chooses Lock Screen while something that opens Home has its turn and
    /// takes long. They read that Home is locked before that has ended. So it opens
    /// nothing any more, and the record of Home does not say that it did.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_lock_by_hand_counts_for_whatever_opens_home_just_then() {
        use crate::home_opens_itself as itself;
        use crate::wallet_key_custody as wallet;
        for what in ["after its keeper ended", "at its start", "a passphrase"] {
            let home = Home::kept();
            let dir = home.dir().canonicalize().unwrap();
            let _off = Off(dir.clone());
            home.unlock();
            home.write(b"a note").unwrap();
            itself::turn_on(&dir).unwrap();
            let after_loss = what == "after its keeper ended";
            let slow = Arc::new(SlowWallet {
                waits_at: if after_loss { "lock" } else { "unlock" },
                unlocks: Default::default(),
                asked: Default::default(),
                lets_go: tokio::sync::Semaphore::new(0),
            });
            let registry = Arc::new(elastos_runtime::provider::ProviderRegistry::new());
            let provider = Arc::clone(&slow);
            let added = registry.register_sub_provider("wallet", provider).await;
            added.unwrap();
            let opened = || {
                let audit = auth::load_auth_state(&dir).unwrap().audit;
                let opened = |row: &&elastos_runtime::auth::RuntimeAuditEventV1| {
                    row.event_type == "auth.home.unlocked"
                };
                audit.iter().filter(opened).count()
            };
            let before = opened();
            if after_loss {
                let first = home.keeper().process().unwrap();
                // SAFETY: the keeper is a child of this test.
                assert_eq!(unsafe { libc::kill(first as i32, libc::SIGKILL) }, 0);
                until("nobody noticed", || home.keeper().is_lost_open());
            } else {
                HomeKeyVault::lock(&dir);
            }
            let some = Some(Arc::clone(&registry));
            let opens = {
                let (dir, registry) = (dir.clone(), some.clone());
                tokio::spawn(async move {
                    match what {
                        "after its keeper ended" => wallet::lock_after_loss(&dir, registry).await,
                        "at its start" => {
                            itself::open_at_start(dir, registry).await;
                            Ok(())
                        }
                        _ => {
                            let gate = wallet::operation(&dir).lock_owned().await;
                            let work = tokio::task::spawn_blocking(move || {
                                let _gate = gate;
                                let owner = || Ok(("an owner".into(), "a session".into()));
                                let registry = registry.as_deref();
                                let go_on = || Ok(());
                                wallet::open_home_wallet(
                                    &dir,
                                    registry,
                                    phrase(),
                                    None,
                                    &go_on,
                                    owner,
                                )
                            });
                            work.await.unwrap()
                        }
                    }
                })
            };
            slow.asked.notified().await;
            wallet::lock_for_sign_out(&dir, some, None, true)
                .await
                .unwrap();
            assert!(!HomeKeyVault::is_unlocked(&dir), "{what}: the answer");
            let keys_given = slow.unlocks.load(Ordering::SeqCst);
            slow.lets_go.close();
            let ended = opens.await.unwrap();
            drop(wallet::operation(&dir).lock().await);
            assert_eq!(opened(), before, "{what}: opened after the answer");
            let now = slow.unlocks.load(Ordering::SeqCst);
            assert_eq!(
                now, keys_given,
                "{what}: Wallet got its key after the answer"
            );
            assert!(
                !HomeKeyVault::is_unlocked(&dir) && home.read().is_err(),
                "{what}"
            );
            assert_eq!(itself::why_locked(&dir), None, "{what}: the owner did it");
            if what == "a passphrase" {
                let refused = ended.unwrap_err().to_string();
                assert_eq!(refused, token::STALE);
            } else {
                ended.unwrap();
            }
            // That lock is over, and the next passphrase counts.
            home.unlock();
            assert_eq!(home.read().unwrap(), b"a note");
            HomeKeyVault::lock(&dir);
        }
    }

    /// An owner chooses Lock Screen before Wallet was asked to take its key, whatever
    /// opens Home or starts Wallet at that moment. So Wallet does not get it any more.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_lock_by_hand_comes_before_wallet_gets_its_key() {
        use crate::wallet_key_custody as wallet;
        for what in ["a passphrase", "a command", "a start of Wallet"] {
            let home = Home::kept();
            let dir = home.dir().canonicalize().unwrap();
            let slow = Arc::new(SlowWallet {
                waits_at: "nothing",
                unlocks: Default::default(),
                asked: Default::default(),
                lets_go: tokio::sync::Semaphore::new(0),
            });
            let registry = Arc::new(elastos_runtime::provider::ProviderRegistry::new());
            let provider = Arc::clone(&slow);
            let added = registry.register_sub_provider("wallet", provider).await;
            added.unwrap();
            let some = Some(Arc::clone(&registry));
            let (locked_dir, locked_registry) = (dir.clone(), some.clone());
            let lock = async move {
                wallet::lock_for_sign_out(&locked_dir, locked_registry, None, true).await
            };
            let pressed = || wallet::no_lock_by_hand_waits(&dir).is_err();
            let gate = wallet::operation(&dir).lock_owned().await;
            if what == "a start of Wallet" {
                home.unlock();
                let (written, mut read) = tokio::io::duplex(4096);
                let replies = &b"{\"status\":\"ok\"}\n"[..];
                let bridge = elastos_runtime::provider::ProviderBridge::from_io(replies, written);
                // It is the first who waits for the gate, and the lock comes next.
                let mut start = Box::pin(wallet::deliver_unlocked_home_key(&dir, &bridge));
                assert!(futures_util::poll!(start.as_mut()).is_pending());
                let lock = tokio::spawn(lock);
                until("nobody locked Home", pressed);
                drop(gate);
                start.await.unwrap();
                drop(bridge);
                let mut asked = Vec::new();
                let all = tokio::io::AsyncReadExt::read_to_end(&mut read, &mut asked);
                all.await.unwrap();
                assert!(asked.is_empty(), "{what}: Wallet got its key");
                lock.await.unwrap().unwrap();
            } else {
                let work = {
                    let (dir, registry) = (dir.clone(), some.clone());
                    if what == "a command" {
                        home.unlock();
                    }
                    tokio::task::spawn_blocking(move || {
                        let _gate = gate;
                        let runtime = tokio::runtime::Handle::current();
                        let registry = registry.as_deref();
                        if what == "a command" {
                            let lock = runtime.spawn(lock);
                            until("nobody locked Home", || {
                                wallet::no_lock_by_hand_waits(&dir).is_err()
                            });
                            let who = "operator unlocked home";
                            let given =
                                wallet::deliver_under_gate(&dir, &dir, registry, false, who);
                            return (given, Some(lock));
                        }
                        // The answer comes as soon as Home has looked at its keys.
                        let lock = std::cell::Cell::new(Some(lock));
                        let owner = || {
                            if let Some(lock) = lock.take() {
                                runtime.block_on(lock)?;
                            }
                            Ok(("an owner".into(), "a session".into()))
                        };
                        let go_on = || Ok(());
                        let opened =
                            wallet::open_home_wallet(&dir, registry, phrase(), None, &go_on, owner);
                        (opened, None)
                    })
                };
                let (ended, lock) = work.await.unwrap();
                assert_eq!(ended.unwrap_err().to_string(), token::STALE, "{what}");
                if let Some(lock) = lock {
                    lock.await.unwrap().unwrap();
                }
            }
            drop(wallet::operation(&dir).lock().await);
            let given = slow.unlocks.load(Ordering::SeqCst);
            assert_eq!(given, 0, "{what}: Wallet got its key");
            assert_eq!(
                wallet::closed_reason(&dir),
                None,
                "{what}: no fault of Wallet"
            );
            assert!(!HomeKeyVault::is_unlocked(&dir), "{what}");
        }
    }

    #[test]
    fn a_question_names_its_person() {
        let home = Home::kept();
        home.unlock();
        let (root, ..) = home.note();
        let protection = auth::load_principal_root_protection(home.dir(), ADA, &root)
            .unwrap()
            .unwrap();
        let ask = |person: Person| {
            home.keeper().ask_for_test(
                person,
                What::FilesKey {
                    protection: Box::new(protection.clone()),
                    vault: None,
                },
            )
        };
        assert!(ask(Person::Named(ADA.into())).is_ok());
        for other in [Person::Home, Person::Named("person:local:ben".into())] {
            assert!(ask(other).is_err());
        }
        // A key that somebody makes up opens nothing.
        let made_up = RootDataKey::Kept {
            keeper: Arc::clone(home.keeper()),
            token: "kept|0011223344556677|files|v1|pdek:x|AAAA.AAAA".into(),
        };
        let expected = auth::PrincipalRootObjectExpectation {
            principal_id: ADA,
            localhost_root: &root,
            object_uri: &home.note().1,
            data_key_id: Some("pdek:x"),
        };
        assert!(made_up.open(&expected, b"{}").is_err());
        let signed = elastos_identity::key_holder(home.dir()).unwrap().sign(
            &Person::Home,
            &KeyRef::Kept("kept|0011223344556677|seed|v1|did|AAAA.AAAA".into()),
            Signable::Statement(b"elastos.access-proof/v1\0"),
        );
        assert!(signed.is_err());
    }
}
