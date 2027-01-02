//! The sealed Browser of `capsules/browser/sealed`, built as people build it, in
//! a Runtime of its own. What it asks Home is tested in `gateway_tests`.
use super::screen_kit::Page;
use super::*;
use futures_util::FutureExt as _;

const NAME: &str = "browser-under-test";

/// The app and its manifest, built once per test process.
fn browser() -> &'static (String, Vec<u8>) {
    static BUILT: std::sync::OnceLock<(String, Vec<u8>)> = std::sync::OnceLock::new();
    BUILT.get_or_init(|| {
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../capsules/browser/sealed");
        let manifest = fs::read(source.join("capsule.json")).unwrap();
        let mut manifest: serde_json::Value = serde_json::from_slice(&manifest).unwrap();
        manifest["entrypoint"] = serde_json::json!(ENTRYPOINT);
        // Nobody but the release may call an app `browser`.
        manifest["name"] = serde_json::json!(NAME);
        // The test's Home brings the Engine and the way out by itself, and an
        // app from outside names no interfaces and no icon of the release.
        for only_in_the_release in ["requires", "interfaces", "icon"] {
            manifest
                .as_object_mut()
                .unwrap()
                .remove(only_in_the_release);
        }
        let built = tempfile::tempdir().unwrap();
        crate::runtime::tests::build_guest_component(&source, built.path());
        let program = fs::read(built.path().join("browser.component.wasm")).unwrap();
        (manifest.to_string(), program)
    })
}

pub(crate) struct Runs {
    home: Home,
    publisher: SigningKey,
    /// Holds the program that each app runs in.
    _worker: tempfile::TempDir,
}

impl Runs {
    /// The Runtime has a folder of its own, as the process of the apps does.
    /// Its apps ask the Home in `asks`.
    pub(crate) async fn new(asks: &Path) -> Self {
        let publisher = key(69);
        let (provider, _worker) = crate::worker_load_installed_tests::provider_with_worker().await;
        let home = Home::with_provider(&[&publisher], provider).await;
        empty_installed_inventory(&home.data());
        home.runtime.serve_screens(asks);
        Self {
            home,
            publisher,
            _worker,
        }
    }

    /// Starts Browser for this person and answers the name of the run.
    pub(crate) async fn start(&self, person: &str) -> String {
        let (manifest, program) = browser();
        let staged = self.home.staged(NAME, manifest, program, &self.publisher);
        let cid = staged.await;
        let person = Some(crate::resource_bridge::BridgePrincipal::for_test(person));
        let data = self.home.data();
        let runtime = &self.home.runtime;
        let started = runtime.start_resident_by_bundle(&data, &cid, person);
        started.await.unwrap().0.id.0
    }

    /// What Home's page draws of this run.
    pub(crate) async fn page(&self, run: &str, person: &str) -> Page {
        for _ in 0..1000 {
            if let Some(screen) = self.home.runtime.app_screen(run, NAME, person).await {
                return Page::of(screen);
            }
            let app = self.home.runtime.get_capsule(run).await.expect("the app");
            assert!(app.ended_at.is_none(), "{}: {:?}", app.name, app.cause);
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("Browser has no screen");
    }

    /// [`Page::until`] for a minute at most, and why the app ended if it did.
    pub(crate) async fn until(
        &self,
        (page, run): (&mut Page, &str),
        what: &str,
        is: impl Fn(&Page) -> bool,
    ) {
        let found = std::panic::AssertUnwindSafe(page.until(what, is)).catch_unwind();
        let found = tokio::time::timeout(Duration::from_secs(60), found).await;
        if !matches!(found, Ok(Ok(()))) {
            let app = self.home.runtime.get_capsule(run).await;
            let cause = app.map(|app| (app.ended_at, app.cause));
            let ids: Vec<_> = page.elements.keys().collect();
            panic!(
                "{what}: {cause:?} {ids:?} {:?}",
                page.elements.get("word-text")
            );
        }
    }

    /// The app has dealt with the end of its window, and no error ended it. Home
    /// then ends it, as `screen_routes` does.
    pub(crate) async fn ends_well(&self, run: &str) {
        let app = self.home.runtime.get_capsule(run).await.expect("the app");
        assert!(app.ended_at.is_none(), "{:?}", app.cause);
        let ended = self.home.runtime.stop_capsule_with_reason(run, "closed");
        ended.await.expect("the app ends");
        let app = self.home.runtime.get_capsule(run).await.expect("the app");
        assert!(app.ended_at.is_some(), "Browser goes on without its window");
        assert_eq!(app.cause.as_deref(), Some("stopped: closed"));
    }
}
