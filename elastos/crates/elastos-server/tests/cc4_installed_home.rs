//! Run Cargo's CLI against separate loopback publisher, gateway and resident processes.
#![cfg(unix)]

use anyhow::{ensure, Result};
use elastos_server::{
    app_install::list_installed_apps, publisher_key::open_publisher_key, runtime_control::*,
};
use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Child, Command},
    time::Duration,
};

fn isolated(mut cmd: Command, home: &Path) -> Command {
    cmd.env("HOME", home)
        .env("XDG_DATA_HOME", home)
        .env("ELASTOS_CARRIER_NETWORK", "direct")
        .env("ELASTOS_CARRIER_MDNS", "0")
        .env_remove("ELASTOS_RELAY_URL")
        .env_remove("ELASTOS_RELAY_SPKI_SHA256")
        .env_remove("ELASTOS_HOME_LAUNCH_TRUSTED_AUTH_DATA_DIR")
        .env("NO_PROXY", "*");
    cmd
}

fn data(home: &Path) -> PathBuf {
    if cfg!(target_os = "macos") {
        home.join("Library/Application Support/elastos")
    } else {
        home.join("elastos")
    }
}

fn run(cmd: &mut Command) -> Result<Value> {
    let output = cmd.output()?;
    ensure!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(serde_json::from_slice(&output.stdout)?)
}

// Ask Cargo for this candidate's test-only Home fixture, as in linked_path_journeys.
// The installed CLI has no test switch or fixture credentials.
fn fixture() -> Result<PathBuf> {
    let mut cargo = Command::new(env!("CARGO"));
    cargo
        .args([
            "test",
            "--lib",
            "-p",
            "elastos-server",
            "--locked",
            "--offline",
            "--no-run",
            "--message-format=json",
        ])
        .env_remove("CARGO_MAKEFLAGS")
        .env_remove("CARGO_MANIFEST_DIR")
        .env_remove("CARGO_MANIFEST_PATH")
        .env_remove("CARGO_CRATE_NAME")
        .env_remove("CARGO_BIN_NAME")
        .env_remove("CARGO_PRIMARY_PACKAGE")
        .env_remove("CARGO_TARGET_TMPDIR")
        .env_remove("OUT_DIR");
    let harness = std::env::current_exe()?;
    let profile = harness
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .file_name()
        .unwrap();
    if profile != "debug" {
        cargo.arg("--profile").arg(profile);
    }
    if !cfg!(feature = "product-bundle") {
        cargo.arg("--no-default-features");
    }
    if cfg!(feature = "prototype-agents") {
        cargo.args(["--features", "prototype-agents"]);
    }
    // Keep dependencies that fingerprint Cargo's outer package context fresh.
    for (key, _) in std::env::vars_os() {
        let name = key.to_string_lossy();
        if name.starts_with("CARGO_PKG_")
            || name.starts_with("CARGO_CFG_")
            || name.starts_with("CARGO_FEATURE_")
        {
            cargo.env_remove(key);
        }
    }
    let out = cargo.output()?;
    ensure!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    for line in String::from_utf8(out.stdout)?.lines() {
        let row: Value = serde_json::from_str(line)?;
        if row["target"]["name"] == "elastos_server" && row["profile"]["test"] == true {
            return Ok(serde_json::from_value(row["executable"].clone())?);
        }
    }
    anyhow::bail!("Cargo did not build the Home fixture")
}

struct Process(Child);
impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

async fn stopped(dir: &Path, cid: &str) -> Result<()> {
    let coords = serde_json::from_slice(&fs::read(home_runtime_coord_path(dir))?)?;
    let token = attach_to_runtime(&coords).await?.shell_token;
    let client = elastos_server::tls_provider::reqwest_client_builder()
        .no_proxy()
        .build()?;
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let body: Value = client
                .get(format!("{}/api/capsules", coords.api_url))
                .bearer_auth(&token)
                .send()
                .await?
                .error_for_status()?
                .json()
                .await?;
            if body["capsules"].as_array().unwrap().iter().any(|c| {
                c["bundle_cid"] == cid && c["cause"] == "revoked" && c["status"] == "stopped"
            }) {
                return Ok::<_, anyhow::Error>(());
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await?
}

#[tokio::test]
async fn installed_home_updates_and_refuses_revoked_bundle() -> Result<()> {
    let publisher = tempfile::tempdir()?;
    let consumer = tempfile::tempdir()?;
    let remote = data(publisher.path());
    let dir = data(consumer.path());
    fs::create_dir_all(&dir)?;
    fs::create_dir_all(&remote)?;
    fs::write(dir.join("cc4-fixture"), [])?;
    let key = open_publisher_key(&remote)?;
    let cli = |home| isolated(Command::new(env!("CARGO_BIN_EXE_elastos")), home);
    let refresh = || {
        let mut cmd = cli(consumer.path());
        cmd.args(["catalog", "refresh", "--publisher", key.did()]);
        cmd
    };
    let refused = refresh().output()?;
    assert!(!refused.status.success());
    let reason = String::from_utf8(refused.stderr)?;
    assert!(reason.contains("No trusted source"), "{reason}");
    let exe = fixture()?;
    let child = |role: &str| {
        let mut cmd = isolated(Command::new(&exe), consumer.path());
        cmd.args([
            "--exact",
            "cc4_update_revoke_tests::update_revoke_and_restart",
            "--nocapture",
        ])
        .env("CC4_PROCESS", role)
        .env("CC4_PUBLISHER", &remote);
        cmd
    };
    let start = |role: &str| -> Result<Process> {
        let mut p = Process(child(role).spawn()?);
        let marker = dir.join(format!("{role}.ready"));
        for _ in 0..600 {
            ensure!(p.0.try_wait()?.is_none(), "{role} exited during startup");
            if marker.exists() {
                fs::remove_file(marker)?;
                return Ok(p);
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        anyhow::bail!("{role} did not start")
    };
    let _publisher = start("publisher")?;
    assert_eq!(run(&mut refresh())?["sequence"], 1);
    let initial = start("initial")?;
    let old = list_installed_apps(&dir)?.remove(0);
    assert_eq!(old.active_version, "0.1.0");
    let gateway = start("gateway")?;
    stopped(&dir, &old.active_cid).await?;
    drop(initial);
    fs::remove_file(home_runtime_coord_path(&dir))?;

    let folder = remote.join("0.1.0");
    let path = folder.join("capsule.json");
    let mut manifest: Value = serde_json::from_slice(&fs::read(&path)?)?;
    manifest["version"] = "0.2.0".into();
    fs::write(path, manifest.to_string())?;
    let published = run(cli(publisher.path())
        .args(["catalog", "publish"])
        .arg(folder))?;
    assert_eq!(run(&mut refresh())?["sequence"], 2);
    let new = list_installed_apps(&dir)?.remove(0);
    assert_eq!(new.active_version, "0.2.0");
    assert_eq!(published["entries"][0]["bundle_cid"], new.active_cid);
    let updated = start("updated")?;
    run(cli(publisher.path()).args([
        "catalog",
        "revoke",
        &new.active_cid,
        "--reason",
        "Withdrawn",
    ]))?;
    assert_eq!(run(&mut refresh())?["sequence"], 3);
    stopped(&dir, &new.active_cid).await?;
    drop(gateway);
    drop(updated);
    fs::remove_file(home_runtime_coord_path(&dir))?;
    let _gateway = start("gateway")?;
    assert!(child("restart").status()?.success());
    Ok(())
}

#[tokio::test]
async fn installed_app_launches_through_the_gateway_runtime_http_path() -> Result<()> {
    let publisher = tempfile::tempdir()?;
    let consumer = tempfile::tempdir()?;
    let remote = data(publisher.path());
    let dir = data(consumer.path());
    fs::create_dir_all(&dir)?;
    fs::create_dir_all(&remote)?;
    fs::write(dir.join("cc4-fixture"), [])?;
    let exe = fixture()?;
    let child = |role: &str| {
        let mut cmd = isolated(Command::new(&exe), consumer.path());
        cmd.args([
            "--exact",
            "cc4_update_revoke_tests::update_revoke_and_restart",
            "--nocapture",
        ])
        .env("CC4_PROCESS", role)
        .env("CC4_PUBLISHER", &remote);
        cmd
    };
    let start = |role: &str| -> Result<Process> {
        let mut p = Process(child(role).spawn()?);
        let marker = dir.join(format!("{role}.ready"));
        for _ in 0..600 {
            ensure!(p.0.try_wait()?.is_none(), "{role} exited during startup");
            if marker.exists() {
                fs::remove_file(marker)?;
                return Ok(p);
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        anyhow::bail!("{role} did not start")
    };
    let _publisher = start("publisher")?;
    let serve = start("serve")?;
    let _gateway = start("gateway")?;
    let origin = fs::read_to_string(dir.join("gateway.url"))?;
    let origin = origin
        .trim()
        .trim_end_matches('/')
        .trim_end_matches("/home")
        .trim_end_matches('/')
        .to_string();
    let token = fs::read_to_string(dir.join("home-gui.token"))?;
    let client = elastos_server::tls_provider::reqwest_client_builder()
        .no_proxy()
        .timeout(Duration::from_secs(20))
        .build()?;
    let body = serde_json::json!({
        "request_id":"notes-open","capsule":"home-gui","interface":"elastos.shell.gui",
        "method":"capsule.open","input":{"target":"notes-app"}
    });
    let mut launched = None;
    for _ in 0..40 {
        match client
            .post(format!("{origin}/api/capsules/interfaces/invoke"))
            .header("origin", "null")
            .header("x-elastos-home-token", token.trim())
            .json(&body)
            .send()
            .await
        {
            Ok(response) => {
                launched = Some(response);
                break;
            }
            Err(_) => tokio::time::sleep(Duration::from_millis(50)).await,
        }
    }
    let response = launched.ok_or_else(|| anyhow::anyhow!("gateway did not accept the launch"))?;
    let status = response.status();
    let text = response.text().await?;
    ensure!(status.is_success(), "{status} {text}");
    let payload: Value = serde_json::from_str(&text)?;
    let id = payload["output"]["capsule_id"].as_str().unwrap_or("");
    ensure!(!id.is_empty(), "{text}");
    let installed = list_installed_apps(&dir)?.remove(0);
    let coords = serde_json::from_slice(&fs::read(home_runtime_coord_path(&dir))?)?;
    let shell = attach_to_runtime(&coords).await?.shell_token;
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let listed: Value = client
                .get(format!("{}/api/capsules", coords.api_url))
                .bearer_auth(&shell)
                .send()
                .await?
                .error_for_status()?
                .json()
                .await?;
            if listed["capsules"]
                .as_array()
                .unwrap()
                .iter()
                .any(|capsule| {
                    capsule["id"] == id
                        && capsule["bundle_cid"] == installed.active_cid
                        && capsule["status"] == "running"
                })
            {
                return Ok::<_, anyhow::Error>(());
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await??;
    drop(serve);
    drop(_gateway);
    Ok(())
}
