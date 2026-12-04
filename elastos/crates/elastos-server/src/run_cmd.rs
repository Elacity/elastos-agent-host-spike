use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Route an admitted Component's bus calls through the operator Runtime.
/// The ceiling comes from the active instance, after bundle admission.
fn configure_component_bridge(runtime: &Arc<elastos_server::runtime::Runtime>, data_dir: &Path) {
    let bridge_runtime = Arc::downgrade(runtime);
    let audit_data_dir = data_dir.to_path_buf();
    let hostcall_handle = tokio::runtime::Handle::current();
    let session = tokio::sync::OnceCell::<(String, String)>::new();
    runtime.set_bridge_hostcall(Arc::new(move |line, capsule_id, principal_id| {
        let runtime = bridge_runtime
            .upgrade()
            .ok_or_else(|| "Component Runtime has ended".to_string())?;
        let manifest_capabilities = runtime
            .bridge_bounds_for_capsule(capsule_id)
            .ok_or_else(|| "Component has no admitted bridge ceiling".to_string())?;
        let response = hostcall_handle.block_on(async {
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

    let capsule_dir = resolve_capsule_dir(path, cid.clone()).await?;
    // A pinned Component manifest has keys the legacy manifest reader does
    // not know. Select this path by its type and ABI; staged admission reads
    // and verifies the complete manifest before anything runs.
    if is_component_bundle(&capsule_dir).await? {
        return if dev_unsigned_component {
            run_unsigned_development_component(&capsule_dir, capsule_args).await
        } else {
            run_staged_component(&capsule_dir, capsule_args, cid.as_deref(), None).await
        };
    }
    if dev_unsigned_component {
        anyhow::bail!("--dev-unsigned-component requires a Component manifest");
    }
    let manifest = load_valid_manifest_if_present(&capsule_dir).await?;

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
                return run_microvm_via_operator_runtime(
                    &capsule_dir,
                    &capsule_args,
                    cid.as_deref(),
                )
                .await;
            }
            elastos_common::CapsuleType::Wasm => {
                if !manifest.is_component_capsule() {
                    anyhow::bail!(
                        "WASI Preview 1 capsules are not supported; '{}' must use runtime_abi=\"elastos.component/v1\"",
                        manifest.name
                    );
                }
                return run_staged_component(&capsule_dir, capsule_args, cid.as_deref(), None)
                    .await;
            }
            elastos_common::CapsuleType::Data => {
                let data_dir = crate::default_data_dir();
                let addr = crate::find_free_local_addr()?;
                let _host_lock =
                    elastos_server::host_lock::acquire_host_process_lock(&data_dir, "run", &addr)?;
                let runtime = crate::create_runtime(data_dir.join("storage")).await?;
                return crate::serve_web_capsule(
                    runtime,
                    capsule_dir,
                    &addr,
                    true,
                    Some(20),
                    cid.as_deref(),
                )
                .await;
            }
            _ => {}
        }
    }

    let runtime = crate::create_runtime(crate::default_data_dir().join("storage")).await?;
    if let Some(requested) = cid.as_deref() {
        runtime
            .admit_content_folder(&capsule_dir, requested)
            .await?;
    }
    let handle = runtime.run_local(&capsule_dir, capsule_args).await?;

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
        #[cfg(test)]
        if let Some(folder) = tests::CID_FOLDER.with_borrow_mut(Option::take) {
            return Ok(folder);
        }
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
    let manifest: elastos_common::CapsuleManifest = serde_json::from_slice(&data)?;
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
    let value: serde_json::Value = serde_json::from_slice(&tokio::fs::read(manifest).await?)?;
    if value.get("bus_contract").and_then(|item| item.as_str())
        == Some(elastos_common::ELASTOS_BUS_V2_CONTRACT)
    {
        anyhow::bail!(crate::runtime::BOUNDED_V2_REFUSAL);
    }
    Ok(
        value.get("type").and_then(|value| value.as_str()) == Some("wasm")
            && value.get("runtime_abi").and_then(|value| value.as_str())
                == Some("elastos.component/v1"),
    )
}

pub(crate) async fn run_staged_component(
    capsule_dir: &Path,
    capsule_args: Vec<String>,
    expected_cid: Option<&str>,
    served: Option<(PathBuf, Arc<crate::Runtime>)>,
) -> anyhow::Result<()> {
    // `elastos serve` is already the runtime and holds the host lock. Its
    // Component uses the in-process bridge. A client attach would block on
    // that lock, so only a separate `elastos run` installs one.
    let from_serve = served.is_some();
    #[cfg(test)]
    let injected = if from_serve {
        None
    } else {
        tests::COMPONENT_HOME.with_borrow_mut(Option::take)
    };
    #[cfg(not(test))]
    let injected: Option<(PathBuf, Arc<crate::Runtime>)> = None;
    let (data_dir, runtime) = match served.or(injected) {
        Some(home) => home,
        None => {
            let data = crate::default_data_dir();
            let runtime = Arc::new(crate::create_runtime(data.join("storage")).await?);
            (data, runtime)
        }
    };
    if !from_serve {
        configure_component_bridge(&runtime, &data_dir);
    }
    let _term_env = crate::capsule_cmd::ScopedTerminalEnv::capture();
    let _saved_termios = crate::runtime_control::enable_host_raw_mode_pub();
    let (handle, _) = elastos_server::stage_cmd::run_staged_folder(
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
    })?;
    let label = if from_serve { "serve" } else { "run" };
    eprintln!(
        "[{label}] Component capsule '{}' exited",
        handle.manifest.name
    );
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
    configure_component_bridge(&runtime, &data_dir);
    let _term_env = crate::capsule_cmd::ScopedTerminalEnv::capture();
    let _saved_termios = crate::runtime_control::enable_host_raw_mode_pub();
    let handle = runtime
        .run_unsigned_development_component(capsule_dir, capsule_args)
        .await
        .map_err(|error| anyhow::anyhow!("Component capsule failed: {error}"))?;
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

async fn microvm_launch_manifest(
    data: &Path,
    folder: &Path,
    expected_cid: Option<&str>,
) -> anyhow::Result<elastos_common::CapsuleManifest> {
    let manifest = crate::Runtime::admit_home_folder_cid(data, folder, expected_cid).await?;
    anyhow::ensure!(
        manifest.capsule_type == elastos_common::CapsuleType::MicroVM,
        "Capsule '{}' is not a MicroVM",
        manifest.name
    );
    Ok(manifest)
}

#[cfg(unix)]
async fn run_microvm_via_operator_runtime(
    capsule_dir: &Path,
    capsule_args: &[String],
    expected_cid: Option<&str>,
) -> anyhow::Result<()> {
    let manifest =
        microvm_launch_manifest(&crate::default_data_dir(), capsule_dir, expected_cid).await?;
    let coords = operator_runtime_coords().await?;
    eprintln!("[run] Attaching to runtime at {}", coords.api_url);

    let tokens = crate::runtime_control::attach_to_runtime(&coords).await?;
    let client = reqwest::Client::new();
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
            "config": {},
            "interactive": true,
            "capsule_args": capsule_args,
        }))
        .send()
        .await?;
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
    tokio::signal::ctrl_c().await?;
    drop(saved);
    let _ = client
        .post(format!("{}/api/supervisor/stop-capsule", coords.api_url))
        .header("Authorization", format!("Bearer {}", tokens.shell_token))
        .json(&serde_json::json!({"handle": handle}))
        .send()
        .await;
    Ok(())
}

#[cfg(windows)]
async fn run_microvm_via_operator_runtime(
    capsule_dir: &Path,
    _capsule_args: &[String],
    expected_cid: Option<&str>,
) -> anyhow::Result<()> {
    microvm_launch_manifest(&crate::default_data_dir(), capsule_dir, expected_cid).await?;
    Err(elastos_server::supervisor::MicroVmUnavailable.into())
}

#[cfg(test)]
mod tests {
    type ComponentHome = (PathBuf, Arc<crate::Runtime>);

    thread_local! {
        pub(super) static CID_FOLDER: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
        pub(super) static COMPONENT_HOME: std::cell::RefCell<Option<ComponentHome>> = const { std::cell::RefCell::new(None) };
    }
    #[cfg(unix)]
    fn quiet_component() -> Vec<u8> {
        wat::parse_str(
            r#"(component
              (import "elastos:bus/types@1.0.0" (instance $types
                (type $error (variant
                  (case "denied" string) (case "not-found" string) (case "invalid" string)
                  (case "unavailable" string) (case "timeout" string) (case "internal" string)))
                (export "bus-error" (type (eq $error)))))
              (alias export $types "bus-error" (type $bus-error))
              (core module $m
                (memory (export "memory") 1)
                (func (export "run") (result i32) (i32.const 0)))
              (core instance $i (instantiate $m))
              (func $run (result (result (error $bus-error)))
                (canon lift (core func $i "run") (memory $i "memory")))
              (instance $lifecycle (export "run" (func $run)))
              (export "elastos:bus/lifecycle@1.0.0" (instance $lifecycle)))"#,
        )
        .expect("component text")
    }

    #[cfg(unix)]
    async fn cid_component(staged: bool, dev_mode: bool) {
        use ed25519_dalek::Signer as _;
        use sha2::Digest as _;
        let home = tempfile::tempdir().unwrap();
        let folder = home.path().join("source");
        std::fs::create_dir(&folder).unwrap();
        let key = ed25519_dalek::SigningKey::from_bytes(&[71; 32]);
        let manifest = serde_json::json!({
            "schema":"elastos.capsule/v1", "version":"0.1.0", "name":"cid-component", "role":"app", "type":"wasm",
            "runtime_abi":"elastos.component/v1", "bus_contract":elastos_common::ELASTOS_BUS_V1_CONTRACT,
            "wit_world_sha256":elastos_common::elastos_bus_v1_wit_sha256(), "execution":"component", "projections":["cli"], "entrypoint":"app.component.wasm"
        });
        assert!(manifest.get("signature").is_none());
        std::fs::write(
            folder.join("capsule.json"),
            serde_json::to_vec(&manifest).unwrap(),
        )
        .unwrap();
        std::fs::write(folder.join("app.component.wasm"), quiet_component()).unwrap();
        let requested = elastos_server::stage_cmd::bundle_cid(&folder).unwrap();
        let storage = Arc::new(
            elastos_storage::providers::LocalFSProvider::new(home.path().join("storage"))
                .await
                .unwrap(),
        );
        let component = Arc::new(elastos_compute::providers::ComponentProvider::new());
        let runtime = Arc::new(crate::Runtime::with_providers_and_component(
            storage,
            vec![],
            Some(component.clone()),
        ));
        // Even this explicit dev Home leaves --cid Components on the signed store path.
        runtime
            .configure_capsule_admission(
                home.path(),
                &[hex::encode(key.verifying_key().to_bytes())],
                dev_mode,
            )
            .await
            .unwrap();
        if staged {
            let cid = elastos_server::stage_cmd::bundle_cid(&folder).unwrap();
            let mut hash = sha2::Sha256::new();
            hash.update(b"elastos.capsule.bundle.v1\0");
            hash.update(cid.as_bytes());
            let signature = serde_json::json!({"schema":"elastos.capsule.bundle-signature/v1", "cid":cid, "signer_did":elastos_identity::encode_did_key(&key.verifying_key()).unwrap(), "signature":hex::encode(key.sign(&hash.finalize()).to_bytes())});
            let file = home.path().join("signature.json");
            std::fs::write(&file, serde_json::to_vec(&signature).unwrap()).unwrap();
            elastos_server::stage_cmd::stage_bundle(&runtime, home.path(), &folder, &file)
                .await
                .unwrap();
        }
        CID_FOLDER.with_borrow_mut(|slot| *slot = Some(folder));
        COMPONENT_HOME
            .with_borrow_mut(|slot| *slot = Some((home.path().to_path_buf(), runtime.clone())));
        let result =
            super::run_capsule(None, Some(requested), Vec::new(), None, false, Vec::new()).await;
        if staged {
            result.unwrap();
        } else {
            assert!(result.unwrap_err().to_string().contains("bundle_missing"));
        }
        assert_eq!(
            component
                .call_bus_hostcall_for_test("{}", "unknown", None)
                .unwrap_err(),
            "Component has no admitted bridge ceiling"
        );
        CID_FOLDER.with_borrow(|slot| assert!(slot.is_none()));
        COMPONENT_HOME.with_borrow(|slot| assert!(slot.is_none()));
        if !staged {
            assert!(runtime.list_capsules().await.is_empty());
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn cid_component_without_a_staged_signature_is_refused_in_dev_mode() {
        cid_component(false, true).await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn cid_component_with_only_its_bundle_signature_runs() {
        cid_component(true, false).await;
        cid_component(true, true).await;
    }

    /// `elastos run --cid` refuses a Bus v2 component before load. The folder
    /// stands in for the content resolver; the refusal is the real `--cid` branch.
    #[tokio::test]
    async fn run_cid_refuses_a_bus_v2_component_before_load() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("capsule.json"),
            r#"{"type":"wasm","runtime_abi":"elastos.component/v1","bus_contract":"elastos:bus@2.0.0"}"#,
        )
        .unwrap();
        CID_FOLDER.with_borrow_mut(|slot| *slot = Some(dir.path().to_path_buf()));
        let error = super::run_capsule(
            None,
            Some("local-test-cid".into()),
            Vec::new(),
            None,
            false,
            Vec::new(),
        )
        .await
        .unwrap_err();
        assert_eq!(error.to_string(), crate::runtime::BOUNDED_V2_REFUSAL);
        CID_FOLDER.with_borrow(|slot| assert!(slot.is_none()));
    }

    /// A content provider that returns some other staged component must not
    /// run that component under the CID the person asked for.
    #[cfg(unix)]
    #[tokio::test]
    async fn cid_component_refuses_a_folder_whose_cid_is_not_the_one_requested() {
        use ed25519_dalek::Signer as _;
        use sha2::Digest as _;
        let home = tempfile::tempdir().unwrap();
        let key = ed25519_dalek::SigningKey::from_bytes(&[71; 32]);
        let write = |name: &str| {
            let folder = home.path().join(name);
            std::fs::create_dir(&folder).unwrap();
            let manifest = serde_json::json!({
                "schema":"elastos.capsule/v1", "version":"0.1.0", "name":name, "role":"app", "type":"wasm",
                "runtime_abi":"elastos.component/v1", "bus_contract":elastos_common::ELASTOS_BUS_V1_CONTRACT,
                "wit_world_sha256":elastos_common::elastos_bus_v1_wit_sha256(), "execution":"component",
                "projections":["cli"], "entrypoint":"app.component.wasm"
            });
            std::fs::write(
                folder.join("capsule.json"),
                serde_json::to_vec(&manifest).unwrap(),
            )
            .unwrap();
            std::fs::write(folder.join("app.component.wasm"), quiet_component()).unwrap();
            folder
        };
        let asked = write("asked");
        let other = write("other");
        let storage = Arc::new(
            elastos_storage::providers::LocalFSProvider::new(home.path().join("storage"))
                .await
                .unwrap(),
        );
        let runtime = Arc::new(crate::Runtime::with_providers_and_component(
            storage,
            vec![],
            Some(Arc::new(
                elastos_compute::providers::ComponentProvider::new(),
            )),
        ));
        runtime
            .configure_capsule_admission(
                home.path(),
                &[hex::encode(key.verifying_key().to_bytes())],
                true,
            )
            .await
            .unwrap();
        let cid = elastos_server::stage_cmd::bundle_cid(&other).unwrap();
        let mut hash = sha2::Sha256::new();
        hash.update(b"elastos.capsule.bundle.v1\0");
        hash.update(cid.as_bytes());
        let signature = serde_json::json!({
            "schema":"elastos.capsule.bundle-signature/v1",
            "cid":cid,
            "signer_did":elastos_identity::encode_did_key(&key.verifying_key()).unwrap(),
            "signature":hex::encode(key.sign(&hash.finalize()).to_bytes())
        });
        let file = home.path().join("signature.json");
        std::fs::write(&file, serde_json::to_vec(&signature).unwrap()).unwrap();
        elastos_server::stage_cmd::stage_bundle(&runtime, home.path(), &other, &file)
            .await
            .unwrap();
        let requested = elastos_server::stage_cmd::bundle_cid(&asked).unwrap();
        CID_FOLDER.with_borrow_mut(|slot| *slot = Some(other));
        COMPONENT_HOME
            .with_borrow_mut(|slot| *slot = Some((home.path().to_path_buf(), runtime.clone())));
        let error = super::run_capsule(None, Some(requested), Vec::new(), None, false, Vec::new())
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("differs from requested"),
            "{error}"
        );
        assert!(runtime.list_capsules().await.is_empty());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn run_data_unsigned_folder() {
        use crate::folder_entry_tests::{Case, Fixture};
        let f = Fixture::new("data", Case::Unsigned).await;
        let result = crate::web_capsule_roots(&f.runtime, &f.folder, None)
            .await
            .map(|(manifest, _, _)| manifest);
        f.check(Case::Unsigned, result).await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn run_data_wrongly_signed_folder() {
        use crate::folder_entry_tests::{Case, Fixture};
        let f = Fixture::new("data", Case::WrongSigner).await;
        let result = crate::web_capsule_roots(&f.runtime, &f.folder, None)
            .await
            .map(|(manifest, _, _)| manifest);
        f.check(Case::WrongSigner, result).await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn run_data_dependency_broken_folder() {
        use crate::folder_entry_tests::{Case, Fixture};
        let f = Fixture::new("data", Case::BrokenDependency).await;
        let result = crate::web_capsule_roots(&f.runtime, &f.folder, None)
            .await
            .map(|(manifest, _, _)| manifest);
        f.check(Case::BrokenDependency, result).await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn run_data_good_folder() {
        use crate::folder_entry_tests::{Case, Fixture};
        let f = Fixture::new("data", Case::Good).await;
        let result = crate::web_capsule_roots(&f.runtime, &f.folder, None)
            .await
            .map(|(manifest, _, _)| manifest);
        f.check(Case::Good, result).await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn run_data_cid_unrecorded_folder() {
        use crate::folder_entry_tests::{Case, Fixture};
        let f = Fixture::new("data", Case::Unrecorded).await;
        let result = crate::web_capsule_roots(&f.runtime, &f.folder, None)
            .await
            .map(|(manifest, _, _)| manifest);
        f.check(Case::Unrecorded, result).await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn run_microvm_unsigned_folder() {
        use crate::folder_entry_tests::{Case, Fixture};
        let f = Fixture::new("microvm", Case::Unsigned).await;
        let result = microvm_launch_manifest(f.home.path(), &f.folder, None).await;
        f.check(Case::Unsigned, result).await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn run_microvm_wrongly_signed_folder() {
        use crate::folder_entry_tests::{Case, Fixture};
        let f = Fixture::new("microvm", Case::WrongSigner).await;
        let result = microvm_launch_manifest(f.home.path(), &f.folder, None).await;
        f.check(Case::WrongSigner, result).await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn run_microvm_dependency_broken_folder() {
        use crate::folder_entry_tests::{Case, Fixture};
        let f = Fixture::new("microvm", Case::BrokenDependency).await;
        let result = microvm_launch_manifest(f.home.path(), &f.folder, None).await;
        f.check(Case::BrokenDependency, result).await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn run_microvm_good_folder() {
        use crate::folder_entry_tests::{Case, Fixture};
        let f = Fixture::new("microvm", Case::Good).await;
        let result = microvm_launch_manifest(f.home.path(), &f.folder, None).await;
        f.check(Case::Good, result).await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn run_microvm_cid_unrecorded_folder() {
        use crate::folder_entry_tests::{Case, Fixture};
        let f = Fixture::new("microvm", Case::Unrecorded).await;
        let result = microvm_launch_manifest(f.home.path(), &f.folder, None).await;
        f.check(Case::Unrecorded, result).await;
    }

    use super::*;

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
    }
}
