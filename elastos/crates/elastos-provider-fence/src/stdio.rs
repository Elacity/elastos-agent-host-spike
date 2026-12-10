//! The stdio-only provider policy. Home data and host networking stay with Runtime.

use crate::{check_test_confinement_available, CONFINEMENT_REFUSAL};
use std::{path::Path, process::Command};

#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
mod linux;
#[cfg(target_os = "macos")]
mod macos;

#[derive(Clone, Copy, Debug)]
pub enum FencePlan {
    StdioOnly,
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
            Self::StdioOnly => build(executable),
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
fn build(_: &Path) -> Result<Command, &'static str> {
    Err(CONFINEMENT_REFUSAL)
}
