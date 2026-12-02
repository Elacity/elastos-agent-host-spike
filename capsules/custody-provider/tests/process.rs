#![cfg(unix)]

use std::fs;
use std::io::{BufRead as _, BufReader, Write as _};
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use custody_provider::{
    load_state_from_root, parse_runtime_issuer_hex, provision_state_root, PROVISIONING_PROVIDER_ID,
    PROVISIONING_SCHEMA_V1,
};
use ed25519_dalek::{Signer as _, SigningKey};
use elastos_protected_content_contracts::{
    CanonicalContract, CustodyNodeProvisioningRecordV1, RightsDecisionV1,
    SignedNodeRightsDecisionV1, SignedRuntimeReleaseOperationV1,
};
use elastos_protected_content_provider_contracts::{
    CustodyProviderRequestV1, CustodyProviderResponseStatusV1, CustodyProviderResponseV1,
};

#[path = "support/fixtures.rs"]
mod fixtures;
use fixtures::*;

fn now_unix_seconds() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

fn issued_unix_seconds() -> u64 {
    now_unix_seconds().saturating_sub(5)
}

fn expires_unix_seconds() -> u64 {
    now_unix_seconds() + 40
}

const PROCESS_TEST_VALID_RELEASE_LIFETIME_SECS: u64 =
    elastos_protected_content_contracts::MAX_RELEASE_REQUEST_LIFETIME_SECS;

struct ProviderProcess {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

impl ProviderProcess {
    fn start() -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_custody-provider"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        Self {
            child,
            stdin,
            stdout,
        }
    }

    fn request(&mut self, value: serde_json::Value) -> serde_json::Value {
        serde_json::to_writer(&mut self.stdin, &value).unwrap();
        writeln!(self.stdin).unwrap();
        self.stdin.flush().unwrap();
        let mut line = String::new();
        self.stdout.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap()
    }

    fn stop(mut self) {
        let _ = self.request(serde_json::json!({"op": "shutdown"}));
        drop(self.stdin);
        let _ = self.child.wait();
    }

    fn shutdown_and_wait_with_stdin_open(mut self) {
        let response = self.request(serde_json::json!({"op": "shutdown"}));
        assert_eq!(response["status"], "ok");
        for _ in 0..50 {
            if let Some(status) = self.child.try_wait().unwrap() {
                assert!(status.success());
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let _ = self.child.kill();
        panic!("custody provider did not exit after shutdown acknowledgement");
    }
}

fn run_provision_command(root: &Path, trusted_runtime_issuer: &str) -> serde_json::Value {
    let output = Command::new(env!("CARGO_BIN_EXE_custody-provider"))
        .args([
            "provision",
            "--base-path",
            root.to_str().unwrap(),
            "--trusted-runtime-issuer",
            trusted_runtime_issuer,
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "status={:?} stdout={} stderr={}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

fn signed_decision_with(
    operation: &SignedRuntimeReleaseOperationV1,
    node_seed: u8,
    decision: RightsDecisionV1,
) -> SignedNodeRightsDecisionV1 {
    let authenticated = operation
        .verify(
            operation.statement().runtime_operation_issuer(),
            now_unix_seconds(),
        )
        .unwrap();
    let statement = elastos_protected_content_contracts::NodeRightsDecisionStatementV1::new(
        authenticated.release_request_hash(),
        authenticated.rights_request_hash(),
        authenticated.binding().clone(),
        authenticated.action(),
        node_public_key(node_seed),
        decision,
        digest(0x80),
        authenticated.statement().release_request().issued_at(),
        authenticated.statement().release_request().expires_at(),
    )
    .unwrap();
    SignedNodeRightsDecisionV1::new(
        statement.clone(),
        node_signing_key(node_seed)
            .sign(&statement.canonical_bytes().unwrap())
            .to_bytes()
            .to_vec(),
    )
    .unwrap()
}

fn prepare_config(root: &Path) -> serde_json::Value {
    prepare_config_with_seeds(root, 1, 1)
}

fn runtime_issuer_hex(seed: u8) -> String {
    let key = SigningKey::from_bytes(&[seed; 32]);
    format!("0x{}", hex_bytes(&key.verifying_key().to_bytes()))
}

fn prepare_config_with_seeds(root: &Path, custody_seed: u8, signing_seed: u8) -> serde_json::Value {
    use std::os::unix::fs::PermissionsExt;

    let root = fs::canonicalize(root).unwrap();
    let provider_parent = root.join("providers");
    if !provider_parent.exists() {
        fs::create_dir(&provider_parent).unwrap();
        fs::set_permissions(&provider_parent, fs::Permissions::from_mode(0o700)).unwrap();
    }
    let provider_root =
        provider_parent.join(format!("provider-{custody_seed:02x}-{signing_seed:02x}"));
    let runtime_issuer = parse_runtime_issuer_hex(&runtime_issuer_hex(0x42)).unwrap();
    if !provider_root.exists() {
        provision_state_root(&provider_root, runtime_issuer).unwrap();
    }
    if custody_seed != 1 {
        let custody = provider_root.join("node-custody-secret");
        fs::write(&custody, format!("0x{}", hex_bytes(&[custody_seed; 32]))).unwrap();
        fs::set_permissions(&custody, fs::Permissions::from_mode(0o600)).unwrap();
    }
    if signing_seed != 1 {
        let signing = provider_root.join("node-signing-key");
        fs::write(&signing, format!("0x{}", hex_bytes(&[signing_seed; 32]))).unwrap();
        fs::set_permissions(&signing, fs::Permissions::from_mode(0o600)).unwrap();
    }
    serde_json::json!({
        "op": "init",
        "config": {
            "base_path": provider_root,
            "allowed_paths": [],
            "read_only": false,
            "encryption_key": "",
            "extra": null
        }
    })
}

fn hex_bytes(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn request_value(request: &CustodyProviderRequestV1) -> serde_json::Value {
    serde_json::from_slice(&request.to_json_vec().unwrap()).unwrap()
}

fn sorted_object_keys(value: &serde_json::Value) -> Vec<&str> {
    let mut keys = value
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect::<Vec<_>>();
    keys.sort_unstable();
    keys
}

#[test]
fn custody_provider_provision_command_returns_both_public_keys_and_redacts_private_state() {
    let temp = tempfile::tempdir().unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        fs::set_permissions(temp.path(), fs::Permissions::from_mode(0o700)).unwrap();
    }
    let root = fs::canonicalize(temp.path()).unwrap().join("provider-root");
    let issuer = runtime_issuer_hex(0x42);
    let response = run_provision_command(&root, &issuer);
    assert_eq!(response["status"], "ok", "{response}");
    assert_eq!(sorted_object_keys(&response), vec!["data", "status"]);
    assert_eq!(
        sorted_object_keys(&response["data"]),
        vec![
            "node_custody_public_key",
            "node_public_key",
            "provider",
            "receipt",
            "schema",
        ]
    );
    assert_eq!(response["data"]["schema"], PROVISIONING_SCHEMA_V1);
    assert_eq!(response["data"]["provider"], PROVISIONING_PROVIDER_ID);

    let loaded = load_state_from_root(&root).unwrap();
    let expected_node_public_key = format!("0x{}", hex_bytes(loaded.node_public_key.as_bytes()));
    let expected_node_custody_public_key = format!(
        "0x{}",
        hex_bytes(loaded.node_custody_secret.public_key().unwrap().as_bytes())
    );
    assert_eq!(
        response["data"]["node_public_key"],
        expected_node_public_key
    );
    assert_eq!(
        response["data"]["node_custody_public_key"],
        expected_node_custody_public_key
    );

    let encoded = serde_json::to_string(&response).unwrap();
    let node_signing_key = fs::read_to_string(root.join("node-signing-key")).unwrap();
    let node_custody_secret = fs::read_to_string(root.join("node-custody-secret")).unwrap();
    assert!(!encoded.contains(temp.path().to_str().unwrap()));
    assert!(!encoded.contains(&node_signing_key));
    assert!(!encoded.contains(&node_custody_secret));
    assert!(!encoded.contains("path"));
    assert!(!encoded.contains("route"));
    assert!(!encoded.contains("carrier"));
    assert!(!encoded.contains("port"));
    assert!(!encoded.contains("credential"));
}

#[test]
fn custody_provider_provision_command_is_idempotent_for_public_identities() {
    let temp = tempfile::tempdir().unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        fs::set_permissions(temp.path(), fs::Permissions::from_mode(0o700)).unwrap();
    }
    let root = fs::canonicalize(temp.path()).unwrap().join("provider-root");
    let issuer = runtime_issuer_hex(0x42);
    let first = run_provision_command(&root, &issuer);
    let second = run_provision_command(&root, &issuer);

    assert_eq!(first["status"], "ok", "{first}");
    assert_eq!(second["status"], "ok", "{second}");
    assert_eq!(
        sorted_object_keys(&first["data"]),
        sorted_object_keys(&second["data"])
    );
    assert_eq!(
        first["data"]["node_public_key"],
        second["data"]["node_public_key"]
    );
    assert_eq!(
        first["data"]["node_custody_public_key"],
        second["data"]["node_custody_public_key"]
    );
    assert_eq!(first["data"]["receipt"], second["data"]["receipt"]);
}

#[test]
fn custody_provider_process_keeps_provisioning_issuer_while_buyer_runtime_releases_and_replays() {
    let temp = tempfile::tempdir().unwrap();
    let init_request = prepare_config(temp.path());
    let base_path = Path::new(init_request["config"]["base_path"].as_str().unwrap());
    let provider_node = load_provisioned_provider_node(base_path);
    let record = provisioning_record_with_provider(&provider_node);
    let provisioning = signed_provisioning(&record);
    let provision_request =
        CustodyProviderRequestV1::new_provision_node_share(&record, &provisioning).unwrap();
    let mut provider = ProviderProcess::start();
    let init = provider.request(init_request);
    assert_eq!(init["status"], "ok", "{init}");
    assert_eq!(init["data"]["provider"], PROVISIONING_PROVIDER_ID);
    assert_eq!(init["data"]["configured"], true);

    let provisioned = provider.request(request_value(&provision_request));
    assert_eq!(provisioned["status"], "ok", "{provisioned}");
    let provisioned_response: CustodyProviderResponseV1 =
        serde_json::from_value(provisioned["data"].clone()).unwrap();
    assert_eq!(
        provisioned_response.status(),
        CustodyProviderResponseStatusV1::Provisioned
    );
    assert_eq!(
        provisioned_response.provisioned_record_identity().unwrap(),
        record.record_identity().unwrap()
    );

    let duplicate = provider.request(request_value(&provision_request));
    assert_eq!(duplicate["data"], provisioned["data"]);

    let release_operation = signed_release_operation_with_runtime_seed_and_epoch(
        &record,
        0x43,
        signed_epoch_with_provider(&provider_node),
    );
    let decision = signed_decision_with_provider(
        &release_operation,
        &provider_node,
        RightsDecisionV1::Allowed,
    );
    let release_request =
        CustodyProviderRequestV1::new_release_contribution(&release_operation, &decision).unwrap();

    let contribution = provider.request(request_value(&release_request));
    assert_eq!(contribution["status"], "ok", "{contribution}");
    let contribution_response: CustodyProviderResponseV1 =
        serde_json::from_value(contribution["data"].clone()).unwrap();
    let signed_contribution = contribution_response.signed_node_contribution().unwrap();
    let authenticated = release_operation
        .verify(
            release_operation.statement().runtime_operation_issuer(),
            now_unix_seconds(),
        )
        .unwrap();
    let node_set = signed_epoch_with_provider(&provider_node)
        .statement()
        .node_set()
        .unwrap();
    authenticated
        .verify_node_contribution(&signed_contribution, &node_set, now_unix_seconds())
        .unwrap();

    let replay = provider.request(request_value(&release_request));
    assert_eq!(replay["data"], contribution["data"]);
    provider.stop();

    let mut restarted = ProviderProcess::start();
    assert_eq!(
        restarted.request(prepare_config(temp.path()))["status"],
        "ok"
    );
    let restart_replay = restarted.request(request_value(&release_request));
    assert_eq!(restart_replay["data"], contribution["data"]);
    restarted.stop();

    let mut wrong_secret = ProviderProcess::start();
    assert_eq!(
        wrong_secret.request(prepare_config_with_seeds(temp.path(), 2, 1))["status"],
        "ok"
    );
    let wrong_secret_response =
        serde_json::to_string(&wrong_secret.request(request_value(&provision_request))).unwrap();
    assert!(
        wrong_secret_response.contains("invalid_request"),
        "{wrong_secret_response}"
    );
    assert!(!wrong_secret_response.contains("backend_unavailable"));
    assert!(!wrong_secret_response.contains("0x02"));
    wrong_secret.stop();

    let wrong_signing_operation = signed_release_operation_with_provider(&record, &provider_node);
    let wrong_signing_decision = signed_decision_with_provider(
        &wrong_signing_operation,
        &provider_node,
        RightsDecisionV1::Allowed,
    );
    let wrong_signing_request = CustodyProviderRequestV1::new_release_contribution(
        &wrong_signing_operation,
        &wrong_signing_decision,
    )
    .unwrap();
    let mut wrong_signing = ProviderProcess::start();
    assert_eq!(
        wrong_signing.request(prepare_config_with_seeds(temp.path(), 1, 2))["status"],
        "ok"
    );
    let wrong_signing_response =
        serde_json::to_string(&wrong_signing.request(request_value(&wrong_signing_request)))
            .unwrap();
    assert!(wrong_signing_response.contains("invalid_request"));
    assert!(!wrong_signing_response.contains("0x02"));
    wrong_signing.stop();
}

#[test]
fn custody_provider_process_shutdown_exits_while_stdin_remains_open() {
    ProviderProcess::start().shutdown_and_wait_with_stdin_open();
}

#[test]
fn custody_provider_process_rejects_wrong_issuer_node_conflict_and_redacts_diagnostics() {
    let temp = tempfile::tempdir().unwrap();
    let init_request = prepare_config(temp.path());
    let base_path = Path::new(init_request["config"]["base_path"].as_str().unwrap());
    let provider_node = load_provisioned_provider_node(base_path);
    let record = provisioning_record_with_provider(&provider_node);
    let provisioning = signed_provisioning(&record);
    let provision_request =
        CustodyProviderRequestV1::new_provision_node_share(&record, &provisioning).unwrap();
    let mut provider = ProviderProcess::start();
    let init = provider.request(init_request);
    assert_eq!(init["status"], "ok", "{init}");
    assert_eq!(
        provider.request(request_value(&provision_request))["status"],
        "ok"
    );

    let mut conflicting_record = record.clone();
    let mut share = conflicting_record.sealed_share().clone();
    share = share.tamper_envelope();
    conflicting_record = CustodyNodeProvisioningRecordV1::new(
        record.key_envelope_identity().clone(),
        record.manifest().clone(),
        record.selected_node_public_key(),
        share,
    )
    .unwrap();
    let conflict_request = CustodyProviderRequestV1::new_provision_node_share(
        &conflicting_record,
        &signed_provisioning(&conflicting_record),
    )
    .unwrap();
    let conflict =
        serde_json::to_string(&provider.request(request_value(&conflict_request))).unwrap();
    assert!(conflict.contains("backend_unavailable"));
    assert!(!conflict.contains(temp.path().to_str().unwrap()));
    assert!(!conflict.contains("sealed_share"));
    assert!(!conflict.contains("stored_share"));
    assert!(!conflict.contains("ciphertext"));
    assert!(!conflict.contains("carrier"));
    assert!(!conflict.contains("port"));

    let wrong_issuer_request = CustodyProviderRequestV1::new_provision_node_share(
        &record,
        &signed_provisioning_with_runtime_seed(&record, 0x43),
    )
    .unwrap();
    let wrong_issuer =
        serde_json::to_string(&provider.request(request_value(&wrong_issuer_request))).unwrap();
    assert!(wrong_issuer.contains("invalid_request"));
    assert!(!wrong_issuer.contains("issuer"));
    assert!(!wrong_issuer.contains("0x43"));

    let wrong_runtime_operation = signed_release_operation_with_provider(&record, &provider_node);
    let wrong_node_decision =
        signed_decision_with(&wrong_runtime_operation, 2, RightsDecisionV1::Allowed);
    let wrong_node_request = CustodyProviderRequestV1::new_release_contribution(
        &wrong_runtime_operation,
        &wrong_node_decision,
    )
    .unwrap();
    let wrong_node =
        serde_json::to_string(&provider.request(request_value(&wrong_node_request))).unwrap();
    assert!(wrong_node.contains("invalid_request"));
    assert!(!wrong_node.contains("selected_node"));

    let denied_decision = signed_decision_with_provider(
        &wrong_runtime_operation,
        &provider_node,
        RightsDecisionV1::Denied,
    );
    let denied_request = CustodyProviderRequestV1::new_release_contribution(
        &wrong_runtime_operation,
        &denied_decision,
    )
    .unwrap();
    let denied = provider.request(request_value(&denied_request));
    assert_eq!(denied["status"], "error", "{denied}");
    assert_eq!(denied["code"], "rights_denied", "{denied}");
    assert!(denied.get("data").is_none());
    let denied_text = serde_json::to_string(&denied).unwrap();
    assert!(!denied_text.contains("backend_unavailable"));
    assert!(!denied_text.contains("signed_node_contribution"));

    let allowed_after_denial = CustodyProviderRequestV1::new_release_contribution(
        &wrong_runtime_operation,
        &signed_decision_with_provider(
            &wrong_runtime_operation,
            &provider_node,
            RightsDecisionV1::Allowed,
        ),
    )
    .unwrap();
    let allowed = provider.request(request_value(&allowed_after_denial));
    assert_eq!(allowed["status"], "ok");
    let allowed_response: CustodyProviderResponseV1 =
        serde_json::from_value(allowed["data"].clone()).unwrap();
    assert_eq!(
        allowed_response.status(),
        CustodyProviderResponseStatusV1::Contribution
    );
    let allowed_replay = provider.request(request_value(&allowed_after_denial));
    assert_eq!(allowed_replay["data"], allowed["data"]);

    // Issue the mismatched operation in a guaranteed-different second so its
    // release request hash can never coincide with the original operation's
    // (the request is otherwise identical when minted in the same second,
    // making the "wrong" decision legitimately verifiable).
    let wrong_decision = signed_decision_with_provider(
        &signed_release_operation_with_runtime_seed_epoch_and_issued_at(
            &record,
            0x44,
            signed_epoch_with_provider(&provider_node),
            issued_unix_seconds().saturating_sub(7),
        ),
        &provider_node,
        RightsDecisionV1::Allowed,
    );
    let bad_release = CustodyProviderRequestV1::new_release_contribution(
        &wrong_runtime_operation,
        &wrong_decision,
    )
    .unwrap();
    let rejected = serde_json::to_string(&provider.request(request_value(&bad_release))).unwrap();
    assert!(rejected.contains("invalid_request"), "{rejected}");
    assert!(!rejected.contains("runtime"), "{rejected}");
    provider.stop();
}

#[test]
fn custody_provider_process_malformed_shutdown_keeps_serving_until_valid_shutdown() {
    let mut provider = ProviderProcess::start();

    let malformed = provider.request(serde_json::json!({
        "op": "shutdown",
        "unexpected": true
    }));
    assert_eq!(malformed["status"], "error");
    assert_eq!(malformed["code"], "invalid_request");

    let status = provider.request(serde_json::json!({"op": "status"}));
    assert_eq!(status["status"], "ok");
    assert_eq!(status["data"]["provider"], PROVISIONING_PROVIDER_ID);
    assert_eq!(status["data"]["configured"], false);

    provider.shutdown_and_wait_with_stdin_open();
}
