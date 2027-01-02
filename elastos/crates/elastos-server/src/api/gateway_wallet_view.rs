//! What one person chose for how Wallet looks: the currency of a total, and
//! whether the amounts are hidden. Home keeps it, because Wallet's page can
//! keep nothing.
use super::*;

const VIEW_FILE: &str = ".AppData/ElastOS/Wallet/view.json";
static VIEW_SAVE: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Currency {
    Usd,
    Btc,
    Ela,
}

#[derive(Serialize, Deserialize)]
pub(in crate::api::gateway) struct WalletView {
    currency: Currency,
    hidden: bool,
}

fn view_object(
    home: &FsPath,
    context: &HomeLaunchTokenContext,
) -> anyhow::Result<(String, PathBuf)> {
    let uri = format!("{}/{VIEW_FILE}", context.root().localhost_root());
    let path = rooted_localhost_fs_path(home, &uri)
        .ok_or_else(|| anyhow::anyhow!("invalid Wallet view path"))?;
    Ok((uri, path))
}

/// Dollars, and nothing hidden, until the person chose something. A choice that
/// cannot be read is an error: Wallet then hides the amounts instead of guessing.
pub(super) fn wallet_view(
    home: &FsPath,
    context: &HomeLaunchTokenContext,
) -> anyhow::Result<WalletView> {
    let (uri, path) = view_object(home, context)?;
    if let Err(error) = std::fs::symlink_metadata(&path) {
        anyhow::ensure!(error.kind() == std::io::ErrorKind::NotFound, error);
        return Ok(WalletView {
            currency: Currency::Usd,
            hidden: false,
        });
    }
    let saved =
        crate::auth::read_principal_root_object_resolved(home, context.root(), &uri, &path)?;
    Ok(serde_json::from_slice(&saved)?)
}

/// A request, never a file: only what the person just changed.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::api::gateway) struct WalletViewChange {
    currency: Option<Currency>,
    hidden: Option<bool>,
}

pub(in crate::api::gateway) async fn wallet_app_view_save(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Json(change): Json<WalletViewChange>,
) -> Response {
    let home = &state.data_dir;
    let saved = require_wallet_app_launch_authority(home, &headers)
        .and_then(|authority| save_view(home, &authority.home_launch_context(), change));
    match saved {
        Ok(view) => Json(view).into_response(),
        Err(error) => system_error_response(error),
    }
}

/// Keeps what the person just changed. The page and the sealed app write the
/// same file, so a choice holds in both.
pub(in crate::api::gateway) fn save_view(
    home: &FsPath,
    context: &HomeLaunchTokenContext,
    change: WalletViewChange,
) -> anyhow::Result<WalletView> {
    let _one = VIEW_SAVE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut view = kept_view(home, context);
    view.currency = change.currency.unwrap_or(view.currency);
    view.hidden = change.hidden.unwrap_or(view.hidden);
    let (uri, path) = view_object(home, context)?;
    let bytes = serde_json::to_vec(&view)?;
    crate::auth::write_principal_root_object_resolved(home, context.root(), &uri, &path, &bytes)?;
    Ok(view)
}

/// What the page of Wallet would show.
#[cfg(all(test, unix))]
pub(in crate::api::gateway) fn wallet_view_for_test(
    home: &FsPath,
    context: &HomeLaunchTokenContext,
) -> serde_json::Value {
    serde_json::json!(wallet_view(home, context).unwrap())
}

/// Nothing is lost with a choice that nobody can read any more. The amounts
/// then stay on the hidden side: whoever hid them does not find them shown.
pub(in crate::api::gateway) fn kept_view(
    home: &FsPath,
    context: &HomeLaunchTokenContext,
) -> WalletView {
    wallet_view(home, context).unwrap_or_else(|error| {
        tracing::warn!(%error, "the view of Wallet could not be read");
        WalletView {
            currency: Currency::Usd,
            hidden: true,
        }
    })
}
