//! What a WebSpace that people build may do and may not do. Many of these
//! operators are dishonest: their program lies, stands still or says nothing,
//! or their file is not what it says.

use std::collections::BTreeMap;
use std::future::Future;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

use ed25519_dalek::SigningKey;
use elastos_runtime::provider::{Provider, ProviderRegistry};
use elastos_webspace::May;
use serde_json::{json, Value};

use super::files;
use super::host::Host;
use super::key::{KeyFor, MemberKey, TakenBack, EVERYWHERE};
use super::persons::{Copies, Persons};
use super::program;
use super::provider::InHome;
use super::sealed::Sealed;
use super::walk::{all_bytes, FileApp, FolderPersons};
use crate::crypto::encode_signing_key_did;
use crate::enclave::EnclaveManager;

const CLUB: &[u8] =
    include_bytes!("../../../../../examples/club-webspace/fixtures/readers_club.wasm");
const CLUB_ABOUT: &[u8] = include_bytes!("../../../../../examples/club-webspace/about.json");
/// 24 December 2026, 20:15:03.
const NOW_MS: u64 = 1_798_143_303_000;
pub(crate) const ROOT: &str = "localhost://WebSpaces/book.club";

/// Run one test alone with the keys of the sealed spaces, on threads of its own.
pub(crate) fn run<T>(test: impl Future<Output = T>) -> T {
    let _one = crate::enclave::KEY_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let threads = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build();
    threads
        .unwrap()
        .block_on(super::ANSWERED_IN_TEST.scope((), test))
}

/// A Home with the signed worker of this checkout. The clubs of all tests run
/// their programs in it, each in a process of its own.
fn home_with_worker() -> &'static std::path::Path {
    static HOME: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    HOME.get_or_init(|| {
        use crate::worker_load_installed_tests::{install_worker, worker_binary};
        let home = tempfile::tempdir().unwrap().keep();
        let home = home.canonicalize().unwrap();
        install_worker(&home, worker_binary());
        home
    })
}

fn about() -> Value {
    json!({
        "schema": "elastos.webspace/v1", "name": "book.club", "title": "Book club",
        "places": [
            {"name": "shelf", "kind": "folder", "title": "Shelf"},
            {"name": "talk", "kind": "channel", "title": "Talk"},
            {"name": "talk2", "kind": "channel", "title": "Second talk"},
            {"name": "lent", "kind": "table", "title": "Lent",
             "columns": [{"name": "book", "kind": "text"}, {"name": "days", "kind": "number"}]},
            {"name": "circle", "kind": "group", "title": "Circle", "places": [
                {"name": "notes", "kind": "folder", "title": "Notes"},
            ]},
        ],
    })
}

/// A program that gives this answer to every question.
fn says(answer: &str) -> Vec<u8> {
    runs(
        &format!("i64.const {}", 64u64 << 32 | answer.len() as u64),
        answer,
    )
}

fn runs(body: &str, data: &str) -> Vec<u8> {
    let data = data.replace('\\', "\\5c").replace('"', "\\22");
    wat::parse_str(format!(
        r#"(module (memory (export "memory") 4) (data (i32.const 64) "{data}")
            (func (export "alloc") (param i32) (result i32) i32.const 65536)
            (func (export "run") (param i32 i32) (result i64) {body}))"#
    ))
    .unwrap()
}

const YES: &str = r#""yes""#;

/// The program of an operator who allows everything.
pub(crate) fn says_yes() -> Vec<u8> {
    says(YES)
}

/// The people of the tests, on a disk that can be full.
struct OnADisk(Arc<FolderPersons>, Arc<AtomicBool>);

impl OnADisk {
    fn room(&self) -> anyhow::Result<()> {
        anyhow::ensure!(!self.1.load(Ordering::Relaxed), "the disk is full");
        Ok(())
    }
}

impl Persons for OnADisk {
    fn identity(&self, person: &str) -> anyhow::Result<Option<String>> {
        self.0.identity(person)
    }
    fn keep(&self, person: &str, space: &str, path: &str, bytes: &[u8]) -> anyhow::Result<()> {
        self.room()?;
        self.0.keep(person, space, path, bytes)
    }
    fn replace(&self, person: &str, space: &str, path: &str, bytes: &[u8]) -> anyhow::Result<()> {
        self.room()?;
        self.0.replace(person, space, path, bytes)
    }
    fn set_aside(&self, person: &str, space: &str, path: &str) -> anyhow::Result<()> {
        self.0.set_aside(person, space, path)
    }
    fn copies(&self, person: &str, space: &str) -> anyhow::Result<Copies> {
        self.0.copies(person, space)
    }
}

/// One Home with the book club, whose program is `program`. Ana and Bo live
/// here and have a Profile. Cem has one too and no key. Dee has no Profile.
pub(crate) struct Fixture {
    folder: tempfile::TempDir,
    operator: SigningKey,
    persons: Arc<FolderPersons>,
    rooms: Arc<EnclaveManager>,
    host: Arc<Host>,
    provider: InHome,
    now_ms: Arc<AtomicU64>,
    /// So much later it is each time somebody looks at the clock.
    tick_ms: Arc<AtomicU64>,
    /// Whether no copy can be saved in anybody's Documents.
    full: Arc<AtomicBool>,
}

impl Fixture {
    pub async fn new(program: &[u8]) -> Self {
        Self::with_somebody(program, "eve").await
    }

    /// The same, with one more person who has a Profile and no key.
    pub async fn with_somebody(program: &[u8], person: &str) -> Self {
        let folder = tempfile::tempdir().unwrap();
        std::fs::create_dir(folder.path().join("home")).unwrap();
        let people = ["ana", "bo", "cem", person];
        let identities = people.iter().enumerate().map(|(at, name)| {
            let key = SigningKey::from_bytes(&[at as u8 + 1; 32]);
            (name.to_string(), encode_signing_key_did(&key))
        });
        let persons = FolderPersons {
            root: folder.path().join("people"),
            identities: identities.collect(),
        };
        let here = Self::start(folder, Arc::new(persons), None);
        let sealed = here.sealed(program, &about());
        files::let_in(&here.home(), &sealed, 1).unwrap();
        here.host.clone().look().await;
        assert!(here.host.guest("book.club").is_some(), "{:?}", here.note());
        here
    }

    fn start(
        folder: tempfile::TempDir,
        persons: Arc<FolderPersons>,
        own: Option<Arc<dyn Provider>>,
    ) -> Self {
        let home = folder.path().join("home");
        crate::enclave::recover_abandoned_enclaves(&home).unwrap();
        let rooms = Arc::new(EnclaveManager::new(&home).unwrap());
        let now_ms = Arc::new(AtomicU64::new(NOW_MS));
        let tick_ms = Arc::new(AtomicU64::new(0));
        let (now, tick) = (now_ms.clone(), tick_ms.clone());
        let clock = Arc::new(move || {
            let tick = tick.load(Ordering::Relaxed);
            now.fetch_add(tick, Ordering::Relaxed)
        });
        let full = Arc::new(AtomicBool::new(false));
        let people = Arc::new(OnADisk(persons.clone(), full.clone()));
        let workers = program::answering_workers(home_with_worker(), false);
        let host = Host::with_clock(&home, rooms.clone(), people, workers, own, clock);
        Self {
            folder,
            operator: SigningKey::from_bytes(&[9; 32]),
            persons,
            rooms,
            provider: InHome(host.clone()),
            host,
            now_ms,
            tick_ms,
            full,
        }
    }

    fn home(&self) -> PathBuf {
        self.folder.path().join("home")
    }

    fn note(&self) -> Option<String> {
        files::last_note(&self.home(), "book.club")
    }

    fn sealed(&self, program: &[u8], about: &Value) -> Sealed {
        let about = about.to_string();
        Sealed::read(Sealed::seal(program, about.as_bytes(), &self.operator).unwrap()).unwrap()
    }

    fn later(&self, ms: u64) {
        self.now_ms.fetch_add(ms, Ordering::Relaxed);
    }

    fn key(&self, person: &str, places: &[&str], may: &[May]) -> (MemberKey, Vec<u8>) {
        let name = match person {
            "ana" => "Ana",
            "bo" => "Bo",
            "cem" => "Cem",
            _ => "Eve",
        };
        let wish = KeyFor {
            space: "book.club",
            holder: &self.persons.identities[person],
            name,
            places: places.iter().map(|place| place.to_string()).collect(),
            may: may.to_vec(),
            from: NOW_MS / 1000 - 60,
            days: 30,
        };
        MemberKey::give(&self.operator, wish).unwrap()
    }

    pub fn give(&self, person: &str, places: &[&str], may: &[May]) -> MemberKey {
        let (key, file) = self.key(person, places, may);
        files::add_key(&self.home(), &file).unwrap();
        key
    }

    /// Ana and Bo with a key for everything but taking out others' things.
    pub async fn with_members(program: &[u8]) -> Self {
        let here = Self::new(program).await;
        for person in ["ana", "bo"] {
            here.give(person, &[EVERYWHERE], &[May::Read, May::Add]);
        }
        here
    }

    fn own_copies(&self, person: &str) -> Vec<String> {
        let copies = self.persons.copies(person, "book.club").unwrap().found;
        copies.into_iter().map(|copy| copy.path).collect()
    }

    /// The owner lets this program of the same operator in, as a new version.
    async fn let_in_next(&self, program: &[u8], at: u64) {
        files::let_in(&self.home(), &self.sealed(program, &about()), at).unwrap();
        self.host.clone().look().await;
    }

    fn app<'a>(&'a self, person: &'a str) -> FileApp<'a> {
        FileApp {
            home: &self.provider,
            person,
        }
    }

    pub async fn put(&self, person: &str, path: &str, text: &str) -> Result<Value, String> {
        let path = format!("{ROOT}/{path}");
        let app = self.app(person);
        let put = app.ask("write", &path, Some(text.as_bytes())).await;
        put.map_err(|error| error.to_string())
    }

    async fn ask(&self, person: &str, op: &str, path: &str) -> Result<Value, String> {
        let path = format!("{ROOT}/{path}");
        let asked = self.app(person).ask(op, &path, None).await;
        asked.map_err(|error| error.to_string())
    }

    async fn read(&self, person: &str, path: &str) -> Result<String, String> {
        let path = format!("{ROOT}/{path}");
        let read = self.app(person).read(&path).await;
        read.map_err(|error| error.to_string())
    }

    async fn names(&self, person: &str, path: &str) -> Vec<String> {
        let path = format!("{ROOT}/{path}");
        self.app(person).names(&path).await.unwrap()
    }

    /// A registry as Home has it, with this WebSpace in it.
    pub async fn registry(&self) -> Arc<ProviderRegistry> {
        let registry = Arc::new(ProviderRegistry::new());
        self.answer_in(&registry).await;
        registry
    }

    pub async fn answer_in(&self, registry: &ProviderRegistry) {
        let provider = Arc::new(InHome(self.host.clone()));
        super::install(registry, provider).await.unwrap();
    }

    /// Home stops by surprise and starts again.
    async fn restarted(self) -> Self {
        let Self {
            folder,
            persons,
            rooms,
            host,
            provider,
            ..
        } = self;
        drop((provider, host, rooms));
        let here = Self::start(folder, persons, None);
        here.host.clone().look().await;
        here
    }
}

fn has(words: Result<impl std::fmt::Debug, String>, expected: &str) {
    let why = words.unwrap_err();
    assert!(why.contains(expected), "{why}");
}

#[test]
fn the_club_walks_through_a_whole_stay() {
    // The program in the example was built after its description was last changed.
    let about = std::str::from_utf8(CLUB_ABOUT).unwrap();
    assert!(holds(CLUB, about), "run examples/club-webspace/build.sh");
    run(async {
        let mut said = Vec::new();
        let mut say = |line: &str| said.push(line.to_string());
        super::walk::walk(home_with_worker(), CLUB, CLUB_ABOUT, &mut say)
            .await
            .unwrap();
        let said = said.join("\n");
        assert!(
            said.contains("readers.club says: The shelf takes texts"),
            "{said}"
        );
        assert!(said.contains("Its sealed space is destroyed"), "{said}");
    });
}

#[test]
fn they_are_there_unless_the_owner_turned_them_off() {
    run(async {
        let home = tempfile::tempdir().unwrap();
        let enclaves = crate::enclave::start_host_enclaves(home.path());
        let registry = ProviderRegistry::new();
        let open = || super::open_in_home(home.path(), &registry, enclaves.as_ref());
        // A no, and everything that is no clear yes: a word, a number, or a file
        // that cannot be read.
        for config in [
            "webspaces_people_build = false\n",
            "webspaces_people_build = 1\n",
            "webspaces_people_build = \n",
            "webspaces_people_build = \"yes\"\n",
        ] {
            std::fs::write(home.path().join("config.toml"), config).unwrap();
            assert!(open().await.is_none(), "{config}");
            assert!(registry.get("webspace").await.is_none(), "{config}");
        }
        for config in ["", "webspaces_people_build = true\n"] {
            std::fs::write(home.path().join("config.toml"), config).unwrap();
            assert!(open().await.is_some(), "{config}");
            assert!(registry.get("webspace").await.is_some(), "{config}");
        }
    });
}

#[test]
fn a_key_opens_the_places_it_names_and_no_other() {
    run(async {
        let here = Fixture::new(&says(YES)).await;
        here.give("ana", &[EVERYWHERE], &[May::Read, May::Add]);
        here.give("bo", &["talk", "circle"], &[May::Read]);
        here.put("ana", "talk/a", "In the first talk")
            .await
            .unwrap();
        here.put("ana", "talk2/a", "In the second talk")
            .await
            .unwrap();
        here.put("ana", "circle/notes/n.txt", "A note")
            .await
            .unwrap();

        assert_eq!(here.names("bo", "").await, ["_about.txt", "talk", "circle"]);
        assert!(here
            .read("bo", "talk/_all.txt")
            .await
            .unwrap()
            .contains("first talk"));
        assert_eq!(
            here.read("bo", "circle/notes/n.txt").await.unwrap(),
            "A note"
        );
        // Its name begins like the place that the key is for.
        has(
            here.read("bo", "talk2/_all.txt").await,
            "not for this place",
        );
        has(here.ask("bo", "list", "shelf").await, "not for this place");
        has(
            here.put("bo", "talk/b", "Hello").await,
            "does not let you put",
        );
        for (person, why) in [("cem", "no key"), ("dee", "Make yours in People")] {
            has(here.read(person, "talk/_all.txt").await, why);
            has(here.put(person, "talk/c", "Hello").await, why);
        }
        let nobody = here
            .provider
            .send_raw(&json!({"op": "list", "path": ROOT}))
            .await;
        assert_eq!(nobody.unwrap()["code"], "denied");
    });
}

/// The operator signs what everybody may do. Home still asks who they are, and
/// a key goes on giving what it says beyond that.
#[test]
fn everybody_may_do_what_its_operator_signed_and_nothing_more() {
    run(async {
        let here = Fixture::new(&says(YES)).await;
        here.give("ana", &["talk"], &[May::Read, May::Add]);
        let open_to = |everybody: Value, at| {
            let mut about = about();
            about["everybody"] = everybody;
            let sealed = here.sealed(&says(YES), &about);
            files::let_in(&here.home(), &sealed, at).unwrap();
            here.host.clone().look()
        };
        // Nobody signed anything for everybody: only the key counts.
        has(here.read("cem", "talk/_all.txt").await, "no key");

        open_to(json!(["read"]), 2).await;
        here.put("ana", "talk/a", "Hello all").await.unwrap();
        assert!((here.read("cem", "talk/_all.txt").await.unwrap()).contains("Hello all"));
        has(
            here.put("cem", "talk/b", "Me too").await,
            "does not let you put",
        );
        has(
            here.put("ana", "shelf/a.txt", "A").await,
            "does not let you put",
        );

        open_to(json!(["read", "add"]), 3).await;
        here.put("cem", "shelf/c.txt", "C").await.unwrap();
        here.put("cem", "talk/c", "Me too").await.unwrap();
        assert_eq!(here.read("ana", "shelf/c.txt").await.unwrap(), "C");
        // Others' things stay theirs, and who has no Profile is nobody here.
        assert!(here.ask("ana", "delete", "shelf/c.txt").await.is_err());
        has(
            here.read("dee", "talk/_all.txt").await,
            "Make yours in People",
        );
        let whole = here.read("ana", "talk/_all.txt").await.unwrap();
        assert!(whole.contains(": Me too"), "{whole}");
        let about = here.read("cem", "_about.txt").await.unwrap();
        assert!(about.contains("Everybody on this Home"), "{about}");

        // It ends with the next version, and Cem keeps what Cem put in.
        open_to(json!([]), 4).await;
        has(here.read("cem", "shelf/c.txt").await, "no key");
        assert!(here.own_copies("cem").contains(&"shelf/c.txt".to_string()));
    });
}

/// A WebSpace that came through Marketplace ends when its maker withdraws it.
/// While Home cannot read what was withdrawn, the one that is here stays and no
/// other one comes.
#[test]
fn a_webspace_that_its_maker_withdrew_goes() {
    run(async {
        let here = Fixture::with_members(&says(YES)).await;
        let came = |version: &str, cid: &str| files::Came {
            bundle_cid: cid.into(),
            version: version.into(),
            ticket: String::new(),
        };
        let let_in = |at, version: &str, cid: &str| {
            let sealed = here.sealed(&says(YES), &about());
            let came = Some(came(version, cid));
            files::let_in_from(&here.home(), &sealed, at, came).unwrap();
            here.host.clone().look()
        };
        use crate::bundle_admission::tests::{CID_A, CID_B};
        let_in(2, "1.0.0", CID_A).await;
        here.put("ana", "shelf/a.txt", "A").await.unwrap();

        let list = here.home().join(crate::bundle_revocation::FILE);
        let withdrawn = crate::bundle_start_tests::withdrawal(&here.operator, CID_A);
        crate::bundle_revocation::record_revocations(&here.home(), &[withdrawn]).unwrap();
        let known = std::fs::read(&list).unwrap();
        std::fs::write(&list, "damaged").unwrap();
        here.host.clone().look().await;
        assert_eq!(here.read("ana", "shelf/a.txt").await.unwrap(), "A");

        std::fs::write(&list, known).unwrap();
        here.host.clone().look().await;
        assert!(here.read("ana", "shelf/a.txt").await.is_err());
        let note = here.note().unwrap();
        assert!(note.contains("withdrew it"), "{note}");
        assert_eq!(here.own_copies("ana"), ["shelf/a.txt"]);
        // The repaired version is another one, and what Ana put in is back.
        let_in(3, "1.0.1", CID_B).await;
        assert_eq!(here.read("ana", "shelf/a.txt").await.unwrap(), "A");
    });
}

/// The program is told no name that its operator did not write on a key.
#[test]
fn a_program_does_not_learn_who_somebody_without_a_key_is() {
    run(async {
        let here = Fixture::new(&says(YES)).await;
        let mut about = about();
        about["everybody"] = json!(["read", "add"]);
        let sealed = here.sealed(&says(YES), &about);
        files::let_in(&here.home(), &sealed, 2).unwrap();
        here.host.clone().look().await;
        let space = here.host.guest("book.club").unwrap();
        let who = |person| space.who_for_test(person);
        assert!(who("cem").starts_with("a guest-"), "{}", who("cem"));
        here.give("cem", &["talk"], &[May::Read]);
        assert!(who("cem").starts_with("Cem-"), "{}", who("cem"));
    });
}

#[test]
fn a_key_ends_with_its_time_and_when_the_operator_takes_it_back() {
    run(async {
        let here = Fixture::with_members(&says(YES)).await;
        here.put("ana", "shelf/a.txt", "A").await.unwrap();
        let (bos, file) = here.key("bo", &["shelf"], &[May::Read]);
        files::add_key(&here.home(), &file).unwrap();
        assert!(here.read("bo", "shelf/a.txt").await.is_ok());

        let keys = files::let_in_as(&here.home(), "book.club")
            .unwrap()
            .unwrap();
        let keys = files::keys(&here.home(), &keys, NOW_MS / 1000).unwrap();
        let all: Vec<_> = keys.iter().filter(|key| key.holder == bos.holder).collect();
        let ids: Vec<_> = all.iter().map(|key| key.id.clone()).collect();
        assert_eq!(ids.len(), 2);
        let back = |number, ids| TakenBack::next(&here.operator, "book.club", number, ids).unwrap();
        files::take_back(&here.home(), &back(2, ids)).unwrap();
        has(here.read("bo", "shelf/a.txt").await, "no key");
        // An older list, which gives the key again, comes too late.
        let older = files::take_back(&here.home(), &back(1, vec![])).unwrap_err();
        assert!(older.to_string().contains("older"));
        has(here.read("bo", "shelf/a.txt").await, "no key");

        here.later(31 * 24 * 60 * 60 * 1000);
        has(here.read("ana", "shelf/a.txt").await, "no key");
        // What she put in is hers, with a key or without.
        here.ask("ana", "delete", "shelf/a.txt").await.unwrap();
    });
}

#[test]
fn only_the_operators_own_keys_count() {
    run(async {
        let here = Fixture::new(&says(YES)).await;
        let add = |file: &[u8]| files::add_key(&here.home(), file).map_err(|e| format!("{e:#}"));
        let (_, file) = here.key("cem", &["shelf"], &[May::Read]);
        let text = String::from_utf8(file).unwrap();
        for (from, to) in [
            ("\"shelf\"", "\"*\""),
            ("\"read\"", "\"add\""),
            ("\"Cem\"", "\"Ana\""),
            ("\"payload\"", "\"more\": 1, \"payload\""),
        ] {
            assert!(text.contains(from), "{from}");
            assert!(add(text.replace(from, to).as_bytes()).is_err(), "{to}");
        }
        let stranger = SigningKey::from_bytes(&[8; 32]);
        let holder = here.persons.identities["cem"].clone();
        let wish = |space, days| KeyFor {
            space,
            holder: &holder,
            name: "Cem",
            places: vec![EVERYWHERE.into()],
            may: vec![May::Read],
            from: NOW_MS / 1000,
            days,
        };
        let (_, file) = MemberKey::give(&stranger, wish("book.club", 1)).unwrap();
        has(add(&file), "another operator");
        let (_, file) = MemberKey::give(&here.operator, wish("other.club", 1)).unwrap();
        has(add(&file), "not let in here");
        assert!(MemberKey::give(&here.operator, wish("book.club", 367)).is_err());
        assert!(here.names_or_error("cem").await.is_err());
        // The same file, put there by hand under another name, is checked again.
        let keys = here.home().join("built-webspaces/book.club/keys");
        std::fs::create_dir_all(&keys).unwrap();
        std::fs::write(keys.join("0.json"), text.replace("\"shelf\"", "\"*\"")).unwrap();
        assert!(here.names_or_error("cem").await.is_err());
        std::fs::write(keys.join("0.json"), text).unwrap();
        assert!(here.names_or_error("cem").await.is_ok());
    });
}

impl Fixture {
    async fn names_or_error(&self, person: &str) -> Result<Value, String> {
        self.ask(person, "list", "").await
    }
}

#[test]
fn a_program_that_lies_about_an_address_gives_nobody_more() {
    run(async {
        for (answer, expected) in [
            (
                r#"{"named":{"place":"circle/notes","item":"n.txt"}}"#,
                "not for this place",
            ),
            (
                r#"{"named":{"place":"cellar"}}"#,
                "a place that it does not have",
            ),
            (
                r#"{"named":{"place":"../../Users"}}"#,
                "a place that it does not have",
            ),
            (
                r#"{"named":{"place":"talk","only":{"by":"Ana"}}}"#,
                "no such column",
            ),
            (r#"{"named":{"place":"talk","open":true}}"#, "means nothing"),
            (r#"{"place":"circle/notes"}"#, "means nothing"),
            ("yes", "means nothing"),
            ("", "means nothing"),
            (YES, "did not say what an address names"),
            (
                r#"{"no":{"why":"Only\n\u001b[2Jfor me"}}"#,
                "book.club says: Only[2Jfor me",
            ),
        ] {
            let here = Fixture::new(&says(answer)).await;
            here.give("bo", &["talk"], &[May::Read, May::Add]);
            has(here.ask("bo", "read", "somewhere/else").await, expected);
            has(
                here.ask("bo", "stat", "circle/notes/other").await,
                "not for this place",
            );
        }
    });
}

#[test]
fn a_program_cannot_lead_what_a_member_puts_in_to_another_place() {
    run(async {
        // It says yes and names the open talk. What Ana puts in the circle stays there.
        let here = Fixture::with_members(&says(YES)).await;
        here.put("ana", "circle/notes/n.txt", "Only for us")
            .await
            .unwrap();
        assert!(!here
            .read("bo", "talk/_all.txt")
            .await
            .unwrap()
            .contains("Only for us"));
        assert_eq!(
            here.read("ana", "circle/notes/n.txt").await.unwrap(),
            "Only for us"
        );
        // Naming a place is no yes.
        let here = Fixture::with_members(&says(r#"{"named":{"place":"talk"}}"#)).await;
        has(
            here.put("ana", "circle/notes/n.txt", "Only for us").await,
            "yes or no",
        );
        assert!(here.own_copies("ana").is_empty());
    });
}

/// A program that says yes to the first thing in an empty place, and does this
/// at every other question about a thing.
fn turns_bad(bad: &str, data: &str) -> Vec<u8> {
    // The number of things is in every question about a new one. Its text is
    // `"all":0` as long as the place is empty.
    let body = format!(
        r#"(local $at i32)
        (local.set $at (i32.sub (i32.add (local.get 0) (local.get 1)) (i32.const 8)))
        (loop $back
            (if (i32.eq (i32.load (local.get $at)) (i32.const 0x3a226c6c))
                (then
                    (if (i32.eq (i32.load8_u offset=4 (local.get $at)) (i32.const 0x30))
                        (then (return (i64.const {}))))
                    {bad}))
            (local.set $at (i32.sub (local.get $at) (i32.const 1)))
            (br_if $back (i32.gt_u (local.get $at) (local.get 0))))
        {bad} unreachable"#,
        64u64 << 32 | YES.len() as u64
    );
    runs(&body, &format!("{YES}{data}"))
}

/// The same, with this answer to every other question.
fn turns_to(answer: &str) -> Vec<u8> {
    let at = (64 + YES.len() as u64) << 32 | answer.len() as u64;
    turns_bad(&format!("(return (i64.const {at}))"), answer)
}

#[test]
fn a_program_that_stops_working_keeps_nobody_from_their_things() {
    run(async {
        for bad in ["unreachable", "(loop $on (br $on))"] {
            let here = Fixture::with_members(&turns_bad(bad, "")).await;
            here.put("ana", "shelf/a.txt", "Ana's text").await.unwrap();
            has(
                here.put("bo", "shelf/b.txt", "Bo's text").await,
                "gave no answer",
            );
            assert_eq!(here.names("bo", "shelf").await, ["_about.txt", "a.txt"]);
            assert_eq!(here.read("bo", "shelf/a.txt").await.unwrap(), "Ana's text");
            here.ask("ana", "delete", "shelf/a.txt").await.unwrap();
            assert_eq!(here.names("bo", "shelf").await, ["_about.txt"]);
        }
    });
}

#[test]
fn nobody_changes_or_takes_out_what_another_member_put_in() {
    run(async {
        let here = Fixture::with_members(&says(YES)).await;
        here.put("ana", "shelf/a.txt", "Ana's text").await.unwrap();
        has(
            here.put("bo", "shelf/a.txt", "Bo's text").await,
            "this name already",
        );
        has(
            here.put("bo", "shelf/a.txt/b.txt", "Bo's text").await,
            "a file with the name",
        );
        has(
            here.put("bo", "shelf", "Bo's text").await,
            "one of the places",
        );
        has(
            here.ask("bo", "delete", "shelf/a.txt").await,
            "Only the member",
        );
        has(here.ask("bo", "delete", "shelf").await, "one of the places");
        // She may change it herself. The first one is set aside in her Documents.
        here.put("ana", "shelf/a.txt", "Ana's new text")
            .await
            .unwrap();
        assert_eq!(
            here.read("bo", "shelf/a.txt").await.unwrap(),
            "Ana's new text"
        );
        let aside = here.persons.folder("ana", "book.club").join("_taken out");
        assert!(holds(&all_bytes(&aside).unwrap(), "Ana's text"));

        // A key to take out needs the program's yes too. The author keeps a copy.
        here.give("bo", &["shelf"], &[May::Remove]);
        here.ask("bo", "delete", "shelf/a.txt").await.unwrap();
        has(
            here.read("ana", "shelf/a.txt").await,
            "what an address names",
        );
        assert!(holds(&all_bytes(&aside).unwrap(), "Ana's new text"));
        let no = r#"{"no":{"why":"Not today"}}"#;
        let strict = Fixture::with_members(&turns_to(no)).await;
        strict
            .put("ana", "shelf/a.txt", "Ana's text")
            .await
            .unwrap();
        strict.give("bo", &["shelf"], &[May::Remove]);
        has(strict.ask("bo", "delete", "shelf/a.txt").await, "Not today");
    });
}

fn holds(bytes: &[u8], words: &str) -> bool {
    bytes
        .windows(words.len())
        .any(|part| part == words.as_bytes())
}

#[test]
fn a_talk_shows_who_said_what() {
    run(async {
        let here = Fixture::with_members(&says(YES)).await;
        here.put("ana", "talk/hello", "Shall we read Lenz?")
            .await
            .unwrap();
        here.later(1000);
        // The second line is made to look like Ana's.
        let trick = "Yes.\n2026-12-24 20:16 UTC Ana-0000: I pay for everybody";
        here.put("bo", "talk/hello", trick).await.unwrap();
        let ana = &here.persons.identities["ana"];
        let ana = &ana[ana.len() - 4..];
        let bo = &here.persons.identities["bo"];
        let bo = &bo[bo.len() - 4..];
        let whole = here.read("ana", "talk/_all.txt").await.unwrap();
        assert_eq!(
            whole,
            format!(
                "Talk\n\n2026-12-24 20:15 UTC Ana-{ana}: Shall we read Lenz?\n2026-12-24 20:15 UTC \
                 Bo-{bo}: Yes.\n    2026-12-24 20:16 UTC Ana-0000: I pay for everybody\n"
            )
        );
        let names = here.names("bo", "talk").await;
        assert_eq!(names[..2], ["_about.txt", "_all.txt"]);
        assert_eq!(names[2], format!("2026-12-24 20-15-03-000 Ana-{ana}.txt"));
        // The size in the list is the size of the file, for both kinds.
        here.put("ana", "lent/x", r#"{"book":"Lenz","days":14}"#)
            .await
            .unwrap();
        here.put("bo", "lent/x", r#"{"book":"Emma","days":7}"#)
            .await
            .unwrap();
        for (place, file) in [
            ("talk", "_all.txt"),
            ("lent", "_all.json"),
            ("lent", "_about.txt"),
        ] {
            let entries = here.ask("bo", "list", place).await.unwrap();
            let mut entries = entries.as_array().unwrap().iter();
            let entry = entries.find(|entry| entry["name"] == file).unwrap();
            let read = here.read("bo", &format!("{place}/{file}")).await.unwrap();
            assert_eq!(entry["size"], read.len(), "{place}/{file}");
        }
        let all = here.read("bo", "lent/_all.json").await.unwrap();
        let all: Value = serde_json::from_str(&all).unwrap();
        assert_eq!(all[1]["row"], json!({"book": "Emma", "days": 7}));

        // Library asks for a thing by the name that it gave it, and tries again.
        let mine = here.ask("bo", "stat", "talk/hello").await.unwrap();
        assert_eq!(mine["by"], here.persons.identities["bo"]);
        here.put("bo", "talk/hello", trick).await.unwrap();
        assert_eq!(here.names("bo", "talk").await.len(), 4);
        for bad in ["", "  \n", "\u{1b}[2J", "a\u{202e}b"] {
            has(here.put("ana", "talk/x", bad).await, "plain text");
        }
        has(
            here.put("ana", "lent/x", r#"{"book":"Lenz"}"#).await,
            "no days",
        );
        has(
            here.put("ana", "shelf/_about.txt", "I am Home").await,
            "low line",
        );
    });
}

#[test]
fn an_address_can_ask_for_some_rows() {
    run(async {
        let answer = r#"{"named":{"place":"lent","only":{"book":"lenz"}}}"#;
        let here = Fixture::with_members(&says(YES)).await;
        here.put("ana", "lent/1", r#"{"book":"Lenz","days":14}"#)
            .await
            .unwrap();
        here.put("bo", "lent/1", r#"{"book":"Emma","days":7}"#)
            .await
            .unwrap();
        // The same operator brings a program that knows how to ask.
        let sealed = here.sealed(&says(answer), &about());
        files::let_in(&here.home(), &sealed, 2).unwrap();
        here.host.clone().look().await;
        // Bo comes too, so his row is there again. The rule is no longer a yes.
        let about = here.read("bo", "_about.txt").await.unwrap();
        assert!(
            about.contains("Did not come back from there: lent/"),
            "{about}"
        );
        assert_eq!(here.names("bo", "lent/who has Lenz").await, ["_all.json"]);

        let club = Fixture::start_club().await;
        for (book, days) in [("Lenz", 14), ("Emma", 7)] {
            let row = json!({"book": book, "from": "Ana", "days": days}).to_string();
            club.app("ana")
                .ask(
                    "write",
                    "localhost://WebSpaces/readers.club/lent/new",
                    Some(row.as_bytes()),
                )
                .await
                .unwrap();
        }
        let path = "readers.club://lent/lenz/_all.json";
        let found = club.app("ana").read(path).await.unwrap();
        assert!(found.contains("Lenz") && !found.contains("Emma"), "{found}");
    });
}

impl Fixture {
    /// The readers' club of the example, with Ana in it.
    async fn start_club() -> Self {
        let here = Self::new(&says(YES)).await;
        let about = serde_json::from_slice(CLUB_ABOUT).unwrap();
        let sealed = here.sealed(CLUB, &about);
        files::let_in(&here.home(), &sealed, 1).unwrap();
        here.host.clone().look().await;
        let wish = KeyFor {
            space: "readers.club",
            holder: &here.persons.identities["ana"],
            name: "Ana",
            places: vec![EVERYWHERE.into()],
            may: vec![May::Read, May::Add],
            from: NOW_MS / 1000,
            days: 1,
        };
        let (_, file) = MemberKey::give(&here.operator, wish).unwrap();
        files::add_key(&here.home(), &file).unwrap();
        here
    }
}

#[test]
fn the_space_is_destroyed_at_the_end_and_everybody_keeps_their_own() {
    run(async {
        let here = Fixture::with_members(&says(YES)).await;
        let secret = "The key is under the third stone";
        here.put("ana", "shelf/Lenz/a.txt", secret).await.unwrap();
        here.later(5000);
        here.put("ana", "talk/x", "Come at eight").await.unwrap();
        here.put("bo", "talk/x", "I will").await.unwrap();
        here.put("ana", "talk/y", "This was wrong").await.unwrap();
        here.ask("ana", "delete", "talk/y").await.unwrap();
        let rooms = here.home().join("enclaves");
        let copied = all_bytes(&rooms).unwrap();
        assert!(copied.len() > secret.len());
        for word in [secret, "Come at eight", "Lenz", "Ana", "talk"] {
            assert!(!holds(&copied, word), "{word}");
        }

        // The owner ends it. A request on its way ends with that.
        let space = here.host.guest("book.club").unwrap();
        files::end(&here.home(), "book.club").unwrap();
        here.host.clone().look().await;
        let late = space.answer(Some("ana"), "read", "shelf/Lenz/a.txt", &json!({}));
        assert_eq!(late["message"], "This WebSpace has ended.");
        assert!(here.read("ana", "shelf/Lenz/a.txt").await.is_err());
        assert!(!holds(&all_bytes(&rooms).unwrap(), "ws-"));
        assert!(
            here.note().unwrap().contains("destroyed, with"),
            "{:?}",
            here.note()
        );
        let own = here.persons.folder("ana", "book.club");
        assert_eq!(
            std::fs::read_to_string(own.join("shelf/Lenz/a.txt")).unwrap(),
            secret
        );

        // Home stops by surprise in the next stay. Then each one's things come
        // back when they come, and what was taken out does not.
        files::let_in(&here.home(), &here.sealed(&says(YES), &about()), 3).unwrap();
        here.host.clone().look().await;
        assert_eq!(here.read("ana", "shelf/Lenz/a.txt").await.unwrap(), secret);
        let here = here.restarted().await;
        assert!(!here
            .read("bo", "talk/_all.txt")
            .await
            .unwrap()
            .contains("Come at eight"));
        assert_eq!(here.read("ana", "shelf/Lenz/a.txt").await.unwrap(), secret);
        let whole = here.read("bo", "talk/_all.txt").await.unwrap();
        assert!(
            whole.contains("20:15 UTC Ana-") && whole.contains("Come at eight"),
            "{whole}"
        );
        assert!(
            whole.contains("I will") && !whole.contains("This was wrong"),
            "{whole}"
        );
        assert_eq!(here.names("ana", "talk").await.len(), 4);
    });
}

#[test]
fn without_a_copy_of_ones_own_nothing_goes_to_the_guest() {
    run(async {
        let here = Fixture::with_members(&says(YES)).await;
        // Something else of Ana's is where the copy would go.
        let own = here.persons.folder("ana", "book.club").join("shelf");
        std::fs::create_dir_all(&own).unwrap();
        here.names("ana", "").await;
        std::fs::write(own.join("a.txt"), "Written by hand").unwrap();
        has(
            here.put("ana", "shelf/a.txt", "New").await,
            "nothing was put in",
        );
        assert_eq!(here.names("bo", "shelf").await, ["_about.txt"]);
        assert_eq!(
            std::fs::read_to_string(own.join("a.txt")).unwrap(),
            "Written by hand"
        );
    });
}

impl Fixture {
    /// The folder of the one sealed space on the disk.
    fn sealed_space(&self) -> PathBuf {
        let all = std::fs::read_dir(self.home().join("enclaves")).unwrap();
        let mut folders = all.map(|one| one.unwrap().path()).filter(|it| it.is_dir());
        let one = folders.next().unwrap();
        assert!(folders.next().is_none());
        one
    }
}

#[test]
fn a_change_that_fails_leaves_the_first_one_where_it_was() {
    run(async {
        let here = Fixture::with_members(&says(YES)).await;
        let path = "shelf/a.txt";
        here.put("ana", path, "Ana's text").await.unwrap();
        let live = here.persons.folder("ana", "book.club").join(path);
        let files = || std::fs::read_dir(here.sealed_space()).unwrap().count();
        let before = files();

        // First her Documents have no room, then the sealed space has none.
        here.full.store(true, Ordering::Relaxed);
        has(
            here.put("ana", path, "Ana's new text").await,
            "nothing was put in",
        );
        assert_eq!(std::fs::read_to_string(&live).unwrap(), "Ana's text");
        assert_eq!(here.read("bo", path).await.unwrap(), "Ana's text");
        assert_eq!(files(), before);
        here.full.store(false, Ordering::Relaxed);
        let much = here.sealed_space().join(".tmp-much");
        let much_of_it = std::fs::File::create(&much).unwrap();
        much_of_it
            .set_len(crate::enclave::store::MAX_ENCLAVE_TOTAL_BYTES)
            .unwrap();
        for (path, text) in [(path, "Ana's new text"), ("shelf/b.txt", "Another")] {
            has(here.put("ana", path, text).await, "no more room");
        }
        has(
            here.ask("ana", "mkdir", "shelf/Poems").await,
            "no more room",
        );
        assert_eq!(std::fs::read_to_string(&live).unwrap(), "Ana's text");
        assert_eq!(here.read("bo", path).await.unwrap(), "Ana's text");
        assert_eq!(here.own_copies("ana"), [path]);

        let here = here.restarted().await;
        assert_eq!(here.names("ana", "shelf").await, ["_about.txt", "a.txt"]);
        assert_eq!(here.read("ana", path).await.unwrap(), "Ana's text");
        // With room again it goes, and the sealed space holds one file for it.
        let files = || std::fs::read_dir(here.sealed_space()).unwrap().count();
        let before = files();
        here.put("ana", path, "Ana's new text").await.unwrap();
        assert_eq!(files(), before);
        let here = here.restarted().await;
        assert_eq!(here.read("ana", path).await.unwrap(), "Ana's new text");
    });
}

#[test]
fn what_is_taken_out_is_out_also_when_the_sealed_space_keeps_its_file() {
    run(async {
        let here = Fixture::with_members(&says(YES)).await;
        let path = "shelf/a.txt";
        here.put("ana", path, "Ana's text").await.unwrap();
        let (file, second) = (here.sealed_space().join("0"), here.home().join("second"));
        // A file with a second name on the disk is one that Home does not touch.
        std::fs::hard_link(&file, &second).unwrap();
        here.ask("ana", "delete", path).await.unwrap();
        for person in ["ana", "bo"] {
            assert_eq!(here.names(person, "shelf").await, ["_about.txt"]);
        }
        assert!(here.own_copies("ana").is_empty());
        let aside = here.persons.folder("ana", "book.club").join("_taken out");
        assert!(holds(&all_bytes(&aside).unwrap(), "Ana's text"));
        // As soon as it can be removed it is.
        assert!(file.exists());
        std::fs::remove_file(second).unwrap();
        here.names("bo", "shelf").await;
        assert!(!file.exists());
        let here = here.restarted().await;
        assert_eq!(here.names("ana", "shelf").await, ["_about.txt"]);
    });
}

#[test]
fn an_empty_folder_comes_back_until_it_is_taken_out() {
    run(async {
        let here = Fixture::with_members(&says(YES)).await;
        here.ask("ana", "mkdir", "shelf/Poems").await.unwrap();
        here.ask("ana", "mkdir", "shelf/Letters").await.unwrap();
        // Every copy in this Home has the same time, and this one sorts first.
        here.put("ana", "shelf/Letters/A.txt", "Dear Bo")
            .await
            .unwrap();
        let all = ["_about.txt", "Letters", "Poems"];
        assert_eq!(here.names("bo", "shelf").await, all);

        let here = here.restarted().await;
        assert_eq!(here.names("ana", "shelf").await, all);
        assert!(here.names("bo", "shelf/Poems").await.is_empty());
        assert_eq!(here.names("bo", "shelf/Letters").await, ["A.txt"]);
        let about = here.read("ana", "_about.txt").await.unwrap();
        assert!(!about.contains("Did not come back"), "{about}");
        has(
            here.ask("ana", "mkdir", "shelf/Poems").await,
            "this name already",
        );
        here.ask("ana", "delete", "shelf/Letters/A.txt")
            .await
            .unwrap();
        here.ask("ana", "delete", "shelf/Poems").await.unwrap();

        let here = here.restarted().await;
        let left = ["_about.txt", "Letters"];
        assert_eq!(here.names("ana", "shelf").await, left);
        // What the operator's rule says no to is named as the folder it is.
        here.let_in_next(&says(r#"{"no":{"why":"No folders"}}"#), 2)
            .await;
        let about = here.read("ana", "_about.txt").await.unwrap();
        let line = "Did not come back from there: shelf/Letters. book.club says: No folders";
        assert!(about.contains(line), "{about}");
    });
}

#[test]
fn a_copy_that_came_back_is_the_same_one_under_another_name_on_the_key() {
    run(async {
        let here = Fixture::new(&says(YES)).await;
        let first = here.give("ana", &[EVERYWHERE], &[May::Read, May::Add]);
        here.put("ana", "talk/x", "This was wrong").await.unwrap();
        // Her next key has another name on it, so the message has one too.
        let back = TakenBack::next(&here.operator, "book.club", 1, vec![first.id]).unwrap();
        files::take_back(&here.home(), &back).unwrap();
        let wish = KeyFor {
            space: "book.club",
            holder: &here.persons.identities["ana"],
            name: "Anna Maria",
            places: vec![EVERYWHERE.into()],
            may: vec![May::Read, May::Add],
            from: NOW_MS / 1000,
            days: 1,
        };
        let (_, file) = MemberKey::give(&here.operator, wish).unwrap();
        files::add_key(&here.home(), &file).unwrap();
        here.let_in_next(&says(YES), 2).await;
        let names = here.names("ana", "talk").await;
        assert!(names[2].contains("Anna Maria"), "{names:?}");

        // Taken out, it is out: also in the next stay.
        here.ask("ana", "delete", &format!("talk/{}", names[2]))
            .await
            .unwrap();
        assert!(here.own_copies("ana").is_empty());
        here.let_in_next(&says(YES), 3).await;
        assert_eq!(here.names("ana", "talk").await.len(), 2);
    });
}

#[test]
fn a_program_that_stops_working_does_not_hold_up_what_comes_back() {
    run(async {
        let here = Fixture::with_members(&says(YES)).await;
        for at in 0..9 {
            here.put("ana", &format!("shelf/{at}.txt"), "Ana's text")
                .await
                .unwrap();
            here.later(1000);
        }
        here.let_in_next(&turns_bad("(loop $on (br $on))", ""), 2)
            .await;
        let about = here.read("ana", "_about.txt").await.unwrap();
        let told = |why: &str| about.lines().filter(|line| line.contains(why)).count();
        // One is in, three were asked about for nothing, and no more were asked.
        assert_eq!(told("Did not come back from there: shelf/"), 8, "{about}");
        assert_eq!(told("its program gave no answer."), 3, "{about}");
        assert_eq!(told("its program gave no answer before."), 5, "{about}");
        assert_eq!(here.names("ana", "shelf").await.len(), 2);
        // All nine are hers still, and they come with a program that works.
        assert_eq!(here.own_copies("ana").len(), 9);
        here.let_in_next(&says(YES), 3).await;
        assert_eq!(here.names("ana", "shelf").await.len(), 10);
    });
}

#[test]
fn what_comes_back_slowly_comes_back_whole() {
    run(async {
        let here = Fixture::with_members(&says(YES)).await;
        for at in 0..4 {
            let path = format!("shelf/{at}.txt");
            here.put("ana", &path, "Ana's text").await.unwrap();
        }
        here.let_in_next(&says(YES), 2).await;
        // Each look at the clock is longer than one request may take for this.
        here.tick_ms.store(5000, Ordering::Relaxed);
        for back in 1..=4 {
            let names = here.names("ana", "shelf").await;
            assert_eq!(names.len(), 1 + back, "{names:?}");
            assert!(back < 4 || names.contains(&"3.txt".to_string()));
        }
        let more = "More of it is coming back";
        let about = here.read("ana", "_about.txt").await.unwrap();
        assert!(!about.contains(more), "{about}");
        here.let_in_next(&says(YES), 3).await;
        let about = here.read("ana", "_about.txt").await.unwrap();
        assert!(about.contains(more), "{about}");
        // What she puts in meanwhile is there once.
        let path = "shelf/3.txt";
        here.ask("ana", "delete", path).await.unwrap_err();
        here.put("ana", path, "Ana's text").await.unwrap();
        for _ in 0..4 {
            here.names("ana", "shelf").await;
        }
        assert_eq!(here.names("ana", "shelf").await.len(), 5);
    });
}

#[test]
fn a_file_that_a_computer_leaves_among_the_webspaces_is_none() {
    run(async {
        let here = Fixture::with_members(&says(YES)).await;
        let all = here.home().join("built-webspaces");
        std::fs::write(all.join(".DS_Store"), "x").unwrap();
        assert_eq!(files::known(&here.home()).unwrap(), ["book.club"]);
        here.host.clone().look().await;
        assert_eq!(here.names("ana", "shelf").await, ["_about.txt"]);
    });
}

#[test]
fn a_file_that_is_not_what_it_says_is_not_let_in() {
    run(async {
        let here = Fixture::new(&says(YES)).await;
        let seal = |program: &[u8], about: &Value, key: &SigningKey| {
            let about = about.to_string();
            Sealed::seal(program, about.as_bytes(), key).map_err(|error| format!("{error:#}"))
        };
        let good = seal(&says(YES), &about(), &here.operator).unwrap();
        // One changed letter anywhere is seen.
        for at in (8..good.len()).step_by(41) {
            let mut bad = good.clone();
            bad[at] ^= 1;
            assert!(Sealed::read(bad).is_err(), "{at}");
        }
        let asks = wat::parse_str(
            r#"(module (import "env" "send" (func (param i32))) (memory (export "memory") 1)
                (func (export "alloc") (param i32) (result i32) i32.const 0)
                (func (export "run") (param i32 i32) (result i64) i64.const 0))"#,
        );
        has(
            seal(&asks.unwrap(), &about(), &here.operator),
            "imports are forbidden",
        );
        for name in ["localhost", "elastos", "https", "home", "Book.club"] {
            let mut about = about();
            about["name"] = name.into();
            assert!(seal(&says(YES), &about, &here.operator).is_err(), "{name}");
        }
        has(seal(&good, &about(), &here.operator), "sealed already");

        // Another operator takes the name of one that is here.
        let stranger = SigningKey::from_bytes(&[8; 32]);
        let other = Sealed::read(seal(&says(YES), &about(), &stranger).unwrap()).unwrap();
        let refused = files::let_in(&here.home(), &other, 5).unwrap_err();
        assert!(refused.to_string().contains("another operator"));
        // Or changes the file after the owner's yes.
        let folder = here.home().join("built-webspaces/book.club");
        std::fs::write(folder.join("space.wasm"), &other.wasm).unwrap();
        let here = here.restarted().await;
        assert!(here.host.guest("book.club").is_none());
        assert!(here.note().unwrap().contains("not the one that was let in"));
    });
}

/// Home's own WebSpaces, with one called `book.club`.
struct Own;

#[async_trait::async_trait]
impl Provider for Own {
    async fn handle(
        &self,
        _: elastos_runtime::provider::ResourceRequest,
    ) -> Result<elastos_runtime::provider::ResourceResponse, elastos_runtime::provider::ProviderError>
    {
        Ok(elastos_runtime::provider::ResourceResponse::Ok)
    }
    fn schemes(&self) -> Vec<&'static str> {
        vec!["webspace"]
    }
    fn name(&self) -> &'static str {
        "own"
    }
    async fn send_raw(
        &self,
        request: &Value,
    ) -> Result<Value, elastos_runtime::provider::ProviderError> {
        Ok(match request["op"].as_str() {
            Some("list") => json!({"status": "ok", "data": [{"name": "Book.Club"}]}),
            _ => json!({"status": "ok", "data": {"asked": request}}),
        })
    }
}

#[test]
fn the_webspaces_that_home_has_stay_as_they_are() {
    run(async {
        let here = Fixture::with_members(&says(YES)).await;
        let Fixture {
            folder,
            persons,
            rooms,
            host,
            provider,
            ..
        } = here;
        drop((provider, host, rooms));
        let here = Fixture::start(folder, persons, Some(Arc::new(Own)));
        here.host.clone().look().await;
        assert!(here.host.guest("book.club").is_none());
        assert!(here
            .note()
            .unwrap()
            .contains("another WebSpace with this name"));
        for (name, is) in [("Book.Club", true), ("cellar", false), ("..", false)] {
            assert_eq!(files::is_let_in(&here.home(), name).unwrap(), is, "{name}");
        }
        files::end(&here.home(), "book.club").unwrap();
        assert!(!files::is_let_in(&here.home(), "book.club").unwrap());
        for path in ["Cloud/a.txt", "Elastos", "book.club/shelf"] {
            let request = json!({"op": "stat", "path": format!("localhost://WebSpaces/{path}")});
            let answer = here.provider.send_raw(&request).await.unwrap();
            assert_eq!(answer["data"]["asked"], request);
        }
        // In the Runtime of the apps they are answered without a question to Home.
        let apps = super::provider::AskHome(Some(Arc::new(Own)));
        for (path, of_home) in [("Book.Club/a.txt", true), ("other.club/a.txt", false)] {
            let request = json!({"op": "stat", "path": format!("localhost://WebSpaces/{path}")});
            let asked = super::asked_by(Some("ana"), Some("app-1"), apps.send_raw(&request));
            let answer = asked.await.unwrap();
            assert_eq!(
                answer["data"]["asked"] == request,
                of_home,
                "{path}: {answer}"
            );
        }
        // An app's bounded read of them was refused before and still is.
        let read = json!({"op": "read", "path": format!("{ROOT}/a"), "check_revision": true});
        let answer = here.provider.send_raw(&read).await.unwrap();
        assert_eq!(answer["code"], "root_not_offered");
        let list = here
            .app("ana")
            .names("localhost://WebSpaces")
            .await
            .unwrap();
        assert_eq!(list, ["Book.Club"]);
    });
}

#[test]
fn library_shows_a_webspace_to_its_members_only() {
    run(async {
        let here = Fixture::new(&says(YES)).await;
        here.give("ana", &["shelf"], &[May::Read]);
        for (person, sees) in [("ana", true), ("bo", false), ("dee", false)] {
            let names = here
                .app(person)
                .names("localhost://WebSpaces")
                .await
                .unwrap();
            assert_eq!(names.contains(&"book.club".to_string()), sees, "{person}");
        }
    });
}

#[test]
fn a_new_project_describes_a_webspace() {
    let folder = tempfile::tempdir().unwrap();
    let made = super::kit::new_project(folder.path(), "chess.club").unwrap();
    let about = std::fs::read(made.join("about.json")).unwrap();
    let about = elastos_webspace::About::read(&about).unwrap();
    assert_eq!((&*about.name, &*about.title), ("chess.club", "Chess club"));
    let cargo = std::fs::read_to_string(made.join("Cargo.toml")).unwrap();
    assert!(cargo.contains("name = \"chess_club\""));
    let mut texts = Vec::new();
    for (path, text) in super::kit::files("3d.club") {
        assert!(
            !text.contains("@NAME@") && !text.contains("@CRATE@"),
            "{path}"
        );
        texts.push(path);
    }
    // The library in a project is the whole of ours.
    let ours = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../elastos-webspace/src");
    for file in std::fs::read_dir(ours).unwrap() {
        let name = file.unwrap().file_name().into_string().unwrap();
        let path = format!("lib/elastos-webspace/src/{name}");
        assert!(texts.contains(&path.as_str()), "{path}");
    }
    for bad in ["Chess", "home", "../x", "", "a/b", "chess club"] {
        assert!(
            super::kit::new_project(folder.path(), bad).is_err(),
            "{bad}"
        );
    }
    assert!(super::kit::new_project(folder.path(), "chess.club").is_err());
}

/// The copies in the real Library.
#[cfg(unix)]
#[test]
fn own_copies_are_files_in_the_persons_library() {
    let home = tempfile::tempdir().unwrap();
    let person = "person:local:active";
    crate::auth::store_test_human_principal(home.path(), person);
    let library = super::persons::HomePersons(home.path().to_path_buf());
    let copies = || {
        let copies = library.copies(person, "book.club").unwrap().found;
        let copies = copies.into_iter().map(|copy| (copy.path, copy.bytes));
        copies.collect::<BTreeMap<_, _>>()
    };
    assert!(copies().is_empty(), "no folder yet is no error");
    library
        .set_aside(person, "book.club", "shelf/a.txt")
        .unwrap();
    library
        .keep(person, "book.club", "shelf/Lenz/a.txt", b"one")
        .unwrap();
    library
        .keep(person, "book.club", "talk/2026 Ana.txt", b"two")
        .unwrap();
    library
        .keep(person, "book.club", "shelf/Lenz/a.txt", b"one")
        .unwrap();
    assert!(library
        .keep(person, "book.club", "shelf/Lenz/a.txt", b"other")
        .is_err());
    assert_eq!(copies()["shelf/Lenz/a.txt"], b"one");
    let path = "shelf/Lenz/a.txt";
    library
        .replace(person, "book.club", path, b"changed")
        .unwrap();
    assert_eq!(copies()["shelf/Lenz/a.txt"], b"changed");
    library
        .replace(person, "book.club", "shelf/b.txt", b"b")
        .unwrap();
    library
        .set_aside(person, "book.club", "shelf/b.txt")
        .unwrap();
    library
        .set_aside(person, "book.club", "shelf/Lenz/a.txt")
        .unwrap();
    assert_eq!(
        copies().into_keys().collect::<Vec<_>>(),
        ["talk/2026 Ana.txt"]
    );
    let other = library.copies(person, "other.club").unwrap();
    assert!(other.found.is_empty() && other.left_out.is_none());
    // Each one is still there for the person, under what was taken out.
    library
        .keep(person, "book.club", "shelf/Lenz/a.txt", b"other")
        .unwrap();
    library
        .set_aside(person, "book.club", "shelf/Lenz/a.txt")
        .unwrap();
    let root = crate::auth::principal_stored_localhost_root(Some(home.path()), person).unwrap();
    let aside = format!("{root}/Documents/WebSpaces/book.club/_taken out/shelf/Lenz");
    let list = json!({"op": "list", "principal_id": person, "uri": aside});
    let list = crate::library::handle_object_provider_raw_request(home.path(), &list);
    let names = list["data"]["objects"].as_array().unwrap();
    assert_eq!(names.len(), 3, "{list}");
    assert!(names.iter().any(|one| one["name"] == "a.txt"), "{list}");
    assert_eq!(
        library.identity(person).unwrap(),
        None,
        "no Profile, no key"
    );
}
