//! The Home process of a managed install refuses every key-file reader. The
//! refusal is process-wide and permanent, so check it in a process of its own.
use crate::{
    api::model_provider_config, auth, auth_state_files, protected_content_config, publisher_key,
    shares,
};
use std::{fs, os::unix::fs::DirBuilderExt, path::Path, process::Command};

const CHILD: &str = "ELASTOS_TEST_KEY_FREE_HOME";
const REFUSED: &str = "Runtime holds this Home's keys. Home does not open a key file.";

#[test]
fn managed_home_refuses_every_key_file_reader() {
    let Some(root) = std::env::var_os(CHILD) else {
        let dir = tempfile::tempdir().unwrap();
        // Every key exists and is readable, so only the refusal can stop Home.
        let did = elastos_identity::load_or_create_did(dir.path()).unwrap().1;
        for (path, _) in readers() {
            if path == "identity/device.key" {
                continue; // The identity made above.
            }
            let path = dir.path().join(path);
            // Saved service keys need folders that only this person can open.
            fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(path.parent().unwrap())
                .unwrap();
            // Share and publisher keys are stored as text, the others as bytes.
            let text = path.ends_with("signing.key");
            let key = if text {
                "07".repeat(32).into_bytes()
            } else {
                vec![7; 32]
            };
            fs::write(&path, key).unwrap();
            fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o600))
                .unwrap();
        }
        fs::write(dir.path().join("did"), did).unwrap();
        let output = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "managed_tests::key_free_home::managed_home_refuses_every_key_file_reader",
                "--nocapture",
            ])
            .env(CHILD, dir.path())
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && text.contains("1 passed"),
            "{text}{}",
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    };
    let root = Path::new(&root);
    let did = fs::read_to_string(root.join("did")).unwrap();
    // The control: each reader reaches its file before the refusal is set.
    for (path, read) in readers() {
        read(root).unwrap_or_else(|error| panic!("{path}: {error}"));
    }
    elastos_identity::enter_managed_home();
    assert!(elastos_identity::load_authority_did(root).is_err());
    elastos_identity::install_managed_home_did(&did).unwrap();
    assert!(elastos_identity::install_managed_home_did(&did).is_err());
    for (path, read) in readers() {
        assert!(read(root).unwrap_err().contains(REFUSED), "{path}");
    }
    assert_eq!(
        crate::collaboration_profile_authority::load_existing_device_did(root).unwrap(),
        Some(did.clone())
    );
    let new_key = root.join("custody/new.key");
    assert!(protected_content_config::create_policy_authority_key(&new_key).is_err());
    assert!(!new_key.exists());
    // Checks still know who signed. Home only does not open the key.
    assert_eq!(elastos_identity::load_authority_did(root).unwrap().1, did);
    assert_eq!(
        elastos_identity::store::load_optional_existing_did(root).unwrap(),
        Some(did)
    );
    let state = root.join("ElastOS/System/Auth/auth-state.json");
    let error = auth_state_files::write_secret_bytes_atomic(&state, b"{}").unwrap_err();
    assert!(format!("{error:#}").contains(REFUSED));
    assert!(!state.exists());
}

type Reader = fn(&Path) -> Result<(), String>;

fn text<T>(result: anyhow::Result<T>) -> Result<(), String> {
    result.map(drop).map_err(|error| format!("{error:#}"))
}

fn readers() -> [(&'static str, Reader); 10] {
    [
        ("unused/existing.key", |root| {
            text(elastos_identity::load_existing_device_key(root))
        }),
        ("unused/created.key", |root| {
            text(elastos_identity::load_or_create_did(root))
        }),
        ("shares/signing.key", |root| {
            text(shares::load_or_create_share_key_at(
                &root.join("shares/signing.key"),
            ))
        }),
        ("publisher/signing.key", |root| {
            text(publisher_key::open_publisher_key(root))
        }),
        ("custody/policy-authority.key", |root| {
            text(protected_content_config::read_policy_authority_key(
                &root.join("custody/policy-authority.key"),
            ))
        }),
        ("ElastOS/System/Auth/recovery-archive.key", |root| {
            text(auth::recovery_archive_custody::load_or_create_recovery_archive_key(root))
        }),
        ("identity/device.key", |root| {
            text(crate::collaboration_profile_authority::load_existing_device_signing_key(root))
        }),
        ("providers/model-provider/secrets/model_hosted-a", |root| {
            text(model_provider_config::read_hosted_secret(
                root,
                "model:hosted-a",
            ))
        }),
        ("providers/model-provider/secrets/new", |root| {
            text(model_provider_config::write_hosted_secret(
                root,
                "model:hosted-b",
                "k",
            ))
        }),
        ("other/secret.key", |root| {
            text(auth_state_files::open_secret_key(
                &root.join("other/secret.key"),
            ))
        }),
    ]
}

/// True for the name of a file that holds a key or a saved service secret.
fn names_a_secret_file(literal: &str) -> bool {
    if literal.contains(' ') {
        return false; // A sentence, not a path.
    }
    let name = literal.rsplit('/').next().unwrap_or("");
    [
        ".key",
        "key.enc",
        "key.hex",
        ".pem",
        "signing-key.json",
        "profile-authority.json",
    ]
    .iter()
    .any(|end| name.ends_with(end))
        || matches!(name, "signing_key" | "credentials.json" | "secrets")
}

// Shipped code can name a secret file only where this list says why Home of a
// managed install does not read it there. A new place fails until it is listed.
#[test]
fn every_place_that_names_a_secret_file_is_listed() {
    // GUARDED: the function that opens it calls ensure_key_access first.
    // SEALED: the file is encrypted, and Home refuses to load the key for it.
    // PRESENCE: only asks whether the file is there. RUNTIME: only the process
    // that holds the keys, a helper or a typed command runs this code.
    let listed: &[(&str, &str, &str)] = &[
        (
            "elastos-identity/src/store_files.rs",
            "credentials.json",
            "GUARDED",
        ),
        // Both open only with a data key that the recovery key unlocks.
        (
            "elastos-server/src/agent_signing_key.rs",
            "{localhost_root}/.AppData/ElastOS/Agent/signing-key.json",
            "SEALED",
        ),
        (
            "elastos-server/src/collaboration_profile_authority.rs",
            "{localhost_root}/.AppData/ElastOS/Profile/profile-authority.json",
            "SEALED",
        ),
        // store.rs reads through IdentityFiles in store_files.rs, which refuses.
        ("elastos-identity/src/store.rs", "device.key", "PRESENCE"),
        (
            "elastos-identity/src/store.rs",
            "credentials.json",
            "PRESENCE",
        ),
        (
            "elastos-identity/src/store_files.rs",
            "device.key",
            "GUARDED",
        ),
        ("elastos-tls/src/lib.rs", "ca.key", "RUNTIME"),
        ("elastos-tls/src/lib.rs", "ca.pem", "RUNTIME"),
        ("elastos-tls/src/lib.rs", "tls.key", "RUNTIME"),
        ("elastos-tls/src/lib.rs", "tls.pem", "RUNTIME"),
        ("elastos-server/src/auth.rs", "key.enc", "PRESENCE"),
        ("elastos-server/src/auth/reads.rs", "key.enc", "PRESENCE"),
        (
            "elastos-server/src/auth/recovery_archive_custody.rs",
            "key.enc",
            "GUARDED",
        ),
        (
            "elastos-server/src/api/home_lock_gateway.rs",
            "key.enc",
            "PRESENCE",
        ),
        // auth.rs only builds the path. recovery_archive_custody opens it.
        (
            "elastos-server/src/auth.rs",
            "recovery-archive.key",
            "PRESENCE",
        ),
        (
            "elastos-server/src/auth_state_files.rs",
            "recovery-archive.key",
            "GUARDED",
        ),
        (
            "elastos-runtime/src/capability/manager.rs",
            "signing_key",
            "RUNTIME",
        ),
        (
            "elastos-runtime/src/provider/path_allow.rs",
            "device.key",
            "RUNTIME",
        ),
        (
            "elastos-server/src/api/home_lock_gateway.rs",
            "recovery-archive.key",
            "PRESENCE",
        ),
        (
            "elastos-server/src/api/model_provider_config.rs",
            "secrets",
            "GUARDED",
        ),
        (
            "elastos-server/src/api/server.rs",
            "identity/device.key",
            "PRESENCE",
        ),
        (
            "elastos-server/src/auth_state_files.rs",
            "ElastOS/System/Auth/recovery-archive.key",
            "PRESENCE",
        ),
        (
            "elastos-server/src/auth_state_files.rs",
            "device.key",
            "PRESENCE",
        ),
        (
            "elastos-server/src/collaboration_profile_authority.rs",
            "device.key",
            "GUARDED",
        ),
        (
            "elastos-server/src/custody_pool_setup.rs",
            "policy-authority.key",
            "PRESENCE",
        ),
        ("elastos-server/src/home_cmd.rs", "device.key", "PRESENCE"),
        (
            "elastos-server/src/publisher_key.rs",
            "signing.key",
            "GUARDED",
        ),
        ("elastos-server/src/room_cmd.rs", "device.key", "RUNTIME"),
        ("elastos-server/src/shares.rs", "signing.key", "GUARDED"),
        ("elastos-server/src/trust_cmd.rs", "private.key", "RUNTIME"),
        ("elastos-server/src/trust_cmd.rs", "public.key", "RUNTIME"),
    ];
    let mut found = std::collections::BTreeSet::new();
    let mut sources = crate::start_census_tests::production_sources();
    // The start lists do not cover these two, and both name keys.
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    for file in [
        "elastos-identity/src/lib.rs",
        "elastos-identity/src/store.rs",
        "elastos-identity/src/store_files.rs",
        "elastos-identity/src/webauthn.rs",
        "elastos-tls/src/lib.rs",
    ] {
        let text = fs::read_to_string(crates.join(file)).unwrap();
        let text = crate::start_census_tests::without_test_items(&text);
        sources.insert(file.into(), text);
    }
    for (file, source) in sources {
        for line in source
            .lines()
            .filter(|line| !line.trim_start().starts_with("//"))
        {
            for literal in line.split('"').skip(1).step_by(2) {
                if names_a_secret_file(literal) {
                    found.insert((file.clone(), literal.to_owned()));
                }
            }
        }
        // The list cannot go stale: a guarded file still has its guard.
        if listed
            .iter()
            .any(|(listed, _, why)| *listed == file && *why == "GUARDED")
        {
            assert!(
                source.contains("ensure_key_access()?"),
                "{file} lost its guard"
            );
        }
    }
    let expected = listed
        .iter()
        .map(|(file, name, _)| (file.to_string(), name.to_string()))
        .collect();
    assert_eq!(found, expected);
}

// Part 1 checked the owner on a registry that only a test used. The page
// server's own sessions have no owner, on an ordinary Home as well. That is
// right as long as only `elastos serve` reads one: a managed install refuses
// `serve`. A new reader of a session's owner must come past this test.
#[test]
fn only_the_standalone_server_reads_a_session_owner() {
    let sources = crate::start_census_tests::production_sources();
    let readers: Vec<_> = sources
        .iter()
        .filter(|(_, source)| {
            source.contains("session.owner.") || source.contains("session.owner)")
        })
        .map(|(file, _)| file.as_str())
        .collect();
    assert_eq!(readers, ["elastos-server/src/api/handlers/identity.rs"]);
    let page_server = &sources["elastos-server/src/api/gateway_local_control.rs"];
    assert!(page_server.contains("SessionRegistry::new("));
    assert!(!page_server.contains("set_default_owner"));
    assert!(
        !page_server.contains("handlers::identity"),
        "it now serves an owner's page"
    );
    let standalone = &sources["elastos-server/src/api/server.rs"];
    assert!(standalone.contains("identity"));
}
