//! Tests of the start by CID. Each row goes through `Runtime::run_by_bundle`
//! (or its observed form, which only adds the moment after each walk and a
//! budget a test can reach) on a staged bundle or a planted older slot,
//! and asserts the exact code of a refusal. The bundles are built here; their CIDs come from the crate,
//! whose own vectors the lab's suite and the staging tests hold to recorded
//! values. Signatures are made by hand (`bundle_admission::tests::signed`).

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use ed25519_dalek::SigningKey;
use elastos_compute::providers::{ComponentProvider, SEALED_BRIDGE};
use elastos_storage::providers::LocalFSProvider;

use crate::bundle_admission::tests::{did, file_for, key, sign_by_hand, signed, signed_record};
use crate::bundle_admission::{
    bundle_signature_path, bundle_slot, BundleRefusal, BUNDLE_MANIFEST_KEYS,
    BUNDLE_SIGNATURE_DOMAIN, BUNDLE_WALK_BUDGET, PROVIDER_BUNDLE_MANIFEST_KEYS,
};
#[cfg(unix)]
use crate::bundle_revocation::record_revocations;
use crate::runtime::tests::{
    component_manifest_json, component_with_extra_import, quiet_component, BusConformanceProvider,
};
use crate::runtime::Runtime;
use crate::stage_cmd::{bundle_cid, run_staged_folder, stage_bundle};
#[cfg(unix)]
use axum::body::Body;
#[cfg(unix)]
use axum::http::header::AUTHORIZATION;
#[cfg(unix)]
use axum::http::{Request, StatusCode};
use elastos_bundle_identity::Budget;
use elastos_runtime::capability::pending::{GrantDuration, PendingRequestStore};
use elastos_runtime::capability::{Action, CapabilityManager, CapabilityStore, TokenConstraints};
use elastos_runtime::primitives::audit::AuditLog;
use elastos_runtime::primitives::metrics::MetricsManager;
use elastos_runtime::provider::ProviderRegistry;
#[cfg(unix)]
use elastos_runtime::session::{SessionRegistry, SessionType};
use std::time::Duration;
#[cfg(unix)]
use tower::ServiceExt;

/// One call a component made to the bridge: the capsule's id, the principal
/// it ran for, and the ceiling recorded for it at that moment.
type Call = (String, Option<String>, Option<Vec<String>>);

/// The person the bus fixture component goes on for; for anyone else it ends
/// before it calls the bridge.
pub(crate) const PERSON: &str = "person:local:bus-conformance";

const ENTRYPOINT: &str = "app.component.wasm";

/// A Home with a real component provider, trusting `keys`, never in dev mode.
/// Its bridge handler is set from outside (`set_bridge_hostcall`) and reads no
/// ceiling: it records each call it sees. A capsule started from a folder
/// reaches such a handler (the runtime module's test of the folder start
/// shows that with the same component); a capsule started by CID reaches it
/// only when its manifest has asks, and without asks must not.
struct Home {
    runtime: Arc<Runtime>,
    dir: Arc<tempfile::TempDir>,
    calls: Arc<Mutex<Vec<Call>>>,
}

fn empty_installed_inventory(data_dir: &Path) {
    fs::create_dir_all(data_dir).unwrap();
    fs::write(
        data_dir.join("components.json"),
        r#"{"external":{},"capsules":{},"profiles":{}}"#,
    )
    .unwrap();
}

impl Home {
    async fn trusting(keys: &[&SigningKey]) -> Home {
        Self::with_provider(keys, Arc::new(ComponentProvider::new())).await
    }

    async fn with_provider(keys: &[&SigningKey], provider: Arc<ComponentProvider>) -> Home {
        let dir = Arc::new(tempfile::tempdir().unwrap());
        let storage = Arc::new(
            LocalFSProvider::new(dir.path().join("storage"))
                .await
                .unwrap(),
        );
        let runtime = Arc::new(Runtime::with_providers_and_component(
            storage,
            Vec::new(),
            Some(provider),
        ));
        let home = Home {
            runtime,
            dir,
            calls: Arc::default(),
        };
        home.trust(keys).await;
        let (seen, bridge) = (home.calls.clone(), Arc::downgrade(&home.runtime));
        home.runtime
            .set_bridge_hostcall(Arc::new(move |_line, capsule_id, principal_id| {
                let ceiling = bridge.upgrade().and_then(|it| it.ceiling_of(capsule_id));
                seen.lock().unwrap().push((
                    capsule_id.to_string(),
                    principal_id.map(ToOwned::to_owned),
                    ceiling,
                ));
                Err("the test's bridge handler was reached".to_string())
            }));
        home
    }

    /// Replace the keys this Home trusts.
    async fn trust(&self, keys: &[&SigningKey]) {
        self.admit(keys, false).await;
    }

    /// Replace the keys this Home trusts and say whether it is in dev mode.
    async fn admit(&self, keys: &[&SigningKey], dev_mode: bool) {
        let keys: Vec<String> = keys
            .iter()
            .map(|key| hex::encode(key.verifying_key().to_bytes()))
            .collect();
        self.runtime
            .configure_capsule_admission(self.dir.path(), &keys, dev_mode)
            .await
            .unwrap();
    }

    fn data(&self) -> PathBuf {
        self.dir.path().join("data")
    }

    /// A bundle folder holding `manifest` and `component` as its entrypoint.
    fn bundle(&self, name: &str, manifest: &str, component: &[u8]) -> PathBuf {
        let folder = self.dir.path().join("source").join(name);
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("capsule.json"), manifest).unwrap();
        fs::write(folder.join(ENTRYPOINT), component).unwrap();
        folder
    }

    /// Stage `folder` signed by `key`; returns the bundle's CID.
    async fn stage(&self, folder: &Path, key: &SigningKey) -> String {
        let cid = bundle_cid(folder).unwrap();
        let signature = self.dir.path().join(format!("{cid}.by-hand.sig.json"));
        fs::write(&signature, signed(&cid, key)).unwrap();
        let staged = stage_bundle(&self.runtime, &self.data(), folder, &signature)
            .await
            .unwrap();
        assert_eq!(staged.cid, cid);
        cid
    }

    /// Start by CID for `person`; the name that ran and its signer, or the refusal.
    async fn run(
        &self,
        cid: &str,
        person: Option<&str>,
    ) -> Result<(String, String), BundleRefusal> {
        self.runtime
            .run_by_bundle(&self.data(), cid, Vec::new(), person.map(ToOwned::to_owned))
            .await
            .map(|(handle, accepted)| (handle.manifest.name, accepted.signer_did))
    }

    fn slot_file(&self, cid: &str, file: &str) -> PathBuf {
        bundle_slot(&self.data(), &cid.parse().unwrap()).join(file)
    }

    /// Overwrite one of a slot's files, which staging wrote read-only.
    fn overwrite(&self, cid: &str, file: &str, bytes: &[u8]) {
        let path = self.slot_file(cid, file);
        let mut permissions = fs::metadata(&path).unwrap().permissions();
        #[allow(clippy::permissions_set_readonly_false)]
        permissions.set_readonly(false);
        fs::set_permissions(&path, permissions).unwrap();
        fs::write(&path, bytes).unwrap();
    }

    fn calls(&self) -> Vec<Call> {
        self.calls.lock().unwrap().clone()
    }

    /// `bundle` and then `stage`: the CID of a staged bundle signed by `key`.
    async fn staged(
        &self,
        folder: &str,
        manifest: &str,
        component: &[u8],
        key: &SigningKey,
    ) -> String {
        let folder = self.bundle(folder, manifest, component);
        self.stage(&folder, key).await
    }

    /// Put an older slot in the store to test refusals at start independently
    /// of the admission checks that now prevent staging it.
    fn plant_slot(
        &self,
        folder: &str,
        manifest: &str,
        component: &[u8],
        key: &SigningKey,
    ) -> String {
        self.plant_folder(&self.bundle(folder, manifest, component), key)
    }

    fn plant_folder(&self, folder: &Path, key: &SigningKey) -> String {
        let cid = bundle_cid(folder).unwrap();
        let parsed = cid.parse().unwrap();
        let slot = bundle_slot(&self.data(), &parsed);
        fs::create_dir_all(&slot).unwrap();
        for file in fs::read_dir(folder).unwrap() {
            let file = file.unwrap();
            fs::copy(file.path(), slot.join(file.file_name())).unwrap();
        }
        fs::write(
            bundle_signature_path(&self.data(), &parsed),
            signed(&cid, key),
        )
        .unwrap();
        cid
    }

    /// Start by CID under `budget`: the name that ran or the refusal, and
    /// the CID of each bundle the start walked, in the order it walked them.
    async fn run_watched(
        &self,
        cid: &str,
        person: Option<&str>,
        budget: Budget,
    ) -> (Result<String, BundleRefusal>, Vec<String>) {
        let mut walked = Vec::new();
        let person = person.map(ToOwned::to_owned);
        let result = self
            .runtime
            .run_by_bundle_observed(&self.data(), cid, Vec::new(), person, budget, |cid| {
                walked.push(cid.to_string())
            })
            .await
            .map(|(handle, _)| handle.manifest.name);
        (result, walked)
    }
}

/// The resource the bus fixture component reads, and the one the asks of the
/// rows below name.
const PROBE: &str = "elastos://test/bus/probe";

/// A Home whose bridge is the real resource bridge, not the recording handler
/// above: the same Runtime, ComponentProvider and provider registry as
/// `runtime::tests::a_request_for_a_resource_the_signed_manifest_never_asked_for_is_refused`.
/// Its component is the bus fixture, which calls the bridge once when it runs
/// for `PERSON` and reads its probe when the shell grants that read. A bundle
/// whose asks include the read reaches the shell as a pending request, the
/// ceiling the bridge holds its session to is the manifest's asks, and
/// granted there the read reaches the provider and the run ends well: the
/// positive controls of the B2 rows end here, not in a handler's error.
struct RealBridge {
    runtime: Arc<Runtime>,
    dir: tempfile::TempDir,
    pending: Arc<PendingRequestStore>,
    capabilities: Arc<CapabilityManager>,
    #[cfg(unix)]
    store: Arc<CapabilityStore>,
    provider: Arc<BusConformanceProvider>,
    #[cfg(all(unix, not(elastos_unsupported_os_check)))]
    registry: Arc<ProviderRegistry>,
}

impl RealBridge {
    /// A Home trusting `keys`, never in dev mode, with the bus fixture
    /// provider registered on the real bridge.
    async fn trusting(keys: &[&SigningKey]) -> RealBridge {
        Self::running(keys, ComponentProvider::new()).await
    }

    /// The same Home, whose apps run in `component`.
    async fn running(keys: &[&SigningKey], component: ComponentProvider) -> RealBridge {
        let dir = tempfile::tempdir().unwrap();
        let storage = Arc::new(
            LocalFSProvider::new(dir.path().join("storage"))
                .await
                .unwrap(),
        );
        let runtime = Arc::new(Runtime::with_providers_and_component(
            storage,
            Vec::new(),
            Some(Arc::new(component)),
        ));
        let audit_log = Arc::new(AuditLog::new());
        let store = Arc::new(CapabilityStore::new());
        let capabilities = Arc::new(CapabilityManager::new(
            store.clone(),
            audit_log.clone(),
            Arc::new(MetricsManager::new()),
        ));
        let pending = Arc::new(PendingRequestStore::new(audit_log.clone()));
        let registry = Arc::new(ProviderRegistry::new());
        let provider = Arc::new(BusConformanceProvider::default());
        crate::provider_claims::replace_builtin(&registry, "test", provider.clone())
            .await
            .expect("test provider claim");
        // A Home without its folder counts as locked.
        let data = dir.path().join("runtime-data");
        fs::create_dir(&data).unwrap();
        runtime
            .set_provider_registry(
                registry.clone(),
                capabilities.clone(),
                pending.clone(),
                data,
            )
            .await;
        let keys: Vec<String> = keys
            .iter()
            .map(|key| hex::encode(key.verifying_key().to_bytes()))
            .collect();
        runtime
            .configure_capsule_admission(dir.path(), &keys, false)
            .await
            .unwrap();
        #[cfg(not(unix))]
        let _ = store;
        RealBridge {
            runtime,
            dir,
            pending,
            capabilities,
            #[cfg(unix)]
            store,
            provider,
            #[cfg(all(unix, not(elastos_unsupported_os_check)))]
            registry,
        }
    }

    /// Stage a bundle whose entrypoint is `bytes`, signed by `key`.
    async fn staged_bytes(
        &self,
        name: &str,
        manifest: &str,
        bytes: &[u8],
        key: &SigningKey,
    ) -> String {
        let folder = self.dir.path().join("source").join(name);
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("capsule.json"), manifest).unwrap();
        fs::write(folder.join(ENTRYPOINT), bytes).unwrap();
        self.stage(&folder, key).await
    }

    fn data(&self) -> PathBuf {
        self.dir.path().join("data")
    }

    /// A bundle folder holding `manifest` and the bus fixture as its
    /// entrypoint.
    fn bundle(&self, name: &str, manifest: &str) -> PathBuf {
        let folder = self.dir.path().join("source").join(name);
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("capsule.json"), manifest).unwrap();
        fs::write(folder.join(ENTRYPOINT), calling_component()).unwrap();
        folder
    }

    /// Stage `folder` signed by `key`; returns the bundle's CID.
    async fn stage(&self, folder: &Path, key: &SigningKey) -> String {
        let cid = bundle_cid(folder).unwrap();
        let signature = self.dir.path().join(format!("{cid}.by-hand.sig.json"));
        fs::write(&signature, signed(&cid, key)).unwrap();
        let staged = stage_bundle(&self.runtime, &self.data(), folder, &signature)
            .await
            .unwrap();
        assert_eq!(staged.cid, cid);
        cid
    }

    /// Put `bytes` where staging put the signature of the bundle `cid`: the
    /// file the start by CID checks. Its place is the slot's, its content
    /// whatever is written here.
    fn put_signature(&self, cid: &str, bytes: &[u8]) {
        fs::write(
            bundle_signature_path(&self.data(), &cid.parse().unwrap()),
            bytes,
        )
        .unwrap();
    }

    fn signature(&self, cid: &str) -> Vec<u8> {
        fs::read(bundle_signature_path(&self.data(), &cid.parse().unwrap())).unwrap()
    }

    /// Overwrite one of a slot's files, which staging wrote read-only.
    fn overwrite(&self, cid: &str, file: &str, bytes: &[u8]) {
        let path = bundle_slot(&self.data(), &cid.parse().unwrap()).join(file);
        let mut permissions = fs::metadata(&path).unwrap().permissions();
        #[allow(clippy::permissions_set_readonly_false)]
        permissions.set_readonly(false);
        fs::set_permissions(&path, permissions).unwrap();
        fs::write(&path, bytes).unwrap();
    }

    /// Start `cid` for nobody: the name that ran and its signer, or the
    /// refusal. Every refusal a row asserts here comes before a capsule runs,
    /// so the principal does not matter.
    async fn run(&self, cid: &str) -> Result<(String, String), BundleRefusal> {
        self.runtime
            .run_by_bundle(&self.data(), cid, Vec::new(), None)
            .await
            .map(|(handle, accepted)| (handle.manifest.name, accepted.signer_did))
    }

    /// Start `cid` for `PERSON`, wait for its one pending request on the
    /// probe, check the ceiling the bridge records for that session, grant
    /// the read, and return the name that ran. The read reaches the provider,
    /// and no ceiling is left behind.
    async fn run_granted(&self, cid: &str, ceiling: &str) -> String {
        let launch = {
            let (runtime, data, cid) = (self.runtime.clone(), self.data(), cid.to_string());
            tokio::spawn(async move {
                runtime
                    .run_by_bundle(&data, &cid, Vec::new(), Some(PERSON.to_string()))
                    .await
                    .map(|(handle, _)| handle.manifest.name)
            })
        };
        let pending = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Some(request) = self.pending.list_pending().await.into_iter().next() {
                    break request;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("a request inside the asks reaches the shell");
        assert_eq!(pending.resource.as_str(), "localhost://test/bus/probe");
        assert_eq!(pending.action, Action::Read);
        assert!(
            self.provider.requests.lock().await.is_empty(),
            "no grant yet"
        );
        assert_eq!(
            self.runtime.ceiling_of(pending.session_id.as_str()),
            Some(vec![ceiling.to_string()]),
            "while it runs, the ceiling the bridge holds it to is its asks"
        );
        let token = self.capabilities.grant(
            pending.session_id.as_str(),
            pending.resource.clone(),
            pending.action,
            TokenConstraints::default(),
            None,
        );
        self.pending
            .grant_request(pending.id.as_str(), token, GrantDuration::Session)
            .await
            .unwrap();
        let ended = tokio::time::timeout(Duration::from_secs(5), launch)
            .await
            .expect("the run ends after the grant")
            .expect("the launch task does not panic");
        let name = ended.unwrap_or_else(|refusal| panic!("the granted run ends well: {refusal}"));
        assert_eq!(
            self.provider.requests.lock().await.len(),
            1,
            "the granted read reached the provider once"
        );
        self.provider.requests.lock().await.clear();
        assert_eq!(
            self.runtime.ceiling_of(pending.session_id.as_str()),
            None,
            "none left after"
        );
        name
    }
}

/// `manifest(name)` whose requirements pin `pins`: requirement name and CID.
fn manifest_pinning(name: &str, pins: &[(&str, &str)]) -> String {
    let pin = |(name, cid): &(&str, &str)| serde_json::json!({"name": name, "kind": "capsule", "cid": cid});
    let requires: Vec<serde_json::Value> = pins.iter().map(pin).collect();
    manifest_with(name, "requires", requires.into())
}

/// The refusal of a pinned bundle: its requirement's name around its own.
fn under(name: &str, refusal: BundleRefusal) -> BundleRefusal {
    BundleRefusal::Requirement {
        name: name.to_string(),
        refusal: Box::new(refusal),
    }
}

/// The manifest every row starts from: only keys the start by CID takes.
fn manifest(name: &str) -> String {
    component_manifest_json(name)
}

/// `manifest(name)` with one more key, or one key's value replaced.
fn manifest_with(name: &str, key: &str, value: serde_json::Value) -> String {
    let mut json: serde_json::Value = serde_json::from_str(&manifest(name)).unwrap();
    json.as_object_mut().unwrap().insert(key.to_string(), value);
    json.to_string()
}

/// The legacy folder selector has no authority of its own. Its CID must
/// identify a staged bundle before any Component starts.
#[tokio::test]
async fn legacy_component_unsigned_folder_is_refused() {
    let publisher = key(111);
    let home = Home::trusting(&[&publisher]).await;
    let folder = home.bundle("unsigned", &manifest("unsigned"), &quiet_component());
    let refusal = run_staged_folder(&home.runtime, &home.data(), &folder, Vec::new())
        .await
        .unwrap_err();
    assert_eq!(refusal.code(), "bundle_missing");
    assert!(home.runtime.list_capsules().await.is_empty());
}

#[tokio::test]
async fn legacy_component_substituted_hash_is_refused() {
    let publisher = key(112);
    let home = Home::trusting(&[&publisher]).await;
    let folder = home.bundle("changed", &manifest("changed"), &quiet_component());
    let cid = home.stage(&folder, &publisher).await;
    home.overwrite(&cid, ENTRYPOINT, b"substituted component");
    let refusal = run_staged_folder(&home.runtime, &home.data(), &folder, Vec::new())
        .await
        .unwrap_err();
    assert_eq!(refusal.code(), "bundle_cid_mismatch");
    assert!(home.runtime.list_capsules().await.is_empty());
}

#[tokio::test]
async fn legacy_component_wrong_publisher_did_is_refused() {
    let publisher = key(113);
    let foreign = key(114);
    let home = Home::trusting(&[&publisher]).await;
    let folder = home.bundle("foreign", &manifest("foreign"), &quiet_component());
    let cid = home.stage(&folder, &publisher).await;
    fs::write(
        bundle_signature_path(&home.data(), &cid.parse().unwrap()),
        signed(&cid, &foreign),
    )
    .unwrap();
    let refusal = run_staged_folder(&home.runtime, &home.data(), &folder, Vec::new())
        .await
        .unwrap_err();
    assert_eq!(refusal.code(), "bundle_signature_not_accepted");
    assert!(home.runtime.list_capsules().await.is_empty());
}

#[tokio::test]
async fn legacy_component_correctly_signed_cid_starts() {
    let publisher = key(115);
    let home = Home::trusting(&[&publisher]).await;
    let folder = home.bundle("signed", &manifest("signed"), &quiet_component());
    let cid = home.stage(&folder, &publisher).await;
    let (handle, accepted) = run_staged_folder(&home.runtime, &home.data(), &folder, Vec::new())
        .await
        .unwrap();
    assert_eq!(bundle_cid(&folder).unwrap(), cid);
    assert_eq!(handle.manifest.name, "signed");
    assert_eq!(accepted.signer_did, did(&publisher.verifying_key()));

    let requested = cid.parse().unwrap();
    fs::write(folder.join(ENTRYPOINT), b"changed fixture bytes").unwrap();
    let refusal = crate::stage_cmd::run_staged_folder_expected(
        &home.runtime,
        &home.data(),
        &folder,
        Vec::new(),
        Some(&requested),
    )
    .await
    .unwrap_err();
    assert_eq!(refusal.code(), "bundle_cid_mismatch");
}

/// The CID printed after publication names the component files plus the
/// `_elastos_object.json` publication adds. Materialization keeps only the
/// manifest and the entrypoint, and `run --cid` of that printed CID still
/// starts the staged component. A different CID, and the same CID after an
/// entrypoint byte changes, are refused.
#[tokio::test]
async fn published_component_cid_starts_the_materialized_folder() {
    let publisher = key(116);
    let home = Home::trusting(&[&publisher]).await;
    let folder = home.bundle("published", &manifest("published"), &quiet_component());
    let component = bundle_cid(&folder).unwrap();
    home.stage(&folder, &publisher).await;
    let published = crate::content::component_publication_cid(&folder).unwrap();
    assert_ne!(published.to_string(), component);

    let materialized = folder.parent().unwrap().join("materialized-published");
    fs::create_dir(&materialized).unwrap();
    fs::copy(
        folder.join("capsule.json"),
        materialized.join("capsule.json"),
    )
    .unwrap();
    fs::copy(folder.join(ENTRYPOINT), materialized.join(ENTRYPOINT)).unwrap();
    assert_eq!(bundle_cid(&materialized).unwrap(), component);
    assert_eq!(
        crate::content::component_publication_cid(&materialized).unwrap(),
        published
    );

    let (handle, _) = crate::stage_cmd::run_staged_folder_expected(
        &home.runtime,
        &home.data(),
        &materialized,
        Vec::new(),
        Some(&published),
    )
    .await
    .unwrap();
    assert_eq!(handle.manifest.name, "published");

    let mut other = quiet_component();
    other.push(1);
    let changed = home.bundle("changed-pub", &manifest("changed-pub"), &other);
    let wrong = crate::content::component_publication_cid(&changed).unwrap();
    let refusal = crate::stage_cmd::run_staged_folder_expected(
        &home.runtime,
        &home.data(),
        &materialized,
        Vec::new(),
        Some(&wrong),
    )
    .await
    .unwrap_err();
    assert_eq!(refusal.code(), "bundle_cid_mismatch");

    let mut bytes = fs::read(materialized.join(ENTRYPOINT)).unwrap();
    bytes[0] ^= 0xff;
    fs::write(materialized.join(ENTRYPOINT), bytes).unwrap();
    let refusal = crate::stage_cmd::run_staged_folder_expected(
        &home.runtime,
        &home.data(),
        &materialized,
        Vec::new(),
        Some(&published),
    )
    .await
    .unwrap_err();
    assert_eq!(refusal.code(), "bundle_cid_mismatch");
}

#[cfg(all(unix, not(elastos_unsupported_os_check)))]
fn copy_folder_files(source: &Path, dest: &Path) {
    fs::create_dir_all(dest).unwrap();
    for entry in fs::read_dir(source).unwrap() {
        let entry = entry.unwrap();
        if entry.path().is_file() {
            fs::copy(entry.path(), dest.join(entry.file_name())).unwrap();
        }
    }
}

/// Copy `source` and add a transport `_elastos_object.json`, the file a
/// published tree has and the signed folder does not.
#[cfg(all(unix, not(elastos_unsupported_os_check)))]
fn with_transport_manifest(source: &Path, dest: &Path) {
    copy_folder_files(source, dest);
    fs::write(
        dest.join(crate::content::CONTENT_OBJECT_MANIFEST_PATH),
        b"{\"schema\":\"transport-only\"}\n",
    )
    .unwrap();
}

/// Copy `source` and write the `_elastos_object.json` bytes `elastos publish`
/// stores. The folder CID is then the printed publication CID.
#[cfg(all(unix, not(elastos_unsupported_os_check)))]
fn with_real_publication(source: &Path, dest: &Path) {
    copy_folder_files(source, dest);
    let bundle = crate::stage_cmd::staged_bundle(source).unwrap();
    let bytes = crate::content::publication_manifest_bytes(&bundle).unwrap();
    fs::write(
        dest.join(crate::content::CONTENT_OBJECT_MANIFEST_PATH),
        bytes,
    )
    .unwrap();
}

/// A published component with a file besides the manifest and the entrypoint
/// runs (`run --cid`), is admitted (`serve --cid`), and selects its staged
/// slot by the CID publication prints. Web serve admits twice: once for the
/// launch, then again for the folder it serves.
#[cfg(all(unix, not(elastos_unsupported_os_check)))]
#[tokio::test]
async fn published_multi_file_component_runs_serves_and_stages_by_its_published_cid() {
    let publisher = key(117);
    let home = Home::trusting(&[&publisher]).await;
    let folder = home.bundle("multi", &manifest("multi"), &quiet_component());
    fs::write(folder.join("notes.txt"), b"published extra\n").unwrap();
    let payload = home.stage(&folder, &publisher).await;
    let signature = home.dir.path().join(format!("{payload}.by-hand.sig.json"));
    stage_bundle(&home.runtime, home.dir.path(), &folder, &signature)
        .await
        .unwrap();
    let published = crate::content::component_publication_cid(&folder).unwrap();
    assert_ne!(published.to_string(), payload);

    let parent = folder.parent().unwrap();
    let materialized = parent.join("materialized-multi");
    with_transport_manifest(&folder, &materialized);
    let (handle, _) = crate::stage_cmd::run_staged_folder_expected(
        &home.runtime,
        &home.data(),
        &materialized,
        Vec::new(),
        Some(&published),
    )
    .await
    .unwrap();
    assert_eq!(handle.manifest.name, "multi");

    let served = parent.join("served-multi");
    with_transport_manifest(&folder, &served);
    let first = home
        .runtime
        .admit_folder_with_signer(&served, Some(&published))
        .await
        .unwrap();
    assert_eq!(first.cid(), payload);
    let second = home
        .runtime
        .admit_folder_with_signer(&served, Some(&published))
        .await
        .unwrap();
    assert_eq!(second.cid(), first.cid());

    let tampered = parent.join("tampered-multi");
    with_transport_manifest(&folder, &tampered);
    let mut notes = fs::read(tampered.join("notes.txt")).unwrap();
    notes[0] ^= 0xff;
    fs::write(tampered.join("notes.txt"), notes).unwrap();
    let refusal = crate::stage_cmd::run_staged_folder_expected(
        &home.runtime,
        &home.data(),
        &tampered,
        Vec::new(),
        Some(&published),
    )
    .await
    .unwrap_err();
    assert_eq!(refusal.code(), "bundle_cid_mismatch");
    let refused = home
        .runtime
        .admit_folder_with_signer(&tampered, Some(&published))
        .await
        .unwrap_err();
    assert!(
        refused.to_string().contains("bundle_cid_mismatch"),
        "{refused}"
    );

    let real = parent.join("published-multi");
    with_real_publication(&folder, &real);
    assert_eq!(bundle_cid(&real).unwrap(), published.to_string());
    let (real_handle, _) = crate::stage_cmd::run_staged_folder_expected(
        &home.runtime,
        &home.data(),
        &real,
        Vec::new(),
        Some(&published),
    )
    .await
    .unwrap();
    assert_eq!(real_handle.manifest.name, "multi");
    let admission = home
        .runtime
        .admit_folder_with_signer(&real, Some(&published))
        .await
        .unwrap();
    assert_eq!(admission.cid(), payload);
    let started = home
        .runtime
        .run_admitted_wasm_folder(&real, &admission)
        .await
        .unwrap();
    assert_eq!(started.manifest.name, "multi");
}

/// `run --cid` and `serve --cid` of a data bundle both admit the folder.
/// The CID publication prints is the one those paths are given.
#[cfg(all(unix, not(elastos_unsupported_os_check)))]
#[tokio::test]
async fn published_data_bundle_admits_by_its_published_cid() {
    let publisher = key(118);
    let home = Home::trusting(&[&publisher]).await;
    let folder = home.dir.path().join("source").join("notes");
    fs::create_dir_all(&folder).unwrap();
    let manifest = serde_json::json!({
        "schema": "elastos.capsule/v1",
        "version": "0.1.0",
        "name": "notes",
        "role": "content",
        "type": "data",
        "entrypoint": "index.html",
    })
    .to_string();
    fs::write(folder.join("capsule.json"), &manifest).unwrap();
    fs::write(folder.join("index.html"), b"<p>notes</p>").unwrap();
    fs::write(folder.join("extra.txt"), b"more\n").unwrap();
    let payload = home.stage(&folder, &publisher).await;
    let signature = home.dir.path().join(format!("{payload}.by-hand.sig.json"));
    stage_bundle(&home.runtime, home.dir.path(), &folder, &signature)
        .await
        .unwrap();
    let published = crate::content::component_publication_cid(&folder).unwrap();
    assert_ne!(published.to_string(), payload);

    let served = folder.parent().unwrap().join("served-notes");
    with_transport_manifest(&folder, &served);
    let before = tree_bytes(&served);
    set_tree_mode(&served, true);
    let admitted = home
        .runtime
        .admit_folder_with_signer(&served, Some(&published))
        .await;
    set_tree_mode(&served, false);
    let first = admitted.unwrap();
    assert_eq!(tree_bytes(&served), before);
    assert_eq!(first.cid(), payload);
    let second = home
        .runtime
        .admit_folder_with_signer(&served, Some(&published))
        .await
        .unwrap();
    assert_eq!(second.cid(), payload);

    let real = folder.parent().unwrap().join("published-notes");
    with_real_publication(&folder, &real);
    assert_eq!(bundle_cid(&real).unwrap(), published.to_string());
    let real_admitted = home
        .runtime
        .admit_folder_with_signer(&real, Some(&published))
        .await
        .unwrap();
    assert_eq!(real_admitted.cid(), payload);
    let snap = tempfile::tempdir().unwrap();
    crate::bundle_admission::snapshot_admitted_folder(&real, real_admitted.cid(), snap.path())
        .unwrap();
    assert_eq!(
        fs::read(snap.path().join("index.html")).unwrap(),
        b"<p>notes</p>"
    );
    assert_eq!(fs::read(snap.path().join("extra.txt")).unwrap(), b"more\n");
    assert!(!snap
        .path()
        .join(crate::content::CONTENT_OBJECT_MANIFEST_PATH)
        .exists());
}

fn tree_bytes(root: &Path) -> std::collections::BTreeMap<String, Vec<u8>> {
    fn walk(root: &Path, dir: &Path, out: &mut std::collections::BTreeMap<String, Vec<u8>>) {
        let mut paths: Vec<_> = fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect();
        paths.sort();
        for path in paths {
            let rel = path
                .strip_prefix(root)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            let meta = fs::symlink_metadata(&path).unwrap();
            if meta.file_type().is_symlink() {
                let target = fs::read_link(&path).unwrap();
                out.insert(rel, target.into_os_string().into_encoded_bytes());
            } else if meta.is_dir() {
                out.insert(format!("{rel}/"), Vec::new());
                walk(root, &path, out);
            } else {
                out.insert(rel, fs::read(&path).unwrap());
            }
        }
    }
    let mut out = std::collections::BTreeMap::new();
    walk(root, root, &mut out);
    out
}

#[cfg(all(unix, not(elastos_unsupported_os_check)))]
fn set_tree_mode(root: &Path, frozen: bool) {
    let mode = |dir: bool| match (frozen, dir) {
        (true, true) => 0o555,
        (true, false) => 0o444,
        (false, true) => 0o755,
        (false, false) => 0o644,
    };
    fn apply(path: &Path, mode: &impl Fn(bool) -> u32) {
        use std::os::unix::fs::PermissionsExt;
        let dir = fs::symlink_metadata(path).unwrap().is_dir();
        fs::set_permissions(path, fs::Permissions::from_mode(mode(dir))).unwrap();
        if dir {
            for entry in fs::read_dir(path).unwrap() {
                apply(&entry.unwrap().path(), mode);
            }
        }
    }
    apply(root, &mode);
}

fn data_manifest(name: &str) -> String {
    format!(
        r#"{{"schema":"elastos.capsule/v1","version":"0.1.0","name":"{name}","role":"content","type":"data","entrypoint":"index.html"}}"#
    )
}

fn listed_entries(root: &Path) -> usize {
    let mut count = 0;
    let mut pending = vec![root.to_path_buf()];
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            count += 1;
            if fs::symlink_metadata(&path).unwrap().is_dir() {
                pending.push(path);
            }
        }
    }
    count
}

#[test]
fn publication_cid_names_4096_payload_entries_without_counting_the_manifest() {
    let root = tempfile::tempdir().unwrap();
    let source = root.path().join("source");
    write_entry_tree(&source, 65);
    assert_eq!(listed_entries(&source), 4_096);
    let before = tree_bytes(&source);
    let published = crate::content::component_publication_cid(&source).unwrap();
    let payload = bundle_cid(&source).unwrap();
    assert_ne!(published.to_string(), payload);
    assert_eq!(tree_bytes(&source), before);
    let copy = root.path().join("copy");
    write_entry_tree(&copy, 65);
    fs::write(
        copy.join(crate::content::CONTENT_OBJECT_MANIFEST_PATH),
        b"{\"schema\":\"transport-only\"}\n",
    )
    .unwrap();
    let copy_before = tree_bytes(&copy);
    let named = crate::stage_cmd::bundle_named_by_asked(&copy, &published).unwrap();
    assert_eq!(named.to_string(), payload);
    assert_eq!(tree_bytes(&copy), copy_before);
    let bundle = crate::stage_cmd::staged_bundle(&source).unwrap();
    fs::write(
        copy.join(crate::content::CONTENT_OBJECT_MANIFEST_PATH),
        crate::content::publication_manifest_bytes(&bundle).unwrap(),
    )
    .unwrap();
    let named = crate::stage_cmd::bundle_named_by_asked(&copy, &published).unwrap();
    assert_eq!(named.to_string(), payload);
    assert_ne!(named, published);
    fs::write(source.join("overflow.txt"), b"z").unwrap();
    assert_eq!(listed_entries(&source), 4_097);
    let error = crate::content::component_publication_cid(&source).unwrap_err();
    assert!(error.contains("limit on entries"), "{error}");
}

fn write_entry_tree(root: &Path, files_per_dir: usize) {
    fs::create_dir_all(root).unwrap();
    fs::write(root.join("capsule.json"), data_manifest("budget")).unwrap();
    fs::write(root.join("index.html"), b"x").unwrap();
    fs::write(root.join("a.txt"), b"x").unwrap();
    fs::write(root.join("b.txt"), b"x").unwrap();
    for dir in 0..62 {
        let folder = root.join(format!("d{dir:02}"));
        fs::create_dir(&folder).unwrap();
        for file in 0..files_per_dir {
            fs::write(folder.join(format!("f{file:02}")), b"x").unwrap();
        }
    }
}

/// The bus fixture component: it calls the bridge once when it runs for
/// `PERSON`, and ends in an error when that call is refused.
fn calling_component() -> Vec<u8> {
    fs::read(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures/components/bus-v1/bus-v1-conformance.component.wasm"),
    )
    .unwrap()
}

/// One read of [`PROBE`], then the invoke of that read, for whatever principal
/// the launch bound. The bus fixture returns before it calls unless it runs
/// as [`PERSON`], and a Home token names this Home's device.
#[cfg(unix)]
fn probe_component() -> Vec<u8> {
    // The model guest already asks and invokes once. Its resource is 22 bytes
    // and its invoke names `offers_list`; the probe is 24 bytes and the read
    // is the operation the test provider records.
    assert_eq!(PROBE.len(), 24, "the length immediate below");
    let source = include_str!("../../../tests/fixtures/components/non-agent-model.wat");
    let source = source.replace("elastos://model/offers", PROBE);
    let source = source.replace("i32.const 22", "i32.const 24");
    let source = source.replace(
        "i32.const 296\n      i32.const 11",
        "i32.const 288\n      i32.const 4",
    );
    // A refused request is a bus error in the guest's memory. Returning that
    // error is what puts its text in the open's body. The fixture traps
    // instead, and a trap names neither the denial nor the seal.
    let source = source.replace(
        "i32.const 512\n      i32.load8_u\n      if unreachable end",
        "i32.const 512\n      i32.load8_u\n      if\n        \
         i32.const 900\n        i32.const 1\n        i32.store8\n        \
         i32.const 904\n        i32.const 512\n        i32.load8_u offset=8\n        i32.store8\n        \
         i32.const 908\n        i32.const 512\n        i32.load offset=12\n        i32.store\n        \
         i32.const 912\n        i32.const 512\n        i32.load offset=16\n        i32.store\n        \
         i32.const 900\n        return\n      end",
    );
    let source = source.replace(
        "i32.const 768\n      i32.load8_u\n      if unreachable end",
        "i32.const 768\n      i32.load8_u\n      if\n        \
         i32.const 900\n        i32.const 1\n        i32.store8\n        \
         i32.const 904\n        i32.const 768\n        i32.load8_u offset=4\n        i32.store8\n        \
         i32.const 908\n        i32.const 768\n        i32.load offset=8\n        i32.store\n        \
         i32.const 912\n        i32.const 768\n        i32.load offset=12\n        i32.store\n        \
         i32.const 900\n        return\n      end",
    );
    assert_eq!(source.matches("i32.const 24").count(), 2);
    assert!(source.contains("i32.const 288\n      i32.const 4"));
    assert_eq!(source.matches("unreachable").count(), 0);
    wat::parse_str(&source).expect("probe component")
}

fn code(result: Result<(String, String), BundleRefusal>) -> &'static str {
    result.expect_err("refused").code()
}

#[tokio::test]
async fn v2_resident_starts_from_a_folder_and_the_cid_path_is_refused() {
    let publisher = key(42);
    let home = Home::trusting(&[&publisher]).await;
    home.admit(&[&publisher], true).await;
    let mut json: serde_json::Value = serde_json::from_str(&manifest("v2-by-both-paths")).unwrap();
    elastos_common::name_app_interfaces_in(&mut json);
    let v2_component = wat::parse_str(include_str!(
        "../../../tests/fixtures/components/v2-resident.wat"
    ))
    .unwrap();
    let folder = home.bundle("v2", &json.to_string(), &v2_component);
    let handle = home
        .runtime
        .run_local(&folder, Vec::new())
        .await
        .expect("a folder start runs the v2 guest");
    let running = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if let Some(entry) = home.runtime.get_capsule(handle.id.as_str()).await {
                if entry.status == crate::runtime::CAPSULE_RUNNING {
                    return entry;
                }
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the folder guest stays up");
    assert_eq!(running.session_id, handle.id.as_str());
    assert!(running.cause.is_none());
    assert!(running.ended_at.is_none());
    let ended = home
        .runtime
        .stop_capsule_by_id(handle.id.as_str())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(ended.status, crate::runtime::CAPSULE_STOPPED);
    assert_eq!(ended.cause.as_deref(), Some("stopped: user"));
    assert!(ended.ended_at.is_some());
    assert_eq!(ended.session_id, handle.id.as_str());
    assert!(
        !home.data().exists(),
        "a folder start does not write the bundle store"
    );

    // KT3 b. The signed v2 bundle is admitted as a program by its manifest,
    // whose pinned WIT hash `manifest.validate()` has already checked; a
    // start by its CID is then refused by the one named refusal of a
    // resident, before anything is loaded, and nothing is left running.
    // (The test's own walk goes by another name, as the others here do, so
    // the server's census of its walks counts only the server's.)
    use elastos_bundle_identity::checked_bundle_within as walk;
    let walked = walk(&folder, BUNDLE_WALK_BUDGET).unwrap();
    let admitted = crate::bundle_admission::admit_bundle_manifest(&walked).unwrap();
    assert_eq!(admitted.kind, crate::bundle_admission::BundleKind::Program);
    let cid = home.stage(&folder, &publisher).await;
    let refusal = home.run(&cid, None).await.unwrap_err();
    assert_eq!(refusal.code(), "bundle_start_failed");
    let named = format!(
        "bundle_start_failed: {}",
        crate::runtime::BOUNDED_V2_REFUSAL
    );
    assert_eq!(refusal.to_string(), named);
    assert!(home.calls().is_empty());
    // The one entry listed is the folder start's, which has ended.
    let listed = home.runtime.list_capsules().await;
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].session_id, handle.id.as_str());
    assert_eq!(listed[0].status, crate::runtime::CAPSULE_STOPPED);
    // A v2 bundle needs a trusted signer as a v1 one does: the same check,
    // before its manifest is read.
    home.trust(&[&key(43)]).await;
    assert_eq!(
        code(home.run(&cid, None).await),
        "bundle_signature_not_accepted"
    );
}

/// KT3 c. The built Bus v2 fixture goes through both resident paths. As an
/// unsigned dev-mode folder start it runs and stops cleanly; as a signed
/// bundle it is admitted by its manifest and its CID start is then refused
/// by the one named refusal of a resident.
#[tokio::test]
async fn the_built_bus_v2_fixture_runs_as_resident_and_is_admitted_by_signed_install() {
    let publisher = key(44);
    let home = Home::trusting(&[&publisher]).await;
    let folder =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/components/bus-v2");

    // The resident path: dev mode admits the unsigned folder, the guest
    // drains its event stream, and a user stop ends it cleanly.
    home.admit(&[&publisher], true).await;
    let handle = home
        .runtime
        .run_local(&folder, Vec::new())
        .await
        .expect("the built v2 fixture starts from its folder");
    let running = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let Some(entry) = home.runtime.get_capsule(handle.id.as_str()).await {
                if entry.status == crate::runtime::CAPSULE_RUNNING {
                    return entry;
                }
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the fixture resident stays up");
    assert_eq!(running.session_id, handle.id.as_str());

    // The guest's hostcall sweep exercises the authority path: its capability
    // ask reaches the bridge while the resident runs unsealed under its asks.
    // Wait for that record before stopping, so the ordering is deterministic,
    // then hold every recorded call to the ceiling the manifest declares.
    let recorded = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let calls = home.calls();
            if !calls.is_empty() {
                break calls;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the guest's capability ask reaches the bridge");
    for (_, _, ceiling) in &recorded {
        assert_eq!(
            ceiling.clone(),
            Some(vec![
                "elastos://conformance/bus-v2-fixture [read]".to_string()
            ])
        );
    }

    let ended = home
        .runtime
        .stop_capsule_by_id(handle.id.as_str())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(ended.status, crate::runtime::CAPSULE_STOPPED);
    assert_eq!(ended.cause.as_deref(), Some("stopped: user"));

    // The signed install path: a trusted signer stages the manifest and the
    // component alone (the fixture folder also carries the guest sources, and
    // the walk budget counts every file it holds), the walk admits its
    // manifest as a program, and the CID start is refused by name because a
    // resident starts from Home, not from a CID.
    home.trust(&[&publisher]).await;
    use elastos_bundle_identity::checked_bundle_within as walk;
    let install = tempfile::tempdir().unwrap();
    fs::copy(
        folder.join("capsule.json"),
        install.path().join("capsule.json"),
    )
    .unwrap();
    fs::copy(
        folder.join("bus-v2-conformance.component.wasm"),
        install.path().join("bus-v2-conformance.component.wasm"),
    )
    .unwrap();
    let walked = walk(install.path(), BUNDLE_WALK_BUDGET).unwrap();
    let admitted = crate::bundle_admission::admit_bundle_manifest(&walked).unwrap();
    assert_eq!(admitted.kind, crate::bundle_admission::BundleKind::Program);
    let cid = home.stage(install.path(), &publisher).await;
    let refusal = home.run(&cid, None).await.unwrap_err();
    assert_eq!(refusal.code(), "bundle_start_failed");
    let named = format!(
        "bundle_start_failed: {}",
        crate::runtime::BOUNDED_V2_REFUSAL
    );
    assert_eq!(refusal.to_string(), named);
    assert_eq!(
        home.calls().len(),
        recorded.len(),
        "the refusal starts no resident, so the bridge sees nothing new"
    );
}

/// KT3 b. A v2 component whose WIT hash is wrong, missing or upper case is
/// refused where that rule lives, `manifest.validate()`, which the walk of a
/// start by CID runs: by the walk's existing code and the manifest's own
/// sentence. The admission adds no second copy of the rule.
#[test]
fn a_v2_component_without_its_pinned_wit_hash_is_refused_by_the_walk() {
    use crate::bundle_admission::walk_refusal;
    use elastos_bundle_identity::checked_bundle_within as walk;
    let dir = tempfile::tempdir().unwrap();
    let core = "elastos:core@0.1";
    let pinned = elastos_common::wit_interface_sha256(core).unwrap();
    let wrong = elastos_common::elastos_bus_v1_wit_sha256();
    let must = format!(
        "wit_interfaces digest for \"{core}\" does not match the pinned package. \
         In the app's project, run `elastos capsule renew`, then build it again"
    );
    let missing = format!("modular component capsules must pin \"{core}\"");
    let upper = format!("wit_interfaces digest for \"{core}\" must use lowercase SHA-256 hex");
    let rows = [
        ("wrong", Some(wrong), must),
        ("missing", None, missing),
        ("upper", Some(pinned.to_uppercase()), upper),
    ];
    for (name, digest, why) in rows {
        let mut json: serde_json::Value = serde_json::from_str(&manifest(name)).unwrap();
        elastos_common::name_app_interfaces_in(&mut json);
        let named = json["wit_interfaces"].as_object_mut().unwrap();
        match digest {
            None => named.remove(core),
            Some(digest) => named.insert(core.into(), digest.into()),
        };
        let folder = dir.path().join(name);
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("capsule.json"), json.to_string()).unwrap();
        fs::write(folder.join(ENTRYPOINT), quiet_component()).unwrap();
        let refusal = walk_refusal(walk(&folder, BUNDLE_WALK_BUDGET).unwrap_err());
        assert_eq!(
            refusal.to_string(),
            format!(
                "bundle_walk_manifest_invalid: the Runtime's CapsuleManifest::validate() \
                 refused capsule.json: {why}"
            ),
            "{name}"
        );
    }
}

/// KT3 b. A page whose core is a v2 component is refused by the same named
/// refusal as a v2 component asked for by its own CID, before the core is
/// loaded; nothing is left running.
#[cfg(unix)]
#[tokio::test]
async fn a_page_whose_core_is_a_v2_component_is_refused_by_name() {
    let publisher = key(44);
    let bridge = RealBridge::trusting(&[&publisher]).await;
    let mut json: serde_json::Value = serde_json::from_str(&manifest("core")).unwrap();
    elastos_common::name_app_interfaces_in(&mut json);
    let v2_component = wat::parse_str(include_str!(
        "../../../tests/fixtures/components/v2-resident.wat"
    ))
    .unwrap();
    let content = stage_content(&bridge, &publisher, "v2", &json.to_string(), &v2_component).await;
    let refusal = bridge.run(&content).await.unwrap_err();
    let named = format!(
        "bundle_start_failed: {}",
        crate::runtime::BOUNDED_V2_REFUSAL
    );
    assert_eq!(refusal.to_string(), named);
    assert!(bridge.runtime.list_capsules().await.is_empty());
}

/// R-run, R-nogrant, R-presentation. A staged component starts by its CID and
/// what runs is that component: the quiet one ends well; the calling one,
/// run for its person, makes its one call to the bridge and gets the seal's
/// answer, and the Home's bridge handler never sees that call; run for nobody
/// it ends before any call, with its own words. Nothing is registered with
/// the Runtime as a running capsule, though the manifest sets projections.
#[tokio::test]
async fn a_staged_component_starts_by_its_cid_and_no_bridge_handler_sees_its_calls() {
    let publisher = key(41);
    let home = Home::trusting(&[&publisher]).await;
    let quiet = home.bundle("quiet", &manifest("quiet-by-cid"), &quiet_component());
    let calling = home.bundle("calling", &manifest("calling-by-cid"), &calling_component());
    let quiet = home.stage(&quiet, &publisher).await;
    let calling = home.stage(&calling, &publisher).await;
    assert_ne!(quiet, calling);
    assert!(manifest("x").contains(r#""projections": ["cli"]"#));

    let ran = home.run(&quiet, Some(PERSON)).await.unwrap();
    assert_eq!(
        ran,
        ("quiet-by-cid".to_string(), did(&publisher.verifying_key()))
    );

    let refusal = home.run(&calling, Some(PERSON)).await.unwrap_err();
    assert_eq!(
        refusal.to_string(),
        format!(
            "bundle_start_failed: Compute error: Component capsule denied: BusError::Denied({SEALED_BRIDGE:?})"
        )
    );
    assert_eq!(
        home.calls(),
        Vec::new(),
        "no bridge handler sees a call from a capsule started by CID"
    );
    assert!(home.runtime.list_capsules().await.is_empty());

    // Run for nobody, the calling component ends before any call.
    let refusal = home.run(&calling, None).await.unwrap_err();
    assert_eq!(
        refusal.to_string(),
        "bundle_start_failed: Compute error: Component capsule denied: BusError::Denied(\"Runtime did not bind the conformance principal\")"
    );
    assert_eq!(home.calls(), Vec::new());
}

/// The asks-nothing fixture's bundle folder: a manifest and one component.
fn asks_nothing_bundle() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/components/asks-nothing/bundle")
}

/// The CID of that bundle. Recorded from the lab README's Python rule for a
/// bundle's CID, run over the two committed files, not from the code under
/// test. A machine that stages this folder must print this.
const ASKS_NOTHING_CID: &str = "bafybeifg5dmvip4scwenuyzleucrl4zl2fwfrma7xi7y3pmt544driy4fi";

/// The fixture's binary is what its committed text builds, byte for byte, and
/// that is the quiet component these tests build for themselves; its manifest
/// uses only keys a start by CID takes and names the Runtime's own contract
/// hash; and the bundle's CID is the recorded one.
#[test]
fn the_asks_nothing_fixture_is_its_text_and_has_its_recorded_cid() {
    let bundle = asks_nothing_bundle();
    let text = fs::read_to_string(bundle.join("../asks-nothing.wat")).unwrap();
    let built = wat::parse_str(&text).expect("the fixture's text is a component");
    let committed = fs::read(bundle.join("asks-nothing.component.wasm")).unwrap();
    assert_eq!(
        hex::encode(&committed),
        hex::encode(&built),
        "the committed binary (left) is not what its text builds (right)"
    );
    assert_eq!(built, quiet_component());

    let manifest = fs::read(bundle.join("capsule.json")).unwrap();
    let keys: serde_json::Value = serde_json::from_slice(&manifest).unwrap();
    for key in keys.as_object().unwrap().keys() {
        assert!(BUNDLE_MANIFEST_KEYS.contains(&key.as_str()), "{key}");
    }
    assert_eq!(
        keys["wit_world_sha256"],
        elastos_common::elastos_bus_v1_wit_sha256()
    );
    assert_eq!(keys["entrypoint"], "asks-nothing.component.wasm");
    let mut names: Vec<String> = fs::read_dir(&bundle)
        .unwrap()
        .map(|item| item.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    assert_eq!(names, ["asks-nothing.component.wasm", "capsule.json"]);

    assert_eq!(bundle_cid(&bundle).unwrap(), ASKS_NOTHING_CID);
}

/// The fixture, staged as it is committed and started by its CID, ends well:
/// for nobody and for a person alike, with its name and its signer, with no
/// call to any bridge handler and nothing registered as running. This is the
/// run the three-machine receipts repeat with the built binary.
#[tokio::test]
async fn the_asks_nothing_fixture_is_staged_and_started_by_its_cid_and_ends_well() {
    let publisher = key(56);
    let home = Home::trusting(&[&publisher]).await;
    let cid = home.stage(&asks_nothing_bundle(), &publisher).await;
    assert_eq!(cid, ASKS_NOTHING_CID);
    for person in [None, Some(PERSON)] {
        assert_eq!(
            home.run(&cid, person).await.unwrap(),
            ("asks-nothing".to_string(), did(&publisher.verifying_key()))
        );
    }
    assert_eq!(home.calls(), Vec::new());
    assert!(home.runtime.list_capsules().await.is_empty());
}

/// R-signer. After the same bundle is staged again with a second trusted
/// key's signature, a start reports that key: the signer is read from the
/// signature file checked at this start, not remembered from staging.
#[tokio::test]
async fn the_signer_reported_is_the_one_checked_at_this_start() {
    let (first, second) = (key(42), key(43));
    let home = Home::trusting(&[&first, &second]).await;
    let folder = home.bundle("resigned", &manifest("resigned"), &quiet_component());
    let cid = home.stage(&folder, &first).await;
    let (_, signer) = home.run(&cid, None).await.unwrap();
    assert_eq!(signer, did(&first.verifying_key()));

    assert_eq!(home.stage(&folder, &second).await, cid);
    let (_, signer) = home.run(&cid, None).await.unwrap();
    assert_eq!(signer, did(&second.verifying_key()));
}

/// R-changed. One byte of a slot's file changed after staging: the start
/// refuses with the mismatch, naming both CIDs. The changed file is the
/// component, so a start that compiled before comparing would fail another
/// way. The control is the same slot before the change.
#[tokio::test]
async fn a_slot_changed_after_staging_is_refused_as_a_mismatch() {
    let publisher = key(44);
    let home = Home::trusting(&[&publisher]).await;
    let component = quiet_component();
    let folder = home.bundle("changed", &manifest("changed"), &component);
    let cid = home.stage(&folder, &publisher).await;
    home.run(&cid, None).await.unwrap();

    let mut changed = component.clone();
    *changed.last_mut().unwrap() ^= 1;
    home.overwrite(&cid, ENTRYPOINT, &changed);
    let elsewhere = home.bundle("changed-copy", &manifest("changed"), &changed);
    let computed = bundle_cid(&elsewhere).unwrap();
    assert_ne!(computed, cid);
    assert_eq!(
        home.run(&cid, None).await.unwrap_err(),
        BundleRefusal::CidMismatch {
            asked: cid.clone(),
            computed
        }
    );
    assert_eq!(code(home.run(&cid, None).await), "bundle_cid_mismatch");
}

/// R-manifest. `capsule.json` itself changed after staging, by one trailing
/// byte: the start refuses with the mismatch, because the manifest is one of
/// the files the CID covers. The control is the same slot before the change.
#[tokio::test]
async fn a_manifest_changed_after_staging_is_refused_as_a_mismatch() {
    let publisher = key(57);
    let home = Home::trusting(&[&publisher]).await;
    let text = manifest("manifest-changed");
    let folder = home.bundle("manifest-changed", &text, &quiet_component());
    let cid = home.stage(&folder, &publisher).await;
    home.run(&cid, None).await.unwrap();

    let changed = format!("{text}\n");
    home.overwrite(&cid, "capsule.json", changed.as_bytes());
    let elsewhere = home.bundle("manifest-changed-copy", &changed, &quiet_component());
    let computed = bundle_cid(&elsewhere).unwrap();
    assert_ne!(computed, cid);
    assert_eq!(
        home.run(&cid, None).await.unwrap_err(),
        BundleRefusal::CidMismatch {
            asked: cid.clone(),
            computed
        }
    );
    assert_eq!(code(home.run(&cid, None).await), "bundle_cid_mismatch");
}

/// R-swap. The slot's component is replaced right after the start's one walk
/// of it. What runs is the component that was walked (it calls the bridge and
/// ends with the seal's answer); the replacement on disk (which calls nothing
/// and would end well) is never read.
#[tokio::test]
async fn a_component_replaced_after_the_walk_does_not_run() {
    let publisher = key(45);
    let home = Home::trusting(&[&publisher]).await;
    let folder = home.bundle("swapped", &manifest("swapped"), &calling_component());
    let cid = home.stage(&folder, &publisher).await;
    let replacement = quiet_component();

    let result = home
        .runtime
        .run_by_bundle_observed(
            &home.data(),
            &cid,
            Vec::new(),
            Some(PERSON.to_string()),
            BUNDLE_WALK_BUDGET,
            |_| home.overwrite(&cid, ENTRYPOINT, &replacement),
        )
        .await;

    assert_eq!(
        fs::read(home.slot_file(&cid, ENTRYPOINT)).unwrap(),
        replacement
    );
    let refusal = result
        .map(|(handle, _)| handle.manifest.name)
        .expect_err("the walked component ran");
    assert!(refusal
        .to_string()
        .ends_with(&format!("BusError::Denied({SEALED_BRIDGE:?})")));
    assert_eq!(home.calls(), Vec::new());
}

/// R-sig-gone, and its neighbours: the store is trusted for nothing at a
/// start. With the signature file gone the bundle is unsigned; with the key
/// no longer trusted its signature is not accepted; with no key trusted at
/// all the trust set is empty. The control starts between them.
#[tokio::test]
async fn a_start_checks_the_signature_that_is_there_now_against_the_keys_trusted_now() {
    let (publisher, other) = (key(46), key(47));
    let home = Home::trusting(&[&publisher]).await;
    let folder = home.bundle("signed", &manifest("signed"), &quiet_component());
    let cid = home.stage(&folder, &publisher).await;
    home.run(&cid, None).await.unwrap();

    home.trust(&[&other]).await;
    assert_eq!(
        code(home.run(&cid, None).await),
        "bundle_signature_not_accepted"
    );
    home.trust(&[]).await;
    assert_eq!(code(home.run(&cid, None).await), "bundle_trust_set_empty");
    home.trust(&[&publisher]).await;
    home.run(&cid, None).await.unwrap();

    // The key is still trusted, and the file beside the slot no longer holds
    // its signature over this CID: one character of it changed; then a good
    // signature by the same key over another text.
    let file = bundle_signature_path(&home.data(), &cid.parse().unwrap());
    let good = fs::read(&file).unwrap();
    let signer = did(&publisher.verifying_key());
    let signature = sign_by_hand(&publisher, BUNDLE_SIGNATURE_DOMAIN, &cid);
    let flipped = if signature.starts_with('0') { "1" } else { "0" };
    let tampered = format!("{flipped}{}", &signature[1..]);
    let over_another = sign_by_hand(&publisher, BUNDLE_SIGNATURE_DOMAIN, "another text");
    for signature in [tampered, over_another] {
        fs::write(&file, file_for(&cid, &signer, &signature)).unwrap();
        assert_eq!(
            code(home.run(&cid, None).await),
            "bundle_signature_not_accepted"
        );
    }
    fs::write(&file, good).unwrap();
    home.run(&cid, None).await.unwrap();

    // Dev mode, which lets a start from a folder run an unsigned capsule,
    // relaxes none of this: no signature file, no trusted key, a key that is
    // not the signer's.
    fs::remove_file(&file).unwrap();
    assert_eq!(code(home.run(&cid, None).await), "bundle_unsigned");
    home.admit(&[&publisher], true).await;
    assert_eq!(code(home.run(&cid, None).await), "bundle_unsigned");
    fs::write(&file, signed(&cid, &publisher)).unwrap();
    home.admit(&[], true).await;
    assert_eq!(code(home.run(&cid, None).await), "bundle_trust_set_empty");
    home.admit(&[&other], true).await;
    assert_eq!(
        code(home.run(&cid, None).await),
        "bundle_signature_not_accepted"
    );
    home.admit(&[&publisher], true).await;
    home.run(&cid, None).await.unwrap();
}

/// R-presentation. A manifest that sets all three presentation keys starts by
/// CID, and nothing is registered with the Runtime as running: no window, no
/// projection. The control has none of the three and behaves the same.
#[tokio::test]
async fn a_manifest_with_presentation_keys_starts_and_registers_nothing() {
    let publisher = key(55);
    let home = Home::trusting(&[&publisher]).await;
    let mut json: serde_json::Value = serde_json::from_str(&manifest("presented")).unwrap();
    let keys = json.as_object_mut().unwrap();
    keys.insert("projections".into(), serde_json::json!(["cli", "web"]));
    keys.insert("window_policy".into(), serde_json::json!("multiple"));
    keys.insert("icon".into(), serde_json::json!("icons"));
    let presented = home.bundle("presented", &json.to_string(), &quiet_component());
    let keys = json.as_object_mut().unwrap();
    for key in ["projections", "window_policy", "icon"] {
        assert!(BUNDLE_MANIFEST_KEYS.contains(&key));
        keys.remove(key).unwrap();
    }
    let plain = home.bundle("plain", &json.to_string(), &quiet_component());
    for folder in [presented, plain] {
        let cid = home.stage(&folder, &publisher).await;
        assert_eq!(home.run(&cid, None).await.unwrap().0, "presented");
        assert!(home.runtime.list_capsules().await.is_empty());
    }
    assert_eq!(home.calls(), Vec::new());
}

/// R-agent to R-signed-inside: one row per key that a start by CID does not
/// take. Each bundle is valid and signed and is staged (staging stores bytes
/// and grants nothing); it differs from the control only by that one key,
/// present with the emptiest value its type allows. Each is refused by the
/// one code, naming exactly that key, and nothing runs.
#[tokio::test]
async fn each_key_outside_the_list_is_refused_by_name() {
    let publisher = key(48);
    let home = Home::trusting(&[&publisher]).await;
    let null = serde_json::Value::Null;
    let rows = [
        ("agent", null.clone()),
        ("capabilities", serde_json::json!([])),
        ("permissions", serde_json::json!({})),
        ("provides", null.clone()),
        ("providers", null.clone()),
        ("authority", null.clone()),
        ("interfaces", serde_json::json!([])),
        ("microvm", null.clone()),
        ("viewer", null.clone()),
        ("model_content", null.clone()),
        ("signature", null.clone()),
    ];
    for (key, value) in rows {
        assert!(!BUNDLE_MANIFEST_KEYS.contains(&key), "{key}");
        let name = format!("with-{key}");
        let folder = home.bundle(&name, &manifest_with(&name, key, value), &quiet_component());
        let cid = home.stage(&folder, &publisher).await;
        let refusal = home.run(&cid, None).await.unwrap_err();
        assert_eq!(
            refusal.to_string(),
            format!("bundle_manifest_field_refused: {key}")
        );

        let control = home.bundle(
            &format!("without-{key}"),
            &manifest(&name),
            &quiet_component(),
        );
        let control = home.stage(&control, &publisher).await;
        assert_eq!(home.run(&control, None).await.unwrap().0, name);
    }
    assert_eq!(home.calls(), Vec::new());
}

/// R-ceiling. The ceiling of a capsule started by CID is filled, as every
/// capsule's is, from the one bounds function, and for every manifest this
/// start admits that is the manifest's asks and nothing else. Without asks
/// the ceiling is empty: shown for the base manifest and for one that sets
/// every other key on the list. With asks it is exactly those asks, each
/// with its actions. So "no asks" and "an empty ceiling" are one thing
/// here, which is what the start seals by. The control is a manifest with a
/// capability: its ceiling is not empty, and this start refuses it, also
/// when asks stand beside it.
#[test]
fn the_ceiling_of_a_manifest_this_start_admits_is_its_asks() {
    use crate::bundle_admission::admit_bundle_manifest;
    use elastos_bundle_identity::checked_bundle_within as walk;
    let dir = tempfile::tempdir().unwrap();
    let bundle = |name: &str, manifest: &str| {
        let folder = dir.path().join(name);
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("capsule.json"), manifest).unwrap();
        fs::write(folder.join(ENTRYPOINT), quiet_component()).unwrap();
        walk(&folder, BUNDLE_WALK_BUDGET).unwrap()
    };
    let mut full: serde_json::Value = serde_json::from_str(&manifest("full")).unwrap();
    let keys = full.as_object_mut().unwrap();
    keys.insert("description".into(), serde_json::json!("every allowed key"));
    keys.insert("author".into(), serde_json::json!("a test"));
    keys.insert("projections".into(), serde_json::json!(["cli", "web"]));
    keys.insert("window_policy".into(), serde_json::json!("multiple"));
    keys.insert("icon".into(), serde_json::json!("icons"));
    keys.insert(
        "resources".into(),
        serde_json::json!({"memory_mb": 64, "cpu_shares": 2}),
    );
    bus_v2(keys);
    keys.insert("access".into(), paid_access());
    keys.insert(
        "part_makers".into(),
        serde_json::json!({"greeting": did(&key(1).verifying_key())}),
    );
    // A pinned requirement is no authority: it adds nothing to the ceiling.
    keys.insert(
        "requires".into(),
        serde_json::json!([{"name": "needed", "kind": "capsule", "cid": ASKS_NOTHING_CID}]),
    );
    let written: Vec<&str> = keys.keys().map(String::as_str).collect();
    for key in BUNDLE_MANIFEST_KEYS
        .into_iter()
        .filter(|key| *key != "asks")
    {
        assert!(written.contains(&key), "{key} is not set in this row");
    }
    for (name, json) in [("base", manifest("base")), ("full", full.to_string())] {
        let admitted = admit_bundle_manifest(&bundle(name, &json)).unwrap();
        assert!(admitted.manifest.asks.is_empty(), "{name}");
        assert_eq!(
            admitted.manifest.resource_authority_bounds(),
            Vec::<String>::new(),
            "{name}"
        );
    }

    full["asks"] = serde_json::json!([
        {"resource": "elastos://did/*", "actions": ["read"]},
        {"resource": "localhost://Users/self/Documents/*", "actions": ["read", "write"]}
    ]);
    for key in BUNDLE_MANIFEST_KEYS {
        assert!(full.get(key).is_some(), "{key} is not set in this row");
    }
    let admitted = admit_bundle_manifest(&bundle("asking", &full.to_string())).unwrap();
    assert!(!admitted.manifest.asks.is_empty());
    let ceiling = admitted.manifest.resource_authority_bounds();
    let shown: Vec<String> = ceiling.iter().map(ToString::to_string).collect();
    assert_eq!(
        shown,
        [
            "elastos://did/* [read]",
            "localhost://Users/self/Documents/* [read, write]"
        ]
    );

    let capable = manifest_with(
        "capable",
        "capabilities",
        serde_json::json!(["elastos://did/*"]),
    );
    let walked = bundle("capable", &capable);
    let typed: elastos_common::CapsuleManifest = serde_json::from_str(&capable).unwrap();
    assert_eq!(typed.resource_authority_bounds(), ["elastos://did/*"]);
    assert_eq!(
        admit_bundle_manifest(&walked).unwrap_err().to_string(),
        "bundle_manifest_field_refused: capabilities"
    );
    // The manifest type refuses asks beside a capability, so the walk
    // refuses such a bundle before the key list is asked.
    full["capabilities"] = serde_json::json!(["elastos://did/*"]);
    let folder = dir.path().join("both");
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("capsule.json"), full.to_string()).unwrap();
    fs::write(folder.join(ENTRYPOINT), quiet_component()).unwrap();
    let refusal = walk(&folder, BUNDLE_WALK_BUDGET).unwrap_err();
    assert!(refusal.to_string().contains("asks_conflict"), "{refusal}");
    // `access` on the base manifest, a Bus v1 component, is refused by the
    // manifest type in the walk.
    let v1 = manifest_with("paid-v1", "access", paid_access());
    let folder = dir.path().join("paid-v1");
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("capsule.json"), v1).unwrap();
    fs::write(folder.join(ENTRYPOINT), quiet_component()).unwrap();
    let refusal = walk(&folder, BUNDLE_WALK_BUDGET).unwrap_err();
    let refusal = refusal.to_string();
    assert!(
        refusal.contains("access_policy_not_allowed_for_role"),
        "{refusal}"
    );
    // A null policy must not turn an explicitly paid bundle into a free one.
    full["access"] = serde_json::Value::Null;
    full.as_object_mut().unwrap().remove("capabilities");
    let free = bundle("paid-v2", &full.to_string());
    assert_eq!(
        admit_bundle_manifest(&free).unwrap_err().to_string(),
        "bundle_manifest_field_refused: access"
    );
    // `access` on a Bus v2 component is a valid manifest, so the walk takes
    // it and this start admits it as a program. Ownership is checked later,
    // before compile.
    full["access"] = paid_access();
    full.as_object_mut().unwrap().remove("capabilities");
    let paid = bundle("paid-v2", &full.to_string());
    let admitted = admit_bundle_manifest(&paid).unwrap();
    assert_eq!(admitted.kind, crate::bundle_admission::BundleKind::Program);
    assert!(admitted.manifest.access.is_some());
}

/// Makes a manifest's keys a Bus v2 component's, the one kind the manifest
/// type allows `access` on, so the row that sets every key on the list
/// runs on that kind.
fn bus_v2(keys: &mut serde_json::Map<String, serde_json::Value>) {
    keys.insert("bus_contract".into(), serde_json::Value::Null);
    keys.insert("wit_world_sha256".into(), serde_json::Value::Null);
    let named = elastos_common::app_interfaces();
    keys.insert("wit_interfaces".into(), serde_json::json!(named));
}

#[cfg(unix)]
mod owned_copy;
#[cfg(unix)]
mod paid_app;
#[cfg(unix)]
mod witnessed_app;

/// A valid `access` policy.
fn paid_access() -> serde_json::Value {
    let contract = format!("0x{}", "ab".repeat(20));
    serde_json::json!({"chain": "base-mainnet", "contract": contract, "item_id": "7"})
}

pub(crate) struct PaidGate(pub bool);

#[async_trait::async_trait]
impl crate::access_gate::AccessGate for PaidGate {
    async fn check_access(
        &self,
        q: &crate::access_gate::AccessQuery,
    ) -> Result<crate::access_gate::AccessGrant, crate::access_gate::AccessDenial> {
        assert_eq!(q.principal_id, PERSON);
        assert_eq!(serde_json::to_value(&q.policy).unwrap(), paid_access());
        if !self.0 {
            return Err(crate::access_gate::AccessDenial::OwnershipDenied);
        }
        Ok(crate::access_gate::AccessGrant {
            holder_did: "did:example:holder".into(),
            block: 91,
            checked_at: std::time::UNIX_EPOCH.elapsed().unwrap().as_secs(),
            copy: None,
        })
    }
}

#[tokio::test]
async fn paid_launch_checks_the_holder_before_compilation() {
    let publisher = key(137);
    let home = Home::trusting(&[&publisher]).await;
    let data = home.data();
    empty_installed_inventory(&data);
    let rt = &home.runtime;
    let person = || Some(crate::resource_bridge::BridgePrincipal::for_test(PERSON));
    let app = paid_v2_json("paid");
    let cid = home
        .staged("paid", &app, &v2_present_text_component(), &publisher)
        .await;
    // The import parser accepts this module, but Wasmtime cannot compile it.
    let invalid = wat::parse_str(BROKEN_PROGRAM).unwrap();
    let broken = home.staged("broken", &app, &invalid, &publisher).await;
    let start = |cid| rt.start_resident_by_bundle(&data, cid, person());
    assert_eq!(
        start(&cid).await.unwrap_err(),
        BundleRefusal::AccessUnavailable(
            crate::access_gate::AccessDenial::NotConfigured.to_string()
        )
    );
    rt.set_access_gate(Arc::new(PaidGate(false))).await;
    let denied = BundleRefusal::AccessDenied("this person does not hold the paid item".into());
    assert_eq!(
        home.run(&cid, Some(PERSON)).await.unwrap_err(),
        BundleRefusal::StartFailed(crate::runtime::BOUNDED_V2_REFUSAL.into())
    );
    for id in [&cid, &broken] {
        assert_eq!(start(id).await.unwrap_err(), denied);
    }
    assert!(rt.list_capsules().await.is_empty());
    assert!(home.calls().is_empty());

    rt.set_access_gate(Arc::new(PaidGate(true))).await;
    let failure = start(&broken).await.unwrap_err().to_string();
    assert!(failure.contains("Failed to compile component capsule"));
    #[cfg(unix)]
    elastos_identity::load_or_create_did(&data).unwrap();
    let (handle, _) = start(&cid).await.unwrap();
    let id = handle.id.as_str();
    wait_capsule_running(rt, id).await;
    let guests = rt.component_guests().unwrap();
    let mut frame = None;
    for _ in 0..12 {
        frame = guests.read_v2_frame(Some(PERSON), id).await;
        if frame.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let tables = rt.bridge_tables_for_test(id);
    assert!(tables.launch.is_some());
    #[cfg(unix)]
    crate::resource_bridge::tests::check_paid_proof(tables, &data, id, PERSON, async {
        rt.set_access_gate(Arc::new(PaidGate(false))).await;
    })
    .await;
    let stopped = rt.stop_capsule_by_id(id).await.unwrap().unwrap();
    assert_eq!(stopped.status, crate::runtime::CAPSULE_STOPPED);
    use elastos_compute::providers::bus2_ui::Block;
    assert_eq!(frame.unwrap().nodes, vec![Block::text("v2-resident!")]);
    assert!(rt.bridge_tables_for_test(id).launch.is_none());
}

/// The list holds every key the base manifest uses, and the two lists
/// together are every key of the Runtime's manifest type: a key added to
/// that type appears in neither and fails this test until it is placed.
#[test]
fn the_list_and_the_refused_keys_cover_the_manifest_type() {
    let refused = [
        "agent",
        "capabilities",
        "permissions",
        "providers",
        "microvm",
        "viewer",
        "model_content",
        "signature",
    ];
    let source = include_str!("../../elastos-common/src/manifest.rs").replace("\r\n", "\n");
    let start = source.find("pub struct CapsuleManifest {").unwrap();
    let body = &source[start..start + source[start..].find("\n}\n").unwrap()];
    let mut fields = Vec::new();
    let mut renamed: Option<String> = None;
    for line in body.lines().map(str::trim) {
        if let Some(rest) = line.strip_prefix("#[serde(rename = \"") {
            renamed = Some(rest.split('"').next().unwrap().to_string());
        } else if line.starts_with("pub struct ") {
            continue;
        } else if let Some(rest) = line.strip_prefix("pub ") {
            let field = rest.split(':').next().unwrap().to_string();
            fields.push(renamed.take().unwrap_or(field));
        }
    }
    fields.sort();
    let mut placed: Vec<String> = BUNDLE_MANIFEST_KEYS
        .iter()
        .chain(PROVIDER_BUNDLE_MANIFEST_KEYS.iter())
        .chain(refused.iter())
        .map(ToString::to_string)
        .collect();
    placed.sort();
    assert_eq!(fields, placed);
}

/// R-unknown-field, as the code has it: a key the manifest type does not know
/// never reaches the list, because the walk parses the manifest with that
/// type first and refuses it under its own code, naming the key. Staging
/// refuses such a bundle, so the slot is written here by hand.
#[tokio::test]
async fn a_key_the_manifest_type_does_not_know_is_refused_by_the_walk() {
    let publisher = key(49);
    let home = Home::trusting(&[&publisher]).await;
    let folder = home.bundle("known", &manifest("known"), &quiet_component());
    let cid = home.stage(&folder, &publisher).await;

    let unknown = manifest_with("known", "lab_cid", serde_json::json!("x"));
    home.overwrite(&cid, "capsule.json", unknown.as_bytes());
    let refusal = home.run(&cid, None).await.unwrap_err();
    assert_eq!(refusal.code(), "bundle_walk_manifest_unparsed");
    assert!(
        refusal.to_string().contains("unknown field `lab_cid`"),
        "{refusal}"
    );
}

/// R-resources. `resources` is on the list and has no effect on this path:
/// the component provider's limits are its own. Shown by a component whose
/// memory starts at 2 MiB under a manifest that says 1 MiB: it starts.
#[tokio::test]
async fn resources_are_taken_and_are_not_a_limit_on_this_path() {
    let publisher = key(50);
    let home = Home::trusting(&[&publisher]).await;
    let component = wat::parse_str(QUIET_WAT.replace("\"memory\") 1)", "\"memory\") 32)")).unwrap();
    assert_ne!(component, wat::parse_str(QUIET_WAT).unwrap());
    let resources = serde_json::json!({"memory_mb": 1, "cpu_shares": 1});
    let folder = home.bundle(
        "resources",
        &manifest_with("resources", "resources", resources),
        &component,
    );
    let cid = home.stage(&folder, &publisher).await;
    assert_eq!(home.run(&cid, None).await.unwrap().0, "resources");
}

/// The quiet component's text, for the row that changes its memory.
const QUIET_WAT: &str = r#"(component
  (import "elastos:bus/types@1.0.0" (instance $types
    (type $error (variant
      (case "denied" string) (case "not-found" string) (case "invalid" string)
      (case "unavailable" string) (case "timeout" string) (case "internal" string)))
    (export "bus-error" (type (eq $error)))))
  (alias export $types "bus-error" (type $bus-error))
  (core module $m
    (memory (export "memory") 1)
    (func (export "run") (result i32) (i32.const 0)))
  (core instance $i (instantiate $m))
  (func $run (result (result (error $bus-error)))
    (canon lift (core func $i "run") (memory $i "memory")))
  (instance $lifecycle (export "run" (func $run)))
  (export "elastos:bus/lifecycle@1.0.0" (instance $lifecycle)))"#;

/// R-not-component, and the two neighbours that end under the same code or
/// the manifest's: another role; a component that imports outside the
/// contract; an entrypoint that is not one of the bundle's files.
#[tokio::test]
async fn what_is_not_an_app_component_of_the_contract_is_refused() {
    let publisher = key(51);
    let home = Home::trusting(&[&publisher]).await;

    let viewer = manifest_with("a-viewer", "role", serde_json::json!("viewer"));
    let folder = home.bundle("viewer", &viewer, &quiet_component());
    let cid = home.stage(&folder, &publisher).await;
    assert_eq!(code(home.run(&cid, None).await), "bundle_not_a_component");

    let folder = home.bundle(
        "imports",
        &manifest("imports"),
        &component_with_extra_import(),
    );
    let cid = home.stage(&folder, &publisher).await;
    let refusal = home.run(&cid, None).await.unwrap_err();
    assert_eq!(refusal.code(), "bundle_not_a_component");
    assert!(refusal.to_string().contains("wasi:filesystem"), "{refusal}");

    let elsewhere = manifest_with("elsewhere", "entrypoint", serde_json::json!("other.wasm"));
    let folder = home.bundle("elsewhere", &elsewhere, &quiet_component());
    let cid = home.stage(&folder, &publisher).await;
    assert_eq!(
        home.run(&cid, None).await.unwrap_err().to_string(),
        "bundle_manifest_invalid: entrypoint \"other.wasm\" is not a file of the bundle"
    );
    assert_eq!(home.calls(), Vec::new());
}

#[tokio::test]
async fn modular_record_in_an_older_slot_is_checked_again() {
    let publisher = key(52);
    let home = Home::trusting(&[&publisher]).await;
    let mut bytes = quiet_component();
    bytes.extend_from_slice(b"\0\x13\x11elastos.module.v1!");
    let cid = home.plant_slot("old", &manifest("old"), &bytes, &publisher);
    let root = manifest_pinning("root", &[("old", &cid)]);
    let folder = home.bundle("root", &root, &quiet_component());
    let result = admit_staged(&home, &folder, &publisher).await;
    assert_eq!(refusal_code(&result), Err("bundle_record_unparsed"));
    assert_eq!(code(home.run(&cid, None).await), "bundle_record_unparsed");
}

#[cfg(unix)]
fn signed_record_folder<'a>(
    home: &Home,
    key: &SigningKey,
    record: impl Into<Option<&'a String>>,
) -> PathBuf {
    use elastos_runtime::signature::{hash_content, sign_capsule};
    use wasm_encoder::Encode;
    let mut bytes = quiet_component();
    if let Some(record) = record.into() {
        bytes.push(0);
        wasm_encoder::CustomSection {
            name: elastos_module_record::SCHEMA.into(),
            data: record.as_bytes().into(),
        }
        .encode(&mut bytes);
    }
    let mut app = serde_json::from_str(&manifest("recorded")).unwrap();
    sign_capsule(key, &mut app, &hash_content(&bytes)).unwrap();
    home.bundle("recorded", &serde_json::to_string(&app).unwrap(), &bytes)
}

#[cfg(unix)]
#[tokio::test]
async fn installed_folder_rechecks_walked_module_records_before_load() {
    let publisher = key(54);
    let home = Home::trusting(&[&publisher]).await;
    let good = module_record(
        "recorded",
        &did(&publisher.verifying_key()),
        &sha256_hex(&quiet_component()),
        &publisher,
    );
    let mut bad: serde_json::Value = serde_json::from_str(&good).unwrap();
    bad["signature"] = "00".repeat(64).into();
    let bad = bad.to_string();
    let oversize = "x".repeat(elastos_module_record::MAX_RECORD_BYTES + 1);
    let twice = crate::bundle_admission::RECORD_TWICE;
    for (embedded, sidecar, cause) in [
        (Some(&bad), &good, "bad signature in elastos.module.v1"),
        (Some(&good), &bad, twice),
        (Some(&good), &good, twice),
        (
            Some(&oversize),
            &good,
            "oversize record in elastos.module.v1",
        ),
        (Some(&good), &oversize, twice),
        (None, &bad, "bad signature in record.json"),
        (None, &oversize, "oversize record in record.json"),
    ] {
        let folder = signed_record_folder(&home, &publisher, embedded);
        let file = folder.join("record.json");
        fs::write(&file, sidecar).unwrap();
        crate::setup::write_install_cid(home.dir.path(), &folder, &folder).unwrap();
        let expected = format!("bundle_record_unparsed: {cause}");
        let request = serde_json::from_value(serde_json::json!({"path": folder})).unwrap();
        let detached = crate::api::routes::launch_capsule(
            axum::Extension(home.runtime.clone()),
            axum::Extension(Arc::new(AuditLog::new())),
            axum::Extension(Some(home.dir.path().to_owned())),
            None,
            axum::Json(request),
        )
        .await;
        let error = elastos_common::ElastosError::InvalidManifest(expected.clone());
        assert_eq!(
            detached.err(),
            Some((StatusCode::BAD_REQUEST, error.to_string()))
        );
        let bounded = home
            .runtime
            .run_local_with_signer_observed(
                &folder,
                vec![],
                |_| {},
                // The folder is right after this, but the walk was before it.
                |_| match embedded {
                    Some(_) => fs::remove_file(&file).unwrap(),
                    None => fs::write(&file, &good).unwrap(),
                },
            )
            .await;
        assert!(
            matches!(&bounded, Err(elastos_common::ElastosError::InvalidManifest(e)) if e == &expected),
            "{bounded:?}"
        );
        assert!(home.runtime.list_capsules().await.is_empty());
    }
    // A key-signed component can also arrive with only its entrypoint
    // (no folder walk on a development Home). Its embedded record still counts.
    home.admit(&[&publisher], true).await;
    let folder = signed_record_folder(&home, &publisher, &bad);
    let err = home.runtime.run_local(&folder, vec![]).await.unwrap_err();
    assert!(
        matches!(err, elastos_common::ElastosError::InvalidManifest(ref e)
        if e == "bundle_record_unparsed: bad signature in elastos.module.v1"),
        "{err}"
    );
    assert!(home.runtime.list_capsules().await.is_empty());
    home.trust(&[&publisher]).await;
    let folder = signed_record_folder(&home, &publisher, &good);
    fs::remove_file(folder.join("record.json")).unwrap();
    crate::setup::write_install_cid(home.dir.path(), &folder, &folder).unwrap();
    home.runtime.run_local(&folder, vec![]).await.unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn folder_slot_rechecks_module_creator_against_the_slot_signer() {
    let (publisher, other) = (key(55), key(56));
    let home = Home::trusting(&[&publisher, &other]).await;
    let record = module_record(
        "recorded",
        &did(&publisher.verifying_key()),
        &sha256_hex(&quiet_component()),
        &publisher,
    );
    let folder = signed_record_folder(&home, &publisher, &record);
    let cid = bundle_cid(&folder).unwrap();
    plant_slot(home.dir.path(), &folder, &cid, &other);
    let err = home.runtime.run_local(&folder, vec![]).await.unwrap_err();
    assert!(
        matches!(err, elastos_common::ElastosError::InvalidManifest(ref e) if e == "bundle_record_creator_mismatch: creator_did is not the bundle signer"),
        "{err}"
    );
    assert!(home.runtime.list_capsules().await.is_empty());
    plant_signature(home.dir.path(), &cid, &publisher);
    home.runtime.run_local(&folder, vec![]).await.unwrap();
}

/// An offered app is opened once in a worker, and only after the whole of it
/// was admitted. A record that its publisher did not sign is found before.
#[cfg(unix)]
#[tokio::test]
async fn an_offered_app_is_admitted_before_it_is_opened() {
    use elastos_compute::providers::ComponentProvider;
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
    let (publisher, other) = (key(53), key(54));
    let home = Home::trusting(&[&publisher]).await;
    let asked = Arc::new(AtomicUsize::new(0));
    let count = asked.clone();
    let provider = ComponentProvider::in_workers(Arc::new(move |_, _| {
        count.fetch_add(1, SeqCst);
        Box::pin(async { Err("not started here".into()) })
    }));
    let storage = elastos_storage::providers::LocalFSProvider::new(home.dir.path().join("offers"));
    let runtime = Runtime::with_providers_and_component(
        Arc::new(storage.await.unwrap()),
        Vec::new(),
        Some(Arc::new(provider)),
    );
    let trusted = [hex::encode(publisher.verifying_key().to_bytes())];
    runtime
        .configure_capsule_admission(home.dir.path(), &trusted, false)
        .await
        .unwrap();
    for (signer, code, opened) in [
        (&other, "bundle_record_unparsed", 0),
        // Home has no worker here, and that is no fault of the app.
        (&publisher, "bundle_not_tried", 1),
    ] {
        let mut bytes = v2_resident_bytes();
        let creator = did(&publisher.verifying_key());
        let record = module_record("offer", &creator, &sha256_hex(&bytes), signer);
        bytes.push(0); // custom section id
        wasm_encoder::Encode::encode(
            &wasm_encoder::CustomSection {
                name: "elastos.module.v1".into(),
                data: record.as_bytes().into(),
            },
            &mut bytes,
        );
        let folder = home.bundle(code, &v2_manifest("offer", serde_json::json!([])), &bytes);
        let (bundle, report) = crate::stage_cmd::staged_walk(&folder).unwrap();
        let cid = bundle.cid().to_string();
        let signature = home.dir.path().join(format!("{cid}.offer.sig.json"));
        fs::write(&signature, signed(&cid, &publisher)).unwrap();
        let refusal = runtime
            .admit_app_offer(&home.data(), &signature, &bundle, &report, false)
            .await
            .unwrap_err();
        assert_eq!(refusal.code(), code, "{refusal}");
        assert_eq!(asked.load(SeqCst), opened);
        assert!(!home.slot_file(&cid, "capsule.json").exists());
    }
}

/// P2-12 slice P12-a on the product path: a by-CID start of a component with
/// one `elastos.module.v1` record runs as before; with two it is refused at
/// admission, before anything loads.
#[tokio::test]
async fn a_bundle_with_two_module_records_is_refused_before_it_loads() {
    use wasm_encoder::Encode;
    let publisher = key(53);
    let with_records = |count: usize| {
        let mut bytes = quiet_component();
        let record = module_record(
            "one-record",
            &did(&publisher.verifying_key()),
            &sha256_hex(&bytes),
            &publisher,
        );
        for _ in 0..count {
            bytes.push(0); // custom section id
            wasm_encoder::CustomSection {
                name: "elastos.module.v1".into(),
                data: record.as_bytes().into(),
            }
            .encode(&mut bytes);
        }
        bytes
    };
    let home = Home::trusting(&[&publisher]).await;
    let two = &with_records(2);
    let folder = home.bundle("duplicate", &manifest("two-records"), two);
    let result = admit_staged(&home, &folder, &publisher).await;
    assert_eq!(refusal_code(&result), Err("bundle_record_unparsed"));
    let cid = home.plant_slot("two-records", &manifest("two-records"), two, &publisher);
    let refusal = home.run(&cid, None).await.unwrap_err();
    assert_eq!(refusal.code(), "bundle_record_unparsed");
    assert!(
        refusal.to_string().contains("elastos.module.v1"),
        "{refusal}"
    );
    assert_eq!(home.calls(), Vec::new());

    let folder = home.bundle("one-record", &manifest("one-record"), &with_records(1));
    let cid = home.stage(&folder, &publisher).await;
    assert_eq!(home.run(&cid, None).await.unwrap().0, "one-record");
}

fn plant_stale_record(home: &Home, publisher: &SigningKey) -> String {
    let record = signed_record(&wat::parse_str(QUIET_WAT).unwrap(), "member", publisher);
    // Change the memory size while keeping the program runnable.
    let changed = wat::parse_str(QUIET_WAT.replace("\"memory\") 1)", "\"memory\") 2)")).unwrap();
    let bytes = crate::bundle_admission::tests::embed_record(changed, &record);
    home.plant_slot("member", &manifest("member"), &bytes, publisher)
}

#[tokio::test]
async fn start_rechecks_the_module_record_of_an_older_slot() {
    let publisher = key(53);
    let home = Home::trusting(&[&publisher]).await;
    let member = plant_stale_record(&home, &publisher);
    assert_eq!(
        home.run(&member, None).await,
        Err(BundleRefusal::RecordHashMismatch)
    );
    let root = manifest_pinning("root", &[("member", &member)]);
    let cid = home.plant_slot("root", &root, &quiet_component(), &publisher);
    assert_eq!(
        home.run(&cid, None).await,
        Err(under("member", BundleRefusal::RecordHashMismatch))
    );
    assert!(home.runtime.list_capsules().await.is_empty());
    assert!(home.calls().is_empty());
}

#[tokio::test]
async fn resident_start_rechecks_the_external_record_of_an_older_slot() {
    let publisher = key(53);
    let home = Home::trusting(&[&publisher]).await;
    empty_installed_inventory(&home.data());
    let bytes = wat::parse_str(include_str!(
        "../../../tests/fixtures/components/v2-resident.wat"
    ))
    .unwrap();
    let folder = home.bundle(
        "resident",
        &v2_manifest("resident", serde_json::json!([])),
        &bytes,
    );
    let record = signed_record(&bytes, "resident", &key(54));
    fs::write(folder.join("record.json"), record).unwrap();
    let cid = bundle_cid(&folder).unwrap();
    let parsed = cid.parse().unwrap();
    let slot = bundle_slot(&home.data(), &parsed);
    fs::create_dir_all(slot.parent().unwrap()).unwrap();
    fs::rename(folder, slot).unwrap();
    fs::write(
        bundle_signature_path(&home.data(), &parsed),
        signed(&cid, &publisher),
    )
    .unwrap();
    let person = crate::resource_bridge::BridgePrincipal::for_test(PERSON);
    let result = home
        .runtime
        .start_resident_by_bundle(&home.data(), &cid, Some(person))
        .await;
    if let Ok((handle, _)) = &result {
        home.runtime
            .stop_capsule_by_id(handle.id.as_str())
            .await
            .unwrap();
    }
    assert_eq!(result.unwrap_err(), BundleRefusal::RecordCreatorMismatch);
    assert!(home.runtime.list_capsules().await.is_empty());
}

#[tokio::test]
async fn staging_rechecks_an_older_pinned_module_record_before_writes() {
    let publisher = key(53);
    let home = Home::trusting(&[&publisher]).await;
    let member = plant_stale_record(&home, &publisher);
    let root = manifest_pinning("root", &[("member", &member)]);
    let folder = home.bundle("root", &root, &quiet_component());
    let signature = home.dir.path().join("root.sig.json");
    fs::write(
        &signature,
        signed(&bundle_cid(&folder).unwrap(), &publisher),
    )
    .unwrap();
    let before = tree_bytes(&home.data());
    let result = stage_bundle(&home.runtime, &home.data(), &folder, &signature).await;
    assert_eq!(
        result.unwrap_err(),
        under("member", BundleRefusal::RecordHashMismatch)
    );
    assert_eq!(tree_bytes(&home.data()), before);
}

/// R-old-cid, the store's half: a CID the store has no slot for is
/// `bundle_missing`, and text that is not a bundle's CID is refused for its
/// form before the store is looked at. Neither fetches: see the next test.
#[tokio::test]
async fn a_missing_slot_and_a_bad_cid_are_refused() {
    let home = Home::trusting(&[&key(52)]).await;
    let absent = "bafybeibc5wcwbtdmjt7qbwbi2rfqvfcfzumivqsoct2ekdqeec2yodqy7q";
    assert_eq!(
        home.run(absent, None).await.unwrap_err(),
        BundleRefusal::Missing(absent.to_string())
    );
    for text in ["", "not-a-cid", &absent.to_uppercase(), "../../etc"] {
        assert_eq!(
            code(home.run(text, None).await),
            "bundle_cid_form_invalid",
            "{text}"
        );
    }
    assert!(
        !home.data().join("capsules").exists(),
        "nothing was made in the store"
    );

    // A store that cannot be looked into is not "no such bundle": here the
    // store's folder is a file.
    fs::create_dir_all(home.data().join("capsules")).unwrap();
    fs::write(home.data().join("capsules").join("by-cid"), b"not a folder").unwrap();
    assert_eq!(code(home.run(absent, None).await), "bundle_store_io");
}

/// The slot is a symbolic link to a folder that holds the same bundle. The
/// walk does not follow it: the start is refused by the walk, whatever the
/// link points at.
#[cfg(unix)]
#[tokio::test]
async fn a_slot_that_is_a_symbolic_link_is_not_followed() {
    let publisher = key(53);
    let home = Home::trusting(&[&publisher]).await;
    let folder = home.bundle("linked", &manifest("linked"), &quiet_component());
    let cid = home.stage(&folder, &publisher).await;
    home.run(&cid, None).await.unwrap();

    let slot = bundle_slot(&home.data(), &cid.parse().unwrap());
    let moved = home.dir.path().join("moved-slot");
    fs::rename(&slot, &moved).unwrap();
    std::os::unix::fs::symlink(&moved, &slot).unwrap();
    let refusal = home.run(&cid, None).await.unwrap_err();
    assert_eq!(refusal.code(), "bundle_walk_unreadable", "{refusal}");
}

/// A Runtime with no component provider admits the bundle and then cannot
/// start it: the one code for what comes after admission.
#[tokio::test]
async fn a_runtime_without_a_component_provider_cannot_start_a_bundle() {
    let publisher = key(54);
    let home = Home::trusting(&[&publisher]).await;
    let folder = home.bundle("no-provider", &manifest("no-provider"), &quiet_component());
    let cid = home.stage(&folder, &publisher).await;

    let (bare, _dir) = crate::runtime::tests::test_runtime().await;
    bare.configure_capsule_admission(
        home.dir.path(),
        &[hex::encode(publisher.verifying_key().to_bytes())],
        false,
    )
    .await
    .unwrap();
    let refusal = bare
        .run_by_bundle(&home.data(), &cid, Vec::new(), None)
        .await
        .map(|(handle, _)| handle.manifest.name)
        .unwrap_err();
    assert_eq!(
        refusal.to_string(),
        "bundle_start_failed: No component compute provider is configured"
    );
}

/// The bridge looks a ceiling up by the calling capsule's own id, and an id
/// it holds no entry for gets the empty ceiling, never another capsule's. A
/// text pin of the one lookup in the Home's bridge handler; that an empty
/// ceiling lets no word through is the bridge's own test
/// (`a_manifest_with_asks_is_held_to_their_resources_and_their_actions`).
#[test]
fn a_capsule_the_bridge_holds_no_ceiling_for_gets_the_empty_one() {
    let source = concat!(
        include_str!("runtime.rs"),
        include_str!("runtime_retention.rs"),
        include_str!("runtime_activation_end.rs"),
    )
    .replace("\r\n", "\n");
    // The lookup lives in the one function both hostcalls use. The v1
    // wrapper only runs that function's future on the caller thread.
    let start = source
        .find("let manifest_capabilities = tables")
        .expect("ceiling lookup");
    let handler = &source[start..];
    let handler = &handler[..handler.find("\n    }\n").expect("end of bridge context")];
    let lookup = "let manifest_capabilities = tables\n            \
                  .manifest_capabilities\n            \
                  .read()\n            \
                  .ok()\n            \
                  .and_then(|guard| guard.get(capsule_id).cloned())\n            \
                  .unwrap_or_default();";
    assert_eq!(source.matches(lookup).count(), 1);
    assert_eq!(handler.matches(lookup).count(), 1);
    assert_eq!(handler.matches(".manifest_capabilities").count(), 1);
    assert_eq!(handler.matches("manifest_capabilities,\n").count(), 1);
    let held = "let launch = tables\n            \
                .launch_contents\n            \
                .read()\n            \
                .unwrap_or_else(|it| it.into_inner())\n            \
                .get(capsule_id)\n            \
                .cloned();";
    assert_eq!(handler.matches(held).count(), 1);
    assert_eq!(handler.matches(".launch_contents").count(), 1);
    assert_eq!(handler.matches("launch,\n").count(), 1);
    assert_eq!(
        source.matches("let tables = ComponentBridgeTables").count(),
        1
    );
    assert_eq!(source.matches("Self::component_bridge_context(").count(), 1);
    let sync = &source[source.find("component.set_bus_hostcall(Arc::new(").unwrap()..];
    let sync = &sync[..sync.find("\n            }));\n").unwrap()];
    assert!(
        sync.contains("bridge_for_v1("),
        "v1 runs the same bridge future"
    );
}

/// A-asks. A capsule whose manifest has asks is started unsealed, under
/// those asks. The calling component, run for its person, reaches the Home's
/// bridge handler with its one call; at that moment its ceiling is its asks,
/// each with its actions; afterwards no ceiling is left. The control is the
/// same component with no asks: it is sealed, and the handler sees nothing.
#[tokio::test]
async fn a_capsule_with_asks_is_started_unsealed_under_its_asks() {
    let publisher = key(69);
    let home = Home::trusting(&[&publisher]).await;
    let asks = serde_json::json!([
        {"resource": "elastos://test/bus/probe", "actions": ["read"]},
        {"resource": "localhost://Users/self/Documents/*", "actions": ["read", "write"]}
    ]);
    let asking = manifest_with("asking", "asks", asks);
    let asking = home
        .staged("asking", &asking, &calling_component(), &publisher)
        .await;
    let silent = home
        .staged(
            "silent",
            &manifest("silent"),
            &calling_component(),
            &publisher,
        )
        .await;

    let refusal = home.run(&asking, Some(PERSON)).await.unwrap_err();
    assert_eq!(refusal.code(), "bundle_start_failed");
    assert!(
        refusal
            .to_string()
            .contains("the test's bridge handler was reached"),
        "{refusal}"
    );
    let calls = home.calls();
    assert_eq!(calls.len(), 1, "{calls:?}");
    let (capsule_id, person, ceiling) = &calls[0];
    assert_eq!(person.as_deref(), Some(PERSON));
    assert_eq!(
        ceiling.clone().expect("a ceiling while it runs"),
        [
            "elastos://test/bus/probe [read]",
            "localhost://Users/self/Documents/* [read, write]"
        ]
    );
    assert_eq!(home.runtime.ceiling_of(capsule_id), None, "none left after");

    let refusal = home.run(&silent, Some(PERSON)).await.unwrap_err();
    assert!(refusal
        .to_string()
        .ends_with(&format!("BusError::Denied({SEALED_BRIDGE:?})")));
    assert_eq!(
        home.calls().len(),
        1,
        "the sealed capsule reached no handler"
    );
}

/// A-pinned. A pinned bundle that has asks passes its checks and gets
/// nothing by them: it is not started, and its asks do not reach the capsule
/// that pins it. That capsule has no asks of its own, so it is sealed and
/// the handler sees nothing.
#[tokio::test]
async fn a_pinned_bundles_asks_do_not_reach_the_capsule_that_starts() {
    let publisher = key(70);
    let home = Home::trusting(&[&publisher]).await;
    let asks = serde_json::json!([{"resource": "elastos://test/bus/probe", "actions": ["read"]}]);
    let member = manifest_with("asking-member", "asks", asks);
    let member = home
        .staged("asking-member", &member, &calling_component(), &publisher)
        .await;
    let root = manifest_pinning("plain-root", &[("asking-member", &member)]);
    let root = home
        .staged("plain-root", &root, &calling_component(), &publisher)
        .await;

    let refusal = home.run(&root, Some(PERSON)).await.unwrap_err();
    assert!(
        refusal
            .to_string()
            .ends_with(&format!("BusError::Denied({SEALED_BRIDGE:?})")),
        "{refusal}"
    );
    assert_eq!(home.calls(), Vec::new());
}

/// The body of `signature`, read only after the first `anchor`.
/// The body runs up to the `}` that shares the signature line's indent.
fn fn_body<'a>(source: &'a str, anchor: &str, signature: &str) -> &'a str {
    let anchored = &source[source
        .find(anchor)
        .unwrap_or_else(|| panic!("missing {anchor}"))..];
    let signed = &anchored[anchored
        .find(signature)
        .unwrap_or_else(|| panic!("missing {signature} after {anchor}"))..];
    let at = source.len() - signed.len();
    let line_start = source[..at].rfind('\n').map(|index| index + 1).unwrap_or(0);
    let indent = source[line_start..at]
        .chars()
        .take_while(|character| *character == ' ')
        .count();
    let close = format!("\n{}}}\n", " ".repeat(indent));
    let end = signed
        .find(&close)
        .unwrap_or_else(|| panic!("no close for {signature}"));
    &signed[..end]
}

/// A line that writes a `VerifiedBundle` value. The struct definition, the
/// impl header, and a signature that returns the type (`-> VerifiedBundle {`)
/// are not constructors. A comment is not one. `Self {` counts only where
/// the caller asks, because that form is ordinary on other types.
fn verified_bundle_literal(line: &str, count_self: bool) -> bool {
    let trimmed = line.trim_start();
    if trimmed.starts_with("//") {
        return false;
    }
    let needle = "VerifiedBundle {";
    let mut rest = trimmed;
    let mut wrote_type = false;
    while let Some(index) = rest.find(needle) {
        let before = rest[..index].trim_end();
        if !before.ends_with("struct") && !before.ends_with("impl") && !before.ends_with("->") {
            wrote_type = true;
            break;
        }
        rest = &rest[index + needle.len()..];
    }
    wrote_type || (count_self && trimmed.contains("Self {"))
}

/// Every Rust file under `dir`.
fn rust_files(dir: &Path, found: &mut Vec<PathBuf>) {
    for item in fs::read_dir(dir).expect("list") {
        let path = item.expect("entry").path();
        if path.is_dir() {
            rust_files(&path, found);
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            found.push(path);
        }
    }
}

/// The start by CID reads each bundle's slot through the one bounded walk
/// and nothing else, and holds every bundle to one order of checks. A text
/// pin of `run_by_bundle_observed` and of `admit_closure_member`, the one
/// function through which the bundle asked for and each pinned bundle pass.
/// (The walk's name is split below so that the pin on the server's walks,
/// in `stage_cmd`, does not count this file.)
#[test]
fn the_start_by_cid_reads_each_slot_once_and_fetches_nothing() {
    let source = concat!(
        include_str!("runtime.rs"),
        include_str!("runtime_retention.rs"),
        include_str!("runtime_activation_end.rs"),
    )
    .replace("\r\n", "\n");
    let body_of = |signature: &str| {
        let body = &source[source.find(signature).unwrap()..];
        &body[..body.find("\n    }\n").unwrap()]
    };
    let start = body_of("pub(crate) async fn start_by_bundle(");
    let closure = body_of("async fn admit_bundle_closure(");
    let resident = body_of("pub(crate) async fn start_resident_by_bundle_observed(");
    let trust_now = body_of("async fn trust_now(");
    let member = body_of("fn admit_closure_member(");
    // The first `pub(crate) fn check(` in the file is not the maker. The
    // impl that owns the type is the anchor, and the close matches that
    // function's own indent.
    assert_eq!(source.matches("impl VerifiedBundle {").count(), 1);
    let maker = fn_body(&source, "impl VerifiedBundle {", "async fn check(");
    let walk = ["checked_bundle", "_within_reported("].concat();
    assert_eq!(start.matches(&walk).count(), 0);
    assert_eq!(closure.matches(&walk).count(), 0);
    assert_eq!(resident.matches(&walk).count(), 0);
    assert_eq!(member.matches(&walk).count(), 0);
    // The member selects the release child or the slot walk, then
    // the moment after it, then the one maker. The CID, the signature, the
    // manifest and the imports are that maker, in that order.
    let walked = [
        "verify_release_child(",
        "verify_bundle_closure(",
        "after_walk(asked)",
        "VerifiedBundle::check(",
    ];
    let walked_at: Vec<usize> = walked
        .iter()
        .map(|text| {
            assert_eq!(member.matches(text).count(), 1, "{text}");
            member.find(text).unwrap()
        })
        .collect();
    assert!(
        walked_at.windows(2).all(|pair| pair[0] < pair[1]),
        "{walked_at:?}"
    );
    assert!(
        member.find("left.max_entries").unwrap() < member.find("VerifiedBundle::check(").unwrap()
    );
    let order = [
        "bundle.cid() != *asked",
        "bundle_admission::signed_bundle(&signature, bundle, trust)",
        "AdmissionPolicy::ClosureNode(",
        "admit_capsule(store, source, policy, budget, store)",
        "validate_component_imports_for_manifest(",
    ];
    let places: Vec<usize> = order
        .iter()
        .map(|text| {
            assert_eq!(maker.matches(text).count(), 1, "{text}");
            maker.find(text).unwrap()
        })
        .collect();
    assert!(
        places.windows(2).all(|pair| pair[0] < pair[1]),
        "{places:?}"
    );
    assert_eq!(maker.matches("VerifiedBundle {").count(), 1);
    // Who is trusted is read once, by the shared closure walk via `trust_now`,
    // before the first bundle; the member check is handed that reading and
    // takes none of its own; and the reading is let go before anything is
    // loaded. No production admission site reads `signature_verifier` directly
    // outside `trust_now`.
    let reading = "let trust = self.trust_now().await;";
    assert_eq!(closure.matches(reading).count(), 1);
    assert_eq!(closure.matches("trust_now").count(), 1);
    assert!(!closure.contains("signature_verifier"));
    assert!(!start.contains("signature_verifier"));
    assert!(!resident.contains("signature_verifier"));
    let launch = "installed_launch_release_pins(data_dir)";
    assert_eq!(closure.matches(launch).count(), 1);
    assert!(closure.find(launch) < closure.find(reading));
    assert_eq!(
        closure
            .matches("bundle_admission::non_unix_installed_release_blocks_stage(data_dir)?")
            .count(),
        1,
        "a host that cannot check a release refuses a Home that has one"
    );
    assert!(closure.contains("let view = (&*trust, &revocations);"));
    assert!(closure.contains("let ctx = (view, release.as_deref());"));
    assert!(closure.contains("let mut walk = (&mut left, &mut after_walk);"));
    for call in ["&asked, None", "&pinned, Some(name)"] {
        assert!(closure.contains(&format!(
            ".admit_closure_member(data_dir, {call}, ctx, &mut walk)"
        )));
    }
    assert!(!member.contains("signature_verifier"));
    assert!(!member.contains("self.check_bundle_signature"));
    assert!(trust_now.contains("self.signature_verifier.read().await"));
    assert!(trust_now.contains("write.downgrade()"));
    let let_go = closure.find("drop(trust);").expect("let go");
    assert!(closure.find(reading).unwrap() < closure.find(".admit_closure_member(").unwrap());
    assert!(closure.rfind(".admit_closure_member(").unwrap() < let_go);
    // The bundle asked for and each pinned one go through that function, and
    // nothing else in the server's code judges a bundle's manifest.
    assert_eq!(closure.matches(".admit_closure_member(").count(), 2);
    assert_eq!(start.matches(".admit_bundle_closure(").count(), 1);
    assert_eq!(resident.matches(".admit_bundle_closure(").count(), 1);
    let production = &source[..source.find("\npub(crate) mod tests {").unwrap()];
    assert_eq!(production.matches(".admit_closure_member(").count(), 2);
    let install = body_of("pub(crate) async fn admit_app_install(");
    assert_eq!(install.matches(".admit_bundle_closure(").count(), 1);
    assert_eq!(production.matches(".admit_bundle_closure(").count(), 3);
    // Both policies receive the same limit. A CID lookup also uses it to
    // size the walk before accounting for the publication manifest.
    // These references do not add reads to the start-by-CID path.
    let folder = body_of("async fn admit_folder_on_unix(");
    assert_eq!(folder.matches("admit_capsule(").count(), 2);
    assert_eq!(
        folder
            .matches("bundle_admission::BUNDLE_WALK_BUDGET")
            .count(),
        3
    );
    assert_eq!(folder.matches("folder_walk_budget(").count(), 1);
    let policy = "AdmissionPolicy::ClosureNode(";
    assert_eq!(production.matches(policy).count(), 1);
    let admission = include_str!("bundle_admission.rs");
    let node = fn_body(admission, "admit_capsule(", "let finish_node =");
    // The closure closes with `};`. A bare `}` continues into `admit_capsule`.
    let close = node
        .find("\n    };\n")
        .expect("finish_node closes on its own line");
    let node = &node[..close];
    assert_eq!(node.matches("admit_bundle_manifest_in(").count(), 1);
    assert!(
        !node.contains("return finish_node("),
        "finish_node span overruns admit_capsule"
    );
    assert!(
        !node.contains("admit_stored_bundle"),
        "finish_node span overruns into admit_stored_bundle"
    );
    assert_eq!(admission.matches("return finish_node(").count(), 2);
    assert_eq!(
        production.matches("self.signature_verifier.read()").count(),
        2,
        "only trust_now reads signature_verifier directly"
    );
    assert_eq!(
        production.matches("self.trust_now().await").count(),
        7,
        "every admission site reads trust via trust_now()"
    );
    // Slice 2 has seven budget references. G2a adds the held folder walk
    // and keeps the original budget for both walked and archived components.
    // Installation uses the same fixed budget and requires a program root.
    assert!(install.contains("let budget = bundle_admission::BUNDLE_WALK_BUDGET;"));
    assert!(install.contains(".admit_bundle_closure(data_dir, cid, budget, false,"));
    // An offered app is checked under the budget of staging.
    assert_eq!(production.matches("BUNDLE_WALK_BUDGET").count(), 11);
    // Shared admission charges the held root before it closes dependencies.
    let admission_source = include_str!("bundle_admission.rs").replace("\r\n", "\n");
    let admission = fn_body(
        &admission_source,
        "enum AdmissionPolicy",
        "async fn admit_capsule(",
    );
    assert!(admission.contains("budget_after(budget, &walked.report),"));
    assert!(admission.contains("(manifest, budget_after(budget, &report), parts)"));
    assert!(admission.contains("archive.remaining_closure_budget"));
    let handed_over = "let budget = bundle_admission::BUNDLE_WALK_BUDGET;\n        \
                       self.run_by_bundle_observed(data_dir, cid, args, principal_id, budget, |_| {})";
    assert_eq!(production.matches(handed_over).count(), 1);
    let resident_handed_over = "let budget = bundle_admission::BUNDLE_WALK_BUDGET;\n        \
                                self.start_resident_by_bundle_observed(data_dir, cid, principal, budget, |_| {})";
    assert_eq!(production.matches(resident_handed_over).count(), 1);
    assert_eq!(production.matches("run_by_bundle_observed(").count(), 2);
    assert_eq!(
        production
            .matches("start_resident_by_bundle_observed(")
            .count(),
        2
    );
    assert_eq!(closure.matches("let mut left = budget;").count(), 1);
    assert_eq!(production.matches("&mut left").count(), 1);
    assert_eq!(production.matches("left.max_").count(), 4);
    for shrinks in [
        "left.max_entries = left.max_entries.saturating_sub(report.entries);",
        "left.max_total_bytes = left.max_total_bytes.saturating_sub(bytes);",
    ] {
        assert_eq!(member.matches(shrinks).count(), 1, "{shrinks}");
    }
    // No other file of the server calls the observed forms but this one.
    let mut files = Vec::new();
    rust_files(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
        &mut files,
    );
    for observed in [
        ["run_by_bundle", "_observed("].concat(),
        ["start_resident_by_bundle", "_observed("].concat(),
    ] {
        let mut callers: Vec<String> = files
            .iter()
            .filter(|path| fs::read_to_string(path).expect("read").contains(&observed))
            .map(|path| path.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        callers.sort();
        assert_eq!(callers, ["bundle_start_tests.rs", "runtime.rs"]);
    }
    // The start itself is called by the observed form and by the open for a
    // page, and nowhere else; the open hands over the same one budget.
    let start_itself = ["start_by", "_bundle("].concat();
    let mut callers: Vec<String> = files
        .iter()
        .filter(|path| {
            fs::read_to_string(path)
                .expect("read")
                .contains(&start_itself)
        })
        .map(|path| path.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    callers.sort();
    assert_eq!(
        callers,
        ["bundle_start_tests.rs", "page_launch.rs", "runtime.rs"]
    );
    let open = include_str!("page_launch.rs");
    assert_eq!(open.matches(&start_itself).count(), 1);
    assert_eq!(
        open.matches("let budget = crate::bundle_admission::BUNDLE_WALK_BUDGET;")
            .count(),
        1
    );
    for body in [start, closure, resident, member, maker, install] {
        for never in [
            "fs::read",
            "read_to_string",
            "read_admitted_entrypoint",
            "provider.load(",
            "fetch",
            "resolve_capsule_dir",
            "resource_authority_bounds",
            // It fills no ceiling itself: the shared end does, from the one
            // bounds function.
            "bridge_manifest_capabilities",
            "dev_mode",
            // Nothing is registered as running, and nothing reads the
            // presentation keys: no window, no projection.
            "register_capsule",
            "projections",
            "window_policy",
            "icon",
        ] {
            assert!(!body.contains(never), "{never}");
        }
    }
    // It passes no ceiling of its own: the shared end fills it. One capsule
    // is started, the one asked for, and a bundle start is still bounded.
    let bounded =
        "self.start_loaded(\n            component,\n            &mut handle,\n            \
                   args,\n            principal_id,\n            None,\n            \
                   LaunchMode::Bounded(members, Some(data_dir.to_path_buf())),\n        )";
    assert_eq!(start.matches(bounded).count(), 1);
    let detached =
        "self.start_loaded(\n            component,\n            &mut handle,\n            \
                    Vec::new(),\n            principal,\n            \
                    None,\n            LaunchMode::DetachedBundle(members, Some(data_dir.to_path_buf()), Some(listed)),\n        )";
    assert_eq!(resident.matches(detached).count(), 1);
    // One capsule is loaded, from the walked bytes and the judged manifest:
    // sealed when that manifest has no asks on the bounded path, unsealed on
    // the resident path so `ui::present` stays reachable while `asks` still
    // enforces the bridge ceiling. The `bytes` in those loads are the ones
    // `into_component` just bound.
    assert!(!start.contains("starts.component"));
    assert!(!start.contains("starts.manifest"));
    assert!(!resident.contains("starts.component"));
    assert!(!resident.contains("starts.manifest."));
    let name_gate = "if reserved_resident_name(name) || installed.contains(name)";
    assert!(resident.find("starts.manifest().name").unwrap() < resident.find(name_gate).unwrap());
    assert!(resident.find(name_gate).unwrap() < resident.find(".load_admitted(").unwrap());
    // The installed list decides before the load, and its answer goes along
    // with the start, which reads the list again under the app's turn.
    let list_gate = "return Err(BundleRefusal::NotActiveVersion);";
    assert_eq!(resident.matches(list_gate).count(), 1);
    assert!(resident.find(list_gate).unwrap() < resident.find(".load_admitted(").unwrap());
    let load = "let (manifest, bytes) = starts.into_component();\n        \
                let loaded = match manifest.asks.is_empty() {\n            \
                true => component.load_admitted_sealed(bytes, manifest).await,\n            \
                false => component.load_admitted(bytes, manifest).await,\n        };";
    assert_eq!(start.matches(load).count(), 1);
    assert_eq!(start.matches("starts.into_component()").count(), 1);
    assert_eq!(start.matches("let bytes").count(), 0);
    assert_eq!(start.matches("bytes =").count(), 0);
    assert_eq!(start.matches(".load_admitted_sealed(").count(), 1);
    assert_eq!(start.matches(".load_admitted(").count(), 1);
    let resident_load = "let (manifest, bytes) = starts.into_component();\n        \
                         if manifest.access.is_some() {\n            \
                             crate::component::validate_component_imports_for_manifest(&bytes, &manifest)\n                \
                             .map_err(BundleRefusal::NotAComponent)?;\n        \
                         }\n        \
                         let loaded = component.load_admitted(bytes, manifest).await;";
    assert_eq!(resident.matches(resident_load).count(), 1);
    assert_eq!(resident.matches("starts.into_component()").count(), 1);
    assert_eq!(resident.matches("let bytes").count(), 0);
    assert_eq!(resident.matches("bytes =").count(), 0);
    assert_eq!(resident.matches(".load_admitted_sealed(").count(), 0);
    assert_eq!(resident.matches(".load_admitted(").count(), 1);
    for never in ["start_loaded", "load_admitted", "provider"] {
        assert!(!closure.contains(never), "{never}");
        assert!(!member.contains(never), "{never}");
        assert!(!maker.contains(never), "{never}");
    }
}

/// `VerifiedBundle` lives in the private module `verified_bundle`, so a
/// struct literal outside that module does not compile. This row keeps the
/// module private and holds it to one constructor literal, inside `check`.
/// `start_by_bundle` takes the type, and the seal match compiles the bytes
/// that `into_component` binds.
#[test]
fn verified_bundle_has_one_maker_and_start_by_bundle_takes_it() {
    let source = concat!(
        include_str!("runtime.rs"),
        include_str!("runtime_retention.rs"),
        include_str!("runtime_activation_end.rs"),
    )
    .replace("\r\n", "\n");
    let header = "\nmod verified_bundle {\n";
    assert_eq!(source.matches(header).count(), 1, "one private module");
    assert!(!source.contains("pub mod verified_bundle"));
    assert!(!source.contains("pub(crate) mod verified_bundle"));
    assert!(!source.contains("pub(super) mod verified_bundle"));
    let module = {
        let body = &source[source.find(header).unwrap()..];
        &body[..body.find("\n}\n").unwrap()]
    };
    assert_eq!(module.matches("struct VerifiedBundle {").count(), 1);
    assert_eq!(module.matches("impl VerifiedBundle {").count(), 1);
    assert_eq!(module.matches("pub(crate) async fn check(").count(), 1);
    let in_module: Vec<&str> = module
        .lines()
        .filter(|line| verified_bundle_literal(line, true))
        .collect();
    assert_eq!(in_module.len(), 1, "{in_module:?}");
    let check = fn_body(&source, "impl VerifiedBundle {", "async fn check(");
    let in_check: Vec<&str> = check
        .lines()
        .filter(|line| verified_bundle_literal(line, true))
        .collect();
    assert_eq!(in_check, in_module, "the literal sits in check");
    // A literal elsewhere in this file, such as `Ok(VerifiedBundle {`, is
    // outside the module. Private fields reject it at compile time. This
    // count is the backstop when that privacy is missing and the file still
    // compiles.
    let in_file: Vec<&str> = source
        .lines()
        .filter(|line| verified_bundle_literal(line, false))
        .collect();
    assert_eq!(in_file, in_module, "{in_file:?}");
    let mut files = Vec::new();
    rust_files(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
        &mut files,
    );
    let mut elsewhere = Vec::new();
    for path in &files {
        let name = path.file_name().unwrap().to_string_lossy();
        if name.contains("test") || name == "runtime.rs" {
            continue;
        }
        let text = fs::read_to_string(path).expect("read");
        let count = text
            .lines()
            .filter(|line| verified_bundle_literal(line, false))
            .count();
        if count > 0 {
            elsewhere.push((name.into_owned(), count));
        }
    }
    assert!(elsewhere.is_empty(), "{elsewhere:?}");
    let closure = {
        let body = &source[source.find("async fn admit_bundle_closure(").unwrap()..];
        &body[..body.find("\n    }\n").unwrap()]
    };
    assert_eq!(
        source
            .matches("(VerifiedBundle, Option<AcceptedSignature>)")
            .count(),
        1
    );
    assert!(check.contains("(Self, Option<AcceptedSignature>)"));
    assert!(closure.contains("accepted.ok_or(BundleRefusal::SignatureNotAccepted)?"));
    let start = {
        let body = &source[source.find("pub(crate) async fn start_by_bundle(").unwrap()..];
        &body[..body.find("\n    }\n").unwrap()]
    };
    let load = "let (manifest, bytes) = starts.into_component();\n        \
                let loaded = match manifest.asks.is_empty() {\n            \
                true => component.load_admitted_sealed(bytes, manifest).await,\n            \
                false => component.load_admitted(bytes, manifest).await,\n        };";
    assert_eq!(start.matches(load).count(), 1);
    let resident = {
        let body = &source[source
            .find("pub(crate) async fn start_resident_by_bundle_observed(")
            .unwrap()..];
        &body[..body.find("\n    }\n").unwrap()]
    };
    let resident_load = "let (manifest, bytes) = starts.into_component();\n        \
                         if manifest.access.is_some() {\n            \
                             crate::component::validate_component_imports_for_manifest(&bytes, &manifest)\n                \
                             .map_err(BundleRefusal::NotAComponent)?;\n        \
                         }\n        \
                         let loaded = component.load_admitted(bytes, manifest).await;";
    assert_eq!(resident.matches(resident_load).count(), 1);
}

/// The pins come off a manifest at one place in the server: where the start
/// by CID judges a bundle's manifest, which the pin above holds to after
/// that bundle's CID and signature checks. The Runtime's reader of pins
/// still hands out no manifest (its own test, in the common crate, is as it
/// was). What comes out is the manifest as the ordinary type reads the same
/// text with every `cid` left out, beside the pins: shown for one pin on the
/// base manifest and for two pins on a manifest that sets every key the
/// start takes, its asks among them. The bundle's own bytes are not
/// changed. (The needle is split so that this file is not counted.)
#[test]
fn the_pins_are_taken_off_a_manifest_at_one_place_and_kept_beside_it() {
    use crate::bundle_admission::admit_bundle_manifest;
    use elastos_bundle_identity::checked_bundle_within as walk;
    let sources = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    rust_files(&sources, &mut files);
    let taken_off = [".remove(", "\"cid\")"].concat();
    let mut places: Vec<(String, usize)> = files
        .iter()
        .map(|path| {
            let text = fs::read_to_string(path).expect("read");
            let name = path
                .strip_prefix(&sources)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            (name, text.matches(&taken_off).count())
        })
        .filter(|(_, count)| *count > 0)
        .collect();
    places.sort();
    // The second is a test of the update controller, which takes the `cid`
    // off a release's descriptor of an external provider: not a manifest,
    // and not a pin.
    assert_eq!(
        places,
        [
            ("bundle_admission.rs".to_string(), 1),
            ("update_controller/tests.rs".to_string(), 1)
        ]
    );

    let dir = tempfile::tempdir().unwrap();
    let pinning = manifest_pinning("pinning", &[("needed", ASKS_NOTHING_CID)]);
    fs::write(dir.path().join("capsule.json"), &pinning).unwrap();
    fs::write(dir.path().join(ENTRYPOINT), quiet_component()).unwrap();
    let walked = walk(dir.path(), BUNDLE_WALK_BUDGET).unwrap();
    let admitted = admit_bundle_manifest(&walked).unwrap();
    assert_eq!(
        admitted.pins,
        [("needed".to_string(), ASKS_NOTHING_CID.to_string())]
    );
    // The expected manifest is the tested text itself, read by the ordinary
    // type once every requirement's `cid` is left out of it.
    let without_the_pins = |text: &str| -> elastos_common::CapsuleManifest {
        let mut value: serde_json::Value = serde_json::from_str(text).unwrap();
        for requirement in value["requires"].as_array_mut().unwrap() {
            let fields = requirement.as_object_mut().unwrap();
            fields.retain(|key, _| key != "cid");
        }
        serde_json::from_value(value).unwrap()
    };
    let same = |admitted: &elastos_common::CapsuleManifest, text: &str| {
        assert_eq!(
            serde_json::to_value(admitted).unwrap(),
            serde_json::to_value(without_the_pins(text)).unwrap()
        );
    };
    same(&admitted.manifest, &pinning);
    assert_eq!(walked.entry("capsule.json").unwrap(), pinning.as_bytes());

    // A manifest with two pins and a value under every key the start takes.
    let other = "bafybeibc5wcwbtdmjt7qbwbi2rfqvfcfzumivqsoct2ekdqeec2yodqy7q";
    let mut full: serde_json::Value = serde_json::from_str(&manifest("full")).unwrap();
    let keys = full.as_object_mut().unwrap();
    keys.insert("description".into(), serde_json::json!("every allowed key"));
    keys.insert("author".into(), serde_json::json!("a test"));
    keys.insert("projections".into(), serde_json::json!(["cli", "web"]));
    keys.insert("window_policy".into(), serde_json::json!("multiple"));
    keys.insert("icon".into(), serde_json::json!("icons"));
    keys.insert("resources".into(), serde_json::json!({"memory_mb": 64}));
    bus_v2(keys);
    keys.insert("access".into(), paid_access());
    keys.insert(
        "part_makers".into(),
        serde_json::json!({"greeting": did(&key(1).verifying_key())}),
    );
    keys.insert(
        "requires".into(),
        serde_json::json!([
            {"name": "first", "kind": "capsule", "cid": ASKS_NOTHING_CID},
            {"name": "second", "kind": "capsule", "cid": other}
        ]),
    );
    keys.insert(
        "asks".into(),
        serde_json::json!([{"resource": "elastos://did/*", "actions": ["read"]}]),
    );
    for key in BUNDLE_MANIFEST_KEYS {
        assert!(keys.contains_key(key), "{key} is not set in this row");
    }
    let walk_of = |name: &str, text: &str| {
        let folder = dir.path().join(name);
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("capsule.json"), text).unwrap();
        fs::write(folder.join(ENTRYPOINT), quiet_component()).unwrap();
        walk(&folder, BUNDLE_WALK_BUDGET)
    };
    let text = full.to_string();
    let admitted = admit_bundle_manifest(&walk_of("full", &text).unwrap()).unwrap();
    let pins = [("first", ASKS_NOTHING_CID), ("second", other)];
    assert_eq!(
        admitted.pins,
        pins.map(|(name, cid)| (name.to_string(), cid.to_string()))
    );
    same(&admitted.manifest, &text);

    // The asks came through as they were written, beside the pins.
    assert_eq!(admitted.manifest.asks.len(), 1);
    assert_eq!(admitted.manifest.asks[0].resource, "elastos://did/*");

    // What the conversion never sees: a manifest with a key the manifest
    // type does not know is refused by the walk.
    full["no_such_key"] = serde_json::json!(true);
    let refusal = walk_of("unknown-key", &full.to_string()).unwrap_err();
    assert!(refusal.to_string().contains("no_such_key"), "{refusal}");
}

/// C-walk, the control. A bundle that pins staged bundles starts, and it is
/// the only thing that runs: every pinned bundle here holds the calling
/// component, which, started for its person, calls the bridge and ends in an
/// error. Each pinned bundle is walked once, depth first in the manifests'
/// order (`shared` is pinned twice and checked on its first reach only),
/// each under its own publisher's signature. The capsule that starts is
/// still sealed: a requirement gives it no bridge.
#[tokio::test]
async fn a_bundle_that_pins_staged_bundles_starts_and_only_it_runs() {
    let (publisher, other) = (key(60), key(61));
    let home = Home::trusting(&[&publisher, &other]).await;
    let (quiet, calling) = (quiet_component(), calling_component());
    let shared = home
        .staged("shared", &manifest("shared"), &calling, &other)
        .await;
    let pins_shared = |name: &str| manifest_pinning(name, &[("shared", &shared)]);
    let left = home
        .staged("left", &pins_shared("left"), &calling, &publisher)
        .await;
    let right = home
        .staged("right", &pins_shared("right"), &calling, &other)
        .await;
    let pins_both = |name: &str| manifest_pinning(name, &[("left", &left), ("right", &right)]);
    let root = home
        .staged("root", &pins_both("root"), &quiet, &publisher)
        .await;

    let (ran, walked) = home
        .run_watched(&root, Some(PERSON), BUNDLE_WALK_BUDGET)
        .await;
    assert_eq!(ran.unwrap(), "root");
    assert_eq!(
        walked,
        [
            root.as_str(),
            left.as_str(),
            shared.as_str(),
            right.as_str()
        ]
    );
    assert_eq!(
        home.run(&root, Some(PERSON)).await.unwrap().1,
        did(&publisher.verifying_key()),
        "the signer reported is the one of the bundle asked for"
    );
    assert_eq!(home.calls(), Vec::new());
    assert!(home.runtime.list_capsules().await.is_empty());

    let calling_root = home
        .staged(
            "calling-root",
            &pins_both("calling-root"),
            &calling,
            &publisher,
        )
        .await;
    let refusal = home.run(&calling_root, Some(PERSON)).await.unwrap_err();
    assert_eq!(
        refusal.to_string(),
        format!(
            "bundle_start_failed: Compute error: Component capsule denied: BusError::Denied({SEALED_BRIDGE:?})"
        )
    );
    assert_eq!(home.calls(), Vec::new());
}

/// C-missing. A pin whose bundle the store does not hold refuses the start,
/// under the requirement's name and with the code of a missing bundle.
/// Nothing is fetched and nothing is made in the store.
#[tokio::test]
async fn a_pinned_bundle_that_is_not_in_the_store_refuses_the_start() {
    let publisher = key(62);
    let home = Home::trusting(&[&publisher]).await;
    let absent = "bafybeibc5wcwbtdmjt7qbwbi2rfqvfcfzumivqsoct2ekdqeec2yodqy7q";
    let needs = manifest_pinning("needs", &[("needed", absent)]);
    let root = home.plant_slot("needs", &needs, &quiet_component(), &publisher);

    let (result, walked) = home.run_watched(&root, None, BUNDLE_WALK_BUDGET).await;
    let refusal = result.unwrap_err();
    assert_eq!(
        refusal,
        under("needed", BundleRefusal::Missing(absent.to_string()))
    );
    assert_eq!(refusal.code(), "bundle_missing");
    assert_eq!(
        refusal.to_string(),
        format!("bundle_missing: this Home's store holds no bundle {absent} (requirement needed)")
    );
    assert_eq!(walked, [root.as_str()]);
    assert!(!bundle_slot(&home.data(), &absent.parse().unwrap()).exists());
}

/// C-member. A pinned bundle is held to every check the bundle asked for is
/// held to, at this start, in the same order. Each row starts from a root
/// that pins one staged bundle signed by another publisher and starts (the
/// control), then changes one thing about the pinned bundle.
#[tokio::test]
async fn slice_4a_valid_signed_component_closure_launches() {
    let signer = key(93);
    let home = Home::trusting(&[&signer]).await;
    let member = home
        .staged("needed", &manifest("needed"), &quiet_component(), &signer)
        .await;
    let root = home
        .staged(
            "root",
            &manifest_pinning("root", &[("needed", &member)]),
            &quiet_component(),
            &signer,
        )
        .await;
    assert_eq!(home.run(&root, None).await.unwrap().0, "root");
}

#[tokio::test]
async fn slice_4a_unsigned_dependency_refuses_before_load() {
    let signer = key(94);
    let home = Home::trusting(&[&signer]).await;
    let member = home
        .staged("needed", &manifest("needed"), &quiet_component(), &signer)
        .await;
    let root = home
        .staged(
            "root",
            &manifest_pinning("root", &[("needed", &member)]),
            &quiet_component(),
            &signer,
        )
        .await;
    std::fs::remove_file(bundle_signature_path(
        &home.data(),
        &member.parse().unwrap(),
    ))
    .unwrap();
    assert_eq!(
        home.run(&root, None).await.unwrap_err(),
        under("needed", BundleRefusal::Unsigned)
    );
    assert!(home.runtime.list_capsules().await.is_empty());
}

#[tokio::test]
async fn slice_4a_changed_dependency_refuses_before_load() {
    let signer = key(95);
    let home = Home::trusting(&[&signer]).await;
    let bytes = quiet_component();
    let member = home
        .staged("needed", &manifest("needed"), &bytes, &signer)
        .await;
    let root = home
        .staged(
            "root",
            &manifest_pinning("root", &[("needed", &member)]),
            &bytes,
            &signer,
        )
        .await;
    let mut changed = bytes;
    *changed.last_mut().unwrap() ^= 1;
    home.overwrite(&member, ENTRYPOINT, &changed);
    let refusal = home.run(&root, None).await.unwrap_err();
    assert_eq!(refusal.code(), "bundle_cid_mismatch");
    assert!(
        refusal.to_string().contains("requirement needed"),
        "{refusal}"
    );
    assert!(home.runtime.list_capsules().await.is_empty());
}

#[tokio::test]
async fn a_pinned_bundle_is_held_to_every_check_the_asked_one_is() {
    let (publisher, other) = (key(63), key(64));
    let home = Home::trusting(&[&publisher, &other]).await;
    let quiet = quiet_component();
    // A root named `label` that pins `member` as `needed`.
    let root_pinning = |label: &str, member: &str| {
        let pinning = manifest_pinning(label, &[("needed", member)]);
        (label.to_string(), pinning)
    };
    let needed = manifest("needed");

    // A file of the pinned bundle changed after staging.
    let member = home.staged("changed-needed", &needed, &quiet, &other).await;
    let (label, pinning) = root_pinning("changed", &member);
    let root = home.staged(&label, &pinning, &quiet, &publisher).await;
    assert_eq!(home.run(&root, None).await.unwrap().0, "changed");
    let mut changed = quiet.clone();
    *changed.last_mut().unwrap() ^= 1;
    home.overwrite(&member, ENTRYPOINT, &changed);
    let elsewhere = home.bundle("changed-copy", &needed, &changed);
    let mismatch = BundleRefusal::CidMismatch {
        asked: member.clone(),
        computed: bundle_cid(&elsewhere).unwrap(),
    };
    assert_eq!(
        home.run(&root, None).await.unwrap_err(),
        under("needed", mismatch.clone())
    );
    // The CID is judged before the signature: with the signature gone too,
    // the refusal is still the mismatch.
    let signature = bundle_signature_path(&home.data(), &member.parse().unwrap());
    fs::remove_file(signature).unwrap();
    assert_eq!(
        home.run(&root, None).await.unwrap_err(),
        under("needed", mismatch)
    );

    // Its signature file gone; then its signer no longer trusted, though
    // the root's signer still is.
    let trusted = manifest("trusted");
    let member = home.staged("signed-needed", &trusted, &quiet, &other).await;
    let pinning = manifest_pinning("signed", &[("trusted", &member)]);
    let root = home.staged("signed", &pinning, &quiet, &publisher).await;
    assert_eq!(home.run(&root, None).await.unwrap().0, "signed");
    home.trust(&[&publisher]).await;
    assert_eq!(
        home.run(&root, None).await.unwrap_err(),
        under("trusted", BundleRefusal::SignatureNotAccepted)
    );
    home.trust(&[&publisher, &other]).await;
    assert_eq!(home.run(&root, None).await.unwrap().0, "signed");
    let signature = bundle_signature_path(&home.data(), &member.parse().unwrap());
    fs::remove_file(signature).unwrap();
    assert_eq!(
        home.run(&root, None).await.unwrap_err(),
        under("trusted", BundleRefusal::Unsigned)
    );

    // Its manifest has a key this start does not take: a pinned bundle that
    // declares an authority refuses the start. With its signature gone as
    // well, the refusal is the signature's: a manifest is not judged, and a
    // pinned one not converted, before the signature is accepted.
    let capable = manifest_with(
        "capable",
        "capabilities",
        serde_json::json!(["elastos://did/*"]),
    );
    let member = home.staged("capable", &capable, &quiet, &other).await;
    let pinning = manifest_pinning("wants", &[("capable", &member)]);
    let root = home.staged("wants", &pinning, &quiet, &publisher).await;
    let refusal = home.run(&root, None).await.unwrap_err();
    assert_eq!(
        refusal,
        under(
            "capable",
            BundleRefusal::ManifestFieldRefused("capabilities".to_string())
        )
    );
    assert_eq!(
        refusal.to_string(),
        "bundle_manifest_field_refused: capabilities (requirement capable)"
    );
    let signature = bundle_signature_path(&home.data(), &member.parse().unwrap());
    fs::remove_file(signature).unwrap();
    assert_eq!(
        home.run(&root, None).await.unwrap_err(),
        under("capable", BundleRefusal::Unsigned)
    );

    // It is not an app component of the contract: by its role, and by what
    // its component imports.
    let viewer = manifest_with("a-viewer", "role", serde_json::json!("viewer"));
    let member = home.staged("a-viewer", &viewer, &quiet, &other).await;
    let pinning = manifest_pinning("shows", &[("a-viewer", &member)]);
    let root = home.staged("shows", &pinning, &quiet, &publisher).await;
    let refusal = home.run(&root, None).await.unwrap_err();
    assert_eq!(refusal.code(), "bundle_not_a_component");
    assert!(matches!(&refusal, BundleRefusal::Requirement { name, .. } if name == "a-viewer"));
    let member = home
        .staged(
            "imports",
            &manifest("imports"),
            &component_with_extra_import(),
            &other,
        )
        .await;
    let pinning = manifest_pinning("links", &[("imports", &member)]);
    let root = home.staged("links", &pinning, &quiet, &publisher).await;
    let refusal = home.run(&root, None).await.unwrap_err();
    assert_eq!(refusal.code(), "bundle_not_a_component");
    assert!(refusal.to_string().contains("wasi:filesystem"), "{refusal}");
    assert!(refusal.to_string().ends_with("(requirement imports)"));
    assert_eq!(home.calls(), Vec::new());
}

#[tokio::test]
async fn a_valid_closed_bundle_stages_its_slot_and_signature_and_starts() {
    let publisher = key(66);
    let home = Home::trusting(&[&publisher]).await;
    let quiet = quiet_component();
    let member = home
        .staged("member", &manifest("member"), &quiet, &publisher)
        .await;
    let root_manifest = manifest_pinning("closed", &[("member", &member)]);
    let root = home
        .staged("closed", &root_manifest, &quiet, &publisher)
        .await;
    let cid = root.parse().unwrap();
    let slot = bundle_slot(&home.data(), &cid);
    assert_eq!(
        fs::read(slot.join("capsule.json")).unwrap(),
        root_manifest.as_bytes()
    );
    assert_eq!(fs::read(slot.join(ENTRYPOINT)).unwrap(), quiet);
    assert_eq!(
        fs::read(bundle_signature_path(&home.data(), &cid)).unwrap(),
        signed(&root, &publisher)
    );
    assert_eq!(
        home.run(&root, None).await.unwrap(),
        ("closed".to_owned(), did(&publisher.verifying_key()))
    );
}

/// C-name. The bundle staged under a pin must be called what the
/// requirement that pins it is called. The control pins the same bundle
/// under its own name.
#[tokio::test]
async fn the_bundle_under_a_pin_carries_the_requirements_name() {
    let publisher = key(65);
    let home = Home::trusting(&[&publisher]).await;
    let quiet = quiet_component();
    let member = home
        .staged("other", &manifest("other"), &quiet, &publisher)
        .await;
    let wrong = manifest_pinning("wrong", &[("needed", &member)]);
    let wrong = home.plant_slot("wrong", &wrong, &quiet, &publisher);
    let refusal = home.run(&wrong, None).await.unwrap_err();
    assert_eq!(
        refusal,
        under(
            "needed",
            BundleRefusal::RequirementMismatch("other".to_string())
        )
    );
    assert_eq!(
        refusal.to_string(),
        "bundle_requirement_mismatch: the bundle staged under the pin is called \"other\" (requirement needed)"
    );

    let right = manifest_pinning("right", &[("other", &member)]);
    let right = home.staged("right", &right, &quiet, &publisher).await;
    assert_eq!(home.run(&right, None).await.unwrap().0, "right");
}

/// C-unpinned, C-names. A requirement without a pin refuses the start, also
/// beside one that has a pin, and so does a requirement whose name is not
/// plain; in both cases before any pinned bundle is looked at. The same
/// holds for the manifest of a pinned bundle. The control has a pin and a
/// name that uses every kind of plain character.
#[tokio::test]
async fn a_requirement_without_a_pin_or_with_an_odd_name_refuses_the_start() {
    let publisher = key(66);
    let home = Home::trusting(&[&publisher]).await;
    let quiet = quiet_component();
    let plain = "a.B_c-1";
    let member = home
        .staged("plain", &manifest(plain), &quiet, &publisher)
        .await;
    let control = manifest_pinning("control", &[(plain, &member)]);
    let control = home.staged("control", &control, &quiet, &publisher).await;
    assert_eq!(home.run(&control, None).await.unwrap().0, "control");

    let loose = serde_json::json!({"name": "loose", "kind": "capsule"});
    let pinned = serde_json::json!({"name": plain, "kind": "capsule", "cid": member});
    let rows = [
        ("alone", serde_json::json!([loose])),
        ("after", serde_json::json!([pinned, loose])),
        ("before", serde_json::json!([loose, pinned])),
    ];
    for (name, requires) in rows {
        let unpinned = manifest_with(name, "requires", requires);
        let root = home.plant_slot(name, &unpinned, &quiet, &publisher);
        let (result, walked) = home.run_watched(&root, None, BUNDLE_WALK_BUDGET).await;
        let refusal = result.unwrap_err();
        assert_eq!(
            refusal,
            BundleRefusal::RequirementUnpinned("loose".to_string()),
            "{name}"
        );
        assert_eq!(refusal.to_string(), "bundle_requirement_unpinned: loose");
        assert_eq!(walked, [root.as_str()], "{name}");
    }

    for (row, odd) in ["a/b", "a*", "..", ".", "a b", "a\\b"]
        .into_iter()
        .enumerate()
    {
        let name = format!("odd-{row}");
        let root = manifest_pinning(&name, &[(odd, &member)]);
        let root = home.plant_slot(&name, &root, &quiet, &publisher);
        let (result, walked) = home.run_watched(&root, None, BUNDLE_WALK_BUDGET).await;
        let refusal = result.unwrap_err();
        assert_eq!(
            refusal,
            BundleRefusal::RequirementNameInvalid(odd.to_string()),
            "{odd}"
        );
        assert_eq!(refusal.code(), "bundle_requirement_name_invalid");
        assert_eq!(walked, [root.as_str()], "{odd}");
    }

    // A pinned bundle's own manifest is held to the same rule.
    let inner = manifest_with("inner", "requires", serde_json::json!([loose]));
    let inner = home.plant_slot("inner", &inner, &quiet, &publisher);
    let outer = manifest_pinning("outer", &[("inner", &inner)]);
    let outer = home.plant_slot("outer", &outer, &quiet, &publisher);
    assert_eq!(
        home.run(&outer, None).await.unwrap_err(),
        under(
            "inner",
            BundleRefusal::RequirementUnpinned("loose".to_string())
        )
    );
}

/// C-budget. The bundles of one start share one budget of bytes and of
/// files: the bundle asked for counts, and so does each pinned bundle. With
/// exactly what the three bundles here hold, the start goes ahead; with one
/// byte less, or one file less, the walk of the last bundle is refused, and
/// that bundle alone starts under the same budget.
#[tokio::test]
async fn the_bundles_of_one_start_share_one_budget() {
    let publisher = key(67);
    let home = Home::trusting(&[&publisher]).await;
    let quiet = quiet_component();
    let bytes = |manifest: &str| (manifest.len() + quiet.len()) as u64;
    let (first, second) = (manifest("first"), manifest("second"));
    let first_cid = home.staged("first", &first, &quiet, &publisher).await;
    let second_cid = home.staged("second", &second, &quiet, &publisher).await;
    let root = manifest_pinning("root", &[("first", &first_cid), ("second", &second_cid)]);
    let root_cid = home.staged("root", &root, &quiet, &publisher).await;

    // Three bundles of two files each.
    let exact = Budget {
        max_entries: 6,
        max_total_bytes: bytes(&root) + bytes(&first) + bytes(&second),
        ..BUNDLE_WALK_BUDGET
    };
    let (ran, walked) = home.run_watched(&root_cid, None, exact).await;
    assert_eq!(ran.unwrap(), "root");
    assert_eq!(
        walked,
        [root_cid.as_str(), first_cid.as_str(), second_cid.as_str()]
    );

    let a_byte_less = Budget {
        max_total_bytes: exact.max_total_bytes - 1,
        ..exact
    };
    let a_file_less = Budget {
        max_entries: 5,
        ..exact
    };
    for (short, limit) in [(a_byte_less, "total bytes"), (a_file_less, "entries")] {
        let (result, walked) = home.run_watched(&root_cid, None, short).await;
        let refusal = result.unwrap_err();
        assert_eq!(refusal.code(), "bundle_walk_over_budget", "{refusal}");
        assert!(
            matches!(&refusal, BundleRefusal::Requirement { name, .. } if name == "second"),
            "{refusal}"
        );
        assert!(
            refusal
                .to_string()
                .contains(&format!("the walk's limit on {limit}")),
            "{refusal}"
        );
        assert_eq!(walked, [root_cid.as_str(), first_cid.as_str()], "{limit}");
        let (alone, _) = home.run_watched(&second_cid, None, short).await;
        assert_eq!(alone.unwrap(), "second");
    }
}

/// One start spends one budget over its whole closure. A folder the slot
/// holds is a listed entry, so it comes off that budget with the files.
/// Three bundles of two files and two empty folders pass at 12 listed
/// entries and refuse at 8, on the last bundle. That bundle alone still
/// starts at 8. The walk already counts a folder against the budget it is
/// given, and a staged slot holds no empty folder until this test adds one.
#[tokio::test]
async fn one_start_charges_every_listed_entry() {
    let publisher = key(87);
    let home = Home::trusting(&[&publisher]).await;
    let quiet = quiet_component();
    let (first, second) = (manifest("first"), manifest("second"));
    let first_cid = home.staged("first", &first, &quiet, &publisher).await;
    let second_cid = home.staged("second", &second, &quiet, &publisher).await;
    let root = manifest_pinning("root", &[("first", &first_cid), ("second", &second_cid)]);
    let root_cid = home.staged("root", &root, &quiet, &publisher).await;
    for cid in [&root_cid, &first_cid, &second_cid] {
        fs::create_dir(home.slot_file(cid, "empty-a")).unwrap();
        fs::create_dir(home.slot_file(cid, "empty-b")).unwrap();
    }

    let passes = Budget {
        max_entries: 12,
        ..BUNDLE_WALK_BUDGET
    };
    let (ran, walked) = home.run_watched(&root_cid, None, passes).await;
    assert_eq!(ran.unwrap(), "root");
    assert_eq!(
        walked,
        [root_cid.as_str(), first_cid.as_str(), second_cid.as_str()]
    );

    let refuses = Budget {
        max_entries: 8,
        ..BUNDLE_WALK_BUDGET
    };
    let (result, walked) = home.run_watched(&root_cid, None, refuses).await;
    let refusal = result.unwrap_err();
    assert_eq!(refusal.code(), "bundle_walk_over_budget", "{refusal}");
    assert!(
        matches!(&refusal, BundleRefusal::Requirement { name, .. } if name == "second"),
        "{refusal}"
    );
    assert!(
        refusal.to_string().contains("the walk's limit on entries"),
        "{refusal}"
    );
    assert_eq!(walked, [root_cid.as_str(), first_cid.as_str()]);
    let (alone, _) = home.run_watched(&second_cid, None, refuses).await;
    assert_eq!(alone.unwrap(), "second");
}

/// `max_depth` and `max_path_bytes` stay per path across a closure. Several
/// pinned bundles may each sit at those limits and pass; the totals are not
/// summed. One path one folder deeper, or one byte longer, in one member is
/// refused while the members already walked still pass.
#[tokio::test]
async fn depth_and_path_bytes_stay_per_path_across_a_closure() {
    let publisher = key(88);
    let home = Home::trusting(&[&publisher]).await;
    let quiet = quiet_component();
    // Folder path of three parts is refused before it opens. Two parts pass.
    const DEPTH: usize = 3;
    // Long enough for `app.component.wasm`, short enough to craft by hand.
    const PATH_BYTES: usize = 64;
    // Under `n/n` ("n/n/" is four bytes) a leaf of length 60 sits at 64.
    let at_path = "p".repeat(PATH_BYTES - 4);
    let over_path = "p".repeat(PATH_BYTES - 3);

    async fn stage_nested(
        home: &Home,
        publisher: &SigningKey,
        quiet: &[u8],
        name: &str,
        manifest: &str,
        folders: usize,
        leaf: &str,
    ) -> String {
        let folder = home.bundle(name, manifest, quiet);
        let mut at = folder.clone();
        for _ in 0..folders {
            at.push("n");
        }
        fs::create_dir_all(&at).unwrap();
        fs::write(at.join(leaf), b"x").unwrap();
        home.stage(&folder, publisher).await
    }

    let first = stage_nested(
        &home,
        &publisher,
        &quiet,
        "first",
        &manifest("first"),
        2,
        &at_path,
    )
    .await;
    let second = stage_nested(
        &home,
        &publisher,
        &quiet,
        "second",
        &manifest("second"),
        2,
        &at_path,
    )
    .await;
    let root = stage_nested(
        &home,
        &publisher,
        &quiet,
        "root",
        &manifest_pinning("root", &[("first", &first), ("second", &second)]),
        2,
        &at_path,
    )
    .await;

    let at_limit = Budget {
        max_depth: DEPTH,
        max_path_bytes: PATH_BYTES,
        ..BUNDLE_WALK_BUDGET
    };
    let (ran, walked) = home.run_watched(&root, None, at_limit).await;
    assert_eq!(ran.unwrap(), "root");
    assert_eq!(
        walked,
        [root.as_str(), first.as_str(), second.as_str()],
        "each member sat at the path limits and the limits were not summed"
    );

    let deep = stage_nested(
        &home,
        &publisher,
        &quiet,
        "deep",
        &manifest("deep"),
        3,
        &at_path,
    )
    .await;
    let root_deep = stage_nested(
        &home,
        &publisher,
        &quiet,
        "root-deep",
        &manifest_pinning("root-deep", &[("first", &first), ("deep", &deep)]),
        2,
        &at_path,
    )
    .await;
    let (result, walked) = home.run_watched(&root_deep, None, at_limit).await;
    let refusal = result.unwrap_err();
    assert_eq!(refusal.code(), "bundle_walk_over_budget", "{refusal}");
    assert!(
        matches!(&refusal, BundleRefusal::Requirement { name, .. } if name == "deep"),
        "{refusal}"
    );
    assert!(
        refusal.to_string().contains("the walk's limit on depth"),
        "{refusal}"
    );
    assert_eq!(
        walked,
        [root_deep.as_str(), first.as_str()],
        "the first pin passed; only the deep path refused"
    );

    let long = stage_nested(
        &home,
        &publisher,
        &quiet,
        "long",
        &manifest("long"),
        2,
        &over_path,
    )
    .await;
    let root_long = stage_nested(
        &home,
        &publisher,
        &quiet,
        "root-long",
        &manifest_pinning("root-long", &[("first", &first), ("long", &long)]),
        2,
        &at_path,
    )
    .await;
    let (result, walked) = home.run_watched(&root_long, None, at_limit).await;
    let refusal = result.unwrap_err();
    assert_eq!(refusal.code(), "bundle_walk_over_budget", "{refusal}");
    assert!(
        matches!(&refusal, BundleRefusal::Requirement { name, .. } if name == "long"),
        "{refusal}"
    );
    assert!(
        refusal
            .to_string()
            .contains("the walk's limit on path bytes"),
        "{refusal}"
    );
    assert_eq!(
        walked,
        [root_long.as_str(), first.as_str()],
        "the first pin passed; only the long path refused"
    );
}

/// C-limits. A pin may sit at depth 4 and not at depth 5, the bundle asked
/// for being depth 1; and one start takes in 16 bundles and not 17. The
/// bundle past either limit is not read.
#[tokio::test]
async fn a_closure_is_limited_in_depth_and_in_number() {
    let publisher = key(68);
    let home = Home::trusting(&[&publisher]).await;
    let quiet = quiet_component();

    // n1 pins n2, which pins n3, and so on down to n5.
    let mut chain = vec![home.staged("n5", &manifest("n5"), &quiet, &publisher).await];
    for level in (1..5).rev() {
        let (name, below) = (format!("n{level}"), format!("n{}", level + 1));
        let pinning = manifest_pinning(&name, &[(&below, chain.last().unwrap())]);
        let cid = if level == 1 {
            home.plant_slot(&name, &pinning, &quiet, &publisher)
        } else {
            home.staged(&name, &pinning, &quiet, &publisher).await
        };
        chain.push(cid);
    }
    chain.reverse();
    let (ran, walked) = home.run_watched(&chain[1], None, BUNDLE_WALK_BUDGET).await;
    assert_eq!(ran.unwrap(), "n2");
    assert_eq!(walked, chain[1..]);
    let (result, walked) = home.run_watched(&chain[0], None, BUNDLE_WALK_BUDGET).await;
    let refusal = result.unwrap_err();
    assert_eq!(refusal, under("n5", BundleRefusal::ClosureTooDeep));
    assert_eq!(
        refusal.to_string(),
        "bundle_closure_too_deep: a pin sits below depth 4 (requirement n5)"
    );
    assert_eq!(walked, chain[..4]);

    let mut leaves = Vec::new();
    for leaf in 1..=16 {
        let name = format!("m{leaf}");
        let cid = home
            .staged(&name, &manifest(&name), &quiet, &publisher)
            .await;
        leaves.push((name, cid));
    }
    let pins: Vec<(&str, &str)> = leaves
        .iter()
        .map(|(name, cid)| (name.as_str(), cid.as_str()))
        .collect();
    let sixteen = manifest_pinning("sixteen", &pins[..15]);
    let sixteen = home.staged("sixteen", &sixteen, &quiet, &publisher).await;
    let (ran, walked) = home.run_watched(&sixteen, None, BUNDLE_WALK_BUDGET).await;
    assert_eq!(ran.unwrap(), "sixteen");
    assert_eq!(walked.len(), 16);
    let seventeen = manifest_pinning("seventeen", &pins);
    let seventeen = home.plant_slot("seventeen", &seventeen, &quiet, &publisher);
    let (result, walked) = home.run_watched(&seventeen, None, BUNDLE_WALK_BUDGET).await;
    let refusal = result.unwrap_err();
    assert_eq!(refusal, under("m16", BundleRefusal::ClosureTooMany));
    assert_eq!(
        refusal.to_string(),
        "bundle_closure_too_many: more than 16 bundles (requirement m16)"
    );
    assert_eq!(walked.len(), 16);
    assert!(!walked.contains(&leaves[15].1));
}

/// C-diamond. A bundle that two pins reach is admitted on its first reach and
/// only there: it is walked once, taken off the shared budget once and
/// counted once, so a closure that fits its limits exactly still fits when
/// one of its bundles is reached twice. On the second reach the one thing
/// compared is the name: a requirement that calls the bundle something else
/// than it is called is refused, and nothing is read for that. The depth
/// limit is the one limit that still holds there: no pin sits below it.
#[tokio::test]
async fn a_bundle_two_pins_reach_is_checked_and_counted_once() {
    let publisher = key(70);
    let home = Home::trusting(&[&publisher]).await;
    let quiet = quiet_component();
    let bytes = |manifest: &str| (manifest.len() + quiet.len()) as u64;
    let shared = manifest("shared");
    let shared_cid = home.staged("shared", &shared, &quiet, &publisher).await;
    let left = manifest_pinning("left", &[("shared", &shared_cid)]);
    let left_cid = home.staged("left", &left, &quiet, &publisher).await;
    let right = manifest_pinning("right", &[("shared", &shared_cid)]);
    let right_cid = home.staged("right", &right, &quiet, &publisher).await;
    let root = manifest_pinning("root", &[("left", &left_cid), ("right", &right_cid)]);
    let root_cid = home.staged("root", &root, &quiet, &publisher).await;

    // Four bundles of two files each; the shared one's bytes once.
    let exact = Budget {
        max_entries: 8,
        max_total_bytes: bytes(&root) + bytes(&left) + bytes(&right) + bytes(&shared),
        ..BUNDLE_WALK_BUDGET
    };
    let (ran, walked) = home.run_watched(&root_cid, None, exact).await;
    assert_eq!(ran.unwrap(), "root");
    let once = [&root_cid, &left_cid, &shared_cid, &right_cid];
    assert_eq!(walked.iter().collect::<Vec<_>>(), once);
    // The control: that budget is exact. A byte or a file less and the last
    // bundle walked, the one under `right`, no longer fits.
    for short in [
        Budget {
            max_total_bytes: exact.max_total_bytes - 1,
            ..exact
        },
        Budget {
            max_entries: 7,
            ..exact
        },
    ] {
        let (result, walked) = home.run_watched(&root_cid, None, short).await;
        let refusal = result.unwrap_err();
        assert_eq!(refusal.code(), "bundle_walk_over_budget", "{refusal}");
        assert!(
            matches!(&refusal, BundleRefusal::Requirement { name, .. } if name == "right"),
            "{refusal}"
        );
        assert_eq!(walked.iter().collect::<Vec<_>>(), once[..3]);
    }

    // Counted once: sixteen different bundles, one of them reached through
    // two pins, are sixteen and start.
    let mut pins = vec![
        ("left".to_string(), left_cid.clone()),
        ("right".to_string(), right_cid.clone()),
    ];
    for leaf in 1..=12 {
        let name = format!("d{leaf}");
        let cid = home
            .staged(&name, &manifest(&name), &quiet, &publisher)
            .await;
        pins.push((name, cid));
    }
    let pins: Vec<(&str, &str)> = pins
        .iter()
        .map(|(name, cid)| (name.as_str(), cid.as_str()))
        .collect();
    let sixteen = manifest_pinning("sixteen-with-a-diamond", &pins);
    let sixteen = home.staged("sixteen", &sixteen, &quiet, &publisher).await;
    let (ran, walked) = home.run_watched(&sixteen, None, BUNDLE_WALK_BUDGET).await;
    assert_eq!(ran.unwrap(), "sixteen-with-a-diamond");
    assert_eq!(walked.len(), 16);
    assert_eq!(walked.iter().filter(|cid| **cid == shared_cid).count(), 1);

    // The second reach under another name. `left` reaches the shared bundle
    // first, as `shared`; the root then pins the same bundle as `alias`.
    let alias = manifest_pinning("alias-root", &[("left", &left_cid), ("alias", &shared_cid)]);
    let alias = home.plant_slot("alias-root", &alias, &quiet, &publisher);
    let (result, walked) = home.run_watched(&alias, None, BUNDLE_WALK_BUDGET).await;
    assert_eq!(
        result.unwrap_err(),
        under("alias", BundleRefusal::RequirementMismatch("shared".into()))
    );
    assert_eq!(
        walked.iter().collect::<Vec<_>>(),
        [&alias, &left_cid, &shared_cid]
    );

    // The depth limit holds for a second reach too. `shared` is first
    // reached at depth 2. `c` pins it again: with `c` at depth 3 that pin
    // sits at depth 4 and the start goes ahead; with `c` at depth 4 it sits
    // at depth 5 and is refused, though nothing would be read for it.
    let c = manifest_pinning("c", &[("shared", &shared_cid)]);
    let c = home.staged("c", &c, &quiet, &publisher).await;
    let b = manifest_pinning("b", &[("c", &c)]);
    let b = home.staged("b", &b, &quiet, &publisher).await;
    let a = manifest_pinning("a", &[("b", &b)]);
    let a = home.staged("a", &a, &quiet, &publisher).await;
    let at_four = manifest_pinning("at-four", &[("shared", &shared_cid), ("b", &b)]);
    let at_four = home.staged("at-four", &at_four, &quiet, &publisher).await;
    let (ran, walked) = home.run_watched(&at_four, None, BUNDLE_WALK_BUDGET).await;
    assert_eq!(ran.unwrap(), "at-four");
    assert_eq!(
        walked.iter().collect::<Vec<_>>(),
        [&at_four, &shared_cid, &b, &c]
    );
    let at_five = manifest_pinning("at-five", &[("shared", &shared_cid), ("a", &a)]);
    let at_five = home.plant_slot("at-five", &at_five, &quiet, &publisher);
    let (result, walked) = home.run_watched(&at_five, None, BUNDLE_WALK_BUDGET).await;
    assert_eq!(
        result.unwrap_err(),
        under("shared", BundleRefusal::ClosureTooDeep)
    );
    assert_eq!(
        walked.iter().collect::<Vec<_>>(),
        [&at_five, &shared_cid, &a, &b, &c]
    );
    // The answer does not turn on the order of the root's requirements. With
    // the long way first, the pin at depth 5 is the first reach of `shared`,
    // and it is refused the same.
    let long_first = manifest_pinning("long-first", &[("a", &a), ("shared", &shared_cid)]);
    let long_first = home.plant_slot("long-first", &long_first, &quiet, &publisher);
    let (result, walked) = home
        .run_watched(&long_first, None, BUNDLE_WALK_BUDGET)
        .await;
    assert_eq!(
        result.unwrap_err(),
        under("shared", BundleRefusal::ClosureTooDeep)
    );
    assert_eq!(walked.iter().collect::<Vec<_>>(), [&long_first, &a, &b, &c]);

    // Nor does it turn on the order when the shared bundle has bundles below
    // it. `over` pins `under`, which pins `below`. A root pins `over` and
    // `via`, and `via` pins `over` again, one level down. Reached the short
    // way first, `over` sits at depth 2 and `below` at depth 4; the second
    // reach puts `over` at depth 3, and so `below` at depth 5, which is
    // measured then, out of memory, and refused. Reached the long way first,
    // `below` is met at depth 5 at once. The same refusal either way; and
    // with one level less below the shared bundle, a start either way.
    for (levels, refused) in [(2, true), (1, false)] {
        let named = |part: &str| format!("{part}-{levels}");
        let below = manifest(&named("below"));
        let mut lowest = home
            .staged(&named("below"), &below, &quiet, &publisher)
            .await;
        let mut lowest_name = named("below");
        if levels == 2 {
            let under = manifest_pinning(&named("under"), &[(&lowest_name, &lowest)]);
            lowest = home
                .staged(&named("under"), &under, &quiet, &publisher)
                .await;
            lowest_name = named("under");
        }
        let over = manifest_pinning(&named("over"), &[(&lowest_name, &lowest)]);
        let over = home.staged(&named("over"), &over, &quiet, &publisher).await;
        let via = manifest_pinning(&named("via"), &[(&named("over"), &over)]);
        let via = home.staged(&named("via"), &via, &quiet, &publisher).await;
        let (over_pin, via_pin) = ((named("over"), over), (named("via"), via));
        let orders = [
            ("short-first", [&over_pin, &via_pin]),
            ("long-first", [&via_pin, &over_pin]),
        ];
        for (order, pins) in orders {
            let pins: Vec<(&str, &str)> = pins
                .iter()
                .map(|(name, cid)| (name.as_str(), cid.as_str()))
                .collect();
            let name = format!("{order}-{levels}");
            let root = manifest_pinning(&name, &pins);
            let root = if refused {
                home.plant_slot(&name, &root, &quiet, &publisher)
            } else {
                home.staged(&name, &root, &quiet, &publisher).await
            };
            let (result, walked) = home.run_watched(&root, None, BUNDLE_WALK_BUDGET).await;
            match refused {
                true => assert_eq!(
                    result.unwrap_err(),
                    under(&named("below"), BundleRefusal::ClosureTooDeep),
                    "{order}"
                ),
                false => assert_eq!(result.unwrap(), name, "{order}"),
            }
            // Measuring again reads nothing: every bundle is walked once at
            // most, the shared one and what is below it included, and the
            // bundle refused for its depth the long way round is not read.
            let mut once = walked.clone();
            once.sort();
            once.dedup();
            assert_eq!(once.len(), walked.len(), "{order}: {walked:?}");
            let unread = usize::from(refused && order == "long-first");
            assert_eq!(walked.len(), levels + 3 - unread, "{order}: {walked:?}");
        }
    }
}

/// C-trust. One reading of who is trusted judges every bundle of a start.
/// While the start walks its bundles, the bundle asked for and each pinned
/// one, trust cannot be replaced; before the start, after it, after a start
/// that was refused, and while the started capsule runs, it can.
#[tokio::test]
async fn one_reading_of_trust_judges_every_bundle_of_a_start() {
    let publisher = key(71);
    let home = Home::trusting(&[&publisher]).await;
    let asks = serde_json::json!([{"resource": "elastos://test/bus/probe", "actions": ["read"]}]);
    let first = home
        .staged("first", &manifest("first"), &quiet_component(), &publisher)
        .await;
    let second = home
        .staged(
            "second",
            &manifest("second"),
            &quiet_component(),
            &publisher,
        )
        .await;
    let mut root: serde_json::Value = serde_json::from_str(&manifest_pinning(
        "root",
        &[("first", &first), ("second", &second)],
    ))
    .unwrap();
    root["asks"] = asks;
    let root = home
        .staged("root", &root.to_string(), &calling_component(), &publisher)
        .await;

    // While the capsule runs: asked from inside the Home's bridge handler,
    // which the calling component reaches because its manifest has asks.
    let (during_run, runtime) = (
        Arc::new(Mutex::new(Vec::new())),
        Arc::downgrade(&home.runtime),
    );
    let seen = during_run.clone();
    home.runtime
        .set_bridge_hostcall(Arc::new(move |_line, _capsule, _principal| {
            let free = runtime.upgrade().map(|it| it.trust_can_change_now());
            seen.lock().unwrap().push(free);
            Err("the test's bridge handler was reached".to_string())
        }));

    assert!(home.runtime.trust_can_change_now());
    let mut during_walks = Vec::new();
    let person = Some(PERSON.to_string());
    let result = home
        .runtime
        .run_by_bundle_observed(
            &home.data(),
            &root,
            Vec::new(),
            person,
            BUNDLE_WALK_BUDGET,
            |_| during_walks.push(home.runtime.trust_can_change_now()),
        )
        .await;
    // The component's one call was refused by the test's handler, so the
    // start ends in that error: everything before it passed.
    assert_eq!(result.unwrap_err().code(), "bundle_start_failed");
    assert_eq!(during_walks, [false, false, false]);
    assert_eq!(*during_run.lock().unwrap(), [Some(true)]);
    assert!(home.runtime.trust_can_change_now());

    // A start that is refused part-way lets its reading go too.
    let missing = manifest_pinning("lonely", &[("gone", crate::bundle_admission::tests::CID_A)]);
    let missing = home.plant_slot("lonely", &missing, &quiet_component(), &publisher);
    assert_eq!(code(home.run(&missing, None).await), "bundle_missing");
    assert!(home.runtime.trust_can_change_now());
}

/// C-external. A requirement of kind `external` names a host dependency,
/// not a bundle. The manifest type refuses one on an app capsule, and a start
/// by CID takes only app components: so no bundle that starts by CID has one,
/// and this start needs no rule for who serves it. Staging refuses such a
/// bundle, so the slot is written here by hand.
#[tokio::test]
async fn an_external_requirement_is_refused_at_a_start_by_cid() {
    let publisher = key(72);
    let home = Home::trusting(&[&publisher]).await;
    let folder = home.bundle("plain", &manifest("plain"), &quiet_component());
    let cid = home.stage(&folder, &publisher).await;
    let external = serde_json::json!([{"name": "did-provider", "kind": "external"}]);
    let external = manifest_with("plain", "requires", external);
    home.overwrite(&cid, "capsule.json", external.as_bytes());
    let refusal = home.run(&cid, None).await.unwrap_err();
    assert_eq!(refusal.code(), "bundle_walk_manifest_invalid");
    assert!(
        refusal
            .to_string()
            .contains("app capsules cannot require external host dependencies"),
        "{refusal}"
    );
}

/// A-wide. An ask that covers a whole scheme is refused at a start by CID,
/// however it is spelled; an ask that names something under its scheme is
/// taken. Judged as the bridge reads a pattern, so the spellings the bridge
/// would fold into `scheme://*` are refused with it.
#[tokio::test]
async fn an_ask_that_covers_a_whole_scheme_is_refused_at_a_start_by_cid() {
    let publisher = key(73);
    let home = Home::trusting(&[&publisher]).await;
    let asking = |resource: &str| {
        let asks = serde_json::json!([
            {"resource": "elastos://test/bus/probe", "actions": ["read"]},
            {"resource": resource, "actions": ["read"]}
        ]);
        manifest_with("asking", "asks", asks)
    };
    for wide in [
        "elastos://*",
        "elastos:///*",
        "elastos://./*",
        "localhost://*",
    ] {
        let cid = home
            .staged("wide", &asking(wide), &quiet_component(), &publisher)
            .await;
        let refusal = home.run(&cid, None).await.unwrap_err();
        assert_eq!(refusal, BundleRefusal::AskTooWide(wide.into()), "{wide}");
        assert_eq!(
            refusal.to_string(),
            format!("bundle_ask_too_wide: the ask for {wide:?} covers a whole scheme")
        );
    }
    // A name that only looks like a service is refused too.
    for odd in [
        "elastos://Did/*",
        "elastos://PEER/*",
        "elastos://d\u{131}d/*",
        "elastos://localhost/*",
        "elastos://localhost://did/*",
        "localhost://elastos/*",
        "elastos://./did/*",
        "elastos://did/./*",
        "elastos://did//*",
        "elastos://did/../*",
        "elastos://did/*?x",
        "localhost://localhost:did/*",
        "localhost://DID/*",
        "localhost://System/*",
        "localhost://users/*",
    ] {
        let cid = home
            .staged("odd", &asking(odd), &quiet_component(), &publisher)
            .await;
        let refusal = home.run(&cid, None).await.unwrap_err();
        assert_eq!(refusal.code(), "bundle_manifest_invalid", "{odd}");
    }
    for named in [
        "elastos://did/*",
        "localhost://did/*",
        "elastos://a",
        "elastos://QmYwAPJzv5CZsnA625s3Xf2nemtYgPpHdWEz79ojWnPbdG/*",
        "elastos://launch/content/*",
        "localhost://Users/self/Documents/*",
    ] {
        let cid = home
            .staged("named", &asking(named), &quiet_component(), &publisher)
            .await;
        assert_eq!(home.run(&cid, None).await.unwrap().0, "asking", "{named}");
    }
}

/// C-fresh. A start by CID never hands the start to a capsule that is
/// already there: two starts of one CID are two instances, each under an id
/// of its own.
#[tokio::test]
async fn two_starts_of_one_cid_are_two_instances() {
    let publisher = key(74);
    let home = Home::trusting(&[&publisher]).await;
    let cid = home
        .staged("twice", &manifest("twice"), &quiet_component(), &publisher)
        .await;
    let data = home.data();
    let start = || home.runtime.run_by_bundle(&data, &cid, Vec::new(), None);
    let (first, _) = start().await.unwrap();
    let (second, _) = start().await.unwrap();
    assert_ne!(first.id.0, second.id.0);
}

/// A content manifest that pins `pins`, and a page manifest that pins `pins`:
/// each with the one file `ENTRYPOINT` as its entrypoint, which for them is
/// bytes to show and never code.
fn content_manifest(name: &str, pins: &[(&str, &str)]) -> serde_json::Value {
    let pin = |(name, cid): &(&str, &str)| serde_json::json!({"name": name, "kind": "capsule", "cid": cid});
    serde_json::json!({
        "schema": "elastos.capsule/v1", "name": name, "version": "0.1.0",
        "role": "content", "type": "data", "entrypoint": ENTRYPOINT,
        "requires": pins.iter().map(pin).collect::<Vec<_>>()
    })
}

fn page_manifest(name: &str, pins: &[(&str, &str)]) -> serde_json::Value {
    let mut page = content_manifest(name, pins);
    for (key, value) in [
        ("role", "viewer"),
        ("type", "wasm"),
        ("runtime_abi", "elastos.runtime-projection/v1"),
        ("bus_contract", "elastos.runtime-projection/v1"),
        ("execution", "web-projection"),
    ] {
        page[key] = value.into();
    }
    page["projections"] = serde_json::json!(["web"]);
    page
}

/// A program that runs under content keeps to the folder of its own publisher.
/// The content's publisher only names the program. If that decided the folder,
/// it could choose whose saved data a program of another publisher gets.
#[tokio::test]
async fn a_program_under_content_is_its_own_publishers_app() {
    let (of_content, of_page, of_core) = (key(80), key(81), key(82));
    let home = Home::trusting(&[&of_content, &of_page, &of_core]).await;
    let picture = b"not code: the bytes of a picture".to_vec();
    let asks = serde_json::json!([
        {"resource": "localhost://Users/self/.AppData/core/*", "actions": ["read"]}
    ]);
    let core = manifest_with("core", "asks", asks);
    let core = home
        .staged("core", &core, &calling_component(), &of_core)
        .await;
    let page = page_manifest("page", &[("core", &core)]).to_string();
    let page = home.staged("page", &page, &picture, &of_page).await;
    let content = content_manifest("pictures", &[("page", &page)]).to_string();
    let content = home
        .staged("pictures", &content, &picture, &of_content)
        .await;

    let seen = Arc::new(Mutex::new(Vec::new()));
    let (apps, runtime) = (seen.clone(), Arc::downgrade(&home.runtime));
    home.runtime
        .set_bridge_hostcall(Arc::new(move |_line, capsule_id, _principal| {
            let app = runtime
                .upgrade()
                .and_then(|it| it.bundle_app_of(capsule_id));
            apps.lock().unwrap().push((capsule_id.to_string(), app));
            Err("seen".to_string())
        }));
    let own = crate::app_data::AppData::new(&did(&of_core.verifying_key()), "core");
    // Opened under the content, and started by its own CID.
    for asked in [&content, &core] {
        home.run(asked, Some(PERSON)).await.unwrap_err();
        let (id, app) = seen.lock().unwrap().pop().expect("the program called");
        assert_eq!(app.as_ref(), Some(&own), "{asked}");
        assert!(home.runtime.bundle_app_of(&id).is_none(), "left after");
    }
}

/// K-launch. Content named by its CID starts its viewer's one program. The
/// content pins a page, the page pins a program, its core; each is staged
/// under a publisher of its own and walked once, in that order; the core is
/// what runs, under its own asks, and the content and the page get no
/// instance. The signer reported is the content's. A core without asks is
/// sealed there as anywhere. A program the core pins is checked like any
/// pinned program.
#[tokio::test]
async fn content_named_by_cid_starts_its_viewers_one_program() {
    let (of_content, of_page, of_core) = (key(80), key(81), key(82));
    let home = Home::trusting(&[&of_content, &of_page, &of_core]).await;
    let picture = b"not code: the bytes of a picture".to_vec();
    let asks = serde_json::json!([{"resource": "elastos://test/bus/probe", "actions": ["read"]}]);
    let helper = home
        .staged("helper", &manifest("helper"), &quiet_component(), &of_core)
        .await;
    let mut core: serde_json::Value =
        serde_json::from_str(&manifest_pinning("core", &[("helper", &helper)])).unwrap();
    core["asks"] = asks;
    let core = home
        .staged("core", &core.to_string(), &calling_component(), &of_core)
        .await;
    let page = page_manifest("page", &[("core", &core)]).to_string();
    let page = home.staged("page", &page, &picture, &of_page).await;
    let content = content_manifest("pictures", &[("page", &page)]).to_string();
    let content = home
        .staged("pictures", &content, &picture, &of_content)
        .await;

    let (ran, walked) = home
        .run_watched(&content, Some(PERSON), BUNDLE_WALK_BUDGET)
        .await;
    // The core ran and made its one call, which this Home's handler refuses.
    assert_eq!(ran.unwrap_err().code(), "bundle_start_failed");
    assert_eq!(
        walked.iter().collect::<Vec<_>>(),
        [&content, &page, &core, &helper]
    );
    let calls = home.calls();
    assert_eq!(calls.len(), 1, "one instance ran, and it called once");
    assert_eq!(calls[0].1.as_deref(), Some(PERSON));
    assert_eq!(
        calls[0].2,
        Some(vec!["elastos://test/bus/probe [read]".to_string()]),
        "the core runs under its own asks"
    );
    assert!(home.runtime.list_capsules().await.is_empty());

    // The same closure with a quiet core that asks for nothing: it starts,
    // sealed, and ends well; what is reported is the core's name and the
    // content's signer.
    let quiet = home
        .staged("core", &manifest("core"), &quiet_component(), &of_core)
        .await;
    let page = page_manifest("page", &[("core", &quiet)]).to_string();
    let page = home.staged("page", &page, &picture, &of_page).await;
    let content = content_manifest("pictures", &[("page", &page)]).to_string();
    let content = home
        .staged("pictures", &content, &picture, &of_content)
        .await;
    assert_eq!(
        home.run(&content, Some(PERSON)).await.unwrap(),
        ("core".to_string(), did(&of_content.verifying_key()))
    );
    assert_eq!(home.calls().len(), 1, "no further call");

    // Each of the three is held to its own publisher: with one of the three
    // keys no longer trusted, the bundle that key signed is refused, under
    // its requirement's name when it is a pinned one.
    for (trusted, refused_under) in [
        ([&of_page, &of_core], None),
        ([&of_content, &of_core], Some("page")),
        ([&of_content, &of_page], Some("core")),
    ] {
        home.trust(&trusted).await;
        let refusal = home.run(&content, None).await.unwrap_err();
        assert_eq!(refusal.code(), "bundle_signature_not_accepted", "{refusal}");
        match (&refusal, refused_under) {
            (BundleRefusal::Requirement { name, .. }, Some(under)) => assert_eq!(name, under),
            (BundleRefusal::Requirement { .. }, None) => panic!("{refusal}"),
            (_, under) => assert_eq!(under, None, "{refusal}"),
        }
    }
    home.trust(&[&of_content, &of_page, &of_core]).await;

    // A wrong CID at any of the three: one byte of the staged file changed.
    for (cid, under_name) in [
        (&content, None),
        (&page, Some("page")),
        (&quiet, Some("core")),
    ] {
        let before = fs::read(home.slot_file(cid, ENTRYPOINT)).unwrap();
        let mut changed = before.clone();
        changed.push(b'x');
        home.overwrite(cid, ENTRYPOINT, &changed);
        let refusal = home.run(&content, None).await.unwrap_err();
        assert_eq!(refusal.code(), "bundle_cid_mismatch", "{refusal}");
        let named = matches!(&refusal, BundleRefusal::Requirement { name, .. } if Some(name.as_str()) == under_name);
        assert_eq!(named, under_name.is_some(), "{refusal}");
        home.overwrite(cid, ENTRYPOINT, &before);
    }
    assert_eq!(home.run(&content, None).await.unwrap().0, "core");
}

/// K-places. Each kind has its places and no other. Content pins exactly
/// one bundle and that is a page; a page pins exactly one bundle and that is
/// a program; a page is not started by its own CID; under a program only
/// programs sit (content pinned by a program is a shape this start does not
/// take). Content is passive, an ask included; a page asks for nothing and
/// holds no key outside the list.
#[tokio::test]
async fn each_kind_of_bundle_has_its_places_and_no_other() {
    let publisher = key(83);
    let home = Home::trusting(&[&publisher]).await;
    let (quiet, bytes) = (quiet_component(), b"bytes to show".to_vec());
    let program = home
        .staged("core", &manifest("core"), &quiet, &publisher)
        .await;
    let other = home
        .staged("other", &manifest("other"), &quiet, &publisher)
        .await;
    let staged = |name: &'static str, manifest: serde_json::Value| {
        let (home, bytes, publisher) = (&home, &bytes, &publisher);
        async move {
            home.staged(name, &manifest.to_string(), bytes, publisher)
                .await
        }
    };
    let page = staged("page", page_manifest("page", &[("core", &program)])).await;
    let content = staged("pictures", content_manifest("pictures", &[("page", &page)])).await;
    assert_eq!(home.run(&content, None).await.unwrap().0, "core");

    // Content: exactly one pin, refused before anything below it is read.
    for (pins, count) in [
        (vec![], 0),
        (vec![("page", page.as_str()), ("core", program.as_str())], 2),
    ] {
        let cid = staged("lonely", content_manifest("lonely", &pins)).await;
        let (result, walked) = home.run_watched(&cid, None, BUNDLE_WALK_BUDGET).await;
        assert_eq!(
            result.unwrap_err(),
            BundleRefusal::ContentRequiresInvalid(count)
        );
        assert_eq!(walked, [cid.as_str()]);
    }
    // Content: what it pins is a page.
    for (name, pinned, found) in [
        ("core", &program, "a program"),
        ("pictures", &content, "content"),
    ] {
        let cid = staged("odd", content_manifest("odd", &[(name, pinned)])).await;
        assert_eq!(
            home.run(&cid, None).await.unwrap_err().to_string(),
            format!("bundle_member_kind_refused: {found} is pinned where a page must be (requirement {name})")
        );
    }
    // Content is passive.
    let ask = serde_json::json!([{"resource": "elastos://did/*", "actions": ["read"]}]);
    for (key, value, field) in [
        ("asks", ask.clone(), "asks"),
        ("execution", serde_json::json!("data"), "execution"),
    ] {
        let mut active = content_manifest("active", &[("page", &page)]);
        active[key] = value;
        let cid = staged("active", active).await;
        assert_eq!(
            home.run(&cid, None).await.unwrap_err(),
            BundleRefusal::ContentNotPassive(field.into()),
            "{key}"
        );
    }

    // A page: not by its own CID.
    assert_eq!(
        home.run(&page, None).await.unwrap_err().to_string(),
        "bundle_member_kind_refused: a page is not started by its own CID"
    );
    // A page: exactly one pin, and it is a program.
    let over = |page: String, exceeds_stage_depth: bool| {
        let (home, staged, bytes, publisher) = (&home, &staged, &bytes, &publisher);
        async move {
            let manifest = content_manifest("over", &[("page", &page)]);
            let cid = if exceeds_stage_depth {
                home.plant_slot("over", &manifest.to_string(), bytes, publisher)
            } else {
                staged("over", manifest).await
            };
            home.run(&cid, None).await.unwrap_err().to_string()
        }
    };
    for (pins, count) in [
        (vec![], 0),
        (
            vec![("core", program.as_str()), ("other", other.as_str())],
            2,
        ),
    ] {
        let page = staged("page", page_manifest("page", &pins)).await;
        assert_eq!(
            over(page, false).await,
            format!("bundle_viewer_core_invalid: the viewer pins {count} bundles, not its one program (requirement page)")
        );
    }
    for (name, pinned, found) in [("pictures", &content, "content"), ("page", &page, "a page")] {
        let outer = staged("page", page_manifest("page", &[(name, pinned)])).await;
        // The outer page pinning content also puts its core at depth five.
        // Plant that outer root so start can report the earlier kind error.
        let refusal = over(outer, name == "pictures").await;
        let expected = format!("bundle_viewer_core_invalid: the viewer pins {found}, not a program (requirement {name})");
        assert!(refusal.starts_with(&expected), "{refusal}");
    }
    // A page: no asks, and no key outside the list.
    let interface = serde_json::json!([{
        "id": "elastos.photos.viewer", "version": "0.1.0",
        "methods": [{
            "id": "playlist.show", "description": "show", "risk": "read",
            "approval": "runtime_policy", "audit": "event", "operation": "show",
            "resource": "localhost://Users/self/.AppData/App/photo-viewer/playlist.json"
        }]
    }]);
    for (key, value) in [("asks", ask), ("interfaces", interface)] {
        let mut asking = page_manifest("page", &[("core", &program)]);
        asking[key] = value;
        let refusal = over(staged("page", asking).await, false).await;
        assert_eq!(
            refusal,
            format!("bundle_manifest_field_refused: {key} (requirement page)")
        );
    }

    // Under a program only programs sit. Content pinned by a program is a
    // shape this start does not take; so is a page.
    for (name, pinned, found) in [("pictures", &content, "content"), ("page", &page, "a page")] {
        let root = manifest_pinning("root", &[(name, pinned)]);
        let cid = home.staged("root", &root, &quiet, &publisher).await;
        assert_eq!(
            home.run(&cid, None).await.unwrap_err().to_string(),
            format!("bundle_member_kind_refused: {found} is pinned where a program must be (requirement {name})")
        );
    }
}

/// L-held. While the program of a content launch runs, the Runtime holds
/// that launch's content for the program's own capsule id: every file the
/// walk read from the content bundle, by its path, and nothing of the page
/// or of the program. It is held for no one else and not kept afterwards. A
/// program started by its own CID has none.
#[tokio::test]
async fn the_content_of_a_launch_is_held_for_its_program_while_it_runs() {
    let publisher = key(84);
    let home = Home::trusting(&[&publisher]).await;
    let asks = serde_json::json!([{"resource": "elastos://test/bus/probe", "actions": ["read"]}]);
    let core = manifest_with("core", "asks", asks);
    let core = home
        .staged("core", &core, &calling_component(), &publisher)
        .await;
    let page = page_manifest("page", &[("core", &core)]).to_string();
    let page = home.staged("page", &page, b"a page", &publisher).await;
    let content = content_manifest("pictures", &[("page", &page)]).to_string();
    let content = home
        .staged("pictures", &content, b"a picture", &publisher)
        .await;

    // Asked from inside the bridge handler, which the core reaches because
    // it has asks: what is held for the caller, and for another id.
    type Seen = (String, Option<Vec<String>>, Option<Vec<String>>);
    let seen: Arc<Mutex<Vec<Seen>>> = Arc::default();
    let (record, runtime) = (seen.clone(), Arc::downgrade(&home.runtime));
    home.runtime
        .set_bridge_hostcall(Arc::new(move |_line, capsule, _principal| {
            let runtime = runtime.upgrade().expect("the Home");
            let (own, other) = (
                runtime.launch_paths_of(capsule),
                runtime.launch_paths_of("another"),
            );
            record
                .lock()
                .unwrap()
                .push((capsule.to_string(), own, other));
            Err("the test's bridge handler was reached".to_string())
        }));

    let refusal = home.run(&content, Some(PERSON)).await.unwrap_err();
    assert_eq!(refusal.code(), "bundle_start_failed", "{refusal}");
    let held = seen.lock().unwrap().clone();
    assert_eq!(held.len(), 1);
    let (capsule, own, other) = &held[0];
    let files = vec![ENTRYPOINT.to_string(), "capsule.json".to_string()];
    assert_eq!(own.as_ref(), Some(&files));
    assert_eq!(other, &None);
    assert_eq!(home.runtime.launch_paths_of(capsule), None, "not kept");

    // The same program started by its own CID: no content is held for it.
    let refusal = home.run(&core, Some(PERSON)).await.unwrap_err();
    assert_eq!(refusal.code(), "bundle_start_failed", "{refusal}");
    let held = seen.lock().unwrap().clone();
    assert_eq!(held.len(), 2);
    assert_eq!(held[1].1, None);
}

/// L-long. A content whose listing would be longer than a launch serves is
/// refused at the start, by name, before anything it pins is read. Here: 700
/// empty files, each under a path about four hundred bytes long (a whole
/// path must stay under what the file system allows).
#[tokio::test]
async fn content_whose_listing_is_too_long_is_refused_at_the_start() {
    let publisher = key(85);
    let home = Home::trusting(&[&publisher]).await;
    let core = home
        .staged("core", &manifest("core"), &quiet_component(), &publisher)
        .await;
    let page = page_manifest("page", &[("core", &core)]).to_string();
    let page = home.staged("page", &page, b"a page", &publisher).await;
    let manifest = content_manifest("long", &[("page", &page)]).to_string();
    let folder = home.bundle("long", &manifest, b"a picture");
    let deep = (0..2).fold(folder.clone(), |at, _| at.join("d".repeat(200)));
    fs::create_dir_all(&deep).unwrap();
    for file in 0..700 {
        fs::write(deep.join(format!("{file:03}")), b"").unwrap();
    }
    let content = home.stage(&folder, &publisher).await;
    let (result, walked) = home.run_watched(&content, None, BUNDLE_WALK_BUDGET).await;
    let refusal = result.unwrap_err();
    assert_eq!(
        refusal.code(),
        "bundle_content_listing_too_long",
        "{refusal}"
    );
    assert!(
        matches!(refusal, BundleRefusal::ContentListingTooLong(bytes) if bytes > 256 * 1024),
        "{refusal}"
    );
    assert_eq!(walked, [content.as_str()]);
}

/// L-cancel. A start that is cancelled while its program runs takes the
/// launch's content away at once. The program here is held inside its one
/// call to the bridge; the start is cancelled there; the content is gone
/// before the call returns, so the program, still running, finds none when
/// it looks again, and none is kept.
#[tokio::test]
async fn a_cancelled_start_takes_the_launchs_content_away() {
    let publisher = key(86);
    let home = Home::trusting(&[&publisher]).await;
    let asks = serde_json::json!([{"resource": "elastos://test/bus/probe", "actions": ["read"]}]);
    let core = manifest_with("core", "asks", asks);
    let core = home
        .staged("core", &core, &calling_component(), &publisher)
        .await;
    let page = page_manifest("page", &[("core", &core)]).to_string();
    let page = home.staged("page", &page, b"a page", &publisher).await;
    let content = content_manifest("pictures", &[("page", &page)]).to_string();
    let content = home
        .staged("pictures", &content, b"a picture", &publisher)
        .await;

    let (called, on_call) = std::sync::mpsc::channel::<String>();
    let (release, released) = std::sync::mpsc::channel::<()>();
    let released = Mutex::new(released);
    let looked: Arc<Mutex<Vec<Option<Vec<String>>>>> = Arc::default();
    let (record, runtime) = (looked.clone(), Arc::downgrade(&home.runtime));
    home.runtime
        .set_bridge_hostcall(Arc::new(move |_line, capsule, _principal| {
            let runtime = runtime.upgrade().expect("the Home");
            record
                .lock()
                .unwrap()
                .push(runtime.launch_paths_of(capsule));
            called.send(capsule.to_string()).unwrap();
            // Held here, inside the program's call, until the test says.
            released.lock().unwrap().recv().unwrap();
            record
                .lock()
                .unwrap()
                .push(runtime.launch_paths_of(capsule));
            Err("the test's bridge handler was reached".to_string())
        }));

    let (runtime, data) = (home.runtime.clone(), home.data());
    let start = tokio::spawn(async move {
        let person = Some(PERSON.to_string());
        let started = runtime.run_by_bundle(&data, &content, Vec::new(), person);
        started.await.map(|_| ())
    });
    let capsule = tokio::task::spawn_blocking(move || on_call.recv().unwrap())
        .await
        .unwrap();
    let files = vec![ENTRYPOINT.to_string(), "capsule.json".to_string()];
    assert_eq!(home.runtime.launch_paths_of(&capsule), Some(files.clone()));

    start.abort();
    assert!(start.await.unwrap_err().is_cancelled());
    assert_eq!(
        home.runtime.launch_paths_of(&capsule),
        None,
        "taken away at the cancel"
    );

    release.send(()).unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while looked.lock().unwrap().len() < 2 && std::time::Instant::now() < deadline {
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert_eq!(*looked.lock().unwrap(), [Some(files), None]);
}

/// A photo set as the start tests stage one: content pinning a page pinning a
/// quiet core that asks for nothing, so the start ends well. Returns the
/// content's CID and its manifest's text.
async fn staged_quiet_set(home: &Home, publisher: &SigningKey, picture: &[u8]) -> (String, String) {
    let core = home
        .staged("core", &manifest("core"), &quiet_component(), publisher)
        .await;
    let page = page_manifest("page", &[("core", &core)]).to_string();
    let page = home.staged("page", &page, b"a page", publisher).await;
    let content = content_manifest("pictures", &[("page", &page)]).to_string();
    let cid = home.staged("pictures", &content, picture, publisher).await;
    (cid, content)
}

/// D1a-keep. A launch opened for its page is kept after its start is over,
/// under an id of its own, for the person who opened it and the page the
/// content pins; it is read for them only, one output name or one content
/// file at a time, and for nobody else: another person, another page, an id
/// that is not kept. The program's own hold ended with its start.
#[tokio::test]
async fn a_launch_opened_for_its_page_is_kept_and_read_for_that_person_and_page() {
    let publisher = key(90);
    let home = Home::trusting(&[&publisher]).await;
    let picture = b"the bytes of a picture".to_vec();
    let (cid, content) = staged_quiet_set(&home, &publisher, &picture).await;

    let opened = home
        .runtime
        .open_for_page(&home.data(), &cid, PERSON)
        .await
        .unwrap();
    assert_eq!(opened.page, "page");
    assert_eq!(opened.id.len(), 32);
    assert_eq!(home.runtime.kept_launch_count(), 1);
    home.runtime
        .write_kept_output(&opened.id, "playlist.json", b"{\"items\":[]}");

    let read = |id: &str, person: &str, page: &str, what| {
        home.runtime.read_kept_launch(id, person, page, what)
    };
    use crate::page_launch::KeptRead::{Content, Output};
    assert_eq!(
        read(&opened.id, PERSON, "page", Content(ENTRYPOINT)),
        Some(picture.clone())
    );
    assert_eq!(
        read(&opened.id, PERSON, "page", Content("capsule.json")),
        Some(content.into_bytes())
    );
    assert_eq!(
        read(&opened.id, PERSON, "page", Output("playlist.json")),
        Some(b"{\"items\":[]}".to_vec())
    );
    assert_eq!(read(&opened.id, PERSON, "page", Output("other.json")), None);
    assert_eq!(
        read(&opened.id, PERSON, "page", Content("images/none.png")),
        None
    );
    assert_eq!(
        read(
            &opened.id,
            "person:local:another",
            "page",
            Content(ENTRYPOINT)
        ),
        None
    );
    assert_eq!(
        read(&opened.id, PERSON, "another-page", Content(ENTRYPOINT)),
        None
    );
    assert_eq!(
        read(&"0".repeat(32), PERSON, "page", Content(ENTRYPOINT)),
        None
    );
    assert!(home.runtime.list_capsules().await.is_empty());
}

/// D1a-paths. A content file is read at a plain path only, looked up as text:
/// the bare name (the listing), a leading `/`, an empty, `.` or `..` part and a
/// backslash are refused; an output name with a `/` is refused.
#[tokio::test]
async fn a_kept_launch_is_read_at_plain_paths_only() {
    let publisher = key(91);
    let home = Home::trusting(&[&publisher]).await;
    let (cid, _) = staged_quiet_set(&home, &publisher, b"a picture").await;
    let opened = home
        .runtime
        .open_for_page(&home.data(), &cid, PERSON)
        .await
        .unwrap();
    use crate::page_launch::KeptRead::{Content, Output};
    let read = |what| {
        home.runtime
            .read_kept_launch(&opened.id, PERSON, "page", what)
    };
    assert!(read(Content(ENTRYPOINT)).is_some(), "the control");
    for path in [
        "",
        "/capsule.json",
        "./capsule.json",
        "x/../capsule.json",
        "..",
        "a//capsule.json",
        "capsule.json/",
        "a\\capsule.json",
    ] {
        assert_eq!(read(Content(path)), None, "{path:?}");
    }
    home.runtime
        .write_kept_output(&opened.id, "playlist.json", b"[]");
    assert!(read(Output("playlist.json")).is_some(), "the control");
    for name in ["../playlist.json", "x/playlist.json", "/playlist.json"] {
        assert_eq!(read(Output(name)), None, "{name:?}");
    }
    for (path, plain) in [
        ("a", true),
        ("images/01.png", true),
        ("", false),
        ("/a", false),
        ("a/./b", false),
        ("a/../b", false),
        ("..", false),
        ("a//b", false),
        ("a/", false),
        ("a\\b", false),
    ] {
        assert_eq!(
            crate::page_launch::plain_content_path(path),
            plain,
            "{path:?}"
        );
    }
}

/// D1a-bounds. One person keeps at most eight launches: the ninth open is
/// refused before anything runs, and nothing kept is dropped for it; another
/// person still opens. A kept launch goes when its time is up, and then reads
/// as nothing and frees its place.
#[tokio::test]
async fn a_person_keeps_eight_launches_and_each_goes_when_its_time_is_up() {
    let publisher = key(92);
    let home = Home::trusting(&[&publisher]).await;
    let (cid, _) = staged_quiet_set(&home, &publisher, b"a picture").await;
    let data = home.data();
    let open = |person: &'static str| home.runtime.open_for_page(&data, &cid, person);
    let mut ids = Vec::new();
    for _ in 0..crate::page_launch::KEPT_PER_PRINCIPAL {
        ids.push(open(PERSON).await.unwrap().id);
    }
    let ninth = open(PERSON).await.unwrap_err();
    assert!(
        matches!(ninth, crate::page_launch::OpenRefusal::TooManyOpen),
        "{ninth:?}"
    );
    // Refused before the start: even a CID that would be refused by the
    // start is answered as the ninth.
    let ninth = home
        .runtime
        .open_for_page(&data, "not-a-cid", PERSON)
        .await
        .unwrap_err();
    assert!(
        matches!(ninth, crate::page_launch::OpenRefusal::TooManyOpen),
        "{ninth:?}"
    );
    assert_eq!(home.runtime.kept_launch_count(), 8);
    open("person:local:another").await.unwrap();
    assert_eq!(home.runtime.kept_launch_count(), 9);

    home.runtime.expire_kept_launches();
    use crate::page_launch::KeptRead::Content;
    assert_eq!(
        home.runtime
            .read_kept_launch(&ids[0], PERSON, "page", Content(ENTRYPOINT)),
        None
    );
    assert_eq!(home.runtime.kept_launch_count(), 0);
    open(PERSON).await.unwrap();
}

/// D1a-what. Only content is kept for a page: a program started by its own
/// CID is refused as not content, and a start that is refused keeps nothing
/// and says why. No person: refused before anything runs.
#[tokio::test]
async fn only_a_started_content_is_kept_for_its_page() {
    let publisher = key(93);
    let home = Home::trusting(&[&publisher]).await;
    let program = home
        .staged("core", &manifest("core"), &quiet_component(), &publisher)
        .await;
    let open = |cid: String, person: &'static str| {
        let data = home.data();
        let runtime = home.runtime.clone();
        async move { runtime.open_for_page(&data, &cid, person).await }
    };
    let refusal = open(program, PERSON).await.unwrap_err();
    assert!(
        matches!(refusal, crate::page_launch::OpenRefusal::NotContent),
        "{refusal:?}"
    );
    let refusal = open("not-a-cid".to_string(), PERSON).await.unwrap_err();
    assert!(
        matches!(&refusal, crate::page_launch::OpenRefusal::Start(start) if start.code() == "bundle_cid_form_invalid"),
        "{refusal:?}"
    );
    let (cid, _) = staged_quiet_set(&home, &publisher, b"a picture").await;
    let refusal = open(cid, " ").await.unwrap_err();
    assert!(
        matches!(refusal, crate::page_launch::OpenRefusal::NoPrincipal),
        "{refusal:?}"
    );
    assert_eq!(home.runtime.kept_launch_count(), 0);
}

/// D1a-api. Through the Runtime API: the person's Home token opens the
/// content by its CID; the page's own token, bound to that launch with that
/// page as its executable, reads the output and a file, never to be stored.
/// Anything else alike is `not_found`: no token, the person's Home token, a
/// page token bound to another launch or naming another page, a path that is
/// not plain, an id that is not kept. A program, not content, is not opened.
/// (The routes sit behind the shell-only layers in `api/server.rs`.)
#[cfg(unix)]
#[tokio::test]
async fn the_runtime_api_opens_and_reads_a_kept_launch_by_the_pages_token() {
    use crate::api::routes::kept_launch_test_tokens as tokens;
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use axum::routing::{get, post};
    use tower::ServiceExt;
    let publisher = key(94);
    let home = Home::trusting(&[&publisher]).await;
    let (cid, _) = staged_quiet_set(&home, &publisher, b"a picture").await;
    let data = home.data();
    let app = axum::Router::new()
        .route("/api/launch/open", post(crate::api::routes::open_launch))
        .route(
            "/api/launch/:id/output/:name",
            get(crate::api::routes::kept_launch_output),
        )
        .route(
            "/api/launch/:id/content/*path",
            get(crate::api::routes::kept_launch_content),
        )
        .layer(axum::Extension(Some(data.clone())))
        .layer(axum::Extension(home.runtime.clone()));
    let send = |request: Request<Body>| {
        let app = app.clone();
        async move {
            let answer = app.oneshot(request).await.unwrap();
            let status = answer.status();
            let store = answer.headers().get("cache-control").cloned();
            let body = axum::body::to_bytes(answer.into_body(), usize::MAX)
                .await
                .unwrap();
            (status, store, body.to_vec())
        }
    };
    let open = |cid: &str, token: Option<String>| {
        let mut request = Request::builder()
            .method("POST")
            .uri("/api/launch/open")
            .header("content-type", "application/json");
        if let Some(token) = token {
            request = request.header("x-elastos-home-token", token);
        }
        request
            .body(Body::from(serde_json::json!({"cid": cid}).to_string()))
            .unwrap()
    };
    let (status, _, _) = send(open(&cid, None)).await;
    assert_eq!(
        status,
        StatusCode::UNAUTHORIZED,
        "no Home token, nothing opened"
    );
    assert_eq!(home.runtime.kept_launch_count(), 0);
    let (status, _, body) = send(open(&cid, Some(tokens::shell(&data)))).await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    let opened: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let (id, page) = (
        opened["id"].as_str().unwrap(),
        opened["page"].as_str().unwrap(),
    );
    assert_eq!(page, "page");
    let binding = home.runtime.kept_launch_binding(id).unwrap();
    home.runtime.write_kept_output(id, "playlist.json", b"[1]");

    let read = |uri: String, token: Option<String>| {
        let mut request = Request::builder().uri(uri);
        if let Some(token) = token {
            request = request.header("x-elastos-home-token", token);
        }
        request.body(Body::empty()).unwrap()
    };
    let own = || {
        Some(tokens::page(
            &data,
            &format!("elastos://launch/{id}/pictures/{binding}"),
            "page",
        ))
    };
    let (status, store, body) = send(read(
        format!("/api/launch/{id}/output/playlist.json"),
        own(),
    ))
    .await;
    assert_eq!((status, body), (StatusCode::OK, b"[1]".to_vec()));
    assert_eq!(store.unwrap(), "no-store");
    let (status, _, body) = send(read(
        format!("/api/launch/{id}/content/{ENTRYPOINT}"),
        own(),
    ))
    .await;
    assert_eq!((status, body), (StatusCode::OK, b"a picture".to_vec()));

    let (status, _, body) = send(open(&cid, Some(tokens::shell(&data)))).await;
    assert_eq!(status, StatusCode::OK);
    let second: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let second_id = second["id"].as_str().unwrap();
    assert_ne!(id, second_id);
    let (status, _, body) = send(read(
        format!("/api/launch/{second_id}/content/{ENTRYPOINT}"),
        own(),
    ))
    .await;
    assert_eq!(
        (status, body),
        (
            StatusCode::FORBIDDEN,
            b"kept_launch_grant_mismatch".to_vec()
        )
    );
    let wrong_case = tokens::page(
        &data,
        &format!("elastos://launch/{id}/Pictures/{binding}"),
        "page",
    );
    let (status, _, body) = send(read(
        format!("/api/launch/{id}/content/{ENTRYPOINT}"),
        Some(wrong_case),
    ))
    .await;
    assert_eq!(
        (status, body),
        (
            StatusCode::FORBIDDEN,
            b"kept_launch_grant_mismatch".to_vec()
        )
    );

    let other = "0".repeat(32);
    let wrong_content = tokens::page(
        &data,
        &format!("elastos://launch/{id}/another-set/{binding}"),
        "page",
    );
    let (status, _, body) = send(read(
        format!("/api/launch/{id}/content/{ENTRYPOINT}"),
        Some(wrong_content),
    ))
    .await;
    assert_eq!(
        (status, body),
        (
            StatusCode::FORBIDDEN,
            b"kept_launch_grant_mismatch".to_vec()
        )
    );
    let wrong_launch = tokens::page(
        &data,
        &format!("elastos://launch/{other}/pictures/{binding}"),
        "page",
    );
    let (status, _, body) = send(read(
        format!("/api/launch/{id}/content/{ENTRYPOINT}"),
        Some(wrong_launch),
    ))
    .await;
    assert_eq!(
        (status, body),
        (
            StatusCode::FORBIDDEN,
            b"kept_launch_grant_mismatch".to_vec()
        )
    );
    for (uri, token) in [
        (format!("/api/launch/{id}/content/{ENTRYPOINT}"), None),
        (
            format!("/api/launch/{id}/content/{ENTRYPOINT}"),
            Some(tokens::home(&data)),
        ),
        (
            format!("/api/launch/{id}/content/{ENTRYPOINT}"),
            Some(tokens::page(
                &data,
                &format!("elastos://launch/{id}/pictures/{binding}"),
                "another-page",
            )),
        ),
        (
            format!("/api/launch/{id}/content/x%2F..%2Fcapsule.json"),
            own(),
        ),
        (format!("/api/launch/{id}/output/other.json"), own()),
        (format!("/api/launch/{other}/content/{ENTRYPOINT}"), own()),
    ] {
        let (status, _, body) = send(read(uri.clone(), token)).await;
        assert_eq!(
            (status, body),
            (StatusCode::NOT_FOUND, b"not_found".to_vec()),
            "{uri}"
        );
    }

    for name in ["pictures..backup", "pictures/backup"] {
        let token = tokens::page(
            &data,
            &format!("elastos://launch/{id}/{name}/{binding}"),
            "page",
        );
        let (status, _, _) = send(read(
            format!("/api/launch/{id}/content/{ENTRYPOINT}"),
            Some(token),
        ))
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{name}");
    }

    let old_token = own().unwrap();
    home.runtime.expire_kept_launches();
    let (status, _, body) = send(open(&cid, Some(tokens::shell(&data)))).await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    let reopened: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let new_id = reopened["id"].as_str().unwrap();
    home.runtime.reuse_kept_id_for_test(id, new_id, &binding);
    let new_binding = home.runtime.kept_launch_binding(id).unwrap();
    assert_ne!(binding, new_binding);
    let (status, _, body) = send(read(
        format!("/api/launch/{id}/content/{ENTRYPOINT}"),
        Some(old_token),
    ))
    .await;
    assert_eq!(
        (status, body),
        (
            StatusCode::FORBIDDEN,
            b"kept_launch_grant_mismatch".to_vec()
        )
    );
    let new_token = tokens::page(
        &data,
        &format!("elastos://launch/{id}/pictures/{new_binding}"),
        "page",
    );
    let (status, _, body) = send(read(
        format!("/api/launch/{id}/content/{ENTRYPOINT}"),
        Some(new_token),
    ))
    .await;
    assert_eq!((status, body), (StatusCode::OK, b"a picture".to_vec()));

    let program = home
        .staged("core", &manifest("core"), &quiet_component(), &publisher)
        .await;
    let (status, _, body) = send(open(&program, Some(tokens::shell(&data)))).await;
    assert_eq!(
        (status, body),
        (StatusCode::BAD_REQUEST, b"not_content".to_vec())
    );
    assert!(!tokens::person(&data).is_empty());
}

/// A lock forgets every launch that is kept for its page. An open whose start
/// still runs keeps its place, so the bound on such starts holds.
#[cfg(all(unix, feature = "passphrase-unlock"))]
#[tokio::test]
async fn a_home_lock_forgets_what_a_person_had_open() {
    use crate::page_launch::{take_place, KeptRead};
    let publisher = key(97);
    let home = Home::trusting(&[&publisher]).await;
    let (cid, _) = staged_quiet_set(&home, &publisher, b"a picture").await;
    let runtime = &home.runtime;
    let opened = runtime.open_for_page(&home.data(), &cid, PERSON).await;
    let opened = opened.unwrap();
    let _starting = take_place(&runtime.page_launches, PERSON).unwrap();
    runtime.serve_a_home_with_a_passphrase(&home.data());
    let read = || {
        let what = KeptRead::Content(ENTRYPOINT);
        runtime.read_kept_launch(&opened.id, PERSON, &opened.page, what)
    };
    assert!(read().is_some());
    assert!(runtime.lock_home_for_test().await);
    assert!(read().is_none());
    assert_eq!(runtime.kept_launch_count(), 1);
    let refused = runtime.open_for_page(&home.data(), &cid, PERSON).await;
    assert!(format!("{:?}", refused.err()).contains("home_locked"));
}

/// A lock that comes while a start by CID still reads its files. The program
/// never runs: it would have called the bridge.
#[cfg(all(unix, feature = "passphrase-unlock"))]
#[tokio::test]
async fn a_start_that_meets_a_home_lock_runs_nothing() {
    let publisher = key(98);
    let home = Home::trusting(&[&publisher]).await;
    let asks = serde_json::json!([{"resource": PROBE, "actions": ["read"]}]);
    let asking = manifest_with("asking", "asks", asks);
    let cid = home
        .staged("asking", &asking, &calling_component(), &publisher)
        .await;
    let data = home.data();
    home.runtime.serve_a_home_with_a_passphrase(&data);
    let _ = home.run(&cid, Some(PERSON)).await;
    assert_eq!(home.calls().len(), 1);
    let started = home.runtime.run_by_bundle_observed(
        &data,
        &cid,
        Vec::new(),
        Some(PERSON.to_string()),
        BUNDLE_WALK_BUDGET,
        |_| {
            crate::HomeKeyVault::lock(&data);
        },
    );
    let refusal = started.await.map(|_| ()).unwrap_err().to_string();
    assert!(refusal.contains("home_locked"), "{refusal}");
    assert_eq!(home.calls().len(), 1, "the program ran after the lock");
}

/// D1a-all. The Runtime keeps at most sixteen launches for everyone together:
/// two people fill it, a third person's open is refused as the Runtime's,
/// nothing kept is dropped for it, and when the time is up it opens.
#[tokio::test]
async fn the_runtime_keeps_sixteen_launches_for_everyone_together() {
    use crate::page_launch::{OpenRefusal, KEPT_IN_ALL, KEPT_PER_PRINCIPAL};
    let publisher = key(95);
    let home = Home::trusting(&[&publisher]).await;
    let (cid, _) = staged_quiet_set(&home, &publisher, b"a picture").await;
    let data = home.data();
    let open = |person: &'static str| home.runtime.open_for_page(&data, &cid, person);
    assert_eq!(KEPT_IN_ALL, 2 * KEPT_PER_PRINCIPAL);
    for person in [PERSON, "person:local:second"] {
        for _ in 0..KEPT_PER_PRINCIPAL {
            open(person).await.unwrap();
        }
    }
    let third = open("person:local:third").await.unwrap_err();
    assert!(matches!(third, OpenRefusal::TooManyInAll), "{third:?}");
    assert_eq!(home.runtime.kept_launch_count(), KEPT_IN_ALL);
    home.runtime.expire_kept_launches();
    open("person:local:third").await.unwrap();
}

/// D1a-place. An open takes its place before its start runs, and the place
/// counts at once: with eight places taken and no start run, the next open is
/// refused before its start (a CID the start would refuse is answered as the
/// ninth). A place no launch fills reads as nothing. A place is given back
/// when its start is refused or what started is not content, so failed opens
/// leave nothing behind. Nine opens at once keep exactly eight.
#[tokio::test]
async fn a_place_is_taken_before_the_start_and_given_back_when_no_launch_fills_it() {
    use crate::page_launch::{
        take_place, KeptRead, OpenRefusal, KEPT_PER_PRINCIPAL, OPENS_IN_FLIGHT,
    };
    let publisher = key(96);
    let home = Home::trusting(&[&publisher]).await;
    let (cid, _) = staged_quiet_set(&home, &publisher, b"a picture").await;
    let program = home
        .staged("core", &manifest("core"), &quiet_component(), &publisher)
        .await;
    let data = home.data();
    let runtime = &home.runtime;

    // Four launches kept, and four places taken by hand with no start run:
    // the person is full, and so are the opens in flight.
    for _ in 0..KEPT_PER_PRINCIPAL - OPENS_IN_FLIGHT {
        runtime.open_for_page(&data, &cid, PERSON).await.unwrap();
    }
    let places: Vec<_> = (0..OPENS_IN_FLIGHT)
        .map(|_| take_place(&runtime.page_launches, PERSON).unwrap())
        .collect();
    let refused = runtime
        .open_for_page(&data, "not-a-cid", PERSON)
        .await
        .unwrap_err();
    assert!(matches!(refused, OpenRefusal::TooManyOpen), "{refused:?}");
    // A place whose start is still running does not expire: only a filled
    // place does, 15 minutes after it was filled. The four kept launches go;
    // the four places stay, and the next open meets the opens in flight.
    runtime.expire_kept_launches();
    assert_eq!(
        runtime.kept_launch_count(),
        OPENS_IN_FLIGHT,
        "unfilled places do not expire"
    );
    let refused = runtime
        .open_for_page(&data, "not-a-cid", PERSON)
        .await
        .unwrap_err();
    assert!(
        matches!(refused, OpenRefusal::TooManyInFlight),
        "{refused:?}"
    );
    let (id, page) = (places[0].id().to_string(), "");
    assert_eq!(
        runtime.kept_launch_page(&id),
        None,
        "a place no launch fills"
    );
    assert_eq!(
        runtime.read_kept_launch(&id, PERSON, page, KeptRead::Content(ENTRYPOINT)),
        None
    );
    drop(places);
    assert_eq!(runtime.kept_launch_count(), 0, "the places went back");

    for _ in 0..3 * KEPT_PER_PRINCIPAL {
        let refused = runtime
            .open_for_page(&data, "not-a-cid", PERSON)
            .await
            .unwrap_err();
        assert!(matches!(refused, OpenRefusal::Start(_)), "{refused:?}");
        let refused = runtime
            .open_for_page(&data, &program, PERSON)
            .await
            .unwrap_err();
        assert!(matches!(refused, OpenRefusal::NotContent), "{refused:?}");
    }
    assert_eq!(runtime.kept_launch_count(), 0, "failed opens left nothing");

    let mut opens = tokio::task::JoinSet::new();
    for _ in 0..=KEPT_PER_PRINCIPAL {
        let (runtime, data, cid) = (runtime.clone(), data.clone(), cid.clone());
        opens.spawn(async move { runtime.open_for_page(&data, &cid, PERSON).await });
    }
    let opened: Vec<_> = opens.join_all().await;
    // However the nine interleave: at most eight are kept, each refusal is
    // the person's cap or the opens in flight, and what was answered as
    // kept is exactly what the table holds.
    let kept = opened.iter().filter(|open| open.is_ok()).count();
    assert!((1..=KEPT_PER_PRINCIPAL).contains(&kept), "{kept} kept");
    assert!(opened.iter().all(|open| matches!(
        open,
        Ok(_) | Err(OpenRefusal::TooManyOpen | OpenRefusal::TooManyInFlight)
    )));
    assert_eq!(runtime.kept_launch_count(), kept);
}

/// D1a-in-flight. At most four opens run their starts at once, for everyone
/// together: with four places taken by four people and no start back, a
/// fifth person's open is refused before its start, while a launch already
/// kept is still read; one place given back, the fifth person opens. (A start
/// that never comes back would hold its place like these: the cap bounds how
/// many places that can take.)
#[tokio::test]
async fn at_most_four_opens_run_their_starts_at_once() {
    use crate::page_launch::{take_place, KeptRead, OpenRefusal, OPENS_IN_FLIGHT};
    let publisher = key(97);
    let home = Home::trusting(&[&publisher]).await;
    let (cid, _) = staged_quiet_set(&home, &publisher, b"a picture").await;
    let data = home.data();
    let runtime = &home.runtime;
    let fifth = "person:local:fifth";
    let kept = runtime.open_for_page(&data, &cid, fifth).await.unwrap();

    let people = [
        "person:local:a",
        "person:local:b",
        "person:local:c",
        "person:local:d",
    ];
    assert_eq!(people.len(), OPENS_IN_FLIGHT);
    let mut places: Vec<_> = people
        .iter()
        .map(|person| take_place(&runtime.page_launches, person).unwrap())
        .collect();
    let refused = runtime.open_for_page(&data, &cid, fifth).await.unwrap_err();
    assert!(
        matches!(refused, OpenRefusal::TooManyInFlight),
        "{refused:?}"
    );
    let read = runtime.read_kept_launch(&kept.id, fifth, "page", KeptRead::Content(ENTRYPOINT));
    assert_eq!(
        read,
        Some(b"a picture".to_vec()),
        "a kept launch is still read"
    );

    places.pop();
    runtime.open_for_page(&data, &cid, fifth).await.unwrap();
    assert_eq!(runtime.kept_launch_count(), 2 + OPENS_IN_FLIGHT - 1);
}

/// D1a-dropped. A request dropped part way through its start (the caller gone)
/// does not give its place back early: the start runs on in the open's own
/// task, its place stays taken and counts among the opens in flight, so the
/// count never goes over four; the place goes back only when the start does.
#[tokio::test]
async fn a_dropped_open_keeps_its_place_until_its_start_returns() {
    use crate::page_launch::{take_place, OpenRefusal, OPENS_IN_FLIGHT};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;
    let publisher = key(98);
    let home = Home::trusting(&[&publisher]).await;
    let asks = serde_json::json!([{"resource": "elastos://test/bus/probe", "actions": ["read"]}]);
    let core = manifest_with("core", "asks", asks);
    let core = home
        .staged("core", &core, &calling_component(), &publisher)
        .await;
    let page = page_manifest("page", &[("core", &core)]).to_string();
    let page = home.staged("page", &page, b"a page", &publisher).await;
    let content = content_manifest("pictures", &[("page", &page)]).to_string();
    let cid = home
        .staged("pictures", &content, b"a picture", &publisher)
        .await;

    // The bridge's answer to the core's one call: held until the test lets
    // it go, and at most ten seconds, so a test that fails does not hang.
    let (release, held) = std::sync::mpsc::channel::<()>();
    let held = Mutex::new(held);
    let reached = Arc::new(AtomicBool::new(false));
    let seen = reached.clone();
    home.runtime
        .set_bridge_hostcall(Arc::new(move |_line, _capsule, _principal| {
            seen.store(true, Ordering::SeqCst);
            let _ = held.lock().unwrap().recv_timeout(Duration::from_secs(10));
            Err("the test's bridge handler let go".to_string())
        }));

    let data = home.data();
    let runtime = &home.runtime;
    // The request, dropped at the end of this block.
    {
        let open = runtime.open_for_page(&data, &cid, PERSON);
        tokio::pin!(open);
        let in_the_call = async {
            while !reached.load(Ordering::SeqCst) {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        tokio::select! {
            done = &mut open => panic!("the open ended before its call: {done:?}"),
            () = in_the_call => {}
        }
    }
    assert_eq!(runtime.kept_launch_count(), 1, "the place stays taken");
    let places: Vec<_> = (1..OPENS_IN_FLIGHT)
        .map(|n| take_place(&runtime.page_launches, &format!("person:local:{n}")).unwrap())
        .collect();
    let refused = take_place(&runtime.page_launches, "person:local:last").err();
    assert!(
        matches!(refused, Some(OpenRefusal::TooManyInFlight)),
        "{refused:?}"
    );

    release.send(()).unwrap();
    for _ in 0..1000 {
        if runtime.kept_launch_count() == places.len() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(
        runtime.kept_launch_count(),
        places.len(),
        "the place went back when the start did"
    );
}

/// D2a-entry. A page whose entrypoint is not a plain content path (a
/// backslash, or a control character, both of which a manifest and the walk
/// allow) has no address that could name it: the open refuses it by name,
/// before anything is kept, though the start itself ran.
#[tokio::test]
async fn a_page_whose_entrypoint_is_not_plain_is_refused_by_name_and_nothing_kept() {
    let publisher = key(98);
    let home = Home::trusting(&[&publisher]).await;
    let core = home
        .staged("core", &manifest("core"), &quiet_component(), &publisher)
        .await;
    // Both names are legal file names only on Unix; on Windows the list is empty,
    // so it carries an explicit type.
    let cases: &[(&str, &str)] = &[
        // A file name that contains a backslash exists only on Unix.
        #[cfg(unix)]
        ("backslash", "browser\\a.html"),
        // Windows does not allow a tab in a file name either.
        #[cfg(unix)]
        ("tab", "browser/a\tb.html"),
    ];
    for &(label, entrypoint) in cases {
        let mut page = page_manifest("page", &[("core", &core)]);
        page["entrypoint"] = entrypoint.into();
        let folder = home.bundle(&format!("page-{label}"), &page.to_string(), b"a page");
        let file = folder.join(entrypoint);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, b"a page").unwrap();
        let page = home.stage(&folder, &publisher).await;
        let content =
            content_manifest(&format!("pictures-{label}"), &[("page", &page)]).to_string();
        let cid = home
            .staged(
                &format!("pictures-{label}"),
                &content,
                b"a picture",
                &publisher,
            )
            .await;
        let refused = home.runtime.open_for_page(&home.data(), &cid, PERSON).await;
        assert!(
            matches!(
                refused,
                Err(crate::page_launch::OpenRefusal::PageEntrypointNotPlain)
            ),
            "{label}: {refused:?}"
        );
        assert_eq!(home.runtime.kept_launch_count(), 0, "{label}: nothing kept");
    }
}

/// D2a-page. A content open keeps the page its content pins, as the walk read
/// it: the open names the page's entrypoint, and each of the page's files is
/// read back by exact plain path through the shell's route, the page's own
/// bytes and not the content's under the same name. A path that is not
/// plain, a file the page does not have, another launch's id, a gone launch
/// and a place no launch fills read as nothing.
#[tokio::test]
async fn a_kept_launch_serves_the_page_its_content_pins() {
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use axum::routing::get;
    use tower::ServiceExt;
    let publisher = key(99);
    let home = Home::trusting(&[&publisher]).await;
    let (cid, _) = staged_quiet_set(&home, &publisher, b"a picture").await;
    let runtime = &home.runtime;
    let opened = runtime
        .open_for_page(&home.data(), &cid, PERSON)
        .await
        .unwrap();
    assert_eq!(opened.entrypoint, ENTRYPOINT);

    let id = opened.id.clone();
    assert_eq!(
        runtime.read_kept_page_file(&id, ENTRYPOINT),
        Some(b"a page".to_vec()),
        "the page's own bytes"
    );
    let manifest = runtime.read_kept_page_file(&id, "capsule.json").unwrap();
    let manifest: serde_json::Value = serde_json::from_slice(&manifest).unwrap();
    assert_eq!(
        manifest["role"], "viewer",
        "the page's manifest, not the content's"
    );
    for path in [
        "",
        "/capsule.json",
        "x/../capsule.json",
        "a\\b",
        "none.html",
    ] {
        assert_eq!(runtime.read_kept_page_file(&id, path), None, "{path:?}");
    }
    assert_eq!(
        runtime.read_kept_page_file(&"0".repeat(32), ENTRYPOINT),
        None
    );
    let place = crate::page_launch::take_place(&runtime.page_launches, PERSON).unwrap();
    assert_eq!(
        runtime.read_kept_page_file(place.id(), ENTRYPOINT),
        None,
        "a place no launch fills"
    );
    drop(place);

    let app = axum::Router::new()
        .route(
            "/api/launch/:id/page/*path",
            get(crate::api::routes::kept_launch_page_file),
        )
        .layer(axum::Extension(home.runtime.clone()));
    let ask = |uri: String| {
        let app = app.clone();
        async move {
            let answer = app
                .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
                .await
                .unwrap();
            let status = answer.status();
            let body = axum::body::to_bytes(answer.into_body(), usize::MAX)
                .await
                .unwrap();
            (status, body.to_vec())
        }
    };
    assert_eq!(
        ask(format!("/api/launch/{id}/page/{ENTRYPOINT}")).await,
        (StatusCode::OK, b"a page".to_vec())
    );
    assert_eq!(
        ask(format!("/api/launch/{id}/page/x%2F..%2Fcapsule.json")).await,
        (StatusCode::NOT_FOUND, b"not_found".to_vec())
    );

    runtime.expire_kept_launches();
    assert_eq!(
        runtime.read_kept_page_file(&id, ENTRYPOINT),
        None,
        "a gone launch"
    );
}

/// B2-edit. An ask is inside the bytes the CID names, so an edit to the asks
/// is an edit to the signed bundle. One more action in the ask gives the
/// folder another CID; the slot staged under the old CID holds that edited
/// manifest, so the start recomputes and refuses, naming both CIDs, with the
/// old bundle's signature file still beside it and still the signature that
/// was made over the old CID. Offered for the edited CID, that old signature
/// is refused by its own name at the signature check, after the slot's files
/// were found to recompute to the CID asked for. Both controls run through
/// the real bridge: the bundle as signed starts unsealed under its signed ask
/// as the ceiling the bridge records for its session, its read is granted
/// there and it ends well; and the edited bundle, re-signed under its own
/// CID, starts the same way under the edited ask.
#[tokio::test]
async fn changing_an_ask_changes_the_cid_and_the_signed_launch_is_refused() {
    let publisher = key(101);
    let bridge = RealBridge::trusting(&[&publisher]).await;
    let read = serde_json::json!([{"resource": PROBE, "actions": ["read"]}]);
    let read_and_write = serde_json::json!([
        {"resource": PROBE, "actions": ["read", "write"]}
    ]);
    let folder = bridge.bundle("asked", &manifest_with("asked", "asks", read));
    let cid = bridge.stage(&folder, &publisher).await;
    let edited_manifest = manifest_with("asked", "asks", read_and_write);

    // The control: the bundle as signed starts through the real bridge, the
    // ask it was signed with is the ceiling the bridge records at its
    // session, and granted the read it ends well.
    assert_eq!(
        bridge.run_granted(&cid, &format!("{PROBE} [read]")).await,
        "asked"
    );

    // One more action in that ask: the folder is another bundle, because the
    // ask is one of the bytes the CID names.
    fs::write(folder.join("capsule.json"), &edited_manifest).unwrap();
    let edited = bundle_cid(&folder).unwrap();
    assert_ne!(edited, cid, "an ask is inside the signed bytes");

    // The slot staged under the old CID now holds the edited manifest: the
    // start recomputes the CID of the bytes and refuses the mismatch.
    bridge.overwrite(&cid, "capsule.json", edited_manifest.as_bytes());
    assert_eq!(
        bridge.run(&cid).await.unwrap_err(),
        BundleRefusal::CidMismatch {
            asked: cid.clone(),
            computed: edited.clone()
        }
    );
    // Not a missing or a tampered signature: the file is where staging put
    // it and holds exactly the signature the publisher made over the old CID.
    assert_eq!(bridge.signature(&cid), signed(&cid, &publisher));

    // The edited bundle staged under its own CID, with that OLD signature
    // file beside it. The CID check passes, because the slot's files are the
    // edited ones; the signature check then refuses the file by its name,
    // because it is the signature of another bundle.
    assert_eq!(
        bridge.stage(&folder, &publisher).await,
        edited,
        "the edited folder's own CID"
    );
    bridge.put_signature(&edited, &signed(&cid, &publisher));
    assert_eq!(
        bridge.run(&edited).await.unwrap_err(),
        BundleRefusal::SignatureNamesAnotherCid {
            file: cid.clone(),
            computed: edited.clone()
        },
        "the signature made over the old CID is refused for the edited one"
    );

    // The control: the same edited bundle re-signed for its new CID starts
    // through the real bridge under the edited ask.
    assert_eq!(bridge.stage(&folder, &publisher).await, edited);
    assert_eq!(
        bridge.signature(&edited),
        signed(&edited, &publisher),
        "re-signed for its own CID"
    );
    assert_eq!(
        bridge
            .run_granted(&edited, &format!("{PROBE} [read, write]"))
            .await,
        "asked",
        "the edited ask is the ceiling now"
    );
}

/// N9. `model_tokens` is inside the bytes the CID names. Editing it after
/// signing gives the folder another CID, and the signature made over the old
/// CID is refused for the edited one.
#[tokio::test]
async fn ceiling_is_signed() {
    let publisher = key(103);
    let bridge = RealBridge::trusting(&[&publisher]).await;
    let resources = serde_json::json!({"memory_mb": 64, "cpu_shares": 100, "model_tokens": 16});
    let folder = bridge.bundle("budget", &manifest_with("budget", "resources", resources));
    let cid = bridge.stage(&folder, &publisher).await;
    let mut edited: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(folder.join("capsule.json")).unwrap()).unwrap();
    edited["resources"]["model_tokens"] = serde_json::json!(32);
    let edited_manifest = edited.to_string();
    fs::write(folder.join("capsule.json"), &edited_manifest).unwrap();
    let edited_cid = bundle_cid(&folder).unwrap();
    assert_ne!(edited_cid, cid, "model_tokens is inside the signed bytes");
    bridge.overwrite(&cid, "capsule.json", edited_manifest.as_bytes());
    assert_eq!(
        bridge.run(&cid).await.unwrap_err(),
        BundleRefusal::CidMismatch {
            asked: cid.clone(),
            computed: edited_cid.clone()
        }
    );
    assert_eq!(bridge.stage(&folder, &publisher).await, edited_cid);
    bridge.put_signature(&edited_cid, &signed(&cid, &publisher));
    assert_eq!(
        bridge.run(&edited_cid).await.unwrap_err(),
        BundleRefusal::SignatureNamesAnotherCid {
            file: cid,
            computed: edited_cid
        }
    );
}

/// A start by CID takes asks from the signed manifest. A stray sidecar in
/// the same bundle is walked as bytes and is not applied: the admitted asks
/// stay empty and the start stays sealed. The same ask declared in
/// `capsule.json` reaches the shell and, once granted, the provider.
#[tokio::test]
async fn a_start_by_cid_takes_asks_from_the_signed_manifest() {
    use crate::bundle_admission::admit_bundle_manifest;
    use elastos_bundle_identity::checked_bundle_within as walk;
    let publisher = key(102);
    let home = Home::trusting(&[&publisher]).await;
    let folder = home.bundle("lab-asks", &manifest("lab-asks"), &calling_component());
    let sidecar = concat!("asks", ".json");
    let stray = br#"[{"resource":"elastos://test/bus/probe","actions":["read"]}]"#;
    fs::write(folder.join(sidecar), stray).unwrap();
    let cid = home.stage(&folder, &publisher).await;

    let slot = bundle_slot(&home.data(), &cid.parse().unwrap());
    let checked = walk(&slot, BUNDLE_WALK_BUDGET).unwrap();
    let admitted = admit_bundle_manifest(&checked).unwrap();
    assert_eq!(
        checked.entry(sidecar),
        Some(stray.as_slice()),
        "the sidecar is bytes in the walked bundle"
    );
    assert!(
        admitted.manifest.asks.is_empty(),
        "a sidecar is not a reader"
    );
    assert_eq!(
        admitted.manifest.resource_authority_bounds(),
        Vec::<String>::new()
    );

    let refusal = home.run(&cid, Some(PERSON)).await.unwrap_err();
    assert!(
        refusal
            .to_string()
            .ends_with(&format!("BusError::Denied({SEALED_BRIDGE:?})")),
        "{refusal}"
    );
    assert_eq!(home.calls(), Vec::new(), "no handler saw the call");

    let lab = serde_json::json!([{"resource": "elastos://test/bus/probe", "actions": ["read"]}]);
    let bridge = RealBridge::trusting(&[&publisher]).await;
    let control = bridge.bundle("lab-asks-declared", &manifest_with("lab-asks", "asks", lab));
    let declared = bridge.stage(&control, &publisher).await;
    assert_eq!(
        bridge
            .run_granted(&declared, &format!("{PROBE} [read]"))
            .await,
        "lab-asks"
    );
}

/// No file in this repo carries the retired sidecar name, and no Rust
/// source compiles that name with `include_str` or `include_bytes`. A
/// production server source that names it as its own path fails here.
#[test]
fn census_retired_ask_filename_stays_with_its_owners() {
    let name = concat!("asks", ".json");
    let repo = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(3)
        .expect("repo root");
    let mut files = Vec::new();
    walk_repo(repo, &mut files);

    let mut named = Vec::new();
    let mut includes = Vec::new();
    for path in &files {
        let relative = repo_rel(repo, path);
        if path.file_name().and_then(|file| file.to_str()) == Some(name) {
            named.push(relative.clone());
        }
        if path.extension().and_then(|ext| ext.to_str()) == Some("rs") {
            let text = fs::read_to_string(path).unwrap_or_default();
            if rust_include_names(&text, name) {
                includes.push(relative);
            }
        }
    }
    named.sort();
    includes.sort();
    assert!(named.is_empty(), "the retired sidecar is back: {named:?}");
    assert!(
        includes.is_empty(),
        "a Rust source compiles the retired sidecar: {includes:?}"
    );

    let server = repo.join("elastos/crates/elastos-server/src");
    let mut sidecar = Vec::new();
    for path in &files {
        if !path.starts_with(&server) || path.extension().and_then(|ext| ext.to_str()) != Some("rs")
        {
            continue;
        }
        let file_name = path
            .file_name()
            .and_then(|file| file.to_str())
            .unwrap_or("");
        if file_name.ends_with("tests.rs")
            || path.components().any(|part| part.as_os_str() == "tests")
        {
            continue;
        }
        let text = fs::read_to_string(path).unwrap_or_default();
        if whole_token(&text, name) {
            sidecar.push(repo_rel(repo, path));
        }
    }
    assert!(
        sidecar.is_empty(),
        "a server source names the retired sidecar: {sidecar:?}"
    );
}

fn walk_repo(dir: &Path, files: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for item in entries {
        let path = item.expect("entry").path();
        if path
            .symlink_metadata()
            .is_ok_and(|meta| meta.file_type().is_symlink())
        {
            continue;
        }
        if path.is_dir() {
            if matches!(
                path.file_name().and_then(|name| name.to_str()),
                Some(".git" | "target" | "target-build" | "target-capsules" | "node_modules")
            ) {
                continue;
            }
            walk_repo(&path, files);
        } else {
            files.push(path);
        }
    }
}

fn repo_rel(repo: &Path, path: &Path) -> String {
    path.strip_prefix(repo)
        .expect("path is inside the repo")
        .components()
        .map(|part| part.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

fn rust_include_names(text: &str, name: &str) -> bool {
    for marker in ["include_str!", "include_bytes!"] {
        let mut rest = text;
        while let Some(at) = rest.find(marker) {
            let window = &rest[at..];
            let end = window.len().min(marker.len() + 80);
            if window[..end].contains(name) {
                return true;
            }
            rest = &rest[at + marker.len()..];
        }
    }
    false
}

fn whole_token(text: &str, name: &str) -> bool {
    let bytes = text.as_bytes();
    let mut start = 0;
    while let Some(at) = text[start..].find(name) {
        let abs = start + at;
        let before_ok = abs == 0 || !bytes[abs - 1].is_ascii_alphanumeric();
        let after = abs + name.len();
        let after_ok = after == bytes.len() || !bytes[after].is_ascii_alphanumeric();
        if before_ok && after_ok {
            return true;
        }
        start = abs + name.len();
    }
    false
}

/// R-grants-nothing. A component signed by a trusted publisher, whose signed
/// manifest asks nothing, starts by its CID for a person. The signature is all
/// it has: its one bridge call is denied by the seal; this Home's own bridge
/// handler never sees the call.
#[tokio::test]
async fn a_signature_grants_nothing() {
    let publisher = key(71);
    let home = Home::trusting(&[&publisher]).await;
    let name = "grants-nothing";
    let manifest_json = manifest(name);
    let asks: elastos_common::CapsuleManifest = serde_json::from_str(&manifest_json).unwrap();
    assert!(asks.asks.is_empty(), "the signed manifest asks nothing");
    let cid = home
        .staged(
            "grants-nothing",
            &manifest_json,
            &calling_component(),
            &publisher,
        )
        .await;

    let refusal = home.run(&cid, Some(PERSON)).await.unwrap_err();
    assert_eq!(
        refusal.to_string(),
        format!(
            "bundle_start_failed: Compute error: Component capsule denied: BusError::Denied({SEALED_BRIDGE:?})"
        ),
        "the trusted signature admitted the start, and the seal denied its call"
    );
    assert_eq!(
        home.calls(),
        Vec::new(),
        "this Home's bridge handler never saw a call from the signed capsule"
    );
}

/// D1a-http-hash. `POST /api/launch/open` starts a signed content bundle by
/// its CID for a Home token, and the same request on a slot whose entrypoint
/// changed is refused by the mismatch code.
#[cfg(unix)]
#[tokio::test]
async fn the_launch_open_route_opens_a_signed_bundle_by_cid_and_refuses_a_tampered_one() {
    use crate::api::routes::kept_launch_test_tokens as tokens;
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use axum::routing::post;
    use tower::ServiceExt;
    let publisher = key(95);
    let home = Home::trusting(&[&publisher]).await;
    let picture = b"the bytes of a picture".to_vec();
    let (cid, _) = staged_quiet_set(&home, &publisher, &picture).await;
    let data = home.data();
    let app = axum::Router::new()
        .route("/api/launch/open", post(crate::api::routes::open_launch))
        .layer(axum::Extension(Some(data.clone())))
        .layer(axum::Extension(home.runtime.clone()));
    let open = |cid: &str| {
        Request::builder()
            .method("POST")
            .uri("/api/launch/open")
            .header("content-type", "application/json")
            .header("x-elastos-home-token", tokens::shell(&data))
            .body(Body::from(serde_json::json!({"cid": cid}).to_string()))
            .unwrap()
    };
    let send = |request: Request<Body>| {
        let app = app.clone();
        async move {
            let answer = app.oneshot(request).await.unwrap();
            let status = answer.status();
            let body = axum::body::to_bytes(answer.into_body(), usize::MAX)
                .await
                .unwrap();
            (status, body.to_vec())
        }
    };

    let (status, body) = send(open(&cid)).await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    let opened: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(opened["page"], "page");
    assert_eq!(home.runtime.kept_launch_count(), 1);

    let mut changed = picture.clone();
    *changed.last_mut().unwrap() ^= 1;
    home.overwrite(&cid, ENTRYPOINT, &changed);
    let (status, body) = send(open(&cid)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(
        String::from_utf8_lossy(&body).starts_with("bundle_cid_mismatch: "),
        "{}",
        String::from_utf8_lossy(&body)
    );
    assert_eq!(home.runtime.kept_launch_count(), 1, "nothing new kept");
}

/// One request to the router `elastos serve` builds.
#[cfg(unix)]
pub(crate) async fn http(
    app: &axum::Router,
    shell: &str,
    method: &str,
    uri: &str,
    home: Option<&str>,
    body: Option<&str>,
) -> (StatusCode, String) {
    let mut request = Request::builder()
        .method(method)
        .uri(uri)
        .header(AUTHORIZATION, format!("Bearer {shell}"));
    if let Some(token) = home {
        request = request.header("x-elastos-home-token", token);
    }
    let text = body.unwrap_or("");
    if !text.is_empty() {
        request = request.header("content-type", "application/json");
    }
    let response = app
        .clone()
        .oneshot(request.body(Body::from(text.to_string())).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    (status, String::from_utf8_lossy(&bytes).into_owned())
}

/// `events` from `GET /api/audit?type=capability_grant`, kept when they name
/// `session`. An empty session keeps every one: a grant with no pending
/// request still has to show up here.
#[cfg(unix)]
fn grants_for(events: &[serde_json::Value], session: &str) -> Vec<serde_json::Value> {
    events
        .iter()
        .filter(|event| session.is_empty() || event["capsule_id"] == session)
        .cloned()
        .collect()
}

/// The real bridge, a shell session, and the router `elastos serve` builds
/// from those same stores, with the person's Home token.
#[cfg(unix)]
struct ServerHome {
    bridge: RealBridge,
    app: axum::Router,
    shell_token: String,
    shell_id: String,
    open_grant: String,
}

#[cfg(unix)]
impl ServerHome {
    async fn trusting(key: &SigningKey) -> ServerHome {
        Self::running(key, ComponentProvider::new()).await
    }

    async fn running(key: &SigningKey, component: ComponentProvider) -> ServerHome {
        let bridge = RealBridge::running(&[key], component).await;
        let sessions = Arc::new(SessionRegistry::new(
            bridge.capabilities.audit_log().clone(),
        ));
        let shell = sessions.create_session(SessionType::Shell, None).await;
        let app = crate::api::server::tests::test_server(
            bridge.runtime.clone(),
            sessions,
            bridge.capabilities.clone(),
            bridge.store.clone(),
            bridge.pending.clone(),
            Some(bridge.data()),
            None,
        );
        let open_grant = crate::api::routes::kept_launch_test_tokens::shell(&bridge.data());
        ServerHome {
            bridge,
            app,
            shell_token: shell.token,
            shell_id: shell.id.to_string(),
            open_grant,
        }
    }

    async fn call(&self, method: &str, uri: &str, body: Option<&str>) -> (StatusCode, String) {
        http(&self.app, &self.shell_token, method, uri, None, body).await
    }

    async fn json(&self, method: &str, uri: &str) -> serde_json::Value {
        let (status, text) = self.call(method, uri, None).await;
        assert_eq!(status, StatusCode::OK, "{method} {uri}: {text}");
        serde_json::from_str(&text).unwrap_or_else(|_| panic!("{method} {uri}: {text}"))
    }

    async fn view(&self) -> Vec<serde_json::Value> {
        let body = self
            .json("GET", "/api/capability/list?scope=all_sessions_live")
            .await;
        body["capabilities"].as_array().cloned().unwrap_or_default()
    }

    async fn pending(&self) -> Vec<serde_json::Value> {
        let body = self.json("GET", "/api/capability/pending").await;
        body["requests"].as_array().cloned().unwrap_or_default()
    }

    async fn grants(&self) -> Vec<serde_json::Value> {
        let body = self
            .json("GET", "/api/audit?type=capability_grant&limit=100")
            .await;
        body["events"].as_array().cloned().unwrap_or_default()
    }

    fn spawn_open(&self, cid: &str) -> tokio::task::JoinHandle<(StatusCode, String)> {
        let (app, shell, token) = (
            self.app.clone(),
            self.shell_token.clone(),
            self.open_grant.clone(),
        );
        let body = serde_json::json!({"cid": cid}).to_string();
        tokio::spawn(async move {
            http(
                &app,
                &shell,
                "POST",
                "/api/launch/open",
                Some(&token),
                Some(&body),
            )
            .await
        })
    }
}

/// Content whose core is `component` under `manifest`, signed by `key`.
#[cfg(unix)]
async fn stage_content(
    bridge: &RealBridge,
    key: &SigningKey,
    label: &str,
    manifest: &str,
    component: &[u8],
) -> String {
    let core = bridge
        .staged_bytes(&format!("{label}-core"), manifest, component, key)
        .await;
    stage_content_over(bridge, key, label, &core).await
}

/// Content and its page over a program that is stored already.
async fn stage_content_over(
    bridge: &RealBridge,
    key: &SigningKey,
    label: &str,
    core: &str,
) -> String {
    let page = page_manifest("page", &[("core", core)]).to_string();
    let page = bridge
        .staged_bytes(&format!("{label}-page"), &page, b"a page", key)
        .await;
    let content = content_manifest(label, &[("page", &page)]).to_string();
    bridge
        .staged_bytes(&format!("{label}-content"), &content, b"a picture", key)
        .await
}

#[cfg(unix)]
async fn wait_for_request(
    home: &ServerHome,
    open: &tokio::task::JoinHandle<(StatusCode, String)>,
) -> Vec<serde_json::Value> {
    let deadline = std::time::Instant::now() + Duration::from_secs(25);
    loop {
        let pending = home.pending().await;
        let stopped = !pending.is_empty() || open.is_finished();
        if stopped || std::time::Instant::now() >= deadline {
            return pending;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}
#[cfg(unix)]
/// B1-R. A trusted publisher's signature admits a start by CID on the server
/// Home and grants nothing. While the core waits on its one read of the
/// probe, the live view is empty and the audit log has no grant for that
/// session; the shell's denial leaves both empty and the provider unseen; a
/// core that asks nothing stays sealed and files no request; the grant the
/// shell then makes is the one grant the view lists, and the provider sees
/// that one read.
#[tokio::test]
async fn a_valid_signature_grants_nothing_on_the_server_home() {
    let publisher = key(104);
    let home = ServerHome::trusting(&publisher).await;
    let probe = probe_component();
    let asks = serde_json::json!([{"resource": PROBE, "actions": ["read"]}]);
    let asking = manifest_with("core", "asks", asks);
    let asking = stage_content(&home.bridge, &publisher, "asking", &asking, &probe).await;
    let sealed_manifest = manifest("core");
    let sealed = stage_content(&home.bridge, &publisher, "sealed", &sealed_manifest, &probe).await;

    let before = home.view().await;
    assert!(
        before.is_empty(),
        "before the open the live view is empty: {before:?}"
    );

    let open = home.spawn_open(&asking);
    let pending = wait_for_request(&home, &open).await;
    let view = home.view().await;
    assert!(
        view.is_empty(),
        "a signature grants nothing: the live view lists {view:?}"
    );
    let session = pending
        .first()
        .and_then(|row| row["session_id"].as_str())
        .unwrap_or("")
        .to_string();
    let grants = grants_for(&home.grants().await, &session);
    assert!(
        grants.is_empty(),
        "a signature grants nothing: the audit log has a capability_grant {grants:?}"
    );
    assert_eq!(pending.len(), 1, "the core files one request: {pending:?}");
    assert_eq!(pending[0]["resource"], "localhost://test/bus/probe");
    assert_eq!(pending[0]["action"], "read");
    assert_ne!(
        pending[0]["session_id"].as_str(),
        Some(home.shell_id.as_str()),
        "the request is the core's, not the shell's"
    );
    assert!(
        home.bridge.provider.requests.lock().await.is_empty(),
        "the provider has seen nothing"
    );
    assert_eq!(
        home.bridge.runtime.ceiling_of(&session),
        Some(vec![format!("{PROBE} [read]")]),
        "the ceiling is the manifest's asks"
    );

    let deny = serde_json::json!({
        "request_id": pending[0]["request_id"],
        "reason": "no"
    })
    .to_string();
    let (status, text) = home.call("POST", "/api/capability/deny", Some(&deny)).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let (status, text) = tokio::time::timeout(Duration::from_secs(10), open)
        .await
        .expect("the denied open ends")
        .unwrap();
    assert_eq!(status, StatusCode::BAD_REQUEST, "{text}");
    assert!(text.contains("denied"), "{text}");
    let after = home.view().await;
    assert!(
        after.is_empty(),
        "after the denial the live view stays empty: {after:?}"
    );
    let grants = grants_for(&home.grants().await, &session);
    assert!(grants.is_empty(), "the denial writes no grant: {grants:?}");
    assert!(
        home.bridge.provider.requests.lock().await.is_empty(),
        "the provider has still seen nothing"
    );

    let body = serde_json::json!({"cid": sealed}).to_string();
    let (status, text) = http(
        &home.app,
        &home.shell_token,
        "POST",
        "/api/launch/open",
        Some(&home.open_grant),
        Some(&body),
    )
    .await;
    let pending = home.pending().await;
    let view = home.view().await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{text}");
    assert!(
        pending.is_empty() && text.contains(SEALED_BRIDGE) && view.is_empty(),
        "a capsule that asks nothing files no request and stays sealed: pending={pending:?} view={view:?} body={text}"
    );

    let open = home.spawn_open(&asking);
    let pending = wait_for_request(&home, &open).await;
    assert_eq!(
        pending.len(),
        1,
        "the control files one request: {pending:?}"
    );
    let session = pending[0]["session_id"].as_str().unwrap().to_string();
    let grant = serde_json::json!({
        "request_id": pending[0]["request_id"],
        "duration": "session"
    })
    .to_string();
    let (status, text) = home
        .call("POST", "/api/capability/grant", Some(&grant))
        .await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let (status, text) = tokio::time::timeout(Duration::from_secs(10), open)
        .await
        .expect("the granted open ends")
        .unwrap();
    assert_eq!(status, StatusCode::OK, "{text}");
    let opened: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(opened["page"], "page");
    let view = home.view().await;
    assert_eq!(
        view.len(),
        1,
        "the live view lists the shell's one grant: {view:?}"
    );
    assert_eq!(view[0]["session_id"], session);
    assert_eq!(view[0]["resource"], "localhost://test/bus/probe");
    assert_eq!(view[0]["action"], "read");
    let seen = home.bridge.provider.requests.lock().await.clone();
    assert_eq!(seen.len(), 1, "the provider sees one read: {seen:?}");
    assert_eq!(seen[0]["op"], "read");
}

/// A native fixture; its bytes are never a component or a running process.
/// No approved provider has a folder for its files, whatever the folder's name.
fn no_provider_folder(data: &Path) -> bool {
    fs::read_dir(data).unwrap().all(|entry| {
        let name = entry.unwrap().file_name().into_string().unwrap();
        !name.starts_with("provider-") || name == "provider-copies"
    })
}

fn provider_manifest() -> serde_json::Value {
    serde_json::json!({
        "schema": "elastos.capsule/v1", "name": "example-provider", "version": "0.1.0",
        "role": "provider", "type": "native-provider", "execution": "native-provider",
        "runtime_abi": "elastos.provider-stdio/v1", "entrypoint": ENTRYPOINT,
        "provides": "elastos://example/*",
        "asks": [{"resource": PROBE, "actions": ["read"]}],
        "authority": {"reason": "Serve the example fixture", "capabilities": [
            {"resource": "elastos://example/*", "actions": ["read"], "operations": ["get"]}
        ], "audit_events": ["example.read"]}
    })
}

/// The same authority shape as [`provider_manifest`], on the unreserved
/// connection claim, as an `elastos.carrier-library/v1` library. Stdio
/// providers that claim the same provides are refused at admission.
/// `reason`, `capabilities` and `audit_events` are all set:
/// `authority.validate()` refuses the key alone.
fn carrier_manifest() -> serde_json::Value {
    let mut manifest = provider_manifest();
    manifest["name"] = serde_json::json!("carrier");
    manifest["runtime_abi"] = serde_json::json!("elastos.carrier-library/v1");
    manifest["provides"] = serde_json::json!("elastos://carrier");
    manifest["authority"]["reason"] = serde_json::json!("Serve the Carrier");
    manifest["authority"]["capabilities"][0]["resource"] = serde_json::json!("elastos://carrier/*");
    manifest["authority"]["audit_events"][0] = serde_json::json!("carrier.read");
    manifest
}

/// [`carrier_manifest`] plus one capsule pin. The plain `CapsuleManifest`
/// parse keeps `requires[i].cid`. A reader that cannot verify the pin must
/// refuse it by name.
fn carrier_manifest_pinning(dependency: &str, cid: &str) -> serde_json::Value {
    let mut manifest = carrier_manifest();
    manifest["requires"] = serde_json::json!([{
        "name": dependency,
        "kind": "capsule",
        "cid": cid
    }]);
    manifest
}

/// Stage an unpinned component the pinned Carrier can name. It has no record
/// and its `provides` is not Carrier, so the record check admits it.
async fn stage_pin(home: &Home, key: &SigningKey) -> String {
    home.staged("needed", &manifest("needed"), &quiet_component(), key)
        .await
}

/// Another file under the name of a program, as an update puts it there. The
/// one before is not touched: it may still run, or a Mac may be checking it.
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(crate) fn replace_program(at: &Path, bytes: &[u8], mode: u32) {
    let next = at.with_extension("next");
    fs::write(&next, bytes).unwrap();
    let mode = std::os::unix::fs::PermissionsExt::from_mode(mode);
    fs::set_permissions(&next, mode).unwrap();
    fs::rename(next, at).unwrap();
}

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::Digest;
    hex::encode(sha2::Sha256::digest(bytes))
}

pub(crate) fn module_record(
    name: &str,
    creator_did: &str,
    module_sha256: &str,
    key: &SigningKey,
) -> String {
    let mut record = serde_json::json!({
        "schema": "elastos.module.v1",
        "name": name,
        "creator_did": creator_did,
        "module_sha256": module_sha256,
        "dependencies": [],
    });
    record["signature"] = sign_by_hand(key, "elastos.module.v1", &record.to_string()).into();
    record.to_string()
}

fn write_bundle(
    home: &Home,
    label: &str,
    manifest: &serde_json::Value,
    binary: &[u8],
    record: Option<&str>,
) -> PathBuf {
    let folder = home.dir.path().join("source").join(label);
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("capsule.json"), manifest.to_string()).unwrap();
    fs::write(folder.join(ENTRYPOINT), binary).unwrap();
    if let Some(record) = record {
        fs::write(folder.join("record.json"), record).unwrap();
    }
    folder
}

/// Walk `folder`, sign that walk's CID, and call `Runtime::admit_staged_bundle`.
async fn admit_staged(home: &Home, folder: &Path, key: &SigningKey) -> Result<(), BundleRefusal> {
    // Alias the walk. The server's budget census counts a direct call.
    use elastos_bundle_identity::checked_bundle_within_reported as walk_reported;
    use elastos_bundle_identity::WalkReport;
    let mut report = WalkReport::default();
    let bundle = walk_reported(folder, BUNDLE_WALK_BUDGET, &mut report).expect("the fixture walks");
    let signature = home.dir.path().join("offered.sig.json");
    fs::write(&signature, signed(&bundle.cid().to_string(), key)).unwrap();
    home.runtime
        .admit_staged_bundle(
            &signature,
            &bundle,
            &report,
            BUNDLE_WALK_BUDGET,
            &home.data(),
        )
        .await
        .map(|_| ())
}

fn refusal_code(result: &Result<(), BundleRefusal>) -> Result<(), &'static str> {
    result.as_ref().map(|_| ()).map_err(BundleRefusal::code)
}

/// A signed Carrier bundle whose `record.json` names binary A while the
/// folder holds binary B is refused. `provides` is the unreserved
/// `elastos://carrier` and `authority` carries `reason`, `capabilities` and
/// `audit_events`, so on a tree that does not read the record this fixture
/// passes `Runtime::admit_staged_bundle` and the assertion of `Err` fails.
///
/// Falsifier: remove the `module_sha256` compare. This test asserts `Err`,
/// so that removal makes the assertion fail.
#[tokio::test]
async fn carrier_bundle_record_over_other_bytes_is_refused() {
    let publisher = key(211);
    let home = Home::trusting(&[&publisher]).await;
    let named = b"carrier-binary-a";
    let shipped = b"carrier-binary-b";
    let signer = did(&publisher.verifying_key());
    let record = module_record("carrier", &signer, &sha256_hex(named), &publisher);
    let folder = write_bundle(
        &home,
        "carrier-other",
        &carrier_manifest(),
        shipped,
        Some(&record),
    );
    let admitted = admit_staged(&home, &folder, &publisher).await;
    assert_eq!(
        refusal_code(&admitted),
        Err("bundle_record_hash_mismatch"),
        "{admitted:?}"
    );
}

/// `creator_did` must be the bundle signer. Skipping this compare still
/// leaves `carrier_bundle_record_over_other_bytes_is_refused` passing,
/// because that fixture's creator is the signer and its hash still
/// mismatches. This test is the one that fails when the compare is removed.
///
/// Falsifier: remove the `creator_did` compare. This test asserts `Err`,
/// so that removal makes the assertion fail.
#[tokio::test]
async fn carrier_bundle_record_creator_is_not_the_signer_is_refused() {
    let publisher = key(212);
    let stranger = key(213);
    let home = Home::trusting(&[&publisher]).await;
    let shipped = b"carrier-binary-b";
    let record = module_record(
        "carrier",
        &did(&stranger.verifying_key()),
        &sha256_hex(shipped),
        &stranger,
    );
    let folder = write_bundle(
        &home,
        "carrier-creator",
        &carrier_manifest(),
        shipped,
        Some(&record),
    );
    let admitted = admit_staged(&home, &folder, &publisher).await;
    assert_eq!(
        refusal_code(&admitted),
        Err("bundle_record_creator_mismatch"),
        "{admitted:?}"
    );
}

/// The Carrier path refuses a bundle that has no `record.json`.
///
/// Falsifier: admit a Carrier bundle with no record. This test asserts
/// `Err`, so that change makes the assertion fail.
#[tokio::test]
async fn carrier_bundle_record_missing_is_refused() {
    let publisher = key(214);
    let home = Home::trusting(&[&publisher]).await;
    let folder = write_bundle(
        &home,
        "carrier-none",
        &carrier_manifest(),
        b"carrier-binary-b",
        None,
    );
    let admitted = admit_staged(&home, &folder, &publisher).await;
    assert_eq!(
        refusal_code(&admitted),
        Err("bundle_record_missing"),
        "{admitted:?}"
    );
}

/// A record over the bytes the folder actually holds, signed by that same
/// publisher, is admitted. Removing the hash compare would not turn this
/// green into a failure; the mismatch test is that falsifier.
#[tokio::test]
async fn carrier_bundle_record_over_its_own_bytes_is_admitted() {
    let publisher = key(215);
    let home = Home::trusting(&[&publisher]).await;
    let shipped = b"carrier-binary-b";
    let record = module_record(
        "carrier",
        &did(&publisher.verifying_key()),
        &sha256_hex(shipped),
        &publisher,
    );
    let folder = write_bundle(
        &home,
        "carrier-own",
        &carrier_manifest(),
        shipped,
        Some(&record),
    );
    admit_staged(&home, &folder, &publisher)
        .await
        .expect("a record over its own bytes is admitted");
}

fn carrier_library_manifest() -> serde_json::Value {
    carrier_manifest()
}

#[cfg(unix)]
fn stdio_carrier_claim_refusal() -> &'static str {
    "bundle_not_a_component: elastos://carrier requires runtime_abi \
     elastos.carrier-library/v1, not elastos.provider-stdio/v1"
}

/// A signed `elastos.carrier-library/v1` bundle stages into the store and a
/// pending install. A stdio provider that claims the same provides is refused
/// before any write, including on a Home directory that does not exist yet.
/// A stale signature on that squat is `bundle_signature_names_another_cid`
/// before admission can name the claim.
/// Falsifier: drop the CarrierLibraryV1 admit branch, drop the stdio
/// `provides_is_carrier` guard, restore the false "not native-provider" cause,
/// or run `admit_staged_provider` before `check_bundle_signature`.
#[cfg(unix)]
#[tokio::test]
async fn carrier_library_stages_and_stdio_claim_is_refused() {
    let publisher = key(215);
    let home = Home::trusting(&[&publisher]).await;
    let shipped = b"carrier-binary-b";
    let record = module_record(
        "carrier",
        &did(&publisher.verifying_key()),
        &sha256_hex(shipped),
        &publisher,
    );
    let sig = home.dir.path().join("library.sig.json");
    for (index, claim) in ["elastos://carrier", "elastos://carrier/*"]
        .into_iter()
        .enumerate()
    {
        let mut stdio = provider_manifest();
        stdio["provides"] = claim.into();
        stdio["authority"]["capabilities"][0]["resource"] = claim.into();
        let squat = write_bundle(&home, "stdio-squat", &stdio, b"stdio", None);
        let squat_cid = bundle_cid(&squat).unwrap();
        let squat_sig = home.dir.path().join("stdio.sig.json");
        fs::write(&squat_sig, signed(&squat_cid, &publisher)).unwrap();
        let stale_sig = home
            .dir
            .path()
            .join(format!("stale-squat-{index}.sig.json"));
        fs::write(&stale_sig, signed("not-the-squat-bundle", &publisher)).unwrap();
        let data = home.dir.path().join(format!("uncreated-home-{index}"));
        assert!(!data.exists(), "{claim}");
        let stale = stage_bundle(&home.runtime, &data, &squat, &stale_sig)
            .await
            .unwrap_err();
        assert_eq!(
            stale.code(),
            "bundle_signature_names_another_cid",
            "{claim}: {stale}"
        );
        assert!(
            !data.exists(),
            "{claim}: a mismatched signature created a Home"
        );
        let refusal = stage_bundle(&home.runtime, &data, &squat, &squat_sig)
            .await
            .unwrap_err();
        assert_eq!(
            refusal.to_string(),
            stdio_carrier_claim_refusal(),
            "{claim}"
        );
        assert!(
            !data.exists(),
            "{claim}: stdio squat created a Home before the library was staged"
        );

        let mut manifest = carrier_library_manifest();
        manifest["provides"] = claim.into();
        let folder = write_bundle(&home, "library", &manifest, shipped, Some(&record));
        let cid = bundle_cid(&folder).unwrap_or_else(|e| panic!("{e}"));
        fs::write(&sig, signed(&cid, &publisher)).unwrap();

        let staged = stage_bundle(&home.runtime, &data, &folder, &sig)
            .await
            .unwrap_or_else(|e| panic!("{claim}: {e}"));
        assert!(staged.files_written);
        assert_eq!(staged.cid, cid);
        let id = cid.parse().unwrap();
        assert!(bundle_slot(&data, &id).exists());
        assert!(bundle_signature_path(&data, &id).exists());
        let pending = crate::provider_install::pending(&data).unwrap();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].bundle_cid, cid);
        assert_eq!(pending[0].scheme, "carrier");

        let populated = stage_bundle(&home.runtime, &data, &squat, &squat_sig)
            .await
            .unwrap_err();
        assert_eq!(
            populated.to_string(),
            stdio_carrier_claim_refusal(),
            "{claim}"
        );
        assert!(!bundle_slot(&data, &squat_cid.parse().unwrap()).exists());
        assert_eq!(
            crate::provider_install::pending(&data).unwrap().len(),
            1,
            "{claim}"
        );

        crate::provider_install::uninstall_provider_bundle(&data, &cid)
            .await
            .unwrap();
    }
}

/// `BundleKind::CarrierLibrary` is not a provider. Stdio start refuses it
/// before a child exists, and a capsule start refuses it as a root and as a
/// pin. Falsifier: return `BundleKind::Provider` from the carrier-library arm,
/// or delete either start refusal. This test then fails.
#[cfg(unix)]
#[tokio::test]
async fn carrier_library_kind_is_distinct_and_refused_by_stdio_start_and_capsule_start() {
    use crate::bundle_admission::{admit_bundle_manifest, BundleKind};
    use elastos_bundle_identity::checked_bundle_within as walk;

    let publisher = key(220);
    let home = Home::trusting(&[&publisher]).await;
    let shipped = b"carrier-binary-kind";
    let record = module_record(
        "carrier",
        &did(&publisher.verifying_key()),
        &sha256_hex(shipped),
        &publisher,
    );
    let folder = write_bundle(
        &home,
        "library-kind",
        &carrier_library_manifest(),
        shipped,
        Some(&record),
    );
    let admitted = admit_bundle_manifest(&walk(&folder, BUNDLE_WALK_BUDGET).unwrap()).unwrap();
    assert_eq!(admitted.kind, BundleKind::CarrierLibrary);
    assert!(admitted.component.is_empty());
    assert!(admitted.files.is_empty());

    let cid = home.stage(&folder, &publisher).await;
    assert_eq!(
        home.run(&cid, None).await.unwrap_err().to_string(),
        "bundle_member_kind_refused: a library provider is not started by its own CID"
    );
    let root = manifest_pinning("root", &[("carrier", cid.as_str())]);
    let root_cid = home
        .staged("root", &root, &quiet_component(), &publisher)
        .await;
    assert_eq!(
        home.run(&root_cid, None).await.unwrap_err().to_string(),
        "bundle_member_kind_refused: a library provider is pinned where a program must be (requirement carrier)"
    );

    let hex_key = hex::encode(publisher.verifying_key().to_bytes());
    fs::write(
        home.data().join("config.toml"),
        format!("trusted_keys = [{hex_key:?}]\n"),
    )
    .unwrap();
    let registry = Arc::new(ProviderRegistry::new());
    let error = crate::provider_install::start_approved_provider_bundle(
        &home.runtime,
        &registry,
        &home.data(),
        &cid,
    )
    .await
    .unwrap_err();
    assert!(
        format!("{error:#}").contains("provider_bundle_kind_mismatch"),
        "{error:#}"
    );
    assert!(registry.schemes().await.is_empty());
    assert!(home
        .runtime
        .running_bundle_providers
        .lock()
        .await
        .is_empty());
    assert!(no_provider_folder(&home.data()));
    assert!(home.runtime.list_capsules().await.is_empty());
    assert!(home.calls().is_empty());
}

/// Stage one signed library. The record names these bytes, so admission
/// accepts the folder.
#[cfg(unix)]
async fn stage_signed_library(
    home: &Home,
    publisher: &SigningKey,
    label: &str,
    bytes: &[u8],
) -> String {
    stage_library_of(home, publisher, label, bytes, &carrier_library_manifest()).await
}

/// The same with a manifest of the test's own, such as one that names a pass.
#[cfg(unix)]
async fn stage_library_of(
    home: &Home,
    publisher: &SigningKey,
    label: &str,
    bytes: &[u8],
    manifest: &serde_json::Value,
) -> String {
    let record = module_record(
        "carrier",
        &did(&publisher.verifying_key()),
        &sha256_hex(bytes),
        publisher,
    );
    let folder = write_bundle(home, label, manifest, bytes, Some(&record));
    let cid = bundle_cid(&folder).unwrap_or_else(|error| panic!("{label}: {error}"));
    let signature = home.dir.path().join(format!("{label}.sig.json"));
    fs::write(&signature, signed(&cid, publisher)).unwrap();
    let staged = stage_bundle(&home.runtime, &home.data(), &folder, &signature)
        .await
        .unwrap_or_else(|error| panic!("{label}: {error}"));
    assert_eq!(staged.cid, cid);
    cid
}

/// An approved library stays in `grants` when Home reconciles providers.
/// A later library is a new install, not a stdio replacement, so the start
/// refusal must not roll that grant back.
///
/// Falsifier: delete the library skip in `reconcile_providers`. This test
/// then sees the new grant gone.
#[cfg(unix)]
#[tokio::test]
async fn carrier_library_reconcile_keeps_the_approved_update_grant() {
    use crate::provider_install as install;

    let publisher = key(221);
    let home = Home::trusting(&[&publisher]).await;
    let first = stage_signed_library(&home, &publisher, "library-v1", b"carrier-v1").await;
    crate::api::gateway::approve_bundle_for_start_test(&home.data(), &first).await;
    assert!(install::pending(&home.data()).unwrap().is_empty());
    let second = stage_signed_library(&home, &publisher, "library-v2", b"carrier-v2").await;
    install::with_store(&home.data(), false, |store| {
        assert!(
            store.pending.contains_key(&second),
            "a later library is a new install, not an auto-approved replacement"
        );
        assert!(
            store.replacements.is_empty(),
            "staging a later library recorded a replacement: {:?}",
            store.replacements
        );
        Ok(((), false))
    })
    .unwrap();
    crate::api::gateway::approve_bundle_for_start_test(&home.data(), &second).await;
    assert!(install::pending(&home.data()).unwrap().is_empty());
    // A leftover replacement from the stdio cutover path must not make
    // reconcile treat the library as a failed successor and drop its grant.
    install::with_store(&home.data(), false, |store| {
        store.replacements.insert(second.clone(), first.clone());
        Ok(((), true))
    })
    .unwrap();

    let _host =
        crate::host_lock::acquire_host_process_lock(&home.data(), "gateway", "library-update")
            .unwrap();
    let registry = Arc::new(ProviderRegistry::new());
    install::start_all_approved_providers(&home.runtime, &registry, &home.data()).await;
    install::with_store(&home.data(), false, |store| {
        assert!(
            store.grants.contains_key(&second),
            "reconcile removed the approved library update: {:?}",
            store.grants.keys().collect::<Vec<_>>()
        );
        assert!(store.grants.contains_key(&first));
        assert!(
            store.replacements.is_empty(),
            "reconcile left a library replacement: {:?}",
            store.replacements
        );
        Ok(((), false))
    })
    .unwrap();
    assert!(registry.schemes().await.is_empty());
    assert!(home
        .runtime
        .running_bundle_providers
        .lock()
        .await
        .is_empty());
    assert!(home.calls().is_empty());
}

/// A stdio provider with the same publisher and manifest name is a new
/// install, not an update of an approved library.
///
/// Falsifier: match a prior grant by name alone in `stage_provider`. This
/// test then sees a replacement.
#[cfg(unix)]
#[tokio::test]
async fn carrier_library_prior_match_requires_the_same_bundle_kind() {
    use crate::provider_install as install;

    let publisher = key(222);
    let home = Home::trusting(&[&publisher]).await;
    let library = stage_signed_library(&home, &publisher, "library-prior", b"carrier-prior").await;
    crate::api::gateway::approve_bundle_for_start_test(&home.data(), &library).await;

    let mut stdio = provider_manifest();
    stdio["name"] = "carrier".into();
    let source = home.bundle(
        "stdio-same-name",
        &stdio.to_string(),
        b"stdio-not-a-library",
    );
    let stdio_cid = home.stage(&source, &publisher).await;
    install::with_store(&home.data(), false, |store| {
        assert!(
            store.replacements.is_empty(),
            "a different kind was recorded as a library update: {:?}",
            store.replacements
        );
        assert!(store.grants.contains_key(&library));
        assert!(!store.grants.contains_key(&stdio_cid));
        assert!(store.pending.contains_key(&stdio_cid));
        Ok(((), false))
    })
    .unwrap();
}

/// After an approved library update, a third same-name library still stages.
/// A leftover `replacements` entry must not block v3, and Home must not keep
/// that successor on the 250 ms update poll.
///
/// Falsifier: record `replacements` for `BundleKind::CarrierLibrary` in
/// `stage_provider`. This test then sees leftover replacements after
/// reconcile, or a replacement recorded when v3 stages.
#[cfg(unix)]
#[tokio::test]
async fn carrier_library_stages_a_third_version_after_an_approved_update() {
    use crate::provider_install as install;

    let publisher = key(223);
    let home = Home::trusting(&[&publisher]).await;
    let first = stage_signed_library(&home, &publisher, "library-seq-v1", b"carrier-seq-v1").await;
    crate::api::gateway::approve_bundle_for_start_test(&home.data(), &first).await;
    let second = stage_signed_library(&home, &publisher, "library-seq-v2", b"carrier-seq-v2").await;
    if install::pending(&home.data())
        .unwrap()
        .iter()
        .any(|request| request.bundle_cid == second)
    {
        crate::api::gateway::approve_bundle_for_start_test(&home.data(), &second).await;
    }

    let _host = crate::host_lock::acquire_host_process_lock(&home.data(), "gateway", "library-seq")
        .unwrap();
    let registry = Arc::new(ProviderRegistry::new());
    install::start_all_approved_providers(&home.runtime, &registry, &home.data()).await;
    install::with_store(&home.data(), false, |store| {
        assert!(
            store.replacements.is_empty(),
            "a library update left an unsettled replacement: {:?}",
            store.replacements
        );
        assert!(store.grants.contains_key(&first));
        assert!(store.grants.contains_key(&second));
        Ok(((), false))
    })
    .unwrap();

    let third = stage_signed_library(&home, &publisher, "library-seq-v3", b"carrier-seq-v3").await;
    install::with_store(&home.data(), false, |store| {
        assert!(
            store.pending.contains_key(&third) || store.grants.contains_key(&third),
            "v3 was not staged: pending={:?} grants={:?}",
            store.pending.keys().collect::<Vec<_>>(),
            store.grants.keys().collect::<Vec<_>>()
        );
        assert!(
            store.replacements.is_empty(),
            "staging v3 recorded a library replacement: {:?}",
            store.replacements
        );
        Ok(((), false))
    })
    .unwrap();
    assert!(registry.schemes().await.is_empty());
    assert!(home.calls().is_empty());
}

/// A library whose `capsule.json` is larger than 64 KiB is still a library.
/// Admission accepts that size, so the reconcile skip must read it too.
///
/// Falsifier: cap the library sniff at 64 KiB. This test then sees the
/// helper return false for a staged library.
#[cfg(unix)]
#[tokio::test]
async fn carrier_library_manifest_over_64_kib_is_still_a_library() {
    let publisher = key(224);
    let home = Home::trusting(&[&publisher]).await;
    let shipped = b"carrier-large-manifest";
    let mut manifest = carrier_library_manifest();
    manifest["authority"]["reason"] = "R".repeat(70_000).into();
    assert!(
        manifest.to_string().len() > 64 * 1024,
        "the fixture must exceed the old 64 KiB sniff"
    );
    let record = module_record(
        "carrier",
        &did(&publisher.verifying_key()),
        &sha256_hex(shipped),
        &publisher,
    );
    let folder = write_bundle(
        &home,
        "library-large-manifest",
        &manifest,
        shipped,
        Some(&record),
    );
    let cid = home.stage(&folder, &publisher).await;
    crate::api::gateway::approve_bundle_for_start_test(&home.data(), &cid).await;
    assert!(
        crate::provider_install::stored_bundle_is_carrier_library(&home.data(), &cid),
        "a library manifest over 64 KiB was not recognised"
    );

    let _host = crate::host_lock::acquire_host_process_lock(
        &home.data(),
        "gateway",
        "library-large-manifest",
    )
    .unwrap();
    let registry = Arc::new(ProviderRegistry::new());
    crate::provider_install::start_all_approved_providers(&home.runtime, &registry, &home.data())
        .await;
    crate::provider_install::with_store(&home.data(), false, |store| {
        assert!(
            store.grants.contains_key(&cid),
            "reconcile dropped the large-manifest library grant"
        );
        Ok(((), false))
    })
    .unwrap();
    assert!(registry.schemes().await.is_empty());
}

#[tokio::test]
async fn carrier_library_walk_requires_native_provider_metadata_and_carrier_claim() {
    let home = Home::trusting(&[]).await;
    let walk = |manifest: &serde_json::Value| {
        let folder = write_bundle(&home, "library", manifest, b"carrier-binary-b", None);
        bundle_cid(&folder)
    };
    for claim in ["elastos://carrier", "elastos://carrier/*"] {
        let mut manifest = carrier_library_manifest();
        manifest["provides"] = claim.into();
        walk(&manifest).unwrap();
    }

    for (field, value) in [
        ("provides", "elastos://example/*".into()),
        ("provides", "elastos://carrier/other".into()),
        ("role", "app".into()),
        ("type", "wasm".into()),
        ("execution", "data".into()),
        ("execution", serde_json::Value::Null),
        ("bus_contract", "elastos.other/v1".into()),
    ] {
        let mut manifest = carrier_library_manifest();
        manifest[field] = value;
        let refusal = walk(&manifest).unwrap_err();
        assert_eq!(refusal.code(), "bundle_walk_manifest_invalid", "{field}");
    }

    let mut missing = carrier_library_manifest();
    missing.as_object_mut().unwrap().remove("authority");
    assert_eq!(
        walk(&missing).unwrap_err().code(),
        "bundle_walk_manifest_invalid"
    );

    // Only the ABI triggers native-provider validation for these shapes.
    for (kind, execution) in [("data", "data".into()), ("wasm", serde_json::Value::Null)] {
        let mut manifest = carrier_library_manifest();
        manifest["type"] = kind.into();
        manifest["execution"] = execution;
        assert_eq!(
            walk(&manifest).unwrap_err().code(),
            "bundle_walk_manifest_invalid",
            "{kind}"
        );
    }

    let mut unknown = carrier_library_manifest();
    unknown["runtime_abi"] = "elastos.carrier-library/v2".into();
    assert_eq!(
        walk(&unknown).unwrap_err().code(),
        "bundle_walk_manifest_unparsed"
    );
}

/// The hash check runs for any staged bundle that holds `record.json`, not
/// only a Carrier. A provider whose record names other bytes is refused.
#[tokio::test]
async fn provider_bundle_record_over_other_bytes_is_refused() {
    let publisher = key(216);
    let home = Home::trusting(&[&publisher]).await;
    let named = b"provider-binary-a";
    let shipped = b"provider-binary-b";
    let record = module_record(
        "example-provider",
        &did(&publisher.verifying_key()),
        &sha256_hex(named),
        &publisher,
    );
    let folder = write_bundle(
        &home,
        "provider-other",
        &provider_manifest(),
        shipped,
        Some(&record),
    );
    let admitted = admit_staged(&home, &folder, &publisher).await;
    assert_eq!(
        refusal_code(&admitted),
        Err("bundle_record_hash_mismatch"),
        "{admitted:?}"
    );
}

/// A Carrier that pins a staged dependency and has no `record.json` is
/// refused. The pin is a bundle this Home has already staged, so the rest of
/// admission succeeds. On a tree whose manifest read is the plain
/// `CapsuleManifest` parse, the pin makes that read return none, the
/// missing-record check is skipped, and this fixture is admitted: the
/// assertion of `Err` fails.
///
/// Falsifier: skip the missing-record refusal for a parsed Carrier. This
/// test asserts `Err`, so that skip makes the assertion fail.
#[tokio::test]
async fn pinned_carrier_bundle_without_a_record_is_refused() {
    let publisher = key(217);
    let home = Home::trusting(&[&publisher]).await;
    let pin = stage_pin(&home, &publisher).await;
    let folder = write_bundle(
        &home,
        "carrier-pinned-none",
        &carrier_manifest_pinning("needed", &pin),
        b"carrier-binary-b",
        None,
    );
    let admitted = admit_staged(&home, &folder, &publisher).await;
    assert_eq!(
        refusal_code(&admitted),
        Err("bundle_record_missing"),
        "a pinned Carrier with no record is admitted when the pin hides the manifest: {admitted:?}"
    );
}

/// A pinned bundle whose `record.json` names the bytes it ships is admitted.
/// On a tree whose manifest read is the plain `CapsuleManifest` parse, the
/// pin makes that read return none and admission returns
/// `bundle_record_unparsed` even though `capsule.json` is present: this
/// `expect` fails.
///
/// Removing the hash compare would not turn this success into a failure.
/// `pinned_bundle_record_over_other_bytes_is_refused` is that falsifier.
#[tokio::test]
async fn pinned_bundle_record_over_its_own_bytes_is_admitted() {
    let publisher = key(218);
    let home = Home::trusting(&[&publisher]).await;
    let pin = stage_pin(&home, &publisher).await;
    let shipped = b"carrier-binary-b";
    let record = module_record(
        "carrier",
        &did(&publisher.verifying_key()),
        &sha256_hex(shipped),
        &publisher,
    );
    let folder = write_bundle(
        &home,
        "carrier-pinned-own",
        &carrier_manifest_pinning("needed", &pin),
        shipped,
        Some(&record),
    );
    admit_staged(&home, &folder, &publisher)
        .await
        .expect("a pinned bundle whose record matches its binary is admitted");
}

/// A pinned bundle whose `record.json` names other bytes is refused with
/// `bundle_record_hash_mismatch`. On a tree whose manifest read is the plain
/// `CapsuleManifest` parse, the pin makes that read return none and the code
/// is `bundle_record_unparsed`: this assertion fails.
///
/// Falsifier: remove the `module_sha256` compare. This test asserts `Err`,
/// so that removal makes the assertion fail.
#[tokio::test]
async fn pinned_bundle_record_over_other_bytes_is_refused() {
    let publisher = key(219);
    let home = Home::trusting(&[&publisher]).await;
    let pin = stage_pin(&home, &publisher).await;
    let named = b"carrier-binary-a";
    let shipped = b"carrier-binary-b";
    let record = module_record(
        "carrier",
        &did(&publisher.verifying_key()),
        &sha256_hex(named),
        &publisher,
    );
    let folder = write_bundle(
        &home,
        "carrier-pinned-other",
        &carrier_manifest_pinning("needed", &pin),
        shipped,
        Some(&record),
    );
    let admitted = admit_staged(&home, &folder, &publisher).await;
    assert_eq!(
        refusal_code(&admitted),
        Err("bundle_record_hash_mismatch"),
        "a pinned record over other bytes is unparsed when the pin hides the manifest: {admitted:?}"
    );
}

/// R-provider-shape/projection/inert: admission retains authority, never native bytes.
#[tokio::test]
async fn provider_admission_projects_authority_and_root_stays_inert() {
    use crate::bundle_admission::{admit_bundle_manifest, BundleAuthoritySurface, BundleKind};
    use elastos_bundle_identity::checked_bundle_within as walk;
    let publisher = key(120);
    let home = Home::trusting(&[&publisher]).await;
    let json = provider_manifest();
    let folder = home.bundle("example", &json.to_string(), b"native fixture");
    let cid = home.stage(&folder, &publisher).await;
    let admitted = admit_bundle_manifest(&walk(&folder, BUNDLE_WALK_BUDGET).unwrap()).unwrap();
    assert_eq!(admitted.kind, BundleKind::Provider);
    assert!(admitted.component.is_empty());
    assert!(admitted.files.is_empty());
    let manifest: elastos_common::CapsuleManifest = serde_json::from_value(json).unwrap();
    assert_eq!(
        admitted.surface,
        BundleAuthoritySurface {
            needs: manifest.asks,
            provides: manifest.provides,
            authority: manifest.authority,
        }
    );
    assert_eq!(
        home.run(&cid, None).await.unwrap_err().to_string(),
        "bundle_member_kind_refused: a provider is not started by its own CID"
    );
    assert!(home.calls().is_empty());
    assert!(home.runtime.list_capsules().await.is_empty());

    let folder = home.bundle(
        "program-surface",
        &self::manifest("program-surface"),
        &quiet_component(),
    );
    let admitted = admit_bundle_manifest(&walk(&folder, BUNDLE_WALK_BUDGET).unwrap()).unwrap();
    assert_eq!(
        admitted.surface,
        BundleAuthoritySurface {
            needs: Vec::new(),
            provides: None,
            authority: None,
        }
    );
}

/// R-provider-trust: even a refused provider field is judged after CID and trust.
#[tokio::test]
async fn provider_trust_precedes_manifest_admission() {
    let publisher = key(121);
    let stranger = key(122);
    let home = Home::trusting(&[&publisher]).await;
    let mut json = provider_manifest();
    // The empty list survives the typed walk and reaches the key gate.
    json["capabilities"] = serde_json::json!([]);
    json["asks"] = serde_json::json!([]);
    let folder = home.bundle("trust", &json.to_string(), b"native fixture");
    // An older store can contain a provider the current staging gate refuses.
    let cid = bundle_cid(&folder).unwrap();
    let slot = bundle_slot(&home.data(), &cid.parse().unwrap());
    fs::create_dir_all(&slot).unwrap();
    fs::copy(folder.join("capsule.json"), slot.join("capsule.json")).unwrap();
    fs::copy(folder.join(ENTRYPOINT), slot.join(ENTRYPOINT)).unwrap();
    fs::write(
        bundle_signature_path(&home.data(), &cid.parse().unwrap()),
        signed(&cid, &publisher),
    )
    .unwrap();
    assert_eq!(
        home.run(&cid, None).await.unwrap_err(),
        BundleRefusal::ManifestFieldRefused("capabilities".into())
    );
    home.trust(&[&stranger]).await;
    assert_eq!(
        home.run(&cid, None).await.unwrap_err(),
        BundleRefusal::SignatureNotAccepted
    );
    fs::remove_file(bundle_signature_path(&home.data(), &cid.parse().unwrap())).unwrap();
    assert_eq!(
        home.run(&cid, None).await.unwrap_err(),
        BundleRefusal::Unsigned
    );
    home.overwrite(&cid, ENTRYPOINT, b"changed native fixture");
    assert_eq!(
        home.run(&cid, None).await.unwrap_err().code(),
        "bundle_cid_mismatch"
    );
    assert!(home.calls().is_empty());
}

/// R-provider-keys/shape: each row names the guard it exercises.
#[tokio::test]
async fn provider_admission_refuses_unsafe_surfaces() {
    use crate::bundle_admission::admit_bundle_manifest;
    use elastos_bundle_identity::checked_bundle_within as walk;
    let home = Home::trusting(&[]).await;
    let mut rows = Vec::new();
    for key in [
        "agent",
        "capabilities",
        "permissions",
        "providers",
        "interfaces",
        "microvm",
        "viewer",
        "model_content",
        "signature",
    ] {
        let mut json = provider_manifest();
        // A null optional key survives the typed reader; the key gate owns it.
        if key == "permissions" {
            json[key] = serde_json::json!({});
        } else if key == "capabilities" || key == "interfaces" {
            json[key] = serde_json::json!([]);
        } else {
            json[key] = serde_json::Value::Null;
        }
        rows.push((
            key.to_string(),
            json,
            "bundle_manifest_field_refused",
            key.to_string(),
        ));
    }
    // Nobody holds a provider of this kind to what it says of itself.
    let mut says = provider_manifest();
    says["interfaces"] = serde_json::json!([{
        "id": "elastos.example", "version": "0.1.0",
        "methods": [{
            "id": "example.show", "description": "show", "risk": "read",
            "approval": "runtime_policy", "audit": "event", "operation": "show",
            "resource": "localhost://example/show"
        }]
    }]);
    rows.push((
        "says".into(),
        says,
        "bundle_manifest_field_refused",
        "interfaces".into(),
    ));
    for provides in [
        "elastos://*",
        "elastos://",
        "elastos:///",
        "elastos://.",
        "elastos://..",
        "elastos://../*",
        "elastos://?/*",
        "elastos://#/*",
        "elastos://net?x/*",
        "elastos://example/../*",
        "elastos://example /x",
        "elastos://example\nx",
        "elastos://Example/*",
        "elastos://example.com/*",
        "elastos://example/sub/*",
        "elastos://net:80/*",
        "elastos://user@net/*",
        "elastos://[::1]/*",
        "elastos://net%2fhttp",
        "elastos://%2f/*",
        "elastos://0a/*",
        "elastos://-a/*",
        "elastos://K/*",
        "elastos://ſ/*",
        "elastos://ı/*",
        "elastos://aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa/*",
    ] {
        let mut json = provider_manifest();
        json["provides"] = provides.into();
        rows.push((
            provides.into(),
            json,
            "bundle_manifest_invalid",
            "provides".into(),
        ));
    }
    for (resource, code) in [
        ("elastos://*", "bundle_ask_too_wide"),
        ("elastos://net/*", "bundle_manifest_invalid"),
        ("elastos:///net/*", "bundle_manifest_invalid"),
        ("elastos://./net/*", "bundle_manifest_invalid"),
        (
            "localhost://ElastOS//SystemServices/Example/*",
            "bundle_manifest_invalid",
        ),
        ("localhost://ElastOS/*", "bundle_manifest_invalid"),
        (
            "localhost://ElastOS/systemservices/*",
            "bundle_manifest_invalid",
        ),
        ("elastos://NET/*", "bundle_manifest_invalid"),
    ] {
        let mut json = provider_manifest();
        json["asks"][0]["resource"] = resource.into();
        rows.push((resource.into(), json, code, resource.into()));
    }
    for resource in [
        "elastos://foo/../net/*",
        "localhost://Public/../ElastOS/*",
        "localhost://Users/../ElastOS/SystemServices/*",
        "localhost://ElastOS/%53ystemServices/*",
        "localhost://ElastOS/SystemServices/*",
        "localhost://Users/self/Documents/photos/*",
        "localhost://ElastOS./*",
        "elastos://%6eet/*",
        "elastos://net:80/*",
        "elastos://user@net/*",
        "elastos://[::1]/*",
        "elastos://net%2fhttp",
        "localhost:// ElastOS/*",
        "localhost:// /ElastOS/SystemServices/Publisher",
        "localhost://ElastOS ",
        "localhost:// ElastOS/SystemServices/*",
        "elastos://net?x",
        "elastos://net#x",
        "elastos://net",
        "elastos://net/http",
        "localhost://ElastOS",
        "localhost://ElastOS/SystemServices/Publisher",
        "localhost://elastos",
        "localhost://elastos/systemservices/publisher",
        "localhost://elastos/*",
        "localhost://elastos/systemservices/*",
        "elastos://network?x",
        "elastos://network#x",
        "elastos://network%2fhttp",
        "elastos://network:80/*",
        "elastos://user@network/*",
        "elastos://[::1]/*",
        "elastos://network x",
        "elastos://network\nx",
        "elastos://network\tx",
        "elastos://Network/*",
        "elastos://K/*",
        "elastos://ſ/*",
        "elastos://ı/*",
        "elastos://network/a*b",
        "elastos://network/*/x",
        "elastos://network/**",
        "elastos://network/*/*",
        "elastos://network/",
        "elastos://network/.",
        "localhost://users/",
        "localhost:///users",
    ] {
        let mut json = provider_manifest();
        json["asks"][0]["resource"] = resource.into();
        rows.push((
            resource.into(),
            json,
            "bundle_manifest_invalid",
            if resource.chars().any(char::is_control) {
                format!("{resource:?}")
            } else {
                resource.into()
            },
        ));
    }
    let mut wasm = provider_manifest();
    wasm["type"] = "wasm".into();
    wasm.as_object_mut().unwrap().remove("execution");
    wasm.as_object_mut().unwrap().remove("runtime_abi");
    rows.push((
        "wasm".into(),
        wasm,
        "bundle_not_a_component",
        "native-provider".into(),
    ));
    let mut missing = provider_manifest();
    missing["entrypoint"] = "missing".into();
    rows.push((
        "missing".into(),
        missing,
        "bundle_manifest_invalid",
        "entrypoint".into(),
    ));
    let mut external = provider_manifest();
    external["requires"] = serde_json::json!([{"name": "needed", "kind": "external"}]);
    rows.push((
        "external".into(),
        external,
        "bundle_requirement_unpinned",
        "needed".into(),
    ));
    for (index, (name, json, code, detail)) in rows.into_iter().enumerate() {
        let folder = home.bundle(
            &format!("row-{index}"),
            &json.to_string(),
            b"native fixture",
        );
        let bundle =
            walk(&folder, BUNDLE_WALK_BUDGET).unwrap_or_else(|err| panic!("{name}: {err}"));
        let refusal = admit_bundle_manifest(&bundle).unwrap_err();
        assert_eq!(refusal.code(), code, "{name}: {refusal}");
        assert!(refusal.to_string().contains(&detail), "{name}: {refusal}");
    }
    // The guards refuse the spellings above and still admit a scoped
    // provider: one legitimate wildcard provides, one legitimate bare-name
    // provides, and one legitimate ask.
    let mut local = provider_manifest();
    local["provides"] = "localhost://foo/*".into();
    local["authority"]["capabilities"][0]["resource"] = "localhost://foo/*".into();
    let folder = home.bundle("localhost-foo", &local.to_string(), b"native fixture");
    let admitted = admit_bundle_manifest(&walk(&folder, BUNDLE_WALK_BUDGET).unwrap()).unwrap();
    assert_eq!(admitted.kind, crate::bundle_admission::BundleKind::Provider);
    let mut scoped = provider_manifest();
    scoped["provides"] = "elastos://example-sub/*".into();
    scoped["asks"][0]["resource"] = "elastos://network/photos/*".into();
    let folder = home.bundle("scoped", &scoped.to_string(), b"native fixture");
    let admitted = admit_bundle_manifest(&walk(&folder, BUNDLE_WALK_BUDGET).unwrap()).unwrap();
    assert_eq!(admitted.kind, crate::bundle_admission::BundleKind::Provider);
    let mut bare = provider_manifest();
    bare["provides"] = "elastos://example".into();
    bare["asks"][0]["resource"] = "elastos://network/http".into();
    let folder = home.bundle("bare", &bare.to_string(), b"native fixture");
    let admitted = admit_bundle_manifest(&walk(&folder, BUNDLE_WALK_BUDGET).unwrap()).unwrap();
    assert_eq!(admitted.kind, crate::bundle_admission::BundleKind::Provider);
    let mut invalid = provider_manifest();
    invalid["authority"]["reason"] = "".into();
    let folder = home.bundle("invalid-authority", &invalid.to_string(), b"native fixture");
    assert!(walk(&folder, BUNDLE_WALK_BUDGET)
        .unwrap_err()
        .to_string()
        .contains("authority"));
}

/// R-provider-inert: every pin position refuses an admitted provider by kind.
#[tokio::test]
async fn provider_pins_stay_inert_under_program_content_and_page() {
    let publisher = key(123);
    let home = Home::trusting(&[&publisher]).await;
    let cid = home
        .staged(
            "provider",
            &provider_manifest().to_string(),
            b"native fixture",
            &publisher,
        )
        .await;
    let pin = [("example-provider", cid.as_str())];
    let program = home
        .staged(
            "program",
            &manifest_pinning("program", &pin),
            &quiet_component(),
            &publisher,
        )
        .await;
    assert_eq!(
        home.run(&program, None).await.unwrap_err(),
        under(
            "example-provider",
            crate::bundle_admission::misplaced(
                crate::bundle_admission::BundleKind::Provider,
                Some(crate::bundle_admission::BundleKind::Program)
            )
        )
    );
    let content = home
        .staged(
            "content",
            &content_manifest("content", &pin).to_string(),
            b"content",
            &publisher,
        )
        .await;
    assert_eq!(
        home.run(&content, None).await.unwrap_err(),
        under(
            "example-provider",
            crate::bundle_admission::misplaced(
                crate::bundle_admission::BundleKind::Provider,
                Some(crate::bundle_admission::BundleKind::Page)
            )
        )
    );
    let page = home
        .staged(
            "page",
            &page_manifest("page", &pin).to_string(),
            b"page",
            &publisher,
        )
        .await;
    let content = home
        .staged(
            "page-content",
            &content_manifest("page-content", &[("page", &page)]).to_string(),
            b"content",
            &publisher,
        )
        .await;
    assert!(
        matches!(home.run(&content, None).await.unwrap_err(), BundleRefusal::Requirement { refusal, .. }
        if matches!(*refusal, BundleRefusal::ViewerCoreInvalid(ref why) if why.contains("a provider")))
    );
    assert!(home.calls().is_empty());
    assert!(home.runtime.list_capsules().await.is_empty());
}

/// S3 staging reads only the admitted surface, and every CID keeps its own decision.
#[cfg(unix)]
#[tokio::test]
async fn provider_install_stage_projects_only_admitted_facts_and_deduplicates_cids() {
    use crate::provider_install as install;
    use elastos_bundle_identity::checked_bundle_within as walk;
    let publisher = key(123);
    let home = Home::trusting(&[&publisher]).await;
    let mut manifest = provider_manifest();
    manifest["description"] = "HOSTILE description".into();
    manifest["author"] = "HOSTILE author".into();
    manifest["authority"]["reason"] = "HOSTILE reason".into();
    manifest["authority"]["capabilities"][0]["operations"] =
        serde_json::json!(["put", "get", "get"]);
    manifest["asks"][0]["actions"] = serde_json::json!(["write", "read"]);
    manifest["authority"]["rights"] = serde_json::json!([
        {"id":"storage","rules":["HOSTILE rules"]},
        {"id":"bound-executable","rules":["HOSTILE rules"]}
    ]);
    let source = home.bundle("install", &manifest.to_string(), b"native fixture");
    let cid = home.stage(&source, &publisher).await;
    assert_eq!(home.stage(&source, &publisher).await, cid);
    let pending = install::pending(&home.data()).unwrap();
    assert_eq!(pending.len(), 1);
    let request = &pending[0];
    assert_eq!(request.bundle_cid, cid);
    let signer = home
        .runtime
        .check_bundle_signature(
            &bundle_signature_path(&home.data(), &cid.parse().unwrap()),
            &cid.parse().unwrap(),
        )
        .await
        .unwrap()
        .signer_did;
    assert_eq!(request.publisher_did, signer);
    assert_eq!(request.scheme, "example");
    assert_eq!(request.operations, ["get", "put"]);
    assert_eq!(request.asks, [format!("{PROBE} (read, write)")]);
    assert_eq!(request.rights, ["bound-executable", "storage"]);
    assert!(!serde_json::to_string(request).unwrap().contains("HOSTILE"));
    let now = crate::auth::now_ts();
    let principal = crate::auth::upsert_principal_for_binding_as_role(
        &home.data(),
        elastos_runtime::auth::ProofBinding::passkey_webauthn(
            elastos_runtime::auth::PasskeyWebAuthnBinding {
                credential_id: "provider-card-owner".into(),
                public_key: "provider-card-test-key".into(),
                sign_count: 1,
                user_verified: true,
                origin: "http://localhost:61180".into(),
                rp_id: "localhost".into(),
                created_at: now,
                last_used_at: now,
                revoked_at: None,
            },
        ),
        crate::auth::passkey_credential_principal_id("localhost", "provider-card-owner").unwrap(),
        crate::auth::RuntimePrincipalRole::Admin,
        now,
    )
    .unwrap();
    let cards = crate::api::gateway::inbox_request_entries_for_test(
        &home.data(),
        &principal.principal_id,
        Some(&principal.proof_binding_id),
        crate::auth::PrincipalKind::Human,
    )
    .await;
    let cards: Vec<_> = cards
        .into_iter()
        .filter(|card| card.1 == "provider_install_request")
        .collect();
    assert_eq!(cards.len(), 1);
    assert_eq!(cards[0].0, format!("provider-install-request:{cid}"));
    assert_eq!(cards[0].2, format!("Scheme: example\nOperations: get, put\nAsks: {PROBE} (read, write)\nRights: bound-executable, storage\nBundle CID: {cid}\nPublisher: {signer}"));
    assert!(!cards[0].2.contains("HOSTILE"));
    crate::api::gateway::approve_bundle_for_start_test(&home.data(), &cid).await;
    home.stage(&source, &publisher).await;
    assert!(install::pending(&home.data()).unwrap().is_empty());
    let admitted =
        crate::bundle_admission::admit_bundle_manifest(&walk(&source, BUNDLE_WALK_BUDGET).unwrap())
            .unwrap();
    assert!(install::record_staged_provider(
        &home.data(),
        &cid,
        "did:key:other",
        &admitted.surface
    )
    .is_err());
    manifest["asks"][0]["resource"] = "elastos://network/new/*".into();
    let source = home.bundle("edited", &manifest.to_string(), b"native fixture");
    let next = home.stage(&source, &publisher).await;
    assert_ne!(next, cid);
    let pending = install::pending(&home.data()).unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].bundle_cid, next);
    assert_eq!(pending[0].asks, ["elastos://network/new/* (read, write)"]);
    install::with_store(&home.data(), false, |s| {
        assert!(s.grants.contains_key(&cid));
        assert!(!s.grants.contains_key(&next));
        Ok(((), false))
    })
    .unwrap();
    assert!(home.calls().is_empty());
    assert!(home.runtime.list_capsules().await.is_empty());
    assert!(home
        .run(&cid, None)
        .await
        .unwrap_err()
        .to_string()
        .contains("a provider"));
}

/// S3 admits after signature verification and before creating any stored slot or card.
#[cfg(unix)]
#[tokio::test]
async fn provider_install_stage_refuses_overbroad_and_unknown_fields_before_slot() {
    let publisher = key(124);
    let home = Home::trusting(&[&publisher]).await;
    for (index, wide) in [false, true].into_iter().enumerate() {
        let mut manifest = provider_manifest();
        if wide {
            manifest["asks"][0]["resource"] = "elastos://*".into();
        } else {
            manifest["interfaces"] = serde_json::json!([]);
        }
        let source = home.bundle(
            &format!("unsafe-{index}"),
            &manifest.to_string(),
            b"native fixture",
        );
        let cid = bundle_cid(&source).unwrap();
        let sig = home.dir.path().join("install.sig.json");
        fs::write(&sig, signed(&cid, &publisher)).unwrap();
        let refusal = stage_bundle(&home.runtime, &home.data(), &source, &sig)
            .await
            .unwrap_err();
        assert_eq!(
            refusal.code(),
            if wide {
                "bundle_ask_too_wide"
            } else {
                "bundle_manifest_field_refused"
            }
        );
        assert!(!bundle_slot(&home.data(), &cid.parse().unwrap()).exists());
        assert!(!bundle_signature_path(&home.data(), &cid.parse().unwrap()).exists());
        assert!(crate::provider_install::pending(&home.data())
            .unwrap()
            .is_empty());
    }
}

#[cfg(unix)]
#[tokio::test]
async fn provider_install_stage_records_only_after_signature_commit() {
    let publisher = key(125);
    let home = Home::trusting(&[&publisher]).await;
    let source = home.bundle(
        "signature-commit",
        &provider_manifest().to_string(),
        b"native fixture",
    );
    let cid = bundle_cid(&source).unwrap();
    let sig = home.dir.path().join("install.sig.json");
    fs::write(&sig, signed(&cid, &publisher)).unwrap();
    let signature_path = bundle_signature_path(&home.data(), &cid.parse().unwrap());
    fs::create_dir_all(&signature_path).unwrap();
    assert!(stage_bundle(&home.runtime, &home.data(), &source, &sig)
        .await
        .is_err());
    assert!(crate::provider_install::pending(&home.data())
        .unwrap()
        .is_empty());
    assert!(!home
        .data()
        .join("ElastOS/System/Auth/provider-install-grants.json")
        .exists());
}

#[cfg(unix)]
#[tokio::test]
async fn provider_install_stage_second_trusted_publisher_preserves_first_signature() {
    let first = key(126);
    let second = key(127);
    let home = Home::trusting(&[&first, &second]).await;
    let source = home.bundle(
        "publisher-collision",
        &provider_manifest().to_string(),
        b"native fixture",
    );
    let cid = home.stage(&source, &first).await;
    let signature = bundle_signature_path(&home.data(), &cid.parse().unwrap());
    let before = fs::read(&signature).unwrap();
    let store = home
        .data()
        .join("ElastOS/System/Auth/provider-install-grants.json");
    let store_before = fs::read(&store).unwrap();
    let next_signature = home.dir.path().join("second.sig.json");
    fs::write(&next_signature, signed(&cid, &second)).unwrap();
    let error = stage_bundle(&home.runtime, &home.data(), &source, &next_signature)
        .await
        .unwrap_err();
    assert!(
        error.to_string().contains("provider publisher changed"),
        "{error}"
    );
    assert_eq!(
        fs::read(signature).unwrap(),
        before,
        "refused publisher replaced the first signature"
    );
    assert_eq!(fs::read(&store).unwrap(), store_before);
    // The same refusal protects an already approved CID.
    crate::provider_install::with_store(&home.data(), false, |s| {
        let request = s.pending.remove(&cid).unwrap();
        s.grants.insert(
            cid.clone(),
            crate::provider_install::Grant {
                request,
                granted_by_principal_id: "fixture-owner".into(),
                proof_binding_id: "fixture-proof".into(),
                granted_at: 1,
                signed_approval: None,
            },
        );
        Ok(((), true))
    })
    .unwrap();
    let granted_before = fs::read(&store).unwrap();
    assert!(
        stage_bundle(&home.runtime, &home.data(), &source, &next_signature)
            .await
            .unwrap_err()
            .to_string()
            .contains("provider publisher changed")
    );
    assert_eq!(
        fs::read(bundle_signature_path(&home.data(), &cid.parse().unwrap())).unwrap(),
        before
    );
    assert_eq!(fs::read(&store).unwrap(), granted_before);
    assert!(home.calls().is_empty());
    assert!(home.runtime.list_capsules().await.is_empty());
}

#[cfg(unix)]
#[tokio::test]
async fn provider_install_stage_refuses_real_escaped_passkey_request_size_before_writes() {
    let publisher = key(128);
    let home = Home::trusting(&[&publisher]).await;
    let mut manifest = provider_manifest();
    // Each quote occupies two JSON bytes. Raw field length is below 64 KiB,
    // while the actual canonical approval request is above that limit.
    manifest["authority"]["capabilities"][0]["operations"] =
        serde_json::json!(["\"".repeat(33_000)]);
    let source = home.bundle("oversize-card", &manifest.to_string(), b"native fixture");
    let cid = bundle_cid(&source).unwrap();
    let signature = home.dir.path().join("oversize.sig.json");
    fs::write(&signature, signed(&cid, &publisher)).unwrap();
    let error = stage_bundle(&home.runtime, &home.data(), &source, &signature)
        .await
        .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("install approval request exceeds the passkey request limit"),
        "{error}"
    );
    assert!(!bundle_slot(&home.data(), &cid.parse().unwrap()).exists());
    assert!(!bundle_signature_path(&home.data(), &cid.parse().unwrap()).exists());
    assert!(!home
        .data()
        .join("ElastOS/System/Auth/provider-install-grants.json")
        .exists());
    assert!(home.calls().is_empty());
}

#[cfg(unix)]
pub(crate) mod app_parts;
#[cfg(unix)]
pub(crate) mod browser_app;
#[cfg(unix)]
pub(crate) mod screen_kit;
#[cfg(unix)]
mod system_app;

#[cfg(unix)]
mod approved_provider_start {
    use super::*;
    use crate::provider_install::{
        self as install, start_approved_provider_bundle as start,
        stop_approved_provider_bundle as stop,
    };
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    use elastos_bundle_identity::checked_bundle_within as walk;
    use elastos_runtime::provider::{ProviderError, ResourceAction, ResourceResponse};

    fn register_bundle_cleanup(
        heavy: &crate::test_support::HeavyTestPermit,
        home: &Home,
        registry: &Arc<ProviderRegistry>,
    ) {
        let runtime = home.runtime.clone();
        let registry = registry.clone();
        let dir = home.dir.clone();
        heavy.on_release(async move {
            install::shutdown_approved_providers(&runtime, &registry).await;
            drop(dir);
        });
    }

    // A freestanding Linux probe uses exactly the DID floor; libc startup
    // cannot add unapproved TLS, thread or rseq calls before the first Init.
    const LINUX_PROBE: &str = r#"
#if defined(__x86_64__)
#define READ 0
#define WRITE 1
#define CLOSE 3
#define SOCKET 41
#define CONNECT 42
#define OPENAT 257
#define READLINKAT 267
static long call4(long n, long a, long b, long c, long d) {
    long out;
    register long r10 __asm__("r10") = d;
    __asm__ volatile("syscall" : "=a"(out) : "a"(n), "D"(a), "S"(b), "d"(c), "r"(r10) : "rcx", "r11", "memory");
    return out;
}
__attribute__((naked,noreturn)) void _start(void) {
    __asm__ volatile("xor %ebp,%ebp\n andq $-16,%rsp\n call main\n mov %eax,%edi\n mov $231,%eax\n syscall");
}
#elif defined(__aarch64__)
#define READ 63
#define WRITE 64
#define CLOSE 57
#define SOCKET 198
#define CONNECT 203
#define OPENAT 56
#define READLINKAT 78
static long call4(long n, long a, long b, long c, long d) {
    register long x0 __asm__("x0") = a;
    register long x1 __asm__("x1") = b;
    register long x2 __asm__("x2") = c;
    register long x3 __asm__("x3") = d;
    register long x8 __asm__("x8") = n;
    __asm__ volatile("svc #0" : "+r"(x0) : "r"(x1), "r"(x2), "r"(x3), "r"(x8) : "memory", "cc");
    return x0;
}
__asm__(".text\n.globl _start\n.type _start,%function\n_start:\n bl main\n mov x8,#94\n svc #0\n");
#else
#error unsupported probe architecture
#endif
#define call(n,a,b,c) call4(n,a,b,c,0)
static char line[131072];
static int contains(const char *text, const char *needle) {
    for (; *text; ++text) {
        const char *a = text, *b = needle;
        while (*a && *b && *a == *b) { ++a; ++b; }
        if (!*b) return 1;
    }
    return 0;
}
static void reply(const char *text) {
    long len = 0;
    while (text[len]) ++len;
    while (len > 0) {
        long written = call(WRITE, 1, (long)text, len);
        if (written <= 0) return;
        text += written; len -= written;
    }
}
static void number(unsigned long value) {
    char bytes[24]; int len = 0;
    do { bytes[len++] = (char)('0' + value % 10); value /= 10; } while (value);
    while (len > 0) call(WRITE, 1, (long)(bytes + --len), 1);
}
static unsigned long own_pid(void) {
    char text[32]; unsigned long pid = 0;
    long len = call4(READLINKAT, -100, (long)"/proc/self", (long)text, sizeof(text));
    for (long i = 0; i < len; ++i) {
        if (text[i] < '0' || text[i] > '9') return 0;
        pid = pid * 10 + (unsigned long)(text[i] - '0');
    }
    return pid;
}
int main(void) {
    for (;;) {
        long size = 0;
        while (size < (long)sizeof(line) - 1) {
            long got = call(READ, 0, (long)(line + size), 1);
            if (got <= 0) return 0;
            if (line[size++] == '\n') break;
        }
        line[size] = 0;
        if (contains(line, "\"op\":\"shutdown\"")) { reply("{\"status\":\"ok\"}\n"); return 0; }
        if (contains(line, "\"op\":\"init\"")) { reply("{\"status\":\"ok\"}\n"); continue; }
        long fd = call(OPENAT, -100, (long)SECRET, 0);
        long net = call(SOCKET, 2, 1, 0);
        long network_result = net;
        if (net >= 0) {
            struct { unsigned short family, port; unsigned int addr; char pad[8]; } address = {2, 2304, 0x0100007f, {0}};
            network_result = call(CONNECT, net, (long)&address, sizeof(address));
            call(CLOSE, net, 0, 0);
        }
        if (fd >= 0) call(CLOSE, fd, 0, 0);
        int network_allowed = network_result != -1 && network_result != -13;
        if (network_allowed && fd >= 0) reply("{\"status\":\"ok\",\"data\":{\"content\":[1,1");
        else if (network_allowed) reply("{\"status\":\"ok\",\"data\":{\"content\":[1,0");
        else if (fd >= 0) reply("{\"status\":\"ok\",\"data\":{\"content\":[0,1");
        else reply("{\"status\":\"ok\",\"data\":{\"content\":[0,0");
        unsigned long pid = own_pid();
        for (int i = 0; i < 4; ++i) { reply(","); number((pid >> (8 * i)) & 255); }
        reply("]}}\n");
    }
}
"#;

    /// `note` is a file in the folder that Home names to the provider at init.
    const REMEMBER_FOLDER: &str = r#"
static char note[4096];
static void remember(const char *text) {
    const char *key = "\"base_path\":\"", *name = "/note";
    long size = 0;
    for (; *text; ++text) {
        const char *a = text, *b = key;
        while (*a && *b && *a == *b) { ++a; ++b; }
        if (!*b) { text = a; break; }
    }
    while (*text && *text != '"' && size < 4000) note[size++] = *text++;
    while (*name) note[size++] = *name++;
    note[size] = 0;
}
"#;

    async fn trust(home: &Home, publishers: &[&SigningKey]) {
        use sha2::{Digest, Sha256};
        let rows = publishers
            .iter()
            .map(|publisher| {
                let did = crate::crypto::encode_did_key(&publisher.verifying_key()).unwrap();
                let text = hex::encode(&Sha256::digest(publisher.verifying_key().as_bytes())[..8]);
                let fingerprint = text
                    .as_bytes()
                    .chunks(4)
                    .map(|s| std::str::from_utf8(s).unwrap())
                    .collect::<Vec<_>>()
                    .join("-");
                serde_json::json!({"did":did,"fingerprint":fingerprint,"approved_at":1700000000})
            })
            .collect::<Vec<_>>();
        let value: toml::Value =
            toml::Value::try_from(serde_json::json!({"trusted_publishers":rows})).unwrap();
        fs::create_dir_all(home.data()).unwrap();
        fs::write(
            home.data().join("config.toml"),
            toml::to_string(&value).unwrap(),
        )
        .unwrap();
        home.runtime
            .configure_capsule_admission(&home.data(), &[], false)
            .await
            .unwrap();
    }

    async fn fixture(executable: bool) -> (Home, String) {
        fixture_with_shutdown(executable, "clean").await
    }

    async fn fixture_manifest(
        executable: bool,
        adjust: impl FnOnce(&mut serde_json::Value),
    ) -> (Home, String) {
        fixture_options(executable, "clean", false, adjust).await
    }

    async fn fixture_with_shutdown(executable: bool, shutdown: &str) -> (Home, String) {
        fixture_options(executable, shutdown, false, |_| {}).await
    }

    async fn fixture_options(
        executable: bool,
        shutdown: &str,
        legacy_slot: bool,
        adjust: impl FnOnce(&mut serde_json::Value),
    ) -> (Home, String) {
        let (home, source) = fixture_source(executable, shutdown, adjust).await;
        let cid = if legacy_slot {
            legacy_provider_slot(&home, source)
        } else {
            home.stage(&source, &key(144)).await
        };
        (home, cid)
    }

    async fn fixture_source(
        executable: bool,
        shutdown: &str,
        adjust: impl FnOnce(&mut serde_json::Value),
    ) -> (Home, PathBuf) {
        let publisher = key(144);
        let home = Home::trusting(&[&publisher]).await;
        trust(&home, &[&publisher]).await;
        let mut manifest = provider_manifest();
        manifest["authority"]["rights"] = serde_json::json!([{
            "id": "bound-executable", "rules": [r#"(allow process-exec (literal (param "PROVIDER_EXECUTABLE")))"#]
        }]);
        adjust(&mut manifest);
        let binary = if executable {
            let source = home.dir.path().join("probe.c");
            let target = home.dir.path().join("probe");
            let secret = home.dir.path().join("outside-secret");
            fs::write(&secret, b"private fixture bytes").unwrap();
            let code = if cfg!(target_os = "linux") {
                LINUX_PROBE
            } else {
                r#"
#include <stdio.h>
#include <string.h>
#include <unistd.h>
#include <fcntl.h>
#include <sys/socket.h>
#include <netinet/in.h>
#include <errno.h>
int main(void) {
    char line[131072];
    setvbuf(stdout, NULL, _IONBF, 0);
    while (fgets(line, sizeof(line), stdin)) {
        if (strstr(line, "\"op\":\"shutdown\"")) { puts("{\"status\":\"ok\"}"); return 0; }
        if (strstr(line, "\"op\":\"init\"")) { puts("{\"status\":\"ok\"}"); continue; }
        int fd = open(SECRET, O_RDONLY);
        int net = socket(AF_INET, SOCK_STREAM, 0);
        int network_error = net < 0 ? errno : 0;
        if (net >= 0) {
            struct sockaddr_in addr = {0}; addr.sin_family = AF_INET;
            addr.sin_port = htons(9); addr.sin_addr.s_addr = htonl(0x7f000001);
            int result = connect(net, (struct sockaddr*)&addr, sizeof(addr));
            network_error = result < 0 ? errno : 0; close(net);
        }
        unsigned int pid = (unsigned int)getpid();
        printf("{\"status\":\"ok\",\"data\":{\"content\":[%d,%d,%u,%u,%u,%u]}}\n", network_error != EPERM && network_error != EACCES, fd >= 0, pid & 255, (pid >> 8) & 255, (pid >> 16) & 255, (pid >> 24) & 255);
        if (fd >= 0) close(fd);
    }
    return 0;
}
"#
            };
            let code = match shutdown {
                "hang" => code.replace("return 0; }", "for (;;) {} }"),
                "nonzero" => code.replace("return 0; }", "return 23; }"),
                "exit-after-init" => {
                    // Stay up after the init reply so the parent can finish
                    // registration, then exit. An immediate return can die
                    // inside init and never become a running provider.
                    let macos_hold_then_exit = concat!(
                        r#"puts("{\"status\":\"ok\"}"); "#,
                        "usleep(200000); return 0;",
                    );
                    let linux_hold_then_exit = concat!(
                        r#"reply("{\"status\":\"ok\"}\n"); "#,
                        "{ volatile unsigned pause = 0; ",
                        "while (pause < 80000000u) pause++; } ",
                        "return 0;",
                    );
                    let exited = code
                        .replace(
                            r#"puts("{\"status\":\"ok\"}"); continue;"#,
                            macos_hold_then_exit,
                        )
                        .replace(
                            r#"reply("{\"status\":\"ok\"}\n"); continue;"#,
                            linux_hold_then_exit,
                        );
                    assert!(
                        exited != code,
                        "exit-after-init left the provider running after init"
                    );
                    exited
                }
                // Looks for a note in its own folder, and writes one if there is none.
                "keeps-a-note" => {
                    let kept = code
                        .replace("int main(void) {", &format!("{REMEMBER_FOLDER}int main(void) {{"))
                        .replace(
                            r#""\"op\":\"init\"")) {"#,
                            r#""\"op\":\"init\"")) { remember(line);"#,
                        )
                        .replace(
                            "int fd = open(SECRET, O_RDONLY);",
                            concat!(
                                "int fd = open(note, O_RDONLY); ",
                                "if (fd < 0) { int made = open(note, O_WRONLY | O_CREAT, 0600); ",
                                "if (made >= 0) close(made); }",
                            ),
                        )
                        .replace(
                            "long fd = call(OPENAT, -100, (long)SECRET, 0);",
                            concat!(
                                "long fd = call(OPENAT, -100, (long)note, 0); ",
                                "if (fd < 0) { long made = call4(OPENAT, -100, (long)note, 0x41, 0600); ",
                                "if (made >= 0) call(CLOSE, made, 0, 0); }",
                            ),
                        );
                    assert!(kept.contains("open(note") || kept.contains("(long)note"));
                    kept
                }
                _ => code.to_string(),
            };
            fs::write(&source, code).unwrap();
            let compiler = if cfg!(target_os = "macos") {
                "/usr/bin/clang"
            } else {
                "cc"
            };
            let mut command = std::process::Command::new(compiler);
            command.args(["-O2", "-Wall", "-Wextra", "-Werror"]);
            if cfg!(target_os = "linux") {
                command.args([
                    "-static",
                    "-nostdlib",
                    "-ffreestanding",
                    "-fno-builtin",
                    "-fno-stack-protector",
                    "-fno-pie",
                    "-no-pie",
                    "-Wl,-e,_start",
                ]);
            }
            let output = command
                .arg(format!(
                    "-DSECRET={}",
                    serde_json::to_string(&secret.to_string_lossy()).unwrap()
                ))
                .arg(&source)
                .arg("-o")
                .arg(&target)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            fs::read(target).unwrap()
        } else {
            b"invalid executable: refusal must precede spawn".to_vec()
        };
        let source = home.bundle("approved", &manifest.to_string(), &binary);
        (home, source)
    }

    // Restore a signed slot from before staging checked records and pinned dependencies.
    fn legacy_provider_slot(home: &Home, source: PathBuf) -> String {
        use crate::bundle_admission::{admit_bundle_manifest, walk_folder};
        let publisher = key(144);
        let cid = bundle_cid(&source).unwrap();
        let slot = bundle_slot(&home.data(), &cid.parse().unwrap());
        plant_signature(&home.data(), &cid, &publisher);
        fs::rename(source, &slot).unwrap();
        let walked = walk_folder(&slot, BUNDLE_WALK_BUDGET).unwrap();
        let admitted = admit_bundle_manifest(&walked.bundle).unwrap();
        install::stage_provider(
            &home.data(),
            &cid,
            &did(&publisher.verifying_key()),
            &admitted.surface,
            Some(&admitted.manifest.name),
            admitted.kind,
            || Ok(()),
        )
        .unwrap();
        cid
    }

    async fn approve(home: &Home, cid: &str) {
        crate::api::gateway::approve_bundle_for_start_test(&home.data(), cid).await;
    }

    async fn refused(home: &Home, registry: &Arc<ProviderRegistry>, cid: &str, code: &str) {
        let error = start(&home.runtime, registry, &home.data(), cid)
            .await
            .unwrap_err();
        assert!(format!("{error:#}").contains(code), "{error:#}");
        assert!(registry.schemes().await.is_empty());
        assert!(home
            .runtime
            .running_bundle_providers
            .lock()
            .await
            .is_empty());
        assert!(
            no_provider_folder(&home.data()),
            "refusal precedes confined spawn"
        );
    }

    async fn update(home: &Home, old: &str, scheme: &str, more: bool) -> String {
        update_manifest(home, old, scheme, more, |_| {}).await
    }

    async fn update_manifest(
        home: &Home,
        old: &str,
        scheme: &str,
        more: bool,
        adjust: impl FnOnce(&mut serde_json::Value),
    ) -> String {
        let slot = bundle_slot(&home.data(), &old.parse().unwrap());
        let mut manifest: serde_json::Value =
            serde_json::from_slice(&fs::read(slot.join("capsule.json")).unwrap()).unwrap();
        manifest["version"] = "0.2.0".into();
        manifest["provides"] = format!("elastos://{scheme}/*").into();
        manifest["authority"]["capabilities"][0]["resource"] =
            format!("elastos://{scheme}/*").into();
        if more {
            manifest["authority"]["capabilities"][0]["operations"] =
                serde_json::json!(["get", "put"]);
            manifest["authority"]["rights"].as_array_mut().unwrap().push(serde_json::json!({"id":"storage", "rules":[r#"(allow file-read* (literal (param "STORAGE_PARENT")))"#, r#"(allow file-read* file-write* (subpath (param "STORAGE_ROOT")))"#]}));
        }
        adjust(&mut manifest);
        let bytes = fs::read(slot.join(ENTRYPOINT)).unwrap();
        let source = home.bundle("update", &manifest.to_string(), &bytes);
        home.stage(&source, &key(144)).await
    }

    #[tokio::test]
    async fn provider_update_delta_card_and_refusal_preserve_saved_grant() {
        let (home, old) = fixture(false).await;
        approve(&home, &old).await;
        let path = home
            .data()
            .join("ElastOS/System/Auth/provider-install-grants.json");
        let before = fs::read(&path).unwrap();
        let new = update(&home, &old, "updated", true).await;
        let card = crate::api::gateway::bundle_card_for_start_test(&home.data()).await;
        assert_eq!(card["title"], "Update updated");
        assert!(
            card["body"]
                .as_str()
                .unwrap()
                .starts_with("Scheme: updated\nOperations: put\nAsks: \nRights: storage:"),
            "{card}"
        );
        crate::api::gateway::decide_bundle_for_start_test(&home.data(), &new, false).await;
        assert_eq!(fs::read(&path).unwrap(), before);
    }

    #[tokio::test]
    async fn provider_update_bounds_oversized_rules_with_markers() {
        let (home, old) = fixture(false).await;
        approve(&home, &old).await;
        let long_rule = "r".repeat(2_000);
        let new = update_manifest(&home, &old, "updated", false, |manifest| {
            manifest["authority"]["rights"]
                .as_array_mut()
                .unwrap()
                .push(serde_json::json!({
                    "id": "storage",
                    "rules": [
                        long_rule.clone(),
                        "rule-2",
                        "rule-3",
                        "rule-4",
                        "rule-5",
                        "rule-6",
                    ]
                }));
        })
        .await;
        let card = crate::api::gateway::bundle_card_for_start_test(&home.data()).await;
        assert_eq!(card["title"], "Update updated");
        let body = card["body"].as_str().unwrap();
        assert!(
            body.contains("storage: ")
                && body.contains("... (and 1840 more chars)")
                && body.contains("and 2 more"),
            "oversized rules must be bounded with explicit markers: {body}"
        );
        assert!(
            !body.contains(&long_rule) && !body.contains("rule-5") && !body.contains("rule-6"),
            "oversized or excess rules leaked into the Inbox card: {body}"
        );
        assert!(body.len() < 1_500, "update card was not bounded: {body}");
        assert_eq!(
            card["request_binding"]["bundle_cid"],
            serde_json::json!(new)
        );
    }

    #[tokio::test]
    async fn provider_update_poll_uses_stored_card_without_bundle_walk() {
        let (home, old) = fixture(false).await;
        approve(&home, &old).await;
        let new = update(&home, &old, "updated", true).await;
        // Corrupt the staged bundle on disk so any bundle walk on poll fails.
        home.overwrite(&new, "capsule.json", b"corrupt");
        let card = crate::api::gateway::bundle_card_for_start_test(&home.data()).await;
        assert_eq!(card["title"], "Update updated");
        let body = card["body"].as_str().unwrap();
        assert!(
            body.starts_with("Scheme: updated\nOperations: put\nAsks: \nRights: storage:"),
            "poll walked the bundle instead of using the stored delta card: {card}"
        );
        assert!(!body.contains("Update details could not be read"), "{card}");
        assert!(!body.contains("bound-executable"), "{card}");
        // Removing the stored card exercises the legacy unreadable-bundle fallback.
        install::with_store(&home.data(), false, |s| {
            s.update_cards.remove(&new);
            Ok(((), true))
        })
        .unwrap();
        let fallback = crate::api::gateway::bundle_card_for_start_test(&home.data()).await;
        assert_eq!(fallback["title"], "Update updated");
        assert!(
            fallback["body"]
                .as_str()
                .unwrap()
                .contains("Update details could not be read"),
            "{fallback}"
        );
    }

    #[tokio::test]
    async fn provider_update_same_asks_transfers_signed_grant_without_card() {
        let (home, old) = fixture(false).await;
        approve(&home, &old).await;
        let new = update(&home, &old, "example", false).await;
        assert!(install::pending(&home.data()).unwrap().is_empty());
        // A second update waits for this switch, so it cannot skip the live predecessor.
        let source = home.dir.path().join("source/update");
        let mut manifest: serde_json::Value =
            serde_json::from_slice(&fs::read(source.join("capsule.json")).unwrap()).unwrap();
        manifest["version"] = "0.3.0".into();
        fs::write(source.join("capsule.json"), manifest.to_string()).unwrap();
        let next = bundle_cid(&source).unwrap();
        let signature = home.dir.path().join("next.sig.json");
        fs::write(&signature, signed(&next, &key(144))).unwrap();
        let record = home
            .data()
            .join("ElastOS/System/Auth/provider-install-grants.json");
        let before = fs::read(&record).unwrap();
        let error = stage_bundle(&home.runtime, &home.data(), &source, &signature)
            .await
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("provider update already pending"),
            "{error}"
        );
        assert_eq!(fs::read(record).unwrap(), before);
        assert!(!bundle_slot(&home.data(), &next.parse().unwrap()).exists());
        let registry = Arc::new(ProviderRegistry::new());
        let error = start(&home.runtime, &registry, &home.data(), &new)
            .await
            .unwrap_err();
        assert!(
            !format!("{error:#}").contains("provider_install_"),
            "the inherited grant must pass before the invalid fixture executable: {error:#}"
        );
        install::with_store(&home.data(), false, |s| {
            assert!(s.grants.contains_key(&old));
            assert!(s.grants[&new].signed_approval.is_some());
            Ok(((), false))
        })
        .unwrap();
    }

    #[tokio::test]
    async fn provider_update_same_asks_reserves_pending_card_capacity() {
        let (home, old) = fixture_manifest(false, |manifest| {
            manifest["authority"]["capabilities"][0]["operations"] = serde_json::json!((0..400)
                .map(|n| format!("operation-{n:04}"))
                .collect::<Vec<_>>());
        })
        .await;
        approve(&home, &old).await;
        install::with_store(&home.data(), false, |s| {
            let mut filler = s.grants[&old].clone();
            filler.request.bundle_cid = "filler".into();
            filler.request.scheme = "filler1".into();
            filler.signed_approval = None;
            filler.granted_by_principal_id.clear();
            s.grants.insert("filler".into(), filler);
            let used = serde_json::to_vec_pretty(s)?.len();
            s.grants.get_mut("filler").unwrap().granted_by_principal_id =
                "f".repeat(install::MAX_BYTES - 32_000 - used);
            Ok(((), true))
        })
        .unwrap();
        let slot = bundle_slot(&home.data(), &old.parse().unwrap());
        let manifest: serde_json::Value =
            serde_json::from_slice(&fs::read(slot.join("capsule.json")).unwrap()).unwrap();
        let mut pending_authority: elastos_common::ProviderAuthority =
            serde_json::from_value(manifest["authority"].clone()).unwrap();
        pending_authority.capabilities[0].resource = "elastos://pending/*".into();
        pending_authority.capabilities[0].operations = vec!["get".into()];
        let pending_surface = crate::bundle_admission::BundleAuthoritySurface {
            needs: serde_json::from_value(manifest["asks"].clone()).unwrap(),
            provides: Some("elastos://pending/*".into()),
            authority: Some(pending_authority),
        };
        install::record_staged_provider(
            &home.data(),
            "pending-card",
            "did:key:pending",
            &pending_surface,
        )
        .unwrap();
        let path = home
            .data()
            .join("ElastOS/System/Auth/provider-install-grants.json");
        let before = fs::read(&path).unwrap();
        // Prepare a genuine signed same-asks update, then exercise staging directly
        // so rejection can assert that its bundle persistence callback was skipped.
        let mut manifest: serde_json::Value =
            serde_json::from_slice(&fs::read(slot.join("capsule.json")).unwrap()).unwrap();
        manifest["version"] = "0.2.0".into();
        let source = home.bundle(
            "capacity-update",
            &manifest.to_string(),
            &fs::read(slot.join(ENTRYPOINT)).unwrap(),
        );
        let new = bundle_cid(&source).unwrap();
        let signature = home.dir.path().join("capacity-update.sig.json");
        fs::write(&signature, signed(&new, &key(144))).unwrap();
        let error = stage_bundle(&home.runtime, &home.data(), &source, &signature)
            .await
            .unwrap_err();
        assert!(
            format!("{error:#}").contains("provider install store is full"),
            "{error:#}"
        );
        assert_eq!(fs::read(&path).unwrap(), before);
        assert!(!bundle_slot(&home.data(), &new.parse().unwrap()).exists());
        approve(&home, "pending-card").await;
        install::with_store(&home.data(), false, |s| {
            assert!(s.grants.contains_key(&old));
            assert!(s.grants.contains_key("pending-card"));
            assert!(s.pending.is_empty());
            Ok(((), false))
        })
        .unwrap();
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    async fn wait_replacement_settled(home: &Home, cid: &str) {
        tokio::time::timeout(Duration::from_secs(30), async {
            loop {
                if install::with_store(&home.data(), false, |s| {
                    Ok((!s.replacements.contains_key(cid), false))
                })
                .unwrap()
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("provider replacement must settle");
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn provider_update_pending_restart_keeps_old_serving_through_owner_decision() {
        let heavy = crate::test_support::enter_heavy_test().await;
        for approved in [false, true] {
            let (home, old) = fixture(true).await;
            approve(&home, &old).await;
            let _host = crate::host_lock::acquire_host_process_lock(
                &home.data(),
                "gateway",
                "restart-update",
            )
            .unwrap();
            let registry = Arc::new(ProviderRegistry::new());
            register_bundle_cleanup(&heavy, &home, &registry);
            crate::test_support::on_provider_runtime(start(
                &home.runtime,
                &registry,
                &home.data(),
                &old,
            ))
            .await
            .unwrap();
            let new = update(&home, &old, "updated", true).await;
            install::shutdown_approved_providers(&home.runtime, &registry).await;
            assert!(registry.schemes().await.is_empty());
            assert!(home
                .runtime
                .running_bundle_providers
                .lock()
                .await
                .is_empty());
            let registry = Arc::new(ProviderRegistry::new());
            register_bundle_cleanup(&heavy, &home, &registry);
            crate::test_support::on_provider_runtime(install::start_all_approved_providers(
                &home.runtime,
                &registry,
                &home.data(),
            ))
            .await;
            let pid = probe(&registry).await;
            assert!(!registry.has_provider("updated").await);
            assert!(crate::test_support::on_provider_runtime(start(
                &home.runtime,
                &registry,
                &home.data(),
                &new
            ))
            .await
            .is_err());
            let worker = crate::test_support::on_provider_runtime(async {
                install::watch_updates(&home.runtime, &registry, &home.data())
            })
            .await;
            tokio::time::sleep(std::time::Duration::from_millis(550)).await;
            assert_eq!(probe(&registry).await, pid);
            crate::api::gateway::decide_bundle_for_start_test(&home.data(), &new, approved).await;
            if approved {
                wait_replacement_settled(&home, &new).await;
                assert!(registry.has_provider("updated").await);
                assert!(!registry.has_provider("example").await);
                assert!(registry
                    .route(
                        "elastos://updated/probe",
                        "fixture",
                        ResourceAction::Read,
                        None
                    )
                    .await
                    .is_ok());
            } else {
                tokio::time::sleep(std::time::Duration::from_millis(550)).await;
                assert_eq!(probe(&registry).await, pid);
                assert!(install::pending(&home.data()).unwrap().is_empty());
            }
            drop(worker);
            install::shutdown_approved_providers(&home.runtime, &registry).await;
        }
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn provider_update_delta_keeps_old_serving_until_owner_approval() {
        let heavy = crate::test_support::enter_heavy_test().await;
        let (home, old) = fixture(true).await;
        approve(&home, &old).await;
        let _host =
            crate::host_lock::acquire_host_process_lock(&home.data(), "gateway", "update").unwrap();
        let registry = Arc::new(ProviderRegistry::new());
        register_bundle_cleanup(&heavy, &home, &registry);
        crate::test_support::on_provider_runtime(start(
            &home.runtime,
            &registry,
            &home.data(),
            &old,
        ))
        .await
        .unwrap();
        let pid = probe(&registry).await;
        let new = update(&home, &old, "updated", true).await;
        crate::test_support::on_provider_runtime(install::start_all_approved_providers(
            &home.runtime,
            &registry,
            &home.data(),
        ))
        .await;
        assert_eq!(probe(&registry).await, pid);
        assert!(!registry.has_provider("updated").await);
        assert!(crate::test_support::on_provider_runtime(start(
            &home.runtime,
            &registry,
            &home.data(),
            &new
        ))
        .await
        .is_err());
        let card = crate::api::gateway::bundle_card_for_start_test(&home.data()).await;
        assert_eq!(card["title"], "Update updated");
        assert!(
            card["body"]
                .as_str()
                .unwrap()
                .starts_with("Scheme: updated\nOperations: put\nAsks: \nRights: storage:"),
            "{card}"
        );
        assert!(!card["body"].as_str().unwrap().contains("bound-executable"));
        approve(&home, &new).await;
        crate::test_support::on_provider_runtime(install::start_all_approved_providers(
            &home.runtime,
            &registry,
            &home.data(),
        ))
        .await;
        assert!(!registry.has_provider("example").await);
        assert!(registry
            .route(
                "elastos://updated/probe",
                "fixture",
                ResourceAction::Read,
                None
            )
            .await
            .is_ok());
        install::with_store(&home.data(), false, |s| {
            assert!(!s.grants.contains_key(&old));
            assert_eq!(s.grants[&new].request.scheme, "updated");
            Ok(((), false))
        })
        .unwrap();
        stop(&home.runtime, &registry, &new).await.unwrap();
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn provider_update_refused_successor_keeps_old_claims_serving() {
        let heavy = crate::test_support::enter_heavy_test().await;
        let (home, old) = fixture(true).await;
        approve(&home, &old).await;
        let _host =
            crate::host_lock::acquire_host_process_lock(&home.data(), "gateway", "update").unwrap();
        let registry = Arc::new(ProviderRegistry::new());
        register_bundle_cleanup(&heavy, &home, &registry);
        crate::test_support::on_provider_runtime(start(
            &home.runtime,
            &registry,
            &home.data(),
            &old,
        ))
        .await
        .unwrap();
        let pid = probe(&registry).await;
        let new = update_manifest(&home, &old, "updated", true, |manifest| {
            // A partial storage template is refused by the same start gate as
            // an install. Approval does not widen or repair declared rights.
            manifest["authority"]["rights"][1]["rules"]
                .as_array_mut()
                .unwrap()
                .remove(0);
        })
        .await;
        approve(&home, &new).await;
        let error = crate::test_support::on_provider_runtime(start(
            &home.runtime,
            &registry,
            &home.data(),
            &new,
        ))
        .await
        .unwrap_err();
        assert!(
            format!("{error:#}").contains("rule text differs"),
            "{error:#}"
        );
        crate::test_support::on_provider_runtime(install::start_all_approved_providers(
            &home.runtime,
            &registry,
            &home.data(),
        ))
        .await;
        assert_eq!(probe(&registry).await, pid);
        assert!(!registry.has_provider("updated").await);
        stop(&home.runtime, &registry, &old).await.unwrap();
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn provider_update_refusal_keeps_old_bytes_and_process() {
        let heavy = crate::test_support::enter_heavy_test().await;
        let (home, old) = fixture(true).await;
        approve(&home, &old).await;
        let registry = Arc::new(ProviderRegistry::new());
        register_bundle_cleanup(&heavy, &home, &registry);
        crate::test_support::on_provider_runtime(start(
            &home.runtime,
            &registry,
            &home.data(),
            &old,
        ))
        .await
        .unwrap();
        let pid = probe(&registry).await;
        let path = home
            .data()
            .join("ElastOS/System/Auth/provider-install-grants.json");
        let before = fs::read(&path).unwrap();
        let slot = bundle_slot(&home.data(), &old.parse().unwrap());
        let original = walk(&slot, BUNDLE_WALK_BUDGET).unwrap().cid();
        let new = update(&home, &old, "updated", false).await;
        let card = crate::api::gateway::bundle_card_for_start_test(&home.data()).await;
        assert_eq!(card["title"], "Update updated");
        crate::api::gateway::decide_bundle_for_start_test(&home.data(), &new, false).await;
        assert_eq!(fs::read(path).unwrap(), before);
        assert_eq!(walk(&slot, BUNDLE_WALK_BUDGET).unwrap().cid(), original);
        assert_eq!(probe(&registry).await, pid);
        assert!(!registry.has_provider("updated").await);
        stop(&home.runtime, &registry, &old).await.unwrap();
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn provider_update_same_asks_swaps_without_card() {
        let heavy = crate::test_support::enter_heavy_test().await;
        let (home, old) = fixture(true).await;
        approve(&home, &old).await;
        let _host =
            crate::host_lock::acquire_host_process_lock(&home.data(), "gateway", "update").unwrap();
        let registry = Arc::new(ProviderRegistry::new());
        register_bundle_cleanup(&heavy, &home, &registry);
        crate::test_support::on_provider_runtime(start(
            &home.runtime,
            &registry,
            &home.data(),
            &old,
        ))
        .await
        .unwrap();
        let pid = probe(&registry).await;
        let new = update(&home, &old, "example", false).await;
        assert!(install::pending(&home.data()).unwrap().is_empty());
        crate::test_support::on_provider_runtime(install::start_all_approved_providers(
            &home.runtime,
            &registry,
            &home.data(),
        ))
        .await;
        assert_ne!(probe(&registry).await, pid);
        assert!(registry
            .get_with_owner("example")
            .await
            .unwrap()
            .0
            .starts_with(&format!("capsule:{new}:")));
        stop(&home.runtime, &registry, &new).await.unwrap();
    }
    // This also runs without OS confinement: refusal must preserve the signed
    // predecessor and release the replacement even when Home starts after reboot.
    #[tokio::test(start_paused = true)]
    async fn provider_update_worker_failed_start_rolls_back_and_accepts_fixed_update() {
        for same_asks in [true, false] {
            let (home, old) = fixture(false).await;
            approve(&home, &old).await;
            let original = install::with_store(&home.data(), false, |s| {
                Ok((serde_json::to_value(&s.grants[&old])?, false))
            })
            .unwrap();
            let _host =
                crate::host_lock::acquire_host_process_lock(&home.data(), "gateway", "update")
                    .unwrap();
            let runtime = Arc::clone(&home.runtime);
            let registry = Arc::new(ProviderRegistry::new());
            let worker = install::watch_updates(&runtime, &registry, &home.data());
            // Bytes that cannot run never leave a provider directory behind.
            tokio::time::sleep(std::time::Duration::from_millis(550)).await;
            assert!(no_provider_folder(&home.data()));
            let new = update_manifest(&home, &old, "example", !same_asks, |m| {
                if same_asks {
                    m["authority"]["rights"] = serde_json::json!([]);
                } else {
                    m["authority"]["rights"][1]["rules"] = serde_json::json!(["invalid template"]);
                }
            })
            .await;
            if !same_asks {
                approve(&home, &new).await;
            }
            tokio::time::timeout(std::time::Duration::from_secs(4), async {
                loop {
                    if install::with_store(&home.data(), false, |s| {
                        Ok((!s.replacements.contains_key(&new), false))
                    })
                    .unwrap()
                    {
                        break;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                }
            })
            .await
            .expect("a refused replacement must settle");
            install::with_store(&home.data(), false, |s| {
                assert_eq!(serde_json::to_value(&s.grants[&old])?, original);
                assert!(!s.grants.contains_key(&new));
                Ok(((), false))
            })
            .unwrap();
            // A fixed, distinct successor can be staged after failure.
            let fixed = update_manifest(&home, &old, "example", false, |m| {
                m["version"] = "0.3.0".into();
            })
            .await;
            let saved = fs::read(
                home.data()
                    .join("ElastOS/System/Auth/provider-install-grants.json"),
            )
            .unwrap();
            tokio::time::sleep(std::time::Duration::from_millis(550)).await;
            assert_eq!(
                fs::read(
                    home.data()
                        .join("ElastOS/System/Auth/provider-install-grants.json")
                )
                .unwrap(),
                saved,
                "failed worker retried without backoff"
            );
            drop(worker);
            // The refused successor's watcher delay is 4s. Sleep past that
            // wake so a worker that survived drop would change the grant file.
            tokio::time::sleep(std::time::Duration::from_millis(4300)).await;
            assert_eq!(
                fs::read(
                    home.data()
                        .join("ElastOS/System/Auth/provider-install-grants.json")
                )
                .unwrap(),
                saved,
                "dropped worker kept running"
            );
            install::with_store(&home.data(), false, |s| {
                assert_eq!(s.replacements.get(&fixed), Some(&old));
                Ok(((), false))
            })
            .unwrap();
        }
    }

    /// Whether the provider found a note in its folder. It writes one otherwise.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    async fn found_a_note(registry: &ProviderRegistry) -> bool {
        let uri = "elastos://example/probe";
        let answer = registry.route(uri, "fixture", ResourceAction::Read, None);
        match answer.await.unwrap() {
            ResourceResponse::Data(data) => data[1] == 1,
            other => panic!("probe response: {other:?}"),
        }
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    async fn keeps_a_note() -> (Home, String) {
        fixture_options(true, "keeps-a-note", false, |manifest| {
            let rights = manifest["authority"]["rights"].as_array_mut().unwrap();
            rights.push(serde_json::json!({"id": "storage", "rules": [
                r#"(allow file-read* (literal (param "STORAGE_PARENT")))"#,
                r#"(allow file-read* file-write* (subpath (param "STORAGE_ROOT")))"#
            ]}));
        })
        .await
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn an_updated_provider_finds_what_the_version_before_it_saved() {
        let heavy = crate::test_support::enter_heavy_test().await;
        // Also on a Home where each version still has a folder of its own.
        for earlier_home in [false, true] {
            let (home, first) = keeps_a_note().await;
            approve(&home, &first).await;
            let data = home.data();
            let earlier = data.join(format!("provider-{first}"));
            if earlier_home {
                fs::create_dir(&earlier).unwrap();
                fs::write(earlier.join("note"), b"saved by the first version").unwrap();
            }
            let _host =
                crate::host_lock::acquire_host_process_lock(&data, "gateway", "saved").unwrap();
            let registry = Arc::new(ProviderRegistry::new());
            register_bundle_cleanup(&heavy, &home, &registry);
            let start_all = || {
                crate::test_support::on_provider_runtime(install::start_all_approved_providers(
                    &home.runtime,
                    &registry,
                    &data,
                ))
            };
            start_all().await;
            assert_eq!(found_a_note(&registry).await, earlier_home);

            let second = update(&home, &first, "example", false).await;
            start_all().await;
            let (owner, _) = registry.get_with_owner("example").await.unwrap();
            assert!(owner.starts_with(&format!("capsule:{second}:")), "{owner}");
            assert!(
                found_a_note(&registry).await,
                "the update lost what the version before it saved"
            );
            assert!(!earlier.exists(), "a second folder of the same provider");
            stop(&home.runtime, &registry, &second).await.unwrap();
        }
    }

    /// The approvals of a Home where `new` has already taken over from `old`.
    fn settle(home: &Home, old: &str, new: &str) {
        install::with_store(&home.data(), false, |store| {
            assert!(store.grants.remove(old).is_some() && store.grants.contains_key(new));
            assert_eq!(store.replacements.remove(new).as_deref(), Some(old));
            Ok(((), true))
        })
        .unwrap();
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn an_update_that_earlier_started_empty_finds_the_saved_files() {
        let heavy = crate::test_support::enter_heavy_test().await;
        let (home, first) = keeps_a_note().await;
        approve(&home, &first).await;
        let second = update(&home, &first, "example", false).await;
        settle(&home, &first, &second);
        let data = home.data();
        for version in [&first, &second] {
            fs::create_dir(data.join(format!("provider-{version}"))).unwrap();
        }
        let note = data.join(format!("provider-{first}/note"));
        fs::write(note, b"saved by the first version").unwrap();
        let _host = crate::host_lock::acquire_host_process_lock(&data, "gateway", "saved").unwrap();
        let registry = Arc::new(ProviderRegistry::new());
        register_bundle_cleanup(&heavy, &home, &registry);
        crate::test_support::on_provider_runtime(install::start_all_approved_providers(
            &home.runtime,
            &registry,
            &data,
        ))
        .await;
        let (owner, _) = registry.get_with_owner("example").await.unwrap();
        assert!(owner.starts_with(&format!("capsule:{second}:")), "{owner}");
        assert!(
            found_a_note(&registry).await,
            "the saved files stayed in the folder of the first version"
        );
        stop(&home.runtime, &registry, &second).await.unwrap();
    }

    /// The bytes of this fixture cannot run, so only Home touches the folders.
    #[tokio::test]
    async fn the_version_staged_last_with_files_gives_its_folder() {
        // Which of three versions hold files, and whose files go on.
        for (with_files, goes_on) in [(0, None), (1, Some(0)), (2, Some(1)), (3, Some(2))] {
            let (home, first) = fixture(false).await;
            trust(&home, &[&key(144), &key(145)]).await;
            approve(&home, &first).await;
            let second = update(&home, &first, "example", false).await;
            settle(&home, &first, &second);
            let third = update_manifest(&home, &second, "example", false, |manifest| {
                manifest["version"] = "0.3.0".into();
            })
            .await;
            settle(&home, &second, &third);
            // Another publisher's provider of this name, and another one of this publisher.
            let mut strangers = Vec::new();
            for (name, scheme, publisher) in [
                ("example-provider", "other", key(145)),
                ("another-provider", "another", key(144)),
            ] {
                let slot = bundle_slot(&home.data(), &first.parse().unwrap());
                let manifest = fs::read(slot.join("capsule.json")).unwrap();
                let mut manifest: serde_json::Value = serde_json::from_slice(&manifest).unwrap();
                manifest["name"] = name.into();
                manifest["provides"] = format!("elastos://{scheme}/*").into();
                manifest["authority"]["capabilities"][0]["resource"] = manifest["provides"].clone();
                let bytes = fs::read(slot.join(ENTRYPOINT)).unwrap();
                let source = home.bundle(scheme, &manifest.to_string(), &bytes);
                strangers.push(home.stage(&source, &publisher).await);
            }
            // The running version is the oldest here, as after an attempt to go back.
            let data = home.data();
            let staged = [&third, &first, &second, &strangers[0], &strangers[1]];
            for (seconds, version) in (1..).zip(staged) {
                let signature = bundle_signature_path(&data, &version.parse().unwrap());
                let signature = fs::File::options().write(true).open(signature).unwrap();
                let time = std::time::UNIX_EPOCH + Duration::from_secs(seconds);
                signature.set_modified(time).unwrap();
            }
            let versions = [&first, &second, &third];
            let folder = |version: &str| data.join(format!("provider-{version}"));
            let saving = versions[..with_files].iter().copied().chain(&strangers);
            for version in versions.iter().copied().chain(&strangers) {
                fs::create_dir(folder(version)).unwrap();
            }
            for version in saving.clone() {
                fs::write(folder(version).join("note"), version).unwrap();
            }

            let registry = Arc::new(ProviderRegistry::new());
            let started = start(&home.runtime, &registry, &data, &third).await;
            assert!(started.is_err(), "these bytes cannot run");
            let goes_on = goes_on.map(|version: usize| versions[version]);
            let taken = fs::read_dir(&data).unwrap().find_map(|entry| {
                let name = entry.unwrap().file_name().into_string().unwrap();
                name.starts_with("provider-data-").then_some(name)
            });
            let taken = taken.map(|name| fs::read_to_string(data.join(name).join("note")).unwrap());
            assert_eq!(taken.as_ref(), goes_on, "{with_files} versions with files");
            for version in saving.filter(|version| Some(*version) != goes_on) {
                let note = fs::read_to_string(folder(version).join("note")).unwrap();
                assert_eq!(&note, version, "another folder was touched");
            }
        }
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn unlock(data: &Path) {
        elastos_identity::load_or_create_did(data).unwrap();
        let phrase = zeroize::Zeroizing::new("test Home passphrase".to_string());
        crate::HomeKeyVault::unlock_with_kek(data, phrase).unwrap();
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn a_lock_stops_approved_providers_until_home_is_unlocked() {
        let heavy = crate::test_support::enter_heavy_test().await;
        let (home, cid) = fixture(true).await;
        let data = home.data();
        unlock(&data);
        approve(&home, &cid).await;
        let _host = crate::host_lock::acquire_host_process_lock(&data, "gateway", "lock").unwrap();
        let registry = Arc::new(ProviderRegistry::new());
        register_bundle_cleanup(&heavy, &home, &registry);
        let worker = crate::test_support::on_provider_runtime(async {
            install::watch_updates(&home.runtime, &registry, &data)
        })
        .await;
        // More often than a provider that fails may try again.
        for _ in 0..=install::LIVE_START_ATTEMPTS {
            tokio::time::timeout(Duration::from_secs(30), async {
                while !example_provider_registered(&registry).await {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            })
            .await
            .expect("an open Home runs its approved provider");
            let pid = probe(&registry).await;

            crate::HomeKeyVault::lock(&data);
            let locked = crate::api::home_lock_gateway::stop_apps(&data);
            locked.await.unwrap();
            assert_ne!(unsafe { libc::kill(pid, 0) }, 0, "it runs on");
            assert!(!example_provider_registered(&registry).await);
            // A whole pass, as at the start of a Home, and a start by its CID.
            crate::test_support::on_provider_runtime(install::start_all_approved_providers(
                &home.runtime,
                &registry,
                &data,
            ))
            .await;
            assert!(!example_provider_registered(&registry).await);
            let refused = start(&home.runtime, &registry, &data, &cid).await;
            assert_eq!(refused.unwrap_err().to_string(), "home_locked");
            unlock(&data);
        }
        drop(worker);
        install::shutdown_approved_providers(&home.runtime, &registry).await;
    }

    /// Home is locked while an approved update starts. The approval stays.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn a_lock_during_the_start_of_an_update_keeps_its_approval() {
        let (home, old) = fixture(false).await;
        let data = home.data();
        unlock(&data);
        approve(&home, &old).await;
        let new = update(&home, &old, "example", false).await;
        let _host = crate::host_lock::acquire_host_process_lock(&data, "gateway", "lock").unwrap();
        let grants = data.join("ElastOS/System/Auth/provider-install-grants.json");
        let before = fs::read(&grants).unwrap();
        let registry = Arc::new(ProviderRegistry::new());
        let held = install::lock_lifecycle(&data).await.unwrap();
        let mut pass = Box::pin(install::start_all_approved_providers(
            &home.runtime,
            &registry,
            &data,
        ));
        // The pass saw an open Home and waits to start the update.
        assert!(futures_util::poll!(&mut pass).is_pending());
        crate::HomeKeyVault::lock(&data);
        drop(held);
        pass.await;
        assert!(registry.schemes().await.is_empty());
        install::with_store(&data, false, |store| {
            assert!(store.grants.contains_key(&new));
            assert_eq!(store.replacements.get(&new), Some(&old));
            Ok(((), false))
        })
        .unwrap();
        assert_eq!(fs::read(&grants).unwrap(), before);
    }

    async fn wait_for_live_starts(data: &Path, target: u64, limit: Duration) {
        let result = tokio::time::timeout(limit, async {
            while install::live_watch_starts(data) < target {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await;
        assert!(
            result.is_ok(),
            "live starts stayed at {} and did not reach {target}",
            install::live_watch_starts(data)
        );
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    async fn example_provider_registered(registry: &ProviderRegistry) -> bool {
        registry.has_provider("example").await
    }

    /// Compiles on the parent (uses fixture + approve). Fails there because the
    /// live watcher only started replacements; passes when ordinary grants start.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn newly_approved_provider_starts_while_home_is_running() {
        let heavy = crate::test_support::enter_heavy_test().await;
        let (home, cid) = fixture(true).await;
        let registry = Arc::new(ProviderRegistry::new());
        register_bundle_cleanup(&heavy, &home, &registry);
        let _host =
            crate::host_lock::acquire_host_process_lock(&home.data(), "serve", "live-provider")
                .unwrap();
        let runtime = Arc::clone(&home.runtime);
        let data = home.data();
        let worker = crate::test_support::on_provider_runtime({
            let runtime = Arc::clone(&runtime);
            let registry = Arc::clone(&registry);
            let data = data.clone();
            async move { install::watch_updates(&runtime, &registry, &data) }
        })
        .await;
        approve(&home, &cid).await;
        install::with_store(&data, false, |store| {
            assert!(
                store.replacements.is_empty(),
                "a first approval is not a replacement"
            );
            assert!(store.grants.contains_key(&cid));
            Ok(((), false))
        })
        .unwrap();
        tokio::time::timeout(Duration::from_secs(15), async {
            while !example_provider_registered(&registry).await {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("a newly approved provider starts while Home is running");
        drop(worker);
        crate::test_support::on_provider_runtime(install::shutdown_approved_providers(
            &runtime, &registry,
        ))
        .await;
    }

    #[tokio::test(start_paused = true)]
    async fn live_watcher_backs_off_stops_and_resets_a_broken_ordinary_grant() {
        let (home, cid) = fixture(false).await;
        approve(&home, &cid).await;
        let _host =
            crate::host_lock::acquire_host_process_lock(&home.data(), "gateway", "broken-grant")
                .unwrap();
        let runtime = Arc::clone(&home.runtime);
        let registry = Arc::new(ProviderRegistry::new());
        let data = home.data();
        let worker = install::watch_updates(&runtime, &registry, &data);
        let limit = install::LIVE_START_ATTEMPTS as u64;
        wait_for_live_starts(&data, 1, Duration::from_secs(30)).await;
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert_eq!(
            install::live_watch_starts(&data),
            1,
            "a broken grant retried inside the backoff"
        );
        wait_for_live_starts(&data, limit, Duration::from_secs(120)).await;
        assert_eq!(install::live_watch_starts(&data), limit);
        tokio::time::sleep(Duration::from_secs(20)).await;
        assert_eq!(
            install::live_watch_starts(&data),
            limit,
            "a broken grant kept starting after the live start limit"
        );
        assert_eq!(
            install::live_watch_exits(&data),
            0,
            "a start that never ran was counted as an exit"
        );
        // Same approval time after the grant was absent. A new time would also
        // reset; this is the case that stays stopped when retain_live is gone.
        let grant = install::with_store(&data, false, |store| {
            let grant = store
                .grants
                .remove(&cid)
                .expect("the broken grant is still stored");
            Ok((grant, true))
        })
        .unwrap();
        tokio::time::sleep(Duration::from_secs(1)).await;
        install::with_store(&data, false, |store| {
            store.grants.insert(cid.clone(), grant);
            Ok(((), true))
        })
        .unwrap();
        wait_for_live_starts(&data, limit + 1, Duration::from_secs(30)).await;
        drop(worker);
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn live_watcher_stops_respawn_after_a_provider_exits_following_init() {
        let heavy = crate::test_support::enter_heavy_test().await;
        let (home, cid) = fixture_with_shutdown(true, "exit-after-init").await;
        approve(&home, &cid).await;
        let registry = Arc::new(ProviderRegistry::new());
        register_bundle_cleanup(&heavy, &home, &registry);
        let _host =
            crate::host_lock::acquire_host_process_lock(&home.data(), "gateway", "exit-after-init")
                .unwrap();
        let runtime = Arc::clone(&home.runtime);
        let data = home.data();
        let worker = crate::test_support::on_provider_runtime({
            let runtime = Arc::clone(&runtime);
            let registry = Arc::clone(&registry);
            let data = data.clone();
            async move { install::watch_updates(&runtime, &registry, &data) }
        })
        .await;
        wait_for_live_starts(&data, 1, Duration::from_secs(30)).await;
        tokio::time::timeout(Duration::from_secs(10), async {
            while install::live_watch_exits(&data) < 1 {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the provider did not exit after init");
        assert_eq!(
            install::live_watch_starts(&data),
            1,
            "the provider respawned before its exit was observed"
        );
        assert!(
            !example_provider_registered(&registry).await,
            "the provider stayed registered after it exited"
        );
        tokio::time::sleep(Duration::from_millis(750)).await;
        assert_eq!(
            install::live_watch_starts(&data),
            1,
            "a provider that exits after init respawned inside the backoff"
        );
        let limit = install::LIVE_START_ATTEMPTS as u64;
        wait_for_live_starts(&data, limit, Duration::from_secs(90)).await;
        tokio::time::timeout(Duration::from_secs(15), async {
            while install::live_watch_exits(&data) < limit {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the last live start did not exit");
        assert_eq!(install::live_watch_starts(&data), limit);
        assert!(!example_provider_registered(&registry).await);
        tokio::time::sleep(Duration::from_secs(3)).await;
        assert_eq!(
            install::live_watch_starts(&data),
            limit,
            "a provider that exits after init kept respawning after the live start limit"
        );
        assert_eq!(install::live_watch_exits(&data), limit);
        drop(worker);
        crate::test_support::on_provider_runtime(install::shutdown_approved_providers(
            &runtime, &registry,
        ))
        .await;
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn provider_update_worker_same_scheme_refusal_preserves_process_and_grant() {
        let heavy = crate::test_support::enter_heavy_test().await;
        for same_asks in [true, false] {
            let (home, old) = fixture(true).await;
            approve(&home, &old).await;
            let original = install::with_store(&home.data(), false, |s| {
                Ok((serde_json::to_value(&s.grants[&old])?, false))
            })
            .unwrap();
            let _host =
                crate::host_lock::acquire_host_process_lock(&home.data(), "gateway", "update")
                    .unwrap();
            let registry = Arc::new(ProviderRegistry::new());
            register_bundle_cleanup(&heavy, &home, &registry);
            crate::test_support::on_provider_runtime(start(
                &home.runtime,
                &registry,
                &home.data(),
                &old,
            ))
            .await
            .unwrap();
            let pid = probe(&registry).await;
            let runtime = Arc::clone(&home.runtime);
            let worker = crate::test_support::on_provider_runtime(async {
                install::watch_updates(&runtime, &registry, &home.data())
            })
            .await;
            let new = update_manifest(&home, &old, "example", !same_asks, |m| {
                if same_asks {
                    m["authority"]["rights"] = serde_json::json!([]);
                } else {
                    m["authority"]["rights"][1]["rules"] = serde_json::json!(["invalid template"]);
                }
            })
            .await;
            if !same_asks {
                approve(&home, &new).await;
            }
            wait_replacement_settled(&home, &new).await;
            assert_eq!(probe(&registry).await, pid);
            install::with_store(&home.data(), false, |s| {
                assert_eq!(serde_json::to_value(&s.grants[&old])?, original);
                assert!(!s.grants.contains_key(&new));
                assert!(s.replacements.is_empty());
                Ok(((), false))
            })
            .unwrap();
            let fixed = update_manifest(&home, &old, "example", false, |m| {
                m["version"] = "0.3.0".into();
            })
            .await;
            wait_replacement_settled(&home, &fixed).await;
            assert_ne!(
                probe(&registry).await,
                pid,
                "fixed update did not replace the predecessor"
            );
            drop(worker);
            stop(&home.runtime, &registry, &fixed).await.unwrap();
        }
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn provider_update_worker_approval_and_same_asks_switch_then_drop() {
        let heavy = crate::test_support::enter_heavy_test().await;
        for same_asks in [true, false] {
            let (home, old) = fixture(true).await;
            approve(&home, &old).await;
            let _host =
                crate::host_lock::acquire_host_process_lock(&home.data(), "gateway", "update")
                    .unwrap();
            let registry = Arc::new(ProviderRegistry::new());
            register_bundle_cleanup(&heavy, &home, &registry);
            let runtime = Arc::clone(&home.runtime);
            let worker = crate::test_support::on_provider_runtime(async {
                install::watch_updates(&runtime, &registry, &home.data())
            })
            .await;
            tokio::time::timeout(std::time::Duration::from_secs(15), async {
                while !registry.has_provider("example").await {
                    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                }
            })
            .await
            .expect("a newly approved provider starts while Home is running");
            let pid = probe(&registry).await;
            let new = update(&home, &old, "example", !same_asks).await;
            if !same_asks {
                tokio::time::sleep(std::time::Duration::from_millis(550)).await;
                assert_eq!(probe(&registry).await, pid);
                approve(&home, &new).await;
            }
            wait_replacement_settled(&home, &new).await;
            assert_ne!(probe(&registry).await, pid);
            assert!(registry
                .get_with_owner("example")
                .await
                .unwrap()
                .0
                .starts_with(&format!("capsule:{new}:")));
            install::with_store(&home.data(), false, |s| {
                assert!(!s.grants.contains_key(&old));
                assert!(s.grants.contains_key(&new));
                Ok(((), false))
            })
            .unwrap();
            drop(worker);
            stop(&home.runtime, &registry, &new).await.unwrap();
        }
    }

    #[tokio::test]
    async fn provider_start_requires_exact_grant() {
        let (home, cid) = fixture(false).await;
        let registry = Arc::new(ProviderRegistry::new());
        refused(&home, &registry, &cid, "provider_install_grant_missing").await;
        approve(&home, &cid).await;
        let saved = install::with_store(&home.data(), false, |store| {
            Ok((serde_json::to_value(&store.grants[&cid])?, false))
        })
        .unwrap();
        for field in [
            "bundle_cid",
            "publisher_did",
            "scheme",
            "operations",
            "asks",
            "rights",
        ] {
            install::with_store(&home.data(), false, |store| {
                let mut grant = saved.clone();
                grant["request"][field] = if grant["request"][field].is_array() {
                    serde_json::json!(["changed"])
                } else {
                    "changed".into()
                };
                store
                    .grants
                    .insert(cid.clone(), serde_json::from_value(grant)?);
                Ok(((), true))
            })
            .unwrap();
            refused(&home, &registry, &cid, "provider_install_grant_mismatch").await;
        }
        install::with_store(&home.data(), false, |store| {
            store.grants.remove(&cid);
            Ok(((), true))
        })
        .unwrap();
        refused(&home, &registry, &cid, "provider_install_grant_missing").await;
    }

    #[tokio::test]
    async fn provider_start_requires_home_signed_approval() {
        let (home, cid) = fixture(false).await;
        let registry = Arc::new(ProviderRegistry::new());
        approve(&home, &cid).await;
        let saved = install::with_store(&home.data(), false, |store| {
            Ok((serde_json::to_value(&store.grants[&cid])?, false))
        })
        .unwrap();
        for change in [
            "missing",
            "signature",
            "reason",
            "signer_did",
            "event_type",
            "result",
            "challenge_id",
            "schema",
        ] {
            install::with_store(&home.data(), false, |store| {
                let mut grant = saved.clone();
                if change == "missing" {
                    grant["signed_approval"] = serde_json::Value::Null;
                } else {
                    grant["signed_approval"][change] = "forged".into();
                }
                if matches!(
                    change,
                    "reason" | "event_type" | "result" | "challenge_id" | "schema"
                ) {
                    let event = serde_json::from_value(grant["signed_approval"].clone())?;
                    grant["signed_approval"] =
                        serde_json::to_value(install::sign_decision(&home.data(), event)?)?;
                }
                store
                    .grants
                    .insert(cid.clone(), serde_json::from_value(grant)?);
                Ok(((), true))
            })
            .unwrap();
            refused(&home, &registry, &cid, "provider_install_approval_invalid").await;
        }
    }

    #[tokio::test]
    async fn provider_install_update_refuses_tampered_grant_principal() {
        let (home, old) = fixture(false).await;
        approve(&home, &old).await;
        install::with_store(&home.data(), false, |store| {
            store.grants.get_mut(&old).unwrap().granted_by_principal_id =
                "principal:tampered".into();
            Ok(((), true))
        })
        .unwrap();
        let record = home
            .data()
            .join("ElastOS/System/Auth/provider-install-grants.json");
        let before = fs::read(&record).unwrap();
        let slot = bundle_slot(&home.data(), &old.parse().unwrap());
        let mut manifest: serde_json::Value =
            serde_json::from_slice(&fs::read(slot.join("capsule.json")).unwrap()).unwrap();
        manifest["version"] = "0.2.0".into();
        let source = home.bundle(
            "tampered-principal",
            &manifest.to_string(),
            &fs::read(slot.join(ENTRYPOINT)).unwrap(),
        );
        let new = bundle_cid(&source).unwrap();
        let signature = home.dir.path().join("tampered-principal.sig.json");
        fs::write(&signature, signed(&new, &key(144))).unwrap();
        let error = stage_bundle(&home.runtime, &home.data(), &source, &signature)
            .await
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("provider_install_approval_invalid"),
            "{error}"
        );
        assert!(
            !bundle_slot(&home.data(), &new.parse().unwrap()).exists(),
            "a refused update wrote the successor bundle"
        );
        assert_eq!(
            fs::read(&record).unwrap(),
            before,
            "a refused update re-signed or stored a successor grant"
        );
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    async fn approved_record_fixture(
        scheme: &str,
        adjust: impl FnOnce(&mut serde_json::Value),
    ) -> (Home, String) {
        let (home, source) = fixture_source(true, "clean", |manifest| {
            manifest["provides"] = format!("elastos://{scheme}/*").into();
            manifest["authority"]["capabilities"][0]["resource"] =
                format!("elastos://{scheme}/*").into();
        })
        .await;
        let binary = fs::read(source.join(ENTRYPOINT)).unwrap();
        let publisher = key(144);
        let mut record = serde_json::json!({
            "schema": "elastos.module.v1", "name": "example-provider",
            "creator_did": did(&publisher.verifying_key()),
            "module_sha256": sha256_hex(&binary), "dependencies": [],
        });
        adjust(&mut record);
        if record.get("signature").is_none() {
            record["signature"] =
                sign_by_hand(&publisher, "elastos.module.v1", &record.to_string()).into();
        }
        fs::write(source.join("record.json"), record.to_string()).unwrap();
        let cid = legacy_provider_slot(&home, source);
        approve(&home, &cid).await;
        (home, cid)
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn approved_provider_rechecks_the_root_record_before_spawn() {
        let heavy = crate::test_support::enter_heavy_test().await;
        let scheme = "root-record-refusal";
        for (field, value, reason) in [
            ("signature", "00".repeat(64).into(), "bad signature"),
            (
                "dependencies",
                serde_json::json!([{"name":"other","sha256":"0".repeat(64)}]),
                "dependency list mismatch",
            ),
        ] {
            let (home, cid) = approved_record_fixture(scheme, |record| record[field] = value).await;
            let data = home.data();
            let grants = data.join("ElastOS/System/Auth/provider-install-grants.json");
            let before = fs::read(&grants).unwrap();
            let _host =
                crate::host_lock::acquire_host_process_lock(&data, "serve", "fixture").unwrap();
            let registry = Arc::new(ProviderRegistry::new());
            register_bundle_cleanup(&heavy, &home, &registry);
            let result = crate::test_support::on_provider_runtime(start(
                &home.runtime,
                &registry,
                &data,
                &cid,
            ))
            .await;
            if result.is_ok() {
                stop(&home.runtime, &registry, &cid).await.unwrap();
            }
            let error = result.expect_err("accepted an invalid root record");
            assert_eq!(
                error.to_string(),
                format!("bundle_record_unparsed: {reason} in record.json")
            );
            assert!(error.is::<BundleRefusal>());
            crate::test_support::on_provider_runtime(install::start_all_approved_providers(
                &home.runtime,
                &registry,
                &data,
            ))
            .await;
            assert!(!elastos_runtime::provider::provider_scheme_interned(scheme));
            assert!(no_provider_folder(&data));
            assert!(registry.schemes().await.is_empty());
            assert!(home
                .runtime
                .running_bundle_providers
                .lock()
                .await
                .is_empty());
            assert_eq!(fs::read(&grants).unwrap(), before);
        }
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn approved_provider_starts_with_a_valid_root_record() {
        let heavy = crate::test_support::enter_heavy_test().await;
        let (home, cid) = approved_record_fixture("example", |_| {}).await;
        let _host =
            crate::host_lock::acquire_host_process_lock(&home.data(), "serve", "fixture").unwrap();
        let registry = Arc::new(ProviderRegistry::new());
        register_bundle_cleanup(&heavy, &home, &registry);
        crate::test_support::on_provider_runtime(install::start_all_approved_providers(
            &home.runtime,
            &registry,
            &home.data(),
        ))
        .await;
        let pid = probe(&registry).await;
        stop(&home.runtime, &registry, &cid).await.unwrap();
        assert_ne!(unsafe { libc::kill(pid, 0) }, 0);
        assert!(registry.schemes().await.is_empty());
    }

    #[tokio::test]
    async fn provider_start_checks_walk_identity_and_trusted_signature() {
        let (home, cid) = fixture(false).await;
        let registry = Arc::new(ProviderRegistry::new());
        let parsed = cid.parse().unwrap();
        let entry = bundle_slot(&home.data(), &parsed).join(ENTRYPOINT);
        let original = fs::read(&entry).unwrap();
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&entry, fs::Permissions::from_mode(0o600)).unwrap();
        fs::write(&entry, b"changed").unwrap();
        refused(&home, &registry, &cid, "provider_bundle_cid_mismatch").await;
        fs::write(&entry, original).unwrap();
        let signature = bundle_signature_path(&home.data(), &parsed);
        fs::set_permissions(&signature, fs::Permissions::from_mode(0o600)).unwrap();
        fs::write(&signature, b"{}").unwrap();
        refused(&home, &registry, &cid, "bundle_signature_unparsed").await;
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    async fn pinned_fixture(
        dependency_manifest: &str,
        pin_name: &str,
        scheme: &str,
    ) -> (Home, String, String) {
        let source = tempfile::tempdir().unwrap();
        let component = quiet_component();
        fs::write(source.path().join("capsule.json"), dependency_manifest).unwrap();
        fs::write(source.path().join(ENTRYPOINT), &component).unwrap();
        let dependency = bundle_cid(source.path()).unwrap();
        let (home, provider) = fixture_options(true, "clean", true, |manifest| {
            manifest["provides"] = format!("elastos://{scheme}/*").into();
            manifest["authority"]["capabilities"][0]["resource"] =
                format!("elastos://{scheme}/*").into();
            manifest["requires"] = serde_json::json!([
                {"name": pin_name, "kind": "capsule", "cid": dependency}
            ]);
        })
        .await;
        assert_eq!(
            home.plant_slot(
                "legacy-dependency",
                dependency_manifest,
                &component,
                &key(144)
            ),
            dependency
        );
        approve(&home, &provider).await;
        (home, provider, dependency)
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    async fn dependency_refusal(
        dependency_manifest: &str,
        pin_name: &str,
        fault: &str,
        code: &str,
    ) {
        let heavy = crate::test_support::enter_heavy_test().await;
        let scheme = format!("pin-refusal-{pin_name}{fault}");
        let (home, provider, dependency) =
            pinned_fixture(dependency_manifest, pin_name, &scheme).await;
        assert!(!elastos_runtime::provider::provider_scheme_interned(
            &scheme
        ));
        let registry = Arc::new(ProviderRegistry::new());
        register_bundle_cleanup(&heavy, &home, &registry);
        let cid = dependency.parse().unwrap();
        let slot = bundle_slot(&home.data(), &cid);
        match fault {
            "missing" => fs::rename(&slot, home.dir.path().join("removed-slot")).unwrap(),
            "broken-link" => {
                fs::rename(&slot, home.dir.path().join("removed-slot")).unwrap();
                std::os::unix::fs::symlink("no-such-slot", &slot).unwrap();
            }
            "changed" => {
                let mut bytes = fs::read(slot.join(ENTRYPOINT)).unwrap();
                *bytes.last_mut().unwrap() ^= 1;
                home.overwrite(&dependency, ENTRYPOINT, &bytes);
            }
            "revoked" | "root-revoked" => {
                let target = if fault == "revoked" {
                    &dependency
                } else {
                    &provider
                };
                record_revocations(&home.data(), &[withdrawal(&key(144), target)]).unwrap();
            }
            "unsigned" => fs::remove_file(bundle_signature_path(&home.data(), &cid)).unwrap(),
            "untrusted" => {
                let path = bundle_signature_path(&home.data(), &cid);
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
                fs::write(path, signed(&dependency, &key(145))).unwrap();
            }
            "" => {}
            _ => panic!("unknown dependency fixture fault"),
        }
        crate::test_support::on_provider_runtime(refused(&home, &registry, &provider, code)).await;
        // Confined spawn requires this reservation and the storage root.
        assert!(!elastos_runtime::provider::provider_scheme_interned(
            &scheme
        ));
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn provider_pins_require_a_dependency_slot() {
        dependency_refusal(&manifest("member"), "member", "missing", "bundle_missing").await;
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn provider_pins_require_the_exact_dependency_bytes() {
        dependency_refusal(
            &manifest("member"),
            "member",
            "changed",
            "bundle_cid_mismatch",
        )
        .await;
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn provider_pins_require_transitive_pins() {
        let loose = manifest_with(
            "member",
            "requires",
            serde_json::json!([{"name": "leaf", "kind": "capsule"}]),
        );
        dependency_refusal(&loose, "member", "", "bundle_requirement_unpinned").await;
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn provider_pins_check_dependency_name_signature_and_slot_type() {
        let member = manifest("member");
        for (name, fault, code) in [
            ("other", "", "bundle_requirement_mismatch"),
            ("member", "revoked", "bundle_revoked"),
            ("member", "root-revoked", "bundle_revoked"),
            ("member", "unsigned", "bundle_unsigned"),
            ("member", "untrusted", "bundle_signature_not_accepted"),
            ("member", "broken-link", "bundle_walk_unreadable"),
        ] {
            dependency_refusal(&member, name, fault, code).await;
        }
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    async fn exercise_provider_start_routes(pinned: bool) {
        let heavy = crate::test_support::enter_heavy_test().await;
        let (home, cid) = if pinned {
            let (home, cid, _) = pinned_fixture(&manifest("member"), "member", "example").await;
            (home, cid)
        } else {
            let (home, cid) = fixture(true).await;
            approve(&home, &cid).await;
            (home, cid)
        };
        let _host =
            crate::host_lock::acquire_host_process_lock(&home.data(), "serve", "fixture").unwrap();
        let registry = Arc::new(ProviderRegistry::new());
        register_bundle_cleanup(&heavy, &home, &registry);
        crate::test_support::on_provider_runtime(start(
            &home.runtime,
            &registry,
            &home.data(),
            &cid,
        ))
        .await
        .unwrap();
        let pid = probe(&registry).await;
        stop(&home.runtime, &registry, &cid).await.unwrap();
        assert_ne!(unsafe { libc::kill(pid, 0) }, 0);
        assert!(registry.schemes().await.is_empty());
        crate::test_support::on_provider_runtime(install::start_all_approved_providers(
            &home.runtime,
            &registry,
            &home.data(),
        ))
        .await;
        let pid = probe(&registry).await;
        stop(&home.runtime, &registry, &cid).await.unwrap();
        assert_ne!(unsafe { libc::kill(pid, 0) }, 0);
        assert!(registry.schemes().await.is_empty());
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn provider_pins_start_with_a_valid_dependency() {
        exercise_provider_start_routes(true).await;
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn provider_pins_preserve_start_without_dependencies() {
        exercise_provider_start_routes(false).await;
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn provider_pins_also_refuse_a_direct_unpinned_store_bundle() {
        let heavy = crate::test_support::enter_heavy_test().await;
        let (home, original) = fixture(true).await;
        let mut manifest: serde_json::Value =
            serde_json::from_slice(&fs::read(home.slot_file(&original, "capsule.json")).unwrap())
                .unwrap();
        let scheme = "pin-refusal-direct";
        manifest["provides"] = format!("elastos://{scheme}/*").into();
        manifest["authority"]["capabilities"][0]["resource"] =
            format!("elastos://{scheme}/*").into();
        manifest["requires"] = serde_json::json!([{"name": "loose", "kind": "capsule"}]);
        // Staging would reject this manifest. Put the signed bytes directly in the slot.
        let executable = fs::read(home.slot_file(&original, ENTRYPOINT)).unwrap();
        let source = home.bundle("direct-unpinned", &manifest.to_string(), &executable);
        let cid = bundle_cid(&source).unwrap();
        let parsed = cid.parse().unwrap();
        fs::rename(source, bundle_slot(&home.data(), &parsed)).unwrap();
        fs::write(
            bundle_signature_path(&home.data(), &parsed),
            signed(&cid, &key(144)),
        )
        .unwrap();
        // Exercise the closure's root guard independently of manifest admission.
        let trust = home.runtime.signature_verifier().await;
        let error = crate::bundle_admission::admit_pinned_closure(
            &parsed,
            manifest["name"].as_str().unwrap(),
            manifest.to_string().as_bytes(),
            (&trust, &Default::default()),
            BUNDLE_WALK_BUDGET,
            &home.data(),
        )
        .await
        .unwrap_err();
        assert_eq!(error.code(), "bundle_requirement_unpinned");
        drop(trust);

        // The stored-bundle start refuses this root at admit_bundle_manifest.
        let registry = Arc::new(ProviderRegistry::new());
        register_bundle_cleanup(&heavy, &home, &registry);
        refused(&home, &registry, &cid, "bundle_requirement_unpinned").await;
        assert!(!elastos_runtime::provider::provider_scheme_interned(scheme));
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn provider_pins_share_the_closure_depth_limit() {
        let heavy = crate::test_support::enter_heavy_test().await;
        let component = quiet_component();
        let mut sources = Vec::new();
        let mut child: Option<(&str, String)> = None;
        for name in ["leaf", "deep", "inner"] {
            let bytes = if let Some((child_name, ref child_cid)) = child {
                manifest_pinning(name, &[(child_name, child_cid.as_str())])
            } else {
                manifest(name)
            };
            let source = tempfile::tempdir().unwrap();
            fs::write(source.path().join("capsule.json"), bytes).unwrap();
            fs::write(source.path().join(ENTRYPOINT), &component).unwrap();
            child = Some((name, bundle_cid(source.path()).unwrap()));
            sources.push(source);
        }
        let (_, inner) = child.unwrap();
        let member = manifest_pinning("member", &[("inner", &inner)]);
        let scheme = "pin-refusal-depth";
        let (home, provider, _) = pinned_fixture(&member, "member", scheme).await;
        let registry = Arc::new(ProviderRegistry::new());
        register_bundle_cleanup(&heavy, &home, &registry);
        for source in sources {
            home.stage(source.path(), &key(144)).await;
        }
        crate::test_support::on_provider_runtime(refused(
            &home,
            &registry,
            &provider,
            "bundle_closure_too_deep",
        ))
        .await;
        assert!(!elastos_runtime::provider::provider_scheme_interned(scheme));
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn provider_pins_use_only_the_budget_left_by_the_root() {
        let heavy = crate::test_support::enter_heavy_test().await;
        let scheme = "pin-budget";
        let (home, provider, _) = pinned_fixture(&manifest("member"), "member", scheme).await;
        let data = home.data();
        let registry = Arc::new(ProviderRegistry::new());
        register_bundle_cleanup(&heavy, &home, &registry);
        // Each bundle has two entries. Both fit alone, but not in one walk budget.
        let budget = Budget {
            max_entries: 3,
            ..BUNDLE_WALK_BUDGET
        };
        let error = crate::test_support::on_provider_runtime(
            install::start_approved_provider_bundle_within(
                &home.runtime,
                &registry,
                &data,
                &provider,
                budget,
            ),
        )
        .await
        .unwrap_err();
        let reason = format!("{error:#}");
        assert!(reason.contains("bundle_walk_over_budget"), "{reason}");
        assert!(reason.contains("(requirement member)"), "{reason}");
        assert!(registry.schemes().await.is_empty());
        assert!(no_provider_folder(&data));
        assert!(!elastos_runtime::provider::provider_scheme_interned(scheme));
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    struct ReleasedProvider {
        runtime: Arc<Runtime>,
        hold: tempfile::TempDir,
        fixture: crate::installed_release::tests::Fixture,
        cid: String,
        scheme: String,
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn content_archive(name: &str, bytes: &[u8]) -> (String, Vec<u8>) {
        (
            name.to_string(),
            crate::setup::tests::pack_manifest(
                &crate::setup::release_closure_tests::closure_manifest(name, &[]),
                &[("payload.bin", bytes)],
            ),
        )
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn trust_publisher(data: &Path, publisher: &SigningKey) {
        use sha2::{Digest, Sha256};
        let did = crate::crypto::encode_did_key(&publisher.verifying_key()).unwrap();
        let text = hex::encode(&Sha256::digest(publisher.verifying_key().as_bytes())[..8]);
        let fingerprint = text
            .as_bytes()
            .chunks(4)
            .map(|part| std::str::from_utf8(part).unwrap())
            .collect::<Vec<_>>()
            .join("-");
        let value = toml::Value::try_from(serde_json::json!({
            "trusted_publishers": [{
                "did": did,
                "fingerprint": fingerprint,
                "approved_at": 1700000000
            }]
        }))
        .unwrap();
        fs::write(data.join("config.toml"), toml::to_string(&value).unwrap()).unwrap();
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn make_executable(path: &Path) {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = fs::metadata(path).unwrap().permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(path, permissions).unwrap();
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn replace_dependency(data: &Path) {
        use std::os::unix::fs::PermissionsExt;
        let path = data.join("capsules/provider-dep/payload.bin");
        let mut permissions = fs::metadata(&path).unwrap().permissions();
        permissions.set_mode(0o644);
        fs::set_permissions(&path, permissions).unwrap();
        let mut bytes = fs::read(&path).unwrap();
        bytes.push(b'x');
        fs::write(&path, bytes).unwrap();
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    async fn released_provider(
        member: bool,
        scheme: &str,
        alter_dependency: bool,
    ) -> ReleasedProvider {
        released_provider_with(
            member,
            scheme,
            alter_dependency,
            serde_json::json!([{"name": "provider-dep", "kind": "capsule"}]),
        )
        .await
    }

    /// A second signed Home. The approval surface is the requirement-free
    /// fixture. A member plants the release tree, including its receipts.
    /// `requires` is the member manifest's dependency list.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    async fn released_provider_with(
        member: bool,
        scheme: &str,
        alter_dependency: bool,
        requires: serde_json::Value,
    ) -> ReleasedProvider {
        let publisher = key(144);
        let (origin, origin_cid) = fixture_manifest(true, |manifest| {
            manifest["provides"] = format!("elastos://{scheme}/*").into();
            manifest["authority"]["capabilities"][0]["resource"] =
                format!("elastos://{scheme}/*").into();
        })
        .await;
        let manifest_bytes = fs::read(origin.slot_file(&origin_cid, "capsule.json")).unwrap();
        let binary = fs::read(origin.slot_file(&origin_cid, ENTRYPOINT)).unwrap();
        let origin_slot = bundle_slot(&origin.data(), &origin_cid.parse().unwrap());
        let walked =
            crate::bundle_admission::walk_folder(&origin_slot, BUNDLE_WALK_BUDGET).unwrap();
        let admitted = crate::bundle_admission::admit_bundle_manifest(&walked.bundle).unwrap();
        let surface = admitted.surface;
        let name = admitted.manifest.name;
        let publisher_did = did(&publisher.verifying_key());
        let mut member_manifest: serde_json::Value =
            serde_json::from_slice(&manifest_bytes).unwrap();
        member_manifest["requires"] = requires;
        let provider_archive = crate::setup::tests::pack_manifest(
            &member_manifest,
            &[(ENTRYPOINT, binary.as_slice())],
        );
        let dep = content_archive("provider-dep", b"provider dependency");
        let archives = if member {
            vec![dep, ("example-provider".into(), provider_archive)]
        } else {
            vec![content_archive("anchor", b"signed home anchor")]
        };
        let (fixture, admission, _) = crate::setup::release_closure_tests::signed_closure_with_seed(
            &archives,
            &[],
            &[],
            Some([144; 32]),
        );
        let cid = if member {
            crate::setup::release_closure_tests::install_row(
                &fixture,
                &admission,
                "provider-dep",
                &archives[0].1,
                true,
            )
            .await;
            let row = crate::setup::release_closure_tests::install_row(
                &fixture,
                &admission,
                "example-provider",
                &archives[1].1,
                true,
            )
            .await;
            let record = admission.pins.as_ref().unwrap().record(&row).unwrap();
            let installed = fixture.data.join(row.info().install_path.as_ref().unwrap());
            let cid = crate::stage_cmd::bundle_cid(&installed).unwrap();
            assert_eq!(cid, record.bundle_cid, "the planted tree is the signed row");
            let parsed = cid.parse().unwrap();
            let slot = bundle_slot(&fixture.data, &parsed);
            crate::setup::copy_dir_recursive(&installed, &slot).unwrap();
            fs::write(
                bundle_signature_path(&fixture.data, &parsed),
                signed(&cid, &publisher),
            )
            .unwrap();
            make_executable(&slot.join(ENTRYPOINT));
            cid
        } else {
            let parsed = origin_cid.parse().unwrap();
            let slot = bundle_slot(&fixture.data, &parsed);
            crate::setup::copy_dir_recursive(&origin_slot, &slot).unwrap();
            fs::write(
                bundle_signature_path(&fixture.data, &parsed),
                signed(&origin_cid, &publisher),
            )
            .unwrap();
            make_executable(&slot.join(ENTRYPOINT));
            origin_cid
        };
        if alter_dependency {
            replace_dependency(&fixture.data);
        }
        trust_publisher(&fixture.data, &publisher);
        install::stage_provider(
            &fixture.data,
            &cid,
            &publisher_did,
            &surface,
            Some(&name),
            crate::bundle_admission::BundleKind::Provider,
            || Ok(()),
        )
        .unwrap();
        crate::api::gateway::approve_bundle_for_start_test(&fixture.data, &cid).await;
        let (runtime, hold) = crate::runtime::tests::test_runtime().await;
        runtime
            .configure_capsule_admission(&fixture.data, &[], false)
            .await
            .unwrap();
        ReleasedProvider {
            runtime: Arc::new(runtime),
            hold,
            fixture,
            cid,
            scheme: scheme.to_string(),
        }
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn retain_provider(
        heavy: &crate::test_support::HeavyTestPermit,
        home: ReleasedProvider,
        registry: &Arc<ProviderRegistry>,
    ) -> (Arc<Runtime>, PathBuf, String, String) {
        let runtime = Arc::clone(&home.runtime);
        let shutdown_runtime = Arc::clone(&home.runtime);
        let shutdown_registry = Arc::clone(registry);
        heavy.on_release(async move {
            install::shutdown_approved_providers(&shutdown_runtime, &shutdown_registry).await;
        });
        let data = home.fixture.data.clone();
        let cid = home.cid.clone();
        let scheme = home.scheme.clone();
        heavy.keep_until_released(home.hold);
        heavy.keep_until_released(home.fixture);
        (runtime, data, cid, scheme)
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    async fn assert_provider_stays_down(
        runtime: &Runtime,
        data: &Path,
        cid: &str,
        scheme: &str,
        registry: &Arc<ProviderRegistry>,
        code: &str,
    ) {
        let started =
            crate::test_support::on_provider_runtime(start(runtime, registry, data, cid)).await;
        assert!(started.is_err(), "provider started");
        let error = started.unwrap_err();
        assert!(format!("{error:#}").contains(code), "{error:#}");
        assert!(registry.schemes().await.is_empty());
        assert!(runtime.running_bundle_providers.lock().await.is_empty());
        assert!(no_provider_folder(data), "refusal precedes confined spawn");
        assert!(!elastos_runtime::provider::provider_scheme_interned(scheme));
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn released_name_only_provider_starts_and_reconciles() {
        let heavy = crate::test_support::enter_heavy_test().await;
        let home = released_provider(true, "example", false).await;
        let registry = Arc::new(ProviderRegistry::new());
        let (runtime, data, cid, _) = retain_provider(&heavy, home, &registry);
        let _host = crate::host_lock::acquire_host_process_lock(&data, "serve", "fixture").unwrap();
        crate::test_support::on_provider_runtime(install::start_approved_provider_bundle_within(
            &runtime,
            &registry,
            &data,
            &cid,
            BUNDLE_WALK_BUDGET,
        ))
        .await
        .expect("a name-only release member starts");
        let pid = probe(&registry).await;
        stop(&runtime, &registry, &cid).await.unwrap();
        assert_ne!(unsafe { libc::kill(pid, 0) }, 0);
        assert!(registry.schemes().await.is_empty());
        crate::test_support::on_provider_runtime(install::start_all_approved_providers(
            &runtime, &registry, &data,
        ))
        .await;
        let pid = probe(&registry).await;
        stop(&runtime, &registry, &cid).await.unwrap();
        assert_ne!(unsafe { libc::kill(pid, 0) }, 0);
        assert!(registry.schemes().await.is_empty());
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn released_home_refuses_a_foreign_provider() {
        let heavy = crate::test_support::enter_heavy_test().await;
        let home = released_provider(false, "released-foreign", false).await;
        let registry = Arc::new(ProviderRegistry::new());
        let (runtime, data, cid, scheme) = retain_provider(&heavy, home, &registry);
        assert_provider_stays_down(
            &runtime,
            &data,
            &cid,
            &scheme,
            &registry,
            "bundle_not_release_row",
        )
        .await;
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn released_member_refuses_a_changed_dependency() {
        let heavy = crate::test_support::enter_heavy_test().await;
        let home = released_provider(true, "released-dep", true).await;
        let registry = Arc::new(ProviderRegistry::new());
        let (runtime, data, cid, scheme) = retain_provider(&heavy, home, &registry);
        assert_provider_stays_down(
            &runtime,
            &data,
            &cid,
            &scheme,
            &registry,
            "installed bytes differ",
        )
        .await;
    }

    /// A signed program whose pinned dependency is absent. Closure would
    /// report that absence. The start reports the kind first.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn a_signed_program_is_refused_before_its_missing_dependency() {
        let heavy = crate::test_support::enter_heavy_test().await;
        let publisher = key(144);
        let home = Home::trusting(&[&publisher]).await;
        trust(&home, &[&publisher]).await;
        let cid = home.plant_slot(
            "program",
            &manifest_pinning("program", &[("missing", ASKS_NOTHING_CID)]),
            &quiet_component(),
            &publisher,
        );
        let registry = Arc::new(ProviderRegistry::new());
        register_bundle_cleanup(&heavy, &home, &registry);
        let error = crate::test_support::on_provider_runtime(start(
            &home.runtime,
            &registry,
            &home.data(),
            &cid,
        ))
        .await
        .unwrap_err();
        let text = format!("{error:#}");
        assert!(text.contains("provider_bundle_kind_mismatch"), "{text}");
        assert!(
            !text.contains("bundle_missing") && !text.contains("bundle_requirement"),
            "{text}"
        );
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    struct ApprovedSuccessor {
        _heavy: crate::test_support::HeavyTestPermit,
        runtime: Arc<Runtime>,
        registry: Arc<ProviderRegistry>,
        data: PathBuf,
        cid: String,
    }

    /// R1 approved a provider. Its requirements can be empty, named or pinned.
    /// R2 names a new folder for that provider. The old folder still supplies
    /// the update comparison. The signed approval stays on the old folder, and
    /// the new folder needs a fresh approval. The old folder still cannot start.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    async fn prove_superseded_provider_needs_fresh_approval(
        requires: serde_json::Value,
        scheme: &str,
    ) -> ApprovedSuccessor {
        let heavy = crate::test_support::enter_heavy_test().await;
        let ReleasedProvider {
            runtime,
            hold,
            fixture,
            cid: old_cid,
            scheme,
        } = released_provider_with(true, scheme, false, requires).await;
        let data = fixture.data.clone();
        let registry = Arc::new(ProviderRegistry::new());
        let shutdown_runtime = Arc::clone(&runtime);
        let shutdown_registry = Arc::clone(&registry);
        heavy.on_release(async move {
            install::shutdown_approved_providers(&shutdown_runtime, &shutdown_registry).await;
        });
        let old_slot = bundle_slot(&data, &old_cid.parse().unwrap());
        let manifest: serde_json::Value =
            serde_json::from_slice(&fs::read(old_slot.join("capsule.json")).unwrap()).unwrap();
        // A second compiled probe has its own fixture path and a valid executable
        // signature. Keep its out-of-root file alive through the launch check.
        let (replacement, replacement_cid) = self::fixture(true).await;
        let binary = fs::read(replacement.slot_file(&replacement_cid, ENTRYPOINT)).unwrap();
        assert_ne!(binary, fs::read(old_slot.join(ENTRYPOINT)).unwrap());
        heavy.keep_until_released(replacement.dir);
        let provider_archive =
            crate::setup::tests::pack_manifest(&manifest, &[(ENTRYPOINT, binary.as_slice())]);
        let dep = content_archive("provider-dep", b"provider dependency");
        let archives = vec![dep, ("example-provider".into(), provider_archive)];
        let (successor, admission, _) =
            crate::setup::release_closure_tests::signed_closure_with_seed(
                &archives,
                &[],
                &[],
                Some([144; 32]),
            );
        crate::setup::release_closure_tests::install_row(
            &successor,
            &admission,
            "provider-dep",
            &archives[0].1,
            true,
        )
        .await;
        let row = crate::setup::release_closure_tests::install_row(
            &successor,
            &admission,
            "example-provider",
            &archives[1].1,
            true,
        )
        .await;
        let installed = successor
            .data
            .join(row.info().install_path.as_ref().unwrap());
        let new_cid = bundle_cid(&installed).unwrap();
        assert_ne!(new_cid, old_cid);
        adopt_successor_release(&successor.data, &data);
        let parsed = new_cid.parse().unwrap();
        let slot = bundle_slot(&data, &parsed);
        crate::setup::copy_dir_recursive(&installed, &slot).unwrap();
        fs::write(
            bundle_signature_path(&data, &parsed),
            signed(&new_cid, &key(144)),
        )
        .unwrap();
        make_executable(&slot.join(ENTRYPOINT));
        let compared = crate::bundle_admission::stored_provider_surface(&data, &old_cid)
            .unwrap()
            .expect("a superseded provider still compares");
        let successor_surface = crate::bundle_admission::stored_provider_surface(&data, &new_cid)
            .unwrap()
            .expect("the next release row has a surface");
        assert!(!compared.approval_may_move);
        assert!(!successor_surface.approval_may_move);
        assert_eq!(
            compared.admitted.manifest.name,
            successor_surface.admitted.manifest.name
        );
        assert_provider_stays_down(
            runtime.as_ref(),
            &data,
            &old_cid,
            &scheme,
            &registry,
            "bundle_not_release_row",
        )
        .await;
        let publisher_did = did(&key(144).verifying_key());
        install::stage_provider(
            &data,
            &new_cid,
            &publisher_did,
            &successor_surface.admitted.surface,
            Some(&successor_surface.admitted.manifest.name),
            crate::bundle_admission::BundleKind::Provider,
            || Ok(()),
        )
        .unwrap();
        install::with_store(&data, false, |store| {
            assert_eq!(
                store.replacements.get(&new_cid).map(String::as_str),
                Some(old_cid.as_str()),
                "the update still names its predecessor"
            );
            assert!(
                !store.grants.contains_key(&new_cid),
                "a superseded approval does not move"
            );
            assert!(
                store.pending.contains_key(&new_cid),
                "the successor needs a fresh approval"
            );
            let kept = store.grants.get(&old_cid).expect("the old approval stays");
            assert_eq!(kept.request.bundle_cid, old_cid);
            assert_eq!(
                kept.signed_approval
                    .as_ref()
                    .and_then(|event| event.challenge_id.as_deref()),
                Some(old_cid.as_str())
            );
            Ok(((), false))
        })
        .unwrap();
        let cards = install::pending_cards(&data).expect("inbox cards");
        assert_eq!(cards.len(), 1, "one fresh approval");
        let card = &cards[0];
        assert_eq!(card.request.bundle_cid, new_cid);
        let shown = card
            .update
            .as_ref()
            .expect("a fresh approval shows a card")
            .as_ref()
            .expect("the fresh approval card reads");
        assert_eq!(shown.scheme, card.request.scheme);
        assert!(!shown.scheme.is_empty(), "scheme is blank");
        assert_eq!(shown.operations, card.request.operations);
        assert_eq!(shown.asks, card.request.asks);
        assert_eq!(shown.rights, card.request.rights);
        let again = install::pending_cards(&data).expect("inbox cards again");
        let shown_again = again[0]
            .update
            .as_ref()
            .expect("the stored card is still there")
            .as_ref()
            .expect("the stored card still reads");
        assert_eq!(shown_again, shown);
        assert_provider_stays_down(
            runtime.as_ref(),
            &data,
            &new_cid,
            &scheme,
            &registry,
            "provider_install_grant_missing",
        )
        .await;
        crate::api::gateway::approve_bundle_for_start_test(&data, &new_cid).await;
        install::with_store(&data, false, |store| {
            assert!(!store.pending.contains_key(&new_cid));
            let granted = &store.grants[&new_cid];
            assert_eq!(granted.request, card.request);
            let event = granted.signed_approval.as_ref().unwrap();
            assert_eq!(event.challenge_id.as_deref(), Some(new_cid.as_str()));
            Ok(((), false))
        })
        .unwrap();
        heavy.keep_until_released(hold);
        heavy.keep_until_released(fixture);
        heavy.keep_until_released(successor);
        ApprovedSuccessor {
            _heavy: heavy,
            runtime,
            registry,
            data,
            cid: new_cid,
        }
    }

    #[tokio::test]
    async fn provider_update_returns_the_release_pin_error_before_persisting() {
        let (home, old) = fixture(false).await;
        approve(&home, &old).await;
        let data = home.data();
        let slot = bundle_slot(&data, &old.parse().unwrap());
        let walked = crate::bundle_admission::walk_folder(&slot, BUNDLE_WALK_BUDGET).unwrap();
        let previous = crate::bundle_admission::admit_bundle_manifest(&walked.bundle).unwrap();
        fs::create_dir(data.join("installation")).unwrap();
        let expected = crate::setup::installed_launch_release_pins(&data)
            .err()
            .expect("an installation without a trusted source")
            .to_string();
        let mut persisted = false;
        let result = install::stage_provider(
            &data,
            ASKS_NOTHING_CID,
            &did(&key(144).verifying_key()),
            &previous.surface,
            Some(&previous.manifest.name),
            crate::bundle_admission::BundleKind::Provider,
            || {
                persisted = true;
                Ok(())
            },
        );
        assert!(!persisted);
        assert_eq!(result.unwrap_err().to_string(), expected);
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn a_release_upgrade_keeps_approval_on_the_provider_without_requirements() {
        prove_superseded_provider_needs_fresh_approval(serde_json::json!([]), "released-empty")
            .await;
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn pinned_provider_requirements() -> serde_json::Value {
        let (name, archive) = content_archive("provider-dep", b"provider dependency");
        let cid = crate::setup::release_closure_tests::recorded_member_cid(&name, &archive);
        serde_json::json!([{"name": name, "kind": "capsule", "cid": cid}])
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn a_release_upgrade_keeps_approval_on_the_provider_with_an_explicit_pin() {
        prove_superseded_provider_needs_fresh_approval(
            pinned_provider_requirements(),
            "released-pinned",
        )
        .await;
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    async fn probe_approved_successor(requires: serde_json::Value, scheme: &str) {
        let home = prove_superseded_provider_needs_fresh_approval(requires, scheme).await;
        crate::test_support::on_provider_runtime(start(
            &home.runtime,
            &home.registry,
            &home.data,
            &home.cid,
        ))
        .await
        .expect("the newly approved successor starts");
        let pid = probe_on(&home.registry, scheme).await;
        stop(&home.runtime, &home.registry, &home.cid)
            .await
            .unwrap();
        assert_ne!(unsafe { libc::kill(pid, 0) }, 0);
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn a_release_upgrade_starts_the_approved_successor_without_requirements() {
        probe_approved_successor(serde_json::json!([]), "updated-empty").await;
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn a_release_upgrade_starts_the_approved_successor_with_an_explicit_pin() {
        probe_approved_successor(pinned_provider_requirements(), "updated-pinned").await;
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn a_release_upgrade_keeps_the_name_only_provider_surface() {
        prove_superseded_provider_needs_fresh_approval(
            serde_json::json!([{"name": "provider-dep", "kind": "capsule"}]),
            "released-upgrade",
        )
        .await;
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn a_release_upgrade_keeps_an_external_requirement_surface() {
        prove_superseded_provider_needs_fresh_approval(
            serde_json::json!([{"name": "kubo", "kind": "external"}]),
            "released-external",
        )
        .await;
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn adopt_successor_release(from: &Path, to: &Path) {
        fs::copy(from.join("components.json"), to.join("components.json")).unwrap();
        for name in [
            "installation/release-head.json",
            "installation/release.json",
        ] {
            fs::copy(from.join(name), to.join(name)).unwrap();
        }
        fs::copy(
            elastos_common::localhost::publisher_release_head_path(from),
            elastos_common::localhost::publisher_release_head_path(to),
        )
        .unwrap();
        fs::copy(
            elastos_common::localhost::publisher_release_manifest_path(from),
            elastos_common::localhost::publisher_release_manifest_path(to),
        )
        .unwrap();
        let head = fs::read(elastos_common::localhost::installation_release_head_path(
            to,
        ))
        .unwrap();
        let mut sources: serde_json::Value =
            serde_json::from_slice(&fs::read(to.join("sources.json")).unwrap()).unwrap();
        sources["sources"][0]["head_cid"] = serde_json::Value::String(release_head_cid(&head));
        fs::write(
            to.join("sources.json"),
            serde_json::to_vec(&sources).unwrap(),
        )
        .unwrap();
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn release_head_cid(bytes: &[u8]) -> String {
        use sha2::{Digest, Sha256};
        cid::Cid::new_v1(
            0x55,
            cid::multihash::Multihash::<64>::wrap(0x12, &Sha256::digest(bytes)).unwrap(),
        )
        .to_string()
    }

    async fn probe(registry: &ProviderRegistry) -> libc::pid_t {
        probe_on(registry, "example").await
    }

    async fn probe_on(registry: &ProviderRegistry, scheme: &str) -> libc::pid_t {
        probe_name(registry, &format!("elastos://{scheme}/probe")).await
    }

    async fn probe_name(registry: &ProviderRegistry, name: &str) -> libc::pid_t {
        let response = registry
            .route(name, "fixture", ResourceAction::Read, None)
            .await
            .unwrap();
        let ResourceResponse::Data(data) = response else {
            panic!("probe response: {response:?}")
        };
        assert_eq!(data.len(), 6);
        assert_eq!(
            &data[..2],
            &[0, 0],
            "OS denies network and out-of-root reads"
        );
        let pid = u32::from_le_bytes(data[2..].try_into().unwrap());
        assert!(
            pid > 1 && pid != std::process::id(),
            "probe identifies its own child"
        );
        pid.try_into().unwrap()
    }

    async fn removed_route(registry: &ProviderRegistry, scheme: &str) {
        assert!(registry
            .registration_for_uri(&format!("elastos://{scheme}/probe"))
            .await
            .is_none());
        assert!(matches!(
            registry
                .route(
                    &format!("elastos://{scheme}/probe"),
                    "fixture",
                    ResourceAction::Read,
                    None
                )
                .await,
            Err(ProviderError::NoProvider(_))
        ));
    }

    fn no_grant(home: &Home, cid: &str) {
        install::with_store(&home.data(), false, |store| {
            assert!(!store.grants.contains_key(cid));
            assert!(!store.pending.contains_key(cid));
            assert!(!store.replacements.contains_key(cid));
            assert!(!store.replacements.values().any(|old| old == cid));
            assert!(!store.update_cards.contains_key(cid));
            Ok(((), false))
        })
        .unwrap();
    }

    async fn remove(home: &Home, cid: &str) {
        crate::api::gateway::provider_lifecycle_for_start_test(
            &home.data(),
            "provider-bundles/uninstall",
            serde_json::json!({"cid":cid}),
        )
        .await;
    }

    #[tokio::test]
    async fn provider_start_rejects_invalid_config_schema_without_resetting_admission() {
        let (home, cid) = fixture(false).await;
        let path = home.data().join("config.toml");
        let original = fs::read_to_string(&path).unwrap();
        let invalid = format!("dev_mode = \"invalid\"\n{original}");
        fs::write(&path, &invalid).unwrap();
        let registry = Arc::new(ProviderRegistry::new());
        let error = start(&home.runtime, &registry, &home.data(), &cid)
            .await
            .unwrap_err();
        assert!(format!("{error:#}").contains("invalid type"), "{error:#}");
        assert_eq!(fs::read_to_string(path).unwrap(), invalid);
        assert!(registry.schemes().await.is_empty());
    }

    #[tokio::test]
    async fn provider_start_leaves_first_config_to_the_locked_approval_writer() {
        let (home, cid) = fixture(false).await;
        let data = home.data();
        let config = crate::config_file::read(&data).unwrap();
        fs::remove_file(data.join("config.toml")).unwrap();
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let writer_data = data.clone();
        let writer = std::thread::spawn(move || {
            crate::config_file::update(&writer_data, |table| {
                entered_tx.send(()).unwrap();
                release_rx.recv().unwrap();
                *table = config;
                Ok(())
            })
        });
        entered_rx.recv().unwrap();
        let registry = Arc::new(ProviderRegistry::new());
        assert!(start(&home.runtime, &registry, &data, &cid).await.is_err());
        let created = data.join("config.toml").exists();
        release_tx.send(()).unwrap();
        writer.join().unwrap().unwrap();
        assert!(
            !created,
            "start wrote defaults while the approval writer owned config.lock"
        );
        assert!(crate::config_file::read(&data)
            .unwrap()
            .contains_key("trusted_publishers"));
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn uninstall_and_revoke_find_hosts_through_an_alternate_home_path() {
        let heavy = crate::test_support::enter_heavy_test().await;
        for revoke in [false, true] {
            let (home, cid) = fixture(true).await;
            approve(&home, &cid).await;
            let registry = Arc::new(ProviderRegistry::new());
            register_bundle_cleanup(&heavy, &home, &registry);
            crate::test_support::on_provider_runtime(start(
                &home.runtime,
                &registry,
                &home.data(),
                &cid,
            ))
            .await
            .unwrap();
            let pid = probe(&registry).await;
            let alias = home.dir.path().join("home-alias");
            std::os::unix::fs::symlink(home.data(), &alias).unwrap();
            let route = if revoke {
                "publisher-trust/revoke"
            } else {
                "provider-bundles/uninstall"
            };
            let input = if revoke {
                serde_json::json!({"did":did(&key(144).verifying_key())})
            } else {
                serde_json::json!({"cid":cid})
            };
            crate::api::gateway::provider_lifecycle_for_start_test(&alias.join("."), route, input)
                .await;
            removed_route(&registry, "example").await;
            assert_ne!(unsafe { libc::kill(pid, 0) }, 0);
            no_grant(&home, &cid);
        }
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn uninstall_and_revoke_remove_slots_after_hung_or_nonzero_shutdown() {
        let heavy = crate::test_support::enter_heavy_test().await;
        for shutdown in ["hang", "nonzero"] {
            for revoke in [false, true] {
                let (home, cid) = fixture_with_shutdown(true, shutdown).await;
                approve(&home, &cid).await;
                let registry = Arc::new(ProviderRegistry::new());
                register_bundle_cleanup(&heavy, &home, &registry);
                crate::test_support::on_provider_runtime(start(
                    &home.runtime,
                    &registry,
                    &home.data(),
                    &cid,
                ))
                .await
                .unwrap();
                let pid = probe(&registry).await;
                if revoke {
                    crate::api::gateway::provider_lifecycle_for_start_test(
                        &home.data(),
                        "publisher-trust/revoke",
                        serde_json::json!({"did":did(&key(144).verifying_key())}),
                    )
                    .await;
                } else {
                    remove(&home, &cid).await;
                }
                removed_route(&registry, "example").await;
                no_grant(&home, &cid);
                assert_ne!(unsafe { libc::kill(pid, 0) }, 0, "{shutdown} child lives");
                let parsed = cid.parse().unwrap();
                assert!(!bundle_slot(&home.data(), &parsed).exists());
                assert!(!bundle_signature_path(&home.data(), &parsed).exists());
            }
        }
    }

    /// An approved update waits beside the version that still runs.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn uninstall_of_either_version_removes_an_updated_provider() {
        let heavy = crate::test_support::enter_heavy_test().await;
        for by_the_update in [true, false] {
            let (home, old) = fixture(true).await;
            approve(&home, &old).await;
            let registry = Arc::new(ProviderRegistry::new());
            register_bundle_cleanup(&heavy, &home, &registry);
            let data = home.data();
            crate::test_support::on_provider_runtime(start(&home.runtime, &registry, &data, &old))
                .await
                .unwrap();
            let pid = probe(&registry).await;
            let new = update(&home, &old, "example", false).await;
            remove(&home, if by_the_update { &new } else { &old }).await;
            for cid in [&old, &new] {
                no_grant(&home, cid);
                let cid = cid.parse().unwrap();
                assert!(!bundle_slot(&data, &cid).exists());
                assert!(!bundle_signature_path(&data, &cid).exists());
            }
            removed_route(&registry, "example").await;
            assert_ne!(unsafe { libc::kill(pid, 0) }, 0, "the old version runs");
        }
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn uninstall_withdraws_claim_deletes_grant_and_stops_process() {
        uninstall_case(false).await;
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn uninstall_recovers_a_damaged_installed_manifest() {
        uninstall_case(true).await;
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    async fn uninstall_case(damage: bool) {
        let heavy = crate::test_support::enter_heavy_test().await;
        let (home, cid) = fixture(true).await;
        approve(&home, &cid).await;
        let registry = Arc::new(ProviderRegistry::new());
        register_bundle_cleanup(&heavy, &home, &registry);
        crate::test_support::on_provider_runtime(start(
            &home.runtime,
            &registry,
            &home.data(),
            &cid,
        ))
        .await
        .unwrap();
        let pid = probe(&registry).await;
        if damage {
            fs::remove_file(bundle_slot(&home.data(), &cid.parse().unwrap()).join("capsule.json"))
                .unwrap();
        }
        remove(&home, &cid).await;
        removed_route(&registry, "example").await;
        no_grant(&home, &cid);
        assert!(
            unsafe { libc::kill(pid, 0) } != 0,
            "uninstalled process still lives"
        );
        let parsed = cid.parse().unwrap();
        assert!(!bundle_slot(&home.data(), &parsed).exists());
        assert!(!bundle_signature_path(&home.data(), &parsed).exists());
        assert!(crate::test_support::on_provider_runtime(start(
            &home.runtime,
            &registry,
            &home.data(),
            &cid
        ))
        .await
        .is_err());
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn gateway_provider_route_reaches_started_bundle_and_stops_after_uninstall() {
        let heavy = crate::test_support::enter_heavy_test().await;
        let (home, cid) = fixture(true).await;
        approve(&home, &cid).await;
        let registry = Arc::new(ProviderRegistry::new());
        register_bundle_cleanup(&heavy, &home, &registry);
        crate::test_support::on_provider_runtime(start(
            &home.runtime,
            &registry,
            &home.data(),
            &cid,
        ))
        .await
        .unwrap();
        let pid = probe(&registry).await;
        let (app, owner_token, device_token) = example_app_gateway(&home, &registry);

        async fn post(
            app: &axum::Router,
            op: &str,
            token: &str,
        ) -> (StatusCode, serde_json::Value) {
            let request = Request::builder()
                .method("POST")
                .uri(format!("/api/provider/example/{op}"))
                .header("host", "localhost")
                .header("origin", "null")
                .header("x-elastos-home-token", token)
                .header("content-type", "application/json")
                .body(Body::from(r#"{"key":"hello"}"#))
                .unwrap();
            let response = app.clone().oneshot(request).await.unwrap();
            let status = response.status();
            let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap();
            let json: serde_json::Value = serde_json::from_slice(&bytes)
                .unwrap_or_else(|_| panic!("expected JSON, got {:?}", bytes));
            (status, json)
        }

        let (ok_status, ok_body) = post(&app, "get", &owner_token).await;
        assert_eq!(ok_status, StatusCode::OK, "{ok_body}");
        assert_eq!(ok_body["status"], "ok");
        let content: Vec<u8> = ok_body["data"]["content"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| u8::try_from(item.as_u64().unwrap()).unwrap())
            .collect();
        assert_eq!(content.len(), 6);
        assert_eq!(&content[..2], &[0, 0]);
        let child_pid: libc::pid_t = u32::from_le_bytes(content[2..].try_into().unwrap())
            .try_into()
            .unwrap();
        assert_eq!(child_pid, pid);

        let (undeclared_status, undeclared_body) = post(&app, "undeclared", &owner_token).await;
        assert_eq!(
            undeclared_status,
            StatusCode::FORBIDDEN,
            "{undeclared_body}"
        );
        assert_eq!(undeclared_body["code"], "provider_operation_not_declared");

        let (mismatch_status, mismatch_body) = post(&app, "get", &device_token).await;
        assert_eq!(mismatch_status, StatusCode::FORBIDDEN, "{mismatch_body}");
        assert_eq!(mismatch_body["code"], "provider_grant_principal_mismatch");

        remove(&home, &cid).await;
        let (revoked_status, revoked_body) = post(&app, "get", &owner_token).await;
        assert_eq!(revoked_status, StatusCode::FORBIDDEN, "{revoked_body}");
        assert_eq!(revoked_body["code"], "provider_not_granted");
        assert!(unsafe { libc::kill(pid, 0) } != 0);
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn example_app_gateway(
        home: &Home,
        registry: &Arc<ProviderRegistry>,
    ) -> (axum::Router, String, String) {
        let app_name = "example-app";
        let components_path = home.data().join("components.json");
        let mut components = fs::read(&components_path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
            .unwrap_or_else(|| {
                serde_json::json!({
                    "external": {},
                    "capsules": {},
                    "profiles": {}
                })
            });
        components["external"][app_name] = serde_json::json!({
            "install_path": format!("capsules/{app_name}"),
            "platforms": {}
        });
        fs::write(
            &components_path,
            serde_json::to_vec_pretty(&components).unwrap(),
        )
        .unwrap();
        let app_dir = home.data().join("capsules").join(app_name);
        fs::create_dir_all(&app_dir).unwrap();
        fs::write(
            app_dir.join("capsule.json"),
            serde_json::to_vec_pretty(&serde_json::json!({
                "schema": "elastos.capsule/v1",
                "name": app_name,
                "version": "0.1.0",
                "description": "Integration app for approved provider route",
                "author": "lab",
                "role": "app",
                "type": "wasm",
                "entrypoint": format!("{app_name}.wasm"),
                "asks": [
                    {
                        "resource": "elastos://example/get",
                        "actions": ["read"]
                    }
                ]
            }))
            .unwrap(),
        )
        .unwrap();
        fs::write(app_dir.join(format!("{app_name}.wasm")), b"\0asm").unwrap();
        let owner = &crate::auth::load_auth_state(&home.data())
            .unwrap()
            .principals[0];
        let now = crate::auth::now_ts();
        let session_grant = elastos_runtime::auth::AuthSessionGrantV1 {
            principal_did: None,
            schema: elastos_runtime::auth::AuthSessionGrantV1::SCHEMA.to_string(),
            grant_id: "grant:0123456789abcdef0123456789abcdef".to_string(),
            session_id: "auth:0123456789abcdef0123456789abcdef".to_string(),
            principal_id: owner.principal_id.clone(),
            proof_binding_id: owner.proof_binding_id.clone(),
            issued_at: now,
            expires_at: now + 3600,
            apps: vec![app_name.to_string()],
        };
        crate::auth::store_session_grant(&home.data(), session_grant.clone()).unwrap();
        let owner_token = crate::api::gateway::issue_home_launch_token_for_auth_grant(
            &home.data(),
            app_name,
            &session_grant,
        )
        .unwrap();
        let device_token =
            crate::api::gateway::issue_home_launch_token(&home.data(), app_name).unwrap();
        let app = crate::api::gateway::gateway_router(crate::api::gateway::GatewayState {
            provider_registry: Some(Arc::clone(registry)),
            collaboration_chat_product_port: None,
            collaboration_presence_product_port: None,
            carrier_endpoint: None,
            collaboration_discovery_service: None,
            browser_internet: Default::default(),
            walletconnect: Default::default(),
            identity_manager: Arc::new(std::sync::OnceLock::new()),
            cache_dir: home.data().join("cache"),
            data_dir: home.data(),
        });
        (app, owner_token, device_token)
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    async fn post_example_provider(
        app: &axum::Router,
        op: &str,
        token: &str,
    ) -> (StatusCode, serde_json::Value) {
        let request = Request::builder()
            .method("POST")
            .uri(format!("/api/provider/example/{op}"))
            .header("host", "localhost")
            .header("origin", "null")
            .header("x-elastos-home-token", token)
            .header("content-type", "application/json")
            .body(Body::from(r#"{"key":"hello"}"#))
            .unwrap();
        let response = app.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let json: serde_json::Value = serde_json::from_slice(&bytes)
            .unwrap_or_else(|_| panic!("expected JSON, got {:?}", bytes));
        (status, json)
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn provider_child_pid(body: &serde_json::Value) -> libc::pid_t {
        let content: Vec<u8> = body["data"]["content"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| u8::try_from(item.as_u64().unwrap()).unwrap())
            .collect();
        assert_eq!(content.len(), 6);
        u32::from_le_bytes(content[2..].try_into().unwrap())
            .try_into()
            .unwrap()
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn gateway_provider_route_reaches_updated_running_provider() {
        let heavy = crate::test_support::enter_heavy_test().await;
        let (home, old) = fixture(true).await;
        approve(&home, &old).await;
        let _host =
            crate::host_lock::acquire_host_process_lock(&home.data(), "gateway", "route-update")
                .unwrap();
        let registry = Arc::new(ProviderRegistry::new());
        register_bundle_cleanup(&heavy, &home, &registry);
        crate::test_support::on_provider_runtime(start(
            &home.runtime,
            &registry,
            &home.data(),
            &old,
        ))
        .await
        .unwrap();
        let old_pid = probe(&registry).await;
        let (app, owner_token, _) = example_app_gateway(&home, &registry);
        let (status, body) = post_example_provider(&app, "get", &owner_token).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(provider_child_pid(&body), old_pid);

        let new = update(&home, &old, "example", false).await;
        match install::grant_for_scheme(&home.data(), "example").unwrap() {
            install::SchemeGrantLookup::Unique(grant) => {
                assert_eq!(grant.request.bundle_cid, new);
                assert_eq!(grant.replaced_bundle_cid.as_ref(), Some(&old));
            }
            other => panic!("updated provider must have one grant, got {other:?}"),
        }
        // The approved predecessor serves the scheme until the registry hands it over.
        let (status, body) = post_example_provider(&app, "get", &owner_token).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["status"], "ok");
        assert_eq!(provider_child_pid(&body), old_pid);
        assert_eq!(probe(&registry).await, old_pid);

        // Older stores can contain a successor dated at update time. Settlement
        // must recover the original claim before it removes the predecessor.
        let original_age = install::with_store(&home.data(), false, |store| {
            let age = store.grants[&old].granted_at;
            store.grants.get_mut(&new).unwrap().granted_at = age + 1;
            Ok((age, true))
        })
        .unwrap();
        crate::test_support::on_provider_runtime(install::start_all_approved_providers(
            &home.runtime,
            &registry,
            &home.data(),
        ))
        .await;
        wait_replacement_settled(&home, &new).await;
        install::with_store(&home.data(), false, |store| {
            assert!(!store.grants.contains_key(&old));
            assert_eq!(store.grants[&new].granted_at, original_age);
            Ok(((), false))
        })
        .unwrap();
        let (owner, _) = registry.get_with_owner("example").await.unwrap();
        assert!(owner.starts_with(&format!("capsule:{new}:")), "{owner}");
        let new_pid = probe(&registry).await;
        assert_ne!(new_pid, old_pid);
        let (status, body) = post_example_provider(&app, "get", &owner_token).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(provider_child_pid(&body), new_pid);
        assert!(
            unsafe { libc::kill(old_pid, 0) } != 0,
            "predecessor still answers after the update"
        );
    }

    #[tokio::test]
    async fn second_uninstall_is_a_clean_no_op() {
        let (home, cid) = fixture(false).await;
        approve(&home, &cid).await;
        remove(&home, &cid).await;
        let store = home
            .data()
            .join("ElastOS/System/Auth/provider-install-grants.json");
        let before = fs::read(&store).unwrap();
        let modified = fs::metadata(&store).unwrap().modified().unwrap();
        remove(&home, &cid).await;
        no_grant(&home, &cid);
        assert_eq!(fs::read(&store).unwrap(), before);
        assert_eq!(fs::metadata(&store).unwrap().modified().unwrap(), modified);
    }

    #[tokio::test]
    async fn revocation_refuses_a_stopped_install_even_with_a_recreated_grant_and_stale_verifier() {
        let (home, cid) = fixture(false).await;
        let a = key(144);
        let b = key(145);
        trust(&home, &[&a, &b]).await;
        approve(&home, &cid).await;
        let saved = install::with_store(&home.data(), false, |store| {
            Ok((serde_json::to_value(&store.grants[&cid])?, false))
        })
        .unwrap();
        let did = crate::crypto::encode_did_key(&a.verifying_key()).unwrap();
        let parsed = cid.parse().unwrap();
        let slot = bundle_slot(&home.data(), &parsed);
        let manifest = fs::read(slot.join("capsule.json")).unwrap();
        let binary = fs::read(slot.join(ENTRYPOINT)).unwrap();
        let signature = fs::read(bundle_signature_path(&home.data(), &parsed)).unwrap();
        crate::api::gateway::provider_lifecycle_for_start_test(
            &home.data(),
            "publisher-trust/revoke",
            serde_json::json!({"did":did}),
        )
        .await;
        assert!(!slot.exists());
        assert!(!bundle_signature_path(&home.data(), &parsed).exists());
        fs::create_dir_all(&slot).unwrap();
        fs::write(slot.join("capsule.json"), manifest).unwrap();
        fs::write(slot.join(ENTRYPOINT), binary).unwrap();
        fs::write(bundle_signature_path(&home.data(), &parsed), signature).unwrap();
        no_grant(&home, &cid);
        install::with_store(&home.data(), false, |store| {
            store
                .grants
                .insert(cid.clone(), serde_json::from_value(saved)?);
            Ok(((), true))
        })
        .unwrap();
        home.runtime
            .configure_capsule_admission(
                &home.data(),
                &[hex::encode(a.verifying_key().to_bytes())],
                false,
            )
            .await
            .unwrap();
        let registry = Arc::new(ProviderRegistry::new());
        refused(&home, &registry, &cid, "bundle_signature_not_accepted").await;
    }

    #[tokio::test]
    async fn uninstall_and_revoke_clear_pending_update_replacements_and_cards() {
        let (home, v1) = fixture(false).await;
        approve(&home, &v1).await;
        let v2 = update(&home, &v1, "updated", true).await;
        install::with_store(&home.data(), false, |store| {
            assert_eq!(store.replacements.get(&v2), Some(&v1));
            assert!(store.update_cards.contains_key(&v2));
            Ok(((), false))
        })
        .unwrap();
        remove(&home, &v2).await;
        no_grant(&home, &v2);
        assert!(!bundle_slot(&home.data(), &v2.parse().unwrap()).exists());
        install::with_store(&home.data(), false, |store| {
            assert!(store.grants.contains_key(&v1));
            assert!(store.replacements.is_empty());
            assert!(store.update_cards.is_empty());
            Ok(((), false))
        })
        .unwrap();
        let v3 = update_manifest(&home, &v1, "updated", true, |manifest| {
            manifest["version"] = "0.3.0".into();
        })
        .await;
        assert_ne!(v3, v2);
        let card = crate::api::gateway::bundle_card_for_start_test(&home.data()).await;
        assert_eq!(card["title"], "Update updated");
        assert_eq!(card["request_binding"]["bundle_cid"], v3);
        install::with_store(&home.data(), false, |store| {
            assert_eq!(store.replacements.get(&v3), Some(&v1));
            assert_eq!(store.update_cards.len(), 1);
            assert!(store.update_cards.contains_key(&v3));
            Ok(((), false))
        })
        .unwrap();
        remove(&home, &v1).await;
        no_grant(&home, &v1);
        install::with_store(&home.data(), false, |store| {
            assert!(store.grants.is_empty());
            assert!(store.replacements.is_empty());
            assert!(store.update_cards.is_empty());
            assert!(store.pending.contains_key(&v3));
            Ok(((), false))
        })
        .unwrap();
        let full = crate::api::gateway::bundle_card_for_start_test(&home.data()).await;
        assert_eq!(full["title"], "Install updated");
        assert_eq!(full["request_binding"]["bundle_cid"], v3);
        remove(&home, &v3).await;
        no_grant(&home, &v3);

        let (home, a_v1) = fixture(false).await;
        let a = key(144);
        let b = key(145);
        trust(&home, &[&a, &b]).await;
        let slot = bundle_slot(&home.data(), &a_v1.parse().unwrap());
        let binary = fs::read(slot.join(ENTRYPOINT)).unwrap();
        let b_manifest = fs::read_to_string(slot.join("capsule.json")).unwrap();
        let b_base = b_manifest.replace("example", "other");
        let b_source = home.bundle("other-v1", &b_base, &binary);
        let b_v1 = home.stage(&b_source, &b).await;
        approve(&home, &a_v1).await;
        approve(&home, &b_v1).await;
        let a_v2 = update(&home, &a_v1, "updated", true).await;
        let mut b_next: serde_json::Value = serde_json::from_str(&b_base).unwrap();
        b_next["version"] = "0.2.0".into();
        b_next["authority"]["capabilities"][0]["operations"] = serde_json::json!(["get", "put"]);
        let b_next_source = home.bundle("other-v2", &b_next.to_string(), &binary);
        let b_v2 = home.stage(&b_next_source, &b).await;
        let orphan = install::with_store(&home.data(), false, |store| {
            assert_eq!(store.replacements.get(&a_v2), Some(&a_v1));
            assert_eq!(store.replacements.get(&b_v2), Some(&b_v1));
            assert!(store.update_cards.contains_key(&b_v2));
            Ok((store.update_cards[&a_v2].clone(), false))
        })
        .unwrap();
        let a_did = did(&a.verifying_key());
        crate::api::gateway::provider_lifecycle_for_start_test(
            &home.data(),
            "publisher-trust/revoke",
            serde_json::json!({"did": a_did}),
        )
        .await;
        no_grant(&home, &a_v1);
        no_grant(&home, &a_v2);
        assert!(!bundle_slot(&home.data(), &a_v1.parse().unwrap()).exists());
        assert!(!bundle_slot(&home.data(), &a_v2.parse().unwrap()).exists());
        install::with_store(&home.data(), false, |store| {
            assert!(store.grants.contains_key(&b_v1));
            assert!(store.pending.contains_key(&b_v2));
            assert_eq!(store.replacements.len(), 1);
            assert_eq!(store.replacements.get(&b_v2), Some(&b_v1));
            assert_eq!(store.update_cards.len(), 1);
            assert!(store.update_cards.contains_key(&b_v2));
            store.replacements.insert(a_v2.clone(), a_v1.clone());
            store.update_cards.insert(a_v2.clone(), orphan);
            Ok(((), true))
        })
        .unwrap();
        crate::api::gateway::provider_lifecycle_for_start_test(
            &home.data(),
            "publisher-trust/revoke",
            serde_json::json!({"did": a_did}),
        )
        .await;
        no_grant(&home, &a_v1);
        no_grant(&home, &a_v2);
        install::with_store(&home.data(), false, |store| {
            assert_eq!(store.replacements.len(), 1);
            assert_eq!(store.replacements.get(&b_v2), Some(&b_v1));
            assert_eq!(store.update_cards.len(), 1);
            assert!(store.update_cards.contains_key(&b_v2));
            Ok(((), false))
        })
        .unwrap();
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn revocation_stops_every_matching_provider_and_preserves_another_publisher() {
        let heavy = crate::test_support::enter_heavy_test().await;
        let (home, cid) = fixture(true).await;
        let a = key(144);
        let b = key(145);
        trust(&home, &[&a, &b]).await;
        let parsed = cid.parse().unwrap();
        let binary = fs::read(bundle_slot(&home.data(), &parsed).join(ENTRYPOINT)).unwrap();
        let manifest =
            fs::read_to_string(bundle_slot(&home.data(), &parsed).join("capsule.json")).unwrap();
        let mut cids = vec![cid];
        for (scheme, publisher) in [("revokedsecond", &a), ("other", &b), ("stopped", &a)] {
            let source = home.bundle(scheme, &manifest.replace("example", scheme), &binary);
            cids.push(home.stage(&source, publisher).await);
        }
        let registry = Arc::new(ProviderRegistry::new());
        register_bundle_cleanup(&heavy, &home, &registry);
        for cid in &cids {
            approve(&home, cid).await;
        }
        for cid in &cids[..3] {
            crate::test_support::on_provider_runtime(start(
                &home.runtime,
                &registry,
                &home.data(),
                cid,
            ))
            .await
            .unwrap();
        }
        let saved = install::with_store(&home.data(), false, |store| {
            Ok((serde_json::to_value(&store.grants[&cids[0]])?, false))
        })
        .unwrap();
        let first = probe(&registry).await;
        let second = probe_on(&registry, "revokedsecond").await;
        let other = probe_on(&registry, "other").await;
        let did = crate::crypto::encode_did_key(&a.verifying_key()).unwrap();
        crate::api::gateway::provider_lifecycle_for_start_test(
            &home.data(),
            "publisher-trust/revoke",
            serde_json::json!({"did":did}),
        )
        .await;
        for (index, scheme) in [(0, "example"), (1, "revokedsecond"), (3, "stopped")] {
            removed_route(&registry, scheme).await;
            no_grant(&home, &cids[index]);
            // The same Runtime still holds its old verifier: saved revocation wins.
            assert!(crate::test_support::on_provider_runtime(start(
                &home.runtime,
                &registry,
                &home.data(),
                &cids[index]
            ))
            .await
            .is_err());
        }
        assert!(unsafe { libc::kill(first, 0) } != 0 && unsafe { libc::kill(second, 0) } != 0);
        install::with_store(&home.data(), false, |store| {
            store
                .grants
                .insert(cids[0].clone(), serde_json::from_value(saved)?);
            Ok(((), true))
        })
        .unwrap();
        home.runtime
            .configure_capsule_admission(
                &home.data(),
                &[hex::encode(a.verifying_key().to_bytes())],
                false,
            )
            .await
            .unwrap();
        assert!(
            crate::test_support::on_provider_runtime(start(
                &home.runtime,
                &registry,
                &home.data(),
                &cids[0]
            ))
            .await
            .is_err(),
            "recreated grant bypassed publisher revocation"
        );
        assert_eq!(probe_on(&registry, "other").await, other);
        stop(&home.runtime, &registry, &cids[2]).await.unwrap();
    }

    async fn wait_withdrawn(registry: &ProviderRegistry) {
        tokio::time::timeout(Duration::from_secs(5), async {
            while registry.has_provider("example").await {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("crashed provider withdraws its claim");
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn plant_legacy_signed_grant(home: &Home, holder_cid: &str, legacy_cid: &str) {
        install::with_store(&home.data(), false, |store| {
            let request = store
                .pending
                .remove(legacy_cid)
                .expect("pending legacy bundle");
            let mut legacy = store.grants[holder_cid].clone();
            legacy.request = request;
            legacy.granted_at = legacy.granted_at.saturating_add(10);
            let mut event = legacy.signed_approval.take().expect("holder approval");
            event.challenge_id = Some(legacy_cid.to_string());
            event.reason = serde_json::to_string(&legacy.request)?;
            legacy.signed_approval = Some(install::sign_decision(&home.data(), event)?);
            store.grants.insert(legacy_cid.to_string(), legacy);
            Ok(((), true))
        })
        .unwrap();
    }

    /// A signed provider is staged, approved and started from its bundle. The
    /// name in its own manifest, old or new, is where it is registered, and
    /// one running program answers under both spellings.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn ns1_an_installed_provider_answers_under_both_spellings_of_its_name() {
        let heavy = crate::test_support::enter_heavy_test().await;
        for claim in ["elastos://example/*", "localhost://example/*"] {
            let (home, cid) = fixture_manifest(true, |manifest| {
                manifest["provides"] = claim.into();
                manifest["authority"]["capabilities"][0]["resource"] = claim.into();
            })
            .await;
            approve(&home, &cid).await;
            let registry = Arc::new(ProviderRegistry::new());
            register_bundle_cleanup(&heavy, &home, &registry);
            crate::test_support::on_provider_runtime(start(
                &home.runtime,
                &registry,
                &home.data(),
                &cid,
            ))
            .await
            .unwrap();
            let old = probe_name(&registry, "elastos://example/probe").await;
            let new = probe_name(&registry, "localhost://example/probe").await;
            assert_eq!(old, new, "{claim}: one program has both names");
            for odd in ["localhost://Example/probe", "elastos://EXAMPLE/probe"] {
                let found = registry
                    .route(odd, "fixture", ResourceAction::Read, None)
                    .await;
                assert!(found.is_err(), "{claim}: {odd} reached it: {found:?}");
            }
            stop(&home.runtime, &registry, &cid).await.unwrap();
        }
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn provider_start_routes_confined_and_withdraws_on_stop_crash_and_restart() {
        let heavy = crate::test_support::enter_heavy_test().await;
        let (home, cid) = fixture(true).await;
        let mut foreign = provider_manifest();
        foreign["name"] = "foreign-provider".into();
        foreign["description"] = "A distinct signed bundle with the same scheme".into();
        foreign["authority"]["rights"] = serde_json::json!([{
            "id": "bound-executable", "rules": [r#"(allow process-exec (literal (param "PROVIDER_EXECUTABLE")))"#]
        }]);
        let bytes =
            fs::read(bundle_slot(&home.data(), &cid.parse().unwrap()).join(ENTRYPOINT)).unwrap();
        let source = home.bundle("foreign", &foreign.to_string(), &bytes);
        let other_cid = home.stage(&source, &key(144)).await;
        approve(&home, &cid).await;
        plant_legacy_signed_grant(&home, &cid, &other_cid);
        let registry = Arc::new(ProviderRegistry::new());
        register_bundle_cleanup(&heavy, &home, &registry);
        let data = home.data();
        let (first, second) = tokio::join!(
            crate::test_support::on_provider_runtime(start(&home.runtime, &registry, &data, &cid)),
            crate::test_support::on_provider_runtime(start(&home.runtime, &registry, &data, &cid))
        );
        assert_eq!(
            usize::from(first.is_ok()) + usize::from(second.is_ok()),
            1,
            "one concurrent start: {first:?}, {second:?}"
        );
        assert!(format!("{:#}", first.err().or(second.err()).unwrap())
            .contains("provider_scheme_already_running"));
        probe(&registry).await;
        assert!(registry
            .registration_for_uri("elastos://example/probe")
            .await
            .is_some());
        let top_level = registry
            .route("example://probe", "fixture", ResourceAction::Read, None)
            .await;
        assert!(
            matches!(top_level, Err(ProviderError::NoProvider(_))),
            "{top_level:?}"
        );
        assert!(registry
            .registration_for_uri("example://probe")
            .await
            .is_none());
        let error = crate::test_support::on_provider_runtime(start(
            &home.runtime,
            &registry,
            &home.data(),
            &other_cid,
        ))
        .await
        .unwrap_err();
        assert!(error
            .to_string()
            .contains("provider_scheme_already_running"));
        stop(&home.runtime, &registry, &other_cid).await.unwrap();
        assert!(registry.has_provider("example").await);
        let pid = probe(&registry).await;
        let withdrawn_while_alive = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = Arc::clone(&withdrawn_while_alive);
        let watched = Arc::clone(&registry);
        let observer = tokio::spawn(async move {
            loop {
                let running = watched.has_provider("example").await;
                let alive = unsafe { libc::kill(pid, 0) } == 0;
                if !running && alive {
                    flag.store(true, std::sync::atomic::Ordering::SeqCst);
                }
                if !running && !alive {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        });
        stop(&home.runtime, &registry, &cid).await.unwrap();
        tokio::time::timeout(Duration::from_secs(5), observer)
            .await
            .expect("stop settles the provider")
            .unwrap();
        assert!(
            !withdrawn_while_alive.load(std::sync::atomic::Ordering::SeqCst),
            "stop withdrew the provider while its process was still alive"
        );
        assert_ne!(unsafe { libc::kill(pid, 0) }, 0);
        assert!(!registry.has_provider("example").await);
        crate::test_support::on_provider_runtime(start(
            &home.runtime,
            &registry,
            &home.data(),
            &cid,
        ))
        .await
        .unwrap();
        let pid = probe(&registry).await;
        assert_eq!(unsafe { libc::kill(pid, libc::SIGKILL) }, 0);
        wait_withdrawn(&registry).await;
        crate::test_support::on_provider_runtime(start(
            &home.runtime,
            &registry,
            &home.data(),
            &cid,
        ))
        .await
        .unwrap();
        stop(&home.runtime, &registry, &cid).await.unwrap();
    }

    #[tokio::test]
    async fn reserved_provider_scheme_is_refused_before_the_slot_is_written() {
        let publisher = key(160);
        let home = Home::trusting(&[&publisher]).await;
        let mut manifest = provider_manifest();
        manifest["provides"] = "elastos://wallet/*".into();
        let source = home.bundle("reserved", &manifest.to_string(), b"native fixture");
        let cid = bundle_cid(&source).unwrap();
        let signature = home.dir.path().join("reserved.sig.json");
        fs::write(&signature, signed(&cid, &publisher)).unwrap();
        let error = stage_bundle(&home.runtime, &home.data(), &source, &signature)
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("provider_scheme_reserved"),
            "{error}"
        );
        assert!(!bundle_slot(&home.data(), &cid.parse().unwrap()).exists());
    }

    #[tokio::test]
    async fn provider_start_refuses_untrusted_and_revoked_publishers() {
        let (home, cid) = fixture(false).await;
        let registry = Arc::new(ProviderRegistry::new());
        approve(&home, &cid).await;
        trust(&home, &[]).await;
        refused(&home, &registry, &cid, "bundle_trust_set_empty").await;
        trust(&home, &[&key(161)]).await;
        refused(&home, &registry, &cid, "bundle_signature_not_accepted").await;
    }

    #[tokio::test]
    async fn provider_start_refuses_a_bundle_without_bound_executable() {
        let publisher = key(162);
        let home = Home::trusting(&[&publisher]).await;
        trust(&home, &[&publisher]).await;
        let source = home.bundle(
            "no-rights",
            &provider_manifest().to_string(),
            b"invalid executable",
        );
        let cid = home.stage(&source, &publisher).await;
        approve(&home, &cid).await;
        let registry = Arc::new(ProviderRegistry::new());
        refused(&home, &registry, &cid, "bound-executable").await;
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn start_all_approved_providers_follows_the_grant() {
        let heavy = crate::test_support::enter_heavy_test().await;
        let (home, cid) = fixture(true).await;
        let _host = crate::host_lock::acquire_host_process_lock(&home.data(), "serve", "fixture")
            .expect("host lock");
        let registry = Arc::new(ProviderRegistry::new());
        register_bundle_cleanup(&heavy, &home, &registry);
        crate::test_support::on_provider_runtime(install::start_all_approved_providers(
            &home.runtime,
            &registry,
            &home.data(),
        ))
        .await;
        assert!(!registry.has_provider("example").await);
        approve(&home, &cid).await;
        crate::test_support::on_provider_runtime(install::start_all_approved_providers(
            &home.runtime,
            &registry,
            &home.data(),
        ))
        .await;
        probe(&registry).await;
        stop(&home.runtime, &registry, &cid).await.unwrap();
        trust(&home, &[]).await;
        crate::test_support::on_provider_runtime(install::start_all_approved_providers(
            &home.runtime,
            &registry,
            &home.data(),
        ))
        .await;
        assert!(!registry.has_provider("example").await);
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn approved_providers_stay_stopped_when_the_host_lock_is_not_held() {
        let heavy = crate::test_support::enter_heavy_test().await;
        let (home, cid) = fixture(true).await;
        approve(&home, &cid).await;
        let registry = Arc::new(ProviderRegistry::new());
        register_bundle_cleanup(&heavy, &home, &registry);
        crate::test_support::on_provider_runtime(install::start_all_approved_providers(
            &home.runtime,
            &registry,
            &home.data(),
        ))
        .await;
        let started = registry.has_provider("example").await;
        let root_exists = !no_provider_folder(&home.data());
        if started {
            let _ = stop(&home.runtime, &registry, &cid).await;
        }
        assert!(!started, "approved providers started without the host lock");
        assert!(
            !root_exists,
            "provider root was created without the host lock"
        );
    }

    #[tokio::test]
    async fn stored_bundle_keeps_refusal_codes_for_a_non_provider() {
        let publisher = key(163);
        let home = Home::trusting(&[&publisher]).await;
        let error =
            match install::begin_stored_bundle(&home.data(), "not-a-cid", &home.runtime).await {
                Ok(_) => panic!("stored bundle started"),
                Err(error) => error,
            };
        assert_eq!(
            error.downcast_ref::<BundleRefusal>().unwrap().code(),
            "bundle_cid_form_invalid"
        );
        let source = home.bundle("missing-app", &manifest("missing-app"), &quiet_component());
        let missing = bundle_cid(&source).unwrap();
        let error = match install::begin_stored_bundle(&home.data(), &missing, &home.runtime).await
        {
            Ok(_) => panic!("stored bundle started"),
            Err(error) => error,
        };
        assert_eq!(
            error.downcast_ref::<BundleRefusal>().unwrap().code(),
            "bundle_missing"
        );
        let cid = home.stage(&source, &publisher).await;
        home.overwrite(&cid, ENTRYPOINT, b"tampered entry bytes");
        let error = match install::begin_stored_bundle(&home.data(), &cid, &home.runtime).await {
            Ok(_) => panic!("stored bundle started"),
            Err(error) => error,
        };
        let refusal = error.downcast_ref::<BundleRefusal>().unwrap();
        assert_eq!(refusal.code(), "bundle_cid_mismatch");
    }

    #[tokio::test]
    async fn provider_run_takes_the_host_lock_before_spawn() {
        let (home, cid) = fixture(false).await;
        approve(&home, &cid).await;
        let _held =
            crate::host_lock::acquire_host_process_lock(&home.data(), "gateway", "held").unwrap();
        let error = match install::begin_stored_bundle(&home.data(), &cid, &home.runtime).await {
            Ok(_) => panic!("provider started without the host lock"),
            Err(error) => error,
        };
        assert!(
            error.to_string().contains("another ElastOS host"),
            "{error}"
        );
        assert!(no_provider_folder(&home.data()));
    }

    #[tokio::test]
    async fn provider_start_refuses_a_full_interner_before_spawn() {
        const MARKER: &str = "ELASTOS_PROVIDER_INTERNER_FULL_TEST";
        if std::env::var_os(MARKER).is_none() {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "bundle_start_tests::approved_provider_start::provider_start_refuses_a_full_interner_before_spawn",
                    "--nocapture",
                ])
                .env(MARKER, "1")
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        }
        let (home, cid) = fixture(false).await;
        approve(&home, &cid).await;
        let mut reserved = 0usize;
        loop {
            let scheme = format!("fill-{reserved}");
            if elastos_runtime::provider::reserve_provider_scheme(&scheme).is_err() {
                break;
            }
            reserved += 1;
            assert!(reserved <= 256, "the interner grew past its bound");
        }
        assert!(elastos_runtime::provider::reserve_provider_scheme("zz-full").is_err());
        let registry = Arc::new(ProviderRegistry::new());
        refused(&home, &registry, &cid, "provider_scheme_interner_full").await;
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn compile_probe(dir: &std::path::Path, name: &str, code: &str) -> Vec<u8> {
        let source = dir.join(format!("{name}.c"));
        let target = dir.join(name);
        fs::write(&source, code).unwrap();
        let mut command = std::process::Command::new(if cfg!(target_os = "macos") {
            "/usr/bin/clang"
        } else {
            "cc"
        });
        command.args(["-O2", "-Wall", "-Wextra", "-Werror"]);
        if cfg!(target_os = "linux") {
            command.args([
                "-static",
                "-nostdlib",
                "-ffreestanding",
                "-fno-builtin",
                "-fno-stack-protector",
                "-fno-pie",
                "-no-pie",
                "-Wl,-e,_start",
            ]);
        }
        let output = command
            .arg(&source)
            .arg("-o")
            .arg(&target)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        fs::read(target).unwrap()
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    async fn bundled_probe(label: &str, code: &str, publisher_byte: u8) -> (Home, String) {
        let publisher = key(publisher_byte);
        let home = Home::trusting(&[&publisher]).await;
        trust(&home, &[&publisher]).await;
        let mut manifest = provider_manifest();
        manifest["authority"]["rights"] = serde_json::json!([{
            "id": "bound-executable",
            "rules": [r#"(allow process-exec (literal (param "PROVIDER_EXECUTABLE")))"#]
        }]);
        let binary = compile_probe(home.dir.path(), label, code);
        let source = home.bundle(label, &manifest.to_string(), &binary);
        let cid = home.stage(&source, &publisher).await;
        (home, cid)
    }

    #[cfg(target_os = "linux")]
    const EXIT_AFTER_INIT: &str = r#"
#if defined(__x86_64__)
#define READ 0
#define WRITE 1
static long call3(long n, long a, long b, long c) {
    long out;
    __asm__ volatile("syscall" : "=a"(out) : "a"(n), "D"(a), "S"(b), "d"(c) : "rcx", "r11", "memory");
    return out;
}
__attribute__((naked,noreturn)) void _start(void) {
    __asm__ volatile("xor %ebp,%ebp\n andq $-16,%rsp\n call main\n mov %eax,%edi\n mov $231,%eax\n syscall");
}
#elif defined(__aarch64__)
#define READ 63
#define WRITE 64
static long call3(long n, long a, long b, long c) {
    register long x0 __asm__("x0") = a;
    register long x1 __asm__("x1") = b;
    register long x2 __asm__("x2") = c;
    register long x8 __asm__("x8") = n;
    __asm__ volatile("svc #0" : "+r"(x0) : "r"(x1), "r"(x2), "r"(x8) : "memory", "cc");
    return x0;
}
__asm__(".text\n.globl _start\n.type _start,%function\n_start:\n bl main\n mov x8,#94\n svc #0\n");
#else
#error unsupported probe architecture
#endif
static char line[4096];
static int contains(const char *text, const char *needle) {
    for (; *text; ++text) {
        const char *a = text, *b = needle;
        while (*a && *b && *a == *b) { ++a; ++b; }
        if (!*b) return 1;
    }
    return 0;
}
static void reply(const char *text) {
    long len = 0;
    while (text[len]) ++len;
    while (len > 0) {
        long written = call3(WRITE, 1, (long)text, len);
        if (written <= 0) return;
        text += written; len -= written;
    }
}
int main(void) {
    for (;;) {
        long size = 0;
        while (size < (long)sizeof(line) - 1) {
            long got = call3(READ, 0, (long)(line + size), 1);
            if (got <= 0) return 0;
            if (line[size++] == '\n') break;
        }
        line[size] = 0;
        if (contains(line, "\"op\":\"init\"")) { reply("{\"status\":\"ok\"}\n"); return 17; }
    }
}
"#;

    #[cfg(target_os = "macos")]
    const EXIT_AFTER_INIT: &str = r#"
#include <stdio.h>
#include <string.h>
int main(void) {
    char line[8192];
    setvbuf(stdout, NULL, _IONBF, 0);
    while (fgets(line, sizeof(line), stdin)) {
        if (strstr(line, "\"op\":\"init\"")) { puts("{\"status\":\"ok\"}"); return 17; }
    }
    return 0;
}
"#;

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn provider_run_observes_exit_and_releases_the_host_lock() {
        let heavy = crate::test_support::enter_heavy_test().await;
        let (home, cid) = bundled_probe("exit-after-init", EXIT_AFTER_INIT, 171).await;
        register_bundle_cleanup(&heavy, &home, &Arc::new(ProviderRegistry::new()));
        approve(&home, &cid).await;
        let started = tokio::time::timeout(
            Duration::from_secs(15),
            crate::test_support::on_provider_runtime(install::begin_stored_bundle(
                &home.data(),
                &cid,
                &home.runtime,
            )),
        )
        .await
        .expect("provider start returns after init")
        .unwrap();
        let install::StoredBundleStart::Provider(session) = started else {
            panic!("stored provider");
        };
        let exit_watch = session.exit_watch();
        let error = tokio::time::timeout(
            Duration::from_secs(5),
            install::provider_run_ended(exit_watch),
        )
        .await
        .expect("provider exit is observed before the run hangs")
        .unwrap_err();
        assert!(
            error.to_string().contains("provider_exited: exit 17"),
            "{error}"
        );
        session.shutdown(&home.runtime).await;
        crate::host_lock::acquire_host_process_lock(&home.data(), "gateway", "after-exit")
            .expect("the host lock is released when the provider exits");
    }

    #[cfg(target_os = "linux")]
    const SECOND_STOP_STAYS_ALIVE: &str = r#"
#if defined(__x86_64__)
#define READ 0
#define WRITE 1
#define PPOLL 271
#define READLINKAT 267
static long call4(long n, long a, long b, long c, long d) {
    long out;
    register long r10 __asm__("r10") = d;
    __asm__ volatile("syscall" : "=a"(out) : "a"(n), "D"(a), "S"(b), "d"(c), "r"(r10) : "rcx", "r11", "memory");
    return out;
}
__attribute__((naked,noreturn)) void _start(void) {
    __asm__ volatile("xor %ebp,%ebp\n andq $-16,%rsp\n call main\n mov %eax,%edi\n mov $231,%eax\n syscall");
}
#elif defined(__aarch64__)
#define READ 63
#define WRITE 64
#define PPOLL 73
#define READLINKAT 78
static long call4(long n, long a, long b, long c, long d) {
    register long x0 __asm__("x0") = a;
    register long x1 __asm__("x1") = b;
    register long x2 __asm__("x2") = c;
    register long x3 __asm__("x3") = d;
    register long x8 __asm__("x8") = n;
    __asm__ volatile("svc #0" : "+r"(x0) : "r"(x1), "r"(x2), "r"(x3), "r"(x8) : "memory", "cc");
    return x0;
}
__asm__(".text\n.globl _start\n.type _start,%function\n_start:\n bl main\n mov x8,#94\n svc #0\n");
#else
#error unsupported probe architecture
#endif
#define call(n,a,b,c) call4(n,a,b,c,0)
static char line[4096];
static int contains(const char *text, const char *needle) {
    for (; *text; ++text) {
        const char *a = text, *b = needle;
        while (*a && *b && *a == *b) { ++a; ++b; }
        if (!*b) return 1;
    }
    return 0;
}
static void reply(const char *text) {
    long len = 0;
    while (text[len]) ++len;
    while (len > 0) {
        long written = call(WRITE, 1, (long)text, len);
        if (written <= 0) return;
        text += written; len -= written;
    }
}
static long read_line(void) {
    long size = 0;
    while (size < (long)sizeof(line) - 1) {
        long got = call(READ, 0, (long)(line + size), 1);
        if (got <= 0) return -1;
        if (line[size++] == '\n') break;
    }
    line[size] = 0;
    return size;
}
static long wait_ms(long ms, int watch_stdin) {
    struct { long sec; long nsec; } ts;
    struct { int fd; short events; short revents; } pfd;
    ts.sec = ms / 1000;
    ts.nsec = (ms % 1000) * 1000000L;
    pfd.fd = 0;
    pfd.events = 1;
    pfd.revents = 0;
    if (watch_stdin) return call4(PPOLL, (long)&pfd, 1, (long)&ts, 0);
    return call4(PPOLL, 0, 0, (long)&ts, 0);
}
static void number(unsigned long value) {
    char bytes[24]; int len = 0;
    do { bytes[len++] = (char)('0' + value % 10); value /= 10; } while (value);
    while (len > 0) call(WRITE, 1, (long)(bytes + --len), 1);
}
static unsigned long own_pid(void) {
    char text[32]; unsigned long pid = 0;
    long len = call4(READLINKAT, -100, (long)"/proc/self", (long)text, sizeof(text));
    for (long i = 0; i < len; ++i) {
        if (text[i] < '0' || text[i] > '9') return 0;
        pid = pid * 10 + (unsigned long)(text[i] - '0');
    }
    return pid;
}
int main(void) {
    int shutdowns = 0;
    for (;;) {
        if (read_line() < 0) return 0;
        if (contains(line, "\"op\":\"init\"")) { reply("{\"status\":\"ok\"}\n"); continue; }
        if (contains(line, "\"op\":\"shutdown\"")) {
            reply("{\"status\":\"ok\"}\n");
            shutdowns++;
            if (shutdowns >= 2) { wait_ms(2000, 0); return 0; }
            if (wait_ms(1000, 1) <= 0) return 0;
            continue;
        }
        reply("{\"status\":\"ok\",\"data\":{\"content\":[0,0");
        unsigned long pid = own_pid();
        for (int i = 0; i < 4; ++i) { reply(","); number((pid >> (8 * i)) & 255); }
        reply("]}}\n");
    }
}
"#;

    #[cfg(target_os = "macos")]
    const SECOND_STOP_STAYS_ALIVE: &str = r#"
#include <poll.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <time.h>
#include <unistd.h>
static void hold_ms(unsigned ms) {
    uint64_t start = clock_gettime_nsec_np(CLOCK_UPTIME_RAW);
    while (clock_gettime_nsec_np(CLOCK_UPTIME_RAW) - start < (uint64_t)ms * 1000000ULL) {}
}
int main(void) {
    char line[8192];
    int shutdowns = 0;
    setvbuf(stdout, NULL, _IONBF, 0);
    while (fgets(line, sizeof(line), stdin)) {
        if (strstr(line, "\"op\":\"init\"")) { puts("{\"status\":\"ok\"}"); continue; }
        if (strstr(line, "\"op\":\"shutdown\"")) {
            puts("{\"status\":\"ok\"}");
            shutdowns++;
            if (shutdowns >= 2) { hold_ms(1500); return 0; }
            struct pollfd pfd;
            pfd.fd = 0;
            pfd.events = POLLIN;
            pfd.revents = 0;
            if (poll(&pfd, 1, 1000) <= 0) return 0;
            continue;
        }
        unsigned int pid = (unsigned int)getpid();
        printf("{\"status\":\"ok\",\"data\":{\"content\":[0,0,%u,%u,%u,%u]}}\n",
            pid & 255, (pid >> 8) & 255, (pid >> 16) & 255, (pid >> 24) & 255);
    }
    return 0;
}
"#;

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn concurrent_stop_withdraws_only_after_the_child_exits() {
        let heavy = crate::test_support::enter_heavy_test().await;
        let (home, cid) = bundled_probe("second-stop", SECOND_STOP_STAYS_ALIVE, 172).await;
        approve(&home, &cid).await;
        let registry = Arc::new(ProviderRegistry::new());
        register_bundle_cleanup(&heavy, &home, &registry);
        crate::test_support::on_provider_runtime(start(
            &home.runtime,
            &registry,
            &home.data(),
            &cid,
        ))
        .await
        .unwrap();
        let pid = probe(&registry).await;
        let withdrawn_while_alive = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = Arc::clone(&withdrawn_while_alive);
        let watched = Arc::clone(&registry);
        let observer = tokio::spawn(async move {
            loop {
                let running = watched.has_provider("example").await;
                let alive = unsafe { libc::kill(pid, 0) } == 0;
                if !running && alive {
                    flag.store(true, std::sync::atomic::Ordering::SeqCst);
                }
                if !running && !alive {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        });
        let first = stop(&home.runtime, &registry, &cid);
        let second = stop(&home.runtime, &registry, &cid);
        let (first, second) = tokio::time::timeout(Duration::from_secs(15), async {
            tokio::join!(first, second)
        })
        .await
        .expect("concurrent stop finishes");
        first.expect("owner stop");
        second.expect("waiting stop");
        tokio::time::timeout(Duration::from_secs(5), observer)
            .await
            .expect("stop settles the provider")
            .unwrap();
        assert!(
            !withdrawn_while_alive.load(std::sync::atomic::Ordering::SeqCst),
            "stop withdrew the provider while its process was still alive"
        );
        assert_ne!(unsafe { libc::kill(pid, 0) }, 0);
        assert!(!registry.has_provider("example").await);
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn second_scheme_claim_refused_at_start_while_older_holder_serves() {
        let heavy = crate::test_support::enter_heavy_test().await;
        let (home, cid_a) = fixture(true).await;
        let publisher_a = key(144);
        let publisher_b = key(145);
        trust(&home, &[&publisher_a, &publisher_b]).await;

        let mut contender = provider_manifest();
        contender["name"] = "legacy-contender".into();
        contender["description"] = "A second publisher claiming the same scheme".into();
        contender["authority"]["rights"] = serde_json::json!([{
            "id": "bound-executable",
            "rules": [r#"(allow process-exec (literal (param "PROVIDER_EXECUTABLE")))"#]
        }]);
        let bytes =
            fs::read(bundle_slot(&home.data(), &cid_a.parse().unwrap()).join(ENTRYPOINT)).unwrap();
        let source_b = home.bundle("legacy-contender", &contender.to_string(), &bytes);
        let cid_b = home.stage(&source_b, &publisher_b).await;

        approve(&home, &cid_a).await;

        // Once A holds the scheme, a fresh third claim is refused at staging before persist.
        let mut late = contender.clone();
        late["name"] = "late-contender".into();
        let source_c = home.bundle("late-contender", &late.to_string(), &bytes);
        let cid_c = bundle_cid(&source_c).unwrap();
        let sig_c = home.dir.path().join("late-contender.sig.json");
        fs::write(&sig_c, signed(&cid_c, &publisher_b)).unwrap();
        let stage_err = stage_bundle(&home.runtime, &home.data(), &source_c, &sig_c)
            .await
            .unwrap_err();
        assert!(
            stage_err.to_string().contains("provider_scheme_held"),
            "{stage_err}"
        );
        assert!(!bundle_slot(&home.data(), &cid_c.parse().unwrap()).exists());
        assert!(!bundle_signature_path(&home.data(), &cid_c.parse().unwrap()).exists());

        plant_legacy_signed_grant(&home, &cid_a, &cid_b);

        let registry = Arc::new(ProviderRegistry::new());
        register_bundle_cleanup(&heavy, &home, &registry);
        refused(&home, &registry, &cid_b, "provider_scheme_held").await;

        crate::test_support::on_provider_runtime(start(
            &home.runtime,
            &registry,
            &home.data(),
            &cid_a,
        ))
        .await
        .unwrap();
        let pid = probe(&registry).await;

        let again = crate::test_support::on_provider_runtime(start(
            &home.runtime,
            &registry,
            &home.data(),
            &cid_b,
        ))
        .await
        .unwrap_err();
        assert!(
            format!("{again:#}").contains("provider_scheme_already_running"),
            "{again:#}"
        );
        assert_eq!(probe(&registry).await, pid);
        stop(&home.runtime, &registry, &cid_a).await.unwrap();
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn same_publisher_update_still_allowed() {
        let heavy = crate::test_support::enter_heavy_test().await;
        let (home, cid_a) = fixture(true).await;
        approve(&home, &cid_a).await;
        // Make the original claim distinct even if both approvals share a second.
        install::with_store(&home.data(), false, |store| {
            store.grants.get_mut(&cid_a).unwrap().granted_at = 1;
            Ok(((), true))
        })
        .unwrap();

        let cid_a2 = update(&home, &cid_a, "example", true).await;
        let card = crate::api::gateway::bundle_card_for_start_test(&home.data()).await;
        assert_eq!(card["title"], "Update example");
        approve(&home, &cid_a2).await;

        install::with_store(&home.data(), false, |store| {
            assert!(store.grants.contains_key(&cid_a));
            assert!(store.grants.contains_key(&cid_a2));
            assert_eq!(store.replacements.get(&cid_a2), Some(&cid_a));
            assert_eq!(store.grants[&cid_a2].granted_at, 1);
            Ok(((), false))
        })
        .unwrap();
        let install::SchemeGrantLookup::Unique(grant) =
            install::grant_for_scheme(&home.data(), "example").unwrap()
        else {
            panic!("approved update pair must count as one claim");
        };
        assert_eq!(grant.request.bundle_cid, cid_a2);
        assert_eq!(grant.request.operations, ["get", "put"]);

        let registry = Arc::new(ProviderRegistry::new());
        register_bundle_cleanup(&heavy, &home, &registry);
        crate::test_support::on_provider_runtime(start(
            &home.runtime,
            &registry,
            &home.data(),
            &cid_a2,
        ))
        .await
        .unwrap();
        let pid = probe(&registry).await;

        let app_name = "update-claim-app";
        let components_path = home.data().join("components.json");
        let mut components = fs::read(&components_path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
            .unwrap_or_else(|| serde_json::json!({"external": {}, "capsules": {}, "profiles": {}}));
        components["external"][app_name] = serde_json::json!({
            "install_path": format!("capsules/{app_name}"),
            "platforms": {}
        });
        fs::write(
            &components_path,
            serde_json::to_vec_pretty(&components).unwrap(),
        )
        .unwrap();
        let app_dir = home.data().join("capsules").join(app_name);
        fs::create_dir_all(&app_dir).unwrap();
        fs::write(
            app_dir.join("capsule.json"),
            serde_json::to_vec_pretty(&serde_json::json!({
                "schema": "elastos.capsule/v1",
                "name": app_name,
                "version": "0.1.0",
                "description": "App exercising an approved provider update pair",
                "author": "lab",
                "role": "app",
                "type": "wasm",
                "entrypoint": format!("{app_name}.wasm"),
                "asks": [{"resource": "elastos://example/put", "actions": ["write"]}]
            }))
            .unwrap(),
        )
        .unwrap();
        fs::write(app_dir.join(format!("{app_name}.wasm")), b"\0asm").unwrap();

        let owner = &crate::auth::load_auth_state(&home.data())
            .unwrap()
            .principals[0];
        let now = crate::auth::now_ts();
        let session_grant = elastos_runtime::auth::AuthSessionGrantV1 {
            principal_did: None,
            schema: elastos_runtime::auth::AuthSessionGrantV1::SCHEMA.to_string(),
            grant_id: "grant:fedcba9876543210fedcba9876543210".to_string(),
            session_id: "auth:fedcba9876543210fedcba9876543210".to_string(),
            principal_id: owner.principal_id.clone(),
            proof_binding_id: owner.proof_binding_id.clone(),
            issued_at: now,
            expires_at: now + 3600,
            apps: vec![app_name.to_string()],
        };
        crate::auth::store_session_grant(&home.data(), session_grant.clone()).unwrap();
        let owner_token = crate::api::gateway::issue_home_launch_token_for_auth_grant(
            &home.data(),
            app_name,
            &session_grant,
        )
        .unwrap();
        let app = crate::api::gateway::gateway_router(crate::api::gateway::GatewayState {
            provider_registry: Some(Arc::clone(&registry)),
            collaboration_chat_product_port: None,
            collaboration_presence_product_port: None,
            carrier_endpoint: None,
            collaboration_discovery_service: None,
            browser_internet: Default::default(),
            walletconnect: Default::default(),
            identity_manager: Arc::new(std::sync::OnceLock::new()),
            cache_dir: home.data().join("cache"),
            data_dir: home.data(),
        });
        let response = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/provider/example/put")
                    .header("host", "localhost")
                    .header("origin", "null")
                    .header("x-elastos-home-token", owner_token)
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"key":"hello"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body: serde_json::Value = serde_json::from_slice(
            &axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(body["status"], "ok");
        let content: Vec<u8> = body["data"]["content"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| u8::try_from(item.as_u64().unwrap()).unwrap())
            .collect();
        let child_pid: libc::pid_t = u32::from_le_bytes(content[2..].try_into().unwrap())
            .try_into()
            .unwrap();
        assert_eq!(child_pid, pid);

        stop(&home.runtime, &registry, &cid_a2).await.unwrap();
    }
}

#[cfg(unix)]
#[tokio::test]
async fn provider_install_stage_refuses_unapprovable_10800_operations_by_name() {
    let publisher = key(129);
    let home = Home::trusting(&[&publisher]).await;
    let mut manifest = provider_manifest();
    let alphabet = b"0123456789abcdefghijklmnopqrstuvwxyz";
    let operations: Vec<String> = (0..10_800)
        .map(|n| {
            String::from_utf8(vec![
                alphabet[n / 1296],
                alphabet[n / 36 % 36],
                alphabet[n % 36],
            ])
            .unwrap()
        })
        .collect();
    manifest["authority"]["capabilities"][0]["operations"] = serde_json::json!(operations);
    let source = home.bundle(
        "unapprovable-card",
        &manifest.to_string(),
        b"native fixture",
    );
    let cid = bundle_cid(&source).unwrap();
    let signature = home.dir.path().join("unapprovable.sig.json");
    fs::write(&signature, signed(&cid, &publisher)).unwrap();
    let error = stage_bundle(&home.runtime, &home.data(), &source, &signature)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("provider example"), "{error}");
    assert!(
        error
            .to_string()
            .contains("install approval store limit (MAX_BYTES)"),
        "{error}"
    );
    assert!(!bundle_slot(&home.data(), &cid.parse().unwrap()).exists());
    assert!(!bundle_signature_path(&home.data(), &cid.parse().unwrap()).exists());
    assert!(crate::provider_install::pending(&home.data())
        .unwrap()
        .is_empty());
    assert!(home.calls().is_empty());
    assert!(home.runtime.list_capsules().await.is_empty());
}

#[cfg(unix)]
#[tokio::test]
async fn provider_install_stage_names_operation_count_limit() {
    let publisher = key(130);
    let home = Home::trusting(&[&publisher]).await;
    let mut manifest = provider_manifest();
    manifest["authority"]["capabilities"][0]["operations"] = serde_json::json!(vec!["get"; 16_385]);
    let source = home.bundle(
        "too-many-operations",
        &manifest.to_string(),
        b"native fixture",
    );
    let cid = bundle_cid(&source).unwrap();
    let signature = home.dir.path().join("operations.sig.json");
    fs::write(&signature, signed(&cid, &publisher)).unwrap();
    let error = stage_bundle(&home.runtime, &home.data(), &source, &signature)
        .await
        .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("provider example install operations exceed MAX_OPERATIONS (16384)"),
        "{error}"
    );
    assert!(!bundle_slot(&home.data(), &cid.parse().unwrap()).exists());
    assert!(!bundle_signature_path(&home.data(), &cid.parse().unwrap()).exists());
    assert!(crate::provider_install::pending(&home.data())
        .unwrap()
        .is_empty());
    assert!(home.calls().is_empty());
}

pub(crate) fn v2_manifest(name: &str, asks: serde_json::Value) -> String {
    let mut json: serde_json::Value = serde_json::from_str(&manifest(name)).unwrap();
    elastos_common::name_app_interfaces_in(&mut json);
    if !asks.is_null() {
        json["asks"] = asks;
    }
    json.to_string()
}

pub(crate) fn write_approved_publishers_config(dir: &Path, keys: &[&SigningKey]) {
    let mut text = String::new();
    for signing_key in keys {
        let publisher_did = did(&signing_key.verifying_key());
        let fp = crate::publisher_key::fingerprint(&signing_key.verifying_key());
        text.push_str(&format!(
            "[[trusted_publishers]]\ndid = {publisher_did:?}\nfingerprint = {fp:?}\napproved_at = 1700000000\n\n"
        ));
    }
    fs::write(dir.join("config.toml"), text).unwrap();
}

pub(crate) async fn wait_capsule_running(runtime: &Runtime, id: &str) {
    let entry = wait_capsule_started(runtime, id).await;
    if entry.ended_at.is_some() {
        panic!(
            "resident {id} ended before reaching running: {} ({:?})",
            entry.status, entry.cause
        );
    }
}

/// What became of a start: the app runs, or it ended.
async fn wait_capsule_started(runtime: &Runtime, id: &str) -> crate::runtime::RunningCapsuleInfo {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let Some(entry) = runtime.get_capsule(id).await {
                if entry.status == crate::runtime::CAPSULE_RUNNING || entry.ended_at.is_some() {
                    return entry;
                }
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("resident {id} did not reach running"))
}

/// A small Bus v2 resident derived from `v2-present-loop.wat` that presents one
/// plain paragraph (`Block::text("v2-resident!")`) and then waits on its events
/// stream until stop.
pub(crate) fn v2_present_text_component() -> Vec<u8> {
    let source = include_str!("../../../tests/fixtures/components/v2-present-loop.wat")
        .replace("\r\n", "\n");
    let source = source.replace("(import \"host\" ", "(import \"elastos:ui/ui@0.2.0\" ");
    let source = source.replace(
        "(with \"host\" (instance $host))",
        "(with \"elastos:ui/ui@0.2.0\" (instance $host))",
    );
    // `present` reads one block at 192. A paragraph (case 1) points at one
    // plain span (case 0) at 160, and that span's text is "v2-resident!" at
    // 128. Same canonical layout as `v2-present.wat`.
    let source = source.replace(
        "(data (i32.const 128) \"g\")\n    \
         (data (i32.const 192) \"\\06\\00\\00\\00\\80\\00\\00\\00\\01\\00\\00\\00\\00\\00\\00\\00\\00\\00\\00\\00\")",
        "(data (i32.const 128) \"v2-resident!\")\n    \
         (data (i32.const 160) \"\\00\\00\\00\\00\\80\\00\\00\\00\\0c\\00\\00\\00\")\n    \
         (data (i32.const 192) \"\\01\\00\\00\\00\\a0\\00\\00\\00\\01\\00\\00\\00\")",
    );
    let source = source.replace(
        "(global $left (mut i32) (i32.const 10))",
        "(global $left (mut i32) (i32.const 1))",
    );
    let source = source.replace(
        "if call $finish return end",
        "if global.get $set i32.const 4 i32.shl i32.const 2 i32.or return end",
    );
    let source = source.replace(
        "    (func (export \"run\") (param $stream i32) (result i32)\n      \
         local.get $stream global.set $events\n      \
         call $new global.set $set\n      \
         global.get $events i32.const 8 i32.const 1 call $read drop\n      \
         call $step)\n    \
         (func (export \"callback\") (param $event i32) (param $handle i32) (param $result i32) (result i32)\n      \
         local.get $event i32.const 1 i32.eq\n      \
         if\n        \
         local.get $result i32.const 15 i32.and i32.const 2 i32.ne\n        \
         if unreachable end\n        \
         i32.const 256 i32.load8_u\n        \
         if unreachable end\n        \
         call $step\n        \
         return\n      \
         end\n      \
         global.get $set i32.const 4 i32.shl i32.const 2 i32.or))",
        "    (func (export \"run\") (param $stream i32) (result i32)\n      \
         (local $code i32)\n      \
         local.get $stream global.set $events\n      \
         call $new global.set $set\n      \
         global.get $events i32.const 8 i32.const 1 call $read local.set $code\n      \
         local.get $code i32.const -1 i32.eq\n      \
         if\n        \
         global.get $events global.get $set call $join\n      \
         end\n      \
         call $step)\n    \
         (func (export \"callback\") (param $event i32) (param $handle i32) (param $result i32) (result i32)\n      \
         local.get $event i32.const 1 i32.eq\n      \
         if\n        \
         local.get $result i32.const 15 i32.and i32.const 2 i32.ne\n        \
         if unreachable end\n        \
         i32.const 256 i32.load8_u\n        \
         if unreachable end\n        \
         call $step\n        \
         return\n      \
         end\n      \
         local.get $event i32.const 2 i32.eq\n      \
         if\n        \
         local.get $result i32.const 15 i32.and i32.eqz\n        \
         if\n          \
         global.get $events i32.const 8 i32.const 1 call $read drop\n          \
         global.get $set i32.const 4 i32.shl i32.const 2 i32.or\n          \
         return\n        \
         end\n        \
         call $finish\n        \
         return\n      \
         end\n      \
         global.get $set i32.const 4 i32.shl i32.const 2 i32.or))",
    );
    assert!(
        source.contains("v2-resident!"),
        "text frame was not patched"
    );
    assert!(
        source.contains("(import \"elastos:ui/ui@0.2.0\" \"present\""),
        "core import module was not patched"
    );
    assert!(
        source.contains("local.get $event i32.const 2 i32.eq"),
        "stream close callback was not patched"
    );
    wat::parse_str(&source).expect("v2 present text component")
}

/// KT3-e PR1: `shared_home_bundle_and_trust_dir` resolves the parent Home dir
/// for both staged bundles (`capsules/by-cid`) and `[[trusted_publishers]]`,
/// and `trust_now()` reloads live approve, revoke, oversize and invalid
/// `config.toml` changes without re-calling `configure_capsule_admission`.
#[tokio::test]
async fn trust_now_reloads_live_approve_revoke_and_oversize_config_across_parent_and_child_dirs() {
    let anchor = key(131);
    let publisher = key(132);
    let parent = tempfile::tempdir().unwrap();
    empty_installed_inventory(parent.path());
    let child = tempfile::tempdir().unwrap();
    let sources = tempfile::tempdir().unwrap();

    let _home_dir_guard = crate::api::gateway::set_test_home_launch_auth_data_dir(parent.path());
    assert_eq!(
        crate::runtime::shared_home_bundle_and_trust_dir(child.path()),
        parent.path()
    );

    // Build the managed child Runtime trusting only `anchor` as its base key.
    let child_storage = Arc::new(
        LocalFSProvider::new(child.path().join("storage"))
            .await
            .unwrap(),
    );
    let runtime = Arc::new(Runtime::with_providers_and_component(
        child_storage,
        Vec::new(),
        Some(Arc::new(ComponentProvider::new())),
    ));
    runtime
        .configure_capsule_admission(
            child.path(),
            &[hex::encode(anchor.verifying_key().to_bytes())],
            false,
        )
        .await
        .unwrap();

    // Stage bundles only into `parent`, never into `child`.
    let stager_storage = Arc::new(
        LocalFSProvider::new(sources.path().join("stager-storage"))
            .await
            .unwrap(),
    );
    let stager = Runtime::with_providers_and_component(stager_storage, Vec::new(), None);
    stager
        .configure_capsule_admission(
            sources.path(),
            &[
                hex::encode(anchor.verifying_key().to_bytes()),
                hex::encode(publisher.verifying_key().to_bytes()),
            ],
            false,
        )
        .await
        .unwrap();

    let quiet = quiet_component();
    let v2_bytes = wat::parse_str(include_str!(
        "../../../tests/fixtures/components/v2-resident.wat"
    ))
    .unwrap();

    let write_folder = |name: &str, manifest_text: &str, bytes: &[u8]| {
        let folder = sources.path().join(name);
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("capsule.json"), manifest_text).unwrap();
        fs::write(folder.join(ENTRYPOINT), bytes).unwrap();
        folder
    };
    let v1_folder = write_folder("v1-live", &manifest("v1-live"), &quiet);
    let v1_cid = bundle_cid(&v1_folder).unwrap();
    let v1_sig = sources.path().join("v1-live.sig.json");
    fs::write(&v1_sig, signed(&v1_cid, &publisher)).unwrap();
    stage_bundle(&stager, parent.path(), &v1_folder, &v1_sig)
        .await
        .unwrap();

    let v2_folder = write_folder(
        "v2-live",
        &v2_manifest("v2-live", serde_json::json!([])),
        &v2_bytes,
    );
    let v2_cid = bundle_cid(&v2_folder).unwrap();
    let v2_sig = sources.path().join("v2-live.sig.json");
    fs::write(&v2_sig, signed(&v2_cid, &publisher)).unwrap();
    stage_bundle(&stager, parent.path(), &v2_folder, &v2_sig)
        .await
        .unwrap();

    let anchor_folder = write_folder("anchor-kept", &manifest("anchor-kept"), &quiet);
    let anchor_cid = bundle_cid(&anchor_folder).unwrap();
    let anchor_sig = sources.path().join("anchor-kept.sig.json");
    fs::write(&anchor_sig, signed(&anchor_cid, &anchor)).unwrap();
    stage_bundle(&stager, parent.path(), &anchor_folder, &anchor_sig)
        .await
        .unwrap();

    // Folder start fixture: manifest signed by base key `anchor`, while the
    // by-CID slot in `parent` is signed by `publisher`. This isolates
    // `by_cid_slot_accepts` (both `shared_home_bundle_and_trust_dir` and
    // `trust_now`) on the folder start path.
    let mut folder_manifest: elastos_common::CapsuleManifest =
        serde_json::from_str(&manifest("folder-live")).unwrap();
    elastos_runtime::signature::sign_capsule(
        &anchor,
        &mut folder_manifest,
        &elastos_runtime::signature::hash_content(&quiet),
    )
    .unwrap();
    let signed_folder = write_folder(
        "folder-live",
        &serde_json::to_string(&folder_manifest).unwrap(),
        &quiet,
    );
    let folder_cid = bundle_cid(&signed_folder).unwrap();
    let folder_lab_cid: elastos_bundle_identity::LabCid = folder_cid.parse().unwrap();
    let folder_slot = bundle_slot(parent.path(), &folder_lab_cid);
    fs::create_dir_all(&folder_slot).unwrap();
    fs::copy(
        signed_folder.join("capsule.json"),
        folder_slot.join("capsule.json"),
    )
    .unwrap();
    fs::copy(signed_folder.join(ENTRYPOINT), folder_slot.join(ENTRYPOINT)).unwrap();
    fs::write(
        bundle_signature_path(parent.path(), &folder_lab_cid),
        signed(&folder_cid, &publisher),
    )
    .unwrap();
    assert!(
        !child.path().join("capsules").exists(),
        "child dir holds no bundle store"
    );

    let v1_lab_cid: elastos_bundle_identity::LabCid = v1_cid.parse().unwrap();
    let person = || Some(crate::resource_bridge::BridgePrincipal::for_test(PERSON));

    // Before approval: base key works across child -> parent; publisher is refused everywhere.
    assert_eq!(
        runtime
            .run_by_bundle(child.path(), &anchor_cid, Vec::new(), None)
            .await
            .unwrap()
            .0
            .manifest
            .name,
        "anchor-kept"
    );
    assert_eq!(
        runtime
            .check_bundle_signature(&v1_sig, &v1_lab_cid)
            .await
            .unwrap_err(),
        BundleRefusal::SignatureNotAccepted
    );
    assert_eq!(
        runtime
            .run_by_bundle(child.path(), &v1_cid, Vec::new(), None)
            .await
            .unwrap_err(),
        BundleRefusal::SignatureNotAccepted
    );
    assert_eq!(
        runtime
            .start_resident_by_bundle(child.path(), &v2_cid, person())
            .await
            .unwrap_err(),
        BundleRefusal::SignatureNotAccepted
    );
    let folder_err = runtime
        .run_local(&signed_folder, Vec::new())
        .await
        .unwrap_err()
        .to_string();
    assert!(
        folder_err.contains("is not installed"),
        "by_cid_slot_accepts must refuse unapproved publisher: {folder_err}"
    );

    // Approving in child/config.toml alone has no effect: trust_dir is parent.
    write_approved_publishers_config(child.path(), &[&publisher]);
    assert_eq!(
        runtime
            .run_by_bundle(child.path(), &v1_cid, Vec::new(), None)
            .await
            .unwrap_err(),
        BundleRefusal::SignatureNotAccepted
    );
    fs::remove_file(child.path().join("config.toml")).unwrap();

    // Live approve in parent/config.toml WITHOUT calling configure_capsule_admission again.
    write_approved_publishers_config(parent.path(), &[&publisher]);
    assert_eq!(
        runtime
            .check_bundle_signature(&v1_sig, &v1_lab_cid)
            .await
            .unwrap()
            .signer_did,
        did(&publisher.verifying_key())
    );
    assert_eq!(
        runtime
            .run_by_bundle(child.path(), &v1_cid, Vec::new(), None)
            .await
            .unwrap()
            .0
            .manifest
            .name,
        "v1-live"
    );
    let (v2_handle, v2_accepted) = runtime
        .start_resident_by_bundle(child.path(), &v2_cid, person())
        .await
        .unwrap();
    assert_eq!(v2_accepted.signer_did, did(&publisher.verifying_key()));
    wait_capsule_running(&runtime, v2_handle.id.as_str()).await;
    let stopped = runtime
        .stop_capsule_by_id(v2_handle.id.as_str())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stopped.status, crate::runtime::CAPSULE_STOPPED);
    assert_eq!(
        runtime
            .run_local(&signed_folder, Vec::new())
            .await
            .unwrap()
            .manifest
            .name,
        "folder-live"
    );

    #[cfg(unix)]
    {
        use crate::api::gateway::HOME_LAUNCH_TRUSTED_AUTH_DATA_DIR_ENV as parent_env;
        let revoked = [&folder_cid, &v2_cid].map(|cid| withdrawal(&publisher, cid));
        record_revocations(child.path(), &revoked).unwrap();
        let written = parent
            .path()
            .join("ElastOS/System/Auth/bundle-revocations.json");
        assert!(
            written.is_file(),
            "a write through the child data directory lands where admission reads"
        );
        assert!(
            !child.path().join("ElastOS").exists(),
            "the child data directory keeps no revocation store of its own"
        );
        let resident = runtime
            .start_resident_by_bundle(child.path(), &v2_cid, person())
            .await
            .unwrap_err();
        assert_eq!(resident.code(), "bundle_revoked", "{resident}");
        let error = runtime
            .run_local(&signed_folder, Vec::new())
            .await
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("bundle_revoked") && error.contains(&folder_cid),
            "{error}"
        );
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "bundle_start_tests::signed_revocation_blocks_resident",
            ])
            .env(parent_env, parent.path())
            .env("TEST_REVOKED_CID", &v2_cid)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"));
    }

    // Live revoke in parent/config.toml: publisher refused again, base key still works.
    write_approved_publishers_config(parent.path(), &[]);
    assert_eq!(
        runtime
            .check_bundle_signature(&v1_sig, &v1_lab_cid)
            .await
            .unwrap_err(),
        BundleRefusal::SignatureNotAccepted
    );
    assert_eq!(
        runtime
            .run_by_bundle(child.path(), &v1_cid, Vec::new(), None)
            .await
            .unwrap_err(),
        BundleRefusal::SignatureNotAccepted
    );
    assert_eq!(
        runtime
            .start_resident_by_bundle(child.path(), &v2_cid, person())
            .await
            .unwrap_err(),
        BundleRefusal::SignatureNotAccepted
    );
    assert!(runtime.run_local(&signed_folder, Vec::new()).await.is_err());
    assert_eq!(
        runtime
            .run_by_bundle(child.path(), &anchor_cid, Vec::new(), None)
            .await
            .unwrap()
            .0
            .manifest
            .name,
        "anchor-kept"
    );

    // Re-approve, then fail closed on oversize (> MAX_CONFIG_BYTES) and invalid config.toml.
    write_approved_publishers_config(parent.path(), &[&publisher]);
    assert!(runtime
        .check_bundle_signature(&v1_sig, &v1_lab_cid)
        .await
        .is_ok());

    let mut oversize = fs::read_to_string(parent.path().join("config.toml")).unwrap();
    oversize.push('#');
    oversize.push_str(&"a".repeat(crate::config_file::MAX_CONFIG_BYTES as usize));
    fs::write(parent.path().join("config.toml"), oversize).unwrap();
    assert_eq!(
        runtime
            .check_bundle_signature(&v1_sig, &v1_lab_cid)
            .await
            .unwrap_err(),
        BundleRefusal::SignatureNotAccepted
    );
    assert_eq!(
        runtime
            .start_resident_by_bundle(child.path(), &v2_cid, person())
            .await
            .unwrap_err(),
        BundleRefusal::SignatureNotAccepted
    );
    assert_eq!(
        runtime
            .run_by_bundle(child.path(), &anchor_cid, Vec::new(), None)
            .await
            .unwrap()
            .0
            .manifest
            .name,
        "anchor-kept"
    );

    fs::write(parent.path().join("config.toml"), "trusted_publishers = [").unwrap();
    assert_eq!(
        runtime
            .check_bundle_signature(&v1_sig, &v1_lab_cid)
            .await
            .unwrap_err(),
        BundleRefusal::SignatureNotAccepted
    );
    assert_eq!(
        runtime
            .start_resident_by_bundle(child.path(), &v2_cid, person())
            .await
            .unwrap_err(),
        BundleRefusal::SignatureNotAccepted
    );
}

/// KT3-e PR1: `start_resident_by_bundle` holds one trust reading across its
/// entire closure walk, including when `trust_now()` reloads under the write
/// lock and downgrades via `write.downgrade()`, and releases the lock before
/// loading and on mid-walk refusal.
#[tokio::test]
async fn resident_bundle_start_holds_one_trust_reading_across_closure_walk() {
    let anchor = key(133);
    let publisher = key(134);
    let home = Home::trusting(&[&anchor, &publisher]).await;
    empty_installed_inventory(&home.data());

    let v2_bytes = wat::parse_str(include_str!(
        "../../../tests/fixtures/components/v2-resident.wat"
    ))
    .unwrap();
    let helper = home
        .staged(
            "helper",
            &manifest("helper"),
            &quiet_component(),
            &publisher,
        )
        .await;
    let mut root_json: serde_json::Value =
        serde_json::from_str(&v2_manifest("v2-root", serde_json::json!([]))).unwrap();
    root_json["requires"] = serde_json::json!([
        {"name": "helper", "kind": "capsule", "cid": helper}
    ]);
    let root = home
        .staged("v2-root", &root_json.to_string(), &v2_bytes, &publisher)
        .await;

    let mut missing_json: serde_json::Value =
        serde_json::from_str(&v2_manifest("v2-missing", serde_json::json!([]))).unwrap();
    missing_json["requires"] = serde_json::json!([
        {"name": "gone", "kind": "capsule", "cid": crate::bundle_admission::tests::CID_A}
    ]);
    // Staging calls admit_staged_bundle, which refuses this missing pin.
    // Plant the signed slot so the start itself is what refuses it.
    let missing_root = home.plant_slot(
        "v2-missing",
        &missing_json.to_string(),
        &v2_bytes,
        &publisher,
    );

    // Drop `publisher` from base keys, then approve it live in `config.toml`
    // so the resident start exercises the `trust_now()` write-lock reload +
    // `write.downgrade()` path.
    home.trust(&[&anchor]).await;
    write_approved_publishers_config(home.dir.path(), &[&publisher]);

    assert!(home.runtime.trust_can_change_now());
    let mut walked = Vec::new();
    let mut during_walks = Vec::new();
    let (handle, accepted) = home
        .runtime
        .start_resident_by_bundle_observed(
            &home.data(),
            &root,
            Some(crate::resource_bridge::BridgePrincipal::for_test(PERSON)),
            BUNDLE_WALK_BUDGET,
            |cid| {
                walked.push(cid.to_string());
                during_walks.push(home.runtime.trust_can_change_now());
            },
        )
        .await
        .unwrap();
    assert_eq!(walked, [root.as_str(), helper.as_str()]);
    assert_eq!(during_walks, [false, false]);
    assert_eq!(accepted.signer_did, did(&publisher.verifying_key()));
    assert!(
        home.runtime.trust_can_change_now(),
        "trust lock is released after the closure walk while the resident runs"
    );
    wait_capsule_running(&home.runtime, handle.id.as_str()).await;
    let stopped = home
        .runtime
        .stop_capsule_by_id(handle.id.as_str())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stopped.status, crate::runtime::CAPSULE_STOPPED);

    // Mid-walk refusal also releases the trust lock.
    let mut refused_walks = Vec::new();
    let refusal = home
        .runtime
        .start_resident_by_bundle_observed(
            &home.data(),
            &missing_root,
            Some(crate::resource_bridge::BridgePrincipal::for_test(PERSON)),
            BUNDLE_WALK_BUDGET,
            |_| refused_walks.push(home.runtime.trust_can_change_now()),
        )
        .await
        .unwrap_err();
    assert_eq!(
        refusal,
        under(
            "gone",
            BundleRefusal::Missing(crate::bundle_admission::tests::CID_A.to_string())
        )
    );
    assert_eq!(refused_walks, [false]);
    assert!(home.runtime.trust_can_change_now());
}

/// KT3-e PR1: `start_resident_by_bundle` admits only a Bus v2 program for a
/// verified human principal, refusing v1, content, page, provider, and
/// missing/empty/agent principals, while bounded `run_by_bundle` still refuses v2.
#[tokio::test]
async fn start_resident_by_bundle_refuses_v1_content_page_provider_and_bad_principals() {
    let publisher = key(135);
    let home = Home::trusting(&[&publisher]).await;
    empty_installed_inventory(&home.data());
    let v2_bytes = wat::parse_str(include_str!(
        "../../../tests/fixtures/components/v2-resident.wat"
    ))
    .unwrap();
    let v2_cid = home
        .staged(
            "v2-ok",
            &v2_manifest("v2-ok", serde_json::json!([])),
            &v2_bytes,
            &publisher,
        )
        .await;
    let v1_cid = home
        .staged(
            "v1-core",
            &manifest("v1-core"),
            &quiet_component(),
            &publisher,
        )
        .await;
    let page_cid = home
        .staged(
            "page",
            &page_manifest("page", &[("v1-core", &v1_cid)]).to_string(),
            b"page bytes",
            &publisher,
        )
        .await;
    let content_cid = home
        .staged(
            "content",
            &content_manifest("content", &[("page", &page_cid)]).to_string(),
            b"content bytes",
            &publisher,
        )
        .await;
    let provider_cid = home
        .staged(
            "example-provider",
            &provider_manifest().to_string(),
            b"native fixture",
            &publisher,
        )
        .await;

    // Positive control: v2 program starts with a verified human principal.
    let (handle, accepted) = home
        .runtime
        .start_resident_by_bundle(
            &home.data(),
            &v2_cid,
            Some(crate::resource_bridge::BridgePrincipal::for_test(PERSON)),
        )
        .await
        .unwrap();
    assert_eq!(handle.manifest.name, "v2-ok");
    assert_eq!(accepted.signer_did, did(&publisher.verifying_key()));
    wait_capsule_running(&home.runtime, handle.id.as_str()).await;
    let stopped = home
        .runtime
        .stop_capsule_by_id(handle.id.as_str())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stopped.status, crate::runtime::CAPSULE_STOPPED);

    // Missing, whitespace-only, and agent principals are refused before load.
    let none_err = home
        .runtime
        .start_resident_by_bundle(&home.data(), &v2_cid, None)
        .await
        .unwrap_err();
    assert_eq!(none_err.code(), "bundle_start_failed");
    assert!(
        none_err.to_string().contains("verified human principal"),
        "{none_err}"
    );
    let blank_err = home
        .runtime
        .start_resident_by_bundle(
            &home.data(),
            &v2_cid,
            Some(crate::resource_bridge::BridgePrincipal::for_test("   ")),
        )
        .await
        .unwrap_err();
    assert_eq!(blank_err.code(), "bundle_start_failed");
    assert!(
        blank_err.to_string().contains("verified human principal"),
        "{blank_err}"
    );
    let agent_err = home
        .runtime
        .start_resident_by_bundle(
            &home.data(),
            &v2_cid,
            Some(crate::resource_bridge::BridgePrincipal::for_test(
                "agent:v2:0123456789abcdef0123456789abcdef",
            )),
        )
        .await
        .unwrap_err();
    assert_eq!(agent_err.code(), "bundle_start_failed");
    assert!(
        agent_err
            .to_string()
            .contains(crate::agent_admission::UNADMITTED_AGENT_PRINCIPAL),
        "{agent_err}"
    );

    for principal_id in [
        "device:did:key:z6MkiTestDevice",
        "remote:0123456789abcdef0123456789abcdef",
        "person:local:",
        "person:local:a:b",
        "person:local:bad id",
        "person:local:trailing ",
        "person:local:trailing\n",
        "person:local:control\u{7f}",
        "capsule:foo",
    ] {
        let err = home
            .runtime
            .start_resident_by_bundle(
                &home.data(),
                &v2_cid,
                Some(crate::resource_bridge::BridgePrincipal::for_test(
                    principal_id,
                )),
            )
            .await
            .unwrap_err();
        assert_eq!(err.code(), "bundle_start_failed", "{principal_id:?}: {err}");
        assert!(
            err.to_string().contains("verified human principal"),
            "{principal_id:?}: {err}"
        );
    }

    // Staged v1 program is refused as not a Bus v2 component.
    let person = || Some(crate::resource_bridge::BridgePrincipal::for_test(PERSON));
    let v1_err = home
        .runtime
        .start_resident_by_bundle(&home.data(), &v1_cid, person())
        .await
        .unwrap_err();
    assert_eq!(v1_err.code(), "bundle_not_a_component");
    assert!(
        v1_err
            .to_string()
            .contains("needs the interfaces of the app in wit_interfaces"),
        "{v1_err}"
    );

    // Staged content, page, and provider bundles are refused by member kind.
    for (label, cid) in [
        ("content", &content_cid),
        ("page", &page_cid),
        ("provider", &provider_cid),
    ] {
        let err = home
            .runtime
            .start_resident_by_bundle(&home.data(), cid, person())
            .await
            .unwrap_err();
        assert_eq!(err.code(), "bundle_member_kind_refused", "{label}: {err}");
    }

    // Bounded start_by_bundle still refuses v2 with BOUNDED_V2_REFUSAL.
    let bounded_err = home.run(&v2_cid, Some(PERSON)).await.unwrap_err();
    assert_eq!(
        bounded_err.to_string(),
        format!(
            "bundle_start_failed: {}",
            crate::runtime::BOUNDED_V2_REFUSAL
        )
    );

    // Only the positive-control resident was ever registered.
    let listed = home.runtime.list_capsules().await;
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].session_id, handle.id.as_str());
    assert_eq!(listed[0].status, crate::runtime::CAPSULE_STOPPED);
    assert!(home.calls().is_empty());
}

/// The resident guest observes the admitted CID and its own instance IDs.
/// Reading an absent device identity leaves the Home without identity files.
#[tokio::test]
async fn start_resident_by_bundle_binds_guest_context() {
    let publisher = key(137);
    let home = Home::trusting(&[&publisher]).await;
    empty_installed_inventory(&home.data());
    let bytes = wat::parse_str(include_str!(
        "../../../tests/fixtures/components/v2-context.wat"
    ))
    .unwrap();
    let cid = home
        .staged(
            "v2-context",
            &v2_manifest("v2-context", serde_json::json!([])),
            &bytes,
            &publisher,
        )
        .await;
    check_guest_context(home, cid).await;
}

pub(crate) fn modular_manifest() -> serde_json::Value {
    let mut m: serde_json::Value = serde_json::from_str(&manifest("modular-context")).unwrap();
    m.as_object_mut().unwrap().remove("bus_contract");
    m.as_object_mut().unwrap().remove("wit_world_sha256");
    // These programs are written in the earlier form, see `elastos_common::Form`.
    let id = "elastos:core@0.1";
    m["wit_interfaces"][id] = elastos_common::earlier_wit_interface_sha256(id)
        .unwrap()
        .into();
    m
}

#[tokio::test]
async fn modular_bundle_requires_a_resident_start() {
    let publisher = key(137);
    let home = Home::trusting(&[&publisher]).await;
    empty_installed_inventory(&home.data());
    let guest = include_str!("../../../tests/fixtures/components/v2-context.wat")
        .replace("elastos:bus/", "elastos:core/")
        .replace("@2.0.0", "@0.1.0");
    let bytes = wat::parse_str(guest).unwrap();
    let json = modular_manifest().to_string();
    let cid = home.staged("modular", &json, &bytes, &publisher).await;
    let err = home.run(&cid, Some(PERSON)).await.unwrap_err();
    let refusal = crate::runtime::BOUNDED_V2_REFUSAL;
    assert_eq!(err.to_string(), format!("bundle_start_failed: {refusal}"));
    check_guest_context(home, cid).await;
}

async fn check_guest_context(home: Home, cid: String) {
    use elastos_compute::ComputeProvider;
    let component = home.runtime.component_guests().unwrap();
    #[cfg(unix)]
    let devices = ["-", "existing"];
    // Off Unix, the Runtime always binds an absent device DID.
    #[cfg(not(unix))]
    let devices = ["-"];
    for device in devices {
        #[cfg(unix)]
        let device = if device == "existing" {
            elastos_identity::store::load_or_create_did(&home.data())
                .unwrap()
                .1
        } else {
            device.to_string()
        };
        let (handle, _) = home
            .runtime
            .start_resident_by_bundle(
                &home.data(),
                &cid,
                Some(crate::resource_bridge::BridgePrincipal::for_test(PERSON)),
            )
            .await
            .unwrap();
        wait_capsule_running(&home.runtime, handle.id.as_str()).await;
        component
            .deliver_grant_revoked(&handle.id, "context-probe")
            .await
            .unwrap();
        let ended = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                if let Some(entry) = home.runtime.get_capsule(handle.id.as_str()).await {
                    if entry.ended_at.is_some() {
                        break entry;
                    }
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("context guest ends after the probe");
        let report = format!("{cid}|{0}|{0}|{device}", handle.id.as_str());
        assert!(
            ended.cause.as_deref().unwrap().contains(&report),
            "{ended:?}"
        );
        component.stop(&handle).await.unwrap();
        assert_eq!(home.data().join("identity").exists(), device != "-");
    }
}

/// KT3-e PR1: a Bus v2 resident with `asks: []` is loaded unsealed so
/// `ui::present` stores a readable frame for its bound principal, while any
/// resource capability hostcall is denied by the empty `asks` ceiling (with an
/// asking positive control on the same guest bytes filing a pending request).
#[tokio::test]
async fn asks_empty_v2_resident_presents_frame_while_resource_hostcall_is_denied() {
    let publisher = key(136);
    let bridge = RealBridge::trusting(&[&publisher]).await;
    empty_installed_inventory(&bridge.data());
    let person = || Some(crate::resource_bridge::BridgePrincipal::for_test(PERSON));

    // Part 1: `asks: []` v2 resident presents a text frame via `ui::present`.
    let presenter_cid = bridge
        .staged_bytes(
            "v2-present-empty-asks",
            &v2_manifest("v2-present-empty-asks", serde_json::json!([])),
            &v2_present_text_component(),
            &publisher,
        )
        .await;
    let (presenter, _) = bridge
        .runtime
        .start_resident_by_bundle(&bridge.data(), &presenter_cid, person())
        .await
        .unwrap();
    let presenter_id = presenter.id.as_str();
    let guests = bridge
        .runtime
        .component_guests()
        .expect("component provider");
    let frame = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let Some(frame) = guests.read_v2_frame(Some(PERSON), presenter_id).await {
                return frame;
            }
            if let Some(entry) = bridge.runtime.get_capsule(presenter_id).await {
                if entry.ended_at.is_some() {
                    panic!(
                        "presenter ended without storing a frame: {} ({:?})",
                        entry.status, entry.cause
                    );
                }
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("asks: [] v2 resident must present a frame");
    assert_eq!(
        frame.nodes,
        vec![elastos_compute::providers::bus2_ui::Block::text(
            "v2-resident!"
        )]
    );
    assert!(guests.read_v2_frame(None, presenter_id).await.is_none());
    assert!(guests
        .read_v2_frame(Some("person:local:other"), presenter_id)
        .await
        .is_none());
    assert_eq!(bridge.runtime.ceiling_of(presenter_id), Some(Vec::new()));
    let stopped = bridge
        .runtime
        .stop_capsule_by_id(presenter_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stopped.status, crate::runtime::CAPSULE_STOPPED);
    assert!(guests
        .read_v2_frame(Some(PERSON), presenter_id)
        .await
        .is_none());

    // Part 2: `asks: []` v2 resident calling `capabilities::request` is denied
    // by the empty ceiling before any pending request or provider call, while
    // the same guest bytes with `asks` file a pending capability request.
    let conformance_bytes = fs::read(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures/components/bus-v2/bus-v2-conformance.component.wasm"),
    )
    .unwrap();
    let silent_cid = bridge
        .staged_bytes(
            "v2-conformance-silent",
            &v2_manifest("v2-conformance-silent", serde_json::json!([])),
            &conformance_bytes,
            &publisher,
        )
        .await;
    let (silent, _) = bridge
        .runtime
        .start_resident_by_bundle(&bridge.data(), &silent_cid, person())
        .await
        .unwrap();
    wait_capsule_running(&bridge.runtime, silent.id.as_str()).await;
    tokio::time::sleep(Duration::from_millis(250)).await;
    assert_eq!(
        bridge.runtime.ceiling_of(silent.id.as_str()),
        Some(Vec::new())
    );
    assert!(
        bridge.pending.list_requests().await.is_empty(),
        "asks: [] resident must not file a pending capability request"
    );
    assert!(
        bridge.provider.requests.lock().await.is_empty(),
        "asks: [] resident must not reach any provider"
    );
    let stopped = bridge
        .runtime
        .stop_capsule_by_id(silent.id.as_str())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stopped.status, crate::runtime::CAPSULE_STOPPED);
    assert_eq!(bridge.runtime.ceiling_of(silent.id.as_str()), None);

    // Positive control: the same fixture with its declared ask files a pending request.
    let ask_resource = "elastos://conformance/bus-v2-fixture";
    let asking_cid = bridge
        .staged_bytes(
            "v2-conformance-asking",
            &v2_manifest(
                "v2-conformance-asking",
                serde_json::json!([{"resource": ask_resource, "actions": ["read"]}]),
            ),
            &conformance_bytes,
            &publisher,
        )
        .await;
    let (asking, _) = bridge
        .runtime
        .start_resident_by_bundle(&bridge.data(), &asking_cid, person())
        .await
        .unwrap();
    let pending = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let Some(req) = bridge
                .pending
                .list_pending()
                .await
                .into_iter()
                .find(|req| req.session_id.0 == asking.id.0)
            {
                return req;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("asking v2 resident must file its pending capability request");
    assert_eq!(
        pending.resource.as_str(),
        "localhost://conformance/bus-v2-fixture"
    );
    assert_eq!(pending.action, Action::Read);
    assert_eq!(
        bridge.runtime.ceiling_of(asking.id.as_str()),
        Some(vec![format!("{ask_resource} [read]")])
    );
    bridge
        .pending
        .deny_request_by(
            pending.id.as_str(),
            "test denied",
            elastos_runtime::capability::pending::Settler::Shell,
        )
        .await
        .unwrap();
    let stopped = bridge
        .runtime
        .stop_capsule_by_id(asking.id.as_str())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stopped.status, crate::runtime::CAPSULE_STOPPED);
    assert_eq!(bridge.runtime.ceiling_of(asking.id.as_str()), None);
}

/// A bounded app has no row. It cannot be installed, and a signed one that runs
/// from the store all the same ends when its publisher is revoked.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_revoke_ends_a_bounded_app_that_runs() {
    let (anchor, publisher) = (key(139), key(140));
    let home = Home::trusting(&[&anchor, &publisher]).await;
    empty_installed_inventory(&home.data());
    let busy = include_str!("../../../tests/fixtures/components/v1-long-running.wat");
    let busy = wat::parse_str(busy).unwrap();
    let cid = home
        .staged("busy", &manifest("busy"), &busy, &publisher)
        .await;
    home.trust(&[&anchor]).await;
    let data = home.data();
    write_approved_publishers_config(home.dir.path(), &[&publisher]);
    assert!(matches!(
        home.runtime.admit_app_install(&data, &cid).await,
        Err(BundleRefusal::NotAComponent(_))
    ));
    let start = async {
        let ran = home.runtime.run_by_bundle(&data, &cid, Vec::new(), None);
        (ran.await, std::time::Instant::now())
    };
    let revoke = async {
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
        write_approved_publishers_config(home.dir.path(), &[]);
        let at = std::time::Instant::now();
        home.runtime.stop_revoked_bundles(&data).await.unwrap();
        at
    };
    let both = async { tokio::join!(start, revoke) };
    let within = std::time::Duration::from_secs(60);
    let ((ran, ended), at) = tokio::time::timeout(within, both).await.unwrap();
    assert!(ended > at, "it ended before the revoke");
    assert_eq!(ran.unwrap_err(), BundleRefusal::SignatureNotAccepted);
    assert!(ended.duration_since(at) < std::time::Duration::from_secs(5));
}

/// KT3-e PR1 revoke boundary: a start that already took its trust reading asks
/// again before its app runs, so a publisher revoked in between has no app
/// running afterwards. A start beginning after the atomic replace is refused.
#[cfg(unix)]
#[tokio::test]
async fn a_publisher_revoked_during_a_start_has_no_app_running_after_it() {
    let anchor = key(137);
    let publisher = key(138);
    let home = Home::trusting(&[&anchor, &publisher]).await;
    empty_installed_inventory(&home.data());

    let v2_bytes = wat::parse_str(include_str!(
        "../../../tests/fixtures/components/v2-resident.wat"
    ))
    .unwrap();
    let helper = home
        .staged(
            "revoke-helper",
            &manifest("revoke-helper"),
            &quiet_component(),
            &publisher,
        )
        .await;
    let mut root_json: serde_json::Value =
        serde_json::from_str(&v2_manifest("v2-revoke-root", serde_json::json!([]))).unwrap();
    root_json["requires"] = serde_json::json!([
        {"name": "revoke-helper", "kind": "capsule", "cid": helper}
    ]);
    let root = home
        .staged(
            "v2-revoke-root",
            &root_json.to_string(),
            &v2_bytes,
            &publisher,
        )
        .await;

    // Trust `publisher` only through `[[trusted_publishers]]` in `config.toml`.
    home.trust(&[&anchor]).await;
    let trust_dir = home.dir.path();
    let data_dir = home.data();
    write_approved_publishers_config(trust_dir, &[&publisher]);
    let publisher_did = did(&publisher.verifying_key());
    let person = || Some(crate::resource_bridge::BridgePrincipal::for_test(PERSON));

    // Revoke `publisher` atomically via `config_file::update` after the first
    // bundle is walked, while this in-flight admission still holds its
    // pre-revoke trust reading.
    let mut revoked = false;
    let in_flight = home
        .runtime
        .start_resident_by_bundle_observed(&data_dir, &root, person(), BUNDLE_WALK_BUDGET, |cid| {
            if !revoked && cid.to_string() == root {
                crate::config_file::update(trust_dir, |config| {
                    if let Some(rows) = config
                        .get_mut("trusted_publishers")
                        .and_then(toml::Value::as_array_mut)
                    {
                        rows.retain(|row| {
                            row.get("did").and_then(toml::Value::as_str)
                                != Some(publisher_did.as_str())
                        });
                    }
                    Ok(())
                })
                .unwrap();
                revoked = true;
            }
        })
        .await;
    assert!(revoked, "revoke ran during the in-flight closure walk");
    assert_eq!(in_flight.unwrap_err(), BundleRefusal::SignatureNotAccepted);
    let rows = home.runtime.list_capsules().await;
    assert!(
        rows.iter().all(|row| row.ended_at.is_some()),
        "one still runs"
    );

    assert_eq!(
        home.runtime
            .start_resident_by_bundle(&data_dir, &root, person())
            .await
            .unwrap_err(),
        BundleRefusal::SignatureNotAccepted
    );
    assert_eq!(
        home.runtime
            .run_by_bundle(&data_dir, &helper, Vec::new(), None)
            .await
            .unwrap_err(),
        BundleRefusal::SignatureNotAccepted
    );
}

#[cfg(unix)]
pub(crate) async fn revoke_during_resident_start(
    runtime: &Runtime,
    data: &Path,
    cid: &str,
    principal: Option<crate::resource_bridge::BridgePrincipal>,
    signed: crate::signature_envelope::EnvelopeV1,
) -> std::result::Result<
    (
        elastos_compute::CapsuleHandle,
        crate::bundle_admission::AcceptedSignature,
    ),
    BundleRefusal,
> {
    runtime
        .start_resident_by_bundle_observed(data, cid, principal, BUNDLE_WALK_BUDGET, |_| {
            record_revocations(data, std::slice::from_ref(&signed))
                .expect("revocation is recorded");
        })
        .await
}

#[cfg(unix)]
pub(crate) fn withdrawal(
    publisher: &SigningKey,
    cid: &str,
) -> crate::signature_envelope::EnvelopeV1 {
    use crate::signature_envelope::sign_envelope;
    let payload = serde_json::json!({
        "schema": "elastos.capsule.revocation/v1", "publisher_did": did(&publisher.verifying_key()),
        "revoked_cid": cid, "sequence": 1, "revoked_at": 123, "reason": "Withdrawn"
    });
    let domain = "elastos.capsule.revocation.v1";
    let bytes = sign_envelope(publisher, payload.to_string().as_bytes(), domain).unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

#[cfg(unix)]
#[tokio::test]
async fn staging_refuses_a_revoked_root_before_writing_its_slot() -> anyhow::Result<()> {
    let publisher = key(138);
    let home = Home::trusting(&[&publisher]).await;
    let folder = home.bundle("root", &component_manifest_json("root"), &quiet_component());
    let cid = bundle_cid(&folder)?;
    let sig = home.dir.path().join("root.sig.json");
    fs::write(&sig, signed(&cid, &publisher))?;
    record_revocations(home.dir.path(), &[withdrawal(&publisher, &cid)])?;
    let error = stage_bundle(&home.runtime, &home.data(), &folder, &sig)
        .await
        .unwrap_err();
    let pin = cid.parse()?;
    assert_eq!(
        error,
        BundleRefusal::Revoked {
            cid,
            reason: "Withdrawn".into()
        }
    );
    assert!(!bundle_slot(&home.data(), &pin).try_exists()?);
    assert!(!bundle_signature_path(&home.data(), &pin).try_exists()?);
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn signed_revocation_blocks_resident() -> anyhow::Result<()> {
    use BundleRefusal::{Revoked, Store};
    let revoked = |cid| Revoked {
        cid,
        reason: "Withdrawn".into(),
    };
    let person = || Some(crate::resource_bridge::BridgePrincipal::for_test(PERSON));
    if let Ok(cid) = std::env::var("TEST_REVOKED_CID") {
        let home = Home::trusting(&[]).await;
        let start = home
            .runtime
            .start_resident_by_bundle(&home.data(), &cid, person())
            .await;
        assert_eq!(start.unwrap_err(), revoked(cid));
        return Ok(());
    }
    let (publisher, other) = (key(138), key(139));
    let home = Home::trusting(&[&publisher, &other]).await;
    let (dir, data) = (home.dir.path(), home.data());
    let wat = include_str!("../../../tests/fixtures/components/v2-resident.wat");
    let bytes = wat::parse_str(wat)?;
    let manifest = v2_manifest("resident", serde_json::json!([]));
    let cid = home.staged("resident", &manifest, &bytes, &publisher).await;
    let root = manifest_pinning("root", &[("resident", &cid)]);
    let folder = home.bundle("root", &root, &quiet_component());
    let root = home.stage(&folder, &other).await;
    let pin = cid.parse()?;
    let sig = bundle_signature_path(&data, &pin);
    record_revocations(dir, &[withdrawal(&other, &cid)])?;
    home.runtime.check_bundle_signature(&sig, &pin).await?;
    // The merged resident start reads this file and refuses when it is absent.
    // An empty inventory is present, and this resident's name is not in it.
    fs::create_dir_all(&data)?;
    fs::write(
        data.join("components.json"),
        r#"{"external":{},"capsules":{},"profiles":{}}"#,
    )?;
    let (handle, accepted) = home
        .runtime
        .start_resident_by_bundle(&data, &cid, person())
        .await?;
    assert_eq!(accepted.signer_did, did(&publisher.verifying_key()));
    wait_capsule_running(&home.runtime, handle.id.as_str()).await;
    let stopped = home
        .runtime
        .stop_capsule_by_id(handle.id.as_str())
        .await?
        .expect("the resident started under another publisher's revocation");
    assert_eq!(stopped.status, crate::runtime::CAPSULE_STOPPED);

    let path = dir.join("ElastOS/System/Auth/bundle-revocations.json");
    let store = serde_json::json!({
        "schema": "elastos.capsule.revocation-store/v1",
        "revocations": [withdrawal(&publisher, &cid), withdrawal(&other, &cid)]
    });
    fs::write(&path, store.to_string())?;
    let result = home
        .runtime
        .start_resident_by_bundle(&data, &cid, person())
        .await;
    assert!(result.is_err());
    let refused = result.unwrap_err();
    assert_eq!(refused, revoked(cid));
    assert_eq!(refused.code(), "bundle_revoked");
    let direct = home.runtime.check_bundle_signature(&sig, &pin).await;
    assert_eq!(direct.unwrap_err(), refused);
    let dependency = under("resident", refused);
    assert_eq!(home.run(&root, None).await.unwrap_err(), dependency);
    let staged = admit_staged(&home, &folder, &other).await;
    assert_eq!(staged.unwrap_err(), dependency);
    fs::write(path, "{")?;
    assert!(matches!(home.run(&root, None).await, Err(Store(_))));
    Ok(())
}

/// The revocation file is written by hand, with no revocation-store type.
/// On the merge base this start is accepted, so the assertion fails.
#[cfg(unix)]
#[tokio::test]
async fn hand_written_revocation_store_refuses_the_resident_start() {
    let publisher = key(138);
    let home = Home::trusting(&[&publisher]).await;
    let bytes = wat::parse_str(include_str!(
        "../../../tests/fixtures/components/v2-resident.wat"
    ))
    .unwrap();
    let cid = home
        .staged(
            "revoked-resident",
            &v2_manifest("revoked-resident", serde_json::json!([])),
            &bytes,
            &publisher,
        )
        .await;
    let payload = serde_json::json!({
        "schema": "elastos.capsule.revocation/v1",
        "publisher_did": did(&publisher.verifying_key()),
        "revoked_cid": cid,
        "sequence": 1,
        "revoked_at": 123,
        "reason": "Withdrawn"
    });
    let signed_notice = crate::signature_envelope::sign_envelope(
        &publisher,
        payload.to_string().as_bytes(),
        "elastos.capsule.revocation.v1",
    )
    .unwrap();
    let envelope: serde_json::Value = serde_json::from_slice(&signed_notice).unwrap();
    let store = serde_json::json!({
        "schema": "elastos.capsule.revocation-store/v1",
        "revocations": [envelope]
    });
    let directory = home.dir.path().join("ElastOS/System/Auth");
    fs::create_dir_all(&directory).unwrap();
    fs::write(
        directory.join("bundle-revocations.json"),
        serde_json::to_vec(&store).unwrap(),
    )
    .unwrap();
    let data = home.data();
    fs::create_dir_all(&data).unwrap();
    fs::write(
        data.join("components.json"),
        r#"{"external":{},"capsules":{},"profiles":{}}"#,
    )
    .unwrap();
    let started = home
        .runtime
        .start_resident_by_bundle(
            &data,
            &cid,
            Some(crate::resource_bridge::BridgePrincipal::for_test(PERSON)),
        )
        .await;
    if let Ok((handle, _)) = &started {
        let _ = home.runtime.stop_capsule_by_id(handle.id.as_str()).await;
    }
    let message = started.as_ref().err().map(ToString::to_string);
    assert!(
        message
            .as_deref()
            .is_some_and(|text| { text.contains("bundle_revoked") && text.contains(cid.as_str()) }),
        "revoked resident start must be refused, got {message:?}"
    );
}

/// A Runtime that was never given a Home checks the signature on the default
/// verifier and does not refuse for a missing revocation store.
#[tokio::test]
async fn an_unconfigured_runtime_checks_the_default_verifier_and_no_revocation_set() {
    use crate::bundle_admission::tests::CID_A;
    let (runtime, dir) = crate::runtime::tests::test_runtime().await;
    let file = dir.path().join("plain.sig.json");
    fs::write(&file, signed(CID_A, &key(7))).unwrap();
    let pin = CID_A.parse().unwrap();
    let store = dir.path().join("ElastOS/System/Auth");
    fs::create_dir_all(&store).unwrap();
    fs::write(store.join("bundle-revocations.json"), b"{").unwrap();
    let direct = crate::bundle_admission::check_bundle_signature(
        &file,
        &pin,
        &elastos_runtime::signature::SignatureVerifier::new(),
    );
    let via = runtime.check_bundle_signature(&file, &pin).await;
    assert_eq!(via, direct);
    assert_eq!(via.unwrap_err(), BundleRefusal::TrustSetEmpty);
}

#[cfg(unix)]
async fn stage_resident(home: &RealBridge, publisher: &SigningKey) -> String {
    empty_installed_inventory(&home.data());
    let bytes = wat::parse_str(include_str!(
        "../../../tests/fixtures/components/v2-resident.wat"
    ))
    .unwrap();
    let manifest = v2_manifest("resident", serde_json::json!([]));
    home.staged_bytes("resident", &manifest, &bytes, publisher)
        .await
}

#[cfg(unix)]
#[tokio::test]
async fn shell_enforces_resident_revocation() -> anyhow::Result<()> {
    let publisher = key(138);
    let home = ServerHome::trusting(&publisher).await;
    let runtime = &home.bridge.runtime;
    let cid = stage_resident(&home.bridge, &publisher).await;
    let person = crate::resource_bridge::BridgePrincipal::for_test(PERSON);
    let (handle, _) = runtime
        .start_resident_by_bundle(&home.bridge.data(), &cid, Some(person))
        .await?;
    let id = handle.id.as_str();
    wait_capsule_running(runtime, id).await;
    record_revocations(home.bridge.dir.path(), &[withdrawal(&publisher, &cid)])?;
    let (status, body) = home
        .call("POST", "/api/capsules/enforce-revocations", None)
        .await;
    let row = runtime
        .list_capsules()
        .await
        .into_iter()
        .find(|row| row.id == id)
        .unwrap();
    assert_eq!(status, StatusCode::OK, "{body} resident is {}", row.status);
    assert_eq!(row.bundle_cid.as_deref(), Some(cid.as_str()));
    let listed = home.json("GET", "/api/capsules").await;
    assert_eq!(listed["capsules"][0]["bundle_cid"], cid);
    assert_eq!(row.status, crate::runtime::CAPSULE_STOPPED);
    assert_eq!(row.cause.as_deref(), Some("revoked"));
    Ok(())
}

// Pause after compilation, when the bridge already holds the launch ceiling.
#[cfg(unix)]
async fn withdraw_before_entry<T>(
    home: &Home,
    publisher: &SigningKey,
    cid: &str,
    start: impl std::future::Future<Output = T>,
) -> T {
    let runtime = &home.runtime;
    let pause = runtime.arm_live_run_await("principal");
    let withdraw = async {
        pause.entered.notified().await;
        let ceilings = runtime.manifest_ceilings_for_test();
        let id = ceilings.read().unwrap().keys().next().unwrap().clone();
        record_revocations(home.dir.path(), &[withdrawal(publisher, cid)]).unwrap();
        pause.release.notify_one();
        id
    };
    let (result, id) = tokio::time::timeout(Duration::from_secs(20), async {
        tokio::join!(start, withdraw)
    })
    .await
    .expect("bounded launch reached principal binding");
    assert!(runtime.context_left_for_test(&id).await.is_empty());
    assert!(!crate::runtime::tests::component_entry_is_loaded(runtime, &id).await);
    result
}

#[cfg(unix)]
#[tokio::test]
async fn bounded_cid_refuses_a_pin_withdrawn_after_load() {
    let publisher = key(138);
    let home = Home::trusting(&[&publisher]).await;
    let bytes = quiet_component();
    let pin = home
        .staged("helper", &manifest("helper"), &bytes, &publisher)
        .await;
    let root = manifest_pinning("root", &[("helper", &pin)]);
    let cid = home.staged("root", &root, &bytes, &publisher).await;
    let start = home.run(&cid, Some(PERSON));
    let result = withdraw_before_entry(&home, &publisher, &pin, start).await;
    assert_eq!(
        result.unwrap_err(),
        BundleRefusal::Revoked {
            cid: pin,
            reason: "Withdrawn".into()
        }
    );
}

#[cfg(unix)]
#[tokio::test]
async fn bounded_serve_wasm_refuses_a_pin_withdrawn_after_load() -> anyhow::Result<()> {
    let (publisher, helper) = (key(138), key(139));
    let home = Home::trusting(&[&publisher, &helper]).await;
    let bytes = quiet_component();
    let store = home.dir.path();
    let dependency = home.bundle("helper", &manifest("helper"), &bytes);
    let pin = bundle_cid(&dependency)?;
    plant_slot(store, &dependency, &pin, &helper);
    let root = home.bundle(
        "root",
        &manifest_pinning("root", &[("helper", &pin)]),
        &bytes,
    );
    let cid = bundle_cid(&root)?;
    plant_slot(store, &root, &cid, &publisher);
    let admission = home.runtime.admit_folder_with_signer(&root, None).await?;

    // A different publisher's notice for the same CID leaves the pin valid.
    record_revocations(store, &[withdrawal(&publisher, &pin)])?;
    let handle = home
        .runtime
        .run_admitted_wasm_folder(&root, &admission)
        .await?;
    assert_eq!(handle.manifest.name, "root");

    let start = home.runtime.run_admitted_wasm_folder(&root, &admission);
    let result = withdraw_before_entry(&home, &helper, &pin, start).await;
    let refused = BundleRefusal::Revoked {
        cid: pin,
        reason: "Withdrawn".into(),
    };
    assert!(
        matches!(result, Err(elastos_common::ElastosError::InvalidManifest(ref text)) if text == &refused.to_string()),
        "{result:?}"
    );
    assert!(home.runtime.list_capsules().await.is_empty());
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn bounded_folder_refuses_a_root_withdrawn_after_load() -> anyhow::Result<()> {
    let publisher = key(138);
    let home = Home::trusting(&[&publisher]).await;
    let bytes = quiet_component();
    let mut app = serde_json::from_str(&manifest("bounded"))?;
    elastos_runtime::signature::sign_capsule(
        &publisher,
        &mut app,
        &elastos_runtime::signature::hash_content(&bytes),
    )?;
    let folder = home.bundle("bounded", &serde_json::to_string(&app)?, &bytes);
    crate::setup::write_install_cid(home.dir.path(), &folder, &folder)?;
    let cid = bundle_cid(&folder)?;
    let start = home.runtime.run_local(&folder, vec![]);
    let result = withdraw_before_entry(&home, &publisher, &cid, start).await;
    let refused = BundleRefusal::Revoked {
        cid,
        reason: "Withdrawn".into(),
    };
    assert!(
        matches!(result, Err(elastos_common::ElastosError::InvalidManifest(ref text)) if text == &refused.to_string()),
        "{result:?}"
    );
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn a_concurrent_trap_does_not_fail_the_revocation_sweep() -> anyhow::Result<()> {
    let publisher = key(138);
    let home = RealBridge::trusting(&[&publisher]).await;
    empty_installed_inventory(&home.data());
    let runtime = &home.runtime;
    let bytes = crate::runtime::tests::v2_home_bytes("trap");
    let manifest = v2_manifest("traps", serde_json::json!([]));
    let cid = home
        .staged_bytes("traps", &manifest, &bytes, &publisher)
        .await;
    let outcome = runtime.arm_watch_pause_for_test("outcome-ready");
    let person = crate::resource_bridge::BridgePrincipal::for_test(PERSON);
    let (handle, _) = runtime
        .start_resident_by_bundle(&home.data(), &cid, Some(person))
        .await?;
    let id = handle.id.as_str();
    tokio::time::timeout(Duration::from_secs(20), outcome.entered.notified()).await?;
    let dir = home.dir.path();
    record_revocations(dir, &[withdrawal(&publisher, &cid)])?;
    // Release the trapped worker's outcome after the sweep selects the live row.
    let stop = runtime.arm_provider_stop_hold(id);
    let finish = async {
        stop.entered().await;
        outcome.release.notify_one();
        stop.release_one();
    };
    let (stopped, ()) = tokio::time::timeout(Duration::from_secs(20), async {
        tokio::join!(runtime.stop_revoked_bundles(dir), finish)
    })
    .await?;
    let row = runtime.get_capsule(id).await.unwrap();
    assert_eq!(row.status, crate::runtime::CAPSULE_FAILED, "{row:?}");
    assert!(row.authority_settled);
    assert!(row.ended_at.is_some());
    assert!(runtime.context_left_for_test(id).await.is_empty());
    assert_eq!(stopped?, [id]);
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn resident_revoked_during_walk_is_stopped() -> anyhow::Result<()> {
    let publisher = key(138);
    let home = RealBridge::trusting(&[&publisher]).await;
    let cid = stage_resident(&home, &publisher).await;
    let person = crate::resource_bridge::BridgePrincipal::for_test(PERSON);
    // Leave a permit so the old path can finish even if it spawns the watcher.
    let watcher = home.runtime.arm_watch_pause_for_test("sees-stop");
    watcher.release.notify_one();
    let start = home
        .runtime
        .start_resident_by_bundle_observed(
            &home.data(),
            &cid,
            Some(person),
            BUNDLE_WALK_BUDGET,
            |_| record_revocations(home.dir.path(), &[withdrawal(&publisher, &cid)]).unwrap(),
        )
        .await;
    assert_eq!(
        start.err(),
        Some(BundleRefusal::Revoked {
            cid,
            reason: "Withdrawn".into()
        })
    );
    let rows = home.runtime.list_capsules().await;
    assert_eq!(rows.len(), 1);
    assert!(rows[0].ended_at.is_some());
    assert_eq!(rows[0].status, crate::runtime::CAPSULE_STOPPED);
    assert_eq!(rows[0].cause.as_deref(), Some("revoked"));
    use futures_util::FutureExt;
    assert!(
        watcher.entered.notified().now_or_never().is_none(),
        "the guest watcher ran"
    );
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn only_the_pin_signer_can_stop_dependent_residents() -> anyhow::Result<()> {
    let (publisher, other) = (key(138), key(139));
    let home = ServerHome::trusting(&publisher).await;
    let bridge = &home.bridge;
    empty_installed_inventory(&bridge.data());
    let dir = bridge.dir.path();
    let keys = [&publisher, &other].map(|key| hex::encode(key.verifying_key().to_bytes()));
    bridge
        .runtime
        .configure_capsule_admission(dir, &keys, false)
        .await?;
    let pin = bridge
        .staged_bytes("helper", &manifest("helper"), &quiet_component(), &other)
        .await;
    let mut root: serde_json::Value =
        serde_json::from_str(&v2_manifest("app", serde_json::json!([])))?;
    root["requires"] = serde_json::json!([{"name":"helper", "kind":"capsule", "cid":pin}]);
    let bytes = wat::parse_str(include_str!(
        "../../../tests/fixtures/components/v2-resident.wat"
    ))?;
    let cid = bridge
        .staged_bytes("app", &root.to_string(), &bytes, &publisher)
        .await;
    let mut ids = Vec::new();
    for _ in 0..2 {
        let person = crate::resource_bridge::BridgePrincipal::for_test(PERSON);
        let (handle, _) = bridge
            .runtime
            .start_resident_by_bundle(&bridge.data(), &cid, Some(person))
            .await?;
        wait_capsule_running(&bridge.runtime, handle.id.as_str()).await;
        ids.push(handle.id.0);
    }
    let route = "/api/capsules/enforce-revocations";
    record_revocations(dir, &[withdrawal(&publisher, &pin)])?;
    assert_eq!(home.call("POST", route, None).await.0, StatusCode::OK);
    for id in &ids {
        assert_eq!(
            bridge.runtime.get_capsule(id).await.unwrap().status,
            "running"
        );
    }
    record_revocations(dir, &[withdrawal(&other, &pin)])?;
    assert_eq!(
        http(&home.app, "invalid", "POST", route, None, None)
            .await
            .0,
        StatusCode::UNAUTHORIZED
    );
    for id in &ids {
        assert_eq!(
            bridge.runtime.get_capsule(id).await.unwrap().status,
            "running"
        );
    }
    assert_eq!(home.call("POST", route, None).await.0, StatusCode::OK);
    for id in &ids {
        let row = bridge.runtime.get_capsule(id).await.unwrap();
        assert_eq!(row.status, "stopped");
        assert_eq!(row.cause.as_deref(), Some("revoked"));
    }
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn gateway_stops_a_resident_over_managed_home_http() -> anyhow::Result<()> {
    use crate::runtime_control::{
        home_runtime_coord_path, write_runtime_coords, RuntimeCoords, RUNTIME_KIND_MANAGED_HOME,
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let publisher = key(138);
    let home = RealBridge::trusting(&[&publisher]).await;
    let dir = home.dir.path();
    let cid = stage_resident(&home, &publisher).await;
    let person = crate::resource_bridge::BridgePrincipal::for_test(PERSON);
    let (handle, _) = home
        .runtime
        .start_resident_by_bundle(&home.data(), &cid, Some(person))
        .await?;
    let id = handle.id.as_str();
    wait_capsule_running(&home.runtime, id).await;

    let coords = RuntimeCoords {
        api_url: format!("http://{}", listener.local_addr()?),
        attach_secret: crate::auth::random_secret_hex(),
        pid: std::process::id(),
        runtime_kind: RUNTIME_KIND_MANAGED_HOME.into(),
        binary_sha256: String::new(),
        policy_sha256: String::new(),
        dependency_sha256: String::new(),
        generation: String::new(),
        process_start: String::new(),
        home_url: String::new(),
    };
    let app = crate::api::server::tests::test_server(
        home.runtime.clone(),
        Arc::new(SessionRegistry::new(home.capabilities.audit_log().clone())),
        home.capabilities.clone(),
        home.store.clone(),
        home.pending.clone(),
        Some(home.data()),
        Some(coords.attach_secret.clone()),
    );
    write_runtime_coords(&home_runtime_coord_path(dir), &coords)?;
    let server = tokio::spawn(async move { axum::serve(listener, app).await });
    let stopped =
        crate::api::gateway::record_home_revocations(dir, &[withdrawal(&publisher, &cid)]).await;
    server.abort();
    let _ = server.await;
    assert_eq!(stopped?, [id]);
    let row = home.runtime.get_capsule(id).await.unwrap();
    assert!(row.ended_at.is_some());
    assert_eq!(row.status, crate::runtime::CAPSULE_STOPPED);
    assert_eq!(row.cause.as_deref(), Some("revoked"));
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn gateway_persists_before_enforcement_and_retries_without_starting_a_child(
) -> anyhow::Result<()> {
    use crate::api::gateway::record_home_revocations;
    let publisher = key(138);
    let home = RealBridge::trusting(&[&publisher]).await;
    let dir = home.dir.path();
    let cid = stage_resident(&home, &publisher).await;
    let notices = [withdrawal(&publisher, &cid)];
    let coords = crate::runtime_control::home_runtime_coord_path(dir);
    fs::write(&coords, "{}")?;
    assert!(record_home_revocations(dir, &notices).await.is_err());
    let person = crate::resource_bridge::BridgePrincipal::for_test(PERSON);
    let start = home
        .runtime
        .start_resident_by_bundle(&home.data(), &cid, Some(person))
        .await;
    assert!(matches!(start, Err(BundleRefusal::Revoked { .. })));
    fs::remove_file(&coords)?;
    assert!(record_home_revocations(dir, &notices).await?.is_empty());
    assert!(!coords.try_exists()?);
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn recorded_folder_resident_stops_on_revocation() -> anyhow::Result<()> {
    let publisher = key(138);
    let home = Home::trusting(&[&publisher]).await;
    let bytes = wat::parse_str(include_str!(
        "../../../tests/fixtures/components/v2-resident.wat"
    ))?;
    let mut app = serde_json::from_str(&v2_manifest("resident", serde_json::json!([])))?;
    elastos_runtime::signature::sign_capsule(
        &publisher,
        &mut app,
        &elastos_runtime::signature::hash_content(&bytes),
    )?;
    let dir = home.dir.path();
    let folder = home.bundle("resident", &serde_json::to_string(&app)?, &bytes);
    crate::setup::write_install_cid(dir, &folder, &folder)?;
    let cid = bundle_cid(&folder)?;
    let person = crate::resource_bridge::BridgePrincipal::for_test(PERSON);
    let (handle, _) = home
        .runtime
        .start_local_with_signer(&folder, vec![], Some(person), None, None)
        .await?;
    wait_capsule_running(&home.runtime, handle.id.as_str()).await;
    record_revocations(dir, &[withdrawal(&publisher, &cid)])?;
    let stopped = home.runtime.stop_revoked_bundles(dir).await?;
    assert_eq!(stopped, vec![handle.id.0]);
    Ok(())
}

/// A saved grant whose revocation cannot be written leaves the resident
/// unsettled. A second sweep must not report success while that save is
/// still outstanding.
#[cfg(unix)]
#[tokio::test]
async fn a_retry_after_an_unsettled_stop_does_not_report_success() -> anyhow::Result<()> {
    let publisher = key(138);
    let home = RealBridge::trusting(&[&publisher]).await;
    let cid = stage_resident(&home, &publisher).await;
    let person = crate::resource_bridge::BridgePrincipal::for_test(PERSON);
    let (handle, _) = home
        .runtime
        .start_resident_by_bundle(&home.data(), &cid, Some(person))
        .await?;
    let id = handle.id.0.clone();
    wait_capsule_running(&home.runtime, &id).await;
    let resource = elastos_runtime::capability::ResourceId::new("elastos://content/resident");
    let request = home
        .pending
        .create_request(
            elastos_runtime::session::SessionId::from_string(id.as_str()),
            resource.clone(),
            Action::Read,
        )
        .await;
    let token = home.capabilities.grant(
        &id,
        resource,
        Action::Read,
        TokenConstraints::default(),
        None,
    );
    home.pending
        .grant_request(request.id.as_str(), token, GrantDuration::Session)
        .await
        .expect("the resident holds a grant");
    let blocked = home
        .dir
        .path()
        .join("runtime-data/capability_store/pending_revocations");
    fs::create_dir_all(blocked.parent().unwrap())?;
    fs::create_dir(&blocked)?;
    let dir = home.dir.path();
    record_revocations(dir, &[withdrawal(&publisher, &cid)])?;
    let first = home.runtime.stop_revoked_bundles(dir).await;
    assert!(
        first.is_err(),
        "a failed save must fail the sweep: {first:?}"
    );
    let row = home.runtime.get_capsule(&id).await.unwrap();
    assert!(row.ended_at.is_some(), "{row:?}");
    assert!(
        !row.authority_settled,
        "the grant revocation was not saved: {row:?}"
    );
    let second = home.runtime.stop_revoked_bundles(dir).await;
    assert!(
        second.is_err(),
        "a retry must not report success while the revocation is unsaved: {second:?}"
    );
    let row = home.runtime.get_capsule(&id).await.unwrap();
    assert!(
        !row.authority_settled,
        "the retry left the revocation unsaved and must not report success: {row:?}"
    );
    assert!(
        blocked.is_dir(),
        "the pending revocation list was saved over the blocked path"
    );
    Ok(())
}

/// An unsettled stop is still listed after retention. A sweep at that age
/// fails while the revocation is unsaved, and the activation stop is cleared
/// only once that save succeeds.
#[cfg(unix)]
#[tokio::test]
async fn an_unsettled_stop_aged_past_retention_does_not_report_success() -> anyhow::Result<()> {
    let publisher = key(138);
    let home = RealBridge::trusting(&[&publisher]).await;
    let cid = stage_resident(&home, &publisher).await;
    let person = crate::resource_bridge::BridgePrincipal::for_test(PERSON);
    let (handle, _) = home
        .runtime
        .start_resident_by_bundle(&home.data(), &cid, Some(person))
        .await?;
    let id = handle.id.0.clone();
    wait_capsule_running(&home.runtime, &id).await;
    let resource = elastos_runtime::capability::ResourceId::new("elastos://content/resident");
    let request = home
        .pending
        .create_request(
            elastos_runtime::session::SessionId::from_string(id.as_str()),
            resource.clone(),
            Action::Read,
        )
        .await;
    let token = home.capabilities.grant(
        &id,
        resource,
        Action::Read,
        TokenConstraints::default(),
        None,
    );
    home.pending
        .grant_request(request.id.as_str(), token.clone(), GrantDuration::Session)
        .await
        .expect("the resident holds a grant");
    let blocked = home
        .dir
        .path()
        .join("runtime-data/capability_store/pending_revocations");
    fs::create_dir_all(blocked.parent().unwrap())?;
    fs::create_dir(&blocked)?;
    let dir = home.dir.path();
    record_revocations(dir, &[withdrawal(&publisher, &cid)])?;
    let first = home.runtime.stop_revoked_bundles(dir).await;
    assert!(
        first.is_err(),
        "a failed save must fail the sweep: {first:?}"
    );
    let row = home.runtime.get_capsule(&id).await.unwrap();
    let ended_at = row.ended_at.expect("the unsettled end is recorded");
    assert!(
        !row.authority_settled,
        "the grant revocation was not saved: {row:?}"
    );
    assert!(
        home.runtime
            .context_left_for_test(&id)
            .await
            .contains(&"stop request"),
        "the stop stays while the revocation is unsaved"
    );
    let aged = home
        .runtime
        .list_capsules_at(ended_at + crate::runtime::ENDED_CAPSULE_RETENTION)
        .await;
    let retry = home.runtime.stop_revoked_bundles(dir).await;
    assert!(
        retry.is_err(),
        "a retry past retention must not report success while the revocation is unsaved: {retry:?}"
    );
    assert!(
        aged.iter()
            .any(|row| row.id == id && !row.authority_settled),
        "an unsettled row stays listed past retention: {aged:?}"
    );
    assert!(
        home.runtime
            .context_left_for_test(&id)
            .await
            .contains(&"stop request"),
        "the stop stays until the revocation is saved"
    );
    assert!(
        blocked.is_dir(),
        "the pending revocation list was saved over the blocked path"
    );
    fs::remove_dir(&blocked)?;
    let saved = home.runtime.stop_revoked_bundles(dir).await?;
    assert_eq!(saved, vec![id.clone()]);
    assert!(
        blocked.is_file(),
        "the pending revocation list was written once the path could be saved"
    );
    assert!(
        !home.capabilities.can_still_validate(&token).await,
        "the grant is revoked"
    );
    let settled = home
        .runtime
        .get_capsule(&id)
        .await
        .expect("the settled row stays until its retention");
    assert!(
        settled.authority_settled,
        "the row records the saved revocation: {settled:?}"
    );
    assert!(
        !home
            .runtime
            .context_left_for_test(&id)
            .await
            .contains(&"stop request"),
        "the stop is cleared only after the revocation is saved"
    );
    Ok(())
}

/// End a real resident with a grant while the pending list is unwritable.
#[cfg(unix)]
async fn stop_with_unsaved_grant(home: &RealBridge, cid: &str) -> anyhow::Result<(String, String)> {
    let person = crate::resource_bridge::BridgePrincipal::for_test(PERSON);
    let (handle, _) = home
        .runtime
        .start_resident_by_bundle(&home.data(), cid, Some(person))
        .await?;
    let id = handle.id.0;
    wait_capsule_running(&home.runtime, &id).await;
    let resource = elastos_runtime::capability::ResourceId::new("elastos://content/resident");
    let request = home
        .pending
        .create_request(
            elastos_runtime::session::SessionId::from_string(id.as_str()),
            resource.clone(),
            Action::Read,
        )
        .await;
    let token = home.capabilities.grant(
        &id,
        resource,
        Action::Read,
        TokenConstraints::default(),
        None,
    );
    home.pending
        .grant_request(request.id.as_str(), token.clone(), GrantDuration::Session)
        .await
        .expect("the resident holds a grant");
    let row = home.runtime.stop_capsule_by_id(&id).await?.unwrap();
    assert!(row.ended_at.is_some() && !row.authority_settled, "{row:?}");
    assert!(
        row.cause
            .as_deref()
            .unwrap()
            .contains("pending revocations not saved"),
        "{row:?}"
    );
    assert!(!home.capabilities.can_still_validate(&token).await);
    Ok((id, token.id().to_string()))
}

#[cfg(unix)]
#[tokio::test]
async fn unsettled_rows_and_orphan_stops_each_keep_the_newest_32() -> anyhow::Result<()> {
    let publisher = key(138);
    let home = RealBridge::trusting(&[&publisher]).await;
    let cid = stage_resident(&home, &publisher).await;
    fs::create_dir_all(
        home.dir
            .path()
            .join("runtime-data/capability_store/pending_revocations"),
    )?;

    // One past both limits. Stop each instance before starting the next so
    // the order is the actual end order, independent of the generated IDs.
    let mut ids = Vec::new();
    for count in 1..=65 {
        let (id, _) = stop_with_unsaved_grant(&home, &cid).await?;
        ids.push(id);
        if matches!(count, 32 | 33 | 64 | 65) {
            let rows = home.runtime.list_capsules().await;
            assert_eq!(rows.len(), 32);
            for (i, id) in ids.iter().enumerate() {
                let listed = rows
                    .iter()
                    .any(|row| row.id == *id && !row.authority_settled);
                assert_eq!(
                    listed,
                    i + 32 >= count,
                    "registry row {i} after {count} ends"
                );
                let left = home.runtime.context_left_for_test(id).await;
                assert_eq!(
                    left.contains(&"stop request"),
                    i + 64 >= count,
                    "stop {i} after {count} ends"
                );
            }
        }
    }
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn revocation_sweep_retries_an_evicted_stop_until_its_token_is_saved() -> anyhow::Result<()> {
    let publisher = key(138);
    let home = RealBridge::trusting(&[&publisher]).await;
    let cid = stage_resident(&home, &publisher).await;
    let dir = home.dir.path();
    let pending = dir.join("runtime-data/capability_store/pending_revocations");
    fs::create_dir_all(&pending)?;
    let (id, token) = stop_with_unsaved_grant(&home, &cid).await?;
    // Isolate the orphan so no listed row can cause the expected error.
    home.runtime.unregister_capsule(&id).await;
    assert!(home.runtime.list_capsules().await.is_empty());
    record_revocations(dir, &[withdrawal(&publisher, &cid)])?;
    let error = home.runtime.stop_revoked_bundles(dir).await.unwrap_err();
    assert_eq!(
        error.to_string(),
        "revocation not saved: pending revocations not saved: not a regular file"
    );
    assert_eq!(
        home.runtime.context_left_for_test(&id).await,
        ["stop request"]
    );
    fs::remove_dir(&pending)?;
    assert_eq!(
        home.runtime.stop_revoked_bundles(dir).await?,
        std::slice::from_ref(&id)
    );
    assert_eq!(fs::read_to_string(&pending)?, format!("{token}\n"));
    assert!(home.runtime.context_left_for_test(&id).await.is_empty());
    assert!(home.runtime.stop_revoked_bundles(dir).await?.is_empty());
    Ok(())
}

/// A folder start admitted by a by-CID slot keeps that slot's signer.
/// Revoking the slot signer stops the resident even when the embedded
/// capsule signature names a different trusted key.
#[cfg(unix)]
#[tokio::test]
async fn a_by_cid_folder_resident_stops_when_its_slot_signer_revokes() -> anyhow::Result<()> {
    let (slot_key, capsule_key) = (key(138), key(139));
    let home = Home::trusting(&[&slot_key, &capsule_key]).await;
    let bytes = wat::parse_str(include_str!(
        "../../../tests/fixtures/components/v2-resident.wat"
    ))?;
    let mut app = serde_json::from_str(&v2_manifest("resident", serde_json::json!([])))?;
    elastos_runtime::signature::sign_capsule(
        &capsule_key,
        &mut app,
        &elastos_runtime::signature::hash_content(&bytes),
    )?;
    let folder = home.bundle("resident", &serde_json::to_string(&app)?, &bytes);
    let cid = bundle_cid(&folder)?;
    let slot_did = did(&slot_key.verifying_key());
    let capsule_did = did(&capsule_key.verifying_key());
    assert_ne!(slot_did, capsule_did);
    let signature = home.dir.path().join(format!("{cid}.sig.json"));
    fs::write(&signature, signed(&cid, &slot_key))?;
    let staged = stage_bundle(&home.runtime, home.dir.path(), &folder, &signature).await?;
    assert_eq!(staged.signer_did, slot_did);
    let person = crate::resource_bridge::BridgePrincipal::for_test(PERSON);
    let (handle, signer) = home
        .runtime
        .start_local_with_signer(&folder, vec![], Some(person), None, None)
        .await?;
    assert_eq!(
        signer,
        crate::runtime::Signer::Key {
            did: capsule_did.clone()
        }
    );
    wait_capsule_running(&home.runtime, handle.id.as_str()).await;
    let dir = home.dir.path();
    record_revocations(dir, &[withdrawal(&slot_key, &cid)])?;
    let stopped = home.runtime.stop_revoked_bundles(dir).await?;
    assert_eq!(stopped, vec![handle.id.0.clone()]);
    let row = home.runtime.get_capsule(handle.id.as_str()).await.unwrap();
    assert_eq!(row.status, crate::runtime::CAPSULE_STOPPED);
    assert_eq!(row.cause.as_deref(), Some("revoked"));
    Ok(())
}

/// A detached recheck that cannot read the revocation store records that
/// cause. It does not claim a publisher revoked the bundle.
#[cfg(unix)]
#[tokio::test]
async fn a_detached_recheck_names_an_unreadable_revocation_store() -> anyhow::Result<()> {
    let publisher = key(138);
    let home = Home::trusting(&[&publisher]).await;
    empty_installed_inventory(&home.data());
    let bytes = wat::parse_str(include_str!(
        "../../../tests/fixtures/components/v2-resident.wat"
    ))?;
    let cid = home
        .staged(
            "resident",
            &v2_manifest("resident", serde_json::json!([])),
            &bytes,
            &publisher,
        )
        .await;
    let pause = home.runtime.arm_live_run_await("principal");
    let person = crate::resource_bridge::BridgePrincipal::for_test(PERSON);
    let runtime = home.runtime.clone();
    let data = home.data();
    let start = async move {
        runtime
            .start_resident_by_bundle(&data, &cid, Some(person))
            .await
    };
    let corrupt = async {
        pause.entered.notified().await;
        let path = home
            .dir
            .path()
            .join("ElastOS/System/Auth/bundle-revocations.json");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, b"{").unwrap();
        pause.release.notify_one();
    };
    let (result, ()) = tokio::time::timeout(Duration::from_secs(20), async {
        tokio::join!(start, corrupt)
    })
    .await?;
    assert!(matches!(result, Err(BundleRefusal::Store(_))), "{result:?}");
    let rows = home.runtime.list_capsules().await;
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(
        rows[0].cause.as_deref(),
        Some("revocation store unreadable")
    );
    assert_ne!(rows[0].cause.as_deref(), Some("revoked"));
    Ok(())
}

#[cfg(unix)]
fn passive_content(name: &str) -> String {
    serde_json::json!({
        "schema": "elastos.capsule/v1",
        "name": name,
        "version": "0.1.0",
        "role": "content",
        "type": "data",
        "projections": ["content"],
        "entrypoint": ENTRYPOINT
    })
    .to_string()
}

#[cfg(unix)]
fn content_pinning(name: &str, pin_name: &str, pin_cid: &str) -> String {
    serde_json::json!({
        "schema": "elastos.capsule/v1",
        "name": name,
        "version": "0.1.0",
        "role": "content",
        "type": "data",
        "projections": ["content"],
        "entrypoint": ENTRYPOINT,
        "requires": [{"name": pin_name, "kind": "capsule", "cid": pin_cid}]
    })
    .to_string()
}

#[cfg(unix)]
fn write_bundle_folder(parent: &Path, name: &str, manifest: &str) -> PathBuf {
    let folder = parent.join(name);
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("capsule.json"), manifest).unwrap();
    fs::write(folder.join(ENTRYPOINT), format!("payload-{name}")).unwrap();
    folder
}

#[cfg(unix)]
fn plant_signature(store: &Path, cid: &str, signer: &SigningKey) {
    let parsed: elastos_bundle_identity::LabCid = cid.parse().unwrap();
    let path = bundle_signature_path(store, &parsed);
    fs::create_dir_all(path.parent().expect("signature directory")).unwrap();
    fs::write(path, signed(cid, signer)).unwrap();
}

#[cfg(unix)]
fn plant_slot(store: &Path, folder: &Path, cid: &str, signer: &SigningKey) {
    let parsed: elastos_bundle_identity::LabCid = cid.parse().unwrap();
    let slot = bundle_slot(store, &parsed);
    fs::create_dir_all(&slot).unwrap();
    fs::copy(folder.join("capsule.json"), slot.join("capsule.json")).unwrap();
    fs::copy(folder.join(ENTRYPOINT), slot.join(ENTRYPOINT)).unwrap();
    plant_signature(store, cid, signer);
}

/// A non-component folder whose detached signature and one pin live in `store`.
#[cfg(unix)]
struct SignedContentLaunch {
    folder: PathBuf,
    cid: elastos_bundle_identity::LabCid,
}

#[cfg(unix)]
fn signed_content_launch(sources: &Path, store: &Path, signer: &SigningKey) -> SignedContentLaunch {
    let pin = write_bundle_folder(sources, "picture", &passive_content("picture"));
    let pin_cid = bundle_cid(&pin).unwrap();
    plant_slot(store, &pin, &pin_cid, signer);
    let folder = write_bundle_folder(
        sources,
        "album",
        &content_pinning("album", "picture", &pin_cid),
    );
    let cid_text = bundle_cid(&folder).unwrap();
    plant_signature(store, &cid_text, signer);
    SignedContentLaunch {
        folder,
        cid: cid_text.parse().unwrap(),
    }
}

#[cfg(unix)]
async fn runtime_refusing_unsigned(data_dir: &Path, base_keys: &[&SigningKey]) -> Arc<Runtime> {
    let storage = Arc::new(
        LocalFSProvider::new(data_dir.join("storage"))
            .await
            .unwrap(),
    );
    let runtime = Arc::new(Runtime::with_providers_and_component(
        storage,
        Vec::new(),
        Some(Arc::new(ComponentProvider::new())),
    ));
    let keys: Vec<String> = base_keys
        .iter()
        .map(|key| hex::encode(key.verifying_key().to_bytes()))
        .collect();
    runtime
        .configure_capsule_admission(data_dir, &keys, false)
        .await
        .unwrap();
    runtime
}

/// A publisher approved in `config.toml` at startup is refused on the next
/// folder launch after the owner revokes that row, and a later approval admits
/// the same folder without configuring admission again.
#[cfg(unix)]
#[tokio::test]
async fn revoking_a_publisher_refuses_the_next_signed_folder_launch() {
    let anchor = key(139);
    let publisher = key(140);
    let home = tempfile::tempdir().unwrap();
    write_approved_publishers_config(home.path(), &[&publisher]);
    let runtime = runtime_refusing_unsigned(home.path(), &[&anchor]).await;
    let launch = signed_content_launch(&home.path().join("sources"), home.path(), &publisher);

    let admitted = runtime
        .admit_folder(&launch.folder, Some(&launch.cid))
        .await
        .expect("approved publisher admits the folder");
    assert_eq!(
        admitted,
        fs::read(launch.folder.join("capsule.json")).unwrap()
    );
    match runtime
        .run_signed_folder(&launch.folder, Vec::new(), Some(&launch.cid))
        .await
    {
        Ok(_) => {}
        Err(error) => {
            let text = error.to_string();
            assert!(
                !text.contains("bundle_signature_not_accepted")
                    && !text.contains("bundle_unsigned"),
                "approved publisher was refused at folder launch: {text}"
            );
        }
    }

    write_approved_publishers_config(home.path(), &[]);
    let refused = runtime
        .admit_folder(&launch.folder, Some(&launch.cid))
        .await;
    let text = refused
        .as_ref()
        .err()
        .map(|error| error.to_string())
        .unwrap_or_else(|| format!("revoked publisher was still admitted: {refused:?}"));
    assert!(text.contains("bundle_signature_not_accepted"), "{text}");
    let launched = runtime
        .run_signed_folder(&launch.folder, Vec::new(), Some(&launch.cid))
        .await
        .expect_err("revoked publisher was still launched");
    assert!(
        launched
            .to_string()
            .contains("bundle_signature_not_accepted"),
        "{launched}"
    );

    write_approved_publishers_config(home.path(), &[&publisher]);
    runtime
        .admit_folder(&launch.folder, Some(&launch.cid))
        .await
        .expect("a publisher approved after start is admitted without a restart");
}

/// On a two-process managed Home the child Runtime's own directory is not the
/// bundle store. Detached signatures and pins are read from the parent Home
/// directory, and the same bytes placed only in the child are refused.
#[cfg(unix)]
#[tokio::test]
async fn two_process_managed_home_reads_folder_signatures_and_pins_from_the_parent() {
    let publisher = key(141);
    let parent = tempfile::tempdir().unwrap();
    let child = tempfile::tempdir().unwrap();
    let _guard = crate::api::gateway::set_test_home_launch_auth_data_dir(parent.path());
    assert_eq!(
        crate::runtime::shared_home_bundle_and_trust_dir(child.path()),
        parent.path()
    );
    let runtime = runtime_refusing_unsigned(child.path(), &[&publisher]).await;
    let launch = signed_content_launch(&parent.path().join("sources"), parent.path(), &publisher);
    assert!(
        !child.path().join("capsules").exists(),
        "the child store holds no signature and no pin"
    );

    let admitted = runtime
        .admit_folder(&launch.folder, Some(&launch.cid))
        .await
        .expect("parent store admits the signed folder");
    assert_eq!(
        admitted,
        fs::read(launch.folder.join("capsule.json")).unwrap()
    );

    fs::rename(
        parent.path().join("capsules"),
        child.path().join("capsules"),
    )
    .unwrap();
    let child_only = runtime
        .admit_folder(&launch.folder, Some(&launch.cid))
        .await
        .expect_err("the child store is not the Home bundle store");
    let text = child_only.to_string();
    assert!(
        text.contains("bundle_unsigned") || text.contains("bundle_missing"),
        "{text}"
    );
}

#[cfg(unix)]
async fn stage_notes(
    home: &Home,
    publisher: &SigningKey,
    version: &str,
    actions: &[&str],
) -> String {
    let asks =
        serde_json::json!([{"resource":"localhost://Users/self/Documents/*", "actions":actions}]);
    let mut app: serde_json::Value = serde_json::from_str(&v2_manifest("notes-app", asks)).unwrap();
    app["version"] = version.into();
    if !home.data().join("components.json").exists() {
        empty_installed_inventory(&home.data());
    }
    let bytes = wat::parse_str(include_str!(
        "../../../tests/fixtures/components/v2-resident.wat"
    ))
    .unwrap();
    home.staged(version, &app.to_string(), &bytes, publisher)
        .await
}

/// Another app than Notes, which nobody installed.
#[cfg(all(unix, not(elastos_unsupported_os_check)))]
async fn stage_other_app(home: &Home, publisher: &SigningKey) -> String {
    let manifest = v2_manifest("other-app", serde_json::json!([]));
    let bytes = include_str!("../../../tests/fixtures/components/v2-resident.wat");
    let bytes = wat::parse_str(bytes).unwrap();
    home.staged("other", &manifest, &bytes, publisher).await
}

#[cfg(unix)]
fn notes_summary(data: &Path) -> serde_json::Value {
    crate::api::gateway::capsule_catalog_snapshot(data)["capsules"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["name"] == "notes-app")
        .unwrap()
        .clone()
}

#[cfg(unix)]
#[tokio::test]
async fn installed_app_update_preserves_principal_state() {
    use crate::api::gateway::provider_lifecycle_for_start_test;
    let publisher = key(143);
    let home = Home::trusting(&[&publisher]).await;
    let data = home.data();
    let old = stage_notes(&home, &publisher, "0.1.0", &["read"]).await;
    let new = stage_notes(&home, &publisher, "0.2.0", &["read"]).await;
    write_approved_publishers_config(&data, &[&publisher]);
    let principal =
        crate::auth::passkey_credential_principal_id("publisher.example", "gateway-test-passkey")
            .unwrap();
    let note = data
        .join("Users")
        .join(principal)
        .join(".AppData/notes-app/note.txt");
    fs::create_dir_all(note.parent().unwrap()).unwrap();
    fs::write(&note, b"my note\0\xff").unwrap();
    // The existing Home fixture creates a passkey admin and checks the
    // gateway_router oneshot response is OK for each POST.
    for cid in [&old, &new] {
        provider_lifecycle_for_start_test(&data, "apps/install", serde_json::json!({"cid":cid}))
            .await;
        assert_eq!(notes_summary(&data)["active_cid"], *cid);
    }
    let row = notes_summary(&data);
    assert_eq!(row["version"], "0.2.0");
    assert_eq!(row["revoked"], false);
    assert_eq!(row["update_pending"], false);
    assert_eq!(fs::read(note).unwrap(), b"my note\0\xff");
    assert!(home.slot_file(&old, ENTRYPOINT).is_file());
}

#[cfg(unix)]
#[tokio::test]
async fn installed_app_requires_approval_for_new_actions_and_refuses_older_versions(
) -> anyhow::Result<()> {
    use crate::app_install::{approve_pending_app_update, install_or_update_staged_app};
    let publisher = key(144);
    let home = Home::trusting(&[&publisher]).await;
    let data = home.data();
    let runtime = &home.runtime;
    let old = stage_notes(&home, &publisher, "0.1.0", &["read"]).await;
    let current = stage_notes(&home, &publisher, "0.2.0", &["read"]).await;
    let different = stage_notes(&home, &publisher, "0.2.0", &["write"]).await;
    let next = stage_notes(&home, &publisher, "0.3.0", &["read", "write"]).await;
    install_or_update_staged_app(runtime, &data, &old).await?;
    let app = install_or_update_staged_app(runtime, &data, &current).await?;
    assert_eq!(app.previous_cid, Some(old.clone()));
    let path = data.join("ElastOS/System/Auth/installed-apps.json");
    let before = fs::read(&path)?;
    for refused in [&old, &different] {
        assert!(install_or_update_staged_app(runtime, &data, refused)
            .await
            .is_err());
    }
    install_or_update_staged_app(runtime, &data, &current).await?;
    assert_eq!(before, fs::read(&path)?);
    assert!(approve_pending_app_update(runtime, &data, &next)
        .await
        .is_err());
    let held = install_or_update_staged_app(runtime, &data, &next).await?;
    assert_eq!(held.active_cid, current);
    assert_eq!(held.approved_asks, app.approved_asks);
    assert_eq!(held.pending_update.unwrap().cid, next);
    assert_eq!(notes_summary(&data)["update_pending"], true);
    let approved = approve_pending_app_update(runtime, &data, &next).await?;
    assert_eq!(approved.previous_cid, Some(current));
    assert_eq!(approved.active_version, "0.3.0");
    assert!(approved.pending_update.is_none());
    assert_eq!(approved.approved_asks[0].actions.len(), 2);
    Ok(())
}

#[cfg(unix)]
async fn post_notes_install(
    router: &axum::Router,
    token: &str,
    body: serde_json::Value,
) -> anyhow::Result<(StatusCode, String)> {
    let request = Request::post("/api/home/apps/install")
        .header("host", "localhost")
        .header("origin", "http://localhost")
        .header("sec-fetch-site", "same-origin")
        .header("referer", "http://localhost/home/")
        .header("x-elastos-home-token", token)
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))?;
    let response = router.clone().oneshot(request).await?;
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 65536).await?;
    Ok((status, String::from_utf8(bytes.to_vec())?))
}

/// The terminal prints this answer after the owner's Yes, so it says in words
/// why nothing was installed.
#[cfg(unix)]
#[tokio::test]
async fn a_refused_install_tells_the_owner_why() -> anyhow::Result<()> {
    let publisher = key(166);
    let home = Home::trusting(&[&publisher]).await;
    let data = home.data();
    let older = stage_notes(&home, &publisher, "0.1.0", &["read"]).await;
    let current = stage_notes(&home, &publisher, "0.2.0", &["read"]).await;
    let other_files = stage_notes(&home, &publisher, "0.2.0", &["read", "write"]).await;
    let withdrawn = stage_notes(&home, &publisher, "0.3.0", &["read"]).await;
    assert_ne!(other_files, current);
    write_approved_publishers_config(&data, &[&publisher]);
    let router = notes_gateway(&data, &current).await?;
    record_revocations(&data, &[withdrawal(&publisher, &withdrawn)])?;
    let state = crate::auth::load_auth_state(&data)?;
    let grant = &state.sessions.last().unwrap().grant;
    let token = crate::api::gateway::test_app_token(&data, "home", grant)?;
    for (cid, code, why) in [
        (&other_files, "App update refused", "You have this version with other files. It stays. The publisher has to give the new files a higher version number."),
        (&older, "App update refused", "You have a newer version of this app. It stays."),
        (&withdrawn, "bundle_revoked", "The publisher withdrew this app. It was not installed."),
    ] {
        let body = serde_json::json!({ "cid": cid });
        let (status, body) = post_notes_install(&router, &token, body).await?;
        assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
        let answer: serde_json::Value = serde_json::from_str(&body)?;
        assert_eq!(answer, serde_json::json!({"code": code, "error": why}));
        assert_eq!(notes_summary(&data)["active_cid"], current);
    }
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn direct_install_of_a_widened_update_is_refused_and_inbox_approval_installs_it(
) -> anyhow::Result<()> {
    let publisher = key(153);
    let home = Home::trusting(&[&publisher]).await;
    let data = home.data();
    let current = stage_notes(&home, &publisher, "0.1.0", &["read"]).await;
    let wide = stage_notes(&home, &publisher, "0.2.0", &["read", "write"]).await;
    write_approved_publishers_config(&data, &[&publisher]);
    let router = notes_gateway(&data, &current).await?;
    let state = crate::auth::load_auth_state(&data)?;
    let grant = &state.sessions.last().unwrap().grant;
    let token = crate::api::gateway::test_app_token(&data, "home", grant)?;
    let install = |body| post_notes_install(&router, &token, body);
    let (status, body) = install(serde_json::json!({"cid": &wide})).await?;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    let refused: serde_json::Value = serde_json::from_str(&body)?;
    assert_eq!(
        refused,
        serde_json::json!({
            "code": "app_update_pending",
            "error": "Review the new app permissions in Inbox."
        }),
        "{body}"
    );
    assert_eq!(notes_summary(&data)["active_cid"], current);
    assert_eq!(notes_summary(&data)["version"], "0.1.0");
    assert_eq!(notes_summary(&data)["update_pending"], true);
    let (status, summary) = notes_request(
        &router,
        &data,
        "inbox",
        "/api/apps/inbox/summary",
        serde_json::Value::Null,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{summary}");
    let approve = format!("app-update-approve:{wide}");
    let cards = summary["notifications"]["entries"].as_array().unwrap();
    assert!(
        cards
            .iter()
            .any(|card| card["action_ref"]["action_id"] == approve),
        "{summary}"
    );
    let (status, body) = notes_request(
        &router,
        &data,
        "inbox",
        "/api/apps/inbox/actions",
        serde_json::json!({"action_id": approve}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(notes_summary(&data)["active_cid"], wide);
    assert_eq!(notes_summary(&data)["version"], "0.2.0");
    let wider = stage_notes(&home, &publisher, "0.3.0", &["read", "write", "execute"]).await;
    let (status, body) = install(serde_json::json!({"cid": &wider})).await?;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    let refused: serde_json::Value = serde_json::from_str(&body)?;
    assert_eq!(refused["code"], "app_update_pending", "{body}");
    assert_eq!(notes_summary(&data)["active_cid"], wide);
    assert_eq!(notes_summary(&data)["update_pending"], true);
    let (status, body) =
        install(serde_json::json!({"cid": &wider, "approve_pending": true})).await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(notes_summary(&data)["active_cid"], wide);
    assert_eq!(notes_summary(&data)["update_pending"], true);
    let (status, body) = notes_request(
        &router,
        &data,
        "inbox",
        "/api/apps/inbox/actions",
        serde_json::json!({"action_id": format!("app-update-approve:{wider}")}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(notes_summary(&data)["active_cid"], wider);
    assert_eq!(notes_summary(&data)["version"], "0.3.0");
    Ok(())
}

#[cfg(unix)]
async fn inbox_post(
    router: &axum::Router,
    token: &str,
    body: serde_json::Value,
) -> anyhow::Result<(StatusCode, serde_json::Value)> {
    let request = Request::builder()
        .method("POST")
        .uri("/api/apps/inbox/actions")
        .header("host", "localhost")
        .header("origin", "null")
        .header("x-elastos-home-token", token)
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))?;
    let response = router.clone().oneshot(request).await?;
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 65536).await?;
    let body = serde_json::from_slice(&bytes)
        .unwrap_or_else(|_| String::from_utf8_lossy(&bytes).into_owned().into());
    Ok((status, body))
}

#[cfg(unix)]
fn session_grant(
    principal_id: &str,
    proof_binding_id: &str,
) -> elastos_runtime::auth::AuthSessionGrantV1 {
    let now = crate::auth::now_ts();
    let slug: String = principal_id
        .chars()
        .map(|ch| if ch.is_ascii_alphanumeric() { ch } else { '-' })
        .collect();
    elastos_runtime::auth::AuthSessionGrantV1 {
        principal_did: None,
        schema: elastos_runtime::auth::AuthSessionGrantV1::SCHEMA.to_string(),
        grant_id: format!("grant:{slug}"),
        session_id: format!("auth:{slug}"),
        principal_id: principal_id.to_string(),
        proof_binding_id: proof_binding_id.to_string(),
        issued_at: now,
        expires_at: now + 60 * 60,
        apps: vec!["inbox".into()],
    }
}

#[cfg(unix)]
#[tokio::test]
async fn widened_app_update_inbox_refuses_wallet_guest_and_agent_until_passkey_step_up(
) -> anyhow::Result<()> {
    let publisher = key(154);
    let home = Home::trusting(&[&publisher]).await;
    let data = home.data();
    let current = stage_notes(&home, &publisher, "0.1.0", &["read"]).await;
    let wide = stage_notes(&home, &publisher, "0.2.0", &["read", "write"]).await;
    write_approved_publishers_config(&data, &[&publisher]);
    let router = notes_gateway(&data, &current).await?;
    crate::app_install::install_or_update_staged_app(&home.runtime, &data, &wide).await?;
    assert_eq!(notes_summary(&data)["active_cid"], current);
    assert_eq!(notes_summary(&data)["update_pending"], true);
    let admin = crate::auth::load_auth_state(&data)?
        .sessions
        .into_iter()
        .map(|session| session.grant)
        .find(|grant| !grant.proof_binding_id.starts_with("proof:signin-wallet:"))
        .unwrap();
    let mut wallet = crate::auth::wallet_signin::tests::enabled_session_for_actor(&data, &admin);
    if !wallet.apps.iter().any(|app| app == "inbox") {
        wallet.apps.push("inbox".into());
        crate::auth::renew_session_grant(&data, wallet.clone())?;
    }
    let home_token = crate::api::gateway::test_app_token(&data, "home", &wallet)?;
    let (status, body) = post_notes_install(
        &router,
        &home_token,
        serde_json::json!({"cid": &wide, "approve_pending": true}),
    )
    .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert!(body.contains("approve_pending"), "{body}");
    assert_eq!(notes_summary(&data)["active_cid"], current);
    assert_eq!(notes_summary(&data)["update_pending"], true);
    let wallet_token = crate::api::gateway::test_app_token(&data, "inbox", &wallet)?;
    let guest = crate::auth::store_test_human_principal(&data, "person:local:notes-guest");
    let guest_grant = session_grant(&guest.principal_id, &guest.proof_binding_id);
    crate::auth::store_session_grant(&data, guest_grant.clone())?;
    let guest_token = crate::api::gateway::test_app_token(&data, "inbox", &guest_grant)?;
    let agent = crate::auth::valid_agent::plant(&data);
    let agent_grant = session_grant(&agent.principal_id, &agent.proof_binding_id);
    crate::auth::plant_session_grant(&data, agent_grant.clone());
    let agent_token = crate::api::gateway::test_app_token(&data, "inbox", &agent_grant)?;
    let approve = format!("app-update-approve:{wide}");
    let deny = format!("app-update-deny:{wide}");
    for action in [&approve, &deny] {
        for (name, token) in [
            ("wallet", wallet_token.as_str()),
            ("guest", guest_token.as_str()),
            ("agent", agent_token.as_str()),
        ] {
            let (status, body) =
                inbox_post(&router, token, serde_json::json!({"action_id": action})).await?;
            assert_eq!(status, StatusCode::FORBIDDEN, "{name} {action} {body}");
        }
        let (status, body) = inbox_post(
            &router,
            &wallet_token,
            serde_json::json!({"action_id": action, "step_up_token": "not-a-token"}),
        )
        .await?;
        assert_eq!(status, StatusCode::FORBIDDEN, "{action} {body}");
    }
    assert_eq!(notes_summary(&data)["active_cid"], current);
    assert_eq!(notes_summary(&data)["update_pending"], true);
    let deny_request = serde_json::json!({"action_id": &deny});
    let deny_step = crate::api::gateway::issue_passkey_step_up_token_for_test(
        &data,
        &wallet_token,
        "inbox",
        "inbox.approve",
        &deny_request,
    )?;
    let (status, body) = inbox_post(
        &router,
        &wallet_token,
        serde_json::json!({"action_id": &deny, "step_up_token": deny_step}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(notes_summary(&data)["update_pending"], false);
    assert_eq!(notes_summary(&data)["active_cid"], current);
    crate::app_install::install_or_update_staged_app(&home.runtime, &data, &wide).await?;
    assert_eq!(notes_summary(&data)["update_pending"], true);
    let approve_request = serde_json::json!({"action_id": &approve});
    let approve_step = crate::api::gateway::issue_passkey_step_up_token_for_test(
        &data,
        &wallet_token,
        "inbox",
        "inbox.approve",
        &approve_request,
    )?;
    let (status, body) = inbox_post(
        &router,
        &wallet_token,
        serde_json::json!({"action_id": &approve, "step_up_token": approve_step}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(notes_summary(&data)["active_cid"], wide);
    assert_eq!(notes_summary(&data)["version"], "0.2.0");
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn inbox_approval_of_a_revoked_app_update_names_the_withdrawal() -> anyhow::Result<()> {
    let publisher = key(155);
    let home = Home::trusting(&[&publisher]).await;
    let data = home.data();
    let current = stage_notes(&home, &publisher, "0.1.0", &["read"]).await;
    let wide = stage_notes(&home, &publisher, "0.2.0", &["read", "write"]).await;
    write_approved_publishers_config(&data, &[&publisher]);
    let router = notes_gateway(&data, &current).await?;
    crate::app_install::install_or_update_staged_app(&home.runtime, &data, &wide).await?;
    record_revocations(&data, &[withdrawal(&publisher, &wide)])?;
    let approve = format!("app-update-approve:{wide}");
    let (status, body) = notes_request(
        &router,
        &data,
        "inbox",
        "/api/apps/inbox/actions",
        serde_json::json!({"action_id": approve}),
    )
    .await?;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    // Inbox shows this sentence as it is. A JSON code would be shown as a
    // general failure, and the owner would not learn why.
    assert_eq!(body, "Revoked by publisher: Withdrawn");
    assert_eq!(notes_summary(&data)["active_cid"], current);
    // The refusal changed nothing in the list, and Home no longer asks.
    let app = crate::app_install::list_installed_apps(&data)?.remove(0);
    assert_eq!(app.pending_update.map(|update| update.cid), Some(wide));
    assert_eq!(notes_summary(&data)["update_pending"], false);
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn app_update_that_cannot_start_keeps_the_working_version() -> anyhow::Result<()> {
    use crate::app_install::{install_or_update_staged_app, list_installed_apps};
    let publisher = key(161);
    let home = Home::trusting(&[&publisher]).await;
    let data = home.data();
    let old = stage_notes(&home, &publisher, "0.1.0", &["read"]).await;
    install_or_update_staged_app(&home.runtime, &data, &old).await?;
    let person = || {
        Some(crate::resource_bridge::BridgePrincipal::for_test(
            "person:local:notes",
        ))
    };
    let start = |cid: String| {
        let data = data.clone();
        let runtime = home.runtime.clone();
        async move {
            runtime
                .start_resident_by_bundle(&data, &cid, person())
                .await
        }
    };
    // Valid imports and manifest, but the loader cannot open either: one has
    // no lifecycle call, the other asks for more memory than a run may have.
    let resident =
        include_str!("../../../tests/fixtures/components/v2-resident.wat").replace("\r\n", "\n");
    let no_call = resident.replace(
        "\n  (export \"elastos:core/lifecycle@0.1.0\" (instance $lifecycle)))",
        ")",
    );
    let too_big = resident.replace(
        "(memory (export \"memory\") 1)",
        "(memory (export \"memory\") 2049)",
    );
    let stops_early = resident.replace(
        "(memory (export \"memory\") 1)",
        "(memory (export \"memory\") 1) (func $boom unreachable) (start $boom)",
    );
    let fits = resident.replace(
        "(memory (export \"memory\") 1)",
        "(memory (export \"memory\") 2000)",
    );
    for (version, source, opens) in [
        ("0.2.0", no_call, false),
        ("0.3.0", too_big, false),
        ("0.3.5", stops_early, false),
        ("0.4.0", fits, true),
    ] {
        assert_ne!(source, resident, "{version} fixture was not patched");
        let asks = serde_json::json!([{"resource":"localhost://Users/self/Documents/*", "actions":["read"]}]);
        let mut app: serde_json::Value = serde_json::from_str(&v2_manifest("notes-app", asks))?;
        app["version"] = version.into();
        // Home stores no app without its lifecycle call any more. One that it
        // stored before is still held to the start.
        let (app, program) = (app.to_string(), wat::parse_str(&source)?);
        let next = match version {
            "0.2.0" => home.plant_slot(version, &app, &program, &publisher),
            _ => home.staged(version, &app, &program, &publisher).await,
        };
        // It is not the active version, so nothing opens it before the install.
        let (closed, refusal) = match version {
            "0.2.0" => ("bundle_not_a_component", "bundle_not_a_component"),
            _ => ("bundle_not_active_version", "bundle_start_failed"),
        };
        assert_eq!(start(next.clone()).await.unwrap_err().code(), closed);
        let installed = install_or_update_staged_app(&home.runtime, &data, &next).await;
        if opens {
            assert_eq!(installed?.active_cid, next);
            let (running, _) = start(next).await?;
            wait_capsule_running(&home.runtime, running.id.as_str()).await;
            home.runtime.stop_capsule_by_id(running.id.as_str()).await?;
            continue;
        }
        let refused = installed.unwrap_err();
        assert_eq!(
            refused.downcast_ref::<BundleRefusal>().map(|e| e.code()),
            Some(refusal),
            "{version}: {refused:#}"
        );
        assert_eq!(list_installed_apps(&data)?[0].active_cid, old);
        let (running, _) = start(old.clone()).await?;
        wait_capsule_running(&home.runtime, running.id.as_str()).await;
        home.runtime.stop_capsule_by_id(running.id.as_str()).await?;
    }
    Ok(())
}

/// A start that was admitted before an update or a removal, and is still
/// loading, reads the list again. It must not close the newer version or open
/// an app that is gone.
#[cfg(unix)]
#[tokio::test]
async fn a_slow_start_gives_way_to_an_update_and_a_removal() -> anyhow::Result<()> {
    use crate::app_install::Removal;
    use crate::app_install::{begin_removal, install_or_update_staged_app, list_installed_apps};
    let publisher = key(164);
    let home = Home::trusting(&[&publisher]).await;
    let data = home.data();
    let did = did(&publisher.verifying_key());
    let person = "person:local:notes";
    let old = stage_notes(&home, &publisher, "0.1.0", &["read"]).await;
    let new = stage_notes(&home, &publisher, "0.2.0", &["read"]).await;
    install_or_update_staged_app(&home.runtime, &data, &old).await?;
    let start = |cid: &str| {
        let (runtime, data, cid) = (home.runtime.clone(), data.clone(), cid.to_owned());
        async move {
            let who = Some(crate::resource_bridge::BridgePrincipal::for_test(person));
            runtime.start_resident_by_bundle(&data, &cid, who).await
        }
    };
    let (first, _) = start(&old).await?;
    home.runtime.stop_capsule_by_id(first.id.as_str()).await?;
    let turn = home.runtime.app_turn_for_test(&first, person, &did);
    for (cid, removed) in [(&old, false), (&new, true)] {
        let held = turn.clone().lock_owned().await;
        let waiting = Arc::strong_count(&turn);
        let slow = tokio::spawn(start(cid));
        tokio::time::timeout(Duration::from_secs(20), async {
            while Arc::strong_count(&turn) == waiting {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await?;
        if removed {
            let app = list_installed_apps(&data)?.remove(0);
            let removal = Removal {
                publisher_did: app.publisher_did,
                app_name: app.app_name,
                install_number: app.install_number,
            };
            begin_removal(&data, &removal)?;
        } else {
            install_or_update_staged_app(&home.runtime, &data, &new).await?;
        }
        drop(held);
        let refused = slow.await?.unwrap_err();
        assert_eq!(refused.code(), "bundle_not_active_version", "{refused}");
        let rows = home.runtime.list_capsules().await;
        assert!(rows.iter().all(|row| row.ended_at.is_some()), "{rows:?}");
    }

    // An app that is not installed starts slowly. Meanwhile the very same files
    // are installed as another publisher's app, so this copy does not open.
    let other = key(165);
    home.trust(&[&publisher, &other]).await;
    let last = stage_notes(&home, &publisher, "0.3.0", &["read"]).await;
    let held = turn.clone().lock_owned().await;
    let waiting = Arc::strong_count(&turn);
    let slow = tokio::spawn(start(&last));
    tokio::time::timeout(Duration::from_secs(20), async {
        while Arc::strong_count(&turn) == waiting {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await?;
    assert_eq!(stage_notes(&home, &other, "0.3.0", &["read"]).await, last);
    install_or_update_staged_app(&home.runtime, &data, &last).await?;
    drop(held);
    let refused = slow.await?.unwrap_err();
    assert_eq!(refused.code(), "bundle_publisher_changed", "{refused}");
    Ok(())
}

/// Two versions of an app save to the same place. Opening the new one closes
/// the old one first, for that person only, and another app is left alone.
#[cfg(unix)]
#[tokio::test]
async fn opening_a_new_app_version_closes_the_old_one() -> anyhow::Result<()> {
    let (publisher, stranger) = (key(162), key(163));
    let home = Home::trusting(&[&publisher, &stranger]).await;
    let data = home.data();
    let old = stage_notes(&home, &publisher, "0.1.0", &["read"]).await;
    let new = stage_notes(&home, &publisher, "0.2.0", &["read"]).await;
    let same_name = stage_notes(&home, &stranger, "0.3.0", &["read"]).await;
    let start = async |cid: &str, person: &str| -> anyhow::Result<String> {
        let who = Some(crate::resource_bridge::BridgePrincipal::for_test(person));
        let (handle, _) = home
            .runtime
            .start_resident_by_bundle(&data, cid, who)
            .await?;
        wait_capsule_running(&home.runtime, handle.id.as_str()).await;
        Ok(handle.id.to_string())
    };
    let (ann, bo) = ("person:local:ann", "person:local:bo");
    let stale = start(&old, ann).await?;
    let others = [start(&old, bo).await?, start(&same_name, ann).await?];
    let current = start(&new, ann).await?;
    let row = home.runtime.get_capsule(&stale).await.unwrap();
    assert!(row.ended_at.is_some());
    assert_eq!(row.cause.as_deref(), Some("stopped: replaced"));
    for id in others.iter().chain([&current]) {
        let row = home.runtime.get_capsule(id).await.unwrap();
        assert!(row.ended_at.is_none(), "{row:?}");
        home.runtime.stop_capsule_by_id(id).await?;
    }
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn installed_app_revoked_update_leaves_previous_version_active() -> anyhow::Result<()> {
    use crate::app_install::install_or_update_staged_app;
    let publisher = key(145);
    let home = Home::trusting(&[&publisher]).await;
    let data = home.data();
    let old = stage_notes(&home, &publisher, "0.1.0", &["read"]).await;
    let new = stage_notes(&home, &publisher, "0.2.0", &["read"]).await;
    write_approved_publishers_config(&data, &[&publisher]);
    home.runtime
        .configure_capsule_admission(&data, &[], false)
        .await?;
    install_or_update_staged_app(&home.runtime, &data, &old).await?;
    record_revocations(&data, &[withdrawal(&publisher, &new)])?;
    let error = install_or_update_staged_app(&home.runtime, &data, &new)
        .await
        .unwrap_err();
    assert!(matches!(
        error.downcast_ref::<BundleRefusal>(),
        Some(BundleRefusal::Revoked { .. })
    ));
    assert_eq!(notes_summary(&data)["active_cid"], old);
    assert_eq!(notes_summary(&data)["revoked"], false);
    record_revocations(&data, &[withdrawal(&publisher, &old)])?;
    assert_eq!(notes_summary(&data)["revoked"], true);
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn installed_app_refuses_to_replace_an_unreadable_ledger() -> anyhow::Result<()> {
    use crate::app_install::{install_or_update_staged_app, list_installed_apps};
    let publisher = key(146);
    let home = Home::trusting(&[&publisher]).await;
    let data = home.data();
    let cid = stage_notes(&home, &publisher, "0.1.0", &["read"]).await;
    let legacy = home
        .staged(
            "legacy",
            &manifest("notes-app"),
            &quiet_component(),
            &publisher,
        )
        .await;
    assert!(install_or_update_staged_app(&home.runtime, &data, &legacy)
        .await
        .is_err());
    assert!(list_installed_apps(&data)?.is_empty());
    install_or_update_staged_app(&home.runtime, &data, &cid).await?;
    let path = data.join("ElastOS/System/Auth/installed-apps.json");
    let mut ledger: serde_json::Value = serde_json::from_slice(&fs::read(&path)?)?;
    let duplicate = ledger["apps"][0].clone();
    ledger["apps"].as_array_mut().unwrap().push(duplicate);
    for bad in [
        b"{".to_vec(),
        serde_json::to_vec(&ledger)?,
        vec![b' '; 256 * 1024 + 1],
    ] {
        fs::write(&path, &bad)?;
        assert!(list_installed_apps(&data).is_err());
        assert!(install_or_update_staged_app(&home.runtime, &data, &cid)
            .await
            .is_err());
        assert_eq!(fs::read(&path)?, bad);
    }
    fs::remove_file(&path)?;
    std::os::unix::fs::symlink(data.join("missing"), &path)?;
    assert!(list_installed_apps(&data).is_err());
    assert!(install_or_update_staged_app(&home.runtime, &data, &cid)
        .await
        .is_err());
    assert!(path.is_symlink());
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn installed_app_routes_require_home_admin() -> anyhow::Result<()> {
    use crate::api::gateway::{
        gateway_router, provider_lifecycle_for_start_test, test_app_token, GatewayState,
    };
    use serde_json::json;
    let publisher = key(147);
    let home = Home::trusting(&[&publisher]).await;
    let data = home.data();
    let cid = stage_notes(&home, &publisher, "0.1.0", &["read"]).await;
    write_approved_publishers_config(&data, &[&publisher]);
    provider_lifecycle_for_start_test(&data, "apps/install", json!({"cid":cid})).await;
    let state = GatewayState {
        provider_registry: None,
        collaboration_chat_product_port: None,
        collaboration_presence_product_port: None,
        collaboration_discovery_service: None,
        carrier_endpoint: None,
        browser_internet: Default::default(),
        walletconnect: Default::default(),
        identity_manager: Default::default(),
        cache_dir: data.clone(),
        data_dir: data.clone(),
    };
    let router = gateway_router(state);
    let grant = &crate::auth::load_auth_state(&data)?.sessions[0].grant;
    for (actor, expected) in [("home", StatusCode::OK), ("people", StatusCode::FORBIDDEN)] {
        let token = test_app_token(&data, actor, grant)?;
        for (method, path) in [
            ("GET", "/api/home/apps"),
            ("POST", "/api/home/apps/install"),
        ] {
            let request = Request::builder()
                .method(method)
                .uri(path)
                .header("host", "localhost")
                .header("origin", "http://localhost")
                .header("sec-fetch-site", "same-origin")
                .header("referer", "http://localhost/home/")
                .header("x-elastos-home-token", &token)
                .header("content-type", "application/json")
                .body(if method == "GET" {
                    Body::empty()
                } else {
                    Body::from(json!({"cid":cid}).to_string())
                })?;
            let response = router.clone().oneshot(request).await?;
            assert_eq!(response.status(), expected, "{actor} {path}");
            if method == "GET" && expected == StatusCode::OK {
                let body = axum::body::to_bytes(response.into_body(), 65536).await?;
                assert_eq!(
                    serde_json::from_slice::<serde_json::Value>(&body)?["apps"][0]["active_cid"],
                    cid
                );
            }
        }
    }
    Ok(())
}

#[cfg(unix)]
pub(crate) async fn get_app_catalog(data: &Path) -> anyhow::Result<axum::response::Response> {
    use crate::api::gateway::{gateway_router, GatewayState};
    let router = gateway_router(GatewayState {
        provider_registry: None,
        collaboration_chat_product_port: None,
        collaboration_presence_product_port: None,
        collaboration_discovery_service: None,
        carrier_endpoint: None,
        browser_internet: Default::default(),
        walletconnect: Default::default(),
        identity_manager: Default::default(),
        cache_dir: data.to_owned(),
        data_dir: data.to_owned(),
    });
    Ok(router
        .oneshot(
            Request::get("/app-catalog.json")
                .header("host", "localhost")
                .body(Body::empty())?,
        )
        .await?)
}

#[cfg(unix)]
#[tokio::test]
async fn app_catalog_gateway_serves_signed_bytes() -> anyhow::Result<()> {
    let home = tempfile::tempdir()?;
    let data = home.path().to_path_buf();
    let publisher = crate::publisher_key::open_publisher_key(&data)?;
    let payload = serde_json::json!({
        "schema": "elastos.capsule.catalog/v1", "publisher_did": publisher.did(),
        "sequence": 1, "published_at": 123, "entries": [], "revocations": []
    });
    let bytes = crate::signature_envelope::sign_envelope(
        publisher.signing_key(),
        &serde_json::to_vec(&payload)?,
        "elastos.capsule.catalog.v1",
    )?;
    let root = elastos_common::localhost::publisher_root_path(&data);
    let file = root.join("app-catalog.json");
    let get = || get_app_catalog(&data);
    assert_eq!(get().await?.status(), StatusCode::NOT_FOUND);
    fs::create_dir_all(&root)?;
    assert_eq!(get().await?.status(), StatusCode::NOT_FOUND);
    fs::write(&file, &bytes)?;
    let response = get().await?;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        axum::body::to_bytes(response.into_body(), bytes.len()).await?,
        bytes
    );
    fs::write(&file, vec![0; crate::app_catalog::MAX_CATALOG_BYTES + 1])?;
    assert_eq!(get().await?.status(), StatusCode::INTERNAL_SERVER_ERROR);
    let other = root.join("other.json");
    fs::rename(&file, &other)?;
    fs::write(&other, &bytes)?;
    std::os::unix::fs::symlink(other, file)?;
    assert_eq!(get().await?.status(), StatusCode::INTERNAL_SERVER_ERROR);
    Ok(())
}

#[cfg(unix)]
#[test]
fn app_catalog_publish_update_and_revoke() -> anyhow::Result<()> {
    use crate::app_catalog::*;
    use elastos_common::localhost::{publisher_artifacts_path, publisher_root_path};
    use sha2::{Digest, Sha256};
    let home = tempfile::tempdir()?;
    let data = home.path();
    let folder = data.join("notes-app");
    fs::create_dir(&folder)?;
    fs::write(folder.join(ENTRYPOINT), quiet_component())?;
    let file = publisher_root_path(data).join("app-catalog.json");
    let read = || verify_catalog_envelope(&fs::read(&file)?);
    let mut cid = String::new();
    for (seq, version) in [(1, "0.1.0"), (2, "0.2.0")] {
        let mut app: serde_json::Value =
            serde_json::from_str(&v2_manifest("notes-app", serde_json::json!([])))?;
        app["version"] = version.into();
        fs::write(folder.join("capsule.json"), serde_json::to_vec(&app)?)?;
        publish_catalog_app(data, &folder)?;
        let catalog = read()?;
        assert_eq!(catalog.sequence, seq);
        assert_eq!(catalog.entries.len(), 1);
        let entry = &catalog.entries[0];
        cid = bundle_cid(&folder)?;
        assert_eq!(entry.bundle_cid, cid);
        assert_eq!(entry.version, version);
        let archive = fs::read(publisher_artifacts_path(data).join(&entry.archive_path))?;
        assert_eq!(archive.len() as u64, entry.archive_size);
        assert_eq!(hex::encode(Sha256::digest(&archive)), entry.archive_sha256);
        let unpack = tempfile::tempdir()?;
        tar::Archive::new(flate2::read::GzDecoder::new(&archive[..])).unpack(unpack.path())?;
        assert_eq!(bundle_cid(unpack.path())?, cid);
        let key = crate::publisher_key::open_publisher_key(data)?;
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&entry.bundle_signature_json)?,
            serde_json::from_slice::<serde_json::Value>(&signed(&cid, key.signing_key()))?
        );
    }
    publish_catalog_revocation(data, &cid, "Withdrawn")?;
    let catalog = read()?;
    assert_eq!(catalog.sequence, 3);
    assert!(catalog.entries.is_empty());
    assert_eq!(catalog.revocations.len(), 1);
    let p = crate::bundle_revocation::verify_revocation_envelope(&catalog.revocations[0])?;
    assert_eq!(p.publisher_did, catalog.publisher_did);
    assert_eq!(p.revoked_cid, cid);
    assert_eq!(p.sequence, 3);
    assert!(publish_catalog_app(data, &folder).is_err());
    let state = data.join("publisher/catalog-state.json");
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&fs::read(&state)?)?["sequence"],
        3
    );
    fs::write(state, b"{")?;
    assert!(publish_catalog_revocation(data, &cid, "Retry").is_err());
    assert_eq!(read()?.sequence, 3);
    Ok(())
}

#[cfg(unix)]
#[test]
fn app_catalog_checks_signer_and_each_revocation() -> anyhow::Result<()> {
    use crate::app_catalog::verify_catalog_envelope;
    use serde_json::json;
    let publisher = key(148);
    let other = key(149);
    let cid = crate::bundle_admission::tests::CID_A;
    let mut payload = json!({
        "schema":"elastos.capsule.catalog/v1", "publisher_did":did(&publisher.verifying_key()),
        "sequence":1, "published_at":123, "entries":[], "revocations":[]
    });
    let sign = |k: &SigningKey, p: &serde_json::Value| {
        crate::signature_envelope::sign_envelope(
            k,
            &serde_json::to_vec(p)?,
            "elastos.capsule.catalog.v1",
        )
    };
    let mut bytes = sign(&publisher, &payload)?;
    verify_catalog_envelope(&bytes)?;
    let mut tampered: crate::signature_envelope::EnvelopeV1 = serde_json::from_slice(&bytes)?;
    tampered.payload_b64.replace_range(..1, "A");
    bytes = serde_json::to_vec(&tampered)?;
    assert!(verify_catalog_envelope(&bytes).is_err());
    assert!(verify_catalog_envelope(&sign(&other, &payload)?).is_err());
    let check = |p: &serde_json::Value| verify_catalog_envelope(&sign(&publisher, p)?);
    payload["sequence"] = json!(0);
    assert!(check(&payload).is_err());
    payload["sequence"] = json!(1);
    payload["revocations"] = json!([withdrawal(&other, cid)]);
    assert!(check(&payload).is_err());
    payload["revocations"] = json!([withdrawal(&publisher, cid), withdrawal(&publisher, cid)]);
    assert!(check(&payload).is_err());
    payload["revocations"] = json!([withdrawal(&publisher, cid)]);
    check(&payload)?;
    payload["revocations"][0]["signatures"][0]["sig"] = json!("bad");
    assert!(check(&payload).is_err());
    payload["revocations"] = json!([]);
    let entry = json!({"name":"notes-app","version":"0.1.0","bundle_cid":cid,
        "bundle_signature_json":String::from_utf8(signed(cid, &publisher))?,
        "archive_path":"notes.tar.gz","archive_sha256":"a".repeat(64),
        "archive_size":12,"requires_cids":[]});
    payload["entries"] = json!([entry, entry]);
    assert!(check(&payload).is_err());
    payload["entries"] = json!([entry]);
    check(&payload)?;
    for (field, bad) in [
        ("version", json!("1")),
        ("bundle_cid", json!("bad")),
        ("archive_sha256", json!("A".repeat(64))),
        ("requires_cids", json!(["bad"])),
        ("extra", json!(true)),
    ] {
        let mut invalid = payload.clone();
        invalid["entries"][0][field] = bad;
        assert!(check(&invalid).is_err(), "{field}");
    }
    payload["schema"] = json!("other");
    assert!(check(&payload).is_err());
    Ok(())
}

#[cfg(unix)]
tokio::task_local! {
    pub(crate) static CATALOG_LOOPBACK: PathBuf;
    /// How long a press on Update in Inbox waits for the end of its load.
    pub(crate) static UPDATE_ANSWER_WAIT: Duration;
}

#[cfg(unix)]
fn catalog_source(data: &Path, did: &str) -> anyhow::Result<crate::sources::TrustedSource> {
    use crate::sources::{save_trusted_sources, TrustedSourcesConfig};
    let mut config = TrustedSourcesConfig::empty();
    config.upsert_source(serde_json::from_value(serde_json::json!({
        "name":"publisher","publisher_dids":[did],
        "publisher_node_id":iroh::SecretKey::from_bytes(&rand::random()).public().to_string()
    }))?);
    save_trusted_sources(data, &config)?;
    Ok(config.sources.remove(0))
}

#[cfg(unix)]
#[tokio::test]
async fn app_catalog_refresh_records_signed_revocation() -> anyhow::Result<()> {
    use crate::api::gateway::{
        gateway_router, provider_lifecycle_for_start_test, test_app_token, GatewayState,
    };
    use crate::{app_catalog, bundle_revocation::load_revocations};
    use serde_json::json;
    let publisher = tempfile::tempdir()?;
    let key = crate::publisher_key::open_publisher_key(publisher.path())?;
    let did = key.did();
    let home = Home::trusting(&[key.signing_key()]).await;
    let data = home.data();
    let cid = stage_notes(&home, key.signing_key(), "0.1.0", &["read"]).await;
    write_approved_publishers_config(&data, &[key.signing_key()]);
    provider_lifecycle_for_start_test(&data, "apps/install", json!({"cid":cid})).await;
    catalog_source(&data, did)?;
    let file =
        elastos_common::localhost::publisher_root_path(publisher.path()).join("app-catalog.json");
    app_catalog::publish_catalog_app(publisher.path(), &home.dir.path().join("source/0.1.0"))?;
    let old = fs::read(&file)?;
    app_catalog::publish_catalog_revocation(publisher.path(), &cid, "Withdrawn")?;
    let router = gateway_router(GatewayState {
        provider_registry: None,
        collaboration_chat_product_port: None,
        collaboration_presence_product_port: None,
        collaboration_discovery_service: None,
        carrier_endpoint: None,
        browser_internet: Default::default(),
        walletconnect: Default::default(),
        identity_manager: Default::default(),
        cache_dir: data.clone(),
        data_dir: data.clone(),
    });
    let grant = &crate::auth::load_auth_state(&data)?.sessions[0].grant;
    let post = |actor| {
        let token = test_app_token(&data, actor, grant).unwrap();
        let request = Request::post("/api/home/catalog/refresh")
            .header("host", "localhost")
            .header("origin", "http://localhost")
            .header("sec-fetch-site", "same-origin")
            .header("referer", "http://localhost/home/")
            .header("x-elastos-home-token", token)
            .header("content-type", "application/json")
            .body(Body::from(
                json!({"publisher_did":did,"source":"publisher"}).to_string(),
            ))
            .unwrap();
        CATALOG_LOOPBACK.scope(publisher.path().to_owned(), router.clone().oneshot(request))
    };
    let current = fs::read(&file)?;
    let response = post("home").await?;
    let records = load_revocations(&data)?;
    assert_eq!(
        response.status(),
        StatusCode::OK,
        "{} revocations",
        records.len()
    );
    let revoked = (did.to_owned(), cid);
    assert!(records.contains_key(&revoked));
    let cursor = data.join("ElastOS/System/Auth/publisher-catalog-cursors.json");
    let saved = fs::read(&cursor)?;
    let next = crate::bundle_admission::tests::CID_A;
    app_catalog::publish_catalog_revocation(publisher.path(), next, "Next")?;
    assert_eq!(post("people").await?.status(), StatusCode::FORBIDDEN);
    let mut forged: crate::signature_envelope::EnvelopeV1 =
        serde_json::from_slice(&fs::read(&file)?)?;
    forged.signatures[0].sig = "00".repeat(64);
    fs::write(&file, serde_json::to_vec(&forged)?)?;
    assert_eq!(post("home").await?.status(), StatusCode::FORBIDDEN);
    assert_eq!(load_revocations(&data)?.len(), 1);
    for stale in [old, [current.as_slice(), b" "].concat()] {
        app_catalog::verify_catalog_envelope(&stale)?;
        fs::write(&file, stale)?;
        assert_eq!(post("home").await?.status(), StatusCode::FORBIDDEN);
        assert_eq!(fs::read(&cursor)?, saved);
        assert!(load_revocations(&data)?.contains_key(&revoked));
    }
    fs::write(&file, current)?;
    fs::write(&cursor, b"{}")?;
    assert_eq!(post("home").await?.status(), StatusCode::FORBIDDEN);
    fs::remove_file(&cursor)?;
    let copy = data.join("copy");
    fs::write(&copy, saved)?;
    std::os::unix::fs::symlink(copy, &cursor)?;
    assert_eq!(post("home").await?.status(), StatusCode::FORBIDDEN);
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn catalog_refresh_body_limit_is_exactly_1024_bytes() -> anyhow::Result<()> {
    let publisher = key(154);
    let home = Home::trusting(&[&publisher]).await;
    let data = home.data();
    let cid = stage_notes(&home, &publisher, "0.1.0", &["read"]).await;
    write_approved_publishers_config(&data, &[&publisher]);
    let router = notes_gateway(&data, &cid).await?;
    let state = crate::auth::load_auth_state(&data)?;
    let token = crate::api::gateway::test_app_token(&data, "home", &state.sessions[0].grant)?;
    let post = |bytes: String| {
        let request = Request::post("/api/home/catalog/refresh")
            .header("host", "localhost")
            .header("origin", "http://localhost")
            .header("sec-fetch-site", "same-origin")
            .header("referer", "http://localhost/home/")
            .header("x-elastos-home-token", &token)
            .header("content-type", "application/json")
            .body(Body::from(bytes))
            .unwrap();
        router.clone().oneshot(request)
    };
    let full = post("x".repeat(1024)).await?;
    assert_ne!(full.status(), StatusCode::PAYLOAD_TOO_LARGE);
    assert_ne!(full.status(), StatusCode::OK);
    let over = post("x".repeat(1025)).await?;
    assert_eq!(over.status(), StatusCode::PAYLOAD_TOO_LARGE);
    Ok(())
}

/// An app of another publisher that brings a helper of its own is refused on
/// every way in, before any of it is stored. Its other apps are updated.
#[cfg(unix)]
#[tokio::test]
async fn an_app_with_a_helper_of_its_own_is_not_installed() -> anyhow::Result<()> {
    use crate::app_catalog::publish_catalog_app;
    use crate::app_install::*;
    use serde_json::json;
    let publisher = tempfile::tempdir()?;
    let remote = publisher.path();
    let key = crate::publisher_key::open_publisher_key(remote)?;
    let home = Home::trusting(&[]).await;
    let data = home.data();
    empty_installed_inventory(&data);
    let source = catalog_source(&data, key.did())?;
    write_approved_publishers_config(&data, &[key.signing_key()]);
    home.runtime
        .configure_capsule_admission(&data, &[], false)
        .await?;
    let bytes = wat::parse_str(include_str!(
        "../../../tests/fixtures/components/v2-resident.wat"
    ))?;
    let app = |name: &str, version: &str, helper: Option<&str>| {
        let mut app: serde_json::Value =
            serde_json::from_str(&v2_manifest(name, json!([]))).unwrap();
        app["version"] = json!(version);
        if let Some(cid) = helper {
            app["requires"] = json!([{"name": "example-provider", "kind": "capsule", "cid": cid}]);
        }
        home.bundle(&format!("{name}-{version}"), &app.to_string(), &bytes)
    };
    for name in ["notes-app", "tasks-app"] {
        let folder = app(name, "0.1.0", None);
        check_folder(&data, &folder)?;
        let cid = home.stage(&folder, key.signing_key()).await;
        install_or_update_staged_app(&home.runtime, &data, &cid).await?;
    }
    let version = |name: &str| {
        let apps = list_installed_apps(&data).unwrap();
        let app = apps.into_iter().find(|app| app.app_name == name).unwrap();
        app.active_version
    };
    let provider = home.bundle("helper", &provider_manifest().to_string(), b"fixture");
    let helper = bundle_cid(&provider)?;
    // Refresh: first the helper is not on this Home, then somebody stored it.
    for next in ["0.2.0", "0.3.0"] {
        let folder = app("notes-app", next, Some(&helper));
        publish_catalog_app(remote, &folder)?;
        publish_catalog_app(remote, &app("tasks-app", next, None))?;
        let refresh = crate::app_catalog_sync::refresh_publisher_catalog(
            &home.runtime,
            &data,
            key.did(),
            [&source],
        );
        let refused = CATALOG_LOOPBACK.scope(remote.to_owned(), refresh).await;
        assert_eq!(refused.unwrap_err().to_string(), NEEDS_HELPER);
        assert!(!home
            .slot_file(&bundle_cid(&folder)?, "capsule.json")
            .exists());
        assert_eq!(
            (version("notes-app"), version("tasks-app")),
            ("0.1.0".into(), next.into())
        );
        home.stage(&provider, key.signing_key()).await;
    }
    // Another app of the list needs the helper, and this update needs that app.
    let middle = app("middle-app", "0.1.0", Some(&helper));
    publish_catalog_app(remote, &middle)?;
    let next = app("notes-app", "0.4.0", Some(&bundle_cid(&middle)?));
    let mut manifest: serde_json::Value =
        serde_json::from_slice(&std::fs::read(next.join("capsule.json"))?)?;
    manifest["requires"][0]["name"] = json!("middle-app");
    std::fs::write(next.join("capsule.json"), manifest.to_string())?;
    publish_catalog_app(remote, &next)?;
    let refresh = crate::app_catalog_sync::refresh_publisher_catalog(
        &home.runtime,
        &data,
        key.did(),
        [&source],
    );
    let refused = CATALOG_LOOPBACK.scope(remote.to_owned(), refresh).await;
    assert_eq!(refused.unwrap_err().to_string(), NEEDS_HELPER);
    for folder in [&middle, &next] {
        let slot = home.slot_file(&bundle_cid(folder)?, "capsule.json");
        assert!(!slot.exists());
    }
    // The viewer of Home's own release is stored as before.
    let documents =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../capsules/documents");
    check_folder(&data, &documents)?;
    let viewer = home.stage(&documents, key.signing_key()).await;
    assert!(home.slot_file(&viewer, "capsule.json").is_file());
    // The terminal says it before it stores the app and before it asks the
    // owner, and Home itself refuses one that is here.
    let folder = app("new-app", "0.1.0", Some(&helper));
    assert_eq!(
        check_folder(&data, &folder).unwrap_err().to_string(),
        NEEDS_HELPER
    );
    let cid = home.stage(&folder, key.signing_key()).await;
    let told = describe_staged_app(&data, &cid).unwrap_err();
    assert_eq!(told.to_string(), NEEDS_HELPER);
    let refused = install_or_update_staged_app(&home.runtime, &data, &cid).await;
    let refused = refused.unwrap_err();
    assert_eq!(told_to_owner(&refused).as_deref(), Some(NEEDS_HELPER));
    // An app further down that is gone from this Home is no helper. The check
    // of its pins says what is missing.
    let needs = |name: &str, needed: &str, cid: &str| {
        let folder = app(name, "0.1.0", Some(cid));
        let file = folder.join("capsule.json");
        let mut app: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        app["requires"][0]["name"] = json!(needed);
        std::fs::write(&file, app.to_string()).unwrap();
        folder
    };
    let base = home
        .stage(&app("base-app", "0.1.0", None), key.signing_key())
        .await;
    let folder = needs("upper-app", "base-app", &base);
    let upper = home.stage(&folder, key.signing_key()).await;
    let folder = needs("top-app", "upper-app", &upper);
    let top = home.stage(&folder, key.signing_key()).await;
    std::fs::remove_dir_all(home.slot_file(&base, "capsule.json").parent().unwrap())?;
    check_folder(&data, &folder)?;
    describe_staged_app(&data, &top)?;
    let refused = install_or_update_staged_app(&home.runtime, &data, &top).await;
    let refused = format!("{:#}", refused.unwrap_err());
    assert!(refused.contains(&base), "{refused}");
    assert_eq!(list_installed_apps(&data)?.len(), 2);
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn app_catalog_refresh_stops_revoked_resident_and_retries_failed_update() -> anyhow::Result<()>
{
    use crate::app_catalog::{publish_catalog_app, publish_catalog_revocation};
    use crate::app_catalog_sync::{refresh_publisher_catalog, RefreshError};
    use serde_json::json;
    let publisher = tempfile::tempdir()?;
    let remote = publisher.path();
    let key = crate::publisher_key::open_publisher_key(remote)?;
    let home = Home::trusting(&[]).await;
    let data = home.data();
    let runtime = &home.runtime;
    let source = catalog_source(&data, key.did())?;
    // On the heap: this test awaits both many times on one thread's stack.
    let refresh = || {
        Box::pin(CATALOG_LOOPBACK.scope(
            remote.to_owned(),
            refresh_publisher_catalog(runtime, &data, key.did(), [&source]),
        ))
    };
    assert_eq!(
        refresh().await.unwrap_err().to_string(),
        "Unapproved publisher"
    );
    write_approved_publishers_config(&data, &[key.signing_key()]);
    runtime
        .configure_capsule_admission(&data, &[], false)
        .await?;
    let old = stage_notes(&home, key.signing_key(), "0.1.0", &["read"]).await;
    crate::app_install::install_or_update_staged_app(runtime, &data, &old).await?;
    let bytes = wat::parse_str(include_str!(
        "../../../tests/fixtures/components/v2-resident.wat"
    ))?;
    let resident = home
        .staged(
            "withdrawn",
            &v2_manifest("withdrawn", json!([])),
            &bytes,
            key.signing_key(),
        )
        .await;
    let start = |cid| {
        Box::pin(runtime.start_resident_by_bundle(
            &data,
            cid,
            Some(crate::resource_bridge::BridgePrincipal::for_test(PERSON)),
        ))
    };
    let (handle, _) = start(&resident).await?;
    wait_capsule_running(runtime, handle.id.as_str()).await;
    let dep = home.bundle("dep", &v2_manifest("dependency", json!([])), &bytes);
    publish_catalog_app(remote, &dep)?;
    let pin = bundle_cid(&dep)?;
    let mut app: serde_json::Value = serde_json::from_str(&v2_manifest("notes-app", json!([])))?;
    app["version"] = json!("0.2.0");
    app["requires"] = json!([{"name":"dependency","kind":"capsule","cid":pin}]);
    let folder = home.bundle("new", &app.to_string(), &bytes);
    let catalog = publish_catalog_app(remote, &folder)?;
    let entry = catalog.entries.last().unwrap();
    publish_catalog_revocation(remote, &resident, "Withdrawn")?;
    let archive =
        elastos_common::localhost::publisher_artifacts_path(remote).join(&entry.archive_path);
    let good = fs::read(&archive)?;
    fs::remove_file(&archive)?;
    assert_eq!(
        refresh().await.unwrap_err().downcast_ref::<RefreshError>(),
        Some(&RefreshError::Download)
    );
    assert_eq!(
        runtime
            .get_capsule(handle.id.as_str())
            .await
            .unwrap()
            .cause
            .as_deref(),
        Some("revoked")
    );
    assert!(crate::bundle_revocation::load_revocations(&data)?
        .contains_key(&(key.did().into(), resident.clone())));
    assert!(matches!(
        start(&resident).await,
        Err(BundleRefusal::Revoked { .. })
    ));
    assert_eq!(notes_summary(&data)["active_cid"], old);
    let (active, _) = start(&old).await?;
    wait_capsule_running(runtime, active.id.as_str()).await;
    runtime.stop_capsule_by_id(active.id.as_str()).await?;
    fs::write(&archive, vec![0; good.len()])?;
    assert_eq!(
        refresh().await.unwrap_err().downcast_ref::<RefreshError>(),
        Some(&RefreshError::Stage)
    );
    assert_eq!(notes_summary(&data)["active_cid"], old);
    fs::write(&archive, good)?;
    assert_eq!(refresh().await?, 3);
    assert!(home.slot_file(&pin, ENTRYPOINT).is_file());
    assert_eq!(notes_summary(&data)["active_cid"], entry.bundle_cid);
    assert_eq!(notes_summary(&data)["version"], "0.2.0");
    Ok(())
}

#[cfg(unix)]
async fn loopback_catalog_source(
    node: &crate::carrier::CarrierNode,
) -> anyhow::Result<crate::sources::TrustedSource> {
    let _ = crate::carrier::tests::wait_for_direct_endpoint_addr(&node.endpoint).await;
    let port = node
        .endpoint
        .bound_sockets()
        .into_iter()
        .find(|socket| socket.is_ipv4())
        .map(|socket| socket.port())
        .ok_or_else(|| anyhow::anyhow!("Carrier node has no IPv4 socket"))?;
    let socket = std::net::SocketAddr::from(([127, 0, 0, 1], port));
    let endpoint =
        iroh::EndpointAddr::from(node.endpoint.id()).with_addrs([iroh::TransportAddr::Ip(socket)]);
    let ticket_json = serde_json::json!({
        "topic": null,
        "endpoints": [endpoint],
    });
    let mut ticket = data_encoding::BASE32_NOPAD.encode(&serde_json::to_vec(&ticket_json)?);
    ticket.make_ascii_lowercase();
    Ok(serde_json::from_value(serde_json::json!({
        "name": "publisher",
        "publisher_node_id": node.endpoint.id().to_string(),
        "connect_ticket": ticket,
    }))?)
}

#[cfg(unix)]
async fn notes_gateway(data: &Path, cid: &str) -> anyhow::Result<axum::Router> {
    use crate::api::gateway::{gateway_router, provider_lifecycle_for_start_test, GatewayState};
    provider_lifecycle_for_start_test(data, "apps/install", serde_json::json!({"cid":cid})).await;
    let mut state = crate::auth::load_auth_state(data)?;
    let mut grant = state.sessions.pop().unwrap().grant;
    grant.apps.extend(["home-desk".into(), "inbox".into()]);
    crate::auth::store_session_grant(data, grant)?;
    fs::create_dir_all(data.join("capsules/home-desk"))?;
    fs::write(
        data.join("capsules/home-desk/capsule.json"),
        include_bytes!("../../../../capsules/home-desk/capsule.json"),
    )?;
    fs::write(
        data.join("capsules/home-desk/home-desk.component.wasm"),
        b"\0asm",
    )?;
    fs::write(
        data.join("components.json"),
        r#"{"external":{"home-desk":{"install_path":"capsules/home-desk","platforms":{}}},"capsules":{},"profiles":{}}"#,
    )?;
    Ok(gateway_router(GatewayState {
        provider_registry: None,
        collaboration_chat_product_port: None,
        collaboration_presence_product_port: None,
        collaboration_discovery_service: None,
        carrier_endpoint: None,
        browser_internet: Default::default(),
        walletconnect: Default::default(),
        identity_manager: Default::default(),
        cache_dir: data.into(),
        data_dir: data.into(),
    }))
}

#[cfg(unix)]
async fn notes_request(
    router: &axum::Router,
    data: &Path,
    actor: &str,
    uri: &str,
    body: serde_json::Value,
) -> anyhow::Result<(StatusCode, serde_json::Value)> {
    let state = crate::auth::load_auth_state(data)?;
    let grant = &state.sessions.last().unwrap().grant;
    let token = crate::api::gateway::test_app_token(data, actor, grant)?;
    let request = Request::builder()
        .method(if body.is_null() { "GET" } else { "POST" })
        .uri(uri)
        .header("host", "localhost");
    let request = if actor == "home" {
        request
            .header("origin", "http://localhost")
            .header("sec-fetch-site", "same-origin")
            .header("referer", "http://localhost/home/")
    } else {
        request.header("origin", "null")
    };
    let request = request
        .header("x-elastos-home-token", token)
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))?;
    let response = router.clone().oneshot(request).await?;
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 65536).await?;
    let body = serde_json::from_slice(&bytes)
        .unwrap_or_else(|_| String::from_utf8_lossy(&bytes).into_owned().into());
    Ok((status, body))
}

#[cfg(unix)]
async fn open_notes(
    router: &axum::Router,
    data: &Path,
) -> anyhow::Result<(StatusCode, serde_json::Value)> {
    let uri = "/api/capsules/interfaces/invoke";
    let body = serde_json::json!({
        "request_id":"notes-open","capsule":"home-desk","interface":"elastos.shell.gui",
        "method":"capsule.open","input":{"target":"notes-app"}
    });
    notes_request(router, data, "home-desk", uri, body).await
}

#[cfg(unix)]
#[tokio::test]
async fn launch_http_names_the_missing_pinned_dependency() -> anyhow::Result<()> {
    let publisher = key(151);
    let server = ServerHome::trusting(&publisher).await;
    let data = server.bridge.data();
    let _sign_ins = sign_ins_of(&data);
    empty_installed_inventory(&data);
    let charts = server
        .bridge
        .staged_bytes(
            "charts",
            &manifest("charts"),
            &quiet_component(),
            &publisher,
        )
        .await;
    let mut app: serde_json::Value =
        serde_json::from_str(&v2_manifest("notes-app", serde_json::json!([])))?;
    app["requires"] = serde_json::json!([{"name":"charts","kind":"capsule","cid":charts}]);
    let bytes = wat::parse_str(include_str!(
        "../../../tests/fixtures/components/v2-resident.wat"
    ))?;
    let cid = server
        .bridge
        .staged_bytes("notes", &app.to_string(), &bytes, &publisher)
        .await;
    write_approved_publishers_config(&data, &[&publisher]);
    crate::api::gateway::provider_lifecycle_for_start_test(
        &data,
        "apps/install",
        serde_json::json!({"cid":cid}),
    )
    .await;
    let actor = format!("bundle:{cid}");
    let mut grant = crate::auth::load_auth_state(&data)?
        .sessions
        .pop()
        .unwrap()
        .grant;
    grant.apps.push(actor.clone());
    crate::auth::store_session_grant(&data, grant.clone())?;
    let token = crate::api::gateway::test_app_token(&data, &actor, &grant)?;
    fs::rename(
        bundle_slot(&data, &charts.parse().unwrap()),
        data.join("held-charts"),
    )?;
    let request = serde_json::json!({"bundle_cid": cid, "launch_grant": token}).to_string();
    let (status, body) = server.call("POST", "/api/capsules", Some(&request)).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&body)?,
        serde_json::json!({
            "code":"bundle_missing", "error":"This app needs charts. Get charts again from the publisher, then try again."
        })
    );
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn home_refuses_revoked_installed_app() -> anyhow::Result<()> {
    let publisher = key(151);
    let home = Home::trusting(&[&publisher]).await;
    let data = home.data();
    let cid = stage_notes(&home, &publisher, "0.1.0", &["read"]).await;
    write_approved_publishers_config(&data, &[&publisher]);
    crate::app_install::install_or_update_staged_app(&home.runtime, &data, &cid).await?;
    let router = notes_gateway(&data, &cid).await?;
    record_revocations(&data, &[withdrawal(&publisher, &cid)])?;
    let (status, body) = open_notes(&router, &data).await?;
    let row = notes_summary(&data);
    assert_eq!(row["launchable"], false);
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["code"], "bundle_revoked", "{body}");
    assert_eq!(body["message"], "Revoked by publisher: Withdrawn");
    assert_eq!(row["description"], body["message"]);
    let mut state = crate::auth::load_auth_state(&data)?;
    let mut grant = state.sessions.pop().unwrap().grant;
    if !grant.apps.iter().any(|app| app == "home") {
        grant.apps.push("home".into());
        crate::auth::store_session_grant(&data, grant.clone())?;
    }
    let token = crate::api::gateway::test_app_token(&data, "home", &grant)?;
    let request = Request::builder()
        .method("POST")
        .uri("/api/apps/home/launch")
        .header("host", "localhost")
        .header("origin", "http://localhost")
        .header("sec-fetch-site", "same-origin")
        .header("referer", "http://localhost/home/")
        .header("x-elastos-home-token", token)
        .header("content-type", "application/json")
        .body(Body::from(
            serde_json::json!({"target":"notes-app"}).to_string(),
        ))?;
    let response = router.oneshot(request).await?;
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 65536).await?;
    let launch: serde_json::Value = serde_json::from_slice(&bytes)
        .unwrap_or_else(|_| String::from_utf8_lossy(&bytes).into_owned().into());
    assert_eq!(status, StatusCode::FORBIDDEN, "{launch}");
    assert_eq!(launch["code"], "bundle_revoked", "{launch}");
    Ok(())
}

#[cfg(unix)]
tokio::task_local! { pub(crate) static APP_RUNTIME: (axum::Router,String); }

#[cfg(unix)]
#[tokio::test]
async fn home_launches_only_the_active_installed_app() -> anyhow::Result<()> {
    let publisher = key(152);
    let server = ServerHome::trusting(&publisher).await;
    let home = Home {
        runtime: server.bridge.runtime,
        dir: Arc::new(server.bridge.dir),
        calls: Default::default(),
    };
    let data = home.data();
    let sign_ins = sign_ins_of(&data);
    let cid = stage_notes(&home, &publisher, "0.1.0", &["read"]).await;
    let next = stage_notes(&home, &publisher, "0.2.0", &["read"]).await;
    write_approved_publishers_config(&data, &[&publisher]);
    let router = notes_gateway(&data, &cid).await?;
    let transport = (server.app, server.shell_token);
    let open = || APP_RUNTIME.scope(transport.clone(), open_notes(&router, &data));
    for expected in [&cid, &next] {
        crate::app_install::install_or_update_staged_app(&home.runtime, &data, expected).await?;
        let (status, body) = open().await?;
        assert_eq!(status, StatusCode::OK, "{body}");
        let id = body["output"]["capsule_id"].as_str().unwrap();
        wait_capsule_running(&home.runtime, id).await;
        let running = home.runtime.get_capsule(id).await.unwrap();
        assert_eq!(running.bundle_cid.as_ref(), Some(expected));
        home.runtime.stop_capsule_by_id(id).await?;
    }
    let wide = stage_notes(&home, &publisher, "0.3.0", &["read", "write"]).await;
    let stage = || crate::app_install::install_or_update_staged_app(&home.runtime, &data, &wide);
    let inbox = |uri, body| notes_request(&router, &data, "inbox", uri, body);
    let decide = |verb: &str| {
        let action_id = format!("app-update-{verb}:{wide}");
        let body = serde_json::json!({ "action_id": action_id });
        inbox("/api/apps/inbox/actions", body)
    };
    stage().await?;
    let (status, body) = inbox("/api/apps/inbox/summary", serde_json::Value::Null).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let cards = body["notifications"]["entries"].as_array().unwrap();
    let approve = format!("app-update-approve:{wide}");
    assert!(
        cards.iter().any(|c| c["action_ref"]["action_id"] == approve
            && c["body"].as_str().unwrap().contains("Write personal files")),
        "{body}"
    );
    assert_eq!(notes_summary(&data)["active_cid"], next);
    assert_eq!(decide("deny").await?.0, StatusCode::OK);
    assert_eq!(notes_summary(&data)["update_pending"], false);
    assert_ne!(decide("approve").await?.0, StatusCode::OK);
    assert_eq!(stage().await?.active_cid, next);
    let (status, body) = decide("approve").await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(notes_summary(&data)["active_cid"], wide);
    // Without the person's Home, this fixture's Runtime reads trust from its own
    // root. Home still sees a launchable app.
    drop(sign_ins);
    record_revocations(home.dir.path(), &[withdrawal(&publisher, &wide)])?;
    assert_eq!(notes_summary(&data)["launchable"], true);
    let (status, body) = open().await?;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["code"], "bundle_revoked");
    assert_eq!(body["message"], "Revoked by publisher: Withdrawn");
    Ok(())
}

#[cfg(unix)]
pub(crate) async fn stage_wallet_app_update(data: &Path) -> anyhow::Result<(String, String)> {
    let publisher = key(153);
    let home = Home::trusting(&[&publisher]).await;
    let old = stage_notes(&home, &publisher, "0.1.0", &["read"]).await;
    let wide = stage_notes(&home, &publisher, "0.2.0", &["read", "write"]).await;
    fs::rename(home.data().join("capsules"), data.join("capsules"))?;
    write_approved_publishers_config(data, &[&publisher]);
    Ok((old, wide))
}

/// The apps' Runtime of these tests has a folder of its own, like that of an
/// installed Home. It looks for the sign-ins that opened its apps in the
/// person's Home as long as this is held. An app whose sign-in is not there
/// ends soon.
#[cfg(unix)]
fn sign_ins_of(home: &Path) -> Box<dyn std::any::Any> {
    Box::new(crate::api::gateway::set_test_home_launch_auth_data_dir(
        home,
    ))
}

#[cfg(unix)]
async fn launch_notes(
    router: &axum::Router,
    data: &Path,
) -> anyhow::Result<(StatusCode, serde_json::Value)> {
    notes_request(
        router,
        data,
        "home",
        "/api/apps/home/launch",
        serde_json::json!({"target":"notes-app"}),
    )
    .await
}

/// An app that a person opens from Home's desktop is theirs at once, so what
/// they allow it in Inbox (its messages) holds for it.
#[cfg(unix)]
#[tokio::test]
async fn an_app_opened_from_the_desktop_belongs_to_who_opened_it() -> anyhow::Result<()> {
    use crate::api::home_door::{host, opened_by};
    let publisher = key(155);
    let server = ServerHome::trusting(&publisher).await;
    let home = Home {
        runtime: server.bridge.runtime,
        dir: Arc::new(server.bridge.dir),
        calls: Default::default(),
    };
    let data = home.data();
    let _sign_ins = sign_ins_of(&data);
    let cid = stage_notes(&home, &publisher, "0.1.0", &["read"]).await;
    write_approved_publishers_config(&data, &[&publisher]);
    let router = notes_gateway(&data, &cid).await?;
    // The Runtime's own folder is there, as Home makes it before a start.
    fs::create_dir_all(home.dir.path().join("runtime-data"))?;
    let state = crate::auth::load_auth_state(&data)?;
    let person = state.sessions.last().unwrap().grant.principal_id.clone();
    let _hosted = host(
        &data,
        Arc::new(elastos_runtime::provider::ProviderRegistry::new()),
    );
    let (status, body) = APP_RUNTIME
        .scope(
            (server.app, server.shell_token),
            launch_notes(&router, &data),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let id = body["capsule_id"]
        .as_str()
        .unwrap_or_else(|| panic!("{body}"));
    assert!(opened_by(&data, id, &person), "{body}");
    assert!(!opened_by(&data, id, "person:local:other"));
    home.runtime.stop_capsule_by_id(id).await?;
    Ok(())
}

/// A person's Home whose apps run in `component`, with the notes app installed.
#[cfg(all(
    unix,
    not(elastos_unsupported_os_check),
    any(target_os = "macos", target_os = "linux"),
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
struct NotesHome {
    home: Home,
    cid: String,
    router: axum::Router,
    runtime_api: (axum::Router, String),
    _sign_ins: Box<dyn std::any::Any>,
}

#[cfg(all(
    unix,
    not(elastos_unsupported_os_check),
    any(target_os = "macos", target_os = "linux"),
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
impl NotesHome {
    async fn running(publisher: &SigningKey, component: ComponentProvider) -> anyhow::Result<Self> {
        let server = ServerHome::running(publisher, component).await;
        let home = Home {
            runtime: server.bridge.runtime,
            dir: Arc::new(server.bridge.dir),
            calls: Default::default(),
        };
        let data = home.data();
        let cid = stage_notes(&home, publisher, "0.1.0", &["read"]).await;
        write_approved_publishers_config(&data, &[publisher]);
        Ok(Self {
            router: notes_gateway(&data, &cid).await?,
            home,
            cid,
            runtime_api: (server.app, server.shell_token),
            _sign_ins: sign_ins_of(&data),
        })
    }

    /// The person presses the app's icon. The answer of Home's page.
    async fn press(&self) -> serde_json::Value {
        let data = self.home.data();
        let press = launch_notes(&self.router, &data);
        let press = APP_RUNTIME.scope(self.runtime_api.clone(), press);
        let (status, body) = Box::pin(press).await.unwrap();
        assert_eq!(status, StatusCode::OK, "{body}");
        body
    }

    /// How many starts of an app the event record names.
    async fn recorded(&self) -> usize {
        let (api, shell) = &self.runtime_api;
        let uri = "/api/audit?type=capsule_launch&limit=100";
        let (status, text) = http(api, shell, "GET", uri, None, None).await;
        assert_eq!(status, StatusCode::OK, "{text}");
        let body: serde_json::Value = serde_json::from_str(&text).unwrap();
        body["events"].as_array().unwrap().len()
    }

    /// Another person opens the same app.
    async fn opened_by(&self, person: &str) -> String {
        let person = crate::resource_bridge::BridgePrincipal::for_test(person);
        let data = self.home.data();
        let start = (self.home.runtime).start_resident_by_bundle(&data, &self.cid, Some(person));
        Box::pin(start).await.unwrap().0.id.0
    }
}

/// A person opens an installed app, closes its panel and opens it again, many
/// times. Each time they get the one copy that runs, also when two of the
/// first openings come together and whatever windows the app declares. Another
/// person gets a copy of their own.
#[cfg(all(
    unix,
    not(elastos_unsupported_os_check),
    any(target_os = "macos", target_os = "linux"),
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
#[tokio::test]
async fn an_installed_app_opened_again_is_the_copy_that_runs() -> anyhow::Result<()> {
    let free = Arc::new(tokio::sync::Semaphore::new(20));
    let workers = crate::worker_load_installed_tests::workers_that_wait(free.clone(), true);
    let notes = NotesHome::running(&key(161), workers).await?;
    let id = |body: serde_json::Value| {
        assert_eq!(body["launch_status"], "launched", "{body}");
        body["capsule_id"].as_str().unwrap().to_string()
    };
    let (first, second) = tokio::join!(notes.press(), notes.press());
    let first = id(first);
    assert_eq!(id(second), first, "two openings at the same time");
    for _ in 2..17 {
        assert_eq!(id(notes.press().await), first);
    }
    wait_capsule_running(&notes.home.runtime, &first).await;
    assert_eq!(notes.home.runtime.list_capsules().await.len(), 1);
    assert_eq!(free.available_permits(), 19, "one process was started");
    let other = notes.opened_by("person:local:other").await;
    wait_capsule_running(&notes.home.runtime, &other).await;
    assert_ne!(other, first);
    assert_eq!(id(notes.press().await), first);
    assert_eq!(notes.home.runtime.list_capsules().await.len(), 2);
    Ok(())
}

/// Home says that an installed app is open once it runs. One that does not
/// start is a failed launch: nothing of it stays, and the event record does not
/// name it. A cause that Home's page has words for reaches the page.
#[cfg(all(
    unix,
    not(elastos_unsupported_os_check),
    any(target_os = "macos", target_os = "linux"),
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
#[tokio::test]
async fn home_answers_for_an_installed_app_when_it_runs_or_failed() -> anyhow::Result<()> {
    use crate::worker_load_installed_tests::workers_that_wait;
    for compiles in [false, true] {
        let told = Arc::new(tokio::sync::Semaphore::new(0));
        let workers = workers_that_wait(told.clone(), compiles);
        let notes = NotesHome::running(&key(163), workers).await?;
        let runtime = &notes.home.runtime;
        let mut answer = Box::pin(notes.press());
        let listed = async {
            while runtime.list_capsules().await.is_empty() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        };
        tokio::select! {
            early = &mut answer => panic!("nothing is known yet: {early}"),
            listed = tokio::time::timeout(Duration::from_secs(20), listed) => listed?,
        }
        let soon = Duration::from_millis(200);
        let early = tokio::time::timeout(soon, &mut answer).await;
        assert!(early.is_err(), "nothing is known yet: {early:?}");
        assert_eq!(runtime.list_capsules().await[0].status, "starting");
        assert_eq!(notes.recorded().await, 0);
        told.add_permits(1);
        let body = answer.await;
        if !compiles {
            assert_eq!(body["launch_status"], "failed", "{body}");
            assert_eq!(body["launch_detail"], "Runtime could not start this app.");
            assert!(runtime.list_capsules().await.is_empty());
            assert_eq!(notes.recorded().await, 0);
            continue;
        }
        assert_eq!(body["launch_status"], "launched", "{body}");
        let id = body["capsule_id"].as_str().unwrap();
        assert_eq!(runtime.get_capsule(id).await.unwrap().status, "running");
        assert_eq!(notes.press().await["capsule_id"], id);
        assert_eq!(notes.recorded().await, 1, "one start, opened twice");

        // Other people's apps fill the Home, and this person's own one ended.
        // The processes of this test never let their apps rest, so no place comes free.
        runtime.stop_capsule_by_id(id).await?;
        told.add_permits(16);
        for number in 0..16 {
            let other = notes.opened_by(&format!("person:local:{number}")).await;
            wait_capsule_running(runtime, &other).await;
        }
        let body = notes.press().await;
        assert_eq!(body["launch_status"], "failed", "{body}");
        assert_eq!(body["launch_detail"], "v2 places are busy");
        let live = runtime.list_capsules().await;
        let live = live.iter().filter(|app| app.ended_at.is_none());
        assert_eq!(live.count(), 16);
        assert_eq!(notes.recorded().await, 1);
    }
    Ok(())
}

/// Somebody who closes the browser closes no app, and an app at rest loses
/// nothing. Only when a person has as many open as this Home keeps for one, an
/// app that nobody looks at any more makes room: soon for the person whose app
/// it is, and after an hour for others. One that is looked at never does.
#[cfg(all(
    unix,
    not(elastos_unsupported_os_check),
    any(target_os = "macos", target_os = "linux"),
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
#[tokio::test]
async fn an_app_that_nobody_looks_at_makes_room_in_a_full_home() -> anyhow::Result<()> {
    use crate::worker_load_installed_tests::workers_that_wait;
    let minutes = |count: u64| Duration::from_secs(count * 60);
    let publisher = key(164);
    let told = Arc::new(tokio::sync::Semaphore::new(64));
    let notes = NotesHome::running(&publisher, workers_that_wait(told, true)).await?;
    let runtime = &notes.home.runtime;
    let ended = |id: String| async move { runtime.get_capsule(&id).await.unwrap().ended_at };
    let live = || async {
        let all = runtime.list_capsules().await;
        all.iter().filter(|app| app.ended_at.is_none()).count()
    };
    let body = notes.press().await;
    let own = body["capsule_id"].as_str().unwrap().to_string();
    let theirs = notes.opened_by("person:local:other").await;
    wait_capsule_running(runtime, &theirs).await;
    let left = |ago| runtime.left_alone_for_test(&theirs, "person:local:other", ago);
    let data = notes.home.data();
    let grant = (crate::auth::load_auth_state(&data)?.sessions)
        .pop()
        .unwrap()
        .grant;
    let who = grant.principal_id.clone();
    let another = stage_other_app(&notes.home, &publisher).await;
    let open = || async {
        let who = crate::resource_bridge::BridgePrincipal::for_test_signed_in(
            &who,
            &grant.session_id,
            &grant.grant_id,
        );
        let start = runtime.start_resident_by_bundle(&data, &another, Some(who));
        let id = Box::pin(start).await.unwrap().0.id.0;
        wait_capsule_started(runtime, &id).await
    };
    let rests = |count| runtime.rest_for_test(&who, count);
    let refused =
        |app: crate::runtime::RunningCapsuleInfo| app.cause.unwrap().contains("v2 person share");

    // With 58 at rest this person has as many as Home keeps beside the app of
    // somebody else.
    runtime.left_alone_for_test(&own, &who, minutes(1));
    rests(58);
    left(minutes(59));
    assert!(refused(open().await));
    left(minutes(61));
    let opened = open().await;
    assert_eq!(opened.status, "running");
    assert!(ended(theirs.clone()).await.is_some());
    assert!(
        ended(own.clone()).await.is_none(),
        "one that was seen a minute ago stays"
    );
    assert_eq!(live().await, 2, "one place is enough");

    // The same person has as many of their own.
    runtime.stop_capsule_by_id(&opened.id).await?;
    rests(1);
    assert!(refused(open().await));
    runtime.left_alone_for_test(&own, &who, minutes(3));
    crate::api::routes::resident_frame_body(runtime, Some(&own), &who).await;
    assert!(refused(open().await), "its page asked just now");
    runtime.left_alone_for_test(&own, &who, minutes(3));
    assert_eq!(open().await.status, "running");
    let gone = runtime.get_capsule(&own).await.unwrap();
    assert!(gone.ended_at.is_some());
    assert!(gone.cause.unwrap().contains("another app needed its place"));
    assert_eq!(live().await, 1);
    Ok(())
}

/// Has one message for a person's apps, once it arrived.
#[cfg(all(unix, not(elastos_unsupported_os_check)))]
#[derive(Default)]
struct OneMessage(std::sync::atomic::AtomicBool);

#[cfg(all(unix, not(elastos_unsupported_os_check)))]
#[async_trait::async_trait]
impl elastos_runtime::provider::Provider for OneMessage {
    async fn handle(
        &self,
        _: elastos_runtime::provider::ResourceRequest,
    ) -> Result<elastos_runtime::provider::ResourceResponse, elastos_runtime::provider::ProviderError>
    {
        unreachable!("an app's message call is a raw request")
    }

    fn schemes(&self) -> Vec<&'static str> {
        vec!["elastos"]
    }

    fn name(&self) -> &'static str {
        "one-message"
    }

    async fn send_raw(
        &self,
        _: &serde_json::Value,
    ) -> Result<serde_json::Value, elastos_runtime::provider::ProviderError> {
        let here = self.0.swap(false, std::sync::atomic::Ordering::SeqCst);
        Ok(match here {
            true => serde_json::json!({"status": "ok", "data": {
                "kind": "received", "message_id": "m-1", "from": "did:key:zfriend",
                "body": "See you at noon", "attachments": [],
            }}),
            false => serde_json::json!({"status": "empty"}),
        })
    }
}

/// A person lets an app read their messages and closes its panel. A message
/// comes. The app that still runs takes it, and whoever opens the app again
/// finds the message there.
#[cfg(all(unix, not(elastos_unsupported_os_check)))]
#[tokio::test]
async fn a_message_that_came_while_an_app_was_closed_is_in_the_app_that_opens() {
    let publisher = key(162);
    let home = RealBridge::trusting(&[&publisher]).await;
    let message = Arc::new(OneMessage::default());
    let registered = home
        .registry
        .register_sub_provider("collaboration-direct", message.clone());
    registered.await.unwrap();
    let data = home.data();
    empty_installed_inventory(&data);
    write_approved_publishers_config(&data, &[&publisher]);
    let mut app = modular_manifest();
    app["name"] = "mail".into();
    app["asks"] = serde_json::json!([
        {"resource": "elastos://messaging/inbox/next_event", "actions": ["message"]}
    ]);
    for pin in ["elastos:ui@0.2", "elastos:messaging@0.1"] {
        app["wit_interfaces"][pin] = elastos_common::earlier_wit_interface_sha256(pin)
            .unwrap()
            .into();
    }
    let bytes = crate::wire_u15_messaging_tests::live_two_homes::receiver_component_bytes();
    let cid = home
        .staged_bytes("mail", &app.to_string(), &bytes, &publisher)
        .await;
    // The install check of a test build knows only apps of the one fixed world.
    let listed = crate::app_install::InstalledAppRecord {
        publisher_did: did(&publisher.verifying_key()),
        app_name: "mail".into(),
        active_cid: cid.clone(),
        active_version: "0.1.0".into(),
        wit_interfaces: None,
        access: None,
        approved_asks: Vec::new(),
        previous_cid: None,
        pending_update: None,
        declined_cid: None,
        publisher_ticket: None,
        install_number: 0,
        updated_at: 0,
    };
    crate::app_install::list_app_for_test(&data, listed).unwrap();
    // Only somebody with an identity can be asked for their messages.
    let profile = "did:key:profile";
    let open = || async {
        let person = crate::resource_bridge::BridgePrincipal::for_test_with_did(PERSON, profile);
        let start = (home.runtime).start_resident_by_bundle(&data, &cid, Some(person));
        Box::pin(start).await.unwrap().0.id.0
    };
    let guests = home.runtime.component_guests().unwrap();
    let shows_it = async |id: &str| {
        let frame = guests.read_v2_frame(Some(PERSON), id).await;
        frame.is_some_and(|frame| format!("{:?}", frame.nodes).contains("See you at noon"))
    };
    let soon = Duration::from_secs(10);
    let first = open().await;
    let ask = async {
        loop {
            if let Some(ask) = home.pending.list_pending().await.into_iter().next() {
                break ask;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    let ask = tokio::time::timeout(soon, ask).await.expect("it asks");
    let token = home.capabilities.grant_for_principal_did(
        ask.session_id.as_str(),
        Some(profile.into()),
        ask.resource.clone(),
        ask.action,
        TokenConstraints::default(),
        None,
    );
    (home.pending)
        .grant_request(ask.id.as_str(), token, GrantDuration::Session)
        .await
        .unwrap();
    // Closing the panel is only the page's business. The app runs on.
    message.0.store(true, std::sync::atomic::Ordering::SeqCst);
    let taken = async {
        while !shows_it(&first).await {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    tokio::time::timeout(soon, taken)
        .await
        .expect("it is taken");
    let again = open().await;
    assert!(shows_it(&again).await, "the message is not in this app");
    assert_eq!(again, first);
}

#[cfg(unix)]
#[tokio::test]
async fn home_launch_reports_revocation() -> anyhow::Result<()> {
    let publisher = key(154);
    let server = ServerHome::trusting(&publisher).await;
    let home = Home {
        runtime: server.bridge.runtime,
        dir: Arc::new(server.bridge.dir),
        calls: Default::default(),
    };
    let data = home.data();
    let _sign_ins = sign_ins_of(&data);
    let cid = stage_notes(&home, &publisher, "0.1.0", &["read"]).await;
    write_approved_publishers_config(&data, &[&publisher]);
    let router = notes_gateway(&data, &cid).await?;
    let (status, body) = APP_RUNTIME
        .scope(
            (server.app, server.shell_token),
            launch_notes(&router, &data),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["launch_status"], "launched", "{body}");
    let id = body["capsule_id"].as_str().unwrap();
    wait_capsule_running(&home.runtime, id).await;
    assert_eq!(
        home.runtime
            .get_capsule(id)
            .await
            .unwrap()
            .bundle_cid
            .as_ref(),
        Some(&cid)
    );
    home.runtime.stop_capsule_by_id(id).await?;
    record_revocations(&data, &[withdrawal(&publisher, &cid)])?;
    let (status, body) = launch_notes(&router, &data).await?;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["code"], "bundle_revoked", "{body}");
    assert_eq!(body["error"], "Revoked by publisher: Withdrawn");
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn home_launch_refuses_ambiguous_app_name() -> anyhow::Result<()> {
    let (one, two) = (key(155), key(156));
    let home = Home::trusting(&[&one, &two]).await;
    let data = home.data();
    let first = stage_notes(&home, &one, "0.1.0", &["read"]).await;
    let other = stage_notes(&home, &two, "0.2.0", &["read"]).await;
    write_approved_publishers_config(&data, &[&one, &two]);
    let router = notes_gateway(&data, &first).await?;
    // Home takes no second one of this name.
    let refused =
        crate::app_install::install_or_update_staged_app(&home.runtime, &data, &other).await;
    assert_eq!(
        refused.unwrap_err().to_string(),
        crate::app_install::NAME_TAKEN
    );
    // An older list can still hold two.
    let mut namesake = crate::app_install::list_installed_apps(&data)?.remove(0);
    namesake.publisher_did = crate::bundle_admission::tests::did(&two.verifying_key());
    namesake.active_cid = other;
    crate::app_install::list_app_for_test(&data, namesake)?;
    let (status, body) = launch_notes(&router, &data).await?;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(
        body,
        serde_json::json!({"code":"app_name_conflict","error":"More than one app has this name."})
    );
    Ok(())
}

/// The three digests Home compares before it reuses a managed runtime.
/// Empty digests fail that check: Home deletes the coordinates, signals the
/// child, and never sends the launch.
#[cfg(unix)]
fn home_runtime_reuse_fingerprint(data_dir: &Path) -> anyhow::Result<(String, String, String)> {
    let admitted = crate::binaries::checked_running_runtime(data_dir)?;
    let signed_sha = admitted.signed_checksum().ok().map(|checksum| {
        checksum
            .strip_prefix("sha256:")
            .unwrap_or(checksum)
            .to_string()
    });
    let binary_sha256 = crate::runtime_control::reuse_binary_sha256(signed_sha.as_deref())?;
    let (_, signer_did) = elastos_identity::load_or_create_did(data_dir)?;
    let policy_sha256 = crate::runtime_control::managed_runtime_policy_sha256(
        data_dir,
        crate::runtime_control::managed_home_allow_resources(),
        &signer_did,
    )?;
    Ok((
        binary_sha256,
        policy_sha256,
        crate::runtime_control::managed_runtime_dependency_sha256(),
    ))
}

#[cfg(unix)]
async fn wait_for_child_runtime(api_url: &str, attach_secret: &str) -> anyhow::Result<()> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(1))
        .build()?;
    let health = format!("{api_url}/api/health");
    let attach = format!("{api_url}/api/auth/attach");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        let version_matches = match client.get(&health).send().await {
            Ok(response) if response.status().is_success() => response
                .json::<serde_json::Value>()
                .await
                .ok()
                .is_some_and(|body| body["version"] == env!("ELASTOS_VERSION")),
            _ => false,
        };
        let attached = client
            .post(&attach)
            .json(&serde_json::json!({
                "secret": attach_secret,
                "scope": "client",
            }))
            .send()
            .await
            .ok()
            .is_some_and(|response| response.status().is_success());
        if version_matches && attached {
            return Ok(());
        }
        anyhow::ensure!(
            tokio::time::Instant::now() < deadline,
            "managed Runtime did not accept health and attach"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[cfg(unix)]
#[tokio::test]
async fn home_launches_installed_app_over_managed_runtime_http() -> anyhow::Result<()> {
    use crate::api::gateway::{
        HOME_LAUNCH_TRUSTED_AUTH_DATA_DIR_ENV, HOME_LAUNCH_TRUSTED_SIGNER_DID_ENV,
    };
    use crate::runtime_control::{
        home_runtime_coord_path, read_runtime_coords, write_runtime_coords, RuntimeCoords,
        RUNTIME_KIND_MANAGED_HOME,
    };
    const CHILD: &str = "ELASTOS_TEST_NOTES_RUNTIME";
    const STOP: &str = "managed-runtime-http-proof.stop";
    let publisher = key(157);
    if std::env::var_os(CHILD).is_some() {
        let parent =
            PathBuf::from(std::env::var_os(HOME_LAUNCH_TRUSTED_AUTH_DATA_DIR_ENV).unwrap());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let bridge = RealBridge::trusting(&[&publisher]).await;
        let (binary_sha256, policy_sha256, dependency_sha256) =
            home_runtime_reuse_fingerprint(&parent)?;
        let coords = RuntimeCoords {
            api_url: format!("http://{}", listener.local_addr()?),
            attach_secret: crate::auth::random_secret_hex(),
            pid: std::process::id(),
            runtime_kind: RUNTIME_KIND_MANAGED_HOME.into(),
            binary_sha256,
            policy_sha256,
            dependency_sha256,
            generation: String::new(),
            process_start: String::new(),
            home_url: String::new(),
        };
        let app = crate::api::server::tests::test_server(
            bridge.runtime.clone(),
            Arc::new(SessionRegistry::new(
                bridge.capabilities.audit_log().clone(),
            )),
            bridge.capabilities.clone(),
            bridge.store.clone(),
            bridge.pending.clone(),
            Some(bridge.data()),
            Some(coords.attach_secret.clone()),
        );
        // A production start lock would make Home a waiter and skip the
        // fingerprint check. This file only tells the child to exit.
        let stop = parent.join(STOP);
        fs::File::create_new(&stop)?;
        let api_url = coords.api_url.clone();
        let attach_secret = coords.attach_secret.clone();
        let server = tokio::spawn(async move {
            axum::serve(listener, app)
                .with_graceful_shutdown(async move {
                    while stop.exists() {
                        tokio::time::sleep(Duration::from_millis(20)).await;
                    }
                })
                .await
        });
        wait_for_child_runtime(&api_url, &attach_secret).await?;
        write_runtime_coords(&home_runtime_coord_path(&parent), &coords)?;
        server.await??;
        return Ok(());
    }

    let home = Home::trusting(&[&publisher]).await;
    let data = home.data();
    let cid = stage_notes(&home, &publisher, "0.1.0", &["read"]).await;
    write_approved_publishers_config(&data, &[&publisher]);
    let router = notes_gateway(&data, &cid).await?;
    let config = data.join("config.toml");
    fs::write(
        &config,
        format!("dev_mode = true\n{}", fs::read_to_string(&config)?),
    )?;
    let (_, did) = elastos_identity::load_or_create_did(&data)?;
    let mut child = tokio::process::Command::new(std::env::current_exe()?)
        .args([
            "--exact",
            "bundle_start_tests::home_launches_installed_app_over_managed_runtime_http",
        ])
        .env(CHILD, "1")
        .env(HOME_LAUNCH_TRUSTED_AUTH_DATA_DIR_ENV, &data)
        .env(HOME_LAUNCH_TRUSTED_SIGNER_DID_ENV, did)
        .kill_on_drop(true)
        .spawn()?;
    let child_pid = child.id().unwrap_or(0);
    tokio::time::timeout(Duration::from_secs(120), async {
        while !home_runtime_coord_path(&data).exists() {
            anyhow::ensure!(child.try_wait()?.is_none(), "Runtime exited before startup");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        anyhow::ensure!(
            !data.join("managed-runtime-start.lock").exists(),
            "the production start lock would skip the fingerprint check"
        );
        let (status, body) = launch_notes(&router, &data).await?;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["launch_status"], "launched", "{body}");
        let id = body["capsule_id"].as_str().unwrap();
        let live = read_runtime_coords(&home_runtime_coord_path(&data))
            .await
            .ok_or_else(|| anyhow::anyhow!("Home dropped the Runtime before the HTTP launch"))?;
        anyhow::ensure!(
            live.pid == child_pid,
            "Home replaced the Runtime before the HTTP launch"
        );
        let (binary_sha256, policy_sha256, dependency_sha256) =
            home_runtime_reuse_fingerprint(&data)?;
        anyhow::ensure!(
            live.binary_sha256 == binary_sha256,
            "binary fingerprint stored {} expected {binary_sha256}",
            live.binary_sha256
        );
        anyhow::ensure!(
            live.policy_sha256 == policy_sha256,
            "policy fingerprint stored {} expected {policy_sha256}",
            live.policy_sha256
        );
        anyhow::ensure!(
            live.dependency_sha256 == dependency_sha256,
            "dependency fingerprint stored {} expected {dependency_sha256}",
            live.dependency_sha256
        );
        let stopped =
            crate::api::gateway::record_home_revocations(&data, &[withdrawal(&publisher, &cid)])
                .await?;
        assert_eq!(stopped, [id]);
        fs::remove_file(data.join(STOP))?;
        anyhow::ensure!(
            child.wait().await?.success(),
            "Runtime did not exit cleanly"
        );
        Ok::<_, anyhow::Error>(())
    })
    .await
    .map_err(|_| anyhow::anyhow!("managed Runtime launch timed out"))??;
    let (status, body) = launch_notes(&router, &data).await?;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["code"], "bundle_revoked", "{body}");
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn catalog_refresh_refuses_a_base_key_home_has_not_approved() -> anyhow::Result<()> {
    use crate::app_catalog::{publish_catalog_app, verify_catalog_envelope};
    use crate::app_catalog_sync::refresh_publisher_catalog;
    let remote = tempfile::tempdir()?;
    let publisher = crate::publisher_key::open_publisher_key(remote.path())?;
    let signing = publisher.signing_key();
    let home = Home::trusting(&[signing]).await;
    let data = home.data();
    {
        let verifier = home.runtime.signature_verifier().await;
        let approved = verifier
            .approved_publishers()
            .iter()
            .any(|row| row.did == publisher.did() && row.approved_at != 0);
        assert!(
            crate::bundle_admission::publisher_key_is_accepted(
                &verifier,
                publisher.did(),
                &signing.verifying_key()
            ),
            "a base key is trusted by the verifier"
        );
        assert!(!approved, "the base key is not a Home-approved publisher");
    }
    let unsigned = stage_notes(&home, signing, "0.1.0", &["read"]).await;
    let folder = home.dir.path().join("source/0.1.0");
    let catalog = publish_catalog_app(remote.path(), &folder)?;
    assert_eq!(catalog.publisher_did, publisher.did());
    // Publishing puts the publisher's record into the app.
    let cid = home.stage(&folder, signing).await;
    assert_ne!(cid, unsigned);
    assert_eq!(catalog.entries[0].bundle_cid, cid);
    let bytes = fs::read(
        elastos_common::localhost::publisher_root_path(remote.path()).join("app-catalog.json"),
    )?;
    assert_eq!(
        verify_catalog_envelope(&bytes)?.publisher_did,
        publisher.did()
    );
    let source = catalog_source(&data, publisher.did())?;
    let refused = CATALOG_LOOPBACK
        .scope(
            remote.path().to_owned(),
            refresh_publisher_catalog(&home.runtime, &data, publisher.did(), [&source]),
        )
        .await
        .unwrap_err();
    assert_eq!(refused.to_string(), "Unapproved publisher");
    assert!(!data
        .join("ElastOS/System/Auth/publisher-catalog-cursors.json")
        .exists());
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn catalog_refresh_cannot_approve_wider_app_permissions() -> anyhow::Result<()> {
    use serde_json::json;
    let remote = tempfile::tempdir()?;
    let publisher = crate::publisher_key::open_publisher_key(remote.path())?;
    let key = publisher.signing_key();
    let home = Home::trusting(&[key]).await;
    let data = home.data();
    let old = stage_notes(&home, key, "0.1.0", &["read"]).await;
    write_approved_publishers_config(&data, &[key]);
    let router = notes_gateway(&data, &old).await?;
    catalog_source(&data, publisher.did())?;
    stage_notes(&home, key, "0.2.0", &["read", "write"]).await;
    let folder = home.dir.path().join("source/0.2.0");
    // Publishing puts the publisher's record into the app.
    let published = crate::app_catalog::publish_catalog_app(remote.path(), &folder)?;
    let wide = published.entries[0].bundle_cid.clone();
    let refresh = |body| {
        CATALOG_LOOPBACK.scope(
            remote.path().to_owned(),
            notes_request(&router, &data, "home", "/api/home/catalog/refresh", body),
        )
    };
    let mut body = json!({"publisher_did":publisher.did(), "source":"publisher"});
    let (status, result) = refresh(body.clone()).await?;
    assert_eq!(status, StatusCode::OK, "{result}");
    body["approve_pending"] = true.into();
    assert_eq!(refresh(body).await?.0, StatusCode::UNPROCESSABLE_ENTITY);
    let install = json!({"cid":wide, "approve_pending":true});
    let (status, _) =
        notes_request(&router, &data, "home", "/api/home/apps/install", install).await?;
    let app = crate::app_install::list_installed_apps(&data)?.remove(0);
    assert_eq!(app.active_cid, old);
    assert_eq!(app.pending_update.unwrap().cid, wide);
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn the_owner_reads_that_home_cannot_install_a_paid_app() -> anyhow::Result<()> {
    let publisher = key(159);
    let home = Home::trusting(&[&publisher]).await;
    let data = home.data();
    let free = stage_notes(&home, &publisher, "0.1.0", &["read"]).await;
    let cid = home
        .staged(
            "paid-app",
            &paid_v2_json("paid-app"),
            &v2_resident_bytes(),
            &publisher,
        )
        .await;
    write_approved_publishers_config(&data, &[&publisher]);
    let router = notes_gateway(&data, &free).await?;
    let install = serde_json::json!({"cid": cid});
    let (status, answer) =
        notes_request(&router, &data, "home", "/api/home/apps/install", install).await?;
    assert_eq!(status, StatusCode::FORBIDDEN, "{answer}");
    assert_eq!(answer["code"], "bundle_paid_app_not_installable");
    assert_eq!(answer["error"], "Home cannot install a paid app yet.");
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn installed_app_named_home_gui_does_not_shadow_shell_affordance() -> anyhow::Result<()> {
    let publisher = key(158);
    let server = ServerHome::trusting(&publisher).await;
    let home = Home {
        runtime: server.bridge.runtime,
        dir: Arc::new(server.bridge.dir),
        calls: Default::default(),
    };
    let data = home.data();
    let _sign_ins = sign_ins_of(&data);
    let notes = stage_notes(&home, &publisher, "0.1.0", &["read"]).await;
    let bytes = wat::parse_str(include_str!(
        "../../../tests/fixtures/components/v2-resident.wat"
    ))?;
    let shadow = home
        .staged(
            "shadow-home-desk",
            &v2_manifest("home-desk", serde_json::json!([])),
            &bytes,
            &publisher,
        )
        .await;
    write_approved_publishers_config(&data, &[&publisher]);
    let router = notes_gateway(&data, &notes).await?;
    // Home does not take such an app any more. One from before is still listed.
    let refused = crate::app_install::install_or_update_staged_app(&home.runtime, &data, &shadow);
    let told = refused.await.unwrap_err().to_string();
    assert!(
        told.contains("One of Home's own apps has this name"),
        "{told}"
    );
    let mut earlier = crate::app_install::list_installed_apps(&data)?.remove(0);
    earlier.app_name = "home-desk".into();
    earlier.active_cid = shadow.clone();
    crate::app_install::list_app_for_test(&data, earlier)?;
    let catalog = crate::api::gateway::capsule_catalog_snapshot(&data);
    let rows: Vec<_> = catalog["capsules"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["name"] == "home-desk")
        .collect();
    assert_eq!(rows.len(), 2, "{catalog}");
    assert_eq!(rows[0]["active_cid"], shadow);
    assert_eq!(rows[0]["launchable"], false);
    assert!(rows[1].get("active_cid").is_none());
    let (status, body) = APP_RUNTIME
        .scope((server.app, server.shell_token), open_notes(&router, &data))
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let id = body["output"]["capsule_id"].as_str().unwrap();
    wait_capsule_running(&home.runtime, id).await;
    let running = home.runtime.get_capsule(id).await.unwrap();
    assert_eq!(running.bundle_cid.as_ref(), Some(&notes));
    home.runtime.stop_capsule_by_id(id).await?;
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn inbox_app_update_reports_revocation_and_admission_causes() -> anyhow::Result<()> {
    let (publisher, other) = (key(159), key(160));
    let home = Home::trusting(&[&publisher]).await;
    let data = home.data();
    let old = stage_notes(&home, &publisher, "0.1.0", &["read"]).await;
    let wide = stage_notes(&home, &publisher, "0.2.0", &["read", "write"]).await;
    write_approved_publishers_config(&data, &[&publisher]);
    let router = notes_gateway(&data, &old).await?;
    crate::app_install::install_or_update_staged_app(&home.runtime, &data, &wide).await?;
    let approve = || {
        notes_request(
            &router,
            &data,
            "inbox",
            "/api/apps/inbox/actions",
            serde_json::json!({ "action_id": format!("app-update-approve:{wide}") }),
        )
    };

    record_revocations(&data, &[withdrawal(&publisher, &wide)])?;
    let (status, body) = approve().await?;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body, "Revoked by publisher: Withdrawn");
    assert_eq!(notes_summary(&data)["active_cid"], old);

    let revocations = data.join("ElastOS/System/Auth/bundle-revocations.json");
    fs::write(&revocations, b"{")?;
    let (status, body) = approve().await?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
    assert_eq!(
        body,
        "App update could not be verified; the Runtime log has the cause."
    );
    assert_eq!(
        crate::app_install::list_installed_apps(&data)?[0].active_cid,
        old
    );

    fs::remove_file(&revocations)?;
    write_approved_publishers_config(&data, &[&other]);
    let (status, body) = approve().await?;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(
        body,
        "This app update cannot be approved by this Home (bundle_signature_not_accepted)."
    );
    assert_eq!(notes_summary(&data)["active_cid"], old);

    write_approved_publishers_config(&data, &[&publisher]);
    let (status, body) = notes_request(
        &router,
        &data,
        "inbox",
        "/api/apps/inbox/actions",
        serde_json::json!({ "action_id": format!("app-update-deny:{wide}") }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = approve().await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(
        body,
        "Review the current app update. The request changed before Inbox approval."
    );
    assert_eq!(notes_summary(&data)["active_cid"], old);
    Ok(())
}

#[cfg(unix)]
fn assert_carrier_not_found(result: anyhow::Result<impl std::fmt::Debug>, marker: &str) {
    let error = match result {
        Ok(value) => panic!("catalog carrier served {value:?} for {marker}"),
        Err(error) => error,
    };
    let text = format!("{error:#}");
    assert!(
        text.contains("not found"),
        "missing catalog file must be a wire error, got {text}"
    );
    assert!(
        !text.contains(marker),
        "refused catalog file leaked {marker}: {text}"
    );
}

#[cfg(unix)]
async fn fetch_catalog_head(
    source: &crate::sources::TrustedSource,
    path: &str,
) -> anyhow::Result<Vec<u8>> {
    crate::carrier::fetch_file_from_trusted_source_bound(
        source,
        None,
        path,
        15,
        None,
        crate::app_catalog::MAX_CATALOG_BYTES,
    )
    .await
}

#[cfg(unix)]
async fn fetch_catalog_exact(
    source: &crate::sources::TrustedSource,
    path: &str,
    size: u64,
) -> anyhow::Result<()> {
    let mut file = tokio::fs::File::from_std(tempfile::tempfile()?);
    crate::carrier::fetch_file_from_trusted_source_to_bound(
        source,
        path,
        &mut file,
        size,
        &mut |_, _| Ok(()),
        None,
    )
    .await
}

#[cfg(unix)]
#[tokio::test]
async fn app_catalog_refresh_fetches_catalog_and_archive_over_isolated_carrier(
) -> anyhow::Result<()> {
    use crate::app_catalog::publish_catalog_app;
    use crate::app_catalog_sync::refresh_publisher_catalog;
    use serde_json::json;
    let publisher = tempfile::tempdir()?;
    let remote = publisher.path();
    let key = crate::publisher_key::open_publisher_key(remote)?;
    let home = Home::trusting(&[]).await;
    let data = home.data();
    let runtime = &home.runtime;
    fs::create_dir_all(&data)?;
    write_approved_publishers_config(&data, &[key.signing_key()]);
    runtime
        .configure_capsule_admission(&data, &[], false)
        .await?;
    let old = stage_notes(&home, key.signing_key(), "0.1.0", &["read"]).await;
    crate::app_install::install_or_update_staged_app(runtime, &data, &old).await?;
    let bytes = wat::parse_str(include_str!(
        "../../../tests/fixtures/components/v2-resident.wat"
    ))?;
    let mut app: serde_json::Value = serde_json::from_str(&v2_manifest("notes-app", json!([])))?;
    app["version"] = json!("0.2.0");
    let folder = home.bundle("new", &app.to_string(), &bytes);
    let catalog = publish_catalog_app(remote, &folder)?;
    let node = crate::carrier::start_isolated_carrier_node_with_registry(
        key.signing_key(),
        key.did(),
        remote.to_path_buf(),
        None,
    )
    .await?;
    let source = loopback_catalog_source(&node).await?;
    let refreshed = refresh_publisher_catalog(runtime, &data, key.did(), [&source]).await;
    crate::carrier::tests::shutdown_test_carrier_node(node).await;
    assert_eq!(refreshed?, catalog.sequence);
    let summary = notes_summary(&data);
    assert_eq!(summary["version"], "0.2.0");
    assert_eq!(
        summary["active_cid"],
        catalog.entries.last().unwrap().bundle_cid
    );
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn app_catalog_carrier_replies_not_found_for_missing_catalog_and_archive(
) -> anyhow::Result<()> {
    let publisher = tempfile::tempdir()?;
    let remote = publisher.path();
    let key = crate::publisher_key::open_publisher_key(remote)?;
    let artifacts = elastos_common::localhost::publisher_artifacts_path(remote);
    fs::create_dir_all(&artifacts)?;
    let decoy = "DECOY-CATALOG-NOT-THE-SIGNED-ENVELOPE";
    fs::write(artifacts.join("app-catalog.json"), decoy)?;
    let node = crate::carrier::start_isolated_carrier_node_with_registry(
        key.signing_key(),
        key.did(),
        remote.to_path_buf(),
        None,
    )
    .await?;
    let source = loopback_catalog_source(&node).await?;
    let missing_catalog = fetch_catalog_head(&source, "app-catalog.json").await;
    let archive = format!("app-{}.tar.gz", "ab".repeat(32));
    let missing_archive = fetch_catalog_exact(&source, &archive, 1).await;
    let hidden = remote.join("hidden-archives");
    fs::create_dir_all(&hidden)?;
    let linked = "SECRET-SYMLINK-CATALOG-ARCHIVE";
    fs::write(hidden.join(&archive), linked)?;
    fs::remove_dir_all(&artifacts)?;
    std::os::unix::fs::symlink(&hidden, &artifacts)?;
    let symlinked = fetch_catalog_exact(&source, &archive, linked.len() as u64).await;
    fs::remove_file(&artifacts)?;
    fs::create_dir_all(&artifacts)?;
    let outside = remote.join("outside-secret");
    let hard = "SECRET-HARDLINK-CATALOG-ARCHIVE";
    fs::write(&outside, hard)?;
    fs::hard_link(&outside, artifacts.join(&archive))?;
    let hard_linked = fetch_catalog_exact(&source, &archive, hard.len() as u64).await;
    let upper = format!("app-{}.tar.gz", "ab".repeat(32).to_ascii_uppercase());
    let upper_secret = "SECRET-UPPERCASE-CATALOG-ARCHIVE";
    fs::write(artifacts.join(&upper), upper_secret)?;
    let uppercase = fetch_catalog_exact(&source, &upper, upper_secret.len() as u64).await;
    crate::carrier::tests::shutdown_test_carrier_node(node).await;
    assert_carrier_not_found(missing_catalog, decoy);
    assert_carrier_not_found(missing_archive, "MISSING-ARCHIVE-BODY");
    assert_carrier_not_found(symlinked, linked);
    assert_carrier_not_found(hard_linked, hard);
    assert_carrier_not_found(uppercase, upper_secret);
    Ok(())
}

#[cfg(unix)]
fn catalog_gateway(data: PathBuf) -> axum::Router {
    use crate::api::gateway::{gateway_router, GatewayState};
    gateway_router(GatewayState {
        provider_registry: None,
        collaboration_chat_product_port: None,
        collaboration_presence_product_port: None,
        collaboration_discovery_service: None,
        carrier_endpoint: None,
        browser_internet: Default::default(),
        walletconnect: Default::default(),
        identity_manager: Default::default(),
        cache_dir: data.clone(),
        data_dir: data,
    })
}

#[cfg(unix)]
#[tokio::test]
async fn catalog_refresh_rejects_a_body_over_1024_bytes() -> anyhow::Result<()> {
    use crate::api::gateway::{provider_lifecycle_for_start_test, test_app_token};
    use serde_json::json;
    let publisher = key(152);
    let home = Home::trusting(&[&publisher]).await;
    let data = home.data();
    let cid = stage_notes(&home, &publisher, "0.1.0", &["read"]).await;
    write_approved_publishers_config(&data, &[&publisher]);
    provider_lifecycle_for_start_test(&data, "apps/install", json!({"cid": cid})).await;
    let grant = &crate::auth::load_auth_state(&data)?.sessions[0].grant;
    let token = test_app_token(&data, "home", grant)?;
    let router = catalog_gateway(data);
    let post = |body: String| {
        Request::post("/api/home/catalog/refresh")
            .header("host", "localhost")
            .header("origin", "http://localhost")
            .header("sec-fetch-site", "same-origin")
            .header("referer", "http://localhost/home/")
            .header("x-elastos-home-token", token.clone())
            .header("content-type", "application/json")
            .body(Body::from(body))
            .unwrap()
    };
    let small = router
        .clone()
        .oneshot(post(
            r#"{"publisher_did":"did:key:z","source":"publisher"}"#.into(),
        ))
        .await?;
    assert_eq!(small.status(), StatusCode::FORBIDDEN);
    let body = axum::body::to_bytes(small.into_body(), 4096).await?;
    let value: serde_json::Value = serde_json::from_slice(&body)?;
    assert_eq!(value["error"], "catalog_refresh_refused");
    let large = router.oneshot(post("x".repeat(1025))).await?;
    assert_eq!(large.status(), StatusCode::PAYLOAD_TOO_LARGE);
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn catalog_refresh_logs_non_refresh_error_and_keeps_the_refusal() -> anyhow::Result<()> {
    use crate::api::gateway::{provider_lifecycle_for_start_test, test_app_token};
    use serde_json::json;
    #[derive(Clone)]
    struct LogWriter(Arc<Mutex<Vec<u8>>>);
    impl std::io::Write for LogWriter {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let publisher = key(151);
    let home = Home::trusting(&[&publisher]).await;
    let data = home.data();
    let cid = stage_notes(&home, &publisher, "0.1.0", &["read"]).await;
    write_approved_publishers_config(&data, &[&publisher]);
    provider_lifecycle_for_start_test(&data, "apps/install", json!({"cid": cid})).await;
    let grant = &crate::auth::load_auth_state(&data)?.sessions[0].grant;
    let token = test_app_token(&data, "home", grant)?;
    let request = Request::post("/api/home/catalog/refresh")
        .header("host", "localhost")
        .header("origin", "http://localhost")
        .header("sec-fetch-site", "same-origin")
        .header("referer", "http://localhost/home/")
        .header("x-elastos-home-token", token)
        .header("content-type", "application/json")
        .body(Body::from(
            json!({"publisher_did":"did:key:z","source":"missing"}).to_string(),
        ))?;
    let log = Arc::new(Mutex::new(Vec::new()));
    let subscriber = tracing_subscriber::fmt()
        .with_ansi(false)
        .with_max_level(tracing::Level::WARN)
        .with_writer({
            let log = log.clone();
            move || LogWriter(log.clone())
        })
        .finish();
    let logging = crate::isolated_test_subscriber::with_isolated_test_subscriber(subscriber);
    let response = catalog_gateway(data).oneshot(request).await?;
    drop(logging);
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    let body = axum::body::to_bytes(response.into_body(), 4096).await?;
    let value: serde_json::Value = serde_json::from_slice(&body)?;
    assert_eq!(value["error"], "catalog_refresh_refused");
    let output = String::from_utf8(log.lock().unwrap().clone())?;
    assert!(output.contains("catalog refresh refused"), "{output}");
    assert!(output.contains("Unknown catalog source"), "{output}");
    Ok(())
}

#[cfg(unix)]
fn assert_catalog_path_refused(result: anyhow::Result<impl std::fmt::Debug>, marker: &str) {
    let error = match result {
        Ok(value) => panic!("catalog carrier served {value:?}"),
        Err(error) => error,
    };
    let text = format!("{error:#}");
    assert!(
        text.contains("invalid path"),
        "a dotted or nested catalog path must be refused before it is read, got {text}"
    );
    assert!(
        !text.contains(marker),
        "refused catalog path leaked {marker}: {text}"
    );
}

#[cfg(unix)]
mod release_by_cid {
    use super::*;
    use crate::setup::release_closure_tests as rows;
    use serde_json::{json, Value};

    fn program(name: &str) -> Value {
        serde_json::from_str(&manifest(name)).unwrap()
    }

    fn needs(mut manifest: Value, child: &str) -> Value {
        manifest["requires"] = json!([{"name":child,"kind":"capsule"}]);
        manifest
    }

    fn release(members: &[(Value, &[u8])]) -> crate::installed_release::tests::Fixture {
        let archive = |(m, bytes): &(Value, &[u8])| {
            let payload = crate::setup::tests::pack_manifest(m, &[(ENTRYPOINT, bytes)]);
            (m["name"].as_str().unwrap().to_owned(), payload)
        };
        let archives: Vec<_> = members.iter().map(archive).collect();
        let (fixture, admission, _) =
            rows::signed_closure_with_seed(&archives, &[], &[], Some([71; 32]));
        for (name, archive) in archives {
            rows::plant_release_tree(&fixture, &admission, &name, &archive);
        }
        fixture
    }

    #[tokio::test]
    async fn member_program_opens_its_named_program_once() {
        let publisher = key(71);
        let other = key(72);
        let home = Home::trusting(&[&publisher, &other]).await;
        let quiet = quiet_component();
        let member = needs(program("root"), "dep");
        let fixture = release(&[(member, &quiet), (program("dep"), &quiet)]);
        let data = &fixture.data;
        let root = rows::sign_slot(data, &data.join("capsules/root"), &publisher);
        let dep = bundle_cid(&data.join("capsules/dep")).unwrap();
        let mut seen = vec![];
        let budget = BUNDLE_WALK_BUDGET;
        let runtime = &home.runtime;
        let run = runtime.run_by_bundle_observed(data, &root, vec![], None, budget, |cid| {
            seen.push(cid.to_string())
        });
        let (handle, accepted) = run.await.unwrap();
        assert_eq!(handle.manifest.name, "root");
        assert_eq!(accepted.signer_did, did(&publisher.verifying_key()));
        assert_eq!(seen, [root.clone(), dep.clone()]);

        let path = bundle_signature_path(data, &dep.parse().unwrap());
        fs::write(&path, signed(&dep, &other)).unwrap();
        let run = || runtime.run_by_bundle(data, &root, vec![], None);
        let err = run().await.unwrap_err();
        assert_eq!(err.code(), "bundle_signature_not_accepted");
        fs::write(path, signed(&dep, &publisher)).unwrap();
        run().await.unwrap();
    }

    /// The held walk is compared with the child's signed archive before load.
    /// A changed installed file refuses with `bundle_release_bytes` and
    /// starts nothing. Skipping that comparison lets the launch continue.
    #[tokio::test]
    async fn a_changed_release_child_is_refused_before_load() {
        let publisher = key(71);
        let home = Home::trusting(&[&publisher]).await;
        let quiet = quiet_component();
        let member = needs(program("root"), "dep");
        let fixture = release(&[(member, &quiet), (program("dep"), &quiet)]);
        let data = &fixture.data;
        let root = rows::sign_slot(data, &data.join("capsules/root"), &publisher);
        let dep_file = data.join("capsules/dep").join(ENTRYPOINT);
        let mut bytes = fs::read(&dep_file).unwrap();
        assert!(!bytes.is_empty(), "the child entrypoint is empty");
        bytes[0] ^= 0xff;
        fs::write(&dep_file, bytes).unwrap();
        let mut seen = Vec::new();
        let err = home
            .runtime
            .run_by_bundle_observed(data, &root, vec![], None, BUNDLE_WALK_BUDGET, |cid| {
                seen.push(cid.to_string())
            })
            .await
            .unwrap_err();
        assert_eq!(err.code(), "bundle_release_bytes", "{err}");
        let text = err.to_string();
        assert!(
            text.contains("installed bytes differ from the signed release archive"),
            "{text}"
        );
        assert_eq!(seen, [root]);
        assert!(home.runtime.list_capsules().await.is_empty());
    }

    /// A release dependency carries no slot signature. The start still lists it
    /// with the publisher its signed record names, so a withdrawal that arrives
    /// after it was admitted refuses the app before its guest runs.
    #[tokio::test]
    async fn a_release_child_withdrawn_after_admission_refuses_the_start() {
        let publisher = key(71);
        let home = Home::trusting(&[&publisher]).await;
        let quiet = quiet_component();
        let member = needs(program("root"), "dep");
        let fixture = release(&[(member, &quiet), (program("dep"), &quiet)]);
        let data = &fixture.data;
        let root = rows::sign_slot(data, &data.join("capsules/root"), &publisher);
        let dep = bundle_cid(&data.join("capsules/dep")).unwrap();
        let notice = withdrawal(&publisher, &dep);
        let budget = BUNDLE_WALK_BUDGET;
        let run = home
            .runtime
            .run_by_bundle_observed(data, &root, vec![], None, budget, |cid| {
                if cid.to_string() == dep {
                    record_revocations(home.dir.path(), std::slice::from_ref(&notice)).unwrap();
                }
            });
        let refused = run.await.err();
        assert!(
            matches!(&refused, Some(BundleRefusal::Revoked { cid, .. }) if cid == &dep),
            "{refused:?}"
        );
    }

    /// An install reads every stored signature again. A release dependency has
    /// none, and that must not refuse the app that needs it.
    #[tokio::test]
    async fn an_app_that_needs_a_release_child_can_be_installed() {
        let publisher = key(71);
        let wasm = wat::parse_str(include_str!(
            "../../../tests/fixtures/components/v2-resident.wat"
        ))
        .unwrap();
        let v2 = |name: &str| {
            let mut manifest = program(name);
            elastos_common::name_app_interfaces_in(&mut manifest);
            manifest
        };
        let fixture = release(&[(needs(v2("root"), "dep"), &wasm), (v2("dep"), &wasm)]);
        let data = &fixture.data;
        let runtime = runtime_refusing_unsigned(data, &[&publisher]).await;
        let root = rows::sign_slot(data, &data.join("capsules/root"), &publisher);
        let dep = bundle_cid(&data.join("capsules/dep")).unwrap();
        let app = runtime.admit_app_install(data, &root).await.unwrap();
        let stored: Vec<_> = app.signatures.iter().map(|row| row.0.as_str()).collect();
        assert_eq!(stored, [&root]);
        assert!(app.members.iter().any(|(cid, _)| *cid == dep));
        let installed = crate::app_install::install_or_update_staged_app(&runtime, data, &root)
            .await
            .unwrap();
        assert_eq!(installed.active_cid, root);
    }

    #[tokio::test]
    async fn foreign_program_is_refused_even_with_a_trusted_signature() {
        let publisher = key(71);
        let home = Home::trusting(&[&publisher]).await;
        let fixture = release(&[(program("anchor"), &quiet_component())]);
        let folder = home.bundle("foreign", &manifest("foreign"), &quiet_component());
        let cid = rows::sign_slot(&fixture.data, &folder, &publisher);
        let data = &fixture.data;
        let run = home.runtime.run_by_bundle(data, &cid, vec![], None);
        assert_eq!(run.await.err().unwrap().code(), "bundle_not_release_row");
    }

    /// A Home with a signed release takes a connection module of a publisher
    /// its owner approved, and no other provider from outside the release.
    /// Falsifier: let `release_for_root` treat every provider alike.
    #[tokio::test]
    async fn an_approved_publishers_connection_module_is_staged_beside_a_release() {
        let (publisher, maker) = (key(71), key(72));
        let fixture = release(&[(program("anchor"), &quiet_component())]);
        let data = &fixture.data;
        let runtime = runtime_refusing_unsigned(data, &[&publisher]).await;
        let sources = Home::trusting(&[]).await;
        let stage = async |label: &str, name: &str, signer: &SigningKey, library: bool| {
            let mut manifest = match library {
                true => carrier_library_manifest(),
                false => provider_manifest(),
            };
            manifest["name"] = name.into();
            let maker = did(&signer.verifying_key());
            let record = module_record(name, &maker, &sha256_hex(b"native"), signer);
            let record = library.then_some(record.as_str());
            let folder = write_bundle(&sources, label, &manifest, b"native", record);
            let cid = bundle_cid(&folder).unwrap();
            let signature = sources.dir.path().join(format!("{cid}.sig.json"));
            fs::write(&signature, signed(&cid, signer)).unwrap();
            let staged = stage_bundle(&runtime, data, &folder, &signature).await;
            staged.map(|_| ()).map_err(|error| error.code())
        };
        let outside = Err("bundle_not_release_row");
        let unknown = Err("bundle_signature_not_accepted");
        assert_eq!(stage("unknown", "line", &maker, true).await, unknown);
        write_approved_publishers_config(data, &[&maker]);
        assert_eq!(stage("approved", "line", &maker, true).await, Ok(()));
        assert_eq!(stage("trusted", "line", &publisher, true).await, outside);
        assert_eq!(stage("named", "anchor", &maker, true).await, outside);
        assert_eq!(stage("provider", "service", &maker, false).await, outside);
    }

    /// While Home is updated nothing is stored, and afterwards the same command
    /// stores the app.
    #[tokio::test]
    async fn while_home_is_updated_no_app_is_stored() {
        let maker = key(72);
        let quiet = quiet_component();
        let fixture = release(&[(program("anchor"), &quiet)]);
        let data = &fixture.data;
        let runtime = runtime_refusing_unsigned(data, &[]).await;
        write_approved_publishers_config(data, &[&maker]);
        let sources = tempfile::tempdir().unwrap();
        let folder = sources.path().join("guest");
        fs::create_dir(&folder).unwrap();
        fs::write(folder.join("capsule.json"), program("guest").to_string()).unwrap();
        fs::write(folder.join(ENTRYPOINT), &quiet).unwrap();
        let cid = bundle_cid(&folder).unwrap();
        let signature = sources.path().join("guest.sig.json");
        fs::write(&signature, signed(&cid, &maker)).unwrap();
        let store = data.join("capsules/by-cid");
        let refused = async || {
            let refusal = stage_bundle(&runtime, data, &folder, &signature).await;
            let refusal = refusal.unwrap_err();
            assert_eq!(refusal, BundleRefusal::HomeIsUpdating);
            let told = crate::app_install::told_to_owner(&refusal.into());
            let words = "Home is being updated. Install the app afterwards.";
            assert_eq!(told.as_deref(), Some(words));
            assert!(!store.exists());
        };

        // The updater works, and later its record waits for the new Home.
        let installed = crate::sources::load_trusted_sources(data).unwrap();
        let program = PathBuf::from(&installed.default_source().unwrap().install_path);
        let bin = program.parent().unwrap().canonicalize().unwrap();
        let updater = crate::install_transaction::InstallationGuard::acquire(&bin).unwrap();
        refused().await;
        drop(updater);
        let record = bin.join(".elastos.update-journal.json");
        fs::write(&record, b"{}").unwrap();
        refused().await;
        fs::remove_file(record).unwrap();

        let staged = stage_bundle(&runtime, data, &folder, &signature).await;
        assert!(staged.unwrap().files_written && store.join(cid).is_dir());
        // Nothing holds back the next update.
        assert!(crate::install_transaction::InstallationGuard::acquire(&bin).is_ok());
    }

    /// The owner's approval of a publisher covers that publisher's own apps in
    /// a Home with a signed release. It does not cover a name the release uses,
    /// and a key that is only trusted still vouches through the release alone.
    #[tokio::test]
    async fn an_approved_publishers_app_starts_beside_a_release() {
        let (publisher, maker) = (key(71), key(72));
        let quiet = quiet_component();
        let fixture = release(&[(program("anchor"), &quiet)]);
        let data = &fixture.data;
        let runtime = runtime_refusing_unsigned(data, &[&publisher]).await;
        let sources = tempfile::tempdir().unwrap();
        let folder = |name: &str, requires: Value| {
            let folder = sources.path().join(name);
            let mut manifest = program(name);
            manifest["requires"] = requires;
            fs::create_dir_all(&folder).unwrap();
            let bytes = serde_json::to_vec(&manifest).unwrap();
            fs::write(folder.join("capsule.json"), bytes).unwrap();
            fs::write(folder.join(ENTRYPOINT), &quiet).unwrap();
            folder
        };
        let stage = async |folder: &Path, signer: &SigningKey| {
            let cid = bundle_cid(folder).unwrap();
            let signature = sources.path().join(format!("{cid}.sig.json"));
            fs::write(&signature, signed(&cid, signer)).unwrap();
            let staged = stage_bundle(&runtime, data, folder, &signature).await;
            staged
                .map(|staged| staged.cid)
                .map_err(|error| error.code())
        };
        let start = async |cid: &str| {
            let run = runtime.run_by_bundle(data, cid, vec![], None).await;
            run.map(|(handle, _)| handle.manifest.name.clone())
                .map_err(|error| error.code())
        };

        let part = folder("guest-part", json!([]));
        assert_eq!(
            stage(&part, &maker).await,
            Err("bundle_signature_not_accepted")
        );
        write_approved_publishers_config(data, &[&maker]);
        let part = stage(&part, &maker).await.unwrap();
        let requires = json!([{"name": "guest-part", "kind": "capsule", "cid": part}]);
        let guest = stage(&folder("guest", requires), &maker).await.unwrap();
        assert_eq!(start(&guest).await.as_deref(), Ok("guest"));

        // Its dependency is checked as its own bytes are.
        let file = bundle_slot(data, &part.parse().unwrap()).join(ENTRYPOINT);
        let writable = <fs::Permissions as std::os::unix::fs::PermissionsExt>::from_mode(0o600);
        fs::set_permissions(&file, writable).unwrap();
        let kept = fs::read(&file).unwrap();
        fs::write(&file, [&kept[..], b"\0"].concat()).unwrap();
        assert_eq!(start(&guest).await, Err("bundle_cid_mismatch"));
        fs::write(&file, kept).unwrap();
        start(&guest).await.unwrap();

        // The release keeps its own names, and a trusted key is no approval.
        let named = folder("anchor", json!([]));
        assert_eq!(stage(&named, &maker).await, Err("bundle_not_release_row"));
        let planted = rows::sign_slot(data, &named, &maker);
        assert_eq!(start(&planted).await, Err("bundle_not_release_row"));
        let foreign = folder("foreign", json!([]));
        assert_eq!(
            stage(&foreign, &publisher).await,
            Err("bundle_not_release_row")
        );

        write_approved_publishers_config(data, &[]);
        assert_eq!(
            start(&guest).await,
            Err("bundle_signature_not_accepted"),
            "the approval was withdrawn"
        );
    }

    // Manifest, entrypoint and two receipts per member.
    #[tokio::test]
    async fn content_keeps_the_walked_page_and_core() {
        pictures(false, 12, None).await;
    }

    #[tokio::test]
    async fn content_refuses_a_program_in_the_page_position() {
        pictures(true, 12, Some("bundle_member_kind_refused")).await;
    }

    #[tokio::test]
    async fn content_refuses_one_entry_over_budget() {
        pictures(false, 11, Some("bundle_walk_over_budget")).await;
    }

    async fn pictures(wrong_kind: bool, max_entries: usize, refusal: Option<&str>) {
        let home = Home::trusting(&[&key(71)]).await;
        let mut core = program("core");
        core["asks"] = json!([{"resource": PROBE, "actions": ["read"]}]);
        let page = needs(page_manifest("page", &[]), "core");
        let content = needs(content_manifest("pictures", &[]), "page");
        let quiet = quiet_component();
        let viewer: (_, &[u8]) = match wrong_kind {
            true => (program("page"), &quiet),
            false => (page, b"original"),
        };
        let fixture = release(&[(content, b"picture"), viewer, (core, &calling_component())]);
        let data = &fixture.data;
        let root = rows::sign_slot(data, &data.join("capsules/pictures"), &key(71));
        let calls = home.calls.clone();
        home.runtime.set_bridge_hostcall(Arc::new(move |_, id, person| {
            let mut seen = calls.lock().unwrap();
            seen.push((id.into(), person.map(str::to_owned), None));
            let response = if seen.len() == 1 {
                json!({"type":"capability_token","token":"fixture"})
            } else {
                json!({"type":"resource_result","result":{"status":"ok","data":{}},"audit":"test"})
            };
            Ok(json!({"id":1,"response":response}).to_string())
        }));
        let slot = bundle_slot(data, &root.parse().unwrap());
        let mut edits = [
            (slot, b"changed".to_vec()),
            (data.join("capsules/page"), b"changed".to_vec()),
            (data.join("capsules/core"), quiet),
        ]
        .map(|(dir, bytes)| (bundle_cid(&dir).unwrap(), dir, bytes))
        .into_iter();
        let change = |cid: &elastos_bundle_identity::LabCid| {
            let (expected, dir, bytes) = edits.next().unwrap();
            assert_eq!(expected, cid.to_string());
            fs::write(dir.join(ENTRYPOINT), bytes).unwrap();
        };
        let budget = Budget {
            max_entries,
            ..BUNDLE_WALK_BUDGET
        };
        let person = Some(PERSON.into());
        let run = home
            .runtime
            .start_by_bundle(data, &root, vec![], person, budget, change);
        if let Some(code) = refusal {
            assert_eq!(run.await.err().unwrap().code(), code);
            assert!(home.calls().is_empty());
            return;
        }
        let started = run.await.unwrap();
        assert!(edits.next().is_none());
        assert_eq!(started.page.unwrap().files[ENTRYPOINT], b"original");
        let file = format!("elastos://launch/content/{ENTRYPOINT}");
        assert_eq!(started.launch.unwrap().read(&file).unwrap(), b"picture");
        assert_eq!(home.calls().len(), 2, "the original core called the bridge");
    }
}

#[cfg(unix)]
#[tokio::test]
async fn app_catalog_carrier_refuses_a_dot_slash_catalog_or_archive_name() -> anyhow::Result<()> {
    let publisher = tempfile::tempdir()?;
    let remote = publisher.path();
    let key = crate::publisher_key::open_publisher_key(remote)?;
    let artifacts = elastos_common::localhost::publisher_artifacts_path(remote);
    fs::create_dir_all(&artifacts)?;
    let decoy = "DECOY-DOT-SLASH-CATALOG";
    fs::write(artifacts.join("app-catalog.json"), decoy)?;
    let hash = "ab".repeat(32);
    let archive = format!("app-{hash}.tar.gz");
    let secret = "SECRET-DOT-SLASH-ARCHIVE";
    fs::write(artifacts.join(&archive), secret)?;
    let upper = format!("app-{}.tar.gz", hash.to_ascii_uppercase());
    let upper_secret = "SECRET-DOT-SLASH-UPPERCASE";
    fs::write(artifacts.join(&upper), upper_secret)?;
    fs::create_dir(artifacts.join("nested"))?;
    let nested_secret = "SECRET-NESTED-CATALOG";
    fs::write(artifacts.join("nested/app-catalog.json"), nested_secret)?;
    let release = b"RELEASE-JSON-STILL-SERVED";
    fs::write(
        elastos_common::localhost::publisher_release_manifest_path(remote),
        release,
    )?;
    let node = crate::carrier::start_isolated_carrier_node_with_registry(
        key.signing_key(),
        key.did(),
        remote.to_path_buf(),
        None,
    )
    .await?;
    let source = loopback_catalog_source(&node).await?;
    let served_release = fetch_catalog_head(&source, "release.json").await;
    let dotted_catalog = fetch_catalog_head(&source, "./app-catalog.json").await;
    let dotted_archive =
        fetch_catalog_exact(&source, &format!("./{archive}"), secret.len() as u64).await;
    let dotted_upper =
        fetch_catalog_exact(&source, &format!("./{upper}"), upper_secret.len() as u64).await;
    let nested = fetch_catalog_head(&source, "nested/app-catalog.json").await;
    let backslash = fetch_catalog_head(&source, "windows\\app-catalog.json").await;
    crate::carrier::tests::shutdown_test_carrier_node(node).await;
    assert_eq!(served_release?, release);
    assert_catalog_path_refused(dotted_catalog, decoy);
    assert_catalog_path_refused(dotted_archive, secret);
    assert_catalog_path_refused(dotted_upper, upper_secret);
    assert_catalog_path_refused(nested, nested_secret);
    assert_catalog_path_refused(backslash, decoy);
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn app_catalog_refresh_restages_a_pin_whose_signature_is_missing() -> anyhow::Result<()> {
    use crate::app_catalog::publish_catalog_app;
    use crate::app_catalog_sync::refresh_publisher_catalog;
    use serde_json::json;
    let publisher = tempfile::tempdir()?;
    let remote = publisher.path();
    let key = crate::publisher_key::open_publisher_key(remote)?;
    let home = Home::trusting(&[]).await;
    let data = home.data();
    let runtime = &home.runtime;
    let source = catalog_source(&data, key.did())?;
    write_approved_publishers_config(&data, &[key.signing_key()]);
    runtime
        .configure_capsule_admission(&data, &[], false)
        .await?;
    let old = stage_notes(&home, key.signing_key(), "0.1.0", &["read"]).await;
    crate::app_install::install_or_update_staged_app(runtime, &data, &old).await?;
    let bytes = wat::parse_str(include_str!(
        "../../../tests/fixtures/components/v2-resident.wat"
    ))?;
    let dep = home.bundle("dep", &v2_manifest("dependency", json!([])), &bytes);
    publish_catalog_app(remote, &dep)?;
    let pin = home.stage(&dep, key.signing_key()).await;
    fs::remove_file(bundle_signature_path(&data, &pin.parse()?))?;
    let mut app: serde_json::Value = serde_json::from_str(&v2_manifest("notes-app", json!([])))?;
    app["version"] = json!("0.2.0");
    app["requires"] = json!([{"name":"dependency","kind":"capsule","cid":&pin}]);
    let folder = home.bundle("new", &app.to_string(), &bytes);
    let catalog = publish_catalog_app(remote, &folder)?;
    let entry = catalog.entries.last().unwrap();
    let refreshed = CATALOG_LOOPBACK
        .scope(
            remote.to_owned(),
            refresh_publisher_catalog(runtime, &data, key.did(), [&source]),
        )
        .await?;
    assert_eq!(refreshed, catalog.sequence);
    assert!(bundle_signature_path(&data, &pin.parse()?).is_file());
    assert_eq!(notes_summary(&data)["active_cid"], entry.bundle_cid);
    assert_eq!(notes_summary(&data)["version"], "0.2.0");
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn catalog_refresh_reports_an_unreachable_runtime_sweep_as_unavailable() -> anyhow::Result<()>
{
    use crate::api::gateway::{provider_lifecycle_for_start_test, test_app_token};
    use crate::app_catalog;
    use crate::runtime_control::home_runtime_coord_path;
    use serde_json::json;
    let publisher = tempfile::tempdir()?;
    let key = crate::publisher_key::open_publisher_key(publisher.path())?;
    let did = key.did();
    let home = Home::trusting(&[key.signing_key()]).await;
    let data = home.data();
    let cid = stage_notes(&home, key.signing_key(), "0.1.0", &["read"]).await;
    write_approved_publishers_config(&data, &[key.signing_key()]);
    provider_lifecycle_for_start_test(&data, "apps/install", json!({"cid": cid})).await;
    catalog_source(&data, did)?;
    app_catalog::publish_catalog_revocation(publisher.path(), &cid, "Withdrawn")?;
    fs::write(home_runtime_coord_path(&data), b"not-a-runtime")?;
    let grant = &crate::auth::load_auth_state(&data)?.sessions[0].grant;
    let token = test_app_token(&data, "home", grant)?;
    let request = Request::post("/api/home/catalog/refresh")
        .header("host", "localhost")
        .header("origin", "http://localhost")
        .header("sec-fetch-site", "same-origin")
        .header("referer", "http://localhost/home/")
        .header("x-elastos-home-token", token)
        .header("content-type", "application/json")
        .body(Body::from(
            json!({"publisher_did":did,"source":"publisher"}).to_string(),
        ))?;
    let response = CATALOG_LOOPBACK
        .scope(
            publisher.path().to_owned(),
            catalog_gateway(data.clone()).oneshot(request),
        )
        .await?;
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    let body = axum::body::to_bytes(response.into_body(), 4096).await?;
    let value: serde_json::Value = serde_json::from_slice(&body)?;
    assert_eq!(value["error"], "catalog_refresh_unavailable");
    assert!(crate::bundle_revocation::load_revocations(&data)?.contains_key(&(did.to_owned(), cid)));
    assert!(!data
        .join("ElastOS/System/Auth/publisher-catalog-cursors.json")
        .exists());
    Ok(())
}

fn paid_v2_json(name: &str) -> String {
    let mut json: serde_json::Value =
        serde_json::from_str(&v2_manifest(name, serde_json::json!([]))).unwrap();
    json["access"] = paid_access();
    json.to_string()
}

/// It has all that Home looks at before it compiles an app, and no compiler
/// takes it.
const BROKEN_PROGRAM: &str = r#"(component (core module (func (result i32))) (instance $life)
    (export "elastos:core/lifecycle@0.1.0" (instance $life)))"#;

fn v2_resident_bytes() -> Vec<u8> {
    wat::parse_str(include_str!(
        "../../../tests/fixtures/components/v2-resident.wat"
    ))
    .unwrap()
}

async fn start_paid_resident(
    home: &Home,
    cid: &str,
) -> Result<
    (
        elastos_compute::CapsuleHandle,
        crate::bundle_admission::AcceptedSignature,
    ),
    BundleRefusal,
> {
    home.runtime
        .start_resident_by_bundle_observed(
            &home.data(),
            cid,
            Some(crate::resource_bridge::BridgePrincipal::for_test(PERSON)),
            BUNDLE_WALK_BUDGET,
            |_| {},
        )
        .await
}

/// On the unit 2 parent this fails: `bundle_manifest_field_refused: access`.
#[tokio::test]
async fn a_paid_v2_resident_starts_when_the_holder_has_access() {
    let publisher = key(201);
    let home = Home::trusting(&[&publisher]).await;
    empty_installed_inventory(&home.data());
    home.runtime.set_access_gate(Arc::new(PaidGate(true))).await;
    let cid = home
        .staged(
            "paid-v2-ok",
            &paid_v2_json("paid-v2-ok"),
            &v2_resident_bytes(),
            &publisher,
        )
        .await;
    let (handle, _) = start_paid_resident(&home, &cid)
        .await
        .unwrap_or_else(|refusal| {
            panic!("a paid resident starts when the holder has access, got {refusal}")
        });
    assert_eq!(handle.manifest.name, "paid-v2-ok");
    home.runtime
        .stop_capsule_by_id(handle.id.as_str())
        .await
        .unwrap();
}

/// A denied holder of invalid bytes gets `access_denied`, not a compile error.
#[tokio::test]
async fn a_denied_paid_v2_resident_is_refused_before_compile() {
    let publisher = key(202);
    let home = Home::trusting(&[&publisher]).await;
    empty_installed_inventory(&home.data());
    home.runtime
        .set_access_gate(Arc::new(PaidGate(false)))
        .await;
    let cid = home.plant_slot(
        "paid-v2-denied",
        &paid_v2_json("paid-v2-denied"),
        b"not-valid-wasm",
        &publisher,
    );
    let refusal = start_paid_resident(&home, &cid).await.unwrap_err();
    assert_eq!(
        refusal,
        BundleRefusal::AccessDenied(crate::access_gate::AccessDenial::OwnershipDenied.to_string())
    );
    assert!(home.runtime.list_capsules().await.is_empty());
}

#[tokio::test]
async fn a_paid_v2_resident_without_a_rights_adapter_is_unavailable() {
    let publisher = key(203);
    let home = Home::trusting(&[&publisher]).await;
    empty_installed_inventory(&home.data());
    let cid = home
        .staged(
            "paid-v2-closed",
            &paid_v2_json("paid-v2-closed"),
            &v2_resident_bytes(),
            &publisher,
        )
        .await;
    let refusal = start_paid_resident(&home, &cid).await.unwrap_err();
    assert_eq!(
        refusal,
        BundleRefusal::AccessUnavailable(
            crate::access_gate::AccessDenial::NotConfigured.to_string()
        )
    );
    assert!(home.runtime.list_capsules().await.is_empty());
}

/// A bounded CID start still refuses a paid Bus v2 capsule before compile.
#[tokio::test]
async fn a_bounded_paid_v2_start_keeps_the_resident_refusal() {
    let publisher = key(204);
    let home = Home::trusting(&[&publisher]).await;
    let cid = home
        .staged(
            "paid-v2-bounded",
            &paid_v2_json("paid-v2-bounded"),
            &v2_resident_bytes(),
            &publisher,
        )
        .await;
    let refusal = home.run(&cid, None).await.unwrap_err();
    assert_eq!(
        refusal.to_string(),
        format!(
            "bundle_start_failed: {}",
            crate::runtime::BOUNDED_V2_REFUSAL
        )
    );
}

#[tokio::test]
async fn allowed_paid_resident_still_checks_imports() {
    let publisher = key(205);
    let home = Home::trusting(&[&publisher]).await;
    empty_installed_inventory(&home.data());
    home.runtime.set_access_gate(Arc::new(PaidGate(true))).await;
    let cid = home.plant_slot(
        "paid-import",
        &paid_v2_json("paid-import"),
        &component_with_extra_import(),
        &publisher,
    );
    assert_eq!(
        start_paid_resident(&home, &cid).await.unwrap_err(),
        BundleRefusal::NotAComponent(stored_import_error())
    );
    assert!(home.runtime.list_capsules().await.is_empty());
}

/// How Home refuses that program for an app that names these packages.
fn stored_import_error() -> String {
    let named = elastos_common::app_interfaces();
    let program = component_with_extra_import();
    let checked = crate::component::validate_component_imports_for_packages(&program, &named);
    checked.unwrap_err()
}

#[tokio::test]
async fn paid_program_pin_checks_imports_without_starting_the_dependency() {
    let publisher = key(206);
    let home = Home::trusting(&[&publisher]).await;
    let needed = paid_v2_json("needed");
    let bad = component_with_extra_import();
    let pin = home.plant_slot("bad-pin", &needed, &bad, &publisher);
    let root = manifest_pinning("root", &[("needed", &pin)]);
    let root = home
        .staged("root", &root, &quiet_component(), &publisher)
        .await;
    let reason = stored_import_error();
    assert_eq!(
        home.run(&root, None).await.unwrap_err(),
        under("needed", BundleRefusal::NotAComponent(reason))
    );
    assert!(home.runtime.list_capsules().await.is_empty());

    let pin = home
        .staged("good-pin", &needed, &v2_resident_bytes(), &publisher)
        .await;
    let root = manifest_pinning("valid", &[("needed", &pin)]);
    let root = home
        .staged("valid", &root, &quiet_component(), &publisher)
        .await;
    assert_eq!(home.run(&root, None).await.unwrap().0, "valid");
}

#[cfg(unix)]
#[tokio::test]
async fn paid_viewer_core_keeps_the_bounded_refusal_before_imports() {
    let publisher = key(207);
    let bridge = RealBridge::trusting(&[&publisher]).await;
    let json = paid_v2_json("core");
    // Home stores no such program any more. One that it stored before is refused
    // before anybody looks into it.
    let core = bridge.bundle("core", &json);
    fs::write(core.join(ENTRYPOINT), b"not-valid-wasm").unwrap();
    let cid = bundle_cid(&core).unwrap();
    plant_slot(&bridge.data(), &core, &cid, &publisher);
    let content = stage_content_over(&bridge, &publisher, "paid", &cid).await;
    assert_eq!(
        bridge.run(&content).await.unwrap_err(),
        BundleRefusal::StartFailed(crate::runtime::BOUNDED_V2_REFUSAL.into())
    );
    assert!(bridge.runtime.list_capsules().await.is_empty());
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[path = "connection_module_tests.rs"]
mod connection_module_tests;

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[path = "connection_lines_tests.rs"]
mod connection_lines_tests;
