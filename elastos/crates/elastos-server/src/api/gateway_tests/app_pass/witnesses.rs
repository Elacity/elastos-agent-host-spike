use super::*;
use crate::paid_witness::tests::{address_of, wallet_key, wallet_sign};

/// A paid app with witnesses, offered to a Home whose wallet has the pass.
async fn shop() -> Shop {
    let mut shop = Shop::open().await;
    let witnesses = [1u8, 2, 3].map(|seed| {
        json!({"key": elastos_identity::derive_did(&[seed; 32]).1,
            "address": format!("https://w{seed}.example")})
    });
    let access = json!({"chain": "base-mainnet", "contract": LISTING_LEDGER, "item_id": "7",
        "witnesses": witnesses});
    let offer = shop.publisher.publish_for("witnessed-notes", access, OPENS);
    shop.notice = shop.publisher.sign(offer);
    shop.chain().has_access = true;
    let address = address_of(&wallet_key(1));
    for account in shop.env.wallet.accounts.lock().await.iter_mut() {
        account["address"] = json!(address);
    }
    shop
}

impl Shop {
    async fn install(&self) -> (StatusCode, Value) {
        self.call(&self.env.token, "install", json!(self.notice))
            .await
    }

    async fn asked(&self) -> Vec<Value> {
        let all = self.env.wallet.approvals.lock().await;
        all.iter()
            .filter(|one| one["intent"] == "browser_personal_sign")
            .cloned()
            .collect()
    }

    /// What the person answers to the newest request in Wallet.
    async fn answer(&self, status: &str, key: u8) {
        let mut all = self.env.wallet.approvals.lock().await;
        let request = all.last_mut().unwrap();
        request["status"] = json!(status);
        if status == "completed" {
            let text = request["payload"]["message"].as_str().unwrap();
            let signature = wallet_sign(&wallet_key(key), text);
            request["signed_result"] = json!({"signature": signature});
        }
    }
}

/// Install, press again, say no, say yes: one request at a time, and the app
/// comes only after the yes of the wallet that holds the pass.
#[tokio::test]
async fn an_app_with_witnesses_asks_the_wallet_once() {
    let shop = shop().await;
    let waits = "Your wallet has to say yes once for this app.";
    let refused = async |why: &str| {
        let (status, answer) = shop.install().await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{why}: {answer}");
        let told = answer["message"].as_str().unwrap_or_default();
        assert!(told.starts_with(waits), "{why}: {answer}");
    };

    // Looking at the app and its price asks nobody for a signature.
    assert_eq!(shop.look().await, json!({"state": "held"}));
    assert!(shop.asked().await.is_empty());

    refused("the first press").await;
    let asked = shop.asked().await;
    assert_eq!(asked.len(), 1);
    let (request, home) = (&asked[0], shop.env._dir.path());
    let did = elastos_identity::load_existing_did(home).unwrap().1;
    let text = request["payload"]["message"].as_str().unwrap();
    let begins = format!(
        "Open the paid item base-mainnet:{}:7 in the Home {did} until ",
        LISTING_LEDGER.to_lowercase()
    );
    assert!(text.starts_with(&begins), "{text}");
    assert!(text.contains("moves no money"), "{text}");
    // Wallet refuses a text with a line break or another control character.
    assert!(!text.chars().any(char::is_control), "{text}");
    assert_eq!(request["requested_by_actor"], "home");
    // The person finds it on Wallet's page, with the whole text.
    let shown = shop.waiting_in_wallet().await;
    assert_eq!(shown["request_id"], request["request_id"]);
    assert_eq!(shown["reason"], "Open an app that you paid for");

    // Two windows, and a third press: the same request.
    let _ = tokio::join!(shop.install(), shop.install());
    refused("while the request waits").await;
    assert_eq!(shop.asked().await.len(), 1);

    // A no is a no. Pressing again asks again.
    shop.answer("rejected", 1).await;
    refused("after a no").await;
    assert_eq!(shop.asked().await.len(), 2);

    // The yes of another key opens nothing and does not stay in the way.
    shop.answer("completed", 2).await;
    refused("a yes of somebody else").await;
    refused("after a yes of somebody else").await;
    assert_eq!(shop.asked().await.len(), 3);

    shop.answer("completed", 1).await;
    let (status, installed) = shop.install().await;
    assert_eq!(status, StatusCode::OK, "{installed}");
    assert_eq!(installed["active_cid"], shop.notice.bundle_cid());
    assert_eq!(shop.asked().await.len(), 3);
    assert_eq!(shop.env.wallet_transaction_requests().await, 0);
}

/// Wallet cannot be asked: that is not a no, and nothing is promised.
#[tokio::test]
async fn a_wallet_that_cannot_be_asked_is_not_a_no() {
    let shop = shop().await;
    // The account goes while the request is on its way.
    for account in shop.env.wallet.accounts.lock().await.iter_mut() {
        account["account_id"] = json!("");
    }
    let (_, answer) = shop.install().await;
    let told = answer["message"].as_str().unwrap_or_default();
    assert!(
        told.starts_with("Home could not check your pass right now."),
        "{answer}"
    );
    assert!(shop.asked().await.is_empty());
}
