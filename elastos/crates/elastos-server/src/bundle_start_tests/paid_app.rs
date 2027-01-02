//! The real paid app of `tests/fixtures/components/bus-v2-paid`, compiled
//! from Rust, on a Runtime. `scripts/v3-acceptance/path-05-paid-content.py`
//! runs the same app on an installed Home with its wallets and a local chain.
use super::*;
use crate::access_gate::{AccessDenial, AccessGate, AccessGrant, AccessQuery};
use elastos_common::AccessProof;
use elastos_compute::providers::bus2_ui::Frame;
use serde_json::{json, Value};

const APP: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../tests/fixtures/components/bus-v2-paid"
);
const WASM: &str = "bus-v2-paid.component.wasm";
const HOLDER: &str = "did:example:holder";

fn app_manifest() -> Value {
    serde_json::from_slice(&fs::read(Path::new(APP).join("capsule.json")).unwrap()).unwrap()
}

/// The app's folder, with `manifest` in place of its own.
fn app_folder(home: &Home, name: &str, manifest: &Value) -> PathBuf {
    let folder = home.dir.path().join("source").join(name);
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("capsule.json"), manifest.to_string()).unwrap();
    fs::copy(Path::new(APP).join(WASM), folder.join(WASM)).unwrap();
    folder
}

/// A rights check of no product: it says yes while `0` is true. With `1` set
/// it says yes to a launch and no to the running app, which has a session.
struct Book(std::sync::atomic::AtomicBool, std::sync::atomic::AtomicBool);

#[async_trait::async_trait]
impl AccessGate for Book {
    async fn check_access(&self, query: &AccessQuery) -> Result<AccessGrant, AccessDenial> {
        assert_eq!(query.principal_id, PERSON);
        assert_eq!(query.policy.chain, "local-test");
        let sold = query.session.is_some() && self.1.load(std::sync::atomic::Ordering::SeqCst);
        if sold || !self.0.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(AccessDenial::OwnershipDenied);
        }
        Ok(AccessGrant {
            holder_did: HOLDER.into(),
            block: 44,
            checked_at: now(),
            copy: None,
        })
    }
}

fn now() -> u64 {
    std::time::UNIX_EPOCH.elapsed().unwrap().as_secs()
}

pub(super) struct Shown {
    rt: Arc<Runtime>,
    id: String,
    person: &'static str,
    revision: u64,
    /// The first part of the page, and all of it.
    text: String,
    pub(super) page: String,
}

impl Shown {
    async fn start(home: &Home, cid: &str) -> Shown {
        Shown::start_for(home, cid, PERSON).await
    }

    pub(super) async fn start_for(home: &Home, cid: &str, person: &'static str) -> Shown {
        let principal = crate::resource_bridge::BridgePrincipal::for_test(person);
        let (handle, _) = home
            .runtime
            .start_resident_by_bundle(&home.data(), cid, Some(principal))
            .await
            .unwrap();
        Shown::of_person(home, &handle, person).await
    }

    async fn of(home: &Home, handle: &elastos_compute::CapsuleHandle) -> Shown {
        Shown::of_person(home, handle, PERSON).await
    }

    async fn of_person(
        home: &Home,
        handle: &elastos_compute::CapsuleHandle,
        person: &'static str,
    ) -> Shown {
        let mut shown = Shown {
            rt: home.runtime.clone(),
            id: handle.id.0.clone(),
            person,
            revision: 0,
            text: String::new(),
            page: String::new(),
        };
        shown.next().await;
        shown
    }

    /// Wait for a frame after the last one seen, up to 20 seconds.
    async fn next(&mut self) {
        self.next_within(200).await;
    }

    pub(super) async fn next_within(&mut self, tenths: u32) {
        let guests = self.rt.component_guests().unwrap();
        for _ in 0..tenths {
            let frame = guests.read_v2_frame(Some(self.person), &self.id).await;
            if let Some(Frame { revision, nodes }) = frame.filter(|it| it.revision > self.revision)
            {
                self.revision = revision;
                self.text = format!("{:?}", &nodes[..1]);
                self.page = format!("{nodes:?}");
                return;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("{:?}", self.rt.get_capsule(&self.id).await);
    }

    pub(super) async fn press(&mut self, action: &str) {
        let guests = self.rt.component_guests().unwrap();
        guests
            .press_v2_frame(Some(self.person), &self.id, self.revision, action)
            .await
            .unwrap();
        self.next().await;
    }

    fn open(&self) -> bool {
        self.text.contains("paid-content-unlocked")
    }

    pub(super) async fn stop(self) {
        self.rt.stop_capsule_by_id(&self.id).await.unwrap();
    }
}

#[tokio::test]
async fn paid_resident_binds_home_device() {
    let _heavy = crate::test_support::enter_heavy_test().await;
    let publisher = key(137);
    let home = Home::trusting(&[&publisher]).await;
    // Check what the admitted guest sees, with distinct keys in the two Home
    // directories.
    let data = home.data();
    empty_installed_inventory(&data);
    let (_, signer) = elastos_identity::load_or_create_did(&data).unwrap();
    let child = crate::runtime_control::managed_home_child_data_dir(&data);
    assert_ne!(
        signer,
        elastos_identity::load_or_create_did(&child).unwrap().1
    );
    let probe = wat::parse_str(include_str!(
        "../../../../tests/fixtures/components/v2-context.wat"
    ))
    .unwrap();
    let cid = home
        .staged("paid", &paid_v2_json("paid"), &probe, &publisher)
        .await;
    let _auth = crate::api::gateway::set_test_home_launch_auth_data_dir(&data);
    let rt = &home.runtime;
    rt.set_access_gate(Arc::new(PaidGate(true))).await;
    let (handle, _) = rt
        .start_resident_by_bundle(
            &child,
            &cid,
            Some(crate::resource_bridge::BridgePrincipal::for_test(PERSON)),
        )
        .await
        .unwrap();
    let id = handle.id.as_str();
    wait_capsule_running(rt, id).await;
    rt.component_guests()
        .unwrap()
        .deliver_grant_revoked(&handle.id, "context-probe")
        .await
        .unwrap();
    for _ in 0..12 {
        let entry = rt.get_capsule(id).await.unwrap();
        if entry.ended_at.is_some() {
            assert!(entry
                .cause
                .unwrap()
                .contains(&format!("{cid}|{id}|{id}|{signer}")));
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("context probe did not finish");
}

/// The whole path with a rights check that names no product: the check before
/// the load, the app's own challenge, Home's signature, and a lost item.
#[tokio::test]
async fn a_real_paid_app_checks_its_own_proof_and_notices_a_lost_item() {
    let _heavy = crate::test_support::enter_heavy_test().await;
    let publisher = key(138);
    let home = Home::trusting(&[&publisher]).await;
    let data = home.data();
    empty_installed_inventory(&data);
    elastos_identity::load_or_create_did(&data).unwrap();
    let _auth = crate::api::gateway::set_test_home_launch_auth_data_dir(&data);
    let caps = CapabilityManager::new(Arc::default(), Arc::default(), Arc::default());
    let pending = Arc::new(PendingRequestStore::new(caps.audit_log().clone()));
    let registry = Arc::new(ProviderRegistry::new());
    home.runtime
        .set_provider_registry(registry.clone(), caps.into(), pending, data.clone())
        .await;
    let book = Arc::new(Book(false.into(), false.into()));
    home.runtime.set_access_gate(book.clone()).await;

    let paid = app_manifest();
    let cid = home
        .stage(&app_folder(&home, "paid", &paid), &publisher)
        .await;
    // Home's installer runs an app once to check it, so it takes no paid app.
    let install = home.runtime.admit_app_install(&data, &cid).await;
    assert_eq!(install.err(), Some(BundleRefusal::PaidAppNotInstallable));
    // The provider clears this mark just before it starts an app's thread, so
    // a thread that started and already ended would still show.
    let guests = home.runtime.component_guests().unwrap();
    let mark = &guests.panic_next_v2;
    mark.store(true, std::sync::atomic::Ordering::SeqCst);
    assert_eq!(
        start_paid_resident(&home, &cid).await.unwrap_err(),
        BundleRefusal::AccessDenied("this person does not hold the paid item".into())
    );
    assert!(mark.swap(false, std::sync::atomic::Ordering::SeqCst));
    assert!(home.runtime.list_capsules().await.is_empty());
    book.0.store(true, std::sync::atomic::Ordering::SeqCst);
    let mut shown = Shown::start(&home, &cid).await;
    assert!(shown.open(), "{}", shown.text);
    shown.press("first").await;
    assert!(shown.open(), "{}", shown.text);
    book.0.store(false, std::sync::atomic::Ordering::SeqCst);
    shown.press("again").await;
    assert!(
        shown
            .text
            .contains("Locked: refused: this person does not hold the paid item"),
        "{}",
        shown.text
    );
    book.0.store(true, std::sync::atomic::Ordering::SeqCst);
    shown.press("again").await;
    assert!(shown.open(), "{}", shown.text);
    shown.stop().await;

    // The item is sold after the launch passed and before the app's first own
    // check. The app runs, but it never shows what it sells.
    book.1.store(true, std::sync::atomic::Ordering::SeqCst);
    let mut shown = Shown::start(&home, &cid).await;
    assert!(
        shown
            .text
            .contains("Locked: refused: this person does not hold the paid item"),
        "{}",
        shown.text
    );
    book.1.store(false, std::sync::atomic::Ordering::SeqCst);
    shown.press("again").await;
    assert!(shown.open(), "{}", shown.text);
    shown.stop().await;

    // Another item written into the signed bundle is refused by its CID.
    let mut other = paid.clone();
    other["access"]["item_id"] = json!("8");
    home.overwrite(&cid, "capsule.json", other.to_string().as_bytes());
    let refusal = start_paid_resident(&home, &cid).await.unwrap_err();
    assert!(
        matches!(refusal, BundleRefusal::CidMismatch { .. }),
        "{refusal}"
    );

    // The same program without its policy is a free app. It cannot name the
    // proof interface. If it hides that, it is refused before it is compiled.
    let mut free = paid;
    free.as_object_mut().unwrap().remove("access");
    let named = bundle_cid(&app_folder(&home, "named", &free)).unwrap_err();
    assert!(
        format!("{named:?}").contains("access_item_missing"),
        "{named:?}"
    );
    let packages = free["wit_interfaces"].as_object_mut().unwrap();
    assert!(packages.remove(elastos_common::ACCESS_WIT_PIN).is_some());
    let slot = home.plant_folder(&app_folder(&home, "free", &free), &publisher);
    let refusal = start_paid_resident(&home, &slot).await.unwrap_err();
    assert!(
        matches!(&refusal, BundleRefusal::NotAComponent(why)
            if why.starts_with("component import \"elastos:access/proof@0.1.0\" is not allowed")),
        "{refusal}"
    );
    assert!(home.runtime.list_capsules().await.iter().all(|it| it
        .handle
        .as_ref()
        .unwrap()
        .manifest
        .access
        .is_some()));
}

/// A paid app that a maker writes with the app library: a type and one line.
#[cfg(unix)]
const WITH_THE_LIBRARY: &str = r#"
use elastos_capsule_os::pass::{check, Asked};
use elastos_capsule_os::{export_paid_app, App, Bus, Document, Event, HostError};

struct Shop(Asked);

impl Default for Shop {
    fn default() -> Self {
        Self(Asked::Held)
    }
}

impl App for Shop {
    fn screen(&self) -> Result<Document, String> {
        let mut page = Document::new();
        page.paragraph("paid-content-unlocked")?;
        page.paragraph(&format!("asked later: {:?}", self.0))?;
        page.button("later", "Ask later")?;
        Ok(page)
    }

    async fn on_event<B: Bus>(&mut self, event: Event, home: &mut B) -> Result<(), HostError> {
        if let Event::Pressed(_) = event {
            self.0 = check::<elastos_pass::Front>(home).await;
        }
        Ok(())
    }
}

export_paid_app!(
    Shop,
    "local-test:0xabababababababababababababababababababab:7"
);
"#;

/// With the app library the second check is there by itself: Home says yes to
/// the start and no to the app's own question, and the app shows nothing of what
/// it sells until the answer is a yes.
#[cfg(unix)]
#[tokio::test]
async fn a_paid_app_of_the_library_asks_again_before_it_shows_anything() {
    use std::sync::atomic::Ordering::SeqCst;
    let _heavy = crate::test_support::enter_heavy_test().await;
    let work = tempfile::tempdir().unwrap();
    crate::init::init_bus2_capsule_in(work.path(), "paid-shop").unwrap();
    let project = work.path().join("paid-shop");
    // What it sells is that of the example. It speaks with Home as the library does.
    let mut manifest = app_manifest();
    let named = manifest["wit_interfaces"].as_object_mut().unwrap();
    for (id, digest) in named {
        *digest = elastos_common::wit_interface_sha256(id).unwrap().into();
    }
    fs::write(project.join("capsule.json"), manifest.to_string()).unwrap();
    fs::write(project.join("src/lib.rs"), WITH_THE_LIBRARY).unwrap();
    let built = tempfile::tempdir().unwrap();
    crate::runtime::tests::build_guest_component(&project, built.path());

    let publisher = key(139);
    let home = Home::trusting(&[&publisher]).await;
    let data = home.data();
    empty_installed_inventory(&data);
    elastos_identity::load_or_create_did(&data).unwrap();
    let _auth = crate::api::gateway::set_test_home_launch_auth_data_dir(&data);
    let caps = CapabilityManager::new(Arc::default(), Arc::default(), Arc::default());
    let pending = Arc::new(PendingRequestStore::new(caps.audit_log().clone()));
    let registry = Arc::new(ProviderRegistry::new());
    home.runtime
        .set_provider_registry(registry.clone(), caps.into(), pending, data.clone())
        .await;
    // Yes to the start, no to the running app.
    let book = Arc::new(Book(true.into(), true.into()));
    home.runtime.set_access_gate(book.clone()).await;
    let folder = app_folder(&home, "paid-shop", &manifest);
    fs::copy(built.path().join(WASM), folder.join(WASM)).unwrap();
    let cid = home.stage(&folder, &publisher).await;

    let mut shown = Shown::start(&home, &cid).await;
    while !shown
        .page
        .contains("You do not hold the pass for this app now")
    {
        assert!(!shown.page.contains("paid-content"), "{}", shown.page);
        shown.next().await;
    }
    assert!(!shown.page.contains("paid-content"), "{}", shown.page);
    book.1.store(false, SeqCst);
    shown.press("elastos.ask-for-the-pass-again").await;
    // First the old answer goes from the screen, then the new one comes.
    while !shown.open() {
        assert!(
            shown.page.contains("asks Home for your pass"),
            "{}",
            shown.page
        );
        shown.next().await;
    }
    // The app asks once more by itself, and decides what a no means.
    book.1.store(true, SeqCst);
    shown.press("later").await;
    assert!(shown.open(), "{}", shown.page);
    assert!(
        shown.page.contains("asked later: NotHeld"),
        "{}",
        shown.page
    );
    shown.stop().await;
}

/// The other launch route: a signed folder this Home installed.
#[tokio::test]
async fn a_real_paid_app_starts_from_its_installed_folder() {
    use elastos_runtime::signature::{hash_content, sign_capsule};
    let _heavy = crate::test_support::enter_heavy_test().await;
    let publisher = key(141);
    let home = Home::trusting(&[&publisher]).await;
    let data = home.data();
    empty_installed_inventory(&data);
    elastos_identity::load_or_create_did(&data).unwrap();
    let _auth = crate::api::gateway::set_test_home_launch_auth_data_dir(&data);
    let caps = CapabilityManager::new(Arc::default(), Arc::default(), Arc::default());
    let pending = Arc::new(PendingRequestStore::new(caps.audit_log().clone()));
    let registry = Arc::new(ProviderRegistry::new());
    home.runtime
        .set_provider_registry(registry.clone(), caps.into(), pending, data.clone())
        .await;
    let book = Arc::new(Book(false.into(), false.into()));
    home.runtime.set_access_gate(book.clone()).await;

    let mut manifest: elastos_common::CapsuleManifest =
        serde_json::from_value(app_manifest()).unwrap();
    let wasm = fs::read(Path::new(APP).join(WASM)).unwrap();
    sign_capsule(&publisher, &mut manifest, &hash_content(&wasm)).unwrap();
    let folder = app_folder(
        &home,
        "bus-v2-paid",
        &serde_json::to_value(&manifest).unwrap(),
    );
    crate::setup::record_install_cid(home.dir.path(), &folder, &folder);
    let start = || {
        let person = crate::resource_bridge::BridgePrincipal::for_test(PERSON);
        home.runtime
            .start_local_with_signer(&folder, vec![], Some(person), None, None)
    };
    let guests = home.runtime.component_guests().unwrap();
    let mark = &guests.panic_next_v2;
    mark.store(true, std::sync::atomic::Ordering::SeqCst);
    let refusal = start().await.map(|_| ()).unwrap_err();
    assert_eq!(
        refusal.to_string(),
        "Permission denied: this person does not hold the paid item"
    );
    assert!(mark.swap(false, std::sync::atomic::Ordering::SeqCst));
    assert!(home.runtime.list_capsules().await.is_empty());

    book.0.store(true, std::sync::atomic::Ordering::SeqCst);
    let (handle, _) = start().await.unwrap();
    let mut shown = Shown::of(&home, &handle).await;
    assert!(shown.open(), "{}", shown.text);
    book.0.store(false, std::sync::atomic::Ordering::SeqCst);
    shown.press("again").await;
    assert!(
        shown.text.contains("does not hold the paid item"),
        "{}",
        shown.text
    );
    shown.stop().await;
}

/// What a dishonest answer changes in the honest proof, before or after it is
/// signed.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Fault {
    None,
    OldNonce,
    ChangedSignature,
    OtherItem,
    OtherSession,
    OtherSigner,
    Expired,
    TooLong,
    BlockNotSigned,
    OtherHolder,
}

/// Every proof here is signed by a real key, so the app refuses each for the
/// one field that is wrong, and shows nothing it sells.
#[tokio::test]
async fn a_real_paid_app_refuses_each_wrong_proof() {
    use ed25519_dalek::Signer;
    let _heavy = crate::test_support::enter_heavy_test().await;
    let publisher = key(139);
    let home = Home::trusting(&[&publisher]).await;
    let data = home.data();
    empty_installed_inventory(&data);
    let (home_key, home_did) = elastos_identity::load_or_create_did(&data).unwrap();
    let _auth = crate::api::gateway::set_test_home_launch_auth_data_dir(&data);
    home.runtime
        .set_access_gate(Arc::new(Book(true.into(), false.into())))
        .await;
    let cid = home
        .stage(&app_folder(&home, "paid", &app_manifest()), &publisher)
        .await;
    let fault = Arc::new(std::sync::Mutex::new(Fault::None));
    let answers = {
        let fault = fault.clone();
        let policy: elastos_common::AccessPolicy =
            serde_json::from_value(app_manifest()["access"].clone()).unwrap();
        let rt = home.runtime.clone();
        move |line: &str, session: &str| {
            let launch = rt.bridge_tables_for_test(session).launch.unwrap();
            let request: Value = serde_json::from_str(line).unwrap();
            assert_eq!(request["request"]["type"], "access_proof");
            let fault = *fault.lock().unwrap();
            let checked_at = now();
            let mut key = home_key.clone();
            let mut proof = AccessProof {
                item_id: policy.canonical_item_id(),
                holder_did: launch.holder().unwrap().into(),
                block: 44,
                session: session.into(),
                expires_at: checked_at + 60,
                signer_did: home_did.clone(),
                nonce: serde_json::from_value(request["request"]["nonce"].clone()).unwrap(),
            };
            match fault {
                Fault::OldNonce => proof.nonce = vec![7; 32],
                Fault::OtherItem => proof.item_id.push('0'),
                Fault::OtherSession => proof.session.push('x'),
                Fault::OtherSigner => {
                    key = super::key(140);
                    proof.signer_did = did(&key.verifying_key());
                }
                Fault::Expired => proof.expires_at = checked_at,
                Fault::TooLong => proof.expires_at += 1,
                Fault::OtherHolder => proof.holder_did = HOLDER.into(),
                Fault::None | Fault::ChangedSignature | Fault::BlockNotSigned => {}
            }
            let mut signature = key
                .sign(&proof.canonical_bytes().unwrap())
                .to_bytes()
                .to_vec();
            match fault {
                Fault::ChangedSignature => signature[0] ^= 1,
                Fault::BlockNotSigned => proof.block += 1,
                _ => {}
            }
            let data = json!({"proof": proof, "signature": signature, "checked_at": checked_at});
            json!({"id": 1, "response": {"type": "ok", "data": data}}).to_string()
        }
    };
    let guests = home.runtime.component_guests().unwrap();
    guests.set_bus_hostcall_async(Arc::new(move |line, session, _person| {
        let answer = answers(line, session);
        Box::pin(async move { Ok(answer) })
    }));

    // Each wrong proof is the app's first, so nothing was ever unlocked.
    for (wrong, why) in [
        (
            Fault::OldNonce,
            "does not match the expected challenge nonce",
        ),
        (Fault::ChangedSignature, "signature is invalid"),
        (Fault::OtherItem, "does not match the expected item"),
        (
            Fault::OtherSession,
            "does not match the expected launch session",
        ),
        (Fault::OtherSigner, "not in the trusted signer list"),
        (Fault::Expired, "has expired"),
        (Fault::TooLong, "lasts too long"),
        (Fault::BlockNotSigned, "signature is invalid"),
        (Fault::OtherHolder, "does not match the expected holder"),
    ] {
        *fault.lock().unwrap() = wrong;
        let shown = Shown::start(&home, &cid).await;
        assert!(!shown.open(), "{wrong:?}: {}", shown.text);
        assert!(shown.text.contains(why), "{wrong:?}: {}", shown.text);
        shown.stop().await;
    }
    *fault.lock().unwrap() = Fault::None;
    let mut shown = Shown::start(&home, &cid).await;
    assert!(shown.open(), "{}", shown.text);
    *fault.lock().unwrap() = Fault::OtherHolder;
    shown.press("again").await;
    assert!(
        shown.text.contains("does not match the expected holder"),
        "{}",
        shown.text
    );
    shown.stop().await;
}

/// A rights check that gives one answer to everybody.
struct Says(Option<AccessDenial>);

#[async_trait::async_trait]
impl AccessGate for Says {
    async fn check_access(&self, _: &AccessQuery) -> Result<AccessGrant, AccessDenial> {
        match &self.0 {
            Some(denial) => Err(denial.clone()),
            None => Ok(AccessGrant {
                holder_did: HOLDER.into(),
                block: 44,
                checked_at: now(),
                copy: None,
            }),
        }
    }
}

/// Buy can inspect the offer without a worker. Install tries the same app in
/// a worker once the buyer has the pass.
#[cfg(unix)]
#[tokio::test]
async fn buying_waits_for_the_pass_before_starting_a_worker() -> anyhow::Result<()> {
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};

    let starts = Arc::new(AtomicUsize::new(0));
    let count = starts.clone();
    let provider = ComponentProvider::in_workers(Arc::new(move |_, _| {
        count.fetch_add(1, SeqCst);
        Box::pin(async { Err("worker unavailable".into()) })
    }));
    let publisher = key(160);
    let home = Home::with_provider(&[&publisher], Arc::new(provider)).await;
    let folder = home.bundle("offer", &paid_v2_json("paid-app"), &v2_resident_bytes());
    let (bundle, report) = crate::stage_cmd::staged_walk(&folder)?;
    let cid = bundle.cid().to_string();
    let signature = home.dir.path().join("offer.sig.json");
    fs::write(&signature, signed(&cid, &publisher))?;
    let data = home.data();
    let rt = &home.runtime;
    let check = |unbought| rt.admit_app_offer(&data, &signature, &bundle, &report, unbought);

    check(true).await?;
    assert_eq!(starts.load(SeqCst), 0);
    rt.installs_for(PERSON, Arc::new(PaidGate(true))).await;
    assert_eq!(check(false).await.unwrap_err().code(), "bundle_not_tried");
    assert_eq!(starts.load(SeqCst), 1);
    Ok(())
}

/// An install opens the app once, so the pass is asked for before that. Only a
/// compiler could tell the broken program from the good one.
#[cfg(unix)]
#[tokio::test]
async fn a_paid_app_is_installed_only_for_a_person_who_holds_its_item() -> anyhow::Result<()> {
    use crate::app_install::{install_or_update_staged_app, list_installed_apps, told_to_owner};
    let publisher = key(160);
    let home = Home::trusting(&[&publisher]).await;
    let (rt, data) = (&home.runtime, home.data());
    empty_installed_inventory(&data);
    let app = paid_v2_json("paid-app");
    let broken = wat::parse_str(BROKEN_PROGRAM)?;
    let broken = home.staged("broken", &app, &broken, &publisher).await;
    let good = home
        .staged("good", &app, &v2_resident_bytes(), &publisher)
        .await;
    let install = |cid| install_or_update_staged_app(rt, &data, cid);
    let refusal = |error: &anyhow::Error| error.downcast_ref::<BundleRefusal>().cloned();
    // A gate alone names no person, whatever it would say.
    rt.set_access_gate(Arc::new(Says(None))).await;
    let error = install(&good).await.unwrap_err();
    assert_eq!(refusal(&error), Some(BundleRefusal::PaidAppNotInstallable));

    let pass = "You need the pass for this app. Add the wallet that holds it to Home, then install the app.";
    let copy = "You have no copy of this app that you can open now. The app was not installed. Look under Your copies in Marketplace.";
    let later = "Home could not check your pass right now. The app was not installed. Try again.";
    let never = "This Home cannot check the pass for this app. The app was not installed.";
    let owner = "Home may not ask for your pass yet. The app was not installed. An owner can allow it in System > Models > Web access.";
    let contract = "The pass for this app is in a contract wallet, and this app cannot take its yes. The app was not installed. It opens when an ordinary wallet holds the pass.";
    for (denial, told) in [
        (AccessDenial::OwnershipDenied, pass),
        (AccessDenial::ContractWallet, contract),
        (AccessDenial::NoCopy, copy),
        (AccessDenial::NoVerifiedWallet, pass),
        (AccessDenial::Unavailable("later".into()), later),
        (AccessDenial::WebAccess("allow chain.example".into()), owner),
        (AccessDenial::UnsupportedChain("base-mainnet".into()), never),
        (AccessDenial::NotConfigured, never),
    ] {
        rt.installs_for(PERSON, Arc::new(Says(Some(denial.clone()))))
            .await;
        for cid in [&broken, &good] {
            let error = install(cid).await.unwrap_err();
            let expected = crate::runtime::bundle_access_refusal(denial.clone());
            assert_eq!(refusal(&error), Some(expected));
            assert_eq!(told_to_owner(&error).as_deref(), Some(told));
        }
        assert!(list_installed_apps(&data)?.is_empty());
    }
    // The gate gets the person who installs: this one refuses any other.
    rt.installs_for(PERSON, Arc::new(PaidGate(true))).await;
    let error = install(&broken).await.unwrap_err();
    assert_eq!(
        error.downcast_ref().map(BundleRefusal::code),
        Some("bundle_start_failed")
    );
    assert_eq!(install(&good).await?.active_cid, good);
    Ok(())
}

/// The icon of an installed paid app gives Home's page the name of each refusal.
#[cfg(unix)]
#[tokio::test]
async fn home_says_why_an_installed_paid_app_does_not_open() -> anyhow::Result<()> {
    let publisher = key(161);
    let server = ServerHome::trusting(&publisher).await;
    let home = Home {
        runtime: server.bridge.runtime,
        dir: Arc::new(server.bridge.dir),
        calls: Default::default(),
    };
    let (rt, data) = (&home.runtime, home.data());
    let _sign_ins = sign_ins_of(&data);
    empty_installed_inventory(&data);
    let cid = home
        .staged(
            "notes-app",
            &paid_v2_json("notes-app"),
            &v2_resident_bytes(),
            &publisher,
        )
        .await;
    write_approved_publishers_config(&data, &[&publisher]);
    let free = stage_notes(&home, &publisher, "0.0.1", &["read"]).await;
    let router = notes_gateway(&data, &free).await?;
    rt.installs_for(PERSON, Arc::new(Says(None))).await;
    let installed = crate::app_install::install_or_update_staged_app(rt, &data, &cid).await?;
    assert_eq!(installed.active_cid, cid);
    let transport = (server.app, server.shell_token);
    let launch = || APP_RUNTIME.scope(transport.clone(), launch_notes(&router, &data));
    for denial in [
        AccessDenial::OwnershipDenied,
        AccessDenial::NoCopy,
        AccessDenial::NoVerifiedWallet,
        AccessDenial::Unavailable("later".into()),
        AccessDenial::WebAccess("allow chain.example".into()),
        AccessDenial::UnsupportedChain("base-mainnet".into()),
        AccessDenial::ContractWallet,
        AccessDenial::NotConfigured,
    ] {
        rt.set_access_gate(Arc::new(Says(Some(denial.clone()))))
            .await;
        let (status, body) = launch().await?;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["launch_status"], "failed", "{body}");
        assert_eq!(body["launch_detail"], denial.code(), "{body}");
        assert!(rt.list_capsules().await.is_empty());
    }
    rt.set_access_gate(Arc::new(Says(None))).await;
    let (_, body) = launch().await?;
    assert_eq!(body["launch_status"], "launched", "{body}");
    Ok(())
}

/// A refresh knows no person. It leaves a paid app in its version, says so, and
/// updates the publisher's other apps.
#[cfg(unix)]
#[tokio::test]
async fn a_refresh_keeps_a_paid_app_and_updates_the_others() -> anyhow::Result<()> {
    use crate::app_catalog::publish_catalog_app;
    use crate::app_install::{install_or_update_staged_app, list_installed_apps, PAID_UPDATE};
    let publisher = tempfile::tempdir()?;
    let remote = publisher.path();
    let key = crate::publisher_key::open_publisher_key(remote)?;
    let home = Home::trusting(&[]).await;
    let (rt, data) = (&home.runtime, home.data());
    empty_installed_inventory(&data);
    let source = catalog_source(&data, key.did())?;
    write_approved_publishers_config(&data, &[key.signing_key()]);
    rt.configure_capsule_admission(&data, &[], false).await?;
    let app = |name: &str, version: &str| {
        let free = v2_manifest(name, json!([]));
        let text = if name == "a-paid-app" {
            paid_v2_json(name)
        } else {
            free
        };
        let mut app: Value = serde_json::from_str(&text).unwrap();
        app["version"] = json!(version);
        home.bundle(
            &format!("{name}-{version}"),
            &app.to_string(),
            &v2_resident_bytes(),
        )
    };
    let names = ["a-paid-app", "notes-app"];
    let buyer = Runtime::with_providers_and_component(
        Arc::new(elastos_storage::providers::LocalFSProvider::new(data.join("offers")).await?),
        Vec::new(),
        Some(Arc::new(
            elastos_compute::providers::ComponentProvider::new(),
        )),
    );
    buyer.configure_capsule_admission(&data, &[], false).await?;
    buyer.installs_for(PERSON, Arc::new(Says(None))).await;
    let mut newest = Vec::new();
    for name in names {
        let cid = home.stage(&app(name, "0.1.0"), key.signing_key()).await;
        install_or_update_staged_app(&buyer, &data, &cid).await?;
        let list = publish_catalog_app(remote, &app(name, "0.2.0"))?;
        newest.push(list.entries.last().unwrap().bundle_cid.clone());
    }
    let refresh =
        crate::app_catalog_sync::refresh_publisher_catalog(rt, &data, key.did(), [&source]);
    let told = CATALOG_LOOPBACK.scope(remote.to_owned(), refresh).await;
    assert_eq!(told.unwrap_err().to_string(), PAID_UPDATE);
    let versions: Vec<_> = list_installed_apps(&data)?
        .into_iter()
        .map(|app| (app.app_name, app.active_version))
        .collect();
    let now = |name: &str, version: &str| (name.to_string(), version.to_string());
    assert_eq!(versions, [now(names[0], "0.1.0"), now(names[1], "0.2.0")]);

    // Inbox tells the owner about it, and a press on Update asks for their pass.
    use crate::app_catalog_sync::{load_update, Origin};
    let paid = || list_installed_apps(&data).unwrap().remove(0);
    let told = crate::app_update_news::for_person(&data, PERSON)?;
    let told: Vec<_> = told.into_iter().map(|new| new.id).collect();
    let id = crate::app_update_news::id_of(key.did(), names[0], &newest[0]);
    assert_eq!(told, [id]);
    for (gate, version) in [
        (Some(AccessDenial::OwnershipDenied), "0.1.0"),
        (None, "0.2.0"),
    ] {
        let has_pass = gate.is_none();
        buyer.installs_for(PERSON, Arc::new(Says(gate))).await;
        let app = paid();
        let places = vec![Origin::Source(&source)];
        let load = load_update(&buyer, &data, &app, &newest[0], places);
        let loaded = CATALOG_LOOPBACK.scope(remote.to_owned(), load).await;
        assert_eq!(loaded.is_ok(), has_pass, "{loaded:?}");
        assert_eq!(paid().active_version, version);
    }
    assert!(crate::app_update_news::for_person(&data, PERSON)?.is_empty());
    Ok(())
}
