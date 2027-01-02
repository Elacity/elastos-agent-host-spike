//! The paid app of `tests/fixtures/components/bus-v2-witnessed`, compiled from
//! Rust. It believes three other nodes and not its Home. First a Home that
//! lies, in every way that it can without the keys of the nodes; then the whole
//! way with three more Homes, each with a chain of its own to look at.
use super::paid_app::Shown;
use super::*;
use crate::access_gate::{AccessDenial, AccessGate, AccessGrant, AccessQuery};
use crate::collaboration_profile_authority::tests::write_test_profile;
use crate::paid_witness::{self, tests as wallets, WitnessAsk, WitnessYes};
use crate::paid_world::{registry_of, World};
use elastos_common::{AccessPolicy, AccessProof};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::sync::Mutex;

const APP: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../tests/fixtures/components/bus-v2-witnessed"
);
const WASM: &str = "bus-v2-witnessed.component.wasm";
/// Each byte is the device key of a Home. Their names stand in the app.
const WITNESSES: [u8; 3] = [71, 72, 73];
const OPEN: &str = "paid-content-unlocked by 2 witnesses";

fn manifest() -> Value {
    serde_json::from_slice(&fs::read(Path::new(APP).join("capsule.json")).unwrap()).unwrap()
}

fn folder(home: &Home, manifest: &Value) -> PathBuf {
    let folder = home.dir.path().join("source/witnessed");
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("capsule.json"), manifest.to_string()).unwrap();
    fs::copy(Path::new(APP).join(WASM), folder.join(WASM)).unwrap();
    folder
}

fn now() -> u64 {
    crate::auth::now_ts()
}

/// A rights check that says yes to everybody: the word of a Home that lies.
struct Yes;

#[async_trait::async_trait]
impl AccessGate for Yes {
    async fn check_access(&self, _: &AccessQuery) -> Result<AccessGrant, AccessDenial> {
        Ok(AccessGrant {
            holder_did: "did:example:nobody".into(),
            block: 44,
            checked_at: now(),
            copy: None,
        })
    }

    async fn ask_witnesses(
        &self,
        _: &AccessQuery,
        _: Option<&WitnessAsk>,
    ) -> Result<Vec<WitnessYes>, AccessDenial> {
        Ok(Vec::new())
    }
}

/// What the Home answers for the `call`-th question of one challenge.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Lie {
    None,
    /// Its own signature, and its own name. Nothing else in it is wrong.
    ItsOwnWord,
    /// Its own signature under the name of a witness.
    InTheirName,
    /// One witness helps it, again and again.
    OneFriend,
    /// Real answers of all witnesses, to an earlier question.
    AnOldAnswer,
    /// Real answers for somebody else's start.
    AnotherStart,
    /// Real answers about another item.
    AnotherItem,
    /// Real answers, with a word changed after they were signed.
    AChangedBlock,
}

#[tokio::test]
async fn a_home_that_lies_does_not_open_an_app_that_names_witnesses() {
    use ed25519_dalek::Signer;
    let _heavy = crate::test_support::enter_heavy_test().await;
    let publisher = key(171);
    let home = Home::trusting(&[&publisher]).await;
    let data = home.data();
    empty_installed_inventory(&data);
    let (home_key, home_did) = elastos_identity::load_or_create_did(&data).unwrap();
    let _auth = crate::api::gateway::set_test_home_launch_auth_data_dir(&data);
    home.runtime.set_access_gate(Arc::new(Yes)).await;
    let app = manifest();
    let cid = home.stage(&folder(&home, &app), &publisher).await;
    let policy: AccessPolicy = serde_json::from_value(app["access"].clone()).unwrap();
    let nodes = WITNESSES.map(|seed| elastos_identity::derive_did(&[seed; 32]));
    for (node, named) in nodes.iter().zip(&policy.witnesses) {
        assert_eq!(node.1, named.key, "the app names other witnesses");
    }

    let lie = Arc::new(Mutex::new(Lie::None));
    let answers = {
        let (lie, rt) = (lie.clone(), home.runtime.clone());
        let last = Mutex::new((Value::Null, 0));
        move |line: &str, session: &str| {
            let launch = rt.bridge_tables_for_test(session).launch.unwrap();
            let request: Value = serde_json::from_str(line).unwrap();
            let nonce = request["request"]["nonce"].clone();
            let mut last = last.lock().unwrap();
            let call = if last.0 == nonce { last.1 + 1 } else { 0 };
            *last = (nonce.clone(), call);
            let lie = *lie.lock().unwrap();
            let (mut signer, mut name) = nodes[call % 3].clone();
            let mut proof = AccessProof {
                item_id: policy.canonical_item_id(),
                holder_did: launch.holder().unwrap().into(),
                block: 44,
                session: session.into(),
                expires_at: now() + 60,
                signer_did: String::new(),
                nonce: serde_json::from_value(nonce).unwrap(),
            };
            match lie {
                Lie::ItsOwnWord => (signer, name) = (home_key.clone(), home_did.clone()),
                Lie::InTheirName => signer = home_key.clone(),
                Lie::OneFriend => (signer, name) = nodes[0].clone(),
                Lie::AnOldAnswer => proof.nonce = vec![7; 32],
                Lie::AnotherStart => proof.session.push('x'),
                Lie::AnotherItem => proof.item_id.push('0'),
                Lie::None | Lie::AChangedBlock => {}
            }
            proof.signer_did = name;
            let signature = signer.sign(&proof.canonical_bytes().unwrap()).to_bytes();
            proof.block += u64::from(lie == Lie::AChangedBlock);
            let data =
                json!({"proof": proof, "signature": signature.to_vec(), "checked_at": now()});
            json!({"id": 1, "response": {"type": "ok", "data": data}}).to_string()
        }
    };
    let guests = home.runtime.component_guests().unwrap();
    guests.set_bus_hostcall_async(Arc::new(move |line, session, _person| {
        let answer = answers(line, session);
        Box::pin(async move { Ok(answer) })
    }));

    for (told, why) in [
        (Lie::ItsOwnWord, "not in the trusted signer list"),
        (Lie::InTheirName, "signature is invalid"),
        (Lie::OneFriend, "too few witnesses"),
        (Lie::AnOldAnswer, "expected challenge nonce"),
        (Lie::AnotherStart, "expected launch session"),
        (Lie::AnotherItem, "expected item"),
        (Lie::AChangedBlock, "signature is invalid"),
    ] {
        *lie.lock().unwrap() = told;
        let shown = Shown::start_for(&home, &cid, PERSON).await;
        assert!(!shown.page.contains("unlocked"), "{told:?}: {}", shown.page);
        assert!(shown.page.contains(why), "{told:?}: {}", shown.page);
        shown.stop().await;
    }
    *lie.lock().unwrap() = Lie::None;
    let mut shown = Shown::start_for(&home, &cid, PERSON).await;
    assert!(shown.page.contains(OPEN), "{}", shown.page);
    // An answer that was good once does not keep the app open.
    *lie.lock().unwrap() = Lie::ItsOwnWord;
    shown.press("again").await;
    assert!(!shown.page.contains("unlocked"), "{}", shown.page);
    shown.stop().await;
}

fn private(dir: &Path) {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).unwrap();
}

/// Another Home, with its own routes as in the shipped program. Its owner has
/// made it a witness or not.
async fn witness_home(seed: u8, is_one: bool, world: Arc<World>) -> (tempfile::TempDir, String) {
    use crate::api::gateway::{gateway_router_with_api_url, GatewayState};
    let dir = tempfile::tempdir().unwrap();
    private(dir.path());
    let identity = dir.path().join("identity");
    fs::create_dir(&identity).unwrap();
    private(&identity);
    crate::auth::atomic_write(&identity.join("device.key"), &[seed; 32]).unwrap();
    let (_, name) = elastos_identity::load_or_create_did(dir.path()).unwrap();
    assert_eq!(name, elastos_identity::derive_did(&[seed; 32]).1);
    if is_one {
        fs::write(dir.path().join("config.toml"), "paid_witness = true\n").unwrap();
    }
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let state = GatewayState {
        provider_registry: Some(registry_of(world).await),
        collaboration_chat_product_port: None,
        collaboration_presence_product_port: None,
        collaboration_discovery_service: None,
        carrier_endpoint: None,
        browser_internet: Default::default(),
        walletconnect: Default::default(),
        identity_manager: Default::default(),
        cache_dir: dir.path().into(),
        data_dir: dir.path().into(),
    };
    let router = gateway_router_with_api_url(state, address.clone());
    let service = router.into_make_service_with_connect_info::<std::net::SocketAddr>();
    tokio::spawn(async move { axum::serve(listener, service).await.unwrap() });
    (dir, address)
}

/// The person has the pass, the wallet says yes once, and two nodes of three
/// find the pass on their own chain.
#[tokio::test]
async fn the_witnesses_of_an_app_look_at_the_chain_themselves() {
    let _heavy = crate::test_support::enter_heavy_test().await;
    let publisher = key(172);
    let home = Home::trusting(&[&publisher]).await;
    let data = home.data();
    empty_installed_inventory(&data);
    private(&data);
    write_test_profile(&data, PERSON, "Ada");
    let _auth = crate::api::gateway::set_test_home_launch_auth_data_dir(&data);
    let purse = wallets::wallet_key(1);
    let wallet = wallets::address_of(&purse);
    let real = Arc::new(Mutex::new(BTreeSet::new()));
    let world = |holders: &Arc<Mutex<BTreeSet<String>>>, wallet: &str| {
        Arc::new(World {
            holders: holders.clone(),
            person: PERSON,
            wallet: wallet.into(),
            given: Mutex::default(),
        })
    };

    // The third node is no witness, so its owner did not agree to be asked.
    let mut nodes = Vec::new();
    let mut app = manifest();
    for (place, seed) in WITNESSES.into_iter().enumerate() {
        let (dir, address) = witness_home(seed, place != 2, world(&real, "")).await;
        app["access"]["witnesses"][place]["address"] = json!(address);
        nodes.push(dir);
    }
    let cid = home.stage(&folder(&home, &app), &publisher).await;

    // The door lets a question in without a session, and no page of a browser.
    for (place, origin, status) in [
        (0, None, 400),
        (0, Some("null"), 403),
        (0, Some("https://a.example"), 403),
        (2, None, 403),
    ] {
        let address = app["access"]["witnesses"][place]["address"]
            .as_str()
            .unwrap();
        let client = crate::tls_provider::reqwest_loopback_client_builder();
        let mut request = client.build().unwrap().post(format!(
            "{address}{}",
            elastos_common::access_witness::WITNESS_PATH
        ));
        if let Some(origin) = origin {
            request = request.header("origin", origin);
        }
        let answer = request.json(&json!({})).send().await.unwrap();
        let (got, body) = (answer.status(), answer.text().await.unwrap());
        assert_eq!(got.as_u16(), status, "{place} {origin:?}: {body}");
    }

    // This Home has a chain of its own, which may say what it likes.
    let own = Arc::new(Mutex::new(BTreeSet::new()));
    let here = world(&own, &wallet);
    let caps = CapabilityManager::new(Arc::default(), Arc::default(), Arc::default());
    let pending = Arc::new(PendingRequestStore::new(caps.audit_log().clone()));
    let registry = registry_of(here.clone()).await;
    let rt = &home.runtime;
    rt.set_provider_registry(registry.clone(), caps.into(), pending, data.clone())
        .await;
    let refused = async || start_paid_resident(&home, &cid).await.unwrap_err();
    let says = |denial: AccessDenial| crate::runtime::bundle_access_refusal(denial);

    // Both check: Home looks first and starts nothing without the pass.
    assert_eq!(refused().await, says(AccessDenial::OwnershipDenied));
    own.lock().unwrap().insert(wallet.clone());
    assert_eq!(refused().await, says(AccessDenial::WalletYes));

    // The page of Home puts the request into Wallet, and the person says yes.
    let policy: AccessPolicy = serde_json::from_value(app["access"].clone()).unwrap();
    let item = policy.canonical_item_id();
    let mut kept = paid_witness::kept(&data, PERSON, &item).unwrap().unwrap();
    assert_eq!((kept.address.as_str(), &kept.request), (&*wallet, &None));
    kept.until = paid_witness::yes_until(now());
    kept.request = Some("wallet-request:1".into());
    paid_witness::keep(&data, &kept).unwrap();
    // It waits: no second record, and still no start.
    assert_eq!(refused().await, says(AccessDenial::WalletYes));
    let again = paid_witness::kept(&data, PERSON, &item).unwrap();
    assert_eq!(again.as_ref(), Some(&kept));
    // The yes of another key is none.
    let answer = |key: u8| {
        let signature = wallets::wallet_sign(&wallets::wallet_key(key), &kept.text());
        Some(("wallet-request:1".to_string(), signature))
    };
    *here.given.lock().unwrap() = answer(2);
    assert_eq!(refused().await, says(AccessDenial::WalletYes));
    paid_witness::keep(&data, &kept).unwrap();
    *here.given.lock().unwrap() = answer(1);

    // The app runs now, because this Home says that the pass is there. The
    // witnesses do not find it, whatever this Home says. Before that, its
    // owner has not allowed their addresses, which is no "no".
    let mut shown = Shown::start_for(&home, &cid, PERSON).await;
    assert!(shown.page.contains("Locked: unavailable"), "{}", shown.page);
    assert!(shown.page.contains("127.0.0.1"), "{}", shown.page);
    let allow = Some(vec!["127.0.0.1".to_string()]);
    crate::set_carrier_www_policy(&data, true, allow).unwrap();
    // What a witness says to the question itself, over its own door.
    let given = paid_witness::kept(&data, PERSON, &item).unwrap().unwrap();
    let yes = given.yes(&wallet, &given.home, now()).unwrap();
    let ask = WitnessAsk {
        holder: "holder:1".into(),
        nonce: "05".repeat(32),
    };
    let question = paid_witness::Question::sign(&data, &policy, &ask, "session-1", yes).unwrap();
    let client = crate::tls_provider::reqwest_loopback_client_builder();
    let told = client
        .build()
        .unwrap()
        .post(format!(
            "{}{}",
            policy.witnesses[0].address,
            elastos_common::access_witness::WITNESS_PATH
        ))
        .json(&question)
        .send()
        .await
        .unwrap();
    let (status, body) = (told.status(), told.text().await.unwrap());
    assert_eq!((status.as_u16(), body.as_str()), (200, "\"not_held\""));
    shown.press("again").await;
    let locked = "Locked: refused: this person does not hold the paid item";
    assert!(shown.page.contains(locked), "{}", shown.page);

    // The pass is really there: two of three say so.
    real.lock().unwrap().insert(wallet.clone());
    shown.press("again").await;
    assert!(shown.page.contains(OPEN), "{}", shown.page);
    // One of them stops being a witness. One yes is not enough and no "no".
    fs::write(nodes[1].path().join("config.toml"), "").unwrap();
    shown.press("again").await;
    assert!(shown.page.contains("Locked: unavailable"), "{}", shown.page);
    fs::write(nodes[2].path().join("config.toml"), "paid_witness = true\n").unwrap();
    shown.press("again").await;
    assert!(shown.page.contains(OPEN), "{}", shown.page);
    // The person sells the pass, and Home keeps saying that it is there.
    real.lock().unwrap().clear();
    shown.press("again").await;
    assert!(shown.page.contains(locked), "{}", shown.page);
    shown.stop().await;
    real.lock().unwrap().insert(wallet.clone());

    // The next start needs no wallet: the yes is kept.
    *here.given.lock().unwrap() = None;
    let shown = Shown::start_for(&home, &cid, PERSON).await;
    assert!(shown.page.contains(OPEN), "{}", shown.page);
    shown.stop().await;
}
