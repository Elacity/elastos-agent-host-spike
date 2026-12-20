use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Weak};

use async_trait::async_trait;
use elastos_common::CapsuleManifest;
use elastos_runtime::provider::ProviderRegistry;

fn localhost_provider_status(data_dir: &std::path::Path, scheme: &str, fallback: &str) -> String {
    if scheme == "localhost" && crate::local_apps::local_apps_refusal(data_dir).is_some() {
        return crate::local_apps::LOCAL_APPS_OFF_TO_OTHERS.to_string();
    }
    fallback.to_string()
}

#[derive(Debug, Clone)]
pub struct InspectEntry {
    pub id: String,
    pub name: String,
    pub status: String,
    pub capsule_type: String,
    pub manifest: Option<CapsuleManifest>,
    pub cid: Option<String>,
}

#[async_trait]
pub trait InspectSource: Send + Sync {
    async fn inspect_list(&self) -> Vec<InspectEntry>;
    async fn inspect_get(&self, id: &str) -> Option<InspectEntry>;
}

pub struct RegistryInspectSource {
    registry: Weak<ProviderRegistry>,
    data_dir: PathBuf,
}

impl RegistryInspectSource {
    pub fn new(registry: Weak<ProviderRegistry>, data_dir: PathBuf) -> Self {
        Self { registry, data_dir }
    }

    fn scheme_entry(&self, scheme: String) -> InspectEntry {
        let status = match self.registry.upgrade() {
            Some(_) => localhost_provider_status(&self.data_dir, &scheme, "running"),
            None => "running".to_string(),
        };
        InspectEntry {
            id: format!("provider:{scheme}"),
            name: scheme,
            status,
            capsule_type: "provider".to_string(),
            manifest: None,
            cid: None,
        }
    }
}

#[async_trait]
impl InspectSource for RegistryInspectSource {
    async fn inspect_list(&self) -> Vec<InspectEntry> {
        let Some(registry) = self.registry.upgrade() else {
            return Vec::new();
        };
        let mut schemes = registry.schemes().await;
        schemes.extend(registry.sub_provider_schemes().await);
        schemes.sort();
        schemes.dedup();
        schemes
            .into_iter()
            .map(|scheme| self.scheme_entry(scheme))
            .collect()
    }

    async fn inspect_get(&self, id: &str) -> Option<InspectEntry> {
        let scheme = id.strip_prefix("provider:")?;
        let registry = self.registry.upgrade()?;
        let is_known = registry.has_provider(scheme).await
            || registry
                .sub_provider_schemes()
                .await
                .iter()
                .any(|known| known == scheme);
        is_known.then(|| self.scheme_entry(scheme.to_string()))
    }
}

pub struct CatalogInspectSource {
    capsules_dir: PathBuf,
    registry: Weak<ProviderRegistry>,
    data_dir: PathBuf,
}

impl CatalogInspectSource {
    pub fn new(capsules_dir: PathBuf, registry: Weak<ProviderRegistry>, data_dir: PathBuf) -> Self {
        Self {
            capsules_dir,
            registry,
            data_dir,
        }
    }

    async fn running_schemes(&self) -> HashSet<String> {
        let Some(registry) = self.registry.upgrade() else {
            return HashSet::new();
        };
        let mut schemes: HashSet<String> = registry.schemes().await.into_iter().collect();
        schemes.extend(registry.sub_provider_schemes().await);
        schemes
    }

    async fn catalog_cids(&self) -> HashMap<String, String> {
        let Some(path) = self
            .capsules_dir
            .parent()
            .map(|path| path.join("components.json"))
        else {
            return HashMap::new();
        };
        let Ok(data) = tokio::fs::read_to_string(path).await else {
            return HashMap::new();
        };
        serde_json::from_str::<crate::setup::ComponentsManifest>(&data)
            .map(|manifest| {
                manifest
                    .capsules
                    .into_iter()
                    .filter(|(_, entry)| !entry.cid.is_empty())
                    .map(|(name, entry)| (name, entry.cid))
                    .collect()
            })
            .unwrap_or_default()
    }

    async fn read_entry(
        &self,
        name: &str,
        running: &HashSet<String>,
        cid: Option<String>,
    ) -> Option<InspectEntry> {
        if name.contains('/') || name.contains("..") {
            return None;
        }
        let path = self.capsules_dir.join(name).join("capsule.json");
        let data = elastos_common::capsule_manifest_file::read(&path).ok()?;
        let manifest: CapsuleManifest = serde_json::from_slice(&data).ok()?;
        let is_running = super::dispatch::provided_scheme(&manifest)
            .map(|scheme| running.contains(&scheme))
            .unwrap_or(false);
        let fallback = if is_running { "running" } else { "installed" };
        let status = if manifest.name == "localhost-provider"
            || manifest
                .provides
                .as_deref()
                .and_then(elastos_common::localhost::parse_localhost_uri)
                .is_some()
        {
            match self.registry.upgrade() {
                Some(_) => localhost_provider_status(&self.data_dir, "localhost", fallback),
                None => fallback.to_string(),
            }
        } else {
            fallback.to_string()
        };
        Some(InspectEntry {
            id: format!("capsule:{name}"),
            name: manifest.name.clone(),
            status,
            capsule_type: format!("{:?}", manifest.capsule_type).to_lowercase(),
            manifest: Some(manifest),
            cid,
        })
    }
}

#[async_trait]
impl InspectSource for CatalogInspectSource {
    async fn inspect_list(&self) -> Vec<InspectEntry> {
        let running = self.running_schemes().await;
        let cids = self.catalog_cids().await;
        let mut entries = Vec::new();
        let Ok(mut dirs) = tokio::fs::read_dir(&self.capsules_dir).await else {
            return entries;
        };
        while let Ok(Some(dir)) = dirs.next_entry().await {
            let is_dir = dir.file_type().await.map(|ty| ty.is_dir()).unwrap_or(false);
            if !is_dir {
                continue;
            }
            let Some(name) = dir.file_name().to_str().map(str::to_string) else {
                continue;
            };
            if let Some(entry) = self
                .read_entry(&name, &running, cids.get(&name).cloned())
                .await
            {
                entries.push(entry);
            }
        }
        entries
    }

    async fn inspect_get(&self, id: &str) -> Option<InspectEntry> {
        let name = id.strip_prefix("capsule:").unwrap_or(id);
        let running = self.running_schemes().await;
        let cid = self.catalog_cids().await.get(name).cloned();
        self.read_entry(name, &running, cid).await
    }
}

pub struct AggregateInspectSource {
    sources: Vec<Arc<dyn InspectSource>>,
}

impl AggregateInspectSource {
    pub fn new(sources: Vec<Arc<dyn InspectSource>>) -> Self {
        Self { sources }
    }
}

#[async_trait]
impl InspectSource for AggregateInspectSource {
    async fn inspect_list(&self) -> Vec<InspectEntry> {
        let mut seen = HashSet::new();
        let mut entries = Vec::new();
        for source in &self.sources {
            for entry in source.inspect_list().await {
                if seen.insert(entry.id.clone()) {
                    entries.push(entry);
                }
            }
        }
        entries
    }

    async fn inspect_get(&self, id: &str) -> Option<InspectEntry> {
        for source in &self.sources {
            if let Some(entry) = source.inspect_get(id).await {
                return Some(entry);
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[tokio::test(flavor = "current_thread")]
    async fn ns1_catalog_distinguishes_services_from_file_roots() {
        let tmp = tempfile::tempdir().unwrap();
        let registry = Arc::new(ProviderRegistry::new());
        let catalog =
            CatalogInspectSource::new(tmp.path().into(), Arc::downgrade(&registry), PathBuf::new());
        let dir = tmp.path().join("model");
        std::fs::create_dir(&dir).unwrap();
        let mut manifest: CapsuleManifest = serde_json::from_str(include_str!(
            "../../../../../capsules/model-provider/capsule.json"
        ))
        .unwrap();
        let running = HashSet::from(["model".to_string()]);
        let off = crate::local_apps::LOCAL_APPS_OFF_TO_OTHERS;
        let _guard = crate::local_apps::lock_local_apps_for_test();
        crate::local_apps::set_local_apps_refusal_for_test(Some("local files unavailable".into()));
        for (uri, status) in [
            ("localhost://model/*", "running"),
            ("elastos://model/*", "running"),
            ("localhost://models/*", "installed"),
            ("elastos://model/invalid", "installed"),
            ("localhost://Users/*", off),
        ] {
            manifest.provides = Some(uri.to_string());
            let bytes = serde_json::to_vec(&manifest).unwrap();
            std::fs::write(dir.join("capsule.json"), bytes).unwrap();
            let entry = catalog.read_entry("model", &running, None).await.unwrap();
            assert_eq!(entry.status, status, "{uri}");
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn localhost_refusal_is_the_provider_status() {
        let _guard = crate::local_apps::lock_local_apps_for_test();
        let sentence = "Users/note.bin is not readable. Make it readable or move it out of the folder, then restart.";
        crate::local_apps::set_local_apps_refusal_for_test(Some(sentence.to_string()));
        let registry = Arc::new(ProviderRegistry::new());
        crate::provider_claims::replace_builtin(
            &registry,
            "test",
            Arc::new(crate::local_apps::RefusingLocalhostProvider::new(
                sentence.to_string(),
            )),
        )
        .await
        .expect("test provider claim");
        let registry_source = RegistryInspectSource::new(Arc::downgrade(&registry), PathBuf::new());
        let entry = registry_source
            .inspect_get("provider:localhost")
            .await
            .unwrap();
        assert_eq!(entry.status, crate::local_apps::LOCAL_APPS_OFF_TO_OTHERS);
        assert!(!entry.status.contains("note.bin"));
        let capsules = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../capsules");
        let catalog =
            CatalogInspectSource::new(capsules, Arc::downgrade(&registry), PathBuf::new());
        let entry = catalog
            .inspect_get("capsule:localhost-provider")
            .await
            .unwrap();
        assert_eq!(entry.status, crate::local_apps::LOCAL_APPS_OFF_TO_OTHERS);
        assert!(!entry.status.contains("note.bin"), "{}", entry.status);
        assert!(sentence.contains("note.bin"));
    }
}
