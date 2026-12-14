//! The Runtime admits a Carrier the owner selects and keeps that choice.
use crate::{bundle_admission as admission, config_file, runtime::Runtime};
use anyhow::{ensure, Context};
use elastos_runtime::provider::CheckedExecutable;
use sha2::{Digest, Sha256};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

pub fn configured(data: &Path) -> anyhow::Result<Option<String>> {
    Ok(config_file::read(data)?
        .remove("carrier_module")
        .map(toml::Value::try_into)
        .transpose()?)
}
async fn admission_runtime(data: &Path) -> anyhow::Result<(Runtime, tempfile::TempDir)> {
    let config: elastos_runtime::bootstrap::ConfigFile =
        toml::Value::Table(config_file::read(data)?).try_into()?;
    let scratch = tempfile::tempdir()?;
    let storage = elastos_storage::providers::LocalFSProvider::new(scratch.path()).await?;
    let runtime = Runtime::with_providers_and_component(Arc::new(storage), vec![], None);
    runtime
        .configure_home_capsule_admission(data, &config.trusted_keys.unwrap_or_default(), false)
        .await?;
    Ok((runtime, scratch))
}
type CarrierAdmit = (CheckedExecutable, elastos_common::ProviderAuthority);
async fn admit(runtime: &Runtime, data: &Path, cid: &str) -> anyhow::Result<CarrierAdmit> {
    let cid = cid.parse()?;
    let budget = admission::BUNDLE_WALK_BUDGET;
    let (slot, walked) = admission::walk_provider_slot(data, &cid, budget)?;
    let signature = admission::bundle_signature_path(data, &cid);
    let (_, provider) = runtime
        .admit_staged_bundle(&signature, &walked.bundle, &walked.report, budget, data)
        .await?;
    let mut provider = provider.context("expected a native Carrier provider")?;
    let scheme = provider.surface.provider_scheme()?;
    ensure!(scheme == "carrier", "expected elastos://carrier");
    let held = &mut provider.surface.authority;
    let authority = held.take().context("missing Carrier authority")?;
    #[cfg(unix)]
    elastos_runtime::provider::admit_carrier_rights(&authority).map_err(anyhow::Error::msg)?;
    let entry = provider.manifest.entrypoint;
    let bundle = &walked.bundle;
    let bytes = bundle.entry(&entry).context("missing Carrier entrypoint")?;
    let pin = format!("sha256:{}", hex::encode(Sha256::digest(bytes)));
    let executable = CheckedExecutable::pinned(&slot.join(entry), &pin)
        .map_err(anyhow::Error::msg)?
        .with_home_data_dir(data);
    #[cfg(unix)]
    let executable = executable.require_private_copy();
    Ok((executable, authority))
}
fn signature_beside(dir: &Path) -> anyhow::Result<PathBuf> {
    crate::publisher_key::default_signature_path(dir)
        .map_err(|error| anyhow::Error::msg(error.to_string().replace(", so pass --out", "")))
}
#[derive(clap::Subcommand)]
pub enum CarrierCommand {
    /// Stage a signed Carrier folder with its adjacent <folder>.sig.json file.
    Install { dir: PathBuf },
    /// Save a staged Carrier as the owner's choice.
    Use { cid: String },
}
pub async fn select(data: &Path, command: CarrierCommand) -> anyhow::Result<String> {
    ensure!(
        cfg!(unix),
        "Carrier modules require Unix. Keep the built-in Carrier on this system."
    );
    let owner_use = matches!(command, CarrierCommand::Use { .. });
    let cid = match command {
        CarrierCommand::Install { dir } => {
            let sig = signature_beside(&dir)?;
            let (runtime, _scratch) = admission_runtime(data).await?;
            crate::stage_cmd::stage_selected(&runtime, data, &dir, &sig)
                .await?
                .cid
        }
        CarrierCommand::Use { cid } => cid,
    };
    use crate::provider_install::lock_lifecycle;
    use elastos_runtime::provider::ProviderError;
    let refuse = |error: anyhow::Error| -> anyhow::Error {
        if !owner_use {
            return error;
        }
        let message = format!("Carrier module: {error}");
        anyhow::Error::from(ProviderError::Unavailable(message.clone())).context(message)
    };
    let _lock = lock_lifecycle(data).await.map_err(&refuse)?;
    let (runtime, _scratch) = admission_runtime(data).await.map_err(&refuse)?;
    admit(&runtime, data, &cid).await.map_err(&refuse)?;
    config_file::update_carrier_selection(data, |table| {
        table.insert("carrier_module".into(), toml::Value::String(cid.clone()));
        Ok(())
    })
    .map_err(&refuse)?;
    Ok(cid)
}

#[cfg(all(test, target_os = "linux"))]
pub(crate) async fn prove_staged_slot_private_copy(data: &Path, cid: &str) -> anyhow::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let _lock = crate::provider_install::lock_lifecycle(data).await?;
    let (runtime, _scratch) = admission_runtime(data).await?;
    let (executable, _) = admit(&runtime, data, cid).await?;
    let staged = std::fs::metadata(executable.path())?;
    let prepared = executable.verify_at_spawn().map_err(anyhow::Error::msg)?;
    let linked = std::fs::read_link(prepared.exec_path())?;
    let copy = std::fs::metadata(&linked)?;
    let ino = std::os::unix::fs::MetadataExt::ino;
    anyhow::ensure!(linked.starts_with(std::fs::canonicalize(data)?.join("provider-copies")));
    anyhow::ensure!(ino(&copy) != ino(&staged) && copy.permissions().mode() & 0o777 == 0o500);
    anyhow::ensure!(staged.permissions().mode() & 0o222 == 0);
    Ok(())
}
