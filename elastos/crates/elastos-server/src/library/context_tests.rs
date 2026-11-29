use super::*;
use crate::auth::{r4_fixture, PrincipalKind, PrincipalRootObjectExpectation};
use crate::object_authority::ObjectAuthorityV1;
use crate::object_store::{LibraryObjectStore, ObjectStore};

struct ExplicitStore;

impl LibraryObjectStore for ExplicitStore {
    fn guard_target(&self, _: &Path, _: &ObjectAuthorityV1) -> anyhow::Result<()> {
        Ok(())
    }

    fn read_file(
        &self,
        data_dir: &Path,
        authority: &ObjectAuthorityV1,
        uri: &str,
        path: &Path,
    ) -> anyhow::Result<Vec<u8>> {
        self.read(data_dir, authority, uri, path)
    }

    fn read(
        &self,
        data_dir: &Path,
        authority: &ObjectAuthorityV1,
        uri: &str,
        path: &Path,
    ) -> anyhow::Result<Vec<u8>> {
        let access = authority.content_access(None)?;
        ObjectStore {
            data_dir,
            path,
            expected: PrincipalRootObjectExpectation {
                principal_id: access.authority().principal_id(),
                localhost_root: access.authority().root(),
                object_uri: uri,
                data_key_id: None,
            },
        }
        .read_plaintext()
    }

    fn write(
        &self,
        data_dir: &Path,
        authority: &ObjectAuthorityV1,
        uri: &str,
        path: &Path,
        bytes: &[u8],
        create_only: bool,
    ) -> anyhow::Result<()> {
        let access = authority.content_access(None)?;
        let store = ObjectStore {
            data_dir,
            path,
            expected: PrincipalRootObjectExpectation {
                principal_id: access.authority().principal_id(),
                localhost_root: access.authority().root(),
                object_uri: uri,
                data_key_id: None,
            },
        };
        let write = store.prepare_write(None, bytes)?;
        if create_only {
            write.create()
        } else {
            write.replace()
        }
    }
}

/// Refuses the target guard and all content, so only a path that runs
/// neither (link inspection) can pass with it.
struct GuardRefusingStore;

impl LibraryObjectStore for GuardRefusingStore {
    fn guard_target(&self, _: &Path, _: &ObjectAuthorityV1) -> anyhow::Result<()> {
        bail!("the target guard ran")
    }

    fn read_file(
        &self,
        _: &Path,
        _: &ObjectAuthorityV1,
        _: &str,
        _: &Path,
    ) -> anyhow::Result<Vec<u8>> {
        bail!("content was read")
    }

    fn read(&self, _: &Path, _: &ObjectAuthorityV1, _: &str, _: &Path) -> anyhow::Result<Vec<u8>> {
        bail!("content was read")
    }

    fn write(
        &self,
        _: &Path,
        _: &ObjectAuthorityV1,
        _: &str,
        _: &Path,
        _: &[u8],
        _: bool,
    ) -> anyhow::Result<()> {
        bail!("content was written")
    }
}

fn supplied(principal_id: &str, root: &str) -> LibraryContext<'static> {
    LibraryContext {
        authority: ObjectAuthorityV1::from_request(&json!({
            "principal_id": principal_id,
            "_runtime_object_authority": {
                "schema": "elastos.object-authority/v1", "version": 1,
                "principal_id": principal_id, "root": root,
                "access": { "mode": "stored_unprotected" }
            }
        }))
        .unwrap(),
        store: &ExplicitStore,
    }
}

fn seed(data_dir: &Path, uri: &str, bytes: &[u8]) -> PathBuf {
    let path = rooted_localhost_fs_path(data_dir, uri).unwrap();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, bytes).unwrap();
    path
}

fn run(data_dir: &Path, context: &LibraryContext<'_>, mut request: Value) -> Value {
    request["principal_id"] = json!(context.principal_id());
    handle_library_request_in_context(data_dir, context, serde_json::from_value(request).unwrap())
        .unwrap()
}

#[test]
fn row_a_list_and_trash_use_injected_stored_roots_without_auth() {
    for kind in [PrincipalKind::Human, PrincipalKind::Agent] {
        let dir = tempfile::tempdir().unwrap();
        r4_fixture::store(dir.path(), kind);
        let principal = r4_fixture::principal_id(kind);
        if kind == PrincipalKind::Human {
            r4_fixture::set_kind(
                dir.path(),
                principal,
                kind,
                "localhost://Users/stored-human-root",
            );
        }
        let admitted = LibraryContext::existing(dir.path(), principal).unwrap();
        let context = supplied(principal, admitted.root());
        let source = format!("{}/Documents/kept.txt", context.root());
        seed(dir.path(), &source, b"stored root bytes");
        let decoy = seed(
            dir.path(),
            &format!(
                "{}/.Trash/decoy.txt",
                crate::auth::principal_localhost_root(principal)
            ),
            b"ID-derived decoy",
        );
        assert!(!decoy.starts_with(rooted_localhost_fs_path(dir.path(), context.root()).unwrap()));
        // The provider has already admitted the stored root. Library cannot
        // reopen Auth: every child lookup beneath this regular file fails.
        let auth = dir.path().join("ElastOS/System/Auth");
        std::fs::remove_dir_all(&auth).unwrap();
        std::fs::write(&auth, b"Auth unavailable to Library").unwrap();
        assert!(
            crate::auth::ResolvedPrincipalRoot::resolve(dir.path(), dir.path(), principal).is_err()
        );
        let roots = run(dir.path(), &context, json!({"op":"roots"}));
        assert_eq!(roots["roots"][0]["uri"], context.root());
        let list = run(
            dir.path(),
            &context,
            json!({"op":"list", "uri":format!("{}/Documents",context.root())}),
        );
        assert_eq!(list["objects"][0]["uri"], source);
        assert_eq!(list["objects"][0]["size"], 17);
        let stat = run(dir.path(), &context, json!({"op":"stat", "uri":source}));
        assert_eq!(stat["object"]["size"], 17);
        for op in ["read", "download"] {
            let read = run(dir.path(), &context, json!({"op":op, "uri":source}));
            assert_eq!(
                base64::engine::general_purpose::STANDARD
                    .decode(read["data"].as_str().unwrap())
                    .unwrap(),
                b"stored root bytes"
            );
        }
        let documents = format!("{}/Documents", context.root());
        let copies = format!("{documents}/copies");
        run(
            dir.path(),
            &context,
            json!({"op":"mkdir", "parent_uri":documents, "name":"copies"}),
        );
        let copied = run(
            dir.path(),
            &context,
            json!({"op":"copy", "uri":source, "target_parent_uri":copies}),
        );
        let renamed = run(
            dir.path(),
            &context,
            json!({"op":"rename", "uri":copied["object"]["uri"], "name":"renamed.txt"}),
        );
        let moved = run(
            dir.path(),
            &context,
            json!({"op":"move", "uri":renamed["object"]["uri"], "target_parent_uri":documents}),
        );
        run(
            dir.path(),
            &context,
            json!({"op":"write", "uri":moved["object"]["uri"], "data":"bmV3"}),
        );
        let deleted = run(
            dir.path(),
            &context,
            json!({"op":"trash", "uri":moved["object"]["uri"]}),
        );
        run(
            dir.path(),
            &context,
            json!({"op":"delete_permanently", "uri":deleted["object"]["uri"]}),
        );
        let trash = run(dir.path(), &context, json!({"op":"trash", "uri":source}));
        let trash_uri = trash["object"]["uri"].as_str().unwrap();
        assert!(trash_uri.starts_with(&format!("{}/.Trash/", context.root())));
        assert_eq!(trash["object"]["metadata"]["trash"]["original_uri"], source);
        let restored = run(
            dir.path(),
            &context,
            json!({"op":"restore", "uri":trash_uri}),
        );
        assert_eq!(restored["object"]["uri"], source);
        run(dir.path(), &context, json!({"op":"trash", "uri":source}));
        let emptied = run(dir.path(), &context, json!({"op":"empty_trash"}));
        assert_eq!(emptied["deleted_count"], 1);
        assert_eq!(std::fs::read(decoy).unwrap(), b"ID-derived decoy");
        assert_eq!(std::fs::read(auth).unwrap(), b"Auth unavailable to Library");
        let events = read_library_events_with_root_in_context(dir.path(), &context).unwrap();
        assert_eq!(events.last().unwrap().op, "empty_trash");
        let events = run(dir.path(), &context, json!({"op":"events"}));
        assert_eq!(events["schema"], "elastos.library.events/v1");
        assert_eq!(
            events["events"].as_array().unwrap().last().unwrap()["op"],
            "empty_trash"
        );
        let filtered = run(dir.path(), &context, json!({"op":"events", "uri":source}));
        assert!(!filtered["events"].as_array().unwrap().is_empty());
    }
}

fn snapshot(root: &Path) -> std::collections::BTreeMap<PathBuf, Vec<u8>> {
    fn walk(root: &Path, path: &Path, files: &mut std::collections::BTreeMap<PathBuf, Vec<u8>>) {
        for entry in std::fs::read_dir(path).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                files.insert(path.strip_prefix(root).unwrap().to_path_buf(), Vec::new());
                walk(root, &path, files);
            } else {
                files.insert(
                    path.strip_prefix(root).unwrap().to_path_buf(),
                    Sha256::digest(std::fs::read(path).unwrap()).to_vec(),
                );
            }
        }
    }
    let mut files = std::collections::BTreeMap::new();
    walk(root, root, &mut files);
    files
}

// Regression guard, green before slice 3 too: the raw entry already refused an
// unstored principal. The red half of this row is row_g.
#[test]
fn row_b_unstored_principal_refuses_before_files_or_shared_index_change() {
    let principal = r4_fixture::ID;
    let root = crate::auth::principal_localhost_root(principal);
    for request in [
        json!({"op":"mkdir", "parent_uri":format!("{root}/Documents"), "name":"new-folder"}),
        json!({"op":"write", "uri":format!("{root}/Documents/new.txt"), "data":"bmV3"}),
        json!({"op":"trash", "uri":format!("{root}/Documents/kept.txt")}),
        json!({"op":"empty_trash"}),
    ] {
        let dir = tempfile::tempdir().unwrap();
        // Establish Home's Auth/lock files with a different stored principal.
        // The requested principal remains absent throughout this row.
        crate::auth::store_test_human_principal(dir.path(), "person:local:other");
        seed(dir.path(), &format!("{root}/Documents/kept.txt"), b"kept");
        seed(
            dir.path(),
            &format!("{root}/.Trash/kept.txt"),
            b"trash kept",
        );
        let index = published_index_path(dir.path());
        std::fs::create_dir_all(index.parent().unwrap()).unwrap();
        std::fs::write(index, b"shared index sentinel").unwrap();
        let before = snapshot(dir.path());
        let mut request = request;
        request["principal_id"] = json!(principal);
        let result = handle_object_provider_raw_request(dir.path(), &request);
        assert_eq!(result["status"], "error", "{request}: {result}");
        assert_eq!(
            snapshot(dir.path()),
            before,
            "{request} changed storage before admission"
        );
    }
}

#[test]
fn row_c_link_inspection_needs_no_recovery_key_and_rejects_links() {
    use std::os::unix::fs::symlink;
    let dir = tempfile::tempdir().unwrap();
    let principal = "person:local:link-inspection";
    let protection = crate::auth::store_test_principal_root_protection(dir.path(), principal);
    let key = dir.path().join("ElastOS/System/Auth/recovery-archive.key");
    std::fs::remove_file(&key).unwrap();
    let uri = format!("{}/Documents/plain.txt", protection.localhost_root);
    let path = seed(dir.path(), &uri, b"metadata only");
    refuse_linked_library_object(dir.path(), principal, &uri).unwrap();
    let link_uri = format!("{}/Documents/link.txt", protection.localhost_root);
    symlink(
        &path,
        rooted_localhost_fs_path(dir.path(), &link_uri).unwrap(),
    )
    .unwrap();
    assert!(refuse_linked_library_object(dir.path(), principal, &link_uri).is_err());
    let folder_uri = format!("{}/linked-folder", protection.localhost_root);
    symlink(
        path.parent().unwrap(),
        rooted_localhost_fs_path(dir.path(), &folder_uri).unwrap(),
    )
    .unwrap();
    assert!(refuse_linked_library_object(
        dir.path(),
        principal,
        &format!("{folder_uri}/plain.txt")
    )
    .is_err());
    // The in-context path runs no target guard: a store whose guard refuses
    // still passes a plain file and names the link for linked ones.
    let guarded = LibraryContext {
        authority: supplied(principal, &protection.localhost_root).authority,
        store: &GuardRefusingStore,
    };
    refuse_linked_library_object_in_context(dir.path(), &guarded, &uri).unwrap();
    for linked in [link_uri, format!("{folder_uri}/plain.txt")] {
        let error =
            refuse_linked_library_object_in_context(dir.path(), &guarded, &linked).unwrap_err();
        assert!(
            error.to_string().contains("is a link"),
            "{linked}: {error:#}"
        );
    }
    assert!(!key.exists(), "link inspection created a recovery key");
    assert_eq!(std::fs::read(path).unwrap(), b"metadata only");
}

fn envelope_request(principal_id: &str, root: &str, access: Value) -> Value {
    json!({
        "principal_id": principal_id,
        "_runtime_object_authority": {
            "schema": "elastos.object-authority/v1", "version": 1,
            "principal_id": principal_id, "root": root, "access": access
        }
    })
}

/// Replaces the Auth folder with a regular file, so any Auth lookup fails.
fn make_auth_unreadable(data_dir: &Path) -> PathBuf {
    let auth = data_dir.join("ElastOS/System/Auth");
    std::fs::remove_dir_all(&auth).unwrap();
    std::fs::write(&auth, b"Auth unavailable to Library").unwrap();
    auth
}

fn decoded(value: &Value) -> Vec<u8> {
    base64::engine::general_purpose::STANDARD
        .decode(value["data"].as_str().unwrap())
        .unwrap()
}

#[test]
fn row_g_admitted_context_is_the_only_principal_source() {
    let dir = tempfile::tempdir().unwrap();
    let principal = r4_fixture::ID;
    let other = "person:local:unstored-other";
    r4_fixture::store(dir.path(), PrincipalKind::Human);
    let admitted = LibraryContext::existing(dir.path(), principal).unwrap();
    let context = supplied(principal, admitted.root());
    seed(
        dir.path(),
        &format!("{}/.Trash/kept.txt", context.root()),
        b"admitted trash",
    );
    let other_root = crate::auth::principal_localhost_root(other);
    seed(
        dir.path(),
        &format!("{other_root}/Documents/kept.txt"),
        b"ID-derived decoy",
    );
    seed(
        dir.path(),
        &format!("{other_root}/.Trash/kept.txt"),
        b"decoy trash",
    );
    let index = published_index_path(dir.path());
    std::fs::create_dir_all(index.parent().unwrap()).unwrap();
    std::fs::write(&index, b"shared index sentinel").unwrap();
    make_auth_unreadable(dir.path());
    let before = snapshot(dir.path());
    for mut request in [
        json!({"op":"mkdir", "parent_uri":format!("{other_root}/Documents"), "name":"new"}),
        json!({"op":"write", "uri":format!("{other_root}/Documents/new.txt"), "data":"bmV3"}),
        json!({"op":"trash", "uri":format!("{other_root}/Documents/kept.txt")}),
        json!({"op":"empty_trash"}),
    ] {
        request["principal_id"] = json!(other);
        let error = handle_library_request_in_context(
            dir.path(),
            &context,
            serde_json::from_value(request.clone()).unwrap(),
        )
        .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("Library context principal does not match the request"),
            "{request}: {error:#}"
        );
        assert_eq!(snapshot(dir.path()), before, "{request} changed storage");
    }
    let documents = format!("{}/Documents", context.root());
    let made = run(
        dir.path(),
        &context,
        json!({"op":"mkdir", "parent_uri":documents, "name":"still-admitted"}),
    );
    assert_eq!(made["object"]["uri"], format!("{documents}/still-admitted"));
}

#[test]
fn row_d_envelope_store_serves_stored_unprotected_with_auth_unreadable() {
    let dir = tempfile::tempdir().unwrap();
    let principal = "person:local:envelope-reader";
    let protection = crate::auth::store_test_principal_root_protection(dir.path(), principal);
    let root = protection.localhost_root.clone();
    let documents = format!("{root}/Documents");
    let uri = format!("{documents}/plain.txt");
    let path = seed(dir.path(), &uri, b"plain bytes");
    let auth = make_auth_unreadable(dir.path());
    let context = LibraryContext::from_envelope(&envelope_request(
        principal,
        &root,
        json!({"mode":"stored_unprotected"}),
    ))
    .unwrap();
    assert!(!crate::object_store::EnvelopeLibraryStore.is_protected(&context.authority));
    let revision = format!("rev:{}", hex::encode(Sha256::digest(b"plain bytes")));
    let list = run(dir.path(), &context, json!({"op":"list", "uri":documents}));
    assert_eq!(list["objects"][0]["uri"], uri);
    assert_eq!(list["objects"][0]["size"], 11);
    assert_eq!(list["objects"][0]["revision"], revision);
    let stat = run(dir.path(), &context, json!({"op":"stat", "uri":uri}));
    assert_eq!(stat["object"]["revision"], revision);
    for op in ["read", "download"] {
        let read = run(dir.path(), &context, json!({"op":op, "uri":uri}));
        assert_eq!(decoded(&read), b"plain bytes", "{op}");
    }
    let written = run(
        dir.path(),
        &context,
        json!({"op":"write", "uri":uri, "data":"bmV3", "if_revision":revision}),
    );
    assert_eq!(
        written["object"]["revision"],
        format!("rev:{}", hex::encode(Sha256::digest(b"new")))
    );
    assert_eq!(std::fs::read(&path).unwrap(), b"new");
    let read = run(dir.path(), &context, json!({"op":"read", "uri":uri}));
    assert_eq!(decoded(&read), b"new");
    // create_only creates a new object once and refuses to replace it.
    let created_uri = format!("{documents}/created.txt");
    let create = json!({"op":"write", "uri":created_uri, "data":"bmV3", "create_only":true});
    let created = run(dir.path(), &context, create.clone());
    assert_eq!(created["object"]["uri"], created_uri);
    let created_path = rooted_localhost_fs_path(dir.path(), &created_uri).unwrap();
    assert_eq!(std::fs::read(&created_path).unwrap(), b"new");
    let mut again = create;
    again["data"] = json!("b3Zlcg==");
    again["principal_id"] = json!(principal);
    let refused = handle_library_request_in_context(
        dir.path(),
        &context,
        serde_json::from_value(again).unwrap(),
    )
    .unwrap_err();
    assert!(
        refused
            .to_string()
            .contains("library destination already exists"),
        "{refused:#}"
    );
    assert_eq!(std::fs::read(&created_path).unwrap(), b"new");
    assert_eq!(
        crate::object_store::EnvelopeLibraryStore
            .content_bound(dir.path(), &context.authority, &uri, &path)
            .unwrap(),
        3
    );
    // An encrypted object under a plaintext authority is refused, never served.
    let sealed_uri = format!("{documents}/sealed.txt");
    let sealed = seed(dir.path(), &sealed_uri, b"");
    let key = [7u8; 32];
    let key_id = crate::auth::principal_data_key_id(&key);
    ObjectStore {
        data_dir: dir.path(),
        path: &sealed,
        expected: PrincipalRootObjectExpectation {
            principal_id: principal,
            localhost_root: &root,
            object_uri: &sealed_uri,
            data_key_id: Some(&key_id),
        },
    }
    .prepare_write(Some(&key), b"secret")
    .unwrap()
    .replace()
    .unwrap();
    // Without a key binding the label classifies as damaged (no key), so the
    // canonical damaged notice refuses it.
    let refused = context.read(dir.path(), &sealed_uri, &sealed).unwrap_err();
    assert!(
        is_damaged_principal_root_object(&refused),
        "envelope under stored_unprotected was not refused as damaged: {refused:#}"
    );
    assert_eq!(std::fs::read(auth).unwrap(), b"Auth unavailable to Library");
}

/// Every content entry of the envelope store for one authority and target.
fn content_errors(
    data_dir: &Path,
    context: &LibraryContext<'_>,
    uri: &str,
    path: &Path,
) -> [String; 4] {
    let store = crate::object_store::EnvelopeLibraryStore;
    [
        store
            .read(data_dir, &context.authority, uri, path)
            .map(|_| ())
            .unwrap_err(),
        store
            .read_file(data_dir, &context.authority, uri, path)
            .map(|_| ())
            .unwrap_err(),
        store
            .write(data_dir, &context.authority, uri, path, b"changed", false)
            .unwrap_err(),
        store
            .content_bound(data_dir, &context.authority, uri, path)
            .map(|_| ())
            .unwrap_err(),
    ]
    .map(|error| format!("{error:#}"))
}

#[test]
fn row_e_metadata_authority_refuses_content_io() {
    let dir = tempfile::tempdir().unwrap();
    let principal = "person:local:ada";
    let root = "localhost://Users/stored-root";
    let uri = format!("{root}/Documents/kept.txt");
    let path = seed(dir.path(), &uri, b"kept");
    let new_uri = format!("{root}/Documents/new.txt");
    let new_path = rooted_localhost_fs_path(dir.path(), &new_uri).unwrap();
    let context = LibraryContext::from_envelope(&envelope_request(
        principal,
        root,
        json!({"mode":"metadata"}),
    ))
    .unwrap();
    assert!(!crate::object_store::EnvelopeLibraryStore.is_protected(&context.authority));
    let before = snapshot(dir.path());
    for (target_uri, target_path) in [(&uri, &path), (&new_uri, &new_path)] {
        for error in content_errors(dir.path(), &context, target_uri, target_path) {
            assert!(
                error.contains("metadata authority cannot access object content"),
                "{target_uri}: {error}"
            );
        }
    }
    assert!(context
        .store
        .write(
            dir.path(),
            &context.authority,
            &new_uri,
            &new_path,
            b"x",
            true
        )
        .is_err());
    assert_eq!(snapshot(dir.path()), before);
    assert!(!new_path.exists());
}

#[test]
fn row_f_protected_authority_fails_closed() {
    let dir = tempfile::tempdir().unwrap();
    let principal = "person:local:ada";
    let root = "localhost://Users/stored-root";
    let uri = format!("{root}/Documents/kept.txt");
    let path = seed(dir.path(), &uri, b"kept");
    let new_uri = format!("{root}/Documents/new.txt");
    let new_path = rooted_localhost_fs_path(dir.path(), &new_uri).unwrap();
    let context = LibraryContext::from_envelope(&envelope_request(
        principal,
        root,
        json!({"mode":"protected", "data_key_id":format!("pdek:{}", "0a".repeat(16))}),
    ))
    .unwrap();
    assert!(crate::object_store::EnvelopeLibraryStore.is_protected(&context.authority));
    let before = snapshot(dir.path());
    for (target_uri, target_path) in [(&uri, &path), (&new_uri, &new_path)] {
        for error in content_errors(dir.path(), &context, target_uri, target_path) {
            assert_eq!(
                error,
                crate::object_store::PROTECTED_STORE_UNAVAILABLE,
                "{target_uri}"
            );
        }
    }
    assert_eq!(snapshot(dir.path()), before);
    assert!(!new_path.exists());
}
