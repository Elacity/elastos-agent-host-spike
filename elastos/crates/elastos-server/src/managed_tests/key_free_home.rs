//! The Home process of a managed install refuses every key-file reader. The
//! refusal is process-wide and permanent, so check it in a process of its own.
use crate::{auth, auth_state_files, protected_content_config, publisher_key, shares};
use std::{fs, path::Path, process::Command};

const CHILD: &str = "ELASTOS_TEST_KEY_FREE_HOME";
const REFUSED: &str = "Runtime holds this Home's keys. Home does not open a key file.";

#[test]
fn managed_home_refuses_every_key_file_reader() {
    let Some(root) = std::env::var_os(CHILD) else {
        let dir = tempfile::tempdir().unwrap();
        // Every key exists and is readable, so only the refusal can stop Home.
        let did = elastos_identity::load_or_create_did(dir.path()).unwrap().1;
        for (path, _) in readers() {
            let path = dir.path().join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, [7; 32]).unwrap();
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
            "{text}"
        );
        return;
    };
    let root = Path::new(&root);
    let did = fs::read_to_string(root.join("did")).unwrap();
    // The control: each reader reaches its file before the refusal is set.
    for (path, read) in readers() {
        let error = read(root).err().unwrap_or_default();
        assert!(!error.contains(REFUSED), "{path}: {error}");
    }
    elastos_identity::enter_managed_home();
    assert!(elastos_identity::load_authority_did(root).is_err());
    elastos_identity::install_managed_home_did(&did).unwrap();
    assert!(elastos_identity::install_managed_home_did(&did).is_err());
    for (path, read) in readers() {
        assert!(read(root).unwrap_err().contains(REFUSED), "{path}");
    }
    // Checks still know who signed. Only the key is out of reach.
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

fn readers() -> [(&'static str, Reader); 7] {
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
        ("other/secret.key", |root| {
            text(auth_state_files::open_secret_key(
                &root.join("other/secret.key"),
            ))
        }),
    ]
}
