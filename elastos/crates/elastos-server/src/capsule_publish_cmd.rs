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
    println!("\n{}", next_step(&manifest, &path, &cid));

    Ok(())
}

/// An app that `elastos capsule init` made starts in Home and never from an ID
/// on the command line. People find it in Marketplace once Home offers it.
fn next_step(
    manifest: &elastos_common::CapsuleManifest,
    path: &std::path::Path,
    cid: &str,
) -> String {
    if manifest.uses_bounded_bus() {
        let path = path.display();
        format!("Marketplace does not show this app yet. To offer it there:\n  elastos publish {path} --bundle")
    } else {
        format!("Run with, on a Home without a passphrase:\n  elastos run --cid {cid}")
    }
}

#[derive(clap::Subcommand, Debug)]
pub enum CatalogCommand {
    /// Sign an app bundle and publish its archive and catalog entry
    Publish { folder: PathBuf },
    /// Withdraw a bundle and publish the signed reason
    Revoke {
        /// The ID that publishing gave the app
        cid: String,
        #[arg(long)]
        reason: String,
        /// Also withdraw an app that is not listed, such as an earlier version
        #[arg(long)]
        unlisted: bool,
    },
}

pub fn run_catalog(cmd: CatalogCommand) -> anyhow::Result<()> {
    use elastos_server::app_catalog::{publish_catalog_app, withdraw_app};
    use elastos_server::publisher_key::{keep_publisher_folder, publisher_key_path};
    let data = elastos_server::publisher_key::publisher_key_data_dir()?;
    let catalog = match cmd {
        CatalogCommand::Publish { folder } => publish_catalog_app(&data, &folder)?,
        CatalogCommand::Revoke {
            cid,
            reason,
            unlisted,
        } => {
            let (catalog, told) = withdraw_app(&data, &cid, &reason, unlisted)?;
            eprintln!("{told}");
            catalog
        }
    };
    println!("{}", serde_json::to_string(&catalog)?);
    eprintln!("{}", keep_publisher_folder(&publisher_key_path(&data)));
    Ok(())
}

pub fn signed(app: PathBuf, key: Option<PathBuf>) -> anyhow::Result<()> {
    use anyhow::Context;
    use elastos_server::{
        marketplace_capsule_publish::publish_signed_third_party_bundle, publisher_key,
    };
    let home = publisher_key::publisher_key_data_dir()?;
    let own = publisher_key::publisher_key_path(&home);
    anyhow::ensure!(
        key.is_none_or(|key| key == own),
        "Choose this Home's publisher key, {}, or leave --key out.",
        own.display()
    );
    anyhow::ensure!(
        own.is_file(),
        "This Home has no publisher key yet. `elastos capsule sign` makes it. If you published \
         apps before, put your copy of the folder {} back first.",
        own.parent().unwrap_or(&own).display()
    );
    let (_, did) = elastos_identity::load_existing_did(&home)
        .context("Start Home once before you publish an app")?;
    let notice = publish_signed_third_party_bundle(&home, did, &app)?;
    println!("{}", serde_json::to_string(&notice)?);
    eprintln!("Signed a copy of your app with your own key. Your folder is unchanged.");
    eprintln!("  bundle_cid:     {}", notice.bundle_cid());
    eprintln!("  signer_did:     {}", notice.publisher_did());
    eprintln!("Published. Other people see it while this Home is running.");
    eprintln!("{}", publisher_key::keep_publisher_folder(&own));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `elastos run` refuses an app of the present interface, so publishing one
    /// names the step that brings it to people.
    #[test]
    fn a_published_app_is_sent_to_marketplace_and_not_to_a_command_that_refuses_it() {
        let core = "elastos:core@0.1";
        let app = |keys: serde_json::Value| -> elastos_common::CapsuleManifest {
            let mut manifest = serde_json::json!({
                "schema": elastos_common::SCHEMA_V1, "name": "notes", "version": "0.1.0",
                "role": "app", "type": "wasm", "runtime_abi": "elastos.component/v1",
                "execution": "component", "entrypoint": "notes.component.wasm",
            });
            let all = manifest.as_object_mut().unwrap();
            all.extend(keys.as_object().unwrap().clone());
            serde_json::from_value(manifest).unwrap()
        };
        let digest = elastos_common::wit_interface_sha256(core).unwrap();
        let next = |keys| next_step(&app(keys), std::path::Path::new("dist/bundle"), "CID");
        for keys in [
            serde_json::json!({"wit_interfaces": {core: digest}}),
            serde_json::json!({"bus_contract": elastos_common::ELASTOS_BUS_V2_CONTRACT}),
        ] {
            let told = next(keys);
            assert!(
                told.ends_with("\n  elastos publish dist/bundle --bundle"),
                "{told}"
            );
            assert!(!told.contains("elastos run"), "{told}");
        }
        let earlier = serde_json::json!({"bus_contract": elastos_common::ELASTOS_BUS_V1_CONTRACT});
        assert!(next(earlier).ends_with("\n  elastos run --cid CID"));
    }
}
