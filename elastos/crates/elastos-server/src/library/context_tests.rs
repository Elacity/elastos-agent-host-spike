use super::*;
use crate::auth::{r4_fixture, PrincipalKind, PrincipalRootObjectExpectation};
use crate::object_authority::ObjectAuthorityV1;
use crate::object_store::{LibraryObjectStore, ObjectStore};

struct ExplicitStore;

impl LibraryObjectStore for ExplicitStore {
    fn is_protected(&self, _: &Path, _: &ObjectAuthorityV1) -> anyhow::Result<bool> {
        Ok(false)
    }
    fn content_bound(
        &self,
        data_dir: &Path,
        authority: &ObjectAuthorityV1,
        uri: &str,
        path: &Path,
    ) -> anyhow::Result<u64> {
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
        .content_bound()
    }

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
    assert!(!key.exists(), "link inspection created a recovery key");
    assert_eq!(std::fs::read(path).unwrap(), b"metadata only");
}
