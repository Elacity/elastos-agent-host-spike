//! System as people install it: the real program in its box, with Home's page
//! on the other side.
use super::screen_kit::Page;
use super::*;
use serde_json::{json, Value};

/// `capsules/system` as a release builds it, once per test process.
fn system() -> &'static (Value, Vec<u8>) {
    static SYSTEM: std::sync::OnceLock<(Value, Vec<u8>)> = std::sync::OnceLock::new();
    SYSTEM.get_or_init(|| {
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../capsules/system");
        let manifest = fs::read(source.join("capsule.json")).unwrap();
        let built = tempfile::tempdir().unwrap();
        crate::runtime::tests::build_guest_component(&source, built.path());
        let program = fs::read(built.path().join("system.component.wasm")).unwrap();
        (serde_json::from_slice(&manifest).unwrap(), program)
    })
}

/// The same program under another name and from another publisher is not Home's
/// own app: it hears nothing of this Home, says so in words, and leads to
/// Home's own page all the same.
#[tokio::test(flavor = "multi_thread")]
async fn a_copy_of_system_hears_nothing_and_still_says_what_to_do() {
    let publisher = key(69);
    let (provider, _worker) = crate::worker_load_installed_tests::provider_with_worker().await;
    let home = Home::with_provider(&[&publisher], provider).await;
    empty_installed_inventory(&home.data());
    let (manifest, program) = system();
    let mut manifest = manifest.clone();
    manifest["name"] = json!("another-system");
    manifest["entrypoint"] = json!(ENTRYPOINT);
    let fields = manifest.as_object_mut().unwrap();
    for own in ["interfaces", "provides", "asks", "permissions"] {
        fields.remove(own);
    }
    let cid = home
        .staged("another-system", &manifest.to_string(), program, &publisher)
        .await;
    let person = Some(crate::resource_bridge::BridgePrincipal::for_test(PERSON));
    let data = home.data();
    home.runtime.serve_screens(&data);
    let start = home.runtime.start_resident_by_bundle(&data, &cid, person);
    let (started, launch) = crate::runtime::Launch::of(&home.runtime, Box::pin(start)).await;
    let id = started.unwrap().0.id.0;
    launch.opened().await.unwrap();
    // The screen is there once the program has begun.
    let begun = async {
        loop {
            let app = home.runtime.get_capsule(&id).await.expect("the program");
            assert!(app.ended_at.is_none(), "{:?}", app.cause);
            let screen = home.runtime.app_screen(&id, "another-system", PERSON);
            if let Some(screen) = screen.await {
                return screen;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    let screen = tokio::time::timeout(Duration::from_secs(20), begun).await;
    let screen = screen.expect("the screen of the program");
    let mut page = Page::of(screen);
    page.until("its first screen", |page| page.shows("Search settings"))
        .await;
    page.does(json!({ "window_shown": "wide" }));
    page.until("what Home said", |page| page.shows("Try again"))
        .await;
    assert!(
        page.shows("Passkeys and accounts"),
        "the way to Home's page"
    );
    assert!(!page.shows(PERSON));

    page.does(json!("window_closed"));
    assert!(page.screen.is_left(Duration::from_secs(20)).await);
    let app = home.runtime.get_capsule(&id).await.unwrap();
    assert!(app.ended_at.is_none(), "{:?}", app.cause);
    home.runtime.stop(&app.handle.unwrap()).await.unwrap();
}
