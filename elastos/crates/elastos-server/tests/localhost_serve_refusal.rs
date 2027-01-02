//! One unreadable file under Users/ must leave the real `elastos serve` up.
//!
//! This is an integration test because `CARGO_BIN_EXE_elastos` is set only
//! here. A `#[test]` inside the binary runs the test harness, not `serve`.
//! Restoring the old `?` — the Refuse arm returns an error from
//! `setup_server_infrastructure` — makes this test fail: the process exits
//! and no storage route answers 503.

#![cfg(unix)]

use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[path = "fixtures/held_port.rs"]
mod held_port;

const STUB: &[u8] = b"localhost-provider-stub\n";
const STUB_SHA256: &str = "fe4d4ae6392aba6ebd7b7b954f970c4f96b28335d86da2aa1eff3dfa1bfe0dcf";

struct Serve {
    child: Child,
    output: Arc<Mutex<String>>,
    data: PathBuf,
    /// The port that `elastos serve` was told. The gateway finds its own.
    _port: Option<held_port::HeldPort>,
}

impl Drop for Serve {
    fn drop(&mut self) {
        let pid = self.child.id() as i32;
        unsafe { libc::kill(-pid, libc::SIGKILL) };
        let _ = self.child.wait();
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
mod web1 {
    use super::*;
    use anyhow::{ensure, Result};
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD as B64, Engine};
    use elastos_server::signature_envelope::{sign_envelope, EnvelopeV1};
    use p256::ecdsa::{signature::Signer, Signature, SigningKey};
    use serde_json::{json, Value};
    use sha2::{Digest, Sha256};
    use std::fs;

    const POLICY: &str = "carrier/web-gateway-policy.sig.json";
    const SAVE: &str = "/api/home/system/carrier-www";

    fn prepare(home: &Path) -> Result<PathBuf> {
        #[cfg(target_os = "macos")]
        let data = home.join("Library/Application Support/elastos");
        #[cfg(target_os = "linux")]
        let data = home.join(".local/share/elastos");
        let homes = data.join("capsules/home");
        fs::create_dir_all(homes.join("browser/settings"))?;
        fs::set_permissions(&data, fs::Permissions::from_mode(0o700))?;
        // Home's own page for System reads and saves the policy.
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../capsules/home");
        for name in [
            "capsule.json",
            "browser/index.html",
            "browser/settings/page.js",
        ] {
            fs::copy(source.join(name), homes.join(name))?;
        }
        fs::create_dir_all(data.join("bin"))?;
        fs::write(data.join("bin/localhost-provider"), STUB)?;
        write_manifest(&data);
        let manifest = data.join("components.json");
        let mut components: Value = serde_json::from_slice(&fs::read(&manifest)?)?;
        components["external"]["home"] = json!({"install_path":"capsules/home","platforms":{}});
        fs::write(manifest, serde_json::to_vec(&components)?)?;
        // An explicit bind makes gateway startup propagate a rejected policy.
        fs::write(
            data.join("config.toml"),
            "dev_mode = true\ncarrier_bind_addr = '127.0.0.1:0'\n",
        )?;
        let (key, did) = elastos_identity::load_or_create_did(&data)?;
        let payload = json!({"allowlist":[{"origin":"https://gateway.example","gateway_did":did}]});
        let bytes = sign_envelope(
            &key,
            &serde_json::to_vec(&payload)?,
            "elastos.web-gateway-policy.v1",
        )?;
        let dir = data.join("carrier");
        fs::create_dir_all(&dir)?;
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))?;
        let file = tempfile::NamedTempFile::new_in(dir)?;
        fs::write(file.path(), bytes)?;
        file.persist(data.join(POLICY))?;
        Ok(data)
    }

    fn gateway(home: &Path, data: PathBuf) -> Result<Serve> {
        let child = Command::new(env!("CARGO_BIN_EXE_elastos"))
            .args(["gateway", "--addr", "127.0.0.1:0"])
            .env_clear()
            .env("HOME", home)
            .env("PATH", "/usr/bin:/bin")
            .env("ELASTOS_COLLABORATION_STARTUP_MODE", "isolated")
            .env("ELASTOS_CARRIER_NETWORK", "direct")
            .env("ELASTOS_CARRIER_MDNS", "0")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(fs::File::create(home.join("gateway.log"))?)
            .process_group(0)
            .spawn()?;
        let mut process = Serve {
            child,
            data,
            output: Arc::default(),
            _port: None,
        };
        // Startup has 60 s to publish the bound port or exit with a refusal.
        // Serve::drop kills the whole group on any error or timeout.
        let deadline = Instant::now() + Duration::from_secs(60);
        while !process
            .data
            .join("gateway-runtime-coords.json")
            .try_exists()?
            && process.child.try_wait()?.is_none()
        {
            ensure!(
                Instant::now() < deadline,
                "Gateway startup exceeded 60 seconds"
            );
            std::thread::sleep(Duration::from_millis(100));
        }
        Ok(process)
    }

    #[test]
    fn web1_binary_home_accepts_only_intact_gateway_policy() -> Result<()> {
        use elastos_server::carrier::web_gateway_policy::load_from_data_dir;
        let temp = tempfile::tempdir()?;
        let home = temp.path();
        let data = prepare(home)?;
        assert_eq!(load_from_data_dir(&data)?.len(), 1);
        let path = data.join(POLICY);
        let mut envelope: EnvelopeV1 = serde_json::from_slice(&fs::read(&path)?)?;
        let sig = &mut envelope.signatures[0].sig;
        sig.replace_range(..1, if sig.starts_with('0') { "1" } else { "0" });
        fs::write(path, serde_json::to_vec(&envelope)?)?;
        let expected = "The web gateway signature is invalid.";
        assert_eq!(load_from_data_dir(&data).unwrap_err().to_string(), expected);
        let mut process = gateway(home, data)?;
        let status = process
            .child
            .try_wait()?
            .expect("Gateway accepted the changed signature");
        assert!(!status.success());
        let log = fs::read_to_string(home.join("gateway.log"))?;
        assert!(
            log.contains(expected),
            "Expected a signature refusal, got {status}"
        );
        Ok(())
    }

    /// An ordinary Home, with no address of its own to listen on, keeps
    /// running. The changed list opens nothing, and the log says why.
    #[test]
    fn web1_binary_ordinary_home_names_a_changed_gateway_policy() -> Result<()> {
        for (config, policy, expected) in [
            ("", Some("{}"), "Carrier node failed"),
            (
                "[[carrier.web_gateway.allowlist]]\norigin = 'https://gateway.example'\n",
                None,
                "Home does not use the unsigned [carrier.web_gateway] section",
            ),
        ] {
            let temp = tempfile::tempdir()?;
            let home = temp.path();
            let data = prepare(home)?;
            fs::write(
                data.join("config.toml"),
                format!("dev_mode = true\n{config}"),
            )?;
            match policy {
                Some(changed) => fs::write(data.join(POLICY), changed)?,
                None => fs::remove_file(data.join(POLICY))?,
            }
            let mut process = gateway(home, data)?;
            assert!(process.child.try_wait()?.is_none(), "Home stopped");
            let log = fs::read_to_string(home.join("gateway.log"))?;
            assert!(log.contains(expected), "{log}");
            assert_eq!(
                log.contains("Carrier node failed"),
                policy.is_some(),
                "{log}"
            );
        }
        Ok(())
    }

    // A fresh, disposable WebAuthn credential for this Home. Register the
    // public key with fmt=none and sign the gateway's own step-up challenge.
    fn credential(key: &SigningKey, origin: &str, begin: &Value, register: bool) -> Result<Value> {
        let id = b"web1-owner";
        let client = json!({
            "type": if register { "webauthn.create" } else { "webauthn.get" },
            "challenge":begin["options"]["publicKey"]["challenge"], "origin":origin, "crossOrigin":false
        }).to_string();
        let mut auth = Sha256::digest(b"localhost").to_vec();
        let mut response = json!({"clientDataJson": B64.encode(&client)});
        if register {
            auth.push(0x45);
            auth.extend_from_slice(&[0; 20]);
            auth.extend_from_slice(&u16::try_from(id.len())?.to_be_bytes());
            auth.extend_from_slice(id);
            let point = key.verifying_key().to_encoded_point(false);
            auth.extend(hex::decode("a5010203262001215820")?);
            auth.extend_from_slice(point.x().unwrap());
            auth.extend([0x22, 0x58, 0x20]);
            auth.extend_from_slice(point.y().unwrap());
            let mut attestation =
                hex::decode("a363666d74646e6f6e656761747453746d74a068617574684461746158")?;
            attestation.push(u8::try_from(auth.len())?);
            attestation.extend(auth);
            response["attestationObject"] = json!(B64.encode(attestation));
        } else {
            auth.extend([0x05, 0, 0, 0, 1]);
            response["authenticatorData"] = json!(B64.encode(&auth));
            auth.extend(Sha256::digest(client.as_bytes()));
            let signature: Signature = key.sign(&auth);
            response["signature"] = json!(B64.encode(signature.to_der().as_bytes()));
        }
        Ok(
            json!({"id":B64.encode(id), "rawId":B64.encode(id), "type":"public-key","response":response}),
        )
    }

    // This binary check covers the owner's settings. The requests themselves run
    // on an installed Home in scripts/v3-acceptance/path-09-messages-and-web.py.
    #[test]
    fn web1_live_owner_route_requires_passkey() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let home = temp.path();
        let data = prepare(home)?;
        let mut process = gateway(home, data)?;
        ensure!(
            process.child.try_wait()?.is_none(),
            "Gateway exited before readiness"
        );
        let coords = process.data.join("gateway-runtime-coords.json");
        let info: Value = serde_json::from_slice(&fs::read(coords)?)?;
        assert_eq!(info["pid"], process.child.id());
        let url = url::Url::parse(info["home_url"].as_str().unwrap())?;
        let port = url.port().unwrap();
        let origin = format!("http://localhost:{port}");
        let client = elastos_server::tls_provider::reqwest_blocking_client_builder()
            .no_proxy()
            .resolve("localhost", ([127, 0, 0, 1], port).into())
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(15))
            .build()?;
        assert_eq!(
            client.get(format!("{origin}/healthz")).send()?.status(),
            200
        );
        let post = |path: &str| {
            client
                .post(format!("{origin}{path}"))
                .header("origin", &origin)
        };
        let mut intent = json!({"enabled":true,"allowed_hosts":["gateway.example"]});
        let saved = process.data.join("carrier/www-policy.json");
        assert_eq!(post(SAVE).json(&intent).send()?.status(), 403);
        assert!(!saved.exists());

        let key = SigningKey::random(&mut rand::rngs::OsRng);
        let enrollment = json!({"purpose":"create","public_name":"Web Owner"});
        let begin = post("/api/auth/passkey/register/begin")
            .json(&json!({"intent":enrollment}))
            .send()?
            .error_for_status()?;
        let cookie = begin.headers()["set-cookie"]
            .to_str()?
            .split(';')
            .next()
            .unwrap()
            .to_owned();
        let begin: Value = begin.json()?;
        let owner: Value = post("/api/auth/passkey/register/complete")
            .header("cookie", cookie)
            .json(
                &json!({"intent":enrollment, "ceremony_id":begin["ceremony_id"],
                "response":credential(&key, &origin, &begin, true)?}),
            )
            .send()?
            .error_for_status()?
            .json()?;
        let authorized = |path: &str| {
            post(path).header(
                "x-elastos-home-token",
                owner["home_token"].as_str().unwrap(),
            )
        };
        let launch: Value = authorized("/api/apps/home/launch")
            .header("referer", format!("{origin}/home/"))
            .header("sec-fetch-site", "same-origin")
            .json(&json!({"target":"system"}))
            .send()?
            .error_for_status()?
            .json()?;
        // Home draws this page itself: it has a right and no address.
        assert_eq!(launch["attach_kind"], "settings");
        assert_eq!(launch["route"], "");
        let system = launch["app_token"].as_str().unwrap();
        let read = || {
            client
                .get(format!("{origin}/api/apps/system/www-policy"))
                .header("origin", "null")
                .header("x-elastos-home-token", system)
                .send()?
                .error_for_status()?
                .json::<Value>()
        };
        let signed = fs::read(process.data.join(POLICY))?;
        let save = |body: &Value| {
            client
                .post(format!("{origin}{SAVE}"))
                .header("origin", "null")
                .header("x-elastos-home-token", system)
                .json(body)
                .send()
        };
        assert_eq!(save(&intent)?.status(), 403);
        assert_eq!(
            read()?,
            json!({"enabled":false,"allowed_hosts":[],"can_change":true})
        );
        assert!(!saved.exists());
        let begin: Value = authorized("/api/auth/passkey-step-up/begin")
            .json(
                &json!({"schema":"elastos.auth.passkey-step-up.begin.request/v1",
                "app_token":system,"operation":"system.www.set","request":intent}),
            )
            .send()?
            .error_for_status()?
            .json()?;
        let approval: Value = authorized("/api/auth/passkey-step-up/complete")
            .json(&json!({"schema":"elastos.auth.passkey-step-up.complete.request/v1",
                "ceremony_id":begin["ceremony_id"],"response":credential(&key, &origin, &begin, false)?}))
            .send()?.error_for_status()?.json()?;
        intent["step_up_token"] = approval["step_up_token"].clone();
        assert_eq!(save(&intent)?.status(), 200);
        let policy: Value = serde_json::from_slice(&fs::read(saved)?)?;
        assert_eq!(policy["enabled"], true);
        assert_eq!(policy["allowed_hosts"], intent["allowed_hosts"]);
        assert_eq!(save(&intent)?.status(), 403);
        assert_eq!(
            read()?,
            json!({"enabled":true,"allowed_hosts":["gateway.example"],"can_change":true})
        );
        // The owner grants host access separately from signing gateway identities.
        assert_eq!(fs::read(process.data.join(POLICY))?, signed);
        Ok(())
    }
}

#[test]
fn unreadable_users_file_keeps_serve_up_and_storage_answers_503() {
    let temp = tempfile::tempdir().unwrap();
    let (mut serve, addr) = start_serve(temp.path());
    let logged = serve.output.lock().unwrap().clone();
    let sentence = sentence_from(&logged).unwrap().to_string();
    assert!(serve.child.try_wait().unwrap().is_none(), "serve left");
    assert!(sentence.contains("Users/secret.bin"), "{sentence}");
    assert!(sentence.contains("not readable"), "{sentence}");

    let coords = std::fs::read_to_string(serve.data.join("runtime-coords.json")).unwrap();
    let secret = json_string(&coords, "attach_secret").expect("attach secret");
    let attach_body = format!(r#"{{"secret":"{secret}","scope":"shell"}}"#);
    let (status, body) = http(
        &addr,
        &format!(
            "POST /api/auth/attach HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{attach_body}",
            attach_body.len()
        ),
    )
    .unwrap_or_else(|| panic!("attach did not answer\n{logged}"));
    assert_eq!(status, 200, "{body}");
    let token = json_string(&body, "token").expect("token");
    let (status, body) = http(
        &addr,
        &format!(
            "GET /api/localhost/MyWebSite/index.html HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {token}\r\nConnection: close\r\n\r\n"
        ),
    )
    .unwrap_or_else(|| panic!("storage did not answer\n{logged}"));
    assert_eq!(status, 503, "{body}");
    assert_eq!(body, sentence);
    assert!(
        serve.child.try_wait().unwrap().is_none(),
        "serve left after 503"
    );
}

#[test]
fn serve_sigterm_drains_an_unfinished_request_before_forced_exit() {
    let temp = tempfile::tempdir().unwrap();
    let (mut serve, addr) = start_serve(temp.path());
    let coords = std::fs::read_to_string(serve.data.join("runtime-coords.json")).unwrap();
    let secret = json_string(&coords, "attach_secret").expect("attach secret");
    let body = format!(r#"{{"secret":"{secret}","scope":"shell"}}"#);
    // This request never sends its body, so only the drain timeout can end it.
    let mut held = open_continue(&addr, 64);
    assert_eq!(
        header_status(&mut held),
        100,
        "held request was not continued"
    );
    let mut finish = open_continue(&addr, body.len());
    assert_eq!(
        header_status(&mut finish),
        100,
        "finishing request was not continued"
    );
    let pid = serve.child.id() as i32;
    assert_eq!(unsafe { libc::kill(pid, libc::SIGTERM) }, 0);
    assert!(
        listener_refuses(&addr),
        "serve did not stop accepting after SIGTERM"
    );
    finish.write_all(body.as_bytes()).unwrap_or_else(|err| {
        panic!("graceful drain dropped the outstanding request: {err}");
    });
    let status = header_status(&mut finish);
    assert_eq!(
        status, 200,
        "outstanding request must complete during the grace period"
    );
    assert!(
        serve.child.try_wait().unwrap().is_none(),
        "serve exited before the unfinished request hit the drain timeout"
    );
    let deadline = Instant::now() + Duration::from_secs(12);
    loop {
        if let Some(status) = serve.child.try_wait().unwrap() {
            assert!(
                status.success(),
                "serve exited {status} with a request pending"
            );
            break;
        }
        assert!(Instant::now() < deadline, "serve did not bound the drain");
        std::thread::sleep(Duration::from_millis(25));
    }
    drop(held);
}

fn open_continue(addr: &str, length: usize) -> std::net::TcpStream {
    let mut socket = std::net::TcpStream::connect(addr).unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    socket
        .set_write_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let header = [
        "POST /api/auth/attach HTTP/1.1\r\nHost: ",
        addr,
        "\r\nContent-Type: application/json\r\nContent-Length: ",
        &length.to_string(),
        "\r\nExpect: 100-continue\r\n\r\n",
    ]
    .concat();
    socket.write_all(header.as_bytes()).unwrap();
    socket
}

fn header_status(stream: &mut std::net::TcpStream) -> u16 {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 256];
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if buf.windows(4).any(|window| window == b"\r\n\r\n") {
            let text = String::from_utf8_lossy(&buf);
            return text
                .lines()
                .next()
                .and_then(|line| line.split_whitespace().nth(1))
                .and_then(|code| code.parse().ok())
                .unwrap_or(0);
        }
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
            Err(err)
                if err.kind() == std::io::ErrorKind::WouldBlock
                    || err.kind() == std::io::ErrorKind::TimedOut =>
            {
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(err) => panic!("reading headers failed: {err}"),
        }
    }
    panic!("headers did not finish: {}", String::from_utf8_lossy(&buf));
}

fn listener_refuses(addr: &str) -> bool {
    let deadline = Instant::now() + Duration::from_secs(5);
    let socket_addr = addr.parse().unwrap();
    while Instant::now() < deadline {
        match std::net::TcpStream::connect_timeout(&socket_addr, Duration::from_millis(200)) {
            Err(err) if err.kind() == std::io::ErrorKind::ConnectionRefused => return true,
            Ok(stream) => drop(stream),
            Err(_) => {}
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    false
}

fn start_serve(root: &Path) -> (Serve, String) {
    let home = root.join("home");
    #[cfg(target_os = "macos")]
    let data = home.join("Library/Application Support/elastos");
    #[cfg(not(target_os = "macos"))]
    let data = home.join(".local/share/elastos");
    let storage = data.join("storage");
    std::fs::create_dir_all(&storage).unwrap();
    std::fs::create_dir_all(data.join("bin")).unwrap();
    std::fs::write(data.join("bin/localhost-provider"), STUB).unwrap();
    write_manifest(&data);
    let secret = data.join("Users/secret.bin");
    std::fs::create_dir_all(secret.parent().unwrap()).unwrap();
    std::fs::write(&secret, b"private").unwrap();
    std::fs::set_permissions(&secret, std::fs::Permissions::from_mode(0o000)).unwrap();

    let port = held_port::HeldPort::new();
    let addr = port.addr().to_string();

    let mut child = Command::new(env!("CARGO_BIN_EXE_elastos"))
        .args([
            "serve",
            "-a",
            &addr,
            "--storage-path",
            storage.to_str().unwrap(),
        ])
        .env_clear()
        .env("HOME", &home)
        .env("PATH", "/usr/bin:/bin")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .spawn()
        .unwrap();
    let output = Arc::new(Mutex::new(String::new()));
    pump(child.stdout.take().unwrap(), Arc::clone(&output));
    pump(child.stderr.take().unwrap(), Arc::clone(&output));
    let mut serve = Serve {
        child,
        output,
        data: data.clone(),
        _port: Some(port),
    };

    let deadline = Instant::now() + Duration::from_secs(180);
    let mut health = 0;
    while Instant::now() < deadline {
        if let Some(status) = serve.child.try_wait().unwrap() {
            panic!(
                "serve exited {status} before it was ready\n{}",
                serve.output.lock().unwrap()
            );
        }
        if let Some((status, _)) = http(
            &addr,
            &format!("GET /api/health HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n"),
        ) {
            health = status;
            if status == 200 && sentence_from(&serve.output.lock().unwrap()).is_some() {
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    let logged = serve.output.lock().unwrap().clone();
    if sentence_from(&logged).is_none() {
        panic!("health {health}; serve did not print the sentence\n{logged}");
    }
    assert_eq!(health, 200, "{logged}");
    (serve, addr)
}

/// `elastos run` of a content folder is a preview on this computer. It starts
/// no helper that gives the page a public address, and it suggests none.
#[test]
fn a_local_preview_gets_no_public_address() {
    use elastos_server::bundle_admission::bundle_signature_path;
    use elastos_server::publisher_key::{open_publisher_key, sign_bundle};
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");
    #[cfg(target_os = "macos")]
    let data = home.join("Library/Application Support/elastos");
    #[cfg(not(target_os = "macos"))]
    let data = home.join(".local/share/elastos");
    std::fs::create_dir_all(data.join("bin")).unwrap();
    std::fs::write(data.join("bin/localhost-provider"), STUB).unwrap();
    write_manifest(&data);
    let key = open_publisher_key(&data).unwrap();
    let key = hex::encode(key.signing_key().verifying_key().as_bytes());
    std::fs::write(
        data.join("config.toml"),
        format!("trusted_keys = [\"{key}\"]\n"),
    )
    .unwrap();
    let pages = temp.path().join("pages");
    std::fs::create_dir(&pages).unwrap();
    std::fs::write(pages.join("index.html"), "<p>a draft</p>").unwrap();
    std::fs::write(
        pages.join("capsule.json"),
        r#"{"schema":"elastos.capsule/v1","version":"0.1.0","name":"pages","role":"content","type":"data","entrypoint":"index.html"}"#,
    )
    .unwrap();
    let signed = sign_bundle(&data, &pages, None).unwrap();
    let kept = bundle_signature_path(&data, &signed.cid.parse().unwrap());
    std::fs::create_dir_all(kept.parent().unwrap()).unwrap();
    std::fs::copy(&signed.signature_file, kept).unwrap();

    let mut child = Command::new(env!("CARGO_BIN_EXE_elastos"))
        .args(["run", pages.to_str().unwrap()])
        .env_clear()
        .env("HOME", &home)
        // No program here opens a browser on the test machine.
        .env("PATH", temp.path().join("no-bin"))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .spawn()
        .unwrap();
    let output = Arc::new(Mutex::new(String::new()));
    pump(child.stdout.take().unwrap(), Arc::clone(&output));
    pump(child.stderr.take().unwrap(), Arc::clone(&output));
    let mut serve = Serve {
        child,
        output,
        data,
        _port: None,
    };
    let deadline = Instant::now() + Duration::from_secs(180);
    // The line comes after everything that this command starts.
    let shown = loop {
        let shown = serve.output.lock().unwrap().clone();
        if shown.contains("  Local preview: http://127.0.0.1:") {
            break shown;
        }
        if let Some(status) = serve.child.try_wait().unwrap() {
            panic!("the preview ended {status}\n{shown}");
        }
        assert!(Instant::now() < deadline, "no preview\n{shown}");
        std::thread::sleep(Duration::from_millis(50));
    };
    for word in ["ublic preview", "tunnel", "cloudflare"] {
        assert!(!shown.contains(word), "{word}: {shown}");
    }
}

fn sentence_from(output: &str) -> Option<&str> {
    let line = output
        .lines()
        .find(|line| line.contains("Local apps are off. "))?;
    Some(line.split_once("Local apps are off. ").unwrap().1.trim())
}

fn write_manifest(data: &Path) {
    let platform = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") => "linux-amd64",
        ("linux", "aarch64") => "linux-arm64",
        ("macos", "aarch64") => "darwin-arm64",
        ("macos", "x86_64") => "darwin-amd64",
        (os, arch) => panic!("unsupported test platform {os}-{arch}"),
    };
    let manifest = format!(
        r#"{{
  "external": {{
    "localhost-provider": {{
      "install_path": "bin/localhost-provider",
      "platforms": {{
        "{platform}": {{
          "checksum": "sha256:{STUB_SHA256}",
          "install_path": "bin/localhost-provider"
        }}
      }},
      "provider_runtime": {{
        "role": "provider",
        "substrate": "native",
        "runtime_abi": "elastos.provider-stdio/v1",
        "execution": "native-provider",
        "provides": "localhost://"
      }}
    }}
  }},
  "capsules": {{}},
  "profiles": {{}}
}}
"#
    );
    std::fs::write(data.join("components.json"), manifest).unwrap();
}

fn pump(mut pipe: impl Read + Send + 'static, slot: Arc<Mutex<String>>) {
    std::thread::spawn(move || {
        let mut buf = [0u8; 4096];
        loop {
            match pipe.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    slot.lock()
                        .unwrap()
                        .push_str(&String::from_utf8_lossy(&buf[..n]));
                }
            }
        }
    });
}

fn http(addr: &str, request: &str) -> Option<(u16, String)> {
    let mut stream =
        std::net::TcpStream::connect_timeout(&addr.parse().ok()?, Duration::from_secs(2)).ok()?;
    stream.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
    stream
        .set_write_timeout(Some(Duration::from_secs(5)))
        .ok()?;
    stream.write_all(request.as_bytes()).ok()?;
    let mut buf = Vec::new();
    let mut chunk = [0u8; 2048];
    loop {
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                buf.extend_from_slice(&chunk[..n]);
                if let Some(parsed) = split_http(&buf) {
                    return Some(parsed);
                }
            }
            Err(err)
                if err.kind() == std::io::ErrorKind::WouldBlock
                    || err.kind() == std::io::ErrorKind::TimedOut =>
            {
                break;
            }
            Err(_) => return None,
        }
    }
    split_http(&buf)
}

fn split_http(buf: &[u8]) -> Option<(u16, String)> {
    let text = String::from_utf8_lossy(buf);
    let (head, body) = text.split_once("\r\n\r\n")?;
    let status = head
        .lines()
        .next()?
        .split_whitespace()
        .nth(1)?
        .parse()
        .ok()?;
    let length = head.lines().find_map(|line| {
        let (name, value) = line.split_once(':')?;
        if name.eq_ignore_ascii_case("content-length") {
            value.trim().parse::<usize>().ok()
        } else {
            None
        }
    });
    match length {
        Some(length) if body.len() >= length => Some((status, body[..length].to_string())),
        Some(_) => None,
        None => Some((status, body.to_string())),
    }
}

fn json_string<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    let needle = format!("\"{key}\"");
    let after = text
        .split_once(&needle)?
        .1
        .trim_start()
        .strip_prefix(':')?
        .trim_start();
    let value = after.strip_prefix('"')?;
    Some(&value[..value.find('"')?])
}
