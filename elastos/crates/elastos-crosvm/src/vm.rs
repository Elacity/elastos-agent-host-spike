//! Running VM lifecycle management (crosvm)

use std::path::PathBuf;
use std::process::Stdio;

use elastos_common::{CapsuleManifest, CapsuleStatus, ElastosError, Result};
use nix::sys::signal::{self, Signal};
use nix::unistd::Pid;
use tokio::process::{Child, Command};

use crate::config::VmConfig;

/// A running crosvm VM instance
pub struct RunningVm {
    /// VM configuration
    pub config: VmConfig,

    /// Capsule manifest
    pub manifest: CapsuleManifest,

    /// Current status
    pub status: CapsuleStatus,

    /// crosvm control socket path (for `crosvm stop`)
    pub socket_path: PathBuf,

    /// crosvm process handle. It alone knows the process number: once the exit
    /// is taken, the number may belong to somebody else's process.
    process: Option<Child>,
    _executable: Option<std::sync::Arc<elastos_runtime::provider::PreparedExecutable>>,

    /// Path to crosvm binary (for `crosvm stop`)
    crosvm_bin: Option<PathBuf>,
    data_dir: PathBuf,
}

impl RunningVm {
    /// Create a new VM (not yet started)
    pub fn new(config: VmConfig, manifest: CapsuleManifest, socket_path: PathBuf) -> Self {
        Self {
            config,
            manifest,
            status: CapsuleStatus::Loading,
            socket_path,
            process: None,
            _executable: None,
            crosvm_bin: None,
            data_dir: PathBuf::new(),
        }
    }

    /// Start the VM using crosvm
    pub async fn start(
        &mut self,
        crosvm_bin: &std::path::Path,
        data_dir: &std::path::Path,
    ) -> Result<()> {
        if self.process.is_some() {
            return Err(ElastosError::Compute("VM already started".into()));
        }

        self.data_dir = data_dir.to_path_buf();
        if !crosvm_bin.is_absolute() {
            return Err(ElastosError::Compute(
                "crosvm binary requires an absolute path".into(),
            ));
        }
        let checked = elastos_runtime::provider::host_executable::checked_host_executable(
            data_dir, "crosvm", crosvm_bin,
        )
        .map_err(|err| ElastosError::Compute(format!("crosvm executable refused: {err}")))?;

        // Require KVM — no fallback
        if !std::path::Path::new("/dev/kvm").exists() {
            return Err(ElastosError::Compute(
                "/dev/kvm not available — crosvm requires KVM".into(),
            ));
        }

        // Guest networking is explicit compatibility mode only.
        // Ordinary app capsules use the serial Carrier bridge and no guest NIC.

        // Ensure socket directory exists
        if let Some(parent) = self.socket_path.parent() {
            tokio::fs::create_dir_all(parent).await.map_err(|e| {
                ElastosError::Compute(format!("Failed to create socket dir: {}", e))
            })?;
        }

        // Ensure crosvm pivot-root directory exists (avoids host /var/empty dependency).
        if let Some(ref pivot_root) = self.config.pivot_root_dir {
            tokio::fs::create_dir_all(pivot_root).await.map_err(|e| {
                ElastosError::Compute(format!(
                    "Failed to create crosvm pivot-root dir '{}': {}",
                    pivot_root.display(),
                    e
                ))
            })?;
        }

        if let Some(ref network) = self.config.network {
            tracing::info!(
                "Setting up guest-network TAP for VM '{}': tap={} host={} guest={}",
                self.manifest.name,
                network.tap_name,
                network.host_ip,
                network.guest_ip
            );
            network.setup().map_err(|e| {
                ElastosError::Compute(format!(
                    "guest-network TAP setup failed for '{}': {}",
                    self.manifest.name, e
                ))
            })?;
        }

        // Ensure socket directory exists and is writable.
        // setcap binaries run with AT_SECURE which may restrict /tmp access.
        if let Some(parent) = self.socket_path.parent() {
            tokio::fs::create_dir_all(parent).await.ok();
        }
        let _ = tokio::fs::remove_file(&self.socket_path).await;

        // Build crosvm run command
        let crosvm_args = self.config.to_crosvm_args();

        tracing::info!(
            "Starting crosvm VM '{}': {} run --socket {} {}",
            self.manifest.name,
            crosvm_bin.display(),
            self.socket_path.display(),
            crosvm_args.join(" ")
        );

        // Spawn: crosvm run --socket <path> [vm args...]
        let prepared = checked.verify_at_spawn().map_err(ElastosError::Compute)?;
        let executable_path = prepared.exec_path().to_path_buf();
        let mut command = Command::new(executable_path);
        let executable = prepared
            .bind_command(command.as_std_mut())
            .map_err(ElastosError::Compute)?;
        command
            .arg("run")
            .arg("--socket")
            .arg(&self.socket_path)
            .args(&crosvm_args)
            .kill_on_drop(true);

        if self.config.interactive_stdio {
            command
                .stdin(Stdio::inherit())
                .stdout(Stdio::inherit())
                .stderr(Stdio::inherit());
        } else {
            command
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
        }

        let mut child = command.spawn().map_err(|e| {
            if let Some(ref network) = self.config.network {
                let _ = network.teardown();
            }
            ElastosError::Compute(format!("Failed to start crosvm: {}", e))
        })?;

        // Forward VM serial output through tracing.
        if !self.config.interactive_stdio {
            if let Some(stdout) = child.stdout.take() {
                tokio::spawn(async move {
                    use tokio::io::AsyncBufReadExt;
                    let reader = tokio::io::BufReader::new(stdout);
                    let mut lines = reader.lines();
                    while let Ok(Some(line)) = lines.next_line().await {
                        tracing::info!(target: "vm_console", "{}", line);
                    }
                });
            }
            if let Some(stderr) = child.stderr.take() {
                tokio::spawn(async move {
                    use tokio::io::AsyncBufReadExt;
                    let reader = tokio::io::BufReader::new(stderr);
                    let mut lines = reader.lines();
                    while let Ok(Some(line)) = lines.next_line().await {
                        tracing::warn!(target: "vm_console", "{}", line);
                    }
                });
            }
        }

        self.process = Some(child);
        self._executable = Some(executable);
        self.status = CapsuleStatus::Running;
        self.crosvm_bin = Some(crosvm_bin.to_path_buf());

        tracing::info!(
            "crosvm VM '{}' started (pid: {:?})",
            self.manifest.name,
            self.pid(),
        );

        Ok(())
    }

    /// Stop the VM gracefully (via `crosvm stop` or SIGTERM)
    pub async fn stop(&mut self) -> Result<()> {
        // Try `crosvm stop` via control socket first.
        // A refused control helper still leaves signal and network cleanup owned here.
        let control = async {
            if !self.socket_path.exists() {
                return Err(ElastosError::Compute(
                    "crosvm control socket is unavailable".into(),
                ));
            }
            let crosvm = self.crosvm_bin.as_deref().ok_or_else(|| {
                ElastosError::Compute("crosvm stop has no admitted executable path".into())
            })?;
            let checked = elastos_runtime::provider::host_executable::checked_host_executable(
                &self.data_dir,
                "crosvm",
                crosvm,
            )
            .map_err(|err| ElastosError::Compute(format!("crosvm executable refused: {err}")))?;
            let prepared = checked.verify_at_spawn().map_err(ElastosError::Compute)?;
            let crosvm = prepared.exec_path().to_path_buf();
            let mut command = tokio::process::Command::new(crosvm);
            let _executable = prepared
                .bind_command(command.as_std_mut())
                .map_err(ElastosError::Compute)?;
            command
                .arg("stop")
                .arg(&self.socket_path)
                .output()
                .await
                .map_err(|error| ElastosError::Compute(error.to_string()))
        }
        .await;
        match control {
            Ok(output) if output.status.success() => {
                tracing::info!(
                    "crosvm VM '{}' stopped via control socket",
                    self.manifest.name
                );
            }
            result => {
                tracing::warn!(
                    "crosvm control stop refused or failed: {:?}; sending SIGTERM",
                    result
                );
                if let Some(pid) = self.pid() {
                    if let Err(error) = signal::kill(Pid::from_raw(pid as i32), Signal::SIGTERM) {
                        tracing::warn!("Failed to send SIGTERM to VM: {error}");
                    }
                }
            }
        }

        // Wait for process to exit
        if let Some(ref mut child) = self.process {
            match tokio::time::timeout(std::time::Duration::from_secs(10), child.wait()).await {
                Ok(Ok(status)) => {
                    tracing::info!(
                        "crosvm VM '{}' exited with status: {}",
                        self.manifest.name,
                        status
                    );
                }
                Ok(Err(e)) => {
                    tracing::warn!("Error waiting for VM to exit: {}", e);
                }
                Err(_) => {
                    tracing::warn!("VM did not exit within timeout, killing");
                    self.kill().await?;
                }
            }
        }

        self.process = None;
        self._executable = None;
        self.status = CapsuleStatus::Stopped;

        // Clean up socket
        let _ = tokio::fs::remove_file(&self.socket_path).await;
        if let Some(ref network) = self.config.network {
            let _ = network.teardown();
        }

        Ok(())
    }

    /// Force kill the VM
    pub async fn kill(&mut self) -> Result<()> {
        if let Some(pid) = self.pid() {
            let nix_pid = Pid::from_raw(pid as i32);
            if let Err(e) = signal::kill(nix_pid, Signal::SIGKILL) {
                tracing::warn!("Failed to send SIGKILL to VM: {}", e);
            }
        }

        if let Some(ref mut child) = self.process {
            let _ = child.wait().await;
        }

        self.process = None;
        self._executable = None;
        self.status = CapsuleStatus::Stopped;

        // Clean up socket
        let _ = tokio::fs::remove_file(&self.socket_path).await;
        if let Some(ref network) = self.config.network {
            let _ = network.teardown();
        }

        Ok(())
    }

    /// Wait for the VM process to exit. Returns the exit status.
    pub async fn wait_for_exit(&mut self) -> Result<std::process::ExitStatus> {
        match self.process.as_mut() {
            Some(child) => child
                .wait()
                .await
                .map_err(|e| ElastosError::Compute(format!("wait failed: {}", e))),
            None => Err(ElastosError::Compute("no VM process to wait on".into())),
        }
    }

    /// Check if the VM is running. One that ended is not, also while nobody has
    /// taken its exit yet; this look leaves the exit for `wait_for_exit`.
    pub fn is_running(&self) -> bool {
        let Some(pid) = self.pid() else {
            return false;
        };
        // SAFETY: waitid writes only the structure that this function owns.
        unsafe {
            let mut ended: libc::siginfo_t = std::mem::zeroed();
            let options = libc::WEXITED | libc::WNOHANG | libc::WNOWAIT;
            libc::waitid(libc::P_PID, pid as libc::id_t, &mut ended, options) == 0
                && ended.si_signo == 0
        }
    }

    /// Get the VM's HTTP port (if configured)
    pub fn http_port(&self) -> Option<u16> {
        self.config.http_port
    }

    /// Get the VM's process ID, until its exit is taken
    pub fn pid(&self) -> Option<u32> {
        self.process.as_ref().and_then(Child::id)
    }
}

impl Drop for RunningVm {
    fn drop(&mut self) {
        // Try to clean up the VM if it's still running
        if let Some(pid) = self.pid() {
            let nix_pid = Pid::from_raw(pid as i32);
            let _ = signal::kill(nix_pid, Signal::SIGKILL);
        }
        if let Some(ref network) = self.config.network {
            let _ = network.teardown();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use elastos_common::{CapsuleType, MicroVmConfig, ResourceLimits};

    fn fixture(socket: PathBuf) -> RunningVm {
        let manifest = CapsuleManifest {
            schema: elastos_common::SCHEMA_V1.into(),
            version: "0.1.0".into(),
            name: "test-vm".into(),
            description: None,
            author: None,
            role: elastos_common::CapsuleRole::App,
            capsule_type: CapsuleType::MicroVM,
            runtime_abi: None,
            bus_contract: None,
            wit_world_sha256: None,
            wit_interfaces: Default::default(),
            execution: None,
            projections: Vec::new(),
            entrypoint: "rootfs.ext4".into(),
            requires: Vec::new(),
            provides: None,
            capabilities: Vec::new(),
            interfaces: Vec::new(),
            resources: ResourceLimits {
                memory_mb: 256,
                cpu_shares: 100,
                gpu: false,
                model_tokens: None,
            },
            permissions: Default::default(),
            microvm: Some(MicroVmConfig {
                kernel: Some("kernel/vmlinux".into()),
                boot_args: "console=ttyS0".into(),
                http_port: Some(4100),
                vcpu_count: Some(2),
                rootfs_cid: None,
                kernel_cid: None,
                rootfs_size: None,
                persistent_storage_mb: None,
            }),
            providers: None,
            authority: None,
            icon: None,
            viewer: None,
            window_policy: None,
            model_content: None,
            agent: None,
            asks: Vec::new(),
            access: None,
            part_makers: Default::default(),
            signature: None,
        };
        let config = VmConfig::from_manifest(
            &manifest,
            std::path::Path::new("/fixture"),
            std::path::Path::new("/fixture/kernel"),
        );
        RunningVm::new(config, manifest, socket)
    }

    #[tokio::test]
    async fn start_refuses_relative_crosvm_before_host_setup() {
        let root = tempfile::tempdir().unwrap();
        let manifest = CapsuleManifest {
            schema: elastos_common::SCHEMA_V1.into(),
            version: "0.1.0".into(),
            name: "relative-crosvm-test".into(),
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
            part_makers: Default::default(),
            capabilities: Vec::new(),
            interfaces: Vec::new(),
            resources: Default::default(),
            permissions: Default::default(),
            microvm: None,
            providers: None,
            icon: None,
            viewer: None,
            signature: None,
        };
        let config = VmConfig::from_manifest(&manifest, root.path(), &root.path().join("kernel"));
        let socket = root.path().join("sockets/vm.sock");
        let mut vm = RunningVm::new(config, manifest, socket.clone());
        for path in ["crosvm", "bin/crosvm", "./crosvm", ""] {
            let error = vm
                .start(std::path::Path::new(path), root.path())
                .await
                .unwrap_err();
            assert!(error
                .to_string()
                .contains("crosvm binary requires an absolute path"));
            assert!(vm.process.is_none());
            assert!(vm.crosvm_bin.is_none());
            assert!(!socket.parent().unwrap().exists());
        }
    }

    #[tokio::test]
    async fn start_refuses_unadmitted_helper_through_real_entrypoint() {
        let root = tempfile::tempdir().unwrap();
        let mut vm = fixture(root.path().join("vm.sock"));
        let error = vm
            .start(std::path::Path::new("unchecked-crosvm"), root.path())
            .await
            .unwrap_err();
        assert!(error.to_string().contains("absolute path"), "{error}");
        assert!(vm.process.is_none());
        assert_eq!(vm.data_dir, root.path());
    }

    #[tokio::test]
    async fn start_reads_the_callers_custom_home() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("sources.json"), b"[]").unwrap();
        std::fs::set_permissions(root.path().join("sources.json"), {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::Permissions::from_mode(0o600)
        })
        .unwrap();
        let mut vm = fixture(root.path().join("vm.sock"));
        let error = vm
            .start(&root.path().join("crosvm"), root.path())
            .await
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("Trusted sources metadata is invalid"),
            "{error}"
        );
        assert_eq!(vm.data_dir, root.path());
        assert!(vm.process.is_none());
    }

    #[tokio::test]
    async fn a_vm_that_ended_has_no_process_number_and_keeps_its_exit() {
        let root = tempfile::tempdir().unwrap();
        let mut vm = fixture(root.path().join("vm.sock"));
        assert!(vm.pid().is_none());
        assert!(!vm.is_running());
        let mut child = Command::new("/bin/sh")
            .args(["-c", "read line; exit 7"])
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        let pid = child.id();
        let held = child.stdin.take();
        vm.process = Some(child);
        assert!(vm.is_running());
        assert_eq!(vm.pid(), pid);

        // Nobody waits for it. It is over all the same, and its exit is still there.
        drop(held);
        tokio::time::timeout(std::time::Duration::from_secs(15), async {
            while vm.is_running() {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("a process that ended is not running");
        assert_eq!(vm.pid(), pid);
        assert_eq!(vm.wait_for_exit().await.unwrap().code(), Some(7));

        // From here on the number is free for any other process of this computer.
        assert_eq!(vm.pid(), None);
        assert!(!vm.is_running());
        assert_eq!(vm.wait_for_exit().await.unwrap().code(), Some(7));
        vm.kill().await.unwrap();
    }

    #[tokio::test]
    async fn stop_reaps_running_process_when_control_executable_is_refused() {
        let root = tempfile::tempdir().unwrap();
        let socket = root.path().join("vm.sock");
        std::fs::write(&socket, b"control socket fixture").unwrap();
        let mut vm = fixture(socket.clone());
        let child = Command::new("/bin/sleep").arg("60").spawn().unwrap();
        let pid = child.id().unwrap();
        vm.process = Some(child);
        vm.crosvm_bin = Some(PathBuf::from("unchecked-crosvm"));
        vm.status = CapsuleStatus::Running;
        tokio::time::timeout(std::time::Duration::from_secs(15), vm.stop())
            .await
            .unwrap()
            .unwrap();
        assert!(vm.process.is_none());
        assert!(vm.pid().is_none());
        assert_eq!(vm.status, CapsuleStatus::Stopped);
        assert!(!socket.exists());
        assert_eq!(
            unsafe { libc::kill(pid as i32, 0) },
            -1,
            "VM process survived refusal"
        );
    }
}
