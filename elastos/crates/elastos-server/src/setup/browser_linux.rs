//! The Linux owner explicitly grants Browser host access before image acquisition.
use std::io::{Read as _, Write as _};
use std::path::Path;
use std::process::{Command, Stdio};

pub(super) const ENABLE_COMMAND: &str = "elastos setup --browser";
pub(crate) const SETUP_MESSAGE: &str = say!("cli.browser_is_available_on_this_computer_to_turn");
pub(crate) const KVM_MESSAGE: &str = say!("cli.browser_needs_kvm_on_this_computer_after_kvm");
const ROOT_BOOTSTRAP: &str = include_str!("browser_linux_root.py");
const MAX_HELPER_BYTES: u64 = 1024 * 1024;
const ROOT_HELPER: &str = "/usr/local/lib/elastos/browser-vm-linux-network.py";

/// Keep ordinary Home setup and Browser open free of administrator operations.
pub(super) async fn enable(data: &Path, platform: &str) -> anyhow::Result<()> {
    validate_host(platform, kvm_present(Path::new("/dev/kvm")))?;
    let _writer = crate::install_transaction::acquire_installed_writer(data)?;
    let _fresh = if _writer.is_none() {
        Some(crate::install_transaction::InstallationGuard::acquire(
            &std::fs::canonicalize(data)?,
        )?)
    } else {
        None
    };
    let manifest = super::load_manifest_from_path(&data.join("components.json"))?;
    anyhow::ensure!(
        super::browser_config::local_vm_selected(data, platform)?,
        say!("cli.browser_uses_the_selected_remote_engine"),
        ENABLE_COMMAND = ENABLE_COMMAND
    );
    retire_rootfs_pool(data)?;
    tell!("cli.preparing_browser_engine_helpers");
    super::browser_config::ensure_host_components(
        data,
        &manifest,
        platform,
        super::FirstPartyCarrierContext::Setup,
        &Default::default(),
    )
    .await?;
    let (checksum, payload) = read_admitted_helper(data, platform)?;
    let user = Command::new("/usr/bin/id").arg("-un").output()?;
    anyhow::ensure!(
        user.status.success(),
        say!("cli.could_not_identify_the_home_user")
    );
    let user = String::from_utf8(user.stdout)?;
    enable_with(
        || setup_host_with(data, user.trim(), &checksum, &payload, run_host_command),
        || async {
            super::browser_config::require_linux_host(data)?;
            tell!("cli.preparing_browser_engine_image");
            super::ensure_browser_vm_image_in_context(data, super::FirstPartyCarrierContext::Setup)
                .await
        },
    )
    .await?;
    tell!("cli.to_remove_browser_host_access_after_closing");
    tell!(
        "cli.sudo_usr_bin_python3_i_root_helper_remove",
        ROOT_HELPER = ROOT_HELPER,
        user = user.trim()
    );
    tell!("cli.browser_is_ready_close_home_then_start_it");
    Ok(())
}

fn retire_rootfs_pool(data: &Path) -> anyhow::Result<()> {
    retire_rootfs_pool_for_owner(data, unsafe { libc::geteuid() })
}

fn retire_rootfs_pool_for_owner(data: &Path, owner: u32) -> anyhow::Result<()> {
    use std::os::unix::fs::MetadataExt;
    let relative = Path::new("browser-vm/rootfs-pool");
    let mut expected = None;
    for name in [Path::new(""), Path::new("browser-vm"), relative] {
        let path = data.join(name);
        let metadata = match path.symlink_metadata() {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error.into()),
        };
        anyhow::ensure!(
            metadata.uid() == owner,
            say!("cli.browser_pool_cleanup_requires_the_home_users")
        );
        if name != relative {
            anyhow::ensure!(
                metadata.is_dir() && !metadata.is_symlink(),
                say!("cli.browser_pool_cleanup_requires_plain_parent")
            );
        } else {
            if !metadata.is_dir() && !metadata.is_symlink() {
                return Ok(());
            }
            expected = Some(elastos_common::owned_removal::FileIdentity::of(&metadata));
        }
    }
    if elastos_common::owned_removal::remove_owned(data, relative, expected)? {
        tell!(
            "cli.removed_retired_browser_rootfs_pool_data",
            data = data.join("browser-vm/rootfs-pool").display()
        );
    }
    Ok(())
}

pub(super) fn kvm_present(path: &Path) -> bool {
    use std::os::unix::fs::FileTypeExt;
    std::fs::metadata(path).is_ok_and(|metadata| metadata.file_type().is_char_device())
}

fn validate_host(platform: &str, kvm_present: bool) -> anyhow::Result<()> {
    anyhow::ensure!(
        platform == "linux-arm64",
        "{ENABLE_COMMAND} requires a supported Linux ARM64 Browser host"
    );
    anyhow::ensure!(kvm_present, "{KVM_MESSAGE}");
    Ok(())
}

async fn enable_with<F, P, Fut>(setup_host: F, prepare_image: P) -> anyhow::Result<()>
where
    F: FnOnce() -> anyhow::Result<()>,
    P: FnOnce() -> Fut,
    Fut: std::future::Future<Output = anyhow::Result<()>>,
{
    setup_host()?;
    prepare_image().await
}

/// The expected digest belongs to the admitted release, independently of the
/// user-owned helper. Capture bounded bytes once, before sudo can prompt.
fn read_admitted_helper(data: &Path, platform: &str) -> anyhow::Result<(String, Vec<u8>)> {
    let admitted = super::admit_installed_components(data, super::FirstPartyCarrierContext::Setup)?
        .ok_or_else(|| anyhow::anyhow!(say!("cli.browser_administrator_setup_requires_an")))?;
    let name = "browser-vm-linux-network";
    let component = admitted.manifest.external.get(name).ok_or_else(|| {
        anyhow::anyhow!(say!("cli.signed_release_is_missing_the_browser_network"))
    })?;
    let info = super::resolve_platform_info(component, platform).ok_or_else(|| {
        anyhow::anyhow!(
            say!("cli.signed_release_has_no_browser_network_helper"),
            platform = platform
        )
    })?;
    anyhow::ensure!(
        info.extract_path.is_none(),
        say!("cli.browser_network_helper_requires_a_signed")
    );
    let row = admitted.admission.row(name, info)?;
    let checksum = row
        .info()
        .checksum
        .as_deref()
        .and_then(|checksum| checksum.strip_prefix("sha256:"))
        .ok_or_else(|| anyhow::anyhow!(say!("cli.browser_network_helper_requires_an_admitted")))?;
    let mut payload = Vec::new();
    std::fs::File::open(data.join("scripts/browser-vm-linux-network.py"))?
        .take(MAX_HELPER_BYTES + 1)
        .read_to_end(&mut payload)?;
    anyhow::ensure!(
        payload.len() as u64 <= MAX_HELPER_BYTES,
        say!("cli.browser_network_helper_exceeds_its_size_limit")
    );
    super::verify_checksum(name, &payload, row.info())?;
    Ok((checksum.to_owned(), payload))
}

fn run_host_command(
    program: &str,
    args: &[&std::ffi::OsStr],
    payload: Option<&[u8]>,
    quiet: bool,
) -> anyhow::Result<bool> {
    let mut command = Command::new(program);
    command.args(args);
    if quiet {
        command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
    }
    if let Some(payload) = payload {
        // sudo keeps its default controlling-tty password prompt. Its stdin
        // carries only the captured data to the fixed, embedded bootstrap.
        let mut child = command.stdin(Stdio::piped()).spawn()?;
        let written = child
            .stdin
            .take()
            .expect("piped helper input")
            .write_all(payload);
        let status = child.wait()?;
        written?;
        Ok(status.success())
    } else {
        Ok(command.status()?.success())
    }
}

fn setup_host_with(
    data: &Path,
    user: &str,
    checksum: &str,
    payload: &[u8],
    mut run: impl FnMut(&str, &[&std::ffi::OsStr], Option<&[u8]>, bool) -> anyhow::Result<bool>,
) -> anyhow::Result<()> {
    use std::ffi::OsStr;
    let helper = data.join("scripts/browser-vm-linux-network.py");
    let check = [
        OsStr::new("-I"),
        helper.as_os_str(),
        OsStr::new("check"),
        OsStr::new("--data-dir"),
        data.as_os_str(),
    ];
    let needs_setup = !run("/usr/bin/python3", &check, None, true)?;
    if needs_setup {
        tell!("cli.browser_needs_one_time_administrator_setup");
        tell!("cli.the_setup_shows_its_changes_and_asks_for");
    }
    // Always replace/verify the root copy, including an already prepared host:
    // the printed removal command and boot service use only this owned file.
    let install = [
        OsStr::new("/usr/bin/python3"),
        OsStr::new("-I"),
        OsStr::new("-c"),
        OsStr::new(ROOT_BOOTSTRAP),
        OsStr::new(checksum),
        OsStr::new(user),
        data.as_os_str(),
        OsStr::new(if needs_setup { "setup" } else { "install" }),
    ];
    anyhow::ensure!(
        run("/usr/bin/sudo", &install, Some(payload), false)?,
        say!("cli.browser_administrator_setup_stopped_retry"),
        ENABLE_COMMAND = ENABLE_COMMAND
    );
    // The helper returns success when confirmation is declined. Prove access
    // before downloading an image, including that declined case.
    anyhow::ensure!(
        run("/usr/bin/python3", &check, None, true)?,
        say!("cli.browser_host_access_still_needs_setup_run"),
        ENABLE_COMMAND = ENABLE_COMMAND
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    #[test]
    fn linux_browser_opt_in_retires_only_owned_pool_without_following_links() {
        use std::os::unix::fs::symlink;
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path().canonicalize().unwrap();
        let data = base.join("data");
        let outside = base.join("outside");
        let pool = data.join("browser-vm/rootfs-pool");
        std::fs::create_dir_all(&pool).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(pool.join("old.raw"), b"retired").unwrap();
        std::fs::write(data.join("browser-vm/rootfs.ext4"), b"image").unwrap();
        std::fs::write(outside.join("keep"), b"profile").unwrap();
        assert!(
            retire_rootfs_pool_for_owner(&data, unsafe { libc::geteuid() }.wrapping_add(1))
                .is_err()
        );
        assert!(pool.join("old.raw").is_file());
        retire_rootfs_pool(&data).unwrap();
        assert!(!pool.exists());
        assert_eq!(
            std::fs::read(data.join("browser-vm/rootfs.ext4")).unwrap(),
            b"image"
        );
        symlink(&outside, &pool).unwrap();
        retire_rootfs_pool(&data).unwrap();
        assert!(pool.symlink_metadata().is_err());
        // A linked parent is refused; its target and the owner's profile stay.
        let linked = base.join("linked");
        std::fs::create_dir(&linked).unwrap();
        symlink(&outside, linked.join("browser-vm")).unwrap();
        assert!(retire_rootfs_pool(&linked).is_err());
        assert_eq!(std::fs::read(outside.join("keep")).unwrap(), b"profile");
    }

    #[test]
    fn linux_browser_opt_in_requires_kvm_before_preparing_any_files() {
        assert!(validate_host("linux-arm64", true).is_ok());
        assert_eq!(
            validate_host("linux-arm64", false).unwrap_err().to_string(),
            KVM_MESSAGE
        );
        for platform in ["linux-amd64", "darwin-arm64", "darwin-amd64"] {
            assert!(validate_host(platform, true).is_err());
        }
        let temp = tempfile::NamedTempFile::new().unwrap();
        assert!(!kvm_present(temp.path()));
        assert!(kvm_present(Path::new("/dev/null")));
    }

    #[tokio::test]
    async fn linux_browser_opt_in_refuses_other_platforms_before_writing() {
        let temp = tempfile::tempdir().unwrap();
        let data = temp.path().join("unprepared");
        assert!(enable(&data, "darwin-arm64").await.is_err());
        assert!(!data.exists());
    }

    #[test]
    fn privileged_handoff_refuses_user_path_replacement() {
        use sha2::Digest as _;
        let temp = tempfile::tempdir().unwrap();
        let data = temp.path();
        let helper = data.join("scripts/browser-vm-linux-network.py");
        std::fs::create_dir_all(helper.parent().unwrap()).unwrap();
        std::fs::write(&helper, b"admitted").unwrap();
        let payload = std::fs::read(&helper).unwrap();
        let expected = format!("{:x}", sha2::Sha256::digest(&payload));
        let mut checks = 0;
        let mut privileged = Vec::new();
        setup_host_with(
            data,
            "home-user",
            &expected,
            &payload,
            |program, args, stdin, quiet| {
                if program != "/usr/bin/sudo" {
                    checks += 1;
                    assert!(stdin.is_none() && quiet);
                    if checks == 1 {
                        // Replace the user path after capture, before the root handoff.
                        std::fs::write(&helper, b"changed!").unwrap();
                    }
                    return Ok(checks > 1);
                }
                assert!(!quiet);
                assert_eq!(args[0], "/usr/bin/python3");
                assert_eq!(args[3], ROOT_BOOTSTRAP);
                assert!(!args.contains(&helper.as_os_str()));
                let received = stdin.unwrap();
                let digest = format!("{:x}", sha2::Sha256::digest(received));
                if Some(digest.as_str()) != args[4].to_str() {
                    return Ok(false);
                }
                privileged.extend_from_slice(received);
                Ok(true)
            },
        )
        .unwrap();
        assert_eq!(std::fs::read(helper).unwrap(), b"changed!");
        assert_eq!(privileged, b"admitted");
        assert_eq!(checks, 2);
    }

    #[test]
    fn privileged_handoff_requires_signed_release_instead_of_local_digest() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::write(temp.path().join("components.json"), b"{}").unwrap();
        assert!(read_admitted_helper(temp.path(), "linux-arm64")
            .unwrap_err()
            .to_string()
            .contains("requires an installed signed release"));
    }

    #[tokio::test]
    async fn explicit_browser_setup_runs_root_helper_before_image_and_checks_decline() {
        for (statuses, prepares) in [
            (vec![true, true, true], true),
            (vec![false, true, true], true),
            (vec![false, false], false),
            (vec![true, false], false),
            (vec![false, true, false], false),
        ] {
            let calls = RefCell::new(Vec::new());
            let mut results = statuses.into_iter();
            let result = enable_with(
                || {
                    setup_host_with(
                        Path::new("/fixture/home with spaces"),
                        "home-user",
                        &"a".repeat(64),
                        b"admitted",
                        |program, args, stdin, quiet| {
                            if program == "/usr/bin/sudo" {
                                assert_eq!(args[0], "/usr/bin/python3");
                                assert_eq!(args[1], "-I");
                                assert_eq!(args[2], "-c");
                                assert_eq!(args[3], ROOT_BOOTSTRAP);
                                assert!(ROOT_BOOTSTRAP.contains(ROOT_HELPER));
                                assert_eq!(args[4], "a".repeat(64).as_str());
                                assert_eq!(args[5], "home-user");
                                assert_eq!(args[6], "/fixture/home with spaces");
                                assert!(args[7] == "setup" || args[7] == "install");
                                assert_eq!(stdin, Some(b"admitted".as_slice()));
                                assert!(!quiet);
                            }
                            calls.borrow_mut().push(program.to_owned());
                            Ok(results.next().unwrap())
                        },
                    )
                },
                || async {
                    calls.borrow_mut().push("image".into());
                    Ok(())
                },
            )
            .await;
            assert_eq!(result.is_ok(), prepares);
            let calls = calls.into_inner();
            assert_eq!(calls.last().unwrap() == "image", prepares);
            assert_eq!(calls[0], "/usr/bin/python3");
            assert_eq!(calls[1], "/usr/bin/sudo");
        }
    }
}
