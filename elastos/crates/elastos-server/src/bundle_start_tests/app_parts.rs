//! An app and its signed parts, on the start routes Home uses.
use super::*;
use crate::bundle_admission::PartRefusal;
use elastos_module_record as record;

pub(crate) fn part(marker: &str) -> Vec<u8> {
    wat::parse_str(format!(
        r#"(module (memory (export "memory") 1)
            (func (export "alloc") (param i32) (result i32) i32.const 16)
            (func (export "run") (param i32 i32) (result i64)
              local.get 0 local.get 0 i32.load8_u i32.const 1 i32.add i32.store8
              i64.const 0x1000000001) (@custom "marker" "{marker}"))"#
    ))
    .unwrap()
}

/// `module` with a record that `key` signed over it and `pins`.
pub(crate) fn recorded(
    mut module: Vec<u8>,
    name: &str,
    pins: &[(&str, &[u8])],
    key: &SigningKey,
) -> Vec<u8> {
    use ed25519_dalek::Signer;
    let pins: Vec<_> = pins
        .iter()
        .map(|&(name, bytes)| record::ModuleDependency { name, bytes })
        .collect();
    let did = did(&key.verifying_key());
    let payload = record::canonical_payload_for_module(name, &did, &module, &pins).unwrap();
    let digest = record::domain_separated_digest(record::DOMAIN, &payload);
    let signature = key.sign(&digest).to_bytes();
    let bytes =
        record::canonical_record_for_module(name, &did, &module, &pins, &signature).unwrap();
    use wasm_encoder::Section;
    wasm_encoder::CustomSection {
        name: record::SCHEMA.into(),
        data: bytes.into(),
    }
    .append_to(&mut module);
    module
}

/// An app that calls its part `helper` once. It ends as failed unless the
/// Runtime gave it that part and ran it.
pub(crate) fn caller(pinned: &[u8], key: &SigningKey) -> Vec<u8> {
    let hex: String = pinned.iter().map(|byte| format!("\\{byte:02x}")).collect();
    let source = include_str!("../../../../tests/fixtures/components/v2-part-call.wat")
        .replace("PART-LENGTH", &pinned.len().to_string())
        .replace("PART-BYTES", &hex);
    let module = wat::parse_str(source).unwrap();
    recorded(module, "parts-app", &[("helper", pinned)], key)
}

/// The example `examples/app-parts`, with a record over `pinned`. Its own
/// loader asks for the app's files, checks them with
/// `load_signed_wasm_dependencies`, and only then runs its part `greeting` and
/// shows the answer. Built once per test process.
#[cfg(unix)]
fn loader_app(pinned: &[u8], key: &SigningKey) -> Vec<u8> {
    static PROGRAM: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
    let program = PROGRAM.get_or_init(|| {
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../examples/app-parts");
        let built = tempfile::tempdir().unwrap();
        crate::runtime::tests::build_guest_component(&source, built.path());
        fs::read(built.path().join("parts-demo.component.wasm")).unwrap()
    });
    recorded(program.clone(), "parts-app", &[("greeting", pinned)], key)
}

/// A file of the parts folder: its name and bytes.
type File<'a> = (&'a str, &'a [u8]);

/// Write an app folder.
fn app(home: &Home, folder: &str, component: &[u8], files: &[File<'_>]) -> PathBuf {
    let manifest = v2_manifest("parts-app", serde_json::Value::Null);
    let folder = home.bundle(folder, &manifest, component);
    fs::create_dir_all(folder.join("modules")).unwrap();
    for (name, bytes) in files {
        fs::write(folder.join("modules").join(name), bytes).unwrap();
    }
    folder
}

/// The same app for a folder start, which asks for a signature in the
/// manifest. A start by CID takes no such manifest.
fn sign_folder(folder: &Path, key: &SigningKey) {
    use elastos_runtime::signature::{hash_content, sign_capsule};
    let file = folder.join("capsule.json");
    let mut manifest = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    let component = fs::read(folder.join(ENTRYPOINT)).unwrap();
    sign_capsule(key, &mut manifest, &hash_content(&component)).unwrap();
    fs::write(&file, serde_json::to_vec(&manifest).unwrap()).unwrap();
}

/// Copy `folder` into the store under `cid`, as an earlier install left it.
pub(crate) fn plant(store: &Path, folder: &Path, cid: &str, key: &SigningKey) {
    let parsed = cid.parse().unwrap();
    let slot = bundle_slot(store, &parsed);
    fs::create_dir_all(slot.join("modules")).unwrap();
    for entry in ["capsule.json", ENTRYPOINT] {
        fs::copy(folder.join(entry), slot.join(entry)).unwrap();
    }
    for file in fs::read_dir(folder.join("modules")).unwrap() {
        let file = file.unwrap();
        fs::copy(file.path(), slot.join("modules").join(file.file_name())).unwrap();
    }
    fs::write(bundle_signature_path(store, &parsed), signed(cid, key)).unwrap();
}

async fn start_resident(home: &Home, cid: &str) -> Result<String, BundleRefusal> {
    let person = Some(crate::resource_bridge::BridgePrincipal::for_test(PERSON));
    let data = home.data();
    let started = home.runtime.start_resident_by_bundle(&data, cid, person);
    started.await.map(|(handle, _)| handle.id.0)
}

/// Wait until the app shows its part's answer to "hello", then stop it.
#[cfg(unix)]
async fn shows_the_answer(home: &Home, id: &str, who: &str, label: &str) {
    let state = home.runtime.host_state();
    for _ in 0..1000 {
        let shown = state.read_v2_frame(Some(who), id).map(|frame| {
            let shown = crate::component::v2_frame_answer(&frame).unwrap();
            String::from_utf8(shown).unwrap()
        });
        let shown = shown.unwrap_or_default();
        // `part` answers with the first letter, one higher.
        if shown.contains(r#""text":"i""#) {
            let app = home.runtime.get_capsule(id).await.unwrap();
            return home.runtime.stop(&app.handle.unwrap()).await.unwrap();
        }
        if let Some(app) = home.runtime.get_capsule(id).await {
            assert!(app.ended_at.is_none(), "{label}: {:?}", app.cause);
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("{label}: the app did not show its part's answer");
}

/// Both starts give the app's own loader what it needs. Deleting either
/// `set_module_bundle` call in `runtime.rs` leaves that loader without files,
/// so the app ends as failed and this test fails.
#[cfg(unix)]
#[tokio::test]
async fn an_app_runs_its_signed_part_from_the_store_and_from_its_folder() {
    let publisher = key(61);
    let home = Home::trusting(&[&publisher]).await;
    empty_installed_inventory(&home.data());
    let helper = part("a");
    // A part may carry its own record when the same publisher signed it.
    let own = recorded(helper.clone(), "greeting", &[], &publisher);
    for (label, bytes) in [("plain", &helper), ("own-record", &own)] {
        let component = loader_app(bytes, &publisher);
        let folder = app(&home, label, &component, &[("greeting.wasm", bytes)]);
        let cid = bundle_cid(&folder).unwrap();
        plant(&home.data(), &folder, &cid, &publisher);
        let by_cid = start_resident(&home, &cid).await.unwrap();
        shows_the_answer(&home, &by_cid, PERSON, &format!("{label} by CID")).await;

        sign_folder(&folder, &publisher);
        // A folder start looks in the store beside this Home's settings.
        let named = bundle_cid(&folder).unwrap();
        plant(home.dir.path(), &folder, &named, &publisher);
        let person = Some(crate::resource_bridge::BridgePrincipal::for_test(PERSON));
        let started = home
            .runtime
            .run_local_with_principal(&folder, Vec::new(), person);
        let by_folder = started.await.unwrap().id.0;
        shows_the_answer(&home, &by_folder, PERSON, &format!("{label} by folder")).await;
    }
}

/// A development Home keeps no walk of the folder. It still gives a signed app
/// its parts, and refuses parts that nobody signed instead of leaving them out.
#[cfg(unix)]
#[tokio::test]
async fn a_development_home_gives_a_signed_app_its_part() {
    let publisher = key(65);
    let home = Home::trusting(&[]).await;
    home.admit(&[&publisher], true).await;
    let helper = part("a");
    let component = loader_app(&helper, &publisher);
    let folder = app(&home, "dev", &component, &[("greeting.wasm", &helper)]);
    // A development folder is a whole project. What else it holds, here more
    // than a bundle may have, is not read.
    fs::create_dir(folder.join("target")).unwrap();
    let other = fs::File::create(folder.join("target/build")).unwrap();
    other
        .set_len(BUNDLE_WALK_BUDGET.max_total_bytes + 1)
        .unwrap();
    let start = || {
        let person = Some(crate::resource_bridge::BridgePrincipal::for_test(PERSON));
        home.runtime
            .run_local_with_principal(&folder, Vec::new(), person)
    };
    let said = start().await.unwrap_err().to_string();
    let unsigned = "the app's part \"greeting\" has no signature this Home accepts";
    assert!(said.ends_with(unsigned), "{said}");
    sign_folder(&folder, &publisher);
    let id = start().await.unwrap().id.0;
    shows_the_answer(&home, &id, PERSON, "development").await;
    fs::write(folder.join("modules/greeting.wasm"), part("b")).unwrap();
    let said = start().await.unwrap_err().to_string();
    let changed = "the app's part \"greeting\" was changed after the app was signed";
    assert!(said.ends_with(changed), "{said}");
    // As many files as an app may have parts are looked at, and not one more.
    let most = elastos_module_record::MAX_DEPENDENCIES;
    for (count, words) in [
        (
            most,
            "\" is empty or too large; one part may have 2 MiB and all parts 8 MiB",
        ),
        (most + 1, "too many module dependencies"),
    ] {
        fs::remove_dir_all(folder.join("modules")).unwrap();
        fs::create_dir(folder.join("modules")).unwrap();
        for index in 0..count {
            fs::write(folder.join(format!("modules/m{index}.wasm")), []).unwrap();
        }
        let said = start().await.unwrap_err().to_string();
        assert!(said.ends_with(words), "{count}: {said}");
    }
    // The right part behind a link to its folder is refused.
    fs::rename(folder.join("modules"), folder.join("old")).unwrap();
    fs::create_dir(folder.join("elsewhere")).unwrap();
    fs::write(folder.join("elsewhere/greeting.wasm"), &helper).unwrap();
    std::os::unix::fs::symlink("elsewhere", folder.join("modules")).unwrap();
    let said = start().await.unwrap_err().to_string();
    assert!(
        said.ends_with("modules must be a directory without links"),
        "{said}"
    );
}

/// The launch of a stored agent loads what its admission walked. The app gets
/// its part from that walk, not from the folder, which is empty by then.
#[cfg(all(unix, feature = "prototype-agents"))]
#[tokio::test]
async fn an_admitted_agent_gets_its_part_from_the_walk() {
    use crate::agents::tests::{home_with_agents, OWNER_ID};
    let publisher = key(66);
    let home = Home::trusting(&[&publisher]).await;
    let helper = part("a");
    let component = loader_app(&helper, &publisher);
    for brought in [true, false] {
        let files = [("greeting.wasm", helper.as_slice())];
        let files = &files[..usize::from(brought)];
        let folder = app(&home, &format!("agent-{brought}"), &component, files);
        let file = folder.join("capsule.json");
        let mut manifest: serde_json::Value =
            serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
        manifest["name"] = crate::agent_admission::tests::AGENT_HOST.into();
        manifest["agent"] = serde_json::json!({"kind": "agent"});
        fs::write(&file, manifest.to_string()).unwrap();
        sign_folder(&folder, &publisher);
        let cid = bundle_cid(&folder).unwrap();
        let (agents_home, agents) = home_with_agents(1, &cid);
        let data = agents_home.path();
        let walked = crate::agent_admission::walk_launch(&folder).unwrap();
        fs::remove_dir_all(folder.join("modules")).unwrap();
        let admission = crate::agent_admission::admit_launch(
            data,
            data,
            Some(OWNER_ID),
            Some(&agents[0]),
            walked,
        );
        let admission = admission.unwrap().unwrap();
        let started = home
            .runtime
            .run_local_admitted(&folder, Vec::new(), admission)
            .await;
        if brought {
            let id = started.unwrap().0.id.0;
            shows_the_answer(&home, &id, &agents[0], "agent").await;
        } else {
            let said = started.unwrap_err().to_string();
            let missing = "the app's part \"greeting\" is missing";
            assert!(said.ends_with(missing), "{said}");
        }
    }
}

/// Every refusal names the part in one plain sentence, before a store write
/// at install and before the app compiles at a start.
#[tokio::test]
async fn a_wrong_part_is_refused_by_name_at_install_and_at_every_start() {
    let publisher = key(62);
    let stranger = key(63);
    let home = Home::trusting(&[&publisher]).await;
    empty_installed_inventory(&home.data());
    let helper = part("a");
    let mut changed = helper.clone();
    *changed.last_mut().unwrap() ^= 1;
    let theirs = recorded(helper.clone(), "helper", &[], &stranger);
    // A record with one digit of its signature changed: the publisher's own,
    // and one that names a stranger who did not sign it.
    let [damaged, damaged_theirs] = [&publisher, &stranger].map(|key| {
        let mut part = recorded(helper.clone(), "helper", &[], key);
        let digit = part.len() - 3;
        part[digit] = if part[digit] == b'0' { b'1' } else { b'0' };
        part
    });
    let component = caller(&helper, &publisher);
    let pins_theirs = caller(&theirs, &publisher);
    let pins_damaged = caller(&damaged, &publisher);
    let pins_damaged_theirs = caller(&damaged_theirs, &publisher);
    let good = app(&home, "good", &component, &[("helper.wasm", &helper)]);
    let good_cid = bundle_cid(&good).unwrap();
    type Row<'a> = (
        &'a str,
        &'a [u8],
        Vec<File<'a>>,
        &'a str,
        PartRefusal,
        &'a str,
    );
    let bad_record = "bundle_part_bad_record: the app's part \"helper\" has a signature of its own that is damaged or does not fit it";
    let rows: [Row<'_>; 9] = [
        (
            "changed",
            &component,
            vec![("helper.wasm", &changed)],
            "helper",
            PartRefusal::Changed,
            "bundle_part_changed: the app's part \"helper\" was changed after the app was signed",
        ),
        (
            "replaced",
            &component,
            vec![("helper.wasm", &theirs)],
            "helper",
            PartRefusal::Changed,
            "bundle_part_changed: the app's part \"helper\" was changed after the app was signed",
        ),
        (
            "missing",
            &component,
            vec![],
            "helper",
            PartRefusal::Missing,
            "bundle_part_missing: the app's part \"helper\" is missing",
        ),
        (
            "extra",
            &component,
            vec![("helper.wasm", &helper), ("rogue.wasm", &helper)],
            "rogue",
            PartRefusal::NotPinned,
            "bundle_part_not_pinned: the app's part \"rogue\" is not one the app's signature names",
        ),
        (
            "stranger",
            &pins_theirs,
            vec![("helper.wasm", &theirs)],
            "helper",
            PartRefusal::OtherSigner,
            "bundle_part_other_signer: the app's part \"helper\" was signed by someone else",
        ),
        (
            "damaged",
            &pins_damaged,
            vec![("helper.wasm", &damaged)],
            "helper",
            PartRefusal::BadRecord,
            bad_record,
        ),
        (
            "damaged-stranger",
            &pins_damaged_theirs,
            vec![("helper.wasm", &damaged_theirs)],
            "helper",
            PartRefusal::BadRecord,
            bad_record,
        ),
        (
            "bad-name",
            &component,
            vec![("extra copy.wasm", &helper), ("helper.wasm", &helper)],
            "extra copy.wasm",
            PartRefusal::BadFile,
            "bundle_part_bad_file: the app's part \"extra copy.wasm\" is not a file an app can load",
        ),
        (
            "not-a-part",
            &component,
            vec![("helper.wasm", &helper), ("notes.txt", b"x")],
            "notes.txt",
            PartRefusal::BadFile,
            "bundle_part_bad_file: the app's part \"notes.txt\" is not a file an app can load",
        ),
    ];
    for (label, component, files, name, why, sentence) in rows {
        let refusal = BundleRefusal::Part {
            name: name.into(),
            why,
        };
        assert_eq!(refusal.to_string(), sentence);
        let folder = app(&home, label, component, &files);
        let cid = bundle_cid(&folder).unwrap();
        // Signed as it is, and signed before the change.
        for signed_cid in [&cid, &good_cid] {
            let signature = home.dir.path().join(format!("{label}.sig.json"));
            fs::write(&signature, signed(signed_cid, &publisher)).unwrap();
            let result = stage_bundle(&home.runtime, &home.data(), &folder, &signature).await;
            assert_eq!(result.unwrap_err(), refusal, "{label}: install");
            assert!(!bundle_slot(&home.data(), &cid.parse().unwrap()).exists());
        }
        // An installed copy that differs from its name, and one that does not.
        for slot in [&good_cid, &cid] {
            plant(&home.data(), &folder, slot, &publisher);
            let result = start_resident(&home, slot).await;
            assert_eq!(result.unwrap_err(), refusal, "{label}: start");
            fs::remove_dir_all(bundle_slot(&home.data(), &slot.parse().unwrap())).unwrap();
        }
        sign_folder(&folder, &publisher);
        let result = home.runtime.run_local(&folder, Vec::new()).await;
        let said = result.unwrap_err().to_string();
        assert!(said.ends_with(sentence), "{label}: folder start: {said}");
    }
    assert!(home.runtime.list_capsules().await.is_empty());
}

#[tokio::test]
async fn an_app_without_a_record_cannot_bring_parts() {
    let publisher = key(64);
    let home = Home::trusting(&[&publisher]).await;
    let bytes = part("a");
    let quiet = wat::parse_str(include_str!(
        "../../../../tests/fixtures/components/v2-resident.wat"
    ))
    .unwrap();
    let limit = record::MAX_DEPENDENCY_BYTES;
    let (large, full) = (vec![0; limit + 1], vec![0; limit]);
    let five: Vec<_> = ["a.wasm", "b.wasm", "c.wasm", "d.wasm", "e.wasm"]
        .map(|name| (name, full.as_slice()))
        .into();
    for (label, files, name, why) in [
        (
            "bare",
            vec![("helper.wasm", bytes.as_slice())],
            "helper",
            PartRefusal::NotPinned,
        ),
        (
            "empty",
            vec![("helper.wasm", &[][..])],
            "helper",
            PartRefusal::TooLarge,
        ),
        (
            "large",
            vec![("helper.wasm", large.as_slice())],
            "helper",
            PartRefusal::TooLarge,
        ),
        ("many", five, "e", PartRefusal::TooLarge),
    ] {
        let folder = app(&home, label, &quiet, &files);
        let result = admit_staged(&home, &folder, &publisher).await.map(|_| ());
        let name = name.to_string();
        assert_eq!(result, Err(BundleRefusal::Part { name, why }), "{label}");
    }
}
