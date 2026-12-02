use std::sync::atomic::AtomicBool;
use std::sync::OnceLock;

use elastos_runtime::capability::token::TokenId;
use elastos_runtime::capability::{CapabilityManager, CapabilityToken};

use super::{CompleteGrant, HomeGrants};

pub fn authority() -> &'static HomeGrants {
    static CELL: OnceLock<HomeGrants> = OnceLock::new();
    CELL.get_or_init(HomeGrants::new)
}

pub fn session_holds_token(session: &str, token_id: &TokenId) -> bool {
    authority().lists(session, token_id)
}

pub async fn worker_capability_line(
    capsule_id: &str,
    token_b64: &str,
    manager: &CapabilityManager,
    actor: &str,
) -> Option<serde_json::Value> {
    if !authority().worker_bound(capsule_id) {
        return None;
    }
    let Ok(token) = CapabilityToken::from_base64(token_b64) else {
        return Some(serde_json::json!({
            "type": "error",
            "code": "invalid_token",
            "message": "the grant could not be read",
        }));
    };
    let generation = authority().capture(capsule_id);
    let resource = token.resource().to_string();
    let action = token.action().to_string();
    let request = CompleteGrant {
        activation: capsule_id.to_string(),
        session: capsule_id.to_string(),
        actor: actor.to_string(),
        generation,
        token,
        resource,
        action,
        cancelled: std::sync::Arc::new(AtomicBool::new(false)),
    };
    match authority().complete(request, manager).await {
        Ok(hidden) => Some(serde_json::json!({
            "type": "capability_handle",
            "handle": hidden.handle,
        })),
        Err(_) => Some(serde_json::json!({
            "type": "error",
            "code": "revoked",
            "message": "the grant was revoked",
        })),
    }
}
