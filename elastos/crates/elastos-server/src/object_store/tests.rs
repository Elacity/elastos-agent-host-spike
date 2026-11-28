use super::*;
use elastos_common::localhost::rooted_localhost_fs_path;
use std::fs;

struct Fixture {
    home: tempfile::TempDir,
    protection: elastos_runtime::auth::PrincipalRootProtectionV1,
    key: [u8; 32],
    uri: String,
    path: std::path::PathBuf,
    auth_dir: std::path::PathBuf,
    saved_auth: std::path::PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let home = tempfile::tempdir().unwrap();
        let protection =
            auth::store_test_principal_root_protection(home.path(), "person:local:store");
        let key = auth::principal_root_data_key_from_protection(home.path(), &protection).unwrap();
        let uri = format!("{}/Documents/object.txt", protection.localhost_root);
        let path = rooted_localhost_fs_path(home.path(), &uri).unwrap();
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let auth_dir = auth::auth_state_path(home.path())
            .unwrap()
            .parent()
            .unwrap()
            .to_path_buf();
        let saved_auth = home.path().join("saved-auth");
        fs::rename(&auth_dir, &saved_auth).unwrap();
        // An existing non-directory refuses every Auth descendant, even for a
        // privileged test process. A missing Auth file could be recreated.
        fs::write(&auth_dir, b"Auth is inaccessible during byte operations").unwrap();
        assert!(auth::load_principal_root_protection(
            home.path(),
            &protection.principal_id,
            &protection.localhost_root
        )
        .is_err());
        Self {
            home,
            protection,
            key,
            uri,
            path,
            auth_dir,
            saved_auth,
        }
    }

    fn store(&self) -> ObjectStore<'_> {
        ObjectStore {
            data_dir: self.home.path(),
            path: &self.path,
            expected: PrincipalRootObjectExpectation {
                principal_id: &self.protection.principal_id,
                localhost_root: &self.protection.localhost_root,
                object_uri: &self.uri,
                data_key_id: Some(&self.protection.data_key_id),
            },
        }
    }

    fn existing_envelope(&self, plaintext: &[u8]) -> Vec<u8> {
        // The unchanged migration encoder is independent of the extracted writer.
        auth::encrypt_principal_root_object_bytes(
            &self.protection.principal_id,
            &self.protection.localhost_root,
            &self.uri,
            &self.protection,
            &self.key,
            plaintext,
        )
        .unwrap()
    }

    fn assert_auth_blocked(&self) {
        assert_eq!(
            fs::read(&self.auth_dir).unwrap(),
            b"Auth is inaccessible during byte operations"
        );
    }
}

#[test]
fn row_a_explicit_key_reads_and_writes_with_auth_inaccessible() {
    let fixture = Fixture::new();
    fs::write(
        &fixture.path,
        fixture.existing_envelope(b"existing envelope"),
    )
    .unwrap();
    let store = fixture.store();
    assert_eq!(
        store.open_protected().unwrap().read(&fixture.key).unwrap(),
        b"existing envelope"
    );
    assert_eq!(store.content_bound().unwrap(), 17);
    store
        .prepare_write(Some(&fixture.key), b"store envelope")
        .unwrap()
        .replace()
        .unwrap();
    let bytes = fs::read(&fixture.path).unwrap();
    assert_eq!(
        auth::decrypt_principal_root_object_envelope_bytes(&fixture.key, &store.expected, &bytes)
            .unwrap(),
        b"store envelope"
    );
    fixture.assert_auth_blocked();
    fs::remove_file(&fixture.auth_dir).unwrap();
    fs::rename(&fixture.saved_auth, &fixture.auth_dir).unwrap();
    assert_eq!(
        auth::read_principal_root_object(
            fixture.home.path(),
            &fixture.protection.principal_id,
            &fixture.protection.localhost_root,
            &fixture.uri,
            &fixture.path
        )
        .unwrap(),
        b"store envelope"
    );
}

fn wrong_binding_preserves_bytes(field: &str) {
    let fixture = Fixture::new();
    let bytes = fixture.existing_envelope(b"bound bytes");
    let mut expected = fixture.store().expected;
    let other_uri = format!("{}/Documents/other.txt", expected.localhost_root);
    match field {
        "principal" => expected.principal_id = "person:local:other",
        "root" => expected.localhost_root = "localhost://Users",
        "uri" => expected.object_uri = &other_uri,
        "key_id" => expected.data_key_id = Some("pdek:00000000000000000000000000000000"),
        _ => panic!("unknown binding field"),
    }
    // Keep the URI/path pair canonical and under its claimed root. The
    // envelope binding itself must refuse the copied file.
    let path = rooted_localhost_fs_path(fixture.home.path(), expected.object_uri).unwrap();
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, &bytes).unwrap();
    let store = ObjectStore {
        expected,
        path: &path,
        ..fixture.store()
    };
    assert!(
        store
            .open_protected()
            .and_then(|opened| opened.read(&fixture.key))
            .is_err(),
        "{field}"
    );
    assert!(store.check_legacy_plaintext(&bytes).is_err());
    assert_eq!(fs::read(path).unwrap(), bytes);
    fixture.assert_auth_blocked();
}

#[test]
fn row_b_wrong_principal_preserves_bytes() {
    wrong_binding_preserves_bytes("principal");
}
#[test]
fn row_b_wrong_root_preserves_bytes() {
    wrong_binding_preserves_bytes("root");
}
#[test]
fn row_b_wrong_uri_preserves_bytes() {
    wrong_binding_preserves_bytes("uri");
}
#[test]
fn row_b_wrong_key_id_preserves_bytes() {
    wrong_binding_preserves_bytes("key_id");
}

#[test]
fn row_b_wrong_key_bytes_preserve_file() {
    let fixture = Fixture::new();
    let bytes = fixture.existing_envelope(b"bound bytes");
    fs::write(&fixture.path, &bytes).unwrap();
    assert!(fixture
        .store()
        .open_protected()
        .unwrap()
        .read(&[99; 32])
        .is_err());
    assert!(fixture
        .store()
        .prepare_write(Some(&[99; 32]), b"wrong key")
        .is_err());
    assert!(fixture.store().prepare_write(None, b"missing key").is_err());
    assert_eq!(fs::read(&fixture.path).unwrap(), bytes);
    fixture.assert_auth_blocked();
}

#[cfg(unix)]
#[test]
fn row_b_symlinks_and_noncanonical_paths_preserve_bytes() {
    use std::os::unix::fs::symlink;
    let fixture = Fixture::new();
    let bytes = fixture.existing_envelope(b"symlink target");
    let outside = fixture.home.path().join("outside");
    fs::write(&outside, &bytes).unwrap();
    symlink(&outside, &fixture.path).unwrap();
    let assert_refused = || {
        let store = fixture.store();
        assert!(store.open_protected().is_err());
        assert!(store.read_plaintext().is_err());
        assert!(store.content_bound().is_err());
        assert!(store.legacy_plaintext().is_err());
        assert!(store
            .prepare_write(Some(&fixture.key), b"replace")
            .and_then(|write| write.replace())
            .is_err());
        assert!(store
            .prepare_write(Some(&fixture.key), b"create")
            .and_then(|write| write.create())
            .is_err());
    };
    assert_refused();
    assert!(fs::symlink_metadata(&fixture.path)
        .unwrap()
        .file_type()
        .is_symlink());
    fs::remove_file(&fixture.path).unwrap();
    let parent = fixture.path.parent().unwrap();
    fs::remove_dir(parent).unwrap();
    let other_dir = fixture.home.path().join("other-dir");
    fs::create_dir(&other_dir).unwrap();
    fs::write(other_dir.join("object.txt"), &bytes).unwrap();
    symlink(&other_dir, parent).unwrap();
    assert_refused();
    assert_eq!(fs::read(other_dir.join("object.txt")).unwrap(), bytes);
    let store = ObjectStore {
        path: &outside,
        ..fixture.store()
    };
    assert!(store
        .prepare_write(Some(&fixture.key), b"wrong path")
        .unwrap()
        .replace()
        .is_err());
    assert_eq!(fs::read(outside).unwrap(), bytes);
}

#[test]
fn row_c_two_creates_keep_the_first_file() {
    let fixture = Fixture::new();
    let store = fixture.store();
    store
        .prepare_write(Some(&fixture.key), b"first")
        .unwrap()
        .create()
        .unwrap();
    let first = fs::read(&fixture.path).unwrap();
    assert!(store
        .prepare_write(Some(&fixture.key), b"second")
        .unwrap()
        .create()
        .is_err());
    assert_eq!(fs::read(&fixture.path).unwrap(), first);
    assert_eq!(
        store.open_protected().unwrap().read(&fixture.key).unwrap(),
        b"first"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&fixture.path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    fixture.assert_auth_blocked();
}

#[test]
fn legacy_plaintext_and_metadata_keep_the_existing_limits() {
    let fixture = Fixture::new();
    let store = fixture.store();
    fs::write(&fixture.path, b"legacy").unwrap();
    let bytes = store.legacy_plaintext().unwrap();
    store.check_legacy_plaintext(&bytes).unwrap();
    assert_eq!(store.content_bound().unwrap(), 6);
    store
        .prepare_write(Some(&fixture.key), &bytes)
        .unwrap()
        .replace()
        .unwrap();
    let sealed = fs::read(&fixture.path).unwrap();
    assert!(store.check_legacy_plaintext(&sealed).is_err());
    assert_eq!(
        store.open_protected().unwrap().read(&fixture.key).unwrap(),
        bytes
    );
    let file = File::create(&fixture.path).unwrap();
    file.set_len(auth::MAX_MIGRATION_OBJECT_BYTES + 1).unwrap();
    assert!(store
        .legacy_plaintext()
        .unwrap_err()
        .to_string()
        .contains("larger than 16 MiB"));
    assert_eq!(
        fs::metadata(&fixture.path).unwrap().len(),
        auth::MAX_MIGRATION_OBJECT_BYTES + 1
    );
    fixture.assert_auth_blocked();
}

#[test]
fn unprotected_bytes_stay_plaintext_and_create_stays_exclusive() {
    let fixture = Fixture::new();
    let mut store = fixture.store();
    store.expected.data_key_id = None;
    store
        .prepare_write(None, b"plain")
        .unwrap()
        .create()
        .unwrap();
    assert_eq!(store.read_plaintext().unwrap(), b"plain");
    assert!(store
        .prepare_write(None, b"collision")
        .unwrap()
        .create()
        .is_err());
    assert_eq!(fs::read(&fixture.path).unwrap(), b"plain");
    store
        .prepare_write(None, b"replaced")
        .unwrap()
        .replace()
        .unwrap();
    assert_eq!(store.read_plaintext().unwrap(), b"replaced");
    fixture.assert_auth_blocked();
}
