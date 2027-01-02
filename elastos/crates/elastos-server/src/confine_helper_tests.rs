//! Real localhost and object binaries, started through the confined path.
//!
//! The rustc probe is not this proof. Run
//! `localhost_and_object_providers_work_inside_their_fences` on Linux as well
//! as macOS. The test lives in the library so it can store a signed auth
//! record. `server_infra` is the binary crate and cannot see that helper.

#[cfg(all(
    not(elastos_unsupported_os_check),
    any(
        target_os = "macos",
        all(
            target_os = "linux",
            any(target_arch = "x86_64", target_arch = "aarch64")
        )
    )
))]
use std::path::{Path, PathBuf};

#[cfg(all(
    not(elastos_unsupported_os_check),
    any(
        target_os = "macos",
        all(
            target_os = "linux",
            any(target_arch = "x86_64", target_arch = "aarch64")
        )
    )
))]
async fn spawn_confined_for_test(
    heavy: &crate::test_support::HeavyTestPermit,
    holds: &[std::sync::Arc<tempfile::TempDir>],
    component: &str,
    authority: &elastos_common::ProviderAuthority,
    binary: &elastos_runtime::provider::CheckedExecutable,
    data: &Path,
    config: elastos_runtime::provider::BridgeProviderConfig,
) -> Result<elastos_runtime::provider::Confined, elastos_runtime::provider::bridge::BridgeError> {
    let confined = crate::test_support::on_provider_runtime(
        elastos_runtime::provider::ProviderBridge::spawn_path_allow(
            component, authority, binary, data, config,
        ),
    )
    .await?;
    if component == "object-provider" {
        crate::library::bind_object_bridge(confined.bridge(), data)?;
    }
    let bridge = confined.bridge().clone();
    heavy.keep_until_released(holds.to_vec());
    heavy.on_release(async move {
        bridge.shutdown().await.expect("confined provider cleanup");
    });
    Ok(confined)
}

/// The binary Cargo would hand an integration test of this package, or the
/// binary `just prepare-providers` built. This function does not run Cargo.
///
/// `localhost-provider` is a workspace member. `CARGO_BIN_EXE_localhost_provider`
/// is set for that package's own integration tests, not for `elastos-server`.
/// When it is unset, localhost is `target/fence-localhost-provider/debug/localhost-provider`.
/// Object is `target/provider-fence-tests/debug/object-provider`. A missing
/// file panics with the prepare instruction.
#[cfg(all(
    not(elastos_unsupported_os_check),
    any(
        target_os = "macos",
        all(
            target_os = "linux",
            any(target_arch = "x86_64", target_arch = "aarch64")
        )
    )
))]
pub(crate) fn provider_binary(name: &str) -> PathBuf {
    let env_key = format!("CARGO_BIN_EXE_{}", name.replace('-', "_"));
    if let Some(value) = std::env::var_os(&env_key) {
        let path = PathBuf::from(value);
        if path.is_file() {
            return path;
        }
        panic!("{env_key} is set but {} is not a file", path.display());
    }
    let repo = std::fs::canonicalize(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../.."))
        .expect("repo root");
    let target_dir = if name == "localhost-provider" {
        repo.join("target/fence-localhost-provider")
    } else {
        repo.join("target/provider-fence-tests")
    };
    let binary = target_dir.join("debug").join(name);
    if !binary.is_file() {
        panic!(
            "{name} is not at {}. Run `just prepare-providers` before these tests. That command builds the helper binaries; the tests do not download crates.",
            binary.display()
        );
    }
    binary
}

/// A name `just prepare-providers` does not build has no binary. The panic
/// names that command. The tests do not run Cargo to fill the gap.
#[cfg(all(
    not(elastos_unsupported_os_check),
    any(
        target_os = "macos",
        all(
            target_os = "linux",
            any(target_arch = "x86_64", target_arch = "aarch64")
        )
    )
))]
#[test]
fn a_missing_helper_binary_names_prepare_providers() {
    let caught = std::panic::catch_unwind(|| provider_binary("not-a-helper"));
    let message = caught.expect_err("a missing helper binary panics");
    let text = message
        .downcast_ref::<String>()
        .map(String::as_str)
        .or_else(|| message.downcast_ref::<&str>().copied())
        .unwrap_or("");
    assert!(
        text.contains("Run `just prepare-providers` before these tests.")
            && text.contains("the tests do not download crates."),
        "{text}"
    );
}

/// Localhost and object do their file job and cannot open the device key.
///
/// macOS also refuses lstat. Linux Landlock does not mediate stat, so the
/// localhost stat of `identity/device.key` is `ok` and must not carry the key
/// bytes. The read stays an error. Removing the fence makes that read succeed.
/// Object init decides by open on Linux and by open plus lstat on macOS. A
/// successful init means that check passed. The parent then checks the key
/// bytes are unchanged.
#[cfg(all(
    not(elastos_unsupported_os_check),
    any(
        target_os = "macos",
        all(
            target_os = "linux",
            any(target_arch = "x86_64", target_arch = "aarch64")
        )
    )
))]
#[tokio::test]
async fn localhost_and_object_providers_work_inside_their_fences() {
    let heavy = crate::test_support::enter_heavy_test().await;
    use base64::Engine;
    use sha2::{Digest, Sha256};
    use std::os::unix::fs::PermissionsExt;

    fn pinned(path: &Path, data_dir: &Path) -> elastos_runtime::provider::CheckedExecutable {
        let digest = hex::encode(Sha256::digest(std::fs::read(path).unwrap()));
        elastos_runtime::provider::CheckedExecutable::pinned(path, &format!("sha256:{digest}"))
            .unwrap()
            .with_home_data_dir(data_dir)
    }

    fn data_root() -> (std::sync::Arc<tempfile::TempDir>, PathBuf) {
        let temp = std::sync::Arc::new(tempfile::tempdir().unwrap());
        let path = std::fs::canonicalize(temp.path()).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
        for name in elastos_common::localhost::FILE_BACKED_ROOTS {
            let root = path.join(name);
            std::fs::create_dir(&root).unwrap();
            std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        (temp, path)
    }

    async fn exchange(
        bridge: &elastos_runtime::provider::ProviderBridge,
        request: serde_json::Value,
    ) -> serde_json::Value {
        bridge
            .send_raw(&request)
            .await
            .unwrap_or_else(|err| panic!("{request}: {err}"))
    }

    let secret = b"localhost-device-key-secret!!";
    let (_local_hold, data) = data_root();
    let identity = data.join("identity");
    std::fs::create_dir(&identity).unwrap();
    let key_path = identity.join("device.key");
    std::fs::write(&key_path, secret).unwrap();
    std::fs::set_permissions(&key_path, std::fs::Permissions::from_mode(0o600)).unwrap();
    let binary = provider_binary("localhost-provider");
    let checked = pinned(&binary, &data);
    let confined = spawn_confined_for_test(
        &heavy,
        std::slice::from_ref(&_local_hold),
        "localhost-provider",
        &helper_authority(),
        &checked,
        &data,
        elastos_runtime::provider::BridgeProviderConfig {
            base_path: data.display().to_string(),
            allowed_paths: vec!["*".to_string()],
            ..Default::default()
        },
    )
    .await
    .unwrap_or_else(|err| panic!("localhost init failed: {err}"));
    let bridge = confined.bridge().clone();
    let wrote = exchange(
        &bridge,
        serde_json::json!({
            "op": "write",
            "path": "AppCapsules/note.txt",
            "content": b"hello-c2".to_vec(),
            "append": false
        }),
    )
    .await;
    assert_eq!(wrote["status"], "ok", "{wrote}");
    assert_eq!(
        std::fs::read(data.join("AppCapsules/note.txt")).unwrap(),
        b"hello-c2"
    );
    let read = exchange(
        &bridge,
        serde_json::json!({"op": "read", "path": "AppCapsules/note.txt", "encoding": "utf8"}),
    )
    .await;
    assert_eq!(read["status"], "ok", "{read}");
    assert_eq!(read["data"]["content"], "hello-c2");
    let deleted = exchange(
        &bridge,
        serde_json::json!({"op": "delete", "path": "AppCapsules/note.txt", "recursive": false}),
    )
    .await;
    assert_eq!(deleted["status"], "ok", "{deleted}");
    assert!(!data.join("AppCapsules/note.txt").exists());
    let made = exchange(
        &bridge,
        serde_json::json!({"op": "mkdir", "path": "AppCapsules/folder", "parents": false}),
    )
    .await;
    assert_eq!(made["status"], "ok", "{made}");
    let removed = exchange(
        &bridge,
        serde_json::json!({"op": "delete", "path": "AppCapsules/folder", "recursive": false}),
    )
    .await;
    assert_eq!(removed["status"], "ok", "{removed}");
    assert!(!data.join("AppCapsules/folder").exists());
    for op in ["stat", "read"] {
        let answer = exchange(
            &bridge,
            serde_json::json!({"op": op, "path": "identity/device.key"}),
        )
        .await;
        let text = answer.to_string();
        assert!(
            !text.contains("localhost-device-key-secret!!"),
            "{op}: {text}"
        );
        if op == "read" || !cfg!(target_os = "linux") {
            assert_eq!(answer["status"], "error", "{op}: {answer}");
        } else {
            // Landlock does not mediate stat. The read above is the fence:
            // if the fence is removed, open succeeds and this test fails.
            assert_eq!(
                answer["status"], "ok",
                "Linux stat of identity/device.key is not mediated by Landlock: {answer}"
            );
        }
    }
    assert_eq!(std::fs::read(&key_path).unwrap(), secret);
    // Made while the helper runs, as the wallet and the sign-in records are.
    for private in [
        "ElastOS/SystemServices/Wallet/wallet-key.hex",
        "ElastOS/System/Auth/recovery-archive.key",
        "ElastOS/made-later/note.txt",
    ] {
        let file = data.join(private);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, secret).unwrap();
        for request in [
            serde_json::json!({"op": "read", "path": private}),
            serde_json::json!({"op": "list", "path": Path::new(private).parent().unwrap()}),
            serde_json::json!({"op": "write", "path": private, "content": b"x".to_vec(), "append": false}),
            serde_json::json!({"op": "delete", "path": private, "recursive": false}),
        ] {
            let answer = exchange(&bridge, request.clone()).await;
            assert_eq!(answer["status"], "error", "{request}: {answer}");
        }
        assert_eq!(std::fs::read(&file).unwrap(), secret, "{private}");
    }
    let note = "ElastOS/Documents/note.txt";
    let write = serde_json::json!({"op": "write", "path": note, "content": b"kept".to_vec(), "append": false});
    assert_eq!(exchange(&bridge, write).await["status"], "ok");
    assert_eq!(std::fs::read(data.join(note)).unwrap(), b"kept");
    std::fs::write(
        data.join("config.toml"),
        format!("{} = true\n", crate::library::PROTECT_HOST_CONFIG_KEY),
    )
    .unwrap();
    std::fs::write(data.join("components.json"), b"{}\n").unwrap();
    for path in ["config.toml", "components.json"] {
        let answer = exchange(&bridge, serde_json::json!({"op": "read", "path": path})).await;
        assert_eq!(answer["status"], "error", "{path}: {answer}");
        assert!(data.join(path).is_file(), "{path}");
    }
    bridge.shutdown().await.unwrap();

    let (_object_hold, object_data) = data_root();
    let principal = "person:local:ada";
    let record = crate::auth::store_test_human_principal(&object_data, principal);
    let (_, did) = elastos_identity::load_or_create_did(&object_data).unwrap();
    let runtime_did_file = object_data.join("ElastOS/System/Auth/runtime-did");
    assert!(
        !runtime_did_file.exists(),
        "the object helper has no runtime-did file"
    );
    let object_key = object_data.join("identity").join("device.key");
    let object_secret = std::fs::read(&object_key).unwrap();
    let object_secret_hex = hex::encode(&object_secret);
    let object_bin = provider_binary("object-provider");
    let object_checked = pinned(&object_bin, &object_data);
    let object = spawn_confined_for_test(
        &heavy,
        std::slice::from_ref(&_object_hold),
        "object-provider",
        &helper_authority(),
        &object_checked,
        &object_data,
        elastos_runtime::provider::BridgeProviderConfig {
            base_path: object_data.display().to_string(),
            extra: crate::library::object_helper_init_extra(&object_data, &did).unwrap(),
            ..Default::default()
        },
    )
    .await
    .unwrap_or_else(|err| panic!("object init failed: {err}"));
    let object_bridge = object.bridge().clone();
    let uri = format!("{}/note.txt", record.localhost_root);
    let payload = base64::engine::general_purpose::STANDARD.encode(b"hello-object");
    let object_wrote = exchange(
        &object_bridge,
        serde_json::json!({
            "op": "write",
            "principal_id": principal,
            "uri": uri,
            "data": payload
        }),
    )
    .await;
    assert_eq!(object_wrote["status"], "ok", "{object_wrote}");
    let object_read = exchange(
        &object_bridge,
        serde_json::json!({"op": "read", "principal_id": principal, "uri": uri}),
    )
    .await;
    assert_eq!(object_read["status"], "ok", "{object_read}");
    assert_eq!(object_read["data"]["data"], payload);
    let folder = exchange(
        &object_bridge,
        serde_json::json!({
            "op": "mkdir",
            "principal_id": principal,
            "parent_uri": record.localhost_root,
            "name": "folder"
        }),
    )
    .await;
    assert_eq!(folder["status"], "ok", "{folder}");
    let folder_uri = format!("{}/folder", record.localhost_root);
    for target in [uri.as_str(), folder_uri.as_str()] {
        let trashed = exchange(
            &object_bridge,
            serde_json::json!({"op": "trash", "principal_id": principal, "uri": target}),
        )
        .await;
        assert_eq!(trashed["status"], "ok", "{target}: {trashed}");
        let trash_uri = trashed["data"]["object"]["uri"]
            .as_str()
            .unwrap_or_else(|| panic!("trash uri missing: {trashed}"));
        let gone = exchange(
            &object_bridge,
            serde_json::json!({
                "op": "delete_permanently",
                "principal_id": principal,
                "uri": trash_uri
            }),
        )
        .await;
        assert_eq!(gone["status"], "ok", "{target}: {gone}");
        let text = format!("{trashed}{gone}");
        assert!(!text.contains(&object_secret_hex), "{text}");
    }
    assert_eq!(std::fs::read(&object_key).unwrap(), object_secret);
    assert!(
        !runtime_did_file.exists(),
        "the confined helper must not create a runtime-did file"
    );
    object_bridge.shutdown().await.unwrap();
    recovery_kit_touch(&heavy, &object_bin).await;
}

/// A link leads neither helper out of the place that a request names: not into
/// Home's own files and not into another person's. The link itself can go, and
/// what it leads to stays. Both real programs run inside their fences.
#[cfg(all(
    not(elastos_unsupported_os_check),
    any(
        target_os = "macos",
        all(
            target_os = "linux",
            any(target_arch = "x86_64", target_arch = "aarch64")
        )
    )
))]
#[tokio::test]
async fn a_link_leads_no_helper_out_of_the_place_a_request_names() {
    use base64::Engine as _;
    use std::os::unix::fs::symlink;
    let heavy = crate::test_support::enter_heavy_test().await;

    let (hold, data) = helper_data_root();
    std::fs::create_dir_all(data.join("ElastOS/System")).unwrap();
    std::fs::write(data.join("ElastOS/System/state.json"), b"home state").unwrap();
    std::fs::create_dir_all(data.join("Public/pages")).unwrap();
    std::fs::write(data.join("Public/pages/mine.txt"), b"mine").unwrap();
    symlink("../ElastOS/System", data.join("Public/way")).unwrap();
    symlink(
        "../ElastOS/System/state.json",
        data.join("Local/state.json"),
    )
    .unwrap();
    symlink("pages", data.join("Public/short")).unwrap();
    let confined = spawn_confined_for_test(
        &heavy,
        std::slice::from_ref(&hold),
        "localhost-provider",
        &helper_authority(),
        &pinned_helper(&provider_binary("localhost-provider"), &data),
        &data,
        elastos_runtime::provider::BridgeProviderConfig {
            base_path: data.display().to_string(),
            allowed_paths: elastos_common::localhost::file_backed_prefixes(),
            ..Default::default()
        },
    )
    .await
    .unwrap_or_else(|err| panic!("localhost init failed: {err}"));
    let bridge = confined.bridge().clone();
    for path in [
        "localhost://Public/way/state.json",
        "localhost://Local/state.json",
    ] {
        for request in [
            serde_json::json!({"op": "read", "path": path}),
            serde_json::json!({"op": "stat", "path": path}),
            serde_json::json!({"op": "write", "path": path, "content": [1], "append": false}),
        ] {
            let answer = exchange_ok(&bridge, request.clone()).await;
            assert_eq!(answer["status"], "error", "{request}: {answer}");
        }
    }
    for request in [
        serde_json::json!({"op": "read", "path": "localhost://Public/short/mine.txt"}),
        serde_json::json!({"op": "list", "path": "localhost://Public"}),
        serde_json::json!({"op": "mkdir", "path": "localhost://Public/new/inner", "parents": true}),
        serde_json::json!({"op": "write", "path": "localhost://Public/new/a", "content": [1], "append": false}),
        serde_json::json!({"op": "delete", "path": "localhost://Public/new", "recursive": true}),
        serde_json::json!({"op": "delete", "path": "localhost://Public/way", "recursive": true}),
    ] {
        let answer = exchange_ok(&bridge, request.clone()).await;
        assert_eq!(answer["status"], "ok", "{request}: {answer}");
    }
    assert!(!data.join("Public/new").exists());
    assert!(std::fs::symlink_metadata(data.join("Public/way")).is_err());
    assert_eq!(
        std::fs::read(data.join("ElastOS/System/state.json")).unwrap(),
        b"home state"
    );
    bridge.shutdown().await.unwrap();

    let (hold, data) = helper_data_root();
    let principal = "person:local:ada";
    let root_uri = crate::auth::store_test_human_principal(&data, principal).localhost_root;
    let (_, did) = elastos_identity::load_or_create_did(&data).unwrap();
    let mine = elastos_common::localhost::rooted_localhost_fs_path(&data, &root_uri).unwrap();
    let theirs = data.join("Users/other/Documents");
    std::fs::create_dir_all(mine.join(".Trash")).unwrap();
    std::fs::create_dir_all(mine.join("Documents")).unwrap();
    std::fs::create_dir_all(theirs.join("album")).unwrap();
    std::fs::write(theirs.join("note.txt"), b"theirs").unwrap();
    std::fs::write(theirs.join("album/one"), b"theirs").unwrap();
    symlink(&theirs, mine.join(".Trash/way")).unwrap();
    symlink(&theirs, mine.join("Documents/way")).unwrap();
    symlink(theirs.join("note.txt"), mine.join("Documents/end")).unwrap();
    let object = spawn_object(
        &heavy,
        &hold,
        &provider_binary("object-provider"),
        &data,
        &did,
    )
    .await;
    let bridge = object.bridge().clone();
    let mut archive = tar::Builder::new(Vec::new());
    for name in ["way/note.txt", "way/album"] {
        let mut header = tar::Header::new_gnu();
        header.set_size(3);
        header.set_mode(0o644);
        header.set_cksum();
        archive.append_data(&mut header, name, &b"new"[..]).unwrap();
    }
    let archive = base64::engine::general_purpose::STANDARD.encode(archive.into_inner().unwrap());
    let ask = |mut request: serde_json::Value| {
        request["principal_id"] = serde_json::json!(principal);
        // As Home asks: the Runtime finishes what the helper may not do.
        let home = crate::library::installed_object_provider(bridge.clone(), &data);
        async move { home.send_raw(&request).await.unwrap() }
    };
    let untouched = || {
        assert_eq!(std::fs::read(theirs.join("note.txt")).unwrap(), b"theirs");
        assert_eq!(std::fs::read(theirs.join("album/one")).unwrap(), b"theirs");
        assert_eq!(std::fs::read_dir(&theirs).unwrap().count(), 2);
    };
    let saved = ask(serde_json::json!({
        "op": "write", "uri": format!("{root_uri}/Documents/a.tar"), "data": archive,
    }))
    .await;
    assert_eq!(saved["status"], "ok", "{saved}");
    for request in [
        serde_json::json!({"op": "delete_permanently", "uri": format!("{root_uri}/.Trash/way/note.txt")}),
        serde_json::json!({"op": "delete_permanently", "uri": format!("{root_uri}/.Trash/way/album")}),
        serde_json::json!({"op": "mkdir", "parent_uri": format!("{root_uri}/Documents/way"), "name": "new"}),
        serde_json::json!({"op": "list", "uri": format!("{root_uri}/Documents/way")}),
        serde_json::json!({"op": "stat", "uri": format!("{root_uri}/Documents/way/note.txt")}),
        serde_json::json!({"op": "read", "uri": format!("{root_uri}/Documents/end")}),
        serde_json::json!({
            "op": "copy", "uri": format!("{root_uri}/Documents/end"),
            "target_parent_uri": format!("{root_uri}/Pictures"),
        }),
        serde_json::json!({"op": "trash", "uri": format!("{root_uri}/Documents/way/album")}),
        serde_json::json!({
            "op": "archive_extract_entries",
            "uri": format!("{root_uri}/Documents/a.tar"),
            "destination_uri": format!("{root_uri}/Documents"),
            "entries": ["way/note.txt", "way/album"],
            "conflict_policy": "replace",
        }),
    ] {
        let answer = ask(request.clone()).await;
        assert_eq!(answer["status"], "error", "{request}: {answer}");
        untouched();
    }
    // A link is shown as a link, and tells nothing about where it leads.
    for name in ["way", "end"] {
        let uri = format!("{root_uri}/Documents/{name}");
        for op in ["stat", "status"] {
            let answer = ask(serde_json::json!({"op": op, "uri": uri})).await;
            assert_eq!(answer["status"], "ok", "{answer}");
            let text = answer.to_string();
            assert!(text.contains(r#""kind":"link""#), "{text}");
            assert!(
                text.contains(r#""size":0"#) && !text.contains("other"),
                "{text}"
            );
        }
    }
    let listed =
        ask(serde_json::json!({"op": "list", "uri": format!("{root_uri}/Documents")})).await;
    assert_eq!(listed["status"], "ok", "{listed}");
    let objects = listed["data"]["objects"].as_array().unwrap();
    let shown = |name: &str| {
        let found = objects.iter().find(|object| object["name"] == name);
        found.unwrap_or_else(|| panic!("{name}: {listed}"))["kind"].clone()
    };
    assert_eq!(objects.len(), 3, "{listed}");
    assert_eq!(
        [shown("a.tar"), shown("way"), shown("end")],
        ["file", "link", "link"]
    );
    let emptied = ask(serde_json::json!({"op": "empty_trash"})).await;
    assert_eq!(emptied["status"], "ok", "{emptied}");
    assert_eq!(emptied["data"]["deleted_count"], 1, "{emptied}");
    assert!(std::fs::symlink_metadata(mine.join(".Trash/way")).is_err());
    untouched();

    // A folder takes its links along as they are, to Trash and back. A copy
    // leaves them out and says how many.
    let album = mine.join("Documents/album");
    std::fs::create_dir_all(album.join("inner")).unwrap();
    symlink("../a.tar", album.join("near")).unwrap();
    symlink(&theirs, album.join("inner/far")).unwrap();
    symlink("nowhere", album.join("inner/lost")).unwrap();
    let photo = format!("{root_uri}/Documents/album/photo.txt");
    let wrote = ask(serde_json::json!({"op": "write", "uri": photo, "data": "cGhvdG8="})).await;
    assert_eq!(wrote["status"], "ok", "{wrote}");
    let album_uri = format!("{root_uri}/Documents/album");
    let copied = ask(serde_json::json!({
        "op": "copy", "uri": album_uri, "target_parent_uri": format!("{root_uri}/Pictures"),
    }))
    .await;
    assert_eq!(copied["status"], "ok", "{copied}");
    assert_eq!(copied["data"]["links_left_out"], 3, "{copied}");
    let copy = mine.join("Pictures/album");
    assert!(copy.join("photo.txt").is_file() && copy.join("inner").is_dir());
    assert_eq!(std::fs::read_dir(copy.join("inner")).unwrap().count(), 0);
    let as_they_were = |album: &Path| {
        let says = |link: &str| std::fs::read_link(album.join(link)).unwrap();
        assert_eq!(says("near"), Path::new("../a.tar"));
        assert_eq!(says("inner/far"), theirs);
        assert_eq!(says("inner/lost"), Path::new("nowhere"));
    };
    let trashed = ask(serde_json::json!({"op": "trash", "uri": album_uri})).await;
    assert_eq!(trashed["status"], "ok", "{trashed}");
    assert!(!trashed.to_string().contains("_left"), "{trashed}");
    assert!(std::fs::symlink_metadata(&album).is_err(), "{trashed}");
    as_they_were(&mine.join(".Trash/album"));
    let in_trash = trashed["data"]["object"]["uri"].as_str().unwrap();
    let restored = ask(serde_json::json!({"op": "restore", "uri": in_trash})).await;
    assert_eq!(restored["status"], "ok", "{restored}");
    as_they_were(&album);
    let renamed = ask(serde_json::json!({"op": "rename", "uri": album_uri, "name": "tour"})).await;
    assert_eq!(renamed["status"], "ok", "{renamed}");
    as_they_were(&mine.join("Documents/tour"));

    // Home stops after the helper has answered and before the links are placed.
    // They stay in the old folder, and the restore brings all together again.
    let tour = format!("{root_uri}/Documents/tour");
    let request = serde_json::json!({"op": "trash", "uri": tour, "principal_id": principal});
    let trashed = exchange_ok(&bridge, request.clone()).await;
    assert_eq!(trashed["status"], "ok", "{trashed}");
    as_they_were(&mine.join("Documents/tour"));
    assert!(!mine.join("Documents/tour/photo.txt").exists());
    let in_trash = trashed["data"]["object"]["uri"].as_str().unwrap();
    let restored = ask(serde_json::json!({"op": "restore", "uri": in_trash})).await;
    assert_eq!(restored["status"], "ok", "{restored}");
    assert_eq!(restored["data"]["object"]["uri"], tour, "{restored}");
    as_they_were(&mine.join("Documents/tour"));
    assert!(mine.join("Documents/tour/photo.txt").is_file());
    assert_eq!(std::fs::read_dir(mine.join(".Trash")).unwrap().count(), 0);
    // Only what the stop left is joined: another link or a file at the old place,
    // links with the same names after a finished move, and a folder of links
    // that meets another folder, each make the restore take another name.
    let make = |place: &str, links: &[&str]| {
        for link in links {
            let link = mine.join(place).join(link);
            std::fs::create_dir_all(link.parent().unwrap()).unwrap();
            symlink("elsewhere", link).unwrap();
        }
    };
    let restore_of = |uri: &str| ask(serde_json::json!({"op": "restore", "uri": uri}));
    for (case, stop, has_file, at_the_old_place) in [
        ("another link", true, true, Some("more")),
        ("a file", true, true, None),
        ("the same links later", false, true, Some("way")),
        ("only links", false, false, None),
    ] {
        make("Documents/case", &["way", "inner/way"]);
        if has_file {
            let wrote = ask(serde_json::json!({
                "op": "write", "uri": format!("{root_uri}/Documents/case/photo.txt"), "data": "eA==",
            }));
            assert_eq!(wrote.await["status"], "ok");
        }
        let request = serde_json::json!({
            "op": "trash", "uri": format!("{root_uri}/Documents/case"), "principal_id": principal,
        });
        let trashed = match stop {
            true => exchange_ok(&bridge, request).await,
            false => ask(request).await,
        };
        assert_eq!(trashed["status"], "ok", "{case}: {trashed}");
        let old = mine.join("Documents/case");
        match at_the_old_place {
            Some(link) => make("Documents/case", &[link]),
            None => {
                std::fs::create_dir_all(&old).unwrap();
                std::fs::write(old.join("other.txt"), b"another").unwrap();
            }
        }
        let in_trash = trashed["data"]["object"]["uri"].as_str().unwrap();
        let restored = restore_of(in_trash).await;
        let place = restored["data"]["object"]["uri"].as_str().unwrap();
        let another = format!("{root_uri}/Documents/case (");
        assert!(place.starts_with(&another), "{case}: {restored}");
        assert!(!old.join("photo.txt").exists(), "{case}");
        let restored = mine.join(place.strip_prefix(&format!("{root_uri}/")).unwrap());
        assert_eq!(restored.join("photo.txt").is_file(), has_file, "{case}");
        std::fs::remove_dir_all(&old).unwrap();
        std::fs::remove_dir_all(restored).unwrap();
    }
    // A restore under another name that Home did not finish ends there too.
    make("Documents/case", &["way"]);
    let photo = format!("{root_uri}/Documents/case/photo.txt");
    let wrote = ask(serde_json::json!({"op": "write", "uri": photo, "data": "eA=="})).await;
    assert_eq!(wrote["status"], "ok", "{wrote}");
    let case = format!("{root_uri}/Documents/case");
    let trashed = ask(serde_json::json!({"op": "trash", "uri": case})).await;
    let in_trash = trashed["data"]["object"]["uri"].as_str().unwrap();
    std::fs::create_dir(mine.join("Documents/case")).unwrap();
    std::fs::write(mine.join("Documents/case/other.txt"), b"another").unwrap();
    let restore = serde_json::json!({"op": "restore", "uri": in_trash, "principal_id": principal});
    let first = exchange_ok(&bridge, restore.clone()).await;
    let second = ask(restore).await;
    let place = first["data"]["object"]["uri"].as_str().unwrap();
    assert_eq!(second["data"]["object"]["uri"], place, "{second}");
    let place = mine.join(place.strip_prefix(&format!("{root_uri}/")).unwrap());
    assert!(place.join("photo.txt").is_file());
    assert_eq!(
        std::fs::read_link(place.join("way")).unwrap(),
        Path::new("elsewhere")
    );
    assert_eq!(std::fs::read_dir(mine.join(".Trash")).unwrap().count(), 0);
    std::fs::remove_dir_all(place).unwrap();
    std::fs::remove_dir_all(mine.join("Documents/case")).unwrap();
    // The same stop during the restore itself: a second restore ends it.
    let trashed = ask(serde_json::json!({"op": "trash", "uri": tour})).await;
    let in_trash = trashed["data"]["object"]["uri"].as_str().unwrap();
    let restore = serde_json::json!({"op": "restore", "uri": in_trash, "principal_id": principal});
    assert_eq!(exchange_ok(&bridge, restore.clone()).await["status"], "ok");
    as_they_were(&mine.join(".Trash/tour"));
    let restored = ask(restore).await;
    assert_eq!(restored["status"], "ok", "{restored}");
    as_they_were(&mine.join("Documents/tour"));
    assert!(mine.join("Documents/tour/photo.txt").is_file());
    assert_eq!(std::fs::read_dir(mine.join(".Trash")).unwrap().count(), 0);

    // One link alone goes to Trash and away; what it leads to stays.
    let far = format!("{root_uri}/Documents/tour/inner/far");
    let trashed = ask(serde_json::json!({"op": "trash", "uri": far})).await;
    assert_eq!(trashed["data"]["object"]["kind"], "link", "{trashed}");
    let in_trash = trashed["data"]["object"]["uri"].as_str().unwrap();
    let gone = ask(serde_json::json!({"op": "delete_permanently", "uri": in_trash})).await;
    assert_eq!(gone["status"], "ok", "{gone}");
    assert_eq!(std::fs::read_dir(mine.join(".Trash")).unwrap().count(), 0);
    untouched();

    // The Trash folder itself may not be a link either.
    std::fs::remove_dir(mine.join(".Trash")).unwrap();
    symlink(&theirs, mine.join(".Trash")).unwrap();
    let emptied = ask(serde_json::json!({"op": "empty_trash"})).await;
    assert_eq!(emptied["status"], "error", "{emptied}");
    untouched();
    bridge.shutdown().await.unwrap();
}

/// The helper gives a file its new name while Home itself saves an upload under
/// that name. Each time one of them is told, and both photos are there.
#[cfg(all(
    not(elastos_unsupported_os_check),
    any(
        target_os = "macos",
        all(
            target_os = "linux",
            any(target_arch = "x86_64", target_arch = "aarch64")
        )
    )
))]
#[tokio::test]
async fn a_rename_and_an_upload_under_one_name_keep_both_files() {
    let heavy = crate::test_support::enter_heavy_test().await;
    let (hold, data) = helper_data_root();
    let principal = "person:local:ada";
    let root_uri = crate::auth::store_test_human_principal(&data, principal).localhost_root;
    let (_, did) = elastos_identity::load_or_create_did(&data).unwrap();
    let helper = provider_binary("object-provider");
    let object = spawn_object(&heavy, &hold, &helper, &data, &did).await;
    let bridge = object.bridge().clone();
    let home = crate::library::installed_object_provider(bridge.clone(), &data);
    let upload = |uri: String, bytes: Vec<u8>| {
        let data = data.clone();
        tokio::task::spawn_blocking(move || {
            crate::library::handle_library_upload_bytes(&data, principal, &uri, None, None, &bytes)
        })
    };
    // Large enough that saving takes a moment.
    let photo = |first: &[u8]| [first, &vec![7; 256 * 1024]].concat();
    for round in 0..40 {
        let place = |name: &str| format!("{root_uri}/Documents/{round}/{name}");
        upload(place("old.jpg"), photo(b"old"))
            .await
            .unwrap()
            .unwrap();
        let rename = serde_json::json!({
            "op": "rename", "principal_id": principal, "uri": place("old.jpg"), "name": "new.jpg",
        });
        let (renamed, uploaded) = tokio::join!(
            home.send_raw(&rename),
            upload(place("new.jpg"), photo(b"new")),
        );
        let (renamed, uploaded) = (renamed.unwrap(), uploaded.unwrap());
        let folder = place("");
        let folder = elastos_common::localhost::rooted_localhost_fs_path(&data, &folder).unwrap();
        let holds = |name: &str| std::fs::read(folder.join(name)).ok();
        if renamed["status"] == "ok" {
            assert!(
                uploaded.is_err(),
                "round {round}: both were told that they saved"
            );
            assert_eq!(holds("new.jpg"), Some(photo(b"old")), "round {round}");
            assert_eq!(holds("old.jpg"), None, "round {round}");
        } else {
            assert_eq!(renamed["code"], "name_taken", "round {round}: {renamed}");
            uploaded.unwrap();
            assert_eq!(holds("new.jpg"), Some(photo(b"new")), "round {round}");
            assert_eq!(holds("old.jpg"), Some(photo(b"old")), "round {round}");
        }
    }
    bridge.shutdown().await.unwrap();
}

/// An old data directory has no helper capsule.json. The helpers still start
/// from the manifest in the binary, and a file that was already there stays
/// readable with the same mode and owner.
#[cfg(all(
    not(elastos_unsupported_os_check),
    any(
        target_os = "macos",
        all(
            target_os = "linux",
            any(target_arch = "x86_64", target_arch = "aarch64")
        )
    )
))]
#[tokio::test]
async fn an_updated_home_reads_existing_files_through_the_fence() {
    let heavy = crate::test_support::enter_heavy_test().await;
    use sha2::{Digest, Sha256};
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    fn authority(raw: &str) -> elastos_common::ProviderAuthority {
        let manifest: elastos_common::CapsuleManifest = serde_json::from_str(raw).unwrap();
        manifest.authority.unwrap()
    }

    fn pinned(path: &Path, data_dir: &Path) -> elastos_runtime::provider::CheckedExecutable {
        let digest = hex::encode(Sha256::digest(std::fs::read(path).unwrap()));
        elastos_runtime::provider::CheckedExecutable::pinned(path, &format!("sha256:{digest}"))
            .unwrap()
            .with_home_data_dir(data_dir)
    }

    fn old_home(parent: &Path) -> PathBuf {
        let data = parent.join("data");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::set_permissions(&data, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::create_dir_all(data.join("ElastOS/Documents")).unwrap();
        let file = data.join("ElastOS/Documents/kept.txt");
        std::fs::write(&file, b"kept-from-the-old-home").unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o640)).unwrap();
        assert!(!data.join("UsersAI").exists());
        assert!(!data
            .join("capsules/localhost-provider/capsule.json")
            .exists());
        elastos_common::localhost::ensure_file_backed_roots(&data).unwrap();
        let chain = data.join("chain-provider");
        // The old helper created this directory with create_dir_all and did
        // not force 0700. The start tightens the opened handle.
        std::fs::create_dir_all(&chain).unwrap();
        let chain_file = chain.join("kept.txt");
        std::fs::write(&chain_file, b"kept-from-the-old-home").unwrap();
        std::fs::set_permissions(&chain_file, std::fs::Permissions::from_mode(0o640)).unwrap();
        std::fs::canonicalize(&data).unwrap_or(data)
    }

    async fn exchange(
        bridge: &elastos_runtime::provider::ProviderBridge,
        request: serde_json::Value,
    ) -> serde_json::Value {
        bridge
            .send_raw(&request)
            .await
            .unwrap_or_else(|err| panic!("{request}: {err}"))
    }

    async fn read_localhost(
        heavy: &crate::test_support::HeavyTestPermit,
        holds: &[std::sync::Arc<tempfile::TempDir>],
        data: &Path,
    ) {
        let file = data.join("ElastOS/Documents/kept.txt");
        let before = std::fs::symlink_metadata(&file).unwrap();
        let binary = provider_binary("localhost-provider");
        let confined = spawn_confined_for_test(
            heavy,
            holds,
            "localhost-provider",
            &authority(include_str!(
                "../../../capsules/localhost-provider/capsule.json"
            )),
            &pinned(&binary, data),
            data,
            elastos_runtime::provider::BridgeProviderConfig {
                base_path: data.display().to_string(),
                allowed_paths: vec!["*".to_string()],
                ..Default::default()
            },
        )
        .await
        .unwrap_or_else(|err| panic!("localhost at {}: {err}", data.display()));
        let bridge = confined.bridge().clone();
        let read = exchange(
            &bridge,
            serde_json::json!({
                "op": "read",
                "path": "ElastOS/Documents/kept.txt",
                "encoding": "utf8"
            }),
        )
        .await;
        assert_eq!(read["status"], "ok", "{read}");
        assert_eq!(read["data"]["content"], "kept-from-the-old-home");
        let after = std::fs::symlink_metadata(&file).unwrap();
        assert_eq!(after.mode() & 0o777, 0o640);
        assert_eq!(after.uid(), before.uid());
        assert_eq!(std::fs::read(&file).unwrap(), b"kept-from-the-old-home");
        bridge.shutdown().await.unwrap();
    }

    let held = std::sync::Arc::new(tempfile::tempdir().unwrap());
    let data = old_home(held.path());
    read_localhost(&heavy, std::slice::from_ref(&held), &data).await;

    let principal = "person:local:ada";
    let record = crate::auth::store_test_human_principal(&data, principal);
    let relative = record.localhost_root.trim_start_matches("localhost://");
    let object_file = data.join(relative).join("kept.txt");
    std::fs::create_dir_all(object_file.parent().unwrap()).unwrap();
    std::fs::write(&object_file, b"kept-from-the-old-home").unwrap();
    std::fs::set_permissions(&object_file, std::fs::Permissions::from_mode(0o640)).unwrap();
    let object_before = std::fs::symlink_metadata(&object_file).unwrap();
    let (_, did) = elastos_identity::load_or_create_did(&data).unwrap();
    let object_bin = provider_binary("object-provider");
    let object = spawn_confined_for_test(
        &heavy,
        std::slice::from_ref(&held),
        "object-provider",
        &authority(include_str!(
            "../../../../capsules/object-provider/capsule.json"
        )),
        &pinned(&object_bin, &data),
        &data,
        elastos_runtime::provider::BridgeProviderConfig {
            base_path: data.display().to_string(),
            extra: crate::library::object_helper_init_extra(&data, &did).unwrap(),
            ..Default::default()
        },
    )
    .await
    .unwrap_or_else(|err| panic!("object init failed: {err}"));
    let object_bridge = object.bridge().clone();
    let object_read = exchange(
        &object_bridge,
        serde_json::json!({
            "op": "read",
            "principal_id": principal,
            "uri": format!("{}/kept.txt", record.localhost_root)
        }),
    )
    .await;
    assert_eq!(object_read["status"], "ok", "{object_read}");
    let object_after = std::fs::symlink_metadata(&object_file).unwrap();
    assert_eq!(object_after.mode() & 0o777, 0o640);
    assert_eq!(object_after.uid(), object_before.uid());
    object_bridge.shutdown().await.unwrap();

    let chain_file = data.join("chain-provider/kept.txt");
    let chain_before = std::fs::symlink_metadata(&chain_file).unwrap();
    let chain_bin = provider_binary("chain-provider");
    let chain = spawn_confined_for_test(
        &heavy,
        std::slice::from_ref(&held),
        "chain-provider",
        &authority(include_str!(
            "../../../../capsules/chain-provider/capsule.json"
        )),
        &pinned(&chain_bin, &data),
        &data,
        elastos_runtime::provider::BridgeProviderConfig {
            base_path: data.display().to_string(),
            ..Default::default()
        },
    )
    .await
    .unwrap_or_else(|err| panic!("chain init failed: {err}"));
    let chain_bridge = chain.bridge().clone();
    let networks = exchange(&chain_bridge, serde_json::json!({"op": "networks"})).await;
    let networks_text = networks.to_string();
    assert!(
        networks_text.contains("ok")
            || networks.get("status").and_then(|v| v.as_str()) == Some("ok"),
        "{networks}"
    );
    let chain_after = std::fs::symlink_metadata(&chain_file).unwrap();
    assert_eq!(chain_after.mode() & 0o777, 0o640);
    assert_eq!(chain_after.uid(), chain_before.uid());
    assert_eq!(
        std::fs::read(&chain_file).unwrap(),
        b"kept-from-the-old-home"
    );
    chain_bridge.shutdown().await.unwrap();

    let link_hold = std::sync::Arc::new(tempfile::tempdir().unwrap());
    let link = std::fs::canonicalize(link_hold.path())
        .unwrap()
        .join("home");
    std::os::unix::fs::symlink(&data, &link).unwrap();
    read_localhost(&heavy, &[held.clone(), link_hold.clone()], &link).await;

    let tmp = std::sync::Arc::new(tempfile::tempdir_in("/tmp").unwrap());
    let tmp_data = old_home(tmp.path());
    let canonical = std::fs::canonicalize(&tmp_data).unwrap();
    assert!(
        canonical.starts_with("/tmp") || canonical.starts_with("/private/tmp"),
        "{}",
        canonical.display()
    );
    read_localhost(&heavy, std::slice::from_ref(&tmp), &tmp_data).await;

    let root_dev = std::fs::metadata("/").unwrap().dev();
    let mut other = None;
    for mount in ["/Volumes", "/mnt", "/media"] {
        let Ok(entries) = std::fs::read_dir(mount) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(meta) = std::fs::metadata(&path) else {
                continue;
            };
            if !meta.is_dir() || meta.dev() == root_dev {
                continue;
            }
            let Ok(dir) = tempfile::tempdir_in(&path) else {
                continue;
            };
            let probe = dir.path().join("mode-probe");
            if std::fs::write(&probe, b"mode").is_err() {
                continue;
            }
            if std::fs::set_permissions(&probe, std::fs::Permissions::from_mode(0o640)).is_err() {
                continue;
            }
            let Ok(probed) = std::fs::symlink_metadata(&probe) else {
                continue;
            };
            if probed.mode() & 0o777 != 0o640 {
                continue;
            }
            eprintln!("other-volume-read {}", path.display());
            other = Some(dir);
            break;
        }
        if other.is_some() {
            break;
        }
    }
    if let Some(dir) = other {
        let dir = std::sync::Arc::new(dir);
        let data = old_home(dir.path());
        assert_ne!(std::fs::metadata(&data).unwrap().dev(), root_dev);
        read_localhost(&heavy, std::slice::from_ref(&dir), &data).await;
        eprintln!("other-volume-read used {}", data.display());
    } else {
        eprintln!("other-volume-read none");
    }
    recovery_kit_touch(&heavy, &provider_binary("object-provider")).await;
}

/// Source and installed Homes both run `setup_server_infrastructure_impl`.
/// That function creates every file-backed root before the first helper spawn.
/// Chain's own directory is created inside `spawn_path_allow` before start.
/// Audit-checkpoint state is ready before the object helper starts.
/// Every Library object is under a principal root, `Users/<id>` or
/// `UsersAI/<id>`, so capsule storage roots are too. The object fence covers
/// both parents, and Home starts the object helper once.
#[test]
fn file_backed_roots_exist_before_the_first_helper_spawn() {
    let server = include_str!("server_infra.rs");
    let setup = server
        .find("async fn setup_server_infrastructure_impl(")
        .expect("setup");
    let body = &server[setup..];
    let end = body.find("\n}\n").expect("end of setup");
    let body = &body[..end];
    let roots = body
        .find("ensure_file_backed_roots(&data_dir)")
        .expect("roots");
    let auth = body
        .find("verify_auth_audit_after_prepare(&data_dir)")
        .expect("auth checkpoint");
    let local = body.find("lc_check(").expect("localhost");
    let object = body[local..]
        .find("spawn_allow_listed_provider(\n                            \"object-provider\"")
        .map(|index| local + index)
        .expect("object");
    let chain = body[object..]
        .find("spawn_allow_listed_provider(\"chain-provider\"")
        .map(|index| object + index)
        .expect("chain");
    assert!(roots < auth && auth < local && local < object && object < chain);
    // With a key keeper that one starts the helper, at the same place.
    let kept: Vec<_> = body.match_indices("kept::start_files(").collect();
    assert!(
        matches!(kept[..], [(at, _)] if local < at && at < object),
        "{kept:?}"
    );
    assert!(
        server.contains("\"localhost-provider\""),
        "the localhost helper is still started by name"
    );
    assert_eq!(
        server
            .matches(
                "spawn_allow_listed_provider(\n                            \"object-provider\""
            )
            .count(),
        1,
        "Home starts the object helper once; it does not restart it when storage roots change"
    );
    let path_allow = include_str!("../../elastos-runtime/src/provider/path_allow.rs");
    let object_roots = path_allow
        .split("const OBJECT_ROOTS")
        .nth(1)
        .and_then(|rest| rest.split("];").next())
        .expect("OBJECT_ROOTS");
    for parent in ["(\"Users\", \"Users\")", "(\"UsersAI\", \"UsersAI\")"] {
        assert!(
            object_roots.contains(parent),
            "the object fence must cover {parent}, the parent of every Library root"
        );
    }
    let bridge = include_str!("../../elastos-runtime/src/provider/bridge.rs");
    let chain_root = bridge
        .find("Self::ensure_chain_provider_root(data_dir)")
        .expect("chain root");
    let start = bridge
        .find("super::os_entry::start_path_allow(")
        .expect("start");
    assert!(chain_root < start);
}

/// Fresh Home data: audit checkpoint is ready before the object helper starts,
/// so the first Library roots call answers.
#[cfg(all(
    not(elastos_unsupported_os_check),
    any(
        target_os = "macos",
        all(
            target_os = "linux",
            any(target_arch = "x86_64", target_arch = "aarch64")
        )
    )
))]
#[tokio::test]
async fn fresh_data_dir_auth_ready_then_object_roots_answer() {
    let heavy = crate::test_support::enter_heavy_test().await;
    let (_hold, data) = helper_data_root();
    assert!(
        !data.join("ElastOS/System/Auth").exists(),
        "fresh data must start without Auth"
    );
    crate::auth::verify_auth_audit_chain_ready(&data)
        .unwrap_or_else(|err| panic!("audit checkpoint was not ready: {err:#}"));
    assert!(
        data.join("ElastOS/System/Auth").is_dir(),
        "Host must create Auth before the object fence"
    );
    let principal = "person:local:ada";
    crate::auth::store_test_human_principal(&data, principal);
    let (_, did) = elastos_identity::load_or_create_did(&data).unwrap();
    let object = spawn_object(
        &heavy,
        &_hold,
        &provider_binary("object-provider"),
        &data,
        &did,
    )
    .await;
    let roots = exchange_ok(
        object.bridge(),
        serde_json::json!({"op": "roots", "principal_id": principal}),
    )
    .await;
    assert_eq!(roots["status"], "ok", "{roots}");
    assert!(
        roots["data"]["roots"]
            .as_array()
            .map(|rows| !rows.is_empty())
            .unwrap_or(false),
        "roots must answer: {roots}"
    );
    object.bridge().shutdown().await.unwrap();
}

/// The object helper starts before the capsule is installed, as when Home is
/// already running. The new grant's root is under `Users`, which the fence
/// already covers, so the Library write lands without a helper restart.
#[cfg(all(
    not(elastos_unsupported_os_check),
    any(
        target_os = "macos",
        all(
            target_os = "linux",
            any(target_arch = "x86_64", target_arch = "aarch64")
        )
    )
))]
#[tokio::test]
async fn capsule_install_while_home_runs_writes_under_users_fence() {
    let heavy = crate::test_support::enter_heavy_test().await;
    use base64::Engine;
    let (_hold, data) = helper_data_root();
    crate::auth::verify_auth_audit_chain_ready(&data)
        .unwrap_or_else(|err| panic!("audit checkpoint was not ready: {err:#}"));
    let principal = "person:local:ada";
    let protection = crate::auth::store_test_principal_root_protection(&data, principal);
    let root = protection.localhost_root;
    let (_, did) = elastos_identity::load_or_create_did(&data).unwrap();
    let object = spawn_object(
        &heavy,
        &_hold,
        &provider_binary("object-provider"),
        &data,
        &did,
    )
    .await;
    let bridge = object.bridge();

    let capsule = data.join("capsules/notes");
    std::fs::create_dir_all(&capsule).unwrap();
    std::fs::write(
        capsule.join("index.html"),
        "<!doctype html><title>Notes</title>",
    )
    .unwrap();
    std::fs::write(
        capsule.join("capsule.json"),
        serde_json::to_vec(&serde_json::json!({
            "schema": "elastos.capsule/v1",
            "name": "notes",
            "version": "0.1.0",
            "description": "Notes",
            "author": "elastos",
            "role": "app",
            "type": "data",
            "entrypoint": "index.html",
            "permissions": { "storage": ["localhost://Users/self/Notes/*"] }
        }))
        .unwrap(),
    )
    .unwrap();
    std::fs::write(
        data.join("components.json"),
        serde_json::to_vec(&serde_json::json!({
            "external": {
                "notes": { "install_path": "capsules/notes", "platforms": {} }
            },
            "capsules": {},
            "profiles": {}
        }))
        .unwrap(),
    )
    .unwrap();
    let grants = crate::api::capsule_inventory::read_active_storage_grants(&data)
        .unwrap_or_else(|err| panic!("grant read: {err}"));
    assert!(
        grants.iter().any(|grant| grant.contains("Notes")),
        "installed grant missing: {grants:?}"
    );
    for grant in &grants {
        let path = elastos_common::localhost::rooted_localhost_fs_path(&data, grant)
            .unwrap_or_else(|| panic!("grant is not file-backed: {grant}"));
        let under_users =
            path.starts_with(data.join("Users")) || path.starts_with(data.join("UsersAI"));
        assert!(
            under_users,
            "every capsule storage root must live under Users or UsersAI: {grant} -> {}",
            path.display()
        );
    }

    let uri = format!("{root}/Notes/hello.txt");
    let payload = base64::engine::general_purpose::STANDARD.encode(b"hello after install");
    let wrote = exchange_ok(
        bridge,
        serde_json::json!({
            "op": "write",
            "principal_id": principal,
            "uri": uri,
            "data": payload
        }),
    )
    .await;
    assert_eq!(wrote["status"], "ok", "{wrote}");
    assert!(
        data.join(uri.trim_start_matches("localhost://")).is_file(),
        "write under the new grant must land without restarting the helper"
    );
    let read = exchange_ok(
        bridge,
        serde_json::json!({"op": "read", "principal_id": principal, "uri": uri}),
    )
    .await;
    assert_eq!(read["status"], "ok", "{read}");
    assert_eq!(read["data"]["data"], payload);

    // The helper started before the install, keeps no grant list and cannot
    // read the install. Its depth bound still covers the new root: a path 16
    // folders below `Notes` is refused by name and nothing is written.
    let parent = format!(
        "{root}/Notes/{}",
        (1..=15)
            .map(|n| format!("{n:02}"))
            .collect::<Vec<_>>()
            .join("/")
    );
    let deep = exchange_ok(
        bridge,
        serde_json::json!({
            "op": "mkdir",
            "principal_id": principal,
            "parent_uri": parent,
            "name": "16"
        }),
    )
    .await;
    assert_eq!(deep["status"], "error", "{deep}");
    let message = deep["message"].as_str().unwrap_or("");
    assert!(
        message.contains("more than 16 folders deep") && message.contains("Notes"),
        "{deep}"
    );
    assert!(
        !data
            .join(format!("{parent}/16").trim_start_matches("localhost://"))
            .exists(),
        "mkdir wrote the deep folder"
    );
    crate::api::auth_gateway::verify_configured_principal_roots_ready(&data)
        .unwrap_or_else(|err| panic!("Home did not start: {err:#}"));
    let again = exchange_ok(
        bridge,
        serde_json::json!({
            "op": "write",
            "principal_id": principal,
            "uri": format!("{root}/Notes/again.txt"),
            "data": payload
        }),
    )
    .await;
    assert_eq!(again["status"], "ok", "{again}");
    bridge.shutdown().await.unwrap();
}

/// Library list through the fenced object-provider binary.
///
/// The helper cannot read `components.json`, `capsules`, or `config.toml`, so
/// its own reply has no viewer and no `protect`. The Runtime fills those
/// fields from the same data directory. Removing the fill makes this red.
/// The helper reply stays empty, which is the fence.
#[cfg(all(
    not(elastos_unsupported_os_check),
    any(
        target_os = "macos",
        all(
            target_os = "linux",
            any(target_arch = "x86_64", target_arch = "aarch64")
        )
    )
))]
#[tokio::test]
async fn fenced_object_library_list_gets_viewers_from_the_runtime() {
    let heavy = crate::test_support::enter_heavy_test().await;
    use sha2::{Digest, Sha256};
    use std::os::unix::fs::PermissionsExt;

    fn authority() -> elastos_common::ProviderAuthority {
        helper_authority()
    }

    let temp = std::sync::Arc::new(tempfile::tempdir().unwrap());
    let data = std::fs::canonicalize(temp.path()).unwrap();
    std::fs::set_permissions(&data, std::fs::Permissions::from_mode(0o700)).unwrap();
    for name in elastos_common::localhost::FILE_BACKED_ROOTS {
        let root = data.join(name);
        std::fs::create_dir(&root).unwrap();
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    std::fs::write(
        data.join("config.toml"),
        format!("{} = true\n", crate::library::PROTECT_HOST_CONFIG_KEY),
    )
    .unwrap();
    let capsule = data.join("capsules/documents");
    std::fs::create_dir_all(&capsule).unwrap();
    // Documents as it ships: a sealed app.
    let manifest = include_str!("../../../../capsules/documents/capsule.json");
    std::fs::write(capsule.join("capsule.json"), manifest).unwrap();
    std::fs::write(capsule.join("documents.component.wasm"), b"\0asm").unwrap();
    std::fs::write(
        data.join("components.json"),
        serde_json::to_vec(&serde_json::json!({
            "external": {
                "documents": { "install_path": "capsules/documents", "platforms": {} }
            },
            "capsules": {},
            "profiles": {}
        }))
        .unwrap(),
    )
    .unwrap();
    let principal = "person:local:ada";
    let record = crate::auth::store_test_human_principal(&data, principal);
    let relative = record.localhost_root.trim_start_matches("localhost://");
    let note = data.join(relative).join("note.txt");
    std::fs::create_dir_all(note.parent().unwrap()).unwrap();
    std::fs::write(&note, b"hello library").unwrap();
    let (_, did) = elastos_identity::load_or_create_did(&data).unwrap();
    let binary = provider_binary("object-provider");
    let digest = hex::encode(Sha256::digest(std::fs::read(&binary).unwrap()));
    let checked =
        elastos_runtime::provider::CheckedExecutable::pinned(&binary, &format!("sha256:{digest}"))
            .unwrap()
            .with_home_data_dir(&data);
    let started = spawn_confined_for_test(
        &heavy,
        std::slice::from_ref(&temp),
        "object-provider",
        &authority(),
        &checked,
        &data,
        elastos_runtime::provider::BridgeProviderConfig {
            base_path: data.display().to_string(),
            extra: crate::library::object_helper_init_extra(&data, &did).unwrap(),
            ..Default::default()
        },
    )
    .await
    .unwrap_or_else(|err| panic!("object init failed: {err}"));
    let listed = started
        .bridge()
        .send_raw(&serde_json::json!({
            "op": "list",
            "principal_id": principal,
            "uri": record.localhost_root
        }))
        .await
        .unwrap_or_else(|err| panic!("library list failed: {err}"));
    assert_eq!(listed["status"], "ok", "{listed}");
    let raw = listed["data"]["objects"]
        .as_array()
        .and_then(|objects| objects.iter().find(|object| object["name"] == "note.txt"))
        .cloned()
        .unwrap_or_else(|| panic!("note.txt missing from the fenced list: {listed}"));
    let raw_viewers = raw.get("viewers").and_then(|value| value.as_array());
    assert!(
        raw_viewers
            .map(|viewers| viewers.is_empty())
            .unwrap_or(true),
        "the fenced helper must not see the documents viewer: {raw}"
    );
    assert!(
        !raw["capabilities"]
            .as_array()
            .unwrap()
            .iter()
            .any(|cap| cap == "protect"),
        "the fenced helper must not see protect: {raw}"
    );
    let kept = raw.clone();
    let mut filled = listed;
    crate::library::fill_fenced_library_fields(&data, &mut filled);
    let object = filled["data"]["objects"]
        .as_array()
        .unwrap()
        .iter()
        .find(|object| object["name"] == "note.txt")
        .unwrap();
    assert_eq!(object["viewer"], "documents", "{object}");
    assert_eq!(object["viewers"][0]["id"], "documents");
    assert_eq!(object["viewers"][0]["label"], "Documents");
    assert!(
        object["capabilities"]
            .as_array()
            .unwrap()
            .iter()
            .any(|cap| cap == "protect"),
        "{object}"
    );
    for key in [
        "schema",
        "uri",
        "name",
        "kind",
        "mime",
        "size",
        "created_at",
        "modified_at",
        "revision",
        "availability",
        "content_cid",
        "metadata",
        "published",
        "shared",
    ] {
        assert_eq!(object[key], kept[key], "{key} changed: {object}");
    }
    let before = kept["capabilities"].as_array().unwrap();
    let after = object["capabilities"].as_array().unwrap();
    assert!(
        after.starts_with(before),
        "capabilities lost a field: {before:?} -> {after:?}"
    );
    started.bridge().shutdown().await.unwrap();
    recovery_kit_touch(&heavy, &provider_binary("object-provider")).await;
}

/// Deleting the object fill after a provider send turns this red, including
/// a caller in a file this list did not name. A scheme variable compared with
/// "object" in the same window has to fill too.
#[test]
fn gateway_object_reply_calls_fill_fenced_library_fields() {
    let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut misses = Vec::new();
    scan_object_sends(&root, &mut misses);
    assert!(
        misses.is_empty(),
        "object send without fill_fenced_library_fields: {misses:?}"
    );
}

fn scan_object_sends(dir: &std::path::Path, misses: &mut Vec<String>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            scan_object_sends(&path, misses);
            continue;
        }
        if path.extension().is_none_or(|ext| ext != "rs") {
            continue;
        }
        let text = std::fs::read_to_string(&path).unwrap();
        let mut from = 0;
        while let Some(at) = text[from..].find("send_raw(") {
            let start = from + at;
            let end = text.floor_char_boundary(text.len().min(start + 2400));
            let window = &text[start..end];
            let head = window.find(')').map(|end| &window[..end]).unwrap_or(window);
            let literal = argument_is_object(head);
            let scheme = head.contains("&scheme") || head.contains("&dispatch.scheme");
            let object_scheme = scheme && window.contains("== \"object\"");
            if (literal || object_scheme) && !window.contains("fill_fenced_library_fields") {
                let line = text[..start].lines().count();
                misses.push(format!("{}:{line}", path.display()));
            }
            from = start + "send_raw(".len();
        }
    }
}

fn argument_is_object(head: &str) -> bool {
    let rest = head.trim_start_matches("send_raw(").trim_start();
    rest.starts_with("\"object\"")
}

/// Release musl helpers, started by `spawn_path_allow` on Linux. The CI step
/// sets `ELASTOS_MUSL_HELPER_FENCE` and the five binary paths. A normal
/// `cargo test` leaves the flag unset and does not look for those binaries.
#[cfg(all(
    not(elastos_unsupported_os_check),
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
#[tokio::test]
async fn musl_release_helpers_start_under_the_fence() {
    if std::env::var_os("ELASTOS_MUSL_HELPER_FENCE").is_none() {
        return;
    }
    eprintln!("musl helper fence: waiting for test admission");
    let heavy = crate::test_support::enter_heavy_test().await;
    use self::exchange_ok as exchange;
    use base64::Engine as _;
    use sha2::{Digest, Sha256};
    use std::io::Write as _;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    fn binary(key: &str) -> PathBuf {
        let path = std::env::var(key).unwrap_or_else(|_| panic!("{key} is unset"));
        let path = PathBuf::from(path);
        assert!(path.is_file(), "{} is not the musl helper", path.display());
        path
    }

    fn pinned(path: &Path, data: &Path) -> elastos_runtime::provider::CheckedExecutable {
        let digest = hex::encode(Sha256::digest(std::fs::read(path).unwrap()));
        elastos_runtime::provider::CheckedExecutable::pinned(path, &format!("sha256:{digest}"))
            .unwrap()
            .with_home_data_dir(data)
    }

    fn authority() -> elastos_common::ProviderAuthority {
        helper_authority()
    }

    let localhost_bin = binary("ELASTOS_MUSL_LOCALHOST");
    let object_bin = binary("ELASTOS_MUSL_OBJECT");
    let chain_bin = binary("ELASTOS_MUSL_CHAIN");
    let did_bin = binary("ELASTOS_MUSL_DID");
    let wallet_bin = binary("ELASTOS_MUSL_WALLET");

    let home = std::sync::Arc::new(tempfile::tempdir().unwrap());
    let data = std::fs::canonicalize(home.path()).unwrap();
    std::fs::set_permissions(&data, std::fs::Permissions::from_mode(0o700)).unwrap();
    for name in elastos_common::localhost::FILE_BACKED_ROOTS {
        let root = data.join(name);
        std::fs::create_dir(&root).unwrap();
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    std::fs::create_dir_all(data.join("ElastOS/Documents")).unwrap();
    std::fs::write(
        data.join("ElastOS/Documents/musl-note.txt"),
        b"musl-localhost",
    )
    .unwrap();
    eprintln!("musl helper fence: localhost");
    let localhost = spawn_confined_for_test(
        &heavy,
        std::slice::from_ref(&home),
        "localhost-provider",
        &authority(),
        &pinned(&localhost_bin, &data),
        &data,
        elastos_runtime::provider::BridgeProviderConfig {
            base_path: data.display().to_string(),
            ..Default::default()
        },
    )
    .await
    .unwrap_or_else(|err| panic!("musl localhost init failed: {err}"));
    let read = exchange(
        localhost.bridge(),
        serde_json::json!({"op": "read", "path": "ElastOS/Documents/musl-note.txt"}),
    )
    .await;
    assert_eq!(read["status"], "ok", "{read}");

    // A 4 MiB read is its own musl mallocng group. Freeing it calls munmap.
    // Eight reads that keep the mapping grow the helper by tens of mebibytes.
    let bulk = data.join("ElastOS/Documents/bulk.bin");
    {
        let mut file = std::fs::File::create(&bulk).unwrap();
        let chunk = vec![b'a'; 1024 * 1024];
        for _ in 0..4 {
            file.write_all(&chunk).unwrap();
        }
    }
    fn resident_kib(binary: &Path) -> u64 {
        let want = std::fs::metadata(binary).unwrap();
        let want_path = std::fs::canonicalize(binary).unwrap();
        let mut matches = Vec::new();
        for entry in std::fs::read_dir("/proc").unwrap().flatten() {
            if !entry
                .file_name()
                .to_string_lossy()
                .chars()
                .all(|ch| ch.is_ascii_digit())
            {
                continue;
            }
            let exe = entry.path().join("exe");
            let same_file = std::fs::metadata(&exe)
                .map(|meta| meta.dev() == want.dev() && meta.ino() == want.ino())
                .unwrap_or(false);
            let same_path = std::fs::read_link(&exe)
                .map(|path| path == want_path || path == binary)
                .unwrap_or(false);
            if !same_file && !same_path {
                continue;
            }
            let status = std::fs::read_to_string(entry.path().join("status")).unwrap_or_default();
            let kib = status.lines().find_map(|line| {
                let rest = line.strip_prefix("VmRSS:")?;
                rest.split_whitespace().next()?.parse::<u64>().ok()
            });
            if let Some(kib) = kib {
                matches.push(kib);
            }
        }
        assert_eq!(
            matches.len(),
            1,
            "localhost helper resident set: {matches:?}"
        );
        matches[0]
    }
    let warm = exchange(
        localhost.bridge(),
        serde_json::json!({
            "op": "read",
            "path": "ElastOS/Documents/bulk.bin",
            "encoding": "utf8"
        }),
    )
    .await;
    assert_eq!(warm["status"], "ok", "{warm}");
    assert_eq!(warm["data"]["size"], 4 * 1024 * 1024, "{warm}");
    drop(warm);
    let before = resident_kib(&localhost_bin);
    for _ in 0..8 {
        let got = exchange(
            localhost.bridge(),
            serde_json::json!({
                "op": "read",
                "path": "ElastOS/Documents/bulk.bin",
                "encoding": "utf8"
            }),
        )
        .await;
        assert_eq!(got["status"], "ok", "{got}");
        assert_eq!(got["data"]["size"], 4 * 1024 * 1024);
    }
    let after = resident_kib(&localhost_bin);
    assert!(
        after.saturating_sub(before) < 16 * 1024,
        "localhost resident grew from {before} KiB to {after} KiB"
    );
    std::fs::create_dir_all(data.join("ElastOS/Documents/tree/nested")).unwrap();
    std::fs::write(data.join("ElastOS/Documents/tree/nested/leaf.txt"), b"leaf").unwrap();
    let deleted = exchange(
        localhost.bridge(),
        serde_json::json!({
            "op": "delete",
            "path": "ElastOS/Documents/tree",
            "recursive": true
        }),
    )
    .await;
    assert_eq!(deleted["status"], "ok", "{deleted}");
    assert!(
        !data.join("ElastOS/Documents/tree").exists(),
        "localhost left the tree"
    );
    localhost.bridge().shutdown().await.unwrap();

    std::fs::remove_dir_all(data.join("ElastOS")).unwrap();
    assert!(!data.join("ElastOS").exists());
    let (_, did) = elastos_identity::load_or_create_did(&data).unwrap();
    assert!(
        !data.join("ElastOS/System").exists(),
        "the object proof starts with no ElastOS/System directory"
    );
    // Home start recreates the file-backed roots, then Auth, then the helpers.
    // Auth verification creates ElastOS/System/Auth. The object helper's
    // roots are Users, UsersAI, and the Library index.
    elastos_common::localhost::ensure_file_backed_roots(&data).unwrap();
    assert!(
        data.join("ElastOS").is_dir() && !data.join("ElastOS/System").exists(),
        "file-backed roots recreate ElastOS and leave ElastOS/System unmade"
    );
    crate::gateway_cmd::verify_auth_audit_after_prepare(&data)
        .unwrap_or_else(|err| panic!("auth checkpoint was not ready: {err:#}"));
    assert!(
        data.join("ElastOS/System").is_dir(),
        "Home creates ElastOS/System before the object helper starts"
    );
    eprintln!("musl helper fence: object");
    let object = spawn_confined_for_test(
        &heavy,
        std::slice::from_ref(&home),
        "object-provider",
        &authority(),
        &pinned(&object_bin, &data),
        &data,
        elastos_runtime::provider::BridgeProviderConfig {
            base_path: data.display().to_string(),
            extra: crate::library::object_helper_init_extra(&data, &did).unwrap(),
            ..Default::default()
        },
    )
    .await
    .unwrap_or_else(|err| panic!("musl object init failed: {err}"));
    assert!(
        data.join("ElastOS/System").is_dir(),
        "ElastOS/System stays in place when the object helper starts"
    );
    let principal = "person:local:ada";
    let record = crate::auth::store_test_human_principal(&data, principal);
    let bridge = object.bridge();
    let uri = format!("{}/note.txt", record.localhost_root);
    let payload = base64::engine::general_purpose::STANDARD.encode(b"musl-object");
    let wrote = exchange(
        bridge,
        serde_json::json!({"op": "write", "principal_id": principal, "uri": uri, "data": payload}),
    )
    .await;
    assert_eq!(wrote["status"], "ok", "{wrote}");
    let listed = exchange(
        bridge,
        serde_json::json!({"op": "list", "principal_id": principal, "uri": record.localhost_root}),
    )
    .await;
    assert_eq!(listed["status"], "ok", "{listed}");
    let read = exchange(
        bridge,
        serde_json::json!({"op": "read", "principal_id": principal, "uri": uri}),
    )
    .await;
    assert_eq!(read["status"], "ok", "{read}");
    let renamed = exchange(
        bridge,
        serde_json::json!({"op": "rename", "principal_id": principal, "uri": uri, "name": "renamed.txt"}),
    )
    .await;
    assert_eq!(renamed["status"], "ok", "{renamed}");
    let renamed_uri = format!("{}/renamed.txt", record.localhost_root);
    let folder = exchange(
        bridge,
        serde_json::json!({
            "op": "mkdir",
            "principal_id": principal,
            "parent_uri": record.localhost_root,
            "name": "tree"
        }),
    )
    .await;
    assert_eq!(folder["status"], "ok", "{folder}");
    let child = format!("{}/tree/child.txt", record.localhost_root);
    let child_wrote = exchange(
        bridge,
        serde_json::json!({
            "op": "write",
            "principal_id": principal,
            "uri": child,
            "data": payload
        }),
    )
    .await;
    assert_eq!(child_wrote["status"], "ok", "{child_wrote}");
    let folder_uri = format!("{}/tree", record.localhost_root);
    let trashed = exchange(
        bridge,
        serde_json::json!({"op": "trash", "principal_id": principal, "uri": folder_uri}),
    )
    .await;
    assert_eq!(trashed["status"], "ok", "{trashed}");
    let trash_uri = trashed["data"]["object"]["uri"]
        .as_str()
        .unwrap_or_else(|| panic!("trash uri missing: {trashed}"));
    let removed = exchange(
        bridge,
        serde_json::json!({
            "op": "delete_permanently",
            "principal_id": principal,
            "uri": trash_uri
        }),
    )
    .await;
    assert_eq!(removed["status"], "ok", "{removed}");
    let mut zip_bytes = Vec::new();
    {
        let mut writer = zip::ZipWriter::new(std::io::Cursor::new(&mut zip_bytes));
        writer
            .start_file("note.txt", zip::write::SimpleFileOptions::default())
            .unwrap();
        writer.write_all(b"preview-text").unwrap();
        writer.finish().unwrap();
    }
    let archive_uri = format!("{}/notes.zip", record.localhost_root);
    let archive_data = base64::engine::general_purpose::STANDARD.encode(&zip_bytes);
    let archived = exchange(
        bridge,
        serde_json::json!({
            "op": "write",
            "principal_id": principal,
            "uri": archive_uri,
            "data": archive_data
        }),
    )
    .await;
    assert_eq!(archived["status"], "ok", "{archived}");
    let preview = exchange(
        bridge,
        serde_json::json!({
            "op": "archive_preview_entry",
            "principal_id": principal,
            "uri": archive_uri,
            "entry": "note.txt"
        }),
    )
    .await;
    assert_eq!(preview["status"], "ok", "{preview}");
    let _ = renamed_uri;
    bridge.shutdown().await.unwrap();

    eprintln!("musl helper fence: chain");
    // The DNS probe cannot exercise HTTP backoff. Force a 429 on loopback
    // even on hosts without a loopback nameserver.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let rpc = format!("http://{}/rpc", listener.local_addr().unwrap());
    let chain = spawn_confined_for_test(
        &heavy,
        std::slice::from_ref(&home),
        "chain-provider",
        &authority(),
        &pinned(&chain_bin, &data),
        &data,
        elastos_runtime::provider::BridgeProviderConfig {
            base_path: data.display().to_string(),
            extra: serde_json::json!({
                "networks": [{
                    "id": "dns-probe",
                    "display_name": "DNS Probe",
                    "kind": "evm_json_rpc",
                    "chain_id": 1,
                    "native_symbol": "ETH",
                    "provider": "probe",
                    "mainnet": false,
                    "explorer_url": null,
                    "rpc_url": "https://musl-fence.invalid/rpc"
                }, {
                    "id": "retry-probe",
                    "display_name": "Retry Probe",
                    "kind": "evm_json_rpc",
                    "chain_id": 1,
                    "native_symbol": "ETH",
                    "provider": "probe",
                    "mainnet": false,
                    "explorer_url": null,
                    "rpc_url": rpc
                }]
            }),
            ..Default::default()
        },
    )
    .await
    .unwrap_or_else(|err| panic!("musl chain init failed: {err}"));
    let listed = exchange(chain.bridge(), serde_json::json!({"op": "networks"})).await;
    assert_eq!(
        listed["status"], "ok",
        "musl chain networks after start: {listed}"
    );
    {
        use axum::{http::StatusCode, routing::post, Json, Router};
        use std::time::{Duration, Instant};

        let attempts = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = attempts.clone();
        let app = Router::new().route(
            "/rpc",
            post(move || async move {
                let mut times = seen.lock().unwrap();
                times.push(Instant::now());
                if times.len() == 1 {
                    (StatusCode::TOO_MANY_REQUESTS, Json(serde_json::Value::Null))
                } else {
                    (
                        StatusCode::OK,
                        Json(serde_json::json!({"jsonrpc":"2.0","id":1,"result":"0x10"})),
                    )
                }
            }),
        );
        eprintln!("musl helper fence: chain HTTP 429 retry");
        let request = serde_json::json!({"op": "block_number", "network": "retry-probe"});
        let reply = tokio::select! {
            result = axum::serve(listener, app) => panic!("retry fixture stopped: {result:?}"),
            reply = exchange(chain.bridge(), request) => reply,
        };
        assert_eq!(
            reply["data"]["block_number"], 16,
            "musl chain retry: {reply}"
        );
        let times = attempts.lock().unwrap();
        assert_eq!(times.len(), 2, "expected one rate-limited retry");
        assert!(
            times[1] - times[0] >= Duration::from_millis(250),
            "chain skipped the backoff"
        );
    }
    let resolv = std::fs::read_to_string("/etc/resolv.conf").unwrap_or_default();
    let loopback_nameserver = resolv.lines().any(|line| {
        let mut parts = line.split_whitespace();
        parts.next() == Some("nameserver")
            && parts.next().is_some_and(|addr| addr.starts_with("127."))
    });
    if !loopback_nameserver {
        eprintln!(
            "musl fence: this machine has no loopback nameserver, so the chain DNS leg is not run"
        );
    } else {
        eprintln!("musl helper fence: chain DNS");
        let lookup = exchange(
            chain.bridge(),
            serde_json::json!({"op": "status", "network": "dns-probe"}),
        )
        .await;
        let lookup_text = lookup.to_string().to_lowercase();
        assert!(
            !lookup_text.contains("permission denied")
                && !lookup_text.contains("operation not permitted")
                && !lookup_text.contains("bad system call"),
            "chain name lookup was refused by the filter: {lookup}"
        );
        let again = exchange(chain.bridge(), serde_json::json!({"op": "networks"})).await;
        assert_eq!(
            again["status"], "ok",
            "chain stayed up after the lookup: {again}"
        );
    }
    chain.bridge().shutdown().await.unwrap();
    eprintln!("musl helper fence: object recovery kit");
    recovery_kit_round_trip(&heavy, &object_bin).await;

    // The two helpers with one storage folder of their own. Each reads back what
    // an earlier run left there, and both write.
    let home = std::sync::Arc::new(tempfile::tempdir().unwrap());
    heavy.keep_until_released([home.clone()]);
    let data = std::fs::canonicalize(home.path()).unwrap();
    std::fs::set_permissions(&data, std::fs::Permissions::from_mode(0o700)).unwrap();
    let start = async |component: &str, binary: &Path, storage: &Path, config| {
        let confined = crate::test_support::on_provider_runtime(
            elastos_runtime::provider::ProviderBridge::spawn_confined(
                component,
                &authority(),
                &pinned(binary, &data),
                storage,
                config,
            ),
        )
        .await
        .unwrap_or_else(|err| panic!("musl {component} init failed: {err}"));
        let bridge = confined.bridge().clone();
        heavy.on_release(async move {
            bridge.shutdown().await.expect("confined provider cleanup");
        });
        confined
    };

    eprintln!("musl helper fence: did");
    let did_config = || elastos_runtime::provider::BridgeProviderConfig {
        base_path: data.display().to_string(),
        encryption_key: hex::encode(elastos_identity::derive_storage_key(&[7; 32])),
        extra: serde_json::json!({
            "signing_seed": hex::encode(elastos_identity::derive_did_seed(&[7; 32])),
        }),
        ..Default::default()
    };
    let did = start("did-provider", &did_bin, &data.join("did"), did_config()).await;
    let named = serde_json::json!({"op": "set_nickname", "nickname": "Ada"});
    let named = exchange(did.bridge(), named).await;
    assert_eq!(named["status"], "ok", "{named}");
    did.bridge().shutdown().await.unwrap();
    let did = start("did-provider", &did_bin, &data.join("did"), did_config()).await;
    let kept = exchange(did.bridge(), serde_json::json!({"op": "get_nickname"})).await;
    assert_eq!(
        kept["data"]["nickname"], "Ada",
        "the name after a new start: {kept}"
    );
    did.bridge().shutdown().await.unwrap();

    eprintln!("musl helper fence: wallet");
    let storage = data.join("ElastOS/SystemServices/Wallet");
    for folder in ["ElastOS", "ElastOS/SystemServices"] {
        std::fs::create_dir(data.join(folder)).unwrap();
        let private = std::fs::Permissions::from_mode(0o700);
        std::fs::set_permissions(data.join(folder), private).unwrap();
    }
    let wallet_config = || elastos_runtime::provider::BridgeProviderConfig {
        base_path: data.display().to_string(),
        ..Default::default()
    };
    let wallet = start("wallet-provider", &wallet_bin, &storage, wallet_config()).await;
    let status = exchange(wallet.bridge(), serde_json::json!({"op": "status"})).await;
    assert_eq!(status["status"], "ok", "{status}");
    wallet.bridge().shutdown().await.unwrap();
    // A question from before version 2 waits in the store. The next start reads
    // it, refuses it and puts the new store in the old one's place.
    let store = storage.join("wallet-state.json");
    let waiting = serde_json::json!({"approval_requests": [{
        "schema": "elastos.wallet.approval_request/v1", "request_id": "old", "kind": "approval",
        "status": "pending", "principal_id": "person:local:ada", "account_id": "account",
        "proof_binding_id": "proof", "chain_namespace": "eip155:20", "address": "0x01",
        "intent": "transaction_intent", "requested_by_actor": "wallet", "resource": "wallet",
        "reason": "test", "payload": {}, "payload_hash": "00", "created_at": 1,
        "expires_at": 4_102_444_800_u64,
    }]});
    std::fs::write(&store, waiting.to_string()).unwrap();
    std::fs::set_permissions(&store, std::fs::Permissions::from_mode(0o600)).unwrap();
    let wallet = start("wallet-provider", &wallet_bin, &storage, wallet_config()).await;
    let saved: serde_json::Value = serde_json::from_slice(&std::fs::read(&store).unwrap()).unwrap();
    assert_eq!(
        saved["approval_requests"][0]["status"], "rejected",
        "the store after a new start: {saved}"
    );
    wallet.bridge().shutdown().await.unwrap();
    eprintln!("musl helper fence: started");
}

#[cfg(any(
    all(not(elastos_unsupported_os_check), target_os = "macos"),
    all(
        not(elastos_unsupported_os_check),
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
fn helper_authority() -> elastos_common::ProviderAuthority {
    // The three helpers declare the same rights.
    let shipped: elastos_common::CapsuleManifest = serde_json::from_str(include_str!(
        "../../../capsules/localhost-provider/capsule.json"
    ))
    .expect("localhost manifest");
    shipped.authority.expect("localhost authority")
}

#[cfg(any(
    all(not(elastos_unsupported_os_check), target_os = "macos"),
    all(
        not(elastos_unsupported_os_check),
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
fn pinned_helper(path: &Path, data_dir: &Path) -> elastos_runtime::provider::CheckedExecutable {
    use sha2::{Digest, Sha256};
    let digest = hex::encode(Sha256::digest(std::fs::read(path).unwrap()));
    elastos_runtime::provider::CheckedExecutable::pinned(path, &format!("sha256:{digest}"))
        .unwrap()
        .with_home_data_dir(data_dir)
}

#[cfg(any(
    all(not(elastos_unsupported_os_check), target_os = "macos"),
    all(
        not(elastos_unsupported_os_check),
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
pub(crate) fn helper_data_root() -> (std::sync::Arc<tempfile::TempDir>, PathBuf) {
    use std::os::unix::fs::PermissionsExt;
    let temp = std::sync::Arc::new(tempfile::tempdir().unwrap());
    let path = std::fs::canonicalize(temp.path()).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
    for name in elastos_common::localhost::FILE_BACKED_ROOTS {
        let root = path.join(name);
        std::fs::create_dir(&root).unwrap();
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    (temp, path)
}

#[cfg(any(
    all(not(elastos_unsupported_os_check), target_os = "macos"),
    all(
        not(elastos_unsupported_os_check),
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
fn file_mode(path: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    std::fs::symlink_metadata(path)
        .unwrap()
        .permissions()
        .mode()
        & 0o777
}

#[cfg(any(
    all(not(elastos_unsupported_os_check), target_os = "macos"),
    all(
        not(elastos_unsupported_os_check),
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
fn recovery_key_path(data: &Path) -> PathBuf {
    data.join("ElastOS/System/Auth/recovery-archive.key.enc")
}

#[cfg(any(
    all(not(elastos_unsupported_os_check), target_os = "macos"),
    all(
        not(elastos_unsupported_os_check),
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
fn auth_record_paths(data: &Path) -> (PathBuf, PathBuf) {
    let dir = data.join("ElastOS/System/Auth");
    (
        dir.join("auth-state.json"),
        dir.join("audit-chain-required.json"),
    )
}

#[cfg(any(
    all(not(elastos_unsupported_os_check), target_os = "macos"),
    all(
        not(elastos_unsupported_os_check),
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
async fn exchange_ok(
    bridge: &elastos_runtime::provider::ProviderBridge,
    request: serde_json::Value,
) -> serde_json::Value {
    use std::time::Duration;
    let op = request["op"].as_str().unwrap_or("unknown");
    match tokio::time::timeout(Duration::from_secs(45), bridge.send_raw(&request)).await {
        Ok(reply) => reply.unwrap_or_else(|err| panic!("fenced helper {op} failed: {err}")),
        Err(_) => {
            // Cancelling send_raw leaves a task draining the pipe. Shut the
            // helper down before unwinding, while the test runtime is alive.
            let cleanup = tokio::time::timeout(Duration::from_secs(20), bridge.shutdown()).await;
            panic!("fenced helper {op} timed out after 45s, shutdown: {cleanup:?}");
        }
    }
}

#[cfg(any(
    all(not(elastos_unsupported_os_check), target_os = "macos"),
    all(
        not(elastos_unsupported_os_check),
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
pub(crate) async fn spawn_object(
    heavy: &crate::test_support::HeavyTestPermit,
    hold: &std::sync::Arc<tempfile::TempDir>,
    binary: &Path,
    data: &Path,
    did: &str,
) -> elastos_runtime::provider::Confined {
    let extra = crate::library::object_helper_init_extra(data, did).unwrap();
    let key = recovery_key_path(data);
    if key.exists() {
        assert_eq!(
            file_mode(&key),
            0o600,
            "Runtime prepares the key before launch"
        );
    }
    spawn_confined_for_test(
        heavy,
        std::slice::from_ref(hold),
        "object-provider",
        &helper_authority(),
        &pinned_helper(binary, data),
        data,
        elastos_runtime::provider::BridgeProviderConfig {
            base_path: data.display().to_string(),
            extra,
            ..Default::default()
        },
    )
    .await
    .unwrap_or_else(|err| panic!("object init failed: {err}"))
}

/// Publish, rename, move, and share of a published file go through the fenced
/// object helper. Unpublish runs in the Runtime. A restart reconciles from the
/// records, so a withdrawn file stays withdrawn. The Home already has a
/// Recovery Kit.
#[cfg(any(
    all(not(elastos_unsupported_os_check), target_os = "macos"),
    all(
        not(elastos_unsupported_os_check),
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
#[tokio::test]
async fn fenced_library_publish_rename_move_share_survive_restart() {
    let heavy = crate::test_support::enter_heavy_test().await;
    use async_trait::async_trait;
    use base64::Engine;
    use elastos_runtime::provider::{
        Provider, ProviderError, ProviderRegistry, ResourceRequest, ResourceResponse,
    };
    use sha2::{Digest, Sha256};
    use std::sync::Arc;

    struct RecordingContent;

    #[async_trait]
    impl Provider for RecordingContent {
        async fn handle(
            &self,
            _request: ResourceRequest,
        ) -> Result<ResourceResponse, ProviderError> {
            Err(ProviderError::Provider("raw requests only".into()))
        }
        fn schemes(&self) -> Vec<&'static str> {
            Vec::new()
        }
        fn name(&self) -> &'static str {
            "recording-content"
        }
        async fn send_raw(
            &self,
            request: &serde_json::Value,
        ) -> Result<serde_json::Value, ProviderError> {
            let cid = match request["op"].as_str() {
                Some("publish") => {
                    let digest = Sha256::digest(request["data"].as_str().unwrap_or_default());
                    format!("bafytest{}", &hex::encode(digest)[..16])
                }
                _ => request["cid"].as_str().unwrap_or_default().to_string(),
            };
            let status = if request["op"] == "unpublish" {
                "local_unpinned"
            } else {
                "local_pinned"
            };
            Ok(serde_json::json!({
                "status": "ok",
                "data": {
                    "cid": cid,
                    "availability": { "status": status },
                    "receipt": { "status": status },
                }
            }))
        }
    }

    /// The record file name is the sha256 of the document URI. The file body is
    /// an encrypted principal-root object, so the document URI is this name.
    fn record_names(data: &Path, root: &str) -> std::collections::BTreeSet<String> {
        let rel = root.trim_start_matches("localhost://");
        let dir = data
            .join(rel)
            .join(".AppData/LocalHost/.Runtime/Library/Published");
        let mut names = std::collections::BTreeSet::new();
        let Ok(entries) = std::fs::read_dir(&dir) else {
            return names;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
                continue;
            }
            if let Some(stem) = path.file_stem().and_then(|stem| stem.to_str()) {
                names.insert(stem.to_string());
            }
        }
        names
    }

    fn record_id(uri: &str) -> String {
        hex::encode(Sha256::digest(uri.as_bytes()))
    }

    let (_hold, data) = helper_data_root();
    let principal = "person:local:ada";
    let protection = crate::auth::store_test_principal_root_protection(&data, principal);
    let root = protection.localhost_root;
    let key = recovery_key_path(&data);
    let key_bytes = std::fs::read(&key).unwrap();
    let (_, did) = elastos_identity::load_or_create_did(&data).unwrap();
    let binary = provider_binary("object-provider");
    let object = spawn_object(&heavy, &_hold, &binary, &data, &did).await;
    let library = data.join("ElastOS/SystemServices/Library");
    assert_eq!(
        file_mode(&library),
        0o700,
        "the index directory is owner-only"
    );
    assert!(
        !data.join("ElastOS/SystemServices/Wallet").exists(),
        "the object helper does not create Wallet"
    );
    let bridge = object.bridge();
    let registry = Arc::new(ProviderRegistry::new());
    registry
        .register_sub_provider("content", Arc::new(RecordingContent))
        .await
        .unwrap();
    let payload = base64::engine::general_purpose::STANDARD.encode(b"published-bytes");

    async fn runtime(
        data: &Path,
        registry: &Arc<ProviderRegistry>,
        principal: &str,
        op: &str,
        uri: &str,
    ) -> serde_json::Value {
        crate::library::handle_object_provider_runtime_request(
            data,
            registry.clone(),
            &serde_json::json!({
                "op": op,
                "principal_id": principal,
                "uri": uri,
            }),
        )
        .await
    }

    async fn stat(
        bridge: &elastos_runtime::provider::ProviderBridge,
        principal: &str,
        uri: &str,
    ) -> serde_json::Value {
        exchange_ok(
            bridge,
            serde_json::json!({
                "op": "stat",
                "principal_id": principal,
                "uri": uri,
            }),
        )
        .await
    }

    let mut cids = Vec::new();
    let mut withdrawn_at = Vec::new();
    for (name, op) in [
        ("rename.txt", "rename"),
        ("move.txt", "move"),
        ("share.txt", "share"),
        ("rewrite.txt", "rewrite"),
        ("replace.txt", "replace"),
    ] {
        let uri = format!("{root}/{name}");
        let wrote = exchange_ok(
            bridge,
            serde_json::json!({
                "op": "write",
                "principal_id": principal,
                "uri": uri,
                "data": payload,
            }),
        )
        .await;
        assert_eq!(wrote["status"], "ok", "{name}: {wrote}");
        if name == "rename.txt" {
            assert_eq!(file_mode(&key), 0o600, "the helper does not write Auth");
        }
        let published = runtime(&data, &registry, principal, "publish", &uri).await;
        assert_eq!(published["status"], "ok", "{name}: {published}");
        let cid = published["data"]["cid"].as_str().unwrap().to_string();
        let saw = stat(bridge, principal, &uri).await;
        assert_eq!(
            saw["data"]["object"]["publication"]["cid"], cid,
            "{name}: {saw}"
        );
        assert!(
            record_names(&data, &root).contains(&record_id(&uri)),
            "{name} record missing"
        );
        if matches!(op, "rewrite" | "replace") {
            assert!(crate::library::cid_is_published_here(&data, &cid));
            let path = elastos_common::localhost::rooted_localhost_fs_path(&data, &uri).unwrap();
            std::fs::remove_file(path).unwrap();
            let source = format!("{root}/incoming.txt");
            let write = serde_json::json!({
                "op": "write", "principal_id": principal,
                "uri": if op == "rewrite" { &uri } else { &source },
                "data": base64::engine::general_purpose::STANDARD.encode(b"replacement"),
            });
            let saved = exchange_ok(bridge, write).await;
            assert_eq!(saved["status"], "ok", "{saved}");
            if op == "replace" {
                let rename = serde_json::json!({
                    "op": "rename", "principal_id": principal, "uri": source, "name": name,
                });
                let moved = exchange_ok(bridge, rename).await;
                assert_eq!(moved["status"], "ok", "{moved}");
            }
            let after = stat(bridge, principal, &uri).await;
            assert_eq!(after["status"], "ok", "{after}");
            assert!(after["data"]["object"]["publication"].is_null(), "{after}");
            assert!(!record_names(&data, &root).contains(&record_id(&uri)));
            assert!(!crate::library::cid_is_published_here(&data, &cid));
            cids.push(cid);
            withdrawn_at.push(uri);
            continue;
        }
        let (dest, answer) = match op {
            "rename" => {
                let answer = exchange_ok(
                    bridge,
                    serde_json::json!({
                        "op": "rename",
                        "principal_id": principal,
                        "uri": uri,
                        "name": "renamed.txt",
                    }),
                )
                .await;
                (format!("{root}/renamed.txt"), answer)
            }
            "move" => {
                let folder = exchange_ok(
                    bridge,
                    serde_json::json!({
                        "op": "mkdir",
                        "principal_id": principal,
                        "parent_uri": root,
                        "name": "Moved",
                    }),
                )
                .await;
                assert_eq!(folder["status"], "ok", "{folder}");
                let answer = exchange_ok(
                    bridge,
                    serde_json::json!({
                        "op": "move",
                        "principal_id": principal,
                        "uri": uri,
                        "target_parent_uri": format!("{root}/Moved"),
                    }),
                )
                .await;
                (format!("{root}/Moved/{name}"), answer)
            }
            "share" => {
                let answer = exchange_ok(
                    bridge,
                    serde_json::json!({
                        "op": "share",
                        "principal_id": principal,
                        "uri": uri,
                        "recipients": [],
                    }),
                )
                .await;
                (uri.clone(), answer)
            }
            _ => unreachable!(),
        };
        assert_eq!(answer["status"], "ok", "{name}: {answer}");
        assert_eq!(
            answer["data"]["object"]["publication"]["cid"], cid,
            "{answer}"
        );
        if op == "share" {
            assert_eq!(answer["data"]["policy"], "public_link", "{answer}");
        }
        let names = record_names(&data, &root);
        assert!(
            names.contains(&record_id(&dest)),
            "{name} has no record at {dest}"
        );
        if dest != uri {
            assert!(
                !names.contains(&record_id(&uri)),
                "{name} left a record at {uri}"
            );
        }
        assert!(
            crate::library::cid_is_published_here(&data, &cid),
            "{name} is not served from {dest}"
        );
        let withdrawn = runtime(&data, &registry, principal, "unpublish", &dest).await;
        assert_eq!(withdrawn["status"], "ok", "{name}: {withdrawn}");
        let after = stat(bridge, principal, &dest).await;
        assert!(
            after["data"]["object"]["publication"].is_null(),
            "{name} still published: {after}"
        );
        assert!(!crate::library::cid_is_published_here(&data, &cid));
        cids.push(cid);
        withdrawn_at.push(dest);
    }
    assert_eq!(file_mode(&key), 0o600);
    assert_eq!(std::fs::read(&key).unwrap(), key_bytes);
    bridge.shutdown().await.unwrap();
    crate::library::reconcile_published_cids(&data);
    for cid in &cids {
        assert!(!crate::library::cid_is_published_here(&data, cid), "{cid}");
    }
    let restarted = spawn_object(&heavy, &_hold, &binary, &data, &did).await;
    crate::library::reconcile_published_cids(&data);
    let again = restarted.bridge();
    for (cid, dest) in cids.iter().zip(withdrawn_at.iter()) {
        assert!(
            !crate::library::cid_is_published_here(&data, cid),
            "withdrawn after restart: {cid}"
        );
        let saw = stat(again, principal, dest).await;
        assert!(
            saw["data"]["object"]["publication"].is_null(),
            "withdrawn file published again: {saw}"
        );
    }
    assert_eq!(std::fs::read(&key).unwrap(), key_bytes);
    again.shutdown().await.unwrap();
}

/// Runtime holds the Recovery Kit key in its vault.
/// The helper leaves it at 0600 through one write and one read.
#[cfg(any(
    all(not(elastos_unsupported_os_check), target_os = "macos"),
    all(
        not(elastos_unsupported_os_check),
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
async fn recovery_kit_touch(heavy: &crate::test_support::HeavyTestPermit, binary: &Path) {
    use base64::Engine;
    let (_hold, data) = helper_data_root();
    let principal = "person:local:ada";
    let protection = crate::auth::store_test_principal_root_protection(&data, principal);
    let key = recovery_key_path(&data);
    assert!(key.is_file() && !key.with_extension("").exists());
    let (_, did) = elastos_identity::load_or_create_did(&data).unwrap();
    let object = spawn_object(heavy, &_hold, binary, &data, &did).await;
    let bridge = object.bridge();
    let uri = format!("{}/kit.txt", protection.localhost_root);
    let payload = base64::engine::general_purpose::STANDARD.encode(b"kit");
    let wrote = exchange_ok(
        bridge,
        serde_json::json!({
            "op": "write",
            "principal_id": principal,
            "uri": uri,
            "data": payload
        }),
    )
    .await;
    assert_eq!(wrote["status"], "ok", "{wrote}");
    let read = exchange_ok(
        bridge,
        serde_json::json!({"op": "read", "principal_id": principal, "uri": uri}),
    )
    .await;
    assert_eq!(read["status"], "ok", "{read}");
    assert_eq!(read["data"]["data"], payload);
    assert_eq!(
        file_mode(&key),
        0o600,
        "the helper does not write the recovery key"
    );
    bridge.shutdown().await.unwrap();
}

/// Protected root, key present and then restored by Runtime. List, read,
/// write, rename, delete, archive preview, and the desktop list the summary
/// sends all go through the fenced object helper.
#[cfg(any(
    all(not(elastos_unsupported_os_check), target_os = "macos"),
    all(
        not(elastos_unsupported_os_check),
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
async fn recovery_kit_round_trip(heavy: &crate::test_support::HeavyTestPermit, binary: &Path) {
    use base64::Engine;
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt;
    let (_hold, data) = helper_data_root();
    let principal = "person:local:ada";
    let protection = crate::auth::store_test_principal_root_protection(&data, principal);
    let root = protection.localhost_root;
    let key = recovery_key_path(&data);
    let key_before = std::fs::read(&key).unwrap();
    let (_, did) = elastos_identity::load_or_create_did(&data).unwrap();
    let object = spawn_object(heavy, &_hold, binary, &data, &did).await;
    let bridge = object.bridge();
    let payload = base64::engine::general_purpose::STANDARD.encode(b"protected");
    let note = format!("{root}/note.txt");
    let listed = exchange_ok(
        bridge,
        serde_json::json!({"op": "list", "principal_id": principal, "uri": root}),
    )
    .await;
    assert_eq!(listed["status"], "ok", "{listed}");
    let wrote = exchange_ok(
        bridge,
        serde_json::json!({
            "op": "write",
            "principal_id": principal,
            "uri": note,
            "data": payload
        }),
    )
    .await;
    assert_eq!(wrote["status"], "ok", "{wrote}");
    assert_eq!(file_mode(&key), 0o600, "the helper does not write Auth");
    assert_eq!(std::fs::read(&key).unwrap(), key_before);
    let read = exchange_ok(
        bridge,
        serde_json::json!({"op": "read", "principal_id": principal, "uri": note}),
    )
    .await;
    assert_eq!(read["status"], "ok", "{read}");
    assert_eq!(read["data"]["data"], payload);
    let renamed = exchange_ok(
        bridge,
        serde_json::json!({
            "op": "rename",
            "principal_id": principal,
            "uri": note,
            "name": "renamed.txt"
        }),
    )
    .await;
    assert_eq!(renamed["status"], "ok", "{renamed}");
    let renamed_uri = format!("{root}/renamed.txt");
    let trashed = exchange_ok(
        bridge,
        serde_json::json!({"op": "trash", "principal_id": principal, "uri": renamed_uri}),
    )
    .await;
    assert_eq!(trashed["status"], "ok", "{trashed}");
    let trash_uri = trashed["data"]["object"]["uri"]
        .as_str()
        .unwrap_or_else(|| panic!("trash uri missing: {trashed}"));
    let deleted = exchange_ok(
        bridge,
        serde_json::json!({
            "op": "delete_permanently",
            "principal_id": principal,
            "uri": trash_uri
        }),
    )
    .await;
    assert_eq!(deleted["status"], "ok", "{deleted}");
    let mut zip_bytes = Vec::new();
    {
        let mut writer = zip::ZipWriter::new(std::io::Cursor::new(&mut zip_bytes));
        writer
            .start_file("note.txt", zip::write::SimpleFileOptions::default())
            .unwrap();
        writer.write_all(b"preview-text").unwrap();
        writer.finish().unwrap();
    }
    let archive_uri = format!("{root}/notes.zip");
    let archived = exchange_ok(
        bridge,
        serde_json::json!({
            "op": "write",
            "principal_id": principal,
            "uri": archive_uri,
            "data": base64::engine::general_purpose::STANDARD.encode(&zip_bytes)
        }),
    )
    .await;
    assert_eq!(archived["status"], "ok", "{archived}");
    let preview = exchange_ok(
        bridge,
        serde_json::json!({
            "op": "archive_preview_entry",
            "principal_id": principal,
            "uri": archive_uri,
            "entry": "note.txt"
        }),
    )
    .await;
    assert_eq!(preview["status"], "ok", "{preview}");
    let desktop = format!("{root}/Desktop");
    let made = exchange_ok(
        bridge,
        serde_json::json!({
            "op": "mkdir",
            "principal_id": principal,
            "parent_uri": root,
            "name": "Desktop"
        }),
    )
    .await;
    assert_eq!(made["status"], "ok", "{made}");
    let desk = format!("{desktop}/desk.txt");
    let desk_wrote = exchange_ok(
        bridge,
        serde_json::json!({
            "op": "write",
            "principal_id": principal,
            "uri": desk,
            "data": payload
        }),
    )
    .await;
    assert_eq!(desk_wrote["status"], "ok", "{desk_wrote}");
    let summary = exchange_ok(
        bridge,
        serde_json::json!({"op": "list", "principal_id": principal, "uri": desktop}),
    )
    .await;
    assert_eq!(summary["status"], "ok", "{summary}");
    assert!(
        summary.to_string().contains("desk.txt"),
        "desktop summary list missed the file: {summary}"
    );
    std::fs::remove_file(&key).unwrap();
    assert!(!key.exists());
    let missing = exchange_ok(
        bridge,
        serde_json::json!({
            "op": "write",
            "principal_id": principal,
            "uri": format!("{root}/after-key.txt"),
            "data": payload
        }),
    )
    .await;
    assert_ne!(missing["status"], "ok", "{missing}");
    assert!(!key.exists(), "the helper created the recovery key");
    assert!(
        !data
            .join("ElastOS/System/Auth/recovery-archive.key")
            .exists(),
        "the helper created a plaintext recovery key"
    );
    std::fs::write(&key, &key_before).unwrap();
    std::fs::set_permissions(&key, std::fs::Permissions::from_mode(0o644)).unwrap();
    let refused = exchange_ok(
        bridge,
        serde_json::json!({"op": "write", "principal_id": principal, "uri": format!("{root}/after-key.txt"), "data": payload}),
    ).await;
    assert_ne!(refused["status"], "ok", "{refused}");
    assert_eq!(
        file_mode(&key),
        0o644,
        "the helper leaves repair to Runtime"
    );
    std::fs::set_permissions(&key, std::fs::Permissions::from_mode(0o600)).unwrap();
    assert_eq!(file_mode(&key), 0o600);
    let created = exchange_ok(
        bridge,
        serde_json::json!({
            "op": "write",
            "principal_id": principal,
            "uri": format!("{root}/after-key.txt"),
            "data": payload
        }),
    )
    .await;
    assert_eq!(created["status"], "ok", "{created}");
    assert_eq!(file_mode(&key), 0o600, "the helper does not write Auth");
    assert_eq!(std::fs::read(&key).unwrap(), key_before);
    let created_read = exchange_ok(
        bridge,
        serde_json::json!({
            "op": "read",
            "principal_id": principal,
            "uri": format!("{root}/after-key.txt")
        }),
    )
    .await;
    assert_eq!(created_read["status"], "ok", "{created_read}");
    assert_eq!(created_read["data"]["data"], payload);
    bridge.shutdown().await.unwrap();
}

#[cfg(all(
    not(elastos_unsupported_os_check),
    any(
        target_os = "macos",
        all(
            target_os = "linux",
            any(target_arch = "x86_64", target_arch = "aarch64")
        )
    )
))]
#[tokio::test]
async fn protected_root_with_a_recovery_kit_round_trip() {
    let heavy = crate::test_support::enter_heavy_test().await;
    recovery_kit_round_trip(&heavy, &provider_binary("object-provider")).await;
}

#[cfg(all(
    feature = "passphrase-unlock",
    not(elastos_unsupported_os_check),
    any(
        target_os = "macos",
        all(
            target_os = "linux",
            any(target_arch = "x86_64", target_arch = "aarch64")
        )
    )
))]
#[tokio::test]
async fn confined_object_provider_uses_runtime_dek_without_plaintext_archive_key() {
    use crate::{library::handle_object_provider_runtime_request as call, HomeKeyVault};
    use base64::{engine::general_purpose::STANDARD, Engine};
    use elastos_runtime::provider::{CapsuleProvider, ProviderRegistry};
    use serde_json::json;
    use std::sync::Arc;

    let heavy = crate::test_support::enter_heavy_test().await;
    let (hold, data) = helper_data_root();
    let (_, did) = elastos_identity::load_or_create_did(&data).unwrap();
    HomeKeyVault::unlock_for_test(&data).unwrap();
    let principal = "person:local:ada";
    let protection = crate::auth::store_test_principal_root_protection(&data, principal);
    let key = recovery_key_path(&data);
    let key = key.with_extension("");
    assert!(key.with_extension("key.enc").is_file() && !key.exists());
    let binary = provider_binary("object-provider");
    let child = spawn_object(&heavy, &hold, &binary, &data, &did).await;
    let bridge = child.bridge();
    let registry = Arc::new(ProviderRegistry::new());
    let provider = CapsuleProvider::with_scheme(bridge.clone(), "object");
    registry
        .register_sub_provider("object", Arc::new(provider))
        .await
        .unwrap();
    let uri = format!("{}/wrapped.bin", protection.localhost_root);
    let bytes = b"private\0\xffobject";
    let write =
        json!({"op":"write","principal_id":principal,"uri":uri,"data":STANDARD.encode(bytes)});
    let read = json!({"op":"read","principal_id":principal,"uri":uri});
    let wrote = call(&data, registry.clone(), &write).await;
    assert_eq!(wrote["status"], "ok", "{wrote}");
    let path = data.join(uri.trim_start_matches("localhost://"));
    let sealed: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(sealed["data_key_id"], protection.data_key_id);
    // Exercise the gateway's direct registry route as well as the coordinator.
    let mut direct = registry.send_raw("object", &read).await.unwrap();
    crate::library::fill_fenced_library_fields(&data, &mut direct);
    let reply = call(&data, registry.clone(), &read).await;
    for result in [direct, reply] {
        assert_eq!(result["status"], "ok", "{result}");
        let encoded = result["data"]["data"].as_str().unwrap();
        assert_eq!(STANDARD.decode(encoded).unwrap(), bytes);
    }
    HomeKeyVault::lock(&data);
    let stat = json!({"op":"stat","principal_id":principal,"uri":uri});
    let metadata = call(&data, registry.clone(), &stat).await;
    assert_eq!(metadata["status"], "ok", "{metadata}");
    bridge.shutdown().await.unwrap();
    for request in [read, write] {
        let denied = call(&data, registry.clone(), &request).await;
        assert_eq!(denied["code"], "home_locked", "{denied}");
    }
    assert_ne!(call(&data, registry, &stat).await["status"], "ok");
    assert!(!key.exists());
}

/// Runtime verifies the sign-in record and restores its exact checkpoint
/// before sending the object helper the stored root.
#[cfg(all(
    not(elastos_unsupported_os_check),
    any(
        target_os = "macos",
        all(
            target_os = "linux",
            any(target_arch = "x86_64", target_arch = "aarch64")
        )
    )
))]
#[tokio::test]
async fn object_helper_leaves_a_split_sign_in_record_unchanged() {
    let heavy = crate::test_support::enter_heavy_test().await;
    let (_hold, data) = helper_data_root();
    let ada = "person:local:ada";
    crate::auth::store_test_human_principal(&data, ada);
    let (auth_path, audit_path) = auth_record_paths(&data);
    let audit_ada = std::fs::read(&audit_path).unwrap();
    crate::auth::store_test_human_principal(&data, "person:local:bob");
    let audit_bob = std::fs::read(&audit_path).unwrap();
    if audit_ada != audit_bob {
        std::fs::write(&audit_path, &audit_ada).unwrap();
    } else {
        std::fs::remove_file(&audit_path).unwrap();
    }
    let auth_before = std::fs::read(&auth_path).unwrap();
    let (_, did) = elastos_identity::load_or_create_did(&data).unwrap();
    let object = spawn_object(
        &heavy,
        &_hold,
        &provider_binary("object-provider"),
        &data,
        &did,
    )
    .await;
    let bridge = object.bridge();
    let answer = exchange_ok(
        bridge,
        serde_json::json!({"op": "list", "principal_id": ada}),
    )
    .await;
    assert_eq!(answer["status"], "ok", "{answer}");
    let audit_before = std::fs::read(&audit_path).ok();
    assert_eq!(audit_before.as_ref(), Some(&audit_bob));
    let published = exchange_ok(
        bridge,
        serde_json::json!({
            "op": "publish",
            "principal_id": ada,
            "uri": "localhost://Users/ada/note.txt",
        }),
    )
    .await;
    let published_text = published.to_string();
    assert_eq!(published["status"], "error", "{published}");
    assert!(
        published_text.contains("Runtime content coordinator")
            || published_text.contains(crate::auth_state_files::OBJECT_HELPER_CHECKPOINT_REFUSAL),
        "{published}"
    );
    assert_eq!(std::fs::read(&auth_path).unwrap(), auth_before);
    assert_eq!(std::fs::read(&audit_path).ok(), audit_before);
    let auth_dir = auth_path.parent().unwrap();
    for entry in std::fs::read_dir(auth_dir).unwrap() {
        let name = entry.unwrap().file_name();
        let name = name.to_string_lossy();
        assert!(!name.contains(".tmp"), "the refused write left {name}");
    }
    bridge.shutdown().await.unwrap();
    crate::auth::verify_auth_audit_chain_ready(&data)
        .unwrap_or_else(|err| panic!("Home did not restart clean: {err:#}"));
    crate::auth::verify_auth_audit_chain_ready(&data)
        .unwrap_or_else(|err| panic!("a second Home start did not stay clean: {err:#}"));
    let (_, did_again) = elastos_identity::load_or_create_did(&data).unwrap();
    let restarted = spawn_object(
        &heavy,
        &_hold,
        &provider_binary("object-provider"),
        &data,
        &did_again,
    )
    .await;
    let again = exchange_ok(
        restarted.bridge(),
        serde_json::json!({"op": "list", "principal_id": ada}),
    )
    .await;
    assert_eq!(again["status"], "ok", "{again}");
    let audit_after = std::fs::read(&audit_path).ok();
    restarted.bridge().shutdown().await.unwrap();
    assert_eq!(
        std::fs::read(&audit_path).ok(),
        audit_after,
        "the restarted helper rewrote the checkpoint"
    );
}

/// Runtime saves the sign-in record and its audit checkpoint in a loop while
/// Runtime admits helper reads under its audit lock and restores a missing lock.
#[cfg(all(
    not(elastos_unsupported_os_check),
    any(
        target_os = "macos",
        all(
            target_os = "linux",
            any(target_arch = "x86_64", target_arch = "aarch64")
        )
    )
))]
#[tokio::test]
async fn object_helper_reads_beside_runtime_saves_are_not_refused() {
    let heavy = crate::test_support::enter_heavy_test().await;
    let (_hold, data) = helper_data_root();
    let ada = "person:local:ada";
    crate::auth::store_test_human_principal(&data, ada);
    let (_, did) = elastos_identity::load_or_create_did(&data).unwrap();
    let object = spawn_object(
        &heavy,
        &_hold,
        &provider_binary("object-provider"),
        &data,
        &did,
    )
    .await;
    let bridge = object.bridge();
    let saves = 150u64;
    // Whichever side is the slower one here, the saves go on until enough reads
    // have run beside them. The cap only ends a test that has failed.
    let reads = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0));
    let saver = std::thread::spawn({
        let (data, reads) = (data.clone(), reads.clone());
        move || {
            let enough = || reads.load(std::sync::atomic::Ordering::SeqCst) >= 20;
            for index in (0..20 * saves).take_while(|index| *index < saves || !enough()) {
                crate::auth::append_audit_event(
                    &data,
                    elastos_runtime::auth::RuntimeAuditEventV1 {
                        schema: elastos_runtime::auth::RuntimeAuditEventV1::SCHEMA.to_string(),
                        event_id: format!("audit:helper-race:{index}"),
                        event_type: "test.audit".to_string(),
                        principal_id: Some("person:local:ada".to_string()),
                        proof_binding_id: None,
                        session_id: Some("session:test".to_string()),
                        challenge_id: None,
                        capsule_id: Some("system".to_string()),
                        result: "allowed".to_string(),
                        reason: format!("helper race {index}"),
                        occurred_at: index + 1,
                        signer_did: None,
                        signature: None,
                    },
                )
                .unwrap();
            }
        }
    });
    while !saver.is_finished() {
        let answer = exchange_ok(
            bridge,
            serde_json::json!({"op": "list", "principal_id": ada}),
        )
        .await;
        assert_eq!(answer["status"], "ok", "read {reads:?}: {answer}");
        reads.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }
    saver.join().unwrap();
    let reads = reads.load(std::sync::atomic::Ordering::SeqCst);
    assert!(reads >= 20, "only {reads} reads ran beside {saves} saves");
    let lock = data.join("ElastOS/System/Auth/audit-chain-required.json.lock");
    std::fs::remove_file(&lock).unwrap();
    let names = |dir: &Path| -> Vec<std::ffi::OsString> {
        let mut names: Vec<_> = std::fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        names.sort();
        names
    };
    let users_before = names(&data.join("Users"));
    let unlocked = exchange_ok(
        bridge,
        serde_json::json!({"op": "list", "principal_id": ada}),
    )
    .await;
    assert_eq!(unlocked["status"], "ok", "{unlocked}");
    assert!(lock.is_file(), "Runtime restores its audit lock");
    assert_eq!(names(&data.join("Users")), users_before);
    bridge.shutdown().await.unwrap();
    println!("{reads} helper reads beside {saves} Runtime saves; none refused");
}

/// `device:<did>` uses the DID Runtime passed in. An unknown principal keeps
/// its own refusal. Neither opens the device key.
#[cfg(all(
    not(elastos_unsupported_os_check),
    any(
        target_os = "macos",
        all(
            target_os = "linux",
            any(target_arch = "x86_64", target_arch = "aarch64")
        )
    )
))]
#[tokio::test]
async fn object_helper_uses_the_runtime_did_and_names_an_unknown_principal() {
    let heavy = crate::test_support::enter_heavy_test().await;
    let (_hold, data) = helper_data_root();
    crate::auth::store_test_human_principal(&data, "person:local:ada");
    let key = data.join("identity/device.key");
    let key_before = std::fs::read(&key).unwrap();
    let (_, did) = elastos_identity::load_or_create_did(&data).unwrap();
    let object = spawn_object(
        &heavy,
        &_hold,
        &provider_binary("object-provider"),
        &data,
        &did,
    )
    .await;
    let bridge = object.bridge();
    let device_id = format!("device:{did}");
    let device = exchange_ok(
        bridge,
        serde_json::json!({"op": "list", "principal_id": device_id}),
    )
    .await;
    assert_eq!(device["status"], "ok", "{device}");
    let uri = device["data"]["uri"].as_str().unwrap_or("");
    assert!(
        uri.starts_with("localhost://Users/"),
        "device root: {device}"
    );
    assert_eq!(std::fs::read(&key).unwrap(), key_before);
    let unknown = exchange_ok(
        bridge,
        serde_json::json!({"op": "list", "principal_id": "person:local:missing"}),
    )
    .await;
    let text = unknown.to_string();
    assert_eq!(unknown["status"], "error", "{unknown}");
    assert!(
        text.contains("person:local:missing") && text.contains("has no stored record"),
        "{unknown}"
    );
    assert!(
        !text.contains("device.key") && !text.contains("Permission denied"),
        "{unknown}"
    );
    assert_eq!(std::fs::read(&key).unwrap(), key_before);
    bridge.shutdown().await.unwrap();
}

/// A root with a signed chain and activation stays listable in the object
/// helper, and `identity/device.key` keeps its exact bytes.
///
/// Falsifier: delete the `object_helper_process()` branch in
/// `load_authority_did` (elastos-identity store.rs, lines 297-299).
/// The test fails with "the object helper does not open identity/".
#[cfg(all(
    not(elastos_unsupported_os_check),
    any(
        target_os = "macos",
        all(
            target_os = "linux",
            any(target_arch = "x86_64", target_arch = "aarch64")
        )
    )
))]
#[tokio::test]
async fn object_helper_list_keeps_the_device_key_bytes() {
    let heavy = crate::test_support::enter_heavy_test().await;
    let (_hold, data) = helper_data_root();
    let ada = "person:local:ada";
    crate::auth::store_test_human_principal(&data, ada);
    let (auth_path, activation_path) = auth_record_paths(&data);
    assert!(auth_path.is_file(), "the root has a signed auth chain");
    assert!(
        activation_path.is_file(),
        "the root has an audit activation"
    );
    let key = data.join("identity/device.key");
    let key_before = std::fs::read(&key).unwrap();
    let (_, did) = elastos_identity::load_or_create_did(&data).unwrap();
    let object = spawn_object(
        &heavy,
        &_hold,
        &provider_binary("object-provider"),
        &data,
        &did,
    )
    .await;
    let answer = exchange_ok(
        object.bridge(),
        serde_json::json!({"op": "list", "principal_id": ada}),
    )
    .await;
    assert_eq!(answer["status"], "ok", "{answer}");
    assert_eq!(std::fs::read(&key).unwrap(), key_before);
    object.bridge().shutdown().await.unwrap();
}

/// A capsule storage root under `Users/self/<dir>` is a start-walk root. The
/// helper holds no grant list; its depth bound covers every folder below a
/// person's root. mkdir, move, copy, and archive
/// extraction that would land 16 folders below it are refused by name, and
/// Home still starts.
#[cfg(all(
    not(elastos_unsupported_os_check),
    any(
        target_os = "macos",
        all(
            target_os = "linux",
            any(target_arch = "x86_64", target_arch = "aarch64")
        )
    )
))]
#[tokio::test]
async fn fenced_object_refuses_a_capsule_storage_root_at_depth_16() {
    let heavy = crate::test_support::enter_heavy_test().await;
    use base64::Engine;
    let (_hold, data) = helper_data_root();
    let capsule = data.join("capsules/notes");
    std::fs::create_dir_all(&capsule).unwrap();
    std::fs::write(
        capsule.join("index.html"),
        "<!doctype html><title>Notes</title>",
    )
    .unwrap();
    std::fs::write(
        capsule.join("capsule.json"),
        serde_json::to_vec(&serde_json::json!({
            "schema": "elastos.capsule/v1",
            "name": "notes",
            "version": "0.1.0",
            "description": "Notes",
            "author": "elastos",
            "role": "app",
            "type": "data",
            "entrypoint": "index.html",
            "permissions": { "storage": ["localhost://Users/self/Notes/*"] }
        }))
        .unwrap(),
    )
    .unwrap();
    std::fs::write(
        data.join("components.json"),
        serde_json::to_vec(&serde_json::json!({
            "external": {
                "notes": { "install_path": "capsules/notes", "platforms": {} }
            },
            "capsules": {},
            "profiles": {}
        }))
        .unwrap(),
    )
    .unwrap();
    let grants = crate::api::capsule_inventory::read_active_storage_grants(&data)
        .unwrap_or_else(|err| panic!("grant read: {err}"));
    assert!(
        grants.iter().any(|grant| grant.contains("Notes")),
        "the fixture grant was not read: {grants:?}"
    );
    let principal = "person:local:ada";
    let protection = crate::auth::store_test_principal_root_protection(&data, principal);
    let root = protection.localhost_root;
    let notes = format!("{root}/Notes");
    let on_disk = |uri: &str| data.join(uri.trim_start_matches("localhost://"));
    let home_starts = |data: &std::path::Path| {
        crate::api::auth_gateway::verify_configured_principal_roots_ready(data)
            .unwrap_or_else(|err| panic!("Home did not start: {err:#}"));
    };
    let (_, did) = elastos_identity::load_or_create_did(&data).unwrap();
    let object = spawn_object(
        &heavy,
        &_hold,
        &provider_binary("object-provider"),
        &data,
        &did,
    )
    .await;
    let bridge = object.bridge();
    let kept = exchange_ok(
        bridge,
        serde_json::json!({
            "op": "mkdir",
            "principal_id": principal,
            "parent_uri": notes,
            "name": "kept"
        }),
    )
    .await;
    assert_eq!(kept["status"], "ok", "{kept}");
    home_starts(&data);

    let parent = format!(
        "{notes}/{}",
        (1..=15)
            .map(|n| format!("{n:02}"))
            .collect::<Vec<_>>()
            .join("/")
    );
    let deep = exchange_ok(
        bridge,
        serde_json::json!({
            "op": "mkdir",
            "principal_id": principal,
            "parent_uri": parent,
            "name": "16"
        }),
    )
    .await;
    assert_eq!(deep["status"], "error", "{deep}");
    let deep_message = deep["message"].as_str().unwrap_or("");
    assert!(
        deep_message.contains("more than 16 folders deep") && deep_message.contains("Notes"),
        "{deep}"
    );
    assert!(
        !on_disk(&format!("{parent}/16")).exists(),
        "mkdir wrote the deep folder"
    );
    home_starts(&data);

    let hold = format!("{root}/hold");
    std::fs::create_dir_all(on_disk(&format!(
        "{hold}/{}",
        (1..=15)
            .map(|n| format!("{n:02}"))
            .collect::<Vec<_>>()
            .join("/")
    )))
    .unwrap();
    home_starts(&data);
    let moved = exchange_ok(
        bridge,
        serde_json::json!({
            "op": "move",
            "principal_id": principal,
            "uri": hold,
            "target_parent_uri": notes
        }),
    )
    .await;
    assert_eq!(moved["status"], "error", "{moved}");
    let moved_message = moved["message"].as_str().unwrap_or("");
    assert!(
        moved_message.contains("more than 16 folders deep") && moved_message.contains("Notes"),
        "{moved}"
    );
    assert!(
        on_disk(&hold).is_dir(),
        "the refused move removed the source"
    );
    assert!(!on_disk(&format!("{notes}/hold")).exists());
    home_starts(&data);

    let copied = exchange_ok(
        bridge,
        serde_json::json!({
            "op": "copy",
            "principal_id": principal,
            "uri": hold,
            "target_parent_uri": notes
        }),
    )
    .await;
    assert_eq!(copied["status"], "error", "{copied}");
    let copied_message = copied["message"].as_str().unwrap_or("");
    assert!(
        copied_message.contains("more than 16 folders deep") && copied_message.contains("Notes"),
        "{copied}"
    );
    assert!(on_disk(&hold).is_dir());
    assert!(!on_disk(&format!("{notes}/hold")).exists());
    home_starts(&data);

    let mut archive = Vec::new();
    {
        let mut builder = tar::Builder::new(&mut archive);
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(tar::EntryType::Directory);
        header.set_mode(0o700);
        header.set_size(0);
        let entry = (1..=15)
            .map(|n| format!("{n:02}"))
            .collect::<Vec<_>>()
            .join("/");
        header.set_path(format!("{entry}/")).unwrap();
        header.set_cksum();
        builder.append(&header, std::io::empty()).unwrap();
        builder.finish().unwrap();
    }
    let tar_uri = format!("{notes}/deep.tar");
    let wrote = exchange_ok(
        bridge,
        serde_json::json!({
            "op": "write",
            "principal_id": principal,
            "uri": tar_uri,
            "data": base64::engine::general_purpose::STANDARD.encode(&archive)
        }),
    )
    .await;
    assert_eq!(wrote["status"], "ok", "{wrote}");
    let extracted = exchange_ok(
        bridge,
        serde_json::json!({
            "op": "extract_archive",
            "principal_id": principal,
            "uri": tar_uri
        }),
    )
    .await;
    assert_eq!(extracted["status"], "error", "{extracted}");
    let extracted_message = extracted["message"].as_str().unwrap_or("");
    assert!(
        extracted_message.contains("more than 16 folders deep")
            && extracted_message.contains("Notes"),
        "{extracted}"
    );
    assert!(
        !on_disk(&format!("{notes}/deep")).exists(),
        "extraction created the folder"
    );
    home_starts(&data);
    bridge.shutdown().await.unwrap();
}
