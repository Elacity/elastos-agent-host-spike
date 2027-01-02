//! What Home says after an import is what happened: how many Wallet keys are here,
//! what stayed in a kit of a later version, and that a Profile did not come back.
use super::recovery_kit_roundtrip::{creator_records, seed_creator_records};
use super::*;
use crate::api::recovery_kit_password::password_protected_full_recovery_bundle;

const PASSWORD: &str = "fixture kit password";
const LATER: &str = "A later version of Home made this Recovery Kit, and this version cannot check its keys safely. Update Home first.";

fn wallet_key(number: u8, chain: &str) -> Value {
    let address = format!("0x{}", hex::encode([number; 20]));
    json!({
        "schema": "elastos.wallet.recovery-key/v1",
        "account_id": format!("wallet:{chain}:{address}"),
        "chain_namespace": chain,
        "address": address,
        "secret_type": "secp256k1_private_key_hex",
        "private_key_hex": hex::encode([number; 32]),
    })
}

fn plain(kit: &Value) -> Value {
    json!({ "bundle": kit })
}

fn locked(kit: &Value) -> Value {
    let package = password_protected_full_recovery_bundle(kit, PASSWORD).unwrap();
    json!({ "package": package, "password": PASSWORD })
}

/// `file` is what the page sends of the chosen file.
async fn import(home: &HomeWithKit, mut file: Value) -> (StatusCode, Value) {
    file["schema"] = json!("elastos.full-recovery-bundle.import.request/v1");
    file["principal_id"] = json!(home.authority.principal_id);
    file["localhost_root"] = json!(home.root);
    file["reassign_to_current_principal"] = json!(false);
    let token = &home.authority.system_token;
    json_of(post_full_recovery_bundle_import(&home.app, home.dir.path(), token, file, None).await)
        .await
}

fn put(kit: &mut Value, part: &str, name: &str, value: Value) {
    kit.pointer_mut(part).unwrap()[name] = value;
}

/// Whoever comes from 2.0.2 was told to save a kit there first. Both files that 2.0.2
/// itself wrote bring that person back into a new Home of this version, whole.
#[cfg(unix)]
#[tokio::test]
async fn a_kit_of_2_0_2_opens_a_new_home() {
    let made: Value = serde_json::from_str(include_str!(
        "../../../../tests/fixtures/kits-of-2.0.2.json"
    ))
    .unwrap();
    let kit = &made["without_a_password"];
    let key = &kit["wallet_recovery_keys"][0];
    let person = &kit["people_identity"]["profile_authority_bundle"]["signed_profile"]["payload"];
    assert_eq!(person["display_name"], "Person of 2.0.2");
    for file in [
        plain(kit),
        json!({ "package": made["with_a_password"], "password": made["password"] }),
    ] {
        let dir = tempfile::tempdir().unwrap();
        std::fs::set_permissions(
            dir.path(),
            std::os::unix::fs::PermissionsExt::from_mode(0o700),
        )
        .unwrap();
        let (state, wallet) = wallet_test_state_with_observer(dir.path()).await;
        let app = gateway_router(state);
        let new_owner = passkey_authority_with_name(dir.path(), Some("New computer"));
        crate::auth::archive_custody::unlock_fixture(dir.path());
        let here =
            crate::auth::load_principal_for_proof_binding(dir.path(), &new_owner.proof_binding_id)
                .unwrap();
        let mut request = file;
        request["schema"] = json!("elastos.full-recovery-bundle.import.request/v1");
        request["principal_id"] = json!(here.principal_id);
        request["localhost_root"] = json!(here.localhost_root);
        request["reassign_to_current_principal"] = json!(true);
        let answer = post_full_recovery_bundle_import(
            &app,
            dir.path(),
            &new_owner.system_token,
            request,
            None,
        );
        let (status, body) = json_of(answer.await).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["principal_id"], kit["principal_id"], "{body}");
        assert_eq!(body["localhost_root"], kit["localhost_root"], "{body}");
        assert_eq!(body["runtime_audit"]["status"], "complete", "{body}");
        assert!(body.get("left_in_kit").is_none(), "{body}");

        assert_eq!(
            body["people_identity_restore"]["status"], "restored",
            "{body}"
        );
        let profile = crate::collaboration_profile_authority::load_profile_authority(
            dir.path(),
            kit["principal_id"].as_str().unwrap(),
            kit["localhost_root"].as_str().unwrap(),
        )
        .unwrap()
        .expect("the Profile of 2.0.2");
        assert_eq!(profile.document().profile_did, person["profile_did"]);
        assert_eq!(profile.document().display_name, "Person of 2.0.2");

        assert_eq!(body["wallet_restore"]["status"], "complete", "{body}");
        assert_eq!(body["wallet_restore"]["imported_count"], 1, "{body}");
        let asked = json!(*wallet.requests.lock().await).to_string();
        for part in ["address", "private_key_hex"] {
            assert!(
                asked.contains(key[part].as_str().unwrap()),
                "Wallet got the {part} of 2.0.2"
            );
        }
    }
}

/// The person has a kit of a later version. What this version knows comes back and
/// is checked as always. The rest is named, and the kit is to be kept.
#[tokio::test]
async fn a_kit_of_a_later_version_gives_the_rest_and_names_what_stays() {
    let home = HomeWithKit::new(true).await;
    let dir = home.dir.path();
    let profile = home.profile();
    let data_kit = serde_json::from_value(home.kit["data_kit"].clone()).unwrap();
    let mut whole = home.kit.clone();
    whole["creator_recovery_wraps"] = json!(seed_creator_records(dir, &data_kit, 1));
    whole["wallet_recovery_keys"] = json!([wallet_key(1, "eip155:20")]);
    let wraps = creator_records(dir);
    let stored = || {
        let names = std::fs::read_dir(&wraps).unwrap();
        (names.map(|name| name.unwrap().file_name())).collect::<std::collections::BTreeSet<_>>()
    };
    let records = stored();
    let seed = json!({ "seed": "AAAA" });
    let solana = json!([wallet_key(1, "eip155:20"), wallet_key(2, "solana:mainnet")]);
    let contacts = json!({ "schema": "elastos.people.contact-store/v2", "rows": [1] });
    for (part, name, value, words) in [
        ("", "of_tomorrow", seed.clone(), "of tomorrow"),
        ("/data_kit", "creator_scope", seed.clone(), "creator scope"),
        (
            "/creator_recovery_wraps/0",
            "title_key",
            seed.clone(),
            "title key",
        ),
        (
            "/people_identity",
            "agents_of_tomorrow",
            seed.clone(),
            "agents of tomorrow",
        ),
        (
            "/people_identity",
            "contact_store_state",
            contacts,
            "contact store state",
        ),
        (
            "/wallet_recovery_keys/0",
            "derivation_path",
            seed,
            "derivation path",
        ),
        ("", "wallet_recovery_keys", solana, "wallet recovery keys"),
    ] {
        let mut kit = whole.clone();
        put(&mut kit, part, name, value);
        for file in [plain(&kit), locked(&kit)] {
            std::fs::remove_file(home.profile_path()).unwrap();
            std::fs::remove_dir_all(&wraps).unwrap();
            let (status, body) = import(&home, file).await;
            assert_eq!(status, StatusCode::OK, "{part}/{name}: {body}");
            let left = body["left_in_kit"].as_str().unwrap_or_default();
            assert!(
                left.starts_with("Not everything in this Recovery Kit came back."),
                "{part}/{name}: {body}"
            );
            assert!(left.contains("Keep this kit"), "{left}");
            assert!(
                left.ends_with(&format!(" In the file it is called \"{words}\".")),
                "{left}"
            );
            assert_eq!(
                body["wallet_restore"]["status"], "complete",
                "{part}/{name}: {body}"
            );
            assert_eq!(
                body["wallet_restore"]["expected_count"], 1,
                "{part}/{name}: {body}"
            );
            assert_eq!(
                body["people_identity_restore"]["status"], "restored",
                "{part}/{name}: {body}"
            );
            assert_eq!(home.profile(), profile, "{part}/{name}");
            assert_eq!(stored(), records, "{part}/{name}");
        }
    }
    // The same kit without anything new leaves nothing to say.
    for file in [plain(&whole), locked(&whole)] {
        let (status, body) = import(&home, file).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(body.get("left_in_kit").is_none(), "{body}");
    }
}

/// What this version cannot check is refused before anything changes, with the
/// reason. The password was right, so nothing is said about it.
#[tokio::test]
async fn a_kit_that_cannot_be_checked_names_the_later_version_and_changes_nothing() {
    kits_that_cannot_be_checked(HomeWithKit::new(true).await).await;
}

/// The same when the keys of this Home are in a process of their own, which opens
/// the kit.
#[cfg(all(unix, feature = "passphrase-unlock"))]
#[tokio::test]
async fn the_key_keeper_names_a_kit_of_a_later_version_too() {
    let home = HomeWithKit::new(true).await;
    let _kept = crate::key_keeper::tests::keep(home.dir.path());
    kits_that_cannot_be_checked(home).await;
}

async fn kits_that_cannot_be_checked(home: HomeWithKit) {
    std::fs::remove_file(home.profile_path()).unwrap();
    let changed = |part: &str, name: &str, value: Value| {
        let mut kit = home.kit.clone();
        put(&mut kit, part, name, value);
        kit
    };
    let mut files = vec![
        plain(&changed(
            "",
            "schema",
            json!("elastos.full-recovery-bundle/v2"),
        )),
        plain(&changed(
            "/data_kit",
            "schema",
            json!("elastos.recovery-kit/v2"),
        )),
    ];
    for kit in [
        changed("/data_kit/crypto", "cipher", json!("aes-512-gcm")),
        changed("/data_kit/crypto", "second_cipher", json!("aes-512-gcm")),
    ] {
        files.push(plain(&kit));
    }
    for (part, name, value) in [
        (
            "/package",
            "schema",
            "elastos.full-recovery-bundle.package/v2",
        ),
        ("/package/protection", "cipher", "aes-512-gcm"),
        ("/package/protection", "kdf", "argon3"),
    ] {
        let mut file = locked(&home.kit);
        put(&mut file, part, name, json!(value));
        files.push(file);
    }
    // A later kit can say in another place whose it is.
    let mut nameless = [
        plain(&changed(
            "",
            "schema",
            json!("elastos.full-recovery-bundle/v2"),
        )),
        locked(&home.kit),
    ];
    nameless[1]["package"]["protection"]["kdf"] = json!("argon3");
    for (mut file, part) in nameless.into_iter().zip(["bundle", "package"]) {
        file[part].as_object_mut().unwrap().remove("principal_id");
        files.push(file);
    }
    // The sign-in page takes only a kit with a Profile, and this Profile is a later one.
    let person = "/people_identity/profile_authority_bundle";
    let mut profile = plain(&changed(
        person,
        "schema",
        json!("elastos.profile-authority-bundle/v3"),
    ));
    profile["require_profile"] = json!(true);
    files.push(profile);
    // A later version may take more time over the same password.
    let mut slower = locked(&home.kit);
    put(
        &mut slower,
        "/package/protection",
        "kdf_params",
        json!("m=65536,t=3,p=1,len=32"),
    );
    put(
        &mut slower,
        "/package/protection",
        "nonce",
        json!("AAAAAAAAAAAAAAAA"),
    );
    files.push(slower);
    for (index, file) in files.into_iter().enumerate() {
        let (status, body) = import(&home, file.clone()).await;
        assert_eq!(
            (status, body),
            (StatusCode::UNPROCESSABLE_ENTITY, json!(LATER))
        );
        assert!(!home.profile_path().exists());
        // The sign-in page asks before it makes the new passkey, and hears the same.
        // Only two such questions can stand open here.
        if index % 7 != 0 {
            continue;
        }
        let (request, _) =
            owner_recovery_requests(&home.app, home.dir.path(), &file, b"later").await;
        let (status, body) = json_of(home.app.clone().oneshot(request).await.unwrap()).await;
        assert_eq!(
            (status, body),
            (StatusCode::UNPROCESSABLE_ENTITY, json!(LATER))
        );
        assert!(!home.profile_path().exists());
    }
}

/// Everything that goes between Home and its Wallet, as Home reads it.
#[cfg(all(unix, feature = "passphrase-unlock"))]
struct WalletAsSeen {
    wallet: Arc<elastos_runtime::provider::ProviderBridge>,
    seen: std::sync::Mutex<String>,
}

#[cfg(all(unix, feature = "passphrase-unlock"))]
#[async_trait::async_trait]
impl Provider for WalletAsSeen {
    async fn handle(&self, _: ResourceRequest) -> Result<ResourceResponse, ProviderError> {
        Err(ProviderError::Provider("raw only".into()))
    }

    fn schemes(&self) -> Vec<&'static str> {
        vec!["wallet"]
    }

    fn name(&self) -> &'static str {
        "wallet-as-seen"
    }

    async fn send_raw(&self, request: &Value) -> Result<Value, ProviderError> {
        let answer = self.wallet.send_raw(request).await;
        let answer = answer.map_err(|error| ProviderError::Provider(error.to_string()))?;
        *self.seen.lock().unwrap() += &format!("{request}\n{answer}\n");
        Ok(answer)
    }
}

/// The keys of the Wallet are in the kit that a person saves, and Wallet has them again
/// after an import. The process of the pages only passes on words for them.
#[cfg(all(unix, feature = "passphrase-unlock"))]
#[tokio::test]
async fn home_does_not_read_the_wallet_keys_of_a_kit_behind_the_key_keeper() {
    use crate::key_keeper::{helper_of, tests as keeper, Helper};
    let mut home = HomeWithKit::new(false).await;
    let dir = home.dir.path();
    let _kept = keeper::keep(dir);
    let wallet = Arc::new(WalletAsSeen {
        wallet: helper_of(dir, Helper::Wallet).unwrap().unwrap(),
        seen: Default::default(),
    });
    crate::deliver_unlocked_home_key(dir, &wallet.wallet)
        .await
        .unwrap();
    home.app = gateway_router(wallet_test_state_with_shared_provider(dir, wallet.clone()).await);
    let passkey = &home.authority.proof_binding_id;
    let person = crate::auth::load_principal_for_proof_binding(dir, passkey).unwrap();
    let saved = save_full_recovery_bundle_response(&home.app, dir, &home.authority, &person).await;
    let (status, kit) = json_of(saved).await;
    assert_eq!(status, StatusCode::OK, "{kit}");
    let key = &kit["wallet_recovery_keys"][0];
    assert_eq!(key["account_id"], keeper::ACCOUNT);
    assert!(key["private_key_hex"] == keeper::COIN, "the kit has no key");
    for file in [plain(&kit), locked(&kit)] {
        let (status, body) = import(&home, file).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["wallet_restore"]["status"], "complete", "{body}");
    }
    let seen = wallet.seen.lock().unwrap();
    for asked in ["export", "import"] {
        assert!(seen.contains(&format!("\"{asked}_managed_recovery_set\"")));
    }
    assert!(
        !seen.contains(keeper::COIN),
        "Home read a key of the Wallet"
    );
}

/// An unknown part opens no way around a check.
#[tokio::test]
async fn an_unknown_part_makes_no_check_of_a_kit_looser() {
    let home = HomeWithKit::new(true).await;
    let data_kit = serde_json::from_value(home.kit["data_kit"].clone()).unwrap();
    let mut whole = home.kit.clone();
    whole["creator_recovery_wraps"] = json!(seed_creator_records(home.dir.path(), &data_kit, 2));
    for part in ["/data_kit", "/creator_recovery_wraps/0", "/people_identity"] {
        put(&mut whole, part, "of_tomorrow", json!(1));
    }
    std::fs::remove_file(home.profile_path()).unwrap();
    let nonce = "AAAAAAAAAAAAAAAA";
    let mint = whole["creator_recovery_wraps"][1]["mint_id"].clone();
    for (part, name, value) in [
        (
            "/data_kit",
            "principal_id",
            json!("person:local:somebody-else"),
        ),
        ("/data_kit", "nonce", json!(nonce)),
        ("/data_kit", "data_key_id", json!("pdek:another")),
        ("/data_kit", "encrypted_root_descriptor", json!("AAAA")),
        ("/creator_recovery_wraps/0", "mint_id", mint),
        (
            "/creator_recovery_wraps/0",
            "canonical_creator_recovery_wrap",
            json!("AAAA"),
        ),
        ("/creator_recovery_wraps/0", "mint_id", Value::Null),
    ] {
        let mut kit = whole.clone();
        put(&mut kit, part, name, value);
        let (status, body) = import(&home, plain(&kit)).await;
        assert!(!status.is_success(), "{part}/{name}: {body}");
        assert_ne!(body, json!(LATER), "{part}/{name}");
        assert!(!home.profile_path().exists(), "{part}/{name}");
    }
    let mut wrong = locked(&whole);
    wrong["password"] = json!("another password");
    let (status, body) = import(&home, wrong).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(
        body,
        json!("invalid full recovery bundle password or ciphertext")
    );
}

/// The kit itself was saved without a part. This version does not know its name, but
/// that a part is missing is no secret.
#[tokio::test]
async fn a_kit_saved_without_a_part_of_tomorrow_is_not_called_complete() {
    let home = HomeWithKit::new(false).await;
    assert_eq!(kit_answers(&home.app, &home.authority).await, kit_ready());
    let mut kit = home.kit.clone();
    kit["included"]["left_out"] = json!(["keys_of_tomorrow"]);
    let (status, body) = import(&home, plain(&kit)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let whole_kit = "download_complete_recovery_kit";
    let with_profile = "download_recovery_kit_with_profile";
    let (readiness, actions) = kit_answers(&home.app, &home.authority).await;
    assert_eq!(readiness["reason"], "recovery_kit_outdated", "{readiness}");
    assert_eq!(actions, [whole_kit, with_profile]);

    // Home could not write down what the kit lacks, and cannot read what it noted before.
    // It still asks for a new one, and for a whole one.
    let signed_in = home.dir.path().join("ElastOS/System/Auth");
    let is_note = |name: &str| name.starts_with("recovery-kit-note-");
    let mut files = std::fs::read_dir(signed_in).unwrap().map(Result::unwrap);
    let note = files.find(|file| is_note(file.file_name().to_str().unwrap()));
    let note = note.unwrap().path();
    std::fs::remove_file(&note).unwrap();
    std::fs::create_dir(&note).unwrap();
    let (status, body) = import(&home, plain(&kit)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (readiness, actions) = kit_answers(&home.app, &home.authority).await;
    assert_eq!(readiness["reason"], "recovery_kit_outdated", "{readiness}");
    assert_eq!(actions, [whole_kit, with_profile]);
}

/// The owner lost every passkey, and their kit is of a later version. Their Profile is
/// on this Home, so the kit needs none for them to come in again.
#[tokio::test]
async fn an_owner_comes_in_again_with_a_kit_whose_profile_is_a_later_one() {
    let home = HomeWithKit::new(true).await;
    let dir = home.dir.path();
    let passkey = &home.authority.proof_binding_id;
    store_owner_passkey(
        dir,
        &crate::auth::load_principal_for_proof_binding(dir, passkey).unwrap(),
    );
    let profile = home.profile();
    let person = "/people_identity/profile_authority_bundle";
    let mut kit = home.kit.clone();
    put(
        &mut kit,
        person,
        "schema",
        json!("elastos.profile-authority-bundle/v3"),
    );
    // A Profile that is only damaged is no later one, and changes nothing.
    let mut damaged = home.kit.clone();
    let signed = format!("{person}/signed_profile");
    put(&mut damaged, &signed, "signature", json!("00".repeat(64)));
    for (file, answer) in [
        (locked(&damaged), StatusCode::FORBIDDEN),
        (locked(&kit), StatusCode::OK),
    ] {
        let mut file = file;
        file["require_profile"] = json!(false);
        let (request, _) = owner_recovery_requests(&home.app, dir, &file, b"new passkey").await;
        let (status, body) = json_of(home.app.clone().oneshot(request).await.unwrap()).await;
        assert_eq!(status, answer, "{body}");
        assert_eq!(home.profile(), profile);
        if answer != StatusCode::OK {
            continue;
        }
        assert_eq!(body["principal_id"], home.authority.principal_id);
        // The page brings in the same kit at once, as this passkey.
        file["schema"] = json!("elastos.full-recovery-bundle.import.request/v1");
        file["principal_id"] = json!(home.authority.principal_id);
        file["localhost_root"] = json!(home.root);
        file["reassign_to_current_principal"] = json!(true);
        let token = body["system_token"].as_str().unwrap();
        let answer = post_full_recovery_bundle_import(&home.app, dir, token, file, None).await;
        let (status, body) = json_of(answer).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let people = &body["people_identity_restore"];
        assert_eq!(people["status"], "absent", "{body}");
        assert_eq!(body["wallet_restore"]["status"], "complete", "{body}");
        let left = body["left_in_kit"].as_str().unwrap_or_default();
        assert!(
            left.ends_with("it is called \"people identity\"."),
            "{body}"
        );
        assert_eq!(home.profile(), profile);
        assert_eq!(home.contact_count(), 1);
    }
}

#[derive(Clone)]
enum Answer {
    Real,
    Silent,
    ClosedDoor,
    Refused(&'static str),
    Says(Value),
}

/// Wallet answers the import and the question which accounts are here as told.
struct WalletThatSays {
    wallet: MockWalletProvider,
    import: std::sync::Mutex<Answer>,
    list: std::sync::Mutex<Answer>,
    /// What happens in another window while Wallet is asked to import.
    meanwhile: std::sync::Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

#[async_trait::async_trait]
impl Provider for WalletThatSays {
    async fn handle(&self, request: ResourceRequest) -> Result<ResourceResponse, ProviderError> {
        self.wallet.handle(request).await
    }

    fn schemes(&self) -> Vec<&'static str> {
        self.wallet.schemes()
    }

    fn name(&self) -> &'static str {
        "wallet-that-says"
    }

    async fn send_raw(&self, request: &Value) -> Result<Value, ProviderError> {
        let bytes = serde_json::to_vec(&request["request"]).unwrap();
        let Ok(asked) = WalletProviderRequestV2::decode_at(&bytes, now_ts()) else {
            return self.wallet.send_raw(request).await;
        };
        let answer = match asked.operation.kind() {
            WalletOperationKind::ImportManagedRecoverySet => {
                if let Some(act) = self.meanwhile.lock().unwrap().take() {
                    act();
                }
                self.import.lock().unwrap().clone()
            }
            WalletOperationKind::ListAccounts => self.list.lock().unwrap().clone(),
            _ => Answer::Real,
        };
        let result = match answer {
            Answer::Real => return self.wallet.send_raw(request).await,
            Answer::Silent => return Err(ProviderError::Provider("no answer".into())),
            Answer::ClosedDoor => {
                return Ok(json!({ "status": "error", "code": "wallet_locked" }));
            }
            Answer::Refused(code) => WalletResultV2::Error {
                code: code.into(),
                message: "Wallet did not do it".into(),
            },
            Answer::Says(data) => WalletResultV2::Ok { data },
        };
        let data = WalletProviderResponseV2::for_request(&asked, result);
        Ok(json!({ "status": "ok", "data": data }))
    }
}

/// Wallet did not take the kit's keys, but some of them were here already. The answer
/// counts what is here, and does not count when Wallet cannot be asked.
#[tokio::test]
async fn an_import_counts_the_wallet_keys_that_are_here() {
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    let owner = passkey_authority_with_profile(dir, "Alex");
    let principal =
        crate::auth::load_principal_for_proof_binding(dir, &owner.proof_binding_id).unwrap();
    let wallet = Arc::new(WalletThatSays {
        wallet: MockWalletProvider::default(),
        import: std::sync::Mutex::new(Answer::Refused("storage_error")),
        list: std::sync::Mutex::new(Answer::Real),
        meanwhile: Default::default(),
    });
    let app = gateway_router(wallet_test_state_with_shared_provider(dir, wallet.clone()).await);
    let mut kit = create_and_export_raw_full_recovery_bundle(&app, dir, &owner, &principal).await;
    let only = kit["wallet_recovery_keys"][0].clone();
    let import = |keys: Value, id: &str| {
        kit["wallet_recovery_keys"] = keys;
        kit["bundle_id"] = json!(id);
        let kit = kit.clone();
        let (app, owner, principal) = (&app, &owner, &principal);
        async move {
            let (status, body) = import_raw_full_recovery_bundle(
                app,
                dir,
                &owner.system_token,
                &principal.principal_id,
                &principal.localhost_root,
                &kit,
                false,
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{body}");
            body["wallet_restore"].clone()
        }
    };
    let three = json!([
        only.clone(),
        wallet_key(2, "eip155:20"),
        wallet_key(3, "eip155:20")
    ]);
    let mut import = import;
    let some = import(three.clone(), "bundle:some").await;
    assert_eq!(
        some,
        json!({"status": "incomplete", "expected_count": 3, "imported_count": 1,
            "reason_code": "wallet_provider_rejected"})
    );
    // Every key of the kit is here, so nothing is missing and nothing waits.
    let all = import(json!([only]), "bundle:all").await;
    assert_eq!(
        all,
        json!({"status": "complete", "expected_count": 1, "imported_count": 1, "reason_code": "none"})
    );
    // No answer is not the answer "none".
    *wallet.list.lock().unwrap() = Answer::Silent;
    let unknown = import(three, "bundle:unknown").await;
    assert_eq!(unknown["status"], "incomplete", "{unknown}");
    assert_eq!(unknown["count_unknown"], true, "{unknown}");
}

/// Every answer that Wallet can give. Only one that names each key of the kit as open
/// here ends a recovery. After any other it is not finished, and Home goes on saying so.
#[tokio::test]
async fn no_answer_of_wallet_but_the_keys_themselves_ends_a_recovery() {
    let home = HomeWithKit::new(false).await;
    let dir = home.dir.path();
    let wallet = Arc::new(WalletThatSays {
        wallet: MockWalletProvider::default(),
        import: std::sync::Mutex::new(Answer::Real),
        list: std::sync::Mutex::new(Answer::Real),
        meanwhile: Default::default(),
    });
    let mut state = wallet_test_state_with_shared_provider(dir, wallet.clone()).await;
    let mut home = HomeWithKit {
        app: gateway_router(state.clone()),
        ..home
    };
    let dir = home.dir.path().to_path_buf();
    let keys = [wallet_key(1, "eip155:20"), wallet_key(2, "eip155:20")];
    let id = |key: usize| keys[key]["account_id"].clone();
    let mut kit = home.kit.clone();
    kit["wallet_recovery_keys"] = json!(keys);
    let account =
        |key: usize, status: &str| json!({ "account_id": id(key), "signing_status": status });
    let open = "managed_key_available";
    let accounts = |accounts: Value| Answer::Says(json!({ "accounts": accounts }));
    let imported = |count: usize, accounts: Value| {
        Answer::Says(json!({ "imported": true, "account_count": count, "accounts": accounts }))
    };
    let closed = accounts(json!([
        account(0, "wallet_locked"),
        account(1, "wallet_locked")
    ]));
    let finished = || {
        let audit = crate::auth::load_auth_state(&dir).unwrap().audit;
        let imported = "auth.full_recovery_bundle.imported";
        (audit.iter().filter(|event| event.event_type == imported)).count()
    };
    let ask = |app: axum::Router, kit: Value, import: Answer, list: Answer| {
        *wallet.import.lock().unwrap() = import;
        *wallet.list.lock().unwrap() = list;
        let (dir, authority, root) = (&dir, &home.authority, &home.root);
        async move {
            let (status, body) = import_raw_full_recovery_bundle(
                &app,
                dir,
                &authority.system_token,
                &authority.principal_id,
                root,
                &kit,
                false,
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{body}");
            let (readiness, actions) = kit_answers(&app, authority).await;
            let waits = actions.contains(&"finish_recovery_import".to_owned());
            assert_eq!(readiness["reason"] == "recovery_unfinished", waits);
            (body["wallet_restore"].clone(), waits)
        }
    };
    let missing = |here: usize, reason: &str| json!({ "status": "incomplete", "expected_count": 2, "imported_count": here, "reason_code": reason });
    let unseen = |reason: &str| {
        let mut unseen = missing(0, reason);
        unseen["count_unknown"] = json!(true);
        unseen
    };

    // What Wallet can say to the import, while it cannot look at its keys.
    let (gone, strange, refused, locked) = (
        "wallet_provider_unavailable",
        "wallet_provider_invalid_response",
        "wallet_provider_rejected",
        "wallet_locked",
    );
    let one = account(0, open);
    // Wallet names what it imported without saying if the key opens.
    let came = |key: usize| json!({ "account_id": id(key), "label": "Spending" });
    let another = json!({ "account_id": "wallet:another" });
    let not_done = Answer::Says(json!({
        "imported": false, "account_count": 2, "accounts": [came(0), came(1)],
    }));
    for (row, (import, reason)) in [
        (Answer::Silent, gone),
        (Answer::ClosedDoor, locked),
        (Answer::Refused("wallet_locked"), locked),
        (Answer::Refused("storage_error"), refused),
        (Answer::Refused("invalid_request"), refused),
        (Answer::Refused("invalid_response"), refused),
        (Answer::Says(json!({})), strange),
        (not_done, strange),
        (imported(1, json!([came(0)])), strange),
        (imported(2, json!([came(0)])), strange),
        (imported(2, json!([came(0), came(0)])), strange),
        (imported(2, json!([came(0), another])), strange),
        (imported(2, json!([came(0), {}])), strange),
    ]
    .into_iter()
    .enumerate()
    {
        let answer = ask(home.app.clone(), kit.clone(), import, closed.clone()).await;
        assert_eq!(answer, (unseen(reason), true), "import answer {row}");
    }

    // What it can say about the keys that are here, after it did not take them.
    for (row, (list, said)) in [
        (Answer::Silent, unseen(refused)),
        (Answer::ClosedDoor, unseen(refused)),
        (Answer::Refused("wallet_locked"), unseen(refused)),
        (Answer::Refused("storage_error"), unseen(refused)),
        (Answer::Says(json!({})), unseen(refused)),
        (
            accounts(json!([one, account(1, "wallet_locked")])),
            unseen(refused),
        ),
        (accounts(json!([])), missing(0, refused)),
        (
            accounts(json!([
                account(0, "managed_key_missing"),
                account(1, "managed_key_unavailable")
            ])),
            missing(0, refused),
        ),
        (
            accounts(json!([
                account(0, "external_connector_available"),
                account(1, "external_connector_required")
            ])),
            missing(0, refused),
        ),
        (
            accounts(json!([{ "account_id": id(0) }, { "account_id": id(1) }])),
            missing(0, refused),
        ),
        (
            accounts(json!([one, account(1, "managed_key_missing")])),
            missing(1, refused),
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let import = Answer::Refused("storage_error");
        let answer = ask(home.app.clone(), kit.clone(), import, list).await;
        assert_eq!(answer, (said, true), "list answer {row}");
    }
    // This Home has no Wallet at all.
    let app = home.app.clone();
    state.provider_registry = None;
    home.app = gateway_router(state);
    let answer = ask(home.app.clone(), kit.clone(), Answer::Real, Answer::Real).await;
    assert_eq!(answer, (unseen(gone), true));
    assert_eq!(finished(), 0);
    home.app = app;

    // Another kit without keys is whole, and the first one still waits.
    let mut empty = kit.clone();
    empty["wallet_recovery_keys"] = json!([]);
    empty["bundle_id"] = json!("bundle:without-keys");
    let whole = |count: usize| json!({ "status": "complete", "expected_count": count, "imported_count": count, "reason_code": "none" });
    let answer = ask(home.app.clone(), empty, Answer::ClosedDoor, closed.clone()).await;
    assert_eq!(answer, (whole(0), true));

    // The keys themselves end it, however Home hears of them.
    let both = json!([one, account(1, open)]);
    let refused = Answer::Refused("storage_error");
    let answer = ask(home.app.clone(), kit.clone(), refused, accounts(both)).await;
    assert_eq!(answer, (whole(2), false));
    assert_eq!(finished(), 2);

    // The record of that end is not repeated while Wallet cannot look at its keys.
    let answer = ask(home.app.clone(), kit.clone(), Answer::ClosedDoor, closed).await;
    assert_eq!(answer, (unseen(locked), true));
    // What it imported is enough, also when it says nothing more.
    let both = imported(2, json!([came(0), came(1)]));
    let answer = ask(home.app.clone(), kit, both, Answer::Silent).await;
    assert_eq!(answer, (whole(2), false));
}

/// The Profile in the kit cannot be used, and this Home has none. Nothing calls that
/// a finished recovery or a first setup, also not later, until a Profile is here.
#[tokio::test]
async fn a_profile_that_did_not_come_back_stays_a_missing_profile() {
    let home = HomeWithKit::new(true).await;
    let mut good = home.kit.clone();
    good["wallet_recovery_keys"] = json!([wallet_key(1, "eip155:20")]);
    let mut damaged = good.clone();
    let signed = "/people_identity/profile_authority_bundle/signed_profile";
    put(&mut damaged, signed, "signature", json!("00".repeat(64)));
    let wallet = home.dir.path().join("ElastOS/SystemServices/Wallet");
    std::fs::create_dir_all(&wallet).unwrap();
    let key = json!({
        "principal_id": home.authority.principal_id,
        "account_id": good["wallet_recovery_keys"][0]["account_id"],
        "created_at": now_ts(),
    });
    let state = json!({ "managed_wallets": [key] }).to_string();
    std::fs::write(wallet.join("wallet-state.json"), state).unwrap();
    // With a good Profile here, the refused one takes nothing away.
    let before = home.profile();
    let (_, body) = import(&home, plain(&damaged)).await;
    let people = &body["people_identity_restore"];
    assert_eq!(
        people["reason"],
        "the Profile in this Recovery Kit cannot be used"
    );
    let (_, actions) = kit_answers(&home.app, &home.authority).await;
    assert_eq!(actions, ["download_recovery_kit_with_profile"]);
    assert_eq!(home.profile(), before);

    std::fs::remove_file(home.profile_path()).unwrap();
    // Wallet does not answer either. Then both are still to come.
    let silent = Arc::new(RejectingFullRecoveryWalletProvider);
    let silent = wallet_test_state_with_shared_provider(home.dir.path(), silent).await;
    let mut home = HomeWithKit {
        app: gateway_router(silent),
        ..home
    };
    let (_, body) = import(&home, plain(&damaged)).await;
    assert_eq!(body["wallet_restore"]["status"], "incomplete", "{body}");
    let (_, actions) = kit_answers(&home.app, &home.authority).await;
    assert_eq!(
        actions,
        ["finish_recovery_import", "recover_profile_from_kit"]
    );
    home.app = gateway_router(wallet_test_state(home.dir.path()).await);
    let (_, body) = import(&home, plain(&damaged)).await;
    assert_eq!(body["wallet_restore"]["status"], "complete", "{body}");
    let (_, actions) = kit_answers(&home.app, &home.authority).await;
    assert_eq!(actions, ["recover_profile_from_kit"]);
    // An older kit without a Profile does not bring it either.
    let mut nameless = good.clone();
    nameless.as_object_mut().unwrap().remove("people_identity");
    let (_, body) = import(&home, plain(&nameless)).await;
    assert_eq!(
        body["people_identity_restore"]["status"], "absent",
        "{body}"
    );
    let (_, actions) = kit_answers(&home.app, &home.authority).await;
    assert_eq!(actions, ["recover_profile_from_kit"]);
    // A whole kit of the same account ends it.
    let (_, body) = import(&home, plain(&good)).await;
    assert_eq!(
        body["people_identity_restore"]["status"], "restored",
        "{body}"
    );
    assert_eq!(kit_answers(&home.app, &home.authority).await, kit_ready());
    assert_eq!(home.profile(), before);
}

/// Two windows of System. One asked for a first Profile, then the other took a kit in
/// and the recovery is not finished. The first press makes no Profile, whatever its
/// window still shows, and the kit without a name can be saved all the same.
#[cfg(unix)]
#[tokio::test]
async fn no_new_profile_is_made_while_a_recovery_is_not_finished() {
    let home = HomeWithKit::new(false).await;
    let dir = home.dir.path();
    std::fs::remove_file(home.profile_path()).unwrap();
    let mut kit = home.kit.clone();
    kit["wallet_recovery_keys"] = json!([wallet_key(1, "eip155:20")]);
    kit.as_object_mut().unwrap().remove("people_identity");
    let silent = Arc::new(RejectingFullRecoveryWalletProvider);
    let silent = wallet_test_state_with_shared_provider(dir, silent).await;
    let mut home = HomeWithKit {
        app: gateway_router(silent),
        ..home
    };
    let (_, body) = import(&home, plain(&kit)).await;
    assert_eq!(body["wallet_restore"]["status"], "incomplete", "{body}");
    home.app = gateway_router(wallet_test_state(home.dir.path()).await);

    let person = &home.authority;
    let record =
        crate::auth::load_principal_for_proof_binding(home.dir.path(), &person.proof_binding_id)
            .unwrap();
    let save = |name: Option<&'static str>| {
        let (app, dir, record) = (&home.app, home.dir.path(), &record);
        async move {
            json_of(export_full_recovery_with_name(app, dir, person, record, name, name).await)
                .await
        }
    };
    let (status, said) = save(Some("Another person")).await;
    assert_eq!(status, StatusCode::CONFLICT, "{said}");
    assert_eq!(
        said["error"].as_str().or(said.as_str()),
        Some("Home could not prepare your Recovery Kit: Your recovery is not finished, so Home makes no new Profile. Import the same Recovery Kit again. After that, select Download Recovery Kit again."),
    );
    let state = test_state(home.dir.path());
    let made = crate::api::auth_gateway::initialize_local_profile;
    made(&state, &record, &person.session_id, "Another person").unwrap_err();
    assert!(!home.profile_path().exists());
    let (status, said) = save(None).await;
    assert_eq!(status, StatusCode::OK, "{said}");
    assert!(!home.profile_path().exists());
}

/// A kit without a Wallet account is an import like any other: from its first moment to
/// its last nobody gets a new Profile, and after it nothing waits.
#[cfg(unix)]
#[tokio::test]
async fn an_import_without_wallet_accounts_also_makes_nobody_a_new_profile() {
    let home = HomeWithKit::new(true).await;
    let dir = home.dir.path().to_path_buf();
    let wallet = Arc::new(WalletThatSays {
        wallet: MockWalletProvider::default(),
        import: std::sync::Mutex::new(Answer::Real),
        list: std::sync::Mutex::new(Answer::Real),
        meanwhile: Default::default(),
    });
    let state = wallet_test_state_with_shared_provider(&dir, wallet.clone()).await;
    let home = HomeWithKit {
        app: gateway_router(state),
        ..home
    };
    let person = home.authority.principal_id.clone();
    let refused = {
        let (dir, person) = (dir.clone(), person.clone());
        move || crate::api::recovery_note::refuses_a_new_profile(&dir, &person).is_some()
    };
    let (tell, told) = std::sync::mpsc::channel();
    let look = refused.clone();
    *wallet.meanwhile.lock().unwrap() = Some(Box::new(move || tell.send(look()).unwrap()));
    std::fs::remove_file(home.profile_path()).unwrap();
    let mut kit = home.kit.clone();
    kit["wallet_recovery_keys"] = json!([]);
    let (_, body) = import(&home, plain(&kit)).await;
    assert_eq!(body["wallet_restore"]["status"], "complete", "{body}");
    assert_eq!(told.try_recv(), Ok(true), "the import is under way");
    assert!(!refused(), "the import has ended");
    let (_, actions) = kit_answers(&home.app, &home.authority).await;
    assert!(!actions.contains(&"finish_recovery_import".to_owned()));
}

/// Two windows take a kit in at once. The one with an older kit, which was here already,
/// is done first, and that is not the end of the other one.
#[cfg(unix)]
#[tokio::test]
async fn an_older_kit_does_not_end_the_import_that_still_runs() {
    let home = HomeWithKit::new(true).await;
    let dir = home.dir.path().to_path_buf();
    let wallet = Arc::new(WalletThatSays {
        wallet: MockWalletProvider::default(),
        import: std::sync::Mutex::new(Answer::Real),
        list: std::sync::Mutex::new(Answer::Real),
        meanwhile: Default::default(),
    });
    let state = wallet_test_state_with_shared_provider(&dir, wallet.clone()).await;
    let home = Arc::new(HomeWithKit {
        app: gateway_router(state),
        ..home
    });
    let person = home.authority.principal_id.clone();
    let refused = move || crate::api::recovery_note::refuses_a_new_profile(&dir, &person).is_some();
    let mut kit = home.kit.clone();
    kit["wallet_recovery_keys"] = json!([]);
    let mut older = kit.clone();
    older["bundle_id"] = json!("bundle:older");
    older.as_object_mut().unwrap().remove("people_identity");
    let (_, body) = import(&home, plain(&older)).await;
    assert_eq!(body["wallet_restore"]["status"], "complete", "{body}");
    assert!(!refused());

    let (tell, told) = std::sync::mpsc::channel();
    let (look, window) = (refused.clone(), home.clone());
    *wallet.meanwhile.lock().unwrap() = Some(Box::new(move || {
        let other = std::thread::spawn(move || {
            let runtime = tokio::runtime::Runtime::new().unwrap();
            runtime.block_on(import(&window, plain(&older)))
        });
        let (status, body) = other.join().unwrap();
        tell.send((status, body["status"].clone(), look())).unwrap();
    }));
    let (_, body) = import(&home, plain(&kit)).await;
    assert_eq!(body["wallet_restore"]["status"], "complete", "{body}");
    let (status, older, still) = told.try_recv().unwrap();
    assert_eq!((status, older), (StatusCode::OK, json!("imported")));
    assert!(still, "the import with the Profile still runs");
    assert!(!refused(), "both have ended");
}

/// The contacts in the kit cannot be used. Its Profile is back, and the answer does not
/// say that it is not.
#[tokio::test]
async fn contacts_that_cannot_be_used_do_not_call_the_profile_missing() {
    let home = HomeWithKit::new(true).await;
    let profile = home.profile();
    let mut kit = home.kit.clone();
    put(
        &mut kit,
        "/people_identity/contact_store_state",
        "of_tomorrow",
        json!(1),
    );
    // The sign-in page asks for a whole kit, and hears which part is not.
    let mut file = plain(&kit);
    file["require_profile"] = json!(true);
    let refused =
        json!("Home recovery requires a Recovery Kit with contacts that this Home can use.");
    assert_eq!(
        import(&home, file).await,
        (StatusCode::UNPROCESSABLE_ENTITY, refused)
    );
    let contacts = elastos_common::localhost::rooted_localhost_fs_path(
        home.dir.path(),
        &format!("{}/.AppData/ElastOS/People/contact-state.json", home.root),
    );
    std::fs::remove_file(contacts.unwrap()).unwrap();
    std::fs::remove_file(home.profile_path()).unwrap();
    let (status, body) = import(&home, plain(&kit)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let people = &body["people_identity_restore"];
    assert_eq!(people["status"], "incomplete", "{body}");
    assert_eq!(
        people["reason"],
        "the contacts in this Recovery Kit cannot be used. Your Profile is back"
    );
    assert_eq!(home.profile(), profile);
    let (_, actions) = kit_answers(&home.app, &home.authority).await;
    assert_eq!(actions, ["download_recovery_kit_with_profile"]);
}

/// The kit comes to another computer, and its contacts do not: they cannot be used, or
/// Home could not write them. The Profile knows this computer all the same, or Home and
/// People would not open.
#[tokio::test]
async fn a_profile_without_its_contacts_opens_the_home_it_came_to() {
    let old = HomeWithKit::new(true).await;
    for usable in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let here = passkey_authority_with_name(dir.path(), Some("replacement"));
        #[cfg(unix)]
        crate::auth::archive_custody::unlock_fixture(dir.path());
        let (key, device) = elastos_identity::load_or_create_did(dir.path()).unwrap();
        assert!(!old.profile().authorizes_endpoint(&device));
        let (trusted, _) = elastos_runtime::signature::generate_keypair();
        let network = super::super::home_system::configured_discovery_network_profile_for_test(
            &trusted,
            super::super::remote_model::NETWORK,
        );
        let mut state = wallet_test_state(dir.path()).await;
        state.collaboration_discovery_service = Some(
            crate::collaboration_discovery_runtime::CollaborationDiscoveryService::new(
                ed25519_dalek::SigningKey::from_bytes(&key.to_bytes()),
                network,
                Arc::new(ProviderRegistry::new()),
            )
            .await
            .unwrap(),
        );
        let app = gateway_router(state);
        // An older kit brought the account, so its folder is here.
        let mut kit = old.kit.clone();
        kit.as_object_mut().unwrap().remove("people_identity");
        kit["bundle_id"] = json!("bundle:older");
        let root =
            crate::auth::load_principal_for_proof_binding(dir.path(), &here.proof_binding_id)
                .unwrap()
                .localhost_root;
        let (status, body) = import_raw_full_recovery_bundle(
            &app,
            dir.path(),
            &here.system_token,
            &here.principal_id,
            &root,
            &kit,
            true,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let text = |name: &str| body[name].as_str().unwrap().to_owned();
        let home = HomeWithKit {
            app,
            authority: TestPasskeyAuthority {
                principal_id: old.authority.principal_id.clone(),
                home_token: text("home_token"),
                system_token: text("system_token"),
                ..here
            },
            root: old.root.clone(),
            kit: old.kit.clone(),
            dir,
        };
        let contacts = elastos_common::localhost::rooted_localhost_fs_path(
            home.dir.path(),
            &format!("{}/.AppData/ElastOS/People/contact-state.json", home.root),
        )
        .unwrap();
        let mut kit = home.kit.clone();
        if usable {
            std::fs::create_dir_all(&contacts).unwrap();
        } else {
            let state = "/people_identity/contact_store_state";
            put(&mut kit, state, "of_tomorrow", json!(1));
        }
        let (status, body) = import(&home, plain(&kit)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let people = &body["people_identity_restore"];
        assert_eq!(people["status"], "incomplete", "{body}");
        let refused = "the contacts in this Recovery Kit cannot be used. Your Profile is back";
        assert_eq!(people["reason"] == refused, !usable, "{body}");
        assert!(home.profile().authorizes_endpoint(&device), "{usable}");
        if usable {
            // The second try finds room, and the kit's contacts are not lost.
            std::fs::remove_dir_all(contacts.parent().unwrap()).unwrap();
            let (_, body) = import(&home, plain(&kit)).await;
            let people = &body["people_identity_restore"];
            assert_eq!(people["status"], "restored", "{body}");
            assert_eq!(home.contact_count(), 1);
        }
        // This asks for the summary, which opens the contacts beside the Profile.
        let (_, actions) = kit_answers(&home.app, &home.authority).await;
        assert!(!actions.contains(&"recover_profile_from_kit".to_owned()));
    }
}
