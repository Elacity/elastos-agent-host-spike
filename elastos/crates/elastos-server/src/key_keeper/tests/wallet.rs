//! Wallet through the keeper: a stand-in for its program runs in the keeper's own
//! process, and the test asks it the way Home does.

use std::sync::Arc;

use elastos_runtime::provider::ProviderBridge;
use elastos_wallet_contract::{
    ManagedRecoveryKeyEntryV1, ManagedRecoverySetV1, WalletProviderOperationV2 as Operation,
    WalletProviderRequestV2, WalletProviderResponseV2, WalletResultV2, WALLET_BUS_OPERATION,
};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader};

/// Runtime writes it beside each question.
const MARK: &str = "_runtime_invocation";

/// The one key in the stand-in.
fn coin() -> String {
    "1f".repeat(32)
}

fn now() -> u64 {
    crate::auth::now_ts()
}

/// Opens with its key, closes, and answers the two questions about a Kit. "end"
/// stops it, as a fault of the real one would.
pub(super) fn stand_in() -> Arc<ProviderBridge> {
    let (home, own) = tokio::io::duplex(64 * 1024);
    let (read, write) = tokio::io::split(home);
    tokio::spawn(async move {
        let (read, mut write) = tokio::io::split(own);
        let mut lines = BufReader::new(read).lines();
        let mut open = false;
        while let Ok(Some(line)) = lines.next_line().await {
            let asked: Value = serde_json::from_str(&line).unwrap();
            let answer = match asked["op"].as_str().unwrap() {
                "end" => return,
                // The answer is given, and then it ends: nobody has noticed yet.
                "end quietly" => {
                    let _ = write.write_all(b"{\"status\":\"ok\"}\n").await;
                    return;
                }
                "unlock" => {
                    open = asked["storage_key_hex"].as_str().map(str::len) == Some(64);
                    json!({"status": if open { "ok" } else { "error" }})
                }
                "lock" => {
                    open = false;
                    json!({"status": "ok"})
                }
                WALLET_BUS_OPERATION if !open => {
                    json!({"status": "error", "code": "wallet_locked", "message": "closed"})
                }
                // The real one takes no question without the mark of Runtime.
                WALLET_BUS_OPERATION if asked[MARK].is_null() => {
                    json!({"status": "error", "message": "missing field"})
                }
                // A whole Home asks with a mark of its own, for its own account.
                WALLET_BUS_OPERATION if asked[MARK] != 7 => super::with_a_kit(&asked["request"]),
                WALLET_BUS_OPERATION => about_a_kit(&asked["request"]),
                "shutdown" => json!({"status": "ok"}),
                _ if !open => json!({"status": "error", "code": "wallet_locked"}),
                _ => json!({"status": "ok"}),
            };
            let answer = format!("{answer}\n");
            write.write_all(answer.as_bytes()).await.unwrap();
        }
    });
    Arc::new(ProviderBridge::from_io(BufReader::new(read), write))
}

fn about_a_kit(request: &Value) -> Value {
    let request = match WalletProviderRequestV2::decode_value_at(request, now()) {
        Ok(request) => request,
        Err(error) => return json!({"status": "error", "message": error.to_string()}),
    };
    let data = match &request.operation {
        Operation::ExportManagedRecoverySet {} => serde_json::to_value(set(&coin())).unwrap(),
        Operation::ImportManagedRecoverySet { recovery_set } => {
            json!({"imported": recovery_set == &set(&coin())})
        }
        _ => json!({}),
    };
    let result = WalletResultV2::Ok { data };
    json!({"status": "ok", "data": WalletProviderResponseV2::for_request(&request, result)})
}

fn set(key: &str) -> ManagedRecoverySetV1 {
    ManagedRecoverySetV1::new(vec![ManagedRecoveryKeyEntryV1 {
        account_id: "wallet:test".into(),
        recovery_key: json!({"account_id": "wallet:test", "private_key_hex": key}),
        label: None,
    }])
    .unwrap()
}

#[cfg(feature = "passphrase-unlock")]
mod beside_home {
    use super::super::beside_home::{until, Home, ADA};
    use super::*;
    use crate::home_key_custody::HomeKeyVault;
    use crate::key_keeper::{helper_of, token, Helper};
    use crate::wallet_key_custody::unlock_request_kept;
    use elastos_wallet_contract::VerifiedWalletInvocationContext;

    fn question(operation: Operation) -> WalletProviderRequestV2 {
        let context = VerifiedWalletInvocationContext::new(
            ADA,
            "session:test",
            None,
            "grant:test",
            "system",
            "launch:test",
        )
        .unwrap();
        let id = format!("wallet-request:{}", hex::encode([7u8; 16]));
        WalletProviderRequestV2::new(&context, id, now(), now() + 60, operation).unwrap()
    }

    async fn ask(wallet: &ProviderBridge, operation: Operation) -> Value {
        let request = question(operation);
        let asked = json!({"op": WALLET_BUS_OPERATION, "request": &request, MARK: 7});
        let answer = wallet.send_raw(&asked).await.unwrap();
        if answer["status"] != "ok" {
            return answer;
        }
        // Home takes only an answer to the question that it asked itself.
        let bytes = serde_json::to_vec(&answer["data"]).unwrap();
        let given = WalletProviderResponseV2::decode_for_request(&bytes, &request).unwrap();
        match given.result {
            WalletResultV2::Ok { data } => data,
            WalletResultV2::Error { message, .. } => panic!("{message}"),
        }
    }

    async fn is_open(wallet: &ProviderBridge) -> bool {
        let answer = ask(wallet, Operation::ExportManagedRecoverySet {}).await;
        assert!(answer["keys"].is_array() || answer["code"] == "wallet_locked");
        answer["keys"].is_array()
    }

    async fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> T {
        tokio::task::spawn_blocking(work).await.unwrap()
    }

    async fn wallet_of(home: &Arc<Home>) -> Arc<ProviderBridge> {
        let (home, runtime) = (Arc::clone(home), tokio::runtime::Handle::current());
        blocking(move || {
            let _entered = runtime.enter();
            helper_of(home.dir(), Helper::Wallet).unwrap().unwrap()
        })
        .await
    }

    /// As an unlock of Home does it.
    async fn open(home: &Arc<Home>, wallet: &ProviderBridge) {
        let home = Arc::clone(home);
        let key = blocking(move || {
            home.unlock();
            home.keeper().wallet_key_now().unwrap().unwrap()
        })
        .await;
        let answer = wallet.send_raw(&unlock_request_kept(&key)).await.unwrap();
        assert_eq!(answer["status"], "ok");
        assert!(is_open(wallet).await);
    }

    async fn close(wallet: &ProviderBridge) {
        let answer = wallet.send_raw(&json!({"op": "lock"})).await.unwrap();
        assert_eq!(answer["status"], "ok");
    }

    async fn end(wallet: &ProviderBridge) {
        assert!(wallet.send_raw(&json!({"op": "end"})).await.is_err());
    }

    async fn kill_keeper(home: &Arc<Home>) {
        let home = Arc::clone(home);
        blocking(move || {
            let first = home.keeper().process().unwrap();
            // SAFETY: the keeper is a child of this test.
            assert_eq!(unsafe { libc::kill(first as i32, libc::SIGKILL) }, 0);
            until("nobody took the place of the keeper", || {
                home.keeper().process().is_some_and(|now| now != first)
            });
            until("the Home stayed open without its keys", || {
                !HomeKeyVault::is_unlocked(home.dir())
            });
        })
        .await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn wallet_is_there_again_after_it_or_its_keeper_ended() {
        let home = Arc::new(blocking(Home::kept).await);
        let wallet = wallet_of(&home).await;
        assert!(!is_open(&wallet).await);
        open(&home, &wallet).await;

        // Wallet alone ends: only that question has no answer.
        end(&wallet).await;
        assert!(is_open(&wallet).await, "the open Home closed its Wallet");
        // The owner's lock is the first question after its end, and it holds.
        end(&wallet).await;
        close(&wallet).await;
        assert!(!is_open(&wallet).await, "Wallet opened after the lock");
        // Also when the lock is what finds out about the end.
        open(&home, &wallet).await;
        let quietly = json!({"op": "end quietly"});
        assert_eq!(wallet.send_raw(&quietly).await.unwrap()["status"], "ok");
        close(&wallet).await;
        assert!(!is_open(&wallet).await, "Wallet opened after the lock");

        // The keeper ends. The lock after that is confirmed, nothing opens by itself,
        // and the owner opens Home and Wallet again.
        // More than twice within seconds, and Home lets the keeper rest.
        for locks in [true, false] {
            open(&home, &wallet).await;
            kill_keeper(&home).await;
            if locks {
                close(&wallet).await;
            }
            assert!(!is_open(&wallet).await, "a locked Home opened Wallet");
        }
        open(&home, &wallet).await;
    }

    /// Nobody locks such a Home, so nobody would open its Wallet again either.
    #[tokio::test(flavor = "multi_thread")]
    async fn wallet_of_a_home_without_a_passphrase_opens_by_itself() {
        let home = blocking(|| {
            let mut home = Home::without_passphrase();
            home.old_wallet_key();
            home.keep();
            home
        });
        let home = Arc::new(home.await);
        let wallet = wallet_of(&home).await;
        let asked = Arc::clone(&home);
        let key = blocking(move || asked.keeper().existing_wallet_key().unwrap().unwrap()).await;
        let answer = wallet.send_raw(&unlock_request_kept(&key)).await.unwrap();
        assert_eq!(answer["status"], "ok");
        kill_keeper(&home).await;
        assert!(is_open(&wallet).await);
        end(&wallet).await;
        assert!(is_open(&wallet).await);
    }

    /// The keys of Wallet go into a person's Kit and out of it again, and Home has
    /// only words for them.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_keys_of_wallet_in_a_kit_are_only_named_to_home() {
        let home = Arc::new(blocking(Home::kept).await);
        let wallet = wallet_of(&home).await;
        open(&home, &wallet).await;
        let taken = ask(&wallet, Operation::ExportManagedRecoverySet {}).await;
        assert!(!taken.to_string().contains(&coin()), "Home has the key");
        let word = taken["keys"][0]["recovery_key"]["private_key_hex"]
            .as_str()
            .unwrap()
            .to_owned();
        assert!(token::is_kind(&word, token::Kind::Coin));

        let bring = |key: &str| Operation::ImportManagedRecoverySet {
            recovery_set: set(key),
        };
        let known = json!({"imported": true});
        assert_eq!(ask(&wallet, bring(&word)).await, known);
        // A Kit without a password comes from the page as it is.
        assert_eq!(ask(&wallet, bring(&coin())).await, known);
        // A word that somebody made up is no key.
        let refused = ask(&wallet, bring(&format!("{word}A"))).await;
        assert_eq!(refused["code"], "key_refused");

        let asked = Arc::clone(&home);
        blocking(move || {
            use crate::auth;
            const PASSWORD: Option<&str> = Some("a password");
            let root = auth::principal_localhost_root(ADA);
            let kit = auth::new_recovery_kit(asked.dir(), ADA, &root, 5).unwrap();
            let record = json!({
                "schema": "elastos.full-recovery-bundle/v1",
                "bundle_id": "bundle:test", "principal_id": ADA, "localhost_root": root,
                "data_kit": kit, "created_at": 5,
                "wallet_recovery_keys": [{"account_id": "wallet:test", "private_key_hex": word}],
            });
            let saved = auth::hand_over(asked.dir(), ADA, record.into(), PASSWORD).unwrap();
            let (back, _) = auth::take_back(asked.dir(), None, Some(&saved), PASSWORD).unwrap();
            assert!(!back.to_string().contains(&coin()), "Home has the key");
            // The person has it.
            use crate::api::auth_gateway::opened_from_person;
            let (own, _) = opened_from_person(None, Some(&saved), PASSWORD).unwrap();
            assert_eq!(own["wallet_recovery_keys"][0]["private_key_hex"], coin());
        })
        .await;
    }
}
