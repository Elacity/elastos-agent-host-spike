//! Neutral rights check for a capsule that declares `access`.
//!
//! This module names no product, no contract address, and no product capsule.
//! A product adapter implements [`AccessGate`] and is installed on the Runtime.
//! With no adapter installed, [`DenyAllAccessGate`] refuses every check.

use async_trait::async_trait;
use elastos_common::AccessPolicy;

/// Who is asking, for which paid item, and in which session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccessQuery {
    pub principal_id: String,
    pub policy: AccessPolicy,
    pub session: Option<String>,
}

/// A pass from the rights adapter: the holder, the block the check used,
/// and when the check was made. `checked_at` is Unix seconds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccessGrant {
    pub holder_did: String,
    pub block: u64,
    pub checked_at: u64,
}

/// Why a paid capsule does not start. The text is for the person who was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AccessDenial {
    NotConfigured,
    PrincipalRequired,
    NoVerifiedWallet,
    UnsupportedChain(String),
    OwnershipDenied,
    Unavailable(String),
}

impl std::fmt::Display for AccessDenial {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotConfigured => formatter.write_str(
                "this Home has no rights check configured, so a paid app does not start",
            ),
            Self::PrincipalRequired => {
                formatter.write_str("a paid app starts only for a signed-in person")
            }
            Self::NoVerifiedWallet => formatter
                .write_str("no verified wallet on this Home can be checked for this paid item"),
            Self::UnsupportedChain(chain) => {
                write!(formatter, "this Home has no rights check for chain {chain}")
            }
            Self::OwnershipDenied => formatter.write_str("this person does not hold the paid item"),
            Self::Unavailable(reason) => {
                write!(formatter, "the rights check is unavailable: {reason}")
            }
        }
    }
}

impl std::error::Error for AccessDenial {}

/// The rights check a Runtime calls before it compiles a paid capsule.
#[async_trait]
pub trait AccessGate: Send + Sync {
    async fn check_access(&self, query: &AccessQuery) -> Result<AccessGrant, AccessDenial>;
}

/// Fail closed. An MIT-only build, and any Runtime with no rights adapter
/// installed, refuses every paid check.
#[derive(Debug, Default, Clone, Copy)]
pub struct DenyAllAccessGate;

#[async_trait]
impl AccessGate for DenyAllAccessGate {
    async fn check_access(&self, _query: &AccessQuery) -> Result<AccessGrant, AccessDenial> {
        Err(AccessDenial::NotConfigured)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    fn sample_policy() -> AccessPolicy {
        AccessPolicy {
            chain: "base".to_string(),
            contract: "0x1111111111111111111111111111111111111111".to_string(),
            item_id: "42".to_string(),
        }
    }

    fn sample_query() -> AccessQuery {
        AccessQuery {
            principal_id: "person:local:one".to_string(),
            policy: sample_policy(),
            session: Some("session-1".to_string()),
        }
    }

    #[tokio::test]
    async fn deny_all_access_gate_fails_closed() {
        let denial = DenyAllAccessGate
            .check_access(&sample_query())
            .await
            .expect_err("a Runtime with no rights adapter refuses the check");
        assert_eq!(denial, AccessDenial::NotConfigured);
        let text = denial.to_string();
        assert!(text.contains("no rights check configured"));
        assert_plain_words(&text);
    }

    #[test]
    fn denial_text_stays_plain() {
        assert_eq!(
            AccessDenial::NotConfigured.to_string(),
            "this Home has no rights check configured, so a paid app does not start"
        );
        assert_eq!(
            AccessDenial::PrincipalRequired.to_string(),
            "a paid app starts only for a signed-in person"
        );
        let samples = [
            AccessDenial::NotConfigured,
            AccessDenial::PrincipalRequired,
            AccessDenial::NoVerifiedWallet,
            AccessDenial::UnsupportedChain("base".to_string()),
            AccessDenial::OwnershipDenied,
            AccessDenial::Unavailable("the check did not answer".to_string()),
        ];
        for denial in samples {
            assert_plain_words(&denial.to_string());
        }
    }

    fn assert_plain_words(text: &str) {
        for word in ["Internet", "network", "Carrier"] {
            assert!(!text.contains(word), "denial text uses {word}: {text}");
        }
    }

    /// A stand-in rights adapter. It records the query and returns a grant.
    /// It names no product.
    struct EchoGate {
        block: u64,
        seen: Mutex<Option<AccessQuery>>,
    }

    #[async_trait]
    impl AccessGate for EchoGate {
        async fn check_access(&self, query: &AccessQuery) -> Result<AccessGrant, AccessDenial> {
            *self.seen.lock().unwrap_or_else(|err| err.into_inner()) = Some(query.clone());
            Ok(AccessGrant {
                holder_did: format!("did:example:{}", query.principal_id),
                block: self.block,
                checked_at: 9,
            })
        }
    }

    #[tokio::test]
    async fn a_non_product_gate_attaches_to_the_runtime() {
        let (runtime, _dir) = crate::runtime::tests::test_runtime().await;
        let policy = sample_policy();
        let denied = runtime
            .check_capsule_access("person:local:one", &policy, Some("session-1"))
            .await;
        assert_eq!(denied, Err(AccessDenial::NotConfigured));

        let gate = Arc::new(EchoGate {
            block: 9_001,
            seen: Mutex::new(None),
        });
        runtime.set_access_gate(gate.clone()).await;
        let grant = runtime
            .check_capsule_access("person:local:one", &policy, Some("session-1"))
            .await
            .expect("the attached gate allows the check");
        assert_eq!(grant.block, 9_001);
        assert_eq!(grant.holder_did, "did:example:person:local:one");
        assert_eq!(grant.checked_at, 9);

        let seen = gate
            .seen
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .clone()
            .expect("the runtime passed the query to the gate");
        assert_eq!(seen.principal_id, "person:local:one");
        assert_eq!(seen.policy, policy);
        assert_eq!(seen.session.as_deref(), Some("session-1"));
    }
}
