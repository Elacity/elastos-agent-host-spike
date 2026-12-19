//! Windows has no confined helper launcher. Every start refuses first.
use super::checked_executable::CheckedExecutable;
use std::path::{Path, PathBuf};

const WINDOWS_HELPER_REFUSAL: &str = "helper start refused: no confined helper launcher on Windows";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NetworkPolicy {
    None,
    LoopbackOnly,
    Outbound,
}

#[derive(Clone, Debug)]
pub struct HelperPlan {
    pub read_only: Vec<PathBuf>,
    pub read_write: Vec<PathBuf>,
    pub sockets: Vec<PathBuf>,
    pub network: NetworkPolicy,
    pub env: Vec<(String, String)>,
    pub tty: bool,
}

pub(super) struct AdmittedHelper;

impl HelperPlan {
    pub fn check(&self, data_dir: &Path) -> Result<(), String> {
        let _ = (self, data_dir);
        Err(WINDOWS_HELPER_REFUSAL.into())
    }
}

pub fn start(plan: &HelperPlan, executable: &CheckedExecutable) -> Result<(), String> {
    let _ = (plan, executable);
    Err(WINDOWS_HELPER_REFUSAL.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn helper_plan_windows_refuses_before_start() {
        let plan = HelperPlan {
            read_only: Vec::new(),
            read_write: Vec::new(),
            sockets: Vec::new(),
            network: NetworkPolicy::None,
            env: Vec::new(),
            tty: false,
        };
        let error = plan.check(Path::new("C:\\")).unwrap_err();
        assert_eq!(error, WINDOWS_HELPER_REFUSAL);
        let executable = CheckedExecutable::pinned(
            Path::new("C:\\helper.exe"),
            "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        )
        .unwrap();
        let error = start(&plan, &executable).unwrap_err();
        assert_eq!(error, WINDOWS_HELPER_REFUSAL);
    }
}
