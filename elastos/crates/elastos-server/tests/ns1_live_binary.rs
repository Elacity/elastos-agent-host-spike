//! Live-binary proof test for WIRE-U03 (NS-1 `localhost://<service>` canonical end to end).

#![cfg(unix)]

use nix::sys::signal::{killpg, Signal};
use nix::unistd::Pid;
use std::net::TcpListener;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

struct ChildGuard(Child);
impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = killpg(Pid::from_raw(self.0.id() as i32), Signal::SIGKILL);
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

// HTTP Inspect uses send_raw. Exercise URI dispatch separately with the
// actual provider, which accepts raw operations only.
#[tokio::test]
async fn ns1_inspect_uri_reaches_the_registered_provider() {
    use elastos_runtime::provider::{ProviderError, ProviderRegistry, ResourceAction};
    use elastos_server::inspect_provider::{InspectProvider, RegistryInspectSource};
    use std::sync::Arc;

    let home = tempfile::tempdir().unwrap();
    let registry = Arc::new(ProviderRegistry::new());
    let source = RegistryInspectSource::new(Arc::downgrade(&registry), home.path().into());
    registry
        .register_sub_provider("inspect", Arc::new(InspectProvider::new(Arc::new(source))))
        .await
        .unwrap();
    let uri = "localhost://inspect/capsules";
    let route = registry.registration_for_uri(uri).await.unwrap();
    let result = registry
        .route(uri, "guest", ResourceAction::Read, None)
        .await;
    assert!(matches!(result, Err(ProviderError::Provider(message))
        if message == "inspect provider supports raw runtime calls"));
    let reply = registry
        .send_raw(&route.route, &json!({"op":"capsules"}))
        .await
        .unwrap();
    assert_eq!(reply["status"], "ok");
    assert_eq!(reply["data"]["capsules"][0]["id"], "provider:inspect");
}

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
            .process_group(0)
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

    for wildcard in ["localhost://*", "elastos://*"] {
        let broad = grant(&client, &api, &capsule, &shell, wildcard).await;
        let denied = client
            .post(format!("{api}/api/provider/inspect/capsules"))
            .bearer_auth(&capsule)
            .header("X-Capability-Token", &broad)
            .json(&json!({}))
            .send()
            .await
            .unwrap();
        assert_eq!(
            denied.status(),
            reqwest::StatusCode::FORBIDDEN,
            "{wildcard}"
        );
        assert_eq!(denied.text().await.unwrap(), format!(
            "Capability denied: wrong resource: expected {wildcard}, got localhost://inspect/capsules"
        ));
    }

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

// The grant guest requests execute, passes its grant to get_did, and checks
// the status, audit id, nonempty reply and trailer before it returns.
fn did_guest() -> Vec<u8> {
    let uri = "localhost://did/get_did";
    let source = include_str!("../../../tests/fixtures/components/v2-grant.wat")
        .replace("elastos:bus/", "elastos:core/")
        .replace("@2.0.0", "@0.1.0")
        .replace(
            "localhost://Local/SharedByLocalUsersAndBots/Home/note.txt",
            uri,
        )
        .replace(
            "i32.const 57 i32.store",
            &format!("i32.const {} i32.store", uri.len()),
        )
        .replace(
            r#"(data (i32.const 192) "read")"#,
            r#"(data (i32.const 192) "get_did") (data (i32.const 240) "execute")"#,
        )
        .replace("i32.const 76 i32.const 4", "i32.const 76 i32.const 7")
        .replace(r"\c0\00\00\00\04", r"\f0\00\00\00\07")
        .replace("to read", "get DID")
        .replace(r#"{\"max_bytes\":64}"#, "{}")
        .replace("i32.const 96 i32.const 16", "i32.const 96 i32.const 2")
        .replace(
            "i32.add i32.const 64 i32.gt_u",
            "i32.add i32.const 4096 i32.gt_u",
        );
    wat::parse_str(source).unwrap()
}

#[test]
fn ns1_live_binary_stages_signed_did_guest_and_rejects_changed_bytes() {
    use ed25519_dalek::{Signer, SigningKey};
    use elastos_server::stage_cmd::bundle_cid;
    use sha2::{Digest, Sha256};
    use std::fs;
    use wasm_encoder::Encode;

    let home = tempfile::tempdir().unwrap();
    let data = data_dir_for(home.path());
    let folder = home.path().join("guest");
    fs::create_dir_all(&data).unwrap();
    fs::create_dir(&folder).unwrap();
    let key = SigningKey::from_bytes(&rand::random());
    let public = key.verifying_key().to_bytes();
    let did = format!(
        "did:key:z{}",
        bs58::encode([&[0xed, 1][..], &public].concat()).into_string()
    );
    fs::write(
        data.join("config.toml"),
        format!(
            "dev_mode = false\ntrusted_keys = [\"{}\"]\n",
            hex::encode(public)
        ),
    )
    .unwrap();
    let manifest = json!({
        "schema":"elastos.capsule/v1", "name":"did-guest", "version":"0.1.0",
        "role":"app", "type":"wasm", "runtime_abi":"elastos.component/v1",
        "execution":"component", "projections":["cli"], "entrypoint":"guest.wasm",
        "wit_interfaces":{
            "elastos:core@0.1":elastos_common::wit_interface_sha256("elastos:core@0.1").unwrap(),
            "elastos:ui@0.2":elastos_common::wit_interface_sha256("elastos:ui@0.2").unwrap()
        },
        "asks":[{"resource":"localhost://did/*","actions":["execute"]}]
    });
    fs::write(folder.join("capsule.json"), manifest.to_string()).unwrap();
    let sign = |domain: &[u8], payload: &[u8]| {
        let digest = Sha256::new()
            .chain_update(domain)
            .chain_update([0])
            .chain_update(payload);
        hex::encode(key.sign(&digest.finalize()).to_bytes())
    };
    let wasm = did_guest();
    let record = json!({
        "creator_did":did, "dependencies":[], "module_sha256":hex::encode(Sha256::digest(&wasm)),
        "name":"did-guest", "schema":"elastos.module.v1"
    });
    let signature = sign(b"elastos.module.v1", &serde_json::to_vec(&record).unwrap());
    let write_module = |signature: &str| {
        let mut bytes = wasm.clone();
        let mut signed = record.clone();
        signed["signature"] = json!(signature);
        bytes.push(0);
        wasm_encoder::CustomSection {
            name: "elastos.module.v1".into(),
            data: serde_json::to_vec(&signed).unwrap().into(),
        }
        .encode(&mut bytes);
        fs::write(folder.join("guest.wasm"), bytes).unwrap();
        bundle_cid(&folder).unwrap()
    };
    let cid = write_module(&signature);
    let envelope = home.path().join("guest.sig.json");
    let sign_bundle = |name: &str| {
        fs::write(
            &envelope,
            json!({
                "schema":"elastos.capsule.bundle-signature/v1", "signer_did":did, "cid":name,
                "signature":sign(b"elastos.capsule.bundle.v1", name.as_bytes())
            })
            .to_string(),
        )
        .unwrap();
    };
    let stage = || {
        let log = home.path().join("stage.stderr");
        let mut run = ChildGuard(
            Command::new(env!("CARGO_BIN_EXE_elastos"))
                .arg("stage-bundle")
                .arg(&folder)
                .arg("--signature")
                .arg(&envelope)
                .env("HOME", home.path())
                .env("XDG_DATA_HOME", home.path())
                .process_group(0)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(fs::File::create(&log).unwrap())
                .spawn()
                .unwrap(),
        );
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            if let Some(status) = run.0.try_wait().unwrap() {
                return (status.success(), fs::read_to_string(&log).unwrap());
            }
            assert!(
                Instant::now() < deadline,
                "stage-bundle exceeded 30 seconds"
            );
            std::thread::sleep(Duration::from_millis(25));
        }
    };
    let slots = data.join("capsules/by-cid");
    sign_bundle(&cid);
    let (ok, error) = stage();
    assert!(ok, "{error}");
    assert_eq!(
        fs::read(slots.join(&cid).join("guest.wasm")).unwrap(),
        fs::read(folder.join("guest.wasm")).unwrap()
    );
    assert!(slots.join(format!("{cid}.sig.json")).is_file());

    let changed = write_module(&"00".repeat(64));
    assert_ne!(changed, cid);
    sign_bundle(&changed);
    let (ok, error) = stage();
    assert!(
        !ok && error.contains("bundle_record_unparsed: bad signature in elastos.module.v1"),
        "stage-bundle success={ok}, slot={}, signature={}: {error}",
        slots.join(&changed).exists(),
        slots.join(format!("{changed}.sig.json")).exists()
    );
    assert!(!slots.join(&changed).exists());
    assert!(!slots.join(format!("{changed}.sig.json")).exists());
    assert_eq!(write_module(&signature), cid);
}
