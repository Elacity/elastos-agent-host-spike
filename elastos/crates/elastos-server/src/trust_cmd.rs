use clap::Subcommand;
use std::io::{Read as _, Write as _};
use std::path::PathBuf;

use elastos_runtime::signature::{
    generate_keypair, hash_content, sign_capsule, SignatureVerifier, SigningKey,
};

#[derive(Subcommand)]
pub enum KeysCommand {
    #[command(about = say!("cli.generate_a_new_signing_keypair"))]
    Generate {
        #[arg(help = say!("cli.output_directory_for_keys_creates_private_key"))]
        #[arg(short, long, default_value = ".")]
        output: PathBuf,
    },
    #[command(about = say!("cli.print_the_stable_p2p_node_id_derived_from"))]
    NodeId,
    #[command(about = say!("cli.open_the_publisher_key_in_this_homes_elastos"))]
    Publisher,
}

pub fn run_keys(keys_cmd: KeysCommand) -> anyhow::Result<()> {
    match keys_cmd {
        KeysCommand::Generate { output } => {
            let (signing_key, verifying_key) = generate_keypair();

            std::fs::create_dir_all(&output)?;

            let private_path = output.join("private.key");
            let public_path = output.join("public.key");
            // Nobody can sign with a key again once its file is replaced.
            for path in [&private_path, &public_path] {
                anyhow::ensure!(
                    path.symlink_metadata()
                        .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound),
                    say!("cli.path_is_there_already_so_no_new_key_was_made"),
                    path = path.display()
                );
            }
            let private_hex = hex::encode(signing_key.to_bytes());
            std::fs::File::create_new(&private_path)?.write_all(private_hex.as_bytes())?;

            let public_hex = hex::encode(verifying_key.as_bytes());
            std::fs::File::create_new(&public_path)?.write_all(public_hex.as_bytes())?;

            tell!("cli.generated_new_keypair");
            tell!(
                "cli.private_key_private_path",
                private_path = private_path.display()
            );
            tell!(
                "cli.public_key_public_path",
                public_path = public_path.display()
            );
            tell!(
                "cli.public_key_for_sharing_public_hex",
                public_hex = public_hex
            );
        }
        KeysCommand::NodeId => {
            let data_dir = elastos_server::sources::default_data_dir();
            let did = elastos_identity::runtime_did(&data_dir)?;
            println!("{}", did);
        }
        KeysCommand::Publisher => {
            crate::security_cmd::ask_for_signing_keys_here();
            elastos_server::publisher_key::print_publisher_key(
                &elastos_server::publisher_key::publisher_key_data_dir()?,
            )?;
        }
    }

    Ok(())
}

pub fn run_sign_bundle(folder: PathBuf, out: Option<PathBuf>) -> anyhow::Result<()> {
    let data_dir = elastos_server::publisher_key::publisher_key_data_dir()?;
    crate::security_cmd::ask_for_signing_keys_here();
    let signed = elastos_server::publisher_key::sign_bundle(&data_dir, &folder, out.as_deref())?;
    println!(
        "{}",
        elastos_server::publisher_key::sign_bundle_json(&signed)?
    );
    eprintln!(
        "{}",
        elastos_server::words::again(elastos_server::publisher_key::SIGN_BUNDLE_LINE)
    );
    if signed.record_inside {
        eprintln!(
            "{}",
            elastos_server::words::again(elastos_server::publisher_key::RECORD_INSIDE_LINE)
        );
    }
    Ok(())
}

pub fn run_sign(path: PathBuf, key: PathBuf) -> anyhow::Result<()> {
    let key_hex = std::fs::read_to_string(&key)?;
    let key_bytes = hex::decode(key_hex.trim())
        .map_err(|e| anyhow::anyhow!(say!("cli.invalid_key_format_value"), value = e))?;
    let key_array: [u8; 32] = key_bytes
        .try_into()
        .map_err(|_| anyhow::anyhow!(say!("cli.key_must_be_32_bytes")))?;
    let signing_key = SigningKey::from_bytes(&key_array);

    let manifest_path = path.join("capsule.json");
    let manifest_data = elastos_common::capsule_manifest_file::read(&manifest_path)?;
    let mut manifest: elastos_common::CapsuleManifest = serde_json::from_slice(&manifest_data)?;
    manifest
        .validate()
        .map_err(|e| anyhow::anyhow!(say!("cli.invalid_manifest_value"), value = e))?;
    if manifest.has_pinned_requirements() {
        anyhow::bail!(say!("cli.pinned_requirements_need_signed_bundle"));
    }

    let entrypoint_path = path.join(&manifest.entrypoint);
    let content = std::fs::read(&entrypoint_path)?;
    let content_hash = hash_content(&content);

    sign_capsule(&signing_key, &mut manifest, &content_hash)?;

    let updated_manifest = serde_json::to_string_pretty(&manifest)?;
    std::fs::write(&manifest_path, &updated_manifest)?;

    tell!(
        "cli.signed_capsule_name_at_path",
        name = manifest.name,
        path = path.display()
    );
    tell!("cli.signature_added_to_capsule_json");

    Ok(())
}

pub async fn run_verify(
    path: Option<PathBuf>,
    public_key: Option<PathBuf>,
    cid: Option<String>,
    provenance: Option<String>,
) -> anyhow::Result<()> {
    if let Some(cid_str) = cid {
        run_verify_provenance(cid_str, provenance).await?;
    } else {
        let path = path.expect("path is required by clap when --cid is absent");
        let public_key = public_key.expect("public_key is required by clap when --cid is absent");
        run_verify_capsule(path, public_key)?;
    }

    Ok(())
}

pub async fn run_attest(
    cid: String,
    key: Option<PathBuf>,
    content_digest: Option<String>,
) -> anyhow::Result<()> {
    if !elastos_server::shares::is_valid_cid(&cid) {
        anyhow::bail!(say!("cli.invalid_cid_cid"), cid = cid);
    }

    let content_registry = crate::get_content_registry().await?;
    let signing_key = load_signing_key_or_default(key)?;
    let digest = match content_digest {
        Some(d) => d,
        None => {
            tell!("cli.fetching_share_json_from_cid", cid = cid);
            let share_bytes = elastos_server::content::fetch_bytes_via_provider(
                &content_registry,
                &cid,
                Some("_share.json"),
            )
            .await?;
            let share_meta: serde_json::Value = serde_json::from_slice(&share_bytes)?;
            share_meta["content_digest"]
                .as_str()
                .ok_or_else(|| anyhow::anyhow!(say!("cli.no_content_digest_in_share_json")))?
                .to_string()
        }
    };

    let prov_bytes = elastos_server::shares::create_provenance(&cid, &digest, &signing_key)?;
    let did = elastos_server::crypto::encode_signing_key_did(&signing_key);
    let prov_cid = elastos_server::content::publish_bytes_via_provider(
        &content_registry,
        "provenance.json",
        &prov_bytes,
        None,
        Some(&did),
    )
    .await?;
    tell!("cli.provenance_attestation_published");
    tell!("cli.subject_cid_cid", cid = cid);
    tell!("cli.provenance_cid_prov_cid", prov_cid = prov_cid);
    tell!("cli.builder_did_did", did = did);

    let _changing = elastos_server::shares::lock_share_catalog().await?;
    let mut catalog = elastos_server::shares::load_share_catalog()?;
    let mut updated = false;
    for ch in catalog.channels.values_mut() {
        for entry in &mut ch.history {
            if entry.cid == cid && entry.provenance_cid.is_none() {
                entry.provenance_cid = Some(prov_cid.clone());
                updated = true;
            }
        }
    }
    if updated {
        elastos_server::shares::save_share_catalog(&catalog)?;
        tell!("cli.local_catalog_updated");
    }

    Ok(())
}

pub fn run_sign_payload(domain: String, key: Option<PathBuf>) -> anyhow::Result<()> {
    let mut payload = Vec::new();
    std::io::stdin().read_to_end(&mut payload)?;

    let signing_key = load_signing_key_or_default(key)?;
    let (sig_hex, did) =
        elastos_server::crypto::domain_separated_sign(&signing_key, &domain, &payload);
    println!(
        "{}",
        serde_json::json!({
            "signature": sig_hex,
            "signer_did": did,
        })
    );

    Ok(())
}

fn run_verify_capsule(path: PathBuf, public_key: PathBuf) -> anyhow::Result<()> {
    let key_hex = std::fs::read_to_string(&public_key)?;
    let mut verifier = SignatureVerifier::new();
    verifier.add_trusted_key_hex(key_hex.trim())?;

    let manifest_path = path.join("capsule.json");
    let manifest_data = elastos_common::capsule_manifest_file::read(&manifest_path)?;
    let manifest: elastos_common::CapsuleManifest = serde_json::from_slice(&manifest_data)?;
    manifest
        .validate()
        .map_err(|e| anyhow::anyhow!(say!("cli.invalid_manifest_value"), value = e))?;
    if manifest.has_pinned_requirements() {
        anyhow::bail!(say!("cli.pinned_requirements_need_signed_bundle"));
    }

    if manifest.signature.is_none() {
        tell!("cli.capsule_is_not_signed");
        std::process::exit(1);
    }

    let entrypoint_path = path.join(&manifest.entrypoint);
    let content = std::fs::read(&entrypoint_path)?;
    let content_hash = hash_content(&content);

    match verifier.verify_capsule(&manifest, &content_hash) {
        Ok(Some(_)) => {
            tell!("cli.signature_valid_for_capsule_name", name = manifest.name);
            Ok(())
        }
        Ok(None) => {
            tell!("cli.signature_invalid_key_mismatch_or_tampered");
            std::process::exit(1);
        }
        Err(e) => {
            tell!("cli.verification_error_value", value = e);
            std::process::exit(1);
        }
    }
}

async fn run_verify_provenance(cid_str: String, provenance: Option<String>) -> anyhow::Result<()> {
    if !elastos_server::shares::is_valid_cid(&cid_str) {
        anyhow::bail!(say!("cli.invalid_cid_cid_str"), cid_str = cid_str);
    }

    let prov_cid = match provenance {
        Some(p) => {
            if !elastos_server::shares::is_valid_cid(&p) {
                anyhow::bail!(say!("cli.invalid_provenance_cid_value"), value = p);
            }
            p
        }
        None => find_provenance_cid_for_subject(&cid_str)?,
    };

    tell!("cli.fetching_provenance_prov_cid", prov_cid = prov_cid);
    let content_registry = crate::get_content_registry().await?;
    let prov_bytes =
        elastos_server::content::fetch_bytes_via_provider(&content_registry, &prov_cid, None)
            .await?;
    match elastos_server::shares::verify_provenance(&prov_bytes, &cid_str) {
        Ok(prov) => {
            tell!("cli.provenance_valid");
            tell!(
                "cli.subject_cid_subject_cid",
                subject_cid = prov.payload.subject_cid
            );
            tell!(
                "cli.builder_did_builder_did",
                builder_did = prov.payload.builder_did
            );
            tell!(
                "cli.content_digest_content_digest",
                content_digest = prov.payload.content_digest
            );
            tell!("cli.built_at_built_at", built_at = prov.payload.built_at);
            tell!(
                "cli.tool_tool_version",
                tool_version = prov.payload.tool_version
            );
            Ok(())
        }
        Err(e) => {
            tell!("cli.provenance_invalid_value", value = e);
            std::process::exit(1);
        }
    }
}

fn find_provenance_cid_for_subject(cid_str: &str) -> anyhow::Result<String> {
    let catalog = elastos_server::shares::load_share_catalog()?;
    for channel in catalog.channels.values() {
        for entry in &channel.history {
            if entry.cid == cid_str {
                if let Some(provenance_cid) = entry.provenance_cid.clone() {
                    return Ok(provenance_cid);
                }
            }
        }
    }

    anyhow::bail!(
        say!("cli.no_provenance_found_for_cid_str_use"),
        cid_str = cid_str
    );
}

/// Whether this names the key that signs this person's apps, and it is there.
pub(crate) fn own_publisher_key(file: &std::path::Path) -> bool {
    use elastos_server::publisher_key::{publisher_key_data_dir, publisher_key_path};
    publisher_key_data_dir().is_ok_and(|dir| publisher_key_path(&dir) == file) && file.is_file()
}

pub(crate) fn load_signing_key_or_default(key: Option<PathBuf>) -> anyhow::Result<SigningKey> {
    match key {
        // Home's own keys can be under its lock. Their files are no hex then.
        Some(path) if path == elastos_server::shares::share_signing_key_path() => {
            load_signing_key_or_default(None)
        }
        Some(path) if own_publisher_key(&path) => {
            use elastos_server::publisher_key::{open_publisher_key, publisher_key_data_dir};
            crate::security_cmd::ask_for_signing_keys_here();
            let key = open_publisher_key(&publisher_key_data_dir()?)?;
            Ok(key.signing_key().clone())
        }
        Some(key_path) => {
            let hex_str = std::fs::read_to_string(&key_path).map_err(|e| {
                anyhow::anyhow!(
                    say!("cli.cannot_read_key_file_key_path_value"),
                    key_path = key_path.display(),
                    value = e
                )
            })?;
            let bytes = hex::decode(hex_str.trim()).map_err(|e| {
                anyhow::anyhow!(say!("cli.invalid_hex_in_key_file_value"), value = e)
            })?;
            let arr: [u8; 32] = bytes
                .try_into()
                .map_err(|_| anyhow::anyhow!(say!("cli.invalid_ed25519_key_expected_32_bytes")))?;
            Ok(SigningKey::from_bytes(&arr))
        }
        None => {
            crate::security_cmd::ask_for_signing_keys_here();
            elastos_server::shares::load_or_create_share_key()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{run_keys, run_sign, run_verify_capsule, KeysCommand};
    use elastos_runtime::signature::generate_keypair;

    /// Only the first run makes a key in a folder. What is there stays as it is.
    #[test]
    fn a_new_key_never_replaces_one_that_is_there() {
        let dir = tempfile::tempdir().unwrap();
        let keys = dir.path().join("keys");
        let files = ["private.key", "public.key"].map(|name| keys.join(name));
        let generate = || {
            run_keys(KeysCommand::Generate {
                output: keys.clone(),
            })
        };
        let read = || files.each_ref().map(|file| std::fs::read(file).ok());
        generate().unwrap();
        let first = read();
        assert!(first.iter().all(|file| file.is_some()));
        assert!(generate().is_err());
        assert_eq!(read(), first);
        // One of the two is enough to refuse, and no second file appears.
        for file in &files {
            let kept = std::fs::read(file).unwrap();
            std::fs::remove_file(file).unwrap();
            let before = read();
            let error = generate().unwrap_err().to_string();
            assert!(error.contains("is there already"), "{error}");
            assert_eq!(read(), before);
            std::fs::write(file, kept).unwrap();
        }
    }

    #[test]
    fn sign_and_verify_refuse_a_pinned_manifest() {
        let dir = tempfile::tempdir().unwrap();
        let capsule = dir.path().join("pinned");
        std::fs::create_dir(&capsule).unwrap();
        let manifest = r#"{"schema":"elastos.capsule/v1","name":"pinned-fixture","version":"0.1.0","role":"app","type":"wasm","entrypoint":"app.wasm","requires":[{"name":"viewer","kind":"capsule","cid":"bafybeicesjf2ejdmnav65ijpbr3qq2blx4ldp6c5tdtczmv5bwim3ndbsy"}]}"#;
        std::fs::write(capsule.join("capsule.json"), manifest).unwrap();
        std::fs::write(capsule.join("app.wasm"), b"wasm").unwrap();
        let (signing, verifying) = generate_keypair();
        let private = dir.path().join("private.key");
        let public = dir.path().join("public.key");
        std::fs::write(&private, hex::encode(signing.to_bytes())).unwrap();
        std::fs::write(&public, hex::encode(verifying.as_bytes())).unwrap();

        let error = run_sign(capsule.clone(), private).unwrap_err();
        let text = format!("{error:#}");
        assert!(text.contains("sign-bundle"), "{text}");
        assert_eq!(
            std::fs::read_to_string(capsule.join("capsule.json")).unwrap(),
            manifest
        );

        let error = run_verify_capsule(capsule, public).unwrap_err();
        let text = format!("{error:#}");
        assert!(text.contains("sign-bundle"), "{text}");
    }
}
