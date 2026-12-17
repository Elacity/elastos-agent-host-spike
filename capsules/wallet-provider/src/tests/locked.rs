use super::support::*;
use super::*;
use std::fs;

const OWNER: &str = "person:local:owner";

fn create_input(create_new: bool) -> CreateManagedAccountInput {
    CreateManagedAccountInput {
        principal_id: OWNER.into(),
        chain_namespace: "eip155:20".into(),
        label: None,
        create_new,
    }
}

fn create(wallet: &mut WalletProvider, create_new: bool) -> LinkedAccount {
    assert!(wallet
        .create_managed_account(create_input(create_new))
        .is_ok());
    wallet.store.accounts.last().unwrap().clone()
}

fn assert_code(response: Response, expected: &str) {
    assert!(matches!(response, Response::Error { code, .. } if code == expected));
}

fn damage_and_restart(mut wallet: WalletProvider, root: &Path) -> WalletProvider {
    wallet.store.managed_wallets[0].ciphertext = "00".into();
    wallet.save().unwrap();
    drop(wallet);
    let mut restarted = WalletProvider::new();
    assert!(restarted.init(json!({"base_path":root})).is_ok());
    assert_code(
        decode_and_handle_outer(
            &mut restarted,
            json!({"op":"unlock","storage_key_hex":"ff".repeat(32)}),
        ),
        "wallet_locked",
    );
    assert!(restarted.storage_key.is_none());
    unlock_fixture(&mut restarted);
    restarted
}

fn assert_signs(wallet: &WalletProvider, account: &LinkedAccount, expected: &SigningKey) {
    use k256::ecdsa::{
        signature::{Signer, Verifier},
        Signature,
    };
    let key = wallet.managed_signing_key_for_account(account).unwrap();
    let signature: Signature = key.sign(b"restart");
    expected
        .verifying_key()
        .verify(b"restart", &signature)
        .unwrap();
}

#[test]
fn healthy_account_signs_after_restart_with_damaged_first_secret() {
    let dir = tempfile::tempdir().unwrap();
    let mut wallet = init_provider(dir.path());
    let damaged = create(&mut wallet, true);
    let healthy = create(&mut wallet, true);
    // Exercise an existing store without the independent recovery check.
    wallet.store.recovery_check = None;
    let expected = wallet.managed_signing_key_for_account(&healthy).unwrap();
    let wallet = damage_and_restart(wallet, dir.path());
    assert!(wallet.managed_signing_key_for_account(&damaged).is_err());
    assert_signs(&wallet, &healthy, &expected);
}

#[test]
fn recovery_restores_signing_across_restart() {
    let dir = tempfile::tempdir().unwrap();
    let mut wallet = init_provider(dir.path());
    let account = create(&mut wallet, true);
    let expected = wallet.managed_signing_key_for_account(&account).unwrap();
    let Response::Ok {
        data: Some(recovery_key),
    } = wallet.export_managed_recovery_key(OWNER, &account.account_id)
    else {
        panic!("export")
    };
    let mut wallet = damage_and_restart(wallet, dir.path());
    assert!(wallet
        .import_managed_recovery_key(ImportManagedRecoveryKeyInput {
            principal_id: OWNER.into(),
            recovery_key: &recovery_key,
            label: None,
        })
        .is_ok());
    drop(wallet);
    let wallet = init_provider(dir.path());
    assert_signs(&wallet, &account, &expected);
}

#[test]
fn replacement_signs_across_restart() {
    let dir = tempfile::tempdir().unwrap();
    let mut wallet = init_provider(dir.path());
    let damaged = create(&mut wallet, false);
    let mut wallet = damage_and_restart(wallet, dir.path());
    let replacement = create(&mut wallet, false);
    assert_ne!(replacement.account_id, damaged.account_id);
    let expected = wallet
        .managed_signing_key_for_account(&replacement)
        .unwrap();
    drop(wallet);
    let wallet = init_provider(dir.path());
    assert!(wallet.managed_signing_key_for_account(&damaged).is_err());
    assert_signs(&wallet, &replacement, &expected);
}

fn locked() -> (tempfile::TempDir, WalletProvider, LinkedAccount) {
    let dir = tempfile::tempdir().unwrap();
    let mut wallet = init_provider(dir.path());
    let account = create(&mut wallet, true);
    assert!(wallet.handle(Request::Lock).is_ok());
    (dir, wallet, account)
}

#[test]
fn reinit_clears_the_previous_key_before_any_unlock() {
    let dir = tempfile::tempdir().unwrap();
    let mut wallet = init_provider(dir.path());
    let account = create(&mut wallet, false);
    assert!(wallet.storage_key.is_some());
    assert!(wallet.init(json!({"base_path":dir.path()})).is_ok());
    assert!(wallet.storage_key.is_none());
    assert_code(
        wallet.export_managed_recovery_key(OWNER, &account.account_id),
        "wallet_locked",
    );
    unlock_fixture(&mut wallet);
    assert_code(wallet.init(json!({})), "storage_error");
    assert!(wallet.storage_key.is_none());
}

#[test]
fn init_ignores_an_existing_wallet_key_file() {
    let dir = tempfile::tempdir().unwrap();
    let mut original = init_provider(dir.path());
    let account = create(&mut original, false);
    let file = original
        .store_path
        .as_ref()
        .unwrap()
        .with_file_name(WALLET_KEY_FILE);
    drop(original);
    // Even the correct legacy key cannot authorize a managed operation.
    let key = "42".repeat(32);
    fs::write(&file, &key).unwrap();
    let mut wallet = WalletProvider::new();
    assert!(wallet.init(json!({"base_path":dir.path()})).is_ok());
    assert!(wallet.storage_key.is_none());
    assert_code(
        wallet.export_managed_recovery_key(OWNER, &account.account_id),
        "wallet_locked",
    );
    assert_eq!(fs::read_to_string(file).unwrap(), key);
    unlock_fixture(&mut wallet);
    let signing_key = wallet.managed_signing_key_for_account(&account).unwrap();
    fn wipes_on_drop(_: &impl zeroize::ZeroizeOnDrop) {}
    wipes_on_drop(&signing_key);
}

#[test]
fn locked_account_reports_wallet_locked() {
    let (_dir, mut wallet, _) = locked();
    let Response::Ok { data: Some(data) } = wallet.accounts(OWNER, false) else {
        panic!("list")
    };
    assert_eq!(data["accounts"][0]["signing_status"], "wallet_locked");
    assert_eq!(data["accounts"][0]["signing_available"], false);
    for locked in [true, false, true] {
        if locked {
            wallet.lock();
        } else {
            unlock_fixture(&mut wallet);
        }
        let Response::Ok { data: Some(status) } = wallet.status() else {
            panic!("status")
        };
        assert_eq!(status["managed_account_count"], 1);
        assert_eq!(status["managed_wallets_configured"], !locked);
        assert_eq!(status["locked"], locked);
    }
}

#[test]
fn unlock_requires_init_even_after_shutdown() {
    let dir = tempfile::tempdir().unwrap();
    let mut wallet = WalletProvider::new();
    let unlock = json!({"op":"unlock", "storage_key_hex":"42".repeat(32)});
    assert_code(
        decode_and_handle_outer(&mut wallet, unlock.clone()),
        "not_initialized",
    );
    assert!(wallet.storage_key.is_none());
    wallet = init_provider(dir.path());
    assert!(wallet.handle(Request::Shutdown).is_ok());
    assert_code(
        decode_and_handle_outer(&mut wallet, unlock),
        "not_initialized",
    );
    assert!(wallet.storage_key.is_none());
}

#[test]
fn locked_signing_preflight_refuses_managed_account() {
    let (_dir, wallet, account) = locked();
    assert_code(
        wallet
            .ensure_managed_account_can_sign(&account)
            .unwrap_err(),
        "wallet_locked",
    );
}

#[test]
fn locked_import_key_precedes_validation() {
    let (_dir, mut wallet, _) = locked();
    assert_code(
        wallet.import_managed_recovery_key(ImportManagedRecoveryKeyInput {
            principal_id: OWNER.into(),
            recovery_key: &Value::Null,
            label: None,
        }),
        "wallet_locked",
    );
}

#[test]
fn locked_import_set_precedes_validation() {
    let (_dir, mut wallet, _) = locked();
    let set = ManagedRecoverySetV1 {
        schema: String::new(),
        keys: vec![],
    };
    assert_code(
        wallet.import_managed_recovery_set(OWNER, &set),
        "wallet_locked",
    );
}

#[test]
fn locked_export_key_precedes_lookup() {
    let (_dir, wallet, account) = locked();
    assert_code(
        wallet.export_managed_recovery_key(OWNER, &account.account_id),
        "wallet_locked",
    );
}

#[test]
fn init_ignores_unrelated_files_beside_the_store() {
    let dir = tempfile::tempdir().unwrap();
    let mut wallet = init_provider(dir.path());
    let account = create(&mut wallet, true);
    let state = wallet.store_path.clone().unwrap();
    assert!(state.ends_with("wallet-state.json"));
    let unrelated = state.with_file_name("unrelated.json");
    fs::write(&unrelated, b"unrelated").unwrap();
    assert!(wallet.init(json!({"base_path":dir.path()})).is_ok());
    unlock_fixture(&mut wallet);
    assert!(wallet.managed_signing_key_for_account(&account).is_ok());
    assert_eq!(fs::read(unrelated).unwrap(), b"unrelated");
}

#[test]
fn canonical_store_returns_inspection_error() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("file");
    fs::write(&file, b"").unwrap();
    let state = file.join("wallet-state.json");
    let error = fs::symlink_metadata(&state).unwrap_err();
    assert_eq!(
        load_store(&state).unwrap_err(),
        format!("failed to inspect wallet store: {error}")
    );
}

#[test]
fn unlock_debug_keeps_key_private() {
    let key = "42".repeat(32);
    let request: Request =
        serde_json::from_str(&json!({"op":"unlock","storage_key_hex":key}).to_string()).unwrap();
    assert!(!format!("{request:?}").contains(&key));
    let Request::Unlock { storage_key_hex } = request else {
        panic!("unlock")
    };
    fn wipes_on_drop(_: &impl zeroize::ZeroizeOnDrop) {}
    wipes_on_drop(&storage_key_hex);
    wipes_on_drop(&sha2::Sha256::new());
    wipes_on_drop(&aes::Aes256::new(&[0u8; 32].into()));
}

#[test]
fn wrong_key_after_last_revocation_is_refused_and_tag_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    let mut wallet = init_provider(dir.path());
    let account = create(&mut wallet, true);
    assert!(wallet.revoke_account(OWNER, &account.account_id).is_ok());
    let path = wallet.store_path.clone().unwrap();
    let before = fs::read(&path).unwrap();
    let check = wallet.store.recovery_check.clone().unwrap();
    assert!(wallet.init(json!({"base_path":dir.path()})).is_ok());
    assert!(wallet
        .store
        .managed_wallets
        .iter()
        .all(|s| s.revoked_at.is_some()));
    assert_code(wallet.unlock("ff".repeat(32).into()), "wallet_locked");
    assert!(wallet.storage_key.is_none());
    assert_code(
        wallet.create_managed_account(create_input(true)),
        "wallet_locked",
    );
    let after = wallet.store.recovery_check.as_ref().unwrap();
    assert_eq!(after.tag, check.tag);
    assert_eq!(after.nonce, check.nonce);
    assert_eq!(fs::read(path).unwrap(), before);
    unlock_fixture(&mut wallet);
}

#[test]
fn readable_account_cannot_override_invalid_tag() {
    let (_dir, mut wallet, _) = locked();
    wallet.store.recovery_check.as_mut().unwrap().tag[0] ^= 1;
    assert_code(wallet.unlock("42".repeat(32).into()), "wallet_locked");
    assert!(wallet.storage_key.is_none());
}

#[test]
fn revoked_secret_and_invalid_recovery_tag_cannot_unlock() {
    let dir = tempfile::tempdir().unwrap();
    let mut wallet = init_provider(dir.path());
    create(&mut wallet, true);
    create(&mut wallet, true);
    wallet.store.managed_wallets[0].ciphertext.clear();
    wallet.store.managed_wallets[1].revoked_at = Some(1);
    wallet.store.recovery_check.as_mut().unwrap().tag[0] ^= 1;
    wallet.save().unwrap();
    assert!(wallet.init(json!({"base_path":dir.path()})).is_ok());
    assert_code(wallet.unlock("42".repeat(32).into()), "wallet_locked");
    assert!(wallet.storage_key.is_none());
}

#[test]
fn pipe_clears_consumed_unlock_lines_before_next_read() {
    let mut input = format!(
        "{}{}\n{}\n",
        " ".repeat(8193),
        json!({"op":"unlock","storage_key_hex":"42".repeat(32)}),
        json!({"op":"unlock","storage_key_hex":"42".repeat(32),"extra":true})
    );
    let mut replies = Vec::new();
    serve(
        |buf| {
            assert!(buf.iter().all(|b| *b == 0));
            if input.is_empty() {
                assert_eq!(buf.len(), 8192);
            }
            let n = input.len().min(buf.len());
            buf[..n].copy_from_slice(&input.as_bytes()[..n]);
            input.drain(..n);
            Ok(n)
        },
        |reply| {
            replies.push(reply);
            Ok(())
        },
    )
    .unwrap();
    assert_eq!(replies.len(), 2);
    assert_code(replies.remove(0), "not_initialized");
    assert_code(replies.remove(0), "invalid_request");
}

fn assert_rejected_secret_line(wire: &str, copies: usize) {
    let mut line = wire.as_bytes().to_vec();
    WIPED_KEYS.set(0);
    assert!(parse_line(&mut line).is_err());
    assert!(line.iter().all(|byte| *byte == 0));
    assert_eq!(WIPED_KEYS.get(), copies);
}

#[test]
fn unlock_wipes_decoded_storage_key_on_late_error() {
    assert_rejected_secret_line(
        r#"{"op":"unlock","storage_key_hex":"4\u0032","zzz_unknown":true}"#,
        1, // The guarded document. The typed key is a Zeroizing<String>.
    );
}

#[test]
fn wallet_contract_wipes_request_on_late_error() {
    assert_rejected_secret_line(
        r#"{"op":"wallet_contract","request":{"recovery_key":{"mnemonic":"words"}},"zzz_unknown":true}"#,
        2, // The guarded document and the request field decoded from it.
    );
}

#[test]
fn parse_wipes_the_line_before_dispatch_even_on_error() {
    for extra in ["", r#","extra":true"#] {
        let mut line = format!(
            r#"{{"op":"unlock","storage_key_hex":"{}"{extra}}}"#,
            "42".repeat(32)
        )
        .into_bytes();
        let request = parse_line(&mut line);
        assert!(line.iter().all(|&byte| byte == 0));
        assert_eq!(request.is_ok(), extra.is_empty());
    }
}

#[test]
fn gcm_backends_enable_zeroize_in_the_binary() {
    // GHASH has no ZeroizeOnDrop marker. Pin the direct feature requests
    // in the binary's dependency section even when tests run without Cargo.
    let dependencies = include_str!("../../Cargo.toml")
        .split_once("[dependencies]\n")
        .unwrap()
        .1
        .split_once("\n[")
        .unwrap()
        .0;
    for name in ["aes-gcm", "aes", "ghash", "polyval"] {
        assert!(
            dependencies.lines().any(|line| {
                let declaration = line.split('#').next().unwrap();
                declaration.starts_with(&format!("{name} = "))
                    && declaration.contains(r#"features = ["zeroize"]"#)
            }),
            "{name} needs zeroize in the provider binary"
        );
    }
}

#[test]
fn single_and_batch_recovery_messages_wipe_private_key_strings() {
    fn wipes_on_drop(_: &impl zeroize::ZeroizeOnDrop) {}
    let dir = tempfile::tempdir().unwrap();
    let mut wallet = init_provider(dir.path());
    let account = create(&mut wallet, true);
    create(&mut wallet, true);
    let Response::Ok {
        data: Some(mut key),
    } = wallet.export_managed_recovery_key(OWNER, &account.account_id)
    else {
        panic!("export key")
    };
    wipes_on_drop(&key);
    assert_eq!(key["private_key_hex"].as_str().unwrap().len(), 64);
    key.zeroize();
    assert_eq!(key["private_key_hex"], "");

    let Response::Ok {
        data: Some(mut set),
    } = wallet.export_managed_recovery_set(OWNER)
    else {
        panic!("export set")
    };
    wipes_on_drop(&set);
    let Request::WalletContract {
        request: mut input, ..
    } = serde_json::from_value(json!({
        "op": "wallet_contract",
        "_runtime_invocation": runtime_invocation_envelope(),
        "request": {"operation":{"params":{"recovery_set":set}}}
    }))
    .unwrap()
    else {
        panic!("import request")
    };
    wipes_on_drop(&input);
    let entries = |value: &WalletJson| {
        let keys = value
            .pointer("/operation/params/recovery_set/keys")
            .unwrap();
        keys.as_array()
            .unwrap()
            .iter()
            .map(|entry| {
                entry["recovery_key"]["private_key_hex"]
                    .as_str()
                    .unwrap()
                    .len()
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(entries(&input), [64, 64]);
    input.zeroize();
    set.zeroize();
    assert_eq!(entries(&input), [0, 0]);
    for entry in set["keys"].as_array().unwrap() {
        assert_eq!(entry["recovery_key"]["private_key_hex"], "");
    }
}

#[cfg(unix)]
#[test]
fn provider_serves_with_only_inherited_descriptors() {
    use std::io::Write;
    use std::process::{Command, Stdio};
    const CHILD: &str = "WALLET_TEST_INHERITED_FDS";
    if std::env::var_os(CHILD).is_some() {
        // Restrict only this child, after the loader and test harness have started.
        let limit = libc::rlimit {
            rlim_cur: 3,
            rlim_max: 3,
        };
        // SAFETY: limit is a valid input and the child exits after this test.
        assert_eq!(unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &limit) }, 0);
        main().unwrap();
        return;
    }
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "tests::locked::provider_serves_with_only_inherited_descriptors",
            "--nocapture",
        ])
        .env(CHILD, "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"{\"op\":\"status\"}\n")
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );
    assert!(String::from_utf8_lossy(&out.stdout).contains("\"locked\":true"));
}

#[test]
fn legacy_revoked_only_store_accepts_only_its_key_after_restart() {
    let dir = tempfile::tempdir().unwrap();
    let mut wallet = init_provider(dir.path());
    let account = create(&mut wallet, true);
    assert!(wallet.revoke_account(OWNER, &account.account_id).is_ok());
    wallet.store.recovery_check = None;
    wallet.save().unwrap();
    assert!(wallet.init(json!({"base_path":dir.path()})).is_ok());
    assert_code(wallet.unlock("ff".repeat(32).into()), "wallet_locked");
    assert!(wallet.storage_key.is_none());
    unlock_fixture(&mut wallet);
    assert!(wallet
        .managed_signing_key_for_account(&wallet.store.accounts[0])
        .is_err());
    assert!(!wallet
        .export_managed_recovery_key(OWNER, &account.account_id)
        .is_ok());
    create(&mut wallet, true);
}

#[test]
fn revoked_key_cannot_replace_unreadable_active_legacy_proof() {
    let dir = tempfile::tempdir().unwrap();
    let mut wallet = init_provider(dir.path());
    create(&mut wallet, true);
    let revoked = create(&mut wallet, true);
    assert!(wallet.revoke_account(OWNER, &revoked.account_id).is_ok());
    wallet.store.recovery_check = None;
    wallet.store.managed_wallets[0].ciphertext.clear();
    wallet.save().unwrap();
    assert!(wallet.init(json!({"base_path":dir.path()})).is_ok());
    assert_code(wallet.unlock("42".repeat(32).into()), "wallet_locked");
    assert!(wallet.storage_key.is_none());
}

#[test]
fn revoking_unlocked_legacy_account_persists_recovery_check() {
    let dir = tempfile::tempdir().unwrap();
    let mut wallet = init_provider(dir.path());
    let account = create(&mut wallet, true);
    wallet.store.recovery_check = None;
    wallet.save().unwrap();
    let mut wallet = init_provider(dir.path());
    assert!(wallet.revoke_account(OWNER, &account.account_id).is_ok());
    assert!(wallet.init(json!({"base_path":dir.path()})).is_ok());
    assert!(wallet.store.recovery_check.is_some());
    assert_code(wallet.unlock("ff".repeat(32).into()), "wallet_locked");
    unlock_fixture(&mut wallet);
}

#[test]
fn pipe_limits_lines_and_recovers_at_next_newline() {
    use std::io::Read;
    let status = r#"{"op":"status"}"#;
    let lines = format!(
        "{}{status}\n{}{{\"op\":\"shutdown\"}}\n{status}",
        " ".repeat(1_048_576 - status.len()),
        " ".repeat(1_048_577)
    );
    let mut input = lines.as_bytes();
    let mut replies = Vec::new();
    serve(
        |buf| input.read(buf),
        |response| {
            replies.push(response);
            Ok(())
        },
    )
    .unwrap();
    assert!(replies.remove(0).is_ok());
    assert_code(replies.remove(0), "request_too_large");
    assert!(replies.remove(0).is_ok());
}

#[test]
fn drained_oversized_line_is_wiped_before_the_next_line() {
    use std::io::Read;
    super::super::DRAINED_LINE_CLEARED.with(|flag| flag.set(None));
    let status = r#"{"op":"status"}"#;
    let mut input = vec![b' '; 1_048_577];
    input.extend(b"SECRET-KEY\n");
    input.extend(status.as_bytes());
    input.push(b'\n');
    let mut input = input.as_slice();
    let mut replies = Vec::new();
    serve(
        |buf| input.read(buf),
        |response| {
            replies.push(response);
            Ok(())
        },
    )
    .unwrap();
    assert_eq!(
        super::super::DRAINED_LINE_CLEARED.with(|flag| flag.get()),
        Some(true)
    );
    assert_code(replies.remove(0), "request_too_large");
    assert!(replies.remove(0).is_ok());
}

#[test]
fn export_set_wipes_temporary_keys_on_drop() {
    let dir = tempfile::tempdir().unwrap();
    let mut wallet = init_provider(dir.path());
    create(&mut wallet, true);
    create(&mut wallet, true);
    WIPED_KEYS.set(0);
    let response = wallet.export_managed_recovery_set(OWNER);
    assert!(response.is_ok());
    assert_eq!(WIPED_KEYS.get(), 2);
}

#[test]
fn contract_export_wipes_result_before_returning_encoded_key() {
    let dir = tempfile::tempdir().unwrap();
    let mut wallet = init_provider(dir.path());
    let account = create(&mut wallet, true);
    let request = wallet_request(
        &wallet_context(OWNER, "wallet"),
        WalletProviderOperationV2::ExportManagedRecoveryKey {
            account_id: account.account_id,
        },
    );
    WIPED_KEYS.set(0);
    let Response::Ok { data: Some(data) } = decode_and_handle_outer(
        &mut wallet,
        json!({
            "op":"wallet_contract", "request":request, "_runtime_invocation":runtime_invocation_envelope()
        }),
    ) else {
        panic!("contract export")
    };
    assert_eq!(
        data["result"]["data"]["private_key_hex"]
            .as_str()
            .unwrap()
            .len(),
        64
    );
    assert_eq!(WIPED_KEYS.get(), 1);
}

#[test]
fn contract_import_wipes_decoded_single_and_batch_keys_on_drop() {
    let dir = tempfile::tempdir().unwrap();
    let mut wallet = init_provider(dir.path());
    create(&mut wallet, true);
    let Response::Ok {
        data: Some(mut data),
    } = wallet.export_managed_recovery_set(OWNER)
    else {
        panic!("set")
    };
    let recovery_set: ManagedRecoverySetV1 = serde_json::from_value(data.0.take()).unwrap();
    for operation in [
        WalletProviderOperationV2::ImportManagedRecoveryKey {
            recovery_key: recovery_set.keys[0].recovery_key.clone(),
            label: None,
        },
        WalletProviderOperationV2::ImportManagedRecoverySet { recovery_set },
    ] {
        let target = tempfile::tempdir().unwrap();
        let mut provider = init_provider(target.path());
        WIPED_KEYS.set(0);
        assert!(invoke_wallet(&mut provider, OWNER, "wallet", operation).is_ok());
        // The outer JSON and the decoded contract each own one key.
        assert_eq!(WIPED_KEYS.get(), 2);
    }
}
