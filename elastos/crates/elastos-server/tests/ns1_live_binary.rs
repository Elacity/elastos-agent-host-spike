//! Live-binary proof test for WIRE-U03 (NS-1 `localhost://<service>` canonical end to end).

use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

struct ChildGuard(Child);
impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn data_dir_for(home: &Path) -> PathBuf {
    #[cfg(target_os = "macos")]
    {
        home.join("Library/Application Support/elastos")
    }
    #[cfg(not(target_os = "macos"))]
    {
        home.join("elastos")
    }
}

#[cfg(unix)]
fn install_localhost_provider_fixture(data_dir: &Path) {
    use sha2::{Digest as _, Sha256};
    use std::os::unix::fs::PermissionsExt as _;
    let bin = data_dir.join("bin/localhost-provider");
    std::fs::create_dir_all(bin.parent().unwrap()).unwrap();
    let script = b"#!/bin/sh\nexit 0\n";
    std::fs::write(&bin, script).unwrap();
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    let digest = format!("sha256:{}", hex::encode(Sha256::digest(script)));
    let platform = elastos_server::setup::detect_platform();
    let manifest = json!({
        "schema": "elastos.components/v1", "capsules": {}, "profiles": {},
        "external": { "localhost-provider": {
            "install_path": "bin/localhost-provider", "description": "fixture",
            "provider_runtime": {
                "role": "provider", "substrate": "native",
                "runtime_abi": "elastos.provider-stdio/v1",
                "execution": "native-provider", "provides": "localhost://*"
            },
            "platforms": { platform: {
                "checksum": digest, "size": script.len(),
                "install_path": "bin/localhost-provider"
            }}
        }}
    });
    std::fs::write(
        data_dir.join("components.json"),
        serde_json::to_vec(&manifest).unwrap(),
    )
    .unwrap();
    std::fs::write(data_dir.join("config.toml"), "dev_mode = true\n").unwrap();
}

fn wait_for_coords(path: &Path, child: &mut Child) -> (String, String) {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        if let Ok(bytes) = std::fs::read(path) {
            if let Ok(c) = serde_json::from_slice::<Value>(&bytes) {
                if let (Some(u), Some(s)) = (c["api_url"].as_str(), c["attach_secret"].as_str()) {
                    if !u.is_empty() && !s.is_empty() {
                        return (u.into(), s.into());
                    }
                }
            }
        }
        if let Ok(Some(st)) = child.try_wait() {
            let mut err = String::new();
            if let Some(mut se) = child.stderr.take() {
                let _ = std::io::Read::read_to_string(&mut se, &mut err);
            }
            panic!("elastos serve exited early ({st}):\n{err}");
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for {}",
            path.display()
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

async fn attach(client: &reqwest::Client, api: &str, secret: &str, scope: &str) -> String {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        if let Ok(r) = client
            .post(format!("{api}/api/auth/attach"))
            .json(&json!({"secret": secret, "scope": scope}))
            .send()
            .await
        {
            if r.status().is_success() {
                return r.json::<Value>().await.unwrap()["token"]
                    .as_str()
                    .unwrap()
                    .into();
            }
        }
        assert!(Instant::now() < deadline, "timed out attaching {scope}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

async fn grant(
    client: &reqwest::Client,
    api: &str,
    cap: &str,
    shell: &str,
    resource: &str,
) -> String {
    let req: Value = client
        .post(format!("{api}/api/capability/request"))
        .bearer_auth(cap)
        .json(&json!({"resource": resource, "action": "read", "reason": "ns1"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(req["status"], "pending", "{req}");
    let granted: Value = client
        .post(format!("{api}/api/capability/grant"))
        .bearer_auth(shell)
        .json(&json!({"request_id": req["request_id"], "duration": "session"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    granted["token"].as_str().unwrap().into()
}

#[cfg(unix)]
#[tokio::test]
async fn ns1_live_binary_canonical_localhost_service_grants_and_refusals() {
    let home = tempfile::tempdir().unwrap();
    let storage = home.path().join("storage");
    let data_dir = data_dir_for(home.path());
    std::fs::create_dir_all(&storage).unwrap();
    std::fs::create_dir_all(&data_dir).unwrap();
    install_localhost_provider_fixture(&data_dir);

    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let mut guard = ChildGuard(
        Command::new(env!("CARGO_BIN_EXE_elastos"))
            .args([
                "serve",
                "--addr",
                &format!("127.0.0.1:{port}"),
                "--storage-path",
            ])
            .arg(&storage)
            .env("HOME", home.path())
            .env("XDG_DATA_HOME", home.path())
            .env("ELASTOS_QUIET_RUNTIME_NOTICES", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let (api, secret) = wait_for_coords(&data_dir.join("runtime-coords.json"), &mut guard.0);
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .build()
        .unwrap();
    let shell = attach(&client, &api, &secret, "shell").await;
    let capsule = attach(&client, &api, &secret, "client").await;

    let cap = grant(&client, &api, &capsule, &shell, "localhost://inspect/*").await;
    let r = client
        .post(format!("{api}/api/provider/inspect/capsules"))
        .bearer_auth(&capsule)
        .header("X-Capability-Token", &cap)
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    let (st, txt) = (r.status(), r.text().await.unwrap());
    assert!(
        st.is_success(),
        "localhost://inspect/* must authorise inspect/capsules: {st} {txt}"
    );
    assert_eq!(serde_json::from_str::<Value>(&txt).unwrap()["status"], "ok");

    for (scheme, op, body, expected) in [
        ("did", "get_did", json!({}), "localhost://did/get_did"),
        (
            "wallet",
            "status",
            json!({}),
            "localhost://wallet/meta/status",
        ),
        (
            "model",
            "offers_list",
            json!({}),
            "localhost://model/offers",
        ),
        (
            "chain",
            "status",
            json!({"network": "esc-mainnet"}),
            "elastos://chain/esc-mainnet/status",
        ),
        ("peer", "list_peers", json!({}), "elastos://peer/list_peers"),
        ("content", "fetch", json!({}), "elastos://content/fetch"),
    ] {
        let plan: Value = client
            .post(format!("{api}/api/provider/inspect/plan"))
            .bearer_auth(&capsule)
            .header("X-Capability-Token", &cap)
            .json(&json!({"scheme": scheme, "operation": op, "request": body}))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(
            plan["data"]["capabilities"][0]["resource"], expected,
            "{scheme}/{op}: {plan}"
        );
    }

    let legacy = grant(&client, &api, &capsule, &shell, "elastos://inspect/*").await;
    let lr = client
        .post(format!("{api}/api/provider/inspect/capsules"))
        .bearer_auth(&capsule)
        .header("X-Capability-Token", &legacy)
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    assert!(
        lr.status().is_success(),
        "legacy elastos://inspect/* must still work: {}",
        lr.status()
    );

    for denied in [
        "localhost://wallet/account/list",
        "localhost://ipfs/cat",
        "localhost://exit/open_stream",
        "localhost://net/resolve",
    ] {
        let body: Value = client
            .post(format!("{api}/api/capability/request"))
            .bearer_auth(&capsule)
            .json(&json!({"resource": denied, "action": "read", "reason": "denied"}))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(body["status"], "denied", "{denied}: {body}");
    }
    for (scheme, op) in [("exit", "open_stream"), ("net", "resolve")] {
        let resp = client
            .post(format!("{api}/api/provider/{scheme}/{op}"))
            .bearer_auth(&capsule)
            .header("X-Capability-Token", &cap)
            .json(&json!({}))
            .send()
            .await
            .unwrap();
        assert_eq!(
            resp.status(),
            reqwest::StatusCode::FORBIDDEN,
            "{scheme}/{op}"
        );
        assert!(resp
            .text()
            .await
            .unwrap()
            .contains("Runtime owns Exit and Net access"));
    }
}
