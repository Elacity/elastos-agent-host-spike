use std::path::PathBuf;

pub async fn run_publish(path: PathBuf) -> anyhow::Result<()> {
    let manifest_path = path.join("capsule.json");
    if !manifest_path.exists() {
        anyhow::bail!(
            say!("cli.no_capsule_json_found_at_path"),
            path = path.display()
        );
    }

    let manifest_data = elastos_common::capsule_manifest_file::read(&manifest_path)?;
    let mut manifest: elastos_common::CapsuleManifest = serde_json::from_slice(&manifest_data)?;
    manifest
        .validate()
        .map_err(|e| anyhow::anyhow!(say!("cli.invalid_manifest_value"), value = e))?;

    let entrypoint_path = path.join(&manifest.entrypoint);
    if !entrypoint_path.exists() {
        anyhow::bail!(
            say!("cli.entrypoint_entrypoint_not_found"),
            entrypoint = manifest.entrypoint
        );
    }

    if manifest.capsule_type == elastos_common::CapsuleType::MicroVM {
        let ipfs = crate::get_operator_ipfs_bridge().await?;
        elastos_server::ipfs::publish_microvm_capsule(&path, &mut manifest, &ipfs).await?;
        return Ok(());
    }

    tell!(
        "cli.publishing_capsule_name_through_content",
        name = manifest.name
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

    tell!("cli.capsule_published_successfully");
    tell!("cli.cid_cid", cid = cid);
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
        format!(
            say!("cli.marketplace_does_not_show_this_app_yet_to"),
            path = path
        )
    } else {
        format!(
            say!("cli.run_with_on_a_home_without_a_passphrase"),
            cid = cid
        )
    }
}

#[derive(clap::Subcommand, Debug)]
pub enum CatalogCommand {
    #[command(about = say!("cli.sign_an_app_bundle_and_publish_its_archive"))]
    Publish { folder: PathBuf },
    #[command(about = say!("cli.withdraw_a_bundle_and_publish_the_signed"))]
    Revoke {
        #[arg(help = say!("cli.the_id_that_publishing_gave_the_app"))]
        cid: String,
        #[arg(long)]
        reason: String,
        #[arg(help = say!("cli.also_withdraw_an_app_that_is_not_listed_such"))]
        #[arg(long)]
        unlisted: bool,
    },
}

pub fn run_catalog(cmd: CatalogCommand) -> anyhow::Result<()> {
    use elastos_server::app_catalog::{publish_catalog_app, withdraw_app};
    use elastos_server::publisher_key::{keep_publisher_folder, publisher_key_path};
    let data = elastos_server::publisher_key::publisher_key_data_dir()?;
    crate::security_cmd::ask_for_signing_keys_here();
    let catalog = match cmd {
        CatalogCommand::Publish { folder } => publish_catalog_app(&data, &folder)?,
        CatalogCommand::Revoke {
            cid,
            reason,
            unlisted,
        } => {
            let (catalog, told) = withdraw_app(&data, &cid, &reason, unlisted)?;
            eprintln!("{}", elastos_server::words::again(told));
            catalog
        }
    };
    println!("{}", serde_json::to_string(&catalog)?);
    eprintln!(
        "{}",
        elastos_server::words::again(keep_publisher_folder(&publisher_key_path(&data)))
    );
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
        say!("cli.choose_this_homes_publisher_key_own_or_leave"),
        own = own.display()
    );
    anyhow::ensure!(
        own.is_file(),
        say!("cli.this_home_has_no_publisher_key_yet_elastos"),
        own = own.parent().unwrap_or(&own).display()
    );
    let did = elastos_identity::existing_runtime_did(&home)
        .context(say!("cli.start_home_once_before_you_publish_an_app"))?;
    crate::security_cmd::ask_for_signing_keys_here();
    let notice = publish_signed_third_party_bundle(&home, did, &app)?;
    println!("{}", serde_json::to_string(&notice)?);
    tell_error!("cli.signed_a_copy_of_your_app_with_your_own_key");
    tell_error!(
        "cli.bundle_cid_bundle_cid",
        bundle_cid = notice.bundle_cid()
    );
    tell_error!(
        "cli.signer_did_publisher_did",
        publisher_did = notice.publisher_did()
    );
    tell_error!("cli.published_other_people_see_it_while_this_home");
    eprintln!(
        "{}",
        elastos_server::words::again(publisher_key::keep_publisher_folder(&own))
    );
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
        let told = next(serde_json::json!({"wit_interfaces": {core: digest}}));
        assert!(
            told.ends_with("\n  elastos publish dist/bundle --bundle"),
            "{told}"
        );
        assert!(!told.contains("elastos run"), "{told}");
        let earlier = serde_json::json!({"bus_contract": elastos_common::ELASTOS_BUS_V1_CONTRACT});
        assert!(next(earlier).ends_with("\n  elastos run --cid CID"));
    }
}
