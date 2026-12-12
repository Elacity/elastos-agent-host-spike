//! Server policy owns provider claim identities; the registry owns atomic mutation.
use elastos_runtime::provider::{ClaimReplace, Provider, ProviderError, ProviderRegistry};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock, Weak};

pub use elastos_runtime::provider::RESERVED_SCHEMES;

type LiveClaimMap = HashMap<String, Vec<(Weak<dyn Provider>, ClaimOwner)>>;

fn live_claims() -> &'static Mutex<LiveClaimMap> {
    static LIVE_CLAIMS: OnceLock<Mutex<LiveClaimMap>> = OnceLock::new();
    LIVE_CLAIMS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn record_live_claim(schemes: &[&str], provider: &Arc<dyn Provider>, owner: &ClaimOwner) {
    let mut claims = live_claims()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    claims.retain(|_, entries| {
        entries.retain(|(weak, _)| weak.strong_count() > 0);
        !entries.is_empty()
    });
    for scheme in schemes {
        let normalized = scheme.trim().to_ascii_lowercase();
        if normalized.is_empty() {
            continue;
        }
        let entries = claims.entry(normalized).or_default();
        entries.retain(|(weak, _)| {
            weak.upgrade()
                .is_some_and(|held| !Arc::ptr_eq(&held, provider))
        });
        entries.push((Arc::downgrade(provider), owner.clone()));
    }
}

fn withdraw_live_claim(scheme: &str, prior: Option<&Arc<dyn Provider>>) {
    let mut claims = live_claims()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let normalized = scheme.trim().to_ascii_lowercase();
    if let (Some(prior), Some(entries)) = (prior, claims.get_mut(&normalized)) {
        entries.retain(|(weak, _)| {
            weak.upgrade()
                .is_some_and(|held| !Arc::ptr_eq(&held, prior))
        });
    }
    claims.retain(|_, entries| {
        entries.retain(|(weak, _)| weak.strong_count() > 0);
        !entries.is_empty()
    });
}

pub(crate) async fn claim_owner(registry: &ProviderRegistry, scheme: &str) -> Option<ClaimOwner> {
    live_claim(registry, scheme).await.map(|(owner, _)| owner)
}

pub(crate) async fn live_claim(
    registry: &ProviderRegistry,
    scheme: &str,
) -> Option<(ClaimOwner, Arc<dyn Provider>)> {
    if scheme.is_empty() || scheme.trim() != scheme {
        return None;
    }
    let normalized = scheme.to_ascii_lowercase();
    let (key, live) = registry.get_with_owner(&normalized).await?;
    let claims = live_claims()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    claims.get(&normalized)?.iter().find_map(|(weak, owner)| {
        let held = weak.upgrade()?;
        (Arc::ptr_eq(&held, &live) && owner.key().ok()? == key)
            .then(|| (owner.clone(), live.clone()))
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ClaimOwner {
    Builtin(&'static str),
    Capsule { name: String, instance: String },
}
impl ClaimOwner {
    pub(crate) fn canonical_key(&self) -> Result<String, ProviderError> {
        self.key()
    }

    fn key(&self) -> Result<String, ProviderError> {
        match self {
            Self::Builtin(name) => Ok(format!("builtin:{name}")),
            Self::Capsule { name, instance } if !name.trim().is_empty() && !name.contains(':') => {
                Ok(format!("capsule:{name}:{instance:?}"))
            }
            Self::Capsule { name, .. } => Err(ProviderError::PermissionDenied(format!(
                "invalid capsule claim '{name}'"
            ))),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct CapsuleClaim<'a> {
    owner: &'a ClaimOwner,
    prior: Option<&'a ClaimOwner>,
}

impl<'a> From<&'a ClaimOwner> for CapsuleClaim<'a> {
    fn from(owner: &'a ClaimOwner) -> Self {
        Self { owner, prior: None }
    }
}

impl<'a> From<(&'a ClaimOwner, Option<&'a ClaimOwner>)> for CapsuleClaim<'a> {
    fn from((owner, prior): (&'a ClaimOwner, Option<&'a ClaimOwner>)) -> Self {
        Self { owner, prior }
    }
}

pub async fn register_builtin(
    registry: &ProviderRegistry,
    name: &'static str,
    provider: Arc<dyn Provider>,
) -> Result<(), ProviderError> {
    let owner = ClaimOwner::Builtin(name);
    let schemes = provider.schemes();
    let retained = Arc::clone(&provider);
    let result = registry.register(&owner.key()?, provider, false).await;
    if result.is_ok() {
        record_live_claim(&schemes, &retained, &owner);
    }
    audit(&owner, &schemes, false, result)
}
pub async fn replace_builtin(
    registry: &ProviderRegistry,
    name: &'static str,
    provider: Arc<dyn Provider>,
) -> Result<(), ProviderError> {
    let owner = ClaimOwner::Builtin(name);
    let schemes = provider.schemes();
    let retained = Arc::clone(&provider);
    let result = registry.register(&owner.key()?, provider, true).await;
    if result.is_ok() {
        record_live_claim(&schemes, &retained, &owner);
    }
    audit(&owner, &schemes, false, result)
}
fn require_capsule_owner(owner: &ClaimOwner, schemes: &[&str]) -> Result<(), ProviderError> {
    if !matches!(owner, ClaimOwner::Capsule { .. }) {
        return Err(ProviderError::PermissionDenied(
            "capsule owner required".into(),
        ));
    }
    for scheme in schemes {
        let normalized = scheme.to_ascii_lowercase();
        if elastos_runtime::provider::scheme_is_reserved(&normalized) {
            return Err(ProviderError::PermissionDenied(format!(
                "reserved scheme '{scheme}'"
            )));
        }
    }
    Ok(())
}

pub async fn register_capsule(
    registry: &ProviderRegistry,
    claim: impl Into<CapsuleClaim<'_>>,
    provider: Arc<dyn Provider>,
) -> Result<(), ProviderError> {
    let CapsuleClaim { owner, prior } = claim.into();
    let retained = Arc::clone(&provider);
    let schemes = provider.schemes();
    let result = async {
        require_capsule_owner(owner, &schemes)?;
        if let Some(prior) = prior {
            require_capsule_owner(prior, &schemes)?;
        }
        let prior_key = prior.map(ClaimOwner::key).transpose()?;
        let replace = match prior_key.as_deref() {
            Some(prior) => ClaimReplace::Holder(prior),
            None => ClaimReplace::Own,
        };
        registry.register(&owner.key()?, provider, replace).await
    }
    .await;
    if result.is_ok() {
        record_live_claim(&schemes, &retained, owner);
    }
    audit(owner, &schemes, false, result)
}

pub async fn transfer_capsule(
    registry: &ProviderRegistry,
    from: &ClaimOwner,
    to: &ClaimOwner,
    provider: Arc<dyn Provider>,
) -> Result<(), ProviderError> {
    let schemes = provider.schemes();
    let retained = Arc::clone(&provider);
    let result = async {
        require_capsule_owner(from, &schemes)?;
        require_capsule_owner(to, &schemes)?;
        registry.transfer(&from.key()?, &to.key()?, provider).await
    }
    .await;
    if result.is_ok() {
        record_live_claim(&schemes, &retained, to);
    }
    audit(to, &schemes, false, result)
}

pub async fn unregister(
    registry: &ProviderRegistry,
    owner: &ClaimOwner,
    scheme: &str,
) -> Result<(), ProviderError> {
    let prior = registry.get(scheme).await;
    let result = async { registry.unregister(&owner.key()?, scheme).await }.await;
    if result.is_ok() {
        withdraw_live_claim(scheme, prior.as_ref());
    }
    audit(owner, &[scheme], true, result)
}

// Debug formatting keeps untrusted names on one audit line. Provider payloads stay private.
fn audit(
    owner: &ClaimOwner,
    schemes: &[&str],
    withdrawal: bool,
    result: Result<(), ProviderError>,
) -> Result<(), ProviderError> {
    match (&result, withdrawal) {
        (Ok(()), false) => {
            eprintln!("[provider-claims] granted schemes={schemes:?} owner={owner:?}")
        }
        (Ok(()), true) => {
            eprintln!("[provider-claims] withdrawal schemes={schemes:?} owner={owner:?}")
        }
        (Err(error), _) => eprintln!(
            "[provider-claims] refused schemes={schemes:?} owner={owner:?} reason={error:?}"
        ),
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use elastos_runtime::provider::{ResourceRequest, ResourceResponse};
    struct Claim(Vec<&'static str>);
    #[async_trait::async_trait]
    impl Provider for Claim {
        async fn handle(&self, _: ResourceRequest) -> Result<ResourceResponse, ProviderError> {
            Ok(ResourceResponse::Data(vec![]))
        }
        fn schemes(&self) -> Vec<&'static str> {
            self.0.clone()
        }
        fn name(&self) -> &'static str {
            "capsule-provider"
        }
    }
    fn capsule(name: &str, instance: Option<&str>) -> ClaimOwner {
        ClaimOwner::Capsule {
            name: name.into(),
            instance: instance.unwrap_or("fixture").to_string(),
        }
    }
    fn provider(schemes: Vec<&'static str>) -> Arc<dyn Provider> {
        Arc::new(Claim(schemes))
    }
    #[test]
    fn scheme_mutations_stay_in_provider_claims() {
        let sites = crate::provider_claims_tests::scheme_mutation_sites();
        let actual: Vec<_> = sites
            .iter()
            .map(|site| {
                (
                    std::path::Path::new(&site.file)
                        .file_name()
                        .unwrap()
                        .to_str()
                        .unwrap(),
                    site.function.as_str(),
                    site.label.as_str(),
                    site.count,
                )
            })
            .collect();
        assert_eq!(
            actual,
            [
                ("ipfs.rs", "prepare_capsule_from_cid", "register", 2),
                ("provider_claims.rs", "register_builtin", "register", 1),
                ("provider_claims.rs", "register_capsule", "register", 1),
                ("provider_claims.rs", "replace_builtin", "register", 1),
                ("provider_claims.rs", "transfer_capsule", "transfer", 1),
                ("provider_claims.rs", "unregister", "unregister", 1),
                ("provider_host.rs", "compose", "register", 1),
            ],
            "a scheme mutation site has no census row, or a row's site is gone"
        );
    }
    #[tokio::test]
    async fn server_claim_guard_invalid_claims_are_atomic() {
        let registry = ProviderRegistry::new();
        for (owner, schemes) in [
            ("", vec!["http"]),
            ("  ", vec!["http"]),
            ("owner", vec![]),
            ("owner", vec!["fresh", ""]),
            ("owner", vec!["fresh", "  "]),
            ("owner", vec!["http", "HTTP"]),
        ] {
            assert!(registry
                .register(owner, provider(schemes), false)
                .await
                .is_err());
            assert!(registry.schemes().await.is_empty());
        }
    }
    #[tokio::test]
    async fn whitespace_padded_scheme_is_refused_by_name() {
        let registry = ProviderRegistry::new();
        let first = provider(vec!["http"]);
        registry
            .register("owner", first.clone(), false)
            .await
            .unwrap();
        for scheme in [
            " http ",
            "http ",
            " http",
            "\thttp\n",
            "\u{00a0}http",
            " wallet ",
        ] {
            let error = registry
                .register("other", provider(vec!["fresh", scheme]), true)
                .await
                .unwrap_err();
            assert!(matches!(error, ProviderError::PermissionDenied(_)));
            assert!(error
                .to_string()
                .contains(&format!("invalid claim '{scheme}'")));
            assert_eq!(registry.schemes().await, vec!["http"]);
            assert!(Arc::ptr_eq(&registry.get("http").await.unwrap(), &first));
        }
    }
    #[tokio::test]
    async fn builtin_once_duplicate_refused_and_localhost_transitions() {
        let registry = ProviderRegistry::new();
        register_builtin(&registry, "localhost", provider(vec!["localhost"]))
            .await
            .unwrap();
        let error = register_builtin(&registry, "localhost", provider(vec!["localhost"]))
            .await
            .unwrap_err();
        assert!(error.to_string().contains("localhost"));
        replace_builtin(&registry, "localhost", provider(vec!["localhost"]))
            .await
            .unwrap();
        unregister(&registry, &ClaimOwner::Builtin("localhost"), "localhost")
            .await
            .unwrap();
        replace_builtin(&registry, "localhost", provider(vec!["localhost"]))
            .await
            .unwrap();
    }
    #[tokio::test]
    async fn own_reclaim_foreign_claim_and_withdrawal() {
        let registry = ProviderRegistry::new();
        let owner = capsule("app", Some("handle-a"));
        let first = provider(vec!["http"]);
        register_capsule(&registry, &owner, first.clone())
            .await
            .unwrap();
        for other in [
            capsule("other", Some("handle-a")),
            capsule("app", Some("handle-b")),
            capsule("app", None),
        ] {
            let error = register_capsule(&registry, &other, provider(vec!["http"]))
                .await
                .unwrap_err();
            assert!(error.to_string().contains("http"));
            let error = unregister(&registry, &other, "http").await.unwrap_err();
            assert!(error.to_string().contains("http"));
            assert!(Arc::ptr_eq(&registry.get("http").await.unwrap(), &first));
        }
        let second = provider(vec!["HTTP"]);
        register_capsule(&registry, &owner, second.clone())
            .await
            .unwrap();
        assert!(Arc::ptr_eq(&registry.get("http").await.unwrap(), &second));
        unregister(&registry, &owner, "HTTP").await.unwrap();
        unregister(&registry, &owner, "http").await.unwrap();
        assert!(registry.get("http").await.is_none());
    }
    #[tokio::test]
    async fn same_capsule_two_instances_keep_their_own_routes() {
        let registry = ProviderRegistry::new();
        let first_owner = capsule("app", Some("handle-1"));
        let second_owner = capsule("app", Some("handle-2"));
        let first = provider(vec!["http"]);
        register_capsule(&registry, &first_owner, first.clone())
            .await
            .unwrap();
        let error = register_capsule(&registry, &second_owner, provider(vec!["http"]))
            .await
            .unwrap_err();
        assert!(error.to_string().contains("http"));
        assert!(Arc::ptr_eq(&registry.get("http").await.unwrap(), &first));
        // A failed second launch owns nothing and cannot withdraw the first route.
        assert!(unregister(&registry, &second_owner, "http").await.is_err());
        unregister(&registry, &first_owner, "http").await.unwrap();
        let second = provider(vec!["http"]);
        register_capsule(&registry, &second_owner, second.clone())
            .await
            .unwrap();
        // A delayed stop from the first launch cannot withdraw the new route.
        assert!(unregister(&registry, &first_owner, "http").await.is_err());
        assert!(Arc::ptr_eq(&registry.get("http").await.unwrap(), &second));
        unregister(&registry, &second_owner, "http").await.unwrap();
        assert!(registry.schemes().await.is_empty());
    }
    #[tokio::test]
    async fn capsule_transfer_moves_the_claim_to_the_successor() {
        let registry = ProviderRegistry::new();
        let predecessor = capsule("old-cid", Some("1"));
        let successor = capsule("new-cid", Some("2"));
        let first = provider(vec!["example"]);
        register_capsule(&registry, &predecessor, first.clone())
            .await
            .unwrap();
        let error = transfer_capsule(
            &registry,
            &capsule("foreign", Some("9")),
            &successor,
            provider(vec!["example"]),
        )
        .await
        .unwrap_err();
        assert!(error.to_string().contains("example"));
        let (owner, current) = registry.get_with_owner("example").await.unwrap();
        assert!(owner.starts_with("capsule:old-cid:"), "{owner}");
        assert!(Arc::ptr_eq(&current, &first));
        let second = provider(vec!["example"]);
        transfer_capsule(&registry, &predecessor, &successor, second.clone())
            .await
            .unwrap();
        let (owner, current) = registry.get_with_owner("example").await.unwrap();
        assert!(owner.starts_with("capsule:new-cid:"), "{owner}");
        assert!(Arc::ptr_eq(&current, &second));
        assert!(unregister(&registry, &predecessor, "example")
            .await
            .is_err());
        unregister(&registry, &successor, "example").await.unwrap();
        assert!(registry.get("example").await.is_none());
    }

    #[tokio::test]
    async fn capsule_transfer_refuses_a_builtin_owner_and_a_reserved_scheme() {
        let registry = ProviderRegistry::new();
        let predecessor = capsule("old-cid", Some("1"));
        let successor = capsule("new-cid", Some("2"));
        let first = provider(vec!["example"]);
        register_capsule(&registry, &predecessor, first.clone())
            .await
            .unwrap();
        let builtin = ClaimOwner::Builtin("localhost");
        let refused = [
            (
                &builtin,
                &successor,
                vec!["example"],
                "capsule owner required",
            ),
            (
                &predecessor,
                &builtin,
                vec!["example"],
                "capsule owner required",
            ),
            (
                &predecessor,
                &successor,
                vec!["example", "documents"],
                "reserved scheme 'documents'",
            ),
        ];
        for (from, to, schemes, reason) in refused {
            let error = transfer_capsule(&registry, from, to, provider(schemes))
                .await
                .unwrap_err();
            assert!(error.to_string().contains(reason), "{reason}: {error}");
            let (owner, current) = registry.get_with_owner("example").await.unwrap();
            assert!(
                owner.starts_with("capsule:old-cid:"),
                "{owner} after {reason}"
            );
            assert!(Arc::ptr_eq(&current, &first));
        }
    }

    #[tokio::test]
    async fn claim_audit_fixture() {
        if std::env::var_os("ELASTOS_CLAIM_AUDIT_FIXTURE").is_none() {
            return;
        }
        let registry = ProviderRegistry::new();
        let owner = capsule("audit-app", Some("audit-handle"));
        register_capsule(&registry, &owner, provider(vec!["http"]))
            .await
            .unwrap();
        assert!(
            register_capsule(&registry, &owner, provider(vec!["localhost"]))
                .await
                .is_err()
        );
        unregister(&registry, &owner, "http").await.unwrap();
    }

    #[test]
    fn claim_audit_records_grant_withdrawal_and_refusal() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "provider_claims::tests::claim_audit_fixture",
                "--nocapture",
            ])
            .env("ELASTOS_CLAIM_AUDIT_FIXTURE", "1")
            .output()
            .unwrap();
        assert!(output.status.success());
        let stderr = String::from_utf8(output.stderr).unwrap();
        for (event, scheme) in [
            ("granted", "http"),
            ("refused", "localhost"),
            ("withdrawal", "http"),
        ] {
            let lines: Vec<_> = stderr
                .lines()
                .filter(|line| line.contains(&format!("[provider-claims] {event} ")))
                .collect();
            assert_eq!(lines.len(), 1, "{stderr}");
            assert!(
                lines[0].contains(scheme)
                    && lines[0].contains("audit-app")
                    && lines[0].contains("audit-handle"),
                "{stderr}"
            );
        }
    }

    #[tokio::test]
    async fn reserved_unheld_and_held_refused() {
        let registry = ProviderRegistry::new();
        for scheme in RESERVED_SCHEMES {
            let error = register_capsule(&registry, &capsule("app", None), provider(vec![scheme]))
                .await
                .unwrap_err();
            assert!(error.to_string().contains(scheme));
            assert!(registry.get(scheme).await.is_none());
            register_builtin(&registry, "fixture", provider(vec![scheme]))
                .await
                .unwrap();
            assert!(
                register_capsule(&registry, &capsule("app", None), provider(vec![scheme]))
                    .await
                    .is_err()
            );
        }
        assert!(register_capsule(
            &registry,
            &capsule("app", None),
            provider(vec!["LOCALHOST"])
        )
        .await
        .is_err());
    }
    #[tokio::test]
    async fn capsule_cannot_claim_builtin_targets_by_name() {
        for scheme in [
            "wallet",
            "did",
            "model",
            "ipfs",
            "peer",
            "chain",
            "availability",
            "object",
            "exit",
            "net",
            "browser-engine",
            "block-graph",
            "tunnel",
            "storage",
            "namespace",
            "message",
            "library",
            "drm",
            "rights",
            "key",
            "decrypt",
            "protect",
            "media",
            "custody",
            "protected-content-decrypt",
            "collaboration.history",
            "collaboration.shared",
            "launch",
            "operator-drive-adapter",
        ] {
            let registry = ProviderRegistry::new();
            for claimed in [
                scheme,
                Box::leak(scheme.to_ascii_uppercase().into_boxed_str()),
            ] {
                let error = register_capsule(
                    &registry,
                    &capsule("app", None),
                    provider(vec!["fresh", claimed]),
                )
                .await
                .unwrap_err();
                assert!(error.to_string().contains(claimed), "{claimed}: {error}");
                assert!(
                    registry.schemes().await.is_empty(),
                    "atomic refusal: {claimed}"
                );
            }
        }
    }
    #[tokio::test]
    async fn malformed_owner_refused() {
        let registry = ProviderRegistry::new();
        for name in ["", "  ", "a:b"] {
            assert!(
                register_capsule(&registry, &capsule(name, None), provider(vec!["http"]))
                    .await
                    .is_err()
            );
        }
        assert!(register_capsule(
            &registry,
            &ClaimOwner::Builtin("app"),
            provider(vec!["http"])
        )
        .await
        .is_err());
        assert_ne!(
            capsule("a", None).key().unwrap(),
            capsule("a", Some("None")).key().unwrap()
        );
        assert_ne!(
            capsule("a", None).key().unwrap(),
            ClaimOwner::Builtin("a").key().unwrap()
        );
    }
    #[tokio::test]
    async fn capsule_holder_handoff_transfers_owner_atomically() {
        let registry = ProviderRegistry::new();
        let old = capsule("cid-old", Some("1"));
        let new = capsule("cid-new", Some("2"));
        let other = capsule("cid-other", Some("3"));
        let first = provider(vec!["fresh"]);
        register_capsule(&registry, &old, first.clone())
            .await
            .unwrap();
        for bad_prior in [
            &other,
            &ClaimOwner::Builtin("app"),
            &capsule("bad:name", None),
        ] {
            assert!(
                register_capsule(&registry, (&new, Some(bad_prior)), provider(vec!["fresh"]),)
                    .await
                    .is_err()
            );
        }
        let (held_owner, held_provider) = registry.get_with_owner("fresh").await.unwrap();
        assert_eq!(held_owner, old.key().unwrap());
        assert!(Arc::ptr_eq(&held_provider, &first));

        let second = provider(vec!["fresh"]);
        register_capsule(&registry, (&new, Some(&old)), second.clone())
            .await
            .unwrap();
        let (held_owner, held_provider) = registry.get_with_owner("fresh").await.unwrap();
        assert_eq!(held_owner, new.key().unwrap());
        assert!(Arc::ptr_eq(&held_provider, &second));
        assert!(unregister(&registry, &old, "fresh").await.is_err());
        unregister(&registry, &new, "fresh").await.unwrap();
        assert!(registry.get("fresh").await.is_none());
    }
}
