//! Server policy owns provider claim identities; the registry owns atomic mutation.
use elastos_runtime::provider::{
    Provider, ProviderError, ProviderRegistry, RESERVED_RUNTIME_PROVIDER_TARGETS,
    RESERVED_SUB_NAMES,
};
use std::sync::Arc;

pub const RESERVED_SCHEMES: &[&str] = &[
    "launch",
    "operator-drive-adapter",
    "localhost",
    "elastos",
    "webspace",
    "content",
    "documents",
    "inspect",
    "collaboration",
    "collaboration-direct",
    "collaboration-profile",
];

#[derive(Clone, Debug)]
pub enum ClaimOwner {
    Builtin(&'static str),
    Capsule {
        name: String,
        signer_did: Option<String>,
    },
}
impl ClaimOwner {
    fn key(&self) -> Result<String, ProviderError> {
        match self {
            Self::Builtin(name) => Ok(format!("builtin:{name}")),
            Self::Capsule { name, signer_did }
                if !name.trim().is_empty() && !name.contains(':') =>
            {
                Ok(format!("capsule:{name}:{signer_did:?}"))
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
    registry
        .register(&ClaimOwner::Builtin(name).key()?, provider, false)
        .await
}
pub async fn replace_builtin(
    registry: &ProviderRegistry,
    name: &'static str,
    provider: Arc<dyn Provider>,
) -> Result<(), ProviderError> {
    registry
        .register(&ClaimOwner::Builtin(name).key()?, provider, true)
        .await
}
pub async fn register_capsule(
    registry: &ProviderRegistry,
    owner: &ClaimOwner,
    provider: Arc<dyn Provider>,
) -> Result<(), ProviderError> {
    if !matches!(owner, ClaimOwner::Capsule { .. }) {
        return Err(ProviderError::PermissionDenied(
            "capsule owner required".into(),
        ));
    }
    for scheme in provider.schemes() {
        let normalized = scheme.to_ascii_lowercase();
        if [
            RESERVED_SCHEMES,
            RESERVED_SUB_NAMES,
            RESERVED_RUNTIME_PROVIDER_TARGETS,
        ]
        .iter()
        .any(|reserved| reserved.contains(&normalized.as_str()))
        {
            return Err(ProviderError::PermissionDenied(format!(
                "reserved scheme '{scheme}'"
            )));
        }
    }
    registry.register(&owner.key()?, provider, true).await
}
pub async fn unregister(
    registry: &ProviderRegistry,
    owner: &ClaimOwner,
    scheme: &str,
) -> Result<(), ProviderError> {
    registry.unregister(&owner.key()?, scheme).await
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
    fn capsule(name: &str, signer: Option<&str>) -> ClaimOwner {
        ClaimOwner::Capsule {
            name: name.into(),
            signer_did: signer.map(str::to_string),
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
    async fn claim_guard_invalid_claims_are_atomic() {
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
        let owner = capsule("app", Some("did:a"));
        let first = provider(vec!["http"]);
        register_capsule(&registry, &owner, first.clone())
            .await
            .unwrap();
        for other in [
            capsule("other", Some("did:a")),
            capsule("app", Some("did:b")),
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
