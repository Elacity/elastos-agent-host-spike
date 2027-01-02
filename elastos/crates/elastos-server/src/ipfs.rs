//! IpfsBridge: typed Rust wrapper around the ipfs-provider wire protocol.
//!
//! All IPFS operations in the runtime go through this bridge. The bridge
//! delegates to a `ProviderBridge` subprocess that speaks JSON over stdin/stdout.

use std::sync::Arc;

use base64::Engine;

use elastos_common::held_path::{HeldName, NameKind};
use elastos_runtime::provider;

/// Runtime selects the backend lifetime from its command, before provider Init.
/// User-role backends retain idle stop; native IPFS root selection stays unchanged.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum IpfsHostRole {
    #[default]
    User,
    Gateway,
}

pub fn ipfs_provider_config(role: IpfsHostRole) -> provider::BridgeProviderConfig {
    provider::BridgeProviderConfig {
        extra: serde_json::json!({"runtime_host_role": match role {
            IpfsHostRole::User => "user",
            IpfsHostRole::Gateway => "gateway",
        }}),
        ..Default::default()
    }
}

/// Removes files that a stopped Home left between itself and the provider.
pub fn clear_exchange(home: &std::path::Path) -> std::io::Result<()> {
    crate::ipfs_exchange::clear(home)
}

#[derive(Debug, Clone, serde::Deserialize)]
pub struct IpfsStatus {
    #[serde(default)]
    pub api_endpoint: Option<String>,
    #[serde(default)]
    pub gateway_endpoint: Option<String>,
    #[serde(default)]
    pub kubo_pid: Option<u32>,
}

/// Thin wrapper that converts typed Rust calls to ipfs-provider wire protocol JSON.
pub struct IpfsBridge {
    bridge: Arc<provider::ProviderBridge>,
    home: std::path::PathBuf,
}

impl IpfsBridge {
    /// Create an IpfsBridge from an already-spawned provider bridge.
    /// `home` is the Home that bridge was started for: files reach the
    /// provider and come back through its exchange folders.
    pub fn new(bridge: Arc<provider::ProviderBridge>, home: std::path::PathBuf) -> Self {
        Self { bridge, home }
    }

    // ── Write ops ───────────────────────────────────────────────

    pub async fn add_bytes(&self, content: &[u8], filename: &str) -> anyhow::Result<String> {
        let data_b64 = base64::engine::general_purpose::STANDARD.encode(content);
        let req = serde_json::json!({
            "op": "add_bytes",
            "data": data_b64,
            "filename": filename,
            "pin": true,
        });
        let resp = self
            .bridge
            .send_raw(&req)
            .await
            .map_err(|e| anyhow::anyhow!("ipfs-provider bridge error: {}", e))?;
        self.extract_cid(&resp)
    }

    pub async fn add_path(&self, path: &std::path::Path) -> anyhow::Result<String> {
        // The caller may name a link of its own; its target is handed over.
        let path = path.canonicalize()?;
        let (Some(folder), Some(name)) = (path.parent(), path.file_name()) else {
            anyhow::bail!("{} is not a file", path.display());
        };
        let name = name.to_string_lossy().into_owned();
        let files = [name.clone()];
        let handed = crate::ipfs_exchange::hand_over(&self.home, folder, &files)?;
        let req = serde_json::json!({
            "op": "add_path",
            "path": handed.path.join(name).to_string_lossy(),
            "pin": true,
        });
        let resp = self
            .bridge
            .send_raw(&req)
            .await
            .map_err(|e| anyhow::anyhow!("ipfs-provider bridge error: {}", e))?;
        self.extract_cid(&resp)
    }

    pub async fn add_directory_from_path(&self, dir: &std::path::Path) -> anyhow::Result<String> {
        let mut files = Vec::new();
        collect_files_for_ipfs(dir, dir, &mut files)?;

        if files.is_empty() {
            anyhow::bail!(say!("cli.no_files_found_in_dir"), dir = dir.display());
        }

        let mut file_entries = Vec::new();
        for rel_path in &files {
            let bytes = read_collected_file(dir, rel_path)?;
            let data_b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
            file_entries.push(serde_json::json!({
                "path": rel_path.to_string_lossy().replace('\\', "/"),
                "data": data_b64,
            }));
        }

        let req = serde_json::json!({
            "op": "add_directory",
            "files": file_entries,
            "pin": true,
        });
        let resp = self
            .bridge
            .send_raw(&req)
            .await
            .map_err(|e| anyhow::anyhow!("ipfs-provider bridge error: {}", e))?;
        self.extract_cid(&resp)
    }

    pub async fn unpin(&self, cid: &str) -> anyhow::Result<()> {
        let req = serde_json::json!({
            "op": "unpin",
            "cid": cid,
        });
        let resp = self
            .bridge
            .send_raw(&req)
            .await
            .map_err(|e| anyhow::anyhow!("ipfs-provider bridge error: {}", e))?;
        self.ensure_success(&resp, "ipfs unpin")
    }

    // ── Read ops ────────────────────────────────────────────────

    pub async fn cat(&self, cid: &str) -> anyhow::Result<Vec<u8>> {
        let req = serde_json::json!({
            "op": "cat",
            "cid": cid,
        });
        let resp = self
            .bridge
            .send_raw(&req)
            .await
            .map_err(|e| anyhow::anyhow!("ipfs-provider bridge error: {}", e))?;
        self.extract_bytes(&resp)
    }

    pub async fn cat_with_path(&self, cid: &str, path: &str) -> anyhow::Result<Vec<u8>> {
        let req = serde_json::json!({
            "op": "cat",
            "cid": cid,
            "path": path,
        });
        let resp = self
            .bridge
            .send_raw(&req)
            .await
            .map_err(|e| anyhow::anyhow!("ipfs-provider bridge error: {}", e))?;
        self.extract_bytes(&resp)
    }

    /// Stream CID content directly to a file path (avoids buffering in memory).
    /// Use this for large files like MicroVM rootfs images.
    pub async fn cat_to_path(&self, cid: &str, dest: &std::path::Path) -> anyhow::Result<()> {
        let out = crate::ipfs_exchange::collect(&self.home)?;
        let req = serde_json::json!({
            "op": "cat_to_path",
            "cid": cid,
            "dest": out.path.join("content").to_string_lossy(),
        });
        let resp = self
            .bridge
            .send_raw(&req)
            .await
            .map_err(|e| anyhow::anyhow!("ipfs-provider bridge error: {}", e))?;

        if let Some(status) = resp.get("status").and_then(|s| s.as_str()) {
            if status == "error" {
                let msg = resp
                    .get("message")
                    .and_then(|m| m.as_str())
                    .unwrap_or("unknown error");
                anyhow::bail!("ipfs cat_to_path failed: {}", msg);
            }
        }
        out.take_file("content", cid, dest)
    }

    pub async fn download_directory(
        &self,
        cid: &str,
        dest: &std::path::Path,
    ) -> anyhow::Result<Vec<String>> {
        let out = crate::ipfs_exchange::collect(&self.home)?;
        let req = serde_json::json!({
            "op": "download_directory",
            "cid": cid,
            "dest": out.path.to_string_lossy(),
        });
        let resp = self
            .bridge
            .send_raw(&req)
            .await
            .map_err(|e| anyhow::anyhow!("ipfs-provider bridge error: {}", e))?;

        if let Some(status) = resp.get("status").and_then(|s| s.as_str()) {
            if status == "error" {
                let msg = resp
                    .get("message")
                    .and_then(|m| m.as_str())
                    .unwrap_or("unknown error");
                anyhow::bail!("ipfs download_directory failed: {}", msg);
            }
        }

        let data = resp.get("data").cloned().unwrap_or(serde_json::Value::Null);
        let files: Vec<String> = data
            .get("files")
            .and_then(|f| f.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default();
        out.take_folder(&files, cid, dest)?;

        Ok(files)
    }

    // ── Lifecycle ───────────────────────────────────────────────

    pub async fn health(&self) -> anyhow::Result<bool> {
        let req = serde_json::json!({"op": "health"});
        let resp = self
            .bridge
            .send_raw(&req)
            .await
            .map_err(|e| anyhow::anyhow!("ipfs-provider bridge error: {}", e))?;
        let data = resp.get("data").cloned().unwrap_or(serde_json::Value::Null);
        Ok(data
            .get("healthy")
            .and_then(|h| h.as_bool())
            .unwrap_or(false))
    }

    pub async fn status(&self) -> anyhow::Result<IpfsStatus> {
        let req = serde_json::json!({"op": "status"});
        let resp = self
            .bridge
            .send_raw(&req)
            .await
            .map_err(|e| anyhow::anyhow!("ipfs-provider bridge error: {}", e))?;
        if let Some(status) = resp.get("status").and_then(|s| s.as_str()) {
            if status == "error" {
                let msg = resp
                    .get("message")
                    .and_then(|m| m.as_str())
                    .unwrap_or("unknown error");
                anyhow::bail!("ipfs-provider error: {}", msg);
            }
        }
        let data = resp.get("data").cloned().unwrap_or(serde_json::Value::Null);
        serde_json::from_value(data).map_err(|e| {
            anyhow::anyhow!(
                say!("cli.invalid_ipfs_provider_status_response_value"),
                value = e
            )
        })
    }

    // ── Response helpers ────────────────────────────────────────

    fn extract_cid(&self, resp: &serde_json::Value) -> anyhow::Result<String> {
        if let Some(status) = resp.get("status").and_then(|s| s.as_str()) {
            if status == "error" {
                let msg = resp
                    .get("message")
                    .and_then(|m| m.as_str())
                    .unwrap_or("unknown error");
                anyhow::bail!("ipfs-provider error: {}", msg);
            }
        }
        resp.get("data")
            .and_then(|d| d.get("cid"))
            .and_then(|c| c.as_str())
            .map(String::from)
            .ok_or_else(|| anyhow::anyhow!(say!("cli.no_cid_in_ipfs_provider_response")))
    }

    fn extract_bytes(&self, resp: &serde_json::Value) -> anyhow::Result<Vec<u8>> {
        if let Some(status) = resp.get("status").and_then(|s| s.as_str()) {
            if status == "error" {
                let msg = resp
                    .get("message")
                    .and_then(|m| m.as_str())
                    .unwrap_or("unknown error");
                anyhow::bail!("ipfs-provider error: {}", msg);
            }
        }
        let data_b64 = resp
            .get("data")
            .and_then(|d| d.get("data"))
            .and_then(|d| d.as_str())
            .ok_or_else(|| anyhow::anyhow!(say!("cli.no_data_in_ipfs_provider_response")))?;
        base64::engine::general_purpose::STANDARD
            .decode(data_b64)
            .map_err(|e| {
                anyhow::anyhow!(
                    say!("cli.invalid_base64_from_ipfs_provider_value"),
                    value = e
                )
            })
    }

    fn ensure_success(&self, resp: &serde_json::Value, operation: &str) -> anyhow::Result<()> {
        if let Some(status) = resp.get("status").and_then(|s| s.as_str()) {
            if status == "error" {
                let msg = resp
                    .get("message")
                    .and_then(|m| m.as_str())
                    .unwrap_or("unknown error");
                anyhow::bail!("{} failed: {}", operation, msg);
            }
        }
        Ok(())
    }
}

// ── Capsule IPFS operations ──────────────────────────────────────────

/// Prepare a capsule directory from a CID for serving.
///
/// Downloads the manifest and prepares the capsule directory.
/// For MicroVM capsules, this also handles rootfs caching.
pub async fn prepare_capsule_from_cid(
    ipfs: &IpfsBridge,
    cid: &str,
) -> anyhow::Result<std::path::PathBuf> {
    // Fetch manifest via ipfs-provider bridge
    let manifest_bytes = ipfs.cat_with_path(cid, "capsule.json").await?;
    let manifest_data = String::from_utf8(manifest_bytes).map_err(|e| {
        anyhow::anyhow!(
            say!("cli.manifest_is_not_valid_utf_8_for_cid_cid_value"),
            cid = cid,
            value = e
        )
    })?;
    let manifest: elastos_common::CapsuleManifest = serde_json::from_str(&manifest_data)?;
    manifest.validate().map_err(|e| {
        anyhow::anyhow!(
            say!("cli.invalid_manifest_from_cid_cid_value"),
            cid = cid,
            value = e
        )
    })?;

    tracing::info!(
        "Loading capsule '{}' ({:?}) from CID",
        manifest.name,
        manifest.capsule_type
    );

    // Create temp directory
    let temp_dir = tempfile::Builder::new()
        .prefix("elastos-capsule-")
        .tempdir()?;

    #[allow(deprecated)]
    let capsule_dir = temp_dir.into_path();

    // Write manifest
    tokio::fs::write(capsule_dir.join("capsule.json"), &manifest_data).await?;

    // Handle MicroVM capsules specially
    if manifest.capsule_type == elastos_common::CapsuleType::MicroVM {
        let microvm = manifest.microvm.as_ref().ok_or_else(|| {
            anyhow::anyhow!(say!("cli.microvm_capsule_missing_microvm_configuration"))
        })?;

        let rootfs_cid = microvm.rootfs_cid.as_ref().ok_or_else(|| {
            anyhow::anyhow!(say!("cli.microvm_capsule_loaded_from_cid_must_specify"))
        })?;

        // Get or create large file cache
        let cache = elastos_storage::LargeFileCache::with_defaults()
            .await
            .map_err(|e| anyhow::anyhow!(say!("cli.failed_to_create_cache_value"), value = e))?;

        // Check cache for rootfs
        let rootfs_path = if let Some(cached) = cache.get(rootfs_cid).await {
            tell!("cli.using_cached_rootfs_cached", cached = cached.display());
            cached
        } else {
            tell!("cli.downloading_rootfs_from_ipfs");
            tell!("cli.cid_rootfs_cid", rootfs_cid = rootfs_cid);
            if let Some(size) = microvm.rootfs_size {
                tell!("cli.size_size_mb", size = size / (1024 * 1024));
            }
            tell!("cli.this_may_take_a_while_for_large_files");

            let temp_path = cache.temp_path(rootfs_cid);
            ipfs.cat_to_path(rootfs_cid, &temp_path)
                .await
                .map_err(|e| {
                    anyhow::anyhow!(say!("cli.failed_to_download_rootfs_value"), value = e)
                })?;

            let metadata = tokio::fs::metadata(&temp_path).await?;
            cache
                .register(rootfs_cid, metadata.len())
                .await
                .map_err(|e| anyhow::anyhow!(say!("cli.failed_to_cache_rootfs_value"), value = e))?
        };

        // Create symlink to cached rootfs
        let rootfs_link = capsule_dir.join(&manifest.entrypoint);
        #[cfg(unix)]
        tokio::fs::symlink(&rootfs_path, &rootfs_link).await?;
        #[cfg(not(unix))]
        {
            tell!("cli.copying_rootfs_symlinks_not_supported_on_this");
            tokio::fs::copy(&rootfs_path, &rootfs_link).await?;
        }

        // Handle kernel if specified
        if let (Some(ref kernel_cid), Some(ref kernel_name)) =
            (&microvm.kernel_cid, &microvm.kernel)
        {
            let kernel_path = if let Some(cached) = cache.get(kernel_cid).await {
                cached
            } else {
                tell!("cli.downloading_kernel");
                let temp_path = cache.temp_path(kernel_cid);
                ipfs.cat_to_path(kernel_cid, &temp_path)
                    .await
                    .map_err(|e| {
                        anyhow::anyhow!(say!("cli.failed_to_download_kernel_value"), value = e)
                    })?;

                let metadata = tokio::fs::metadata(&temp_path).await?;
                cache
                    .register(kernel_cid, metadata.len())
                    .await
                    .map_err(|e| {
                        anyhow::anyhow!(say!("cli.failed_to_cache_kernel_value"), value = e)
                    })?
            };

            let kernel_link = capsule_dir.join(kernel_name);
            if let Some(parent) = kernel_link.parent() {
                tokio::fs::create_dir_all(parent).await?;
            }

            #[cfg(unix)]
            tokio::fs::symlink(&kernel_path, &kernel_link).await?;
            #[cfg(not(unix))]
            tokio::fs::copy(&kernel_path, &kernel_link).await?;
        }

        tell!(
            "cli.microvm_capsule_prepared_at_capsule_dir",
            capsule_dir = capsule_dir.display()
        );
    } else if manifest.capsule_type == elastos_common::CapsuleType::Data {
        // Data capsules are multi-file bundles — download all files from the IPFS directory
        ipfs.download_directory(cid, &capsule_dir).await?;
        let entrypoint_path = capsule_dir.join(&manifest.entrypoint);
        if !entrypoint_path.is_file() {
            anyhow::bail!(
                say!("cli.data_capsule_entrypoint_entrypoint_missing"),
                entrypoint = manifest.entrypoint,
                cid = cid
            );
        }
    } else {
        // For WASM capsules, download just the entrypoint
        let entrypoint_bytes = ipfs.cat_with_path(cid, &manifest.entrypoint).await?;
        tokio::fs::write(capsule_dir.join(&manifest.entrypoint), &entrypoint_bytes).await?;
    }

    Ok(capsule_dir)
}

/// The size of the capsule's root image, when the folder follows the rule of
/// every published folder. The two files are also opened by name, because the
/// walk passes over hidden and build folders.
fn check_microvm_files(
    path: &std::path::Path,
    manifest: &elastos_common::CapsuleManifest,
) -> anyhow::Result<u64> {
    collect_files_for_ipfs(path, path, &mut Vec::new())?;
    let microvm = manifest.microvm.as_ref();
    if let Some(kernel) = microvm.and_then(|microvm| microvm.kernel.as_ref()) {
        if path.join(kernel).exists() {
            open_collected_file(path, std::path::Path::new(kernel))?;
        }
    }
    let rootfs = open_collected_file(path, std::path::Path::new(&manifest.entrypoint))?;
    Ok(rootfs.metadata()?.len())
}

/// Publish a MicroVM capsule to IPFS.
///
/// MicroVM capsules require special handling because their rootfs files are
/// typically 2GB+ and need to be uploaded via streaming. The manifest is
/// updated with CID references to the uploaded files.
pub async fn publish_microvm_capsule(
    path: &std::path::Path,
    manifest: &mut elastos_common::CapsuleManifest,
    ipfs: &IpfsBridge,
) -> anyhow::Result<()> {
    tell!(
        "cli.publishing_microvm_capsule_name_to_ipfs",
        name = manifest.name
    );
    tell!("cli.this_requires_ipfs_provider_for_upload_of");
    let rootfs_size = check_microvm_files(path, manifest)?;

    // Check IPFS availability
    if !ipfs.health().await.unwrap_or(false) {
        anyhow::bail!(say!("cli.ipfs_provider_not_healthy_publishing_microvm"));
    }

    // Upload rootfs
    let rootfs_path = path.join(&manifest.entrypoint);

    tell!(
        "cli.uploading_rootfs_rootfs_size_mb",
        rootfs_size = rootfs_size / (1024 * 1024)
    );

    let rootfs_cid = ipfs
        .add_path(&rootfs_path)
        .await
        .map_err(|e| anyhow::anyhow!(say!("cli.failed_to_upload_rootfs_value"), value = e))?;

    tell!("cli.rootfs_uploaded_rootfs_cid", rootfs_cid = rootfs_cid);

    // Upload kernel if specified
    let kernel_cid = {
        let microvm = manifest.microvm.get_or_insert_with(Default::default);
        if let Some(ref kernel_name) = microvm.kernel {
            let kernel_path = path.join(kernel_name);
            if kernel_path.exists() {
                tell!("cli.uploading_kernel");

                let cid = ipfs.add_path(&kernel_path).await.map_err(|e| {
                    anyhow::anyhow!(say!("cli.failed_to_upload_kernel_value"), value = e)
                })?;

                tell!("cli.kernel_uploaded_cid", cid = cid);
                Some(cid)
            } else {
                None
            }
        } else {
            None
        }
    };

    // Update manifest with CID references
    {
        let microvm = manifest.microvm.get_or_insert_with(Default::default);
        microvm.rootfs_cid = Some(rootfs_cid.clone());
        microvm.rootfs_size = Some(rootfs_size);
        if let Some(ref cid) = kernel_cid {
            microvm.kernel_cid = Some(cid.clone());
        }
    }

    // Create updated manifest JSON and upload as wrapped directory via bridge.
    // Must use add_directory (not add_bytes) so the CID has directory semantics —
    // prepare_capsule_from_cid fetches cid/capsule.json, which requires a directory CID.
    let updated_manifest = serde_json::to_string_pretty(manifest)?;

    tell!("cli.uploading_manifest");

    let tmp_dir = tempfile::Builder::new()
        .prefix("elastos-microvm-pub-")
        .tempdir()?;
    std::fs::write(tmp_dir.path().join("capsule.json"), &updated_manifest)?;
    let cid = ipfs.add_directory_from_path(tmp_dir.path()).await?;

    println!("\n========================================");
    tell!("cli.microvm_capsule_published_successfully");
    println!("========================================");
    println!();
    tell!("cli.capsule_cid_cid", cid = cid);
    tell!("cli.rootfs_cid_rootfs_cid", rootfs_cid = rootfs_cid);
    if let Some(ref k) = kernel_cid {
        tell!("cli.kernel_cid_value", value = k);
    }
    println!();
    tell!("cli.run_with_while_elastos_serve_is_running");
    tell!("cli.elastos_run_cid_cid", cid = cid);
    println!();
    tell!(
        "cli.note_first_run_will_download_the_rootfs",
        rootfs_size = rootfs_size / (1024 * 1024)
    );
    tell!("cli.subsequent_runs_will_use_the_cached_rootfs");

    Ok(())
}

/// Find a viewer capsule directory by name from the installed runtime only.
fn viewer_root_is_valid(dir: &std::path::Path) -> bool {
    dir.join("capsule.json").exists() || dir.join("index.html").exists()
}

pub fn find_viewer_dir(name: &str) -> anyhow::Result<std::path::PathBuf> {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(exe_dir) = exe.parent() {
            let from_share = exe_dir.join("../share/elastos/capsules").join(name);
            if viewer_root_is_valid(&from_share) {
                return Ok(from_share);
            }
        }
    }

    // Standard install location: $XDG_DATA_HOME/elastos/capsules/<name>
    let installed = crate::sources::default_data_dir()
        .join("capsules")
        .join(name);
    if viewer_root_is_valid(&installed) {
        return Ok(installed);
    }

    anyhow::bail!(
        say!("cli.viewer_name_not_installed_run_first_elastos"),
        name = name
    )
}

// ── File collection helpers ─────────────────────────────────────────

/// The refusal of a link in, or in place of, a folder that is published.
pub(crate) const LINKED_PUBLISH_ENTRY: &str = "published folders do not allow symlinks";

/// Recursively collect relative file paths under `base`, skipping hidden files
/// and common build artifacts. A link is refused, never followed.
pub fn collect_files_for_ipfs(
    base: &std::path::Path,
    dir: &std::path::Path,
    out: &mut Vec<std::path::PathBuf>,
) -> anyhow::Result<()> {
    let below = dir
        .strip_prefix(base)
        .map_err(|e| anyhow::anyhow!("path strip error: {}", e))?;
    let entries = hold_published(base, below)?
        .entries()
        .map_err(|error| published_error(error, dir))?;
    for entry in entries {
        let name_str = entry.name.to_string_lossy();

        if name_str.starts_with('.') || name_str == "target" || name_str == "node_modules" {
            continue;
        }

        let path = dir.join(&entry.name);
        match entry.kind {
            NameKind::Folder => collect_files_for_ipfs(base, &path, out)?,
            NameKind::File => out.push(below.join(&entry.name)),
            NameKind::Link => anyhow::bail!("{LINKED_PUBLISH_ENTRY}: {}", path.display()),
            NameKind::Other => return Err(not_a_file(&path)),
        }
    }
    Ok(())
}

fn not_a_file(path: &std::path::Path) -> anyhow::Error {
    anyhow::anyhow!("not a regular file or folder: {}", path.display())
}

/// Holds `rel` below the folder `base` without following a link, also when
/// `base` itself is one. The way to `base` is trusted as the person wrote it.
fn hold_published(base: &std::path::Path, rel: &std::path::Path) -> anyhow::Result<HeldName> {
    let rel = rel.strip_prefix(".").unwrap_or(rel);
    match (base.parent(), base.file_name()) {
        (Some(parent), Some(name)) => {
            let here = parent.as_os_str().is_empty();
            let parent = if here {
                std::path::Path::new(".")
            } else {
                parent
            };
            HeldName::hold(parent, &std::path::Path::new(name).join(rel))
        }
        _ => HeldName::hold(base, rel),
    }
    .map_err(|error| published_error(error, &base.join(rel)))
}

/// `held_path` itself refuses a link; what the system refuses has a number.
fn published_error(error: std::io::Error, shown: &std::path::Path) -> anyhow::Error {
    if error.kind() == std::io::ErrorKind::PermissionDenied && error.raw_os_error().is_none() {
        anyhow::anyhow!("{LINKED_PUBLISH_ENTRY}: {}", shown.display())
    } else {
        anyhow::Error::new(error).context(format!("cannot read {}", shown.display()))
    }
}

/// Opens one file that `collect_files_for_ipfs` listed as `rel` below `base`.
/// A link on the way is refused, also one that came after the listing.
pub fn open_collected_file(
    base: &std::path::Path,
    rel: &std::path::Path,
) -> anyhow::Result<std::fs::File> {
    let shown = base.join(rel);
    let file = hold_published(base, rel)?
        .open()
        .map_err(|error| published_error(error, &shown))?;
    if !file.metadata()?.is_file() {
        return Err(not_a_file(&shown));
    }
    Ok(file)
}

pub fn read_collected_file(
    base: &std::path::Path,
    rel: &std::path::Path,
) -> anyhow::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    std::io::Read::read_to_end(&mut open_collected_file(base, rel)?, &mut bytes)?;
    Ok(bytes)
}

/// Reads one file that a person named. The way to it may go through links; the
/// file itself may not be one.
pub fn read_named_file(path: &std::path::Path) -> anyhow::Result<Vec<u8>> {
    let name = path
        .file_name()
        .ok_or_else(|| anyhow::anyhow!("no file name: {}", path.display()))?;
    let folder = path
        .parent()
        .filter(|folder| !folder.as_os_str().is_empty())
        .unwrap_or_else(|| std::path::Path::new("."))
        .canonicalize()?;
    read_collected_file(&folder, std::path::Path::new(name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runtime_host_role_init_is_explicit_and_user_is_default() {
        assert_eq!(IpfsHostRole::default(), IpfsHostRole::User);
        for (role, value) in [
            (IpfsHostRole::User, "user"),
            (IpfsHostRole::Gateway, "gateway"),
        ] {
            let config = ipfs_provider_config(role);
            let wire =
                serde_json::to_value(provider::bridge::ProviderRequest::Init { config }).unwrap();
            assert_eq!(
                wire["config"]["extra"],
                serde_json::json!({"runtime_host_role":value})
            );
            let mut expected =
                serde_json::to_value(provider::BridgeProviderConfig::default()).unwrap();
            expected["extra"] = serde_json::json!({"runtime_host_role":value});
            assert_eq!(wire["config"], expected);
            assert_eq!(wire["config"]["base_path"], "");
            assert!(wire["config"]["extra"].get("data_dir").is_none());
            assert!(wire["config"].get("runtime_host_role").is_none());
        }
    }

    #[test]
    fn viewer_root_accepts_index_html_only_layout() {
        let tmp = tempfile::tempdir().unwrap();
        let viewer = tmp.path().join("capsules/documents");
        std::fs::create_dir_all(&viewer).unwrap();
        std::fs::write(viewer.join("index.html"), "<html></html>").unwrap();

        assert!(viewer_root_is_valid(&viewer));
        assert!(!viewer_root_is_valid(&tmp.path().join("capsules/missing")));
    }

    #[cfg(unix)]
    #[test]
    fn collect_files_refuses_links_to_outside_files_and_folders() {
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("other.txt"), b"outside").unwrap();
        std::fs::create_dir(outside.path().join("dir")).unwrap();
        std::fs::write(outside.path().join("dir/inner.txt"), b"outside").unwrap();

        for (target, link) in [("other.txt", "linked.txt"), ("dir", "sub/linked")] {
            let folder = tempfile::tempdir().unwrap();
            std::fs::create_dir(folder.path().join("sub")).unwrap();
            std::fs::write(folder.path().join("ok.txt"), b"ok").unwrap();
            std::os::unix::fs::symlink(outside.path().join(target), folder.path().join(link))
                .unwrap();
            let mut files = Vec::new();
            let err = collect_files_for_ipfs(folder.path(), folder.path(), &mut files).unwrap_err();
            assert!(err.to_string().contains(LINKED_PUBLISH_ENTRY), "{err}");
            assert!(
                files
                    .iter()
                    .all(|file| !file.ends_with("linked.txt") && !file.ends_with("inner.txt")),
                "{files:?}"
            );

            // No link: the same folder lists its own file.
            std::fs::remove_file(folder.path().join(link)).unwrap();
            let mut files = Vec::new();
            collect_files_for_ipfs(folder.path(), folder.path(), &mut files).unwrap();
            assert_eq!(files, vec![std::path::PathBuf::from("ok.txt")]);
        }
    }

    #[cfg(unix)]
    #[test]
    fn read_collected_file_refuses_a_link_put_in_place_after_listing() {
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("other.txt"), b"outside").unwrap();
        std::fs::write(outside.path().join("a.txt"), b"outside").unwrap();
        let folder = tempfile::tempdir().unwrap();
        let rel = std::path::Path::new("a.txt");
        let file = folder.path().join(rel);
        std::fs::write(&file, b"own").unwrap();
        assert_eq!(read_collected_file(folder.path(), rel).unwrap(), b"own");
        std::fs::remove_file(&file).unwrap();
        std::os::unix::fs::symlink(outside.path().join("other.txt"), &file).unwrap();
        let err = read_collected_file(folder.path(), rel).unwrap_err();
        assert!(err.to_string().contains(LINKED_PUBLISH_ENTRY), "{err}");

        // A folder on the way became a link after the listing.
        let rel = std::path::Path::new("sub/a.txt");
        std::fs::create_dir(folder.path().join("sub")).unwrap();
        std::fs::write(folder.path().join(rel), b"own").unwrap();
        assert_eq!(read_collected_file(folder.path(), rel).unwrap(), b"own");
        std::fs::remove_dir_all(folder.path().join("sub")).unwrap();
        std::os::unix::fs::symlink(outside.path(), folder.path().join("sub")).unwrap();
        let err = read_collected_file(folder.path(), rel).unwrap_err();
        assert!(err.to_string().contains(LINKED_PUBLISH_ENTRY), "{err}");
    }

    /// A published root folder that is itself a link is refused, by the walk
    /// and by the read.
    #[cfg(unix)]
    #[test]
    fn a_linked_root_folder_is_refused() {
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("other.txt"), b"outside").unwrap();
        let holder = tempfile::tempdir().unwrap();
        let root = holder.path().join("root");
        std::os::unix::fs::symlink(outside.path(), &root).unwrap();
        let mut files = Vec::new();
        let err = collect_files_for_ipfs(&root, &root, &mut files).unwrap_err();
        assert!(err.to_string().contains(LINKED_PUBLISH_ENTRY), "{err}");
        assert!(files.is_empty());
        let err = read_collected_file(&root, std::path::Path::new("other.txt")).unwrap_err();
        assert!(err.to_string().contains(LINKED_PUBLISH_ENTRY), "{err}");

        // The same link spelled with a separator after its name.
        let slashed = std::path::PathBuf::from(format!("{}/", root.display()));
        assert!(slashed.to_string_lossy().ends_with('/'));
        let err = collect_files_for_ipfs(&slashed, &slashed, &mut files).unwrap_err();
        assert!(err.to_string().contains(LINKED_PUBLISH_ENTRY), "{err}");
        assert!(files.is_empty());
        let err = read_collected_file(&slashed, std::path::Path::new("other.txt")).unwrap_err();
        assert!(err.to_string().contains(LINKED_PUBLISH_ENTRY), "{err}");

        // No link: the same folder, named directly, lists and reads, also
        // when spelled with a separator after its name.
        let real_slashed = std::path::PathBuf::from(format!("{}/", outside.path().display()));
        collect_files_for_ipfs(&real_slashed, &real_slashed, &mut files).unwrap();
        assert_eq!(files, vec![std::path::PathBuf::from("other.txt")]);
        assert_eq!(
            read_collected_file(&real_slashed, &files[0]).unwrap(),
            b"outside"
        );
        files.clear();
        collect_files_for_ipfs(outside.path(), outside.path(), &mut files).unwrap();
        assert_eq!(files, vec![std::path::PathBuf::from("other.txt")]);
        assert_eq!(
            read_collected_file(outside.path(), &files[0]).unwrap(),
            b"outside"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_named_file_is_read_through_a_linked_folder_and_not_through_a_link_of_its_own() {
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("own.txt"), b"own").unwrap();
        let holder = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(outside.path(), holder.path().join("way")).unwrap();
        let through = holder.path().join("way/own.txt");
        assert_eq!(read_named_file(&through).unwrap(), b"own");
        let link = holder.path().join("own.txt");
        std::os::unix::fs::symlink(outside.path().join("own.txt"), &link).unwrap();
        let err = read_named_file(&link).unwrap_err();
        assert!(err.to_string().contains(LINKED_PUBLISH_ENTRY), "{err}");
    }

    #[cfg(unix)]
    #[test]
    fn a_microvm_capsule_is_published_from_its_own_files_only() {
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("other"), b"outside").unwrap();
        let folder = tempfile::tempdir().unwrap();
        let manifest: elastos_common::CapsuleManifest = serde_json::from_value(serde_json::json!({
            "schema": elastos_common::SCHEMA_V1, "version": "0.1.0", "name": "box",
            "role": "app", "type": "microvm", "entrypoint": "./rootfs.ext4",
            "microvm": {"kernel": "kernel/vmlinux"},
        }))
        .unwrap();
        std::fs::create_dir(folder.path().join("kernel")).unwrap();
        for own in ["rootfs.ext4", "kernel/vmlinux"] {
            std::fs::write(folder.path().join(own), b"own").unwrap();
        }
        assert_eq!(check_microvm_files(folder.path(), &manifest).unwrap(), 3);
        for name in ["rootfs.ext4", "kernel/vmlinux"] {
            let file = folder.path().join(name);
            std::fs::remove_file(&file).unwrap();
            std::os::unix::fs::symlink(outside.path().join("other"), &file).unwrap();
            let err = check_microvm_files(folder.path(), &manifest).unwrap_err();
            assert!(err.to_string().contains(LINKED_PUBLISH_ENTRY), "{err}");
            std::fs::remove_file(&file).unwrap();
            std::fs::write(&file, b"own").unwrap();
        }
    }

    /// Any link in the folder counts, also beside the two files that are sent.
    /// Those two count as well where the walk does not look.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_microvm_folder_with_a_link_is_refused_before_anything_is_sent() {
        use tokio::io::AsyncReadExt;
        let outside = tempfile::NamedTempFile::new().unwrap();
        let folder = tempfile::tempdir().unwrap();
        let (rootfs, kernel) = ("target/rootfs.ext4", ".boot/vmlinux");
        let manifest: elastos_common::CapsuleManifest = serde_json::from_value(serde_json::json!({
            "schema": elastos_common::SCHEMA_V1, "version": "0.1.0", "name": "box",
            "role": "app", "type": "microvm", "entrypoint": rootfs,
            "microvm": {"kernel": kernel},
        }))
        .unwrap();
        for own in ["target", ".boot", "docs"] {
            std::fs::create_dir(folder.path().join(own)).unwrap();
        }
        for own in [rootfs, kernel] {
            std::fs::write(folder.path().join(own), b"own").unwrap();
        }
        // This provider takes every question and answers none.
        let publish = || async {
            let (writer, mut asked) = tokio::io::duplex(4096);
            let bridge = provider::ProviderBridge::from_io(tokio::io::empty(), writer);
            let ipfs = IpfsBridge::new(Arc::new(bridge), folder.path().to_path_buf());
            let mut manifest = manifest.clone();
            let refused = publish_microvm_capsule(folder.path(), &mut manifest, &ipfs).await;
            drop(ipfs);
            let mut sent = String::new();
            asked.read_to_string(&mut sent).await.unwrap();
            (refused.unwrap_err().to_string(), sent)
        };
        for name in ["notes", "docs/notes", rootfs, kernel] {
            let file = folder.path().join(name);
            let own = std::fs::read(&file).ok();
            if own.is_some() {
                std::fs::remove_file(&file).unwrap();
            }
            std::os::unix::fs::symlink(outside.path(), &file).unwrap();
            let (refused, sent) = publish().await;
            assert!(refused.contains(LINKED_PUBLISH_ENTRY), "{name}: {refused}");
            assert!(refused.contains(name), "{name}: {refused}");
            assert_eq!(sent, "", "{name}");
            std::fs::remove_file(&file).unwrap();
            if let Some(own) = own {
                std::fs::write(&file, own).unwrap();
            }
        }
        // No link: the same folder gets as far as the provider.
        let (refused, sent) = publish().await;
        assert!(refused.contains("not healthy"), "{refused}");
        assert!(sent.contains("health"), "{sent}");
    }
}
