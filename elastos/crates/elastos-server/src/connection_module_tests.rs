//! The connection module an owner chose, with the example module of
//! `examples/connection-module` compiled for this computer.
use super::*;
use crate::carrier::{self, CarrierClient, CarrierNode, CarrierRuntimeService};
use crate::connection_module::{self as module, read_choice, view, write_choice};

fn library(source: &Path) -> Vec<u8> {
    let out = tempfile::tempdir().unwrap();
    let built = out.path().join("module");
    let done = std::process::Command::new("rustc")
        .args(["--edition", "2021", "-C", "panic=abort"])
        .args(["--crate-type", "cdylib", "-o"])
        .args([&built, source])
        .output()
        .unwrap();
    assert!(done.status.success(), "{done:?}");
    fs::read(built).unwrap()
}

fn example() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../examples/connection-module/same_computer.rs")
}

/// A Home whose owner approved a module of these bytes, and its CID.
async fn approved(seed: u8, bytes: &[u8]) -> (Home, String) {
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
    let (signing, did) = elastos_identity::derive_did(&[seed; 32]);
    let own = signing.verifying_key().to_bytes();
    let link = module::open_chosen(Ok(&*home.runtime), &home.data(), own).await;
    carrier::start_carrier_node_over_module(&signing, &did, home.data(), None, link, &[])
        .await
        .unwrap()
}

async fn reaches(from: &CarrierNode, to: &CarrierNode) -> bool {
    let address = iroh::EndpointAddr::from(to.endpoint.id());
    CarrierClient::connect_known_endpoint(&from.endpoint, address, 3)
        .await
        .is_ok()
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
    assert!(reaches(&a, &b).await && reaches(&b, &a).await);
    stop(a).await;
    assert_eq!(read_choice(&alice.data()).unwrap().unfinished_starts, 0);

    // It starts again, and then one byte of its file changes.
    let a = start(&alice, 0xA1).await;
    assert!(reaches(&a, &b).await);
    stop(a).await;
    let slot = bundle_slot(&alice.data(), &cid.parse().unwrap()).join(ENTRYPOINT);
    let mut changed = bytes.clone();
    *changed.last_mut().unwrap() ^= 1;
    fs::set_permissions(&slot, std::os::unix::fs::PermissionsExt::from_mode(0o600)).unwrap();
    fs::write(&slot, changed).unwrap();
    let a = start(&alice, 0xA1).await;
    let seen = view(&alice.data()).unwrap();
    assert_eq!((seen.in_use, seen.chosen), (None, Some(cid)));
    assert_eq!(
        seen.problem.as_deref(),
        Some("Home did not accept the files or the approval of this module.")
    );
    assert!(!reaches(&a, &b).await, "a damaged module connects Home");
    stop(a).await;
    // The damaged module keeps no other one out.
    let later = stage_signed_library(&alice, &key(201), "later", b"later").await;
    crate::api::gateway::approve_bundle_for_start_test(&alice.data(), &later).await;
    module::choose(&alice.data(), None, || true).unwrap();
    assert!(!module::is_chosen(&alice.data()));
    assert!(view(&alice.data()).unwrap().restart_needed);
    stop(b).await;
}

/// The file changes after Home checked it and before Home loads it.
/// Falsifier: let `load` pin the file anew, and Home loads the other module.
#[tokio::test]
async fn home_loads_only_the_file_it_checked() {
    let bytes = library(&example());
    let (home, cid) = approved(211, &bytes).await;
    let data = home.data();
    let checked = || crate::provider_install::approved_carrier_library(&home.runtime, &data, &cid);
    let before = checked().await.unwrap();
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
    fs::set_permissions(&slot, std::os::unix::fs::PermissionsExt::from_mode(0o600)).unwrap();
    fs::write(&slot, other).unwrap();
    let refused = module::load(before, [7; 32]).err().unwrap();
    assert_eq!(
        refused.to_string(),
        "The file of this module differs from the one that was approved."
    );
    fs::write(&slot, bytes).unwrap();
    assert!(module::load(checked().await.unwrap(), [7; 32]).is_ok());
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
    assert_eq!(view(&home.data()).unwrap().in_use, Some(cid));
    stop(node).await;
}

/// Falsifier: drop the timer in `open_chosen`, and an end of Home weeks later
/// counts against the module.
#[tokio::test]
async fn a_start_counts_against_its_module_for_ten_minutes() {
    let (home, cid) = approved(213, &library(&example())).await;
    let data = home.data();
    module::choose(&data, Some(&cid), || true).unwrap();
    let _link = module::open_chosen(Ok(&*home.runtime), &data, [8; 32]).await;
    let counted = || read_choice(&data).unwrap().unfinished_starts;
    tokio::time::pause();
    tokio::time::sleep(std::time::Duration::from_secs(599)).await;
    assert_eq!(counted(), 1);
    tokio::time::sleep(std::time::Duration::from_secs(2)).await;
    assert_eq!(counted(), 0);
    assert_eq!(view(&data).unwrap().in_use, Some(cid));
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
    assert_eq!(view(&data).unwrap().in_use, Some(cid.clone()));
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
    assert!(reaches(&a, &b).await);
    crate::provider_install::uninstall_provider_bundle(&alice.data(), &cid)
        .await
        .unwrap();
    assert!(!module::is_chosen(&alice.data()));
    let seen = view(&alice.data()).unwrap();
    assert_eq!((seen.in_use, seen.modules.len()), (None, 0));
    assert!(seen.problem.is_some() && seen.restart_needed);
    assert!(
        !reaches(&b, &a).await,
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
