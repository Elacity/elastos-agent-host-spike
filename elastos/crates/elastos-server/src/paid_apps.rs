//! The owner's switch for paid apps, and the chain that this Home uses for them.

use crate::protected_content_config::ChainProviderConfigSpec;
#[cfg(any(target_os = "macos", target_os = "linux"))]
use crate::protected_content_runtime::{
    chain_plane_runtime_issuer, load_runtime_protected_content_chain_provider_config,
};
use crate::protected_content_runtime::{
    protected_content_enabled, runtime_chain_provider_config_path,
};
use std::path::Path;

/// `config.toml` key for apps that open for a pass. Marketplace writes it.
pub const PAID_APPS_CONFIG_KEY: &str = "paid_apps";

/// What the owner said about paid apps, if anything. Whatever is no plain yes
/// counts as no.
pub(crate) fn paid_apps_word(data_dir: &Path) -> anyhow::Result<Option<bool>> {
    let config = crate::config_file::read(data_dir)?;
    let word = config.get(PAID_APPS_CONFIG_KEY);
    Ok(word.map(|value| value.as_bool().unwrap_or(false)))
}

/// Whether this Home checks, buys and sells the passes of paid apps.
///
/// The owner's own word counts. Without one it is on where it has worked
/// without this key: protected content is on, or the owner gave this Home the
/// settings of a chain. A new Home has neither, so there it is off. A
/// `config.toml` that cannot be read turns nothing on.
pub fn paid_apps_enabled(data_dir: &Path) -> bool {
    match paid_apps_word(data_dir) {
        Ok(Some(word)) => word,
        Ok(None) => {
            protected_content_enabled(data_dir)
                || std::fs::symlink_metadata(runtime_chain_provider_config_path(data_dir)).is_ok()
        }
        Err(_) => false,
    }
}

/// Home's own request after the owner turned paid apps on: the helper takes the
/// chain that Home has saved, without a restart. It carries no settings, so
/// whoever sends it can bring none of their own.
pub(crate) const USE_SAVED_CHAIN_OP: &str = "use_saved_chain";

/// What the chain helper gets for the chain that this Home has saved: its
/// settings, and the record of the chain in them.
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(crate) fn saved_chain_helper_settings(
    data_dir: &Path,
) -> anyhow::Result<(serde_json::Value, serde_json::Value)> {
    let saved = load_runtime_protected_content_chain_provider_config(data_dir)?
        .ok_or_else(|| anyhow::anyhow!("this Home has no settings of a chain"))?;
    let network = saved.protected_content_network().clone();
    let issuer = chain_plane_runtime_issuer(data_dir)?;
    let settings = serde_json::json!({
        "protected_content_runtime_issuer": format!("0x{}", hex::encode(issuer.as_bytes())),
        "protected_content_network": network,
    });
    Ok((settings, network))
}

/// Whether a new Home gets the settings of the one chain that Home knows.
pub(crate) fn wants_default_chain(data_dir: &Path) -> bool {
    protected_content_enabled(data_dir) || paid_apps_enabled(data_dir)
}

/// Take back the settings that turning paid apps on has just installed.
/// Settings of anybody else stay.
pub(crate) fn remove_default_chain_provider_config(data_dir: &Path) -> anyhow::Result<()> {
    let path = runtime_chain_provider_config_path(data_dir);
    if std::fs::read(&path)? == ChainProviderConfigSpec::base_mainnet().config_bytes()? {
        std::fs::remove_file(&path)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Off for a new Home. A Home where paid apps worked before this key keeps
    /// them, and the owner's own word is stronger than both.
    #[test]
    fn paid_apps_are_off_until_somebody_turned_them_on() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let config = |text: &str| std::fs::write(home.join("config.toml"), text).unwrap();
        assert!(!paid_apps_enabled(home));
        config("protected_content = true\n");
        assert!(paid_apps_enabled(home));
        config("protected_content = true\npaid_apps = false\n");
        assert!(!paid_apps_enabled(home));
        config("protected_content = false\n");
        assert!(!paid_apps_enabled(home));
        let chain = runtime_chain_provider_config_path(home);
        std::fs::create_dir_all(chain.parent().unwrap()).unwrap();
        std::fs::write(chain, "{}").unwrap();
        assert!(paid_apps_enabled(home));
        config("paid_apps = false\n");
        assert!(!paid_apps_enabled(home));
        config("paid_apps = \"yes\"\n");
        assert!(!paid_apps_enabled(home));
        config("paid_apps = true\n");
        assert!(paid_apps_enabled(home) && !protected_content_enabled(home));
        config("not a table");
        assert!(!paid_apps_enabled(home));
    }
}
