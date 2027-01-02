use anyhow::Context;
use elastos_common::localhost::{publisher_publish_state_path, publisher_root_path};
use elastos_common::CapsuleManifest;
use elastos_server::api::capsule_source;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

const HOME_PUBLISH_CAPSULES: &[&str] = &[
    "localhost-provider",
    "did-provider",
    "chain-provider",
    "net-provider",
    "exit-provider",
    "browser-engine-adapter",
    "webspace-provider",
    "wallet-provider",
    "object-provider",
    "ipfs-provider",
    "home-cli",
    "home-desk",
    "home",
    "system",
    "people",
    "wallet-walletconnect",
    "wallet",
    "browser",
    "documents",
    "helper",
    "library",
    "marketplace",
    "archive-manager",
    "file-viewer",
    "media-viewer",
    "gba-emulator",
    "gba-nonogram",
    "inbox",
    "chat-room",
    "assistant",
    "agent-host",
    "model-provider",
    "creator",
    "elacity-player",
    "elacity-reader",
];
const RETIRED_PRODUCT_CAPSULES: &[&str] = &[
    "agent",
    "chat",
    "home-agent",
    "home-gui",
    "wallet-metamask",
    "wallet-unisat",
];
pub(crate) use crate::sources::source_discovery_uri;
use crate::sources::ALLOWED_RELEASE_CHANNELS;

fn validate_release_channel(channel: &str) -> anyhow::Result<()> {
    if ALLOWED_RELEASE_CHANNELS.contains(&channel) {
        Ok(())
    } else {
        anyhow::bail!(
            say!("cli.unsupported_release_channel_channel_allowed"),
            channel = channel,
            allowed_release_channels = ALLOWED_RELEASE_CHANNELS.join(", ")
        );
    }
}

#[derive(Debug, Clone)]
pub(crate) struct PublishReleaseOptions {
    pub(crate) version: String,
    pub(crate) channel: String,
    pub(crate) profile: String,
    pub(crate) skip_build: bool,
    pub(crate) skip_rootfs: bool,
    pub(crate) cross: Option<String>,
    pub(crate) capsules: Vec<String>,
    pub(crate) platform_inputs: Vec<String>,
    pub(crate) preview_platform: Option<String>,
    pub(crate) prepare_only: Option<PathBuf>,
    pub(crate) signed_publication: Option<PathBuf>,
    pub(crate) publisher_did: Option<String>,
    pub(crate) allow_signer_rotation: bool,
    pub(crate) dry_run: bool,
    pub(crate) preflight_only: bool,
    pub(crate) public_url: bool,
    pub(crate) public_with_sudo: bool,
    pub(crate) gateway_addr: String,
    pub(crate) public_timeout: u64,
    pub(crate) ipfs_provider_bin: Option<PathBuf>,
}

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
struct PublishState {
    #[serde(default)]
    publisher_did: Option<String>,
    #[serde(default)]
    last_release_cid: Option<String>,
    #[serde(default)]
    last_head_cid: Option<String>,
    #[serde(default)]
    last_version: Option<String>,
    #[serde(default)]
    last_published_at: Option<u64>,
}

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
struct ReleaseLedger {
    #[serde(default = "default_release_ledger_schema")]
    schema: String,
    #[serde(default)]
    entries: Vec<ReleaseLedgerEntry>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct ReleaseLedgerEntry {
    version: String,
    channel: String,
    release_cid: String,
    #[serde(default)]
    release_object_cid: Option<String>,
    head_cid: String,
    published_at: u64,
    signer_did: String,
    selected_capsules: Vec<String>,
    platforms: BTreeMap<String, ReleaseLedgerPlatform>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct ReleaseLedgerPlatform {
    binary_cid: String,
    components_cid: String,
    capsules: BTreeMap<String, String>,
}

#[derive(Debug, serde::Deserialize)]
struct ReleaseEnvelope {
    payload: ReleasePayload,
    signer_did: String,
}

#[derive(Debug, serde::Deserialize)]
struct ReleasePayload {
    channel: String,
    version: String,
    released_at: u64,
    platforms: BTreeMap<String, ReleasePlatformEnvelope>,
}

#[derive(Debug, serde::Deserialize)]
struct ReleasePlatformEnvelope {
    binary: ReleaseArtifactRef,
    components: ReleaseArtifactRef,
}

#[derive(Debug, serde::Deserialize)]
struct ReleaseArtifactRef {
    cid: String,
}

#[derive(Debug, serde::Deserialize)]
struct ReleaseHeadEnvelope {
    payload: ReleaseHeadPayload,
}

#[derive(Debug, serde::Deserialize)]
struct ReleaseHeadPayload {
    latest_release_cid: String,
    #[serde(default)]
    release_object_cid: Option<String>,
}

pub(crate) async fn run_publish_release(mut options: PublishReleaseOptions) -> anyhow::Result<()> {
    #[cfg(windows)]
    Err::<(), _>(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "release publication custody is unsupported on Windows",
    ))?;
    let workspace_root = workspace_root();
    validate_prepare_options(&options)?;
    validate_platform_input_options(&options)?;
    if options.signed_publication.is_some() {
        return run_signed_publication(options, &workspace_root).await;
    }
    if options.prepare_only.is_none() && !options.dry_run && !options.preflight_only {
        anyhow::bail!(say!("cli.publish_the_separately_signed_set_with_signed"));
    }
    if !options.platform_inputs.is_empty() {
        let caller_dir =
            std::env::current_dir().context(say!("cli.failed_to_resolve_the_caller_directory"))?;
        resolve_platform_input_paths(&mut options.platform_inputs, &caller_dir)?;
        if let Some(output) = &mut options.prepare_only {
            *output = caller_dir.join(&*output);
        }
    }
    let (available_capsules, selected_capsules) = if options.platform_inputs.is_empty() {
        let manifests = load_capsule_manifests(&workspace_root)?;
        let available = manifests.keys().cloned().collect::<Vec<_>>();
        let selected = select_capsules(&options.profile, &options.capsules, &manifests)?;
        (available, selected)
    } else {
        // The admitted inputs own the complete native Home component inventory.
        (Vec::new(), Vec::new())
    };
    validate_publish_inputs(&options, &workspace_root, &selected_capsules)?;
    let data_dir = elastos_server::sources::default_data_dir();
    let state_path = publish_state_path(&data_dir);
    let previous_state = load_publish_state(&state_path)?;

    if options.dry_run {
        print_publish_plan(
            &options,
            &state_path,
            &previous_state,
            &available_capsules,
            &selected_capsules,
        );
        return Ok(());
    }

    let preflight = run_publish_preflight(&options, &workspace_root, &selected_capsules)?;
    if options.preflight_only {
        print_preflight_report(&options, &preflight);
        return Ok(());
    }

    if let Some(output) = &options.prepare_only {
        if output.exists() || output.symlink_metadata().is_ok() {
            anyhow::bail!(say!("cli.unsigned_signing_input_output_already_exists"));
        }
        let mut command = Command::new("bash");
        command
            .arg(workspace_root.join("scripts/publish-release.sh"))
            .arg("--version")
            .arg(&options.version)
            .arg("--channel")
            .arg(&options.channel)
            .arg("--prepare-only")
            .arg(output)
            .arg("--publisher-did")
            .arg(
                options
                    .publisher_did
                    .as_deref()
                    .context(say!("cli.public_signer_did_required"))?,
            )
            .env("ELASTOS_PUBLISH_STATE_DIR", publish_state_dir(&data_dir))
            .current_dir(&workspace_root);
        append_publish_selection_args(&mut command, &options, &selected_capsules);
        if let Some(provider) = &options.ipfs_provider_bin {
            command.arg("--ipfs-provider-bin").arg(provider);
        }
        let status = command
            .status()
            .context(say!("cli.failed_to_prepare_unsigned_signing_input"))?;
        if !status.success() {
            anyhow::bail!(
                say!("cli.unsigned_signing_input_preparation_exited"),
                status = status
            );
        }
        return Ok(());
    }

    anyhow::bail!(say!("cli.the_custodian_tool_owns_release_signing"))
}

async fn run_signed_publication(
    options: PublishReleaseOptions,
    workspace_root: &Path,
) -> anyhow::Result<()> {
    use elastos_server::release_publication::Publication;

    validate_release_channel(&options.channel)?;
    let caller_dir = std::env::current_dir()?;
    let input = caller_dir.join(
        options
            .signed_publication
            .as_ref()
            .context(say!("cli.signed_publication_required"))?,
    );
    let signer = options
        .publisher_did
        .as_deref()
        .context(say!("cli.public_signer_did_required"))?;
    let publication = Publication::open_flat(&input, signer)?;
    anyhow::ensure!(
        publication.version() == options.version && publication.channel() == options.channel,
        say!("cli.the_signed_set_differs_from_the_requested")
    );
    let data_dir = elastos_server::sources::default_data_dir();
    let state_path = publish_state_path(&data_dir);
    let previous = load_publish_state(&state_path)?;
    let needs_confirmation =
        publication_pin_change(&previous, signer, options.allow_signer_rotation)?;
    validate_publication_chain(
        &previous,
        publication.head_bytes(),
        publication.release_bytes(),
        publication.release_cid(),
    )?;
    if options.dry_run {
        tell!(
            "cli.frozen_signed_publication_version_on_channel",
            version = options.version,
            channel = options.channel,
            signer = signer
        );
        tell!(
            "cli.artifacts_admitted_artifacts_cid_import_and",
            artifacts = publication.artifacts().len()
        );
        if needs_confirmation {
            tell!("cli.the_complete_public_did_must_be_confirmed");
        }
        return Ok(());
    }
    let provider = options
        .ipfs_provider_bin
        .clone()
        .or_else(|| find_ipfs_provider_binary(workspace_root))
        .context(say!("cli.a_qualified_ipfs_provider_binary_is_required"))?;
    anyhow::ensure!(
        is_executable_file(&provider),
        "ipfs-provider must be an executable file"
    );
    let script = workspace_root.join("scripts/publish-release.sh");
    anyhow::ensure!(
        script.is_file(),
        say!("cli.the_publication_helper_is_required")
    );
    if options.preflight_only {
        tell!("cli.frozen_signed_publication_admission_and");
        return Ok(());
    }
    if needs_confirmation {
        use std::io::Write;
        print!(
            "{}",
            said!(
                "cli.change_the_saved_release_signer_to_signer",
                signer = signer
            )
        );
        std::io::stdout().flush()?;
        confirm_publication_pin(signer, &mut std::io::stdin().lock())?;
    }

    // Candidate files are read only through held descriptors. The separate
    // publication host executes its provider against this verified snapshot.
    std::fs::create_dir_all(&data_dir)?;
    let data_dir = data_dir.canonicalize()?;
    let budget = publication_storage_budget(&publication)?;
    let scratch = tempfile::Builder::new()
        .prefix(".release-import-")
        .tempdir_in(&data_dir)?;
    let mut preflight = PublicationProvider::start(&provider, &data_dir, scratch.path()).await?;
    let imported: anyhow::Result<_> = async {
        preflight
            .request(serde_json::json!({"op":"runtime_prepare_backend"}))
            .await?;
        preflight
            .check_capacity(&data_dir, budget.repo_bytes, budget.local_bytes)
            .await?;
        let snapshot = scratch.path().join("snapshot");
        publication.snapshot_into(&snapshot)?;
        let frozen = Publication::open_published(&snapshot, signer)?;
        for artifact in frozen.artifacts() {
            let actual = preflight
                .import_file(&snapshot.join("artifacts").join(&artifact.name))
                .await?;
            if actual != artifact.cid && cid::Cid::try_from(artifact.cid.as_str())?.codec() == 0x55
            {
                // The catalogue's signed pin is a raw block. The existing provider
                // imports files as UnixFS; publish the bounded raw block through
                // that provider's own local Kubo endpoint as well.
                anyhow::ensure!(
                    artifact.size <= 2 * 1024 * 1024,
                    say!("cli.raw_publication_block_exceeds_its_bounded")
                );
                let bytes = frozen.read_verified_artifact(&artifact.name)?;
                let raw = preflight.import_raw_block(&artifact.name, bytes).await?;
                require_import_cid(&raw, &artifact.cid)?;
            } else {
                require_import_cid(&actual, &artifact.cid)?;
            }
        }
        let release_cid = preflight
            .import_file(&snapshot.join("release.json"))
            .await?;
        require_import_cid(&release_cid, publication.release_cid())?;
        let head_cid = preflight
            .import_file(&snapshot.join("release-head.json"))
            .await?;
        elastos_server::update::verify_release_metadata_cid(&head_cid, publication.head_bytes())?;
        Ok((snapshot, release_cid, head_cid))
    }
    .await;
    let finished = preflight.finish().await;
    if finished.is_err() {
        let _ = preflight.child.kill().await;
    }
    let (snapshot, release_cid, head_cid) = imported?;
    finished?;
    let state = PublishState {
        publisher_did: Some(signer.to_owned()),
        last_release_cid: Some(release_cid.clone()),
        last_head_cid: Some(head_cid.clone()),
        last_version: Some(options.version.clone()),
        last_published_at: Some(now_unix()?),
    };
    let state_file = scratch.path().join("publish-state.json");
    std::fs::write(&state_file, serde_json::to_vec_pretty(&state)?)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&state_file, std::fs::Permissions::from_mode(0o600))?;
    }
    let checked = Publication::open_published(&snapshot, signer)?;
    anyhow::ensure!(
        checked.head_bytes() == publication.head_bytes()
            && checked.release_bytes() == publication.release_bytes(),
        say!("cli.frozen_metadata_changed_during_import")
    );
    let status = Command::new("bash")
        .arg("-c")
        .arg("source \"$1\"; export_release_publication \"$2\" \"$3/release-head.json\" \"$3/release.json\" \"$3/install.sh\" \"$3/artifacts\" \"$4\"")
        .arg("publish-signed-set")
        .arg(&script)
        .arg(publish_state_dir(&data_dir))
        .arg(&snapshot)
        .arg(&state_file)
        .current_dir(workspace_root)
        .status().context(say!("cli.failed_to_commit_the_frozen_publication"))?;
    anyhow::ensure!(
        status.success(),
        say!("cli.frozen_publication_promotion_failed_inspect")
    );

    // The public pin and CID receipt are part of the head-last publication
    // transaction. The ledger is derived, retryable work after commit.
    let entry = build_release_ledger_entry(&snapshot, &release_cid, &head_cid, &[])?;
    let ledger_path = release_ledger_path(&data_dir);
    let mut ledger = load_release_ledger(&ledger_path)?;
    let earlier = ledger
        .entries
        .iter()
        .rev()
        .find(|item| item.channel == entry.channel && item.head_cid != entry.head_cid)
        .cloned();
    ledger.upsert(entry.clone());
    save_release_ledger(&ledger_path, &ledger)
        .context(say!("cli.the_signed_set_is_committed_retry_publication"))?;
    print_release_diff_summary(&entry, earlier.as_ref(), &ledger_path);
    tell!("cli.release_published_homes_find_it_when_they");
    Ok(())
}

fn publication_pin_change(
    state: &PublishState,
    candidate: &str,
    allow: bool,
) -> anyhow::Result<bool> {
    validate_public_signer_did(candidate)?;
    let changing = match state.publisher_did.as_deref() {
        Some(previous) => previous != candidate,
        None => state.last_release_cid.is_some() || state.last_head_cid.is_some(),
    };
    anyhow::ensure!(
        !changing || allow,
        say!("cli.saved_public_signer_pin_differs_or_legacy")
    );
    Ok(changing)
}

fn confirm_publication_pin(signer: &str, input: &mut impl std::io::BufRead) -> anyhow::Result<()> {
    let mut answer = String::new();
    let mut bounded = std::io::Read::take(input, 512);
    std::io::BufRead::read_line(&mut bounded, &mut answer)?;
    anyhow::ensure!(
        answer.trim_end_matches(['\r', '\n']) == signer,
        say!("cli.public_signer_change_cancelled_the_saved_pin")
    );
    Ok(())
}

fn validate_publication_chain(
    state: &PublishState,
    head_bytes: &[u8],
    release_bytes: &[u8],
    release_cid: &str,
) -> anyhow::Result<()> {
    let head: serde_json::Value = serde_json::from_slice(head_bytes)?;
    let release: serde_json::Value = serde_json::from_slice(release_bytes)?;
    // Repeating the exact committed release is allowed so the operator can
    // finish derived ledger/gossip work after a transport failure.
    if state.last_release_cid.as_deref() == Some(release_cid) {
        let saved_head = state
            .last_head_cid
            .as_deref()
            .context(say!("cli.committed_release_lacks_its_head_cid_receipt"))?;
        elastos_server::update::verify_release_metadata_cid(saved_head, head_bytes)?;
        return Ok(());
    }
    anyhow::ensure!(
        head["payload"]["prev_head_cid"].as_str() == state.last_head_cid.as_deref(),
        say!("cli.signed_head_does_not_continue_the_saved")
    );
    anyhow::ensure!(
        release["payload"]["prev_release_cid"].as_str() == state.last_release_cid.as_deref(),
        say!("cli.signed_release_does_not_continue_the_saved")
    );
    Ok(())
}

fn require_import_cid(actual: &str, expected: &str) -> anyhow::Result<()> {
    anyhow::ensure!(
        actual == expected,
        say!("cli.imported_cid_differs_from_its_signed")
    );
    Ok(())
}

#[cfg(unix)]
#[cfg(test)]
async fn import_publication_file(provider: &Path, file: &Path) -> anyhow::Result<String> {
    let response = publication_provider_request(
        provider,
        serde_json::json!({"op":"add_path", "path":file, "pin":true}),
    )
    .await?;
    let cid = response["data"]["cid"]
        .as_str()
        .context("IPFS import receipt lacks a CID")?;
    let _ = cid::Cid::try_from(cid).context("IPFS import receipt has an invalid CID")?;
    Ok(cid.to_owned())
}

#[cfg(unix)]
#[cfg(test)]
async fn import_publication_raw_block(
    provider: &Path,
    name: &str,
    bytes: Vec<u8>,
) -> anyhow::Result<String> {
    anyhow::ensure!(
        bytes.len() <= 2 * 1024 * 1024,
        "Raw publication block exceeds its bounded import size"
    );
    let status = publication_provider_request(provider, serde_json::json!({"op":"status"})).await?;
    publication_raw_block_put(status, name, bytes).await
}

async fn publication_raw_block_put(
    status: serde_json::Value,
    name: &str,
    bytes: Vec<u8>,
) -> anyhow::Result<String> {
    anyhow::ensure!(
        bytes.len() <= 2 * 1024 * 1024,
        say!("cli.raw_publication_block_exceeds_its_bounded")
    );
    let endpoint = status["data"]["api_endpoint"]
        .as_str()
        .context(say!("cli.qualified_kubo_api_endpoint_missing"))?;
    let base = elastos_server::local_http::LoopbackHttpBaseUrl::parse(endpoint)?;
    let client = elastos_server::tls_provider::reqwest_loopback_client_builder()
        .timeout(std::time::Duration::from_secs(60))
        .build()?;
    let part = reqwest::multipart::Part::bytes(bytes).file_name(name.to_owned());
    let mut response = client
        .post(base.join("/api/v0/block/put")?)
        .query(&[
            ("cid-codec", "raw"),
            ("mhtype", "sha2-256"),
            ("pin", "true"),
        ])
        .multipart(reqwest::multipart::Form::new().part("file", part))
        .send()
        .await?
        .error_for_status()?;
    let mut receipt_bytes = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        anyhow::ensure!(
            receipt_bytes.len() + chunk.len() <= 64 * 1024,
            say!("cli.raw_block_import_receipt_exceeds_its_bound")
        );
        receipt_bytes.extend_from_slice(&chunk);
    }
    let receipt: serde_json::Value = serde_json::from_slice(&receipt_bytes)?;
    Ok(receipt["Key"]
        .as_str()
        .context(say!("cli.raw_block_import_receipt_lacks_its_cid"))?
        .to_owned())
}

#[cfg(unix)]
#[cfg(test)]
async fn publication_provider_request(
    provider: &Path,
    operation: serde_json::Value,
) -> anyhow::Result<serde_json::Value> {
    use tokio::io::AsyncWriteExt;
    let mut child = tokio::process::Command::new(provider)
        .env(
            "ELASTOS_DATA_DIR",
            elastos_server::sources::default_data_dir(),
        )
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .context("Cannot start the qualified IPFS import provider")?;
    let request = format!("{{\"op\":\"init\",\"config\":{{}}}}\n{operation}\n");
    let mut input = child.stdin.take().context("Provider stdin missing")?;
    input.write_all(request.as_bytes()).await?;
    input.shutdown().await?;
    drop(input);
    let output = tokio::time::timeout(
        std::time::Duration::from_secs(300),
        child.wait_with_output(),
    )
    .await
    .context("IPFS import exceeded its five-minute limit")??;
    anyhow::ensure!(output.status.success(), "IPFS provider import failed");
    let last = output
        .stdout
        .split(|byte| *byte == b'\n')
        .rev()
        .find(|line| !line.is_empty())
        .context("IPFS provider returned no import receipt")?;
    let response: serde_json::Value = serde_json::from_slice(last)?;
    anyhow::ensure!(
        response["status"].as_str() == Some("ok"),
        "IPFS provider refused import"
    );
    Ok(response)
}

struct PublicationProvider {
    child: tokio::process::Child,
    input: tokio::process::ChildStdin,
    output: tokio::io::BufReader<tokio::process::ChildStdout>,
}

impl PublicationProvider {
    /// `import` is the verified snapshot folder. The provider may read it and
    /// write its own store; the rest of the Home stays closed to it.
    #[cfg(unix)]
    async fn start(provider: &Path, data_dir: &Path, import: &Path) -> anyhow::Result<Self> {
        let prepared = elastos_server::setup::verify_installed_component_start(
            data_dir,
            "ipfs-provider",
            provider,
        )?;
        prepared.signed_checksum()?;
        let plan = elastos_runtime::provider::FencePlan::ipfs_import(
            data_dir.to_path_buf(),
            import.to_path_buf(),
        )
        .map_err(anyhow::Error::msg)?;
        let mut command = tokio::process::Command::from(prepared.confined_command(plan)?);
        command
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true);
        let mut child = command
            .spawn()
            .context(say!("cli.cannot_start_the_qualified_ipfs_publication"))?;
        let input = child
            .stdin
            .take()
            .context(say!("cli.model_provider_stdin_missing"))?;
        let output = tokio::io::BufReader::new(
            child
                .stdout
                .take()
                .context(say!("cli.model_provider_stdout_missing"))?,
        );
        let mut session = Self {
            child,
            input,
            output,
        };
        if let Err(error) = session
            .request(serde_json::json!({"op":"init","config":{}}))
            .await
        {
            let _ = session.child.kill().await;
            return Err(error);
        }
        Ok(session)
    }

    #[cfg(windows)]
    async fn start(_provider: &Path, _data_dir: &Path, _import: &Path) -> anyhow::Result<Self> {
        anyhow::bail!("publication is refused: Windows has no confined provider launcher")
    }

    async fn request(&mut self, request: serde_json::Value) -> anyhow::Result<serde_json::Value> {
        use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt};
        let operation = async {
            let line = format!("{request}\n");
            self.input.write_all(line.as_bytes()).await?;
            let mut response = Vec::new();
            (&mut self.output)
                .take(64 * 1024 + 1)
                .read_until(b'\n', &mut response)
                .await?;
            anyhow::ensure!(
                !response.is_empty() && response.len() <= 64 * 1024 && response.ends_with(b"\n"),
                say!("cli.model_provider_response_exceeds_its_bound_or")
            );
            let value: serde_json::Value = serde_json::from_slice(&response)?;
            anyhow::ensure!(
                value["status"] == "ok",
                say!("cli.qualified_model_provider_refused_readiness")
            );
            Ok(value)
        };
        tokio::time::timeout(std::time::Duration::from_secs(300), operation)
            .await
            .context(say!("cli.model_provider_readiness_exceeded_five"))?
    }

    async fn import_file(&mut self, file: &Path) -> anyhow::Result<String> {
        let response = self
            .request(serde_json::json!({"op":"add_path", "path":file, "pin":true}))
            .await?;
        let cid = response["data"]["cid"]
            .as_str()
            .context(say!("cli.ipfs_import_receipt_lacks_a_cid"))?;
        cid::Cid::try_from(cid).context(say!("cli.ipfs_import_receipt_has_an_invalid_cid"))?;
        Ok(cid.to_owned())
    }

    async fn import_raw_block(&mut self, name: &str, bytes: Vec<u8>) -> anyhow::Result<String> {
        let status = self.request(serde_json::json!({"op":"status"})).await?;
        publication_raw_block_put(status, name, bytes).await
    }

    async fn check_capacity(
        &mut self,
        data_dir: &Path,
        repo_bytes: u64,
        local_bytes: u64,
    ) -> anyhow::Result<elastos_server::local_http::LoopbackHttpBaseUrl> {
        // The private provider probe validates the actual API repository, its
        // pinned datastore layout and all datastore volumes. Bind that probe
        // to the selected Runtime repository before using its free-space data.
        let status = self.request(serde_json::json!({"op":"status"})).await?;
        let endpoint = status["data"]["api_endpoint"]
            .as_str()
            .context(say!("cli.model_repository_api_endpoint_missing"))?;
        let base = elastos_server::local_http::LoopbackHttpBaseUrl::parse(endpoint)?;
        let client = elastos_server::tls_provider::reqwest_loopback_client_builder()
            .timeout(std::time::Duration::from_secs(10))
            .build()?;
        let mut response = client
            .post(base.join("/api/v0/repo/stat")?)
            .send()
            .await?
            .error_for_status()?;
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await? {
            anyhow::ensure!(
                bytes.len() + chunk.len() <= 64 * 1024,
                say!("cli.model_repository_status_exceeds_its_bound")
            );
            bytes.extend_from_slice(&chunk);
        }
        let repo_status: serde_json::Value = serde_json::from_slice(&bytes)?;
        let repo = data_dir.join("ipfs-repo");
        require_selected_repository(&repo_status, &repo)?;
        // The existing private probe admits up to 64 GiB per request. Larger
        // publication reservations use the same observed volume and capacity;
        // the publisher checks their entire budget below without truncation.
        let probe_bytes = repo_bytes.clamp(1, 64 * 1024 * 1024 * 1024);
        let observation = self
            .request(
                serde_json::json!({"op":"runtime_check_capacity","required_bytes":probe_bytes}),
            )
            .await?;
        let local = storage_observation(data_dir)?;
        let selected = storage_observation(&repo)?;
        validate_publication_capacity(
            &observation["data"],
            probe_bytes,
            selected,
            local,
            repo_bytes,
            local_bytes,
        )?;
        Ok(base)
    }

    async fn finish(&mut self) -> anyhow::Result<()> {
        use tokio::io::AsyncWriteExt;
        self.request(serde_json::json!({"op":"shutdown"})).await?;
        self.input.shutdown().await?;
        let status = tokio::time::timeout(std::time::Duration::from_secs(5), self.child.wait())
            .await
            .context(say!("cli.model_import_provider_did_not_exit"))??;
        anyhow::ensure!(
            status.success(),
            say!("cli.model_import_provider_exit_failed")
        );
        Ok(())
    }
}

struct PublicationStorageBudget {
    local_bytes: u64,
    repo_bytes: u64,
}

fn publication_storage_budget(
    publication: &elastos_server::release_publication::Publication,
) -> anyhow::Result<PublicationStorageBudget> {
    let metadata = (publication.head_bytes().len()
        + publication.release_bytes().len()
        + publication.installer_bytes().len()) as u64;
    let files = publication
        .artifacts()
        .iter()
        .try_fold(metadata, |total, artifact| {
            total
                .checked_add(artifact.size)
                .context(say!("cli.publication_storage_budget_overflow"))
        })?;
    storage_budget(files, publication.artifacts().len() + 3)
}

fn storage_budget(files: u64, count: usize) -> anyhow::Result<PublicationStorageBudget> {
    // Two full local copies (immutable snapshot and promotion stage), two
    // payload budgets for UnixFS file blocks and filesystem overhead. One MiB
    // per file covers control files,
    // allocation rounding and publication bookkeeping. Existing pins may make
    // the real write smaller; preflight reserves a cold repository.
    let overhead = u64::try_from(count)?
        .checked_mul(1024 * 1024)
        .context(say!("cli.publication_storage_budget_overflow"))?;
    let twice = files
        .checked_mul(2)
        .context(say!("cli.publication_storage_budget_overflow"))?;
    Ok(PublicationStorageBudget {
        local_bytes: twice
            .checked_add(overhead)
            .context(say!("cli.publication_storage_budget_overflow"))?,
        repo_bytes: twice
            .checked_add(overhead)
            .context(say!("cli.publication_storage_budget_overflow"))?,
    })
}

#[derive(Clone, Copy)]
struct StorageObservation {
    volume: u64,
    capacity: u64,
    free: u64,
}

#[cfg(unix)]
fn storage_observation(path: &Path) -> anyhow::Result<StorageObservation> {
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    let directory = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(path)?;
    let metadata = directory.metadata()?;
    anyhow::ensure!(
        metadata.is_dir()
            && metadata.uid() == unsafe { libc::geteuid() }
            && metadata.mode() & 0o022 == 0,
        say!("cli.publication_storage_directory_must_be_owned")
    );
    let mut stats = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    anyhow::ensure!(
        unsafe { libc::fstatvfs(directory.as_raw_fd(), stats.as_mut_ptr()) } == 0,
        say!("cli.publication_storage_observation_failed")
    );
    let stats = unsafe { stats.assume_init() };
    let capacity = u64::try_from(u128::from(stats.f_blocks) * u128::from(stats.f_frsize))?;
    let free = u64::try_from(u128::from(stats.f_bavail) * u128::from(stats.f_frsize))?;
    anyhow::ensure!(
        capacity > 0
            && free <= capacity
            && stats.f_frsize > 0
            && stats.f_flag & libc::ST_RDONLY == 0,
        say!("cli.publication_storage_observation_refused")
    );
    Ok(StorageObservation {
        volume: metadata.dev(),
        capacity,
        free,
    })
}

#[cfg(windows)]
fn storage_observation(_path: &Path) -> anyhow::Result<StorageObservation> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "publication volume custody is unsupported on Windows",
    )
    .into())
}

fn require_selected_repository(value: &serde_json::Value, repo: &Path) -> anyhow::Result<()> {
    anyhow::ensure!(
        value["RepoPath"].as_str() == repo.to_str() && value["RepoSize"].as_u64().is_some(),
        say!("cli.model_api_repository_differs_from_the")
    );
    Ok(())
}

fn validate_publication_capacity(
    value: &serde_json::Value,
    probe_bytes: u64,
    repo: StorageObservation,
    local: StorageObservation,
    repo_bytes: u64,
    local_bytes: u64,
) -> anyhow::Result<()> {
    let fields = value
        .as_object()
        .context(say!("cli.publication_capacity_response_required"))?;
    anyhow::ensure!(
        fields.len() == 4
            && fields.keys().all(|key| matches!(
                key.as_str(),
                "volume_id" | "capacity_bytes" | "available_bytes" | "required_bytes"
            )),
        say!("cli.publication_capacity_fields_refused")
    );
    let free = value["available_bytes"]
        .as_u64()
        .context(say!("cli.publication_capacity_free_bytes_required"))?;
    anyhow::ensure!(
        repo.volume > 0
            && value["volume_id"].as_u64() == Some(repo.volume)
            && value["capacity_bytes"].as_u64() == Some(repo.capacity)
            && value["required_bytes"].as_u64() == Some(probe_bytes)
            && free <= repo.capacity,
        say!("cli.publication_capacity_differs_from_the")
    );
    let repo_free = free.min(repo.free);
    let shared = repo.volume == local.volume;
    anyhow::ensure!(
        !shared || repo.capacity == local.capacity,
        say!("cli.publication_volume_observations_disagree")
    );
    let required = u128::from(repo_bytes) + if shared { u128::from(local_bytes) } else { 0 };
    anyhow::ensure!(
        u128::from(repo_free.min(if shared { local.free } else { repo_free })) >= required,
        say!("cli.publication_writes_need_more_free_space_than")
    );
    if !shared {
        anyhow::ensure!(
            local.capacity > 0
                && local.free <= local.capacity
                && u128::from(local.free) >= u128::from(local_bytes),
            say!("cli.publication_local_copies_need_more_free_space")
        );
    }
    Ok(())
}

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..")
}

/// Resolve the cargo target directory, respecting `.cargo/config.toml` target-dir.
fn cargo_target_dir(ws_root: &Path) -> PathBuf {
    let config_path = ws_root.join("elastos/.cargo/config.toml");
    if let Ok(contents) = std::fs::read_to_string(&config_path) {
        for line in contents.lines() {
            let trimmed = line.trim();
            if trimmed.starts_with("target-dir") {
                if let Some(val) = trimmed
                    .split('=')
                    .nth(1)
                    .map(|s| s.trim().trim_matches('"').trim_matches('\''))
                {
                    if !val.is_empty() {
                        return PathBuf::from(val);
                    }
                }
            }
        }
    }
    ws_root.join("elastos/target")
}

fn publish_state_dir(data_dir: &Path) -> PathBuf {
    publisher_root_path(data_dir)
}

fn publish_state_path(data_dir: &Path) -> PathBuf {
    publisher_publish_state_path(data_dir)
}

fn release_ledger_path(data_dir: &Path) -> PathBuf {
    data_dir.join("releases").join("cids.json")
}

fn load_publish_state(path: &Path) -> anyhow::Result<PublishState> {
    #[cfg(windows)]
    Err::<(), _>(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "publication state custody is unsupported on Windows",
    ))?;
    use std::io::Read;
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = match options.open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(PublishState::default())
        }
        Err(error) => {
            return Err(error).context(say!("cli.cannot_read_the_saved_public_publication_pin"))
        }
    };
    let metadata = file.metadata()?;
    anyhow::ensure!(
        metadata.is_file(),
        say!("cli.publication_state_must_be_a_regular_file")
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        anyhow::ensure!(
            metadata.uid() == unsafe { libc::geteuid() }
                && metadata.nlink() == 1
                && metadata.mode() & 0o022 == 0,
            say!("cli.publication_state_must_be_owner_controlled")
        );
    }
    let mut data = Vec::new();
    file.take(64 * 1024 + 1).read_to_end(&mut data)?;
    anyhow::ensure!(
        data.len() <= 64 * 1024,
        say!("cli.publication_state_is_too_large")
    );
    Ok(serde_json::from_slice(&data)?)
}

fn default_release_ledger_schema() -> String {
    "elastos.release.ledger/v1".to_string()
}

impl ReleaseLedger {
    fn empty() -> Self {
        Self {
            schema: default_release_ledger_schema(),
            entries: Vec::new(),
        }
    }

    fn upsert(&mut self, entry: ReleaseLedgerEntry) {
        if let Some(existing) = self
            .entries
            .iter_mut()
            .find(|item| item.head_cid == entry.head_cid)
        {
            *existing = entry;
        } else {
            self.entries.push(entry);
        }
    }
}

fn load_release_ledger(path: &Path) -> anyhow::Result<ReleaseLedger> {
    if !path.exists() {
        return Ok(ReleaseLedger::empty());
    }
    let data = std::fs::read_to_string(path)?;
    let mut ledger: ReleaseLedger = serde_json::from_str(&data)?;
    if ledger.schema.is_empty() {
        ledger.schema = default_release_ledger_schema();
    }
    Ok(ledger)
}

fn save_release_ledger(path: &Path, ledger: &ReleaseLedger) -> anyhow::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, serde_json::to_string_pretty(ledger)?)?;
    Ok(())
}

#[cfg(test)]
fn save_publish_state(path: &Path, state: &PublishState) -> anyhow::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, serde_json::to_string_pretty(state)?)?;
    Ok(())
}

#[path = "publish_capsules.rs"]
mod capsule_selection;
use capsule_selection::{load_capsule_manifests, select_capsules};
#[cfg(test)]
use capsule_selection::{publish_profile_capsules, validate_publishable_manifest};

fn validate_publish_inputs(
    options: &PublishReleaseOptions,
    workspace_root: &Path,
    selected_capsules: &[String],
) -> anyhow::Result<()> {
    validate_release_channel(&options.channel)?;
    if options.version.trim().is_empty() {
        anyhow::bail!(say!("cli.version_cannot_be_empty"));
    }
    if options.version.chars().any(char::is_whitespace) {
        anyhow::bail!(say!("cli.version_cannot_contain_whitespace"));
    }
    if options.public_with_sudo && !options.public_url {
        anyhow::bail!(say!("cli.public_with_sudo_requires_public_url"));
    }
    if let Some(ipfs_provider_bin) = &options.ipfs_provider_bin {
        if !ipfs_provider_bin.is_file() {
            anyhow::bail!(
                say!("cli.requested_ipfs_provider_bin_does_not_exist"),
                ipfs_provider_bin = ipfs_provider_bin.display()
            );
        }
    }
    validate_platform_input_options(options)?;
    if !options.platform_inputs.is_empty() {
        let mut command = Command::new("python3");
        command
            .arg(workspace_root.join("scripts/release-platform-input.py"))
            .arg("validate-inputs")
            .arg("--version")
            .arg(&options.version)
            .current_dir(workspace_root);
        for input in &options.platform_inputs {
            command.arg("--input").arg(input);
        }
        if let Some(platform) = &options.preview_platform {
            command.arg("--preview-platform").arg(platform);
        }
        let output = command
            .output()
            .context(say!("cli.failed_to_validate_prepared_release_platform"))?;
        if !output.status.success() {
            anyhow::bail!(
                say!("cli.prepared_release_platform_input_validation"),
                stderr = String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        return Ok(());
    }
    if options.skip_build {
        let elastos_bin = cargo_target_dir(workspace_root).join("release/elastos");
        if !elastos_bin.is_file() {
            anyhow::bail!(
                say!("cli.skip_build_requested_but_missing_elastos_bin"),
                elastos_bin = elastos_bin.display()
            );
        }
        if let Some(cross) = &options.cross {
            let details = cross_build_details(cross, workspace_root)?;
            let cross_bin = details.binary_path;
            if !cross_bin.is_file() {
                anyhow::bail!(
                    say!("cli.cross_cross_with_skip_build_requested_but"),
                    cross = cross,
                    cross_bin = cross_bin.display()
                );
            }
        }
    }
    if options.skip_rootfs {
        let missing = selected_capsules
            .iter()
            .filter_map(|name| {
                let artifact = workspace_root
                    .join("artifacts")
                    .join(format!("{}.capsule.tar.gz", name));
                if artifact.is_file() {
                    None
                } else {
                    Some(format!("{} ({})", name, artifact.display()))
                }
            })
            .collect::<Vec<_>>();
        if !missing.is_empty() {
            anyhow::bail!(
                say!("cli.skip_rootfs_requested_but_missing_capsule"),
                missing = missing.join(", ")
            );
        }
        if let Some(cross) = &options.cross {
            let details = cross_build_details(cross, workspace_root)?;
            let missing_cross = selected_capsules
                .iter()
                .filter_map(|name| {
                    let artifact = workspace_root
                        .join(details.artifacts_dir)
                        .join(format!("{}.capsule.tar.gz", name));
                    if artifact.is_file() {
                        None
                    } else {
                        Some(format!("{} ({})", name, artifact.display()))
                    }
                })
                .collect::<Vec<_>>();
            if !missing_cross.is_empty() {
                anyhow::bail!(
                    say!("cli.cross_cross_with_skip_rootfs_requested_but"),
                    cross = cross,
                    missing_cross = missing_cross.join(", ")
                );
            }
        }
    }

    let missing_supported = HOME_PUBLISH_CAPSULES
        .iter()
        .filter(|name| !selected_capsules.iter().any(|selected| selected == *name))
        .copied()
        .collect::<Vec<_>>();
    if !missing_supported.is_empty() {
        anyhow::bail!(
            say!("cli.selected_capsules_would_ship_an_incomplete"),
            missing_supported = missing_supported.join(", ")
        );
    }

    Ok(())
}

fn validate_prepare_options(options: &PublishReleaseOptions) -> anyhow::Result<()> {
    if options.signed_publication.is_some() {
        if options.prepare_only.is_some()
            || !options.platform_inputs.is_empty()
            || options.preview_platform.is_some()
            || options.skip_build
            || options.skip_rootfs
            || options.cross.is_some()
            || !options.capsules.is_empty()
            || options.profile != "home"
            || options.public_url
            || options.public_with_sudo
        {
            anyhow::bail!(say!("cli.signed_publication_consumes_the_custodians"));
        }
        validate_public_signer_did(
            options
                .publisher_did
                .as_deref()
                .context(say!("cli.signed_publication_requires_publisher_did"))?,
        )?;
        return Ok(());
    }
    if options.allow_signer_rotation {
        anyhow::bail!(say!("cli.allow_signer_rotation_requires_signed"));
    }
    if options.prepare_only.is_some() {
        if options.platform_inputs.is_empty() || options.public_url || options.public_with_sudo {
            anyhow::bail!(say!("cli.unsigned_preparation_requires_native_inputs"));
        }
        let did = options
            .publisher_did
            .as_deref()
            .context(say!("cli.prepare_only_requires_publisher_did"))?;
        validate_public_signer_did(did)?;
    } else if options.publisher_did.is_some() {
        anyhow::bail!(say!("cli.publisher_did_requires_prepare_only"));
    }
    Ok(())
}

fn validate_public_signer_did(did: &str) -> anyhow::Result<()> {
    let key = elastos_server::crypto::decode_did_key(did)?;
    anyhow::ensure!(
        elastos_server::crypto::encode_did_key(&key)? == did,
        say!("cli.canonical_public_ed25519_signer_did_required")
    );
    Ok(())
}

fn validate_platform_input_options(options: &PublishReleaseOptions) -> anyhow::Result<()> {
    if let Some(platform) = &options.preview_platform {
        if platform != "aarch64-darwin" {
            anyhow::bail!(say!("cli.preview_platform_supports_aarch64_darwin_only"));
        }
        if options.channel != "canary" {
            anyhow::bail!(say!("cli.preview_platform_requires_channel_canary"));
        }
        if !options.dry_run && !options.preflight_only && options.prepare_only.is_none() {
            anyhow::bail!(say!("cli.preview_platform_requires_prepare_only_dry"));
        }
        if options.platform_inputs.len() != 1 {
            anyhow::bail!(say!("cli.preview_platform_requires_exactly_one"));
        }
    }
    if options.platform_inputs.is_empty() {
        return Ok(());
    }
    if options.skip_build || options.skip_rootfs || options.cross.is_some() {
        anyhow::bail!(say!("cli.platform_input_conflicts_with_skip_build_skip"));
    }
    if !options.capsules.is_empty() || options.profile != "home" {
        anyhow::bail!(say!("cli.platform_input_requires_the_home_profile_and"));
    }
    let expected = BTreeSet::from(["x86_64-linux", "aarch64-linux", "aarch64-darwin"]);
    let mut supplied = BTreeSet::new();
    for input in &options.platform_inputs {
        let (platform, _) = input
            .split_once('=')
            .filter(|(_, directory)| !directory.is_empty())
            .ok_or_else(|| {
                anyhow::anyhow!(
                    say!("cli.platform_input_requires_platform_dir_input"),
                    input = input
                )
            })?;
        if !expected.contains(platform) || !supplied.insert(platform) {
            anyhow::bail!(say!("cli.platform_input_requires_each_supported"));
        }
    }
    if let Some(platform) = &options.preview_platform {
        if !supplied.contains(platform.as_str()) {
            anyhow::bail!(say!("cli.preview_platform_requires_exactly_one"));
        }
    } else if supplied.len() < 2 {
        anyhow::bail!(say!("cli.platform_input_requires_at_least_two"));
    }
    Ok(())
}

fn resolve_platform_input_paths(inputs: &mut [String], caller_dir: &Path) -> anyhow::Result<()> {
    for input in inputs {
        let (platform, directory) = input
            .split_once('=')
            .context(say!("cli.platform_input_requires_platform_dir"))?;
        // Joining keeps absolute paths and binds relative paths before subprocess cwd changes.
        let directory = caller_dir.join(directory);
        let directory = directory
            .to_str()
            .context(say!("cli.prepared_platform_input_paths_must_use_utf_8"))?;
        *input = format!("{platform}={directory}");
    }
    Ok(())
}

fn append_publish_selection_args(
    command: &mut Command,
    options: &PublishReleaseOptions,
    selected_capsules: &[String],
) {
    if options.platform_inputs.is_empty() {
        command.arg("--capsules").arg(selected_capsules.join(","));
    } else {
        for input in &options.platform_inputs {
            command.arg("--platform-input").arg(input);
        }
        if let Some(platform) = &options.preview_platform {
            command.arg("--preview-platform").arg(platform);
        }
    }
}

fn print_publish_selection(options: &PublishReleaseOptions, selected_capsules: &[String]) {
    if options.platform_inputs.is_empty() {
        tell!(
            "cli.capsules_selected_capsules",
            selected_capsules = selected_capsules.join(", ")
        );
    } else {
        tell!("cli.mode_import_verified_native_home_platform");
        if let Some(platform) = &options.preview_platform {
            tell!(
                "cli.preview_platform_on_canary_operator",
                platform = platform
            );
        }
        for input in &options.platform_inputs {
            tell!("cli.input_input", input = input);
        }
        tell!("cli.inventory_prepared_home_apps_providers_and");
    }
}

struct CrossBuildDetails {
    binary_path: PathBuf,
    artifacts_dir: &'static str,
}

fn cross_build_details(arch: &str, ws_root: &Path) -> anyhow::Result<CrossBuildDetails> {
    let target_dir = cargo_target_dir(ws_root);
    match arch {
        "aarch64" => Ok(CrossBuildDetails {
            binary_path: target_dir.join("aarch64-unknown-linux-musl/release/elastos"),
            artifacts_dir: "artifacts-aarch64",
        }),
        other => anyhow::bail!(
            say!("cli.unsupported_cross_architecture_the_other"),
            the_other = other
        ),
    }
}

struct PublishPreflight {
    script_path: PathBuf,
    ipfs_provider_bin: Option<PathBuf>,
    selected_capsules: Vec<String>,
    available_tools: Vec<String>,
}

fn run_publish_preflight(
    options: &PublishReleaseOptions,
    workspace_root: &Path,
    selected_capsules: &[String],
) -> anyhow::Result<PublishPreflight> {
    let script_path = workspace_root.join("scripts/publish-release.sh");
    if !script_path.is_file() {
        anyhow::bail!(
            say!("cli.missing_publish_script_script_path"),
            script_path = script_path.display()
        );
    }

    if options.platform_inputs.is_empty() && !options.skip_build && which_in_path("cargo").is_none()
    {
        anyhow::bail!("`cargo` not found in PATH");
    }

    let mut available_tools = Vec::new();
    for tool in ["bash", "jq", "python3", "curl"] {
        let path =
            which_in_path(tool).ok_or_else(|| anyhow::anyhow!("`{}` not found in PATH", tool))?;
        available_tools.push(format!("{}={}", tool, path.display()));
    }
    let sha_tool = which_in_path("sha256sum")
        .map(|path| format!("sha256sum={}", path.display()))
        .or_else(|| which_in_path("shasum").map(|path| format!("shasum={}", path.display())))
        .ok_or_else(|| anyhow::anyhow!(say!("cli.neither_sha256sum_nor_shasum_found_in_path")))?;
    available_tools.push(sha_tool);

    if options.platform_inputs.is_empty() && !options.skip_rootfs {
        let rootfs_script = workspace_root.join("scripts/build/build-rootfs.sh");
        if !rootfs_script.is_file() {
            anyhow::bail!(
                say!("cli.missing_rootfs_build_script_rootfs_script"),
                rootfs_script = rootfs_script.display()
            );
        }
        let mke2fs =
            which_in_path("mke2fs").ok_or_else(|| anyhow::anyhow!("`mke2fs` not found in PATH"))?;
        available_tools.push(format!("mke2fs={}", mke2fs.display()));
        let busybox = which_in_path("busybox")
            .ok_or_else(|| anyhow::anyhow!("`busybox` not found in PATH"))?;
        available_tools.push(format!("busybox={}", busybox.display()));
    }

    for capsule in selected_capsules {
        let dir = resolve_capsule_dir(workspace_root, capsule).ok_or_else(|| {
            anyhow::anyhow!(
                say!("cli.capsule_capsule_has_no_workspace_directory"),
                capsule = capsule
            )
        })?;
        if !dir.join("capsule.json").is_file() {
            anyhow::bail!(
                say!("cli.capsule_capsule_is_missing_dir"),
                capsule = capsule,
                dir = dir.join("capsule.json").display()
            );
        }
    }

    let ipfs_provider_bin = match &options.ipfs_provider_bin {
        Some(path) => Some(path.clone()),
        None => find_ipfs_provider_binary(workspace_root),
    };
    if ipfs_provider_bin.is_none() {
        anyhow::bail!(say!("cli.no_ipfs_provider_binary_found_build_install"));
    }
    if let Some(path) = &ipfs_provider_bin {
        is_executable_file(path).then_some(()).ok_or_else(|| {
            anyhow::anyhow!("ipfs-provider is not executable: {}", path.display())
        })?;
        available_tools.push(format!("ipfs-provider={}", path.display()));
    }

    Ok(PublishPreflight {
        script_path,
        ipfs_provider_bin,
        selected_capsules: selected_capsules.to_vec(),
        available_tools,
    })
}

fn resolve_capsule_dir(workspace_root: &Path, capsule: &str) -> Option<PathBuf> {
    let root = capsule_source(workspace_root.join("capsules").join(capsule));
    if root.is_dir() {
        return Some(root);
    }
    let core = capsule_source(workspace_root.join("elastos/capsules").join(capsule));
    if core.is_dir() {
        return Some(core);
    }
    None
}

fn which_in_path(binary: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        let candidate = dir.join(binary);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn is_executable_file(path: &Path) -> bool {
    if !path.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(path)
            .map(|meta| meta.permissions().mode() & 0o111 != 0)
            .unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        false
    }
}

fn find_ipfs_provider_binary(workspace_root: &Path) -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(path) = std::env::var_os("ELASTOS_IPFS_PROVIDER_BIN") {
        candidates.push(PathBuf::from(path));
    }
    if let Some(dir) = std::env::var_os("ELASTOS_CAPSULE_BIN_DIR") {
        candidates.push(PathBuf::from(dir).join("ipfs-provider"));
    }
    let target_dir = cargo_target_dir(workspace_root);
    candidates.push(target_dir.join("release/ipfs-provider"));
    candidates.push(workspace_root.join("capsules/ipfs-provider/target/release/ipfs-provider"));
    candidates.push(elastos_server::sources::default_data_dir().join("bin/ipfs-provider"));
    if let Some(path) = which_in_path("ipfs-provider") {
        candidates.push(path);
    }
    candidates.into_iter().find(|path| path.is_file())
}

fn print_preflight_report(options: &PublishReleaseOptions, preflight: &PublishPreflight) {
    tell!("cli.elastos_publish_release_preflight");
    tell!("cli.version_version_2", version = options.version);
    tell!("cli.channel_channel_3", channel = options.channel);
    tell!("cli.profile_profile", profile = options.profile);
    tell!(
        "cli.script_script_path",
        script_path = preflight.script_path.display()
    );
    if let Some(output) = &options.prepare_only {
        tell!("cli.unsigned_input_output", output = output.display());
        tell!("cli.signing_separately_installed_custodian_tool");
    } else {
        tell!("cli.signing_separately_installed_custodian_tool");
    }
    tell!(
        "cli.ipfs_bin_path",
        path = preflight
            .ipfs_provider_bin
            .as_ref()
            .map(|path| path.display().to_string())
            .unwrap_or_else(|| told!("cli.missing").to_string())
    );
    print_publish_selection(options, &preflight.selected_capsules);
    if let Some(cross) = &options.cross {
        tell!("cli.cross_cross", cross = cross);
    }
    tell!(
        "cli.tools_available_tools",
        available_tools = preflight.available_tools.join(", ")
    );
    tell!("cli.result_preflight_passed");
}

fn build_release_ledger_entry(
    artifacts_dir: &Path,
    release_cid: &str,
    head_cid: &str,
    selected_capsules: &[String],
) -> anyhow::Result<ReleaseLedgerEntry> {
    let release: ReleaseEnvelope = serde_json::from_slice(
        &std::fs::read(artifacts_dir.join("release.json")).with_context(|| {
            format!(
                say!("cli.missing_artifacts_dir"),
                artifacts_dir = artifacts_dir.join("release.json").display()
            )
        })?,
    )?;
    let head: ReleaseHeadEnvelope = serde_json::from_slice(
        &std::fs::read(artifacts_dir.join("release-head.json")).with_context(|| {
            format!(
                say!("cli.missing_artifacts_dir"),
                artifacts_dir = artifacts_dir.join("release-head.json").display()
            )
        })?,
    )?;

    if head.payload.latest_release_cid != release_cid {
        anyhow::bail!(
            say!("cli.release_cid_mismatch_between_state_release"),
            release_cid = release_cid,
            latest_release_cid = head.payload.latest_release_cid
        );
    }

    let mut platforms = BTreeMap::new();
    for (platform_name, platform) in &release.payload.platforms {
        let components_path = components_artifact_path(artifacts_dir, platform_name);
        let manifest: elastos_server::setup::ComponentsManifest =
            serde_json::from_slice(&std::fs::read(&components_path).with_context(|| {
                format!(
                    say!("cli.missing_components_path"),
                    components_path = components_path.display()
                )
            })?)?;
        let capsules = manifest
            .capsules
            .into_iter()
            .map(|(name, entry)| (name, entry.cid))
            .collect();
        platforms.insert(
            platform_name.clone(),
            ReleaseLedgerPlatform {
                binary_cid: platform.binary.cid.clone(),
                components_cid: platform.components.cid.clone(),
                capsules,
            },
        );
    }

    Ok(ReleaseLedgerEntry {
        version: release.payload.version,
        channel: release.payload.channel,
        release_cid: release_cid.to_string(),
        release_object_cid: head.payload.release_object_cid,
        head_cid: head_cid.to_string(),
        published_at: release.payload.released_at,
        signer_did: release.signer_did,
        selected_capsules: selected_capsules.to_vec(),
        platforms,
    })
}

fn components_artifact_path(artifacts_dir: &Path, platform: &str) -> PathBuf {
    let root = if artifacts_dir.join("artifacts").is_dir() {
        artifacts_dir.join("artifacts")
    } else {
        artifacts_dir.to_owned()
    };
    root.join(format!("components-{platform}.json"))
}

fn print_release_diff_summary(
    current: &ReleaseLedgerEntry,
    previous: Option<&ReleaseLedgerEntry>,
    ledger_path: &Path,
) {
    println!();
    tell!("cli.publish_summary");
    tell!("cli.version_version_3", version = current.version);
    tell!("cli.channel_channel_4", channel = current.channel);
    tell!("cli.release_release_cid", release_cid = current.release_cid);
    if let Some(cid) = &current.release_object_cid {
        tell!("cli.release_object_cid", cid = cid);
    }
    tell!("cli.head_head_cid", head_cid = current.head_cid);
    tell!(
        "cli.ledger_ledger_path",
        ledger_path = ledger_path.display()
    );

    match previous {
        Some(previous) => {
            tell!(
                "cli.previous_version_head_cid",
                version = previous.version,
                head_cid = previous.head_cid
            );
            for (platform_name, platform) in &current.platforms {
                let previous_platform = previous.platforms.get(platform_name);
                let runtime_changed = previous_platform.is_none_or(|prev| {
                    prev.binary_cid != platform.binary_cid
                        || prev.components_cid != platform.components_cid
                });
                tell!(
                    "cli.platform_name_runtime_runtime_changed",
                    platform_name = platform_name,
                    runtime_changed = if runtime_changed {
                        told!("cli.changed")
                    } else {
                        told!("cli.unchanged")
                    }
                );
                let changed_capsules = changed_capsules(
                    previous_platform.map(|item| &item.capsules),
                    &platform.capsules,
                );
                if changed_capsules.is_empty() {
                    tell!(
                        "cli.platform_name_capsules_unchanged",
                        platform_name = platform_name
                    );
                } else {
                    tell!(
                        "cli.platform_name_capsules_changed_capsules",
                        platform_name = platform_name,
                        changed_capsules = changed_capsules.join(", ")
                    );
                }
            }
        }
        None => {
            tell!("cli.previous_none_recorded_for_this_channel");
            for platform_name in current.platforms.keys() {
                tell!(
                    "cli.platform_name_runtime_first_recorded_publish",
                    platform_name = platform_name
                );
            }
        }
    }
}

fn changed_capsules(
    previous: Option<&BTreeMap<String, String>>,
    current: &BTreeMap<String, String>,
) -> Vec<String> {
    let mut changed = Vec::new();
    for (name, cid) in current {
        match previous.and_then(|items| items.get(name)) {
            Some(previous_cid) if previous_cid == cid => {}
            _ => changed.push(name.clone()),
        }
    }
    if let Some(previous) = previous {
        for name in previous.keys() {
            if !current.contains_key(name) {
                changed.push(name.clone());
            }
        }
    }
    changed.sort();
    changed.dedup();
    changed
}

fn now_unix() -> anyhow::Result<u64> {
    Ok(SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .context(say!("cli.system_clock_is_before_unix_epoch"))?
        .as_secs())
}

fn print_publish_plan(
    options: &PublishReleaseOptions,
    state_path: &Path,
    previous_state: &PublishState,
    available_capsules: &[String],
    selected_capsules: &[String],
) {
    tell!("cli.elastos_publish_release_dry_run");
    tell!("cli.version_version_2", version = options.version);
    tell!("cli.channel_channel_3", channel = options.channel);
    tell!("cli.profile_profile", profile = options.profile);
    tell!(
        "cli.signer_publisher_did",
        publisher_did = options
            .publisher_did
            .as_deref()
            .unwrap_or(told!("cli.operator_supplies_the_public_did"))
    );
    if let Some(output) = &options.prepare_only {
        tell!("cli.unsigned_input_output", output = output.display());
        tell!("cli.signing_separately_installed_custodian_tool");
    } else {
        tell!("cli.signing_separately_installed_custodian_tool");
    }
    print_publish_selection(options, selected_capsules);
    if options.platform_inputs.is_empty() {
        tell!(
            "cli.available_available_capsules",
            available_capsules = available_capsules.join(", ")
        );
    }
    tell!(
        "cli.build_platform_inputs",
        platform_inputs = if !options.platform_inputs.is_empty() {
            told!("cli.use_admitted_native_binaries")
        } else if options.skip_build {
            told!("cli.reuse_existing_binaries_skip_build")
        } else {
            told!("cli.build_runtime_and_selected_capsules")
        }
    );
    tell!(
        "cli.preflight_preflight_only",
        preflight_only = if options.preflight_only {
            told!("cli.validate_prerequisites_only")
        } else {
            told!("cli.not_requested")
        }
    );
    tell!(
        "cli.rootfs_platform_inputs",
        platform_inputs = if !options.platform_inputs.is_empty() {
            told!("cli.use_admitted_home_archives")
        } else if options.skip_rootfs {
            told!("cli.reuse_artifacts_capsule_tar_gz")
        } else {
            told!("cli.rebuild_selected_capsule_rootfs_artifacts")
        }
    );
    tell!(
        "cli.public_url_public_url",
        public_url = if options.public_url {
            format!(
                say!("cli.enabled_addr_gateway_addr_timeout_public"),
                gateway_addr = options.gateway_addr,
                public_timeout = options.public_timeout,
                public_with_sudo = if options.public_with_sudo {
                    told!("cli.sudo")
                } else {
                    ""
                }
            )
        } else {
            told!("cli.disabled").to_string()
        }
    );
    if options.platform_inputs.is_empty() {
        tell!(
            "cli.cross_cross",
            cross = options
                .cross
                .as_deref()
                .unwrap_or(told!("cli.host_platform_only"))
        );
    }
    tell!(
        "cli.ipfs_bin_ipfs_provider_bin",
        ipfs_provider_bin = options
            .ipfs_provider_bin
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "auto-detect".to_string())
    );
    tell!(
        "cli.prev_head_last_head_cid",
        last_head_cid = previous_state
            .last_head_cid
            .as_deref()
            .unwrap_or(told!("cli.none_recorded"))
    );
    tell!(
        "cli.prev_rel_last_release_cid",
        last_release_cid = previous_state
            .last_release_cid
            .as_deref()
            .unwrap_or(told!("cli.none_recorded"))
    );
    tell!(
        "cli.prev_ver_last_version",
        last_version = previous_state
            .last_version
            .as_deref()
            .unwrap_or(told!("cli.none_recorded"))
    );
    tell!("cli.state_state_path", state_path = state_path.display());
    println!();
    tell!("cli.no_build_or_upload_actions_were_run");
}

#[cfg(test)]
mod tests {
    use super::{
        append_publish_selection_args, build_release_ledger_entry, changed_capsules,
        load_capsule_manifests, load_publish_state, publish_profile_capsules, resolve_capsule_dir,
        resolve_platform_input_paths, save_publish_state, select_capsules,
        validate_platform_input_options, validate_prepare_options, validate_publish_inputs,
        validate_publishable_manifest, PublishReleaseOptions, PublishState, ReleaseLedgerPlatform,
        HOME_PUBLISH_CAPSULES, RETIRED_PRODUCT_CAPSULES,
    };
    use elastos_common::{
        CapsuleManifest, CapsuleType, MicroVmConfig, Permissions, RequirementKind, ResourceLimits,
    };
    use std::collections::BTreeMap;
    use std::path::Path;
    #[cfg(unix)]
    use std::path::PathBuf;

    fn platform_input_options() -> PublishReleaseOptions {
        PublishReleaseOptions {
            version: "0.7.1".to_string(),
            channel: "stable".to_string(),
            profile: "home".to_string(),
            skip_build: false,
            skip_rootfs: false,
            cross: None,
            capsules: Vec::new(),
            platform_inputs: ["x86_64-linux", "aarch64-linux", "aarch64-darwin"]
                .iter()
                .map(|platform| format!("{platform}=/prepared/{platform}"))
                .collect(),
            preview_platform: None,
            prepare_only: None,
            signed_publication: None,
            allow_signer_rotation: false,
            publisher_did: None,
            dry_run: false,
            preflight_only: false,
            public_url: false,
            public_with_sudo: false,
            gateway_addr: "127.0.0.1:8090".to_string(),
            public_timeout: 60,
            ipfs_provider_bin: None,
        }
    }

    #[test]
    fn test_platform_input_options_require_at_least_two_unique_supported_platforms() {
        let options = platform_input_options();
        validate_platform_input_options(&options).unwrap();
        let mut two = options.clone();
        two.platform_inputs.pop();
        validate_platform_input_options(&two).unwrap();
        let mut one = two.clone();
        one.platform_inputs.pop();
        assert!(validate_platform_input_options(&one).is_err());
        for invalid in [
            "x86_64-linux=/duplicate",
            "other-platform=/unsupported",
            "aarch64-darwin=",
            "aarch64-darwin",
        ] {
            let mut invalid_options = options.clone();
            invalid_options.platform_inputs[2] = invalid.to_string();
            assert!(
                validate_platform_input_options(&invalid_options).is_err(),
                "{invalid}"
            );
        }
    }

    #[test]
    fn test_platform_input_options_reject_build_and_selection_overrides() {
        for flag in ["skip-build", "skip-rootfs", "cross", "capsules", "profile"] {
            let mut options = platform_input_options();
            match flag {
                "skip-build" => options.skip_build = true,
                "skip-rootfs" => options.skip_rootfs = true,
                "cross" => options.cross = Some("aarch64".to_string()),
                "capsules" => options.capsules = vec!["home".to_string()],
                "profile" => options.profile = "full".to_string(),
                _ => unreachable!(),
            }
            assert!(validate_platform_input_options(&options).is_err(), "{flag}");
        }
    }

    fn preview_options() -> PublishReleaseOptions {
        let mut options = platform_input_options();
        options.channel = "canary".to_string();
        options.platform_inputs = vec!["aarch64-darwin=/prepared/mac".to_string()];
        options.preview_platform = Some("aarch64-darwin".to_string());
        options.dry_run = true;
        options
    }

    #[test]
    fn test_platform_input_unsigned_preparation_keeps_custodian_key_boundary() {
        let mut options = preview_options();
        options.dry_run = false;
        options.prepare_only = Some("/prepared/unsigned".into());
        options.publisher_did =
            Some("did:key:z6MktwupdmLXVVqTzCw4i46r4uGyosGXRnR3XjN4Zq7oMMsw".to_string());
        validate_prepare_options(&options).unwrap();
        validate_platform_input_options(&options).unwrap();
        for refusal in [
            "publisher",
            "invalid-did",
            "noncanonical-did",
            "inputs",
            "public-url",
            "sudo",
        ] {
            let mut invalid = options.clone();
            match refusal {
                "publisher" => invalid.publisher_did = None,
                "invalid-did" => {
                    invalid.publisher_did = Some("did:web:example.invalid".to_string())
                }
                "noncanonical-did" => {
                    invalid.publisher_did =
                        Some(format!(" {}", options.publisher_did.as_deref().unwrap()))
                }
                "inputs" => invalid.platform_inputs.clear(),
                "public-url" => invalid.public_url = true,
                "sudo" => invalid.public_with_sudo = true,
                _ => unreachable!(),
            }
            assert!(validate_prepare_options(&invalid).is_err(), "{refusal}");
        }
        options.prepare_only = None;
        assert!(validate_prepare_options(&options).is_err());
    }

    #[test]
    fn test_platform_input_preview_accepts_only_canary_mac_inspection() {
        let options = preview_options();
        validate_platform_input_options(&options).unwrap();
        let mut preflight = options.clone();
        preflight.dry_run = false;
        preflight.preflight_only = true;
        validate_platform_input_options(&preflight).unwrap();
        for case in [
            "publication",
            "stable",
            "unsupported",
            "absent",
            "mixed",
            "wrong-input",
            "malformed",
            "skip-build",
            "skip-rootfs",
            "cross",
            "capsules",
            "profile",
        ] {
            let mut invalid = options.clone();
            match case {
                "publication" => invalid.dry_run = false,
                "stable" => invalid.channel = "stable".to_string(),
                "unsupported" => invalid.preview_platform = Some("aarch64-linux".to_string()),
                "absent" => invalid.platform_inputs.clear(),
                "mixed" => invalid
                    .platform_inputs
                    .push("x86_64-linux=/prepared/linux".to_string()),
                "wrong-input" => {
                    invalid.platform_inputs[0] = "aarch64-linux=/prepared/linux".to_string()
                }
                "malformed" => invalid.platform_inputs[0] = "aarch64-darwin=".to_string(),
                "skip-build" => invalid.skip_build = true,
                "skip-rootfs" => invalid.skip_rootfs = true,
                "cross" => invalid.cross = Some("aarch64".to_string()),
                "capsules" => invalid.capsules = vec!["home".to_string()],
                "profile" => invalid.profile = "full".to_string(),
                _ => unreachable!(),
            }
            assert!(validate_platform_input_options(&invalid).is_err(), "{case}");
        }
    }

    #[test]
    fn test_platform_input_preview_arguments_reach_publisher_and_input_admission() {
        let options = preview_options();
        let mut command = std::process::Command::new("bash");
        append_publish_selection_args(&mut command, &options, &[]);
        assert_eq!(
            command.get_args().collect::<Vec<_>>(),
            [
                "--platform-input",
                "aarch64-darwin=/prepared/mac",
                "--preview-platform",
                "aarch64-darwin"
            ]
        );

        let temp = tempfile::tempdir().unwrap();
        std::fs::create_dir(temp.path().join("scripts")).unwrap();
        std::fs::write(
            temp.path().join("scripts/release-platform-input.py"),
            "import sys\nassert sys.argv[1:] == ['validate-inputs', '--version', '0.7.1', '--input', 'aarch64-darwin=/prepared/mac', '--preview-platform', 'aarch64-darwin']\n",
        ).unwrap();
        validate_publish_inputs(&options, temp.path(), &[]).unwrap();
    }

    #[test]
    fn test_platform_input_arguments_forward_without_capsule_selection() {
        let mut options = platform_input_options();
        let mut command = std::process::Command::new("bash");
        append_publish_selection_args(&mut command, &options, &["home".to_string()]);
        let args = command
            .get_args()
            .map(|arg| arg.to_str().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(
            args,
            [
                "--platform-input",
                "x86_64-linux=/prepared/x86_64-linux",
                "--platform-input",
                "aarch64-linux=/prepared/aarch64-linux",
                "--platform-input",
                "aarch64-darwin=/prepared/aarch64-darwin",
            ]
        );

        options.platform_inputs.clear();
        let mut command = std::process::Command::new("bash");
        append_publish_selection_args(&mut command, &options, &["home".to_string()]);
        assert_eq!(
            command.get_args().collect::<Vec<_>>(),
            ["--capsules", "home"]
        );
    }

    #[test]
    fn test_platform_input_relative_paths_forward_from_the_caller_directory() {
        let mut options = platform_input_options();
        options.platform_inputs = vec![
            "x86_64-linux=prepared inputs/linux=amd64".to_string(),
            "aarch64-linux=/prepared inputs/linux=arm64".to_string(),
            "aarch64-darwin=prepared/mac".to_string(),
        ];
        resolve_platform_input_paths(&mut options.platform_inputs, Path::new("/caller/session"))
            .unwrap();
        let mut command = std::process::Command::new("bash");
        command.current_dir("/reviewed/workspace");
        append_publish_selection_args(&mut command, &options, &[]);
        let args = command
            .get_args()
            .map(|arg| arg.to_str().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(
            args,
            [
                "--platform-input",
                "x86_64-linux=/caller/session/prepared inputs/linux=amd64",
                "--platform-input",
                "aarch64-linux=/prepared inputs/linux=arm64",
                "--platform-input",
                "aarch64-darwin=/caller/session/prepared/mac",
            ]
        );
    }

    fn test_manifest(name: &str, capsule_requires: &[&str]) -> CapsuleManifest {
        CapsuleManifest {
            schema: elastos_common::SCHEMA_V1.to_string(),
            version: "0.1.0".to_string(),
            name: name.to_string(),
            description: None,
            author: None,
            role: elastos_common::CapsuleRole::App,
            capsule_type: CapsuleType::MicroVM,
            runtime_abi: None,
            bus_contract: None,
            wit_world_sha256: None,
            wit_interfaces: Default::default(),
            execution: None,
            projections: Vec::new(),
            entrypoint: "rootfs.ext4".to_string(),
            requires: capsule_requires
                .iter()
                .map(|requirement| elastos_common::CapsuleRequirement {
                    name: (*requirement).to_string(),
                    kind: RequirementKind::Capsule,
                    cid: None,
                })
                .collect(),
            provides: None,
            authority: None,
            capabilities: Vec::new(),
            interfaces: Vec::new(),
            resources: ResourceLimits::default(),
            permissions: Permissions::default(),
            microvm: Some(MicroVmConfig::default()),
            providers: None,
            icon: None,
            viewer: None,
            window_policy: None,
            model_content: None,
            agent: None,
            asks: Vec::new(),
            access: None,
            part_makers: Default::default(),
            signature: None,
        }
    }

    fn test_manifests(entries: &[(&str, &[&str])]) -> BTreeMap<String, CapsuleManifest> {
        entries
            .iter()
            .map(|(name, requires)| ((*name).to_string(), test_manifest(name, requires)))
            .collect()
    }

    #[test]
    fn test_select_capsules_defaults_to_home_publish_set() {
        let entries = HOME_PUBLISH_CAPSULES
            .iter()
            .map(|name| (*name, &[][..]))
            .collect::<Vec<(&str, &[&str])>>();
        let manifests = test_manifests(&entries);
        let selected = select_capsules("home", &[], &manifests).unwrap();
        let mut expected = HOME_PUBLISH_CAPSULES
            .iter()
            .map(|name| name.to_string())
            .collect::<Vec<_>>();
        expected.sort();
        assert_eq!(selected, expected);
        assert!(selected.contains(&"archive-manager".to_string()));
        assert!(selected.contains(&"file-viewer".to_string()));
        assert!(!selected.iter().any(|name| name == "shell"));
        assert!(selected.iter().any(|name| name == "system"));
        assert!(!selected.iter().any(|name| name == "services"));
        for included in ["creator", "elacity-player", "elacity-reader"] {
            assert!(selected.iter().any(|name| name == included), "{included}");
        }
        // These capsules remain optional release assets for `setup --with`.
        for hidden in ["content-block-graph-provider", "custody"] {
            assert!(!selected.contains(&hidden.to_string()), "{hidden}");
        }
        assert!(selected.contains(&"chain-provider".to_string()));
        assert!(selected.contains(&"wallet-provider".to_string()));
        assert!(selected.contains(&"ipfs-provider".to_string()));
        assert!(!selected.contains(&"custody-provider".to_string()));
        assert!(selected.contains(&"chat-room".to_string()));
        for name in ["media-viewer", "gba-emulator", "gba-nonogram"] {
            assert!(selected.iter().any(|app| app == name));
        }
        assert!(!selected.iter().any(|app| app == "gba-ucity"));
    }

    #[test]
    fn test_select_capsules_rejects_unknown_name() {
        let manifests = test_manifests(&[("sample-app", &[])]);
        let err = select_capsules("home", &["missing".to_string()], &manifests).unwrap_err();
        assert!(err.to_string().contains("Unknown capsule"));
    }

    #[test]
    fn test_select_capsules_expands_transitive_capsule_dependencies() {
        let manifests = test_manifests(&[
            ("sample-app", &["did-provider"]),
            ("did-provider", &[]),
            ("shell", &[]),
        ]);
        let selected = select_capsules(
            "home",
            &["shell".to_string(), "sample-app".to_string()],
            &manifests,
        )
        .unwrap();
        assert_eq!(
            selected,
            vec![
                "did-provider".to_string(),
                "sample-app".to_string(),
                "shell".to_string(),
            ]
        );
    }

    #[test]
    fn test_select_capsules_rejects_missing_transitive_dependency() {
        let manifests = test_manifests(&[("sample-app", &["ipfs-provider"])]);
        let err = select_capsules("home", &["sample-app".to_string()], &manifests).unwrap_err();
        assert!(err.to_string().contains("requires capsule 'ipfs-provider'"));
    }

    #[test]
    fn test_select_capsules_rejects_retired_product_capsules() {
        let manifests = test_manifests(&[("chat", &[]), ("agent", &[])]);
        for retired in RETIRED_PRODUCT_CAPSULES {
            let err = select_capsules("home", &[retired.to_string()], &manifests).unwrap_err();
            assert!(err
                .to_string()
                .contains("is retired and cannot be published"));
        }
    }

    #[test]
    fn test_publish_profile_full_uses_all_available_capsules() {
        let available = vec![
            "chat".to_string(),
            "agent".to_string(),
            "shell".to_string(),
            "did-provider".to_string(),
        ];
        assert_eq!(
            publish_profile_capsules("full", &available).unwrap(),
            vec!["did-provider".to_string(), "shell".to_string()]
        );
    }

    #[test]
    fn test_publish_profile_providers_includes_first_party_provider_capsules() {
        let selected = publish_profile_capsules("providers", &[]).unwrap();

        assert!(selected.contains(&"chain-provider".to_string()));
        assert!(selected.contains(&"content-block-graph-provider".to_string()));
        assert!(selected.contains(&"net-provider".to_string()));
        assert!(selected.contains(&"exit-provider".to_string()));
        assert!(selected.contains(&"wallet-provider".to_string()));
        assert!(selected.contains(&"object-provider".to_string()));
        assert!(selected.contains(&"webspace-provider".to_string()));
        assert!(selected.contains(&"availability-provider".to_string()));
        for retired in [
            "drm-provider",
            "rights-provider",
            "key-provider",
            "decrypt-provider",
        ] {
            assert!(
                !selected.contains(&retired.to_string()),
                "retired provisional {retired} must not be publishable"
            );
        }
    }

    #[cfg(unix)]
    fn import_provider_fixture(
        root: &Path,
        receipt: serde_json::Value,
        status: u8,
    ) -> std::path::PathBuf {
        let provider = root.join("fixture-provider");
        let body = format!(
            "#!/bin/sh\nIFS= read -r init || exit 94\nIFS= read -r operation || exit 95\nprintf '%s\\n' \"$init\" \"$operation\" > \"$0.requests\"\ncat <<'PUBLIC_FIXTURE_RECEIPT'\n{receipt}\nPUBLIC_FIXTURE_RECEIPT\nexit {status}\n"
        );
        crate::test_support::write_from_child(&provider, body, 0o700);
        provider
    }

    #[cfg(unix)]
    fn import_fixture_requests(provider: &Path) -> Vec<serde_json::Value> {
        std::fs::read_to_string(provider.with_extension("requests"))
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    #[cfg(unix)]
    fn install_publication_provider(root: &Path, program: impl AsRef<[u8]>) -> (PathBuf, PathBuf) {
        let data = root.join("data");
        let source = root.join("fixture-provider");
        std::fs::write(&source, program).unwrap();
        let provider = crate::server_infra::tests::install_signed_providers(
            &data,
            &[("ipfs-provider", &source)],
        )
        .remove(0);
        (provider, data)
    }

    #[cfg(unix)]
    fn provider_session_fixture(root: &Path, mode: &str) -> (PathBuf, PathBuf, PathBuf) {
        let artifacts = root.join("artifacts");
        std::fs::create_dir(&artifacts).unwrap();
        // The provider's box lets it write its own store, so the record is there.
        let provider_program = r#"#!/bin/sh
exec /usr/bin/python3 -c '
import base64, hashlib, http.server, json, os, pathlib, sys, threading
cid = "b" + base64.b32encode(b"\x01\x55\x12\x20" + hashlib.sha256(b"public model provider fixture").digest()).decode().lower().rstrip("=")
provider = pathlib.Path(os.environ["ELASTOS_DATA_DIR"]) / "ipfs-repo/ipfs-provider"
with open(str(provider) + ".starts", "a") as sink: sink.write(str(os.getpid()) + "\n")
repo = pathlib.Path(os.environ["ELASTOS_DATA_DIR"]) / "ipfs-repo"
class API(http.server.BaseHTTPRequestHandler):
    def log_message(self, *args): pass
    def do_POST(self):
        path = str(repo) if __MODE__ != "wrong-repo" else str(repo.parent / "other-repo")
        value = {"RepoPath":path, "RepoSize":0} if self.path == "/api/v0/repo/stat" else {"Key":cid}
        data = json.dumps(value).encode()
        self.send_response(200)
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)
server = http.server.HTTPServer(("127.0.0.1", 0), API)
endpoint = "http://127.0.0.1:" + str(server.server_port)
pathlib.Path(str(provider) + ".api").write_text(endpoint + "/")
worker = threading.Thread(target=server.serve_forever, daemon=True)
worker.start()
try:
    for line in sys.stdin:
        with open(str(provider) + ".requests", "a") as sink: sink.write(line)
        request = json.loads(line)
        data = {}
        if request["op"] == "add_path": data = {"cid":cid}
        if request["op"] == "status": data = {"api_endpoint":endpoint}
        if request["op"] == "runtime_check_capacity":
            stats = os.statvfs(repo)
            data = {"volume_id":os.stat(repo).st_dev, "capacity_bytes":stats.f_blocks * stats.f_frsize,
                "available_bytes":stats.f_bavail * stats.f_frsize, "required_bytes":request["required_bytes"]}
        print(json.dumps({"status":"ok","data":data}), flush=True)
        if request["op"] == "shutdown": break
finally:
    server.shutdown()
    worker.join()
    server.server_close()
'
"#.replace("__MODE__", &serde_json::to_string(mode).unwrap());
        let (provider, data) = install_publication_provider(root, provider_program);
        std::fs::create_dir(data.join("ipfs-repo")).unwrap();
        (provider, data, artifacts)
    }

    #[cfg(unix)]
    fn provider_guard_fixture(root: &Path) -> (PathBuf, PathBuf) {
        let (provider, data) = install_publication_provider(
            root,
            b"#!/bin/sh\nif cat \"$ELASTOS_DATA_DIR/identity/device.key\"; then exit 9; fi\nprintf started > \"$ELASTOS_DATA_DIR/ipfs-repo/ipfs-provider.starts\"\nread -r _\nprintf '{\"status\":\"ok\"}\\n'\n",
        );
        std::fs::create_dir_all(data.join("identity")).unwrap();
        std::fs::write(data.join("identity/device.key"), b"private").unwrap();
        (provider, data)
    }

    /// Where a boxed fixture may leave its record.
    #[cfg(unix)]
    fn in_store(provider: &Path) -> PathBuf {
        let data = provider.parent().and_then(Path::parent).unwrap();
        data.join("ipfs-repo/ipfs-provider")
    }

    #[cfg(unix)]
    fn import_dir(data: &Path) -> std::path::PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let dir = data.join(".release-import-fixture");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        dir
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn publication_provider_starts_signed_fixture() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let (provider, data) = provider_guard_fixture(&root);
        let session = super::PublicationProvider::start(&provider, &data, &import_dir(&data))
            .await
            .unwrap();
        assert!(in_store(&provider).with_extension("starts").exists());
        drop(session);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn publication_provider_refuses_missing_signed_record_before_spawn() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let (provider, data) = provider_guard_fixture(&root);
        // Keep the signed executable digest and omit only the provider record.
        crate::server_infra::tests::sign_test_home_except(&data, &["ipfs-provider"]);
        let error = super::PublicationProvider::start(&provider, &data, &import_dir(&data))
            .await
            .err()
            .expect("a signed digest alone must not admit the provider");
        assert!(
            format!("{error:#}").contains("no signed capsule record for ipfs-provider"),
            "{error:#}"
        );
        assert!(!in_store(&provider).with_extension("starts").exists());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn publication_provider_refuses_bytes_outside_signed_digest_before_spawn() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let (provider, data) = provider_guard_fixture(&root);
        let mut changed = std::fs::read(&provider).unwrap();
        changed.extend_from_slice(b"\n# changed after signing\n");
        std::fs::write(&provider, changed).unwrap();
        let error = super::PublicationProvider::start(&provider, &data, &import_dir(&data))
            .await
            .err()
            .expect("changed provider must be refused");
        assert!(
            format!("{error:#}")
                .contains("installed executable differs from signed release digest"),
            "{error:#}"
        );
        assert!(!in_store(&provider).with_extension("starts").exists());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn publication_provider_refuses_unchecked_source_home_in_dev_mode() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let (provider, data) = provider_guard_fixture(&root);
        std::fs::remove_file(data.join("sources.json")).unwrap();
        std::fs::write(data.join("config.toml"), "dev_mode = true\n").unwrap();
        let error = super::PublicationProvider::start(&provider, &data, &import_dir(&data))
            .await
            .err()
            .expect("unchecked source Home provider must be refused");
        assert!(
            format!("{error:#}").contains("no signed release digest"),
            "{error:#}"
        );
        assert!(!in_store(&provider).with_extension("starts").exists());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn publication_files_and_raw_blocks_share_one_owned_provider() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let (provider, data, artifacts) = provider_session_fixture(&root, "success");
        let file = artifacts.join("public-file.tar");
        std::fs::write(&file, b"public fixture").unwrap();
        let mut session = super::PublicationProvider::start(&provider, &data, &import_dir(&data))
            .await
            .unwrap();
        let expected = import_fixture_raw_cid(b"public model provider fixture");
        assert_eq!(session.import_file(&file).await.unwrap(), expected);
        assert_eq!(
            session
                .import_raw_block("model-catalog.json", b"public fixture".to_vec())
                .await
                .unwrap(),
            expected
        );
        session.finish().await.unwrap();
        let starts = std::fs::read_to_string(in_store(&provider).with_extension("starts")).unwrap();
        assert_eq!(starts.lines().count(), 1);
        let requests = import_fixture_requests(&in_store(&provider));
        assert_eq!(
            requests
                .iter()
                .filter(|request| request["op"] == "init")
                .count(),
            1
        );
        assert_eq!(
            requests
                .iter()
                .filter(|request| request["op"] == "add_path")
                .count(),
            1
        );
        assert_eq!(requests.last().unwrap()["op"], "shutdown");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn publication_capacity_refuses_an_api_repository_outside_selected_runtime() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let (provider, data, _artifacts) = provider_session_fixture(&root, "wrong-repo");
        let mut session = super::PublicationProvider::start(&provider, &data, &import_dir(&data))
            .await
            .unwrap();
        let error = session.check_capacity(&data, 1, 0).await.unwrap_err();
        assert!(error.to_string().contains("repository differs"), "{error}");
        session.finish().await.unwrap();
    }

    #[test]
    fn publication_budget_reserves_copies_file_blocks_and_directory_blocks_before_writes() {
        let budget = super::storage_budget(100, 2).unwrap();
        assert_eq!(budget.local_bytes, 200 + 2 * 1024 * 1024);
        assert_eq!(budget.repo_bytes, budget.local_bytes);
        assert!(super::storage_budget(u64::MAX, 1).is_err());
        let repo = super::StorageObservation {
            volume: 7,
            capacity: 1000,
            free: 299,
        };
        let value = serde_json::json!({"volume_id":7,"capacity_bytes":1000,"available_bytes":299,"required_bytes":150});
        // Each 150-byte write would fit on its own, but their combined
        // 300-byte peak on the same volume exceeds its 299 available bytes.
        assert!(super::validate_publication_capacity(&value, 150, repo, repo, 150, 150).is_err());
        let exact = super::StorageObservation { free: 300, ..repo };
        let exact_value = serde_json::json!({"volume_id":7,"capacity_bytes":1000,"available_bytes":300,"required_bytes":150});
        assert!(
            super::validate_publication_capacity(&exact_value, 150, exact, exact, 150, 150).is_ok()
        );
        let other = super::StorageObservation {
            volume: 8,
            capacity: 1000,
            free: 299,
        };
        assert!(super::validate_publication_capacity(&value, 150, repo, other, 150, 150).is_ok());
        assert!(super::validate_publication_capacity(&value, 150, repo, other, 150, 300).is_err());
        let wrong = serde_json::json!({"volume_id":8,"capacity_bytes":1000,"available_bytes":299,"required_bytes":150});
        assert!(super::validate_publication_capacity(&wrong, 150, repo, other, 150, 150).is_err());
    }

    #[cfg(unix)]
    fn import_fixture_raw_cid(bytes: &[u8]) -> String {
        use sha2::Digest;
        let hash =
            cid::multihash::Multihash::<64>::wrap(0x12, &sha2::Sha256::digest(bytes)).unwrap();
        cid::Cid::new_v1(0x55, hash).to_string()
    }

    #[cfg(unix)]
    async fn raw_import_api_fixture(
        receipt: serde_json::Value,
        redirect: bool,
    ) -> (String, tokio::task::JoinHandle<(Vec<u8>, bool)>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let location = format!("Location: {endpoint}/unexpected-follow\r\n");
        let task = tokio::spawn(async move {
            tokio::time::timeout(std::time::Duration::from_secs(5), async {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut request = Vec::new();
                let header_end = loop {
                    let mut chunk = [0; 4096];
                    let count = socket.read(&mut chunk).await.unwrap();
                    assert!(count > 0, "import closed before its headers arrived");
                    request.extend_from_slice(&chunk[..count]);
                    assert!(request.len() < 32 * 1024, "fixture request exceeds its limit");
                    if let Some(end) = request.windows(4).position(|bytes| bytes == b"\r\n\r\n") {
                        break end + 4;
                    }
                };
                let headers = String::from_utf8_lossy(&request[..header_end]);
                let length: usize = headers.lines().find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    name.eq_ignore_ascii_case("content-length").then(|| value.trim().parse().unwrap())
                }).expect("multipart import must state its length");
                assert!(header_end + length < 32 * 1024);
                while request.len() < header_end + length {
                    let mut chunk = [0; 4096];
                    let count = socket.read(&mut chunk).await.unwrap();
                    assert!(count > 0, "import closed before its body arrived");
                    request.extend_from_slice(&chunk[..count]);
                }
                let body = serde_json::to_vec(&receipt).unwrap();
                let status = if redirect { "302 Found" } else { "200 OK" };
                let redirect_header = if redirect { location.as_str() } else { "" };
                let response = format!("HTTP/1.1 {status}\r\n{redirect_header}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                socket.write_all(response.as_bytes()).await.unwrap();
                socket.write_all(&body).await.unwrap();
                socket.shutdown().await.unwrap();
                drop(socket);
                let followed = redirect && tokio::time::timeout(
                    std::time::Duration::from_millis(500), listener.accept()
                ).await.is_ok();
                (request, followed)
            }).await.expect("mock import connection exceeded five seconds")
        });
        (endpoint, task)
    }

    #[cfg(unix)]
    async fn finish_raw_import_api(
        mut task: tokio::task::JoinHandle<(Vec<u8>, bool)>,
    ) -> (Vec<u8>, bool) {
        match tokio::time::timeout(std::time::Duration::from_secs(5), &mut task).await {
            Ok(result) => result.expect("mock import server failed"),
            Err(_) => {
                task.abort();
                let _ = task.await;
                panic!("mock import server join exceeded five seconds");
            }
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn publication_file_import_accepts_the_provider_cid_and_pinned_request() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("public artifact with spaces");
        std::fs::write(&file, b"public fixture").unwrap();
        let cid = import_fixture_raw_cid(b"public fixture");
        let provider = import_provider_fixture(
            temp.path(),
            serde_json::json!({"status":"ok","data":{"cid":cid}}),
            0,
        );
        let imported = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            super::import_publication_file(&provider, &file),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(imported, cid);
        super::require_import_cid(&imported, &cid).unwrap();
        assert_eq!(
            import_fixture_requests(&provider),
            vec![
                serde_json::json!({"op":"init","config":{}}),
                serde_json::json!({"op":"add_path","path":file,"pin":true}),
            ]
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn publication_file_import_refuses_provider_failure_and_invalid_cid_receipts() {
        for (receipt, status, expected) in [
            (
                serde_json::json!({"status":"ok","data":{}}),
                7,
                "provider import failed",
            ),
            (
                serde_json::json!({"status":"error","message":"fixture refusal"}),
                0,
                "provider refused import",
            ),
            (
                serde_json::json!({"status":"ok","data":{}}),
                0,
                "receipt lacks a CID",
            ),
            (
                serde_json::json!({"status":"ok","data":{"cid":42}}),
                0,
                "receipt lacks a CID",
            ),
            (
                serde_json::json!({"status":"ok","data":{"cid":"invalid-cid"}}),
                0,
                "receipt has an invalid CID",
            ),
        ] {
            let temp = tempfile::tempdir().unwrap();
            let file = temp.path().join("public artifact");
            std::fs::write(&file, b"public fixture").unwrap();
            let provider = import_provider_fixture(temp.path(), receipt, status);
            let error = tokio::time::timeout(
                std::time::Duration::from_secs(5),
                super::import_publication_file(&provider, &file),
            )
            .await
            .unwrap()
            .unwrap_err();
            assert!(error.to_string().contains(expected), "{error}");
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn raw_publication_import_refuses_provider_failure_and_remote_endpoint() {
        for (receipt, expected) in [
            (
                serde_json::json!({"status":"error"}),
                "provider refused import",
            ),
            (
                serde_json::json!({"status":"ok","data":{}}),
                "API endpoint missing",
            ),
            (
                serde_json::json!({"status":"ok","data":{"api_endpoint":"http://192.0.2.1:5001"}}),
                "non-loopback",
            ),
            (
                serde_json::json!({"status":"ok","data":{"api_endpoint":"https://example.invalid"}}),
                "non-loopback",
            ),
        ] {
            let temp = tempfile::tempdir().unwrap();
            let provider = import_provider_fixture(temp.path(), receipt, 0);
            let error = tokio::time::timeout(
                std::time::Duration::from_secs(5),
                super::import_publication_raw_block(
                    &provider,
                    "model-catalog.json",
                    b"public catalog".to_vec(),
                ),
            )
            .await
            .unwrap()
            .unwrap_err();
            assert!(error.to_string().contains(expected), "{error}");
            assert_eq!(
                import_fixture_requests(&provider),
                vec![
                    serde_json::json!({"op":"init","config":{}}),
                    serde_json::json!({"op":"status"})
                ]
            );
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn raw_publication_catalog_import_posts_exact_bytes_and_raw_cid_parameters() {
        let catalog = br#"{"payload":{"schema":"elastos.model.catalog/v1","entries":[]}}"#;
        let expected = import_fixture_raw_cid(catalog);
        let (endpoint, server) =
            raw_import_api_fixture(serde_json::json!({"Key":expected}), false).await;
        let temp = tempfile::tempdir().unwrap();
        let provider = import_provider_fixture(
            temp.path(),
            serde_json::json!({"status":"ok","data":{"api_endpoint":endpoint}}),
            0,
        );
        let result = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            super::import_publication_raw_block(&provider, "model-catalog.json", catalog.to_vec()),
        )
        .await
        .unwrap();
        let (request, followed) = finish_raw_import_api(server).await;
        let actual = result.unwrap();
        super::require_import_cid(&actual, &expected).unwrap();
        assert!(!followed);
        let text = std::str::from_utf8(&request).unwrap();
        let mut first_line = text.lines().next().unwrap().split_whitespace();
        assert_eq!(first_line.next(), Some("POST"));
        let target =
            url::Url::parse(&format!("http://fixture{}", first_line.next().unwrap())).unwrap();
        assert_eq!(target.path(), "/api/v0/block/put");
        let parameters: BTreeMap<_, _> = target
            .query_pairs()
            .map(|(key, value)| (key.into_owned(), value.into_owned()))
            .collect();
        assert_eq!(
            parameters,
            BTreeMap::from([
                ("cid-codec".to_owned(), "raw".to_owned()),
                ("mhtype".to_owned(), "sha2-256".to_owned()),
                ("pin".to_owned(), "true".to_owned()),
            ])
        );
        assert!(text
            .to_ascii_lowercase()
            .contains("multipart/form-data; boundary="));
        assert!(text
            .to_ascii_lowercase()
            .contains("name=\"file\"; filename=\"model-catalog.json\""));
        let (headers, _) = text.split_once("\r\n\r\n").unwrap();
        let content_type = headers
            .lines()
            .find_map(|line| {
                let (name, value) = line.split_once(':')?;
                name.eq_ignore_ascii_case("content-type").then_some(value)
            })
            .unwrap();
        let boundary = content_type
            .split_once("boundary=")
            .unwrap()
            .1
            .trim()
            .trim_matches('"');
        let multipart = &request[headers.len() + 4..];
        let file_start = multipart
            .windows(4)
            .position(|bytes| bytes == b"\r\n\r\n")
            .unwrap()
            + 4;
        let trailer = format!("\r\n--{boundary}--\r\n");
        let uploaded = multipart[file_start..]
            .strip_suffix(trailer.as_bytes())
            .unwrap();
        assert_eq!(uploaded, &catalog[..]);
        assert_eq!(
            import_fixture_requests(&provider)[1],
            serde_json::json!({"op":"status"})
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn raw_publication_import_refuses_missing_and_changed_cid_receipts() {
        let bytes = b"public catalog";
        let expected = import_fixture_raw_cid(bytes);
        for receipt in [
            serde_json::json!({}),
            serde_json::json!({"Key":"invalid-cid"}),
            serde_json::json!({"Key":import_fixture_raw_cid(b"other bytes")}),
        ] {
            let (endpoint, server) = raw_import_api_fixture(receipt.clone(), false).await;
            let temp = tempfile::tempdir().unwrap();
            let provider = import_provider_fixture(
                temp.path(),
                serde_json::json!({"status":"ok","data":{"api_endpoint":endpoint}}),
                0,
            );
            let result = tokio::time::timeout(
                std::time::Duration::from_secs(5),
                super::import_publication_raw_block(
                    &provider,
                    "model-catalog.json",
                    bytes.to_vec(),
                ),
            )
            .await
            .unwrap();
            finish_raw_import_api(server).await;
            if receipt.get("Key").is_none() {
                assert!(result
                    .unwrap_err()
                    .to_string()
                    .contains("receipt lacks its CID"));
            } else {
                assert!(super::require_import_cid(&result.unwrap(), &expected).is_err());
            }
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn raw_publication_import_keeps_redirects_on_the_first_loopback_endpoint() {
        let (endpoint, server) =
            raw_import_api_fixture(serde_json::json!({"redirect":"required"}), true).await;
        let temp = tempfile::tempdir().unwrap();
        let provider = import_provider_fixture(
            temp.path(),
            serde_json::json!({"status":"ok","data":{"api_endpoint":endpoint}}),
            0,
        );
        let result = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            super::import_publication_raw_block(
                &provider,
                "model-catalog.json",
                b"public catalog".to_vec(),
            ),
        )
        .await
        .unwrap();
        let (_, followed) = finish_raw_import_api(server).await;
        assert!(result.is_err());
        assert!(!followed, "raw import followed a loopback redirect");
    }

    #[test]
    fn saved_public_pin_changes_require_approval_and_exact_confirmation() {
        let old = "did:key:z6MktwupdmLXVVqTzCw4i46r4uGyosGXRnR3XjN4Zq7oMMsw";
        let new = "did:key:z6MkvDqGT54cXesYGvABpF1UapVNwjCqRcafi4Px6Thv5T3Z";
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("publish-state.json");
        let state = PublishState {
            publisher_did: Some(old.to_owned()),
            ..Default::default()
        };
        save_publish_state(&path, &state).unwrap();
        let before = std::fs::read(&path).unwrap();
        assert!(super::publication_pin_change(&state, new, false).is_err());
        assert!(super::publication_pin_change(&state, "did:key:invalid", true).is_err());
        assert!(!super::publication_pin_change(&state, old, false).unwrap());
        assert!(super::publication_pin_change(&state, new, true).unwrap());
        for answer in [
            String::new(),
            "\n".to_owned(),
            format!("{old}\n"),
            format!(" {new}\n"),
            "x".repeat(1024),
        ] {
            assert!(
                super::confirm_publication_pin(new, &mut std::io::Cursor::new(answer)).is_err()
            );
            assert_eq!(std::fs::read(&path).unwrap(), before);
        }
        super::confirm_publication_pin(new, &mut std::io::Cursor::new(format!("{new}\n"))).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), before);
        let legacy = PublishState {
            last_release_cid: Some("existing-release".to_owned()),
            ..Default::default()
        };
        assert!(super::publication_pin_change(&legacy, new, false).is_err());
        assert!(super::publication_pin_change(&legacy, new, true).unwrap());
        assert!(!super::publication_pin_change(&PublishState::default(), new, false).unwrap());
    }

    #[test]
    fn publication_receipt_refuses_changed_cids_and_broken_previous_links() {
        let state = PublishState {
            last_release_cid: Some("previous-release".to_owned()),
            last_head_cid: Some("previous-head".to_owned()),
            ..Default::default()
        };
        let head =
            serde_json::to_vec(&serde_json::json!({"payload":{"prev_head_cid":"previous-head"}}))
                .unwrap();
        let release = serde_json::to_vec(
            &serde_json::json!({"payload":{"prev_release_cid":"previous-release"}}),
        )
        .unwrap();
        super::validate_publication_chain(&state, &head, &release, "next-release").unwrap();
        assert!(super::validate_publication_chain(
            &state,
            br#"{"payload":{"prev_head_cid":null}}"#,
            &release,
            "next-release"
        )
        .is_err());
        assert!(super::validate_publication_chain(
            &state,
            &head,
            br#"{"payload":{"prev_release_cid":null}}"#,
            "next-release"
        )
        .is_err());
        assert!(super::require_import_cid("changed-cid", "signed-cid").is_err());
        super::require_import_cid("signed-cid", "signed-cid").unwrap();
        assert!(
            super::validate_publication_chain(&state, &head, &release, "previous-release").is_err()
        );
    }

    #[cfg(unix)]
    #[test]
    fn publisher_pin_receipt_refuses_links_and_oversized_files() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real-state.json");
        save_publish_state(&real, &PublishState::default()).unwrap();
        let link = dir.path().join("publish-state.json");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        assert!(load_publish_state(&link).is_err());
        std::fs::remove_file(link).unwrap();
        std::fs::write(&real, vec![b' '; 65537]).unwrap();
        assert!(load_publish_state(&real).is_err());
        assert!(load_publish_state(dir.path()).is_err());
    }

    #[test]
    fn test_publish_state_round_trip() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("publish-state.json");
        let state = PublishState {
            publisher_did: Some("did:key:fixture".to_string()),
            last_release_cid: Some("release-cid".to_string()),
            last_head_cid: Some("head-cid".to_string()),
            last_version: Some("0.11.0".to_string()),
            last_published_at: Some(42),
        };
        save_publish_state(&path, &state).unwrap();
        assert_eq!(load_publish_state(&path).unwrap(), state);
    }

    #[test]
    fn test_discover_available_capsules_reads_workspace_layout() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let manifests = load_capsule_manifests(&root).unwrap();
        let home = select_capsules("home", &[], &manifests).unwrap();
        for name in ["chat-room", "home-cli", "ipfs-provider"] {
            assert!(home.iter().any(|item| item == name), "{name}");
        }
        for name in &home {
            let dir = resolve_capsule_dir(&root, name).unwrap();
            assert!(dir.join("capsule.json").is_file(), "{name}");
        }
        for name in [
            "library",
            "marketplace",
            "assistant",
            "wallet-walletconnect",
        ] {
            assert!(home.iter().any(|item| item == name), "{name}");
            assert!(manifests[name].is_component_capsule(), "{name}");
        }
    }

    #[test]
    fn test_publish_rejects_invalid_and_placeholder_manifests() {
        let path = Path::new("capsule.json");
        let mut manifest = test_manifest("sample", &[]);
        manifest.description = Some("Useful sample".to_string());
        manifest.author = Some("publisher".to_string());
        validate_publishable_manifest(path, &manifest).unwrap();

        manifest.schema = "wrong".to_string();
        assert!(validate_publishable_manifest(path, &manifest)
            .unwrap_err()
            .to_string()
            .contains("Invalid capsule manifest"));

        manifest.schema = elastos_common::SCHEMA_V1.to_string();
        manifest.author = Some("local-development".to_string());
        assert!(validate_publishable_manifest(path, &manifest)
            .unwrap_err()
            .to_string()
            .contains("placeholder author"));

        manifest.author = None;
        assert!(validate_publishable_manifest(path, &manifest)
            .unwrap_err()
            .to_string()
            .contains("must declare an author"));

        manifest.author = Some("publisher".to_string());
        manifest.description = None;
        assert!(validate_publishable_manifest(path, &manifest)
            .unwrap_err()
            .to_string()
            .contains("must declare a description"));
    }

    #[test]
    fn test_changed_capsules_reports_new_updated_and_removed_entries() {
        let previous = ReleaseLedgerPlatform {
            binary_cid: "old-binary".to_string(),
            components_cid: "old-components".to_string(),
            capsules: BTreeMap::from([
                ("chat".to_string(), "cid-chat-1".to_string()),
                ("removed-provider".to_string(), "cid-removed-1".to_string()),
            ]),
        };
        let current = BTreeMap::from([
            ("chat".to_string(), "cid-chat-2".to_string()),
            ("did-provider".to_string(), "cid-did-1".to_string()),
        ]);
        assert_eq!(
            changed_capsules(Some(&previous.capsules), &current),
            vec![
                "chat".to_string(),
                "did-provider".to_string(),
                "removed-provider".to_string()
            ]
        );
    }

    #[test]
    fn test_build_release_ledger_entry_keeps_three_platforms_distinct() {
        let temp = tempfile::tempdir().unwrap();
        let artifacts_dir = temp.path();
        let platforms = ["x86_64-linux", "aarch64-linux", "aarch64-darwin"];
        let descriptors = platforms
            .iter()
            .map(|platform| {
                (
                    *platform,
                    serde_json::json!({
                        "binary": { "cid": format!("binary-{platform}") },
                        "components": { "cid": format!("components-{platform}") }
                    }),
                )
            })
            .collect::<BTreeMap<_, _>>();
        std::fs::write(
            artifacts_dir.join("release.json"),
            serde_json::json!({
                "payload": {
                    "channel": "stable",
                    "version": "0.11.0",
                    "released_at": 42,
                    "platforms": descriptors
                },
                "signer_did": "did:key:z6Mktest"
            })
            .to_string(),
        )
        .unwrap();
        std::fs::write(
            artifacts_dir.join("release-head.json"),
            serde_json::json!({ "payload": { "latest_release_cid": "release-cid" } }).to_string(),
        )
        .unwrap();
        for platform in platforms {
            std::fs::write(
                artifacts_dir.join(format!("components-{platform}.json")),
                serde_json::json!({
                    "external": {},
                    "profiles": {},
                    "capsules": {
                        "home": { "cid": format!("home-{platform}"), "sha256": "a", "size": 1, "platforms": [platform] }
                    }
                })
                .to_string(),
            )
            .unwrap();
        }
        // Old architecture-only files can remain from a previous publication.
        // They must never substitute for either ARM platform's actual manifest.
        std::fs::copy(
            artifacts_dir.join("components-x86_64-linux.json"),
            artifacts_dir.join("components-x86_64.json"),
        )
        .unwrap();
        std::fs::copy(
            artifacts_dir.join("components-aarch64-linux.json"),
            artifacts_dir.join("components-aarch64.json"),
        )
        .unwrap();

        let read = || {
            build_release_ledger_entry(
                artifacts_dir,
                "release-cid",
                "head-cid",
                &["home".to_string()],
            )
        };
        let entry = read().unwrap();
        assert_eq!(entry.version, "0.11.0");
        assert_eq!(entry.channel, "stable");
        assert_eq!(entry.release_cid, "release-cid");
        assert_eq!(entry.head_cid, "head-cid");
        assert_eq!(entry.signer_did, "did:key:z6Mktest");
        assert_eq!(entry.platforms.len(), 3);
        for platform in platforms {
            let record = &entry.platforms[platform];
            assert_eq!(record.binary_cid, format!("binary-{platform}"));
            assert_eq!(record.components_cid, format!("components-{platform}"));
            assert_eq!(record.capsules["home"], format!("home-{platform}"));
        }
        std::fs::remove_file(artifacts_dir.join("components-aarch64-darwin.json")).unwrap();
        assert!(read()
            .unwrap_err()
            .to_string()
            .contains("components-aarch64-darwin.json"));
    }

    #[test]
    fn test_validate_publish_inputs_requires_rootfs_artifacts_for_skip_rootfs() {
        let temp = tempfile::tempdir().unwrap();
        let options = PublishReleaseOptions {
            version: "0.11.0".to_string(),
            channel: "stable".to_string(),
            profile: "home".to_string(),
            skip_build: false,
            skip_rootfs: true,
            cross: None,
            capsules: Vec::new(),
            platform_inputs: Vec::new(),
            preview_platform: None,
            prepare_only: None,
            signed_publication: None,
            allow_signer_rotation: false,
            publisher_did: None,
            dry_run: true,
            preflight_only: false,
            public_url: false,
            public_with_sudo: false,
            gateway_addr: "127.0.0.1:8090".to_string(),
            public_timeout: 60,
            ipfs_provider_bin: None,
        };
        let err =
            validate_publish_inputs(&options, temp.path(), &["chat".to_string()]).unwrap_err();
        assert!(err.to_string().contains("--skip-rootfs requested"));
    }

    #[test]
    fn test_validate_publish_inputs_requires_cross_binary_for_skip_build() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(temp.path().join("elastos/target/release")).unwrap();
        std::fs::write(temp.path().join("elastos/target/release/elastos"), b"bin").unwrap();

        let options = PublishReleaseOptions {
            version: "0.11.0".to_string(),
            channel: "stable".to_string(),
            profile: "home".to_string(),
            skip_build: true,
            skip_rootfs: false,
            cross: Some("aarch64".to_string()),
            capsules: Vec::new(),
            platform_inputs: Vec::new(),
            preview_platform: None,
            prepare_only: None,
            signed_publication: None,
            allow_signer_rotation: false,
            publisher_did: None,
            dry_run: true,
            preflight_only: false,
            public_url: false,
            public_with_sudo: false,
            gateway_addr: "127.0.0.1:8090".to_string(),
            public_timeout: 60,
            ipfs_provider_bin: None,
        };
        let err =
            validate_publish_inputs(&options, temp.path(), &["chat".to_string()]).unwrap_err();
        assert!(err
            .to_string()
            .contains("--cross aarch64 with --skip-build requested"));

        let selected = super::HOME_PUBLISH_CAPSULES
            .iter()
            .map(|name| (*name).to_string())
            .collect::<Vec<_>>();
        let target_dir = super::cargo_target_dir(temp.path());
        let gnu = target_dir.join("aarch64-unknown-linux-gnu/release/elastos");
        std::fs::create_dir_all(gnu.parent().unwrap()).unwrap();
        std::fs::write(&gnu, b"stale gnu build").unwrap();
        let err = validate_publish_inputs(&options, temp.path(), &selected).unwrap_err();
        assert!(err.to_string().contains("aarch64-unknown-linux-musl"));

        let musl = target_dir.join("aarch64-unknown-linux-musl/release/elastos");
        std::fs::create_dir_all(musl.parent().unwrap()).unwrap();
        std::fs::write(&musl, b"publisher musl build").unwrap();
        validate_publish_inputs(&options, temp.path(), &selected).unwrap();
    }

    #[test]
    fn test_validate_publish_inputs_requires_cross_rootfs_artifacts_for_skip_rootfs() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(temp.path().join("artifacts")).unwrap();
        std::fs::write(
            temp.path().join("artifacts/chat.capsule.tar.gz"),
            b"capsule",
        )
        .unwrap();

        let options = PublishReleaseOptions {
            version: "0.11.0".to_string(),
            channel: "stable".to_string(),
            profile: "home".to_string(),
            skip_build: false,
            skip_rootfs: true,
            cross: Some("aarch64".to_string()),
            capsules: Vec::new(),
            platform_inputs: Vec::new(),
            preview_platform: None,
            prepare_only: None,
            signed_publication: None,
            allow_signer_rotation: false,
            publisher_did: None,
            dry_run: true,
            preflight_only: false,
            public_url: false,
            public_with_sudo: false,
            gateway_addr: "127.0.0.1:8090".to_string(),
            public_timeout: 60,
            ipfs_provider_bin: None,
        };
        let err =
            validate_publish_inputs(&options, temp.path(), &["chat".to_string()]).unwrap_err();
        assert!(err
            .to_string()
            .contains("--cross aarch64 with --skip-rootfs requested"));
    }

    #[test]
    fn test_validate_publish_inputs_rejects_unknown_channel() {
        let temp = tempfile::tempdir().unwrap();
        let options = PublishReleaseOptions {
            version: "0.11.0".to_string(),
            channel: "nightly".to_string(),
            profile: "home".to_string(),
            skip_build: false,
            skip_rootfs: false,
            cross: None,
            capsules: Vec::new(),
            platform_inputs: Vec::new(),
            preview_platform: None,
            prepare_only: None,
            signed_publication: None,
            allow_signer_rotation: false,
            publisher_did: None,
            dry_run: false,
            preflight_only: false,
            public_url: false,
            public_with_sudo: false,
            gateway_addr: "127.0.0.1:8090".to_string(),
            public_timeout: 60,
            ipfs_provider_bin: None,
        };
        let err =
            validate_publish_inputs(&options, temp.path(), &["chat".to_string()]).unwrap_err();
        assert!(err.to_string().contains("Allowed channels"));
    }
}
