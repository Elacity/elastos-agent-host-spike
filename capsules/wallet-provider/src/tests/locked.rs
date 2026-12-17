use super::support::*;
use super::*;
use std::fs;

const OWNER: &str = "person:local:owner";

fn create(wallet: &mut WalletProvider, create_new: bool) -> LinkedAccount {
    assert!(wallet
        .create_managed_account(CreateManagedAccountInput {
            principal_id: OWNER.into(),
            chain_namespace: "eip155:20".into(),
            label: None,
            create_new,
        })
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
            recovery_key,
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
fn locked_account_reports_wallet_locked() {
    let (_dir, wallet, _) = locked();
    let Response::Ok { data: Some(data) } = wallet.accounts(OWNER, false) else {
        panic!("list")
    };
    assert_eq!(data["accounts"][0]["signing_status"], "wallet_locked");
    assert_eq!(data["accounts"][0]["signing_available"], false);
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
            recovery_key: Value::Null,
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
fn canonical_store_owns_reads_and_writes() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("ElastOS/SystemServices/Wallet");
    fs::create_dir_all(&root).unwrap();
    let other = root.join("wallet-store.json");
    fs::write(&other, b"unrelated").unwrap();
    let mut wallet = init_provider(dir.path());
    let account = create(&mut wallet, true);
    assert!(root.join("wallet-state.json").is_file());
    assert_eq!(fs::read(other).unwrap(), b"unrelated");
    assert!(init_provider(dir.path())
        .managed_signing_key_for_account(&account)
        .is_ok());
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
