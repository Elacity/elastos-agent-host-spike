use super::*;
use crate::auth::{r4_fixture, PrincipalKind, PrincipalRootObjectExpectation};
use crate::object_authority::ObjectAuthorityV1;
use crate::object_store::{LibraryObjectStore, ObjectStore};

struct ExplicitStore;

impl LibraryObjectStore for ExplicitStore {
    fn guard_target(&self, _: &Path, _: &ObjectAuthorityV1) -> anyhow::Result<()> {
        Ok(())
    }

    fn guard_mutation(&self, authority: &ObjectAuthorityV1) -> anyhow::Result<()> {
        authority.content_access(None).map(|_| ())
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

    fn protection_key_id(&self, _: &Path, _: &ObjectAuthorityV1) -> anyhow::Result<Option<String>> {
        Ok(None)
    }

    fn content_bound(
        &self,
        data_dir: &Path,
        authority: &ObjectAuthorityV1,
        uri: &str,
        path: &Path,
        data_key_id: Option<&str>,
    ) -> anyhow::Result<u64> {
        let access = authority.content_access(None)?;
        ObjectStore {
            data_dir,
            path,
            expected: PrincipalRootObjectExpectation {
                principal_id: access.authority().principal_id(),
                localhost_root: access.authority().root(),
                object_uri: uri,
                data_key_id,
            },
        }
        .content_bound()
    }
}

/// Refuses the target guard and all content, so only a path that runs
/// neither (link inspection) can pass with it.
struct GuardRefusingStore;

impl LibraryObjectStore for GuardRefusingStore {
    fn guard_target(&self, _: &Path, _: &ObjectAuthorityV1) -> anyhow::Result<()> {
        bail!("the target guard ran")
    }

    fn guard_mutation(&self, _: &ObjectAuthorityV1) -> anyhow::Result<()> {
        bail!("the mutation guard ran")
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

    fn protection_key_id(&self, _: &Path, _: &ObjectAuthorityV1) -> anyhow::Result<Option<String>> {
        bail!("protection was read")
    }

    fn content_bound(
        &self,
        _: &Path,
        _: &ObjectAuthorityV1,
        _: &str,
        _: &Path,
        _: Option<&str>,
    ) -> anyhow::Result<u64> {
        bail!("content was measured")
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
        json!({"op":"extract_archive", "uri":format!("{root}/Documents/Pack.zip")}),
    ] {
        let dir = tempfile::tempdir().unwrap();
        // Establish Home's Auth/lock files with a different stored principal.
        // The requested principal remains absent throughout this row.
        crate::auth::store_test_human_principal(dir.path(), "person:local:other");
        seed(dir.path(), &format!("{root}/Documents/kept.txt"), b"kept");
        seed(
            dir.path(),
            &format!("{root}/Documents/Pack.zip"),
            &zip_of(&[("a.txt", b"a")]),
        );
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
            .content_bound(dir.path(), &context.authority, &uri, &path, None)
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

#[test]
fn row_4b_existing_store_reports_a_protected_root_and_its_label() {
    let dir = tempfile::tempdir().unwrap();
    let protection = crate::auth::store_test_principal_root_protection(dir.path(), r4_fixture::ID);
    let context = LibraryContext::existing(dir.path(), r4_fixture::ID).unwrap();
    assert_eq!(
        context.protection_key_id(dir.path()).unwrap(),
        Some(protection.data_key_id.clone())
    );
    assert_eq!(
        published_source_storage(dir.path(), &context).unwrap(),
        "protected_principal_root"
    );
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
            .content_bound(data_dir, &context.authority, uri, path, None)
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
    assert_mutations_refused(&json!({"mode":"metadata"}), |error| {
        error.contains(METADATA_ONLY_TEXT)
    });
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
    assert_mutations_refused(&protected_access(), |error| {
        error == crate::object_store::PROTECTED_STORE_UNAVAILABLE
    });
}

#[test]
fn row_4b_envelope_store_refuses_a_key_bound_content_bound() {
    use crate::object_store::{EnvelopeLibraryStore, PROTECTED_STORE_UNAVAILABLE};
    let dir = tempfile::tempdir().unwrap();
    let uri = format!("{ENVELOPE_ROOT}/Documents/plain.txt");
    let path = seed(dir.path(), &uri, b"plain");
    let context = LibraryContext::from_envelope(&envelope_request(
        ENVELOPE_PRINCIPAL,
        ENVELOPE_ROOT,
        json!({"mode":"stored_unprotected"}),
    ))
    .unwrap();
    let key_id = format!("pdek:{}", "0a".repeat(16));
    let refused = EnvelopeLibraryStore
        .content_bound(dir.path(), &context.authority, &uri, &path, Some(&key_id))
        .unwrap_err();
    assert_eq!(refused.to_string(), PROTECTED_STORE_UNAVAILABLE);
    let bound =
        EnvelopeLibraryStore.content_bound(dir.path(), &context.authority, &uri, &path, None);
    assert_eq!(bound.unwrap(), 5);
}

fn protected_access() -> Value {
    json!({"mode":"protected", "data_key_id":format!("pdek:{}", "0a".repeat(16))})
}

const ENVELOPE_PRINCIPAL: &str = "person:local:ada";
const ENVELOPE_ROOT: &str = "localhost://Users/stored-root";

/// A published file in Trash with its Trash record, an empty folder and a
/// plain file: what the mutating requests below would change or delete.
fn seed_mutation_targets(data_dir: &Path) -> (String, PathBuf) {
    let root = ENVELOPE_ROOT;
    seed(data_dir, &format!("{root}/Documents/kept.txt"), b"kept");
    let empty = rooted_localhost_fs_path(data_dir, &format!("{root}/Documents/empty")).unwrap();
    std::fs::create_dir_all(empty).unwrap();
    let trash_uri = format!("{root}/.Trash/old.txt");
    seed(data_dir, &trash_uri, b"published, in Trash");
    let record = seed(
        data_dir,
        &trash_record_uri(root, &trash_uri),
        &serde_json::to_vec(&LibraryTrashRecord {
            schema: LIBRARY_TRASH_RECORD_SCHEMA.to_string(),
            trash_uri: trash_uri.clone(),
            original_uri: format!("{root}/Documents/old.txt"),
            original_name: "old.txt".to_string(),
            trashed_at: 1,
        })
        .unwrap(),
    );
    seed(
        data_dir,
        &format!("{root}/{LIBRARY_RUNTIME_DIR}/Published/old.json"),
        &serde_json::to_vec(&json!({
            "schema": "elastos.library.publish-record/v1",
            "object_uri": trash_uri, "cid": "bafy-old", "published_at": 1,
            "receipt": {}, "availability": {}
        }))
        .unwrap(),
    );
    (trash_uri, record)
}

/// Every mutating request through the in-context entry refuses with the
/// store's own refusal and leaves files, folders and Trash records as they were.
fn assert_mutations_refused(access: &Value, refused: impl Fn(&str) -> bool) {
    let root = ENVELOPE_ROOT;
    let documents = format!("{root}/Documents");
    let empty = format!("{documents}/empty");
    let trash_uri = format!("{root}/.Trash/old.txt");
    let requests = [
        json!({"op":"mkdir", "parent_uri":documents, "name":"new-folder"}),
        json!({"op":"write", "uri":format!("{root}/New/new.txt"), "data":"bmV3"}),
        json!({"op":"rename", "uri":empty, "name":"renamed"}),
        json!({"op":"move", "uri":empty, "target_parent_uri":format!("{root}/Elsewhere")}),
        json!({"op":"copy", "uri":empty, "target_parent_uri":format!("{root}/Elsewhere")}),
        json!({"op":"trash", "uri":empty}),
        json!({"op":"restore", "uri":trash_uri}),
        json!({"op":"delete_permanently", "uri":trash_uri}),
        json!({"op":"empty_trash"}),
    ];
    let mut changed = Vec::new();
    for mut request in requests {
        let dir = tempfile::tempdir().unwrap();
        let (_, record) = seed_mutation_targets(dir.path());
        let context = LibraryContext::from_envelope(&envelope_request(
            ENVELOPE_PRINCIPAL,
            root,
            access.clone(),
        ))
        .unwrap();
        let before = snapshot(dir.path());
        request["principal_id"] = json!(ENVELOPE_PRINCIPAL);
        let result = handle_library_request_in_context(
            dir.path(),
            &context,
            serde_json::from_value(request.clone()).unwrap(),
        );
        let refusal = result.as_ref().err().map(|error| format!("{error:#}"));
        if !refusal.as_deref().is_some_and(&refused)
            || snapshot(dir.path()) != before
            || !record.exists()
        {
            changed.push(format!("{}: {:?}", request["op"], refusal));
        }
    }
    assert!(changed.is_empty(), "{access}: {changed:#?}");
}

#[test]
fn row_h_deleting_published_propagates_the_store_refusal() {
    let dir = tempfile::tempdir().unwrap();
    let (trash_uri, _) = seed_mutation_targets(dir.path());
    let request = |access| envelope_request(ENVELOPE_PRINCIPAL, ENVELOPE_ROOT, access);
    // The seeded record is a live publication: a store that can read it refuses.
    let readable =
        LibraryContext::from_envelope(&request(json!({"mode":"stored_unprotected"}))).unwrap();
    let error = refuse_deleting_published_in_context(dir.path(), &readable, &trash_uri)
        .unwrap_err()
        .to_string();
    assert!(error.contains("Unpublish this file"), "{error}");
    // A store that cannot read it refuses with its own text, never "unpublished".
    for (access, expected) in [
        (json!({"mode":"metadata"}), METADATA_ONLY_TEXT),
        (
            protected_access(),
            crate::object_store::PROTECTED_STORE_UNAVAILABLE,
        ),
    ] {
        let context = LibraryContext::from_envelope(&request(access)).unwrap();
        let error = refuse_deleting_published_in_context(dir.path(), &context, &trash_uri)
            .unwrap_err()
            .to_string();
        assert!(error.contains(expected), "{error}");
    }
    // The existing store with no records folder still means nothing published.
    let existing = tempfile::tempdir().unwrap();
    r4_fixture::store(existing.path(), PrincipalKind::Human);
    let context = LibraryContext::existing(existing.path(), r4_fixture::ID).unwrap();
    let records = rooted_localhost_fs_path(
        existing.path(),
        &format!("{}/{LIBRARY_RUNTIME_DIR}", context.root()),
    )
    .unwrap();
    assert!(!records.exists());
    let uri = format!("{}/.Trash/old.txt", context.root());
    refuse_deleting_published_in_context(existing.path(), &context, &uri).unwrap();
}

const METADATA_ONLY_TEXT: &str = "metadata authority cannot access object content";

/// Content that records each request: a publish answers a CID of its bytes,
/// anything else echoes the request's CID.
#[derive(Default)]
struct StubContent {
    requests: std::sync::Mutex<Vec<Value>>,
}

#[async_trait::async_trait]
impl Provider for StubContent {
    async fn handle(&self, _: ResourceRequest) -> Result<ResourceResponse, ProviderError> {
        Err(ProviderError::Provider("raw requests only".into()))
    }
    fn schemes(&self) -> Vec<&'static str> {
        Vec::new()
    }
    fn name(&self) -> &'static str {
        "stub-content"
    }
    async fn send_raw(&self, request: &Value) -> Result<Value, ProviderError> {
        self.requests.lock().unwrap().push(request.clone());
        let cid = match request["op"].as_str() {
            Some("publish") => {
                let digest = Sha256::digest(request["data"].as_str().unwrap_or_default());
                format!("bafy4a1{}", &hex::encode(digest)[..16])
            }
            _ => request["cid"].as_str().unwrap_or_default().to_string(),
        };
        Ok(json!({ "status": "ok", "data": {
            "cid": cid,
            "availability": { "status": "local_pinned" },
            "receipt": { "status": "local_pinned" },
        }}))
    }
}

const COORDINATOR_BYTES: &[u8] = b"coordinator bytes";
const COORDINATOR_ROOT: &str = "localhost://Users/stored-human-root";

/// A stored human whose admitted root holds one file, and a Content stub.
/// The stored root is not the ID-derived one, so a coordinator that derives
/// a root from the principal id instead of the context's root misses it.
struct Coordinator {
    dir: tempfile::TempDir,
    context: LibraryContext<'static>,
    registry: Arc<ProviderRegistry>,
    content: Arc<StubContent>,
    uri: String,
}

async fn coordinator() -> Coordinator {
    let dir = tempfile::tempdir().unwrap();
    r4_fixture::store(dir.path(), PrincipalKind::Human);
    r4_fixture::set_kind(
        dir.path(),
        r4_fixture::ID,
        PrincipalKind::Human,
        COORDINATOR_ROOT,
    );
    let admitted = LibraryContext::existing(dir.path(), r4_fixture::ID).unwrap();
    let context = supplied(r4_fixture::ID, admitted.root());
    assert_eq!(context.root(), COORDINATOR_ROOT);
    assert_ne!(
        context.root(),
        crate::auth::principal_localhost_root(r4_fixture::ID)
    );
    let uri = format!("{}/Documents/report.txt", context.root());
    seed(dir.path(), &uri, COORDINATOR_BYTES);
    let registry = Arc::new(ProviderRegistry::new());
    let content = Arc::new(StubContent::default());
    registry
        .register_sub_provider("content", content.clone())
        .await
        .unwrap();
    Coordinator {
        dir,
        context,
        registry,
        content,
        uri,
    }
}

impl Coordinator {
    fn path(&self) -> &Path {
        self.dir.path()
    }

    fn requests(&self, op: &str) -> Vec<Value> {
        let requests = self.content.requests.lock().unwrap();
        requests.iter().filter(|r| r["op"] == op).cloned().collect()
    }

    fn record(&self) -> LibraryPublishRecord {
        read_publish_record_in_context(self.path(), &self.context, &self.uri).unwrap()
    }

    fn last_event(&self) -> LibraryEvent {
        let mut events = read_library_events_with_root_in_context(self.path(), &self.context);
        events.as_mut().unwrap().pop().unwrap()
    }

    /// An active publication of the file, as Publish leaves it.
    fn seed_published(&self, context: &LibraryContext<'_>) -> LibraryPublishRecord {
        let record: LibraryPublishRecord = serde_json::from_value(json!({
            "schema": "elastos.library.publish-record/v1",
            "object_uri": self.uri, "cid": "bafy-4a1-seeded", "published_at": 1,
            "receipt": {}, "availability": { "status": "local_pinned" },
            "revision": format!("rev:{}", hex::encode(Sha256::digest(COORDINATOR_BYTES))),
            "publication_id": "4a1-seeded", "size_bytes": COORDINATOR_BYTES.len(),
        }))
        .unwrap();
        write_publish_record_in_context(self.path(), context, &record).unwrap();
        record
    }

    async fn publish(&self, context: &LibraryContext<'_>, uri: &str) -> anyhow::Result<Value> {
        let registry = self.registry.clone();
        library_publish_in_context(self.path(), registry, context, uri, None, None, None).await
    }

    async fn unpublish(&self, context: &LibraryContext<'_>, uri: &str) -> anyhow::Result<Value> {
        let registry = self.registry.clone();
        library_unpublish_in_context(self.path(), registry, context, uri, None).await
    }

    async fn repair(&self, context: &LibraryContext<'_>, uri: &str) -> anyhow::Result<Value> {
        library_repair_in_context(self.path(), self.registry.clone(), context, uri).await
    }

    async fn attach(
        &self,
        context: &LibraryContext<'_>,
        request_id: &str,
        uri: &str,
    ) -> anyhow::Result<LibraryFilePublication> {
        let registry = &self.registry;
        chat_attach_publication(
            self.path(),
            registry,
            context,
            request_id,
            uri,
            None,
            || Ok(()),
        )
        .await
    }
}

fn assert_auth_unread(co: &Coordinator) {
    let auth = co.path().join("ElastOS/System/Auth");
    assert_eq!(std::fs::read(auth).unwrap(), b"Auth unavailable to Library");
}

#[tokio::test]
async fn row_4a1_r1_publish_records_under_the_admitted_root_without_auth() {
    let co = coordinator().await;
    make_auth_unreadable(co.path());
    let published = co.publish(&co.context, &co.uri).await.unwrap();
    let cid = published["cid"].as_str().unwrap().to_string();
    assert_eq!(published["uri"], format!("elastos://{cid}"));
    let publishes = co.requests("publish");
    assert_eq!(publishes.len(), 1, "one content call");
    assert_eq!(publishes[0]["publisher_did"], r4_fixture::ID);
    let record = co.record();
    assert!(record_is_published(&record));
    assert_eq!(record.cid, cid);
    assert_eq!(
        record.content_security["source_storage"],
        "plain_localhost_root"
    );
    let audience = published_cid_audience(co.path(), &cid).unwrap();
    assert!(audience.principals.contains(r4_fixture::ID));
    let event = co.last_event();
    assert_eq!(
        (event.op.as_str(), event.uri.as_str()),
        ("publish", co.uri.as_str())
    );
    assert_auth_unread(&co);
}

#[tokio::test]
async fn row_4a1_r2_unpublish_withdraws_under_the_admitted_root_without_auth() {
    let co = coordinator().await;
    let seeded = co.seed_published(&co.context);
    make_auth_unreadable(co.path());
    let withdrawn = co.unpublish(&co.context, &co.uri).await.unwrap();
    assert_eq!(withdrawn["availability"]["status"], "withdrawn");
    assert!(co.record().unpublished_at.is_some());
    assert!(published_cid_audience(co.path(), &seeded.cid).is_none());
    assert_eq!(co.last_event().op, "unpublish");
    // A plain Unpublish leaves the pin: no content call.
    assert!(co.requests("unpublish").is_empty());
    assert_auth_unread(&co);
}

#[tokio::test]
async fn row_4a1_r3_repair_repins_under_the_admitted_root_without_auth() {
    let co = coordinator().await;
    let seeded = co.seed_published(&co.context);
    make_auth_unreadable(co.path());
    let repaired = co.repair(&co.context, &co.uri).await.unwrap();
    assert_eq!(repaired["cid"], seeded.cid);
    let repairs = co.requests("repair");
    assert_eq!(repairs.len(), 1);
    assert_eq!(repairs[0]["publisher_did"], r4_fixture::ID);
    assert_eq!(
        repairs[0]["availability_policy"],
        crate::content::LOCAL_PIN_AVAILABILITY_POLICY
    );
    assert_eq!(co.record().availability["status"], "local_pinned");
    assert_eq!(co.last_event().op, "repair");
    assert_auth_unread(&co);
}

#[tokio::test]
async fn row_4a1_r4_status_reads_object_and_record_without_auth() {
    let co = coordinator().await;
    let seeded = co.seed_published(&co.context);
    make_auth_unreadable(co.path());
    let status = run(co.path(), &co.context, json!({"op":"status", "uri":co.uri}));
    assert_eq!(status["object"]["uri"], co.uri);
    assert_eq!(status["published"]["cid"], seeded.cid);
    assert_auth_unread(&co);
}

#[tokio::test]
async fn row_4a1_r5_share_writes_record_and_event_without_auth() {
    let co = coordinator().await;
    co.seed_published(&co.context);
    make_auth_unreadable(co.path());
    let friend = "did:key:z6MkFriend4a1";
    let shared = run(
        co.path(),
        &co.context,
        json!({"op":"share", "uri":co.uri, "recipients":[friend]}),
    );
    assert_eq!(shared["policy"], "recipient_scoped");
    assert_eq!(
        shared["remote_enforcement"],
        share_remote_enforcement_contract("recipient_scoped", &shared["key_release"])
    );
    let record = co.record();
    assert!(record.shared_at.is_some());
    assert_eq!(record.share_grants.len(), 1);
    assert_eq!(record.share_grants[0].recipient, friend);
    let event = co.last_event();
    assert_eq!(event.op, "share");
    assert_eq!(event.details["recipients"], json!([friend]));
    assert_auth_unread(&co);
}

#[tokio::test]
async fn row_4a1_r6_shared_access_allows_and_denies_with_events_without_auth() {
    let co = coordinator().await;
    co.seed_published(&co.context);
    make_auth_unreadable(co.path());
    run(co.path(), &co.context, json!({"op":"share", "uri":co.uri}));
    let anyone = "did:key:z6MkAnyone4a1";
    let allowed = run(
        co.path(),
        &co.context,
        json!({"op":"shared_access", "uri":co.uri, "recipient":anyone}),
    );
    assert_eq!(allowed["access"]["policy"], "public_link");
    let event = co.last_event();
    assert_eq!(
        (event.op.as_str(), &event.details["allowed"]),
        ("shared_access", &json!(true))
    );
    let scoped = json!({"op":"share", "uri":co.uri, "recipients":["did:key:z6MkFriend4a1"]});
    run(co.path(), &co.context, scoped);
    let mut denied =
        json!({"op":"shared_access", "uri":co.uri, "recipient":"did:key:z6MkStranger"});
    denied["principal_id"] = json!(r4_fixture::ID);
    let request = serde_json::from_value(denied).unwrap();
    let error = handle_library_request_in_context(co.path(), &co.context, request).unwrap_err();
    assert_eq!(
        error.to_string(),
        "library shared_access recipient is not authorized"
    );
    let event = co.last_event();
    assert_eq!(event.details["allowed"], false);
    assert_eq!(event.details["reason"], error.to_string());
    assert_auth_unread(&co);
}

#[tokio::test]
async fn row_4a1_r7_chat_attach_binds_and_publishes_under_the_admitted_root_without_auth() {
    let co = coordinator().await;
    make_auth_unreadable(co.path());
    let posted = co
        .attach(&co.context, "chat-attach:4a1", &co.uri)
        .await
        .unwrap();
    assert_eq!(
        co.record().publication_id.as_deref(),
        Some(posted.publication_id.as_str())
    );
    let bindings = format!("{}/{LIBRARY_RUNTIME_DIR}/ChatAttach", co.context.root());
    let bindings = rooted_localhost_fs_path(co.path(), &bindings).unwrap();
    assert_eq!(std::fs::read_dir(bindings).unwrap().count(), 1);
    let again = co
        .attach(&co.context, "chat-attach:4a1", &co.uri)
        .await
        .unwrap();
    assert_eq!(
        (again.cid.as_str(), co.requests("publish").len()),
        (posted.cid.as_str(), 1)
    );
    let other = format!("{}/Documents/other.txt", co.context.root());
    let reused = co
        .attach(&co.context, "chat-attach:4a1", &other)
        .await
        .err()
        .unwrap();
    assert_eq!(
        find_library_refusal(&reused).unwrap().code,
        "request_id_reused"
    );
    co.unpublish(&co.context, &co.uri).await.unwrap();
    let gone = co
        .attach(&co.context, "chat-attach:4a1", &co.uri)
        .await
        .err()
        .unwrap();
    assert_eq!(find_library_refusal(&gone).unwrap().code, "withdrawn");
    assert_auth_unread(&co);
}

#[tokio::test]
async fn row_4a1_r8_coordinator_refuses_another_principals_root_before_any_change() {
    let co = coordinator().await;
    let other_root = crate::auth::principal_localhost_root("person:local:unstored-other");
    let other = format!("{other_root}/Documents/kept.txt");
    seed(co.path(), &other, b"ID-derived decoy");
    let index = published_index_path(co.path());
    std::fs::create_dir_all(index.parent().unwrap()).unwrap();
    std::fs::write(&index, b"shared index sentinel").unwrap();
    make_auth_unreadable(co.path());
    let before = snapshot(co.path());
    let refusals = [
        co.publish(&co.context, &other).await.unwrap_err(),
        co.unpublish(&co.context, &other).await.unwrap_err(),
        co.repair(&co.context, &other).await.unwrap_err(),
    ];
    for error in refusals {
        assert_eq!(
            error.to_string(),
            "library object URI is outside the active principal root"
        );
    }
    assert_eq!(snapshot(co.path()), before);
    assert!(co.content.requests.lock().unwrap().is_empty());
}

#[tokio::test]
async fn row_4a1_r9_store_mutation_guard_refuses_before_any_coordinator_change() {
    let co = coordinator().await;
    let existing = LibraryContext::existing(co.path(), r4_fixture::ID).unwrap();
    co.seed_published(&existing);
    let guarded = LibraryContext {
        authority: supplied(r4_fixture::ID, co.context.root()).authority,
        store: &GuardRefusingStore,
    };
    let before = snapshot(co.path());
    let refusals = [
        co.publish(&guarded, &co.uri).await.err(),
        co.unpublish(&guarded, &co.uri).await.err(),
        co.repair(&guarded, &co.uri).await.err(),
        co.attach(&guarded, "chat-attach:4a1-guard", &co.uri)
            .await
            .err(),
    ];
    for refusal in refusals {
        let refusal = refusal.map(|error| error.to_string());
        assert_eq!(refusal.as_deref(), Some("the mutation guard ran"));
    }
    assert_eq!(snapshot(co.path()), before);
    assert!(co.content.requests.lock().unwrap().is_empty());
}

const ARCHIVE_ROOT: &str = "localhost://Users/stored-archive-root";

/// A stored principal whose stored root is not the ID-derived one, and a
/// supplied context on it. Auth stays readable until the row makes it not.
fn archive_fixture() -> (tempfile::TempDir, LibraryContext<'static>) {
    let dir = tempfile::tempdir().unwrap();
    r4_fixture::store(dir.path(), PrincipalKind::Human);
    r4_fixture::set_kind(
        dir.path(),
        r4_fixture::ID,
        PrincipalKind::Human,
        ARCHIVE_ROOT,
    );
    let admitted = LibraryContext::existing(dir.path(), r4_fixture::ID).unwrap();
    assert_eq!(admitted.root(), ARCHIVE_ROOT);
    (dir, supplied(r4_fixture::ID, ARCHIVE_ROOT))
}

fn try_run(
    data_dir: &Path,
    context: &LibraryContext<'_>,
    mut request: Value,
) -> anyhow::Result<Value> {
    request["principal_id"] = json!(context.principal_id());
    handle_library_request_in_context(data_dir, context, serde_json::from_value(request).unwrap())
}

fn zip_of(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
    for (name, bytes) in entries {
        writer
            .start_file(*name, zip::write::SimpleFileOptions::default())
            .unwrap();
        writer.write_all(bytes).unwrap();
    }
    writer.finish().unwrap().into_inner()
}

/// Every file an archive holds, by its path in the archive.
fn archive_files(
    bytes: &[u8],
    format: LibraryArchiveFormat,
) -> std::collections::BTreeMap<String, Vec<u8>> {
    let mut files = std::collections::BTreeMap::new();
    if format == LibraryArchiveFormat::TarGz {
        let mut archive = tar::Archive::new(GzDecoder::new(bytes));
        for entry in archive.entries().unwrap() {
            let mut entry = entry.unwrap();
            if entry.header().entry_type().is_file() {
                let path = entry.path().unwrap().to_string_lossy().to_string();
                let mut data = Vec::new();
                entry.read_to_end(&mut data).unwrap();
                files.insert(path, data);
            }
        }
        return files;
    }
    let mut archive = ZipArchive::new(Cursor::new(bytes)).unwrap();
    for index in 0..archive.len() {
        let mut file = archive.by_index(index).unwrap();
        if file.is_file() {
            let name = file.name().unwrap().into_owned();
            let mut data = Vec::new();
            file.read_to_end(&mut data).unwrap();
            files.insert(name, data);
        }
    }
    files
}

fn files(entries: &[(&str, &[u8])]) -> std::collections::BTreeMap<String, Vec<u8>> {
    entries
        .iter()
        .map(|(name, bytes)| (name.to_string(), bytes.to_vec()))
        .collect()
}

/// A file whose length is over one archive entry's limit, without its bytes.
fn seed_oversized(data_dir: &Path, uri: &str) {
    let path = seed(data_dir, uri, b"");
    std::fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_len(MAX_ARCHIVE_ENTRY_BYTES + 1)
        .unwrap();
}

const DOWNLOAD_TOO_LARGE: &str = "Too large to download at once (limit 1 GB, and no file over \
     100 MB). Choose fewer or smaller items.";
const COMPRESS_TOO_LARGE: &str =
    "Too large to compress at once (limit 100 MB). Choose fewer or smaller items.";

fn last_event_op(data_dir: &Path, context: &LibraryContext<'_>) -> String {
    let events = read_library_events_with_root_in_context(data_dir, context).unwrap();
    events.last().unwrap().op.clone()
}

/// Serves like `ExplicitStore` but refuses every content write.
struct WriteRefusingStore;

impl LibraryObjectStore for WriteRefusingStore {
    fn guard_target(&self, data_dir: &Path, authority: &ObjectAuthorityV1) -> anyhow::Result<()> {
        ExplicitStore.guard_target(data_dir, authority)
    }

    fn guard_mutation(&self, authority: &ObjectAuthorityV1) -> anyhow::Result<()> {
        ExplicitStore.guard_mutation(authority)
    }

    fn read_file(
        &self,
        d: &Path,
        a: &ObjectAuthorityV1,
        uri: &str,
        p: &Path,
    ) -> anyhow::Result<Vec<u8>> {
        ExplicitStore.read_file(d, a, uri, p)
    }

    fn read(
        &self,
        d: &Path,
        a: &ObjectAuthorityV1,
        uri: &str,
        p: &Path,
    ) -> anyhow::Result<Vec<u8>> {
        ExplicitStore.read(d, a, uri, p)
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
        bail!("the store refused the write")
    }

    fn protection_key_id(&self, d: &Path, a: &ObjectAuthorityV1) -> anyhow::Result<Option<String>> {
        ExplicitStore.protection_key_id(d, a)
    }

    fn content_bound(
        &self,
        d: &Path,
        a: &ObjectAuthorityV1,
        uri: &str,
        p: &Path,
        key: Option<&str>,
    ) -> anyhow::Result<u64> {
        ExplicitStore.content_bound(d, a, uri, p, key)
    }
}

/// Serves like `ExplicitStore` but refuses every content bound.
struct ContentBoundRefusingStore;

impl LibraryObjectStore for ContentBoundRefusingStore {
    fn guard_target(&self, data_dir: &Path, authority: &ObjectAuthorityV1) -> anyhow::Result<()> {
        ExplicitStore.guard_target(data_dir, authority)
    }

    fn guard_mutation(&self, authority: &ObjectAuthorityV1) -> anyhow::Result<()> {
        ExplicitStore.guard_mutation(authority)
    }

    fn read_file(
        &self,
        d: &Path,
        a: &ObjectAuthorityV1,
        uri: &str,
        p: &Path,
    ) -> anyhow::Result<Vec<u8>> {
        ExplicitStore.read_file(d, a, uri, p)
    }

    fn read(
        &self,
        d: &Path,
        a: &ObjectAuthorityV1,
        uri: &str,
        p: &Path,
    ) -> anyhow::Result<Vec<u8>> {
        ExplicitStore.read(d, a, uri, p)
    }

    fn write(
        &self,
        d: &Path,
        a: &ObjectAuthorityV1,
        uri: &str,
        p: &Path,
        bytes: &[u8],
        create_only: bool,
    ) -> anyhow::Result<()> {
        ExplicitStore.write(d, a, uri, p, bytes, create_only)
    }

    fn protection_key_id(&self, d: &Path, a: &ObjectAuthorityV1) -> anyhow::Result<Option<String>> {
        ExplicitStore.protection_key_id(d, a)
    }

    fn content_bound(
        &self,
        _: &Path,
        _: &ObjectAuthorityV1,
        _: &str,
        _: &Path,
        _: Option<&str>,
    ) -> anyhow::Result<u64> {
        bail!("the store refused the content bound")
    }
}

#[test]
fn row_4b_refusing_content_bound_stops_compress_before_any_archive() {
    let (dir, _) = archive_fixture();
    let documents = format!("{ARCHIVE_ROOT}/Documents");
    let uris = json!([format!("{documents}/a.txt"), format!("{documents}/b.txt")]);
    seed(dir.path(), &format!("{documents}/a.txt"), b"alpha");
    seed(dir.path(), &format!("{documents}/b.txt"), b"beta");
    let before = snapshot(dir.path());
    let refusing = LibraryContext {
        authority: supplied(r4_fixture::ID, ARCHIVE_ROOT).authority,
        store: &ContentBoundRefusingStore,
    };
    let refused = try_run(
        dir.path(),
        &refusing,
        json!({"op":"compress_archive", "uris":uris}),
    )
    .unwrap_err();
    assert_eq!(refused.to_string(), "the store refused the content bound");
    assert_eq!(snapshot(dir.path()), before);
    let archive = format!("{documents}/Documents Selection.zip");
    assert!(!rooted_localhost_fs_path(dir.path(), &archive)
        .unwrap()
        .exists());
}

#[test]
fn row_4a2_r10_folder_download_archives_under_the_admitted_root_without_auth() {
    let (dir, context) = archive_fixture();
    let folder = format!("{}/Documents/Trip", context.root());
    seed(dir.path(), &format!("{folder}/a.txt"), b"alpha");
    seed(dir.path(), &format!("{folder}/inner/b.txt"), b"beta");
    let auth = make_auth_unreadable(dir.path());
    for format in [LibraryArchiveFormat::TarGz, LibraryArchiveFormat::Zip] {
        let (object, filename, bytes) =
            library_download_object_in_context(dir.path(), &context, &folder, format).unwrap();
        assert_eq!(filename, format!("Trip.{}", format.extension()));
        assert_eq!(
            (object.mime.as_str(), object.size),
            (format.mime(), bytes.len() as u64)
        );
        let expected = files(&[("Trip/a.txt", b"alpha"), ("Trip/inner/b.txt", b"beta")]);
        assert_eq!(archive_files(&bytes, format), expected, "{format:?}");
    }
    seed_oversized(dir.path(), &format!("{folder}/inner/big.bin"));
    for format in [LibraryArchiveFormat::TarGz, LibraryArchiveFormat::Zip] {
        let refused =
            library_download_object_in_context(dir.path(), &context, &folder, format).unwrap_err();
        assert!(refused.downcast_ref::<LibraryArchiveTooLarge>().is_some());
        assert_eq!(refused.to_string(), DOWNLOAD_TOO_LARGE);
    }
    assert_eq!(std::fs::read(auth).unwrap(), b"Auth unavailable to Library");
}

#[test]
fn row_4a2_r11_selection_download_archives_under_the_admitted_root_without_auth() {
    let (dir, context) = archive_fixture();
    let documents = format!("{}/Documents", context.root());
    seed(dir.path(), &format!("{documents}/a.txt"), b"alpha");
    seed(dir.path(), &format!("{documents}/Trip/b.txt"), b"beta");
    let uris = vec![format!("{documents}/a.txt"), format!("{documents}/Trip")];
    let auth = make_auth_unreadable(dir.path());
    let (filename, bytes) =
        archive_library_selection(dir.path(), &context, &uris, LibraryArchiveFormat::Zip).unwrap();
    assert_eq!(filename, "Documents Selection.zip");
    let expected = files(&[("a.txt", b"alpha"), ("Trip/b.txt", b"beta")]);
    assert_eq!(archive_files(&bytes, LibraryArchiveFormat::Zip), expected);
    seed_oversized(dir.path(), &format!("{documents}/Trip/big.bin"));
    let refused = archive_library_selection(dir.path(), &context, &uris, LibraryArchiveFormat::Zip)
        .unwrap_err();
    assert_eq!(refused.to_string(), DOWNLOAD_TOO_LARGE);
    assert_eq!(std::fs::read(auth).unwrap(), b"Auth unavailable to Library");
}

#[test]
fn row_4a2_r12_archive_entries_and_preview_read_through_the_store_without_auth() {
    let (dir, context) = archive_fixture();
    let uri = format!("{}/Documents/Pack.zip", context.root());
    let big = vec![b'x'; MAX_ARCHIVE_PREVIEW_BYTES + 1];
    let bytes = zip_of(&[("notes/a.txt", b"alpha"), ("big.txt", &big)]);
    seed(dir.path(), &uri, &bytes);
    let auth = make_auth_unreadable(dir.path());
    let object = library_object_in_context(dir.path(), &context, &uri).unwrap();
    let entries = run(
        dir.path(),
        &context,
        json!({"op":"archive_entries", "uri":uri}),
    );
    let pure = archive_entries_for_object(object.clone(), &uri, "Pack.zip", bytes.clone());
    assert_eq!(entries, pure.unwrap());
    assert!(!entries["entries"].as_array().unwrap().is_empty());
    for (entry, truncated) in [("notes/a.txt", false), ("big.txt", true)] {
        let request = json!({"op":"archive_preview_entry", "uri":uri, "entry":entry});
        let preview = run(dir.path(), &context, request);
        let pure = archive_preview_entry_for_object(
            dir.path(),
            object.clone(),
            &uri,
            "Pack.zip",
            bytes.clone(),
            entry,
        );
        assert_eq!(preview, pure.unwrap());
        assert_eq!(preview["preview"]["truncated"], truncated, "{entry}");
        assert_eq!(preview["entry"]["safety"]["status"], "safe");
    }
    assert_eq!(std::fs::read(auth).unwrap(), b"Auth unavailable to Library");
}

#[test]
fn row_4a2_r13_extract_archive_writes_through_the_store_without_auth() {
    let (dir, context) = archive_fixture();
    let documents = format!("{}/Documents", context.root());
    let uri = format!("{documents}/Pack.zip");
    seed(
        dir.path(),
        &uri,
        &zip_of(&[("notes/a.txt", b"alpha"), ("b.txt", b"beta")]),
    );
    let hostile = format!("{documents}/Hostile.zip");
    seed(dir.path(), &hostile, &zip_of(&[("../evil.txt", b"evil")]));
    let auth = make_auth_unreadable(dir.path());
    let extracted = run(
        dir.path(),
        &context,
        json!({"op":"extract_archive", "uri":uri}),
    );
    let folder = format!("{documents}/Pack");
    assert_eq!(
        (&extracted["object"]["uri"], &extracted["source_uri"]),
        (&json!(folder), &json!(uri))
    );
    for (name, bytes) in [("notes/a.txt", &b"alpha"[..]), ("b.txt", b"beta")] {
        let path = rooted_localhost_fs_path(dir.path(), &format!("{folder}/{name}")).unwrap();
        assert_eq!(std::fs::read(path).unwrap(), bytes, "{name}");
    }
    assert_eq!(last_event_op(dir.path(), &context), "extract_archive");
    let before = snapshot(dir.path());
    let refused = try_run(
        dir.path(),
        &context,
        json!({"op":"extract_archive", "uri":hostile}),
    );
    assert_eq!(refused.unwrap_err().to_string(), UNSAFE_ARCHIVE_ENTRY_PATH);
    assert_eq!(snapshot(dir.path()), before, "a refused archive wrote");
    let destination = rooted_localhost_fs_path(dir.path(), &format!("{documents}/Hostile"));
    assert!(!destination.unwrap().exists());
    assert_eq!(std::fs::read(auth).unwrap(), b"Auth unavailable to Library");
}

#[test]
fn row_4a2_r14_extract_selected_entries_writes_only_through_the_store() {
    let (dir, context) = archive_fixture();
    let documents = format!("{}/Documents", context.root());
    let uri = format!("{documents}/Pack.zip");
    seed(
        dir.path(),
        &uri,
        &zip_of(&[("notes/a.txt", b"alpha"), ("b.txt", b"beta")]),
    );
    let out = format!("{documents}/Out");
    let extract = |policy: &str| {
        json!({"op":"archive_extract_entries", "uri":uri, "destination_uri":out,
               "entries":["b.txt"], "conflict_policy":policy})
    };
    let landed = rooted_localhost_fs_path(dir.path(), &format!("{out}/b.txt")).unwrap();
    // Auth is readable here: only the store decides whether bytes land.
    let refusing = LibraryContext {
        authority: supplied(r4_fixture::ID, ARCHIVE_ROOT).authority,
        store: &WriteRefusingStore,
    };
    let refused = try_run(dir.path(), &refusing, extract("keep_both")).unwrap_err();
    assert!(
        format!("{refused:#}").contains("the store refused the write"),
        "{refused:#}"
    );
    assert!(!landed.exists(), "a file bypassed the store");
    let auth = make_auth_unreadable(dir.path());
    let first = run(dir.path(), &context, extract("keep_both"));
    assert_eq!(first["written"][0]["uri"], format!("{out}/b.txt"));
    assert_eq!(first["receipt"]["progress"]["written_entries"], 1);
    assert_eq!(std::fs::read(&landed).unwrap(), b"beta");
    let both = run(dir.path(), &context, extract("keep_both"));
    let kept = both["written"][0]["uri"].as_str().unwrap();
    assert!(kept.starts_with(&format!("{out}/b (")), "{kept}");
    std::fs::write(&landed, b"older").unwrap();
    let replaced = run(dir.path(), &context, extract("replace"));
    assert_eq!(replaced["written"][0]["uri"], format!("{out}/b.txt"));
    assert_eq!(std::fs::read(&landed).unwrap(), b"beta");
    let skipped = run(dir.path(), &context, extract("skip"));
    assert_eq!(skipped["skipped"][0]["reason"], "conflict_skipped");
    assert_eq!(skipped["receipt"]["progress"]["written_entries"], 0);
    assert_eq!(
        last_event_op(dir.path(), &context),
        "archive_extract_entries"
    );
    assert_eq!(std::fs::read(auth).unwrap(), b"Auth unavailable to Library");
}

#[test]
fn row_4b_r14_folder_entry_is_written() {
    let (dir, context) = archive_fixture();
    let documents = format!("{}/Documents", context.root());
    let uri = format!("{documents}/Pack.zip");
    let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default();
    writer.add_directory("notes/", options).unwrap();
    writer.start_file("notes/a.txt", options).unwrap();
    writer.write_all(b"alpha").unwrap();
    seed(dir.path(), &uri, &writer.finish().unwrap().into_inner());
    let out = format!("{documents}/Out");
    let done = run(
        dir.path(),
        &context,
        json!({"op":"archive_extract_entries", "uri":uri, "destination_uri":out,
               "entries":["notes/", "notes/a.txt"], "conflict_policy":"keep_both"}),
    );
    assert_eq!(done["written"][0]["kind"], "directory", "{done}");
    assert_eq!(done["written"][0]["uri"], format!("{out}/notes"));
    assert_eq!(done["written"][1]["uri"], format!("{out}/notes/a.txt"));
    let path = rooted_localhost_fs_path(dir.path(), &format!("{out}/notes/a.txt")).unwrap();
    assert_eq!(std::fs::read(path).unwrap(), b"alpha");
}

#[test]
fn row_4a2_r15_compress_writes_under_the_admitted_root_without_auth() {
    let (dir, context) = archive_fixture();
    let documents = format!("{}/Documents", context.root());
    seed(dir.path(), &format!("{documents}/a.txt"), b"alpha");
    seed(dir.path(), &format!("{documents}/Trip/b.txt"), b"beta");
    let auth = make_auth_unreadable(dir.path());
    let zipped = |uri: &str| {
        let path = rooted_localhost_fs_path(dir.path(), uri).unwrap();
        archive_files(&std::fs::read(path).unwrap(), LibraryArchiveFormat::Zip)
    };
    let trip = format!("{documents}/Trip");
    let single = run(
        dir.path(),
        &context,
        json!({"op":"compress_archive", "uri":trip}),
    );
    assert_eq!(single["object"]["uri"], format!("{documents}/Trip.zip"));
    assert_eq!(
        zipped(&format!("{documents}/Trip.zip")),
        files(&[("Trip/b.txt", b"beta")])
    );
    assert_eq!(last_event_op(dir.path(), &context), "compress_archive");
    let uris = json!([format!("{documents}/a.txt"), trip]);
    let selection = run(
        dir.path(),
        &context,
        json!({"op":"compress_archive", "uris":uris}),
    );
    let selection_uri = format!("{documents}/Documents Selection.zip");
    assert_eq!(selection["object"]["uri"], selection_uri);
    let expected = files(&[("a.txt", b"alpha"), ("Trip/b.txt", b"beta")]);
    assert_eq!(zipped(&selection_uri), expected);
    seed_oversized(dir.path(), &format!("{trip}/big.bin"));
    for request in [
        json!({"op":"compress_archive", "uri":trip}),
        json!({"op":"compress_archive", "uris":uris}),
    ] {
        let refused = try_run(dir.path(), &context, request).unwrap_err();
        assert_eq!(refused.to_string(), COMPRESS_TOO_LARGE);
    }
    assert_eq!(std::fs::read(auth).unwrap(), b"Auth unavailable to Library");
}

const STUB_SPACE: &str = "localhost://WebSpaces/Stub";
const STUB_ENTRY: &[u8] = b"from spaces";

/// A Spaces resolver with one built-in mount holding one zip. It records
/// every request, so a row can prove that nothing reached it.
#[derive(Default)]
struct StubSpaces {
    requests: std::sync::Mutex<Vec<Value>>,
}

fn stub_zip() -> Vec<u8> {
    zip_of(&[("s.txt", STUB_ENTRY)])
}

#[async_trait::async_trait]
impl Provider for StubSpaces {
    async fn handle(&self, _: ResourceRequest) -> Result<ResourceResponse, ProviderError> {
        Err(ProviderError::Provider("raw requests only".into()))
    }
    fn schemes(&self) -> Vec<&'static str> {
        vec!["webspace"]
    }
    fn name(&self) -> &'static str {
        "stub-spaces"
    }
    async fn send_raw(&self, request: &Value) -> Result<Value, ProviderError> {
        self.requests.lock().unwrap().push(request.clone());
        let path = request["path"].as_str().unwrap_or_default();
        let zip = format!("{STUB_SPACE}/Pack.zip");
        let entry = |name: &str, is_file: bool| {
            let size = if is_file { stub_zip().len() } else { 0 };
            json!({"name": name, "path": name, "is_file": is_file, "is_dir": !is_file,
                   "size": size, "resolver": "builtin", "cache_state": "content_cached",
                   "readonly": true})
        };
        let data = match request["op"].as_str() {
            Some("list") if path == "localhost://WebSpaces" => json!([entry("Stub", false)]),
            Some("list") if path == STUB_SPACE => json!([entry("Pack.zip", true)]),
            Some("stat") => entry(path, path == zip),
            Some("read") if path == zip => json!({ "content": stub_zip() }),
            _ => return Ok(json!({"status":"error", "code":"stub", "message":"unsupported"})),
        };
        Ok(json!({ "status": "ok", "data": data }))
    }
}

async fn spaces_registry() -> (Arc<ProviderRegistry>, Arc<StubSpaces>) {
    let registry = Arc::new(ProviderRegistry::new());
    let spaces = Arc::new(StubSpaces::default());
    registry.register(spaces.clone()).await;
    (registry, spaces)
}

/// Home's Auth holds another principal; `r4_fixture::ID` has no record.
fn unstored_home() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    crate::auth::store_test_human_principal(dir.path(), "person:local:other");
    let index = published_index_path(dir.path());
    std::fs::create_dir_all(index.parent().unwrap()).unwrap();
    std::fs::write(index, b"shared index sentinel").unwrap();
    dir
}

async fn spaces_request(
    data_dir: &Path,
    registry: &Arc<ProviderRegistry>,
    request: Value,
) -> Value {
    let mut request = request;
    request["principal_id"] = json!(r4_fixture::ID);
    handle_object_provider_runtime_request(data_dir, registry.clone(), &request).await
}

fn spaces_extract(destination_uri: &str, policy: &str) -> Value {
    json!({"op":"archive_extract_entries", "principal_id": r4_fixture::ID,
           "uri": format!("{STUB_SPACE}/Pack.zip"), "destination_uri": destination_uri,
           "entries": ["s.txt"], "conflict_policy": policy})
}

#[tokio::test]
async fn row_4b_r16_webspace_mount_ops_need_no_local_root() {
    let dir = unstored_home();
    let (registry, _) = spaces_registry().await;
    let auth = make_auth_unreadable(dir.path());
    let zip = format!("{STUB_SPACE}/Pack.zip");
    for request in [
        json!({"op":"list", "uri":STUB_SPACE}),
        json!({"op":"stat", "uri":zip}),
        json!({"op":"read", "uri":zip}),
        json!({"op":"download", "uri":zip}),
        json!({"op":"archive_entries", "uri":zip}),
        json!({"op":"archive_preview_entry", "uri":zip, "entry":"s.txt"}),
        json!({"op":"status", "uri":zip}),
        json!({"op":"sync", "uri":zip}),
    ] {
        let response = spaces_request(dir.path(), &registry, request.clone()).await;
        assert_eq!(response["status"], "ok", "{request}: {response}");
    }
    let root = json!({"op":"list", "uri":"localhost://WebSpaces"});
    let listed = spaces_request(dir.path(), &registry, root).await;
    assert_eq!(listed["status"], "ok", "{listed}");
    let names: Vec<&str> = listed["data"]["objects"]
        .as_array()
        .unwrap()
        .iter()
        .map(|object| object["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["Stub"], "no Localhost pointer without a root");
    assert_eq!(std::fs::read(auth).unwrap(), b"Auth unavailable to Library");
}

#[tokio::test]
async fn row_4b_r17_spaces_root_pointer_uses_the_admitted_context() {
    const POINTER_ROOT: &str = "localhost://Users/stored-pointer-root";
    let dir = tempfile::tempdir().unwrap();
    r4_fixture::store(dir.path(), PrincipalKind::Human);
    r4_fixture::set_kind(
        dir.path(),
        r4_fixture::ID,
        PrincipalKind::Human,
        POINTER_ROOT,
    );
    let admitted = LibraryContext::existing(dir.path(), r4_fixture::ID).unwrap();
    assert_eq!(admitted.root(), POINTER_ROOT);
    let context = supplied(r4_fixture::ID, POINTER_ROOT);
    let id_root = crate::auth::principal_localhost_root(r4_fixture::ID);
    let decoy = rooted_localhost_fs_path(dir.path(), &id_root).unwrap();
    let (registry, _) = spaces_registry().await;
    let auth = make_auth_unreadable(dir.path());
    let list = || {
        serde_json::from_value(json!({"op":"list", "principal_id": r4_fixture::ID,
                                      "uri":"localhost://WebSpaces"}))
        .unwrap()
    };
    let listed = handle_library_webspace_request(dir.path(), &registry, Some(&context), list())
        .await
        .unwrap();
    let objects = listed["objects"].as_array().unwrap();
    let pointer = objects.iter().find(|o| o["name"] == "Localhost").unwrap();
    assert_eq!(pointer["uri"], POINTER_ROOT);
    assert_eq!(pointer["metadata"]["target_uri"], POINTER_ROOT);
    assert_eq!(pointer["metadata"]["authority"], "signed-principal-root");
    let other = supplied("person:local:other", POINTER_ROOT);
    let refused = handle_library_webspace_request(dir.path(), &registry, Some(&other), list())
        .await
        .unwrap_err();
    assert_eq!(
        refused.to_string(),
        "Library context principal does not match the request"
    );
    assert_eq!(std::fs::read(auth).unwrap(), b"Auth unavailable to Library");
    assert!(!decoy.exists(), "the ID-derived root was touched");
}

#[tokio::test]
async fn row_4b_r18_mixed_extract_refuses_unstored_before_read_or_write() {
    let dir = unstored_home();
    let (registry, spaces) = spaces_registry().await;
    let root = crate::auth::principal_localhost_root(r4_fixture::ID);
    let before = snapshot(dir.path());
    let request = spaces_extract(&format!("{root}/Documents/Out"), "keep_both");
    let response = spaces_request(dir.path(), &registry, request).await;
    assert_eq!(response["status"], "error", "{response}");
    let message = response["message"].as_str().unwrap();
    assert!(message.contains("has no stored record"), "{message}");
    assert!(
        spaces.requests.lock().unwrap().is_empty(),
        "the resolver was asked before admission"
    );
    assert_eq!(snapshot(dir.path()), before);
}

#[tokio::test]
async fn row_4b_r19_mixed_extract_writes_through_the_supplied_store() {
    let (dir, context) = archive_fixture();
    let (registry, spaces) = spaces_registry().await;
    let out = format!("{}/Documents/Out", context.root());
    let landed = rooted_localhost_fs_path(dir.path(), &format!("{out}/s.txt")).unwrap();
    let extract = || serde_json::from_value(spaces_extract(&out, "keep_both")).unwrap();
    // The mutation guard runs before the resolver is asked for anything.
    let metadata_only = LibraryContext {
        authority: LibraryContext::existing(dir.path(), r4_fixture::ID)
            .unwrap()
            .authority,
        store: &ExplicitStore,
    };
    let guarded =
        handle_library_webspace_request(dir.path(), &registry, Some(&metadata_only), extract())
            .await
            .unwrap_err();
    assert_eq!(guarded.to_string(), METADATA_ONLY_TEXT);
    assert!(spaces.requests.lock().unwrap().is_empty());
    let refusing = LibraryContext {
        authority: supplied(r4_fixture::ID, ARCHIVE_ROOT).authority,
        store: &WriteRefusingStore,
    };
    let refused =
        handle_library_webspace_request(dir.path(), &registry, Some(&refusing), extract())
            .await
            .unwrap_err();
    assert!(
        format!("{refused:#}").contains("the store refused the write"),
        "{refused:#}"
    );
    assert!(!landed.exists(), "a file bypassed the store");
    let auth = make_auth_unreadable(dir.path());
    let done = handle_library_webspace_request(dir.path(), &registry, Some(&context), extract())
        .await
        .unwrap();
    assert_eq!(done["written"][0]["uri"], format!("{out}/s.txt"));
    assert_eq!(std::fs::read(&landed).unwrap(), STUB_ENTRY);
    assert_eq!(
        last_event_op(dir.path(), &context),
        "archive_extract_entries"
    );
    assert_eq!(std::fs::read(auth).unwrap(), b"Auth unavailable to Library");
    let id_root = crate::auth::principal_localhost_root(r4_fixture::ID);
    assert!(!rooted_localhost_fs_path(dir.path(), &id_root)
        .unwrap()
        .exists());
}

#[tokio::test]
async fn row_4b_r20_webspace_write_back_refuses_unstored_before_remote_write() {
    let dir = unstored_home();
    let (registry, spaces) = spaces_registry().await;
    let before = snapshot(dir.path());
    let request = spaces_extract(STUB_SPACE, "replace");
    let response = spaces_request(dir.path(), &registry, request).await;
    assert_eq!(response["status"], "error", "{response}");
    let message = response["message"].as_str().unwrap();
    assert!(message.contains("has no stored record"), "{message}");
    assert!(
        spaces.requests.lock().unwrap().is_empty(),
        "the resolver was asked before admission"
    );
    assert_eq!(snapshot(dir.path()), before);
}

#[test]
fn row_4b_r21_http_upload_body_uses_the_supplied_store() {
    let (dir, context) = archive_fixture();
    let uri = format!("{}/Documents/up.txt", context.root());
    let path = rooted_localhost_fs_path(dir.path(), &uri).unwrap();
    let refusing = LibraryContext {
        authority: supplied(r4_fixture::ID, ARCHIVE_ROOT).authority,
        store: &WriteRefusingStore,
    };
    let refused =
        handle_library_upload_bytes(dir.path(), &refusing, &uri, None, None, b"bytes").unwrap_err();
    assert_eq!(refused.to_string(), "the store refused the write");
    assert!(!path.exists(), "a file bypassed the store");
    let auth = make_auth_unreadable(dir.path());
    let uploaded =
        handle_library_upload_bytes(dir.path(), &context, &uri, None, None, b"bytes").unwrap();
    assert_eq!(uploaded["data"]["object"]["uri"], uri);
    assert_eq!(std::fs::read(&path).unwrap(), b"bytes");
    assert_eq!(last_event_op(dir.path(), &context), "write");
    assert_eq!(std::fs::read(auth).unwrap(), b"Auth unavailable to Library");
}

#[test]
fn row_4b_r22_http_download_body_uses_the_supplied_store() {
    let (dir, context) = archive_fixture();
    let documents = format!("{}/Documents", context.root());
    seed(dir.path(), &format!("{documents}/d.txt"), b"download");
    seed(dir.path(), &format!("{documents}/a.txt"), b"alpha");
    let auth = make_auth_unreadable(dir.path());
    let one = handle_library_download_bytes_with_format(
        dir.path(),
        &context,
        &format!("{documents}/d.txt"),
        LibraryArchiveFormat::TarGz,
    )
    .unwrap();
    assert_eq!(
        (one.filename.as_str(), one.bytes.as_slice()),
        ("d.txt", &b"download"[..])
    );
    let uris = [format!("{documents}/a.txt"), format!("{documents}/d.txt")];
    let selection = handle_library_download_selection_bytes_with_format(
        dir.path(),
        &context,
        &uris,
        LibraryArchiveFormat::Zip,
    )
    .unwrap();
    assert_eq!(selection.filename, "Documents Selection.zip");
    let expected = files(&[("a.txt", b"alpha"), ("d.txt", b"download")]);
    assert_eq!(
        archive_files(&selection.bytes, LibraryArchiveFormat::Zip),
        expected
    );
    assert_eq!(std::fs::read(auth).unwrap(), b"Auth unavailable to Library");
}

#[tokio::test]
async fn row_4b_unstored_principal_refuses_the_http_upload_and_download_routers() {
    let dir = unstored_home();
    let root = crate::auth::principal_localhost_root(r4_fixture::ID);
    let uri = |name: &str| format!("{root}/Documents/{name}");
    for name in ["kept.txt", "a.txt", "b.txt"] {
        seed(dir.path(), &uri(name), name.as_bytes());
    }
    let before = snapshot(dir.path());
    let no_record = format!(
        "principal '{}' has no stored record; its root cannot be chosen",
        r4_fixture::ID
    );
    let registry = Arc::new(ProviderRegistry::new());
    let one = handle_library_download_bytes_runtime(
        dir.path(),
        registry,
        r4_fixture::ID,
        &uri("kept.txt"),
        LibraryArchiveFormat::Zip,
    )
    .await;
    assert_eq!(one.err().map(|e| e.to_string()), Some(no_record.clone()));
    assert_eq!(snapshot(dir.path()), before);
    let selection = handle_library_download_selection_bytes_runtime(
        dir.path(),
        r4_fixture::ID,
        &[uri("a.txt"), uri("b.txt")],
        LibraryArchiveFormat::Zip,
    )
    .await;
    assert_eq!(
        selection.err().map(|e| e.to_string()),
        Some(no_record.clone())
    );
    assert_eq!(snapshot(dir.path()), before);
    let upload = handle_library_upload_bytes_runtime(
        dir.path(),
        Arc::new(ProviderRegistry::new()),
        r4_fixture::ID,
        &uri("new.txt"),
        None,
        None,
        b"new",
    )
    .await;
    assert_eq!(upload.err().map(|e| e.to_string()), Some(no_record));
    assert_eq!(snapshot(dir.path()), before);
}

#[test]
fn row_4b_r24_upload_runs_the_mutation_guard_before_any_folder() {
    let (dir, _) = archive_fixture();
    let metadata_only = LibraryContext {
        authority: LibraryContext::existing(dir.path(), r4_fixture::ID)
            .unwrap()
            .authority,
        store: &ExplicitStore,
    };
    let uri = format!("{ARCHIVE_ROOT}/Documents/New/up.txt");
    let before = snapshot(dir.path());
    let refused = handle_library_upload_bytes(dir.path(), &metadata_only, &uri, None, None, b"up")
        .unwrap_err();
    assert_eq!(refused.to_string(), METADATA_ONLY_TEXT);
    assert_eq!(
        snapshot(dir.path()),
        before,
        "a folder appeared before the guard"
    );
}

#[tokio::test]
async fn row_4b_r25_local_to_space_extract_keeps_the_local_archive_rule() {
    let (dir, context) = archive_fixture();
    let (registry, spaces) = spaces_registry().await;
    let zip = zip_of(&[("a.txt", b"a")]);
    seed(dir.path(), &format!("{ARCHIVE_ROOT}/.Trash/Pack.zip"), &zip);
    seed(
        dir.path(),
        &format!("{ARCHIVE_ROOT}/.AppData/LocalHost/Pack.zip"),
        &zip,
    );
    let folder = format!("{ARCHIVE_ROOT}/Documents/Folder.zip");
    std::fs::create_dir_all(rooted_localhost_fs_path(dir.path(), &folder).unwrap()).unwrap();
    let private = "runtime-private Library archives cannot be selectively extracted";
    let before = snapshot(dir.path());
    for (uri, refusal) in [
        (format!("{ARCHIVE_ROOT}/.Trash/Pack.zip"), private),
        (
            format!("{ARCHIVE_ROOT}/.AppData/LocalHost/Pack.zip"),
            private,
        ),
        (
            folder.clone(),
            "library archive selected extraction target must be a file",
        ),
    ] {
        let request = serde_json::from_value(json!({
            "op":"archive_extract_entries", "principal_id": r4_fixture::ID, "uri": uri,
            "destination_uri": STUB_SPACE, "entries": ["a.txt"], "conflict_policy": "replace"
        }))
        .unwrap();
        let refused =
            handle_library_webspace_request(dir.path(), &registry, Some(&context), request)
                .await
                .unwrap_err();
        assert_eq!(refused.to_string(), refusal, "{uri}");
    }
    assert!(
        spaces.requests.lock().unwrap().is_empty(),
        "the resolver was asked"
    );
    assert_eq!(snapshot(dir.path()), before);
}

#[test]
fn row_4b_r26_gateway_routing_uses_the_library_matcher() {
    let routed = |request: Value| library_request_value_touches_webspace(&request);
    let space = format!("{STUB_SPACE}/a.txt");
    let local = format!("{ARCHIVE_ROOT}/Documents/a.txt");
    assert!(routed(
        json!({"op":"compress_archive", "principal_id": r4_fixture::ID, "uris": [local, space]})
    ));
    assert!(routed(json!({
        "op":"archive_extract_entries", "principal_id": r4_fixture::ID, "uri": local,
        "destination_uri": STUB_SPACE, "entries": ["a.txt"]
    })));
    assert!(!routed(
        json!({"op":"compress_archive", "principal_id": r4_fixture::ID, "uris": [local]})
    ));
    assert!(!routed(
        json!({"op":"compress_archive", "principal_id": r4_fixture::ID, "uris": [space], "extra": 1})
    ));
}
