//! Why Home did not do what was asked, in words for a person.

use super::super::*;

/// `kind` is the name of a `bus-error`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::api) struct Refusal {
    pub kind: &'static str,
    pub text: String,
}

impl Refusal {
    fn new(kind: &'static str, text: impl Into<String>) -> Self {
        let text = text.into();
        Self { kind, text }
    }

    pub(super) fn denied(text: impl Into<String>) -> Self {
        Self::new("denied", text)
    }

    pub(super) fn not_found(text: impl Into<String>) -> Self {
        Self::new("not-found", text)
    }

    pub(super) fn invalid(text: impl Into<String>) -> Self {
        Self::new("invalid", text)
    }

    pub(super) fn conflict(text: impl Into<String>) -> Self {
        Self::new("conflict", text)
    }
}

const NOT_DONE: &str = say!("server.inbox_could_not_complete_the_request");
pub(super) const CHANGED: &str = say!("server.this_request_changed_after_it_was_shown");

/// The session, the passkey or the account no longer stands.
pub(super) fn signed_out(error: &anyhow::Error) -> Refusal {
    tracing::info!(%error, "an app's call to the Inbox has no session");
    Refusal::denied(say!("server.sign_in_to_home_again_to_use_inbox"))
}

/// The same reasons and the same words as for the page of Inbox.
pub(super) fn of_error(error: anyhow::Error) -> Refusal {
    if let Some(refusal) = error.downcast_ref::<crate::custody_pool_setup::CustodyRefusal>() {
        let kind = match refusal.code() {
            "unknown_request" | "protected_content_off" => "not-found",
            _ => "conflict",
        };
        return Refusal::new(kind, of_custody(refusal.code(), refusal.detail()));
    }
    if error.is::<gateway_walletconnect::ConsentConflict>() {
        return Refusal::conflict(say!("server.refresh_inbox_and_review_the_current_request"));
    }
    let text = error.to_string();
    if ["Browser internet request", "Browser internet grant"]
        .iter()
        .any(|what| text.contains(what))
    {
        return Refusal::conflict(CHANGED);
    }
    let (status, text) = inbox_error(error);
    Refusal::new(kind_of(status), plain(&text))
}

fn kind_of(status: StatusCode) -> &'static str {
    match status {
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => "denied",
        StatusCode::NOT_FOUND => "not-found",
        StatusCode::CONFLICT | StatusCode::GONE => "conflict",
        StatusCode::BAD_REQUEST | StatusCode::UNPROCESSABLE_ENTITY => "invalid",
        StatusCode::SERVICE_UNAVAILABLE | StatusCode::BAD_GATEWAY => "unavailable",
        StatusCode::REQUEST_TIMEOUT | StatusCode::GATEWAY_TIMEOUT => "timeout",
        _ => "internal",
    }
}

/// Home's own reason, or [`NOT_DONE`] when it speaks of what is inside Home.
fn plain(text: &str) -> String {
    let text = text.trim();
    match text {
        "provider install store is full" => {
            return say!("server.this_home_has_reached_its_install_approval").into();
        }
        "provider install request is not pending" => {
            return QUESTION_OVER.into();
        }
        _ => {}
    }
    // The publisher's own reason can hold any word, and it is shown as written.
    if text.starts_with("Nothing ran.") || text.starts_with("Revoked by publisher: ") {
        return text.into();
    }
    let inside = crate::library::hides_a_local_path(text) || speaks_of_the_inside(text);
    match text.is_empty() || inside {
        true => NOT_DONE.into(),
        false => text.into(),
    }
}

/// Words that say something to whoever builds Home and nothing to a person.
fn speaks_of_the_inside(text: &str) -> bool {
    const WORDS: [&str; 17] = [
        "projection",
        "schema",
        "capsule",
        "capsules",
        "provider",
        "providers",
        "capability",
        "capabilities",
        "affordance",
        "affordances",
        "hostcall",
        "unauthorized",
        "forbidden",
        "runtime-owned",
        "carrier",
        "internet",
        "network",
    ];
    const PHRASES: [&str; 10] = [
        "runtime mirror",
        "derived fact",
        "authority boundary",
        "provider boundary",
        "gate preview",
        "launch token",
        "request failed",
        "failed to fetch",
        "step-up",
        "engine_",
    ];
    let text = text.to_ascii_lowercase();
    let mut words = text.split(|ch: char| !(ch.is_ascii_alphanumeric() || ch == '-' || ch == '_'));
    let numbered = |word: &str| {
        word.len() == 3
            && word.starts_with(['4', '5'])
            && word.bytes().all(|byte| byte.is_ascii_digit())
    };
    PHRASES.iter().any(|phrase| text.contains(phrase))
        || words.any(|word| WORDS.contains(&word) || numbered(word))
}

/// Inbox has its own words for each reason of a custody request. The detail
/// only picks between them.
fn of_custody(code: &str, detail: Option<&str>) -> &'static str {
    match (code, detail) {
        ("changed", _) => say!("server.this_request_changed_after_it_was_shown_2"),
        ("expired", _) => say!("server.this_question_is_over_its_owner_can_send_it"),
        ("not_pending", Some("approving")) => {
            say!("server.this_request_is_being_approved_finish")
        }
        ("not_pending", _) => QUESTION_OVER,
        ("messages_not_enabled", _) => say!("server.enable_custody_messages_in_custody_before"),
        ("not_contact", _) => say!("server.this_owner_is_no_longer_one_of_your_contacts"),
        ("unknown_request", _) => QUESTION_OVER,
        ("already_serving", _) => say!("server.this_home_already_serves_another_owner"),
        ("not_offering", _) => {
            say!("server.this_home_is_not_offering_custody_turn_on")
        }
        ("not_admin", _) => say!("server.only_this_homes_admin_can_decide_custody"),
        ("too_many_requests", _) => {
            say!("server.too_many_custody_requests_are_waiting_decide")
        }
        ("provision_failed", Some("custody_state_incomplete")) => {
            say!("server.this_homes_custody_setup_did_not_finish_and")
        }
        ("provision_failed" | "card_refused", _) => {
            say!("server.this_home_could_not_be_set_up_as_a_custody")
        }
        ("no_address", _) => say!("server.other_homes_cannot_reach_this_home_yet_try"),
        ("messages_unavailable", _) => say!("server.custody_messages_are_not_available_on_this"),
        ("no_profile", _) => say!("server.save_your_profile_before_deciding_custody"),
        ("unavailable", _) => say!("server.this_home_could_not_read_its_custody_setup"),
        ("protected_content_off", _) => say!("server.turn_on_protected_content_for_this_home"),
        ("withdrawal_in_progress", _) => {
            say!("server.metadata_sharing_is_still_stopping_try_again")
        }
        ("public_metadata_off", _) => say!("server.metadata_sharing_is_not_offered_on_this_home"),
        _ => say!("server.inbox_action_could_not_be_completed"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reason_from_the_inside_of_home_is_not_shown() {
        for text in [
            "",
            "agent plan provider registry unavailable",
            "invalid Capability",
            "fresh passkey step-up is required",
            "Runtime internet authority is unavailable",
            "HTTP 503",
            "engine_not_ready",
        ] {
            assert_eq!(plain(text), NOT_DONE, "{text}");
        }
        for text in [
            "This request is no longer open.",
            "That Community request is no longer open.",
            "Nothing ran. The provider changed.",
            "Revoked by publisher: a capsule with a fault",
            "Alice answered 12 of 1500 requests",
        ] {
            assert_eq!(plain(text), text);
        }
    }

    /// What Home's page of the Inbox answers, and never what a fault says.
    #[test]
    fn a_refusal_has_the_words_of_the_page() {
        let withdrawn = crate::bundle_admission::BundleRefusal::Revoked {
            cid: "bafybei".into(),
            reason: "a capsule with a fault".into(),
        };
        assert_eq!(
            of_error(withdrawn.into()),
            Refusal::denied("Revoked by publisher: a capsule with a fault")
        );
        assert_eq!(
            of_error(WalletLockedError.into()),
            Refusal::conflict("Wallet is closed. Open Home keys to see why.")
        );
        let disk = std::io::Error::from_raw_os_error(28);
        let read = serde_json::from_str::<serde_json::Value>("{").unwrap_err();
        for fault in [anyhow::Error::from(disk), read.into()] {
            assert_eq!(of_error(fault).text, NOT_DONE);
        }
    }

    #[test]
    fn each_reason_of_a_custody_request_has_words_of_its_own() {
        use crate::custody_pool_setup::CustodyRefusal;
        let of = |refusal: CustodyRefusal| of_error(refusal.into());
        let changed = of(CustodyRefusal::new("changed"));
        assert_eq!(changed.kind, "conflict");
        assert!(changed.text.contains("changed after it was shown"));
        let approving = of(CustodyRefusal::with_detail("not_pending", "approving"));
        assert!(approving.text.contains("Finish approving"), "{approving:?}");
        assert_eq!(of(CustodyRefusal::new("unknown_request")).kind, "not-found");
        let other = of(CustodyRefusal::new("something_new"));
        assert_eq!(other.text, "Inbox action could not be completed.");
    }
}
