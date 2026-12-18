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

fn guard_refusal(label: &str, result: anyhow::Result<()>, marker: &str) {
    let message = match result {
        Ok(()) => panic!("{label} accepted a path the guard must refuse"),
        Err(error) => format!("{error:#}"),
    };
    assert!(
        message.contains(marker),
        "{label} opened the path before the guard: {message}"
    );
    assert!(
        !message.contains("failed to read")
            && !message.contains("failed to inspect")
            && !message.contains("must be a regular file"),
        "{label} opened the path before the guard: {message}"
    );
}

fn refuse_each_read(store: &ObjectStore<'_>, marker: &str) {
    let checks = [
        ("read_plaintext", store.read_plaintext().map(|_| ())),
        ("open_protected", store.open_protected().map(|_| ())),
        ("content_bound", store.content_bound().map(|_| ())),
        ("legacy_plaintext", store.legacy_plaintext().map(|_| ())),
    ];
    let mut missed = Vec::new();
    for (label, result) in checks {
        let message = match result {
            Ok(()) => "accepted a path the guard must refuse".to_string(),
            Err(error) => format!("{error:#}"),
        };
        if !message.contains(marker)
            || message.contains("failed to read")
            || message.contains("failed to inspect")
            || message.contains("must be a regular file")
        {
            missed.push(format!("{label}: {message}"));
        }
    }
    assert!(
        missed.is_empty(),
        "opened the path before the guard:\n{}",
        missed.join("\n")
    );
}

/// The leaf is a directory, so an open that runs first returns "must be a
/// regular file". A symlinked parent must be refused before that open.
#[test]
fn row_reads_refuse_symlink_parent_before_open() {
    use std::os::unix::fs::symlink;
    let fixture = Fixture::new();
    let parent = fixture.path.parent().unwrap().to_path_buf();
    fs::remove_dir(&parent).unwrap();
    let other_dir = fixture.home.path().join("other-dir");
    fs::create_dir(&other_dir).unwrap();
    fs::create_dir(other_dir.join(fixture.path.file_name().unwrap())).unwrap();
    symlink(&other_dir, &parent).unwrap();
    refuse_each_read(
        &fixture.store(),
        "principal-root object path rejects symlink components",
    );
    assert!(fs::symlink_metadata(&parent)
        .unwrap()
        .file_type()
        .is_symlink());
    assert!(other_dir
        .join(fixture.path.file_name().unwrap())
        .metadata()
        .unwrap()
        .is_dir());
    fixture.assert_auth_blocked();
}

/// The old reader opened the path it was given. A recovery backup and a media
/// source are regular files that are not the URI's lexical path. Writes still
/// require that path. This row goes red if reads start refusing the mismatch.
#[test]
fn row_reads_open_a_noncanonical_file_and_writes_refuse_it() {
    let fixture = Fixture::new();
    let outside = fixture.home.path().join("outside-object");
    let bytes = fixture.existing_envelope(b"backup bytes");
    fs::write(&outside, &bytes).unwrap();
    let store = ObjectStore {
        path: &outside,
        ..fixture.store()
    };
    assert_eq!(store.read_plaintext().unwrap(), bytes);
    assert_eq!(
        store.open_protected().unwrap().read(&fixture.key).unwrap(),
        b"backup bytes"
    );
    assert!(store.content_bound().is_ok());
    assert_eq!(store.legacy_plaintext().unwrap(), bytes);
    guard_refusal(
        "replace",
        store
            .prepare_write(Some(&fixture.key), b"overwrite")
            .unwrap()
            .replace(),
        "principal-root object path does not match its canonical URI path",
    );
    guard_refusal(
        "create",
        store
            .prepare_write(Some(&fixture.key), b"create")
            .unwrap()
            .create(),
        "principal-root object path does not match its canonical URI path",
    );
    assert_eq!(fs::read(&outside).unwrap(), bytes);
    fixture.assert_auth_blocked();
}

/// `object_uri_is_under_root` accepts a `..` segment. The read must still
/// refuse that URI by the canonical-path error, before any open.
#[test]
fn row_reads_refuse_dotdot_uri_before_open() {
    let fixture = Fixture::new();
    let traversal = format!("{}/../other/secret.txt", fixture.protection.localhost_root);
    let secret = fixture.home.path().join("other-secret.txt");
    let bytes = b"traversal-secret".to_vec();
    fs::write(&secret, &bytes).unwrap();
    let mut expected = fixture.store().expected;
    expected.object_uri = &traversal;
    let store = ObjectStore {
        data_dir: fixture.home.path(),
        path: &secret,
        expected,
    };
    assert!(auth::object_uri_is_under_root(
        store.expected.localhost_root,
        store.expected.object_uri
    ));
    assert!(elastos_common::localhost::rooted_localhost_fs_path(
        store.data_dir,
        store.expected.object_uri
    )
    .is_none());
    refuse_each_read(
        &store,
        "principal-root object URI has no canonical filesystem path",
    );
    assert_eq!(fs::read(&secret).unwrap(), bytes);
    fixture.assert_auth_blocked();
}

/// The path is under `data_dir` but is not the URI's lexical file, and its
/// parent is a symlink. The mismatch must not skip the parent check, and
/// nothing at the link target is read.
#[test]
fn row_reads_refuse_noncanonical_symlink_parent_before_open() {
    use std::os::unix::fs::symlink;
    let fixture = Fixture::new();
    let bytes = b"symlink-parent-secret".to_vec();
    let real_dir = fixture.home.path().join("real-dir");
    fs::create_dir(&real_dir).unwrap();
    let secret = real_dir.join("secret.txt");
    fs::write(&secret, &bytes).unwrap();
    let link_parent = fixture.home.path().join("link-parent");
    symlink(&real_dir, &link_parent).unwrap();
    let path = link_parent.join("secret.txt");
    assert!(path.starts_with(fixture.home.path()));
    assert_ne!(path, fixture.path);
    assert!(
        auth::validate_principal_root_object_path(fixture.home.path(), &fixture.uri, &path)
            .is_err()
    );
    let store = ObjectStore {
        path: &path,
        ..fixture.store()
    };
    refuse_each_read(
        &store,
        "principal-root object path rejects symlink components",
    );
    assert_eq!(fs::read(&secret).unwrap(), bytes);
    assert!(fs::symlink_metadata(&link_parent)
        .unwrap()
        .file_type()
        .is_symlink());
    fixture.assert_auth_blocked();
}

/// Canonical filesystem path of a URI outside this principal root. Deleting
/// the root-containment check lets the reads return the file.
#[test]
fn row_canonical_path_outside_principal_root_is_refused() {
    let fixture = Fixture::new();
    let object_uri = "localhost://Users/other/Documents/object.txt".to_string();
    let path = rooted_localhost_fs_path(fixture.home.path(), &object_uri).unwrap();
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let bytes = b"kept-bytes".to_vec();
    fs::write(&path, &bytes).unwrap();
    let store = ObjectStore {
        data_dir: fixture.home.path(),
        path: &path,
        expected: PrincipalRootObjectExpectation {
            principal_id: &fixture.protection.principal_id,
            localhost_root: &fixture.protection.localhost_root,
            object_uri: &object_uri,
            data_key_id: Some(&fixture.protection.data_key_id),
        },
    };
    assert!(!auth::object_uri_is_under_root(
        store.expected.localhost_root,
        store.expected.object_uri
    ));
    let principal_root =
        rooted_localhost_fs_path(fixture.home.path(), store.expected.localhost_root).unwrap();
    let canonical = fs::canonicalize(&path).unwrap();
    let canonical_root = fs::canonicalize(&principal_root).unwrap();
    assert!(
        !canonical.starts_with(&canonical_root),
        "canonical path {} escapes principal root {}",
        canonical.display(),
        canonical_root.display()
    );
    refuse_each_read(&store, "outside the principal root");
    guard_refusal(
        "replace",
        store
            .prepare_write(Some(&fixture.key), b"overwrite")
            .unwrap()
            .replace(),
        "outside the principal root",
    );
    guard_refusal(
        "create",
        store
            .prepare_write(Some(&fixture.key), b"create")
            .unwrap()
            .create(),
        "outside the principal root",
    );
    assert_eq!(fs::read(&path).unwrap(), bytes);
    fixture.assert_auth_blocked();
}

#[test]
fn bounded_protected_read_caps_before_decrypt_and_after_growth() {
    use std::io::Write;
    let fixture = Fixture::new();
    let envelope = fixture.existing_envelope(b"small authenticated document");
    fs::write(&fixture.path, &envelope).unwrap();
    let store = fixture.store();
    let cap = envelope.len() as u64;
    assert!(store
        .open_protected_bounded(cap - 1)
        .err()
        .unwrap()
        .to_string()
        .contains("protected object exceeds size limit"));
    assert_eq!(
        store
            .open_protected_bounded(cap)
            .unwrap()
            .read(&fixture.key)
            .unwrap(),
        b"small authenticated document"
    );
    let held = store.open_protected_bounded(cap).unwrap();
    fs::OpenOptions::new()
        .append(true)
        .open(&fixture.path)
        .unwrap()
        .write_all(&vec![b'x'; 256 * 1024])
        .unwrap();
    assert!(held
        .read(&fixture.key)
        .unwrap_err()
        .to_string()
        .contains("protected object exceeds size limit"));
    fixture.assert_auth_blocked();
}

#[test]
fn confined_read_encrypts_only_bounded_legacy_plaintext_without_auth() {
    let f = Fixture::new();
    let p = &f.protection;
    let mut context = LibraryContext::from_envelope(&serde_json::json!({
    "principal_id":p.principal_id, "_runtime_object_authority":{
        "schema":"elastos.object-authority/v1", "version":1, "principal_id":p.principal_id,
        "root":p.localhost_root, "access":{"mode":"protected","data_key_id":p.data_key_id}
    }}))
    .unwrap();
    context
        .authority
        .bind(Some(zeroize::Zeroizing::new(f.key)))
        .unwrap();
    let read = || {
        context
            .store
            .read_file(f.home.path(), &context.authority, &f.uri, &f.path)
    };
    fs::write(&f.path, b"legacy").unwrap();
    assert_eq!(read().unwrap(), b"legacy");
    let sealed = fs::read(&f.path).unwrap();
    assert_eq!(
        f.store().open_protected().unwrap().read(&f.key).unwrap(),
        b"legacy"
    );
    assert_eq!(read().unwrap(), b"legacy");
    assert_eq!(fs::read(&f.path).unwrap(), sealed);
    let mut damaged: serde_json::Value = serde_json::from_slice(&sealed).unwrap();
    damaged["ciphertext"] = serde_json::json!("damaged");
    let damaged = serde_json::to_vec(&damaged).unwrap();
    fs::write(&f.path, &damaged).unwrap();
    assert!(read().is_err());
    assert_eq!(fs::read(&f.path).unwrap(), damaged);
    let file = File::create(&f.path).unwrap();
    file.set_len(auth::MAX_MIGRATION_OBJECT_BYTES + 1).unwrap();
    assert!(read().is_err());
    assert_eq!(
        fs::metadata(&f.path).unwrap().len(),
        auth::MAX_MIGRATION_OBJECT_BYTES + 1
    );
    f.assert_auth_blocked();
}
