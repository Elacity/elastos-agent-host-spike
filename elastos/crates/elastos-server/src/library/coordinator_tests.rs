use super::*;
use crate::auth::PrincipalRootObjectExpectation;
use crate::object_authority::ObjectAuthorityV1;
use crate::object_store::{LibraryObjectStore, ObjectStore};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

#[derive(Default)]
struct ProtectedStore {
    reads: AtomicUsize,
    bounds: AtomicUsize,
    bound: AtomicU64,
}
const KEY: [u8; 32] = [43; 32];
const PRINCIPAL: &str = "person:local:coordinator";
const ROOT: &str = "localhost://Users/stored-coordinator";

fn context(store: &ProtectedStore) -> LibraryContext<'_> {
    LibraryContext {
        authority: ObjectAuthorityV1::from_request(&json!({
            "principal_id": PRINCIPAL,
            "_runtime_object_authority": {
                "schema": "elastos.object-authority/v1", "version": 1,
                "principal_id": PRINCIPAL, "root": ROOT,
                "access": { "mode": "protected", "data_key_id": crate::auth::principal_data_key_id(&KEY) }
            }
        })).unwrap(),
        store,
    }
}

fn object<'a>(
    data_dir: &'a Path,
    authority: &'a ObjectAuthorityV1,
    uri: &'a str,
    path: &'a Path,
    key_id: &'a str,
) -> ObjectStore<'a> {
    ObjectStore {
        data_dir,
        path,
        expected: PrincipalRootObjectExpectation {
            principal_id: authority.principal_id(),
            localhost_root: authority.root(),
            object_uri: uri,
            data_key_id: Some(key_id),
        },
    }
}

impl LibraryObjectStore for ProtectedStore {
    fn guard_target(&self, _: &Path, _: &ObjectAuthorityV1) -> anyhow::Result<()> {
        Ok(())
    }
    fn is_protected(&self, _: &Path, _: &ObjectAuthorityV1) -> anyhow::Result<bool> {
        Ok(true)
    }
    fn content_bound(
        &self,
        data_dir: &Path,
        authority: &ObjectAuthorityV1,
        uri: &str,
        path: &Path,
    ) -> anyhow::Result<u64> {
        self.bounds.fetch_add(1, Ordering::SeqCst);
        let bound = self.bound.load(Ordering::SeqCst);
        if bound > 0 {
            return Ok(bound);
        }
        object(
            data_dir,
            authority,
            uri,
            path,
            &crate::auth::principal_data_key_id(&KEY),
        )
        .content_bound()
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
        self.reads.fetch_add(1, Ordering::SeqCst);
        authority.content_access(Some(&KEY))?;
        object(
            data_dir,
            authority,
            uri,
            path,
            &crate::auth::principal_data_key_id(&KEY),
        )
        .open_protected()?
        .read(&KEY)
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
        authority.content_access(Some(&KEY))?;
        let key_id = crate::auth::principal_data_key_id(&KEY);
        let store = object(data_dir, authority, uri, path, &key_id);
        let write = store.prepare_write(Some(&KEY), bytes)?;
        if create_only {
            write.create()
        } else {
            write.replace()
        }
    }
}

fn run(data_dir: &Path, context: &LibraryContext<'_>, mut request: Value) -> Value {
    request["principal_id"] = json!(PRINCIPAL);
    handle_library_request_in_context(data_dir, context, serde_json::from_value(request).unwrap())
        .unwrap()
}

fn home() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let auth = dir.path().join("ElastOS/System/Auth");
    std::fs::create_dir_all(auth.parent().unwrap()).unwrap();
    std::fs::write(auth, b"Auth inaccessible to the coordinator").unwrap();
    dir
}

struct Content;
#[async_trait::async_trait]
impl Provider for Content {
    async fn handle(&self, _: ResourceRequest) -> Result<ResourceResponse, ProviderError> {
        Err(ProviderError::Provider("raw only".into()))
    }
    fn schemes(&self) -> Vec<&'static str> {
        Vec::new()
    }
    fn name(&self) -> &'static str {
        "slice-4-content"
    }
    async fn send_raw(&self, request: &Value) -> Result<Value, ProviderError> {
        assert_eq!(request["publisher_did"], PRINCIPAL);
        if request["op"] == "publish" {
            assert_eq!(
                base64::engine::general_purpose::STANDARD
                    .decode(request["data"].as_str().unwrap())
                    .unwrap(),
                b"coordinator bytes"
            );
        } else {
            assert_eq!(request["op"], "repair");
        }
        Ok(provider_ok(
            json!({"cid":"bafy-coordinator", "receipt":{"status":"local_pinned"}, "availability":{"status":"local_pinned"}}),
        ))
    }
}

#[tokio::test]
async fn row_a_publish_rename_move_share_restart_preserve_store_bindings() {
    let dir = home();
    let registry = Arc::new(ProviderRegistry::new());
    registry
        .register_sub_provider("content", Arc::new(Content))
        .await
        .unwrap();
    let source = format!("{ROOT}/Documents/source.txt");
    let (attached, moved_uri, event_count) = {
        let store = ProtectedStore::default();
        let ctx = context(&store);
        run(
            dir.path(),
            &ctx,
            json!({"op":"write", "uri":source, "data":base64::engine::general_purpose::STANDARD.encode(b"coordinator bytes")}),
        );
        let publication = library_publish(
            dir.path(),
            registry.clone(),
            &ctx,
            &source,
            None,
            None,
            None,
        )
        .await
        .unwrap();
        assert_eq!(publication["cid"], "bafy-coordinator");
        let attached = chat_attach_publication_in_context(
            dir.path(),
            &registry,
            &ctx,
            "attach-4",
            &source,
            None,
            || Ok(()),
        )
        .await
        .unwrap();
        let renamed = run(
            dir.path(),
            &ctx,
            json!({"op":"rename", "uri":source, "name":"renamed.txt"}),
        );
        let renamed_uri = renamed["object"]["uri"].as_str().unwrap();
        run(
            dir.path(),
            &ctx,
            json!({"op":"mkdir", "parent_uri":ROOT, "name":"Pictures"}),
        );
        let moved = run(
            dir.path(),
            &ctx,
            json!({"op":"move", "uri":renamed_uri, "target_parent_uri":format!("{ROOT}/Pictures")}),
        );
        let moved_uri = moved["object"]["uri"].as_str().unwrap();
        run(
            dir.path(),
            &ctx,
            json!({"op":"share", "uri":moved_uri, "recipients":[], "policy":"public_link"}),
        );
        let record = read_publish_record_in_context(dir.path(), &ctx, moved_uri).unwrap();
        assert_eq!(
            record.publication_id.as_deref(),
            Some(attached.publication_id.as_str())
        );
        assert_eq!(record.content_security["object_uri"], moved_uri);
        assert_eq!(
            record.content_security["source_storage"],
            "protected_principal_root"
        );
        for old in [&source, &renamed_uri.to_string()] {
            assert!(
                !rooted_localhost_fs_path(dir.path(), &publish_record_uri(ROOT, old))
                    .unwrap()
                    .exists()
            );
        }
        let event_count = library_events(dir.path(), &ctx, None, None, None)
            .unwrap()
            .len();
        (attached, moved_uri.to_string(), event_count)
    };
    let moved_uri = moved_uri.as_str();
    // Restart with only persisted files and the explicit fixture key.
    let restarted = ProtectedStore::default();
    let ctx = context(&restarted);
    let read = run(dir.path(), &ctx, json!({"op":"read", "uri":moved_uri}));
    assert_eq!(
        base64::engine::general_purpose::STANDARD
            .decode(read["data"].as_str().unwrap())
            .unwrap(),
        b"coordinator bytes"
    );
    let records = publish_records_in_context(dir.path(), &ctx);
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].object_uri, moved_uri);
    assert_eq!(records[0].share_policy.as_deref(), Some("public_link"));
    assert_eq!(
        library_events(dir.path(), &ctx, None, None, None)
            .unwrap()
            .len(),
        event_count
    );
    let retried = chat_attach_publication_in_context(
        dir.path(),
        &registry,
        &ctx,
        "attach-4",
        &source,
        None,
        || bail!("retry tried to publish again"),
    )
    .await
    .unwrap();
    assert_eq!(retried.publication_id, attached.publication_id);
    assert_eq!(retried.cid, attached.cid);
    // Each persisted record opens only at its original principal/root/URI binding.
    for uri in [
        publish_record_uri(ROOT, moved_uri),
        library_event_log_uri(ROOT),
        chat_attach_binding_uri(&ctx, "attach-4"),
    ] {
        let path = rooted_localhost_fs_path(dir.path(), &uri).unwrap();
        assert!(ctx.read(dir.path(), &uri, &path).is_ok(), "{uri}");
        let other_uri = format!("{uri}.copied");
        let other = rooted_localhost_fs_path(dir.path(), &other_uri).unwrap();
        std::fs::copy(&path, &other).unwrap();
        assert!(
            ctx.read(dir.path(), &other_uri, &other).is_err(),
            "record lost URI binding: {uri}"
        );
        std::fs::remove_file(other).unwrap();
    }
    library_repair(dir.path(), registry.clone(), &ctx, moved_uri)
        .await
        .unwrap();
    library_unpublish(dir.path(), registry, &ctx, moved_uri, None)
        .await
        .unwrap();
    assert!(!record_is_published(
        &read_publish_record_in_context(dir.path(), &ctx, moved_uri).unwrap()
    ));
    assert!(published_cid_audience(dir.path(), &attached.cid).is_none());
    assert_eq!(
        std::fs::read(dir.path().join("ElastOS/System/Auth")).unwrap(),
        b"Auth inaccessible to the coordinator"
    );
}

#[test]
fn row_c_archive_budget_rejects_before_any_content_read() {
    let dir = home();
    let store = ProtectedStore::default();
    let ctx = context(&store);
    let folder = format!("{ROOT}/Documents");
    let uris: Vec<String> = ["one.txt", "two.txt"]
        .iter()
        .map(|name| format!("{folder}/{name}"))
        .collect();
    for uri in &uris {
        run(
            dir.path(),
            &ctx,
            json!({"op":"write", "uri":uri, "data":"eA=="}),
        );
    }
    store
        .bound
        .store(MAX_ARCHIVE_ENTRY_BYTES + 1, Ordering::SeqCst);
    for request in [
        json!({"op":"compress_archive", "uri":uris[0], "if_revision":"revision must not read"}),
        json!({"op":"compress_archive", "uris":uris}),
        json!({"op":"download", "uri":folder}),
    ] {
        store.reads.store(0, Ordering::SeqCst);
        store.bounds.store(0, Ordering::SeqCst);
        let mut request = request;
        request["principal_id"] = json!(PRINCIPAL);
        let error = handle_library_request_in_context(
            dir.path(),
            &ctx,
            serde_json::from_value(request).unwrap(),
        )
        .unwrap_err();
        assert!(
            error.downcast_ref::<LibraryArchiveTooLarge>().is_some(),
            "{error:#}"
        );
        assert!(store.bounds.load(Ordering::SeqCst) > 0);
        assert_eq!(
            store.reads.load(Ordering::SeqCst),
            0,
            "archive read content before refusing size"
        );
    }
    for format in [LibraryArchiveFormat::TarGz, LibraryArchiveFormat::Zip] {
        store.reads.store(0, Ordering::SeqCst);
        assert!(archive_library_selection(dir.path(), &ctx, &uris, format)
            .unwrap_err()
            .downcast_ref::<LibraryArchiveTooLarge>()
            .is_some());
        assert_eq!(store.reads.load(Ordering::SeqCst), 0);
    }
    store.bound.store(0, Ordering::SeqCst);
    let (_, bytes) =
        archive_library_selection(dir.path(), &ctx, &uris, LibraryArchiveFormat::Zip).unwrap();
    assert_eq!(ZipArchive::new(Cursor::new(bytes)).unwrap().len(), 2);
    assert!(store.reads.load(Ordering::SeqCst) > 0);
}
