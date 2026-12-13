//! The Runtime admits a Carrier the owner selects and keeps that choice.
use crate::{bundle_admission as admission, config_file, runtime::Runtime, stage_cmd::Stage};
use anyhow::{ensure, Context};
use elastos_runtime::provider::{CheckedExecutable, ProviderError};
use sha2::{Digest, Sha256};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

fn unavailable(error: impl std::fmt::Display) -> ProviderError {
    ProviderError::Unavailable(format!("Carrier module: {error}"))
}

pub fn configured(data: &Path) -> anyhow::Result<Option<String>> {
    Ok(config_file::read(data)?
        .remove("carrier_module")
        .map(toml::Value::try_into)
        .transpose()?)
}

// Use Home's trust set even when the gateway has no Runtime. Read the config
// without creating a default file on a refused owner command.
async fn admission_runtime(data: &Path) -> anyhow::Result<(Runtime, tempfile::TempDir)> {
    let config: elastos_runtime::bootstrap::ConfigFile =
        toml::Value::Table(config_file::read(data)?).try_into()?;
    // Admission needs a Runtime, but uses only the signed bundle store.
    let scratch = tempfile::tempdir()?;
    let storage = elastos_storage::providers::LocalFSProvider::new(scratch.path()).await?;
    let runtime = Runtime::with_providers_and_component(Arc::new(storage), vec![], None);
    runtime
        .configure_home_capsule_admission(data, &config.trusted_keys.unwrap_or_default(), false)
        .await?;
    Ok((runtime, scratch))
}

async fn admit(
    runtime: &Runtime,
    data: &Path,
    cid: &str,
) -> anyhow::Result<(CheckedExecutable, elastos_common::ProviderAuthority)> {
    let cid = cid.parse()?;
    let budget = admission::BUNDLE_WALK_BUDGET;
    let (slot, walked) = admission::walk_provider_slot(data, &cid, budget)?;
    let signature = admission::bundle_signature_path(data, &cid);
    let (_, provider) = runtime
        .admit_staged_bundle(&signature, &walked.bundle, &walked.report, budget, data)
        .await?;
    let provider = provider.context("expected a native Carrier provider")?;
    ensure!(
        provider.surface.provider_scheme()? == "carrier",
        "expected elastos://carrier"
    );
    let authority = provider
        .surface
        .authority
        .context("missing Carrier authority")?;
    let entry = provider.manifest.entrypoint;
    let bytes = walked
        .bundle
        .entry(&entry)
        .context("missing Carrier entrypoint")?;
    let pin = format!("sha256:{}", hex::encode(Sha256::digest(bytes)));
    let executable = CheckedExecutable::pinned(&slot.join(entry), &pin)
        .map_err(anyhow::Error::msg)?
        .with_home_data_dir(data);
    Ok((executable, authority))
}

#[derive(clap::Subcommand)]
pub enum CarrierCommand {
    /// Stage a signed Carrier folder with its adjacent <folder>.sig.json file.
    Install { dir: PathBuf },
    /// Select a staged Carrier for the next start.
    Use { cid: String },
}

pub async fn select(data: &Path, command: CarrierCommand) -> Result<String, ProviderError> {
    async {
        anyhow::ensure!(
            cfg!(unix),
            "Carrier modules require Unix. Keep the built-in Carrier on this system."
        );
        let (runtime, _scratch) = admission_runtime(data).await?;
        let cid = match command {
            CarrierCommand::Install { dir } => {
                let sig = crate::publisher_key::default_signature_path(&dir)?;
                Stage::Carrier
                    .stage_selected(&runtime, data, &dir, &sig)
                    .await?
                    .cid
            }
            CarrierCommand::Use { cid } => cid,
        };
        let _lock = crate::provider_install::lock_lifecycle(data).await?;
        admit(&runtime, data, &cid).await?;
        config_file::update(data, |table| {
            table.insert("carrier_module".into(), toml::Value::String(cid.clone()));
            Ok(())
        })?;
        Ok::<_, anyhow::Error>(cid)
    }
    .await
    .map_err(unavailable)
}
