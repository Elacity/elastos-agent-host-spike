//! What an operator command may do with this Home's signed audit record:
//! check it, and add the line for a rotated permission key.

use std::path::Path;

use elastos_runtime::auth::RuntimeAuditEventV1;

pub use crate::auth::reads::{check_home_audit, not_intact, HomeAuditRecord};

/// The longest reason an operator can give for a rotation, in bytes.
pub const REASON_LIMIT: usize = 512;

/// What a rotation of this Home's permission keys did.
#[derive(serde::Serialize)]
pub struct KeyRotation<'a> {
    pub reason: &'a str,
    /// The new public key of Home itself, when that key was rotated.
    pub new_public_key: Option<String>,
    pub rotated: Vec<&'static str>,
    pub not_rotated: Vec<&'static str>,
}

/// Add a line about the rotation to the audit record: one before the first key
/// changes, and one with the outcome. A start without an outcome means that the
/// rotation was interrupted. A Home that has no record yet has no owner either:
/// nothing is added, and the answer is false. A record that the owner's check
/// refuses gets no new line, which would make it look in order again.
pub fn record_key_rotation(
    data_dir: &Path,
    rotation: &KeyRotation,
    started: bool,
) -> anyhow::Result<bool> {
    if !crate::auth::reads::has_saved_state(data_dir)? {
        return Ok(false);
    }
    crate::auth::reads::saved_record(data_dir)?;
    let mut id = [0u8; 16];
    getrandom::getrandom(&mut id)
        .map_err(|error| anyhow::anyhow!("OS randomness unavailable: {error}"))?;
    let event = RuntimeAuditEventV1 {
        schema: RuntimeAuditEventV1::SCHEMA.to_string(),
        event_id: format!("audit:{}", hex::encode(id)),
        event_type: "runtime.signing_key.rotated".to_string(),
        principal_id: None,
        proof_binding_id: None,
        session_id: None,
        challenge_id: None,
        capsule_id: None,
        result: match rotation {
            _ if started => "started",
            done if done.not_rotated.is_empty() => "ok",
            done if done.rotated.is_empty() => "failed",
            _ => "incomplete",
        }
        .to_string(),
        reason: serde_json::to_string(rotation)?,
        occurred_at: elastos_common::SecureTimestamp::now().unix_secs,
        signer_did: None,
        signature: None,
    };
    crate::auth::append_audit_event(data_dir, event).map(|()| true)
}
