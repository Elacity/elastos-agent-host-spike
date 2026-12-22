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
        })
    }
}

fn now() -> u64 {
    std::time::UNIX_EPOCH.elapsed().unwrap().as_secs()
}

struct Shown {
    rt: Arc<Runtime>,
    id: String,
    revision: u64,
    text: String,
}

impl Shown {
    async fn start(home: &Home, cid: &str) -> Shown {
        let person = crate::resource_bridge::BridgePrincipal::for_test(PERSON);
        let (handle, _) = home
            .runtime
            .start_resident_by_bundle(&home.data(), cid, Some(person))
            .await
            .unwrap();
        Shown::of(home, &handle).await
    }

    async fn of(home: &Home, handle: &elastos_compute::CapsuleHandle) -> Shown {
        let mut shown = Shown {
            rt: home.runtime.clone(),
            id: handle.id.0.clone(),
            revision: 0,
            text: String::new(),
        };
        shown.next().await;
        shown
    }

    /// Wait for a frame after the last one seen, up to 20 seconds.
    async fn next(&mut self) {
        let guests = self.rt.component_guests().unwrap();
        for _ in 0..200 {
            let frame = guests.read_v2_frame(Some(PERSON), &self.id).await;
            if let Some(Frame { revision, nodes }) = frame.filter(|it| it.revision > self.revision)
            {
                self.revision = revision;
                self.text = format!("{:?}", &nodes[..1]);
                return;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("{:?}", self.rt.get_capsule(&self.id).await);
    }

    async fn press(&mut self, action: &str) {
        let guests = self.rt.component_guests().unwrap();
        guests
            .press_v2_frame(Some(PERSON), &self.id, self.revision, action)
            .await
            .unwrap();
        self.next().await;
    }

    fn open(&self) -> bool {
        self.text.contains("paid-content-unlocked")
    }

    async fn stop(self) {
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
        .set_provider_registry(registry, caps.into(), pending, data.clone())
        .await;
    let book = Arc::new(Book(false.into(), false.into()));
    home.runtime.set_access_gate(book.clone()).await;

    let paid = app_manifest();
    let cid = home
        .stage(&app_folder(&home, "paid", &paid), &publisher)
        .await;
    // Home's installer runs an app once to check it, so it takes no paid app.
    let install = home.runtime.admit_app_install(&data, &cid).await;
    assert_eq!(
        install.err(),
        Some(BundleRefusal::NotAComponent(
            "Home cannot install a paid app yet".into()
        ))
    );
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
    // proof interface, so it is refused before it is compiled.
    let mut free = paid;
    free.as_object_mut().unwrap().remove("access");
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
    home.runtime
        .set_provider_registry(Arc::default(), caps.into(), pending, data.clone())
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
