//! What an app or a site asked for, and what became of it, in words.

use crate::data::{Method, Request, METAMASK, UNISAT, WALLETCONNECT};
use crate::text::{cut, short};

/// What the person can do with a request that waits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Way {
    /// Home signs, or allows, exactly what the review shows.
    Approve,
    /// The person confirms this payment in Home; the wallet of their browser
    /// signs it.
    HandOver,
    /// The wallet of the browser shows what it signs.
    Elsewhere(Method),
    /// Another wallet's page asks the rest.
    Open(&'static str),
    /// Home could not check now what another wallet would sign. It can be
    /// looked at again, or refused.
    Later,
    /// Only a no: Home cannot show what it would sign.
    Unreadable,
    /// Already on its way in another wallet. It can only be put away.
    PutAway,
}

impl Request {
    pub fn title(&self) -> &'static str {
        match self.intent.as_str() {
            "auth_challenge" => "Review sign-in request",
            "capability_grant" => "Review access request",
            "credential" => "Sign a credential",
            "publish_envelope" => "Review publishing request",
            "transaction_intent" => "Send transaction",
            "browser_account_access" => "Share your wallet address with this site",
            "browser_personal_sign" => "Sign a message",
            "browser_typed_data_sign" => "Sign typed data",
            "bitcoin_bip322_proof" => "Confirm this Bitcoin address is yours",
            "protected_content_rights_signature" => "Open paid content",
            _ => "Review request",
        }
    }

    fn outcome(&self) -> &'static str {
        match self.intent.as_str() {
            "auth_challenge" => "sign-in request",
            "capability_grant" => "access request",
            "credential" => "credential signing request",
            "publish_envelope" => "publishing request",
            "transaction_intent" => "transaction request",
            "browser_account_access" => "address sharing request",
            "browser_personal_sign" => "message signing request",
            "browser_typed_data_sign" => "typed data signing request",
            "bitcoin_bip322_proof" => "Bitcoin address confirmation",
            "protected_content_rights_signature" => "paid content request",
            _ => "request",
        }
    }

    pub fn app(&self) -> String {
        let name = self
            .requesting_app_name
            .as_deref()
            .unwrap_or_default()
            .trim();
        if name.is_empty() || name.chars().count() > 128 {
            return "Requesting app".into();
        }
        name.into()
    }

    /// The site in Browser that asks, without the `https://`.
    pub fn site(&self) -> Option<&str> {
        let origin = self.requesting_origin.as_deref()?;
        let host = origin
            .strip_prefix("https://")
            .or_else(|| origin.strip_prefix("http://"))?;
        (self.capsule_id == "browser" && !host.is_empty() && origin.len() <= 512).then_some(host)
    }

    pub fn is_access(&self) -> bool {
        self.intent == "browser_account_access"
    }

    pub fn is_payment(&self) -> bool {
        self.intent == "transaction_intent"
    }

    fn is_built_in(&self) -> bool {
        self.connector_id.is_none()
            && matches!(
                self.proof_type.as_str(),
                "managed_evm" | "managed_btc_p2wpkh"
            )
    }

    /// Whether it still waits: for an answer, or for another wallet's word.
    pub fn waits(&self) -> bool {
        self.status == "pending"
            || (self.status == "approved"
                && self.is_payment()
                && self.connector_id.as_deref() == Some(WALLETCONNECT))
    }

    pub fn way(&self) -> Way {
        if self.status == "approved" && self.is_payment() {
            return Way::PutAway;
        }
        if self.is_built_in() {
            let whole = self
                .review
                .as_ref()
                .is_some_and(|review| !review.parts.is_empty());
            return if whole && self.review_hash.is_some() {
                Way::Approve
            } else {
                Way::Unreadable
            };
        }
        match self.connector_id.as_deref() {
            Some(UNISAT) if self.intent == "bitcoin_bip322_proof" => Way::Elsewhere(Method::UniSat),
            Some(METAMASK) if self.is_payment() => {
                let whole = self
                    .review
                    .as_ref()
                    .is_some_and(|review| !review.parts.is_empty());
                if whole && self.payload_hash.is_some() {
                    Way::HandOver
                } else if self.review_failed {
                    Way::Later
                } else {
                    Way::Unreadable
                }
            }
            Some(METAMASK) if self.intent != "bitcoin_bip322_proof" => {
                Way::Elsewhere(Method::MetaMask)
            }
            Some(WALLETCONNECT) => Way::Open(WALLETCONNECT),
            _ => Way::Unreadable,
        }
    }

    /// When it was answered, or asked while nobody has. Home sorts by the same.
    pub fn at(&self) -> u64 {
        let answered = self.completed_at.or(self.rejected_at);
        answered.unwrap_or(0).max(self.created_at)
    }

    fn put_away(&self) -> bool {
        self.wallet_outcome.as_deref() != Some("declined") && self.approved_at.is_some()
    }

    /// Home signed this payment, and neither the chain nor another wallet said
    /// that it was sent.
    fn only_signed(&self) -> bool {
        self.status == "completed"
            && self.is_payment()
            && self.transaction_hash.is_none()
            && !self.never_made()
    }

    /// The person says that their wallet did not send this payment. The wallet did
    /// not say so, and can still give its hash.
    pub fn given_up(&self) -> bool {
        self.wallet_outcome.as_deref() == Some("owner_not_sent") && self.transaction_hash.is_none()
    }

    /// Another payment of this address has its number, so it can never be made.
    fn number_used(&self) -> bool {
        self.wallet_outcome.as_deref() == Some("number_used")
    }

    /// Home signed it and stopped before it began to send it.
    fn not_sent(&self) -> bool {
        self.wallet_outcome.as_deref() == Some("not_sent")
    }

    fn never_made(&self) -> bool {
        self.number_used() || self.not_sent()
    }

    pub fn icon(&self) -> &'static str {
        if self.never_made() {
            return "close";
        }
        if self.only_signed() {
            return "warning";
        }
        if self.transaction_hash.is_some() || self.status == "completed" {
            return "check";
        }
        if self.wallet_outcome.as_deref() == Some("not_asked") {
            return "close";
        }
        if self.given_up() || self.unanswered {
            return "warning";
        }
        match self.status.as_str() {
            "rejected" if self.put_away() => "minus",
            "rejected" | "expired" => "close",
            _ => "clock",
        }
    }

    pub fn story(&self) -> String {
        let status = self.status.as_str();
        let outcome = self.wallet_outcome.as_deref();
        if self.transaction_hash.is_some() {
            return if status == "rejected" && outcome == Some("owner_not_sent") {
                "You said it was not sent, but your wallet reported it as sent".into()
            } else if status == "rejected" && self.put_away() {
                "Dismissed, but your wallet reported it as sent".into()
            } else {
                "Sent transaction".into()
            };
        }
        match status {
            _ if self.number_used() => "Not sent. Another payment used its number.".into(),
            _ if self.not_sent() => "Not sent. Home stopped before it could send it.".into(),
            "completed" if self.only_signed() => "Signed. Home cannot confirm it was sent.".into(),
            "completed" => format!("Approved {}", self.outcome()),
            _ if self.unanswered && status != "rejected" => {
                "Home does not know whether your wallet sent this".into()
            }
            "rejected" if outcome == Some("not_asked") => {
                "Not sent. Your wallet was not asked.".into()
            }
            "rejected" if outcome == Some("owner_not_sent") => "You said this was not sent".into(),
            "rejected" if outcome == Some("declined") => {
                format!("Wallet declined {}", self.outcome())
            }
            "rejected" if self.is_payment() && self.put_away() && self.connector_id.is_some() => {
                "Dismissed transaction request".into()
            }
            "rejected" => format!("Rejected {}", self.outcome()),
            "expired" => format!("Expired {}", self.outcome()),
            _ => self.title().into(),
        }
    }

    pub fn activity_hash(&self) -> Option<&str> {
        self.transaction_hash
            .as_deref()
            .or_else(|| {
                self.signed_transaction_hash
                    .as_deref()
                    .filter(|_| self.only_signed())
            })
            .filter(|hash| !hash.is_empty())
    }

    pub fn detail(&self) -> String {
        let mut parts = Vec::new();
        if !self.address.is_empty() {
            parts.push(short(&self.address));
        }
        if let Some(hash) = self.activity_hash() {
            parts.push(format!("Transaction hash: {hash}"));
        } else if !self.reason.trim().is_empty() && !self.is_access() {
            parts.push(cut(self.reason.trim(), 1_000));
        }
        parts.join(" · ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::{Part, Review};

    fn payment(status: &str) -> Request {
        Request {
            request_id: "one".into(),
            status: status.into(),
            intent: "transaction_intent".into(),
            proof_type: "managed_evm".into(),
            address: "0x1111111111111111111111111111111111112222".into(),
            reason: "Wallet sends 1".into(),
            ..Request::default()
        }
    }

    #[test]
    fn a_payment_is_called_sent_only_when_somebody_said_so() {
        let signed = Request {
            signed_transaction_hash: Some("0xabc".into()),
            ..payment("completed")
        };
        assert_eq!(signed.story(), "Signed. Home cannot confirm it was sent.");
        assert_eq!(signed.detail(), "0x1111…2222 · Transaction hash: 0xabc");
        assert_eq!(signed.icon(), "warning");
        let sent = Request {
            transaction_hash: Some("0xabc".into()),
            ..payment("completed")
        };
        assert_eq!(
            (sent.story().as_str(), sent.icon()),
            ("Sent transaction", "check")
        );
        let other = Request {
            wallet_outcome: Some("number_used".into()),
            ..signed.clone()
        };
        assert_eq!(other.story(), "Not sent. Another payment used its number.");
        assert_eq!(other.icon(), "close");
        let stopped = Request {
            wallet_outcome: Some("not_sent".into()),
            ..signed
        };
        let story = "Not sent. Home stopped before it could send it.";
        assert_eq!((stopped.story().as_str(), stopped.icon()), (story, "close"));
        assert_eq!(stopped.activity_hash(), None);
    }

    #[test]
    fn a_dismissed_payment_that_was_sent_says_both() {
        let away = Request {
            approved_at: Some(1),
            connector_id: Some(WALLETCONNECT.into()),
            proof_type: "siwe".into(),
            ..payment("rejected")
        };
        assert_eq!(
            (away.story().as_str(), away.icon()),
            ("Dismissed transaction request", "minus")
        );
        let hash = format!("0x{}", "ab".repeat(32));
        let sent = Request {
            transaction_hash: Some(hash.clone()),
            ..away.clone()
        };
        assert_eq!(
            sent.story(),
            "Dismissed, but your wallet reported it as sent"
        );
        assert!(sent.detail().ends_with(&hash), "the hash is whole");
        let declined = Request {
            wallet_outcome: Some("declined".into()),
            ..away
        };
        assert_eq!(declined.story(), "Wallet declined transaction request");
        assert_eq!(declined.icon(), "close");
    }

    #[test]
    fn only_what_home_can_show_whole_can_be_approved() {
        let shown = Request {
            review: Some(Review {
                parts: vec![Part::Heading("Payment".into())],
            }),
            review_hash: Some("0x1".into()),
            ..payment("pending")
        };
        assert_eq!(shown.way(), Way::Approve);
        assert_eq!(
            Request {
                review: None,
                ..shown.clone()
            }
            .way(),
            Way::Unreadable
        );
        assert_eq!(
            Request {
                review_hash: None,
                ..shown.clone()
            }
            .way(),
            Way::Unreadable
        );
        let empty = Some(Review::default());
        assert_eq!(
            Request {
                review: empty,
                ..shown.clone()
            }
            .way(),
            Way::Unreadable
        );
        let metamask = |intent: &str| Request {
            connector_id: Some(METAMASK.into()),
            proof_type: "siwe".into(),
            intent: intent.into(),
            payload_hash: Some("0x2".into()),
            ..shown.clone()
        };
        assert_eq!(metamask("transaction_intent").way(), Way::HandOver);
        assert_eq!(
            metamask("browser_personal_sign").way(),
            Way::Elsewhere(Method::MetaMask)
        );
        let unshown = Request {
            payload_hash: None,
            ..metamask("transaction_intent")
        };
        assert_eq!(unshown.way(), Way::Unreadable);
        let bitcoin = Request {
            connector_id: Some(UNISAT.into()),
            intent: "bitcoin_bip322_proof".into(),
            ..shown.clone()
        };
        assert_eq!(bitcoin.way(), Way::Elsewhere(Method::UniSat));
        let away = Request {
            status: "approved".into(),
            connector_id: Some(WALLETCONNECT.into()),
            proof_type: "siwe".into(),
            ..shown
        };
        assert_eq!((away.way(), away.waits()), (Way::PutAway, true));
        assert!(!Request {
            status: "completed".into(),
            ..away
        }
        .waits());
    }

    #[test]
    fn the_site_is_shown_only_for_browser() {
        let mut asked = Request {
            capsule_id: "browser".into(),
            requesting_origin: Some("https://shop.example".into()),
            ..payment("pending")
        };
        assert_eq!(asked.site(), Some("shop.example"));
        asked.capsule_id = "other".into();
        assert_eq!(asked.site(), None);
        asked.capsule_id = "browser".into();
        asked.requesting_origin = Some("ftp://shop.example".into());
        assert_eq!(asked.site(), None);
    }
}
