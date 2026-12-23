//! WIRE-U15 unit 1 tests: BUS-2 `elastos:messaging/inbox@0.1.0` pin, resource
//! mapping, live two-Home binary proof, and falsifiers.

use elastos_runtime::capability::Action;
use serde_json::json;

#[test]
fn u15_wit_pin_exposes_messaging_v0_1() {
    let pin = elastos_common::pinned_wit_package("elastos:messaging@0.1")
        .expect("elastos:messaging@0.1 must be pinned in PINNED_WIT_PACKAGES");
    assert_eq!(pin.pin_id, "elastos:messaging@0.1");
    assert_eq!(pin.package_name, "elastos:messaging@0.1.0");
    assert_eq!(pin.imports, &["types", "inbox"]);
    assert!(pin.exports.is_empty());
    let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let pinned_bytes = std::fs::read(repo.join("wit/packages/messaging-0.1/package.wit"))
        .expect("wit/packages/messaging-0.1/package.wit must exist");
    let dep_bytes = std::fs::read(repo.join("wit-bus-v2/deps/elastos-messaging-0.1.0/package.wit"))
        .expect("wit-bus-v2/deps/elastos-messaging-0.1.0/package.wit must exist");
    assert_eq!(pinned_bytes, dep_bytes);
    assert_eq!(pin.wit_bytes, pinned_bytes.as_slice());
}

#[test]
fn u15_provider_resource_maps_messaging_inbox() {
    assert_eq!(
        crate::provider_resource::build_capability_resource("messaging", "send", &json!({}))
            .expect("messaging send resource"),
        "elastos://messaging/inbox/send"
    );
    assert_eq!(
        crate::provider_resource::build_capability_resource("messaging", "next_event", &json!({}))
            .expect("messaging next_event resource"),
        "elastos://messaging/inbox/next_event"
    );
    assert!(crate::provider_resource::build_capability_resource(
        "messaging",
        "deliver",
        &json!({})
    )
    .is_err());
    assert_eq!(
        crate::provider_resource::provider_operation_action("messaging", "send"),
        Some(Action::Message)
    );
    assert_eq!(
        crate::provider_resource::provider_operation_action("messaging", "next_event"),
        Some(Action::Message)
    );
    assert_eq!(
        crate::provider_resource::provider_operation_action("messaging", "deliver"),
        None
    );
}

#[cfg(all(unix, not(elastos_unsupported_os_check)))]
mod live_two_homes {
    use std::net::{SocketAddr, TcpListener, UdpSocket};
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use std::process::{Child, Command, Stdio};
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use base64::Engine as _;
    use elastos_runtime::signature::generate_keypair;
    use serde_json::{json, Value};
    use sha2::{Digest, Sha256};

    use crate::collaboration_contact_store::CollaborationContactStore;
    use crate::collaboration_default_conversation::{
        canonical_default_conversation_grant_bytes, DefaultConversationAdmissionPolicy,
        DefaultConversationGrant, DEFAULT_CONVERSATION_GRANT_SCHEMA_V1,
    };
    use crate::collaboration_discovery::CollaborationContactDecision::Accepted;
    use crate::collaboration_discovery_runtime::{
        tests::{durable_profile_identity, DurableProfileIdentity},
        CollaborationDiscoveryService,
    };
    use crate::collaboration_network::{
        canonical_collaboration_network_profile_payload_bytes,
        validate_collaboration_network_profile, CollaborationNetworkProfile,
        CollaborationNetworkProfileMode, DefaultConversationGrantDescriptor,
        SignedCollaborationNetworkProfile, VerifiedCollaborationNetworkProfile,
        COLLABORATION_NETWORK_PROFILE_SCHEMA, COLLABORATION_NETWORK_PROFILE_SIGNATURE_DOMAIN,
    };
    use crate::collaboration_startup::{
        CollaborationStartupConfigFile, COLLABORATION_STARTUP_CONFIG_FILE,
        COLLABORATION_STARTUP_CONFIG_SCHEMA,
    };
    use crate::operator_control::{upsert_peer, OperatorPeer};

    struct ChildGuard(Option<Child>);

    impl Drop for ChildGuard {
        fn drop(&mut self) {
            if let Some(mut child) = self.0.take() {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }

    struct LiveHome {
        root: tempfile::TempDir,
        data_dir: PathBuf,
        identity: DurableProfileIdentity,
        api_url: String,
        shell_token: String,
        frame_token: String,
        grant: elastos_runtime::auth::AuthSessionGrantV1,
        _child: ChildGuard,
    }

    /// A Home folder ready to start: its owner, contacts and apps are on disk.
    struct HomeFolder {
        root: tempfile::TempDir,
        xdg_dir: PathBuf,
        data_dir: PathBuf,
        identity: DurableProfileIdentity,
        carrier_addr: SocketAddr,
    }

    struct Programs {
        elastos: PathBuf,
        localhost_provider: PathBuf,
    }

    fn debug_bin_dir() -> PathBuf {
        let exe = std::env::current_exe().expect("current_exe");
        let dir = exe.parent().expect("deps dir");
        if dir.file_name().and_then(|n| n.to_str()) == Some("deps") {
            dir.parent().expect("target profile dir").to_path_buf()
        } else {
            dir.to_path_buf()
        }
    }

    fn find_binary(name: &str) -> PathBuf {
        let env_key = format!("CARGO_BIN_EXE_{}", name.replace('-', "_"));
        if let Some(val) = std::env::var_os(&env_key) {
            let p = PathBuf::from(val);
            if p.is_file() {
                return p;
            }
        }
        if let Some(target_dir) = std::env::var_os("CARGO_TARGET_DIR") {
            let p = PathBuf::from(target_dir).join("debug").join(name);
            if p.is_file() {
                return p;
            }
        }
        let candidate = debug_bin_dir().join(name);
        if candidate.is_file() {
            return candidate;
        }
        let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..");
        // Tests run from the shared build folder. Finished programs are here.
        let finished = repo.join("elastos/target/debug").join(name);
        if finished.is_file() {
            return finished;
        }
        if name == "localhost-provider" {
            let fenced = repo.join("target/fence-localhost-provider/debug/localhost-provider");
            if fenced.is_file() {
                return fenced;
            }
        }
        panic!(
            "binary `{name}` not found in CARGO_TARGET_DIR or {}; build it with `cargo build --locked -p elastos-server -p localhost-provider`",
            candidate.display()
        );
    }

    fn free_tcp_addr() -> SocketAddr {
        let sock = TcpListener::bind("127.0.0.1:0").expect("bind tcp");
        sock.local_addr().expect("tcp addr")
    }

    fn free_udp_addr() -> SocketAddr {
        let sock = UdpSocket::bind("127.0.0.1:0").expect("bind udp");
        sock.local_addr().expect("udp addr")
    }

    fn raw_cid(bytes: &[u8]) -> String {
        cid::Cid::new_v1(
            0x55,
            cid::multihash::Multihash::<64>::wrap(0x12, &Sha256::digest(bytes)).unwrap(),
        )
        .to_string()
    }

    fn descriptor(bytes: &[u8]) -> Value {
        json!({
            "cid": raw_cid(bytes),
            "sha256": hex::encode(Sha256::digest(bytes)),
            "size": bytes.len(),
        })
    }

    fn signed_release_doc(
        key: &ed25519_dalek::SigningKey,
        payload: &Value,
        domain: &str,
    ) -> Vec<u8> {
        let (signature, signer_did) = crate::crypto::domain_separated_sign(
            key,
            domain,
            &serde_json::to_vec(payload).unwrap(),
        );
        serde_json::to_vec(&json!({
            "payload": payload,
            "signature": signature,
            "signer_did": signer_did,
        }))
        .unwrap()
    }

    fn install_localhost_provider_release(
        data_dir: &Path,
        elastos_bin: &Path,
        localhost_bin: &Path,
        apps: &[&str],
    ) {
        let bin_dir = data_dir.join("bin");
        std::fs::create_dir_all(&bin_dir).unwrap();
        let installed_localhost = bin_dir.join("localhost-provider");
        std::fs::copy(localhost_bin, &installed_localhost).unwrap();
        std::fs::set_permissions(&installed_localhost, std::fs::Permissions::from_mode(0o755))
            .unwrap();
        let localhost_bytes = std::fs::read(&installed_localhost).unwrap();
        let localhost_sha = format!("sha256:{}", hex::encode(Sha256::digest(&localhost_bytes)));
        // Home runs each app in this program, and only as the release names it.
        let installed_worker = bin_dir.join("elastos-component-worker");
        std::fs::copy(find_binary("elastos-component-worker"), &installed_worker).unwrap();
        std::fs::set_permissions(&installed_worker, std::fs::Permissions::from_mode(0o755))
            .unwrap();
        let worker_bytes = std::fs::read(&installed_worker).unwrap();
        let worker_sha = format!("sha256:{}", hex::encode(Sha256::digest(&worker_bytes)));
        let elastos_bytes = std::fs::read(elastos_bin).unwrap();
        let platform = crate::setup::detect_platform();
        let release_platform = crate::update::detect_release_platform();
        let components_json = json!({
            "schema": "elastos.components/v1",
            "external": {
                "elastos-component-worker": {
                    "version": "2.0.0",
                    "description": "Runs one app in a separate process",
                    "install_path": "bin/elastos-component-worker",
                    "platforms": {
                        platform.clone(): {
                            "url": "https://example.invalid/elastos-component-worker",
                            "release_path": "elastos-component-worker",
                            "cid": raw_cid(&worker_bytes),
                            "checksum": worker_sha,
                            "size": worker_bytes.len(),
                        }
                    }
                },
                "localhost-provider": {
                    "version": "2.0.0",
                    "description": "Localhost provider",
                    "install_path": "bin/localhost-provider",
                    "provider_runtime": {
                        "role": "provider",
                        "substrate": "native",
                        "runtime_abi": "elastos.provider-stdio/v1",
                        "execution": "native-provider",
                        "provides": "localhost://*"
                    },
                    "platforms": {
                        platform: {
                            "url": "https://example.invalid/localhost-provider",
                            "checksum": localhost_sha,
                            "size": localhost_bytes.len(),
                        }
                    }
                }
            },
            "capsules": {},
            "profiles": { "home": { "components": ["localhost-provider"] } }
        });
        let components_bytes = serde_json::to_vec(&components_json).unwrap();
        std::fs::write(data_dir.join("components.json"), &components_bytes).unwrap();
        // The apps are members of the release: no other folder starts here.
        crate::setup::release_closure_tests::sign_installed_route_capsules(data_dir, apps);
        for app in apps {
            let folder = data_dir.join("capsules").join(app);
            crate::setup::record_install_cid(data_dir, &folder, &folder);
        }
        let components_bytes = std::fs::read(data_dir.join("components.json")).unwrap();

        let key = ed25519_dalek::SigningKey::from_bytes(&[73; 32]);
        let records = crate::capsule_record::records_matching_components(&components_bytes, &key);
        let release = signed_release_doc(
            &key,
            &json!({
                "schema": "elastos.release/v1",
                "version": "2.0.0",
                "channel": "stable",
                "capsule_records": records["capsule_records"],
                "capsule_records_v2": records["capsule_records_v2"],
                "platforms": {
                    release_platform: {
                        "binary": descriptor(&elastos_bytes),
                        "components": descriptor(&components_bytes),
                    }
                }
            }),
            "elastos.release.v1",
        );
        let head = signed_release_doc(
            &key,
            &json!({
                "schema": "elastos.release.head/v1",
                "version": "2.0.0",
                "channel": "stable",
                "latest_release_cid": raw_cid(&release),
                "release_sha256": hex::encode(Sha256::digest(&release)),
            }),
            "elastos.release.head.v1",
        );
        let head_path = elastos_common::localhost::publisher_release_head_path(data_dir);
        std::fs::create_dir_all(head_path.parent().unwrap()).unwrap();
        std::fs::write(&head_path, &head).unwrap();
        std::fs::write(
            elastos_common::localhost::publisher_release_manifest_path(data_dir),
            &release,
        )
        .unwrap();
        let source: crate::sources::TrustedSource = serde_json::from_value(json!({
            "name": "fixture",
            "publisher_dids": [crate::crypto::encode_signing_key_did(&key)],
            "channel": "stable",
            "installed_version": "2.0.0",
            "install_path": elastos_bin,
            "head_cid": raw_cid(&head),
        }))
        .unwrap();
        std::fs::write(
            data_dir.join("sources.json"),
            serde_json::to_vec(&crate::sources::TrustedSourcesConfig {
                schema: "elastos.trusted-sources/v1".into(),
                default_source: source.name.clone(),
                sources: vec![source],
            })
            .unwrap(),
        )
        .unwrap();
    }

    /// The signed network both Homes share, with the conversation grant a Home
    /// needs before it starts its people and message services.
    struct NetworkFixture {
        verified: VerifiedCollaborationNetworkProfile,
        profile_bytes: Vec<u8>,
        grant_bytes: Vec<u8>,
        signer_did: String,
    }

    fn signed_network_fixture(
        network_id: &str,
        signer: &ed25519_dalek::SigningKey,
    ) -> NetworkFixture {
        let grant_bytes = canonical_default_conversation_grant_bytes(&DefaultConversationGrant {
            schema: DEFAULT_CONVERSATION_GRANT_SCHEMA_V1.to_string(),
            network_id: network_id.to_string(),
            conversation_id: "u15-conversation".to_string(),
            sender_service: "chat".to_string(),
            admission_policy: DefaultConversationAdmissionPolicy::ProfileScopedSigner,
        })
        .unwrap();
        let signer_did = crate::crypto::encode_signing_key_did(signer);
        let payload = CollaborationNetworkProfile {
            schema: COLLABORATION_NETWORK_PROFILE_SCHEMA.to_string(),
            network_id: network_id.to_string(),
            revision: 1,
            previous_profile_sha256: None,
            signer_did: signer_did.clone(),
            bootstrap_peers: vec![],
            default_conversation: Some(DefaultConversationGrantDescriptor {
                grant_cid: raw_cid(&grant_bytes),
            }),
        };
        let payload_bytes =
            canonical_collaboration_network_profile_payload_bytes(&payload).unwrap();
        let (signature, _) = crate::crypto::domain_separated_sign(
            signer,
            COLLABORATION_NETWORK_PROFILE_SIGNATURE_DOMAIN,
            &payload_bytes,
        );
        let envelope = SignedCollaborationNetworkProfile {
            payload,
            signature,
            signer_did: signer_did.clone(),
        };
        let envelope_bytes = serde_json::to_vec(&serde_json::to_value(&envelope).unwrap()).unwrap();
        let CollaborationNetworkProfileMode::Configured(verified) =
            validate_collaboration_network_profile(
                Some(&envelope_bytes),
                network_id,
                std::slice::from_ref(&signer_did),
                None,
            )
            .unwrap()
        else {
            panic!("expected configured profile");
        };
        NetworkFixture {
            verified,
            profile_bytes: envelope_bytes,
            grant_bytes,
            signer_did,
        }
    }

    fn write_collaboration_network_config(data_dir: &Path, network: &NetworkFixture) {
        let base64 = base64::engine::general_purpose::STANDARD;
        let config = CollaborationStartupConfigFile {
            schema: COLLABORATION_STARTUP_CONFIG_SCHEMA.to_string(),
            expected_network_id: network.verified.profile().network_id.clone(),
            trusted_profile_signer_dids: vec![network.signer_did.clone()],
            profile_chain_base64: vec![base64.encode(&network.profile_bytes)],
            default_conversation_grant_base64: Some(base64.encode(&network.grant_bytes)),
        };
        let canonical = serde_json::to_vec(&serde_json::to_value(&config).unwrap()).unwrap();
        let path = data_dir.join(COLLABORATION_STARTUP_CONFIG_FILE);
        std::fs::write(&path, canonical).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    }

    fn rand_token_hex() -> String {
        use rand::RngCore as _;
        let mut buf = [0u8; 16];
        rand::thread_rng().fill_bytes(&mut buf);
        hex::encode(buf)
    }

    fn direct_ticket(device_key: &ed25519_dalek::SigningKey, addr: SocketAddr) -> String {
        let endpoint = iroh::EndpointAddr::from_parts(
            iroh::SecretKey::from_bytes(&device_key.to_bytes()).public(),
            [iroh::TransportAddr::Ip(addr)],
        );
        let bytes = serde_json::to_vec(&json!({
            "topic": null,
            "endpoints": [endpoint],
        }))
        .unwrap();
        data_encoding::BASE32_NOPAD
            .encode(&bytes)
            .to_ascii_lowercase()
    }

    fn wat_escape(s: &str) -> String {
        let mut out = String::with_capacity(s.len());
        for b in s.bytes() {
            match b {
                b'"' => out.push_str("\\\""),
                b'\\' => out.push_str("\\\\"),
                0x20..=0x7e => out.push(b as char),
                other => out.push_str(&format!("\\{other:02x}")),
            }
        }
        out
    }

    /// Sender component: optionally requests `elastos://messaging/inbox/send`
    /// (`message`), calls `elastos:messaging/inbox.send(to, body, attachments)`,
    /// and presents `ok:<message-id>` or `err:<tag>:<msg>` via `ui.present`.
    fn sender_component_bytes(
        to: &str,
        body: &str,
        attachment: Option<&str>,
        request_grant: bool,
    ) -> Vec<u8> {
        let to_len = to.len();
        let body_len = body.len();
        let body_off = 512usize;
        let att_off = body_off + body_len + 16;
        let att_len = attachment.map_or(0, str::len);
        let att_count = usize::from(attachment.is_some());
        let att_data = attachment.map_or_else(String::new, |a| {
            format!(r#"(data (i32.const {att_off}) "{}")"#, wat_escape(a))
        });
        let start_fn = if request_grant {
            "$begin-grant"
        } else {
            "$begin-send"
        };
        let pages = ((att_off + att_len + 65536) / 65536).max(2);
        let wat = format!(
            r#"(component
  (import "elastos:core/types@0.1.0" (instance $types
    (type $grant (record (field "id" string) (field "resource" string)
      (field "actions" (list string)) (field "expires-at-ms" (option u64))))
    (export "grant" (type (eq $grant)))
    (type $error (variant
      (case "denied" string) (case "not-found" string) (case "invalid" string)
      (case "unavailable" string) (case "timeout" string) (case "conflict" string)
      (case "internal" string)))
    (export "bus-error" (type (eq $error)))
    (type $grant-id string)
    (export "grant-id" (type (eq $grant-id)))
    (type $event (variant (case "stop-requested") (case "user-input" (list u8))
      (case "message" (list u8)) (case "grant-revoked" $grant-id)
      (case "opened") (case "closed") (case "pressed" string) (case "text-submitted" (tuple string string))
      (case "tab-selected" string) (case "confirmed" string)
      (case "toggle-changed" (tuple string bool)) (case "select-changed" (tuple string string))
      (case "cancelled" string) (case "file-picked" (tuple string string))))
    (export "event" (type (eq $event)))))
  (alias export $types "grant" (type $grant))
  (alias export $types "bus-error" (type $error))
  (alias export $types "event" (type $event))
  (type $grant-result (result $grant (error $error)))
  (type $cap-req (func async (param "resource" string) (param "actions" (list string)) (param "reason" string) (result $grant-result)))
  (import "elastos:core/capabilities@0.1.0" (instance $caps
    (export "grant" (type (eq $grant)))
    (export "bus-error" (type (eq $error)))
    (export "request" (func (type $cap-req)))))
  (alias export $caps "request" (func $cap-req-f))
  (import "elastos:messaging/types@0.1.0" (instance $mtypes
    (type $person string)
    (export "person" (type (eq $person)))
    (type $message-id string)
    (export "message-id" (type (eq $message-id)))
    (type $webspace-ref string)
    (export "webspace-ref" (type (eq $webspace-ref)))
    (type $merr (variant
      (case "unreachable" string) (case "busy" string) (case "rejected" string)
      (case "no-capability" string) (case "offline" string) (case "timeout" string)
      (case "payload-too-large" string)))
    (export "messaging-error" (type (eq $merr)))
    (type $ievt (variant
      (case "received" (tuple $message-id $person string (list $webspace-ref)))
      (case "delivered" $message-id)
      (case "read" $message-id)))
    (export "inbox-event" (type (eq $ievt)))))
  (alias export $mtypes "person" (type $person))
  (alias export $mtypes "message-id" (type $message-id))
  (alias export $mtypes "webspace-ref" (type $webspace-ref))
  (alias export $mtypes "messaging-error" (type $merr))
  (alias export $mtypes "inbox-event" (type $ievt))
  (type $send-res (result $message-id (error $merr)))
  (type $send-fn (func async (param "to" $person) (param "body" string) (param "attachments" (list $webspace-ref)) (result $send-res)))
  (import "elastos:messaging/inbox@0.1.0" (instance $inbox
    (export "person" (type (eq $person)))
    (export "message-id" (type (eq $message-id)))
    (export "webspace-ref" (type (eq $webspace-ref)))
    (export "messaging-error" (type (eq $merr)))
    (export "inbox-event" (type (eq $ievt)))
    (export "send" (func (type $send-fn)))))
  (alias export $inbox "send" (func $send-f))
  (import "elastos:ui/ui@0.2.0" (instance $ui
    (type $span-record (variant
      (case "plain" string) (case "strong" string)
      (case "emphasis" string) (case "code" string)))
    (export "span" (type $span (eq $span-record)))
    (type $spans (list $span))
    (type $heading (tuple u8 $spans))
    (type $rows (list $spans))
    (type $nested-list (tuple bool $rows))
    (type $image-record (record (field "grant" string) (field "alt" string)))
    (export "image" (type $image (eq $image-record)))
    (type $button-record (record (field "action" string) (field "label" $spans) (field "grant" (option string))))
    (export "button" (type $button (eq $button-record)))
    (type $selection-record (record (field "options" (list string)) (field "selected" string)))
    (export "selection" (type $selection (eq $selection-record)))
    (type $choice-state-record (variant (case "toggle" bool) (case "select" $selection)))
    (export "choice-state" (type $choice-state (eq $choice-state-record)))
    (type $choice-record (record (field "control" $button) (field "state" $choice-state)))
    (export "choice" (type $choice (eq $choice-record)))
    (type $nested-record (variant
      (case "heading" $heading) (case "paragraph" $spans) (case "code-block" string)
      (case "quote" $rows) (case "list" $nested-list) (case "rule") (case "image" $image) (case "button" $button) (case "composer" $button) (case "choice" $choice)))
    (export "nested" (type $nested (eq $nested-record)))
    (type $nested-blocks (list $nested))
    (type $item-record (variant (case "spans" $spans) (case "blocks" $nested-blocks)))
    (export "item" (type $item (eq $item-record)))
    (type $items (list $item))
    (type $block-list (tuple bool $items))
    (type $control-record (record (field "action" string) (field "grant" (option string))))
    (export "control" (type $control (eq $control-record)))
    (type $tab-record (record (field "label" $spans) (field "content" $spans) (field "selection" (option $control))))
    (export "tab" (type $tab (eq $tab-record)))
    (type $confirmation-record (record (field "opener" $button) (field "prompt" $spans)))
    (export "confirmation" (type $confirmation (eq $confirmation-record)))
    (type $table-record (record (field "headers" (list string)) (field "rows" (list (list string)))))
    (export "table" (type $table (eq $table-record)))
    (type $card-record (record (field "title" string) (field "body" string)))
    (export "card" (type $card (eq $card-record)))
    (type $badge-record (record (field "label" string) (field "state" string)))
    (export "status-badge" (type $badge (eq $badge-record)))
    (type $block-record (variant
      (case "heading" $heading) (case "paragraph" $spans) (case "code-block" string)
      (case "quote" $rows) (case "list" $block-list) (case "rule") (case "image" $image) (case "button" $button) (case "composer" $button)
      (case "tabs" (list $tab)) (case "modal-confirm" $confirmation) (case "choice" $choice)
      (case "table" $table) (case "card" $card) (case "status-badge" $badge)
      (case "file-picker-intent" $button) (case "media-surface" $image)))
    (export "block" (type $block (eq $block-record)))
    (type $document (list $block))
    (export "bus-error" (type $ui-error (eq $error)))
    (type $present-result (result (error $ui-error)))
    (type $present (func async (param "document" $document) (result $present-result)))
    (export "present" (func (type $present)))))
  (alias export $ui "present" (func $present-f))
  (type $reply (result (error $error)))
  (type $events (stream $event))
  (type $run (func async (param "events" $events) (result $reply)))
  (core module $shim
    (type $call2 (func (param i32 i32) (result i32)))
    (type $call3 (func (param i32 i32 i32) (result i32)))
    (type $done (func (param i32 i32 i32 i32)))
    (type $new-set (func (result i32)))
    (type $join (func (param i32 i32)))
    (table (export "table") 7 funcref)
    (func (export "cap-req") (type $call2) local.get 0 local.get 1 i32.const 0 call_indirect (type $call2))
    (func (export "send") (type $call2) local.get 0 local.get 1 i32.const 1 call_indirect (type $call2))
    (func (export "present") (type $call3) local.get 0 local.get 1 local.get 2 i32.const 2 call_indirect (type $call3))
    (func (export "eread") (type $call3) local.get 0 local.get 1 local.get 2 i32.const 3 call_indirect (type $call3))
    (func (export "done") (type $done) local.get 0 local.get 1 local.get 2 local.get 3 i32.const 4 call_indirect (type $done))
    (func (export "new-set") (type $new-set) i32.const 5 call_indirect (type $new-set))
    (func (export "join") (type $join) local.get 0 local.get 1 i32.const 6 call_indirect (type $join)))
  (core instance $shim-i (instantiate $shim))
  (alias core export $shim-i "cap-req" (core func $s0))
  (alias core export $shim-i "send" (core func $s1))
  (alias core export $shim-i "present" (core func $s2))
  (alias core export $shim-i "eread" (core func $s3))
  (alias core export $shim-i "done" (core func $s4))
  (alias core export $shim-i "new-set" (core func $s5))
  (alias core export $shim-i "join" (core func $s6))
  (core instance $host
    (export "cap-req" (func $s0)) (export "send" (func $s1)) (export "present" (func $s2))
    (export "eread" (func $s3)) (export "done" (func $s4)) (export "new-set" (func $s5)) (export "join" (func $s6)))
  (core module $guest
    (import "elastos:core/types@0.1.0" "cap-req" (func $cap-req (param i32 i32) (result i32)))
    (import "elastos:core/types@0.1.0" "send" (func $send (param i32 i32) (result i32)))
    (import "elastos:core/types@0.1.0" "present" (func $present (param i32 i32 i32) (result i32)))
    (import "elastos:core/types@0.1.0" "eread" (func $eread (param i32 i32 i32) (result i32)))
    (import "elastos:core/types@0.1.0" "done" (func $done (param i32 i32 i32 i32)))
    (import "elastos:core/types@0.1.0" "new-set" (func $new-set (result i32)))
    (import "elastos:core/types@0.1.0" "join" (func $join (param i32 i32)))
    (memory (export "memory") {pages})
    (data (i32.const 64) "elastos://messaging/inbox/send")
    (data (i32.const 104) "message")
    (data (i32.const 120) "send test message")
    (data (i32.const 160) "{to_esc}")
    (data (i32.const {body_off}) "{body_esc}")
    {att_data}
    (global $heap (mut i32) (i32.const {heap_start}))
    (global $set (mut i32) (i32.const 0))
    (global $step (mut i32) (i32.const 0))
    (global $events (mut i32) (i32.const 0))
    (global $out-len (mut i32) (i32.const 0))
    (func (export "realloc") (param i32 i32 i32 i32) (result i32)
      (local $old i32)
      global.get $heap local.tee $old
      local.get 3 i32.add i32.const 7 i32.add i32.const -8 i32.and global.set $heap
      local.get $old)
    (func $park (param $handle i32) (result i32)
      local.get $handle global.get $set call $join
      global.get $set i32.const 4 i32.shl i32.const 2 i32.or)
    (func $append-byte (param $b i32)
      i32.const {out_buf} global.get $out-len i32.add local.get $b i32.store8
      global.get $out-len i32.const 1 i32.add global.set $out-len)
    (func $append-slice (param $ptr i32) (param $len i32)
      (local $i i32)
      (loop $cp
        local.get $i local.get $len i32.ge_u if return end
        local.get $ptr local.get $i i32.add i32.load8_u call $append-byte
        local.get $i i32.const 1 i32.add local.set $i
        br $cp))
    (func $begin-grant (result i32)
      (local $code i32)
      ;; actions list entry at 320: (ptr=104, len=7)
      i32.const 320 i32.const 104 i32.store
      i32.const 324 i32.const 7 i32.store
      ;; params at 336: resource, actions, reason
      i32.const 336 i32.const 64 i32.store
      i32.const 340 i32.const 30 i32.store
      i32.const 344 i32.const 320 i32.store
      i32.const 348 i32.const 1 i32.store
      i32.const 352 i32.const 120 i32.store
      i32.const 356 i32.const 17 i32.store
      i32.const 336 i32.const 400 call $cap-req local.set $code
      local.get $code i32.const 15 i32.and i32.const 2 i32.eq
      if call $begin-send return end
      i32.const 0 global.set $step
      local.get $code i32.const 4 i32.shr_u call $park)
    (func $begin-send (result i32)
      (local $code i32)
      ;; attachment entry at 368
      i32.const 368 i32.const {att_off} i32.store
      i32.const 372 i32.const {att_len} i32.store
      ;; send params at 384: to, body, attachments
      i32.const 384 i32.const 160 i32.store
      i32.const 388 i32.const {to_len} i32.store
      i32.const 392 i32.const {body_off} i32.store
      i32.const 396 i32.const {body_len} i32.store
      i32.const 400 i32.const 368 i32.store
      i32.const 404 i32.const {att_count} i32.store
      i32.const 384 i32.const 432 call $send local.set $code
      local.get $code i32.const 15 i32.and i32.const 2 i32.eq
      if call $after-send return end
      i32.const 1 global.set $step
      local.get $code i32.const 4 i32.shr_u call $park)
    (func $after-send (result i32)
      (local $code i32)
      i32.const 0 global.set $out-len
      i32.const 432 i32.load8_u i32.eqz
      if
        i32.const 111 call $append-byte ;; 'o'
        i32.const 107 call $append-byte ;; 'k'
        i32.const 58 call $append-byte  ;; ':'
        i32.const 436 i32.load i32.const 440 i32.load call $append-slice
      else
        i32.const 101 call $append-byte ;; 'e'
        i32.const 114 call $append-byte ;; 'r'
        i32.const 114 call $append-byte ;; 'r'
        i32.const 58 call $append-byte  ;; ':'
        i32.const 436 i32.load8_u i32.const 48 i32.add call $append-byte
        i32.const 58 call $append-byte  ;; ':'
        i32.const 440 i32.load i32.const 444 i32.load call $append-slice
      end
      ;; Span::Plain at 464, Block::Paragraph at 480
      i32.const 464 i32.const 0 i32.store8
      i32.const 468 i32.const {out_buf} i32.store
      i32.const 472 global.get $out-len i32.store
      i32.const 480 i32.const 1 i32.store8
      i32.const 484 i32.const 464 i32.store
      i32.const 488 i32.const 1 i32.store
      i32.const 480 i32.const 1 i32.const 496 call $present local.set $code
      local.get $code i32.const 15 i32.and i32.const 2 i32.eq
      if call $begin-event return end
      i32.const 2 global.set $step
      local.get $code i32.const 4 i32.shr_u call $park)
    (func $begin-event (result i32)
      (local $code i32)
      global.get $events i32.const {evt_buf} i32.const 1 call $eread local.set $code
      local.get $code i32.const -1 i32.eq
      if
        i32.const 3 global.set $step
        global.get $events call $park
        return
      end
      local.get $code i32.const 15 i32.and i32.eqz
      if call $begin-event return end
      i32.const 0 i32.const 0 i32.const 0 i32.const 0 call $done
      i32.const 0)
    (func (export "run") (param $events i32) (result i32)
      local.get $events global.set $events
      call $new-set global.set $set
      call {start_fn})
    (func (export "callback") (param $event i32) (param $handle i32) (param $result i32) (result i32)
      global.get $step i32.const 0 i32.eq if call $begin-send return end
      global.get $step i32.const 1 i32.eq if call $after-send return end
      global.get $step i32.const 2 i32.eq if call $begin-event return end
      local.get $result i32.const 15 i32.and i32.eqz
      if call $begin-event return end
      i32.const 0 i32.const 0 i32.const 0 i32.const 0 call $done
      i32.const 0))
  (core instance $guest-i (instantiate $guest (with "elastos:core/types@0.1.0" (instance $host))))
  (alias core export $guest-i "memory" (core memory $memory))
  (alias core export $guest-i "realloc" (core func $realloc))
  (core func $cap-req (canon lower (func $cap-req-f) (memory $memory) (realloc $realloc) string-encoding=utf8 async))
  (core func $send (canon lower (func $send-f) (memory $memory) (realloc $realloc) string-encoding=utf8 async))
  (core func $present (canon lower (func $present-f) (memory $memory) (realloc $realloc) string-encoding=utf8 async))
  (core func $eread (canon stream.read $events (memory $memory) (realloc $realloc) async))
  (core func $done (canon task.return (result $reply) (memory $memory) string-encoding=utf8))
  (core func $new-set (canon waitable-set.new))
  (core func $join (canon waitable.join))
  (core module $fix
    (import "" "0" (func $f0 (param i32 i32) (result i32)))
    (import "" "1" (func $f1 (param i32 i32) (result i32)))
    (import "" "2" (func $f2 (param i32 i32 i32) (result i32)))
    (import "" "3" (func $f3 (param i32 i32 i32) (result i32)))
    (import "" "4" (func $f4 (param i32 i32 i32 i32)))
    (import "" "5" (func $f5 (result i32)))
    (import "" "6" (func $f6 (param i32 i32)))
    (import "" "$imports" (table 7 funcref))
    (elem (i32.const 0) func $f0 $f1 $f2 $f3 $f4 $f5 $f6))
  (alias core export $shim-i "table" (core table $table))
  (core instance $fix-args
    (export "0" (func $cap-req)) (export "1" (func $send)) (export "2" (func $present))
    (export "3" (func $eread)) (export "4" (func $done)) (export "5" (func $new-set))
    (export "6" (func $join)) (export "$imports" (table $table)))
  (core instance $fix-i (instantiate $fix (with "" (instance $fix-args))))
  (alias core export $guest-i "run" (core func $guest-run))
  (alias core export $guest-i "callback" (core func $guest-callback))
  (func $run (type $run)
    (canon lift (core func $guest-run) (memory $memory) async (callback $guest-callback)))
  (instance $lifecycle (export "run" (func $run)))
  (export "elastos:core/lifecycle@0.1.0" (instance $lifecycle)))"#,
            to_esc = wat_escape(to),
            body_esc = wat_escape(body),
            out_buf = att_off + att_len + 64,
            evt_buf = (att_off + att_len + 4096).next_multiple_of(8),
            heap_start = (att_off + att_len + 8192).next_multiple_of(8),
        );
        wat::parse_str(&wat).expect("parse sender wat")
    }

    /// Receiver component: requests `elastos://messaging/inbox/next_event`
    /// (`message`), calls `elastos:messaging/inbox.next-event()`, and presents
    /// `received|<id>|<from>|<body>|<att_count>` or `err:<tag>:<msg>` via `ui.present`.
    fn receiver_component_bytes() -> Vec<u8> {
        let wat = r#"(component
  (import "elastos:core/types@0.1.0" (instance $types
    (type $grant (record (field "id" string) (field "resource" string)
      (field "actions" (list string)) (field "expires-at-ms" (option u64))))
    (export "grant" (type (eq $grant)))
    (type $error (variant
      (case "denied" string) (case "not-found" string) (case "invalid" string)
      (case "unavailable" string) (case "timeout" string) (case "conflict" string)
      (case "internal" string)))
    (export "bus-error" (type (eq $error)))
    (type $grant-id string)
    (export "grant-id" (type (eq $grant-id)))
    (type $event (variant (case "stop-requested") (case "user-input" (list u8))
      (case "message" (list u8)) (case "grant-revoked" $grant-id)
      (case "opened") (case "closed") (case "pressed" string) (case "text-submitted" (tuple string string))
      (case "tab-selected" string) (case "confirmed" string)
      (case "toggle-changed" (tuple string bool)) (case "select-changed" (tuple string string))
      (case "cancelled" string) (case "file-picked" (tuple string string))))
    (export "event" (type (eq $event)))))
  (alias export $types "grant" (type $grant))
  (alias export $types "bus-error" (type $error))
  (alias export $types "event" (type $event))
  (type $grant-result (result $grant (error $error)))
  (type $cap-req (func async (param "resource" string) (param "actions" (list string)) (param "reason" string) (result $grant-result)))
  (import "elastos:core/capabilities@0.1.0" (instance $caps
    (export "grant" (type (eq $grant)))
    (export "bus-error" (type (eq $error)))
    (export "request" (func (type $cap-req)))))
  (alias export $caps "request" (func $cap-req-f))
  (import "elastos:messaging/types@0.1.0" (instance $mtypes
    (type $person string)
    (export "person" (type (eq $person)))
    (type $message-id string)
    (export "message-id" (type (eq $message-id)))
    (type $webspace-ref string)
    (export "webspace-ref" (type (eq $webspace-ref)))
    (type $merr (variant
      (case "unreachable" string) (case "busy" string) (case "rejected" string)
      (case "no-capability" string) (case "offline" string) (case "timeout" string)
      (case "payload-too-large" string)))
    (export "messaging-error" (type (eq $merr)))
    (type $ievt (variant
      (case "received" (tuple $message-id $person string (list $webspace-ref)))
      (case "delivered" $message-id)
      (case "read" $message-id)))
    (export "inbox-event" (type (eq $ievt)))))
  (alias export $mtypes "person" (type $person))
  (alias export $mtypes "message-id" (type $message-id))
  (alias export $mtypes "webspace-ref" (type $webspace-ref))
  (alias export $mtypes "messaging-error" (type $merr))
  (alias export $mtypes "inbox-event" (type $ievt))
  (type $next-res (result $ievt (error $merr)))
  (type $next-fn (func async (result $next-res)))
  (import "elastos:messaging/inbox@0.1.0" (instance $inbox
    (export "person" (type (eq $person)))
    (export "message-id" (type (eq $message-id)))
    (export "webspace-ref" (type (eq $webspace-ref)))
    (export "messaging-error" (type (eq $merr)))
    (export "inbox-event" (type (eq $ievt)))
    (export "next-event" (func (type $next-fn)))))
  (alias export $inbox "next-event" (func $next-f))
  (import "elastos:ui/ui@0.2.0" (instance $ui
    (type $span-record (variant
      (case "plain" string) (case "strong" string)
      (case "emphasis" string) (case "code" string)))
    (export "span" (type $span (eq $span-record)))
    (type $spans (list $span))
    (type $heading (tuple u8 $spans))
    (type $rows (list $spans))
    (type $nested-list (tuple bool $rows))
    (type $image-record (record (field "grant" string) (field "alt" string)))
    (export "image" (type $image (eq $image-record)))
    (type $button-record (record (field "action" string) (field "label" $spans) (field "grant" (option string))))
    (export "button" (type $button (eq $button-record)))
    (type $selection-record (record (field "options" (list string)) (field "selected" string)))
    (export "selection" (type $selection (eq $selection-record)))
    (type $choice-state-record (variant (case "toggle" bool) (case "select" $selection)))
    (export "choice-state" (type $choice-state (eq $choice-state-record)))
    (type $choice-record (record (field "control" $button) (field "state" $choice-state)))
    (export "choice" (type $choice (eq $choice-record)))
    (type $nested-record (variant
      (case "heading" $heading) (case "paragraph" $spans) (case "code-block" string)
      (case "quote" $rows) (case "list" $nested-list) (case "rule") (case "image" $image) (case "button" $button) (case "composer" $button) (case "choice" $choice)))
    (export "nested" (type $nested (eq $nested-record)))
    (type $nested-blocks (list $nested))
    (type $item-record (variant (case "spans" $spans) (case "blocks" $nested-blocks)))
    (export "item" (type $item (eq $item-record)))
    (type $items (list $item))
    (type $block-list (tuple bool $items))
    (type $control-record (record (field "action" string) (field "grant" (option string))))
    (export "control" (type $control (eq $control-record)))
    (type $tab-record (record (field "label" $spans) (field "content" $spans) (field "selection" (option $control))))
    (export "tab" (type $tab (eq $tab-record)))
    (type $confirmation-record (record (field "opener" $button) (field "prompt" $spans)))
    (export "confirmation" (type $confirmation (eq $confirmation-record)))
    (type $table-record (record (field "headers" (list string)) (field "rows" (list (list string)))))
    (export "table" (type $table (eq $table-record)))
    (type $card-record (record (field "title" string) (field "body" string)))
    (export "card" (type $card (eq $card-record)))
    (type $badge-record (record (field "label" string) (field "state" string)))
    (export "status-badge" (type $badge (eq $badge-record)))
    (type $block-record (variant
      (case "heading" $heading) (case "paragraph" $spans) (case "code-block" string)
      (case "quote" $rows) (case "list" $block-list) (case "rule") (case "image" $image) (case "button" $button) (case "composer" $button)
      (case "tabs" (list $tab)) (case "modal-confirm" $confirmation) (case "choice" $choice)
      (case "table" $table) (case "card" $card) (case "status-badge" $badge)
      (case "file-picker-intent" $button) (case "media-surface" $image)))
    (export "block" (type $block (eq $block-record)))
    (type $document (list $block))
    (export "bus-error" (type $ui-error (eq $error)))
    (type $present-result (result (error $ui-error)))
    (type $present (func async (param "document" $document) (result $present-result)))
    (export "present" (func (type $present)))))
  (alias export $ui "present" (func $present-f))
  (type $reply (result (error $error)))
  (type $events (stream $event))
  (type $run (func async (param "events" $events) (result $reply)))
  (core module $shim
    (type $call1 (func (param i32) (result i32)))
    (type $call2 (func (param i32 i32) (result i32)))
    (type $call3 (func (param i32 i32 i32) (result i32)))
    (type $done (func (param i32 i32 i32 i32)))
    (type $new-set (func (result i32)))
    (type $join (func (param i32 i32)))
    (table (export "table") 7 funcref)
    (func (export "cap-req") (type $call2) local.get 0 local.get 1 i32.const 0 call_indirect (type $call2))
    (func (export "next") (type $call1) local.get 0 i32.const 1 call_indirect (type $call1))
    (func (export "present") (type $call3) local.get 0 local.get 1 local.get 2 i32.const 2 call_indirect (type $call3))
    (func (export "eread") (type $call3) local.get 0 local.get 1 local.get 2 i32.const 3 call_indirect (type $call3))
    (func (export "done") (type $done) local.get 0 local.get 1 local.get 2 local.get 3 i32.const 4 call_indirect (type $done))
    (func (export "new-set") (type $new-set) i32.const 5 call_indirect (type $new-set))
    (func (export "join") (type $join) local.get 0 local.get 1 i32.const 6 call_indirect (type $join)))
  (core instance $shim-i (instantiate $shim))
  (alias core export $shim-i "cap-req" (core func $s0))
  (alias core export $shim-i "next" (core func $s1))
  (alias core export $shim-i "present" (core func $s2))
  (alias core export $shim-i "eread" (core func $s3))
  (alias core export $shim-i "done" (core func $s4))
  (alias core export $shim-i "new-set" (core func $s5))
  (alias core export $shim-i "join" (core func $s6))
  (core instance $host
    (export "cap-req" (func $s0)) (export "next" (func $s1)) (export "present" (func $s2))
    (export "eread" (func $s3)) (export "done" (func $s4)) (export "new-set" (func $s5)) (export "join" (func $s6)))
  (core module $guest
    (import "elastos:core/types@0.1.0" "cap-req" (func $cap-req (param i32 i32) (result i32)))
    (import "elastos:core/types@0.1.0" "next" (func $next (param i32) (result i32)))
    (import "elastos:core/types@0.1.0" "present" (func $present (param i32 i32 i32) (result i32)))
    (import "elastos:core/types@0.1.0" "eread" (func $eread (param i32 i32 i32) (result i32)))
    (import "elastos:core/types@0.1.0" "done" (func $done (param i32 i32 i32 i32)))
    (import "elastos:core/types@0.1.0" "new-set" (func $new-set (result i32)))
    (import "elastos:core/types@0.1.0" "join" (func $join (param i32 i32)))
    (memory (export "memory") 2)
    (data (i32.const 64) "elastos://messaging/inbox/next_event")
    (data (i32.const 112) "message")
    (data (i32.const 128) "receive test message")
    (data (i32.const 160) "received|")
    (global $heap (mut i32) (i32.const 8192))
    (global $set (mut i32) (i32.const 0))
    (global $step (mut i32) (i32.const 0))
    (global $events (mut i32) (i32.const 0))
    (global $out-len (mut i32) (i32.const 0))
    (func (export "realloc") (param i32 i32 i32 i32) (result i32)
      (local $old i32)
      global.get $heap local.tee $old
      local.get 3 i32.add i32.const 7 i32.add i32.const -8 i32.and global.set $heap
      local.get $old)
    (func $park (param $handle i32) (result i32)
      local.get $handle global.get $set call $join
      global.get $set i32.const 4 i32.shl i32.const 2 i32.or)
    (func $append-byte (param $b i32)
      i32.const 1024 global.get $out-len i32.add local.get $b i32.store8
      global.get $out-len i32.const 1 i32.add global.set $out-len)
    (func $append-slice (param $ptr i32) (param $len i32)
      (local $i i32)
      (loop $cp
        local.get $i local.get $len i32.ge_u if return end
        local.get $ptr local.get $i i32.add i32.load8_u call $append-byte
        local.get $i i32.const 1 i32.add local.set $i
        br $cp))
    (func $begin-grant (result i32)
      (local $code i32)
      i32.const 320 i32.const 112 i32.store
      i32.const 324 i32.const 7 i32.store
      i32.const 336 i32.const 64 i32.store
      i32.const 340 i32.const 36 i32.store
      i32.const 344 i32.const 320 i32.store
      i32.const 348 i32.const 1 i32.store
      i32.const 352 i32.const 128 i32.store
      i32.const 356 i32.const 20 i32.store
      i32.const 336 i32.const 400 call $cap-req local.set $code
      local.get $code i32.const 15 i32.and i32.const 2 i32.eq
      if call $begin-next return end
      i32.const 0 global.set $step
      local.get $code i32.const 4 i32.shr_u call $park)
    (func $begin-next (result i32)
      (local $code i32)
      i32.const 448 call $next local.set $code
      local.get $code i32.const 15 i32.and i32.const 2 i32.eq
      if call $after-next return end
      i32.const 1 global.set $step
      local.get $code i32.const 4 i32.shr_u call $park)
    (func $after-next (result i32)
      (local $code i32)
      i32.const 0 global.set $out-len
      i32.const 448 i32.load8_u i32.eqz
      if
        i32.const 160 i32.const 9 call $append-slice ;; "received|"
        i32.const 456 i32.load i32.const 460 i32.load call $append-slice ;; msg_id
        i32.const 124 call $append-byte ;; '|'
        i32.const 464 i32.load i32.const 468 i32.load call $append-slice ;; from
        i32.const 124 call $append-byte ;; '|'
        i32.const 472 i32.load i32.const 476 i32.load call $append-slice ;; body
        i32.const 124 call $append-byte ;; '|'
        i32.const 484 i32.load i32.const 48 i32.add call $append-byte ;; att_count digit
      else
        i32.const 101 call $append-byte ;; 'e'
        i32.const 114 call $append-byte ;; 'r'
        i32.const 114 call $append-byte ;; 'r'
        i32.const 58 call $append-byte  ;; ':'
        i32.const 452 i32.load8_u i32.const 48 i32.add call $append-byte
        i32.const 58 call $append-byte  ;; ':'
        i32.const 456 i32.load i32.const 460 i32.load call $append-slice
      end
      i32.const 512 i32.const 0 i32.store8
      i32.const 516 i32.const 1024 i32.store
      i32.const 520 global.get $out-len i32.store
      i32.const 528 i32.const 1 i32.store8
      i32.const 532 i32.const 512 i32.store
      i32.const 536 i32.const 1 i32.store
      i32.const 528 i32.const 1 i32.const 544 call $present local.set $code
      local.get $code i32.const 15 i32.and i32.const 2 i32.eq
      if call $begin-event return end
      i32.const 2 global.set $step
      local.get $code i32.const 4 i32.shr_u call $park)
    (func $begin-event (result i32)
      (local $code i32)
      global.get $events i32.const 4096 i32.const 1 call $eread local.set $code
      local.get $code i32.const -1 i32.eq
      if
        i32.const 3 global.set $step
        global.get $events call $park
        return
      end
      local.get $code i32.const 15 i32.and i32.eqz
      if call $begin-event return end
      i32.const 0 i32.const 0 i32.const 0 i32.const 0 call $done
      i32.const 0)
    (func (export "run") (param $events i32) (result i32)
      local.get $events global.set $events
      call $new-set global.set $set
      call $begin-grant)
    (func (export "callback") (param $event i32) (param $handle i32) (param $result i32) (result i32)
      global.get $step i32.const 0 i32.eq if call $begin-next return end
      global.get $step i32.const 1 i32.eq if call $after-next return end
      global.get $step i32.const 2 i32.eq if call $begin-event return end
      local.get $result i32.const 15 i32.and i32.eqz
      if call $begin-event return end
      i32.const 0 i32.const 0 i32.const 0 i32.const 0 call $done
      i32.const 0))
  (core instance $guest-i (instantiate $guest (with "elastos:core/types@0.1.0" (instance $host))))
  (alias core export $guest-i "memory" (core memory $memory))
  (alias core export $guest-i "realloc" (core func $realloc))
  (core func $cap-req (canon lower (func $cap-req-f) (memory $memory) (realloc $realloc) string-encoding=utf8 async))
  (core func $next (canon lower (func $next-f) (memory $memory) (realloc $realloc) string-encoding=utf8 async))
  (core func $present (canon lower (func $present-f) (memory $memory) (realloc $realloc) string-encoding=utf8 async))
  (core func $eread (canon stream.read $events (memory $memory) (realloc $realloc) async))
  (core func $done (canon task.return (result $reply) (memory $memory) string-encoding=utf8))
  (core func $new-set (canon waitable-set.new))
  (core func $join (canon waitable.join))
  (core module $fix
    (import "" "0" (func $f0 (param i32 i32) (result i32)))
    (import "" "1" (func $f1 (param i32) (result i32)))
    (import "" "2" (func $f2 (param i32 i32 i32) (result i32)))
    (import "" "3" (func $f3 (param i32 i32 i32) (result i32)))
    (import "" "4" (func $f4 (param i32 i32 i32 i32)))
    (import "" "5" (func $f5 (result i32)))
    (import "" "6" (func $f6 (param i32 i32)))
    (import "" "$imports" (table 7 funcref))
    (elem (i32.const 0) func $f0 $f1 $f2 $f3 $f4 $f5 $f6))
  (alias core export $shim-i "table" (core table $table))
  (core instance $fix-args
    (export "0" (func $cap-req)) (export "1" (func $next)) (export "2" (func $present))
    (export "3" (func $eread)) (export "4" (func $done)) (export "5" (func $new-set))
    (export "6" (func $join)) (export "$imports" (table $table)))
  (core instance $fix-i (instantiate $fix (with "" (instance $fix-args))))
  (alias core export $guest-i "run" (core func $guest-run))
  (alias core export $guest-i "callback" (core func $guest-callback))
  (func $run (type $run)
    (canon lift (core func $guest-run) (memory $memory) async (callback $guest-callback)))
  (instance $lifecycle (export "run" (func $run)))
  (export "elastos:core/lifecycle@0.1.0" (instance $lifecycle)))"#;
        wat::parse_str(wat).expect("parse receiver wat")
    }

    fn install_app(cap_dir: &Path, data_dir: &Path) {
        let folder = data_dir.join("capsules").join(cap_dir.file_name().unwrap());
        std::fs::create_dir_all(&folder).unwrap();
        for file in ["capsule.json", "app.wasm"] {
            std::fs::copy(cap_dir.join(file), folder.join(file)).unwrap();
        }
    }

    fn write_message_capsule(dir: &Path, name: &str, wasm: &[u8], capability: &str) -> PathBuf {
        let cap_dir = dir.join(name);
        std::fs::create_dir_all(&cap_dir).unwrap();
        std::fs::write(cap_dir.join("app.wasm"), wasm).unwrap();
        let pins: serde_json::Map<_, _> = [
            "elastos:core@0.1",
            "elastos:ui@0.2",
            "elastos:messaging@0.1",
        ]
        .into_iter()
        .map(|pin| {
            (
                pin.to_string(),
                json!(elastos_common::wit_interface_sha256(pin)),
            )
        })
        .collect();
        let manifest_val = json!({
            "schema": "elastos.capsule/v1",
            "name": name,
            "version": "0.1.0",
            "role": "app",
            "type": "wasm",
            "execution": "component",
            "runtime_abi": "elastos.component/v1",
            "wit_interfaces": pins,
            "entrypoint": "app.wasm",
            "capabilities": [capability],
        });
        let mut manifest: elastos_common::CapsuleManifest =
            serde_json::from_value(manifest_val).unwrap();
        let key = ed25519_dalek::SigningKey::from_bytes(&[73; 32]);
        let content_hash = elastos_runtime::signature::hash_content(wasm);
        elastos_runtime::signature::sign_capsule(&key, &mut manifest, &content_hash).unwrap();
        std::fs::write(
            cap_dir.join("capsule.json"),
            serde_json::to_vec_pretty(&manifest).unwrap(),
        )
        .unwrap();
        cap_dir
    }

    fn home_data_dir(home_root: &Path) -> (PathBuf, PathBuf) {
        let xdg = home_root.join("xdg");
        #[cfg(target_os = "macos")]
        let data = home_root.join("Library/Application Support/elastos");
        #[cfg(not(target_os = "macos"))]
        let data = xdg.join("elastos");
        (xdg, data)
    }

    /// A Home that has started again is locked until its owner types the phrase.
    fn unlock_as_its_owner(elastos: &Path, home: &Path, xdg_dir: &Path) {
        use std::io::Write;
        let mut child = Command::new(elastos)
            .args(["security", "unlock"])
            .env("HOME", home)
            .env("XDG_DATA_HOME", xdg_dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        writeln!(child.stdin.take().unwrap(), "test Home passphrase").unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success(), "{output:?}");
    }

    async fn spawn_live_home(home: HomeFolder, programs: &Programs, apps: &[&str]) -> LiveHome {
        let HomeFolder {
            root,
            xdg_dir,
            data_dir,
            identity,
            carrier_addr,
        } = home;
        // Cargo links a finished program twice, and an installed one has one link.
        let elastos = root.path().join("elastos");
        let program = std::fs::read(&programs.elastos).unwrap();
        crate::test_support::write_from_child(&elastos, &program, 0o755);
        install_localhost_provider_release(&data_dir, &elastos, &programs.localhost_provider, apps);
        std::fs::write(
            data_dir.join("config.toml"),
            format!("dev_mode = true\ncarrier_bind_addr = \"{carrier_addr}\"\n"),
        )
        .unwrap();

        let now = crate::auth::now_ts();
        let principal = crate::auth::load_owner_principals(&data_dir)
            .unwrap()
            .into_iter()
            .find(|p| p.principal_id == identity.principal_id)
            .expect("owner principal stored");
        let mut grant_apps: Vec<String> = vec!["home".to_string()];
        grant_apps.extend(apps.iter().map(|s| (*s).to_string()));
        let grant = elastos_runtime::auth::AuthSessionGrantV1 {
            principal_did: Some(identity.profile.document().profile_did.clone()),
            schema: elastos_runtime::auth::AuthSessionGrantV1::SCHEMA.to_string(),
            grant_id: format!("grant:u15:{}", rand_token_hex()),
            session_id: format!("session:u15:{}", rand_token_hex()),
            principal_id: principal.principal_id.clone(),
            proof_binding_id: principal.proof_binding_id.clone(),
            issued_at: now,
            expires_at: now + 3600,
            apps: grant_apps,
        };
        crate::auth::store_session_grant(&data_dir, grant.clone()).unwrap();
        let home_token =
            crate::api::gateway::issue_home_launch_token_for_auth_grant(&data_dir, "home", &grant)
                .unwrap();

        let api_addr = free_tcp_addr();
        let log_path = root.path().join("serve.log");
        let log_file = std::fs::File::create(&log_path).unwrap();
        let log_err = log_file.try_clone().unwrap();
        let child = Command::new(&elastos)
            .args(["serve", "--addr", &api_addr.to_string()])
            .env("HOME", root.path())
            .env("XDG_DATA_HOME", &xdg_dir)
            .env("ELASTOS_CARRIER_NETWORK", "direct")
            .env("ELASTOS_CARRIER_MDNS", "0")
            .env("ELASTOS_QUIET_RUNTIME_NOTICES", "1")
            .stdout(Stdio::from(log_file))
            .stderr(Stdio::from(log_err))
            .spawn()
            .expect("spawn elastos serve");
        let mut guard = ChildGuard(Some(child));

        let coords_path = crate::runtime_control::runtime_coord_path(&data_dir);
        let deadline = Instant::now() + Duration::from_secs(20);
        let coords = loop {
            if coords_path.is_file() {
                if let Ok(raw) = std::fs::read(&coords_path) {
                    if let Ok(coords) =
                        serde_json::from_slice::<crate::runtime_control::RuntimeCoords>(&raw)
                    {
                        break coords;
                    }
                }
            }
            if let Some(status) = guard.0.as_mut().and_then(|c| c.try_wait().ok().flatten()) {
                let log = std::fs::read_to_string(&log_path).unwrap_or_default();
                panic!("elastos serve exited early ({status}); log:\n{log}");
            }
            if Instant::now() >= deadline {
                let log = std::fs::read_to_string(&log_path).unwrap_or_default();
                panic!(
                    "timed out waiting for elastos serve runtime-coords at {}; log:\n{log}",
                    coords_path.display()
                );
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        };

        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        loop {
            if let Ok(resp) = client
                .get(format!("{}/api/health", coords.api_url))
                .send()
                .await
            {
                if resp.status().is_success() {
                    break;
                }
            }
            if Instant::now() >= deadline {
                let log = std::fs::read_to_string(&log_path).unwrap_or_default();
                panic!("timed out waiting for /api/health; log:\n{log}");
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }

        unlock_as_its_owner(&elastos, root.path(), &xdg_dir);

        let shell_resp: Value = client
            .post(format!("{}/api/auth/attach", coords.api_url))
            .json(&json!({ "secret": coords.attach_secret, "scope": "shell" }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let shell_token = shell_resp["token"].as_str().unwrap().to_string();

        let frame_resp: Value = client
            .post(format!("{}/api/auth/attach", coords.api_url))
            .json(&json!({
                "secret": coords.attach_secret,
                "scope": "shell",
                "home_token": home_token,
            }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let frame_token = frame_resp["token"].as_str().unwrap().to_string();

        LiveHome {
            root,
            data_dir,
            identity,
            api_url: coords.api_url,
            shell_token,
            frame_token,
            grant,
            _child: guard,
        }
    }

    impl LiveHome {
        fn launch_token(&self, app: &str) -> String {
            crate::api::gateway::issue_home_launch_token_for_auth_grant(
                &self.data_dir,
                app,
                &self.grant,
            )
            .unwrap()
        }

        async fn launch_app(&self, client: &reqwest::Client, name: &str) -> Value {
            let resp = client
                .post(format!("{}/api/capsules", self.api_url))
                .bearer_auth(&self.shell_token)
                .json(&json!({
                    "path": self.data_dir.join("capsules").join(name),
                    "launch_grant": self.launch_token(name),
                }))
                .send()
                .await
                .unwrap();
            let status = resp.status();
            let text = resp.text().await.unwrap();
            assert!(
                status.is_success(),
                "launch `{name}` failed ({status}): {text}"
            );
            serde_json::from_str(&text).unwrap()
        }

        async fn stop_app(&self, client: &reqwest::Client, id: &str) {
            let resp = client
                .delete(format!("{}/api/capsules/{id}", self.api_url))
                .bearer_auth(&self.shell_token)
                .send()
                .await
                .unwrap();
            assert!(
                resp.status().is_success(),
                "stop `{id}` failed: {}",
                resp.status()
            );
        }

        async fn wait_capsule_status(&self, client: &reqwest::Client, id: &str) -> Value {
            let deadline = Instant::now() + Duration::from_secs(10);
            loop {
                let caps: Value = client
                    .get(format!("{}/api/capsules", self.api_url))
                    .bearer_auth(&self.shell_token)
                    .send()
                    .await
                    .unwrap()
                    .json()
                    .await
                    .unwrap();
                if let Some(entry) = caps["capsules"].as_array().and_then(|arr| {
                    arr.iter().find(|c| {
                        c["id"].as_str() == Some(id)
                            && matches!(
                                c["status"].as_str(),
                                Some("stopped" | "failed" | "returned")
                            )
                    })
                }) {
                    return entry.clone();
                }
                assert!(
                    Instant::now() < deadline,
                    "timed out waiting for capsule `{id}` to end; capsules={caps}"
                );
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        }

        async fn grant_next_pending(&self, client: &reqwest::Client, expected_resource: &str) {
            let deadline = Instant::now() + Duration::from_secs(10);
            let req_id = loop {
                let pending: Value = client
                    .get(format!("{}/api/capability/pending", self.api_url))
                    .bearer_auth(&self.shell_token)
                    .send()
                    .await
                    .unwrap()
                    .json()
                    .await
                    .unwrap();
                if let Some(found) = pending["requests"].as_array().and_then(|arr| {
                    arr.iter()
                        .find(|r| r["resource"].as_str() == Some(expected_resource))
                        .and_then(|r| r["request_id"].as_str())
                        .map(str::to_string)
                }) {
                    break found;
                }
                assert!(
                    Instant::now() < deadline,
                    "timed out waiting for pending capability `{expected_resource}`; got {pending}; log:\n{}",
                    self.log_tail()
                );
                tokio::time::sleep(Duration::from_millis(50)).await;
            };
            let resp = client
                .post(format!("{}/api/capability/grant", self.api_url))
                .bearer_auth(&self.shell_token)
                .json(&json!({ "request_id": req_id, "duration": "session" }))
                .send()
                .await
                .unwrap();
            assert!(
                resp.status().is_success(),
                "grant failed: {}",
                resp.status()
            );
        }

        fn log_tail(&self) -> String {
            let log = std::fs::read_to_string(self.root.path().join("serve.log"));
            let lines: Vec<String> = log
                .unwrap_or_default()
                .lines()
                .map(str::to_string)
                .collect();
            lines[lines.len().saturating_sub(40)..].join("\n")
        }

        async fn frame_text(&self, client: &reqwest::Client, app: &str) -> Option<String> {
            let resp = client
                .get(format!(
                    "{}/api/residents/frame?app={}&principal={}",
                    self.api_url, app, self.identity.principal_id
                ))
                .bearer_auth(&self.frame_token)
                .send()
                .await
                .unwrap();
            if !resp.status().is_success() {
                return None;
            }
            let frame: Value = resp.json().await.unwrap();
            frame
                .pointer("/nodes/0/spans/0/text")
                .and_then(Value::as_str)
                .filter(|text| !text.is_empty())
                .map(str::to_string)
        }

        async fn wait_frame_text(&self, client: &reqwest::Client, app: &str) -> String {
            let deadline = Instant::now() + Duration::from_secs(15);
            loop {
                if let Some(text) = self.frame_text(client, app).await {
                    return text;
                }
                let caps: Value = client
                    .get(format!("{}/api/capsules", self.api_url))
                    .bearer_auth(&self.shell_token)
                    .send()
                    .await
                    .unwrap()
                    .json()
                    .await
                    .unwrap();
                if let Some(failed) = caps["capsules"].as_array().and_then(|arr| {
                    arr.iter().find(|c| {
                        c["name"].as_str() == Some(app) && c["status"].as_str() == Some("failed")
                    })
                }) {
                    panic!("app `{app}` failed before presenting frame: {failed}");
                }
                assert!(
                    Instant::now() < deadline,
                    "timed out waiting for frame text from `{app}`; capsules={caps}; log:\n{}",
                    self.log_tail()
                );
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        }
    }

    #[tokio::test]
    async fn u15_live_two_homes_bus2_messaging_inbox_delivery() {
        let programs = Programs {
            elastos: find_binary("elastos"),
            localhost_provider: find_binary("localhost-provider"),
        };

        let root_a = tempfile::tempdir().unwrap();
        let root_b = tempfile::tempdir().unwrap();
        let (xdg_a, data_a) = home_data_dir(root_a.path());
        let (xdg_b, data_b) = home_data_dir(root_b.path());
        std::fs::create_dir_all(&data_a).unwrap();
        std::fs::create_dir_all(&data_b).unwrap();

        let now = crate::auth::now_ts();
        let id_a = durable_profile_identity(&data_a, "Alice", None, now);
        let id_b = durable_profile_identity(&data_b, "Bob", None, now);
        let (net_signer, _) = generate_keypair();
        let network_fixture = signed_network_fixture("u15-live-net", &net_signer);
        write_collaboration_network_config(&data_a, &network_fixture);
        write_collaboration_network_config(&data_b, &network_fixture);
        let network = network_fixture.verified;

        let dev_a_did = crate::crypto::encode_signing_key_did(&id_a.device_key);
        let dev_b_did = crate::crypto::encode_signing_key_did(&id_b.device_key);
        let store_a = Arc::new(
            CollaborationContactStore::new(
                &data_a,
                &id_a.principal_id,
                &id_a.localhost_root,
                network.clone(),
                &id_a.profile,
                &dev_a_did,
            )
            .unwrap(),
        );
        let store_b = Arc::new(
            CollaborationContactStore::new(
                &data_b,
                &id_b.principal_id,
                &id_b.localhost_root,
                network.clone(),
                &id_b.profile,
                &dev_b_did,
            )
            .unwrap(),
        );
        let svc_a = CollaborationDiscoveryService::new(
            id_a.device_key.clone(),
            network.clone(),
            Arc::new(elastos_runtime::provider::ProviderRegistry::new()),
        )
        .await
        .unwrap();
        let svc_b = CollaborationDiscoveryService::new(
            id_b.device_key.clone(),
            network.clone(),
            Arc::new(elastos_runtime::provider::ProviderRegistry::new()),
        )
        .await
        .unwrap();
        svc_a
            .send_profile_contact_request(
                &store_a,
                store_b.local_profile_did(),
                &[],
                &id_a.profile,
                now,
            )
            .await
            .unwrap();
        let reqs_a = store_a
            .resendable_outgoing_profile_contact_requests(now)
            .unwrap();
        store_b
            .record_incoming_profile_contact_request(&reqs_a[0], now)
            .unwrap();
        let pending_b = store_b.pending_incoming_requests().unwrap();
        svc_b
            .submit_contact_decision(
                &store_b,
                &id_b.profile,
                pending_b[0].request_hash(),
                Accepted,
                now,
            )
            .await
            .unwrap();
        let decisions_b = store_b.resendable_profile_contact_decisions(now).unwrap();
        store_a
            .record_profile_contact_decision(
                &decisions_b[0].receipt,
                &decisions_b[0].recipient_profile,
                now,
            )
            .unwrap();

        let owner_a_profile_did = id_a.profile.document().profile_did.clone();
        let owner_b_profile_did = id_b.profile.document().profile_did.clone();

        let carrier_a = free_udp_addr();
        let carrier_b = free_udp_addr();
        upsert_peer(
            &data_a,
            OperatorPeer {
                did: dev_b_did.clone(),
                label: "home-b".into(),
                connect_ticket: direct_ticket(&id_b.device_key, carrier_b),
                ..Default::default()
            },
        )
        .unwrap();
        upsert_peer(
            &data_b,
            OperatorPeer {
                did: dev_a_did.clone(),
                label: "home-a".into(),
                connect_ticket: direct_ticket(&id_a.device_key, carrier_a),
                ..Default::default()
            },
        )
        .unwrap();

        let caps_dir = tempfile::tempdir().unwrap();
        let receiver_dir = write_message_capsule(
            caps_dir.path(),
            "u15-receiver",
            &receiver_component_bytes(),
            "elastos://messaging/inbox/next_event",
        );
        let receiver_stop_dir = write_message_capsule(
            caps_dir.path(),
            "u15-receiver-stop",
            &receiver_component_bytes(),
            "elastos://messaging/inbox/next_event",
        );
        let sender_dir = write_message_capsule(
            caps_dir.path(),
            "u15-sender",
            &sender_component_bytes(&owner_b_profile_did, "hi", None, true),
            "elastos://messaging/inbox/send",
        );
        let no_cap_dir = write_message_capsule(
            caps_dir.path(),
            "u15-nocap",
            &sender_component_bytes(&owner_b_profile_did, "hi", None, false),
            "elastos://messaging/inbox/send",
        );
        let stranger_did = crate::crypto::encode_signing_key_did(&generate_keypair().0);
        let stranger_dir = write_message_capsule(
            caps_dir.path(),
            "u15-stranger",
            &sender_component_bytes(&stranger_did, "hi", None, true),
            "elastos://messaging/inbox/send",
        );
        let removed_dir = write_message_capsule(
            caps_dir.path(),
            "u15-removed",
            &sender_component_bytes(&owner_b_profile_did, "after removal", None, true),
            "elastos://messaging/inbox/send",
        );
        let big_body = "x".repeat(32 * 1024 + 1);
        let big_dir = write_message_capsule(
            caps_dir.path(),
            "u15-oversize",
            &sender_component_bytes(&owner_b_profile_did, &big_body, None, true),
            "elastos://messaging/inbox/send",
        );
        let bad_att_dir = write_message_capsule(
            caps_dir.path(),
            "u15-badatt",
            &sender_component_bytes(
                &owner_b_profile_did,
                "hi",
                Some("localhost://WebSpaces/../escape"),
                true,
            ),
            "elastos://messaging/inbox/send",
        );

        install_app(&receiver_dir, &data_b);
        install_app(&receiver_stop_dir, &data_b);
        for cap in [
            &sender_dir,
            &no_cap_dir,
            &stranger_dir,
            &removed_dir,
            &big_dir,
            &bad_att_dir,
        ] {
            install_app(cap, &data_a);
        }

        let home_b = spawn_live_home(
            HomeFolder {
                root: root_b,
                xdg_dir: xdg_b,
                data_dir: data_b,
                identity: id_b,
                carrier_addr: carrier_b,
            },
            &programs,
            &["u15-receiver", "u15-receiver-stop"],
        )
        .await;
        let home_a = spawn_live_home(
            HomeFolder {
                root: root_a,
                xdg_dir: xdg_a,
                data_dir: data_a,
                identity: id_a,
                carrier_addr: carrier_a,
            },
            &programs,
            &[
                "u15-sender",
                "u15-nocap",
                "u15-stranger",
                "u15-removed",
                "u15-oversize",
                "u15-badatt",
            ],
        )
        .await;

        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        home_b.launch_app(&client, "u15-receiver").await;
        home_b
            .grant_next_pending(&client, "elastos://messaging/inbox/next_event")
            .await;

        home_a.launch_app(&client, "u15-sender").await;
        home_a
            .grant_next_pending(&client, "elastos://messaging/inbox/send")
            .await;

        let sent_frame = home_a.wait_frame_text(&client, "u15-sender").await;
        let msg_id = sent_frame.strip_prefix("ok:").unwrap_or_else(|| {
            panic!(
                "expected ok:<id>, got `{sent_frame}`; sender log:\n{}\nreceiver log:\n{}",
                home_a.log_tail(),
                home_b.log_tail()
            )
        });
        assert!(!msg_id.is_empty());

        let recv_frame = home_b.wait_frame_text(&client, "u15-receiver").await;
        assert_eq!(
            recv_frame,
            format!("received|{msg_id}|{owner_a_profile_did}|hi|0")
        );

        // Falsifier 1: missing capability -> no-capability (tag 3)
        home_a.launch_app(&client, "u15-nocap").await;
        let nocap_frame = home_a.wait_frame_text(&client, "u15-nocap").await;
        assert!(
            nocap_frame.starts_with("err:3:"),
            "expected no-capability (err:3:...), got `{nocap_frame}`"
        );

        // Falsifier 2: stranger DID -> rejected (tag 2)
        home_a.launch_app(&client, "u15-stranger").await;
        home_a
            .grant_next_pending(&client, "elastos://messaging/inbox/send")
            .await;
        let stranger_frame = home_a.wait_frame_text(&client, "u15-stranger").await;
        assert_eq!(
            stranger_frame,
            "err:2:this person is not one of your verified contacts"
        );

        // Falsifier 3: oversized body -> payload-too-large (tag 6)
        home_a.launch_app(&client, "u15-oversize").await;
        home_a
            .grant_next_pending(&client, "elastos://messaging/inbox/send")
            .await;
        let big_frame = home_a.wait_frame_text(&client, "u15-oversize").await;
        assert!(
            big_frame.starts_with("err:6:"),
            "expected payload-too-large (err:6:...), got `{big_frame}`"
        );

        // Falsifier 4: invalid attachment -> rejected (tag 2)
        home_a.launch_app(&client, "u15-badatt").await;
        home_a
            .grant_next_pending(&client, "elastos://messaging/inbox/send")
            .await;
        let badatt_frame = home_a.wait_frame_text(&client, "u15-badatt").await;
        assert_eq!(
            badatt_frame,
            "err:2:an attachment is not a WebSpace reference"
        );

        // Falsifier 5: Bob removes Alice while both Homes run. Alice's Home still
        // holds Bob as a verified contact, so it dials, and Bob's Home refuses.
        svc_b
            .remove_contact(
                &store_b,
                &home_b.identity.profile,
                &owner_a_profile_did,
                crate::auth::now_ts(),
            )
            .await
            .unwrap();
        home_a.launch_app(&client, "u15-removed").await;
        home_a
            .grant_next_pending(&client, "elastos://messaging/inbox/send")
            .await;
        let removed_frame = home_a.wait_frame_text(&client, "u15-removed").await;
        assert_eq!(
            removed_frame,
            "err:2:the recipient did not accept this message"
        );

        // Falsifier 6: none of the refused sends reached Bob's inbox, so this
        // receiver stays parked in `next-event`. Stopping a receiver parked in `next-event` ends as `stopped`, not `failed`.
        let parked = home_b.launch_app(&client, "u15-receiver-stop").await;
        let parked_id = parked["id"].as_str().unwrap().to_string();
        home_b
            .grant_next_pending(&client, "elastos://messaging/inbox/next_event")
            .await;
        tokio::time::sleep(Duration::from_secs(2)).await;
        assert_eq!(
            home_b.frame_text(&client, "u15-receiver-stop").await,
            None,
            "a refused message reached the recipient's inbox"
        );
        home_b.stop_app(&client, &parked_id).await;
        let ended = home_b.wait_capsule_status(&client, &parked_id).await;
        assert_eq!(
            ended["status"].as_str(),
            Some("stopped"),
            "parked next-event receiver must end as stopped, got {ended}"
        );
    }
}
