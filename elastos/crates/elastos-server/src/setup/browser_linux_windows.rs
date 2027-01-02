//! Windows has no Linux KVM host setup. Refuse before touching host files.

use std::path::Path;

pub(crate) const SETUP_MESSAGE: &str = say!("cli.browser_linux_host_setup_is_unsupported_on");
pub(crate) const KVM_MESSAGE: &str = say!("cli.browser_kvm_host_setup_is_unsupported_on");

pub(super) async fn enable(_data: &Path, _platform: &str) -> anyhow::Result<()> {
    Err(super::windows_unsupported("Browser Linux host setup"))
}

pub(super) fn kvm_present(_path: &Path) -> bool {
    false
}
