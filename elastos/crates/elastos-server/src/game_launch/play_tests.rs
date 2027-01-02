//! The two viewers that ship, the games that ship, and the worker that people
//! run them in: installed as a release installs them, opened as Home opens
//! them, with Home's page on the other side.
use super::*;
use crate::auth::r4_fixture::{HUMAN_ROOT, ID};
use crate::resource_bridge::BridgePrincipal;
use crate::runtime::{LaunchInput, LaunchSelector, Runtime};
use crate::worker_load_installed_tests::{install_worker, worker_binary};
use elastos_compute::providers::screen::{AppScreen, PageSays};
use std::sync::OnceLock;
use std::time::Duration;

type Files = Vec<(String, Vec<u8>)>;
const SOON: Duration = Duration::from_secs(60);

fn capsules() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../capsules")
}

/// The manifest, the icons and the built program, as a release packs them.
fn built(source: &Path) -> Files {
    let place = tempfile::tempdir().unwrap();
    crate::runtime::tests::build_guest_component(source, place.path());
    let manifest = std::fs::read(source.join("capsule.json")).unwrap();
    let told: Value = serde_json::from_slice(&manifest).unwrap();
    let program = told["entrypoint"].as_str().unwrap().to_owned();
    let mut files = vec![("capsule.json".to_string(), manifest)];
    files.push((
        program.clone(),
        std::fs::read(place.path().join(&program)).unwrap(),
    ));
    files.extend(folder(source, "icons"));
    files
}

fn folder(source: &Path, name: &str) -> Files {
    let mut files = Files::new();
    for entry in std::fs::read_dir(source.join(name)).unwrap() {
        let entry = entry.unwrap();
        let file = entry.file_name().into_string().unwrap();
        files.push((
            format!("{name}/{file}"),
            std::fs::read(entry.path()).unwrap(),
        ));
    }
    files
}

fn games_viewer() -> &'static Files {
    static BUILT: OnceLock<Files> = OnceLock::new();
    BUILT.get_or_init(|| built(&capsules().join("gba-emulator")))
}

fn media_viewer() -> &'static Files {
    static BUILT: OnceLock<Files> = OnceLock::new();
    BUILT.get_or_init(|| built(&capsules().join("media-viewer")))
}

fn game(name: &str) -> Files {
    let source = capsules().join(name);
    let manifest = std::fs::read(source.join("capsule.json")).unwrap();
    let told: Value = serde_json::from_slice(&manifest).unwrap();
    let file = told["entrypoint"].as_str().unwrap().to_owned();
    let bytes = std::fs::read(source.join(&file)).unwrap();
    let mut files = vec![("capsule.json".into(), manifest), (file, bytes)];
    files.extend(folder(&source, "icons"));
    files
}

/// The same game on a longer cartridge. To Home it is another game: with a
/// package, a folder and a checksum of its own.
fn second_game() -> Files {
    let mut files = game("gba-nonogram");
    for (name, bytes) in &mut files {
        if name == "capsule.json" {
            let told = String::from_utf8(std::mem::take(bytes)).unwrap();
            let told = told.replace("gba-nonogram", "gba-second");
            *bytes = told.replace("/GBA/nonogram/", "/GBA/second/").into();
        } else if name.ends_with(".gba") {
            bytes.resize(4 * 1024 * 1024, 0);
        }
    }
    files
}

/// A Home with these packages, a person who is signed in, and its Runtime.
struct Place {
    _home: tempfile::TempDir,
    data: PathBuf,
    runtime: Arc<Runtime>,
    _registry: Arc<ProviderRegistry>,
    _storage: tempfile::TempDir,
}

impl Place {
    async fn with(packages: &[(&str, &Files)]) -> Self {
        let home = tempfile::tempdir().unwrap();
        let data = home.path().canonicalize().unwrap();
        let names: Vec<&str> = packages.iter().map(|(name, _)| *name).collect();
        for (name, files) in packages {
            for (file, bytes) in files.iter() {
                let path = data.join("capsules").join(name).join(file);
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(path, bytes).unwrap();
            }
        }
        // The release has the worker too: each app runs in a process of its
        // own, as in the program that people install.
        install_worker(&data, worker_binary());
        crate::setup::release_closure_tests::sign_installed_route_capsules(&data, &names);
        for name in names {
            let folder = data.join("capsules").join(name);
            crate::setup::record_install_cid(&data, &folder, &folder);
        }
        let now = crate::auth::now_ts();
        let person = crate::auth::store_test_human_principal(&data, ID);
        let grant = elastos_runtime::auth::AuthSessionGrantV1 {
            principal_did: None,
            schema: elastos_runtime::auth::AuthSessionGrantV1::SCHEMA.into(),
            session_id: "auth:games".into(),
            grant_id: "grant:games".into(),
            principal_id: person.principal_id,
            proof_binding_id: person.proof_binding_id,
            issued_at: now,
            expires_at: now + 3_600,
            apps: vec!["home".into()],
        };
        crate::auth::store_session_grant(&data, grant).unwrap();
        let storage = tempfile::tempdir().unwrap();
        let kept = elastos_storage::providers::LocalFSProvider::new(storage.path());
        let runtime = Arc::new(Runtime::with_providers_and_component(
            Arc::new(kept.await.unwrap()),
            Vec::new(),
            Some(Arc::new(crate::worker_load_home::app_provider(&data))),
        ));
        runtime
            .configure_capsule_admission(&data, &[], false)
            .await
            .unwrap();
        let audit = Arc::new(elastos_runtime::primitives::audit::AuditLog::new());
        let rights = elastos_runtime::capability::CapabilityManager::new(
            Arc::new(elastos_runtime::capability::CapabilityStore::new()),
            audit.clone(),
            Arc::new(elastos_runtime::primitives::metrics::MetricsManager::new()),
        );
        let asked = elastos_runtime::capability::pending::PendingRequestStore::new(audit);
        let registry = Arc::new(ProviderRegistry::new());
        let (rights, asked) = (Arc::new(rights), Arc::new(asked));
        runtime
            .set_provider_registry(registry.clone(), rights, asked, data.clone())
            .await;
        runtime.serve_screens(&data);
        Self {
            _home: home,
            data,
            runtime,
            _registry: registry,
            _storage: storage,
        }
    }

    async fn open(&self, app: &str, with: Option<LaunchSelector>) -> Page {
        let grant = crate::api::gateway::VerifiedLaunchGrant::for_test(ID);
        let person = BridgePrincipal::from_grant(&grant, "auth:games", "grant:games");
        let folder = self.data.join("capsules").join(app);
        let started = self.runtime.start_local_with_signer(
            &folder,
            Vec::new(),
            Some(person),
            None,
            with.map(LaunchInput::Selector),
        );
        let started = started.await.map_err(|error| format!("{error:?}"));
        let id = started.unwrap().0.id.0;
        // It opens after its start was answered.
        let opens = async {
            loop {
                if let Some(screen) = self.runtime.app_screen(&id, app, ID).await {
                    return screen;
                }
                tokio::task::yield_now().await;
            }
        };
        let screen = tokio::time::timeout(SOON, opens).await;
        let mut page = Page {
            runtime: self.runtime.clone(),
            screen: match screen {
                Ok(screen) => screen,
                Err(_) => panic!("no screen: {:?}", self.runtime.get_capsule(&id).await),
            },
            id,
            after: 0,
            elements: BTreeMap::new(),
        };
        page.until("the first screen", |page| !page.elements.is_empty())
            .await;
        page.does(json!({ "window_shown": "wide" }));
        page
    }

    async fn close(&self, page: Page) {
        page.does(json!("window_closed"));
        assert!(page.screen.is_left(SOON).await);
        let app = self.runtime.get_capsule(&page.id).await.unwrap();
        assert!(app.ended_at.is_none(), "{:?}", app.cause);
        self.runtime.stop(&app.handle.unwrap()).await.unwrap();
    }

    /// A file in the person's Library, as Library keeps it.
    fn keep(&self, name: &str, bytes: &[u8]) -> String {
        let person = ResolvedPrincipalRoot::resolve(&self.data, &self.data, ID).unwrap();
        let uri = format!("{HUMAN_ROOT}/Documents/{name}");
        let path = rooted_localhost_fs_path(&self.data, &uri).unwrap();
        crate::auth::write_principal_root_object_if_revision_resolved(
            &self.data,
            &person,
            &uri,
            &path,
            bytes,
            PrincipalRootObjectPrecondition::Absent,
        )
        .unwrap();
        let looks = json!({ "op": "stat", "uri": uri, "principal_id": ID });
        let there = crate::library::handle_object_provider_raw_request(&self.data, &looks);
        assert_eq!(there["status"], "ok", "Library has it: {there}");
        uri
    }
}

/// Home's page, as far as it can see the app.
struct Page {
    runtime: Arc<Runtime>,
    screen: Arc<AppScreen>,
    id: String,
    after: u64,
    elements: BTreeMap<String, Value>,
}

impl Page {
    async fn look(&mut self) {
        let view = self.screen.look(self.after, Duration::from_secs(20)).await;
        let Some(view) = view else {
            // Why is known when the end of the app is written down.
            let written = async {
                loop {
                    match self.runtime.get_capsule(&self.id).await {
                        Some(app) if app.ended_at.is_none() => tokio::task::yield_now().await,
                        app => return app.and_then(|app| app.cause),
                    }
                }
            };
            panic!(
                "the app ended: {:?}",
                tokio::time::timeout(SOON, written).await
            );
        };
        self.after = view["revision"].as_u64().unwrap();
        let window = &view["windows"][0];
        for element in window["elements"].as_array().unwrap() {
            let id = element["id"].as_str().unwrap().to_owned();
            self.elements.insert(id, element["body"].clone());
        }
        if let Some(order) = window["order"].as_array() {
            let there = |id: &String| order.iter().any(|it| it == id.as_str());
            self.elements.retain(|id, _| there(id));
        }
    }

    async fn until(&mut self, what: &str, is: impl Fn(&Self) -> bool) {
        let looks = async {
            while !is(self) {
                self.look().await;
            }
        };
        let there = tokio::time::timeout(SOON, looks).await;
        assert!(there.is_ok(), "{what}: {:?}", self.elements);
    }

    fn does(&self, what: Value) {
        let said = json!({ "did": { "window": 0, "seen": self.after, "what": what } });
        let said: PageSays = serde_json::from_value(said).unwrap();
        self.screen.hear(vec![said]).remove(0).unwrap();
    }

    fn press(&self, id: &str) {
        self.does(json!({ "pressed": id }));
    }

    fn says(&self, words: &str) -> bool {
        let all = serde_json::to_string(&self.elements).unwrap();
        all.contains(words)
    }

    fn is_enabled(&self, id: &str) -> bool {
        self.elements
            .get(id)
            .is_some_and(|it| it["button"]["enabled"] == true)
    }

    /// Watches the picture for `pictures` more of them. The answer is how many
    /// pieces of sound came between them that were not silent.
    async fn watch(&self, id: &str, pictures: usize, whole: (u16, u16)) -> usize {
        // A page asks for news all the while. An app that nobody looks at rests.
        let looks = async {
            let mut after = self.after;
            while let Some(view) = self.screen.look(after, Duration::from_secs(20)).await {
                after = view["revision"].as_u64().unwrap();
            }
        };
        tokio::select! {
            heard = self.pictures(id, pictures, whole) => heard,
            () = looks => panic!("the app ended"),
        }
    }

    async fn pictures(&self, id: &str, pictures: usize, whole: (u16, u16)) -> usize {
        let (mut seen, mut heard, mut first) = (0, 0, true);
        while seen < pictures {
            let next = self.screen.next_media(0, id, first);
            let next = tokio::time::timeout(SOON, next).await;
            let message = next.expect("a picture in time").expect("a picture");
            assert!(!message.is_empty(), "the picture stands still at {seen}");
            let side = |at: usize| u16::from_be_bytes([message[at], message[at + 1]]);
            match message[0] {
                1 => {
                    let (wide, high) = (side(6), side(8));
                    assert_eq!(
                        message.len(),
                        10 + usize::from(wide) * usize::from(high) * 2
                    );
                    if first {
                        assert_eq!((wide, high), whole, "the first one is whole");
                    }
                    first = false;
                    seen += 1;
                }
                _ => heard += usize::from(message[6..].iter().any(|byte| *byte != 0)),
            }
        }
        heard
    }
}

/// The game that ships and a second one play in the worker that people run:
/// pictures and sound for more than ten seconds of the game, keys, a state that
/// is there again after the app was closed, and a second window that writes
/// over nothing.
#[tokio::test(flavor = "multi_thread")]
async fn the_games_that_ship_play_in_the_app_that_ships() {
    let games = [
        ("gba-second", second_game()),
        ("gba-nonogram", game("gba-nonogram")),
    ];
    let packages = [
        ("gba-emulator", games_viewer()),
        (games[0].0, &games[0].1),
        (games[1].0, &games[1].1),
    ];
    let place = Place::with(&packages).await;
    for (name, files) in &games {
        let opened = || Some(LaunchSelector::Game(name.to_string()));
        let mut page = place.open("gba-emulator", opened()).await;
        page.until("the game", |page| page.elements.contains_key("screen"))
            .await;
        let began = std::time::Instant::now();
        let heard = page.watch("screen", 660, (240, 160)).await;
        let speed = 660.0 / began.elapsed().as_secs_f64();
        println!("{name}: {speed:.1} pictures a second, {heard} pieces of sound");
        assert!(heard > 60, "{name} was silent: {heard}");

        page.does(json!({ "surface_active": ["screen", true] }));
        for down in [true, false] {
            let key = json!({ "code": "Enter", "text": "", "down": down, "repeated": false });
            page.does(json!({ "key": ["screen", key] }));
            page.watch("screen", 5, (240, 160)).await;
        }
        page.press("save.1");
        page.until("the saved state", |page| page.says("State 1 saved"))
            .await;
        place.close(page).await;

        // It is where the page of before kept it, under the checksum of the game.
        let rom = &files
            .iter()
            .find(|(name, _)| name.ends_with(".gba"))
            .unwrap()
            .1;
        let sum = hex::encode(Sha256::digest(rom));
        let folder = name.strip_prefix("gba-").unwrap();
        let uri = format!("{HUMAN_ROOT}/.AppData/LocalHost/GBA/{folder}/states/{sum}.ss1");
        let path = rooted_localhost_fs_path(&place.data, &uri).unwrap();
        let person = ResolvedPrincipalRoot::resolve(&place.data, &place.data, ID);
        let state = crate::auth::read_principal_root_object_resolved(
            &place.data,
            &person.unwrap(),
            &uri,
            &path,
        );
        // A small picture with the whole console packed into it, as before.
        let state = state.unwrap();
        assert!(state.starts_with(b"\x89PNG") && state.windows(4).any(|it| it == b"gbAs"));

        let mut again = place.open("gba-emulator", opened()).await;
        again
            .until("the state", |page| page.is_enabled("load.1"))
            .await;
        again.press("load.1");
        again
            .until("the state is back", |page| page.says("State 1 loaded"))
            .await;
        again.watch("screen", 30, (240, 160)).await;
        place.close(again).await;
    }
    // A file of Library is a game too, and what is none is said so.
    let rom = &games[1]
        .1
        .iter()
        .find(|(name, _)| name.ends_with(".gba"))
        .unwrap()
        .1;
    let file = place.keep("My Puzzles.gba", rom);
    let mut page = place
        .open("gba-emulator", Some(LaunchSelector::File(file)))
        .await;
    page.until("the game", |page| page.elements.contains_key("screen"))
        .await;
    page.watch("screen", 60, (240, 160)).await;
    place.close(page).await;
    let file = place.keep("Broken.gba", b"no game");
    let mut page = place
        .open("gba-emulator", Some(LaunchSelector::File(file)))
        .await;
    page.until("why it is none", |page| page.says("not a valid GBA game"))
        .await;
    place.close(page).await;
}

/// A book, a comic and a model of the person's Library open in the viewer that
/// ships, each by the right to that one file.
#[tokio::test(flavor = "multi_thread")]
async fn files_of_library_open_in_the_viewer_that_ships() {
    let place = Place::with(&[("media-viewer", media_viewer())]).await;
    let picture = include_bytes!("../../../../../capsules/media-viewer/icons/icon-32.png");
    let page_of = |name: &str| (name.to_string(), picture.to_vec());
    let comic = zipped(&[page_of("p2.png"), page_of("p10.png"), page_of("p1.png")]);
    let file = place.keep("Comic.cbz", &comic);
    let mut page = place
        .open("media-viewer", Some(LaunchSelector::File(file)))
        .await;
    page.until("the first page", |page| {
        page.elements.contains_key("picture")
    })
    .await;
    assert!(page.says("Page 1 of 3") && page.says("Comic.cbz"));
    let name = page.elements["picture"]["image"]["source"]["own"].clone();
    let shown = page.screen.picture(name.as_str().unwrap()).unwrap();
    assert_eq!(shown, ("image/png".to_string(), picture.to_vec()));
    page.press("next");
    page.until("the second page", |page| page.says("Page 2 of 3"))
        .await;
    place.close(page).await;

    let text = |name: &str, text: &str| (name.to_string(), text.as_bytes().to_vec());
    let book = zipped(&[
        text(
            "META-INF/container.xml",
            r#"<rootfile full-path="b.opf" media-type="application/oebps-package+xml"/>"#,
        ),
        text(
            "b.opf",
            r#"<item id="a" href="a.xhtml"/><itemref idref="a"/>"#,
        ),
        text(
            "a.xhtml",
            "<h1>One</h1><script>no()</script><p>It was dark.</p>",
        ),
    ]);
    let file = place.keep("Story.epub", &book);
    let mut page = place
        .open("media-viewer", Some(LaunchSelector::File(file)))
        .await;
    page.until("the words", |page| page.says("It was dark."))
        .await;
    assert!(!page.says("no()"));
    place.close(page).await;

    let model = b"v 0 0 0\nv 1 0 0\nv 0 1 0\nv 0 0 1\nf 1 2 3\nf 1 2 4\nf 1 3 4\nf 2 3 4\n";
    let file = place.keep("Box.obj", model);
    let mut page = place
        .open("media-viewer", Some(LaunchSelector::File(file)))
        .await;
    page.until("the model", |page| page.elements.contains_key("model"))
        .await;
    page.watch("model", 1, (640, 480)).await;
    page.press("turn.left");
    page.watch("model", 1, (640, 480)).await;
    place.close(page).await;

    // A file that is gone, and one that Library opens with another app.
    let gone = format!("{HUMAN_ROOT}/Documents/gone.epub");
    let notes = place.keep("notes.md", b"# Notes");
    for uri in [gone, notes] {
        let mut page = place
            .open("media-viewer", Some(LaunchSelector::File(uri)))
            .await;
        page.until("why", |page| page.says(crate::file_launch::NOT_OPENED))
            .await;
        assert!(
            page.elements.contains_key("open"),
            "it can open another one"
        );
        place.close(page).await;
    }
}

fn zipped(files: &[(String, Vec<u8>)]) -> Vec<u8> {
    use std::io::Write;
    let mut all = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (name, bytes) in files {
        let plain = zip::write::SimpleFileOptions::default();
        all.start_file(name.as_str(), plain).unwrap();
        all.write_all(bytes).unwrap();
    }
    all.finish().unwrap().into_inner()
}
