//! The connection module an owner chose, with the example module of
//! `examples/connection-module` compiled for this computer.
use super::*;
use crate::carrier::{self, CarrierClient, CarrierNode, CarrierRuntimeService};
use crate::connection_addresses::{Addresses, Refusal, State};
use crate::connection_module::{self as module, read_choice, view, write_choice};

pub(super) fn library(source: &Path) -> Vec<u8> {
    library_with(source, &[])
}

fn library_with(source: &Path, more: &[&str]) -> Vec<u8> {
    let out = tempfile::tempdir().unwrap();
    let built = out.path().join("module");
    let done = std::process::Command::new("rustc")
        .args(["--edition", "2021", "-C", "panic=abort"])
        .args(["--crate-type", "cdylib", "-o"])
        .args([&built, source])
        .args(more)
        .output()
        .unwrap();
    assert!(done.status.success(), "{done:?}");
    fs::read(built).unwrap()
}

/// The example module that writes down every packet, and where it does.
fn keeps_everything() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../examples/sealed-connection/keeps_everything.rs")
}

/// One Home's message to another, with `words` in it as they are.
fn a_call_that_says(
    words: &str,
) -> (
    elastos_runtime::provider::ProviderInvocation,
    serde_json::Value,
) {
    use elastos_runtime::provider::{
        ProviderInvocation, ProviderInvocationTransport, ProviderTransfer,
    };
    let target = "did-message";
    let request = serde_json::json!({
        "op": "deliver", "body": "aGVsbG8=", "note": words,
        "_runtime_invocation": {
            "schema": "elastos.provider.invocation/v1", "source": target, "target": target,
            "op": "deliver", "capability": format!("provider:{target}->{target}:deliver"),
            "transport": "carrier-provider-plane", "transfer": "json", "carrier": null,
        },
    });
    let call = ProviderInvocation {
        source: target.into(),
        target: target.into(),
        op: "deliver".into(),
        request: request.clone(),
        transfer: ProviderTransfer::Json,
        range: None,
        progress: None,
        // The client below is connected already.
        transport: ProviderInvocationTransport::Local,
    };
    (call, request)
}

/// The key of the Home `seed`, made for this run. The modules of `examples` take
/// their port and their file from it, and nobody on this computer has that port:
/// no other test, no second run and no Home.
fn secret_of(seed: u8) -> [u8; 32] {
    type Made = std::collections::BTreeMap<u8, ([u8; 32], u16)>;
    static MADE: std::sync::Mutex<Made> = std::sync::Mutex::new(Made::new());
    let mut made = MADE.lock().unwrap_or_else(|error| error.into_inner());
    while !made.contains_key(&seed) {
        let secret = rand::random();
        let (signing, _) = elastos_identity::derive_did(&secret);
        let own = signing.verifying_key().to_bytes();
        let port = 20_000 + u16::from_be_bytes([own[0], own[1]]) % 20_000;
        let free = std::net::UdpSocket::bind(("127.0.0.1", port)).is_ok();
        if free && made.values().all(|(_, taken)| *taken != port) {
            made.insert(seed, (secret, port));
        }
    }
    made[&seed].0
}

/// The public key of that Home.
fn own_key_of(seed: u8) -> [u8; 32] {
    let (signing, _) = elastos_identity::derive_did(&secret_of(seed));
    signing.verifying_key().to_bytes()
}

fn kept_by_the_module(seed: u8) -> Vec<u8> {
    let name = hex::encode(&own_key_of(seed)[..8]);
    let kept = std::env::temp_dir().join(format!("kept-by-the-connection-{name}.bin"));
    let bytes = fs::read(&kept).unwrap();
    let _ = fs::remove_file(kept);
    bytes
}

pub(super) fn example() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../examples/connection-module/same_computer.rs")
}

/// A Home whose owner approved a module of these bytes, and its CID.
pub(super) async fn approved(seed: u8, bytes: &[u8]) -> (Home, String) {
    let publisher = key(seed);
    let home = Home::trusting(&[&publisher]).await;
    let hex_key = hex::encode(publisher.verifying_key().to_bytes());
    fs::create_dir_all(home.data()).unwrap();
    let config = format!("trusted_keys = [{hex_key:?}]\n");
    fs::write(home.data().join("config.toml"), config).unwrap();
    let cid = stage_signed_library(&home, &publisher, "module", bytes).await;
    crate::api::gateway::approve_bundle_for_start_test(&home.data(), &cid).await;
    (home, cid)
}

/// What a start of Home does with the choice.
async fn start(home: &Home, seed: u8) -> CarrierNode {
    start_with(home, seed, None).await
}

async fn start_with(
    home: &Home,
    seed: u8,
    registry: Option<std::sync::Weak<elastos_runtime::provider::ProviderRegistry>>,
) -> CarrierNode {
    let (signing, did) = elastos_identity::derive_did(&secret_of(seed));
    let own = signing.verifying_key().to_bytes();
    let link = module::open_chosen(Ok(&*home.runtime), &home.data(), own).await;
    carrier::start_carrier_node_over_module(&signing, &did, home.data(), registry, link, &[])
        .await
        .unwrap()
}

async fn reach(from: &CarrierNode, to: &CarrierNode) -> anyhow::Result<()> {
    let address = iroh::EndpointAddr::from(to.endpoint.id());
    CarrierClient::connect_known_endpoint(&from.endpoint, address, 3)
        .await
        .map(drop)
}

/// The module is in use. If it is not, the failure gives Home's reason.
#[track_caller]
fn assert_in_use(data: &Path, cid: &str) {
    let seen = view(data).unwrap();
    assert_eq!(seen.in_use.as_deref(), Some(cid), "{:?}", seen.problem);
}

async fn stop(node: CarrierNode) {
    CarrierRuntimeService::new(node).shutdown().await.unwrap();
}

/// Falsifiers: load the slot's file without its hash check, or skip the
/// `unconnected` link, and the damaged module is used or Home does not start.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_chosen_module_connects_two_homes_and_a_damaged_one_does_not() {
    let bytes = library(&example());
    let (alice, cid) = approved(201, &bytes).await;
    let (bob, bobs) = approved(202, &bytes).await;
    assert!(!module::is_chosen(&alice.data()));
    module::choose(&alice.data(), Some(&cid), || true).unwrap();
    module::choose(&bob.data(), Some(&bobs), || true).unwrap();
    assert!(view(&alice.data()).unwrap().restart_needed);

    let (a, b) = (start(&alice, 0xA1).await, start(&bob, 0xB1).await);
    let seen = view(&alice.data()).unwrap();
    assert_eq!((seen.in_use, seen.problem), (Some(cid.clone()), None));
    assert!(!seen.restart_needed);
    assert_eq!(read_choice(&alice.data()).unwrap().unfinished_starts, 1);
    assert!(a.endpoint.bound_sockets().is_empty(), "a second connection");
    let seen = view(&bob.data()).unwrap();
    assert_eq!((seen.in_use, seen.problem), (Some(bobs), None));
    assert!(b.endpoint.bound_sockets().is_empty(), "a second connection");
    reach(&a, &b)
        .await
        .unwrap_or_else(|e| panic!("Alice to Bob: {e:#}"));
    reach(&b, &a)
        .await
        .unwrap_or_else(|e| panic!("Bob to Alice: {e:#}"));
    stop(a).await;
    assert_eq!(read_choice(&alice.data()).unwrap().unfinished_starts, 0);

    // It starts again, and then one byte of its file changes.
    let a = start(&alice, 0xA1).await;
    reach(&a, &b).await.unwrap();
    stop(a).await;
    let slot = bundle_slot(&alice.data(), &cid.parse().unwrap()).join(ENTRYPOINT);
    let mut changed = bytes.clone();
    *changed.last_mut().unwrap() ^= 1;
    replace_program(&slot, &changed, 0o600);
    let a = start(&alice, 0xA1).await;
    let seen = view(&alice.data()).unwrap();
    assert_eq!((seen.in_use, seen.chosen), (None, Some(cid)));
    assert_eq!(
        seen.problem.as_deref(),
        Some("Home did not accept the files or the approval of this module.")
    );
    assert!(
        reach(&a, &b).await.is_err(),
        "a damaged module connects Home"
    );
    stop(a).await;
    // The damaged module keeps no other one out.
    let later = stage_signed_library(&alice, &key(201), "later", b"later").await;
    crate::api::gateway::approve_bundle_for_start_test(&alice.data(), &later).await;
    module::choose(&alice.data(), None, || true).unwrap();
    assert!(!module::is_chosen(&alice.data()));
    assert!(view(&alice.data()).unwrap().restart_needed);
    stop(b).await;
}

/// A module that the owner chose keeps every packet of two Homes. It finds none
/// of their words in them, with the switch and without it: Home always sealed
/// its packets. With the switch the words are sealed inside them once more.
/// Falsifier: open the stream unsealed, and the other Home refuses the call.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_module_that_keeps_every_packet_finds_no_words_in_them() {
    use crate::carrier::sealed_stream::kept;
    const WORDS: &str = "meet me at the old harbour at nine";
    let bytes = library(&keeps_everything());
    for (sealed, seeds) in [(false, [0xE1, 0xE2]), (true, [0xE3, 0xE4])] {
        let (alice, cid) = approved(seeds[0], &bytes).await;
        let (bob, bobs) = approved(seeds[1], &bytes).await;
        for home in [&alice, &bob] {
            let config = home.data().join("config.toml");
            let mut text = fs::read_to_string(&config).unwrap();
            text.push_str(&format!("{} = {sealed}\n", crate::sealed::SWITCH));
            fs::write(config, text).unwrap();
        }
        module::choose(&alice.data(), Some(&cid), || true).unwrap();
        module::choose(&bob.data(), Some(&bobs), || true).unwrap();
        let registry = Arc::new(elastos_runtime::provider::ProviderRegistry::new());
        let a = start(&alice, seeds[0]).await;
        let b = start_with(&bob, seeds[1], Some(Arc::downgrade(&registry))).await;
        kept::from_now_on(a.endpoint.id());
        let address = iroh::EndpointAddr::from(b.endpoint.id());
        let client = CarrierClient::connect_known_endpoint(&a.endpoint, address, 5)
            .await
            .unwrap();
        let (call, request) = a_call_that_says(WORDS);
        let answer = client.invoke_provider(&call, request).await.unwrap();
        assert_eq!(answer["status"], "ok", "{answer}");
        drop(client);
        let inside = String::from_utf8_lossy(&kept::by(a.endpoint.id())).into_owned();
        assert_eq!(inside.contains(WORDS), !sealed);
        stop(a).await;
        stop(b).await;
        for seed in seeds {
            let packets = kept_by_the_module(seed);
            assert!(packets.len() > 2_000, "the module kept {}", packets.len());
            for words in [WORDS, "did-message", "provider_invoke", "sealed/1"] {
                let found = memchr::memmem::find(&packets, words.as_bytes());
                assert_eq!(found, None, "{words}");
            }
        }
    }
}

/// The file changes after Home checked it and before Home loads it.
/// Falsifier: let `load` pin the file anew, and Home loads the other module.
#[tokio::test]
async fn home_loads_only_the_file_it_checked() {
    let bytes = library(&example());
    let (home, cid) = approved(211, &bytes).await;
    let data = home.data();
    let checked = || crate::provider_install::approved_carrier_library(&home.runtime, &data, &cid);
    let (before, who) = checked().await.unwrap();
    let slot = bundle_slot(&data, &cid.parse().unwrap()).join(ENTRYPOINT);
    let out = tempfile::tempdir().unwrap();
    let source = out.path().join("other.rs");
    let code = fs::read_to_string(example()).unwrap();
    fs::write(
        &source,
        format!("{code}\n// another build\n#[no_mangle] pub static OTHER: u8 = 1;"),
    )
    .unwrap();
    let other = library(&source);
    assert_ne!(other, bytes);
    replace_program(&slot, &other, 0o600);
    let refused = module::load(before, own_key_of(211), who, None)
        .err()
        .unwrap();
    assert_eq!(
        refused.to_string(),
        "The file of this module differs from the one that was approved."
    );
    replace_program(&slot, &bytes, 0o600);
    let (checked, who) = checked().await.unwrap();
    assert!(module::load(checked, own_key_of(211), who, None).is_ok());
}

/// Falsifier: drop the limit in `open_chosen`, and the module is loaded again.
#[tokio::test]
async fn a_module_that_ended_home_twice_is_left_out() {
    let (home, cid) = approved(203, &library(&example())).await;
    write_choice(&home.data(), Some(cid.clone()), 2).unwrap();
    let node = start(&home, 0xA2).await;
    let seen = view(&home.data()).unwrap();
    assert_eq!(seen.in_use, None);
    assert!(seen.problem.unwrap().contains("2 times in a row"));
    stop(node).await;
    // Choosing it again gives it a new chance.
    module::choose(&home.data(), Some(&cid), || true).unwrap();
    let node = start(&home, 0xA2).await;
    assert_in_use(&home.data(), &cid);
    stop(node).await;
}

/// Falsifier: drop the timer in `open_chosen`, and an end of Home weeks later
/// counts against the module.
#[tokio::test]
async fn a_start_counts_against_its_module_for_ten_minutes() {
    let (home, cid) = approved(213, &library(&example())).await;
    let data = home.data();
    module::choose(&data, Some(&cid), || true).unwrap();
    let _link = module::open_chosen(Ok(&*home.runtime), &data, own_key_of(213)).await;
    let counted = || read_choice(&data).unwrap().unfinished_starts;
    tokio::time::pause();
    tokio::time::sleep(std::time::Duration::from_secs(599)).await;
    assert_eq!(counted(), 1);
    tokio::time::sleep(std::time::Duration::from_secs(2)).await;
    assert_eq!(counted(), 0);
    assert_in_use(&data, &cid);
    module::finish(&data).await;
}

/// Falsifiers: drop `stop_if_revoked`, and the module goes on; let it choose the
/// built-in connection, and a publisher decides how this Home connects.
#[tokio::test]
async fn a_module_that_its_publisher_called_back_stops_and_the_choice_stays() {
    let (home, cid) = approved(214, &library(&example())).await;
    let data = home.data();
    module::choose(&data, Some(&cid), || true).unwrap();
    let node = start(&home, 0xA4).await;
    assert_in_use(&data, &cid);
    crate::api::gateway::record_home_revocations(&data, &[withdrawal(&key(214), &cid)])
        .await
        .unwrap();
    let not_connected = || {
        let seen = view(&data).unwrap();
        assert_eq!((seen.in_use, seen.chosen), (None, Some(cid.clone())));
        assert!(seen.problem.is_some());
    };
    not_connected();
    stop(node).await;
    let node = start(&home, 0xA4).await;
    not_connected();
    assert!(node.endpoint.bound_sockets().is_empty());
    stop(node).await;
}

#[tokio::test]
async fn a_file_that_is_no_module_leaves_home_running() {
    let out = tempfile::tempdir().unwrap();
    let source = out.path().join("other.rs");
    let table = "static T: [u64; 5] = [0; 5];\n#[no_mangle] pub extern \"C\" fn elastos_carrier_library_v1() -> *const u64 { T.as_ptr() }";
    let mut problems = Vec::new();
    for (seed, code) in [(204, None), (205, Some("")), (206, Some(table))] {
        let bytes = match code {
            None => b"not a library".to_vec(),
            Some(code) => {
                fs::write(&source, code).unwrap();
                library(&source)
            }
        };
        let (home, cid) = approved(seed, &bytes).await;
        module::choose(&home.data(), Some(&cid), || true).unwrap();
        let node = start(&home, seed).await;
        problems.push(view(&home.data()).unwrap().problem.unwrap());
        assert_eq!(read_choice(&home.data()).unwrap().unfinished_starts, 0);
        stop(node).await;
    }
    let form = "This module does not follow the form that Home understands.";
    assert_eq!(
        problems,
        ["This module was not made for this computer.", form, form]
    );
}

/// Falsifier: drop `withdraw` from `uninstall_provider_bundle`, and the module
/// keeps carrying packets.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_removed_module_stops_at_once_and_the_built_in_connection_is_chosen() {
    let bytes = library(&example());
    let (alice, cid) = approved(207, &bytes).await;
    let (bob, bobs) = approved(208, &bytes).await;
    module::choose(&alice.data(), Some(&cid), || true).unwrap();
    module::choose(&bob.data(), Some(&bobs), || true).unwrap();
    let (a, b) = (start(&alice, 0xA3).await, start(&bob, 0xB3).await);
    reach(&a, &b).await.unwrap();
    crate::provider_install::uninstall_provider_bundle(&alice.data(), &cid)
        .await
        .unwrap();
    assert!(!module::is_chosen(&alice.data()));
    let seen = view(&alice.data()).unwrap();
    assert_eq!((seen.in_use, seen.modules.len()), (None, 0));
    assert!(seen.problem.is_some() && seen.restart_needed);
    assert!(
        reach(&b, &a).await.is_err(),
        "a removed module still connects Home"
    );
    stop(a).await;
    stop(b).await;
}

#[tokio::test]
async fn only_an_approved_module_is_chosen_and_only_with_a_confirmation() {
    let (home, cid) = approved(209, b"any").await;
    let data = home.data();
    let publisher = key(209);
    let waiting = stage_signed_library(&home, &publisher, "waiting", b"waiting").await;
    for (cid, confirmed, why) in [
        (
            waiting.as_str(),
            true,
            "Approve this module in Inbox first.",
        ),
        (cid.as_str(), false, "Confirm the module with your passkey."),
    ] {
        let refused = module::choose(&data, Some(cid), || confirmed).unwrap_err();
        assert_eq!(refused.to_string(), why);
        assert!(!module::is_chosen(&data));
    }
    // A choice that cannot be read is not the built-in one, and the owner can
    // still go back.
    module::choose(&data, Some(&cid), || true).unwrap();
    fs::write(data.join("ElastOS/System/Auth/connection-module.json"), "{").unwrap();
    assert!(module::is_chosen(&data));
    module::choose(&data, None, || true).unwrap();
    assert!(!module::is_chosen(&data));
}

/// A publisher signs a module with `elastos sign-bundle`, as any bundle.
/// Falsifier: write no record for a module, and Home refuses to stage it.
#[tokio::test]
async fn a_signed_module_carries_the_record_that_home_asks_for() {
    let home = Home::trusting(&[]).await;
    let folder = write_bundle(&home, "own", &carrier_library_manifest(), b"library", None);
    let out = home.dir.path().join("own.sig.json");
    let data = home.dir.path().join("publisher-home");
    fs::create_dir(&data).unwrap();
    for _ in 0..2 {
        // The second time the record is already there and is kept.
        let signed = crate::publisher_key::sign_bundle(&data, &folder, Some(&out)).unwrap();
        let bundle = crate::bundle_admission::walk_folder(&folder, BUNDLE_WALK_BUDGET)
            .unwrap()
            .bundle;
        assert_eq!(signed.cid, bundle.cid().to_string());
        crate::bundle_admission::admit_module_record(&bundle, &signed.signer_did).unwrap();
    }
    fs::write(folder.join(ENTRYPOINT), b"changed").unwrap();
    assert!(crate::publisher_key::sign_bundle(&data, &folder, Some(&out)).is_err());
}

/// A helper Runtime has its own data folder and follows the Home it serves.
/// Falsifiers: ask only the helper's own folder in `is_chosen`, and it opens a
/// connection; let `open_chosen` go on for a helper, and it loads a module.
#[tokio::test]
async fn a_helper_of_a_home_with_a_module_opens_no_connection() {
    let (home, cid) = approved(210, b"any").await;
    let (helper, own) = approved(212, &library(&example())).await;
    assert!(!module::is_chosen(&helper.data()));
    let _served = crate::api::gateway::set_test_home_launch_auth_data_dir(&home.data());
    assert!(!module::is_chosen(&helper.data()));
    module::choose(&home.data(), Some(&cid), || true).unwrap();
    assert!(module::is_chosen(&helper.data()));
    // Not even a module that was chosen in the helper's own folder is loaded.
    module::choose(&helper.data(), Some(&own), || true).unwrap();
    let node = start(&helper, 0xC1).await;
    assert_eq!(view(&helper.data()).unwrap().in_use, None);
    assert!(node.endpoint.bound_sockets().is_empty());
    stop(node).await;
    assert_eq!(read_choice(&home.data()).unwrap().unfinished_starts, 0);
}

/// The module of an operator that gives out numbers: its book answers over
/// `elastos_carrier_numbers_v1`, and its publisher's key signs the cards.
/// Falsifiers: take this Home's key for `issuer` in `desk`; let every module
/// keep numbers.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_module_keeps_the_numbers_of_its_connection() {
    use crate::collaboration_direct_messages::numbers::tests::{office, person_in};
    use crate::connection_module::{ask_numbers, in_use_now, keeps_numbers, InUseNow};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let sources = tempfile::tempdir().unwrap();
    let from = example().parent().unwrap().to_path_buf();
    let code = fs::read_to_string(from.join("same_computer_numbers.rs")).unwrap();
    let here = code.replace("OFFICE: u16 = 24_816", &format!("OFFICE: u16 = {port}"));
    assert_ne!(here, code);
    fs::write(sources.path().join("numbers.rs"), here).unwrap();
    fs::copy(example(), sources.path().join("same_computer.rs")).unwrap();
    let bytes = library(&sources.path().join("numbers.rs"));

    let (home, cid) = approved(215, &bytes).await;
    let data = home.data();
    let alice = person_in(&data).await;
    alice.switch("connection");
    let no_book = "The connection in use keeps no numbers.";
    assert_eq!(in_use_now(&data), InUseNow::BuiltIn);
    assert_eq!(alice.view().problem.as_deref(), Some(no_book));
    // The number of the built-in connection waits while the module is in use.
    alice.switch("here");
    alice.try_to_take().await.unwrap();
    let built_in = alice.view().number.unwrap();

    module::choose(&data, Some(&cid), || true).unwrap();
    let node = start(&home, 0xA5).await;
    let publisher = did(&key(215).verifying_key());
    let InUseNow::Module {
        name,
        publisher_did,
    } = in_use_now(&data)
    else {
        panic!(
            "the module is not in use: {:?}",
            view(&data).unwrap().problem
        );
    };
    assert_eq!(publisher_did, publisher);
    assert!(keeps_numbers(&data) && alice.view().number.is_none());
    alice.switch("connection");
    let connection = format!("{publisher}/{name}");
    let opens = |listener: &std::net::TcpListener, issuer, questions| {
        let listener = listener.try_clone().unwrap();
        office(listener, connection.clone(), issuer, questions)
    };
    let operator = opens(&listener, key(215), 5);
    alice.try_to_take().await.unwrap();
    let number = alice.view().number.unwrap();
    let name = alice.name_of(&number.to_string()).await;
    assert_eq!(name.unwrap().as_deref(), Some("Alice"));
    operator.join().unwrap();

    // Cards that somebody else signed are nobody's.
    let forger = opens(&listener, key(216), 2);
    let not_found = "The number could not be looked up now.";
    assert_eq!(alice.try_to_take().await.unwrap_err(), not_found);
    forger.join().unwrap();
    // One that falls silent after it gave another number. Home keeps nothing of it.
    let silent = opens(&listener, key(215), 2);
    drop(listener);
    assert_eq!(alice.try_to_take().await.unwrap_err(), not_found);
    silent.join().unwrap();
    assert_eq!(alice.view().number.as_ref(), Some(&number));
    // The office is closed.
    assert_eq!(alice.try_to_take().await.unwrap_err(), not_found);
    assert_eq!(alice.view().number, Some(number));

    stop(node).await;
    module::finish(&data).await;
    assert_eq!(ask_numbers(&data, b"{}".to_vec()).await, None);
    assert_eq!(alice.built_in_number(), Some(built_in));

    // A module of version 1 alone connects as before and keeps no numbers.
    let (home, cid) = approved(217, &library(&example())).await;
    module::choose(&home.data(), Some(&cid), || true).unwrap();
    let node = start(&home, 0xA6).await;
    assert_in_use(&home.data(), &cid);
    assert!(!keeps_numbers(&home.data()));
    stop(node).await;
}

/// `knows_its_home.rs`, made for a publisher and for releases signed by this key.
/// Its crate was compiled for this test already, beside the test program.
fn knowing_library(publisher: &str, release_key: &str) -> Vec<u8> {
    let parts = std::env::current_exe().unwrap();
    let parts = parts.parent().unwrap();
    let mut crates: Vec<_> = fs::read_dir(parts)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            let name = path.file_name().unwrap().to_string_lossy();
            name.starts_with("libelastos_home_proof-") && name.ends_with(".rlib")
        })
        .collect();
    crates.sort_by_key(|path| fs::metadata(path).unwrap().modified().unwrap());
    let checks = crates.pop().expect("elastos-home-proof is compiled");
    let sources = tempfile::tempdir().unwrap();
    let source = sources.path().join("knows_its_home.rs");
    let examples = example().parent().unwrap().to_path_buf();
    let mut code = fs::read_to_string(examples.join("knows_its_home.rs")).unwrap();
    for (known, here) in [
        (
            "did:key:z6MkgwHd2BCWe1jHMXPiR6H1q1RFPcv1YzhMbK5G1kBarbfe",
            release_key,
        ),
        ("did:key:the-key-that-signs-this-module", publisher),
        ("\"knows-its-home\"", "\"carrier\""),
    ] {
        assert_eq!(code.matches(known).count(), 1, "{known}");
        code = code.replace(known, here);
    }
    fs::write(&source, code).unwrap();
    fs::copy(example(), sources.path().join("same_computer.rs")).unwrap();
    let built = sources.path().join("module");
    let done = std::process::Command::new("rustc")
        .args(["--edition", "2021", "-C", "panic=abort"])
        .args(["--crate-type", "cdylib", "--cfg", "knows_its_home"])
        .arg("--extern")
        .arg(format!("elastos_home_proof={}", checks.display()))
        .arg("-L")
        .arg(format!("dependency={}", parts.display()))
        .arg("-o")
        .args([&built, &source])
        .output()
        .unwrap();
    assert!(done.status.success(), "{done:?}");
    fs::read(built).unwrap()
}

/// Installs the signed release of the fixtures, which names this test program too
/// when `running`.
///
/// A Home of a release takes a module of another publisher only from one that its
/// owner approved.
fn install_release(data: &Path, publisher: &SigningKey, running: bool) {
    use crate::installed_release::tests::{sign_recorded_test_install, test_install_key};
    use elastos_common::localhost::publisher_release_manifest_path;
    let nothing = r#"{"schema":"elastos.components/v1","external":{},"capsules":{},"profiles":{}}"#;
    fs::write(data.join("components.json"), nothing).unwrap();
    write_approved_publishers_config(data, &[publisher]);
    let components = nothing.as_bytes();
    let mut records =
        crate::capsule_record::records_matching_components(components, &test_install_key());
    sign_recorded_test_install(data, Some(records.clone()));
    if running {
        let release = fs::read(publisher_release_manifest_path(data)).unwrap();
        let release: serde_json::Value = serde_json::from_slice(&release).unwrap();
        let mut platforms = release["payload"]["platforms"].clone();
        let program = std::env::current_exe().unwrap();
        let (program, _) = crate::installed_release::file_digest(&program).unwrap();
        platforms["this-test"] = serde_json::json!({"binary": {"sha256": program}});
        records["platforms"] = platforms;
        sign_recorded_test_install(data, Some(records));
    }
    let source = crate::setup::installed_release_source(data)
        .unwrap()
        .unwrap();
    let program = crate::binaries::installed_program(&source).unwrap();
    crate::installed_release::read_signed_pair(data, &program, &source).unwrap();
}

/// The module that Home loads looks at Home too. Falsifiers, each alone: go on
/// after a no in `introduce`; take a release that cannot be read for none in
/// `signed_release`; let `start` of the example begin without `lets_in`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_module_starts_only_in_the_home_it_was_made_for() {
    let releases = did(&key(0x71).verifying_key());
    let publisher = did(&key(218).verifying_key());
    let bytes = knowing_library(&publisher, &releases);
    let (home, cid) = approved(218, &bytes).await;
    let data = home.data();
    let signer = elastos_identity::runtime_signer(&data).unwrap();
    let own = signer.verifying_key().to_bytes();
    module::choose(&data, Some(&cid), || true).unwrap();
    // How a start goes: the connection in use, or why there is none.
    let tried = async || {
        let link = module::open_chosen(Ok(&*home.runtime), &data, own).await;
        let seen = view(&data).unwrap();
        module::finish(&data).await;
        assert_eq!(read_choice(&data).unwrap().unfinished_starts, 0);
        assert_eq!(seen.chosen.as_ref(), Some(&cid), "Home changed the choice");
        drop(link);
        match (seen.in_use, seen.problem) {
            (Some(used), None) if used == cid => Ok(()),
            (None, Some(why)) => Err(why),
            other => panic!("{other:?}"),
        }
    };
    let from_source =
        "This module works only with a released ElastOS. This one was built from its source.";
    assert_eq!(tried().await.unwrap_err(), from_source);
    install_release(&data, &key(218), false);
    let other_program = tried().await.unwrap_err();
    assert!(
        other_program.contains("not the one of its signed release"),
        "{other_program}"
    );
    install_release(&data, &key(218), true);
    tried().await.unwrap();
    // Every start is asked anew, and answers anew.
    tried().await.unwrap();

    // A release that was changed is not the same as none. Home takes no module then,
    // and one that it took a moment before is not told that there is no release.
    let checked = crate::provider_install::approved_carrier_library(&home.runtime, &data, &cid);
    let (checked, who) = checked.await.unwrap();
    let release = elastos_common::localhost::publisher_release_manifest_path(&data);
    let whole = fs::read(&release).unwrap();
    fs::write(&release, &whole[1..]).unwrap();
    tried().await.unwrap_err();
    let unread = module::load(checked, own, who, None)
        .err()
        .unwrap()
        .to_string();
    assert!(unread.contains("Home could not read it"), "{unread}");
    fs::write(&release, whole).unwrap();
    tried().await.unwrap();

    // A connection that has another key than this Home gets no word from it.
    module::open_chosen(Ok(&*home.runtime), &data, own_key_of(218)).await;
    assert_eq!(view(&data).unwrap().in_use, None);

    // Made for the releases of somebody else.
    let publisher = did(&key(219).verifying_key());
    let (home, cid) = approved(219, &knowing_library(&publisher, &publisher)).await;
    let data = home.data();
    install_release(&data, &key(219), true);
    let signer = elastos_identity::runtime_signer(&data).unwrap();
    module::choose(&data, Some(&cid), || true).unwrap();
    let own = signer.verifying_key().to_bytes();
    module::open_chosen(Ok(&*home.runtime), &data, own).await;
    let seen = view(&data).unwrap();
    assert_eq!(seen.in_use, None);
    assert_eq!(
        seen.problem.as_deref(),
        Some("This module does not know who signed the release of this Home.")
    );

    // A Home of before knows only version 1. It never asks, and never starts it.
    let file = data.join("module-of-a-home-before");
    fs::write(&file, &bytes).unwrap();
    let library = dlopen2::raw::Library::open(&file).unwrap();
    type Start = unsafe extern "C" fn(*const Before, *mut *mut std::ffi::c_void) -> i32;
    #[repr(C)]
    struct Before {
        size: u32,
        version: u32,
        context: *mut std::ffi::c_void,
        own_key: *const u8,
        deliver: usize,
    }
    #[repr(C)]
    struct Table {
        size: u32,
        version: u32,
        start: Start,
    }
    let before = Before {
        size: std::mem::size_of::<Before>() as u32,
        version: 1,
        context: std::ptr::null_mut(),
        own_key: own.as_ptr(),
        deliver: 0,
    };
    let mut handle = std::ptr::null_mut();
    // SAFETY: the contract fixes both types, and `before` lives through the call.
    let status = unsafe {
        let entry: unsafe extern "C" fn() -> *const Table =
            library.symbol("elastos_carrier_library_v1").unwrap();
        ((*entry()).start)(&before, &mut handle)
    };
    assert!(status != 0 && handle.is_null());
}

/// Such a module has not looked at this Home yet, so its number says nothing
/// about a release. Falsifier: in `introduce`, read the answer of `challenge` as
/// the one of `check`.
#[tokio::test]
async fn a_module_that_cannot_ask_says_nothing_about_the_release() {
    let sources = tempfile::tempdir().unwrap();
    let source = sources.path().join("module.rs");
    fs::copy(example(), sources.path().join("same_computer.rs")).unwrap();
    for (seed, number) in [(230, 1), (231, 4)] {
        let code = format!(
            r#"#[path = "same_computer.rs"]
mod same_computer;
#[repr(C)]
pub struct Check {{
    size: u32,
    version: u32,
    challenge: extern "C" fn(*mut u8) -> i32,
    check: extern "C" fn(*const u8) -> i32,
}}
extern "C" fn challenge(_bytes: *mut u8) -> i32 {{
    {number}
}}
extern "C" fn check(_home: *const u8) -> i32 {{
    0
}}
static CHECK: Check = Check {{
    size: std::mem::size_of::<Check>() as u32,
    version: 1,
    challenge,
    check,
}};
#[no_mangle]
pub extern "C" fn elastos_carrier_home_v1() -> *const Check {{
    &CHECK
}}
"#
        );
        fs::write(&source, code).unwrap();
        let (home, cid) = approved(seed, &library(&source)).await;
        module::choose(&home.data(), Some(&cid), || true).unwrap();
        module::open_chosen(Ok(&*home.runtime), &home.data(), own_key_of(seed)).await;
        let seen = view(&home.data()).unwrap();
        module::finish(&home.data()).await;
        assert_eq!(seen.in_use, None);
        let words = format!("This module does not accept this Home and gave the number {number}.");
        assert_eq!(seen.problem, Some(words));
    }
}

/// The example, which also writes a file the moment the system loads it.
fn says_when_it_is_loaded(folder: &Path, uses: &str) -> (PathBuf, PathBuf) {
    let (mark, source) = (folder.join("it-ran"), folder.join("module.rs"));
    let code = format!(
        r#"#[path = "same_computer.rs"]
mod same_computer;
#[cfg(needs_another)]
#[link(name = "another")]
extern "C" {{
    fn another() -> i32;
}}
extern "C" fn first() {{
    {uses}
    let _ = std::fs::write({mark:?}, b"");
}}
#[used]
#[cfg_attr(target_os = "macos", link_section = "__DATA,__mod_init_func")]
#[cfg_attr(target_os = "linux", link_section = ".init_array")]
static FIRST: extern "C" fn() = first;
"#
    );
    fs::write(&source, code).unwrap();
    fs::copy(example(), folder.join("same_computer.rs")).unwrap();
    (source, mark)
}

/// The system runs code of a library, and of all that it names, while it loads
/// it. Falsifier: in `start`, look at the file after the system has opened it.
#[tokio::test]
async fn a_module_that_brings_in_something_else_never_runs() {
    const WITH_A_SETTING: &str = "ELASTOS_TEST_MODULE_AND_A_SETTING";
    let sources = tempfile::tempdir().unwrap();
    let folder = sources.path().to_str().unwrap();
    let (source, mark) = says_when_it_is_loaded(sources.path(), "");
    // How a start goes, and whether any code of the module ran.
    let tried = async |seed: u8, bytes: Vec<u8>| {
        let (home, cid) = approved(seed, &bytes).await;
        module::choose(&home.data(), Some(&cid), || true).unwrap();
        module::open_chosen(Ok(&*home.runtime), &home.data(), own_key_of(seed)).await;
        let seen = view(&home.data()).unwrap();
        module::finish(&home.data()).await;
        assert_eq!(seen.in_use.is_none(), seen.problem.is_some());
        let ran = mark.exists();
        let _ = fs::remove_file(&mark);
        (seen.problem, ran)
    };
    if std::env::var_os(WITH_A_SETTING).is_some() {
        let (problem, ran) = tried(224, library(&source)).await;
        let problem = problem.unwrap();
        assert!(problem.contains("the setting LD_BIND_NOW"), "{problem}");
        assert!(!ran);
        return;
    }
    // The module itself is a good one, and does run when it is loaded.
    assert_eq!(tried(220, library(&source)).await, (None, true));

    let another = sources.path().join("another.rs");
    let code = "#[no_mangle] pub extern \"C\" fn another() -> i32 { 0 }";
    fs::write(&another, code).unwrap();
    let name = format!(
        "{}another{}",
        std::env::consts::DLL_PREFIX,
        std::env::consts::DLL_SUFFIX
    );
    fs::write(sources.path().join(name), library(&another)).unwrap();
    says_when_it_is_loaded(sources.path(), "unsafe { another() };");
    let needs = ["--cfg", "needs_another", "-L", folder];
    let (problem, ran) = tried(221, library_with(&source, &needs)).await;
    let problem = problem.unwrap();
    assert!(problem.contains("not a part of this computer"), "{problem}");
    assert!(!ran);

    says_when_it_is_loaded(sources.path(), "");
    let looks = ["-C", "link-arg=-Wl,-rpath,/somewhere/else"];
    let (problem, ran) = tried(222, library_with(&source, &looks)).await;
    let problem = problem.unwrap();
    assert!(problem.contains("in /somewhere/else."), "{problem}");
    assert!(!ran);

    // A setting counts when it was there at the start of the program.
    let name = "a_module_that_brings_in_something_else_never_runs";
    let name = format!("bundle_start_tests::connection_module_tests::{name}");
    let started = tokio::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", &name, "--nocapture"])
        .env(WITH_A_SETTING, "1")
        .env("LD_BIND_NOW", "")
        .kill_on_drop(true)
        .output();
    let told = started.await.unwrap();
    let said = String::from_utf8_lossy(&told.stdout);
    assert!(told.status.success(), "{told:?}");
    assert!(said.contains("1 passed"), "{said}");
}

/// The library of the module that ElastOS brings, built from this checkout.
fn direct_line() -> Vec<u8> {
    static BYTES: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
    let build = || {
        // Some tests are processes of their own, and all write one path.
        let held = std::env::current_exe().unwrap();
        let held = fs::File::create(held.with_file_name("direct-line-build.lock")).unwrap();
        held.lock().unwrap();
        // The file of a cdylib has no hash in its name. Built alone, the crate
        // has other features of what it uses than in the whole workspace, so
        // in the same folder each build would throw the other one away.
        let own = std::env::current_exe().unwrap();
        let own = own.with_file_name("direct-line-of-tests");
        let done = std::process::Command::new(env!("CARGO"))
            .current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))
            .env("CARGO_TARGET_DIR", &own)
            .env("CARGO_BUILD_BUILD_DIR", &own)
            .args([
                "build",
                "--locked",
                "--offline",
                "-p",
                "elastos-direct-line",
            ])
            .arg("--message-format=json")
            .output()
            .unwrap();
        assert!(done.status.success(), "{done:?}");
        let end = format!("{}\"", std::env::consts::DLL_SUFFIX);
        let told = String::from_utf8(done.stdout).unwrap();
        let library = told
            .split('"')
            .zip(told.split_inclusive('"'))
            .map(|(name, quoted)| (name, quoted.ends_with(&end)))
            .find(|(name, library)| *library && name.contains("elastos_direct_line"));
        fs::read(library.expect("Cargo names the library").0).unwrap()
    };
    BYTES.get_or_init(build).clone()
}

fn ask(home: &Home, question: serde_json::Value) -> Result<Addresses, Refusal> {
    let question = serde_json::from_value(question).unwrap();
    module::ask(&home.data(), &question)
}

/// Alice makes an address for Bob, and Bob puts it in.
fn swap(alice: &Home, bob: &Home) {
    let make = serde_json::json!({"make": {"name": "Bob", "outside": "127.0.0.1"}});
    let text = ask(alice, make).unwrap().text.expect("an address");
    let add = serde_json::json!({"add": {"name": "Alice", "text": text}});
    assert_eq!(ask(bob, add).unwrap().lines[0].name, "Alice");
}

fn lines(home: &Home) -> Vec<(String, State)> {
    let shown = ask(home, serde_json::json!({"list": {}})).unwrap().lines;
    shown.into_iter().map(|l| (l.name, l.state)).collect()
}

/// Two owners swap one address, and their Homes reach each other. The line is
/// there again after a restart, and after the module was installed anew.
/// Falsifiers: open the module without its notes, or remove them with it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_homes_swap_an_address_and_keep_their_line() {
    let bytes = direct_line();
    let (alice, cid) = approved(221, &bytes).await;
    let (bob, bobs) = approved(222, &bytes).await;
    module::choose(&alice.data(), Some(&cid), || true).unwrap();
    module::choose(&bob.data(), Some(&bobs), || true).unwrap();
    assert_eq!(
        ask(&alice, serde_json::json!({"list": {}})).unwrap_err(),
        Refusal::NotInUse
    );
    let (a, b) = (start(&alice, 0xC4).await, start(&bob, 0xC5).await);
    assert!(view(&alice.data()).unwrap().addresses);
    assert!(reach(&a, &b).await.is_err(), "nobody has an address yet");
    swap(&alice, &bob);
    reach(&a, &b).await.unwrap();
    reach(&b, &a).await.unwrap();
    let connected = |name: &str| vec![(name.to_owned(), State::Connected)];
    assert_eq!(lines(&alice), connected("Bob"));
    assert_eq!(lines(&bob), connected("Alice"));

    stop(a).await;
    let a = start(&alice, 0xC4).await;
    reach(&b, &a).await.unwrap();
    reach(&a, &b).await.unwrap();
    stop(a).await;
    crate::provider_install::uninstall_provider_bundle(&alice.data(), &cid)
        .await
        .unwrap();
    let again = stage_signed_library(&alice, &key(221), "module", &bytes).await;
    crate::api::gateway::approve_bundle_for_start_test(&alice.data(), &again).await;
    module::choose(&alice.data(), Some(&again), || true).unwrap();
    let a = start(&alice, 0xC4).await;
    reach(&a, &b).await.unwrap();
    assert_eq!(lines(&alice), connected("Bob"));
    stop(a).await;
    stop(b).await;
}

/// Falsifier: take notes that cannot be read for no notes.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn addresses_that_cannot_be_read_are_kept_and_named() {
    let (home, cid) = approved(223, &direct_line()).await;
    module::choose(&home.data(), Some(&cid), || true).unwrap();
    stop(start(&home, 0xC2).await).await;
    let folder = home.data().join("ElastOS/System/Auth/connection-notes");
    let notes = fs::read_dir(folder).unwrap().next().unwrap().unwrap();
    let whole = fs::read_to_string(notes.path()).unwrap();
    // Cut short, and with an inner text that only the module can read.
    for damaged in [
        whole[..whole.len() / 2].to_owned(),
        whole.replace("form", "from"),
    ] {
        fs::write(notes.path(), &damaged).unwrap();
        let node = start(&home, 0xC2).await;
        let seen = view(&home.data()).unwrap();
        assert_eq!(seen.in_use, None);
        assert_eq!(
            seen.problem.as_deref(),
            Some(crate::connection_addresses::NOTES_UNREAD)
        );
        assert_eq!(read_choice(&home.data()).unwrap().unfinished_starts, 0);
        assert_eq!(fs::read_to_string(notes.path()).unwrap(), damaged);
        stop(node).await;
    }
    fs::write(notes.path(), &whole).unwrap();
    let node = start(&home, 0xC2).await;
    assert_eq!(view(&home.data()).unwrap().problem, None);
    // Addresses that can be read are not set aside.
    let refused = module::set_notes_aside(&home.data()).unwrap_err();
    assert!(refused.is::<module::ChoiceRefusal>());
    assert_eq!(fs::read_to_string(notes.path()).unwrap(), whole);
    stop(node).await;

    // The owner has no other copy, and begins anew.
    fs::write(notes.path(), "{").unwrap();
    let node = start(&home, 0xC2).await;
    assert!(view(&home.data()).unwrap().addresses_unread);
    module::set_notes_aside(&home.data()).unwrap();
    let seen = view(&home.data()).unwrap();
    assert!(!seen.addresses_unread && seen.restart_needed);
    stop(node).await;
    let aside = notes.path().with_extension("unreadable-1");
    assert_eq!(fs::read_to_string(aside).unwrap(), "{");
    let node = start(&home, 0xC2).await;
    assert!(view(&home.data()).unwrap().addresses && lines(&home).is_empty());
    stop(node).await;
}

/// The own module of a program needs no bundle and no approval. Its file is
/// made anew at each start, so a changed one does no harm.
/// The programs of a release are tried by `connection_modules.py`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_module_that_comes_with_elastos_is_chosen_without_an_installation() {
    let (home, _) = approved(224, b"another module").await;
    let data = home.data();
    let refused = module::choose(&data, Some(module::OWN), || true).unwrap_err();
    assert_eq!(refused.to_string(), "Approve this module in Inbox first.");
    assert_eq!(view(&data).unwrap().modules.len(), 1);
    let listed = serde_json::to_value(view(&data).unwrap()).unwrap();
    assert_eq!(listed["modules"][0]["version"], "0.1.0");
    fs::write(data.join("direct-line-of-a-test"), direct_line()).unwrap();
    assert_eq!(view(&data).unwrap().modules.len(), 2);
    let refused = module::choose(&data, Some(module::OWN), || false).unwrap_err();
    assert_eq!(refused.to_string(), "Confirm the module with your passkey.");
    module::choose(&data, Some(module::OWN), || true).unwrap();
    let node = start(&home, 0xC3).await;
    let seen = view(&data).unwrap();
    assert_eq!(
        (seen.in_use.as_deref(), seen.problem, seen.addresses),
        (Some(module::OWN), None, true)
    );
    stop(node).await;
    let file = data.join("ElastOS/System/Auth/connection-module/direct-line");
    fs::write(&file, b"changed").unwrap();
    let node = start(&home, 0xC3).await;
    assert_eq!(view(&data).unwrap().problem, None);
    assert_eq!(fs::read(&file).unwrap(), direct_line());
    stop(node).await;
}

/// The owner's wallet holds the pass for the connection module.
/// Falsifiers: drop `connection_pass::admit`, and the module runs without a yes
/// of the chain; take `Unknown` for a no, and an owner whose chain is silent
/// loses their connection; drop the comparison of blocks, and an old answer
/// brings a sold pass back; drop the order of the questions, and a late no stops
/// a module whose pass is there.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_module_with_a_pass_runs_only_while_the_owner_holds_it() {
    use crate::connection_pass::{for_approval, look_again, say_for_test};
    use crate::connection_pass::{HomeChains, Look, PassRefusal};
    let publisher = key(231);
    let home = Home::trusting(&[&publisher]).await;
    let data = home.data();
    fs::create_dir_all(&data).unwrap();
    let hex_key = hex::encode(publisher.verifying_key().to_bytes());
    let config = format!("trusted_keys = [{hex_key:?}]\n");
    fs::write(data.join("config.toml"), config).unwrap();
    let mut manifest = carrier_library_manifest();
    manifest["access"] = serde_json::json!({
        "chain": "test", "contract": format!("0x{}", "ab".repeat(20)), "item_id": "7"
    });
    let cid = stage_library_of(&home, &publisher, "pass", &library(&example()), &manifest).await;
    let now = |answer| say_for_test(&data, answer);
    let chain = HomeChains {
        registry: None,
        data: data.clone(),
    };
    let kept = data.join("ElastOS/System/Auth/connection-passes.json");

    // Nothing is known, or the chain says no: no approval, and nothing is kept.
    for why in [
        PassRefusal::Unchecked,
        PassRefusal::NotHeld,
        PassRefusal::NotATestChain,
    ] {
        now(Err(why));
        let refused = for_approval(&chain, &data, "person:local:a", &cid).await;
        assert_eq!(refused.unwrap_err().downcast_ref(), Some(&why));
        assert!(!kept.exists());
    }
    // The owner's own yes in Inbox asks the chain, and keeps what it said.
    now(Ok(50));
    crate::api::gateway::approve_bundle_for_start_test(&data, &cid).await;
    assert!(fs::read_to_string(&kept).unwrap().contains(&cid));
    module::choose(&data, Some(&cid), || true).unwrap();
    let left_out = |words: &str| {
        let seen = view(&data).unwrap();
        assert_eq!((&seen.in_use, &seen.chosen), (&None, &Some(cid.clone())));
        assert_eq!(seen.problem.as_deref(), Some(words));
        seen.restart_needed
    };
    // An approval without any answer of the chain does not start it.
    let answer = fs::read(&kept).unwrap();
    fs::remove_file(&kept).unwrap();
    let node = start(&home, 0xA7).await;
    let unchecked = PassRefusal::Unchecked.to_string();
    assert!(!left_out(&unchecked));
    // The chain says yes while Home runs: a restart is all that is missing.
    assert_eq!(look_again(&chain, &data, &cid).await, Look::Held);
    let back = "The pass of this module is in your wallet again. Restart Home to use the module.";
    assert!(left_out(back));
    stop(node).await;
    // What the approval kept is enough by itself.
    fs::write(&kept, answer).unwrap();

    let node = start(&home, 0xA7).await;
    let in_use = || view(&data).unwrap().in_use;
    assert_eq!(in_use(), Some(cid.clone()));
    // Nobody can be asked, or a chain that is behind answers: nothing changes.
    for answer in [
        Err(PassRefusal::Unchecked),
        Err(PassRefusal::WebAccess),
        Ok(49),
    ] {
        now(answer);
        assert_eq!(look_again(&chain, &data, &cid).await, Look::Unknown);
        assert_eq!(in_use(), Some(cid.clone()));
    }
    // The pass is sold. The module stops now and stays out after a restart.
    now(Err(PassRefusal::NotHeld));
    assert_eq!(look_again(&chain, &data, &cid).await, Look::NotHeld);
    let gone =
        "The pass of this module is not in your wallet any more, so Home stopped the module.";
    assert!(!left_out(gone));
    let refused = module::choose(&data, Some(&cid), || true).unwrap_err();
    assert_eq!(refused.to_string(), PassRefusal::NotHeld.to_string());
    stop(node).await;
    now(Err(PassRefusal::Unchecked));
    let node = start(&home, 0xA7).await;
    left_out(&PassRefusal::NotHeld.to_string());
    // An answer from before the sale does not bring it back.
    now(Ok(49));
    assert_eq!(look_again(&chain, &data, &cid).await, Look::Unknown);
    left_out(&PassRefusal::NotHeld.to_string());
    stop(node).await;

    // Somebody writes a yes into the file. Home did not sign it.
    let text = fs::read_to_string(&kept).unwrap();
    let forged = text.replace("\\\"held\\\":false", "\\\"held\\\":true");
    assert_ne!(forged, text);
    fs::write(&kept, forged).unwrap();
    let node = start(&home, 0xA7).await;
    left_out(&unchecked);
    // Home does not know, and a choice says so as well.
    let refused = module::choose(&data, Some(&cid), || true).unwrap_err();
    assert_eq!(refused.to_string(), unchecked);
    stop(node).await;

    // The pass came back, and the module runs. A question from before that is
    // answered only now, with the no of that time. It changes nothing.
    now(Ok(60));
    assert_eq!(look_again(&chain, &data, &cid).await, Look::Held);
    let node = start(&home, 0xA7).await;
    assert_eq!(in_use(), Some(cid.clone()));
    let late = Late::new(Err(PassRefusal::NotHeld));
    let newer = async {
        late.asked.notified().await;
        assert_eq!(look_again(&chain, &data, &cid).await, Look::Held);
        late.go.notify_one();
    };
    let (old, ()) = tokio::join!(look_again(&late, &data, &cid), newer);
    assert_eq!((old, in_use()), (Look::Unknown, Some(cid.clone())));
    stop(node).await;
    let node = start(&home, 0xA7).await;
    assert_eq!(in_use(), Some(cid.clone()));
    // An old yes does not approve what a newer no refuses.
    let late = Late::new(Ok(61));
    let newer = async {
        late.asked.notified().await;
        now(Err(PassRefusal::NotHeld));
        assert_eq!(look_again(&chain, &data, &cid).await, Look::NotHeld);
        late.go.notify_one();
    };
    let (old, ()) = tokio::join!(for_approval(&late, &data, "person:local:a", &cid), newer);
    let refused = old.unwrap_err();
    assert_eq!(refused.downcast_ref(), Some(&PassRefusal::NotHeld));
    assert!(!left_out(gone));
    stop(node).await;

    // The owner removes the module while the chain is asked, and nothing about
    // its pass is left.
    let late = Late::new(Ok(62));
    let removed = async {
        late.asked.notified().await;
        module::withdraw(&data, std::slice::from_ref(&cid)).await;
        late.go.notify_one();
    };
    let (old, ()) = tokio::join!(look_again(&late, &data, &cid), removed);
    assert_eq!(old, Look::Unknown);
    assert!(!fs::read_to_string(&kept).unwrap().contains(&cid));
}

/// A chain that answers when the test lets it.
struct Late {
    answer: Result<u64, crate::connection_pass::PassRefusal>,
    asked: tokio::sync::Notify,
    go: tokio::sync::Notify,
}

impl Late {
    fn new(answer: Result<u64, crate::connection_pass::PassRefusal>) -> Self {
        Self {
            answer,
            asked: tokio::sync::Notify::new(),
            go: tokio::sync::Notify::new(),
        }
    }
}

#[async_trait::async_trait]
impl crate::connection_pass::Ask for Late {
    async fn holds(
        &self,
        _: &str,
        _: &elastos_common::AccessPolicy,
    ) -> Result<crate::access_gate::AccessGrant, crate::connection_pass::PassRefusal> {
        self.asked.notify_one();
        self.go.notified().await;
        self.answer.map(|block| crate::access_gate::AccessGrant {
            holder_did: "did:key:holder".into(),
            block,
            checked_at: 1,
            copy: None,
        })
    }
}

/// Two looks at the same time: an older yes at a higher block, then a newer no
/// that still sees the old block. The kept block must not go down, or a later
/// answer from before the sale brings the module back.
/// Falsifier: drop the watermark in `keep`, and the lagging yes is taken.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_kept_block_of_a_pass_never_goes_down() {
    use crate::connection_pass::{kept, look_again, say_for_test};
    use crate::connection_pass::{HomeChains, Look, PassRefusal};
    let publisher = key(232);
    let home = Home::trusting(&[&publisher]).await;
    let data = home.data();
    fs::create_dir_all(&data).unwrap();
    let hex_key = hex::encode(publisher.verifying_key().to_bytes());
    fs::write(
        data.join("config.toml"),
        format!("trusted_keys = [{hex_key:?}]\n"),
    )
    .unwrap();
    let mut manifest = carrier_library_manifest();
    let pass = elastos_common::AccessPolicy {
        chain: "test".into(),
        contract: format!("0x{}", "ab".repeat(20)),
        item_id: "7".into(),
        witnesses: Vec::new(),
    };
    manifest["access"] = serde_json::json!({
        "chain": pass.chain, "contract": pass.contract, "item_id": pass.item_id
    });
    let cid = stage_library_of(
        &home,
        &publisher,
        "pass-block",
        &library(&example()),
        &manifest,
    )
    .await;
    let chain = HomeChains {
        registry: None,
        data: data.clone(),
    };
    say_for_test(&data, Ok(50));
    crate::api::gateway::approve_bundle_for_start_test(&data, &cid).await;
    module::choose(&data, Some(&cid), || true).unwrap();
    let node = start(&home, 0xA8).await;
    assert_in_use(&data, &cid);

    let late = Late::new(Ok(60));
    let newer = async {
        late.asked.notified().await;
        say_for_test(&data, Err(PassRefusal::NotHeld));
        assert_eq!(look_again(&chain, &data, &cid).await, Look::NotHeld);
        late.go.notify_one();
    };
    let (old, ()) = tokio::join!(look_again(&late, &data, &cid), newer);
    assert_eq!(old, Look::Unknown);
    let seen = kept(&data, &cid, &pass).unwrap().unwrap();
    assert!(!seen.held);
    assert!(
        seen.block >= 60,
        "the kept block went down to {}",
        seen.block
    );
    say_for_test(&data, Ok(55));
    assert_eq!(look_again(&chain, &data, &cid).await, Look::Unknown);
    stop(node).await;
    let node = start(&home, 0xA8).await;
    assert_eq!(view(&data).unwrap().in_use, None);
    stop(node).await;
}

/// Puts the Auth folder back as it was, even when the test fails.
struct AuthMode {
    path: std::path::PathBuf,
    mode: u32,
}

impl Drop for AuthMode {
    fn drop(&mut self) {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&self.path, fs::Permissions::from_mode(self.mode));
    }
}

fn auth_unwritable(data: &Path) -> AuthMode {
    use std::os::unix::fs::PermissionsExt;
    let path = data.join("ElastOS/System/Auth");
    let mode = fs::metadata(&path).unwrap().permissions().mode();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o555)).unwrap();
    AuthMode { path, mode }
}

/// The pass comes back, but Home cannot keep that yes. System must not tell the
/// owner to restart, because a restart still refuses the module.
/// Falsifier: drop the return on a failed keep of a yes, and look_again is Held.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_yes_that_home_cannot_keep_does_not_ask_for_a_restart() {
    use crate::connection_pass::{look_again, say_for_test};
    use crate::connection_pass::{HomeChains, Look};
    let publisher = key(233);
    let home = Home::trusting(&[&publisher]).await;
    let data = home.data();
    fs::create_dir_all(&data).unwrap();
    let hex_key = hex::encode(publisher.verifying_key().to_bytes());
    fs::write(
        data.join("config.toml"),
        format!("trusted_keys = [{hex_key:?}]\n"),
    )
    .unwrap();
    let mut manifest = carrier_library_manifest();
    manifest["access"] = serde_json::json!({
        "chain": "test", "contract": format!("0x{}", "ab".repeat(20)), "item_id": "7"
    });
    let cid = stage_library_of(
        &home,
        &publisher,
        "pass-keep-yes",
        &library(&example()),
        &manifest,
    )
    .await;
    let chain = HomeChains {
        registry: None,
        data: data.clone(),
    };
    let kept = data.join("ElastOS/System/Auth/connection-passes.json");
    say_for_test(&data, Ok(50));
    crate::api::gateway::approve_bundle_for_start_test(&data, &cid).await;
    module::choose(&data, Some(&cid), || true).unwrap();
    fs::remove_file(&kept).unwrap();
    let node = start(&home, 0xA9).await;
    let unchecked = crate::connection_pass::PassRefusal::Unchecked.to_string();
    assert_eq!(
        view(&data).unwrap().problem.as_deref(),
        Some(unchecked.as_str())
    );
    let lock = auth_unwritable(&data);
    say_for_test(&data, Ok(50));
    let look = look_again(&chain, &data, &cid).await;
    drop(lock);
    assert_eq!(look, Look::Unknown);
    let back = "The pass of this module is in your wallet again. Restart Home to use the module.";
    assert_ne!(view(&data).unwrap().problem.as_deref(), Some(back));
    stop(node).await;
    let node = start(&home, 0xA9).await;
    assert_eq!(view(&data).unwrap().in_use, None);
    stop(node).await;
}

/// The chain says the pass is gone, and Home cannot keep that no. A restart
/// must not load the module from the yes that is still on disk.
/// Falsifier: leave the kept yes when keep fails, and the restart uses the module.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_no_that_home_cannot_keep_still_keeps_the_module_out() {
    use crate::connection_pass::{kept, look_again, say_for_test};
    use crate::connection_pass::{HomeChains, Look, PassRefusal};
    let publisher = key(234);
    let home = Home::trusting(&[&publisher]).await;
    let data = home.data();
    fs::create_dir_all(&data).unwrap();
    let hex_key = hex::encode(publisher.verifying_key().to_bytes());
    fs::write(
        data.join("config.toml"),
        format!("trusted_keys = [{hex_key:?}]\n"),
    )
    .unwrap();
    let mut manifest = carrier_library_manifest();
    let pass = elastos_common::AccessPolicy {
        chain: "test".into(),
        contract: format!("0x{}", "ab".repeat(20)),
        item_id: "7".into(),
        witnesses: Vec::new(),
    };
    manifest["access"] = serde_json::json!({
        "chain": pass.chain, "contract": pass.contract, "item_id": pass.item_id
    });
    let cid = stage_library_of(
        &home,
        &publisher,
        "pass-keep-no",
        &library(&example()),
        &manifest,
    )
    .await;
    let chain = HomeChains {
        registry: None,
        data: data.clone(),
    };
    say_for_test(&data, Ok(50));
    crate::api::gateway::approve_bundle_for_start_test(&data, &cid).await;
    module::choose(&data, Some(&cid), || true).unwrap();
    let node = start(&home, 0xAA).await;
    assert_in_use(&data, &cid);
    let lock = auth_unwritable(&data);
    say_for_test(&data, Err(PassRefusal::NotHeld));
    assert_eq!(look_again(&chain, &data, &cid).await, Look::NotHeld);
    drop(lock);
    let seen = kept(&data, &cid, &pass).unwrap();
    assert!(
        seen.as_ref().is_none_or(|seen| !seen.held),
        "the kept yes is still there"
    );
    assert!(module::choose(&data, Some(&cid), || true).is_err());
    // The newest known block is kept as well: a chain that is behind tells of a
    // time before the sale, and brings nothing back.
    say_for_test(&data, Ok(49));
    assert_eq!(look_again(&chain, &data, &cid).await, Look::Unknown);
    stop(node).await;
    let node = start(&home, 0xAA).await;
    assert_eq!(view(&data).unwrap().in_use, None);
    stop(node).await;
}

/// A Home whose owner approved a module with a pass, last seen in block 50.
async fn approved_with_a_pass(
    seed: u8,
    bytes: &[u8],
) -> (Home, String, crate::connection_pass::HomeChains) {
    let publisher = key(seed);
    let home = Home::trusting(&[&publisher]).await;
    let data = home.data();
    fs::create_dir_all(&data).unwrap();
    let hex_key = hex::encode(publisher.verifying_key().to_bytes());
    let config = format!("trusted_keys = [{hex_key:?}]\n");
    fs::write(data.join("config.toml"), config).unwrap();
    let mut manifest = carrier_library_manifest();
    manifest["access"] = serde_json::json!({
        "chain": "test", "contract": format!("0x{}", "ab".repeat(20)), "item_id": "7"
    });
    let cid = stage_library_of(&home, &publisher, "pass", bytes, &manifest).await;
    crate::connection_pass::say_for_test(&data, Ok(50));
    crate::api::gateway::approve_bundle_for_start_test(&data, &cid).await;
    let chain = crate::connection_pass::HomeChains {
        registry: None,
        data,
    };
    (home, cid, chain)
}

/// While the chain is asked, the Auth folder or the file in it becomes a link.
/// Falsifiers: drop the check of the folder in `overwrite`, or its `O_NOFOLLOW`,
/// and Home writes into a file somewhere else.
#[tokio::test]
async fn a_no_about_a_pass_is_not_written_through_a_link() {
    use crate::connection_pass::{look_again, say_for_test, Look, PassRefusal};
    let (home, cid, chain) = approved_with_a_pass(235, b"any").await;
    let data = home.data();
    let auth = data.join("ElastOS/System/Auth");
    let kept = auth.join("connection-passes.json");
    let before = fs::read(&kept).unwrap();
    let elsewhere = home.dir.path().join("elsewhere");
    let late = Late::new(Err(PassRefusal::NotHeld));
    let swapped = async {
        late.asked.notified().await;
        fs::rename(&auth, &elsewhere).unwrap();
        std::os::unix::fs::symlink(&elsewhere, &auth).unwrap();
        late.go.notify_one();
    };
    tokio::join!(look_again(&late, &data, &cid), swapped);
    let after = fs::read(elsewhere.join("connection-passes.json")).unwrap();
    fs::remove_file(&auth).unwrap();
    fs::rename(&elsewhere, &auth).unwrap();
    assert!(after == before, "Home wrote through a linked folder");

    fs::rename(&kept, &elsewhere).unwrap();
    std::os::unix::fs::symlink(&elsewhere, &kept).unwrap();
    say_for_test(&data, Err(PassRefusal::NotHeld));
    let lock = auth_unwritable(&data);
    look_again(&chain, &data, &cid).await;
    drop(lock);
    let after = fs::read(&elsewhere).unwrap();
    assert!(after == before, "Home wrote through a linked file");
    // With a folder that it can write, Home puts a file of its own there.
    assert_eq!(look_again(&chain, &data, &cid).await, Look::NotHeld);
    assert!(fs::symlink_metadata(&kept).unwrap().is_file());
    assert!(fs::read(&elsewhere).unwrap() == before);
}

/// A newer yes comes while an older no is still stopping the module. The words
/// in System are those of the newer answer.
/// Falsifier: drop `ACTING`, and System says that the pass is gone.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_newer_yes_waits_until_the_older_no_has_stopped_the_module() {
    use crate::connection_pass::{look_again, say_for_test, Look, PassRefusal};
    let (home, cid, chain) = approved_with_a_pass(236, &library(&example())).await;
    let data = home.data();
    module::choose(&data, Some(&cid), || true).unwrap();
    let node = start(&home, 0xAB).await;
    assert_in_use(&data, &cid);
    say_for_test(&data, Err(PassRefusal::NotHeld));
    let newer = async {
        // The older look is under way: its no is kept, and the module stops.
        // Before that it may have to wait for the look of another test's Home.
        let kept = data.join("ElastOS/System/Auth/connection-passes.json");
        let under_way = async {
            while !fs::read_to_string(&kept).unwrap().contains("not_held") {
                tokio::task::yield_now().await;
            }
        };
        let limit = std::time::Duration::from_secs(30);
        tokio::time::timeout(limit, under_way).await.unwrap();
        assert!(view(&data).unwrap().problem.is_some());
        say_for_test(&data, Ok(60));
        look_again(&chain, &data, &cid).await
    };
    let looks = tokio::join!(look_again(&chain, &data, &cid), newer);
    assert_eq!(looks, (Look::NotHeld, Look::Held));
    let back = "The pass of this module is in your wallet again. Restart Home to use the module.";
    assert_eq!(view(&data).unwrap().problem.as_deref(), Some(back));
    stop(node).await;
    let node = start(&home, 0xAB).await;
    assert_in_use(&data, &cid);
    stop(node).await;
}
