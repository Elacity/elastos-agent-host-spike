//! The owner's yes to one terminal command about Home's keys.
//!
//! `elastos security ...` asks for exactly one of these commands. Home writes the
//! sentence that the owner reads before the passkey, and the grant opens the door
//! of that command and no other. The terminal grant that starts apps opens none
//! of these doors.

use std::path::Path;

use sha2::{Digest, Sha256};

use super::*;

/// One command, as `elastos security` has it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum KeyCommand {
    Lock,
    Unlock,
    UnlockByKeyStore,
    KeyStoreStatus,
    KeyStoreOn,
    KeyStoreOff,
    /// Another passphrase, by somebody who types the present one.
    ChangePassphrase,
    /// Another passphrase, without the present one.
    ReplacePassphrase,
    /// The first passphrase, with what the owner says about the Recovery Kits.
    WrapKeys {
        without_recovery_kit: bool,
        recovery_kit_saved: bool,
    },
}

impl KeyCommand {
    /// The one route that this command calls.
    fn door(self) -> &'static str {
        match self {
            Self::Lock => "/api/auth/home/lock",
            Self::Unlock => "/api/auth/home/unlock",
            Self::UnlockByKeyStore => "/api/auth/home/key-store/unlock",
            Self::KeyStoreStatus => "/api/auth/home/key-store",
            Self::KeyStoreOn => "/api/auth/home/key-store/turn-on",
            Self::KeyStoreOff => "/api/auth/home/key-store/turn-off",
            Self::ChangePassphrase | Self::ReplacePassphrase => "/api/auth/home/change-passphrase",
            Self::WrapKeys { .. } => "/api/auth/home/wrap-keys",
        }
    }

    /// What the owner reads before approving. Home says it, not the terminal.
    pub(super) fn sentence(self) -> &'static str {
        match self {
            Self::Lock => say!("server.lock_home_and_stop_its_running_apps"),
            Self::Unlock => say!("server.open_home_with_its_passphrase"),
            Self::UnlockByKeyStore => say!("server.open_home_without_its_passphrase_by_the_key"),
            Self::KeyStoreStatus => say!("server.show_whether_the_key_store_of_the_computer"),
            Self::KeyStoreOn => say!("server.let_the_key_store_of_the_computer_that_runs"),
            Self::KeyStoreOff => say!("server.no_longer_let_the_key_store_of_the_computer"),
            Self::ChangePassphrase => say!("server.change_the_home_passphrase_whoever_does_it"),
            Self::ReplacePassphrase => say!("server.set_a_new_home_passphrase_without_the"),
            Self::WrapKeys {
                without_recovery_kit: true,
                ..
            } => say!("server.set_a_home_passphrase_and_lock_home_also_if"),
            Self::WrapKeys {
                recovery_kit_saved: true,
                ..
            } => say!("server.set_a_home_passphrase_and_lock_home_you_say"),
            Self::WrapKeys { .. } => say!("server.set_a_home_passphrase_and_lock_home"),
        }
    }

    /// What its grant names: the command, and the passphrase that Home has now,
    /// when the owner says yes.
    pub(super) fn resource(self, data_dir: &Path) -> anyhow::Result<String> {
        let command = serde_json::to_string(&self)?;
        Ok(format!("home-keys:{}:{command}", passphrase_now(data_dir)?))
    }
}

/// The file that the passphrase opens is another one after each change of it.
fn passphrase_now(data_dir: &Path) -> anyhow::Result<String> {
    let file = crate::wallet_key_custody::archive_envelope_path(data_dir)?;
    match crate::home_key_custody::WrappedHomeKeyEnvelopeV1::bytes(&file) {
        Ok(bytes) => Ok(hex::encode(Sha256::digest(bytes))),
        Err(error) => match error.downcast_ref::<std::io::Error>() {
            Some(gone) if gone.kind() == std::io::ErrorKind::NotFound => Ok("none".to_string()),
            _ => Err(error),
        },
    }
}

/// The owner who approved this terminal's command, the command, and what its
/// grant names.
fn approved(
    data_dir: &Path,
    headers: &HeaderMap,
) -> anyhow::Result<(HomeLaunchTokenContext, KeyCommand, String)> {
    let (owner, resource) = gateway_home_token::require_key_command_grant(data_dir, headers)?;
    let command = resource
        .strip_prefix("home-keys:")
        .and_then(|named| named.split_once(':'))
        .and_then(|(_, command)| serde_json::from_str(command).ok())
        .ok_or_else(|| anyhow::anyhow!("home_cli_launch_grant_mismatch"))?;
    Ok((owner, command, resource))
}

/// The owner behind a terminal's command, or nothing for a page.
pub(in crate::api) fn owner_of_key_command(
    data_dir: &Path,
    headers: &HeaderMap,
) -> anyhow::Result<Option<HomeLaunchTokenContext>> {
    if !gateway_home_token::from_terminal(headers) {
        return Ok(None);
    }
    approved(data_dir, headers).map(|(owner, ..)| Some(owner))
}

/// Whether this request may come to `path`. A page is asked elsewhere.
pub(super) fn opens_door(data_dir: &Path, headers: &HeaderMap, path: &str) -> bool {
    !gateway_home_token::from_terminal(headers)
        || approved(data_dir, headers).is_ok_and(|(_, command, _)| command.door() == path)
}

/// A yes to set a passphrase counts for that alone, and until the passphrase is
/// another one, so it works once. The caller holds the Home operation gate.
pub(in crate::api) fn covers_key_command(
    data_dir: &Path,
    headers: &HeaderMap,
    command: KeyCommand,
) -> anyhow::Result<()> {
    if gateway_home_token::from_terminal(headers) {
        let (.., named) = approved(data_dir, headers)?;
        anyhow::ensure!(
            named == command.resource(data_dir)?,
            super::super::home_key_store_gateway::NOT_COVERED
        );
    }
    Ok(())
}
