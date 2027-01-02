//! The clock of a computer can be put back, and without a battery it says 1970. What
//! Home says about a Recovery Kit hangs on what is in the kit and on the order in which
//! the kits were made. The tests set the clock that Home reads for a kit.

use super::*;

struct Saved<'a> {
    app: &'a axum::Router,
    dir: &'a std::path::Path,
    authority: &'a TestPasskeyAuthority,
    principal: &'a crate::auth::PrincipalRecord,
}

impl Saved<'_> {
    /// Home gives the kit out, and the person says that they have it.
    async fn save(&self, app: &axum::Router, more: Value) -> Value {
        let kit = export_kit_with(app, self.dir, self.authority, self.principal, more).await;
        let (status, kit) = json_of(kit).await;
        assert_eq!(status, StatusCode::OK, "{kit}");
        self.have(&kit).await;
        kit
    }

    async fn have(&self, kit: &Value) {
        let token = &self.authority.system_token;
        let said = have_recovery_kit_file(self.app, token, &kit["bundle_id"]).await;
        assert_eq!(said.0, StatusCode::OK, "{}", said.1);
    }

    async fn answers(&self) -> (Value, Vec<String>) {
        kit_answers(self.app, self.authority).await
    }

    /// The keys that Wallet has here, by account, and when each was made.
    fn wallet_has(&self, keys: &[(&str, u64)]) {
        let wallet = self.dir.join("ElastOS/SystemServices/Wallet");
        std::fs::create_dir_all(&wallet).unwrap();
        let keys: Vec<Value> = (keys.iter())
            .map(|(account, made)| {
                json!({
                    "principal_id": self.principal.principal_id,
                    "account_id": account,
                    "created_at": made,
                })
            })
            .collect();
        let state = json!({ "managed_wallets": keys }).to_string();
        std::fs::write(wallet.join("wallet-state.json"), state).unwrap();
    }

    fn protector(&self) -> elastos_runtime::auth::PrincipalRootProtectorV1 {
        let (id, root) = (&self.principal.principal_id, &self.principal.localhost_root);
        crate::auth::load_principal_root_protection(self.dir, id, root)
            .unwrap()
            .unwrap()
            .protectors
            .remove(0)
    }

    /// The note as an earlier Home wrote it: without the accounts in the kit.
    fn note_of_an_earlier_home(&self) {
        let folder = crate::auth::auth_state_path(self.dir).unwrap();
        let mut notes = 0;
        for entry in std::fs::read_dir(folder.parent().unwrap()).unwrap() {
            let path = entry.unwrap().path();
            let name = path.file_name().unwrap().to_str().unwrap();
            if !name.starts_with("recovery-kit-note-") {
                continue;
            }
            let mut note: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
            assert!(note.as_object_mut().unwrap().remove("saved").is_some());
            std::fs::write(&path, note.to_string()).unwrap();
            notes += 1;
        }
        assert_eq!(notes, 1);
    }
}

fn person_of(home: &HomeWithKit) -> crate::auth::PrincipalRecord {
    let proof = &home.authority.proof_binding_id;
    crate::auth::load_principal_for_proof_binding(home.dir.path(), proof).unwrap()
}

/// A whole kit is saved, the clock is put back, and the next kit is without the Wallet
/// keys. Home says so. The whole kit after it is the current one, though all of them say
/// the same second, and no word for an earlier file changes that.
#[tokio::test]
async fn a_kit_without_a_part_is_noted_after_the_clock_was_put_back() {
    let home = HomeWithKit::new(true).await;
    let (dir, principal) = (home.dir.path(), person_of(&home));
    let person = Saved {
        app: &home.app,
        dir,
        authority: &home.authority,
        principal: &principal,
    };
    assert_eq!(person.answers().await, kit_ready());
    let whole = person.protector().profile_coverage.unwrap().exported_at;
    let closed = Arc::new(RejectingFullRecoveryWalletProvider);
    let closed = gateway_router(wallet_test_state_with_shared_provider(dir, closed).await);

    let _clock = crate::test_clock::arm(whole - 30, whole - 30);
    let without_keys = json!({"leave_out": ["wallet_keys"]});
    let poorer = person.save(&closed, without_keys).await;
    assert_eq!(poorer["created_at"], whole - 30, "the clock was put back");
    assert_eq!(poorer["included"]["left_out"], json!(["wallet_keys"]));
    let (readiness, actions) = person.answers().await;
    assert_eq!(readiness["reason"], "recovery_kit_outdated", "{readiness}");
    assert_eq!(actions, ["download_complete_recovery_kit"]);

    person.save(&home.app, json!({})).await;
    assert_eq!(person.answers().await, kit_ready());
    for earlier in [&poorer, &home.kit] {
        person.have(earlier).await;
        assert_eq!(person.answers().await, kit_ready());
    }
}

/// The clock says 1970 from the first start on, or since the battery is empty. The kit
/// has the Wallet key, so it is ready, and the account can be left for another one.
#[tokio::test]
async fn a_kit_is_ready_on_a_computer_whose_clock_says_1970() {
    for from_the_start in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path();
        let authority = passkey_authority_with_name(dir, Some("alex"));
        elastos_identity::load_or_create_did(dir).unwrap();
        crate::auth::archive_custody::unlock_fixture(dir);
        let principal =
            crate::auth::load_principal_for_proof_binding(dir, &authority.proof_binding_id)
                .unwrap();
        let app = gateway_router(wallet_test_state(dir).await);
        let person = Saved {
            app: &app,
            dir,
            authority: &authority,
            principal: &principal,
        };
        let mut _clock = from_the_start.then(|| crate::test_clock::arm(0, 0));
        let first =
            create_and_export_raw_full_recovery_bundle(&app, dir, &authority, &principal).await;
        assert_eq!(person.protector().created_at == 0, from_the_start);
        _clock = Some(crate::test_clock::arm(0, 0));

        let account = first["wallet_recovery_keys"][0]["account_id"].as_str();
        let account = account.unwrap();
        person.wallet_has(&[(account, 0)]);
        // Also for somebody who has no Profile yet.
        person.have(&first).await;
        assert_eq!(person.answers().await, kit_ready(), "{from_the_start}");
        let named = json!({"profile_display_name": "Alex"});
        person.save(&app, named).await;
        assert!(person.protector().profile_coverage.is_some());
        assert_eq!(person.answers().await, kit_ready(), "{from_the_start}");
        // An address made since is not in the kit.
        person.wallet_has(&[(account, 0), ("account:made-since", 0)]);
        assert_eq!(person.answers().await, kit_lacks_a_wallet_key());
    }
}

/// An address made after the kit is not in it, also when the clock was put back before
/// it was made. The same after an import, whose kit is then the current one.
#[tokio::test]
async fn an_address_made_after_the_clock_was_put_back_is_not_in_the_kit() {
    let home = HomeWithKit::new(false).await;
    let principal = person_of(&home);
    let person = Saved {
        app: &home.app,
        dir: home.dir.path(),
        authority: &home.authority,
        principal: &principal,
    };
    let saved = person.protector().profile_coverage.unwrap().exported_at;
    let made_since = [("account:made-since", saved - 100)];
    person.wallet_has(&made_since);
    assert_eq!(person.answers().await, kit_lacks_a_wallet_key());

    // A note of an earlier Home has only the time, and nothing shows that the clock was
    // not put back. Home asks for one new kit, also for an address from before the last one.
    person.note_of_an_earlier_home();
    for made in [saved - 100, saved, saved + 1] {
        person.wallet_has(&[("account:one", made)]);
        assert_eq!(person.answers().await, kit_has_no_list(), "{made}");
    }

    person.wallet_has(&[]);
    home.recover(false).await;
    assert_eq!(person.answers().await, kit_ready());
    // That kit has no address, so Home still has no list of any.
    person.wallet_has(&made_since);
    assert_eq!(person.answers().await, kit_has_no_list());
}

/// A whole kit that is imported is the current one, whatever the clock says: now, or
/// when the kit was saved.
#[tokio::test]
async fn an_imported_kit_is_the_current_one_whatever_the_clock_says() {
    let mut home = HomeWithKit::new(false).await;
    let principal = person_of(&home);
    let made = {
        let _clock = crate::test_clock::arm(0, 0);
        home.recover(false).await;
        assert_eq!(kit_answers(&home.app, &home.authority).await, kit_ready());
        // Saved on a computer whose clock was put back behind the first kit.
        let (app, dir) = (&home.app, home.dir.path());
        let kit = export_kit_with(app, dir, &home.authority, &principal, json!({})).await;
        json_of(kit).await.1
    };
    assert_eq!(made["created_at"], 0);
    assert!(made["data_kit"]["created_at"].as_u64().unwrap() > 0);
    home.kit = made;
    home.recover(false).await;
    assert_eq!(kit_answers(&home.app, &home.authority).await, kit_ready());
}

/// A kit is made, and then an earlier, whole kit is imported. The word for the one made
/// before that import takes nothing away from what came back.
#[tokio::test]
async fn a_word_for_a_kit_from_before_an_import_changes_nothing() {
    let home = HomeWithKit::new(false).await;
    let (dir, principal) = (home.dir.path(), person_of(&home));
    let person = Saved {
        app: &home.app,
        dir,
        authority: &home.authority,
        principal: &principal,
    };
    let closed = Arc::new(RejectingFullRecoveryWalletProvider);
    let closed = gateway_router(wallet_test_state_with_shared_provider(dir, closed).await);
    let without_keys = json!({"leave_out": ["wallet_keys"]});
    let poorer = export_kit_with(&closed, dir, &home.authority, &principal, without_keys).await;
    let (status, poorer) = json_of(poorer).await;
    assert_eq!(status, StatusCode::OK, "{poorer}");
    home.recover(false).await;
    assert_eq!(person.answers().await, kit_ready());
    person.have(&poorer).await;
    assert_eq!(person.answers().await, kit_ready());
}

/// The same for somebody who has no Profile yet.
#[tokio::test]
async fn a_word_from_before_an_import_changes_nothing_without_a_profile() {
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    let authority = passkey_authority_with_name(dir, Some("alex"));
    crate::auth::archive_custody::unlock_fixture(dir);
    let principal =
        crate::auth::load_principal_for_proof_binding(dir, &authority.proof_binding_id).unwrap();
    let app = gateway_router(wallet_test_state(dir).await);
    let person = Saved {
        app: &app,
        dir,
        authority: &authority,
        principal: &principal,
    };
    let whole = create_and_export_raw_full_recovery_bundle(&app, dir, &authority, &principal).await;
    assert!(whole.get("people_identity").is_none());
    person.have(&whole).await;
    let account = whole["wallet_recovery_keys"][0]["account_id"].as_str();
    person.wallet_has(&[(account.unwrap(), 1)]);
    let closed = Arc::new(RejectingFullRecoveryWalletProvider);
    let closed = gateway_router(wallet_test_state_with_shared_provider(dir, closed).await);
    let without_keys = json!({"leave_out": ["wallet_keys"]});
    let poorer = export_kit_with(&closed, dir, &authority, &principal, without_keys).await;
    let (status, poorer) = json_of(poorer).await;
    assert_eq!(status, StatusCode::OK, "{poorer}");

    let (status, body) = import_raw_full_recovery_bundle(
        &app,
        dir,
        &authority.system_token,
        &principal.principal_id,
        &principal.localhost_root,
        &whole,
        false,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(person.answers().await, kit_ready());
    person.have(&poorer).await;
    assert_eq!(person.answers().await, kit_ready());
    // A kit made after the import counts again.
    person
        .save(&closed, json!({"leave_out": ["wallet_keys"]}))
        .await;
    let (readiness, _) = person.answers().await;
    assert_eq!(readiness["reason"], "recovery_kit_outdated", "{readiness}");
}

/// A Wallet that says nothing about its keys until the test lets it go on, and then that
/// it cannot read them.
struct SlowWallet {
    asked: tokio::sync::Notify,
    go_on: tokio::sync::Semaphore,
}

#[async_trait::async_trait]
impl Provider for SlowWallet {
    async fn handle(&self, _: ResourceRequest) -> Result<ResourceResponse, ProviderError> {
        Err(ProviderError::Provider("raw requests only".into()))
    }

    fn schemes(&self) -> Vec<&'static str> {
        vec!["wallet"]
    }

    fn name(&self) -> &'static str {
        "slow-wallet"
    }

    async fn send_raw(&self, _: &Value) -> Result<Value, ProviderError> {
        self.asked.notify_one();
        // Closed when the test goes on.
        let _ = self.go_on.acquire().await;
        Err(ProviderError::Provider("Wallet cannot be read".into()))
    }
}

/// One window makes a kit, and before it is ready another one brings a whole kit back. The
/// kit that was begun first is the earlier one.
#[tokio::test]
async fn a_kit_that_was_begun_before_an_import_is_the_earlier_one() {
    let home = HomeWithKit::new(false).await;
    let (dir, principal) = (home.dir.path(), person_of(&home));
    let person = Saved {
        app: &home.app,
        dir,
        authority: &home.authority,
        principal: &principal,
    };
    let slow = Arc::new(SlowWallet {
        asked: tokio::sync::Notify::new(),
        go_on: tokio::sync::Semaphore::new(0),
    });
    let app = gateway_router(wallet_test_state_with_shared_provider(dir, slow.clone()).await);
    let without_keys = json!({"leave_out": ["wallet_keys"]});
    let (poorer, ()) = tokio::join!(
        export_kit_with(&app, dir, &home.authority, &principal, without_keys),
        async {
            slow.asked.notified().await;
            home.recover(false).await;
            assert_eq!(person.answers().await, kit_ready());
            slow.go_on.close();
        }
    );
    let (status, poorer) = json_of(poorer).await;
    assert_eq!(status, StatusCode::OK, "{poorer}");
    assert_eq!(poorer["included"]["left_out"], json!(["wallet_keys"]));
    person.have(&poorer).await;
    assert_eq!(person.answers().await, kit_ready());
}

/// Two kits, and each has one of the two addresses. Neither brings everything back, so
/// Home asks for one that has both.
#[tokio::test]
async fn two_kits_with_one_address_each_are_no_whole_kit() {
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    let authority = passkey_authority_with_name(dir, Some("alex"));
    crate::auth::archive_custody::unlock_fixture(dir);
    let principal =
        crate::auth::load_principal_for_proof_binding(dir, &authority.proof_binding_id).unwrap();
    let app = gateway_router(wallet_test_state(dir).await);
    let person = Saved {
        app: &app,
        dir,
        authority: &authority,
        principal: &principal,
    };
    let kit = create_and_export_raw_full_recovery_bundle(&app, dir, &authority, &principal).await;
    person.have(&kit).await;
    let first = kit["wallet_recovery_keys"][0].clone();
    let account = first["account_id"].as_str().unwrap();
    person.wallet_has(&[(account, 1)]);
    assert_eq!(person.answers().await, kit_ready());

    // The other kit of this account: its one key is another one.
    let mut other = kit.clone();
    let number = "0x7e5f4552091a69125d5dfcb7b8c2659029395bdf";
    let key = json!({
        "schema": "elastos.wallet.recovery-key/v1",
        "account_id": format!("wallet:eip155:20:{number}"),
        "chain_namespace": "eip155:20",
        "address": number,
        "secret_type": "secp256k1_private_key_hex",
        "private_key_hex": format!("{:064x}", 1),
    });
    other["bundle_id"] = json!("bundle:the-other");
    other["wallet_recovery_keys"] = json!([key]);
    let (status, body) = import_raw_full_recovery_bundle(
        &app,
        dir,
        &authority.system_token,
        &principal.principal_id,
        &principal.localhost_root,
        &other,
        false,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["wallet_restore"]["status"], "complete", "{body}");
    let both = format!("wallet:eip155:20:{number}");
    person.wallet_has(&[(account, 1), (&both, 2)]);
    let (_, actions) = person.answers().await;
    let asked = "download_recovery_kit_with_wallet_keys".to_owned();
    assert!(actions.contains(&asked), "{actions:?}");
    // An earlier Home noted the addresses of an imported kit too. So this one knows that
    // kit, and the person reads that an address is not in it.
    person.note_of_an_earlier_home();
    assert_eq!(person.answers().await.1, [asked]);
    person.save(&app, json!({})).await;
    assert_eq!(person.answers().await, kit_ready());

    // After a note of an earlier Home one new kit is enough.
    person.note_of_an_earlier_home();
    assert_eq!(person.answers().await, kit_has_no_list());
    person.save(&app, json!({})).await;
    assert_eq!(person.answers().await, kit_ready());
}

/// The owner took the key of an address into another wallet and linked that wallet here.
/// Home puts this key into no kit any more, so it asks for none because of it.
#[tokio::test]
async fn an_address_that_another_wallet_has_now_asks_for_no_kit() {
    let home = HomeWithKit::new(false).await;
    let principal = person_of(&home);
    let person = Saved {
        app: &home.app,
        dir: home.dir.path(),
        authority: &home.authority,
        principal: &principal,
    };
    let write = |accounts: Value| {
        let state = json!({
            "managed_wallets": [{
                "principal_id": principal.principal_id,
                "account_id": "account:one",
                "created_at": now_ts() + 9,
            }],
            "accounts": accounts,
        });
        let wallet = person.dir.join("ElastOS/SystemServices/Wallet");
        std::fs::create_dir_all(&wallet).unwrap();
        std::fs::write(wallet.join("wallet-state.json"), state.to_string()).unwrap();
    };
    let row = |proof_type: &str, connector: Option<&str>| {
        json!({
            "principal_id": principal.principal_id,
            "account_id": "account:one",
            "proof_type": proof_type,
            "connector_id": connector,
        })
    };
    let own = row("managed_evm", None);
    let linked = row("evm_personal_sign", Some("wallet-metamask"));
    let mut of_another = linked.clone();
    of_another["principal_id"] = json!("person:local:another");
    for (accounts, asks) in [
        (json!([]), true),
        (json!([own]), true),
        (json!([own, linked]), true),
        (json!([of_another]), true),
        (json!([linked]), false),
    ] {
        write(accounts.clone());
        let expected = if asks {
            kit_lacks_a_wallet_key()
        } else {
            kit_ready()
        };
        assert_eq!(person.answers().await, expected, "{accounts}");
    }
}

/// Two windows speak of two kits at once. The second word waits until the first one is
/// written down.
#[tokio::test]
async fn one_word_for_a_kit_waits_for_the_other() {
    let home = HomeWithKit::new(false).await;
    let principal = person_of(&home);
    let (app, dir) = (&home.app, home.dir.path());
    let kit = export_kit_with(app, dir, &home.authority, &principal, json!({})).await;
    let (status, kit) = json_of(kit).await;
    assert_eq!(status, StatusCode::OK, "{kit}");
    let first = crate::api::auth_gateway::current_kit_changes();
    let (app, token) = (app.clone(), home.authority.system_token.clone());
    let runtime = tokio::runtime::Handle::current();
    let second = std::thread::spawn(move || {
        runtime.block_on(have_recovery_kit_file(&app, &token, &kit["bundle_id"]))
    });
    std::thread::sleep(std::time::Duration::from_millis(500));
    assert!(!second.is_finished());
    drop(first);
    let (status, text) = second.join().unwrap();
    assert_eq!(status, StatusCode::OK, "{text}");
}
