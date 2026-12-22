use std::path::PathBuf;

pub async fn run_publish(path: PathBuf) -> anyhow::Result<()> {
    let manifest_path = path.join("capsule.json");
    if !manifest_path.exists() {
        anyhow::bail!("No capsule.json found at {}", path.display());
    }

    let manifest_data = elastos_common::capsule_manifest_file::read(&manifest_path)?;
    let mut manifest: elastos_common::CapsuleManifest = serde_json::from_slice(&manifest_data)?;
    manifest
        .validate()
        .map_err(|e| anyhow::anyhow!("Invalid manifest: {}", e))?;

    let entrypoint_path = path.join(&manifest.entrypoint);
    if !entrypoint_path.exists() {
        anyhow::bail!("Entrypoint {} not found", manifest.entrypoint);
    }

    if manifest.capsule_type == elastos_common::CapsuleType::MicroVM {
        let ipfs = crate::get_operator_ipfs_bridge().await?;
        elastos_server::ipfs::publish_microvm_capsule(&path, &mut manifest, &ipfs).await?;
        return Ok(());
    }

    println!(
        "Publishing capsule '{}' through content availability...",
        manifest.name
    );

    let content_registry = crate::get_content_registry().await?;
    let cid = elastos_server::content::publish_directory_via_provider_with_kind(
        &content_registry,
        &path,
        "capsule",
        None,
        None,
    )
    .await?;

    println!("\nCapsule published successfully!");
    println!("CID: {}", cid);
    println!("\nRun with:");
    println!("  elastos run --cid {}", cid);

    Ok(())
}

pub async fn signed(app: PathBuf, key: PathBuf, provider: Option<PathBuf>) -> anyhow::Result<()> {
    use elastos_server::{
        carrier, marketplace_capsule_publish::publish_signed_third_party_bundle as publish,
        publisher_key,
    };
    let home = publisher_key::publisher_key_data_dir()?;
    anyhow::ensure!(
        key == publisher_key::publisher_key_path(&home) && key.is_file(),
        "Choose this Home's publisher key."
    );
    let (sk, did) = elastos_identity::load_existing_did(&home)?;
    let node = carrier::start_carrier_node(&sk, &did, home.clone()).await?;
    let result = publish(&home, &node.endpoint, &app, provider.as_deref()).await;
    carrier::CarrierRuntimeService::new(node).shutdown().await?;
    println!("{}", serde_json::to_string(&result?)?);
    Ok(())
}
