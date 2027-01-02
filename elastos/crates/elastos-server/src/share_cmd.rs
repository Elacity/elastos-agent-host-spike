use std::path::{Path, PathBuf};

use elastos_bundle_identity::LabCid;
use elastos_runtime::provider::ProviderRegistry;
use elastos_server::publisher_key::{open_publisher_key, publisher_key_data_dir, sign_bundle};

use elastos_server::content::{
    fetch_bytes_via_provider, parse_content_object_manifest, verify_content_object_file,
    ContentObjectManifest, CONTENT_OBJECT_MANIFEST_PATH,
};
use elastos_server::shares::{
    build_share_bundle, create_provenance, derive_share_id, load_or_create_share_key,
    load_share_catalog, lock_share_catalog, parse_share_uri, publish_channel_head_via_provider,
    save_share_catalog, ChannelStatus, ShareCatalog, ShareChannel, ShareEntry, ShareMeta,
};

pub async fn run_share(
    path: PathBuf,
    channel: Option<String>,
    no_attest: bool,
    no_head: bool,
    reactivate: bool,
    public_timeout: Option<u64>,
) -> anyhow::Result<()> {
    let content_registry = crate::get_content_registry().await?;
    let cid = publish_share(
        &content_registry,
        &path,
        channel,
        no_attest,
        no_head,
        reactivate,
    )
    .await?;

    let Some(public_timeout) = public_timeout else {
        return Ok(());
    };

    let ipfs = crate::get_operator_ipfs_bridge().await?;
    let (tunnel, public_url) =
        crate::start_operator_public_share_tunnel(&ipfs, &cid, public_timeout)
            .await
            .map_err(|e| {
                anyhow::anyhow!(
                    say!("cli.share_succeeded_but_public_failed_value"),
                    value = e
                )
            })?;
    tell!("cli.public_link_public_url", public_url = public_url);
    println!();
    tell!("cli.public_link_is_live_press_ctrl_c_to_stop");

    tokio::signal::ctrl_c().await?;
    if let Err(err) = tunnel.shutdown().await {
        tell_error!("cli.warning_failed_to_stop_public_share_cleanly", err = err);
    }
    Ok(())
}

async fn publish_share(
    content_registry: &ProviderRegistry,
    path: &Path,
    channel: Option<String>,
    no_attest: bool,
    no_head: bool,
    reactivate: bool,
) -> anyhow::Result<String> {
    let _changing = lock_share_catalog().await?;
    let mut catalog = load_share_catalog()?;
    let share_id = derive_share_id(path, channel.as_deref())?;
    let existing = catalog.channels.get(&share_id);
    anyhow::ensure!(
        reactivate || existing.is_none_or(|ch| ch.status != ChannelStatus::Revoked),
        say!("cli.you_revoked_the_channel_share_id_so_nothing"),
        share_id = share_id
    );
    let version = existing.map(|ch| ch.latest_version + 1).unwrap_or(1);
    let prev_cid =
        existing.and_then(|ch| (!ch.latest_cid.is_empty()).then(|| ch.latest_cid.clone()));
    let prev_head_cid = existing.and_then(|ch| ch.head_cid.clone());
    let author_did = existing
        .and_then(|ch| ch.author_did.clone())
        .or_else(|| catalog.author_did.clone());

    let (bundle, meta) = build_share_bundle(
        path,
        &share_id,
        version,
        prev_cid.as_deref(),
        author_did.as_deref(),
    )?;

    let data_dir = publisher_key_data_dir()?;
    let preview_cid: LabCid = elastos_server::stage_cmd::bundle_cid(bundle.path())?.parse()?;
    let scratch = tempfile::tempdir()?;
    let signature = scratch.path().join("preview.sig.json");
    crate::security_cmd::ask_for_signing_keys_here();
    let signed = sign_bundle(&data_dir, bundle.path(), Some(&signature))?;
    anyhow::ensure!(
        signed.cid == preview_cid.to_string(),
        say!("cli.share_changed_during_signing")
    );
    // Only this preview's staging runtime trusts the local publisher.
    let runtime = crate::create_folder_runtime(data_dir.join("storage")).await?;
    let key = elastos_server::crypto::decode_did_key(&signed.signer_did)?;
    let public_key = hex::encode(key.as_bytes());
    runtime
        .configure_capsule_admission(&data_dir, &[public_key], false)
        .await?;
    elastos_server::stage_cmd::stage_bundle(&runtime, &data_dir, bundle.path(), &signature).await?;
    tell!("cli.sharing_path", path = path.display());
    let cid = elastos_server::content::publish_directory_via_provider_with_kind(
        content_registry,
        bundle.path(),
        "share",
        Some(&share_id),
        author_did.as_deref(),
    )
    .await?;

    let signing_key = load_or_create_share_key()?;
    let provenance_cid = if no_attest {
        None
    } else {
        let prov_bytes = create_provenance(&cid, &meta.content_digest, &signing_key)?;
        Some(
            elastos_server::content::publish_bytes_via_provider(
                content_registry,
                "provenance.json",
                &prov_bytes,
                Some(&share_id),
                author_did.as_deref(),
            )
            .await?,
        )
    };

    let head_cid = if no_head {
        None
    } else {
        publish_channel_head_via_provider(
            content_registry,
            &share_id,
            &cid,
            meta.version,
            &ChannelStatus::Active,
            provenance_cid.as_deref(),
            prev_head_cid.as_deref(),
            None,
            author_did.as_deref(),
            &signing_key,
        )
        .await
    };

    let channel_entry = catalog
        .channels
        .entry(share_id.clone())
        .or_insert_with(ShareChannel::default);
    channel_entry.latest_cid = cid.clone();
    channel_entry.latest_version = meta.version;
    channel_entry.updated_at = meta.created_at;
    channel_entry.status = ChannelStatus::Active;
    channel_entry.author_did = author_did.clone();
    channel_entry.head_cid = head_cid.clone();
    channel_entry.history.push(ShareEntry {
        cid: cid.clone(),
        version: meta.version,
        created_at: meta.created_at,
        content_digest: Some(meta.content_digest.clone()),
        provenance_cid: provenance_cid.clone(),
        preview_bundle_cid: Some(signed.cid),
    });
    save_share_catalog(&catalog)?;

    println!();
    tell!("cli.shared_elastos_cid", cid = cid);
    println!();
    println!("{}", preview_lines(&crate::default_data_dir(), &cid).await);
    tell!(
        "cli.public_link_run_elastos_share_public_path",
        path = path.display()
    );
    if let Some(pcid) = provenance_cid {
        tell!("cli.provenance_pcid", pcid = pcid);
    }
    println!();
    tell!(
        "cli.channel_share_id_version_version",
        share_id = share_id,
        version = meta.version
    );

    Ok(cid)
}

/// How the person sees what they shared. `elastos open` starts nothing on a Home
/// with a passphrase, so it is named only on a Home without one.
async fn preview_lines(data_dir: &Path, cid: &str) -> String {
    let open_starts = crate::runtime_control::refuse_with_a_passphrase(data_dir).await;
    match open_starts {
        Ok(()) => format!(
            say!("cli.preview_local_elastos_open_elastos_cid_2"),
            cid = cid
        ),
        Err(_) => say!("cli.preview_local_upload_the_documents_in_library").to_string(),
    }
}

pub async fn run_open(uri: String, browser: bool, port: Option<u16>) -> anyhow::Result<()> {
    if let Some(subpath) = crate::site_cmd::parse_public_site_uri(&uri) {
        let addr = crate::local_open_addr(port);
        return crate::site_cmd::open_public_site(subpath, addr, browser).await;
    }

    let cid = parse_share_uri(&uri)?;
    let content_registry = crate::get_content_registry().await?;
    open_fetched_share(&content_registry, &cid, browser, port).await
}

async fn open_fetched_share(
    content_registry: &ProviderRegistry,
    cid: &str,
    browser: bool,
    port: Option<u16>,
) -> anyhow::Result<()> {
    if let Ok(object_manifest_bytes) =
        fetch_bytes_via_provider(content_registry, cid, Some(CONTENT_OBJECT_MANIFEST_PATH)).await
    {
        let object_manifest = parse_content_object_manifest(cid, &object_manifest_bytes)?;
        if open_release_object_if_applicable(content_registry, cid, &object_manifest, browser)
            .await?
        {
            return Ok(());
        }
    }

    let catalog = load_share_catalog()?;
    let listed = catalog_preview_cid(&catalog, cid)?;
    share_preview_identity(cid, listed.as_ref())?;

    let share_meta = elastos_server::content::fetch_bytes_via_provider(
        content_registry,
        cid,
        Some("_share.json"),
    )
    .await
    .ok()
    .and_then(|bytes| serde_json::from_slice::<ShareMeta>(&bytes).ok());
    if let Some(meta) = share_meta.as_ref() {
        crate::print_share_open_warnings(content_registry, &catalog, cid, meta).await;
    }

    let (capsule_dir, preview_cid) =
        materialize_admitted_share_preview(content_registry, &catalog, cid).await?;
    let expected_cid = share_preview_identity(cid, preview_cid.as_ref())?;
    let addr = crate::local_open_addr(port);
    open_capsule_dir(
        capsule_dir.path().to_path_buf(),
        &addr,
        browser,
        Some(&expected_cid),
        preview_cid.is_some(),
    )
    .await
}

fn share_preview_identity(cid: &str, preview_cid: Option<&LabCid>) -> anyhow::Result<LabCid> {
    match preview_cid {
        Some(local) => Ok(*local),
        None => crate::requested_bundle_cid(cid),
    }
}

fn catalog_preview_cid(catalog: &ShareCatalog, cid: &str) -> anyhow::Result<Option<LabCid>> {
    Ok(catalog
        .channels
        .values()
        .flat_map(|channel| &channel.history)
        .filter(|entry| entry.cid == cid)
        .find_map(|entry| entry.preview_bundle_cid.as_deref())
        .map(str::parse)
        .transpose()?)
}

async fn materialize_admitted_share_preview(
    registry: &ProviderRegistry,
    catalog: &ShareCatalog,
    cid: &str,
) -> anyhow::Result<(tempfile::TempDir, Option<LabCid>)> {
    let listed = catalog_preview_cid(catalog, cid)?;
    share_preview_identity(cid, listed.as_ref())?;
    materialize_share_preview(registry, catalog, cid).await
}

async fn materialize_share_preview(
    registry: &ProviderRegistry,
    catalog: &ShareCatalog,
    cid: &str,
) -> anyhow::Result<(tempfile::TempDir, Option<LabCid>)> {
    let preview_cid = catalog_preview_cid(catalog, cid)?;
    let folder = elastos_server::content::materialize_capsule_for_preview(registry, cid).await?;
    if preview_cid.is_some() {
        // The provider adds its transport manifest after the Home signs.
        // Admission still checks every published payload file against the signed bundle CID.
        tokio::fs::remove_file(folder.path().join(CONTENT_OBJECT_MANIFEST_PATH)).await?;
    }
    Ok((folder, preview_cid))
}

/// Serves a fetched shared capsule on Runtime storage under the Home.
async fn open_capsule_dir(
    capsule_dir: PathBuf,
    addr: &str,
    browser: bool,
    expected_cid: Option<&LabCid>,
    local_preview: bool,
) -> anyhow::Result<()> {
    let data_dir = crate::default_data_dir();
    let _host_lock =
        elastos_server::host_lock::acquire_host_process_lock(&data_dir, "share", addr)?;
    let runtime = crate::create_folder_runtime(data_dir.join("storage")).await?;
    let folders = if local_preview {
        let cid =
            expected_cid.ok_or_else(|| anyhow::anyhow!(say!("cli.missing_signed_preview_cid")))?;
        admit_local_share(&runtime, &data_dir, &capsule_dir, cid).await?
    } else {
        crate::admitted_web_folders(&runtime, &capsule_dir, expected_cid).await?
    };
    crate::serve_web_capsule(runtime, folders, addr, browser).await
}

/// Trust the Home's publisher for this admission only, not for the preview server.
async fn admit_local_share(
    runtime: &crate::Runtime,
    data_dir: &Path,
    capsule_dir: &Path,
    cid: &LabCid,
) -> anyhow::Result<crate::AdmittedWebFolders> {
    crate::security_cmd::ask_for_signing_keys_here();
    let key = open_publisher_key(&publisher_key_data_dir()?)?;
    let public_key = hex::encode(key.signing_key().verifying_key().as_bytes());
    let (config, _) = elastos_runtime::bootstrap::RuntimeConfig::load(data_dir);
    runtime
        .configure_capsule_admission(data_dir, &[public_key], false)
        .await?;
    let result = crate::admitted_web_folders(runtime, capsule_dir, Some(cid)).await;
    runtime
        .configure_home_capsule_admission(data_dir, &config.trusted_keys, config.dev_mode)
        .await?;
    result
}

async fn open_release_object_if_applicable(
    registry: &elastos_runtime::provider::ProviderRegistry,
    cid: &str,
    manifest: &ContentObjectManifest,
    browser: bool,
) -> anyhow::Result<bool> {
    if manifest.kind != "release" {
        return Ok(false);
    }

    if browser {
        tell!("cli.release_objects_are_metadata_showing_a");
        println!();
    }

    print_release_object_summary(registry, cid, manifest).await?;
    Ok(true)
}

async fn print_release_object_summary(
    registry: &elastos_runtime::provider::ProviderRegistry,
    cid: &str,
    manifest: &ContentObjectManifest,
) -> anyhow::Result<()> {
    tell!("cli.release_object");
    tell!("cli.address_elastos_cid", cid = cid);
    if let Some(object_did) = &manifest.object_did {
        tell!("cli.object_object_did", object_did = object_did);
    }
    if let Some(publisher_did) = &manifest.publisher_did {
        tell!("cli.publisher_publisher_did", publisher_did = publisher_did);
    }

    if let Some(file) = manifest
        .files
        .iter()
        .find(|file| file.path == "release.json")
    {
        let bytes =
            elastos_server::content::fetch_bytes_via_provider(registry, cid, Some("release.json"))
                .await?;
        verify_content_object_file(cid, file, &bytes)?;
        let (envelope, signer_did) =
            elastos_server::crypto::verify_self_signed_json_envelope(&bytes, "elastos.release.v1")?;
        let payload = &envelope["payload"];
        tell!("cli.type_release_manifest");
        print_json_field("  Version:   ", payload.get("version"));
        print_json_field("  Channel:   ", payload.get("channel"));
        tell!("cli.signer_signer_did", signer_did = signer_did);
        if let Some(platforms) = payload.get("platforms").and_then(|value| value.as_object()) {
            let names = platforms.keys().cloned().collect::<Vec<_>>();
            tell!("cli.platforms_names", names = names.join(", "));
        }
    } else if let Some(file) = manifest
        .files
        .iter()
        .find(|file| file.path == "release-head.json")
    {
        let bytes = elastos_server::content::fetch_bytes_via_provider(
            registry,
            cid,
            Some("release-head.json"),
        )
        .await?;
        verify_content_object_file(cid, file, &bytes)?;
        let (envelope, signer_did) = elastos_server::crypto::verify_self_signed_json_envelope(
            &bytes,
            "elastos.release.head.v1",
        )?;
        let payload = &envelope["payload"];
        tell!("cli.type_release_head");
        print_json_field("  Version:   ", payload.get("version"));
        print_json_field("  Channel:   ", payload.get("channel"));
        print_json_field("  Release:   ", payload.get("latest_release_cid"));
        print_json_field("  Object:    ", payload.get("release_object_cid"));
        tell!("cli.signer_signer_did", signer_did = signer_did);
    } else if manifest.files.iter().any(|file| file.path == "install.sh") {
        tell!("cli.type_installer_script");
    } else {
        tell!("cli.type_release_linked_object");
    }

    if !manifest.links.is_empty() {
        tell!("cli.links_links_linked_cid_s", links = manifest.links.len());
        for rel in ["head", "head.object", "release", "release.object"] {
            if let Some(link) = manifest.links.iter().find(|link| link.rel == rel) {
                tell!("cli.rel_elastos_cid", rel = rel, cid = link.cid);
            }
        }
    }

    println!();
    tell!("cli.this_is_release_metadata_not_a_launchable_app");
    tell!("cli.use_elastos_update_from_a_trusted_source_to");
    Ok(())
}

fn print_json_field(label: &str, value: Option<&serde_json::Value>) {
    if let Some(value) = value.and_then(|value| value.as_str()) {
        if !value.trim().is_empty() {
            println!("{label}{value}");
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::home_cmd::{tests::HOME_CMD_ENV_LOCK, ScopedEnvVar};

    #[cfg(unix)]
    mod preview_journey {
        use super::*;
        use base64::{engine::general_purpose::STANDARD, Engine as _};
        use elastos_runtime::provider::{
            Provider, ProviderError, ProviderRegistry, ResourceRequest, ResourceResponse,
        };
        use elastos_server::shares::ChannelStatus;
        use serde_json::{json, Value};
        use sha2::{Digest, Sha256};
        use std::{collections::BTreeMap, sync::Arc};

        const CID: &str = "QmTHps514SCRS6tLXYihTGabLYHoCBkpByQJg39J3Jpcdw";

        #[derive(Default)]
        struct ContentFixture(tokio::sync::Mutex<BTreeMap<String, Vec<u8>>>);

        #[async_trait::async_trait]
        impl Provider for ContentFixture {
            async fn handle(&self, _: ResourceRequest) -> Result<ResourceResponse, ProviderError> {
                unreachable!("share preview uses the raw content protocol")
            }

            fn schemes(&self) -> Vec<&'static str> {
                Vec::new()
            }

            fn name(&self) -> &'static str {
                "share-preview-fixture"
            }

            async fn send_raw(&self, request: &Value) -> Result<Value, ProviderError> {
                let mut files = self.0.lock().await;
                match request["op"].as_str().unwrap() {
                    "publish" if request["kind"] == "file" => {
                        assert!(matches!(
                            request["filename"].as_str(),
                            Some("provenance.json" | "head.json")
                        ));
                        Ok(
                            json!({"status":"ok","data":{"cid":"QmYwAPJzv5CZsnAzt8auVZRnGiDW84FK6iqBJjRitkQMFJ"}}),
                        )
                    }
                    "publish" => {
                        assert!(
                            publisher_signature_exists(),
                            "publish_share signs the folder before it publishes"
                        );
                        assert_eq!(request["object_kind"], "share");
                        for entry in request["files"].as_array().unwrap() {
                            files.insert(
                                entry["path"].as_str().unwrap().into(),
                                STANDARD.decode(entry["data"].as_str().unwrap()).unwrap(),
                            );
                        }
                        let entries = files
                            .iter()
                            .map(|(path, bytes)| {
                                json!({
                                    "path": path, "size": bytes.len(),
                                    "sha256": hex::encode(Sha256::digest(bytes)),
                                })
                            })
                            .collect::<Vec<_>>();
                        files.insert(
                            super::super::CONTENT_OBJECT_MANIFEST_PATH.into(),
                            serde_json::to_vec(&json!({
                                "schema": "elastos.content.object.manifest/v1",
                                "kind": "share", "content_digest": "sha256:test", "files": entries,
                            }))
                            .unwrap(),
                        );
                        Ok(json!({"status":"ok","data":{"cid": CID}}))
                    }
                    "fetch" => {
                        assert_eq!(request["cid"], CID);
                        let data = files.get(request["path"].as_str().unwrap()).unwrap();
                        Ok(json!({"status":"ok","data":{"data": STANDARD.encode(data)}}))
                    }
                    op => panic!("unexpected operation {op}"),
                }
            }
        }

        #[tokio::test]
        async fn just_shared_uri_materializes_and_admits_the_signed_preview() {
            use super::super::*;
            let _guard = HOME_CMD_ENV_LOCK.lock().await;
            let temp = tempfile::tempdir().unwrap();
            let home = temp.path().join("home");
            let _home = ScopedEnvVar::set("HOME", home.clone());
            let _xdg = ScopedEnvVar::set("XDG_DATA_HOME", home.join(".local/share"));
            let data = crate::default_data_dir();
            let md = temp.path().join("notes.md");
            std::fs::write(&md, "# Shared notes").unwrap();

            let registry = ProviderRegistry::new();
            registry
                .register_sub_provider("content", Arc::new(ContentFixture::default()))
                .await
                .unwrap();
            let published = publish_share(&registry, &md, None, false, false, false)
                .await
                .unwrap();
            let cid = parse_share_uri(&format!("elastos://{published}")).unwrap();
            let (folder, preview_cid) =
                materialize_share_preview(&registry, &load_share_catalog().unwrap(), &cid)
                    .await
                    .unwrap();
            let preview_cid = preview_cid.expect("share records its signed bundle");
            assert!(elastos_server::bundle_admission::bundle_slot(&data, &preview_cid).is_dir());
            assert_ne!(preview_cid.to_string(), cid);
            assert_eq!(
                share_preview_identity(&cid, Some(&preview_cid)).unwrap(),
                preview_cid
            );
            let foreign_cid = "QmYwAPJzv5CZsnAzt8auVZRnGawJ2tPdQZysTmvyM5KqgA";
            let error = share_preview_identity(foreign_cid, None).unwrap_err();
            assert!(error.to_string().contains("bundle_cid_invalid"), "{error}");
            let runtime = crate::create_folder_runtime(data.join("storage"))
                .await
                .unwrap();
            let preview = admit_local_share(&runtime, &data, folder.path(), &preview_cid)
                .await
                .unwrap();
            assert_eq!(preview.serve_dir, folder.path());
            crate::tests::assert_preview_response(&preview, "/", "<h1>Shared notes</h1>").await;
            crate::tests::assert_preview_response(&preview, "/", "default-src 'none'").await;
            crate::tests::assert_preview_response(&preview, "/notes.md", "# Shared notes").await;
            assert_eq!(
                std::fs::read_to_string(preview.serve_dir.join("notes.md")).unwrap(),
                "# Shared notes"
            );

            // A signature for a local preview does not extend the server's general trust.
            let error = crate::admitted_web_folders(&runtime, folder.path(), Some(&preview_cid))
                .await
                .unwrap_err();
            assert!(
                error.to_string().contains("bundle_trust_set_empty"),
                "{error}"
            );

            // A Home without the local record keeps the ordinary foreign-CID refusal.
            let (foreign, local) =
                materialize_share_preview(&registry, &ShareCatalog::default(), &cid)
                    .await
                    .unwrap();
            assert!(local.is_none());
            let error = super::super::open_capsule_dir(
                foreign.path().into(),
                "127.0.0.1:0",
                false,
                None,
                false,
            )
            .await
            .unwrap_err();
            assert!(error.to_string().contains("bundle_unsigned"), "{error}");

            std::fs::write(folder.path().join("notes.md"), "changed").unwrap();
            assert!(
                admit_local_share(&runtime, &data, folder.path(), &preview_cid)
                    .await
                    .err()
                    .unwrap()
                    .to_string()
                    .contains("bundle_cid_mismatch")
            );
        }

        /// One shared file, `notes`, in a Home of its own.
        async fn a_shared_file(home: &std::path::Path) -> Arc<ProviderRegistry> {
            let registry = Arc::new(ProviderRegistry::new());
            registry
                .register_sub_provider("content", Arc::new(ContentFixture::default()))
                .await
                .unwrap();
            std::fs::write(home.join("notes.md"), "# Shared notes").unwrap();
            share(home, &registry, false).await.unwrap();
            assert_eq!(state(), (ChannelStatus::Active, 1));
            registry
        }

        async fn share(
            home: &std::path::Path,
            registry: &ProviderRegistry,
            reactivate: bool,
        ) -> anyhow::Result<String> {
            let file = home.join("notes.md");
            super::super::publish_share(registry, &file, None, false, false, reactivate).await
        }

        async fn archive(registry: Arc<ProviderRegistry>) -> anyhow::Result<()> {
            crate::shares_cmd::mutate_channel_status(
                async move { Ok(registry) },
                "notes",
                ChannelStatus::Archived,
                None,
                "",
                "",
            )
            .await
        }

        async fn revoke(name: &str, registry: Arc<ProviderRegistry>) -> anyhow::Result<()> {
            crate::shares_cmd::mutate_channel_status(
                async move { Ok(registry) },
                name,
                ChannelStatus::Revoked,
                Some("a mistake".into()),
                "",
                "",
            )
            .await
        }

        /// What this Home notes about `notes`: its state and its newest version.
        fn state() -> (ChannelStatus, u64) {
            let catalog = elastos_server::shares::load_share_catalog().unwrap();
            let channel = &catalog.channels["notes"];
            (channel.status.clone(), channel.latest_version)
        }

        #[tokio::test]
        async fn revoking_a_share_that_is_not_there_is_a_failure() {
            let _guard = HOME_CMD_ENV_LOCK.lock().await;
            let temp = tempfile::tempdir().unwrap();
            let _home = ScopedEnvVar::set("HOME", temp.path());
            let _xdg = ScopedEnvVar::set("XDG_DATA_HOME", temp.path());
            let registry = a_shared_file(temp.path()).await;
            let error = revoke("nots", registry).await.unwrap_err();
            assert!(error.to_string().contains("'nots' not found"), "{error}");
            assert_eq!(state(), (ChannelStatus::Active, 1));
        }

        /// The mark in this Home stays, and the command says that it is not done.
        #[tokio::test]
        async fn a_revocation_whose_notice_was_not_sent_is_a_failure() {
            let _guard = HOME_CMD_ENV_LOCK.lock().await;
            let temp = tempfile::tempdir().unwrap();
            let _home = ScopedEnvVar::set("HOME", temp.path());
            let _xdg = ScopedEnvVar::set("XDG_DATA_HOME", temp.path());
            let registry = a_shared_file(temp.path()).await;
            // Nothing answers in this one.
            let silent = Arc::new(ProviderRegistry::new());
            let error = revoke("notes", silent).await.unwrap_err();
            assert!(error.to_string().contains("notice was not sent"), "{error}");
            assert_eq!(state(), (ChannelStatus::Revoked, 1));
            revoke("notes", registry).await.unwrap();
        }

        #[tokio::test]
        async fn a_revoked_share_stays_revoked_until_its_owner_says_otherwise() {
            let _guard = HOME_CMD_ENV_LOCK.lock().await;
            let temp = tempfile::tempdir().unwrap();
            let _home = ScopedEnvVar::set("HOME", temp.path());
            let _xdg = ScopedEnvVar::set("XDG_DATA_HOME", temp.path());
            let registry = a_shared_file(temp.path()).await;
            revoke("notes", registry.clone()).await.unwrap();
            let error = share(temp.path(), &registry, false).await.unwrap_err();
            assert!(error.to_string().contains("--reactivate"), "{error}");
            assert_eq!(state(), (ChannelStatus::Revoked, 1));
            share(temp.path(), &registry, true).await.unwrap();
            assert_eq!(state(), (ChannelStatus::Active, 2));
        }

        /// Each command that changes the list waits for the one before it, and
        /// makes its change to the list which that one wrote.
        #[tokio::test]
        async fn two_commands_at_the_same_time_keep_both_changes() {
            use elastos_server::shares::{
                load_share_catalog, lock_share_catalog, save_share_catalog,
            };
            let _guard = HOME_CMD_ENV_LOCK.lock().await;
            let temp = tempfile::tempdir().unwrap();
            let _home = ScopedEnvVar::set("HOME", temp.path());
            let _xdg = ScopedEnvVar::set("XDG_DATA_HOME", temp.path());
            let registry = a_shared_file(temp.path()).await;
            let run = |command| crate::shares_cmd::run_shares(command);

            type Change<'a> =
                std::pin::Pin<Box<dyn std::future::Future<Output = anyhow::Result<()>> + 'a>>;
            let changes: [(&str, Change<'_>); 4] = [
                (
                    "share",
                    Box::pin(async { share(temp.path(), &registry, false).await.map(|_| ()) }),
                ),
                ("revoke", Box::pin(revoke("notes", registry.clone()))),
                (
                    "set-did",
                    Box::pin(run(crate::SharesCommand::SetDid {
                        did: "did:key:zAuthor".into(),
                    })),
                ),
                (
                    "delete-local",
                    Box::pin(run(crate::SharesCommand::DeleteLocal {
                        channel: "notes".into(),
                    })),
                ),
            ];
            for (name, mut change) in changes {
                // The other command has read the list and not written it yet.
                let other = lock_share_catalog().await.unwrap();
                let mut catalog = load_share_catalog().unwrap();
                let wait = std::time::Duration::from_millis(500);
                let early = tokio::time::timeout(wait, &mut change).await;
                assert!(early.is_err(), "{name} did not wait");
                catalog.channels.insert(name.into(), Default::default());
                save_share_catalog(&catalog).unwrap();
                drop(other);
                change.await.unwrap();
                let now = load_share_catalog().unwrap();
                assert!(now.channels.contains_key(name), "{name}");
                match name {
                    "share" => assert_eq!(state(), (ChannelStatus::Active, 2)),
                    "revoke" => assert_eq!(state(), (ChannelStatus::Revoked, 2)),
                    "set-did" => assert_eq!(now.author_did.as_deref(), Some("did:key:zAuthor")),
                    _ => assert!(!now.channels.contains_key("notes")),
                }
            }
        }

        #[tokio::test]
        async fn a_revoked_share_is_not_archived() {
            let _guard = HOME_CMD_ENV_LOCK.lock().await;
            let temp = tempfile::tempdir().unwrap();
            let _home = ScopedEnvVar::set("HOME", temp.path());
            let _xdg = ScopedEnvVar::set("XDG_DATA_HOME", temp.path());
            let registry = a_shared_file(temp.path()).await;
            revoke("notes", registry.clone()).await.unwrap();
            let error = archive(registry.clone()).await.unwrap_err();
            assert!(error.to_string().contains("--reactivate"), "{error}");
            assert_eq!(state(), (ChannelStatus::Revoked, 1));
            share(temp.path(), &registry, true).await.unwrap();
            archive(registry).await.unwrap();
            assert_eq!(state(), (ChannelStatus::Archived, 2));
        }

        #[tokio::test]
        async fn a_share_names_a_preview_that_this_home_can_show() {
            let home = tempfile::tempdir().unwrap();
            let open = format!("elastos open elastos://{CID}");
            let told = super::super::preview_lines(home.path(), CID).await;
            assert!(told.contains(&open), "{told}");

            // A wrapped key that this process cannot open: Home has a passphrase.
            let auth = home.path().join("ElastOS/System/Auth");
            std::fs::create_dir_all(&auth).unwrap();
            std::fs::write(auth.join("recovery-archive.key.enc"), b"{}").unwrap();
            let told = super::super::preview_lines(home.path(), CID).await;
            assert!(!told.contains(&open), "{told}");
            assert!(told.contains("in Library"), "{told}");
        }

        fn publisher_signature_exists() -> bool {
            let Ok(data) = elastos_server::publisher_key::publisher_key_data_dir() else {
                return false;
            };
            let mut pending = vec![data];
            while let Some(dir) = pending.pop() {
                let Ok(entries) = std::fs::read_dir(&dir) else {
                    continue;
                };
                for entry in entries.flatten() {
                    let path = entry.path();
                    if path.is_dir() {
                        pending.push(path);
                        continue;
                    }
                    let name = path
                        .file_name()
                        .and_then(|name| name.to_str())
                        .unwrap_or("");
                    if name.ends_with(".sig.json") {
                        return true;
                    }
                }
            }
            false
        }

        struct ShareJsonProbe(Arc<std::sync::atomic::AtomicBool>);

        #[async_trait::async_trait]
        impl Provider for ShareJsonProbe {
            async fn handle(&self, _: ResourceRequest) -> Result<ResourceResponse, ProviderError> {
                Err(ProviderError::Provider(
                    "share open uses the raw content protocol".into(),
                ))
            }

            fn schemes(&self) -> Vec<&'static str> {
                Vec::new()
            }

            fn name(&self) -> &'static str {
                "share-json-probe"
            }

            async fn send_raw(&self, request: &Value) -> Result<Value, ProviderError> {
                let path = request
                    .get("path")
                    .and_then(|path| path.as_str())
                    .unwrap_or("");
                if path == "_share.json" {
                    self.0.store(true, std::sync::atomic::Ordering::SeqCst);
                }
                Err(ProviderError::NotFound(
                    "share json probe has no content".into(),
                ))
            }
        }

        #[tokio::test]
        async fn a_foreign_open_refuses_before_share_json_is_fetched() {
            use super::super::*;
            let _guard = HOME_CMD_ENV_LOCK.lock().await;
            let temp = tempfile::tempdir().unwrap();
            let home = temp.path().join("home");
            let _home = ScopedEnvVar::set("HOME", home.clone());
            let _xdg = ScopedEnvVar::set("XDG_DATA_HOME", home.join(".local/share"));
            let saw_share = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let registry = ProviderRegistry::new();
            registry
                .register_sub_provider("content", Arc::new(ShareJsonProbe(Arc::clone(&saw_share))))
                .await
                .unwrap();
            let error = open_fetched_share(&registry, CID, false, None)
                .await
                .unwrap_err();
            assert!(error.to_string().contains("bundle_cid_invalid"), "{error}");
            assert!(
                !saw_share.load(std::sync::atomic::Ordering::SeqCst),
                "_share.json was fetched for a foreign CID"
            );
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn fetched_folder_refuses_before_open() {
        let _guard = HOME_CMD_ENV_LOCK.lock().await;
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("home");
        let _home = ScopedEnvVar::set("HOME", home.clone());
        let _xdg = ScopedEnvVar::set("XDG_DATA_HOME", home.join(".local/share"));
        let store = crate::default_data_dir();
        let trusted = ed25519_dalek::SigningKey::from_bytes(&[29; 32]);
        std::fs::create_dir_all(&store).unwrap();
        std::fs::write(
            store.join("config.toml"),
            format!(
                "trusted_keys = [\"{}\"]\n",
                hex::encode(trusted.verifying_key().to_bytes())
            ),
        )
        .unwrap();
        let folder = temp.path().join("fetched");
        std::fs::create_dir(&folder).unwrap();
        let mut manifest = serde_json::json!({
            "schema":"elastos.capsule/v1", "version":"0.1.0", "name":"share-fixture",
            "role":"content", "type":"data", "entrypoint":"entry"
        });
        let mut cid = None;
        for (plant, code) in [
            (0, "bundle_walk_no_manifest"),
            (1, "bundle_unsigned"),
            (2, "bundle_signature_not_accepted"),
            (3, "bundle_cid_mismatch"),
            (4, "bundle_requirement_unpinned"),
        ] {
            if plant == 4 {
                manifest["requires"] = serde_json::json!([{"name":"dep","kind":"capsule"}]);
            }
            if plant > 0 {
                std::fs::write(
                    folder.join("capsule.json"),
                    serde_json::to_vec(&manifest).unwrap(),
                )
                .unwrap();
                std::fs::write(folder.join("entry"), b"a").unwrap();
            }
            match plant {
                2 => {
                    crate::tests::sign_folder(
                        &store,
                        &folder,
                        &ed25519_dalek::SigningKey::from_bytes(&[9; 32]),
                    );
                }
                3 => {
                    cid = Some(crate::tests::sign_folder(&store, &folder, &trusted));
                    std::fs::write(folder.join("entry"), b"b").unwrap();
                }
                4 => {
                    cid = Some(crate::tests::sign_folder(&store, &folder, &trusted));
                }
                _ => {}
            }
            let error =
                super::open_capsule_dir(folder.clone(), "127.0.0.1:0", false, cid.as_ref(), false)
                    .await
                    .unwrap_err();
            assert!(error.to_string().contains(code), "plant {plant}: {error}");
        }
    }

    /// `elastos open` must fetch the capsule through ipfs-provider first, so
    /// this enters at the step that opens storage, with HOME in a temp dir and
    /// a file where the Home storage directory belongs.
    #[tokio::test]
    async fn open_defaults_storage_to_home() {
        // As `main` does, so a planted default reaches the assertion, not a
        // missing-provider panic in the serve path.
        elastos_server::tls_provider::install_process_provider()
            .expect("aws-lc-rs crypto provider");
        let _guard = HOME_CMD_ENV_LOCK.lock().await;
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("home");
        let _home = ScopedEnvVar::set("HOME", home.clone());
        let _xdg = ScopedEnvVar::set("XDG_DATA_HOME", home.join(".local/share"));
        #[cfg(target_os = "macos")]
        let storage = home.join("Library/Application Support/elastos/storage");
        #[cfg(not(target_os = "macos"))]
        let storage = home.join(".local/share/elastos/storage");
        std::fs::create_dir_all(storage.parent().unwrap()).unwrap();
        std::fs::write(&storage, b"not a directory").unwrap();
        let open =
            super::open_capsule_dir(temp.path().to_path_buf(), "127.0.0.1:0", false, None, false);
        let deadline = std::time::Duration::from_secs(60);
        // A spawned task turns any panic past the storage step into an outcome.
        let outcome = tokio::time::timeout(deadline, tokio::spawn(open)).await;
        let expected = format!("cannot open storage {}", storage.display());
        let refused = matches!(&outcome, Ok(Ok(Err(e))) if e.to_string().contains(&expected));
        assert!(refused, "want {expected:?}; got {outcome:?}");
    }

    struct PreviewFetch(std::sync::atomic::AtomicBool);

    #[async_trait::async_trait]
    impl elastos_runtime::provider::Provider for PreviewFetch {
        async fn handle(
            &self,
            _: elastos_runtime::provider::ResourceRequest,
        ) -> Result<
            elastos_runtime::provider::ResourceResponse,
            elastos_runtime::provider::ProviderError,
        > {
            Err(elastos_runtime::provider::ProviderError::Provider(
                "preview fetch uses the raw content protocol".into(),
            ))
        }

        fn schemes(&self) -> Vec<&'static str> {
            Vec::new()
        }

        fn name(&self) -> &'static str {
            "preview-fetch-probe"
        }

        async fn send_raw(
            &self,
            _: &serde_json::Value,
        ) -> Result<serde_json::Value, elastos_runtime::provider::ProviderError> {
            self.0.store(true, std::sync::atomic::Ordering::SeqCst);
            Err(elastos_runtime::provider::ProviderError::NotFound(
                "preview content fetched".into(),
            ))
        }
    }

    #[tokio::test]
    async fn a_foreign_share_cid_is_refused_before_preview_content_is_fetched() {
        use elastos_runtime::provider::ProviderRegistry;
        use std::sync::Arc;

        let fetched = Arc::new(PreviewFetch(std::sync::atomic::AtomicBool::new(false)));
        let registry = ProviderRegistry::new();
        registry
            .register_sub_provider("content", fetched.clone())
            .await
            .unwrap();
        let foreign = "QmYwAPJzv5CZsnAzt8auVZRnGawJ2tPdQZysTmvyM5KqgA";
        let error = super::materialize_admitted_share_preview(
            &registry,
            &elastos_server::shares::ShareCatalog::default(),
            foreign,
        )
        .await
        .unwrap_err();
        assert!(
            !fetched.0.load(std::sync::atomic::Ordering::SeqCst),
            "preview content was fetched for {foreign}: {error}"
        );
        assert!(error.to_string().contains("bundle_cid_invalid"), "{error}");

        let lab = "bafybeibc5wcwbtdmjt7qbwbi2rfqvfcfzumivqsoct2ekdqeec2yodqy7q";
        let error = super::materialize_admitted_share_preview(
            &registry,
            &elastos_server::shares::ShareCatalog::default(),
            lab,
        )
        .await
        .unwrap_err();
        assert!(
            fetched.0.load(std::sync::atomic::Ordering::SeqCst),
            "a Lab CID still fetches its preview: {error}"
        );
        assert!(!error.to_string().contains("bundle_cid_invalid"), "{error}");
    }
}
