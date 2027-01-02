//! What Home says when an answer in Inbox was refused.

use super::*;

/// An Inbox grant or plan audit failed. The path stays in the log. The person
/// reads one sentence: nothing ran, and what to do next for this action.
pub(super) fn inbox_audit_refusal(error: anyhow::Error, next: &'static str) -> anyhow::Error {
    tracing::warn!("inbox decision was not recorded: {error:#}");
    anyhow::anyhow!("Nothing ran. {next}")
}

fn bundle_refusal_for_inbox(err: &anyhow::Error) -> Option<(StatusCode, String)> {
    use crate::bundle_admission::BundleRefusal;
    let mut chain = err.chain();
    let refusal = chain.find_map(|cause| cause.downcast_ref::<BundleRefusal>())?;
    let mut cause = refusal;
    while let BundleRefusal::Requirement { refusal, .. } = cause {
        cause = refusal;
    }
    let code = refusal.code();
    let (status, message) = match cause {
        BundleRefusal::Revoked { reason, .. } => (
            StatusCode::FORBIDDEN,
            format!(say!("server.revoked_by_publisher_reason"), reason = reason),
        ),
        BundleRefusal::Store(_) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            say!("server.app_update_could_not_be_verified_the_runtime").into(),
        ),
        _ => {
            let general = || {
                format!(
                    say!("server.this_app_update_cannot_be_approved_by_this"),
                    code = code
                )
            };
            (
                StatusCode::FORBIDDEN,
                cause.advice().unwrap_or_else(general),
            )
        }
    };
    Some((status, message))
}

/// What Home says to an answer whose question waits no longer. It names no
/// cause: another window can have answered, but a question also ends with its
/// time, or with the app or agent that asked.
pub const QUESTION_OVER: &str = say!("server.this_question_is_over");

/// What Home says while a question takes no answer from this person but can
/// still wait: another window approves it, or it is somebody else's to allow.
pub(crate) const NO_ANSWER_NOW: &str = say!("server.this_question_cannot_be_answered_right_now");

/// Whether a refusal in Inbox means that the question never waits again. The
/// parts of Home that keep questions each say it in words of their own.
fn question_is_over(text: &str) -> bool {
    const OVER: &[&str] = &[
        QUESTION_OVER,
        "the asking session has ended",
        "request is no longer pending",
        "request is no longer open.",
        "request is not pending",
        "agent plan is not pending",
        "and cannot be approved",
        "wallet approval request cannot be rejected",
        "service request not found",
        "already has a different terminal decision",
        "is not waiting for a decision",
        "Browser internet request has changed",
        "Review the current Browser internet request in Inbox",
    ];
    OVER.iter().any(|over| text.ends_with(over))
        || text.starts_with("Request not found: ")
        || text.starts_with("Request ")
            && (text.ends_with(" is not pending") || text.ends_with(" has expired"))
}

pub(super) fn inbox_error_response(err: anyhow::Error) -> Response {
    match gateway_walletconnect::consent_conflict_response(&err) {
        Some(response) => response,
        None => inbox_error(err).into_response(),
    }
}

/// The status and the words for a refusal, for Inbox's page and for the
/// service `inbox`.
pub(super) fn inbox_error(err: anyhow::Error) -> (StatusCode, String) {
    if err.is::<WalletLockedError>() {
        return wallet_locked_conflict();
    }
    if let Some(kept) = protected_record_kept_elsewhere(&err) {
        return (StatusCode::FORBIDDEN, kept);
    }
    if let Some(refusal) = bundle_refusal_for_inbox(&err) {
        return refusal;
    }
    let profile_required = gateway_home_system::profile_required_message(&err);
    let text = profile_required
        .map(str::to_string)
        .unwrap_or_else(|| err.to_string());
    let over = question_is_over(&text);
    let shown = if over {
        QUESTION_OVER.to_string()
    } else {
        gateway_shown_text("inbox", text.clone(), &err)
    };
    let status = if text.contains("home launch token")
        || text.contains("admin passkey required")
        || text.contains("the agent's owner is not an admin")
        || text.contains("fresh passkey")
        || text.contains("passkey step-up")
        || text.contains("auth session is not active")
        || text.contains("auth session not found")
        || text.contains("belongs to a different principal")
        || text.contains("agent plan is approved by its owner")
        || text.contains("not signed by its agent")
        || text.contains("only the person who opened this app")
        || text.contains("only the person whose files or identity this is")
    {
        StatusCode::FORBIDDEN
    } else if profile_required.is_some()
        || err.is::<crate::collaboration_discovery_runtime::ProfileContactRequestRefusal>()
        || text == crate::collaboration_release_network::COMMUNITY_LEFT_DETAIL
        || text.contains("the asking session has ended")
        || text.contains("provider_scheme_held")
    {
        StatusCode::CONFLICT
    } else if text.contains("service access request delivery failed") {
        StatusCode::SERVICE_UNAVAILABLE
    } else if text.contains("unknown inbox action")
        || text.contains("Open Wallet")
        || text.contains("is not pending")
        || text.contains("cannot be rejected")
        || text.contains("is no longer pending")
        || text.contains("cannot be approved")
        || text.contains("changed before Inbox approval")
        || text.contains("card binding")
        || text.contains("service access request")
    {
        StatusCode::BAD_REQUEST
    } else if over || text == NO_ANSWER_NOW {
        StatusCode::CONFLICT
    } else {
        StatusCode::INTERNAL_SERVER_ERROR
    };
    (status, shown)
}
