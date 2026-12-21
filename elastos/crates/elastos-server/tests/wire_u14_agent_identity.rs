#![cfg(unix)]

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
use elastos_runtime::auth::{
    AuthSessionGrantV1, PasskeyWebAuthnBinding, PrincipalRootCryptoProfileV1,
    PrincipalRootProtectionV1, PrincipalRootProtectorEnvelopeV1, PrincipalRootProtectorKind,
    PrincipalRootProtectorV1, PrincipalRootRecoveryArchiveV1, ProofBinding, RecoveryKitV1,
    DEFAULT_PRINCIPAL_ROOT_CIPHER, PRINCIPAL_ROOT_PROTECTION_SCHEMA, RECOVERY_KIT_SCHEMA,
};
use elastos_server::auth::RuntimePrincipalRole;
use hkdf::Hkdf;
use sha2::{Digest, Sha256};

const OWNER_ID: &str = "person:local:wire-u14-owner";
const AGENT_HOST_NAME: &str = "agent-host";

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
        .unwrap_or_default()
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

fn free_loopback_addr() -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind ephemeral port");
    let addr = listener.local_addr().expect("ephemeral local addr");
    drop(listener);
    addr.to_string()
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

fn install_signed_agent_host_release(data_dir: &Path, runtime_bin: &Path) {
    let release_key = ed25519_dalek::SigningKey::from_bytes(&[91u8; 32]);
    let publisher_did = elastos_server::crypto::encode_signing_key_did(&release_key);

    let host_rel = format!("capsules/{AGENT_HOST_NAME}");
    let host_dir = data_dir.join(&host_rel);
    std::fs::create_dir_all(&host_dir).unwrap();

    let wasm_bytes = wat::parse_str(include_str!(
        "../../../tests/fixtures/components/v2-resident.wat"
    ))
    .unwrap();
    let entrypoint_name = "agent-host.component.wasm";
    std::fs::write(host_dir.join(entrypoint_name), &wasm_bytes).unwrap();

    let manifest = serde_json::json!({
        "schema": "elastos.capsule/v1",
        "version": "0.1.0",
        "name": AGENT_HOST_NAME,
        "description": "Wire-U14 live-binary agent host fixture",
        "author": "ElastOS",
        "role": "app",
        "agent": { "kind": "agent" },
        "type": "wasm",
        "runtime_abi": "elastos.component/v1",
        "bus_contract": elastos_common::ELASTOS_BUS_V2_CONTRACT,
        "wit_world_sha256": elastos_common::elastos_bus_v2_wit_sha256(),
        "execution": "component",
        "projections": ["facts"],
        "entrypoint": entrypoint_name,
        "asks": [
            {
                "resource": "elastos://inspect/submit_agent_plan",
                "actions": ["write"]
            }
        ],
        "resources": {
            "memory_mb": 16,
            "cpu_shares": 10
        }
    });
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
    let components = serde_json::json!({
        "schema": "elastos.components/v1",
        "external": {
            AGENT_HOST_NAME: {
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
    let record_v1 = sign_record(
        serde_json::json!({
            "schema": "elastos.capsule.record/v1",
            "name": AGENT_HOST_NAME,
            "platform": "*",
            "capsule_version": null,
            "sha256": archive_sha,
            "size": archive_bytes.len(),
            "cid": archive_cid,
            "release_path": release_path,
            "signer_did": publisher_did,
        }),
        "elastos.capsule.record.v1",
    );
    let record_v2 = sign_record(
        serde_json::json!({
            "schema": "elastos.capsule.record/v2",
            "name": AGENT_HOST_NAME,
            "platform": "*",
            "capsule_version": null,
            "sha256": archive_sha,
            "size": archive_bytes.len(),
            "cid": archive_cid,
            "bundle_cid": bundle_cid,
            "release_path": release_path,
            "signer_did": publisher_did,
        }),
        "elastos.capsule.record.v2",
    );

    let runtime_bytes = std::fs::read(runtime_bin).expect("read elastos binary");
    let release = sign_release_envelope(
        &release_key,
        &serde_json::json!({
            "schema": "elastos.release/v1",
            "version": "2.0.2",
            "channel": "stable",
            "capsule_records": [record_v1],
            "capsule_records_v2": [record_v2],
            "platforms": {
                platform: {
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

#[tokio::test]
async fn live_default_binary_enables_agents_creates_signed_identity_and_enforces_audit_floor() {
    let temp = tempfile::tempdir().expect("tempdir");
    let home_root = std::fs::canonicalize(temp.path()).unwrap();
    let data_dir = home_data_dir(&home_root);
    std::fs::create_dir_all(&data_dir).unwrap();

    let (device_key, device_did) = elastos_identity::load_or_create_did(&data_dir).unwrap();
    let now = now_ts();
    let binding = ProofBinding::passkey_webauthn(PasskeyWebAuthnBinding {
        credential_id: "cred-wire-u14".to_string(),
        rp_id: "localhost".to_string(),
        public_key: "p256-test-cose".to_string(),
        sign_count: 1,
        user_verified: true,
        origin: "http://localhost".to_string(),
        created_at: now,
        last_used_at: now,
        revoked_at: None,
    });
    let principal = elastos_server::auth::upsert_principal_for_binding_as_role(
        &data_dir,
        binding,
        OWNER_ID.to_string(),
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
    let launch_payload = serde_json::to_vec(&serde_json::json!({
        "schema": "elastos.home.launch-token/v4",
        "launch_id": "launch:0123456789abcdef0123456789abcdef",
        "launch_context": {
            "schema": "elastos.runtime.browser-launch/v1",
            "selected_resource": "system",
            "executable_actor": "system",
            "authority_actor": "system"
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
    let system_token = URL_SAFE_NO_PAD.encode(signed_token);

    let runtime_bin = PathBuf::from(env!("CARGO_BIN_EXE_elastos"));
    install_signed_agent_host_release(&data_dir, &runtime_bin);

    let addr = free_loopback_addr();
    let origin = format!("http://{addr}");
    let mut cmd = Command::new(&runtime_bin);
    cmd.process_group(0)
        .args(["gateway", "--addr", &addr])
        .env("HOME", &home_root)
        .env("XDG_DATA_HOME", home_root.join(".local/share"))
        .env("ELASTOS_QUIET_RUNTIME_NOTICES", "1")
        .stdout(Stdio::null())
        .stderr(Stdio::inherit());
    let mut child = GatewayChild {
        child: cmd.spawn().expect("spawn default elastos gateway"),
    };

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .build()
        .unwrap();

    // One loopback probe at a time, at most 10 s per request and 30 s
    // overall. Dropping GatewayChild stops the whole group on every exit.
    tokio::time::timeout(Duration::from_secs(30), async {
        for _ in 0..150 {
            if let Some(status) = child.child.try_wait().unwrap() {
                panic!("live elastos gateway exited early ({status})");
            }
            if client
                .get(format!("{origin}/"))
                .send()
                .await
                .is_ok_and(|r| r.status().is_success())
            {
                return;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("gateway did not become ready in 150 probes");
    })
    .await
    .expect("gateway startup exceeded 30 seconds");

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
    // Fails on the unmodified parent commit (409 "agents are not built into this Runtime").
    let enable_resp = authed_post("/api/apps/system/agents/enable", serde_json::json!({}))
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
        agent_did, OWNER_ID,
        "agent DID must be distinct from owner id"
    );

    // Save the sequence=2 snapshot before activating (sequence=3).
    let records_path =
        rooted_localhost_fs_path(&data_dir, "ElastOS/System/Auth/agent-records.json").unwrap();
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

    let mismatch =
        "agents are unavailable: agent file does not match this Home's signed audit floor";
    assert_eq!(rollback_body, mismatch);
    assert_eq!(std::fs::read(&records_path).unwrap(), seq2_snapshot);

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

    assert_eq!(del_body, mismatch);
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
