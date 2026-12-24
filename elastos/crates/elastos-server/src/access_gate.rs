//! Neutral rights check for a capsule that declares `access`.
//!
//! This module names no product, no contract address, and no product capsule.
//! A product adapter implements [`AccessGate`] and is installed on the Runtime.
//! With no adapter installed, [`DenyAllAccessGate`] refuses every check.

use async_trait::async_trait;
use elastos_common::{AccessPolicy, AccessProof};
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::{Mutex, RwLock};

/// How long a proof stays valid after the ownership check it reports.
const PROOF_SECONDS: u64 = 60;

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
    /// The owner has not allowed an address that the check has to ask.
    WebAccess(String),
    Unavailable(String),
}

/// What the text of [`AccessDenial::WebAccess`] begins with, so the text still
/// says that an owner can help.
const WEB_ACCESS: &str = "the rights check is unavailable until the owner allows it: ";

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
            Self::WebAccess(reason) => write!(formatter, "{WEB_ACCESS}{reason}"),
            Self::Unavailable(reason) => {
                write!(formatter, "the rights check is unavailable: {reason}")
            }
        }
    }
}

impl std::error::Error for AccessDenial {}

impl AccessDenial {
    /// The name of this refusal between Home's programs and on Home's page,
    /// which has its own words for each.
    pub(crate) fn code(&self) -> &'static str {
        match self {
            Self::NotConfigured | Self::UnsupportedChain(_) => "access_not_supported",
            Self::PrincipalRequired => "access_sign_in",
            Self::NoVerifiedWallet => "access_no_wallet",
            Self::OwnershipDenied => "access_not_held",
            Self::WebAccess(_) => "access_web",
            Self::Unavailable(_) => "access_unchecked",
        }
    }

    /// The code at the front of Runtime's answer, if a rights check refused.
    pub(crate) fn code_of(answer: &str) -> Option<&'static str> {
        let code = answer.split_once(": ")?.0;
        Self::from_code(code).map(|denial| denial.code())
    }

    /// The refusal a code names. A code does not carry the unsupported chain
    /// or why a check was unavailable.
    pub(crate) fn from_code(code: &str) -> Option<Self> {
        [
            Self::NotConfigured,
            Self::PrincipalRequired,
            Self::NoVerifiedWallet,
            Self::OwnershipDenied,
            Self::WebAccess("allow it in System > Models > Web access".into()),
            Self::Unavailable("try again".into()),
        ]
        .into_iter()
        .find(|known| known.code() == code)
    }

    /// The refusal behind a text that [`Display`](std::fmt::Display) wrote. A
    /// bundle's refusal keeps only the text.
    pub(crate) fn from_text(text: &str) -> Self {
        if let Some(chain) = text.strip_prefix("this Home has no rights check for chain ") {
            return Self::UnsupportedChain(chain.into());
        }
        if let Some(reason) = text.strip_prefix(WEB_ACCESS) {
            return Self::WebAccess(reason.into());
        }
        [
            Self::NotConfigured,
            Self::PrincipalRequired,
            Self::NoVerifiedWallet,
            Self::OwnershipDenied,
        ]
        .into_iter()
        .find(|known| known.to_string() == text)
        .unwrap_or_else(|| Self::Unavailable(text.into()))
    }
}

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

/// The check this Runtime uses now. Every clone sees a replacement.
#[derive(Clone)]
pub(crate) struct InstalledGate(Arc<RwLock<Arc<dyn AccessGate>>>);

impl Default for InstalledGate {
    fn default() -> Self {
        Self(Arc::new(RwLock::new(Arc::new(DenyAllAccessGate))))
    }
}

impl InstalledGate {
    pub(crate) async fn set(&self, gate: Arc<dyn AccessGate>) {
        *self.0.write().await = gate;
    }

    /// The one limit of every rights check, at launch and for a running app.
    /// All who wait for a check wait for this one, so a check that passed at
    /// launch is never too slow for the app that asks again.
    pub(crate) async fn check(&self, query: &AccessQuery) -> Result<AccessGrant, AccessDenial> {
        let gate = Arc::clone(&*self.0.read().await);
        tokio::time::timeout(
            crate::api::gateway::HOME_LAUNCH_LIMIT,
            gate.check_access(query),
        )
        .await
        .unwrap_or_else(|_| Err(AccessDenial::Unavailable("it took too long".into())))
    }
}

/// A launch that passed the check. While its app runs, every proof the app
/// asks for asks the check again, for the same person, item and session.
pub(crate) struct PaidLaunch {
    gate: InstalledGate,
    query: AccessQuery,
    /// Known to this launch only, so nobody can turn `holder` into a person.
    salt: [u8; 32],
    holder: String,
    /// One question at a time, so an app cannot flood the check.
    asking: Mutex<()>,
}

impl PaidLaunch {
    pub(crate) async fn open(
        gate: InstalledGate,
        query: AccessQuery,
    ) -> Result<Self, AccessDenial> {
        let grant = gate.check(&query).await?;
        let salt = rand::random();
        Ok(Self {
            gate,
            query,
            holder: holder_of(&salt, &grant.holder_did),
            salt,
            asking: Mutex::new(()),
        })
    }

    /// The person as this one start names them to its app, with the start and
    /// in every proof. An app learns who the person is only by asking for it.
    pub(crate) fn holder(&self) -> &str {
        &self.holder
    }

    /// The session exists only after the load, so it is bound then.
    pub(crate) fn for_session(mut self, session: &str) -> Self {
        self.query.session = Some(session.to_string());
        self
    }

    pub(crate) fn is_session(&self, session: &str) -> bool {
        self.query.session.as_deref() == Some(session)
    }

    /// Check ownership now and sign what it found over the app's challenge,
    /// with the key of the Home at `home`.
    pub(crate) async fn prove(
        &self,
        home: PathBuf,
        nonce: Vec<u8>,
    ) -> Result<serde_json::Value, AccessDenial> {
        let Ok(_one) = self.asking.try_lock() else {
            return Err(AccessDenial::Unavailable("a check is still open".into()));
        };
        let grant = self.gate.check(&self.query).await?;
        let holder = holder_of(&self.salt, &grant.holder_did);
        // The app was opened for this holder and no other.
        if holder != self.holder {
            return Err(AccessDenial::OwnershipDenied);
        }
        let item_id = self.query.policy.canonical_item_id();
        let session = self.query.session.clone().unwrap_or_default();
        tokio::task::spawn_blocking(move || sign(home, item_id, session, holder, grant, nonce))
            .await
            .ok()
            .flatten()
            .ok_or_else(|| AccessDenial::Unavailable("Home could not sign the proof".into()))
    }
}

fn holder_of(salt: &[u8; 32], holder_did: &str) -> String {
    use sha2::Digest;
    let mut hash = sha2::Sha256::new_with_prefix(b"elastos.paid-holder/v1\0");
    hash.update(salt);
    hash.update(holder_did);
    format!("holder:{}", hex::encode(hash.finalize()))
}

fn sign(
    home: PathBuf,
    item_id: String,
    session: String,
    holder: String,
    grant: AccessGrant,
    nonce: Vec<u8>,
) -> Option<serde_json::Value> {
    use ed25519_dalek::Signer;
    let (key, signer_did) = elastos_identity::load_existing_did(&home).ok()?;
    let checked_at = grant.checked_at;
    let expires_at = checked_at.checked_add(PROOF_SECONDS)?;
    // The challenge cannot extend the ownership decision.
    let now = std::time::UNIX_EPOCH.elapsed().ok()?.as_secs();
    if now < checked_at || now >= expires_at {
        return None;
    }
    let proof = AccessProof {
        item_id,
        holder_did: holder,
        block: grant.block,
        session,
        expires_at,
        signer_did,
        nonce,
    };
    let signature = key.sign(&proof.canonical_bytes().ok()?).to_bytes();
    Some(serde_json::json!({
        "proof": proof, "signature": signature.as_slice(), "checked_at": checked_at,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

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
            AccessDenial::WebAccess("allow chain.example".to_string()),
            AccessDenial::Unavailable("the check did not answer".to_string()),
        ];
        for denial in samples {
            assert_plain_words(&denial.to_string());
            let again = AccessDenial::from_text(&denial.to_string());
            assert_eq!(again.code(), denial.code());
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
        let denied = runtime.access_gate.check(&sample_query()).await;
        assert_eq!(denied, Err(AccessDenial::NotConfigured));

        let gate = Arc::new(EchoGate {
            block: 9_001,
            seen: Mutex::new(None),
        });
        runtime.set_access_gate(gate.clone()).await;
        let grant = runtime
            .access_gate
            .check(&sample_query())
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

    /// Never answers.
    struct StuckGate;

    #[async_trait]
    impl AccessGate for StuckGate {
        async fn check_access(&self, _query: &AccessQuery) -> Result<AccessGrant, AccessDenial> {
            std::future::pending().await
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_check_ends_with_the_launch_budget() {
        let gate = InstalledGate::default();
        gate.set(Arc::new(StuckGate)).await;
        let start = tokio::time::Instant::now();
        let refusal = gate.check(&sample_query()).await.unwrap_err();
        assert_eq!(start.elapsed(), crate::api::gateway::HOME_LAUNCH_LIMIT);
        assert_plain_words(&refusal.to_string());
        assert!(matches!(refusal, AccessDenial::Unavailable(_)));
    }

    /// Answers whatever the test last wrote.
    #[cfg(unix)]
    struct ScriptedGate(Mutex<Result<AccessGrant, AccessDenial>>);

    #[cfg(unix)]
    #[async_trait]
    impl AccessGate for ScriptedGate {
        async fn check_access(&self, query: &AccessQuery) -> Result<AccessGrant, AccessDenial> {
            if query.session.is_some() {
                tokio::task::yield_now().await;
            }
            self.0.lock().unwrap().clone()
        }
    }

    // Only Unix builds keep a Home identity on disk to sign with.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_running_app_is_judged_by_the_check_now() {
        let home = tempfile::tempdir().unwrap();
        elastos_identity::load_or_create_did(home.path()).unwrap();
        let now = std::time::UNIX_EPOCH.elapsed().unwrap().as_secs();
        let grant = |holder: &str, checked_at| AccessGrant {
            holder_did: holder.into(),
            block: 5,
            checked_at,
        };
        let script = Arc::new(ScriptedGate(Mutex::new(Ok(grant("did:example:a", now)))));
        let gate = InstalledGate::default();
        let refused = PaidLaunch::open(gate.clone(), sample_query()).await.err();
        assert_eq!(refused, Some(AccessDenial::NotConfigured));
        gate.set(script.clone()).await;
        let mut query = sample_query();
        query.session = None;
        let other = PaidLaunch::open(gate.clone(), query.clone()).await;
        let paid = PaidLaunch::open(gate, query).await.ok().unwrap();
        // Two starts for one person share no name, and neither says who it is.
        assert_ne!(other.ok().unwrap().holder(), paid.holder());
        assert!(!paid.holder().contains("did:"), "{}", paid.holder());
        assert!(!paid.is_session("one"));
        let paid = paid.for_session("one");
        assert!(paid.is_session("one") && !paid.is_session("two"));
        let prove = || paid.prove(home.path().into(), vec![9; 32]);
        let proof = prove().await.unwrap()["proof"].clone();
        assert_eq!(proof["session"], "one");
        assert_eq!(proof["holder_did"], paid.holder());

        // A second question waits for no one: it is refused.
        let (first, second) = tokio::join!(prove(), prove());
        assert!(first.is_ok());
        assert!(matches!(second, Err(AccessDenial::Unavailable(_))));

        // Another holder, a lost item, and an answer that is too old or from
        // the future each end in no proof.
        let cases = [
            (Ok(grant("did:example:b", now)), "does not hold"),
            (Err(AccessDenial::OwnershipDenied), "does not hold"),
            (Ok(grant("did:example:a", now - 60)), "could not sign"),
            (Ok(grant("did:example:a", now + 600)), "could not sign"),
            (Ok(grant("did:example:a", u64::MAX)), "could not sign"),
        ];
        for (answer, why) in cases {
            *script.0.lock().unwrap() = answer;
            let refusal = prove().await.unwrap_err().to_string();
            assert!(refusal.contains(why), "{refusal}");
        }
    }
}
