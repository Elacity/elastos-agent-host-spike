//! What the terminal hears while it waits for the answer in Home: the reasons it
//! gives when it stops, and how it reads a reply.

use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum WaitKind {
    Cancelled,
    Timeout,
    Mismatch,
    Unavailable,
    Unanswered,
    LostReply,
    Refused,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::api::gateway) struct CliMintWaitError {
    pub(super) kind: WaitKind,
}

impl CliMintWaitError {
    pub(super) fn cancelled() -> Self {
        Self {
            kind: WaitKind::Cancelled,
        }
    }

    pub(super) fn timeout() -> Self {
        Self {
            kind: WaitKind::Timeout,
        }
    }

    pub(super) fn mismatch() -> Self {
        Self {
            kind: WaitKind::Mismatch,
        }
    }

    pub(super) fn unavailable() -> Self {
        Self {
            kind: WaitKind::Unavailable,
        }
    }

    pub(super) fn unanswered() -> Self {
        Self {
            kind: WaitKind::Unanswered,
        }
    }

    pub(super) fn lost_reply() -> Self {
        Self {
            kind: WaitKind::LostReply,
        }
    }

    pub(super) fn refused() -> Self {
        Self {
            kind: WaitKind::Refused,
        }
    }
}

impl std::fmt::Display for CliMintWaitError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self.kind {
            WaitKind::Cancelled => CANCELLED,
            WaitKind::Timeout => WAIT_TIMEOUT,
            WaitKind::Mismatch => MISMATCH,
            WaitKind::Unavailable => WAIT_UNAVAILABLE,
            WaitKind::Unanswered => WAIT_UNANSWERED,
            WaitKind::LostReply => WAIT_LOST_REPLY,
            WaitKind::Refused => REFUSED,
        })
    }
}

impl std::error::Error for CliMintWaitError {}

pub(super) enum ClaimPoll {
    Grant(String),
    Pending,
    /// Home handed the grant out before this answer.
    Delivered,
    Cancel,
    Timeout,
    Mismatch,
    Refused,
}

/// The code Home shows for this request. Eight hex characters, upper case,
/// grouped as `ABCD-EFGH`. It is not the requester secret.
pub(in crate::api::gateway) fn terminal_request_code(request_id: &str) -> Option<String> {
    if valid_request_id(request_id).is_err() {
        return None;
    }
    let head = request_id[..8].to_ascii_uppercase();
    Some(format!("{}-{}", &head[..4], &head[4..8]))
}

pub(super) fn write_wait_notice(
    request_id: &str,
    notice: &mut dyn Write,
) -> Result<(), CliMintWaitError> {
    let code = terminal_request_code(request_id).ok_or_else(CliMintWaitError::mismatch)?;
    writeln!(notice, "{WAIT_NOTICE_PREFIX}{code}{WAIT_NOTICE_SUFFIX}")
        .map_err(|_| CliMintWaitError::mismatch())
}

pub(super) fn fresh_requester_secret() -> Result<String, CliMintWaitError> {
    let mut bytes = [0u8; 32];
    getrandom::getrandom(&mut bytes).map_err(|_| CliMintWaitError::unavailable())?;
    Ok(base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes))
}

pub(super) fn printable_grant(grant: &str) -> bool {
    !grant.is_empty()
        && grant.len() <= 16 * 1024
        && grant
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
}

pub(super) fn outcome_from_claim(status: StatusCode, body: &str, request_id: &str) -> ClaimPoll {
    if status == StatusCode::OK {
        let Ok(parsed) = serde_json::from_str::<ClaimResult>(body) else {
            return ClaimPoll::Mismatch;
        };
        if parsed.schema == CLAIM_RESULT_SCHEMA
            && parsed.status == STATE_DELIVERED
            && parsed.request_id == request_id
            && printable_grant(&parsed.grant)
        {
            return ClaimPoll::Grant(parsed.grant);
        }
        return ClaimPoll::Mismatch;
    }
    match body.trim() {
        CANCELLED => ClaimPoll::Cancel,
        EXPIRED => ClaimPoll::Timeout,
        NOT_APPROVED => ClaimPoll::Pending,
        REFUSED => ClaimPoll::Refused,
        ALREADY_DELIVERED => ClaimPoll::Delivered,
        _ => ClaimPoll::Mismatch,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum TransportClass {
    /// The attempt never connected, so this attempt delivered nothing.
    Unreachable,
    /// The attempt connected or the reply was lost. A grant may already exist.
    Interrupted,
}

fn transport_class(err: &reqwest::Error) -> TransportClass {
    if err.is_connect() {
        TransportClass::Unreachable
    } else {
        TransportClass::Interrupted
    }
}

pub(super) async fn post_mint(
    client: &reqwest::Client,
    url: &str,
    body: serde_json::Value,
) -> Result<(StatusCode, String), TransportClass> {
    let response = client
        .post(url)
        .json(&body)
        .send()
        .await
        .map_err(|err| transport_class(&err))?;
    let status = response.status();
    let text = response.text().await.map_err(|err| transport_class(&err))?;
    Ok((status, text))
}

pub(super) fn deadline_without_grant(
    possible_delivery: bool,
    saw_reply: bool,
    saw_unreachable: bool,
) -> CliMintWaitError {
    if possible_delivery {
        CliMintWaitError::lost_reply()
    } else if saw_unreachable && !saw_reply {
        CliMintWaitError::unavailable()
    } else {
        CliMintWaitError::timeout()
    }
}
