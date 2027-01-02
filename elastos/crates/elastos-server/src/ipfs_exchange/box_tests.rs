//! The shipped ipfs-provider, inside its real confinement, does every
//! operation in which Home names a file or a folder. The storage engine is a
//! stand-in (`engine.c`), or the real one that `ELASTOS_TEST_KUBO_PATH` names.
//! Either runs inside the same confinement, on a Home with no storage yet.

use crate::ipfs::IpfsBridge;
use elastos_provider_fence::FencePlan;
use elastos_runtime::provider::{CapsuleProvider, ProviderBridge, ProviderRegistry};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

struct BoxedHome {
    _folder: elastos_common::ProgramDir,
    home: PathBuf,
    bridge: Arc<ProviderBridge>,
    registry: Arc<ProviderRegistry>,
    real_engine: bool,
}

fn private(path: &Path, bytes: &[u8]) {
    let folder = path.parent().unwrap();
    fs::create_dir_all(folder).unwrap();
    fs::set_permissions(folder, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(path, bytes).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
}

/// The helper `just prepare-providers` built, or the one that
/// `ELASTOS_TEST_IPFS_PROVIDER_PATH` names, such as a static release build.
fn provider_binary() -> PathBuf {
    let built = "../../../target/provider-fence-tests/debug/ipfs-provider";
    let binary = std::env::var_os("ELASTOS_TEST_IPFS_PROVIDER_PATH").map_or_else(
        || Path::new(env!("CARGO_MANIFEST_DIR")).join(built),
        PathBuf::from,
    );
    assert!(
        binary.is_file(),
        "ipfs-provider is not at {}. Run `just prepare-providers` before this test.",
        binary.display()
    );
    binary
}

impl BoxedHome {
    async fn start() -> Self {
        use elastos_common::test_process::TestCommand as _;
        let folder = elastos_common::ProgramDir::new().unwrap();
        let home = folder.path().canonicalize().unwrap();
        fs::set_permissions(&home, fs::Permissions::from_mode(0o700)).unwrap();
        private(&home.join("identity/device.key"), &[7; 32]);
        fs::create_dir_all(home.join("bin")).unwrap();
        let engine = home.join("bin/kubo");
        let real = std::env::var_os("ELASTOS_TEST_KUBO_PATH");
        if let Some(real) = &real {
            fs::copy(real, &engine).unwrap();
        } else {
            fs::create_dir_all(home.join("ipfs-repo/test")).unwrap();
            let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/ipfs_exchange/engine.c");
            let built = Command::new("cc")
                .args(["-pthread", "-o"])
                .arg(&engine)
                .arg(source)
                .test_status()
                .unwrap();
            assert!(built.success());
        }
        // As Home does before it starts this helper.
        crate::api::ensure_model_preparation_inventory(&home).unwrap();
        fs::copy(provider_binary(), home.join("bin/ipfs-provider")).unwrap();
        let bridge = Self::start_provider(&home).await;
        let registry = Arc::new(ProviderRegistry::new());
        let provider = CapsuleProvider::with_scheme(bridge.clone(), "ipfs");
        registry
            .register_sub_provider("ipfs", Arc::new(provider))
            .await
            .unwrap();
        let this = Self {
            _folder: folder,
            home,
            bridge,
            registry,
            real_engine: real.is_some(),
        };
        this.answers("version", r#"{"Version":"0.40.1"}"#);
        this.answers("id", r#"{"ID":"stand-in"}"#);
        this
    }

    async fn start_provider(home: &Path) -> Arc<ProviderBridge> {
        let executable = crate::test_support::fixture_executable(&home.join("bin/ipfs-provider"));
        let provider = ProviderBridge::spawn_ipfs(&executable, Default::default(), home);
        let bridge = crate::test_support::on_provider_runtime(provider).await;
        Arc::new(bridge.unwrap())
    }

    /// What the record of the storage engine says.
    fn recorded(&self, name: &str) -> u32 {
        let record = fs::read(self.home.join("ipfs-coord/coords.json")).unwrap();
        let record: serde_json::Value = serde_json::from_slice(&record).unwrap();
        record[name].as_u64().unwrap() as u32
    }

    /// The process that the record of the storage engine names.
    fn engine(&self) -> u32 {
        self.recorded("kubo_pid")
    }

    /// What the stand-in engine will say. The real one needs no telling.
    fn answers(&self, request: &str, answer: impl AsRef<[u8]>) {
        if self.real_engine {
            return;
        }
        fs::write(self.home.join("ipfs-repo/test").join(request), answer).unwrap();
    }

    /// Whether the engine got `bytes`: `name` in what it stored as `cid`.
    async fn stored(&self, cid: &str, name: &str, bytes: &[u8]) -> bool {
        if self.real_engine {
            let storage = self.storage();
            let found = if name.is_empty() {
                storage.cat(cid).await
            } else {
                storage.cat_with_path(cid, name).await
            };
            return found.unwrap() == bytes;
        }
        let body = fs::read(self.home.join("ipfs-repo/test/received")).unwrap();
        body.windows(bytes.len()).any(|part| part == bytes)
    }

    fn nothing_left_behind(&self) {
        for name in ["ipfs-in", "ipfs-out"] {
            let folder = self.home.join(name);
            if folder.exists() {
                assert_eq!(fs::read_dir(&folder).unwrap().count(), 0, "{name}");
            }
        }
    }

    async fn serve_content(&self) {
        let content = Arc::new(crate::content::ContentProvider::new(
            self.home.clone(),
            Arc::downgrade(&self.registry),
        ));
        crate::provider_claims::register_builtin(&self.registry, "content", content.clone())
            .await
            .unwrap();
        self.registry
            .register_sub_provider("content", content)
            .await
            .unwrap();
    }

    fn storage(&self) -> IpfsBridge {
        IpfsBridge::new(self.bridge.clone(), self.home.clone())
    }

    async fn stop(self) {
        self.nothing_left_behind();
        let _ = self.bridge.shutdown().await;
    }
}

/// A content ID that Home computed itself, for a folder holding `files`.
fn folder_cid(files: &[(&str, &[u8])]) -> String {
    let folder = tempfile::tempdir().unwrap();
    for (name, bytes) in files {
        let path = folder.path().join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }
    let budget = elastos_bundle_identity::Budget::RELEASE;
    elastos_bundle_identity::folder_cid_within(folder.path(), budget)
        .unwrap()
        .to_string()
}

fn added(names: &[&str], root: &str) -> String {
    names
        .iter()
        .copied()
        .chain([""])
        .map(|name| format!("{{\"Name\":\"{name}\",\"Hash\":\"{root}\"}}\n"))
        .collect()
}

#[tokio::test]
async fn a_protected_item_is_published_through_the_box() {
    let boxed = BoxedHome::start().await;
    boxed.serve_content().await;
    let staging =
        crate::protected_content_runtime::protected_content_root(&boxed.home).join("publish-1");
    private(&staging.join("sealed.bin"), b"sealed bytes");
    let root = folder_cid(&[("sealed.bin", b"sealed bytes")]);
    boxed.answers("add", added(&["sealed.bin", "_elastos_object.json"], &root));
    boxed.answers(&format!("pin-add_{root}"), "{}");
    let (cid, files) = crate::content::publish_staged_protected_content(
        &boxed.registry,
        &staging,
        "did:key:z6Mkobject",
        "did:key:z6Mkpublisher",
        crate::content::ContentPublishRequirements::new(1, false)
            .unwrap()
            .with_availability_policy(crate::content::LOCAL_PIN_AVAILABILITY_POLICY)
            .unwrap(),
    )
    .await
    .unwrap();
    assert!(boxed.real_engine || cid == root);
    assert!(files.contains_key("sealed.bin"));
    assert!(boxed.stored(&cid, "sealed.bin", b"sealed bytes").await);
    boxed.stop().await;
}

#[tokio::test]
async fn a_file_from_a_contact_is_received_through_the_box() {
    let boxed = BoxedHome::start().await;
    boxed.serve_content().await;
    let cid = crate::content::file_cid(b"sent bytes", cid::Version::V0, false).to_string();
    boxed.answers(
        "add",
        format!("{{\"Name\":\"content\",\"Hash\":\"{cid}\"}}\n"),
    );
    boxed.answers(&format!("pin-add_{cid}"), "{}");
    let received = tempfile::NamedTempFile::new().unwrap();
    fs::write(received.path(), b"sent bytes").unwrap();
    let file = tokio::fs::File::open(received.path()).await.unwrap();
    let request = serde_json::json!({"op": "import_exact", "cid": cid, "filename": "photo.jpg"});
    let reply = crate::content::import_received(&boxed.registry, Some(file), request)
        .await
        .unwrap();
    assert_eq!(reply["status"], "ok", "{reply}");
    assert!(boxed.stored(&cid, "", b"sent bytes").await);
    boxed.stop().await;
}

#[tokio::test]
async fn a_saved_object_outside_users_is_restored_through_the_box() {
    let boxed = BoxedHome::start().await;
    let object = boxed.home.join("ElastOS/saved/object");
    fs::create_dir_all(&object).unwrap();
    crate::content::write_object_for_test(&object, "note.txt", b"saved bytes");
    let root = folder_cid(&[("note.txt", b"saved bytes")]);
    boxed.answers("add", added(&["note.txt", "_elastos_object.json"], &root));
    let cid = crate::content::import_complete_local_object(&boxed.registry, &boxed.home, &object)
        .await
        .unwrap();
    let cid = cid.unwrap();
    assert!(boxed.real_engine || cid == root);
    assert!(boxed.stored(&cid, "note.txt", b"saved bytes").await);
    boxed.stop().await;
}

#[tokio::test]
async fn a_downloaded_model_is_checked_through_the_box() {
    let boxed = BoxedHome::start().await;
    for key in [
        "Import.UnixFSHAMTDirectorySizeThreshold",
        "Import.UnixFSHAMTDirectorySizeEstimation",
    ] {
        let answer = format!("{{\"Key\":\"{key}\",\"Value\":null}}");
        boxed.answers(&format!("config_{key}"), answer);
    }
    let files: [(&str, &[u8]); 3] = [
        ("_elastos_object.json", b"{}"),
        ("capsule.json", b"{}"),
        ("weights.gguf", b"model bytes"),
    ];
    let stage = boxed.home.join("model-preparation/stage");
    for (name, bytes) in files {
        private(&stage.join(name), bytes);
    }
    let root = folder_cid(&files);
    boxed.answers("add", added(&files.map(|(name, _)| name), &root));
    boxed.registry.prepare_local_ipfs_backend().await.unwrap();
    let listed = files.map(|(name, bytes)| (name.to_string(), bytes.len() as u64));
    let cid = boxed
        .registry
        .hash_local_ipfs_directory(&stage, &listed, 15)
        .await
        .unwrap();
    // The real engine computes the same content ID as Home. It keeps nothing.
    assert_eq!(cid, root);
    if boxed.real_engine {
        boxed.registry.check_local_ipfs_capacity(10).await.unwrap();
    } else {
        assert!(boxed.stored(&cid, "weights.gguf", b"model bytes").await);
    }
    boxed.stop().await;
}

#[tokio::test]
async fn a_capsule_is_fetched_through_the_box_only_as_the_content_it_names() {
    let boxed = BoxedHome::start().await;
    let storage = boxed.storage();
    let outside = tempfile::tempdir().unwrap();

    let image = crate::content::file_cid(b"image bytes", cid::Version::V0, false).to_string();
    let dest = outside.path().join("rootfs.img");
    if boxed.real_engine {
        let added = storage.add_bytes(b"image bytes", "rootfs.img").await;
        assert_eq!(added.unwrap(), image);
    } else {
        boxed.answers(&format!("cat_{image}"), "other bytes");
        assert!(storage.cat_to_path(&image, &dest).await.is_err());
        assert!(!dest.exists());
    }
    boxed.answers(&format!("cat_{image}"), "image bytes");
    storage.cat_to_path(&image, &dest).await.unwrap();
    assert_eq!(fs::read(&dest).unwrap(), b"image bytes");

    let files: [(&str, &[u8]); 2] = [("capsule.json", b"{}"), ("page.html", b"page")];
    let root = folder_cid(&files);
    let links = files.map(|(name, _)| format!("{{\"Name\":\"{name}\",\"Hash\":\"x\",\"Type\":2}}"));
    boxed.answers(
        &format!("ls_{root}"),
        format!("{{\"Objects\":[{{\"Links\":[{}]}}]}}", links.join(",")),
    );
    boxed.answers(&format!("cat_{root}-capsule.json"), "{}");
    boxed.answers(&format!("cat_{root}-page.html"), "changed");
    let dest = outside.path().join("capsule");
    fs::create_dir(&dest).unwrap();
    if boxed.real_engine {
        let source = outside.path().join("source");
        fs::create_dir(&source).unwrap();
        for (name, bytes) in files {
            fs::write(source.join(name), bytes).unwrap();
        }
        let added = storage.add_directory_from_path(&source).await;
        assert_eq!(added.unwrap(), root);
    } else {
        assert!(storage.download_directory(&root, &dest).await.is_err());
        assert_eq!(fs::read_dir(&dest).unwrap().count(), 0);
    }
    boxed.answers(&format!("cat_{root}-page.html"), "page");
    storage.download_directory(&root, &dest).await.unwrap();
    assert_eq!(fs::read(dest.join("page.html")).unwrap(), b"page");
    drop(storage);
    boxed.stop().await;
}

/// The computer went off in the middle of a copy. Only a file that has something
/// in it has to be emptied, so a copy to a new place does not show this.
#[tokio::test]
async fn a_copy_that_was_cut_off_begins_anew_in_the_box() {
    let boxed = BoxedHome::start().await;
    let cid = crate::content::file_cid(b"whole", cid::Version::V0, false).to_string();
    if boxed.real_engine {
        let added = boxed.storage().add_bytes(b"whole", "content").await;
        assert_eq!(added.unwrap(), cid);
    }
    boxed.answers(&format!("cat_{cid}"), "whole");
    let out = super::collect(&boxed.home).unwrap();
    let dest = out.path.join("content");
    let left = out.path.join("content.elastos-part");
    fs::write(&left, b"half of something longer").unwrap();
    let request = serde_json::json!({
        "op": "cat_to_path", "cid": cid, "dest": dest.to_str().unwrap(),
    });
    let answer = boxed.bridge.send_raw(&request).await.unwrap();
    assert_eq!(answer["status"], "ok", "{answer}");
    assert_eq!(fs::read(&dest).unwrap(), b"whole");
    assert!(!left.exists());
    drop(out);
    boxed.stop().await;
}

#[tokio::test]
async fn a_developers_file_is_published_through_the_box() {
    let boxed = BoxedHome::start().await;
    let storage = boxed.storage();
    let project = tempfile::tempdir().unwrap();
    let image = project.path().join("rootfs.img");
    fs::write(&image, b"developer bytes").unwrap();
    let cid = crate::content::file_cid(b"developer bytes", cid::Version::V0, false).to_string();
    boxed.answers(
        "add",
        format!("{{\"Name\":\"rootfs.img\",\"Hash\":\"{cid}\"}}\n"),
    );
    assert_eq!(storage.add_path(&image).await.unwrap(), cid);
    assert!(boxed.stored(&cid, "", b"developer bytes").await);
    drop(storage);
    boxed.stop().await;
}

/// After ten quiet minutes the provider lets its engine go and starts it again
/// for the next operation. This drops the engine's record as that pause does.
#[tokio::test]
async fn storage_works_again_after_a_pause() {
    let boxed = BoxedHome::start().await;
    let storage = boxed.storage();
    let cid = crate::content::file_cid(b"kept bytes", cid::Version::V0, false).to_string();
    boxed.answers("add", format!("{{\"Name\":\"kept\",\"Hash\":\"{cid}\"}}\n"));
    assert_eq!(storage.add_bytes(b"kept bytes", "kept").await.unwrap(), cid);
    let first = boxed.engine();
    fs::remove_file(boxed.home.join("ipfs-coord/coords.json")).unwrap();
    assert_eq!(storage.add_bytes(b"kept bytes", "kept").await.unwrap(), cid);
    assert_ne!(boxed.engine(), first, "the engine was not started again");
    assert_ne!(unsafe { libc::kill(first as i32, 0) }, 0, "two engines run");
    drop(storage);
    boxed.stop().await;
}

/// The engine ended and left its record and its lock file, and by now another
/// program has its number: this test. Home starts the engine again.
#[tokio::test]
async fn storage_works_when_another_program_has_the_engines_number() {
    let boxed = BoxedHome::start().await;
    let record = serde_json::json!({"kubo_pid": std::process::id(), "api_port": 1,
        "gateway_port": 1, "started_at": 1, "last_used": u32::MAX, "offline": true});
    private(
        &boxed.home.join("ipfs-coord/coords.json"),
        record.to_string().as_bytes(),
    );
    private(&boxed.home.join("ipfs-repo/repo.lock"), b"");
    let storage = boxed.storage();
    let cid = crate::content::file_cid(b"kept bytes", cid::Version::V0, false).to_string();
    boxed.answers("add", format!("{{\"Name\":\"kept\",\"Hash\":\"{cid}\"}}\n"));
    assert_eq!(storage.add_bytes(b"kept bytes", "kept").await.unwrap(), cid);
    assert_ne!(boxed.engine(), std::process::id());
    drop(storage);
    boxed.stop().await;
}

/// A provider that hangs may leave its stand-in engine running. The engine ends
/// by itself after five minutes, also in the box. This one gets a second.
#[tokio::test]
async fn the_stand_in_engine_ends_by_itself_in_the_box() {
    let boxed = BoxedHome::start().await;
    if boxed.real_engine {
        return boxed.stop().await;
    }
    let storage = boxed.storage();
    let cid = crate::content::file_cid(b"kept bytes", cid::Version::V0, false).to_string();
    boxed.answers("add", format!("{{\"Name\":\"kept\",\"Hash\":\"{cid}\"}}\n"));
    assert_eq!(storage.add_bytes(b"kept bytes", "kept").await.unwrap(), cid);
    let port = boxed.recorded("api_port") as u16;
    boxed.answers("life", "1");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while std::net::TcpStream::connect(("127.0.0.1", port)).is_ok() {
        assert!(std::time::Instant::now() < deadline, "the engine stays");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    drop(storage);
    boxed.stop().await;
}

/// Only one engine can hold the storage of a Home. A second provider, such as
/// that of a command beside Home, works with the one that runs, also when that
/// one has no box. After an update the engine of the release before may still
/// run. It answers before its files are on the disk, so the first provider asks
/// it to stop and starts one of its own. No signal reaches it from the box on
/// Linux, and it need not end for that.
#[tokio::test]
async fn a_provider_works_with_the_engine_that_another_one_started() {
    let boxed = BoxedHome::start().await;
    let cid = crate::content::file_cid(b"kept bytes", cid::Version::V0, false).to_string();
    boxed.answers("add", format!("{{\"Name\":\"kept\",\"Hash\":\"{cid}\"}}\n"));
    let add = async |bridge: &Arc<ProviderBridge>| {
        let storage = IpfsBridge::new(bridge.clone(), boxed.home.clone());
        assert_eq!(storage.add_bytes(b"kept bytes", "kept").await.unwrap(), cid);
    };
    add(&boxed.bridge).await;
    let first = boxed.engine();
    let beside = BoxedHome::start_provider(&boxed.home).await;
    add(&beside).await;
    assert_eq!(boxed.engine(), first, "a second engine was started");
    add(&boxed.bridge).await;
    assert_eq!(
        boxed.engine(),
        first,
        "the engine of the first was replaced"
    );
    beside.shutdown().await.unwrap();
    boxed.bridge.shutdown().await.unwrap();

    let ended = |pid: u32| {
        unsafe { libc::kill(pid as i32, libc::SIGTERM) };
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while unsafe { libc::kill(pid as i32, 0) } == 0 {
            assert!(std::time::Instant::now() < deadline, "the engine stays");
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    };
    ended(first);
    for of_this_release in [true, false] {
        // No box, and Home did not end it.
        let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = free.local_addr().unwrap().port();
        drop(free);
        let mut earlier = Command::new(boxed.home.join("bin/kubo"))
            .args(["daemon", "--enable-gc", "--offline", "--api"])
            .arg(format!("/ip4/127.0.0.1/tcp/{port}"))
            .env("IPFS_PATH", boxed.home.join("ipfs-repo"))
            .spawn()
            .unwrap();
        let answers = || std::net::TcpStream::connect(("127.0.0.1", port)).is_ok();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while !answers() {
            assert!(std::time::Instant::now() < deadline, "no engine");
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let mut record = serde_json::json!({"kubo_pid": earlier.id(), "api_port": port,
            "gateway_port": 1, "started_at": 1, "last_used": u32::MAX, "offline": true});
        if of_this_release {
            record["synced"] = true.into();
        }
        // Where the release before kept its record.
        private(
            &boxed.home.join("ipfs-coords.json"),
            record.to_string().as_bytes(),
        );
        let _ = fs::remove_file(boxed.home.join("ipfs-coord/coords.json"));
        let after = BoxedHome::start_provider(&boxed.home).await;
        add(&after).await;
        let used = boxed.engine();
        let still_answers = answers();
        let still_runs = earlier.try_wait().unwrap().is_none();
        after.shutdown().await.unwrap();
        earlier.kill().unwrap();
        earlier.wait().unwrap();
        if of_this_release {
            assert_eq!(used, earlier.id(), "a second engine was started");
            assert!(still_runs && still_answers, "the engine was stopped");
        } else {
            assert!(!still_answers, "two engines have the storage");
            assert_ne!(used, earlier.id(), "the engine of the release before");
            ended(used);
        }
    }
    boxed.nothing_left_behind();
}

/// The storage helper and the Browser's helper each see in their box that a
/// program they started has ended, before and after they ask how. A running one,
/// and one outside the box, still runs: this test, and one of another user.
#[test]
fn a_helper_in_its_box_sees_that_its_program_has_ended() {
    use elastos_common::process_identity::{has_ended, observe_exit};
    use elastos_common::test_process::TestCommand as _;
    use std::process::Stdio;
    use std::time::{Duration, Instant};

    let name = "a_helper_in_its_box_sees_that_its_program_has_ended";
    let role = "ELASTOS_TEST_BOX_ROLE";
    // The box on Linux does not tell a helper who started it.
    let outside = "ELASTOS_TEST_BOX_OUTSIDE";
    let program = std::env::current_exe().unwrap();
    let as_role = |mut command: Command, value: &str| {
        command.args([name, "--nocapture"]).env(role, value);
        command
    };
    match std::env::var(role).as_deref() {
        // Runs until the helper lets it go.
        Ok("program") => {
            std::io::copy(&mut std::io::stdin(), &mut std::io::sink()).unwrap();
        }
        Ok("helper") => {
            #[cfg(target_os = "linux")]
            assert!(fs::read("/proc/self/stat").is_err(), "this is no box");
            let mut child = as_role(Command::new(&program), "program");
            let child = child.stdin(Stdio::piped()).stdout(Stdio::null());
            let mut child = child.spawn().unwrap();
            let pid = child.id();
            let outside = std::env::var(outside).unwrap().parse().unwrap();
            for running in [pid, std::process::id(), outside, 1] {
                assert!(!has_ended(running), "{running} still runs");
            }
            drop(child.stdin.take());
            let deadline = Instant::now() + Duration::from_secs(10);
            while !matches!(observe_exit(pid), Ok(Some(_))) {
                assert!(Instant::now() < deadline, "the program did not end");
                std::thread::sleep(Duration::from_millis(5));
            }
            assert!(has_ended(pid), "nobody has asked how it ended");
            child.wait().unwrap();
            assert!(has_ended(pid), "its number is free");
        }
        _ => {
            let _available = elastos_provider_fence::test_hooks::keep_confinement_available();
            let folder = tempfile::tempdir().unwrap();
            let home = folder.path().canonicalize().unwrap();
            fs::set_permissions(&home, fs::Permissions::from_mode(0o700)).unwrap();
            // The storage engine that this box lets its helper start.
            fs::create_dir(home.join("bin")).unwrap();
            fs::copy("/bin/ls", home.join("bin/kubo")).unwrap();
            for plan in [
                FencePlan::ipfs(home),
                FencePlan::browser_engine(vec![program.clone()], Vec::new(), Vec::new()),
            ] {
                let mut helper = plan.unwrap().command(&program).unwrap();
                helper.env(outside, std::process::id().to_string());
                let done = as_role(helper, "helper").test_output().unwrap();
                let said = String::from_utf8_lossy(&done.stdout);
                assert!(said.contains("1 passed"), "{said} {done:?}");
            }
        }
    }
}
