//! crosvm compute provider implementation

use async_trait::async_trait;
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use tokio::sync::RwLock;

use elastos_common::{
    CapsuleId, CapsuleManifest, CapsuleStatus, CapsuleType, ElastosError, Result,
};
use elastos_compute::{CapsuleHandle, CapsuleInfo, ComputeProvider};

use crate::config::{CrosvmConfig, VmConfig};
use crate::network::NetworkConfig;
use crate::rootfs::RootfsManager;
use crate::vm::RunningVm;

/// crosvm compute provider for running MicroVM capsules
/// Says whether this kernel of the Home may start a machine.
pub type KernelCheck = fn(&Path) -> std::result::Result<(), String>;

pub struct CrosvmProvider {
    kernel_check: KernelCheck,

    /// Configuration
    config: CrosvmConfig,

    /// Running VMs indexed by capsule ID
    vms: Arc<RwLock<HashMap<CapsuleId, RunningVm>>>,

    /// Rootfs manager for overlays
    rootfs_manager: RootfsManager,
}

impl CrosvmProvider {
    /// Create a new crosvm provider. It asks `kernel_check` at each load of a
    /// machine that starts with the kernel of the Home.
    pub fn new(config: CrosvmConfig, kernel_check: KernelCheck) -> Result<Self> {
        config
            .validate()
            .map_err(|e| ElastosError::Compute(e.to_string()))?;

        let rootfs_manager = RootfsManager::new(&config.rootfs_cache_dir);

        Ok(Self {
            kernel_check,
            config,
            vms: Arc::new(RwLock::new(HashMap::new())),
            rootfs_manager,
        })
    }

    /// Initialize the provider (create directories, etc.)
    pub async fn init(&self) -> Result<()> {
        tokio::fs::create_dir_all(&self.config.socket_dir)
            .await
            .map_err(|e| ElastosError::Compute(format!("Failed to create socket dir: {}", e)))?;

        self.rootfs_manager.init().await?;

        Ok(())
    }

    /// Get the socket path for a VM
    fn socket_path(&self, capsule_id: &CapsuleId) -> std::path::PathBuf {
        self.config
            .socket_dir
            .join(format!("{}.sock", capsule_id.0))
    }
}

#[async_trait]
impl ComputeProvider for CrosvmProvider {
    async fn load(&self, path: &Path, manifest: CapsuleManifest) -> Result<CapsuleHandle> {
        if manifest.capsule_type != CapsuleType::MicroVM {
            return Err(ElastosError::Compute(format!(
                "CrosvmProvider only supports MicroVM capsules, got: {:?}",
                manifest.capsule_type
            )));
        }

        let rootfs_path = path.join(&manifest.entrypoint);
        if !rootfs_path.exists() {
            return Err(ElastosError::CapsuleNotFound(format!(
                "Rootfs not found: {}",
                rootfs_path.display()
            )));
        }

        let vm_config = VmConfig::from_manifest(&manifest, path, &self.config.kernel_path);

        if !vm_config.kernel_path.exists() {
            return Err(ElastosError::Compute(format!(
                "Kernel not found: {}",
                vm_config.kernel_path.display()
            )));
        }

        // An app's own kernel is one of its checked files.
        if vm_config.kernel_path == self.config.kernel_path {
            (self.kernel_check)(&vm_config.kernel_path)
                .map_err(|why| ElastosError::Compute(format!("guest kernel refused: {why}")))?;
        }

        let id = CapsuleId::new(format!("microvm-{}", uuid::Uuid::new_v4()));
        let socket_path = self.socket_path(&id);

        let overlay_path = self
            .rootfs_manager
            .get_or_create_overlay(&vm_config.vm_id, &rootfs_path)
            .await?;

        let mut vm_config = vm_config;
        vm_config.rootfs_path = overlay_path;

        if let Some(size_mb) = manifest
            .microvm
            .as_ref()
            .and_then(|m| m.persistent_storage_mb)
        {
            if size_mb > 0 {
                let data_path = self
                    .rootfs_manager
                    .get_or_create_data_disk(&manifest.name, size_mb)
                    .await?;
                vm_config.data_disk_path = Some(data_path);
            }
        }

        let vm = RunningVm::new(vm_config, manifest.clone(), socket_path);

        self.vms.write().await.insert(id.clone(), vm);

        tracing::info!("Loaded MicroVM capsule '{}' with ID {}", manifest.name, id);

        Ok(CapsuleHandle {
            id,
            manifest,
            args: vec![],
        })
    }

    async fn start(&self, handle: &CapsuleHandle) -> Result<()> {
        let mut vms = self.vms.write().await;

        let vm = vms
            .get_mut(&handle.id)
            .ok_or_else(|| ElastosError::CapsuleNotFound(handle.id.0.clone()))?;

        vm.start(&self.config.crosvm_bin, &self.config.data_dir)
            .await?;

        Ok(())
    }

    async fn stop(&self, handle: &CapsuleHandle) -> Result<()> {
        let mut vms = self.vms.write().await;

        if let Some(vm) = vms.get_mut(&handle.id) {
            vm.stop().await?;

            self.rootfs_manager.remove_overlay(&vm.config.vm_id).await?;
        }

        Ok(())
    }

    async fn status(&self, handle: &CapsuleHandle) -> Result<CapsuleStatus> {
        let vms = self.vms.read().await;

        let vm = vms
            .get(&handle.id)
            .ok_or_else(|| ElastosError::CapsuleNotFound(handle.id.0.clone()))?;

        if vm.is_running() {
            Ok(CapsuleStatus::Running)
        } else {
            Ok(vm.status)
        }
    }

    async fn info(&self, handle: &CapsuleHandle) -> Result<CapsuleInfo> {
        let vms = self.vms.read().await;

        let vm = vms
            .get(&handle.id)
            .ok_or_else(|| ElastosError::CapsuleNotFound(handle.id.0.clone()))?;

        Ok(CapsuleInfo {
            id: handle.id.clone(),
            name: vm.manifest.name.clone(),
            status: vm.status,
            memory_used_mb: vm.config.mem_size_mib,
        })
    }

    fn supports(&self, capsule_type: &CapsuleType) -> bool {
        matches!(capsule_type, CapsuleType::MicroVM)
    }
}

impl CrosvmProvider {
    /// Configure session credentials for a VM before starting it
    pub async fn set_session_for_vm(
        &self,
        capsule_id: &CapsuleId,
        token: &str,
        api_addr: &str,
    ) -> Result<()> {
        let mut vms = self.vms.write().await;

        let vm = vms
            .get_mut(capsule_id)
            .ok_or_else(|| ElastosError::CapsuleNotFound(capsule_id.0.clone()))?;

        vm.config = vm.config.clone().with_session(token, api_addr);

        tracing::info!(
            "Configured session for VM {}: token={}..., api={}",
            capsule_id,
            &token[..8.min(token.len())],
            api_addr
        );

        Ok(())
    }

    /// Attach explicit guest-network TAP for a VM before start.
    pub async fn set_network_for_vm(
        &self,
        capsule_id: &CapsuleId,
        network: NetworkConfig,
    ) -> Result<()> {
        let mut vms = self.vms.write().await;

        let vm = vms
            .get_mut(capsule_id)
            .ok_or_else(|| ElastosError::CapsuleNotFound(capsule_id.0.clone()))?;

        vm.config.network = Some(network.clone());

        tracing::info!(
            "Configured guest-network TAP for VM {}: host={} guest={}",
            capsule_id,
            network.host_ip,
            network.guest_ip
        );

        Ok(())
    }

    /// Get the network config for a VM (if TAP was configured).
    pub async fn get_network_for_vm(&self, capsule_id: &CapsuleId) -> Option<NetworkConfig> {
        let vms = self.vms.read().await;
        vms.get(capsule_id).and_then(|vm| vm.config.network.clone())
    }

    /// Append boot arguments to a VM before start.
    pub async fn append_boot_args_for_vm(&self, capsule_id: &CapsuleId, args: &str) -> Result<()> {
        let mut vms = self.vms.write().await;
        let vm = vms
            .get_mut(capsule_id)
            .ok_or_else(|| ElastosError::CapsuleNotFound(capsule_id.0.clone()))?;
        vm.config.boot_args = format!("{} {}", vm.config.boot_args, args);
        Ok(())
    }

    /// Get the VM ID for a capsule (needed for session creation)
    pub async fn get_vm_id(&self, capsule_id: &CapsuleId) -> Option<String> {
        let vms = self.vms.read().await;
        vms.get(capsule_id).map(|vm| vm.config.vm_id.clone())
    }

    /// Get the HTTP port configured for a VM (if any)
    pub async fn http_port(&self, handle: &CapsuleHandle) -> Result<Option<u16>> {
        let vms = self.vms.read().await;
        let vm = vms
            .get(&handle.id)
            .ok_or_else(|| ElastosError::CapsuleNotFound(handle.id.0.clone()))?;
        Ok(vm.http_port())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_crosvm_provider_supports() {
        assert!(matches!(CapsuleType::MicroVM, CapsuleType::MicroVM));
        assert!(!matches!(CapsuleType::Wasm, CapsuleType::MicroVM));
        assert!(!matches!(CapsuleType::Oci, CapsuleType::MicroVM));
    }

    /// Every load asks about the kernel of the Home. An app with a kernel of
    /// its own among its files is not asked about that one.
    #[tokio::test]
    async fn a_machine_loads_only_with_an_admitted_kernel() {
        let home = tempfile::tempdir().unwrap();
        let file = |name: &str| {
            let path = home.path().join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, b"ext4 virtio_blk virtio_pci").unwrap();
            path
        };
        let app = home.path().join("app");
        file("app/rootfs.ext4");
        file("app/boot/vmlinux");
        let mut config = CrosvmConfig::new()
            .with_crosvm_bin(file("bin/crosvm"))
            .with_kernel_path(file("bin/vmlinux"))
            .with_rootfs_cache_dir(home.path().join("cache"));
        config.socket_dir = home.path().join("sockets");
        let refused: KernelCheck = |kernel| {
            assert!(kernel.ends_with("bin/vmlinux"));
            Err("it is not in the signed release".into())
        };
        for (own, check, loads) in [
            (None, refused, false),
            (None, (|_| Ok(())) as KernelCheck, true),
            (Some("boot/vmlinux"), refused, true),
        ] {
            let provider = CrosvmProvider::new(config.clone(), check).unwrap();
            provider.init().await.unwrap();
            let manifest = CapsuleManifest {
                schema: elastos_common::SCHEMA_V1.into(),
                version: "0.1.0".into(),
                name: "machine".into(),
                description: None,
                author: None,
                role: elastos_common::CapsuleRole::App,
                capsule_type: elastos_common::CapsuleType::MicroVM,
                runtime_abi: None,
                bus_contract: None,
                wit_world_sha256: None,
                wit_interfaces: Default::default(),
                execution: None,
                projections: Vec::new(),
                window_policy: None,
                model_content: None,
                entrypoint: "rootfs.ext4".into(),
                requires: Vec::new(),
                provides: None,
                authority: None,
                agent: None,
                asks: Vec::new(),
                access: None,
                capabilities: Vec::new(),
                interfaces: Vec::new(),
                resources: Default::default(),
                permissions: Default::default(),
                microvm: Some(elastos_common::MicroVmConfig {
                    kernel: own.map(str::to_owned),
                    ..Default::default()
                }),
                providers: None,
                icon: None,
                viewer: None,
                signature: None,
            };
            let loaded = provider.load(&app, manifest).await;
            assert_eq!(loaded.is_ok(), loads, "{own:?}");
            if let Err(error) = loaded {
                assert!(
                    error.to_string().contains("guest kernel refused"),
                    "{error}"
                );
            }
        }
    }
}
