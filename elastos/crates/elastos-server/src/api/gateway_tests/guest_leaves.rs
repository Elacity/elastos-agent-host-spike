//! A guest leaves a Home that is run for visitors. The passkey is the software
//! one of the terminal tests, and every call goes through the real routes.

use super::cli_mint::{admin_post, assertion, post_json, software_person};
use super::*;
use crate::auth::RuntimePrincipalRole as Role;

const STEP_UP: &str = "/api/auth/passkey-step-up";
const LEAVE: &str = "auth.account.remove";
const GUEST: &str = "visit-guest";

struct Visit {
    dir: tempfile::TempDir,
    app: Router,
    owner: TestPasskeyAuthority,
    guest: TestPasskeyAuthority,
}

impl Visit {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        crate::host_trust::seed_for_test(dir.path(), true);
        let owner = software_person(dir.path(), "visit-owner", Role::Admin);
        let guest = software_person(dir.path(), GUEST, Role::Guest);
        let app = gateway_router(test_state(dir.path()));
        Self {
            dir,
            app,
            owner,
            guest,
        }
    }

    async fn begin(
        &self,
        person: &TestPasskeyAuthority,
        operation: &str,
        request: &Value,
    ) -> (StatusCode, String) {
        let body = json!({
            "schema": "elastos.auth.passkey-step-up.begin.request/v1",
            "app_token": person.home_token,
            "operation": operation,
            "request": request,
        });
        let call = admin_post(&format!("{STEP_UP}/begin"), &person.home_token);
        post_json(&self.app, call, body).await
    }

    fn leaving(&self) -> Value {
        json!({
            "proof_binding_id": self.guest.proof_binding_id,
            "account_id": self.guest.principal_id,
            "remove_account": true,
        })
    }
}

fn read(body: &str) -> Value {
    serde_json::from_str(body).unwrap_or_else(|error| panic!("{error}: {body}"))
}

#[tokio::test]
async fn a_guest_of_a_home_for_visitors_removes_their_own_account() {
    let visit = Visit::new();
    let token = &visit.guest.home_token;
    let intent = visit.leaving();
    let (status, body) = visit.begin(&visit.guest, LEAVE, &intent).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let begun = read(&body);
    let challenge = begun["options"]["publicKey"]["challenge"].as_str().unwrap();
    let mut response = assertion(challenge, true);
    response["id"] = json!(GUEST);
    response["rawId"] = json!(GUEST);
    let (status, body) = post_json(
        &visit.app,
        admin_post(&format!("{STEP_UP}/complete"), token),
        json!({
            "schema": "elastos.auth.passkey-step-up.complete.request/v1",
            "ceremony_id": begun["ceremony_id"],
            "response": response,
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let proof = read(&body)["step_up_token"].as_str().unwrap().to_string();
    let remove = format!(
        "/api/auth/passkeys/{}/revoke",
        intent["proof_binding_id"].as_str().unwrap()
    );
    let (status, body) = post_json(
        &visit.app,
        admin_post(&remove, token).header("x-elastos-step-up-token", proof),
        json!({"account_id": intent["account_id"], "remove_account": true}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(read(&body)["status"], "revoked");
    // Nobody can sign in to that account any more, and the owner stays.
    let left: Vec<_> = crate::auth::active_passkey_principals(visit.dir.path())
        .unwrap()
        .into_iter()
        .map(|person| person.principal_id)
        .collect();
    assert_eq!(left, std::slice::from_ref(&visit.owner.principal_id));
    let mut keys = elastos_identity::IdentityStore::new(visit.dir.path()).unwrap();
    keys.load().unwrap();
    let keys = keys.get_credentials();
    assert!(keys.iter().all(|key| key.credential_id != GUEST));
    let (status, body) = visit.begin(&visit.guest, LEAVE, &intent).await;
    assert_ne!(status, StatusCode::OK, "the session ended: {body}");
}

/// The same guest gets no passkey proof for anything else, and may close the
/// question about leaving.
#[tokio::test]
async fn a_guest_of_a_home_for_visitors_proves_a_passkey_only_to_leave() {
    let visit = Visit::new();
    let request = json!({"request_id": "payment", "amount": "1"});
    for operation in [
        "wallet.approve",
        "auth.passkey.remove",
        "auth.account.promote",
        "auth.account.remove.other",
        "system.www.set",
    ] {
        let (status, body) = visit.begin(&visit.guest, operation, &request).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{operation}: {body}");
        let body = read(&body);
        assert_eq!(body["code"], "guest_save_refused", "{operation}");
        assert_eq!(body["message"], "Guests cannot save on this Home.");
    }
    let (status, body) = visit.begin(&visit.owner, "wallet.approve", &request).await;
    assert_eq!(status, StatusCode::OK, "the owner still approves: {body}");
    let (status, body) = visit.begin(&visit.guest, LEAVE, &visit.leaving()).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = post_json(
        &visit.app,
        admin_post(&format!("{STEP_UP}/cancel"), &visit.guest.home_token),
        json!({
            "schema": "elastos.auth.passkey-step-up.cancel.request/v1",
            "ceremony_id": read(&body)["ceremony_id"],
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

/// Home keeps 64 passkey questions open at a time. Visitors get half of them.
#[tokio::test]
async fn visitors_leave_passkey_questions_free_for_the_owner() {
    let visit = Visit::new();
    let intent = visit.leaving();
    for index in 0..32 {
        let (status, body) = visit.begin(&visit.guest, LEAVE, &intent).await;
        assert_eq!(status, StatusCode::OK, "{index}: {body}");
    }
    let (status, body) = visit.begin(&visit.guest, LEAVE, &intent).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{body}");
    let request = json!({"request_id": "payment"});
    let (status, body) = visit.begin(&visit.owner, "wallet.approve", &request).await;
    assert_eq!(status, StatusCode::OK, "{body}");
}
