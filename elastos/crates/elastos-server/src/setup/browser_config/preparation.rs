//! How Browser is prepared for a Home and how its host is retired.

use super::*;

/// Browser preparation can be repaired later without withholding the Home.
pub(in super::super) async fn prepare_home(
    data: &Path,
    manifest: &super::super::ComponentsManifest,
    platform: &str,
    browser_selected: bool,
) {
    let result: anyhow::Result<()> = async {
        if !browser_available(platform) {
            return retire_host(data, manifest);
        }
        if platform.starts_with("linux-") && !local_vm_configured(data, platform)? {
            return Ok(()); // The owner enables Browser with `elastos setup --browser`.
        }
        if browser_selected && manifest.profiles.contains_key("browser-host") {
            tell!("cli.preparing_browser_engine_helpers");
            ensure_host_components(
                data,
                manifest,
                platform,
                super::super::FirstPartyCarrierContext::Setup,
                &ToolsRead::default(),
            )
            .await?;
            if local_vm_selected(data, platform)?
                && manifest
                    .external
                    .contains_key(super::super::browser_vm_image::NAME)
            {
                #[cfg(target_os = "linux")]
                if platform == "linux-arm64" {
                    require_kvm(Path::new("/dev/kvm"))?;
                    native_host_available(data, false)?;
                }
                tell!("cli.preparing_browser_engine_image");
                super::super::ensure_browser_vm_image_in_context(
                    data,
                    super::super::FirstPartyCarrierContext::Setup,
                )
                .await?;
            }
        }
        configure(
            data,
            platform,
            manifest
                .external
                .contains_key(super::super::browser_vm_image::NAME),
        )
    }
    .await;
    if let Err(error) = result {
        tell!(
            "cli.browser_preparation_is_incomplete_error_home",
            error = format_args!("{error:#}")
        );
    }
}

/// Signed bytes [`prepare_home`] downloads for Browser in this state: missing
/// host helpers and the Engine image. Keep in step with `prepare_home`. This
/// is for the setup summary only; a selection or row it cannot read counts as
/// nothing, and `prepare_home` reports that problem itself.
pub(in super::super) fn pending_download_bytes(
    data: &Path,
    manifest: &super::super::ComponentsManifest,
    platform: &str,
    browser_selected: bool,
) -> u64 {
    if !browser_available(platform)
        || !browser_selected
        || (platform.starts_with("linux-") && !local_vm_configured(data, platform).unwrap_or(false))
    {
        return 0;
    }
    let Ok(Some(rows)) = host_rows(manifest, platform) else {
        return 0;
    };
    if !local_vm_selected(data, platform).unwrap_or(false) {
        return 0;
    }
    let helpers = rows
        .iter()
        .filter(|row| row.missing(data))
        .map(|row| row.info.size.unwrap_or_default())
        .fold(0u64, u64::saturating_add);
    let image = manifest
        .external
        .contains_key(super::super::browser_vm_image::NAME)
        .then(|| super::super::browser_vm_image::component_info(manifest, platform).ok())
        .flatten()
        .filter(|info| !super::super::browser_vm_image::receipts_match(data, info))
        .and_then(|info| info.size)
        .unwrap_or_default();
    helpers.saturating_add(image)
}

/// A host without Browser keeps no Engine selection and none of the
/// release-owned Browser host files an earlier release installed, so neither
/// Runtime nor the installer's Linux host step acts on them. Browser profiles
/// under `Users/` belong to their owner and stay.
#[cfg(unix)]
pub(super) fn retire_host(
    data: &Path,
    manifest: &super::super::ComponentsManifest,
) -> anyhow::Result<()> {
    refuse_unsafe_host_paths(manifest)?;
    let browser_installed = data.join("capsules/browser").is_dir();
    let selection = data.join("config/browser-engine-adapter.json");
    if browser_installed || selection.symlink_metadata().is_ok() {
        fs::create_dir_all(data.join("config"))?;
        super::super::atomic_write_file(&selection, RETIRED_SELECTION)?;
    }
    // Exact release paths, relative to the data directory.
    let mut paths = vec![
        PathBuf::from(super::super::browser_vm_image::INSTALL_PATH),
        // Exact launcher and pool paths retained by older release manifests.
        PathBuf::from("bin/browser-vm-local-crosvm-launcher"),
        PathBuf::from("bin/browser-vm-local-crosvm-launcher.mjs"),
        PathBuf::from("bin/browser-vm-prepare-rootfs-pool"),
        PathBuf::from("scripts/browser-vm-prepare-rootfs-pool.mjs"),
    ];
    if let Some(profile) = manifest.profiles.get("browser-host") {
        for name in &profile.components {
            let shared = manifest
                .profiles
                .iter()
                .any(|(other, value)| other != "browser-host" && value.components.contains(name));
            let Some(component) = manifest.external.get(name).filter(|_| !shared) else {
                continue;
            };
            // Every platform's path: an earlier release may have used another.
            for info in component.platforms.values() {
                if let Some(relative) = super::super::resolve_install_path(component, Some(info)) {
                    paths.push(PathBuf::from(relative));
                }
                if info.binary_path.is_some() {
                    paths.push(Path::new("bin").join(name));
                }
            }
        }
    }
    let mut removed = false;
    for relative in paths {
        // Never through a linked folder; a link itself is removed, its target never followed.
        let expected = if matches!(
            relative.to_str(),
            Some(
                "bin/browser-vm-local-crosvm-launcher"
                    | "bin/browser-vm-local-crosvm-launcher.mjs"
                    | "bin/browser-vm-prepare-rootfs-pool"
                    | "scripts/browser-vm-prepare-rootfs-pool.mjs"
            )
        ) {
            match data.join(&relative).symlink_metadata() {
                Ok(info) => Some(elastos_common::owned_removal::FileIdentity::of(&info)),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error.into()),
            }
        } else {
            None
        };
        match elastos_common::owned_removal::remove_owned(data, &relative, expected) {
            Ok(found) => removed |= found,
            Err(elastos_common::owned_removal::RemovalError::LinkedParent(_)) => tell!(
                "cli.kept_relative_a_folder_on_its_path_is_a_link",
                relative = relative.display()
            ),
            Err(error) => return Err(error.into()),
        }
    }
    if removed {
        tell!("cli.removed_the_browser_host_files_an_earlier");
    }
    if browser_installed {
        tell!("cli.local_browser_engine_unavailable");
    }
    Ok(())
}

#[cfg(windows)]
pub(super) fn retire_host(
    _data: &Path,
    _manifest: &super::super::ComponentsManifest,
) -> anyhow::Result<()> {
    Err(super::super::windows_unsupported("Browser host retirement"))
}

// Keep this install-time list aligned with browser-source-home-config.mjs and docs/MAC.md.
pub(super) const DEBUGFS_OS_PATHS: &[&str] = &[
    "/opt/homebrew/opt/e2fsprogs/sbin/debugfs",
    "/usr/local/opt/e2fsprogs/sbin/debugfs",
    "/usr/sbin/debugfs",
    "/sbin/debugfs",
];

pub(super) fn resolve_debugfs(data: &Path, os_paths: &[&str]) -> anyhow::Result<PathBuf> {
    std::iter::once(data.join("bin/debugfs"))
        .chain(os_paths.iter().map(PathBuf::from))
        .find(|path| path.is_absolute() && executable(path))
        .ok_or_else(|| anyhow::anyhow!(say!("cli.browser_setup_needs_debugfs_install_e2fsprogs")))
}

pub(super) fn migrate_debugfs(
    data: &Path,
    existing: &mut serde_json::Value,
    os_paths: &[&str],
) -> anyhow::Result<()> {
    let mut changed = false;
    if let Some(adapters) = existing["adapters"].as_array_mut() {
        let mut resolved = None;
        for adapter in adapters {
            if adapter["kind"] != "chromium_microvm"
                || adapter["supervisor"]["program"].as_str()
                    != data.join("bin/browser-vm-engine-supervisor").to_str()
            {
                continue;
            }
            let supervisor = &mut adapter["supervisor"];
            let remote = supervisor["env"]["ELASTOS_BROWSER_VM_CONTROL_LAUNCHER"]
                .as_str()
                .and_then(|launcher| Path::new(launcher).file_name())
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("browser-vm-remote-vz-launcher"));
            if remote {
                continue;
            }
            // An earlier setup took the system's copy when it had no other.
            let superseded = executable(&data.join("bin/debugfs"))
                && supervisor["env"]["ELASTOS_DEBUGFS_BIN"]
                    .as_str()
                    .is_some_and(|path| os_paths.contains(&path));
            if superseded || supervisor["env"]["ELASTOS_DEBUGFS_BIN"].is_null() {
                if resolved.is_none() {
                    resolved = Some(resolve_debugfs(data, os_paths)?);
                }
                if supervisor["env"].is_null() {
                    supervisor["env"] = serde_json::json!({});
                }
                anyhow::ensure!(
                    supervisor["env"].is_object(),
                    say!("cli.browser_supervisor_env_must_be_an_object_in")
                );
                supervisor["env"]["ELASTOS_DEBUGFS_BIN"] = serde_json::json!(resolved);
                changed = true;
            }
        }
    }
    if changed {
        save_selection(data, existing)?;
    }
    Ok(())
}

/// Give a selection of the release's own Engine the names it lacks, so that an
/// older one goes on working in a signed Home. A name it has stays.
#[cfg(unix)]
pub(super) fn name_release_programs(
    data: &Path,
    platform: &str,
    existing: &mut serde_json::Value,
) -> anyhow::Result<()> {
    if super::super::installed_release_source(data)?.is_none() {
        return Ok(());
    }
    let own = data.join("bin/browser-vm-engine-supervisor");
    let mut changed = false;
    for adapter in existing["adapters"].as_array_mut().into_iter().flatten() {
        let supervisor = &mut adapter["supervisor"];
        let launcher = &supervisor["env"]["ELASTOS_BROWSER_VM_CONTROL_LAUNCHER"];
        let engine = data.join("bin/browser-vz-engine-supervisor");
        if supervisor["program"].as_str() != own.to_str()
            || !launcher.is_null() && launcher.as_str() != engine.to_str()
        {
            continue; // the owner's own Engine
        }
        for name in ENGINE_REQUIRED_SETTINGS {
            let program = ENGINE_PROGRAM_SETTINGS.iter().find(|row| row.0 == *name);
            let value = match (*name, program) {
                (_, Some((_, component))) => data.join("bin").join(component),
                ("ELASTOS_BROWSER_VM_PLATFORM", _) => PathBuf::from(platform),
                _ => data.to_path_buf(),
            };
            let settings = &mut supervisor["env"];
            if settings.is_null() {
                *settings = serde_json::json!({});
            }
            if settings.is_object()
                && settings[*name].is_null()
                && (program.is_none() || executable(&value))
            {
                settings[*name] = serde_json::json!(value);
                changed = true;
            }
        }
    }
    if changed {
        save_selection(data, existing)?;
    }
    Ok(())
}

#[cfg(windows)]
pub(super) fn name_release_programs(
    _data: &Path,
    _platform: &str,
    _existing: &mut serde_json::Value,
) -> anyhow::Result<()> {
    Ok(())
}

pub(super) fn save_selection(data: &Path, selection: &serde_json::Value) -> anyhow::Result<()> {
    let path = data.join("config/browser-engine-adapter.json");
    super::super::atomic_write_file(&path, &serde_json::to_vec_pretty(selection)?)?;
    #[cfg(unix)]
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    Ok(())
}
