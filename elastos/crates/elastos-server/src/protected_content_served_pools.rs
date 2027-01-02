use super::*;

const MAX_READ_ONLY_SERVED_POOLS_BYTES: usize = 1024 * 1024;
const MAX_READ_ONLY_SERVED_CONSENT_BYTES: usize = 1024;
const MAX_READ_ONLY_SERVED_POOL_BYTES: usize = 16 * 1024;
const SERVED_POOLS_SCHEMA_V2: &str = "elastos.protected-content.custody-served-pools/v2";
const SERVED_CONSENT_SCHEMA_V1: &str = "elastos.protected-content.custody-served-consent/v1";
const SERVED_POOL_SCHEMA_V1: &str = "elastos.protected-content.custody-served-pool/v1";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReadOnlyServedPoolsFileV2 {
    schema: String,
    entries: std::collections::BTreeMap<String, crate::custody_consent::ServedPoolEntryV2>,
    #[serde(default)]
    v1_needs_attention: Vec<String>,
    #[serde(default, rename = "own_root_admin_profile_did")]
    _own_root_admin_profile_did: Option<String>,
    #[serde(default, rename = "replica_grant_owners")]
    _replica_grant_owners: std::collections::BTreeSet<String>,
}

fn path_present_read_only(path: &Path, label: &str) -> anyhow::Result<bool> {
    match std::fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(anyhow::Error::new(error).context(format!("{label} is unavailable"))),
    }
}

fn legacy_served_pool_file_present(
    data_dir: &Path,
    file_name: &str,
    schema: &str,
    max_bytes: usize,
    label: &str,
) -> anyhow::Result<bool> {
    let path = protected_content_root(data_dir).join(file_name);
    if !path_present_read_only(&path, label)? {
        return Ok(false);
    }
    let bytes = read_owner_only_file(&path, max_bytes, label)?;
    let value: serde_json::Value =
        serde_json::from_slice(&bytes).with_context(|| format!("{label} is invalid"))?;
    anyhow::ensure!(value["schema"] == schema, "{label} has an unknown schema");
    Ok(true)
}

/// Whether this Home has served-pool state, without migrating legacy grants
/// or changing any custody file. Read surfaces use this instead of
/// `served_pools`, whose compatibility loader may finish a legacy migration.
pub(crate) fn served_custody_pool_configured_read_only(data_dir: &Path) -> anyhow::Result<bool> {
    let path = protected_content_root(data_dir).join(crate::custody_consent::SERVED_POOLS_FILE);
    if path_present_read_only(&path, "custody served pools")? {
        let bytes = read_owner_only_file(
            &path,
            MAX_READ_ONLY_SERVED_POOLS_BYTES,
            "custody served pools",
        )?;
        let file: ReadOnlyServedPoolsFileV2 =
            serde_json::from_slice(&bytes).context("custody served pools are invalid")?;
        anyhow::ensure!(
            file.schema == SERVED_POOLS_SCHEMA_V2,
            "custody served pools have an unknown schema"
        );
        anyhow::ensure!(
            file.entries.len() <= crate::custody_release_limits::CUSTODY_NODE_SETTINGS.max_pools,
            "custody served pools exceed their entry limit"
        );
        for entry in file.entries.values() {
            anyhow::ensure!(
                crate::protected_content_runtime::custody_is_root_path(&entry.root_path)?,
                "custody served pools contain an invalid root"
            );
        }
        return Ok(!file.entries.is_empty() || !file.v1_needs_attention.is_empty());
    }

    let consent = legacy_served_pool_file_present(
        data_dir,
        "custody-served-consent.json",
        SERVED_CONSENT_SCHEMA_V1,
        MAX_READ_ONLY_SERVED_CONSENT_BYTES,
        "custody served consent",
    )?;
    let pool = legacy_served_pool_file_present(
        data_dir,
        "custody-served-pool.json",
        SERVED_POOL_SCHEMA_V1,
        MAX_READ_ONLY_SERVED_POOL_BYTES,
        "custody served pool",
    )?;
    Ok(consent || pool)
}
