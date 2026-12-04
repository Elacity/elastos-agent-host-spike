use std::sync::atomic::AtomicBool;
use std::sync::OnceLock;

use elastos_runtime::capability::token::TokenId;
use elastos_runtime::capability::{CapabilityManager, CapabilityToken};

use super::{CompleteGrant, GrantDeny, HomeGrants};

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
    generation: u64,
    stop: Option<std::sync::Arc<crate::resource_bridge::ActivationStopFlag>>,
) -> Option<serde_json::Value> {
    if generation == 0
        && matches!(
            authority().worker_posture(capsule_id),
            super::WorkerPosture::Open
        )
    {
        return None;
    }
    let Ok(token) = CapabilityToken::from_base64(token_b64) else {
        return Some(serde_json::json!({
            "type": "error",
            "code": "invalid_token",
            "message": "the grant could not be read",
        }));
    };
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
        stop,
        cancelled: std::sync::Arc::new(AtomicBool::new(false)),
    };
    let token_id = *request.token.id();
    match authority().complete(request, manager).await {
        Ok(hidden) => Some(serde_json::json!({
            "type": "capability_handle",
            "handle": hidden.handle,
        })),
        Err(denial) => {
            // A minted grant that Home could not publish belongs to this ended
            // request. Destroy its authority before returning the refusal.
            if let Err(error) = manager.revoke(token_id, "worker grant unpublished").await {
                tracing::error!(%error, "worker grant revocation persistence failed");
            }
            Some(serde_json::json!({
                "type": "error",
                "code": if denial == GrantDeny::Full { "grant_book_full" } else { "revoked" },
                "message": if denial == GrantDeny::Full { "Home's worker grant book is full" } else { "the grant was revoked" },
            }))
        }
    }
}

/// Tests that create books on Home's singleton share one fixture lease.
#[cfg(test)]
pub(crate) async fn test_authority_guard() -> tokio::sync::MutexGuard<'static, ()> {
    static TEST_GATE: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();
    TEST_GATE
        .get_or_init(|| tokio::sync::Mutex::new(()))
        .lock()
        .await
}
