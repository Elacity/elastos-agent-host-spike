//! Plain bridge policies. Each plan grants only the resources its role needs.

use crate::{check_test_confinement_available, CONFINEMENT_REFUSAL};
use std::{
    path::{Path, PathBuf},
    process::Command,
};

#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
mod linux;
#[cfg(target_os = "macos")]
mod macos;

#[derive(Debug)]
pub enum FencePlan {
    StdioOnly,
    WebSpace(PathBuf),
}

impl FencePlan {
    /// Build a fresh command around the checked executable. The caller adds
    /// only stdio and process-group ownership after this step.
    pub fn command(self, executable: &Path) -> Result<Command, &'static str> {
        check_test_confinement_available()?;
        if !executable.is_absolute() {
            return Err(CONFINEMENT_REFUSAL);
        }
        match self {
            Self::StdioOnly => build(executable, None),
            Self::WebSpace(home) => {
                let root = webspace_root(&home).map_err(|_| CONFINEMENT_REFUSAL)?;
                build(executable, Some(&root))
            }
        }
    }
}

#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
use linux::build;
#[cfg(target_os = "macos")]
use macos::build;
#[cfg(not(any(
    target_os = "macos",
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
)))]
fn build(_: &Path, _: Option<&Path>) -> Result<Command, &'static str> {
    Err(CONFINEMENT_REFUSAL)
}

/// Prepare the one private state directory before the child's fence is installed.
fn webspace_root(home: &Path) -> std::io::Result<PathBuf> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt};
    let mut root = home.canonicalize()?;
    for component in ["ElastOS", "SystemServices", "WebSpaces"] {
        root.push(component);
        match std::fs::DirBuilder::new().mode(0o700).create(&root) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
        let metadata = root.symlink_metadata()?;
        if !metadata.is_dir()
            || metadata.uid() != unsafe { libc::geteuid() }
            || metadata.mode() & 0o022 != 0
            || root.canonicalize()? != root
        {
            return Err(std::io::ErrorKind::PermissionDenied.into());
        }
    }
    Ok(root)
}
