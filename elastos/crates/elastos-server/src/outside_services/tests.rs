use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use ed25519_dalek::SigningKey;
use elastos_runtime::provider::ProviderRegistry;
use serde_json::{json, Value};

use super::calls::{ask_within, ServiceCall, ANSWER_WITHIN};
use super::*;
use crate::bundle_admission::tests::{did, key, signed};
use crate::provider_install as install;
use crate::runtime::Runtime;
use crate::service_kit::tests::{bundle, starter_program};
use crate::test_support::{enter_heavy_test, on_provider_runtime, HeavyTestPermit};

/// The first bytes of a program for this computer. It never runs.
pub(crate) fn fake_program() -> Vec<u8> {
    let mut program = vec![0u8; 64];
    let (head, machine): (&[u8], u32) = match crate::setup::detect_platform().as_str() {
        "darwin-arm64" => (b"\xcf\xfa\xed\xfe", 0x0100_000c),
        "darwin-amd64" => (b"\xcf\xfa\xed\xfe", 0x0100_0007),
        "linux-arm64" => (b"\x7fELF\x02\x01", 0xb7),
        _ => (b"\x7fELF\x02\x01", 0x3e),
    };
    program[..head.len()].copy_from_slice(head);
    if head[0] == 0x7f {
        program[16] = 2;
        program[18] = machine as u8;
    } else {
        program[4..8].copy_from_slice(&machine.to_le_bytes());
        program[12] = 2;
    }
    program
}

/// A service that is approved for one person and whose program is a pretended
/// one: it notes each question and numbers its answers.
pub(crate) struct Pretended {
    pub name: String,
    pub asked: Arc<Mutex<Vec<Value>>>,
    /// While this is set, it does not answer.
    pub wait: Arc<std::sync::atomic::AtomicBool>,
}

struct Answers {
    name: &'static str,
    asked: Arc<Mutex<Vec<Value>>>,
    wait: Arc<std::sync::atomic::AtomicBool>,
}

#[async_trait::async_trait]
impl elastos_runtime::provider::Provider for Answers {
    async fn handle(
        &self,
        _: elastos_runtime::provider::ResourceRequest,
    ) -> Result<elastos_runtime::provider::ResourceResponse, elastos_runtime::provider::ProviderError>
    {
        unreachable!()
    }
    fn schemes(&self) -> Vec<&'static str> {
        vec![self.name]
    }
    fn name(&self) -> &'static str {
        "pretended"
    }
    async fn send_raw(
        &self,
        request: &Value,
    ) -> Result<Value, elastos_runtime::provider::ProviderError> {
        let number = {
            let mut asked = self.asked.lock().unwrap();
            asked.push(request.clone());
            asked.len()
        };
        while self.wait.load(std::sync::atomic::Ordering::Acquire) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        Ok(json!({"status": "ok", "data": {"n": number}, "extra": "not for apps"}))
    }
}

impl Pretended {
    pub(crate) async fn new(home: &Path, registry: &ProviderRegistry, person: &str) -> Self {
        Self::of_version(home, registry, person, "0.1.0").await.0
    }

    /// The same with the ID of its bundle, which is another one for each version.
    async fn of_version(
        home: &Path,
        registry: &ProviderRegistry,
        person: &str,
        version: &str,
    ) -> (Self, String) {
        let maker = key(67);
        let maker_did = did(&maker.verifying_key());
        let dir = tempfile::tempdir().unwrap();
        let program = fake_program();
        // It answers with numbers, so it is one from before that says nothing of it.
        let folder = bundle(dir.path(), &maker_did, ("notes", version), &program, |it| {
            it.as_object_mut().unwrap().remove("interfaces");
        });
        let cid = crate::stage_cmd::bundle_cid(&folder).unwrap();
        let slot = crate::bundle_admission::bundle_slot(home, &cid.parse().unwrap());
        fs::create_dir_all(slot.parent().unwrap()).unwrap();
        crate::setup::copy_dir_recursive(&folder, &slot).unwrap();
        let walked = crate::stage_cmd::staged_bundle(&slot).unwrap();
        let admitted = crate::bundle_admission::admit_bundle_manifest(&walked).unwrap();
        let (surface, name) = (&admitted.surface, Some("notes"));
        install::stage_provider(home, &cid, &maker_did, surface, name, admitted.kind, || {
            Ok(())
        })
        .unwrap();
        say_yes(home, &cid, person);
        let name = Released::name(&maker);
        let asked = Arc::default();
        let wait = Arc::default();
        let owner = crate::provider_claims::ClaimOwner::Capsule {
            name: cid.clone(),
            instance: "1".into(),
        };
        let answers = Answers {
            name: Box::leak(name.clone().into_boxed_str()),
            asked: Arc::clone(&asked),
            wait: Arc::clone(&wait),
        };
        crate::provider_claims::register_capsule(registry, &owner, Arc::new(answers))
            .await
            .unwrap();
        (Self { name, asked, wait }, cid)
    }
}

/// What a running Home does within a moment when an approved update runs.
pub(crate) fn settle(home: &Path) {
    install::with_store(home, false, |store| {
        let approved = store.grants.keys().cloned().collect::<Vec<_>>();
        for new in approved {
            if let Some(old) = store.replacements.remove(&new) {
                store.grants.remove(&old);
            }
        }
        Ok(((), true))
    })
    .unwrap();
}

/// The approval of a stored bundle, as Inbox writes it.
pub(crate) fn say_yes(home: &Path, cid: &str, person: &str) {
    use elastos_runtime::auth::RuntimeAuditEventV1;
    install::with_store(home, false, |store| {
        let request = store.pending.remove(cid).unwrap();
        let event = RuntimeAuditEventV1 {
            schema: RuntimeAuditEventV1::SCHEMA.into(),
            event_id: "audit:test".into(),
            event_type: "provider.install.approved".into(),
            principal_id: Some(person.into()),
            proof_binding_id: None,
            session_id: None,
            challenge_id: Some(cid.into()),
            capsule_id: None,
            result: "approved".into(),
            reason: serde_json::to_string(&request)?,
            occurred_at: 1,
            signer_did: None,
            signature: None,
        };
        let grant = install::Grant {
            request,
            granted_by_principal_id: person.into(),
            proof_binding_id: "proof:test".into(),
            granted_at: 1,
            signed_approval: Some(install::sign_decision(home, event)?),
        };
        store.grants.insert(cid.into(), grant);
        Ok(((), true))
    })
    .unwrap();
}

/// An installed Home with a release of its own. Its owner approved `makers`.
struct Released {
    runtime: Arc<Runtime>,
    registry: Arc<ProviderRegistry>,
    data: PathBuf,
    work: PathBuf,
}

#[tokio::test]
async fn a_waiting_service_survives_failed_staging_until_a_newer_one_is_stored() {
    use crate::bundle_admission::bundle_slot;
    let heavy = enter_heavy_test().await;
    let maker = key(67);
    let home = Released::new(&heavy, &[&maker]).await;
    let program = fake_program();
    let old = home
        .stage_program(&maker, "0.1.0", &program, |_| {})
        .await
        .unwrap();
    let old_slot = bundle_slot(&home.data, &old.parse().unwrap());
    let folder = bundle(
        &home.work.join("next"),
        &did(&maker.verifying_key()),
        ("notes", "0.2.0"),
        &program,
        |_| {},
    );
    let new = crate::stage_cmd::bundle_cid(&folder).unwrap();
    let slot = bundle_slot(&home.data, &new.parse().unwrap());
    let pending = || {
        install::pending(&home.data)
            .unwrap()
            .into_iter()
            .map(|request| request.bundle_cid)
            .collect::<Vec<_>>()
    };

    // The new folder cannot be written. A later refresh can try again.
    fs::create_dir(&slot).unwrap();
    assert!(home.stage(&folder, &maker).await.is_err());
    assert_eq!(pending(), [old]);
    assert!(old_slot.join("capsule.json").is_file());
    fs::remove_dir(&slot).unwrap();
    home.stage(&folder, &maker).await.unwrap();
    assert_eq!(pending(), [new]);
    assert!(!old_slot.exists());
}

impl Released {
    async fn new(heavy: &HeavyTestPermit, makers: &[&SigningKey]) -> Self {
        let anchor = crate::setup::tests::pack_manifest(
            &crate::setup::release_closure_tests::closure_manifest("anchor", &[]),
            &[("payload.bin", b"signed home anchor")],
        );
        let (fixture, _, _) = crate::setup::release_closure_tests::signed_closure_with_seed(
            &[("anchor".into(), anchor)],
            &[],
            &[],
            Some([201; 32]),
        );
        let data = fs::canonicalize(&fixture.data).unwrap();
        let rows: Vec<_> = makers
            .iter()
            .map(|maker| {
                let fingerprint = crate::publisher_key::fingerprint(&maker.verifying_key());
                json!({"did": did(&maker.verifying_key()), "fingerprint": fingerprint, "approved_at": 1700000000})
            })
            .collect();
        let trust = toml::Value::try_from(json!({"trusted_publishers": rows})).unwrap();
        fs::write(data.join("config.toml"), toml::to_string(&trust).unwrap()).unwrap();
        let (runtime, hold) = crate::runtime::tests::test_runtime().await;
        runtime
            .configure_capsule_admission(&data, &[], false)
            .await
            .unwrap();
        let home = Self {
            runtime: Arc::new(runtime),
            registry: Arc::new(ProviderRegistry::new()),
            data,
            work: hold.path().join("work"),
        };
        let (runtime, registry) = (home.runtime.clone(), home.registry.clone());
        heavy.on_release(async move {
            install::shutdown_approved_providers(&runtime, &registry).await;
        });
        heavy.keep_until_released(hold);
        heavy.keep_until_released(fixture);
        home
    }

    async fn stage(&self, folder: &Path, maker: &SigningKey) -> Result<String, BundleRefusal> {
        let cid = crate::stage_cmd::bundle_cid(folder)?;
        let signature = self.work.join(format!("{cid}.sig.json"));
        fs::create_dir_all(&self.work).unwrap();
        fs::write(&signature, signed(&cid, maker)).unwrap();
        crate::stage_cmd::stage_bundle(&self.runtime, &self.data, folder, &signature)
            .await
            .map(|staged| staged.cid)
    }

    async fn stage_program(
        &self,
        maker: &SigningKey,
        version: &str,
        program: &[u8],
        change: impl FnOnce(&mut Value),
    ) -> Result<String, BundleRefusal> {
        let folder = self.work.join(format!("notes-{version}"));
        let did = did(&maker.verifying_key());
        bundle(&folder, &did, ("notes", version), program, |it| {
            // The changed starter gives two more things, and a service says so.
            let gives = &mut it["interfaces"][0]["methods"][0]["output_schema"]["properties"];
            gives["nosy"] = json!({"type": "boolean"});
            gives["version"] = json!({"type": "string"});
            change(it)
        });
        self.stage(&folder, maker).await
    }

    fn name(maker: &SigningKey) -> String {
        full_name(&did(&maker.verifying_key()), "notes").unwrap()
    }

    async fn start(&self) {
        let start =
            install::start_all_approved_providers(&self.runtime, &self.registry, &self.data);
        on_provider_runtime(start).await;
    }

    fn owner(&self, name: &str) -> String {
        match install::grant_for_scheme(&self.data, name).unwrap() {
            install::SchemeGrantLookup::Unique(grant) => grant.granted_by_principal_id,
            other => panic!("{other:?}"),
        }
    }

    async fn ask(&self, name: &str, person: &str, operation: &str, question: Value) -> Value {
        let call = ServiceCall::new(name, operation, question).unwrap();
        let asked = ask_within(
            &self.registry,
            &self.data,
            Some(person),
            &call,
            ANSWER_WITHIN,
        );
        on_provider_runtime(asked).await
    }

    async fn running(&self) -> Vec<String> {
        let running = install::running_bundles(&self.runtime).await;
        running.into_iter().map(|(_, cid, _)| cid).collect()
    }
}

/// Home takes a service only under its maker's own name, with the box as Home
/// words it and nothing more. Each row changes one thing.
#[test]
fn a_service_asks_for_its_box_and_nothing_else() {
    let (maker, other) = (key(61), key(62));
    let maker_did = did(&maker.verifying_key());
    let judge = |change: &dyn Fn(&mut Value), program: &[u8]| {
        let dir = tempfile::tempdir().unwrap();
        let folder = bundle(dir.path(), &maker_did, ("notes", "0.1.0"), program, |it| {
            change(it)
        });
        let bundle = crate::stage_cmd::staged_bundle(&folder)?;
        let admitted = crate::bundle_admission::admit_bundle_manifest(&bundle)?;
        Service::of(&bundle, &admitted, &maker_did)
    };
    let program = fake_program();
    let service = judge(&|_| {}, &program).unwrap().unwrap();
    assert_eq!(service.name, Released::name(&maker));
    assert_eq!(service.operations["recall"], Action::Read);
    assert_eq!(service.operations["remember"], Action::Write);
    assert!(service.keeps_files);
    let words = service.words().join("\n");
    for told in [
        "Apps that you allow can read from it: recall.",
        "Apps that you allow can change what it keeps: remember.",
        "It saves files in one folder of its own, at most 256 MB. These files are not encrypted.",
        "it cannot open your files or your keys",
        "Its publisher says: \"Your apps can share one note.\"",
    ] {
        assert!(words.contains(told), "{told}: {words}");
    }
    // A name of the ordinary kind is not judged here at all. So nobody would hold
    // it to what it says of itself, and it may not say it.
    let says = |it: &mut Value| {
        it["provides"] = json!("localhost://notes/*");
        it["authority"]["capabilities"][0]["resource"] = json!("localhost://notes/*");
        it["authority"]["capabilities"][1]["resource"] = json!("localhost://notes/*");
    };
    let ordinary = |it: &mut Value| {
        says(it);
        it.as_object_mut().unwrap().remove("interfaces");
    };
    assert_eq!(judge(&ordinary, &program), Ok(None));
    let refused = BundleRefusal::ManifestFieldRefused("interfaces".into());
    assert_eq!(judge(&says, &program), Err(refused));

    let others_name = Released::name(&other);
    let elsewhere = format!("localhost://{others_name}/*");
    type Change = Box<dyn Fn(&mut Value)>;
    let rows: Vec<(&str, Change)> = vec![
        (
            "belongs to another publisher",
            Box::new(move |it| it["provides"] = json!(elsewhere)),
        ),
        (
            "is not complete",
            Box::new(|it| it["provides"] = json!("localhost://x-1234-notes/*")),
        ),
        (
            "Both need the same name",
            Box::new(|it| it["name"] = json!("other")),
        ),
        (
            "more than a folder",
            Box::new(|it| {
                it["asks"] = json!([{"resource": "localhost://did/*", "actions": ["execute"]}])
            }),
        ),
        (
            "more than a folder",
            Box::new(|it| {
                it["authority"]["rights"][0]["rules"] =
                    json!(["(allow file-read* (subpath \"/\"))"])
            }),
        ),
        (
            "more than a folder",
            Box::new(|it| it["authority"]["rights"] = json!([])),
        ),
        (
            "under its own name",
            Box::new(|it| {
                it["authority"]["capabilities"][0]["resource"] = json!("localhost://did/*")
            }),
        ),
        (
            "exactly one action",
            Box::new(|it| it["authority"]["capabilities"][0]["actions"] = json!(["read", "write"])),
        ),
        (
            "read, write, execute or delete",
            Box::new(|it| it["authority"]["capabilities"][0]["actions"] = json!(["admin"])),
        ),
        (
            "cannot be the name of an operation",
            Box::new(|it| it["authority"]["capabilities"][0]["operations"] = json!(["shutdown"])),
        ),
        (
            "cannot be the name of an operation",
            Box::new(|it| it["authority"]["capabilities"][0]["operations"] = json!(["a\nb"])),
        ),
        (
            "is there twice",
            Box::new(|it| it["authority"]["capabilities"][0]["operations"] = json!(["remember"])),
        ),
        (
            "of the form 1.2.3",
            Box::new(|it| it["version"] = json!("new")),
        ),
        (
            "at most 400 characters",
            Box::new(|it| it["authority"]["reason"] = json!("x".repeat(401))),
        ),
        (
            "programs/<computer>/",
            Box::new(|it| it["entrypoint"] = json!("capsule.json")),
        ),
    ];
    for (told, change) in rows {
        match judge(&change, &program) {
            Err(BundleRefusal::ServiceRefused(why)) => assert!(why.contains(told), "{told}: {why}"),
            other => panic!("{told}: {other:?}"),
        }
    }
    let script = judge(&|_| {}, b"#!/bin/sh\n").unwrap_err().to_string();
    assert!(script.contains("is not a program for"), "{script}");
}

/// The release of this Home still speaks for every service but the one that
/// has its own maker's name, from a maker the owner approved.
#[tokio::test]
async fn a_home_with_a_release_takes_a_service_under_its_makers_name_only() {
    let heavy = enter_heavy_test().await;
    let (maker, stranger) = (key(63), key(64));
    let home = Released::new(&heavy, &[&maker]).await;
    let program = fake_program();
    let ordinary = home
        .stage_program(&maker, "0.1.0", &program, |it| {
            it["name"] = json!("notes-provider");
            for at in [
                "/provides",
                "/authority/capabilities/0/resource",
                "/authority/capabilities/1/resource",
            ] {
                *it.pointer_mut(at).unwrap() = json!("localhost://free-notes/*");
            }
        })
        .await
        .unwrap_err();
    assert_eq!(ordinary.code(), "bundle_not_release_row");
    let told = "This Home takes services only from its release";
    assert!(ordinary.to_string().contains(told), "{ordinary}");
    let unknown = home
        .stage_program(&stranger, "0.1.0", &program, |_| {})
        .await;
    assert_eq!(unknown.unwrap_err().code(), "bundle_signature_not_accepted");
    // The name of another maker does not help one that the owner did approve.
    let theirs = format!("localhost://{}/*", Released::name(&stranger));
    let taken = home
        .stage_program(&maker, "0.1.0", &program, |it| {
            it["provides"] = json!(theirs)
        })
        .await;
    assert_eq!(taken.unwrap_err().code(), "bundle_not_release_row");
    assert!(kept::here(&home.data).unwrap().is_empty());
    assert!(!home.data.join("capsules/by-cid").exists());

    let cid = home
        .stage_program(&maker, "0.1.0", &program, |_| {})
        .await
        .unwrap();
    let here = kept::here(&home.data).unwrap();
    let mine = &here[&Released::name(&maker)];
    assert_eq!(
        (mine.active.as_ref(), mine.waiting.as_ref()),
        (None, Some(&cid))
    );
    // Nothing runs before the owner said yes.
    home.start().await;
    assert!(home.running().await.is_empty());

    // The word of a service can be one that the release has for a part of its own.
    let release = crate::setup::installed_stage_release_pins(&home.data).unwrap();
    assert!(release.unwrap().component("anchor").is_some());
    let _host = crate::host_lock::acquire_host_process_lock(&home.data, "serve", "anchor").unwrap();
    let programs = tempfile::tempdir().unwrap();
    let starter = starter_program(programs.path(), |code| code);
    let (folder, maker_did) = (home.work.join("anchor"), did(&maker.verifying_key()));
    bundle(&folder, &maker_did, ("anchor", "0.1.0"), &starter, |_| {});
    let cid = home.stage(&folder, &maker).await.unwrap();
    crate::api::gateway::approve_bundle_for_start_test(&home.data, &cid).await;
    home.start().await;
    assert_eq!(home.running().await, [cid]);
}

/// What a service signed about its operations is what Home holds it to. While
/// that cannot be read, it gets no question, and no app gets an answer.
#[tokio::test]
async fn a_service_whose_word_cannot_be_read_is_not_asked() {
    let home = tempfile::tempdir().unwrap();
    elastos_identity::load_or_create_did(home.path()).unwrap();
    let registry = ProviderRegistry::new();
    // No other test has this version, so nothing of it was read before.
    let (service, cid) =
        Pretended::of_version(home.path(), &registry, "person:ana", "0.1.77").await;
    let slot = crate::bundle_admission::bundle_slot(home.path(), &cid.parse().unwrap());
    let ask = || async {
        let call = calls::ServiceCall {
            service: service.name.clone(),
            operation: "recall".into(),
            question: json!({}),
        };
        calls::ask(&registry, home.path(), Some("person:ana"), &call).await
    };
    let manifest = fs::read(slot.join("capsule.json")).unwrap();
    fs::write(slot.join("capsule.json"), "damaged").unwrap();
    assert_eq!(ask().await["code"], "unavailable");
    assert!(service.asked.lock().unwrap().is_empty());
    fs::write(slot.join("capsule.json"), manifest).unwrap();
    assert_eq!(ask().await, json!({"status": "ok", "data": {"n": 1}}));
}

/// The whole life of one service: it runs after a yes, answers one person, gets
/// an update with its files, survives a broken update, stops when its maker
/// withdraws it, and leaves its files when it goes.
#[tokio::test]
async fn a_service_lives_in_its_box_from_the_yes_to_its_removal() {
    let heavy = enter_heavy_test().await;
    let maker = key(65);
    let home = Released::new(&heavy, &[&maker]).await;
    let (data, name) = (home.data.clone(), Released::name(&maker));
    let _host = crate::host_lock::acquire_host_process_lock(&data, "serve", "service").unwrap();
    let programs = tempfile::tempdir().unwrap();
    // It also tries to read what is not its own.
    let secret = home.work.join("secret.txt");
    fs::create_dir_all(&home.work).unwrap();
    fs::write(&secret, "private").unwrap();
    let nosy = format!("\"recall\" => {{\n                let _nosy = fs::read({:?}).is_ok() || fs::read_dir({:?}).is_ok();\n", secret, data);
    let code = |answer: &'static str| {
        let nosy = nosy.clone();
        move |code: String| {
            let changed = code.replace("\"recall\" => {\n", &nosy).replace(
                "Ok(Json::object([(\"text\", Json::Text(text))]))",
                &format!("Ok(Json::object([(\"text\", Json::Text(text)), (\"nosy\", Json::Bool(_nosy)), (\"version\", Json::Text({answer:?}.into()))]))"),
            );
            assert!(changed.contains("_nosy)") && changed.contains(answer));
            changed
        }
    };
    let first = starter_program(&programs.path().join("1"), code("first"));
    let old = home
        .stage_program(&maker, "0.1.0", &first, |_| {})
        .await
        .unwrap();
    let before = home.ask(&name, "anyone", "recall", json!({})).await;
    assert_eq!(before["code"], "unavailable", "{before}");
    crate::api::gateway::approve_bundle_for_start_test(&data, &old).await;
    home.start().await;
    assert_eq!(home.running().await, [old.as_str()]);
    let owner = home.owner(&name);
    let owner = owner.as_str();

    let saved = home
        .ask(&name, owner, "remember", json!({"text": "first note"}))
        .await;
    assert_eq!(saved, json!({"status": "ok", "data": {"remembered": true}}));
    let seen = home.ask(&name, owner, "recall", json!({})).await;
    assert_eq!(
        seen,
        json!({"status": "ok", "data": {"text": "first note", "nosy": false, "version": "first"}}),
        "the box is open"
    );
    // It says what it can do, in the form that its maker signed.
    let told = home.ask(&name, owner, "describe", json!({})).await;
    let methods = &told["data"]["interface"]["methods"];
    assert_eq!(methods[1]["operation"], "remember");
    assert_eq!(
        methods[1]["resource"],
        format!("localhost://{name}/remember")
    );
    assert_eq!(methods[1]["input_schema"]["required"], json!(["text"]));
    assert_eq!(told["data"]["tools"][0]["name"], "notes_recall");
    let nobody = home
        .ask(&name, "somebody else", "describe", json!({}))
        .await;
    assert_eq!(nobody["code"], "denied");
    // A question that does not fit never reaches it.
    for (question, why) in [
        (json!({}), "has no text"),
        (json!({"text": 5}), "text is not a text"),
        (json!({"text": "a", "more": 1}), "not described: more"),
    ] {
        let refused = home.ask(&name, owner, "remember", question).await;
        assert_eq!(refused["code"], "invalid");
        assert!(
            refused["message"].as_str().unwrap().contains(why),
            "{refused}"
        );
    }
    let files = kept::files(&data, &name);
    assert_eq!(
        fs::read_to_string(files.join("note.txt")).unwrap(),
        "first note"
    );
    assert_eq!(
        home.ask(&name, "somebody else", "recall", json!({})).await["code"],
        "denied"
    );
    assert_eq!(
        home.ask(&name, owner, "forget", json!({})).await["code"],
        "denied"
    );
    assert_eq!(calls::action(&data, &name, "recall"), Ok(Action::Read));
    assert_eq!(calls::action(&data, &name, "remember"), Ok(Action::Write));
    assert!(calls::action(&data, &name, "forget").is_err());

    // It ends when Home locks, and goes on when Home is open again.
    crate::auth::archive_custody::unlock_fixture(&data);
    home.start().await;
    assert_eq!(home.running().await, [old.as_str()]);
    crate::HomeKeyVault::lock(&data);
    assert!(crate::shared_files::home_is_locked(&data));
    home.start().await;
    assert!(
        home.running().await.is_empty(),
        "a service runs on a locked Home"
    );
    crate::auth::archive_custody::unlock_fixture(&data);
    home.start().await;
    assert_eq!(home.running().await, [old.as_str()]);

    // Home finds the process by the bytes it runs, and sees what it uses.
    let program = install::running_bundles(&home.runtime).await.remove(0).2;
    let used = limits::memory_now(&program);
    assert!((1 << 14..limits::MAX_MEMORY).contains(&used), "{used}");
    let other = limits::Program {
        sha256: "0".repeat(64),
        ..program
    };
    assert_eq!(limits::memory_now(&other), 0);

    // Home cannot count the files. The next check stops just this service.
    use std::os::unix::fs::PermissionsExt;
    let hidden = files.join("hidden");
    fs::create_dir(&hidden).unwrap();
    fs::set_permissions(&hidden, fs::Permissions::from_mode(0o300)).unwrap();
    fs::write(hidden.join("blob"), b"saved").unwrap();
    let mut watch = limits::Watch::due();
    on_provider_runtime(watch.look(&home.runtime, &home.registry, &data)).await;
    let stopped = home.running().await.is_empty();
    let row = shown(&data, |_| !stopped).unwrap().remove(0);
    let refused = limits::check_room(&data, &name).is_err();
    // The readable cache must also survive the updates and rollback below.
    fs::set_permissions(&hidden, fs::Permissions::from_mode(0o500)).unwrap();
    assert!(stopped && refused);
    assert_eq!(json!(row).get("saved_bytes"), Some(&Value::Null));
    assert!(row.note.unwrap().contains("check its files"));
    home.start().await;
    assert_eq!(home.running().await, [old.as_str()]);

    // An older version does not come, and one with the same rights needs no new yes.
    let older = home
        .stage_program(&maker, "0.0.9", &first, |_| {})
        .await
        .unwrap_err();
    assert!(older.to_string().contains(kept::NOT_NEWER), "{older}");
    let second = starter_program(&programs.path().join("2"), code("second"));
    let new = home
        .stage_program(&maker, "0.2.0", &second, |_| {})
        .await
        .unwrap();
    home.start().await;
    assert_eq!(home.running().await, [new.as_str()]);
    let seen = home.ask(&name, owner, "recall", json!({})).await;
    assert_eq!(
        (&seen["data"]["text"], &seen["data"]["version"]),
        (&json!("first note"), &json!("second"))
    );
    let slot = |cid: &str| crate::bundle_admission::bundle_slot(&data, &cid.parse().unwrap());
    assert!(!slot(&old).exists() && slot(&new).exists());

    // One that spoils its files and then does not start leaves all as it was.
    let broken = starter_program(&programs.path().join("3"), |code| {
        let broken = code.replace(
            "    home::serve(",
            "    let mut line = String::new();\n    std::io::stdin().read_line(&mut line)?;\n    let init = Json::parse(&line).unwrap_or(Json::Null);\n    let folder = init.get(\"config\").get(\"base_path\").text().unwrap_or_default().to_string();\n    fs::write(format!(\"{folder}/note.txt\"), \"spoiled\")?;\n    if !folder.is_empty() {\n        std::process::exit(3);\n    }\n    home::serve(",
        );
        assert!(broken.contains("exit(3)"));
        broken
    });
    let bad = home
        .stage_program(&maker, "0.3.0", &broken, |_| {})
        .await
        .unwrap();
    home.start().await;
    assert_eq!(
        home.running().await,
        [new.as_str()],
        "the old version did not go on"
    );
    assert_eq!(
        home.ask(&name, owner, "recall", json!({})).await["data"]["text"],
        "first note"
    );
    assert!(!slot(&bad).exists());
    assert_eq!(fs::read(hidden.join("blob")).unwrap(), b"saved");
    let list = fs::read_dir(files.parent().unwrap()).unwrap();
    let left: Vec<_> = list.map(|entry| entry.unwrap().file_name()).collect();
    assert_eq!(left, ["files"], "a copy was left behind");

    // One that asks for more waits, and the old version goes on.
    let more = home
        .stage_program(&maker, "0.4.0", &second, |it| {
            it["authority"]["capabilities"][0]["operations"] = json!(["recall", "list_all"]);
            it.as_object_mut().unwrap().remove("interfaces");
        })
        .await
        .unwrap();
    home.start().await;
    let here = kept::here(&data).unwrap();
    assert_eq!(here[&name].waiting.as_ref(), Some(&more));
    assert_eq!(home.running().await, [new.as_str()]);
    install::drop_waiting(&data, &more).await.unwrap();
    assert!(!slot(&more).exists());

    // Its maker withdraws it.
    let notice = crate::bundle_revocation::RevocationPayload {
        schema: "elastos.capsule.revocation/v1".into(),
        publisher_did: did(&maker.verifying_key()),
        revoked_cid: new.clone(),
        sequence: 1,
        revoked_at: 1,
        reason: "It has a fault".into(),
    };
    let notice = crate::bundle_revocation::sign_revocation(&maker, &notice).unwrap();
    crate::bundle_revocation::record_revocations(&data, &[notice]).unwrap();
    // Another program of this Home wrote that down. The copy that still runs
    // answers nobody, and the running Home ends it in its next round.
    assert_eq!(home.running().await, [new.as_str()]);
    let answer = home.ask(&name, owner, "recall", json!({})).await;
    assert_eq!(
        answer["message"],
        "The publisher of this service withdrew it."
    );
    for _ in 0..2 {
        home.start().await;
        assert!(home.running().await.is_empty(), "it runs or started again");
    }
    let answer = home.ask(&name, owner, "recall", json!({})).await;
    assert_eq!(answer["code"], "unavailable");

    // It goes, and its files stay until the owner deletes them too.
    assert!(kept::delete_files(&data, &name).is_err());
    remove(&data, &name).await.unwrap();
    assert!(kept::here(&data).unwrap().is_empty() && !slot(&new).exists());
    assert_eq!(
        fs::read_to_string(files.join("note.txt")).unwrap(),
        "first note"
    );
    kept::delete_files(&data, &name).unwrap();
    assert!(!files.exists());
}

/// An answer that does not fit the signed form never reaches the app.
#[tokio::test]
async fn a_service_answer_that_does_not_fit_its_form_is_refused() {
    let heavy = enter_heavy_test().await;
    let maker = key(68);
    let home = Released::new(&heavy, &[&maker]).await;
    let data = home.data.clone();
    let name = Released::name(&maker);
    let _host = crate::host_lock::acquire_host_process_lock(&data, "serve", "unfit").unwrap();
    let programs = tempfile::tempdir().unwrap();
    let program = starter_program(programs.path(), |code| {
        let unfit = code.replace(
            "Ok(Json::object([(\"remembered\", Json::Bool(true))]))",
            "Ok(Json::object([(\"remembered\", Json::Text(\"yes\".into()))]))",
        );
        assert!(unfit.contains("Json::Text"));
        unfit
    });
    let cid = home
        .stage_program(&maker, "0.1.0", &program, |_| {})
        .await
        .unwrap();
    crate::api::gateway::approve_bundle_for_start_test(&data, &cid).await;
    home.start().await;
    let owner = home.owner(&name);
    let answer = home
        .ask(&name, &owner, "remember", json!({"text": "a note"}))
        .await;
    assert_eq!(answer["code"], "unavailable", "{answer}");
    let told = answer["message"].as_str().unwrap();
    assert!(told.contains("something else than it says"), "{told}");
}

/// A service that is silent, or says too much, is ended, and the next copy
/// answers again.
#[tokio::test]
async fn a_service_that_does_not_answer_well_is_started_again() {
    let heavy = enter_heavy_test().await;
    let maker = key(66);
    let home = Released::new(&heavy, &[&maker]).await;
    let (data, name) = (home.data.clone(), Released::name(&maker));
    let _host = crate::host_lock::acquire_host_process_lock(&data, "serve", "silent").unwrap();
    let programs = tempfile::tempdir().unwrap();
    let program = starter_program(programs.path(), |code| {
        let odd = code.replace(
            "        match operation {\n",
            "        match question.get(\"text\").text() {\n            Some(\"silent\") => loop { std::hint::spin_loop() },\n            Some(\"endless\") => loop { print!(\"{}\", \"x\".repeat(65536)) },\n            Some(\"long\") => return Ok(Json::Text(\"x\".repeat(200_000))),\n            _ => {}\n        }\n        match operation {\n",
        );
        assert!(odd.contains("endless"));
        odd
    });
    let cid = home
        .stage_program(&maker, "0.1.0", &program, |_| {})
        .await
        .unwrap();
    crate::api::gateway::approve_bundle_for_start_test(&data, &cid).await;
    let owner = home.owner(&name);
    for (text, limit) in [("silent", 1), ("endless", 25), ("long", 25)] {
        home.start().await;
        let call = ServiceCall::new(&name, "remember", json!({"text": text})).unwrap();
        let limit = Duration::from_secs(limit);
        let asked = ask_within(&home.registry, &data, Some(&owner), &call, limit);
        let answer = on_provider_runtime(asked).await;
        assert_eq!(answer["code"], "unavailable", "{text}: {answer}");
        tokio::time::timeout(Duration::from_secs(30), async {
            while !home.running().await.is_empty() {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("{text}: the bad copy still runs"));
        assert!(limits::noted(&data, &name)
            .unwrap()
            .starts_with("Home stopped it because"));
    }
    home.start().await;
    let answer = home
        .ask(&name, &owner, "remember", json!({"text": "well"}))
        .await;
    assert_eq!(answer["status"], "ok", "{answer}");
    assert_eq!(limits::noted(&data, &name), None);
}

/// The power can go right after an update. The copy to go back to gets its name when
/// all of it is on the disk, and going back deletes nothing before the disk has the
/// old files in their place.
#[test]
fn the_copy_to_go_back_to_is_on_the_disk_before_it_has_its_name() {
    let home = tempfile::tempdir().unwrap();
    let (home, name) = (home.path(), "x-ab12cd34ef567890abcd-notes");
    let files = kept::ready(home, name).unwrap();
    let place = files.parent().unwrap().to_owned();
    fs::create_dir_all(files.join("deep")).unwrap();
    fs::write(files.join("note.txt"), "old").unwrap();
    fs::write(files.join("deep/file"), "old").unwrap();
    crate::setup::synced();
    kept::keep_for_going_back(home, name, "two").unwrap();
    let synced = crate::setup::synced();
    let half = place.join("copying");
    for path in ["note.txt", "deep/file", "deep"] {
        assert!(synced.contains(&half.join(path)), "{path}: {synced:?}");
    }
    assert!(synced.contains(&half), "{synced:?}");
    assert_eq!(synced.last(), Some(&place), "the name comes last");
    kept::go_back(home, name, "two").unwrap();
    assert_eq!(crate::setup::synced(), [place]);
}

/// Whatever stops an update halfway, one version's files are whole, and the next
/// start finds the right ones.
#[test]
fn the_files_of_an_update_are_never_half_gone() {
    let home = tempfile::tempdir().unwrap();
    let (home, name) = (home.path(), "x-ab12cd34ef567890abcd-notes");
    let files = kept::ready(home, name).unwrap();
    let place = files.parent().unwrap();
    let write = |text: &str| fs::write(files.join("note.txt"), text).unwrap();
    let read = || fs::read_to_string(files.join("note.txt")).unwrap();
    let list = || {
        let entries = fs::read_dir(place).unwrap();
        entries
            .map(|entry| entry.unwrap().file_name())
            .collect::<Vec<_>>()
    };
    // A first start has nothing to keep.
    kept::keep_for_going_back(home, name, "one").unwrap();
    kept::go_back(home, name, "one").unwrap();
    assert!(list().is_empty());
    fs::create_dir_all(files.join("deep/er")).unwrap();
    fs::write(files.join("deep/er/file"), "x").unwrap();
    write("old");
    // The new version spoils them. A second try keeps the first copy.
    kept::keep_for_going_back(home, name, "two").unwrap();
    write("spoiled");
    kept::keep_for_going_back(home, name, "two").unwrap();
    // Home stopped before it went back. The old version's next start does it.
    kept::end_given_up_update(home, name).unwrap();
    assert_eq!((read().as_str(), list().len()), ("old", 1));
    assert!(files.join("deep/er/file").exists());
    // An update that settled leaves nothing to go back to.
    kept::keep_for_going_back(home, name, "three").unwrap();
    write("new");
    kept::update_settled(home, name);
    kept::end_given_up_update(home, name).unwrap();
    assert_eq!((read().as_str(), list().len()), ("new", 1));
    // The place is Home's, and nobody else's link.
    fs::remove_dir_all(place).unwrap();
    std::os::unix::fs::symlink(home, place).unwrap();
    assert!(kept::ready(home, name).is_err());
}

#[test]
fn service_cleanup_leaves_link_targets_alone() {
    use std::os::unix::fs::{symlink, PermissionsExt};
    let dir = tempfile::tempdir().unwrap();
    let (home, name) = (dir.path(), "x-ab12cd34ef567890abcd-notes");
    let files = kept::ready(home, name).unwrap();
    let hidden = files.join("hidden");
    let personal = home.join("personal");
    fs::create_dir(&personal).unwrap();
    fs::write(personal.join("note"), "mine").unwrap();
    fs::set_permissions(&personal, fs::Permissions::from_mode(0o750)).unwrap();
    fs::create_dir_all(&hidden).unwrap();
    symlink(&personal, hidden.join("link")).unwrap();
    fs::set_permissions(&hidden, fs::Permissions::from_mode(0o300)).unwrap();
    fs::write(hidden.join("blob"), "saved").unwrap();
    // Listing works at 0400, but reading the entries' metadata fails.
    fs::set_permissions(&hidden, fs::Permissions::from_mode(0o400)).unwrap();
    assert!(kept::size(&files, limits::MAX_SAVED).is_err());
    fs::set_permissions(&hidden, fs::Permissions::from_mode(0o300)).unwrap();
    kept::delete_files(home, name).unwrap();
    assert!(!files.parent().unwrap().exists());
    assert_eq!(fs::read(personal.join("note")).unwrap(), b"mine");
    let mode = fs::metadata(personal).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o750);
}

#[test]
fn read_only_service_folders_survive_an_update_and_rollback() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let (home, name) = (dir.path(), "x-ab12cd34ef567890abcd-notes");
    let files = kept::ready(home, name).unwrap();
    let place = files.parent().unwrap();
    let cache = files.join("cache");
    for folder in [
        cache.clone(),
        place.join("copying/cache"),
        place.join("aside/cache"),
    ] {
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("entry"), "old").unwrap();
        fs::set_permissions(folder, fs::Permissions::from_mode(0o500)).unwrap();
    }
    kept::keep_for_going_back(home, name, "one").unwrap();
    fs::write(files.join("new"), "new").unwrap();
    kept::go_back(home, name, "one").unwrap();
    assert!(!files.join("new").exists() && !place.join("aside").exists());
    assert_eq!(fs::read(cache.join("entry")).unwrap(), b"old");
    let mode = fs::metadata(&cache).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o500);
    kept::keep_for_going_back(home, name, "two").unwrap();
    kept::update_settled(home, name);
    assert_eq!(fs::read_dir(place).unwrap().count(), 1);
    assert!(cache.join("entry").exists());
    kept::delete_files(home, name).unwrap();
    assert!(!place.exists());
}

#[test]
fn a_folder_is_counted_and_a_question_has_a_size() {
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(kept::size(&dir.path().join("none"), 100).unwrap(), 0);
    fs::create_dir(dir.path().join("a")).unwrap();
    fs::write(dir.path().join("a/file"), vec![1; 100_000]).unwrap();
    let counted = kept::size(dir.path(), u64::MAX).unwrap();
    assert!((100_000..200_000).contains(&counted), "{counted}");
    assert!(kept::size(dir.path(), 5000).unwrap() > 5000);

    let name = "x-ab12cd34ef567890abcd-notes";
    let large = json!({"text": "x".repeat(calls::MAX_BYTES)});
    let refused = |question| ServiceCall::new(name, "recall", question).err().unwrap();
    assert_eq!(refused(large)["code"], "too_large");
    assert_eq!(refused(json!({"_runtime_person": "me"}))["code"], "invalid");
    let call = ServiceCall::new(name, "recall", json!({"op": "init", "a": 1})).unwrap();
    assert_eq!(call.question, json!({"a": 1}));
    assert_eq!(call.resource(), format!("localhost://{name}/recall"));
}

/// Home's own names are never of this kind: not in the list of its services,
/// not in the names it keeps back, and not in its release.
#[test]
fn nothing_of_home_has_a_name_for_other_makers() {
    let release: Value =
        serde_json::from_str(include_str!("../../../../../components.json")).unwrap();
    let mut checked = 0;
    for part in ["external", "capsules"] {
        for name in release[part].as_object().unwrap().keys() {
            assert!(!names::claims_to_be(name), "{name}");
            checked += 1;
        }
    }
    assert!(checked > 20);
    for name in elastos_runtime::provider::RESERVED_SCHEMES {
        assert!(!names::claims_to_be(name), "{name}");
    }
}
