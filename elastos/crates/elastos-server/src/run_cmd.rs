use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Do an app's call to its Home on this thread, for as long as the command
/// runs. The command can end while a call is open, and nothing stops a thread
/// that waits: it would go on with the command's clock taken away, and crash.
/// So the command holds the sender of `running`, and a call ends with it.
pub(crate) fn answer_while_running<T>(
    clock: &tokio::runtime::Handle,
    running: &tokio::sync::watch::Receiver<()>,
    call: impl std::future::Future<Output = Result<T, String>>,
) -> Result<T, String> {
    let mut running = running.clone();
    clock.block_on(async {
        tokio::select! {
            biased;
            _ = running.changed() => Err("the command has ended".to_string()),
            answer = call => answer,
        }
    })
}

/// The calls that a command's app makes to its Home, and the session they use.
pub(crate) struct AppCalls {
    command: tokio::sync::watch::Sender<()>,
    home: Arc<tokio::sync::OnceCell<(String, String)>>,
}

impl AppCalls {
    /// `home` is the address of Home and this command's own client session,
    /// once there is one.
    pub(crate) fn new(
        home: Arc<tokio::sync::OnceCell<(String, String)>>,
    ) -> (Self, tokio::sync::watch::Receiver<()>) {
        let (command, running) = tokio::sync::watch::channel(());
        (Self { command, home }, running)
    }

    /// Runs the app. However it ends, its open calls end with it, and Home
    /// takes its open questions out of the owner's Inbox. The app's future is
    /// large, so it waits on the heap and not on the command's stack.
    pub(crate) fn end_with<T>(
        self,
        app: impl std::future::Future<Output = anyhow::Result<T>>,
    ) -> impl std::future::Future<Output = anyhow::Result<T>> {
        let app = Box::pin(app);
        async move {
            let ended = tokio::select! {
                ended = app => ended,
                () = told_to_end() => Err(anyhow::anyhow!("The command was told to end, so this app has ended.")),
            };
            drop(self.command);
            if let Some((api_url, client_token)) = self.home.get() {
                let told = crate::runtime_control::take_back_questions(api_url, client_token).await;
                if let Err(error) = told {
                    tracing::debug!(%error, "Home did not take back the app's open questions");
                }
            }
            ended
        }
    }
}

/// Waits for Ctrl+C or a request to end. The command then has as long as every
/// other command to finish.
async fn told_to_end() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        let streams = (
            signal(SignalKind::interrupt()),
            signal(SignalKind::terminate()),
        );
        let (Ok(mut interrupt), Ok(mut terminate)) = streams else {
            return std::future::pending().await;
        };
        tokio::select! {
            _ = interrupt.recv() => {}
            _ = terminate.recv() => {}
        }
    }
    #[cfg(not(unix))]
    if tokio::signal::ctrl_c().await.is_err() {
        return std::future::pending().await;
    }
    std::thread::spawn(|| {
        std::thread::sleep(std::time::Duration::from_secs(2));
        std::process::exit(1);
    });
}

/// Route an admitted Component's bus calls through the operator Runtime.
/// The ceiling comes from the active instance, after bundle admission.
#[must_use]
fn configure_component_bridge(
    runtime: &Arc<elastos_server::runtime::Runtime>,
    data_dir: &Path,
) -> AppCalls {
    let session = Arc::new(tokio::sync::OnceCell::<(String, String)>::new());
    let (calls, running) = AppCalls::new(session.clone());
    let bridge_runtime = Arc::downgrade(runtime);
    let audit_data_dir = data_dir.to_path_buf();
    let hostcall_handle = tokio::runtime::Handle::current();
    runtime.set_bridge_hostcall(Arc::new(move |line, capsule_id, principal_id| {
        let runtime = bridge_runtime
            .upgrade()
            .ok_or_else(|| "Component Runtime has ended".to_string())?;
        let manifest_capabilities = runtime
            .bridge_bounds_for_capsule(capsule_id)
            .ok_or_else(|| "Component has no admitted bridge ceiling".to_string())?;
        let response = answer_while_running(&hostcall_handle, &running, async {
            let (api_url, client_token) = session
                .get_or_try_init(|| async {
                    let coords = operator_runtime_coords()
                        .await
                        .map_err(|error| error.to_string())?;
                    let tokens = crate::runtime_control::attach_to_runtime(&coords)
                        .await
                        .map_err(|error| error.to_string())?;
                    Ok::<_, String>((coords.api_url, tokens.client_token))
                })
                .await?;
            elastos_server::resource_bridge::handle_remote_request_with_audit_dir(
                line,
                api_url,
                client_token,
                capsule_id,
                &manifest_capabilities,
                principal_id,
                Some(audit_data_dir.as_path()),
            )
            .await
            .map_err(|error| error.to_string())
        })?;
        serde_json::to_string(&response).map_err(|error| error.to_string())
    }));
    calls
}

pub async fn run_capsule(
    path: Option<PathBuf>,
    cid: Option<String>,
    with: Vec<String>,
    carrier_addr: Option<String>,
    dev_unsigned_component: bool,
    capsule_args: Vec<String>,
) -> anyhow::Result<()> {
    if dev_unsigned_component && (!with.is_empty() || carrier_addr.is_some() || cid.is_some()) {
        anyhow::bail!("--dev-unsigned-component takes only a local Component folder");
    }
    if let Some(plan) = resolve_provider_host_plan(
        path.as_deref(),
        cid.as_deref(),
        &with,
        carrier_addr.as_deref(),
    )? {
        if !capsule_args.is_empty() {
            anyhow::bail!(
                "a native provider host takes no capsule arguments; got: {}",
                capsule_args.join(" ")
            );
        }
        return crate::provider_host::run(plan).await;
    }
    if !with.is_empty() || carrier_addr.is_some() {
        anyhow::bail!(
            "--with and --carrier-addr apply only when hosting a native provider; supported providers are: {}",
            crate::provider_host::ProviderPlane::supported_set()
        );
    }

    let expected_cid = cid
        .as_deref()
        .map(crate::requested_bundle_cid)
        .transpose()?;
    let capsule_dir = resolve_capsule_dir(path, cid).await?;
    // A pinned Component manifest has keys the legacy manifest reader does
    // not know. Select this path by its type and ABI; staged admission reads
    // and verifies the complete manifest before anything runs.
    let component = is_component_bundle(&capsule_dir).await?;
    let manifest = match component {
        true => None,
        false => load_valid_manifest_if_present(&capsule_dir).await?,
    };
    let data_dir = crate::default_data_dir();
    let kind = manifest.as_ref().map(|manifest| manifest.execution_type());
    if kind == Some(elastos_common::CapsuleType::Data) {
        // It takes the place of the running Home, so it cannot ask that Home.
        crate::runtime_control::refuse_with_a_passphrase(&data_dir).await?;
    }
    // After the fetch, which can take long, and before anything starts.
    crate::runtime_control::refuse_start_while_home_is_locked(&data_dir).await?;
    if component {
        return if dev_unsigned_component {
            run_unsigned_development_component(&capsule_dir, capsule_args).await
        } else {
            run_staged_component(&capsule_dir, capsule_args, expected_cid.as_ref()).await
        };
    }
    if dev_unsigned_component {
        anyhow::bail!("--dev-unsigned-component requires a Component manifest");
    }
    if let Some(ref manifest) = manifest {
        match manifest.execution_type() {
            elastos_common::CapsuleType::WebProjection => {
                anyhow::bail!("Web projection '{}' opens through Home", manifest.name);
            }
            elastos_common::CapsuleType::NativeHost => {
                anyhow::bail!(
                    "Native host helper '{}' is launched only by Runtime",
                    manifest.name
                );
            }
            elastos_common::CapsuleType::NativeProvider => {
                anyhow::bail!("Native provider '{}' is launched only through trusted Runtime components; capsule manifests grant no native execution", manifest.name);
            }
            elastos_common::CapsuleType::MicroVM => {
                let runtime =
                    crate::create_folder_runtime(crate::default_data_dir().join("storage")).await?;
                let admission = runtime
                    .admit_folder_with_signer(&capsule_dir, expected_cid.as_ref())
                    .await?;
                let admitted =
                    elastos_server::bundle_admission::ordinary_manifest(admission.manifest())?;
                anyhow::ensure!(
                    admitted.execution_type() == elastos_common::CapsuleType::MicroVM,
                    "bundle_cid_mismatch: capsule type changed before admission"
                );
                return run_microvm_via_operator_runtime(&admitted, admission.cid(), &capsule_args)
                    .await;
            }
            elastos_common::CapsuleType::Wasm => {
                if !manifest.is_component_capsule() {
                    anyhow::bail!(
                        "WASI Preview 1 capsules are not supported; '{}' must use runtime_abi=\"elastos.component/v1\"",
                        manifest.name
                    );
                }
                return run_staged_component(&capsule_dir, capsule_args, expected_cid.as_ref())
                    .await;
            }
            elastos_common::CapsuleType::Data => {
                let host_lock = elastos_server::host_lock::acquire_host_process_lock(
                    &data_dir,
                    "run",
                    "pending admission",
                )?;
                let runtime = crate::create_folder_runtime(data_dir.join("storage")).await?;
                let folders =
                    crate::admitted_web_folders(&runtime, &capsule_dir, expected_cid.as_ref())
                        .await?;
                anyhow::ensure!(
                    folders.manifest.execution_type() == elastos_common::CapsuleType::Data,
                    "bundle_cid_mismatch: capsule type changed before admission"
                );
                let addr = crate::find_free_local_addr()?;
                host_lock.set_host_process_addr(&addr)?;
                return crate::serve_web_capsule(runtime, folders, &addr, true, Some(20)).await;
            }
            _ => {}
        }
    }

    let runtime = crate::create_folder_runtime(data_dir.join("storage")).await?;
    let app = async {
        let handle = runtime
            .run_signed_folder(&capsule_dir, capsule_args, expected_cid.as_ref())
            .await?;

        match handle.manifest.capsule_type {
            elastos_common::CapsuleType::Wasm => {}
            _ => {
                println!(
                    "Capsule '{}' running (ID: {})",
                    handle.manifest.name, handle.id
                );
                println!("Press Ctrl+C to stop...");
                tokio::signal::ctrl_c().await?;
                println!("\nStopping capsule...");
                runtime.stop(&handle).await?;
                println!("Capsule stopped.");
            }
        }
        Ok(())
    };
    crate::runtime_control::while_home_stays_open(&data_dir, &runtime, app).await
}

/// `elastos run --bundle <cid>`: start a bundle from this Home's store of
/// bundles named by CID: a program, or content, for which the program of
/// its viewer starts (the name printed is then that program's, the signer
/// the content's). The Runtime is made as `stage-bundle` makes it, so
/// the keys asked are the keys that staging asked. This path fetches nothing
/// and attaches to no running Runtime, and no bridge handler is installed
/// here. So a capsule whose manifest has asks has nothing to ask through:
/// its call to the bridge is answered "unavailable" before any ceiling is
/// looked at. One without asks is sealed.
pub async fn run_bundle(cid: &str) -> anyhow::Result<()> {
    let data_dir = crate::default_data_dir();
    let runtime = crate::create_runtime(data_dir.join("storage")).await?;
    match elastos_server::provider_install::begin_stored_bundle(&data_dir, cid, &runtime).await? {
        elastos_server::provider_install::StoredBundleStart::Finished { name, signer_did } => {
            println!(
                "{}",
                serde_json::json!({
                    "cid": cid,
                    "name": name,
                    "signer_did": signer_did,
                    "ended": "ok",
                })
            );
        }
        elastos_server::provider_install::StoredBundleStart::Provider(session) => {
            println!("{}", serde_json::json!({"cid": cid, "started": "provider"}));
            let exit_watch = session.exit_watch();
            tokio::select! {
                signal = tokio::signal::ctrl_c() => {
                    let received = signal;
                    session.shutdown(&runtime).await;
                    received?;
                }
                exit = elastos_server::provider_install::provider_run_ended(exit_watch) => {
                    session.shutdown(&runtime).await;
                    return exit;
                }
            }
        }
    }
    Ok(())
}

/// Whether `elastos run` would host this target as a native provider.
pub fn names_a_provider(target: &Path) -> bool {
    let name = target.to_str();
    !target.is_dir() && name.is_some_and(crate::provider_host::names_a_provider)
}

/// Decide whether this `elastos run` invocation hosts a native provider.
///
/// App-capsule behavior is untouched: a `--cid` run and any target that is an
/// existing capsule directory take the capsule path exactly as before. Only a
/// target that cannot be a capsule directory is read as a provider, so an
/// unknown one fails closed naming the supported set instead of dying on a
/// missing `capsule.json`.
fn resolve_provider_host_plan(
    path: Option<&Path>,
    cid: Option<&str>,
    with: &[String],
    carrier_addr: Option<&str>,
) -> anyhow::Result<Option<crate::provider_host::ProviderHostPlan>> {
    if cid.is_some() {
        return Ok(None);
    }
    let Some(target) = path else {
        return Ok(None);
    };
    if target.is_dir() {
        return Ok(None);
    }
    let target = target
        .to_str()
        .ok_or_else(|| anyhow::anyhow!("run target must be valid UTF-8"))?;

    crate::provider_host::ProviderHostPlan::resolve(
        crate::default_data_dir(),
        target,
        with,
        carrier_addr,
    )
    .map(Some)
    .map_err(|err| err.context(format!("'{target}' is not an existing capsule directory")))
}

async fn resolve_capsule_dir(
    path: Option<PathBuf>,
    cid: Option<String>,
) -> anyhow::Result<PathBuf> {
    if let Some(cid) = cid {
        tracing::info!("Running capsule from CID: {}", cid);
        let content_registry = crate::get_content_registry().await?;
        return elastos_server::content::prepare_capsule_from_content_provider(
            &content_registry,
            &cid,
        )
        .await;
    }

    if let Some(path) = path {
        tracing::info!("Running capsule from: {}", path.display());
        return Ok(path);
    }

    anyhow::bail!("Either path or --cid must be specified");
}

async fn load_valid_manifest_if_present(
    capsule_dir: &Path,
) -> anyhow::Result<Option<elastos_common::CapsuleManifest>> {
    let manifest_path = capsule_dir.join("capsule.json");
    if !manifest_path.exists() {
        return Ok(None);
    }

    let data = elastos_common::capsule_manifest_file::read(&manifest_path)?;
    let manifest = elastos_server::bundle_admission::ordinary_manifest(&data)?;
    manifest
        .validate()
        .map_err(|e| anyhow::anyhow!("Invalid manifest: {}", e))?;
    Ok(Some(manifest))
}

async fn is_component_bundle(capsule_dir: &Path) -> anyhow::Result<bool> {
    let manifest = capsule_dir.join("capsule.json");
    if !manifest.exists() {
        return Ok(false);
    }
    let value: serde_json::Value =
        serde_json::from_slice(&elastos_common::capsule_manifest_file::read(&manifest)?)?;
    if value.get("bus_contract").and_then(|item| item.as_str())
        == Some(elastos_common::ELASTOS_BUS_V2_CONTRACT)
        || value["wit_interfaces"]
            .as_object()
            .is_some_and(|pins| !pins.is_empty())
    {
        anyhow::bail!(crate::runtime::BOUNDED_V2_REFUSAL);
    }
    Ok(
        value.get("type").and_then(|value| value.as_str()) == Some("wasm")
            && value.get("runtime_abi").and_then(|value| value.as_str())
                == Some("elastos.component/v1"),
    )
}

async fn run_staged_component(
    capsule_dir: &Path,
    capsule_args: Vec<String>,
    expected_cid: Option<&elastos_bundle_identity::LabCid>,
) -> anyhow::Result<()> {
    let data_dir = crate::default_data_dir();
    let runtime = Arc::new(crate::create_runtime(data_dir.join("storage")).await?);
    let calls = configure_component_bridge(&runtime, &data_dir);
    let _term_env = crate::capsule_cmd::ScopedTerminalEnv::capture();
    let _saved_termios = crate::runtime_control::enable_host_raw_mode_pub();
    let app = async {
        elastos_server::stage_cmd::run_staged_folder_expected(
            &runtime,
            &data_dir,
            capsule_dir,
            capsule_args,
            expected_cid,
        )
        .await
        .map_err(|error| match error {
            elastos_server::bundle_admission::BundleRefusal::Missing(_) => anyhow::anyhow!(
                "{error}; stage the signed folder with `elastos stage-bundle <folder> --signature <file>`"
            ),
            other => other.into(),
        })
    };
    let app = crate::runtime_control::while_home_stays_open(&data_dir, &runtime, app);
    let (handle, _) = match calls.end_with(app).await {
        Ok(started) => started,
        Err(error) => {
            if let Some(refusal) = error.downcast_ref() {
                elastos_server::ask_publisher::after_run_refusal(
                    &runtime,
                    &data_dir,
                    capsule_dir,
                    expected_cid,
                    refusal,
                )
                .await?;
            }
            return Err(error);
        }
    };
    eprintln!("[run] Component capsule '{}' exited", handle.manifest.name);
    Ok(())
}

async fn run_unsigned_development_component(
    capsule_dir: &Path,
    capsule_args: Vec<String>,
) -> anyhow::Result<()> {
    // A Component run needs a live operator Runtime, refused before the
    // dev_mode check as before. The bridge still attaches on its first call.
    operator_runtime_coords().await?;
    let data_dir = crate::default_data_dir();
    let runtime = Arc::new(crate::create_runtime(data_dir.join("storage")).await?);
    let calls = configure_component_bridge(&runtime, &data_dir);
    let _term_env = crate::capsule_cmd::ScopedTerminalEnv::capture();
    let _saved_termios = crate::runtime_control::enable_host_raw_mode_pub();
    let app = async {
        runtime
            .run_unsigned_development_component(capsule_dir, capsule_args)
            .await
            .map_err(|error| anyhow::anyhow!("Component capsule failed: {error}"))
    };
    let app = crate::runtime_control::while_home_stays_open(&data_dir, &runtime, app);
    let handle = calls.end_with(app).await?;
    eprintln!(
        "[run] Development Component capsule '{}' exited",
        handle.manifest.name
    );
    Ok(())
}

async fn operator_runtime_coords() -> anyhow::Result<crate::runtime_control::RuntimeCoords> {
    let data_dir = crate::default_data_dir();
    let coords_path = crate::runtime_control::runtime_coord_path(&data_dir);
    crate::runtime_control::read_operator_runtime_coords(&coords_path)
        .await
        .ok_or_else(|| anyhow::anyhow!(crate::runtime_control::OPERATOR_RUNTIME_REQUIRED_MESSAGE))
}

#[cfg(unix)]
async fn run_microvm_via_operator_runtime(
    manifest: &elastos_common::CapsuleManifest,
    admitted_cid: &str,
    capsule_args: &[String],
) -> anyhow::Result<()> {
    let coords = operator_runtime_coords().await?;
    eprintln!("[run] Attaching to runtime at {}", coords.api_url);

    let tokens = crate::runtime_control::attach_to_runtime(&coords).await?;
    let client = elastos_server::tls_provider::reqwest_client();
    let _ = client
        .post(format!("{}/api/supervisor/ensure-capsule", coords.api_url))
        .header("Authorization", format!("Bearer {}", tokens.shell_token))
        .json(&serde_json::json!({"name": &manifest.name}))
        .send()
        .await;

    let resp = client
        .post(format!("{}/api/supervisor/launch-capsule", coords.api_url))
        .header("Authorization", format!("Bearer {}", tokens.shell_token))
        .json(&serde_json::json!({
            "name": &manifest.name,
            "admitted_cid": admitted_cid,
            "config": {},
            "interactive": true,
            "capsule_args": capsule_args,
        }))
        .send()
        .await?;
    if !resp.status().is_success() {
        anyhow::bail!("Launch failed: {}", resp.text().await?);
    }
    let body: serde_json::Value = resp.json().await?;
    if body.get("status").and_then(|s| s.as_str()) != Some("ok") {
        anyhow::bail!(
            "Launch failed: {}",
            body.get("error")
                .and_then(|e| e.as_str())
                .unwrap_or("unknown")
        );
    }

    let handle = body["handle"].as_str().unwrap_or("?").to_string();
    eprintln!("[run] MicroVM '{}' launched: {}", manifest.name, handle);
    let saved = crate::runtime_control::enable_host_raw_mode_pub();
    let data_dir = crate::default_data_dir();
    let ended = tokio::select! {
        signal = tokio::signal::ctrl_c() => signal.map_err(Into::into),
        ended = crate::runtime_control::home_locks_or_ends(&data_dir) => Err(ended),
    };
    drop(saved);
    let _ = client
        .post(format!("{}/api/supervisor/stop-capsule", coords.api_url))
        .header("Authorization", format!("Bearer {}", tokens.shell_token))
        .json(&serde_json::json!({"handle": handle}))
        .send()
        .await;
    ended
}

#[cfg(windows)]
async fn run_microvm_via_operator_runtime(
    _manifest: &elastos_common::CapsuleManifest,
    _admitted_cid: &str,
    _capsule_args: &[String],
) -> anyhow::Result<()> {
    Err(elastos_server::supervisor::MicroVmUnavailable.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An app asks its person something, and the command ends meanwhile.
    #[test]
    fn a_call_that_is_open_when_the_command_ends_ends_too() {
        let clock = tokio::runtime::Runtime::new().unwrap();
        let (command, running) = tokio::sync::watch::channel(());
        let (told, heard) = std::sync::mpsc::channel();
        let (handle, waits) = (clock.handle().clone(), told.clone());
        let call = std::thread::spawn(move || {
            let ended = answer_while_running(&handle, &running, async {
                waits.send(Ok(())).unwrap();
                loop {
                    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                }
            });
            told.send(ended).unwrap();
        });
        assert_eq!(heard.recv().unwrap(), Ok(()));
        drop(command);
        drop(clock);
        call.join().expect("the open call crashed");
        assert_eq!(heard.recv().unwrap(), Err("the command has ended".into()));
    }

    #[tokio::test]
    async fn run_rejects_unverifiable_cid_before_fetch() {
        let error = run_capsule(
            None,
            Some("QmYwAPJzv5CZsnAzt8auVZRnGawJ2tPdQZysTmvyM5KqgA".into()),
            vec![],
            None,
            false,
            vec![],
        )
        .await
        .unwrap_err();
        assert!(error.to_string().contains("bundle_cid_invalid"), "{error}");
    }

    #[tokio::test]
    async fn run_refuses_projection_and_arbitrary_native_manifests() {
        for (source, expected) in [
            (
                include_str!("../../../../templates/capsules/web-app/capsule.json"),
                "opens through Home",
            ),
            (
                include_str!("../../../../templates/capsules/provider-contract/capsule.json"),
                "trusted Runtime components",
            ),
            (
                include_str!("../../../../capsules/model-provider/capsule.json"),
                "trusted Runtime components",
            ),
            (
                include_str!("../../../../capsules/home/capsule.json"),
                "opens through Home",
            ),
            (
                include_str!("../../../capsules/shell/capsule.json"),
                "launched only by Runtime",
            ),
        ] {
            let directory = tempfile::tempdir().unwrap();
            std::fs::write(directory.path().join("capsule.json"), source).unwrap();
            let error = run_capsule(
                Some(directory.path().to_path_buf()),
                None,
                Vec::new(),
                None,
                false,
                Vec::new(),
            )
            .await
            .unwrap_err();
            assert!(error.to_string().contains(expected), "{error}");
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn run_refuses_unadmitted_data_and_microvm_folders() {
        use crate::home_cmd::{tests::HOME_CMD_ENV_LOCK, ScopedEnvVar};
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

        for (kind, role) in [("data", "content"), ("microvm", "app")] {
            let folder = temp.path().join(kind);
            std::fs::create_dir(&folder).unwrap();
            let mut manifest = serde_json::json!({
                "schema":"elastos.capsule/v1", "version":"0.1.0", "name":"run-fixture",
                "role":role, "type":kind, "entrypoint":"entry"
            });
            for (plant, code) in [
                (0, "bundle_walk_no_manifest"),
                (1, "bundle_unsigned"),
                (2, "bundle_signature_not_accepted"),
                (3, "bundle_unsigned"),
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
                        crate::tests::sign_folder(&store, &folder, &trusted);
                        std::fs::write(folder.join("entry"), b"b").unwrap();
                    }
                    4 => {
                        crate::tests::sign_folder(&store, &folder, &trusted);
                    }
                    _ => {}
                }
                let error = run_capsule(Some(folder.clone()), None, vec![], None, false, vec![])
                    .await
                    .unwrap_err();
                assert!(
                    error.to_string().contains(code),
                    "{kind} plant {plant}: {error}"
                );
            }
        }
        // A conflicting host must be refused before checking this unadmitted data folder.
        let _host =
            elastos_server::host_lock::acquire_host_process_lock(&store, "update", "offline")
                .unwrap();
        let error = run_capsule(
            Some(temp.path().join("data")),
            None,
            vec![],
            None,
            false,
            vec![],
        )
        .await
        .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("another ElastOS host already owns"),
            "{error}"
        );
    }

    // A Component requirement with a CID pin needs the staged manifest reader.
    const PINNED: &str = r#"{"schema":"elastos.capsule/v1","name":"pinned-fixture","version":"0.1.0","role":"app","type":"wasm","runtime_abi":"elastos.component/v1","bus_contract":"elastos:bus@v1","wit_world_sha256":"7a026e0a641c8c04214576dc85a677e0b52c9f02866d231119f9a3ba609d49e2","execution":"component","projections":["cli"],"entrypoint":"app.wasm","requires":[{"name":"viewer","kind":"capsule","cid":"bafybeicesjf2ejdmnav65ijpbr3qq2blx4ldp6c5tdtczmv5bwim3ndbsy"}]}"#;

    #[tokio::test]
    async fn pinned_component_selects_staged_admission_before_legacy_parse() {
        let directory = tempfile::tempdir().unwrap();
        std::fs::write(directory.path().join("capsule.json"), PINNED).unwrap();
        assert!(is_component_bundle(directory.path()).await.unwrap());
    }

    /// a4 (R6-2a): the three CLI senders put the host keys in the typed
    /// `interactive` / `capsule_args` fields and carry no `_elastos_` key in
    /// `config`. These are source pins with exact literals: each body is one
    /// inline `json!` sent straight to the runtime, with no seam a test can
    /// hold, and `elastos run` then blocks on Ctrl-C, so no in-process drive
    /// reaches a literal outcome. A sender that moves a key back turns this
    /// row red at the pinned line.
    #[test]
    fn r6_2a_cli_senders_use_the_typed_fields_and_send_no_host_key() {
        fn production_text(source: &str) -> &str {
            let end = source.find("\nmod tests {").unwrap_or(source.len());
            &source[..end]
        }

        let run = production_text(include_str!("run_cmd.rs"));
        assert_eq!(run.matches("\"admitted_cid\": admitted_cid,").count(), 1);
        assert!(run.contains("run_microvm_via_operator_runtime(&admitted, admission.cid(),"));
        assert_eq!(run.matches("\"config\": {},").count(), 1, "run config");
        assert_eq!(
            run.matches("\"interactive\": true,").count(),
            1,
            "run interactive"
        );
        assert_eq!(
            run.matches("\"capsule_args\": capsule_args,").count(),
            1,
            "run capsule_args"
        );
        assert_eq!(run.matches("_elastos_").count(), 0, "run host key");

        let capsule = production_text(include_str!("capsule_cmd.rs"));
        assert_eq!(
            capsule
                .matches("\"config\": serde_json::Value::Object(config),")
                .count(),
            1,
            "capsule config"
        );
        assert_eq!(
            capsule.matches("\"interactive\": interactive,").count(),
            1,
            "capsule interactive"
        );
        assert_eq!(capsule.matches("_elastos_").count(), 0, "capsule host key");

        let shell = production_text(include_str!("../../../capsules/shell/src/main.rs"));
        assert_eq!(
            shell.matches("\"config\": config,").count(),
            1,
            "shell config"
        );
        assert_eq!(
            shell
                .matches("\"interactive\": i == last_idx && spec.interactive_target,")
                .count(),
            1,
            "shell interactive"
        );
        assert_eq!(shell.matches("_elastos_").count(), 0, "shell host key");
    }

    #[tokio::test]
    async fn run_refuses_a_bus_v2_component_before_load() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("capsule.json"),
            r#"{"type":"wasm","runtime_abi":"elastos.component/v1","bus_contract":"elastos:bus@2.0.0"}"#,
        )
        .unwrap();
        for dev_unsigned in [true, false] {
            let err = run_capsule(
                Some(dir.path().to_path_buf()),
                None,
                Vec::new(),
                None,
                dev_unsigned,
                Vec::new(),
            )
            .await
            .expect_err("a v2 component is refused");
            let message = err.to_string();
            assert!(
                message.contains(elastos_common::ELASTOS_BUS_V2_CONTRACT),
                "{message}"
            );
            assert!(message.contains("POST /api/capsules"), "{message}");
        }
        std::fs::write(
            dir.path().join("capsule.json"),
            r#"{"type":"wasm","runtime_abi":"elastos.component/v1","bus_contract":"elastos:bus@v1"}"#,
        )
        .unwrap();
        assert!(is_component_bundle(dir.path()).await.unwrap());
        crate::build_cmd::pin_core(dir.path());
        let err = is_component_bundle(dir.path()).await.unwrap_err();
        assert_eq!(err.to_string(), crate::runtime::BOUNDED_V2_REFUSAL);
    }
}
