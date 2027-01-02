//! Whether protected content is on for this Home.

use std::path::Path;

use super::{
    ENABLED_CONFIG_KEY, RUNTIME_LISTING_ROOT, RUNTIME_MINT_JOURNAL_ROOT, RUNTIME_PURCHASE_ROOT,
};

/// Where a Home keeps its listings, imports and the items it made.
const ITEM_ROOTS: [&str; 9] = [
    RUNTIME_LISTING_ROOT,
    "protected-content/runtime-listing-sources",
    RUNTIME_MINT_JOURNAL_ROOT,
    "protected-content/runtime-pool-mints",
    "protected-content/runtime-mint-pending-terms",
    "protected-content/pending-finality",
    "protected-content/policy-seals",
    "protected-content/creator-recovery-wraps",
    "protected-content/earnings-operatives",
];

/// Where a Home keeps such records one folder deeper.
const NESTED_ITEM_ROOTS: [&str; 3] = [
    "protected-content/runtime-mint-staging",
    "protected-content/market-resales",
    "protected-content/earnings-withdrawals",
];

/// Single files that a creator's own listings and channels leave.
const ITEM_FILES: [&str; 2] = [
    "protected-content/listing-copy-placements.json",
    "protected-content/creator-channels.json",
];

/// Protected content is on when the host sets
/// `elastos config set protected_content true`. Without a word it stays on for
/// a Home that already holds a purchase, an unfinished purchase, a listing or
/// an item of its own, as an earlier release left it, and is off for a new Home.
pub fn protected_content_enabled(data_dir: &Path) -> bool {
    protected_content_enabled_in(data_dir, super::read_home_config(data_dir).as_ref())
}

/// `protected_content` in a config snapshot. A `config.toml` that cannot be
/// read turns nothing on.
pub(crate) fn protected_content_enabled_in(data_dir: &Path, config: Option<&toml::Table>) -> bool {
    match config {
        Some(config) => match config.get(ENABLED_CONFIG_KEY) {
            Some(word) => word.as_bool().unwrap_or(false),
            None => holds_items(data_dir),
        },
        None => config_is_missing(data_dir) && holds_items(data_dir),
    }
}

/// Whether a `config.toml` that is there and cannot be read hides the items
/// of this Home.
pub(crate) fn unreadable_config_hides_items(data_dir: &Path) -> bool {
    super::read_home_config(data_dir).is_none()
        && !config_is_missing(data_dir)
        && holds_items(data_dir)
}

fn config_is_missing(data_dir: &Path) -> bool {
    std::fs::symlink_metadata(data_dir.join("config.toml"))
        .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
}

fn holds_items(data_dir: &Path) -> bool {
    holds_purchases(data_dir)
        || ITEM_ROOTS
            .into_iter()
            .any(|root| holds_record(&data_dir.join(root)))
        || NESTED_ITEM_ROOTS
            .into_iter()
            .filter_map(|root| std::fs::read_dir(data_dir.join(root)).ok())
            .flatten()
            .flatten()
            .filter(|folder| folder.file_type().is_ok_and(|kind| kind.is_dir()))
            .any(|folder| holds_record(&folder.path()))
        || ITEM_FILES.into_iter().any(|file| {
            std::fs::symlink_metadata(data_dir.join(file)).is_ok_and(|found| found.is_file())
        })
}

fn holds_record(folder: &Path) -> bool {
    std::fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .any(|record| {
            let name = record.file_name();
            let name = name.to_string_lossy();
            record.file_type().is_ok_and(|kind| kind.is_file())
                && !name.starts_with('.')
                && !name.ends_with(".lock")
        })
}

fn holds_purchases(data_dir: &Path) -> bool {
    any_purchase(&data_dir.join(RUNTIME_PURCHASE_ROOT), |_| true)
        || any_purchase(
            &data_dir.join("protected-content/market-purchases"),
            buys_content,
        )
}

fn any_purchase(root: &Path, counts: impl Fn(&Path) -> bool) -> bool {
    std::fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|person| person.file_type().is_ok_and(|kind| kind.is_dir()))
        .filter_map(|person| std::fs::read_dir(person.path()).ok())
        .flatten()
        .flatten()
        .any(|record| {
            let path = record.path();
            record.file_type().is_ok_and(|kind| kind.is_file())
                && path
                    .extension()
                    .is_some_and(|extension| extension == "json")
                && counts(&path)
        })
}

/// Whether a market purchase buys content. The pass of a paid app is kept
/// in the same store and buys none.
fn buys_content(record: &Path) -> bool {
    #[derive(serde::Deserialize)]
    struct Purchase {
        asset_uri: String,
    }
    let mut bytes = Vec::new();
    super::open_owner_only_runtime_record_file(record)
        .ok()
        .and_then(|mut file| std::io::Read::read_to_end(&mut file, &mut bytes).ok())
        .and_then(|_| serde_json::from_slice::<Purchase>(&bytes).ok())
        .is_some_and(|purchase| purchase.asset_uri.starts_with("elastos://"))
}
