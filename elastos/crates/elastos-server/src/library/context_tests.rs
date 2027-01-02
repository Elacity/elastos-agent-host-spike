use super::*;
use crate::auth::{r4_fixture, PrincipalKind, PrincipalRootObjectExpectation};
use crate::object_authority::ObjectAuthorityV1;
use crate::object_store::{LibraryObjectStore, ObjectStore, Onto};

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
        authority.content_access(None)?;
        ObjectStore {
            data_dir,
            path,
            expected: PrincipalRootObjectExpectation {
                principal_id: authority.principal_id(),
                localhost_root: authority.root(),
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
        onto: Onto<'_>,
    ) -> anyhow::Result<()> {
        authority.content_access(None)?;
        let store = ObjectStore {
            data_dir,
            path,
            expected: PrincipalRootObjectExpectation {
                principal_id: authority.principal_id(),
                localhost_root: authority.root(),
                object_uri: uri,
                data_key_id: None,
            },
        };
        let write = store.prepare_write(None, bytes)?;
        match onto {
            Onto::Free(note) => write.create(&|mark| {
                note(mark, &|uri, path, bytes| {
                    self.write(data_dir, authority, uri, path, bytes, Onto::Anything)
                })
            }),
            Onto::Anything => write.replace(),
            Onto::Seen(mark) => write.replace_seen(mark),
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
        authority.content_access(None)?;
        ObjectStore {
            data_dir,
            path,
            expected: PrincipalRootObjectExpectation {
                principal_id: authority.principal_id(),
                localhost_root: authority.root(),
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
        _: Onto<'_>,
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

fn is_protected(authority: &crate::object_authority::ObjectAuthorityV1) -> bool {
    authority.access_kind() == crate::object_authority::AuthorityAccess::Protected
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
        let result = test_object_request(dir.path(), &request);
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
    let key = dir
        .path()
        .join("ElastOS/System/Auth/recovery-archive.key.enc");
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
    assert!(!is_protected(&context.authority));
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
            .write(
                data_dir,
                &context.authority,
                uri,
                path,
                b"changed",
                Onto::Anything,
            )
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
    assert!(!is_protected(&context.authority));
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
            Onto::Free(&|_, _| Ok(()))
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
    assert!(is_protected(&context.authority));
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
            left_links: Vec::new(),
            restored_to: None,
            put_there: None,
            stopped_in: BTreeSet::new(),
            folder: None,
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
        library_repair_in_context(self.path(), self.registry.clone(), context, uri, false).await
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

thread_local! {
    static WRITES_BEFORE_THE_STOP: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// What the operating system says when a write is refused.
    static SYSTEM_REFUSAL: std::cell::Cell<Option<i32>> = const { std::cell::Cell::new(None) };
    /// Only one write is refused, and the next ones are not.
    static REFUSES_ONCE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// The disk has room for files up to this size.
    static ROOM: std::cell::Cell<usize> = const { std::cell::Cell::new(usize::MAX) };
}

/// Serves like `ExplicitStore` but refuses every content write, after the ones
/// that `WRITES_BEFORE_THE_STOP` still allows.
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
        d: &Path,
        a: &ObjectAuthorityV1,
        uri: &str,
        p: &Path,
        bytes: &[u8],
        onto: Onto<'_>,
    ) -> anyhow::Result<()> {
        let left = WRITES_BEFORE_THE_STOP.get();
        if left == 0 {
            if REFUSES_ONCE.get() {
                WRITES_BEFORE_THE_STOP.set(usize::MAX);
            }
            if let Some(code) = SYSTEM_REFUSAL.get() {
                return Err(std::io::Error::from_raw_os_error(code).into());
            }
            bail!("the store refused the write");
        }
        if bytes.len() > ROOM.get() {
            return Err(std::io::Error::from_raw_os_error(libc::ENOSPC).into());
        }
        WRITES_BEFORE_THE_STOP.set(left - 1);
        ExplicitStore.write(d, a, uri, p, bytes, onto)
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

/// Home may stop before any write while it moves a folder to Trash. What is in
/// Trash then goes back into its folder, and every file is there once.
#[test]
fn a_delete_that_stopped_anywhere_can_be_restored() {
    let photos = ["a.jpg", "b.jpg", "inner/c.jpg"];
    let mut stops_with_photos_in_trash = 0;
    for writes in 0.. {
        assert!(writes < 100, "the delete never ends");
        let (dir, context) = archive_fixture();
        let holiday = format!("{}/Documents/Holiday", context.root());
        for photo in photos {
            seed(dir.path(), &format!("{holiday}/{photo}"), photo.as_bytes());
        }
        let stopping = LibraryContext {
            authority: supplied(r4_fixture::ID, ARCHIVE_ROOT).authority,
            store: &WriteRefusingStore,
        };
        WRITES_BEFORE_THE_STOP.set(writes);
        let trash = json!({"op":"trash", "uri":holiday});
        let deleted = try_run(dir.path(), &stopping, trash);
        WRITES_BEFORE_THE_STOP.set(0);

        let in_trash = json!({"op":"list", "uri":format!("{}/.Trash", context.root())});
        let in_trash = run(dir.path(), &context, in_trash);
        let documents = format!("{}/Documents", context.root());
        let documents = rooted_localhost_fs_path(dir.path(), &documents).unwrap();
        let left = photos
            .iter()
            .filter(|photo| documents.join("Holiday").join(photo).exists());
        let left = left.count();
        stops_with_photos_in_trash += usize::from((1..photos.len()).contains(&left));
        for object in in_trash["objects"].as_array().unwrap() {
            let restore = json!({"op":"restore", "uri":object["uri"]});
            let restored = try_run(dir.path(), &context, restore);
            assert!(restored.is_ok(), "stopped after {writes}: {restored:?}");
        }
        let folders = std::fs::read_dir(&documents).unwrap();
        assert_eq!(folders.count(), 1, "stopped after {writes}");
        for photo in photos {
            let photo_there = std::fs::read(documents.join("Holiday").join(photo));
            assert_eq!(
                photo_there.unwrap(),
                photo.as_bytes(),
                "stopped after {writes}"
            );
        }
        if deleted.is_ok() {
            break;
        }
    }
    assert!(stops_with_photos_in_trash > 0, "no stop in the middle");
}

/// A folder with a film that finds no room in Trash stays whole. Home says to
/// empty Trash then, and nothing of this folder goes with it.
#[test]
fn a_folder_that_does_not_fit_into_trash_stays_whole() {
    let files = ["a.jpg", "b/c.jpg", "film.mp4", "z.jpg"];
    let (dir, context) = archive_fixture();
    let holiday = format!("{}/Documents/Holiday", context.root());
    let film = [7; 4096].as_slice();
    for file in files {
        let bytes = if file == "film.mp4" { film } else { b"x" };
        seed(dir.path(), &format!("{holiday}/{file}"), bytes);
    }
    let full = LibraryContext {
        authority: supplied(r4_fixture::ID, ARCHIVE_ROOT).authority,
        store: &WriteRefusingStore,
    };
    let trash = json!({"op":"trash", "uri":holiday});
    WRITES_BEFORE_THE_STOP.set(100);
    // The note about the old place has room, the film has not.
    ROOM.set(2048);
    let refused = try_run(dir.path(), &full, trash.clone());
    WRITES_BEFORE_THE_STOP.set(0);
    ROOM.set(usize::MAX);
    let answer = provider_error_from_for_test(&refused.unwrap_err());
    assert_eq!(answer["message"], TRASH_ON_A_FULL_DISK_MESSAGE);

    run(dir.path(), &context, json!({"op":"empty_trash"}));
    let folder = rooted_localhost_fs_path(dir.path(), &holiday).unwrap();
    for file in files {
        let bytes = if file == "film.mp4" { film } else { b"x" };
        assert_eq!(std::fs::read(folder.join(file)).unwrap(), bytes, "{file}");
    }
    // With room again the same press takes all of it, and all of it comes back.
    let trashed = run(dir.path(), &context, trash);
    assert!(!folder.exists());
    let restore = json!({"op":"restore", "uri":trashed["object"]["uri"]});
    run(dir.path(), &context, restore);
    assert_eq!(std::fs::read(folder.join("film.mp4")).unwrap(), film);
}

/// The disk fills up while a folder goes to Trash, and what is there finds no
/// room for its way back. Nobody is told to delete it, Empty Trash leaves it,
/// and Restore makes the folder whole. The same holds for the way out of Trash.
#[test]
fn a_part_of_a_folder_in_trash_is_never_emptied() {
    let files = ["a.jpg", "b/c.jpg", "film.mp4", "z.jpg"];
    let (dir, context) = archive_fixture();
    let documents = format!("{}/Documents", context.root());
    let holiday = format!("{documents}/Holiday");
    for file in files {
        seed(dir.path(), &format!("{holiday}/{file}"), file.as_bytes());
    }
    let folder = rooted_localhost_fs_path(dir.path(), &holiday).unwrap();
    let still_there = || {
        files
            .iter()
            .filter(|file| folder.join(file).exists())
            .count()
    };
    let full = LibraryContext {
        authority: supplied(r4_fixture::ID, ARCHIVE_ROOT).authority,
        store: &WriteRefusingStore,
    };
    // The notes and two files have room.
    let on_a_disk_that_fills_up = |notes: usize, request: Value| {
        WRITES_BEFORE_THE_STOP.set(notes + 2);
        SYSTEM_REFUSAL.set(Some(libc::ENOSPC));
        let refused = try_run(dir.path(), &full, request).unwrap_err();
        WRITES_BEFORE_THE_STOP.set(0);
        SYSTEM_REFUSAL.set(None);
        provider_error_from_for_test(&refused)
    };
    // Something else that is in Trash, for Empty Trash to take.
    let throw_away = || {
        seed(dir.path(), &format!("{documents}/old.txt"), b"old");
        let old = json!({"op":"trash", "uri":format!("{documents}/old.txt")});
        run(dir.path(), &context, old);
    };
    let in_trash = || {
        let list = json!({"op":"list", "uri":format!("{}/.Trash", context.root())});
        let listed = run(dir.path(), &context, list);
        let listed = listed["objects"].as_array().unwrap().clone();
        assert_eq!(listed.len(), 1, "{listed:?}");
        listed[0].clone()
    };
    let empty = json!({"op":"empty_trash"});
    let restore = |uri: &Value| json!({"op":"restore", "uri":uri});

    let trash = json!({"op":"trash", "uri":holiday});
    let refused = on_a_disk_that_fills_up(1, trash.clone());
    assert_eq!(still_there(), 2, "no stop in the middle");
    assert_eq!(refused["message"], PART_IN_TRASH_MESSAGE);
    // As it says: two are in Trash, two in the folder, and none is lost.
    let part = rooted_localhost_fs_path(dir.path(), &format!("{}/.Trash/Holiday", context.root()));
    let part = part.unwrap();
    for file in files {
        let there = [&folder, &part].map(|place| std::fs::read(place.join(file)).ok());
        let once = there.iter().flatten().collect::<Vec<_>>();
        assert_eq!(once, [file.as_bytes()], "{file}");
    }
    assert_eq!(refused["code"], "library_error");
    throw_away();
    let emptied = run(dir.path(), &context, empty.clone());
    let kept = json!({"deleted_count":1, "kept":["Holiday"]});
    assert_eq!(emptied, kept);
    let part = in_trash();
    assert_eq!(part["metadata"]["part"], true);
    run(dir.path(), &context, restore(&part["uri"]));
    assert_eq!(still_there(), files.len());

    // Whole in Trash, and then only a part of it finds room on the way out.
    let whole = run(dir.path(), &context, trash.clone())["object"]["uri"].clone();
    assert_eq!(in_trash()["metadata"]["part"], Value::Null);
    let refused = on_a_disk_that_fills_up(2, restore(&whole));
    assert_eq!(refused["message"], FULL_DISK_MESSAGE);
    assert_eq!(still_there(), 2, "no stop in the middle");
    throw_away();
    assert_eq!(run(dir.path(), &context, empty.clone()), kept);
    run(dir.path(), &context, restore(&whole));
    for file in files {
        let bytes = std::fs::read(folder.join(file)).unwrap();
        assert_eq!(bytes, file.as_bytes(), "{file}");
    }

    // Whoever names the part itself can delete it, and a whole folder goes.
    on_a_disk_that_fills_up(1, trash.clone());
    let part = in_trash()["uri"].clone();
    let delete = json!({"op":"delete_permanently", "uri":part});
    run(dir.path(), &context, delete);
    run(dir.path(), &context, trash);
    let emptied = run(dir.path(), &context, empty.clone());
    assert_eq!(emptied, json!({"deleted_count":1, "kept":[]}));

    // A link that no restore took along is nowhere else either.
    let links = format!("{}/.Trash/Links", context.root());
    let link = rooted_localhost_fs_path(dir.path(), &format!("{links}/way")).unwrap();
    std::fs::create_dir_all(link.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink("a.txt", &link).unwrap();
    let note = LibraryTrashRecord {
        schema: LIBRARY_TRASH_RECORD_SCHEMA.to_string(),
        trash_uri: links,
        original_uri: format!("{documents}/Links"),
        original_name: "Links".to_string(),
        trashed_at: 1,
        left_links: vec!["/way".to_string()],
        restored_to: Some(format!("{documents}/Links")),
        put_there: None,
        stopped_in: BTreeSet::new(),
        folder: None,
    };
    write_trash_record_in_context(dir.path(), &context, &note).unwrap();
    let emptied = run(dir.path(), &context, empty);
    assert_eq!(emptied, json!({"deleted_count":0, "kept":["Links"]}));
    assert!(link.is_symlink());
}

/// A photo is copied to Trash and one step fails. This disk does not know when a
/// folder was made, so the way back does not join the old one, and the photo is at
/// both places. Home does not say that the one in Trash is the only one.
#[test]
fn a_photo_at_both_places_is_not_called_the_only_one() {
    moving::DISK_KNOWS_NO_BIRTH.set(true);
    let mut at_both = 0;
    for steps in 0.. {
        assert!(steps < 1_000, "the delete never ends");
        let (dir, context) = archive_fixture();
        let holiday = format!("{}/Documents/Holiday", context.root());
        let photo = seed(dir.path(), &format!("{holiday}/a.jpg"), b"photo");
        let in_trash = format!("{}/.Trash/Holiday/a.jpg", context.root());
        let in_trash = rooted_localhost_fs_path(dir.path(), &in_trash).unwrap();
        STOP_ONCE.set(true);
        STOP_AFTER.set(Some(steps));
        let deleted = try_run(dir.path(), &context, json!({"op":"trash", "uri":holiday}));
        STOP_ONCE.set(false);
        if STOP_AFTER.replace(None).is_some() {
            break;
        }
        if !(photo.exists() && in_trash.exists()) {
            continue;
        }
        at_both += 1;
        let told = provider_error_from_for_test(&deleted.unwrap_err());
        assert_eq!(
            told["message"],
            "Home could not finish moving this folder. Some files may be in Trash and some in \
             the folder. No file is lost. If the disk is full, make room on it. Then restore \
             this folder from Trash. Empty Trash leaves it there.",
            "step {steps}"
        );
        // What it says holds: Empty Trash leaves the folder there.
        let emptied = run(dir.path(), &context, json!({"op":"empty_trash"}));
        assert_eq!(emptied["kept"], json!(["Holiday"]), "step {steps}");
        for there in [&photo, &in_trash] {
            assert_eq!(std::fs::read(there).unwrap(), b"photo", "step {steps}");
        }
    }
    moving::DISK_KNOWS_NO_BIRTH.set(false);
    assert!(at_both > 0, "the photo was never at both places");
}

/// While the person is asked, Home cannot read the note of a whole folder and says
/// that it stays. It can read it again before the yes, and the folder does stay.
#[test]
fn empty_trash_leaves_what_the_person_was_told_stays() {
    let (dir, context) = archive_fixture();
    let documents = format!("{}/Documents", context.root());
    let trash_uri = format!("{}/.Trash", context.root());
    let photo = seed(dir.path(), &format!("{documents}/Holiday/a.jpg"), b"photo");
    seed(dir.path(), &format!("{documents}/old.txt"), b"old");
    for name in ["Holiday", "old.txt"] {
        let trash = json!({"op":"trash", "uri":format!("{documents}/{name}")});
        run(dir.path(), &context, trash);
    }
    let holiday = format!("{trash_uri}/Holiday");
    let note = trash_record_uri(context.root(), &holiday);
    let note = rooted_localhost_fs_path(dir.path(), &note).unwrap();
    let readable = std::fs::read(&note).unwrap();
    std::fs::write(&note, b"unreadable").unwrap();
    let listed = run(dir.path(), &context, json!({"op":"list", "uri":trash_uri}));
    let stays: Vec<_> = (listed["objects"].as_array().unwrap().iter())
        .filter(|object| object["metadata"]["part"] == true)
        .map(|object| object["name"].clone())
        .collect();
    assert_eq!(stays, ["Holiday"]);

    std::fs::write(&note, readable).unwrap();
    let empty = json!({"op":"empty_trash", "stays":stays});
    let emptied = run(dir.path(), &context, empty);
    assert_eq!(emptied, json!({"deleted_count":1, "kept":["Holiday"]}));
    run(dir.path(), &context, json!({"op":"restore", "uri":holiday}));
    assert_eq!(std::fs::read(photo).unwrap(), b"photo");
}

/// Home may stop, or one step may fail, anywhere while a folder goes to Trash or
/// comes back. What is a part is marked as one, and Empty Trash takes nothing that
/// is nowhere else. Restore brings all of it back.
#[cfg(unix)]
#[test]
fn empty_trash_never_takes_the_only_copy_after_a_stop() {
    let principal_id = "did:key:z6MkOnlyCopyInTrash";
    let files = ["a.txt", "inner/b.txt"];
    for (op, linked, once, unknown) in [
        ("trash", true, false, false),
        ("trash", true, true, false),
        ("trash", false, false, true),
        ("restore", true, false, false),
        ("restore", true, true, false),
        ("restore", false, false, true),
    ] {
        moving::DISK_KNOWS_NO_BIRTH.set(unknown);
        let mut parts = 0;
        for steps in 0.. {
            assert!(steps < 1_000, "the {op} never ends");
            let case =
                format!("{op}, links {linked}, fails once {once}, unknown {unknown}, {steps}");
            let dir = tempfile::tempdir().unwrap();
            crate::auth::store_test_human_principal(dir.path(), principal_id);
            let root = crate::auth::principal_localhost_root(principal_id);
            let run = |mut request: Value| {
                request["principal_id"] = json!(principal_id);
                let request = ObjectProviderRequest::deserialize(&request).unwrap();
                handle_library_request(dir.path(), request)
            };
            let documents = format!("{root}/Documents");
            let place = |uri: &str| rooted_localhost_fs_path(dir.path(), uri).unwrap();
            for file in files {
                seed(dir.path(), &format!("{documents}/tour/{file}"), b"x");
            }
            if linked {
                let link = place(&format!("{documents}/tour/inner/way"));
                std::os::unix::fs::symlink("elsewhere", link).unwrap();
            }
            let in_trash = format!("{root}/.Trash/tour");
            let restore = json!({"op": "restore", "uri": in_trash});
            let trash = json!({"op": "trash", "uri": format!("{documents}/tour")});
            let request = match op {
                "trash" => trash,
                _ => {
                    run(trash).unwrap();
                    restore.clone()
                }
            };
            STOP_ONCE.set(once);
            STOP_AFTER.with(|left| left.set(Some(steps)));
            let first = run(request);
            let left = STOP_AFTER.with(|left| left.replace(None));
            STOP_ONCE.set(false);
            if matches!(left, Some(1..)) {
                break;
            }
            // Where each thing is, by its place in the folder.
            let there = |folder: &Path, thing: &str| folder.join(thing).symlink_metadata().is_ok();
            let trashed = place(&in_trash);
            let kept_in_trash = files.iter().filter(|file| there(&trashed, file)).count();
            let list = json!({"op": "list", "uri": format!("{root}/.Trash")});
            let listed = run(list).unwrap();
            let listed = listed["objects"].as_array().unwrap();
            let part = listed.iter().any(|one| one["metadata"]["part"] == true);
            // What is not marked as a part is whole, or nothing of it is there.
            assert!(
                part || [0, files.len()].contains(&kept_in_trash),
                "{case}: {kept_in_trash}"
            );
            if part && op == "trash" {
                let told = format!("{:#}", first.unwrap_err());
                assert!(
                    !told.contains(TRASH_ON_A_FULL_DISK_MESSAGE),
                    "{case}: {told}"
                );
            }
            let emptied = run(json!({"op": "empty_trash"})).unwrap();
            let kept: &[&str] = if part { &["tour"] } else { &[] };
            assert_eq!(emptied["kept"], json!(kept), "{case}");
            if !part && kept_in_trash == files.len() {
                continue;
            }
            parts += usize::from(part);
            if trashed.exists() {
                run(restore).unwrap_or_else(|error| panic!("{case}: {error:#}"));
            }
            let folders = names_in(&place(&documents));
            assert!(unknown || folders == ["tour"], "{case}: {folders:?}");
            let links: &[&str] = if linked { &["inner/way"] } else { &[] };
            for thing in files.iter().chain(links) {
                let found = folders
                    .iter()
                    .any(|folder| there(&place(&documents).join(folder), thing));
                assert!(found, "{case}: {thing} is gone");
            }
        }
        assert!(parts > 0, "{op}, links {linked}: no part in Trash");
    }
    moving::DISK_KNOWS_NO_BIRTH.set(false);
}

/// A restore stopped on its way to one place, and the next one stopped on its way
/// to another. Files may be at each of them, so what is in Trash is not whole, and
/// Empty Trash takes no file that is nowhere else.
#[test]
fn empty_trash_takes_nothing_that_two_stopped_restores_left() {
    two_restores_then_empty_trash(false);
}

/// The same when the next one can make no folder there, was stopped too, and is
/// tried again: Home then forgets that place, where nothing is, but not the first.
#[cfg(unix)]
#[test]
fn empty_trash_takes_nothing_after_a_stopped_and_two_failed_restores() {
    two_restores_then_empty_trash(true);
}

fn two_restores_then_empty_trash(fails: bool) {
    let principal_id = "did:key:z6MkTwoStoppedRestores";
    let files = ["a.txt", "inner/b.txt"];
    let mut kept = 0;
    'first: for first in 0.. {
        assert!(first < 1_000, "the first restore never ends");
        for second in 0.. {
            assert!(second < 1_000, "the second restore never ends");
            let case = format!("{first}, then {second}");
            let dir = tempfile::tempdir().unwrap();
            crate::auth::store_test_human_principal(dir.path(), principal_id);
            let root = crate::auth::principal_localhost_root(principal_id);
            let run = |mut request: Value| {
                request["principal_id"] = json!(principal_id);
                let request = ObjectProviderRequest::deserialize(&request).unwrap();
                handle_library_request(dir.path(), request)
            };
            let place = |uri: &str| rooted_localhost_fs_path(dir.path(), uri).unwrap();
            for file in files {
                seed(dir.path(), &format!("{root}/Documents/tour/{file}"), b"x");
            }
            run(json!({"op": "trash", "uri": format!("{root}/Documents/tour")})).unwrap();
            let stopped = |to: &str, steps: usize| {
                STOP_AFTER.with(|left| left.set(Some(steps)));
                let _ = run(
                    json!({"op": "restore", "uri": format!("{root}/.Trash/tour"),
                    "target_uri": format!("{root}/{to}/tour")}),
                );
                STOP_AFTER.with(|left| left.replace(None)) == Some(0)
            };
            if !stopped("Pictures", first) {
                break 'first;
            }
            #[cfg(unix)]
            let may_write = |mode| {
                use std::os::unix::fs::PermissionsExt as _;
                let music = place(&format!("{root}/Music"));
                std::fs::create_dir_all(&music).unwrap();
                std::fs::set_permissions(music, std::fs::Permissions::from_mode(mode)).unwrap();
            };
            #[cfg(unix)]
            if fails {
                may_write(0o500);
            }
            let ended = !stopped("Music", second);
            #[cfg(unix)]
            if fails {
                assert!(!stopped("Music", 1_000), "{case}: a stop, not a failure");
                may_write(0o700);
                let music = place(&format!("{root}/Music/tour"));
                assert!(!music.exists(), "{case}: the second restore did not fail");
            }
            let emptied = run(json!({"op": "empty_trash"})).unwrap();
            kept += emptied["kept"].as_array().unwrap().len();
            for file in files {
                let there = ["Pictures", "Music", ".Trash"]
                    .iter()
                    .any(|at| place(&format!("{root}/{at}/tour/{file}")).exists());
                let whole = emptied["deleted_count"] == 1;
                assert!(there || whole, "{case}: {file} is gone");
            }
            // It goes only when all of it was there, or nothing but its empty folders.
            if emptied["deleted_count"] == 1 {
                let elsewhere = files.iter().filter(|file| {
                    let mut places = ["Pictures", "Music"].iter();
                    places.any(|at| place(&format!("{root}/{at}/tour/{file}")).exists())
                });
                let elsewhere = elsewhere.count();
                assert!(
                    [0, files.len()].contains(&elsewhere),
                    "{case}: {elsewhere} restored, and Empty Trash took the rest"
                );
            }
            if ended {
                break;
            }
        }
    }
    assert!(kept > 0, "no part in Trash");
}

/// The disk is full before any of the writes of a delete, for a moment or for
/// good. Whoever does what Home says then loses nothing.
#[test]
fn what_home_says_on_a_full_disk_costs_no_file() {
    let files = ["a.jpg", "b/c.jpg", "z.jpg"];
    for (once, unknown) in [(false, false), (true, false), (false, true), (true, true)] {
        moving::DISK_KNOWS_NO_BIRTH.set(unknown);
        let (mut advised, mut parts) = (0, 0);
        for writes in 0.. {
            assert!(writes < 100, "the delete never ends");
            let case = format!("once {once}, unknown {unknown}, {writes}");
            let (dir, context) = archive_fixture();
            let holiday = format!("{}/Documents/Holiday", context.root());
            for file in files {
                seed(dir.path(), &format!("{holiday}/{file}"), b"photo");
            }
            REFUSES_ONCE.set(once);
            SYSTEM_REFUSAL.set(Some(libc::ENOSPC));
            let full = LibraryContext {
                authority: supplied(r4_fixture::ID, ARCHIVE_ROOT).authority,
                store: &WriteRefusingStore,
            };
            WRITES_BEFORE_THE_STOP.set(writes);
            let trash = json!({"op":"trash", "uri":holiday});
            let done = try_run(dir.path(), &full, trash);
            WRITES_BEFORE_THE_STOP.set(0);
            SYSTEM_REFUSAL.set(None);
            REFUSES_ONCE.set(false);
            let Err(refused) = done else {
                break;
            };
            let message = provider_error_from_for_test(&refused)["message"].clone();
            let emptied = run(dir.path(), &context, json!({"op":"empty_trash"}));
            let part = emptied["kept"] == json!(["Holiday"]);
            if message == TRASH_ON_A_FULL_DISK_MESSAGE {
                assert!(!part, "{case}: Home says to empty Trash over a part");
                advised += 1;
            } else if !part {
                // All of it was in Trash, as the person wished.
                assert_eq!(message, FULL_DISK_MESSAGE, "{case}");
                continue;
            }
            parts += usize::from(part);
            let holds = |uri: &str, file: &str| {
                let folder = rooted_localhost_fs_path(dir.path(), uri).unwrap();
                std::fs::read(folder.join(file)).is_ok_and(|bytes| bytes == b"photo")
            };
            let in_trash = format!("{}/.Trash/Holiday", context.root());
            for file in files {
                let found = holds(&holiday, file) || holds(&in_trash, file);
                assert!(found, "{case}: {file} is gone");
            }
        }
        assert!(advised > 0, "Home never said what helps");
        assert!(parts > 0, "no part in Trash");
    }
    moving::DISK_KNOWS_NO_BIRTH.set(false);
}

/// A folder that is in Trash completely does not join a later one with its name.
#[test]
fn a_folder_from_trash_does_not_join_a_later_one_with_its_name() {
    let (dir, context) = archive_fixture();
    let holiday = format!("{}/Documents/Holiday", context.root());
    seed(dir.path(), &format!("{holiday}/a.jpg"), b"a");
    let trashed = run(dir.path(), &context, json!({"op":"trash", "uri":holiday}));
    let later = seed(dir.path(), &format!("{holiday}/b.jpg"), b"b");
    let restore = json!({"op":"restore", "uri":trashed["object"]["uri"]});
    let restored = run(dir.path(), &context, restore);
    assert_ne!(restored["object"]["uri"], json!(holiday));
    let folder = std::fs::read_dir(later.parent().unwrap()).unwrap();
    assert_eq!(folder.count(), 1);
}

/// Runs `request` until Home stops before a write, after so many of them.
fn stops_after(data_dir: &Path, writes: usize, request: Value) -> bool {
    let stopping = LibraryContext {
        authority: supplied(r4_fixture::ID, ARCHIVE_ROOT).authority,
        store: &WriteRefusingStore,
    };
    WRITES_BEFORE_THE_STOP.set(writes);
    let done = try_run(data_dir, &stopping, request);
    WRITES_BEFORE_THE_STOP.set(0);
    done.is_err()
}

fn names_in(folder: &Path) -> Vec<String> {
    let entries = std::fs::read_dir(folder).into_iter().flatten();
    let mut names: Vec<_> = entries
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

/// The same when Home stopped anywhere in a delete, a restore or a rename, and
/// somebody made another folder with that name since. It keeps what it holds and
/// gets nothing, also when its file is the same, and on a disk that does not know
/// when a folder was made.
#[test]
fn a_stopped_move_joins_no_later_folder() {
    let photos = ["a.jpg", "b.jpg", "c.jpg"];
    for (op, unknown) in [
        ("trash", false),
        ("restore", false),
        ("rename", false),
        ("trash", true),
        ("restore", true),
        ("rename", true),
    ] {
        moving::DISK_KNOWS_NO_BIRTH.set(unknown);
        let (mut whole, mut halves) = (0, 0);
        for writes in 0.. {
            assert!(writes < 100, "the {op} never ends");
            let case = format!("{op}, unknown {unknown}, {writes}");
            let (dir, context) = archive_fixture();
            let documents = format!("{}/Documents", context.root());
            let documents_path = rooted_localhost_fs_path(dir.path(), &documents).unwrap();
            let holiday = format!("{documents}/Holiday");
            let in_trash = format!("{}/.Trash/Holiday", context.root());
            for photo in photos {
                seed(dir.path(), &format!("{holiday}/{photo}"), b"photo");
            }
            let trash = json!({"op":"trash", "uri":holiday});
            let restore = json!({"op":"restore", "uri":in_trash});
            // Where the later folder comes, and what goes on after the stop.
            let (request, place, again) = match op {
                "trash" => (trash, "Holiday", restore),
                "restore" => {
                    run(dir.path(), &context, trash);
                    (restore.clone(), "Holiday", restore)
                }
                _ => {
                    let rename = json!({"op":"rename", "uri":holiday, "name":"Trip"});
                    (rename.clone(), "Trip", rename)
                }
            };
            if !stops_after(dir.path(), writes, request) {
                break;
            }
            let from = again["uri"].as_str().unwrap();
            let from = rooted_localhost_fs_path(dir.path(), from).unwrap();
            let left = names_in(&from);
            let place = documents_path.join(place);
            match photos.len() - left.len() {
                0 => whole += 1,
                _ if !left.is_empty() => halves += 1,
                _ => {}
            }
            if left.is_empty() {
                continue;
            }
            // The person puts away what is there and begins anew.
            if place.exists() {
                std::fs::rename(&place, documents_path.join("Old")).unwrap();
            }
            std::fs::create_dir_all(&place).unwrap();
            std::fs::write(place.join("a.jpg"), b"photo").unwrap();
            let done = try_run(dir.path(), &context, again);
            assert_eq!(done.is_err(), op == "rename", "{case}: {done:?}");
            assert_eq!(names_in(&place), ["a.jpg"], "{case}");
            if let Ok(done) = done {
                let uri = done["object"]["uri"].as_str().unwrap();
                let restored = rooted_localhost_fs_path(dir.path(), uri).unwrap();
                assert_eq!(names_in(&restored), left, "{case}");
            } else {
                assert_eq!(names_in(&from), left, "{case}");
            }
        }
        assert!(halves > 0, "{op}: no stop in the middle");
        assert!(whole > 0, "{op}: no stop with a whole folder");
    }
    moving::DISK_KNOWS_NO_BIRTH.set(false);
}

/// A restore that stops goes on at the place where it began. On a disk that does
/// not know when a folder was made, the rest goes beside it.
#[test]
fn a_restore_that_stopped_goes_on_in_its_own_folder() {
    let photos = ["a.jpg", "b.jpg", "c.jpg"];
    for unknown in [false, true] {
        moving::DISK_KNOWS_NO_BIRTH.set(unknown);
        let mut halves = 0;
        for writes in 0.. {
            assert!(writes < 100, "the restore never ends");
            let case = format!("unknown {unknown}, {writes}");
            let (dir, context) = archive_fixture();
            let holiday = format!("{}/Documents/Holiday", context.root());
            for photo in photos {
                seed(dir.path(), &format!("{holiday}/{photo}"), photo.as_bytes());
            }
            let folder = rooted_localhost_fs_path(dir.path(), &holiday).unwrap();
            let trashed = run(dir.path(), &context, json!({"op":"trash", "uri":holiday}));
            let restore = json!({"op":"restore", "uri":trashed["object"]["uri"]});
            if !stops_after(dir.path(), writes, restore.clone()) {
                break;
            }
            let there = names_in(&folder);
            halves += usize::from((1..photos.len()).contains(&there.len()));
            if there.len() < photos.len() {
                run(dir.path(), &context, restore);
            }
            let documents = folder.parent().unwrap();
            let folders = names_in(documents);
            let beside = usize::from(unknown && (1..photos.len()).contains(&there.len()));
            assert_eq!(folders.len(), 1 + beside, "{case}: {folders:?}");
            let mut found: Vec<_> = folders
                .iter()
                .flat_map(|name| names_in(&documents.join(name)))
                .collect();
            found.sort();
            assert_eq!(found, photos, "{case}");
        }
        assert!(halves > 0, "no stop in the middle");
    }
    moving::DISK_KNOWS_NO_BIRTH.set(false);
}

/// A delete on a full disk says so, and what helps. The file stays.
#[test]
fn a_delete_on_a_full_disk_says_what_helps() {
    let (dir, context) = archive_fixture();
    let uri = format!("{}/Documents/film.mp4", context.root());
    let film = seed(dir.path(), &uri, b"film");
    let full = LibraryContext {
        authority: supplied(r4_fixture::ID, ARCHIVE_ROOT).authority,
        store: &WriteRefusingStore,
    };
    let trash = json!({"op":"trash", "uri":uri});
    // The note about the old place, then the film itself.
    for writes in [0, 1] {
        for (code, said) in [
            (libc::ENOSPC, TRASH_ON_A_FULL_DISK_MESSAGE),
            (libc::EDQUOT, TRASH_ON_A_FULL_DISK_MESSAGE),
            (libc::EIO, LIBRARY_INTERNAL_ERROR_MESSAGE),
        ] {
            WRITES_BEFORE_THE_STOP.set(writes);
            SYSTEM_REFUSAL.set(Some(code));
            let refused = try_run(dir.path(), &full, trash.clone()).unwrap_err();
            WRITES_BEFORE_THE_STOP.set(0);
            SYSTEM_REFUSAL.set(None);
            let answer = provider_error_from_for_test(&refused);
            assert_eq!(answer["message"], said, "{refused:#}");
            assert_eq!(std::fs::read(&film).unwrap(), b"film");
        }
    }
    run(dir.path(), &context, trash);
}

/// Only a delete speaks of Trash. Saving, copying, compressing, extracting and
/// restoring say that the disk is full. Every file stays as it was.
#[test]
fn a_full_disk_speaks_of_trash_only_for_a_delete() {
    let (dir, context) = archive_fixture();
    let documents = format!("{}/Documents", context.root());
    let pack = format!("{documents}/Pack.zip");
    let note = format!("{documents}/note.txt");
    seed(dir.path(), &pack, &zip_of(&[("sea.jpg", b"sea")]));
    seed(dir.path(), &note, b"mine");
    seed(dir.path(), &format!("{documents}/film.mp4"), b"film");
    let film = json!({"op":"trash", "uri":format!("{documents}/film.mp4")});
    let film = run(dir.path(), &context, film)["object"]["uri"].clone();
    let full = LibraryContext {
        authority: supplied(r4_fixture::ID, ARCHIVE_ROOT).authority,
        store: &WriteRefusingStore,
    };
    let before = snapshot(dir.path());
    for request in [
        json!({"op":"write", "uri":note, "data":"bmV3"}),
        json!({"op":"copy", "uri":note, "target_parent_uri":documents}),
        json!({"op":"compress_archive", "uri":note}),
        json!({"op":"archive_extract_entries", "uri":pack, "destination_uri":documents,
               "entries":["/"], "conflict_policy":"replace"}),
        json!({"op":"restore", "uri":film}),
    ] {
        SYSTEM_REFUSAL.set(Some(libc::ENOSPC));
        let refused = try_run(dir.path(), &full, request.clone());
        SYSTEM_REFUSAL.set(None);
        let answer = provider_error_from_for_test(&refused.unwrap_err());
        let said = "The disk of this Home is full. Make room on it, then try again.";
        assert_eq!(answer["message"], said, "{request}");
        let after = snapshot(dir.path());
        for (path, bytes) in &before {
            assert_eq!(after.get(path), Some(bytes), "{request}: {path:?}");
        }
    }
}

/// A thing in Trash whose old place Home does not know is restored too: it goes
/// to Documents and replaces nothing there.
#[test]
fn a_restore_without_a_known_place_goes_to_documents() {
    let (dir, context) = archive_fixture();
    let root = context.root().to_string();
    for photo in ["a.jpg", "b.jpg"] {
        let uri = format!("{root}/.Trash/Holiday/{photo}");
        seed(dir.path(), &uri, b"old");
    }
    seed(dir.path(), &format!("{root}/Documents/a.jpg"), b"new");
    let restore = |uri: String| {
        let restored = run(dir.path(), &context, json!({"op":"restore", "uri":uri}));
        restored["object"]["uri"].as_str().unwrap().to_string()
    };
    let photo = restore(format!("{root}/.Trash/Holiday/a.jpg"));
    assert!(
        photo.starts_with(&format!("{root}/Documents/a (")),
        "{photo}"
    );
    let folder = restore(format!("{root}/.Trash/Holiday"));
    assert_eq!(folder, format!("{root}/Documents/Holiday"));
    for (uri, bytes) in [
        (photo, b"old"),
        (format!("{folder}/b.jpg"), b"old"),
        (format!("{root}/Documents/a.jpg"), b"new"),
    ] {
        let path = rooted_localhost_fs_path(dir.path(), &uri).unwrap();
        assert_eq!(std::fs::read(path).unwrap(), bytes, "{uri}");
    }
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

/// A file keeps its name in a downloaded or compressed folder. Only the archive
/// itself is not named after the dot.
#[test]
fn an_archive_keeps_names_with_a_dot_at_their_ends() {
    let (dir, context) = archive_fixture();
    let folder = format!("{}/Documents/.site", context.root());
    let names = [".site/.env", ".site/env", ".site/.git/etc.", ".site/a b"];
    let expected = names.map(|name| (name, name.as_bytes()));
    for (name, bytes) in expected {
        let uri = format!("{}/Documents/{name}", context.root());
        seed(dir.path(), &uri, bytes);
    }
    for (format, filename) in [
        (LibraryArchiveFormat::TarGz, "site.tar.gz"),
        (LibraryArchiveFormat::Zip, "site.zip"),
    ] {
        let (_, named, bytes) =
            library_download_object_in_context(dir.path(), &context, &folder, format).unwrap();
        assert_eq!(named, filename);
        assert_eq!(archive_files(&bytes, format), files(&expected));
    }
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
    let pure = archive_entries_for_object(object.clone(), &uri, "Pack.zip", bytes.clone(), None);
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
    assert!(refused.is_err());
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

/// "Replace existing file" keeps the old file until the new one is there, and
/// replaces files only: a folder or a link with that name stays.
#[test]
fn replacing_from_an_archive_takes_nothing_away_before_the_new_file_is_there() {
    let (dir, context) = archive_fixture();
    let documents = format!("{}/Documents", context.root());
    let uri = format!("{documents}/Pack.zip");
    let names = ["a.txt", "Holiday", "way", "b.txt"];
    seed(
        dir.path(),
        &uri,
        &zip_of(&names.map(|name| (name, &b"new"[..]))),
    );
    let out = format!("{documents}/Out");
    let old = seed(dir.path(), &format!("{out}/a.txt"), b"old");
    let photo = seed(dir.path(), &format!("{out}/Holiday/sea.jpg"), b"sea");
    let way = old.with_file_name("way");
    std::os::unix::fs::symlink("a.txt", &way).unwrap();
    let replace = json!({"op":"archive_extract_entries", "uri":uri, "destination_uri":out,
                         "entries":["/"], "conflict_policy":"replace"});

    let stopping = LibraryContext {
        authority: supplied(r4_fixture::ID, ARCHIVE_ROOT).authority,
        store: &WriteRefusingStore,
    };
    assert!(try_run(dir.path(), &stopping, replace.clone()).is_err());
    assert_eq!(std::fs::read(&old).unwrap(), b"old");

    let replaced = run(dir.path(), &context, replace);
    assert_eq!(std::fs::read(&old).unwrap(), b"new");
    assert_eq!(std::fs::read(old.with_file_name("b.txt")).unwrap(), b"new");
    assert_eq!(std::fs::read(&photo).unwrap(), b"sea");
    assert_eq!(std::fs::read_link(&way).unwrap(), Path::new("a.txt"));
    let receipt = &replaced["receipt"];
    assert_eq!(receipt["status"], "completed_with_blocked_entries");
    assert_eq!(receipt["progress"]["written_entries"], 2, "{replaced}");
    let reason = "A folder or a link has this name and stays as it is";
    assert_eq!(
        replaced["blocked"],
        json!([
            { "path": "Holiday", "reason": reason },
            { "path": "way", "reason": reason },
        ])
    );
}

/// Chosen entries stay out of Home's own folders as those of a whole archive
/// do, whatever the letters, the kind of entry and the choice for old files.
#[test]
fn a_chosen_entry_does_not_go_into_homes_own_folders() {
    let (dir, context) = archive_fixture();
    let root = context.root().to_string();
    let uri = format!("{root}/Documents/Pack.zip");
    let own = [
        ".AppData/ElastOS/Chat/direct-messages.json",
        ".appdata/elastos/New/notes.json",
        ".Trash/sea.jpg",
        ".TRASH",
    ];
    let mut entries = own.map(|name| (name, &b"from the archive"[..])).to_vec();
    entries.push(("sea.jpg", b"from the archive"));
    seed(dir.path(), &uri, &zip_of(&entries));
    let messages = seed(dir.path(), &format!("{root}/{}", own[0]), b"mine");
    for policy in ["replace", "keep_both", "skip"] {
        // A folder that is chosen brings what is in it.
        for chosen in [&own[..], &[".AppData", ".appdata", ".Trash", ".TRASH"]] {
            let mut chosen = chosen.to_vec();
            chosen.push("sea.jpg");
            let answer = run(
                dir.path(),
                &context,
                json!({"op":"archive_extract_entries", "uri":uri, "destination_uri":root,
                       "entries":chosen, "conflict_policy":policy}),
            );
            let blocked = answer["blocked"].as_array().unwrap();
            let paths: Vec<_> = blocked.iter().map(|entry| &entry["path"]).collect();
            assert_eq!(paths, own, "{policy}");
            for entry in blocked {
                assert_eq!(
                    entry["reason"],
                    "Archive entries do not go into Home's own folders"
                );
            }
            assert_eq!(std::fs::read(&messages).unwrap(), b"mine", "{policy}");
            let folder = messages.parent().unwrap();
            assert_eq!(std::fs::read_dir(folder).unwrap().count(), 1, "{policy}");
        }
    }
    // Anywhere else those names are the person's own.
    let elsewhere = run(
        dir.path(),
        &context,
        json!({"op":"archive_extract_entries", "uri":uri,
               "destination_uri":format!("{root}/Documents/Old"), "entries":own}),
    );
    assert_eq!(elsewhere["blocked"], json!([]));
    assert_eq!(elsewhere["receipt"]["progress"]["written_entries"], 4);
}

/// A file beside Home's own folders stays too when "Replace existing file" is
/// chosen, and is named, whether it was chosen itself or with its folder.
#[test]
fn a_chosen_entry_replaces_nothing_beside_homes_own_folders() {
    let (dir, context) = archive_fixture();
    let root = context.root().to_string();
    let uri = format!("{root}/Documents/Pack.zip");
    let note = ".AppData/notes.txt";
    let entries = [note, "sea.jpg"].map(|name| (name, &b"from the archive"[..]));
    seed(dir.path(), &uri, &zip_of(&entries));
    let mine = seed(dir.path(), &format!("{root}/{note}"), b"mine");
    let sea = seed(dir.path(), &format!("{root}/sea.jpg"), b"old");
    for chosen in [note, ".AppData"] {
        let answer = run(
            dir.path(),
            &context,
            json!({"op":"archive_extract_entries", "uri":uri, "destination_uri":root,
                   "entries":[chosen, "sea.jpg"], "conflict_policy":"replace"}),
        );
        assert_eq!(std::fs::read(&mine).unwrap(), b"mine", "{chosen}");
        assert_eq!(std::fs::read(&sea).unwrap(), b"from the archive");
        let reason = "What is beside Home's own folders stays as it is";
        assert_eq!(
            answer["blocked"],
            json!([{ "path": note, "reason": reason }])
        );
    }
}

/// The contents of every file that Library lists in `folder` and opens there.
fn opened(data_dir: &Path, context: &LibraryContext<'_>, folder: &str) -> Vec<String> {
    let mut contents = Vec::new();
    let listed = run(data_dir, context, json!({"op":"list", "uri":folder}));
    for object in listed["objects"].as_array().unwrap() {
        let uri = object["uri"].as_str().unwrap();
        if object["kind"] == "directory" {
            contents.extend(opened(data_dir, context, uri));
        } else {
            let read = try_run(data_dir, context, json!({"op":"read", "uri":uri}));
            let read = read.map(|read| String::from_utf8(decoded(&read)).unwrap());
            contents.push(read.unwrap_or_else(|error| format!("{uri}: {error}")));
        }
    }
    contents.sort();
    contents
}

#[test]
fn library_writes_and_stats_an_object_beyond_path_max() {
    let home = tempfile::tempdir().unwrap();
    // Keep the 15-folder limit under Documents and exceed PATH_MAX on Linux and macOS.
    let dir = home.path().join("d".repeat(255));
    std::fs::create_dir(&dir).unwrap();
    let principal = "person:local:library-long-path";
    crate::auth::store_test_principal_root_protection(&dir, principal);
    let context = LibraryContext::existing(&dir, principal).unwrap();
    let folders = format!("{}/", "x".repeat(255)).repeat(15);
    let uri = format!("{}/Documents/{folders}file.txt", context.root());
    let path = rooted_localhost_fs_path(&dir, &uri).unwrap();
    assert!(path.parent().unwrap().as_os_str().len() > 4096);

    run(
        &dir,
        &context,
        json!({"op":"write", "uri":uri, "data":"bmV3"}),
    );
    let stat = run(&dir, &context, json!({"op":"stat", "uri":uri}));
    assert_eq!(stat["object"]["uri"], uri);
    assert_eq!(stat["object"]["size"], 3);
    assert_eq!(
        stat["object"]["revision"],
        format!("rev:{}", hex::encode(Sha256::digest(b"new")))
    );
    let read = run(&dir, &context, json!({"op":"read", "uri":uri}));
    assert_eq!(decoded(&read), b"new");
    // Home looks at every file before it starts and before it unlocks.
    let root = context.root().to_string();
    let declaration = crate::auth::PrincipalRootUpgradeDeclarationV1 {
        inventory: crate::api::auth_gateway::principal_root_protected_object_inventory(&dir, &root),
        principal_id: principal.into(),
        localhost_root: root,
    };
    let ready = crate::auth::verify_declared_principal_roots_ready(&dir, &[declaration]);
    assert_eq!(ready.unwrap(), Vec::<String>::new());
}

/// A disk that takes "Readme.txt" for "README.txt" keeps every file of an
/// archive too, and each one opens where Library shows it.
#[test]
fn files_of_an_archive_whose_names_differ_only_in_capital_letters_all_open() {
    let dir = tempfile::tempdir().unwrap();
    let principal = "person:local:library-capital-letters";
    crate::auth::store_test_human_principal(dir.path(), principal);
    crate::auth::store_test_principal_root_protection(dir.path(), principal);
    let context = LibraryContext::existing(dir.path(), principal).unwrap();
    let documents = format!("{}/Documents", context.root());
    let save = |uri: &str, bytes: &[u8]| {
        let data = base64::engine::general_purpose::STANDARD.encode(bytes);
        run(
            dir.path(),
            &context,
            json!({"op":"write", "uri":uri, "data":data}),
        );
    };
    let uri = format!("{documents}/Pack.zip");
    let names = [
        "README.txt",
        "Readme.txt",
        "Photos/sea.jpg",
        "photos/Sea.jpg",
        "photos/hill.jpg",
        "Photos/hill.jpg",
    ];
    save(&uri, &zip_of(&names.map(|name| (name, name.as_bytes()))));
    let mut all = names.map(str::to_string).to_vec();
    all.sort();

    let whole = run(
        dir.path(),
        &context,
        json!({"op":"extract_archive", "uri":uri}),
    );
    let whole = whole["object"]["uri"].as_str().unwrap();
    assert_eq!(opened(dir.path(), &context, whole), all);

    all.push("the person's own".to_string());
    for policy in ["keep_both", "replace"] {
        let out = format!("{documents}/{policy}");
        save(&format!("{out}/readme.TXT"), b"the person's own");
        let selected = run(
            dir.path(),
            &context,
            json!({"op":"archive_extract_entries", "uri":uri, "destination_uri":out,
                   "entries":["/"], "conflict_policy":policy}),
        );
        assert_eq!(selected["receipt"]["progress"]["written_entries"], 6);
        assert_eq!(opened(dir.path(), &context, &out), all, "{policy}");
    }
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

#[test]
fn object_line_limit_matches_the_content_limit() {
    assert_eq!(
        MAX_OBJECT_LINE_BYTES,
        elastos_common::MAX_WHOLE_CONTENT_BYTES
    );
}

#[test]
fn object_line_is_only_built_for_unix_or_tests() {
    let source = include_str!("../library.rs");
    let (before, _) = source.split_once("fn object_line(").unwrap();
    assert!(before.trim_end().ends_with("#[cfg(any(unix, test))]"));
}

#[test]
fn max_object_line_bytes_is_gated_for_supported_targets() {
    let source = include_str!("../library.rs");
    let (before, _) = source
        .split_once("const MAX_OBJECT_LINE_BYTES:")
        .expect("MAX_OBJECT_LINE_BYTES");
    assert!(
        before
            .trim_end()
            .ends_with("#[cfg(any(unix, windows, test))]"),
        "MAX_OBJECT_LINE_BYTES must stay gated with its readers"
    );
}

#[test]
fn object_line_refuses_coordinator_ops_before_loading_keys() {
    let home = tempfile::tempdir().unwrap();
    let principal = "person:local:ada";
    let protection = crate::auth::store_test_principal_root_protection(home.path(), principal);
    let uri = format!("{}/Documents/file.txt", protection.localhost_root);
    seed(home.path(), &uri, b"kept");
    let key_path = home
        .path()
        .join("ElastOS/System/Auth/recovery-archive.key.enc");
    let before = std::fs::read(&key_path).unwrap();
    for op in [
        "publish",
        "publish_progress",
        "unpublish",
        "repair",
        "discard_protection",
        "unfinished_protections",
        "list_runtime_custody",
        "import_runtime_custody",
        "buy",
        "buy_offer",
        "download_owned_copy",
        "open_viewer",
        "read_viewer",
        "close_viewer",
    ] {
        let request = match op {
            "list_runtime_custody" => json!({"op":op,"principal_id":principal}),
            "import_runtime_custody" => {
                json!({"op":op,"principal_id":principal,"listing_uri":uri})
            }
            "buy" | "open_viewer" => json!({"op":op,"principal_id":principal,"mint_id":"mint"}),
            "read_viewer" | "close_viewer" => json!({
                "op":op,
                "principal_id":principal,
                "mint_id":"mint",
                "viewer_session_handle":"handle"
            }),
            "download_owned_copy" => {
                json!({"op":op,"principal_id":principal,"mint_id":"mint"})
            }
            "buy_offer" => json!({
                "op":op,
                "principal_id":principal,
                "item":{
                    "chain_namespace":"eip155",
                    "network":"1",
                    "ledger":"0xabc",
                    "token_id":"1"
                },
                "asset_uri":uri,
                "seller":"did:key:z6Mkseller",
                "agreed":{"price":"1","pay_token":"0x0","quantity":"1"}
            }),
            _ => json!({"op":op,"principal_id":principal,"uri":uri}),
        };
        let err = object_line(home.path(), &request.to_string())
            .err()
            .unwrap_or_else(|| panic!("{op} was admitted"));
        assert!(
            err.to_string()
                .contains("library content operation requires Runtime content coordinator"),
            "{op}: {err}"
        );
        assert!(!err.to_string().contains("_runtime_object_dek"), "{op}");
    }
    assert_eq!(std::fs::read(&key_path).unwrap(), before);
}

#[test]
fn object_line_refuses_local_sync_before_loading_keys() {
    let home = tempfile::tempdir().unwrap();
    let principal = "person:local:ada";
    let protection = crate::auth::store_test_principal_root_protection(home.path(), principal);
    let uri = format!("{}/Documents/file.txt", protection.localhost_root);
    seed(home.path(), &uri, b"kept");
    let key_path = home
        .path()
        .join("ElastOS/System/Auth/recovery-archive.key.enc");
    let plain_path = home.path().join("ElastOS/System/Auth/recovery-archive.key");
    let before = std::fs::read(&key_path).unwrap();
    std::fs::remove_file(&key_path).unwrap();
    let request = json!({"op":"sync","principal_id":principal,"uri":uri});
    let err = object_line(home.path(), &request.to_string())
        .err()
        .expect("local Sync must be refused before key unwrap");
    assert!(
        err.to_string()
            .contains("library sync is only supported for Spaces objects"),
        "{err}"
    );
    assert!(!err.to_string().contains("_runtime_object_dek"), "{err}");
    assert!(
        !key_path.exists(),
        "local Sync must not create recovery-archive.key.enc"
    );
    assert!(
        !plain_path.exists(),
        "local Sync must not create recovery-archive.key"
    );
    crate::auth::archive_custody::assert_no_archive_key_files(home.path()).unwrap();
    std::fs::write(&key_path, &before).unwrap();
}

#[test]
fn object_helper_refuses_local_sync_before_authority_bind() {
    let home = tempfile::tempdir().unwrap();
    let principal = "person:local:ada";
    let protection = crate::auth::store_test_principal_root_protection(home.path(), principal);
    let uri = format!("{}/Documents/file.txt", protection.localhost_root);
    let reply = handle_admitted_object_request(
        home.path(),
        json!({"op":"sync","principal_id":principal,"uri":uri}),
    );
    assert_eq!(reply["status"], "error", "{reply}");
    assert!(
        reply["message"]
            .as_str()
            .unwrap_or_default()
            .contains("library sync is only supported for Spaces objects"),
        "{reply}"
    );
}

struct RecordingObjectProvider {
    requests: std::sync::Mutex<Vec<Value>>,
}

#[async_trait::async_trait]
impl Provider for RecordingObjectProvider {
    async fn handle(
        &self,
        _request: elastos_runtime::provider::ResourceRequest,
    ) -> Result<elastos_runtime::provider::ResourceResponse, elastos_runtime::provider::ProviderError>
    {
        Err(elastos_runtime::provider::ProviderError::Provider(
            "raw requests only".into(),
        ))
    }

    fn schemes(&self) -> Vec<&'static str> {
        vec!["object"]
    }

    fn name(&self) -> &'static str {
        "recording-object"
    }

    async fn send_raw(
        &self,
        request: &Value,
    ) -> Result<Value, elastos_runtime::provider::ProviderError> {
        self.requests.lock().unwrap().push(request.clone());
        Ok(json!({"status":"ok","data":{}}))
    }
}

#[tokio::test]
async fn runtime_refuses_local_sync_before_object_dispatch() {
    let home = tempfile::tempdir().unwrap();
    let principal = "person:local:ada";
    let protection = crate::auth::store_test_principal_root_protection(home.path(), principal);
    let uri = format!("{}/Documents/file.txt", protection.localhost_root);
    let recorder = std::sync::Arc::new(RecordingObjectProvider {
        requests: std::sync::Mutex::new(Vec::new()),
    });
    let registry = std::sync::Arc::new(elastos_runtime::provider::ProviderRegistry::new());
    registry
        .register_sub_provider("object", recorder.clone())
        .await
        .unwrap();
    let reply = handle_object_provider_runtime_request(
        home.path(),
        registry,
        &json!({"op":"sync","principal_id":principal,"uri":uri}),
    )
    .await;
    assert_eq!(reply["status"], "error", "{reply}");
    assert!(
        reply["message"]
            .as_str()
            .unwrap_or_default()
            .contains("library sync is only supported for Spaces objects"),
        "{reply}"
    );
    assert!(
        recorder.requests.lock().unwrap().is_empty(),
        "local Sync must not reach object-provider"
    );
}

#[test]
fn object_line_names_a_missing_archive_key() {
    let home = tempfile::tempdir().unwrap();
    let principal = "person:local:ada";
    let protection = crate::auth::store_test_principal_root_protection(home.path(), principal);
    let uri = format!("{}/Documents/file.txt", protection.localhost_root);
    seed(home.path(), &uri, b"kept");
    let key_path = home
        .path()
        .join("ElastOS/System/Auth/recovery-archive.key.enc");
    let plain_path = home.path().join("ElastOS/System/Auth/recovery-archive.key");
    std::fs::remove_file(&key_path).unwrap();
    let request = json!({"op":"read","principal_id":principal,"uri":uri});
    let err = object_line(home.path(), &request.to_string())
        .err()
        .expect("missing archive key must refuse");
    assert_eq!(
        err.to_string(),
        crate::auth_state_files::RECOVERY_ARCHIVE_KEY_MISSING
    );
    assert!(
        !err.to_string()
            .contains(crate::auth_state_files::OBJECT_HELPER_RECOVERY_KEY_REFUSAL),
        "{err}"
    );
    assert!(
        !key_path.exists(),
        "object admission must not create recovery-archive.key.enc"
    );
    assert!(
        !plain_path.exists(),
        "object admission must not create recovery-archive.key"
    );
}

#[test]
fn object_line_names_unsafe_archive_key_permissions() {
    use std::os::unix::fs::PermissionsExt;
    let home = tempfile::tempdir().unwrap();
    let principal = "person:local:ada";
    let protection = crate::auth::store_test_principal_root_protection(home.path(), principal);
    let uri = format!("{}/Documents/file.txt", protection.localhost_root);
    seed(home.path(), &uri, b"kept");
    let key_path = home
        .path()
        .join("ElastOS/System/Auth/recovery-archive.key.enc");
    let plain_path = home.path().join("ElastOS/System/Auth/recovery-archive.key");
    std::fs::set_permissions(&key_path, std::fs::Permissions::from_mode(0o644)).unwrap();
    let request = json!({"op":"read","principal_id":principal,"uri":uri});
    let err = object_line(home.path(), &request.to_string())
        .err()
        .expect("unsafe archive key permissions must refuse");
    assert_eq!(
        err.to_string(),
        crate::auth_state_files::RECOVERY_ARCHIVE_KEY_UNSAFE_PERMISSIONS
    );
    assert!(
        !err.to_string()
            .contains(crate::auth_state_files::OBJECT_HELPER_RECOVERY_KEY_REFUSAL),
        "{err}"
    );
    assert!(
        !plain_path.exists(),
        "object admission must not create recovery-archive.key"
    );
}

#[test]
fn object_line_does_not_create_archive_key_when_plaintext_vanishes() {
    let home = tempfile::tempdir().unwrap();
    let principal = "person:local:ada";
    let protection = crate::auth::store_test_principal_root_protection(home.path(), principal);
    let uri = format!("{}/Documents/file.txt", protection.localhost_root);
    seed(home.path(), &uri, b"kept");
    let key_path = home
        .path()
        .join("ElastOS/System/Auth/recovery-archive.key.enc");
    let plain_path = home.path().join("ElastOS/System/Auth/recovery-archive.key");
    assert!(key_path.is_file());
    assert!(!plain_path.exists());
    std::fs::remove_file(&key_path).unwrap();
    let request = json!({"op":"read","principal_id":principal,"uri":uri});
    let err = object_line(home.path(), &request.to_string())
        .err()
        .expect("missing archive key must refuse");
    assert_eq!(
        err.to_string(),
        crate::auth_state_files::RECOVERY_ARCHIVE_KEY_MISSING
    );
    assert!(
        !key_path.exists(),
        "object admission must not create recovery-archive.key.enc"
    );
    assert!(
        !plain_path.exists(),
        "object admission must not create recovery-archive.key"
    );
}

#[test]
fn object_bridge_refuses_caller_keys_before_storage() {
    let home = tempfile::tempdir().unwrap();
    let principal = "person:local:ada";
    let root = crate::auth::store_test_human_principal(home.path(), principal).localhost_root;
    let uri = format!("{root}/Documents/file.txt");
    let path = seed(home.path(), &uri, b"kept");
    let mut request = json!({"op":"write","principal_id":principal,"uri":uri,"data":"bmV3"});
    for field in ["data_key", "_runtime_object_dek"] {
        request[field] = json!("ab".repeat(32));
        let reply = test_object_request(home.path(), &request);
        assert_eq!(reply["status"], "error");
        assert_eq!(
            handle_object_provider_raw_request(home.path(), &request),
            reply
        );
        assert_eq!(
            handle_owned_object_provider_request(home.path(), request.clone()),
            reply
        );
        let err = object_line(home.path(), &request.to_string())
            .err()
            .unwrap();
        assert!(err.to_string().contains("unknown field"), "{err}");
        assert_eq!(std::fs::read(&path).unwrap(), b"kept");
        request.as_object_mut().unwrap().remove(field);
    }
    assert_eq!(test_object_request(home.path(), &request)["status"], "ok");
}

#[test]
fn object_helper_protects_legacy_plaintext_with_bound_key() {
    let home = tempfile::tempdir().unwrap();
    let principal = "person:local:ada";
    let protection = crate::auth::store_test_principal_root_protection(home.path(), principal);
    let uri = format!("{}/Documents/legacy.txt", protection.localhost_root);
    let path = seed(home.path(), &uri, b"legacy");
    let request = json!({"op":"read","principal_id":principal,"uri":uri});
    let line = object_line(home.path(), &request.to_string()).unwrap();
    let raw = || serde_json::from_str(&line.wire).unwrap();
    make_auth_unreadable(home.path());
    let read = || handle_admitted_object_request(home.path(), raw());
    let first = read();
    assert_eq!(first["status"], "ok", "{first}");
    assert_eq!(decoded(&first["data"]), b"legacy");
    let sealed = std::fs::read(&path).unwrap();
    let envelope: Value = serde_json::from_slice(&sealed).unwrap();
    assert_eq!(envelope["data_key_id"], protection.data_key_id);
    assert_eq!(decoded(&read()["data"]), b"legacy");
    assert_eq!(std::fs::read(&path).unwrap(), sealed);
    let mut damaged = envelope;
    damaged["data_key_id"] = json!("pdek:00000000000000000000000000000000");
    let damaged = serde_json::to_vec(&damaged).unwrap();
    std::fs::write(&path, &damaged).unwrap();
    assert_eq!(read()["status"], "error");
    assert_eq!(std::fs::read(&path).unwrap(), damaged);
    let large = crate::auth::MAX_MIGRATION_OBJECT_BYTES + 1;
    std::fs::File::create(&path)
        .unwrap()
        .set_len(large)
        .unwrap();
    assert_eq!(read()["status"], "error");
    assert_eq!(std::fs::metadata(&path).unwrap().len(), large);
}

#[test]
fn child_object_requests_follow_parent_root_protection() {
    let parent = tempfile::tempdir().unwrap();
    let child = tempfile::tempdir().unwrap();
    let principal = "person:local:ada";
    let root = crate::auth::store_test_human_principal(child.path(), principal).localhost_root;
    let uri = format!("{root}/Documents/file.txt");
    let path = seed(child.path(), &uri, b"kept");
    let write = json!({"op":"write","principal_id":principal,"uri":uri,"data":"bmV3"});
    let _launch = crate::api::gateway::set_test_home_launch_auth_data_dir(parent.path());
    let call = |request: &Value| test_object_request(child.path(), request);
    assert_eq!(call(&write)["status"], "error");
    crate::auth::prepare_principal_root_lifecycle(parent.path()).unwrap();
    let admitted = object_line(child.path(), &write.to_string()).unwrap();
    // Other readers can enter. Activation still has to wait on each root.
    let second = object_line(child.path(), &write.to_string()).unwrap();
    let parent_guard = crate::auth::reads::guard_child_root(child.path(), principal, &root)
        .unwrap()
        .expect("child must keep the parent guard");
    drop(second);
    drop(parent_guard);
    for dir in [child.path(), parent.path()] {
        let error = crate::auth::lock_principal_root_lifecycle(dir).unwrap_err();
        assert_eq!(
            error.downcast_ref::<std::io::Error>().unwrap().kind(),
            std::io::ErrorKind::WouldBlock
        );
    }
    drop(admitted);
    let activation = crate::auth::lock_principal_root_lifecycle(parent.path()).unwrap();
    assert!(object_line(child.path(), &write.to_string()).is_err());
    assert!(crate::auth::reads::guard_child_root(child.path(), principal, &root).is_err());
    assert_eq!(std::fs::read(&path).unwrap(), b"kept");
    drop(activation);
    let reply = call(&write);
    assert_eq!(reply["status"], "ok", "{reply}");
    assert_eq!(std::fs::read(&path).unwrap(), b"new");
    for op in ["read", "stat", "list"] {
        let target = if op == "list" { &root } else { &uri };
        let reply = call(&json!({"op":op,"principal_id":principal,"uri":target}));
        assert_eq!(reply["status"], "ok", "{reply}");
    }
    crate::auth::store_test_principal_root_protection(parent.path(), principal);
    std::fs::write(&path, b"kept").unwrap();
    assert_eq!(call(&write)["status"], "error");
    assert_eq!(std::fs::read(&path).unwrap(), b"kept");
}

#[cfg(feature = "passphrase-unlock")]
#[test]
fn locked_home_preserves_unprotected_object_access() {
    let home = tempfile::tempdir().unwrap();
    let principal = "person:local:ada";
    elastos_identity::load_or_create_did(home.path()).unwrap();
    crate::HomeKeyVault::unlock_for_test(home.path()).unwrap();
    let root = crate::auth::store_test_human_principal(home.path(), principal).localhost_root;
    let protected =
        crate::auth::store_test_principal_root_protection(home.path(), "person:local:bob");
    let uri = format!("{}/file.txt", protected.localhost_root);
    let write = json!({"op":"write","principal_id":protected.principal_id,"uri":uri,"data":"b2s="});
    assert_eq!(test_object_request(home.path(), &write)["status"], "ok");
    crate::HomeKeyVault::lock(home.path());
    for op in ["list", "stat"] {
        let request = json!({"op":op,"principal_id":principal,"uri":root});
        let line = object_line(home.path(), &request.to_string()).unwrap();
        let raw: Value = serde_json::from_str(&line.wire).unwrap();
        assert_eq!(
            raw["_runtime_object_authority"]["access"]["mode"],
            "stored_unprotected"
        );
        drop(line);
        let request =
            json!({"op":op,"principal_id":protected.principal_id,"uri":protected.localhost_root});
        let line = object_line(home.path(), &request.to_string()).unwrap();
        let raw: Value = serde_json::from_str(&line.wire).unwrap();
        assert_eq!(
            raw["_runtime_object_authority"]["access"]["mode"],
            "metadata"
        );
        assert!(raw.get("_runtime_object_dek").is_none());
    }
    let stat = json!({"op":"stat","principal_id":protected.principal_id,"uri":uri});
    let locked = test_object_request(home.path(), &stat);
    assert_eq!(locked["data"]["object"]["blocked_reason"], "home_locked");
    assert_eq!(
        test_object_request(home.path(), &write)["code"],
        "home_locked"
    );
    let request = json!({"op":"read","principal_id":protected.principal_id,"uri":uri});
    assert_eq!(
        test_object_request(home.path(), &request)["code"],
        "home_locked"
    );
}

#[test]
fn pipe_wipes_consumed_bytes_before_reuse() {
    use std::io;
    struct Pipe(std::io::Cursor<Vec<u8>>);
    impl io::Read for Pipe {
        fn read(&mut self, dst: &mut [u8]) -> io::Result<usize> {
            assert!(dst.iter().all(|byte| *byte == 0));
            self.0.read(dst)
        }
    }
    // Split a key across a buffer growth, then deliver a bad record,
    // an empty line and a final request without a newline.
    let mut bytes = vec![b' '; 8160];
    let key = "ab".repeat(32);
    bytes.extend_from_slice(format!(r#"{{"_runtime_object_dek":"{key}"}}"#).as_bytes());
    bytes.extend_from_slice(b"\r\n{bad}\n\n{}");
    let mut count = 0;
    read_object_pipe(
        Pipe(io::Cursor::new(bytes)),
        MAX_OBJECT_LINE_BYTES,
        |line| {
            match count {
                0 => assert_eq!(line.unwrap()["_runtime_object_dek"], key),
                1 => assert!(line.is_err()),
                2 => assert_eq!(line.unwrap(), json!({})),
                _ => panic!("unexpected record"),
            }
            count += 1;
            true
        },
    )
    .unwrap();
    assert_eq!(count, 3);
}

#[tokio::test]
async fn locked_list_and_stat_report_blocked_objects() {
    let co = coordinator().await;
    co.seed_published(&co.context);
    let folder = format!("{COORDINATOR_ROOT}/Documents");
    let call = |mode: &str, op: &str, target: &str| {
        let mut request = envelope_request(r4_fixture::ID, COORDINATOR_ROOT, json!({"mode":mode}));
        request["op"] = json!(op);
        request["uri"] = json!(target);
        let mut reply = handle_admitted_object_request(co.path(), request);
        assert_eq!(reply["status"], "ok", "{reply}");
        fill_fenced_library_fields(co.path(), &mut reply);
        reply["data"].take()
    };
    let unlocked = call("stored_unprotected", "stat", &co.uri);
    assert_eq!(unlocked["object"]["published"], true);
    let listed = call("metadata", "list", &folder);
    let stat = call("metadata", "stat", &co.uri);
    assert_eq!(listed["objects"][0], stat["object"]);
    for object in [
        &stat["object"],
        &call("metadata", "stat", &folder)["object"],
    ] {
        assert_eq!(object["blocked_reason"], "home_locked");
        assert_eq!(object["availability"], "blocked");
        assert_eq!(object["capabilities"], json!(["properties"]));
        assert_eq!(
            object["metadata"]["visibility"]["effective_access"],
            "blocked"
        );
        for field in ["published", "shared"] {
            assert!(object[field].is_null());
            assert!(object["metadata"]["visibility"][field].is_null());
        }
    }
}

#[test]
fn object_pipe_releases_large_buffers_between_requests() {
    struct Input(usize);
    impl std::io::Read for Input {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            self.0 += 1;
            match self.0 {
                1 => {
                    buf.fill(b' ');
                    Ok(buf.len())
                }
                2 => {
                    buf[..3].copy_from_slice(b"{}\n");
                    Ok(3)
                }
                _ => {
                    assert_eq!(buf.len(), 8192);
                    Ok(0)
                }
            }
        }
    }
    read_object_pipe(Input(0), MAX_OBJECT_LINE_BYTES, |line| {
        assert_eq!(line.unwrap(), json!({}));
        true
    })
    .unwrap();
}

#[test]
fn object_pipe_rejects_oversized_lines_before_dispatch() {
    let mut bytes = vec![b' '; 9000];
    bytes.extend_from_slice(b"{}\n");
    let mut dispatched = 0;
    let result = read_object_pipe(bytes.as_slice(), 9001, |_| {
        dispatched += 1;
        true
    });
    assert_eq!(dispatched, 0);
    let error = result.unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
    assert_eq!(error.to_string(), "object request too large");
    read_object_pipe(bytes.as_slice(), 9002, |line| {
        assert_eq!(line.unwrap(), json!({}));
        dispatched += 1;
        true
    })
    .unwrap();
    assert_eq!(dispatched, 1);
}

#[tokio::test]
async fn missing_object_provider_refuses_before_storage() {
    let home = tempfile::tempdir().unwrap();
    let principal = "person:local:ada";
    let root = crate::auth::store_test_human_principal(home.path(), principal).localhost_root;
    let uri = format!("{root}/Documents/kept.txt");
    let path = seed(home.path(), &uri, b"kept");
    let registry = Arc::new(ProviderRegistry::new());
    for request in [
        json!({"op":"trash","principal_id":principal,"uri":uri}),
        json!({"op":"write","principal_id":principal,"uri":uri,"data":"bmV3"}),
        json!({"op":"read","principal_id":principal,"uri":uri}),
    ] {
        let reply =
            handle_object_provider_runtime_request(home.path(), registry.clone(), &request).await;
        assert_eq!(
            reply,
            provider_error("provider_unavailable", "object provider unavailable")
        );
        assert_eq!(std::fs::read(&path).unwrap(), b"kept");
    }
}

#[test]
fn local_object_write_holds_activation_until_reply() {
    let home = tempfile::tempdir().unwrap();
    let principal = "person:local:ada";
    let root = crate::auth::store_test_human_principal(home.path(), principal).localhost_root;
    let uri = format!("{root}/Documents/a.txt");
    let request = json!({"op":"write","principal_id":principal,"uri":uri,"data":"bmV3"});
    let activate = || {
        crate::auth::begin_declarative_principal_root_protection_activation(
            home.path(),
            principal,
            &root,
            &[],
        )
    };
    let line = object_line(home.path(), &request.to_string()).unwrap();
    let busy = "another process owns principal-root migration or cleanup; retry after it finishes";
    assert_eq!(activate().expect_err("admitted write").to_string(), busy);
    drop(line);
    let activation = activate().unwrap();
    assert_eq!(test_object_request(home.path(), &request)["message"], busy);
    assert!(!home
        .path()
        .join(uri.trim_start_matches("localhost://"))
        .exists());
    drop(activation);
    assert_eq!(test_object_request(home.path(), &request)["status"], "ok");
}

#[test]
fn object_line_refuses_special_modes_and_non_files() {
    use std::os::unix::fs::{symlink, PermissionsExt};
    let home = tempfile::tempdir().unwrap();
    let principal = "person:local:ada";
    let protection = crate::auth::store_test_principal_root_protection(home.path(), principal);
    let key = home
        .path()
        .join("ElastOS/System/Auth/recovery-archive.key.enc");
    let req = json!({"op":"read","principal_id":principal,"uri":format!("{}/a",protection.localhost_root)});
    let refused = |message: &str| {
        assert_eq!(test_object_request(home.path(), &req)["message"], message);
    };
    // macOS can clear set-ID bits on chmod. Check those exact inputs
    // directly and exercise the sticky bit through the filesystem.
    for mode in [0o4600, 0o2600, 0o1600] {
        assert!(!crate::auth_state_files::is_exact_private_file_mode(mode));
    }
    assert!(crate::auth_state_files::is_exact_private_file_mode(
        0o100600
    ));
    assert!(object_line(home.path(), &req.to_string()).is_ok());
    std::fs::set_permissions(&key, std::fs::Permissions::from_mode(0o1600)).unwrap();
    refused(crate::auth_state_files::RECOVERY_ARCHIVE_KEY_UNSAFE_PERMISSIONS);
    let saved = home.path().join("saved");
    std::fs::rename(&key, &saved).unwrap();
    symlink(&saved, &key).unwrap();
    refused("wrapped recovery key must be a regular non-symlink file");
    std::fs::remove_file(&key).unwrap();
    std::fs::create_dir(&key).unwrap();
    std::fs::set_permissions(&key, std::fs::Permissions::from_mode(0o600)).unwrap();
    refused("wrapped recovery key must be a regular non-symlink file");
}

thread_local! {
    static WIPES: std::cell::Cell<(usize, usize)> = const { std::cell::Cell::new((0, 0)) };
    static SECRET_WIPES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

pub(crate) fn reset_secret_wipes() {
    SECRET_WIPES.set(0);
}

pub(crate) fn secret_wipe_count() -> usize {
    SECRET_WIPES.get()
}

pub(crate) fn observe_wipe(bytes: &[u8]) {
    observe_secret_wipe(bytes);
    let (keys, texts) = WIPES.get();
    WIPES.set(if bytes.len() == 32 {
        (keys + 1, texts)
    } else {
        (keys, texts + 1)
    });
}

pub(crate) fn observe_secret_wipe(bytes: &[u8]) {
    assert!(
        bytes.iter().all(|&b| b == 0),
        "key material survived erasure"
    );
    SECRET_WIPES.set(SECRET_WIPES.get() + 1);
}

#[test]
fn object_keys_are_erased_before_release_even_on_refusal() {
    let home = tempfile::tempdir().unwrap();
    let principal = "person:local:ada";
    let protection = crate::auth::store_test_principal_root_protection(home.path(), principal);
    let uri = format!("{}/Documents/file.txt", protection.localhost_root);
    let request = json!({"op":"write","principal_id":principal,"uri":uri,"data":"b2s="});
    WIPES.set((0, 0));
    let line = object_line(home.path(), &request.to_string()).unwrap();
    assert_eq!(
        WIPES.get(),
        (1, 0),
        "Runtime must open and wipe just one DEK"
    );
    let mut raw: Value = serde_json::from_str(&line.wire).unwrap();
    drop(line);
    assert_eq!(WIPES.get(), (1, 1), "outbound wire");
    let key = "_runtime_object_dek";
    let encoded = raw[key].take();
    for (bad, message) in [
        (format!("{}zz", "01".repeat(31)), "invalid object key"),
        ("01".repeat(33), "invalid object key"),
        ("01".repeat(32), crate::object_authority::KEY_REQUIRED),
    ] {
        let mut refused = raw.clone();
        refused[key] = json!(bad);
        WIPES.set((0, 0));
        assert_eq!(
            handle_admitted_object_request(home.path(), refused)["message"],
            message
        );
        assert_eq!(WIPES.get(), (1, 1), "rejected key and hex");
    }
    assert!(!home
        .path()
        .join(uri.trim_start_matches("localhost://"))
        .exists());
    raw[key] = encoded;
    WIPES.set((0, 0));
    assert_eq!(
        handle_admitted_object_request(home.path(), raw)["status"],
        "ok"
    );
    assert_eq!(WIPES.get(), (1, 1), "bound key and hex");
}

#[test]
fn object_dispatch_skips_even_optional_auth_reads() {
    let home = tempfile::tempdir().unwrap();
    let principal = "person:local:ada";
    let protection = crate::auth::store_test_principal_root_protection(home.path(), principal);
    let uri = format!("{}/file.txt", protection.localhost_root);
    let request = json!({"op":"write","principal_id":principal,"uri":uri,"data":"b2s="});
    let line = object_line(home.path(), &request.to_string()).unwrap();
    use crate::auth::reads::AUTH_LOOKUPS;
    let auth = home.path().join("ElastOS/System/Auth");
    let raw_reads = || {
        crate::auth::principal_object_io::reads(home.path())
            .into_iter()
            .filter(|p| p.starts_with(&auth))
            .count()
    };
    let initial = raw_reads();
    fs::metadata(auth.join("auth-state.json")).unwrap();
    assert_eq!(raw_reads(), initial + 1);
    let before = AUTH_LOOKUPS.get();
    assert!(
        before.0 > 0 && before.1 > 0,
        "both probes must fire in Runtime"
    );
    let raw = serde_json::from_str(&line.wire).unwrap();
    assert_eq!(
        handle_admitted_object_request(home.path(), raw)["status"],
        "ok"
    );
    assert_eq!(AUTH_LOOKUPS.get(), before);
    assert_eq!(raw_reads(), initial + 1);
}

#[test]
fn object_line_lists_metadata_when_locked_and_the_envelope_is_absent() {
    use std::os::unix::fs::PermissionsExt;
    let home = tempfile::tempdir().unwrap();
    let principal = "person:local:ada";
    let protection = crate::auth::store_test_principal_root_protection(home.path(), principal);
    let enc = home
        .path()
        .join("ElastOS/System/Auth/recovery-archive.key.enc");
    crate::HomeKeyVault::lock(home.path());
    let saved = std::fs::read(&enc).unwrap();
    std::fs::remove_file(&enc).unwrap();
    let list = json!({"op":"list","principal_id":principal,"uri":protection.localhost_root});
    let line = object_line(home.path(), &list.to_string()).expect("locked List stays metadata");
    let wire: Value = serde_json::from_str(&line.wire).unwrap();
    assert_eq!(
        wire["_runtime_object_authority"]["access"]["mode"],
        "metadata"
    );
    drop(line);
    let stat = json!({"op":"stat","principal_id":principal,"uri":format!("{}/Documents", protection.localhost_root)});
    let line = object_line(home.path(), &stat.to_string()).expect("locked Stat stays metadata");
    let wire: Value = serde_json::from_str(&line.wire).unwrap();
    assert_eq!(
        wire["_runtime_object_authority"]["access"]["mode"],
        "metadata"
    );
    drop(line);

    std::fs::write(&enc, &saved).unwrap();
    std::fs::set_permissions(&enc, std::fs::Permissions::from_mode(0o600)).unwrap();
    crate::auth::archive_custody::unlock_fixture(home.path());
    crate::HomeKeyVault::lock(home.path());
    std::fs::set_permissions(&enc, std::fs::Permissions::from_mode(0o644)).unwrap();
    let error = object_line(home.path(), &list.to_string())
        .err()
        .expect("unsafe envelope must not list");
    assert!(
        error
            .to_string()
            .contains(crate::auth_state_files::RECOVERY_ARCHIVE_KEY_UNSAFE_PERMISSIONS)
            || error
                .downcast_ref::<crate::home_key_custody::CustodyError>()
                .is_some(),
        "{error}"
    );
}

#[cfg(feature = "passphrase-unlock")]
#[test]
fn object_metadata_does_not_fence_home_unlock() -> anyhow::Result<()> {
    let home = tempfile::tempdir()?;
    let dir = home.path();
    let principal = "person:local:ada";
    elastos_identity::load_or_create_did(dir)?;
    let root = crate::auth::store_test_principal_root_protection(dir, principal).localhost_root;
    crate::HomeKeyVault::unlock_for_test(dir)?;
    crate::HomeKeyVault::lock(dir);
    let migration = crate::auth::lock_principal_root_lifecycle(dir)?;
    let roots = json!({"op":"roots","principal_id":principal});
    let list = json!({"op":"list","principal_id":principal,"uri":root});
    let stat = json!({"op":"stat","principal_id":principal,"uri":root});
    let mut pending = Vec::new();
    for request in [roots, list, stat] {
        let line = object_line(dir, &request.to_string())?;
        let raw: Value = serde_json::from_str(&line.wire)?;
        assert_eq!(
            raw["_runtime_object_authority"]["access"]["mode"],
            "metadata"
        );
        assert!(raw.get("_runtime_object_dek").is_none());
        assert!(matches!(line.lifecycle, ObjectLifecycle::Metadata));
        pending.push(line);
    }
    drop(migration);
    crate::HomeKeyVault::open(
        dir,
        zeroize::Zeroizing::new("test Home passphrase".to_owned()),
        || Ok("session".into()),
    )?;
    assert!(crate::HomeKeyVault::is_unlocked(dir));
    drop(pending);
    crate::HomeKeyVault::lock(dir);
    Ok(())
}

#[test]
fn object_admission_shares_readiness_but_excludes_activation() -> anyhow::Result<()> {
    let home = tempfile::tempdir()?;
    let dir = home.path();
    let principal = "person:local:ada";
    let root = crate::auth::store_test_principal_root_protection(dir, principal).localhost_root;
    let request = json!({"op":"list","principal_id":principal,"uri":root}).to_string();
    let declaration = crate::auth::PrincipalRootUpgradeDeclarationV1 {
        principal_id: principal.into(),
        inventory: crate::api::auth_gateway::principal_root_protected_object_inventory(dir, &root),
        localhost_root: root,
    };
    let pending = object_line(dir, &request)?;
    let busy = "another process owns principal-root migration or cleanup; retry after it finishes";
    assert_eq!(
        crate::auth::lock_principal_root_lifecycle(dir)
            .unwrap_err()
            .to_string(),
        busy
    );
    crate::auth::verify_declared_principal_roots_ready(dir, std::slice::from_ref(&declaration))?;
    drop(pending);
    crate::auth::reads::configured_principal_roots_ready(dir, |_| {
        assert_eq!(
            crate::auth::lock_principal_root_lifecycle(dir)
                .unwrap_err()
                .to_string(),
            busy
        );
        let line = object_line(dir, &request)?;
        let raw: Value = serde_json::from_str(&line.wire)?;
        assert_eq!(
            raw["_runtime_object_authority"]["access"]["mode"],
            "protected"
        );
        Ok(vec![declaration])
    })?;
    let _migration = crate::auth::lock_principal_root_lifecycle(dir)?;
    assert_eq!(
        crate::auth::reads::configured_principal_roots_ready(dir, |_| Ok(vec![]))
            .unwrap_err()
            .to_string(),
        busy
    );
    assert_eq!(object_line(dir, &request).err().unwrap().to_string(), busy);
    Ok(())
}

#[test]
fn object_child_write_shares_both_lifecycles() -> anyhow::Result<()> {
    let parent = tempfile::tempdir()?;
    let child = tempfile::tempdir()?;
    let principal = "person:local:ada";
    let root = crate::auth::store_test_human_principal(child.path(), principal).localhost_root;
    let uri = format!("{root}/Documents/file.txt");
    let request =
        json!({"op":"write","principal_id":principal,"uri":uri,"data":"bmV3"}).to_string();
    let _launch = crate::api::gateway::set_test_home_launch_auth_data_dir(parent.path());
    crate::auth::prepare_principal_root_lifecycle(parent.path())?;
    let pending = object_line(child.path(), &request)?;
    for dir in [child.path(), parent.path()] {
        let error = crate::auth::lock_principal_root_lifecycle(dir).unwrap_err();
        assert_eq!(
            error.downcast_ref::<std::io::Error>().unwrap().kind(),
            std::io::ErrorKind::WouldBlock
        );
        crate::auth::reads::configured_principal_roots_ready(dir, |_| Ok(vec![]))?;
    }
    drop(pending);
    let _activation = crate::auth::lock_principal_root_lifecycle(parent.path())?;
    assert!(object_line(child.path(), &request)
        .err()
        .unwrap()
        .is::<crate::auth::ProtectedRecordKeptElsewhere>());
    let _released = crate::auth::lock_principal_root_lifecycle(child.path())?;
    Ok(())
}

/// Reads like `ExplicitStore` and counts the file bodies.
#[derive(Default)]
struct CountingStore(std::sync::atomic::AtomicUsize);

impl CountingStore {
    fn taken(&self) -> usize {
        self.0.swap(0, std::sync::atomic::Ordering::SeqCst)
    }
}

impl LibraryObjectStore for CountingStore {
    fn guard_target(&self, d: &Path, a: &ObjectAuthorityV1) -> anyhow::Result<()> {
        ExplicitStore.guard_target(d, a)
    }

    fn guard_mutation(&self, a: &ObjectAuthorityV1) -> anyhow::Result<()> {
        ExplicitStore.guard_mutation(a)
    }

    fn read_file(
        &self,
        d: &Path,
        a: &ObjectAuthorityV1,
        uri: &str,
        p: &Path,
    ) -> anyhow::Result<Vec<u8>> {
        self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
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
        onto: Onto<'_>,
    ) -> anyhow::Result<()> {
        ExplicitStore.write(d, a, uri, p, bytes, onto)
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

/// The disk's own clock has moved on, so the next change has another time, and
/// for Library the last one is long past.
#[cfg(unix)]
fn until_settled(dir: &Path, path: &Path) {
    use std::os::unix::fs::MetadataExt as _;
    let changed = |path: &Path| {
        let metadata = std::fs::metadata(path).unwrap();
        (metadata.ctime(), metadata.ctime_nsec())
    };
    let (last, probe) = (changed(path), dir.join("clock"));
    loop {
        std::fs::write(&probe, b"tick").unwrap();
        if changed(&probe) > last {
            break;
        }
        std::thread::yield_now();
    }
    listed_files::later_for_test(std::time::Duration::from_secs(60));
}

/// A folder that did not change is listed without reading a file again. A
/// changed file is read, also when its size and its shown time stay the same.
#[cfg(unix)]
#[test]
fn a_second_listing_reads_only_the_files_that_changed() {
    let dir = tempfile::tempdir().unwrap();
    let store = CountingStore::default();
    let context = LibraryContext {
        authority: supplied("person:local:lists", "localhost://Users/lists").authority,
        store: &store,
    };
    let folder = format!("{}/Pictures", context.root());
    let paths: Vec<_> = (0..5)
        .map(|n| seed(dir.path(), &format!("{folder}/{n}.jpg"), b"picture"))
        .collect();
    until_settled(dir.path(), paths.last().unwrap());
    let list = || run(dir.path(), &context, json!({"op":"list","uri":folder}));
    let first = list();
    assert_eq!(store.taken(), 5);
    let second = list();
    assert_eq!(store.taken(), 0, "the second listing read a file");
    assert_eq!(first, second);

    let shown_time = std::fs::metadata(&paths[2]).unwrap().modified().unwrap();
    std::fs::write(&paths[2], b"Picture").unwrap();
    let file = std::fs::File::options()
        .write(true)
        .open(&paths[2])
        .unwrap();
    file.set_modified(shown_time).unwrap();
    let third = list();
    assert_eq!(store.taken(), 1, "only the changed file is read");
    assert_ne!(
        third["objects"][2]["revision"],
        second["objects"][2]["revision"]
    );
    assert_eq!(third["objects"][1], second["objects"][1]);

    // Everything else than a listing still looks into the file itself.
    let uri = format!("{folder}/0.jpg");
    run(dir.path(), &context, json!({"op":"stat","uri":uri}));
    assert_eq!(store.taken(), 1);
}

/// A folder is listed again while its files stay as they are: none is read
/// again. A file that changed in any way is.
#[cfg(unix)]
#[test]
fn a_second_list_of_a_persons_own_folder_reads_only_what_changed() {
    use crate::object_store::take_protected_read_bytes;
    let dir = tempfile::tempdir().unwrap();
    let person = "did:key:z6MkSecondList";
    let root = crate::auth::store_test_principal_root_protection(dir.path(), person).localhost_root;
    let ask = |mut request: Value| {
        request["principal_id"] = json!(person);
        let answer = admitted_local_request(dir.path(), &request);
        assert_eq!(answer["status"], "ok", "{answer}");
        answer["data"].clone()
    };
    let photo = |name: &str| format!("{root}/Pictures/{name}");
    let on_disk = |name: &str| rooted_localhost_fs_path(dir.path(), &photo(name)).unwrap();
    // As old as a photo is.
    let long_ago = SystemTime::now() - std::time::Duration::from_secs(3_600);
    let set_old = |name: &str| {
        let file = std::fs::File::options().write(true).open(on_disk(name));
        file.unwrap().set_modified(long_ago).unwrap();
    };
    let save = |name: &str, bytes: &[u8]| {
        let data = base64::engine::general_purpose::STANDARD.encode(bytes);
        ask(json!({"op": "write", "uri": photo(name), "data": data}));
        set_old(name);
    };
    let list = || {
        take_protected_read_bytes();
        let listed = ask(json!({"op": "list", "uri": format!("{root}/Pictures")}));
        (listed["objects"].clone(), take_protected_read_bytes())
    };
    for name in ["a.jpg", "b.jpg", "c.jpg"] {
        save(name, name.repeat(1_000).as_bytes());
    }
    // Only a file of this very moment is read once more.
    let settled = |name: &str| until_settled(dir.path(), &on_disk(name));
    settled("c.jpg");
    let (first, read) = list();
    assert!(read > 15_000, "{read}");
    let (second, read) = list();
    assert_eq!((&second, read), (&first, 0));
    assert_eq!(first[1]["size"], 5_000);

    // Another photo of the same length and age, put in its place.
    let one = std::fs::metadata(on_disk("b.jpg")).unwrap().len();
    save("b.jpg", "B.JPG".repeat(1_000).as_bytes());
    settled("b.jpg");
    let (third, read) = list();
    assert_eq!(read, one, "one file is read again");
    assert_ne!(third[1]["revision"], first[1]["revision"]);
    assert_ne!(third[1]["content_cid"], first[1]["content_cid"]);
    assert_eq!((&third[0], &third[2]), (&first[0], &first[2]));
    assert_eq!(list().1, 0);

    // Damage inside a file, at its old size and time, is still seen.
    let mut bytes = std::fs::read(on_disk("c.jpg")).unwrap();
    let middle = bytes.len() / 2;
    bytes[middle] = if bytes[middle] == b'A' { b'B' } else { b'A' };
    let mut file = std::fs::File::options()
        .write(true)
        .open(on_disk("c.jpg"))
        .unwrap();
    std::io::Write::write_all(&mut file, &bytes).unwrap();
    drop(file);
    set_old("c.jpg");
    let (damaged, _) = list();
    assert_eq!(
        damaged[2]["blocked_reason"],
        "protected_principal_root_object_damaged"
    );
    // What acts on a file reads it, however well it is known.
    take_protected_read_bytes();
    ask(json!({"op": "stat", "uri": photo("a.jpg")}));
    assert!(take_protected_read_bytes() > 0);
}

/// Extracting an inner archive with the same name as the outer one keeps the
/// outer archive, so the files that only it holds stay reachable.
#[test]
fn extract_of_an_inner_archive_does_not_replace_the_archive_itself() {
    let (dir, context) = archive_fixture();
    let documents = format!("{}/Documents", context.root());
    let uri = format!("{documents}/Trip.zip");
    let inner = zip_of(&[("inside.txt", b"inner")]);
    let outer = zip_of(&[("Trip.zip", inner.as_slice()), ("unique.txt", b"unique")]);
    seed(dir.path(), &uri, &outer);
    let extract = json!({
        "op": "archive_extract_entries",
        "uri": uri,
        "destination_uri": documents,
        "entries": ["Trip.zip"],
        "conflict_policy": "replace",
    });
    let told = try_run(dir.path(), &context, extract).expect("extract");
    let kept = std::fs::read(rooted_localhost_fs_path(dir.path(), &uri).unwrap()).unwrap();
    let files = archive_files(&kept, LibraryArchiveFormat::Zip);
    assert!(
        files.contains_key("unique.txt"),
        "the outer archive stays, with unique.txt: {told:?} {:?}",
        files.keys().collect::<Vec<_>>()
    );
    assert_eq!(kept, outer, "the archive itself is unchanged");
}

/// The same in a Space: Home asks nobody to write over the archive.
#[tokio::test]
async fn an_archive_in_a_space_does_not_replace_itself() {
    let dir = tempfile::tempdir().unwrap();
    let nobody = ProviderRegistry::new();
    let space = "localhost://WebSpaces/Drive/Folder";
    let source = format!("{space}/Pack.zip");
    let paths = ["Pack.zip".to_string()];
    let selected = ArchiveSelection {
        paths: &paths,
        numbers: None,
    };
    let mut outcome = selected.outcome().unwrap();
    let writes = vec![ArchiveExtractWrite::File {
        path: "Pack.zip".into(),
        bytes: b"inner".to_vec(),
    }];
    let places = (source.as_str(), space);
    apply_selected_archive_writes_to_webspace(dir.path(), &nobody, places, writes, &mut outcome)
        .await
        .unwrap();
    assert!(outcome.written.is_empty());
    let reason = &outcome.blocked[0]["reason"];
    assert_eq!(reason, "The archive itself stays as it is");
}
