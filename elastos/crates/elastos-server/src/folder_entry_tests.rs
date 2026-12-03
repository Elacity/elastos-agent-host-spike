//! Isolated signed-folder fixtures for the command and supervisor boundaries.
use crate::runtime::Runtime;
use elastos_common::CapsuleManifest;
use elastos_runtime::signature::{hash_content, sign_capsule, SigningKey};
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[derive(Clone, Copy, Debug)]
pub(crate) enum Case {
    Unsigned,
    WrongSigner,
    BrokenDependency,
    Good,
    Unrecorded,
}

pub(crate) struct Fixture {
    pub(crate) home: tempfile::TempDir,
    pub(crate) folder: PathBuf,
    pub(crate) runtime: Runtime,
}
impl Fixture {
    pub(crate) async fn new(kind: &str, case: Case) -> Self {
        let home = tempfile::tempdir().unwrap();
        let folder = home.path().join("capsules/folder-entry");
        std::fs::create_dir_all(&folder).unwrap();
        let key = SigningKey::from_bytes(&[42; 32]);
        let trusted = hex::encode(key.verifying_key().to_bytes());
        std::fs::write(
            home.path().join("config.toml"),
            format!("dev_mode = false\ntrusted_keys = [\"{trusted}\"]\n"),
        )
        .unwrap();
        let mut manifest: CapsuleManifest = serde_json::from_value(serde_json::json!({
            "schema":"elastos.capsule/v1", "name":"folder-entry", "version":"0.1.0",
            "role":if kind == "data" { "content" } else { "app" }, "type":kind,
            "entrypoint":"payload.bin"
        }))
        .unwrap();
        if matches!(case, Case::BrokenDependency) {
            manifest.requires = serde_json::from_value(
                serde_json::json!([{"name":"missing-member","kind":"capsule"}]),
            )
            .unwrap();
        }
        let payload = b"admitted folder content";
        if !matches!(case, Case::Unsigned) {
            let signer = if matches!(case, Case::WrongSigner) {
                SigningKey::from_bytes(&[9; 32])
            } else {
                key.clone()
            };
            sign_capsule(&signer, &mut manifest, &hash_content(payload)).unwrap();
        }
        std::fs::write(
            folder.join("capsule.json"),
            serde_json::to_vec(&manifest).unwrap(),
        )
        .unwrap();
        std::fs::write(folder.join("payload.bin"), payload).unwrap();
        let storage = Arc::new(
            elastos_storage::providers::LocalFSProvider::new(home.path().join("storage"))
                .await
                .unwrap(),
        );
        let runtime = Runtime::with_providers_and_component(storage, vec![Arc::new(Compute)], None);
        runtime
            .configure_capsule_admission(home.path(), &[trusted], false)
            .await
            .unwrap();
        let fixture = Self {
            home,
            folder,
            runtime,
        };
        if !matches!(case, Case::Unrecorded) {
            fixture.store_folder();
        }
        fixture
    }

    pub(crate) fn store_folder(&self) {
        use ed25519_dalek::Signer as _;
        use sha2::Digest as _;
        let key = SigningKey::from_bytes(&[42; 32]);
        let cid = crate::stage_cmd::bundle_cid(&self.folder).unwrap();
        let store = self.home.path().join("capsules/by-cid");
        let slot = store.join(&cid);
        std::fs::create_dir_all(&slot).unwrap();
        for entry in std::fs::read_dir(&self.folder).unwrap() {
            let entry = entry.unwrap();
            assert!(entry.file_type().unwrap().is_file());
            std::fs::copy(entry.path(), slot.join(entry.file_name())).unwrap();
        }
        let mut digest = sha2::Sha256::new();
        digest.update(b"elastos.capsule.bundle.v1\0");
        digest.update(cid.as_bytes());
        let signature = hex::encode(key.sign(&digest.finalize()).to_bytes());
        let did = elastos_identity::encode_did_key(&key.verifying_key()).unwrap();
        std::fs::write(store.join(format!("{cid}.sig.json")), serde_json::to_vec(&serde_json::json!({
            "schema":"elastos.capsule.bundle-signature/v1", "cid":cid, "signer_did":did, "signature":signature
        })).unwrap()).unwrap();
    }

    pub(crate) async fn check(&self, case: Case, result: anyhow::Result<CapsuleManifest>) {
        match case {
            Case::Good => {
                let manifest = result.unwrap();
                use elastos_compute::ComputeProvider as _;
                assert_eq!(manifest.name, "folder-entry");
                let handle = Compute.load(&self.folder, manifest.clone()).await.unwrap();
                Compute.start(&handle).await.unwrap();
                Compute.stop(&handle).await.unwrap();
                assert_eq!(
                    std::fs::read(self.folder.join(manifest.entrypoint)).unwrap(),
                    b"admitted folder content"
                );
            }
            _ => {
                let error = result.unwrap_err().to_string();
                assert!(error.contains("folder-entry"), "{case:?}: {error}");
                let reason = match case {
                    Case::Unsigned => "is unsigned",
                    Case::WrongSigner => "verification failed",
                    Case::BrokenDependency => "bundle_requirement_unpinned: missing-member",
                    Case::Unrecorded => "is not installed",
                    Case::Good => unreachable!(),
                };
                assert!(error.contains(reason), "{case:?}: {error}");
            }
        }
    }
}

/// Give launch-policy fixtures a real entrypoint, publisher and install record.
/// Provider fixtures also need authority metadata before admission can pass.
pub(crate) fn install_signed_folder(home: &Path, folder: &Path) {
    let key = SigningKey::from_bytes(&[42; 32]);
    let mut manifest: CapsuleManifest =
        serde_json::from_slice(&std::fs::read(folder.join("capsule.json")).unwrap()).unwrap();
    if manifest.role == elastos_common::CapsuleRole::Provider && manifest.authority.is_none() {
        manifest.authority = Some(serde_json::from_value(serde_json::json!({
            "reason": "isolated launch-policy fixture",
            "capabilities": [{"resource": "elastos://fixture/*", "actions": ["read"], "operations": ["get"]}],
            "audit_events": ["fixture.get"]
        })).unwrap());
    }
    let entrypoint = folder.join(&manifest.entrypoint);
    if !entrypoint.exists() {
        std::fs::write(&entrypoint, b"isolated fixture payload").unwrap();
    }
    manifest.validate().unwrap();
    sign_capsule(
        &key,
        &mut manifest,
        &hash_content(&std::fs::read(entrypoint).unwrap()),
    )
    .unwrap();
    std::fs::write(
        folder.join("capsule.json"),
        serde_json::to_vec(&manifest).unwrap(),
    )
    .unwrap();
    let trusted = hex::encode(key.verifying_key().to_bytes());
    std::fs::write(
        home.join("config.toml"),
        format!("dev_mode = false\ntrusted_keys = [\"{trusted}\"]\n"),
    )
    .unwrap();
    // The CLI test crate shares this fixture but cannot call the library's
    // private install writer. Write its isolated install record in that format.
    let cid = crate::stage_cmd::bundle_cid(folder).unwrap();
    let ledger = home.join("capsules/install-cids.json");
    let mut entries: std::collections::BTreeMap<String, String> = if ledger.exists() {
        serde_json::from_slice(&std::fs::read(&ledger).unwrap()).unwrap()
    } else {
        Default::default()
    };
    entries.insert(
        std::fs::canonicalize(folder)
            .unwrap()
            .to_string_lossy()
            .into_owned(),
        cid.clone(),
    );
    std::fs::write(&ledger, serde_json::to_vec(&entries).unwrap()).unwrap();
    let record = format!(
        ".{}.elastos-install-cid",
        folder.file_name().unwrap().to_str().unwrap()
    );
    std::fs::write(folder.with_file_name(record), cid).unwrap();
}

#[derive(Debug)]
pub(crate) struct Compute;
#[async_trait::async_trait]
impl elastos_compute::ComputeProvider for Compute {
    fn supports(&self, _: &elastos_common::CapsuleType) -> bool {
        true
    }
    async fn load(
        &self,
        path: &Path,
        manifest: CapsuleManifest,
    ) -> elastos_common::Result<elastos_compute::CapsuleHandle> {
        assert_eq!(
            std::fs::read(path.join(&manifest.entrypoint)).unwrap(),
            b"admitted folder content"
        );
        Ok(elastos_compute::CapsuleHandle {
            id: elastos_common::CapsuleId::new("folder-entry"),
            manifest,
            args: Vec::new(),
        })
    }
    async fn start(&self, _: &elastos_compute::CapsuleHandle) -> elastos_common::Result<()> {
        Ok(())
    }
    async fn stop(&self, _: &elastos_compute::CapsuleHandle) -> elastos_common::Result<()> {
        Ok(())
    }
    async fn status(
        &self,
        _: &elastos_compute::CapsuleHandle,
    ) -> elastos_common::Result<elastos_common::CapsuleStatus> {
        Ok(elastos_common::CapsuleStatus::Running)
    }
    async fn info(
        &self,
        handle: &elastos_compute::CapsuleHandle,
    ) -> elastos_common::Result<elastos_compute::CapsuleInfo> {
        Ok(elastos_compute::CapsuleInfo {
            id: handle.id.clone(),
            name: handle.manifest.name.clone(),
            status: elastos_common::CapsuleStatus::Running,
            memory_used_mb: 0,
        })
    }
}
