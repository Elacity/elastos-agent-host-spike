//! What an operator command may do with this Home's signed audit record:
//! check it, and add the line for a rotated permission key.

use std::path::Path;

use elastos_runtime::auth::RuntimeAuditEventV1;

pub use crate::auth::reads::{check_home_audit, HomeAuditRecord};

/// The longest reason an operator can give for a rotation, in bytes.
pub const REASON_LIMIT: usize = 512;

/// Add the rotation to the audit record. A Home that has no record yet has no
/// owner either: nothing is added, and the answer is false.
pub fn record_key_rotation(
    data_dir: &Path,
    reason: &str,
    new_public_key: &str,
) -> anyhow::Result<bool> {
    if !crate::auth::reads::has_saved_state(data_dir)? {
        return Ok(false);
    }
    let mut id = [0u8; 16];
    getrandom::getrandom(&mut id)
        .map_err(|error| anyhow::anyhow!("OS randomness unavailable: {error}"))?;
    let detail = serde_json::json!({"reason": reason, "new_public_key": new_public_key});
    let event = RuntimeAuditEventV1 {
        schema: RuntimeAuditEventV1::SCHEMA.to_string(),
        event_id: format!("audit:{}", hex::encode(id)),
        event_type: "runtime.signing_key.rotated".to_string(),
        principal_id: None,
        proof_binding_id: None,
        session_id: None,
        challenge_id: None,
        capsule_id: None,
        result: "ok".to_string(),
        reason: detail.to_string(),
        occurred_at: elastos_common::SecureTimestamp::now().unix_secs,
        signer_did: None,
        signature: None,
    };
    crate::auth::append_audit_event(data_dir, event).map(|()| true)
}
