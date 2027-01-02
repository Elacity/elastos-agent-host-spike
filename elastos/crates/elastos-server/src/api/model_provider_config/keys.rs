//! The keys for online AI. They stay with Home, which sends them itself; the
//! model program never sees one. In a Home with a passphrase they are under its
//! lock (see `home_secrets`).
use super::*;
#[cfg(unix)]
use crate::home_secrets::{self as secrets, AI_KEY};
use zeroize::Zeroizing;

/// The longest key, and the longest record of a key that waits for its connection.
const KEY_MAX_BYTES: usize = 8 * 1024;
const STAGED_MAX_BYTES: usize = 64 * 1024;

/// What the file with this name holds for `secret`.
fn protected(data_dir: &Path, name: &str, secret: &[u8]) -> anyhow::Result<Vec<u8>> {
    #[cfg(unix)]
    {
        secrets::protect(data_dir, AI_KEY, name, secret)
    }
    #[cfg(not(unix))]
    {
        let _ = (data_dir, name);
        Ok(secret.to_vec())
    }
}

/// The secret in this file of the keys' folder. `max_bytes` counts the secret.
fn read_key_file(
    data_dir: &Path,
    path: &Path,
    metadata: &fs::Metadata,
    max_bytes: usize,
    label: &str,
) -> anyhow::Result<Zeroizing<Vec<u8>>> {
    #[cfg(unix)]
    let secret = {
        let name = path.file_name().and_then(|name| name.to_str());
        let limit = secrets::sealed_limit(max_bytes);
        let bytes = read_model_provider_private_file(path, metadata, limit, label)?;
        secrets::reveal(
            data_dir,
            AI_KEY,
            name.context("key file has no name")?,
            bytes,
        )?
    };
    #[cfg(not(unix))]
    let secret = {
        let _ = data_dir;
        Zeroizing::new(read_model_provider_private_file(
            path, metadata, max_bytes, label,
        )?)
    };
    anyhow::ensure!(secret.len() <= max_bytes, "{label} exceeds its byte limit");
    Ok(secret)
}

fn write_key_file(data_dir: &Path, path: &Path, secret: &[u8]) -> anyhow::Result<()> {
    let name = path.file_name().and_then(|name| name.to_str());
    let bytes = protected(data_dir, name.context("key file has no name")?, secret)?;
    write_model_provider_config_atomic(path, &bytes)
}

pub(super) fn hosted_secret_path(data_dir: &Path, offer_id: &str) -> anyhow::Result<PathBuf> {
    Ok(model_provider_secrets_dir(data_dir).join(hosted_secret_file_name(offer_id)?))
}

pub(super) fn staged_hosted_secret_path(
    data_dir: &Path,
    offer_id: &str,
) -> anyhow::Result<PathBuf> {
    validate_hosted_instance_id(offer_id)?;
    Ok(model_provider_secrets_dir(data_dir)
        .join(format!("staged-{}", hosted_secret_file_name(offer_id)?)))
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct StagedHostedKey {
    provider: String,
    key: String,
}

#[cfg(unix)]
pub(crate) fn staged_hosted_connections(data_dir: &Path) -> anyhow::Result<Vec<(String, String)>> {
    let dir = model_provider_secrets_dir(data_dir);
    if !dir.exists() {
        return Ok(Vec::new());
    }
    validate_model_provider_private_directory(&dir, "model-provider secrets")?;
    let mut result = Vec::new();
    for entry in fs::read_dir(&dir)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(id) = name.strip_prefix("staged-model_hosted-") else {
            continue;
        };
        let id = format!("model:hosted-{id}");
        if validate_hosted_instance_id(&id).is_err() {
            continue;
        }
        let metadata = fs::symlink_metadata(entry.path())?;
        let bytes = read_key_file(
            data_dir,
            &entry.path(),
            &metadata,
            STAGED_MAX_BYTES,
            "staged hosted key",
        )?;
        let staged: StagedHostedKey = serde_json::from_slice(&bytes)?;
        let provider = HostedAiProvider::parse(&staged.provider)?;
        result.push((id, provider.as_str().to_string()));
        anyhow::ensure!(result.len() <= 1024, "too many staged hosted connections");
    }
    result.sort();
    Ok(result)
}

pub(crate) fn stage_hosted_key(
    data_dir: &Path,
    provider: HostedAiProvider,
    offer_id: &str,
    api_key: &str,
) -> anyhow::Result<()> {
    validate_hosted_instance_id(offer_id)?;
    anyhow::ensure!(
        !api_key.is_empty() && api_key.len() <= 8 * 1024,
        "hosted key unavailable"
    );
    let offers = load_model_provider_operator_offers(data_dir)?;
    if let Some(existing) = offers
        .iter()
        .find(|offer| is_same_hosted_instance(offer, offer_id))
    {
        anyhow::ensure!(
            hosted_provider_from_offer(existing) == Some(provider),
            "hosted instance provider does not match"
        );
    }
    let dir = model_provider_secrets_dir(data_dir);
    crate::auth::create_owner_only_dir_all(data_dir, &dir)?;
    let staged = StagedHostedKey {
        provider: provider.as_str().to_string(),
        key: api_key.to_string(),
    };
    write_staged_hosted_key(data_dir, offer_id, &staged)
}

pub(super) fn write_staged_hosted_key(
    data_dir: &Path,
    offer_id: &str,
    staged: &StagedHostedKey,
) -> anyhow::Result<()> {
    let record = Zeroizing::new(serde_json::to_vec(staged)?);
    write_key_file(
        data_dir,
        &staged_hosted_secret_path(data_dir, offer_id)?,
        &record,
    )
}

pub(super) fn read_staged_hosted_key(
    data_dir: &Path,
    offer_id: &str,
) -> anyhow::Result<Option<StagedHostedKey>> {
    let path = staged_hosted_secret_path(data_dir, offer_id)?;
    let metadata = match fs::symlink_metadata(&path) {
        Ok(metadata) => metadata,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err.into()),
    };
    validate_model_provider_private_directory(
        &model_provider_secrets_dir(data_dir),
        "model-provider secrets",
    )?;
    let bytes = read_key_file(
        data_dir,
        &path,
        &metadata,
        STAGED_MAX_BYTES,
        "staged hosted key",
    )?;
    let staged: StagedHostedKey = serde_json::from_slice(&bytes)?;
    Ok(Some(staged))
}

#[cfg(test)]
pub(crate) fn staged_hosted_key_present(data_dir: &Path, offer_id: &str) -> bool {
    read_staged_hosted_key(data_dir, offer_id)
        .ok()
        .flatten()
        .is_some()
}

pub(super) fn clear_staged_hosted_key(data_dir: &Path, offer_id: &str) -> anyhow::Result<()> {
    match fs::remove_file(staged_hosted_secret_path(data_dir, offer_id)?) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err.into()),
    }
}

pub(crate) fn discard_staged_hosted_key(data_dir: &Path, offer_id: &str) -> anyhow::Result<()> {
    let _guard = MODEL_PROVIDER_CONFIG_MUTEX
        .get_or_init(|| Mutex::new(()))
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    require_staged_hosted_key(data_dir, offer_id)?;
    #[cfg(unix)]
    crate::api::model_provider_egress_decision::end_offer(data_dir, offer_id)?;
    clear_staged_hosted_key(data_dir, offer_id)
}

pub(in crate::api) fn require_staged_hosted_key(
    data_dir: &Path,
    offer_id: &str,
) -> anyhow::Result<()> {
    anyhow::ensure!(
        read_staged_hosted_key(data_dir, offer_id)?.is_some(),
        "staged hosted connection unavailable"
    );
    Ok(())
}

pub(super) fn write_hosted_secret(
    data_dir: &Path,
    offer_id: &str,
    api_key: &str,
) -> anyhow::Result<()> {
    let dir = model_provider_secrets_dir(data_dir);
    crate::auth::create_owner_only_dir_all(data_dir, &dir)?;
    let path = hosted_secret_path(data_dir, offer_id)?;
    write_key_file(data_dir, &path, api_key.as_bytes())
}

pub(in crate::api) fn read_hosted_secret(
    data_dir: &Path,
    offer_id: &str,
) -> anyhow::Result<Option<String>> {
    let path = hosted_secret_path(data_dir, offer_id)?;
    let metadata = match fs::symlink_metadata(&path) {
        Ok(metadata) => metadata,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
        Err(err) => {
            return Err(err)
                .with_context(|| format!("failed to inspect hosted secret {}", path.display()))
        }
    };
    validate_model_provider_private_directory(
        &data_dir.join("providers"),
        "model-provider config parent",
    )?;
    validate_model_provider_private_directory(
        &model_provider_root_dir(data_dir),
        "model-provider config root",
    )?;
    validate_model_provider_private_directory(
        &model_provider_secrets_dir(data_dir),
        "model-provider secrets",
    )?;
    let bytes = read_key_file(
        data_dir,
        &path,
        &metadata,
        KEY_MAX_BYTES,
        "hosted model secret",
    )?;
    let secret = std::str::from_utf8(&bytes).context("hosted model secret must be UTF-8")?;
    let secret = secret.trim();
    if secret.is_empty() {
        return Ok(None);
    }
    Ok(Some(secret.to_string()))
}

/// Called only after System admin authorization. Blank edits retain the key of
/// this existing provider instance; this helper never returns a key to Home.
pub(crate) fn hosted_key_for_save(
    data_dir: &Path,
    provider: HostedAiProvider,
    instance_id: Option<&str>,
    supplied: &str,
) -> anyhow::Result<String> {
    if !supplied.trim().is_empty() {
        return Ok(supplied.trim().to_string());
    }
    let id = instance_id.ok_or_else(|| anyhow::anyhow!("hosted connection is required"))?;
    validate_hosted_instance_id(id)?;
    if let Some(staged) = read_staged_hosted_key(data_dir, id)? {
        anyhow::ensure!(
            staged.provider == provider.as_str(),
            "hosted instance provider does not match"
        );
        return Ok(staged.key);
    }
    let offers = load_model_provider_operator_offers(data_dir)?;
    let existing = offers
        .iter()
        .find(|offer| is_same_hosted_instance(offer, id))
        .ok_or_else(|| anyhow::anyhow!("hosted connection is required"))?;
    anyhow::ensure!(
        hosted_provider_from_offer(existing) == Some(provider),
        "hosted instance provider does not match"
    );
    read_hosted_secret(data_dir, id)?
        .ok_or_else(|| anyhow::anyhow!("hosted connection is required"))
}

pub(super) fn delete_hosted_secret(data_dir: &Path, offer_id: &str) -> anyhow::Result<()> {
    let path = hosted_secret_path(data_dir, offer_id)?;
    match fs::remove_file(&path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(()),
        Err(err) => {
            Err(err).with_context(|| format!("failed to remove hosted secret {}", path.display()))
        }
    }
}

/// Deletes, at start, every key that no saved connection names: a removal saves
/// the list before the key goes, and a save writes the key first. A staged key
/// waits for its connection and stays. So does every key while there is no list.
#[cfg(unix)]
pub(super) fn delete_unnamed_hosted_keys(data_dir: &Path) -> anyhow::Result<()> {
    let _guard = MODEL_PROVIDER_CONFIG_MUTEX
        .get_or_init(|| Mutex::new(()))
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let dir = model_provider_secrets_dir(data_dir);
    if !model_provider_config_path(data_dir).try_exists()? || !dir.try_exists()? {
        return Ok(());
    }
    let named = load_model_provider_operator_offers(data_dir)?
        .iter()
        .filter_map(offer_id_of)
        .filter_map(|id| hosted_secret_file_name(id).ok())
        .collect::<std::collections::HashSet<_>>();
    validate_model_provider_private_directory(&dir, "model-provider secrets")?;
    for entry in fs::read_dir(&dir)? {
        let name = entry?.file_name().to_string_lossy().into_owned();
        // A write that stopped leaves its second file, and the key is in it.
        let unfinished = name.starts_with('.') && name.ends_with(".tmp");
        let key_file = validate_hosted_instance_id(&name.replacen('_', ":", 1)).is_ok();
        if unfinished || (key_file && !named.contains(&name)) {
            fs::remove_file(dir.join(&name))?;
        }
    }
    fs::File::open(&dir)?.sync_all()?;
    Ok(())
}

fn take_adapter_api_key(offer: &mut serde_json::Value) -> Option<String> {
    let adapter = offer.get_mut("adapter")?.as_object_mut()?;
    let key = adapter
        .remove("api_key")?
        .as_str()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(ToOwned::to_owned)?;
    Some(key)
}

pub(super) fn store_operator_offer_secret(
    data_dir: &Path,
    mut offer: serde_json::Value,
) -> anyhow::Result<serde_json::Value> {
    seal_offer_keys(data_dir, &mut offer)?;
    if !is_hosted_instance_offer(&offer) {
        return Ok(offer);
    }
    let Some(id) = offer_id_of(&offer).map(ToOwned::to_owned) else {
        return Ok(offer);
    };
    if let Some(api_key) = take_adapter_api_key(&mut offer) {
        write_hosted_secret(data_dir, &id, &api_key)?;
    }
    if let Some(adapter) = offer
        .get_mut("adapter")
        .and_then(serde_json::Value::as_object_mut)
    {
        adapter.insert(
            "secret_ref".to_string(),
            serde_json::Value::String(hosted_secret_ref(&id)),
        );
        adapter.remove("api_key");
    }
    Ok(offer)
}

/// The fields of an operator's own configuration that hold a key as text.
const KEY_FIELDS: [&str; 2] = ["bearer_token", "api_key"];

/// A key that stays inside `config.json` is sealed there. The key of a saved
/// connection moves to its own file instead.
fn seal_offer_keys(data_dir: &Path, offer: &mut serde_json::Value) -> anyhow::Result<()> {
    #[cfg(unix)]
    {
        let instance = is_hosted_instance_offer(offer);
        let name = offer_id_of(offer).unwrap_or_default().to_owned();
        for field in KEY_FIELDS {
            if instance && field == "api_key" {
                continue;
            }
            let Some(text) = offer["adapter"][field].as_str() else {
                continue;
            };
            let sealed = secrets::protect_text(data_dir, AI_KEY, &name, text)?;
            offer["adapter"][field] = serde_json::Value::String(sealed);
        }
    }
    #[cfg(not(unix))]
    let _ = (data_dir, offer, KEY_FIELDS);
    Ok(())
}

/// The key that an operator's own configuration sends with a job.
#[cfg(unix)]
pub(in crate::api) fn job_bearer(
    data_dir: &Path,
    offer: &serde_json::Value,
) -> anyhow::Result<Option<String>> {
    let name = offer_id_of(offer).unwrap_or_default();
    offer["adapter"]["bearer_token"]
        .as_str()
        .map(|text| secrets::reveal_text(data_dir, AI_KEY, name, text))
        .transpose()
}

/// While Home is locked, a key in an old `config.json` waits for the unlock.
pub(super) fn keys_can_move(data_dir: &Path) -> bool {
    #[cfg(unix)]
    {
        secrets::covers(data_dir).is_ok()
    }
    #[cfg(not(unix))]
    {
        let _ = data_dir;
        true
    }
}

/// After an unlock: every key that an older version, or this Home before it had
/// a passphrase, left readable goes under the lock.
#[cfg(unix)]
pub(crate) fn seal_hosted_keys(data_dir: &Path) -> anyhow::Result<()> {
    let _guard = MODEL_PROVIDER_CONFIG_MUTEX
        .get_or_init(|| Mutex::new(()))
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    if !secrets::covers(data_dir)? {
        return Ok(());
    }
    let old = |path: &Path| {
        let mut options = OpenOptions::new();
        options.write(true).custom_flags(libc::O_NOFOLLOW);
        options.open(path)
    };
    let offers = load_model_provider_operator_offers(data_dir)?;
    let readable = offers.iter().any(|offer| {
        KEY_FIELDS.iter().any(|field| {
            let text = offer["adapter"][field].as_str().map(str::trim);
            text.is_some_and(|text| !text.is_empty() && !secrets::text_is_sealed(text))
        })
    });
    if readable {
        secrets::wipe_after(old(&model_provider_config_path(data_dir))?, || {
            persist_model_provider_operator_offers(data_dir, offers)
        })?;
    }
    let dir = model_provider_secrets_dir(data_dir);
    if !dir.try_exists()? {
        return Ok(());
    }
    validate_model_provider_private_directory(&dir, "model-provider secrets")?;
    for entry in fs::read_dir(&dir)? {
        let path = entry?.path();
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        // A write that stopped leaves its second file, and the key is in it.
        if name.starts_with('.') && name.ends_with(".tmp") {
            fs::remove_file(&path)?;
            continue;
        }
        let id = name.strip_prefix("staged-").unwrap_or(name);
        if validate_hosted_instance_id(&id.replacen('_', ":", 1)).is_err() {
            continue;
        }
        let metadata = fs::symlink_metadata(&path)?;
        let limit = secrets::sealed_limit(STAGED_MAX_BYTES);
        let bytes = read_model_provider_private_file(&path, &metadata, limit, "hosted key")?;
        if secrets::is_sealed(&bytes) {
            continue;
        }
        let bytes = Zeroizing::new(bytes);
        let sealed = secrets::protect(data_dir, AI_KEY, name, &bytes)?;
        let back = secrets::reveal(data_dir, AI_KEY, name, sealed.clone())?;
        anyhow::ensure!(*back == *bytes, "the sealed key differs from the key");
        secrets::wipe_after(old(&path)?, || {
            write_model_provider_config_atomic(&path, &sealed)
        })?;
    }
    fs::File::open(&dir)?.sync_all()?;
    Ok(())
}

#[cfg(all(test, unix, feature = "passphrase-unlock"))]
pub(crate) fn read_hosted_secret_for_test(
    data_dir: &Path,
    offer_id: &str,
) -> anyhow::Result<Option<String>> {
    read_hosted_secret(data_dir, offer_id)
}

#[cfg(all(test, unix, feature = "passphrase-unlock"))]
pub(crate) fn job_bearer_for_test(
    data_dir: &Path,
    offer: &serde_json::Value,
) -> anyhow::Result<Option<String>> {
    job_bearer(data_dir, offer)
}
