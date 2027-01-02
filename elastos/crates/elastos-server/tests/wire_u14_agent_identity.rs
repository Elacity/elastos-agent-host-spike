// Without agents in the program there is nothing to turn on.
#![cfg(all(unix, feature = "prototype-agents"))]

use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use aes_gcm::{
    aead::{Aead, Payload},
    Aes256Gcm, KeyInit, Nonce,
};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use elastos_common::localhost::{
    publisher_release_head_path, publisher_release_manifest_path, rooted_localhost_fs_path,
};
use elastos_identity::{IdentityStore, StoredCredential};
use elastos_runtime::auth::{
    AuthSessionGrantV1, PasskeyWebAuthnBinding, PrincipalRootCryptoProfileV1,
    PrincipalRootProtectionV1, PrincipalRootProtectorEnvelopeV1, PrincipalRootProtectorKind,
    PrincipalRootProtectorV1, PrincipalRootRecoveryArchiveV1, ProofBinding, RecoveryKitV1,
    DEFAULT_PRINCIPAL_ROOT_CIPHER, PRINCIPAL_ROOT_PROTECTION_SCHEMA, RECOVERY_KIT_SCHEMA,
};
use elastos_runtime::capability::CapabilityToken;
use elastos_server::auth::RuntimePrincipalRole;
use elastos_server::signature_envelope::{verify_envelope, SignaturePolicy};
use hkdf::Hkdf;
use p256::ecdsa::signature::Signer;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

#[path = "fixtures/app_worker.rs"]
mod app_worker;
use app_worker::{worker_binary, WORKER};
#[path = "fixtures/held_port.rs"]
mod held_port;

const SUBMIT: &str = "localhost://inspect/submit_agent_plan";
/// The one name under which Home asks the owner.
const SUBMIT_ASKED: &str = "localhost://inspect/submit_agent_plan";
const RP: &str = "localhost";
const AGENT_HOST_NAME: &str = "agent-host";
const RECORDS: &str = "ElastOS/System/Auth/agent-records.json";
const MISMATCH: &str =
    "agents are unavailable: the agent file does not match this Home's signed record";

struct GatewayChild {
    child: Child,
}

impl Drop for GatewayChild {
    fn drop(&mut self) {
        let group = nix::unistd::Pid::from_raw(self.child.id() as i32);
        let _ = nix::sys::signal::killpg(group, nix::sys::signal::Signal::SIGKILL);
        let _ = self.child.wait();
    }
}

fn now_ts() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock before Unix epoch")
        .as_secs()
}

fn home_data_dir(home_root: &Path) -> PathBuf {
    #[cfg(target_os = "macos")]
    {
        home_root.join("Library/Application Support/elastos")
    }
    #[cfg(not(target_os = "macos"))]
    {
        home_root.join(".local/share/elastos")
    }
}

fn raw_cid(bytes: &[u8]) -> String {
    cid::Cid::new_v1(
        0x55,
        cid::multihash::Multihash::<64>::wrap(0x12, &Sha256::digest(bytes)).unwrap(),
    )
    .to_string()
}

fn descriptor(bytes: &[u8]) -> serde_json::Value {
    serde_json::json!({
        "cid": raw_cid(bytes),
        "sha256": hex::encode(Sha256::digest(bytes)),
        "size": bytes.len(),
    })
}

fn sign_release_envelope(
    key: &ed25519_dalek::SigningKey,
    payload: &serde_json::Value,
    domain: &str,
) -> Vec<u8> {
    let (signature, signer_did) = elastos_server::crypto::domain_separated_sign(
        key,
        domain,
        &serde_json::to_vec(payload).unwrap(),
    );
    serde_json::to_vec(&serde_json::json!({
        "payload": payload,
        "signature": signature,
        "signer_did": signer_did,
    }))
    .unwrap()
}

fn sign_capsule_manifest(
    key: &ed25519_dalek::SigningKey,
    manifest: &serde_json::Value,
    entrypoint_bytes: &[u8],
) -> Vec<u8> {
    let mut parsed: elastos_common::CapsuleManifest =
        serde_json::from_value(manifest.clone()).expect("valid capsule manifest");
    let hash = elastos_runtime::signature::hash_content(entrypoint_bytes);
    elastos_runtime::signature::sign_capsule(key, &mut parsed, &hash).unwrap();
    serde_json::to_vec_pretty(&parsed).unwrap()
}

fn plan() -> Value {
    json!({"steps": [{
        "scheme": "localhost", "operation": "write",
        "request": {"path": "localhost://UsersAI/self/Documents/plan.md", "content": [112,108,97,110]}
    }]})
}

// Reuse the Bus v1 request/invoke guest. It passes the returned grant directly
// to invoke. Place the URI and plan above both result areas and below the heap.
fn plan_guest() -> Vec<u8> {
    let body = plan().to_string();
    assert!(1024 + SUBMIT.len() <= 1152 && 1152 + body.len() <= 4096);
    let mut wat = include_str!("../../../tests/fixtures/components/non-agent-model.wat").to_owned();
    let mut set = |from: &str, to: &str, count: usize| {
        assert_eq!(wat.matches(from).count(), count, "guest operand {from}");
        wat = wat.replace(from, to);
    };
    set("i32.const 256", "i32.const 1024", 3);
    set("i32.const 22", &format!("i32.const {}", SUBMIT.len()), 2);
    set("\"elastos://model/offers\"", &format!("\"{SUBMIT}\""), 1);
    set("\"read\"", "\"write\"", 1);
    set(r"\20\01\00\00\04", r"\20\01\00\00\05", 1);
    set("\"offers_list\"", "\"submit_agent_plan\"", 1);
    set("i32.const 11\n", "i32.const 17\n", 1);
    set(
        "i32.const 320) \"{}\"",
        &format!("i32.const 1152) {body:?}"),
        1,
    );
    set(
        "i32.const 320\n      i32.const 2",
        &format!("i32.const 1152\n      i32.const {}", body.len()),
        1,
    );
    wat::parse_str(wat).expect("Agent Host plan component")
}

fn install_signed_agent_host_release(data_dir: &Path, runtime_bin: &Path) {
    let release_key = ed25519_dalek::SigningKey::from_bytes(&[91u8; 32]);
    let publisher_did = elastos_server::crypto::encode_signing_key_did(&release_key);

    let host_rel = format!("capsules/{AGENT_HOST_NAME}");
    let host_dir = data_dir.join(&host_rel);
    std::fs::create_dir_all(&host_dir).unwrap();

    let trusted = hex::encode(release_key.verifying_key().to_bytes());
    std::fs::write(
        data_dir.join("config.toml"),
        format!("dev_mode = false\ntrusted_keys = [\"{trusted}\"]\n"),
    )
    .unwrap();
    let wasm_bytes = plan_guest();
    let mut manifest: Value =
        serde_json::from_str(include_str!("../../../../capsules/agent-host/capsule.json")).unwrap();
    assert_eq!(manifest["name"], AGENT_HOST_NAME);
    // This guest stands in for the shipped program and speaks Bus v1.
    manifest.as_object_mut().unwrap().remove("wit_interfaces");
    manifest["bus_contract"] = json!(elastos_common::ELASTOS_BUS_V1_CONTRACT);
    manifest["wit_world_sha256"] = json!(elastos_common::elastos_bus_v1_wit_sha256());
    let entrypoint_name = manifest["entrypoint"].as_str().unwrap();
    assert_eq!(entrypoint_name, "agent-host.component.wasm");
    std::fs::write(host_dir.join(entrypoint_name), &wasm_bytes).unwrap();
    let signed_manifest = sign_capsule_manifest(&release_key, &manifest, &wasm_bytes);
    std::fs::write(host_dir.join("capsule.json"), &signed_manifest).unwrap();

    let encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    let mut tar_builder = tar::Builder::new(encoder);
    tar_builder.append_dir_all("pkg", &host_dir).unwrap();
    let archive_bytes = tar_builder.into_inner().unwrap().finish().unwrap();
    let archive_sha = hex::encode(Sha256::digest(&archive_bytes));
    let archive_cid = raw_cid(&archive_bytes);
    let archives_dir = data_dir.join("capsules/.archives");
    std::fs::create_dir_all(&archives_dir).unwrap();
    std::fs::write(archives_dir.join(&archive_sha), &archive_bytes).unwrap();
    std::fs::write(host_dir.join(".elastos-cid"), format!("{archive_cid}\n")).unwrap();
    std::fs::write(
        host_dir.join(".elastos-artifact-sha256"),
        format!("{archive_sha}\n"),
    )
    .unwrap();

    let bundle_cid = elastos_bundle_identity::checked_bundle_within(
        &host_dir,
        elastos_bundle_identity::Budget::RELEASE,
    )
    .expect("walk agent-host fixture")
    .cid()
    .to_string();

    let release_path = format!("{AGENT_HOST_NAME}.tar.gz");
    let platform = elastos_server::update::detect_release_platform();
    // Home runs every app in the worker that its signed release names.
    app_worker::install_binary(data_dir);
    let worker_platform = elastos_server::setup::detect_platform();
    let template: Value =
        serde_json::from_str(include_str!("../../../../components.json")).unwrap();
    let mut worker = template["external"][WORKER].clone();
    let mut worker_info = worker["platforms"][&worker_platform].take();
    let worker_sha = hex::encode(Sha256::digest(worker_binary()));
    worker_info["checksum"] = json!(format!("sha256:{worker_sha}"));
    worker_info["size"] = json!(worker_binary().len());
    worker_info["cid"] = json!(raw_cid(worker_binary()));
    worker["platforms"] = json!({(&worker_platform): worker_info.clone()});
    let components = serde_json::json!({
        "schema": "elastos.components/v1",
        "external": {
            (WORKER): worker,
            (AGENT_HOST_NAME): {
                "platforms": {
                    "*": {
                        "install_path": host_rel,
                        "extract_path": "pkg",
                        "release_path": release_path,
                        "cid": archive_cid,
                        "checksum": format!("sha256:{archive_sha}"),
                        "size": archive_bytes.len()
                    }
                }
            }
        },
        "capsules": {},
        "profiles": {}
    });
    let components_bytes = serde_json::to_vec_pretty(&components).unwrap();
    std::fs::write(data_dir.join("components.json"), &components_bytes).unwrap();

    let sign_record = |payload: serde_json::Value, domain: &str| -> serde_json::Value {
        let bytes = sign_release_envelope(&release_key, &payload, domain);
        serde_json::from_slice(&bytes).unwrap()
    };
    let host = json!({
        "name": AGENT_HOST_NAME, "platform": "*", "sha256": archive_sha,
        "size": archive_bytes.len(), "cid": archive_cid, "release_path": release_path,
    });
    let worker = json!({
        "name": WORKER, "platform": worker_platform, "sha256": worker_sha,
        "size": worker_info["size"], "cid": worker_info["cid"],
        "release_path": worker_info["release_path"],
    });
    let worker_cid = worker["cid"].as_str().unwrap().to_owned();
    let record = |row: &Value, version: u8, bundle_cid: &str| {
        let mut row = row.clone();
        row["schema"] = json!(format!("elastos.capsule.record/v{version}"));
        row["capsule_version"] = Value::Null;
        row["signer_did"] = json!(publisher_did);
        if version == 2 {
            row["bundle_cid"] = json!(bundle_cid);
        }
        sign_record(row, &format!("elastos.capsule.record.v{version}"))
    };
    let records = |version| {
        json!([
            record(&host, version, &bundle_cid),
            record(&worker, version, &worker_cid)
        ])
    };

    let runtime_bytes = std::fs::read(runtime_bin).expect("read elastos binary");
    let release = sign_release_envelope(
        &release_key,
        &serde_json::json!({
            "schema": "elastos.release/v1",
            "version": "2.0.2",
            "channel": "stable",
            "capsule_records": records(1),
            "capsule_records_v2": records(2),
            "platforms": {
                (platform): {
                    "binary": descriptor(&runtime_bytes),
                    "components": descriptor(&components_bytes),
                }
            }
        }),
        "elastos.release.v1",
    );
    let head = sign_release_envelope(
        &release_key,
        &serde_json::json!({
            "schema": "elastos.release.head/v1",
            "version": "2.0.2",
            "channel": "stable",
            "latest_release_cid": raw_cid(&release),
            "release_sha256": hex::encode(Sha256::digest(&release)),
        }),
        "elastos.release.head.v1",
    );
    let head_path = publisher_release_head_path(data_dir);
    std::fs::create_dir_all(head_path.parent().unwrap()).unwrap();
    std::fs::write(&head_path, &head).unwrap();
    std::fs::write(publisher_release_manifest_path(data_dir), &release).unwrap();

    let source: elastos_server::sources::TrustedSource =
        serde_json::from_value(serde_json::json!({
            "name": "wire-u14-fixture",
            "publisher_dids": [publisher_did],
            "channel": "stable",
            "installed_version": "2.0.2",
            "install_path": runtime_bin,
            "head_cid": raw_cid(&head),
        }))
        .unwrap();
    std::fs::write(
        data_dir.join("sources.json"),
        serde_json::to_vec(&elastos_server::sources::TrustedSourcesConfig {
            schema: "elastos.trusted-sources/v1".into(),
            default_source: source.name.clone(),
            sources: vec![source],
        })
        .unwrap(),
    )
    .unwrap();
}

fn setup_owner_protection(data_dir: &Path, principal_id: &str, localhost_root: &str, now: u64) {
    let data_key = [42u8; 32];
    let data_key_id = format!("pdek:{}", hex::encode(&Sha256::digest(data_key)[..16]));
    let salt = [17u8; 32];
    let nonce_wrap = [19u8; 12];
    let nonce_desc = [23u8; 12];
    let recovery_phrase = "a1b2-c3d4-e5f6-0123-4567-89ab-cdef-1357";

    let hk = Hkdf::<Sha256>::new(Some(&salt), recovery_phrase.as_bytes());
    let mut wrap_key = [0u8; 32];
    let info = format!("elastos:root-recovery:v1:{principal_id}:{localhost_root}");
    hk.expand(info.as_bytes(), &mut wrap_key).unwrap();

    let wrapped_data_key = Aes256Gcm::new_from_slice(&wrap_key)
        .unwrap()
        .encrypt(Nonce::from_slice(&nonce_wrap), data_key.as_slice())
        .unwrap();
    let descriptor_json = serde_json::to_vec(&serde_json::json!({
        "schema": "elastos.principal.root-descriptor/v1",
        "principal_id": principal_id,
        "localhost_root": localhost_root,
        "data_key_id": data_key_id,
    }))
    .unwrap();
    let encrypted_descriptor = Aes256Gcm::new_from_slice(&data_key)
        .unwrap()
        .encrypt(
            Nonce::from_slice(&nonce_desc),
            Payload {
                msg: &descriptor_json,
                aad: b"",
            },
        )
        .unwrap();

    let protector_id = "protector:recovery-kit:wire-u14".to_string();
    let encrypted_root_descriptor = format!(
        "aes-256-gcm:v1:{}:{}",
        URL_SAFE_NO_PAD.encode(nonce_desc),
        URL_SAFE_NO_PAD.encode(encrypted_descriptor),
    );
    let crypto = PrincipalRootCryptoProfileV1 {
        recovery_kdf: "hkdf-sha256".to_string(),
        ..PrincipalRootCryptoProfileV1::default()
    };
    let kit = RecoveryKitV1 {
        schema: RECOVERY_KIT_SCHEMA.to_string(),
        kit_id: "kit:wire-u14".to_string(),
        principal_id: principal_id.to_string(),
        localhost_root: localhost_root.to_string(),
        protector_id: protector_id.clone(),
        data_key_id: data_key_id.clone(),
        crypto: crypto.clone(),
        recovery_phrase: recovery_phrase.to_string(),
        salt: URL_SAFE_NO_PAD.encode(salt),
        nonce: URL_SAFE_NO_PAD.encode(nonce_wrap),
        wrapped_data_key: URL_SAFE_NO_PAD.encode(wrapped_data_key),
        encrypted_root_descriptor,
        created_at: now,
        instructions: vec!["Store this test kit safely.".to_string()],
    };

    let auth_dir = rooted_localhost_fs_path(data_dir, "ElastOS/System/Auth").unwrap();
    std::fs::create_dir_all(&auth_dir).unwrap();
    std::fs::set_permissions(&auth_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    let archive_key = [77u8; 32];
    let archive_key_path = auth_dir.join("recovery-archive.key");
    std::fs::write(&archive_key_path, archive_key).unwrap();
    std::fs::set_permissions(&archive_key_path, std::fs::Permissions::from_mode(0o600)).unwrap();

    let archive_nonce = [31u8; 12];
    let kit_bytes = serde_json::to_vec(&kit).unwrap();
    let encrypted_kit = Aes256Gcm::new_from_slice(&archive_key)
        .unwrap()
        .encrypt(Nonce::from_slice(&archive_nonce), kit_bytes.as_slice())
        .unwrap();

    let protection = PrincipalRootProtectionV1 {
        schema: PRINCIPAL_ROOT_PROTECTION_SCHEMA.to_string(),
        principal_id: principal_id.to_string(),
        localhost_root: localhost_root.to_string(),
        data_key_id,
        crypto,
        protectors: vec![PrincipalRootProtectorV1 {
            protector_id,
            kind: PrincipalRootProtectorKind::RecoveryKit,
            label: "Recovery Kit".to_string(),
            subject: None,
            created_at: now,
            verified_at: Some(now),
            envelope: Some(PrincipalRootProtectorEnvelopeV1 {
                cipher: DEFAULT_PRINCIPAL_ROOT_CIPHER.to_string(),
                kdf: "hkdf-sha256".to_string(),
                salt: kit.salt.clone(),
                nonce: kit.nonce.clone(),
                wrapped_data_key: kit.wrapped_data_key.clone(),
            }),
            archive: Some(PrincipalRootRecoveryArchiveV1 {
                cipher: DEFAULT_PRINCIPAL_ROOT_CIPHER.to_string(),
                nonce: URL_SAFE_NO_PAD.encode(archive_nonce),
                encrypted_recovery_kit: URL_SAFE_NO_PAD.encode(encrypted_kit),
                created_at: now,
            }),
            profile_coverage: None,
        }],
        created_at: now,
        updated_at: now,
    };
    elastos_server::auth::store_principal_root_protection(data_dir, protection).unwrap();
}

fn add_passkey(
    data_dir: &Path,
    origin: &str,
    now: u64,
) -> (p256::ecdsa::SigningKey, PasskeyWebAuthnBinding) {
    let key = p256::ecdsa::SigningKey::from_slice(&[7; 32]).unwrap();
    let point = key.verifying_key().to_encoded_point(false);
    let mut cose = vec![0xa5, 0x01, 0x02, 0x03, 0x26, 0x20, 0x01, 0x21, 0x58, 0x20];
    cose.extend_from_slice(point.x().unwrap());
    cose.extend_from_slice(&[0x22, 0x58, 0x20]);
    cose.extend_from_slice(point.y().unwrap());
    let credential_id = URL_SAFE_NO_PAD.encode("wire-u14-owner");
    let public_key = URL_SAFE_NO_PAD.encode(cose);
    let mut store = IdentityStore::new(data_dir).unwrap();
    store.load().unwrap();
    store.add_credential(StoredCredential {
        credential_id: credential_id.clone(),
        public_key: public_key.clone(),
        sign_count: 0,
        rp_id: RP.into(),
    });
    store.save().unwrap();
    (
        key,
        PasskeyWebAuthnBinding {
            credential_id,
            public_key,
            rp_id: RP.into(),
            sign_count: 0,
            user_verified: true,
            origin: origin.into(),
            created_at: now,
            last_used_at: now,
            revoked_at: None,
        },
    )
}

async fn checked(request: reqwest::RequestBuilder) -> Value {
    request
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap()
}

async fn step_up(
    client: &reqwest::Client,
    origin: &str,
    home_token: &str,
    system_token: &str,
    key: &p256::ecdsa::SigningKey,
    credential_id: &str,
    (count, operation, request): (u32, &str, Value),
) -> String {
    let post = |step: &str| {
        client
            .post(format!("{origin}/api/auth/passkey-step-up/{step}"))
            .header("x-elastos-home-token", home_token)
            .header("origin", origin)
            .header("sec-fetch-site", "same-origin")
            .header("referer", format!("{origin}/home/"))
    };
    let begun = checked(post("begin").json(&json!({
        "schema": "elastos.auth.passkey-step-up.begin.request/v1",
        "app_token": system_token, "operation": operation, "request": request
    })))
    .await;
    let challenge = begun["options"]["publicKey"]["challenge"].as_str().unwrap();
    let client_data =
        json!({"type": "webauthn.get", "challenge": challenge, "origin": origin}).to_string();
    let mut auth = Sha256::digest(RP.as_bytes()).to_vec();
    auth.push(0x05);
    auth.extend_from_slice(&count.to_be_bytes());
    let mut signed = auth.clone();
    signed.extend_from_slice(&Sha256::digest(client_data.as_bytes()));
    let signature: p256::ecdsa::Signature = key.sign(&signed);
    let completed = checked(post("complete").json(&json!({
        "schema": "elastos.auth.passkey-step-up.complete.request/v1",
        "ceremony_id": begun["ceremony_id"],
        "response": {"id": credential_id, "rawId": credential_id, "type": "public-key",
          "response": {
            "clientDataJson": URL_SAFE_NO_PAD.encode(client_data.as_bytes()),
            "authenticatorData": URL_SAFE_NO_PAD.encode(auth),
            "signature": URL_SAFE_NO_PAD.encode(signature.to_der().as_bytes()),
            "userHandle": null
          }}
    })))
    .await;
    completed["step_up_token"].as_str().unwrap().to_owned()
}

/// Home prints this line once its socket is bound, just before it serves.
const READY_LINE: &str = "  Cache is unbounded (Tier 1)";

/// Resolves to true at Home's ready line, false when its output ends first.
/// The thread keeps reading afterwards, so Home never blocks on a full pipe.
fn home_ready_line(stdout: std::process::ChildStdout) -> tokio::sync::oneshot::Receiver<bool> {
    use std::io::BufRead;
    let (tx, rx) = tokio::sync::oneshot::channel();
    std::thread::spawn(move || {
        let mut tx = Some(tx);
        for line in std::io::BufReader::new(stdout).lines() {
            let Ok(line) = line else { break };
            if line.starts_with(READY_LINE) {
                if let Some(tx) = tx.take() {
                    let _ = tx.send(true);
                }
            }
        }
        if let Some(tx) = tx {
            let _ = tx.send(false);
        }
    });
    rx
}

async fn check_live_plan(
    data_dir: &Path,
    client: &reqwest::Client,
    pid: u32,
    launched: &Value,
    owner: &str,
    agent: &str,
    did: &str,
) {
    let coords: Value =
        serde_json::from_slice(&std::fs::read(data_dir.join("agent-runtime-coords.json")).unwrap())
            .unwrap();
    assert_eq!(coords["pid"], pid);
    assert_eq!(coords["runtime_kind"], "agent");
    let url = coords["api_url"].as_str().unwrap();
    let shell = checked(client.post(format!("{url}/api/auth/attach")).json(&json!({
        "secret": coords["attach_secret"], "scope": "shell"
    })))
    .await;
    let shell = shell["token"].as_str().unwrap();
    let session = launched["session_id"].as_str().unwrap();
    assert_eq!(launched["agent_id"], agent);
    assert_eq!(launched["capsule_id"], session);
    // One request at a time. Each HTTP call has 10 s, the two poll phases
    // together have 25 s (inside the bridge's 30 s approval window). That
    // deadline is the caller's, so a slow machine does not use up a count.
    let request_id = loop {
        let pending = checked(
            client
                .get(format!("{url}/api/capability/pending"))
                .bearer_auth(shell),
        )
        .await;
        if let Some(ask) = pending["requests"].as_array().unwrap().first() {
            assert_eq!(ask["agent_id"], agent);
            assert_eq!(ask["session_id"], session);
            assert_eq!(ask["resource"], SUBMIT_ASKED);
            assert_eq!(ask["action"], "write");
            break ask["request_id"].as_str().unwrap().to_owned();
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    let grant = || {
        client
            .post(format!("{url}/api/capability/grant"))
            .bearer_auth(shell)
            .json(&json!({"request_id": request_id, "duration": "session"}))
    };
    // Keep the guest and its pending request live. Restoring the same file
    // must let the owner grant that request within the original deadline.
    let records = rooted_localhost_fs_path(data_dir, RECORDS).unwrap();
    let saved = records.with_extension("saved");
    std::fs::rename(&records, &saved).unwrap();
    let refused = grant().send().await.unwrap();
    assert_eq!(refused.status(), reqwest::StatusCode::CONFLICT);
    assert_eq!(refused.text().await.unwrap(), MISMATCH);
    assert!(!records.exists());
    std::fs::rename(saved, records).unwrap();
    let granted = checked(grant()).await;
    assert_eq!(granted["success"], true);
    // The answer holds the grant's id, which says nothing itself. That the
    // grant is this agent's own shows below: only with it is the plan taken.
    assert!(CapabilityToken::from_base64(granted["token"].as_str().unwrap()).is_err());

    let store = data_dir.join("inspect-actions");
    loop {
        if store.is_dir() {
            if let Some(path) = std::fs::read_dir(&store)
                .unwrap()
                .map(|entry| entry.unwrap().path())
                .find(|path| path.extension().is_some_and(|ext| ext == "json"))
            {
                let record: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
                assert_eq!(record["principal_id"], owner);
                assert_eq!(record["requester_id"], agent);
                assert_eq!(record["session_id"], session);
                assert_eq!(record["id"], session);
                assert_eq!(record["request"], plan()["steps"][0]);
                let (payload, signer) = verify_envelope(
                    &serde_json::to_vec(&record["agent_envelope"]).unwrap(),
                    "elastos.agent.plan.v1",
                    &SignaturePolicy {
                        required: &["ed25519"],
                        optional: &[],
                    },
                )
                .unwrap();
                assert_eq!(signer, did);
                assert_eq!(
                    serde_json::from_slice::<Value>(&payload).unwrap(),
                    json!({
                        "owner_id": owner, "requester_id": agent, "session_id": session,
                        "capsule_id": session, "plan": plan(), "submitted_at": record["created_at"]
                    })
                );
                return;
            }
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn live_default_binary_enables_agents_creates_signed_identity_and_enforces_audit_floor() {
    let temp = tempfile::tempdir().expect("tempdir");
    let home_root = std::fs::canonicalize(temp.path()).unwrap();
    let data_dir = home_data_dir(&home_root);
    std::fs::create_dir_all(&data_dir).unwrap();

    std::fs::set_permissions(&data_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    // The owner's passkey belongs to this address, so it is known before Home starts.
    let port = held_port::HeldPort::new();
    let addr = port.addr().to_string();
    let origin = format!("http://localhost:{}", addr.rsplit_once(':').unwrap().1);
    let (device_key, device_did) = elastos_identity::load_or_create_did(&data_dir).unwrap();
    let now = now_ts();
    let (key, passkey) = add_passkey(&data_dir, &origin, now);
    let credential_id = passkey.credential_id.clone();
    let owner_id =
        elastos_server::auth::passkey_credential_principal_id(RP, &credential_id).unwrap();
    let binding = ProofBinding::passkey_webauthn(passkey);
    let principal = elastos_server::auth::upsert_principal_for_binding_as_role(
        &data_dir,
        binding,
        owner_id.clone(),
        RuntimePrincipalRole::Admin,
        now,
    )
    .unwrap();
    setup_owner_protection(
        &data_dir,
        &principal.principal_id,
        &principal.localhost_root,
        now,
    );

    // The parent and the current binary both read this original v1 grant.
    let legacy = serde_json::json!({
        "schema": AuthSessionGrantV1::SCHEMA,
        "grant_id": "grant:wire-u14-owner",
        "session_id": "auth:wire-u14-owner",
        "principal_id": principal.principal_id,
        "proof_binding_id": principal.proof_binding_id,
        "issued_at": now,
        "expires_at": now + 3600,
        "apps": ["home", "system"]
    });
    let grant: AuthSessionGrantV1 = serde_json::from_value(legacy.clone()).unwrap();
    assert_eq!(serde_json::to_value(&grant).unwrap(), legacy);
    elastos_server::auth::store_session_grant(&data_dir, grant.clone()).unwrap();
    let launch_token = |actor: &str, launch_id: &str| {
        let launch_payload = serde_json::to_vec(&serde_json::json!({
            "schema": "elastos.home.launch-token/v4",
            "launch_id": launch_id,
            "launch_context": {
                "schema": "elastos.runtime.browser-launch/v1",
                "selected_resource": actor,
                "executable_actor": actor,
                "authority_actor": "home"
            },
            "iat": now,
            "exp": now + 300,
            "principal_id": grant.principal_id,
            "session_id": grant.session_id,
            "proof_binding_id": grant.proof_binding_id,
            "grant_id": grant.grant_id,
            "non_delegatable": true
        }))
        .unwrap();
        let signed_token = elastos_server::signature_envelope::sign_envelope(
            &device_key,
            &launch_payload,
            "elastos.home.launch.v4",
        )
        .unwrap();
        URL_SAFE_NO_PAD.encode(signed_token)
    };
    let home_token = launch_token("home", "launch:abcdef0123456789abcdef0123456789");
    let system_token = launch_token("system", "launch:0123456789abcdef0123456789abcdef");

    // An installed program has one name. On Linux, cargo gives its own two.
    let runtime_bin = home_root.join("program/elastos");
    std::fs::create_dir(runtime_bin.parent().unwrap()).unwrap();
    std::fs::copy(env!("CARGO_BIN_EXE_elastos"), &runtime_bin).unwrap();
    std::fs::set_permissions(&runtime_bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    // A failed wait ends it and removes its folder, so macOS checks it first.
    #[cfg(target_os = "macos")]
    elastos_common::first_check::let_macos_check([runtime_bin.clone()]);
    install_signed_agent_host_release(&data_dir, &runtime_bin);

    let mut cmd = Command::new(&runtime_bin);
    cmd.process_group(0)
        .args(["gateway", "--addr", &addr])
        .env("HOME", &home_root)
        .env("XDG_DATA_HOME", home_root.join(".local/share"))
        .env("ELASTOS_QUIET_RUNTIME_NOTICES", "1")
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit());
    let mut child = GatewayChild {
        child: cmd.spawn().expect("spawn default elastos gateway"),
    };
    let ready = home_ready_line(child.child.stdout.take().expect("gateway stdout"));

    let client = reqwest::Client::builder()
        .no_proxy()
        .resolve("localhost", addr.parse().unwrap())
        .timeout(Duration::from_secs(10))
        .build()
        .unwrap();

    // Wait for Home's own ready line or the end of its output, at most 30 s.
    // Dropping GatewayChild stops the whole group on every exit.
    let started = tokio::time::timeout(Duration::from_secs(30), ready)
        .await
        .expect("gateway startup exceeded 30 seconds")
        .expect("gateway output reader stopped");
    if !started {
        let status = elastos_common::test_process::finish(&mut child.child, None)
            .unwrap()
            .status;
        panic!("live elastos gateway exited early ({status})");
    }
    // Home serves from the moment it prints the line, so one request is enough.
    let root = client.get(format!("{origin}/")).send().await.unwrap();
    assert!(
        root.status().is_success(),
        "gateway root: {}",
        root.status()
    );

    let authed_post = |path: &str, body: serde_json::Value| {
        client
            .post(format!("{origin}{path}"))
            .header("x-elastos-home-token", &system_token)
            .header("origin", "null")
            .json(&body)
    };
    let authed_get = |path: &str| {
        client
            .get(format!("{origin}{path}"))
            .header("x-elastos-home-token", &system_token)
            .header("origin", "null")
    };

    // 1. Enable agents on the live default-build binary.
    // Signed in is not enough: it asks for the passkey.
    let unasked = authed_post("/api/apps/system/agents/enable", json!({}))
        .send()
        .await
        .unwrap();
    assert!(unasked.status().is_client_error());
    let allow = step_up(
        &client,
        &origin,
        &home_token,
        &system_token,
        &key,
        &credential_id,
        (1, "agents.enable", json!({ "enabled": true })),
    )
    .await;
    let allow = json!({ "step_up_token": allow });
    let enable_resp = authed_post("/api/apps/system/agents/enable", allow)
        .send()
        .await
        .unwrap();
    let enable_status = enable_resp.status();
    let enable_body = enable_resp.text().await.unwrap();
    assert_eq!(
        enable_status,
        reqwest::StatusCode::OK,
        "default build must enable agents: {enable_body}"
    );
    let enable_json: serde_json::Value = serde_json::from_str(&enable_body).unwrap();
    assert_eq!(enable_json["enabled"], true);

    // 2. Create an agent on the live binary and verify it gets its own DID.
    let create_resp = authed_post(
        "/api/apps/system/agents/create",
        serde_json::json!({
            "display_name": "Scout",
            "agent_host": AGENT_HOST_NAME,
            "request_id": "req-wire-u14-1",
        }),
    )
    .send()
    .await
    .unwrap();
    let create_status = create_resp.status();
    let create_body = create_resp.text().await.unwrap();
    assert_eq!(
        create_status,
        reqwest::StatusCode::OK,
        "agent create failed: {create_body}"
    );
    let created: serde_json::Value = serde_json::from_str(&create_body).unwrap();
    let agent_id = created["agent_id"].as_str().expect("agent_id").to_string();
    let agent_did = created["agent_did"]
        .as_str()
        .expect("agent_did")
        .to_string();
    assert!(
        agent_did.starts_with("did:key:z"),
        "unexpected agent_did: {agent_did}"
    );
    assert_ne!(
        agent_did, device_did,
        "agent DID must be distinct from device DID"
    );
    assert_ne!(
        agent_did, owner_id,
        "agent DID must be distinct from owner id"
    );

    // Save the sequence=2 snapshot before activating (sequence=3).
    let records_path = rooted_localhost_fs_path(&data_dir, RECORDS).unwrap();
    let seq2_snapshot = std::fs::read(&records_path).expect("read agent-records.json at seq 2");

    // 3. Activate the agent (raises sequence to 3 with signed audit row).
    let activate_resp = authed_post(
        "/api/apps/system/agents/activate",
        serde_json::json!({
            "agent_id": agent_id,
            "active": true,
        }),
    )
    .send()
    .await
    .unwrap();
    assert_eq!(
        activate_resp.status(),
        reqwest::StatusCode::OK,
        "agent activate failed: {}",
        activate_resp.text().await.unwrap()
    );
    let seq3_snapshot = std::fs::read(&records_path).expect("read agent-records.json at seq 3");

    let proof = step_up(
        &client,
        &origin,
        &home_token,
        &system_token,
        &key,
        &credential_id,
        (2, "agent.start", json!({ "agent_id": agent_id })),
    )
    .await;
    // Runtime launch has a 60 s deadline. The gateway request allows 75 s.
    let launched = checked(
        authed_post(
            "/api/apps/system/agents/launch",
            json!({"agent_id": agent_id, "step_up_token": proof}),
        )
        .timeout(Duration::from_secs(75)),
    )
    .await;
    tokio::time::timeout(
        Duration::from_secs(25),
        check_live_plan(
            &data_dir,
            &client,
            child.child.id(),
            &launched,
            &owner_id,
            &agent_id,
            &agent_did,
        ),
    )
    .await
    .expect("Agent Host did not ask for plan access and store a signed plan within 25 seconds");
    assert_eq!(std::fs::read(&records_path).unwrap(), seq3_snapshot);

    // 4. Rolling back agent-records.json to seq 2 must cause Home to refuse closed.
    std::fs::write(&records_path, &seq2_snapshot).unwrap();
    std::fs::set_permissions(&records_path, std::fs::Permissions::from_mode(0o600)).unwrap();
    let rollback_resp = authed_get("/api/apps/system/agents").send().await.unwrap();
    let rollback_status = rollback_resp.status();
    let rollback_body = rollback_resp.text().await.unwrap();
    assert_eq!(
        rollback_status,
        reqwest::StatusCode::CONFLICT,
        "rolled-back agent-records.json must be refused closed: {rollback_body}"
    );

    assert_eq!(rollback_body, MISMATCH);
    assert_eq!(std::fs::read(&records_path).unwrap(), seq2_snapshot);

    // A rollback with a forward sequence must also fail before an owner write.
    let mut forged: Value = serde_json::from_slice(&seq2_snapshot).unwrap();
    forged["sequence"] = json!(4);
    let forged = serde_json::to_vec_pretty(&forged).unwrap();
    std::fs::write(&records_path, &forged).unwrap();
    for request in [
        authed_get("/api/apps/system/agents"),
        authed_post("/api/apps/system/agents/enable", json!({})),
    ] {
        let response = request.send().await.unwrap();
        assert_eq!(response.status(), reqwest::StatusCode::CONFLICT);
        assert_eq!(response.text().await.unwrap(), MISMATCH);
        assert_eq!(std::fs::read(&records_path).unwrap(), forged);
    }

    // 5. Truncating agent-records.json must cause Home to refuse closed.
    std::fs::write(&records_path, b"").unwrap();
    std::fs::set_permissions(&records_path, std::fs::Permissions::from_mode(0o600)).unwrap();
    let trunc_resp = authed_get("/api/apps/system/agents").send().await.unwrap();
    assert_eq!(
        trunc_resp.status(),
        reqwest::StatusCode::CONFLICT,
        "truncated agent-records.json must be refused closed"
    );

    assert_eq!(
        trunc_resp.text().await.unwrap(),
        "agents are unavailable: agent file does not parse"
    );
    assert_eq!(std::fs::metadata(&records_path).unwrap().len(), 0);

    // 6. Deleting agent-records.json must cause Home to refuse closed.
    std::fs::remove_file(&records_path).unwrap();
    let del_resp = authed_get("/api/apps/system/agents").send().await.unwrap();
    let del_status = del_resp.status();
    let del_body = del_resp.text().await.unwrap();
    assert_eq!(
        del_status,
        reqwest::StatusCode::CONFLICT,
        "deleted agent-records.json must be refused closed: {del_body}"
    );

    assert_eq!(del_body, MISMATCH);
    assert!(!records_path.exists());

    // 7. Restoring the genuine seq 3 snapshot restores normal agent operations.
    std::fs::write(&records_path, &seq3_snapshot).unwrap();
    std::fs::set_permissions(&records_path, std::fs::Permissions::from_mode(0o600)).unwrap();
    let ok_resp = authed_get("/api/apps/system/agents").send().await.unwrap();
    assert_eq!(
        ok_resp.status(),
        reqwest::StatusCode::OK,
        "restored seq 3 agent-records.json should succeed: {}",
        ok_resp.text().await.unwrap()
    );
}
