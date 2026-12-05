//! Server policy owns provider claim identities; the registry owns atomic mutation.
use elastos_runtime::provider::{Provider, ProviderError, ProviderRegistry};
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
    let live = registry.get(&normalized).await?;
    let claims = live_claims()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    claims.get(&normalized)?.iter().find_map(|(weak, owner)| {
        let held = weak.upgrade()?;
        Arc::ptr_eq(&held, &live).then(|| (owner.clone(), live.clone()))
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
pub async fn register_capsule(
    registry: &ProviderRegistry,
    owner: &ClaimOwner,
    provider: Arc<dyn Provider>,
) -> Result<(), ProviderError> {
    let schemes = provider.schemes();
    let retained = Arc::clone(&provider);
    let result = async {
        if !matches!(owner, ClaimOwner::Capsule { .. }) {
            return Err(ProviderError::PermissionDenied(
                "capsule owner required".into(),
            ));
        }
        for scheme in &schemes {
            let normalized = scheme.to_ascii_lowercase();
            if elastos_runtime::provider::scheme_is_reserved(&normalized) {
                return Err(ProviderError::PermissionDenied(format!(
                    "reserved scheme '{scheme}'"
                )));
            }
        }
        registry.register(&owner.key()?, provider, true).await
    }
    .await;
    if result.is_ok() {
        record_live_claim(&schemes, &retained, owner);
    }
    audit(owner, &schemes, false, result)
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
                ("provider_claims.rs", "unregister", "unregister", 1),
                ("provider_host.rs", "compose", "register", 1),
            ],
            "scheme mutations and the two separate cache/host APIs"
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
}
