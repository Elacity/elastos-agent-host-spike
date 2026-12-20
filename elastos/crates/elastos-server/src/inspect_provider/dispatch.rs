use std::sync::{Arc, Weak};

use elastos_common::localhost::{
    canonicalize_resource_uri, parse_local_service_uri, ELASTOS_NETWORK_NAMES,
};
use elastos_common::CapsuleManifest;
use elastos_runtime::invoke;
use elastos_runtime::provider::{
    ProviderInvocation, ProviderInvocationTransport, ProviderRegistry, ProviderTransfer,
};
use serde_json::{json, Value};

use super::{error, ok, InspectSource};
use crate::esp_binding::{esp_request_binding, EspRequestBinding};
use crate::provider_resource::WALLET_STATUS_RESOURCE;

fn approved_execution_policy() -> Value {
    json!({
        "schema": "elastos.inspect.execution-policy/v1",
        "mode": "approved_dispatch",
        "can_dispatch": true,
        "can_mutate": true,
        "approval_surface": "inbox",
    })
}

pub(super) fn provided_scheme(manifest: &CapsuleManifest) -> Option<String> {
    let uri = canonicalize_resource_uri(manifest.provides.as_deref()?);
    // The Wallet manifest declares its one public operation directly.
    if uri == WALLET_STATUS_RESOURCE {
        return Some("wallet".into());
    }
    let bare = uri.strip_suffix("/*").unwrap_or(&uri);
    if let Some((name, "")) = parse_local_service_uri(bare) {
        return (!bare.ends_with('/')).then(|| name.to_owned());
    }
    let name = bare.strip_prefix("elastos://")?;
    let numbered_exit = name
        .strip_prefix("exit:")
        .is_some_and(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()));
    (ELASTOS_NETWORK_NAMES.contains(&name) || numbered_exit).then(|| name.to_owned())
}

fn inspect_hidden_runtime_metadata_field(request: &Value) -> Option<&str> {
    request
        .as_object()?
        .keys()
        .find(|key| {
            key.starts_with("_runtime")
                || matches!(key.as_str(), "connect_ticket" | "carrier_route" | "carrier")
        })
        .map(String::as_str)
}

pub(super) async fn dispatch_approved(
    source: &Arc<dyn InspectSource>,
    registry: &Weak<ProviderRegistry>,
    request: &Value,
) -> Value {
    let id = request
        .get("id")
        .or_else(|| request.get("capsule_id"))
        .and_then(Value::as_str)
        .unwrap_or_default();
    if id.is_empty() {
        return error("invalid_request", "inspect dispatch requires id");
    }
    let operation = request
        .get("operation")
        .or_else(|| request.get("provider_operation"))
        .and_then(Value::as_str)
        .unwrap_or_default();
    if operation.is_empty() {
        return error("invalid_request", "inspect dispatch requires operation");
    }
    let Some(entry) = source.inspect_get(id).await else {
        return error("not_found", "inspect target not found");
    };
    let Some(manifest) = entry.manifest.as_ref() else {
        return error(
            "invalid_target",
            "inspect dispatch target is not manifest-backed",
        );
    };
    let Some(authority) = manifest.authority.as_ref() else {
        return error(
            "no_authority",
            "inspect target has no provider authority metadata",
        );
    };
    let Some(target) = provided_scheme(manifest) else {
        return error(
            "invalid_target",
            "inspect dispatch target has no provider scheme",
        );
    };
    let plan = match invoke::plan_provider_operation(authority, operation) {
        Ok(plan) => plan,
        Err(invoke::InvokeError::UnknownOperation(_)) => {
            return error(
                "unknown_operation",
                "operation is not declared by target authority",
            )
        }
        Err(invoke::InvokeError::UnknownDeclaredAction(action)) => {
            return error(
                "invalid_authority",
                &format!("unknown declared action: {action}"),
            )
        }
        Err(_) => return error("invalid_authority", "invalid authority metadata"),
    };
    let mut provider_request = request.get("request").cloned().unwrap_or_else(|| json!({}));
    if let Some(field) = inspect_hidden_runtime_metadata_field(&provider_request) {
        return error(
            "invalid_request",
            &format!("inspect dispatch request must not predeclare Runtime metadata field {field}"),
        );
    }
    if !provider_request.is_object() {
        return error(
            "invalid_request",
            "inspect dispatch request must be a JSON object",
        );
    }
    let request_binding = match request
        .get("request_binding")
        .cloned()
        .map(serde_json::from_value::<EspRequestBinding>)
    {
        Some(Ok(binding)) => binding,
        Some(Err(err)) => {
            return error(
                "invalid_request_binding",
                &format!("inspect dispatch request binding is invalid: {err}"),
            )
        }
        None => {
            return error(
                "invalid_request_binding",
                "inspect dispatch requires request binding",
            )
        }
    };
    let expected_binding = esp_request_binding(
        &request_binding.request_id,
        &request_binding.principal,
        id,
        None,
        operation,
        plan.resources.iter().cloned(),
        &provider_request,
    );
    if request_binding != expected_binding {
        return error(
            "request_binding_mismatch",
            "inspect dispatch request does not match its exact request binding",
        );
    }
    provider_request
        .as_object_mut()
        .expect("validated provider request object")
        .insert("op".to_string(), Value::String(operation.to_string()));

    let Some(registry) = registry.upgrade() else {
        return error(
            "runtime_unavailable",
            "inspect dispatch registry unavailable",
        );
    };
    match registry
        .invoke_provider(ProviderInvocation {
            source: "inspect".to_string(),
            target: target.clone(),
            op: operation.to_string(),
            request: provider_request,
            transfer: ProviderTransfer::Json,
            range: None,
            progress: None,
            transport: ProviderInvocationTransport::Local,
        })
        .await
    {
        Ok(provider_response) => {
            if provider_response.get("status").and_then(Value::as_str) != Some("ok") {
                return error(
                    "dispatch_failed",
                    provider_response
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("provider returned a non-success result"),
                );
            }
            ok(json!({
                "schema": "elastos.inspect.dispatch-result/v1",
                "mode": "provider_authority",
                "id": entry.id,
                "provider": entry.name,
                "target": target,
                "operation": operation,
                "request_binding": request_binding,
                "capabilities": plan.resources.iter().map(|resource| json!({
                    "resource": resource,
                    "actions": plan.actions.iter().map(ToString::to_string).collect::<Vec<_>>(),
                })).collect::<Vec<_>>(),
                "audit_events": plan.audit_events,
                "execution": approved_execution_policy(),
                "provider_response": provider_response,
            }))
        }
        Err(err) => error("dispatch_failed", &err.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inspect_provider::{CatalogInspectSource, InspectProvider};
    use elastos_runtime::provider::Provider;

    fn model_manifest() -> CapsuleManifest {
        serde_json::from_str(include_str!(
            "../../../../../capsules/model-provider/capsule.json"
        ))
        .unwrap()
    }

    #[tokio::test]
    async fn ns1_inspect_previews_and_checks_real_targets() {
        let capsules = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../capsules");
        let provider = InspectProvider::new(Arc::new(CatalogInspectSource::new(
            capsules,
            Weak::new(),
            Default::default(),
        )));
        let preview = provider
            .send_raw(&json!({
                "op": "plan", "scheme": "model", "operation": "offers_list",
                "request": {"nested": {"localhost://Users/*": ["a: b🌍"]}}
            }))
            .await
            .unwrap();
        assert_eq!(
            preview["data"]["capabilities"][0]["resource"],
            "localhost://model/offers"
        );
        assert_eq!(preview["data"]["dispatch"], false);
        for (id, op, code) in [
            ("webspace-provider", "read", "invalid_target"),
            ("wallet-provider", "status", "invalid_request_binding"),
        ] {
            let result = provider
                .send_raw(&json!({
                    "op": "dispatch_approved", "id": id, "operation": op
                }))
                .await
                .unwrap();
            assert_eq!(result["code"], code, "{result}");
        }
    }

    #[tokio::test]
    async fn ns1_built_inspect_uri_reaches_the_registered_provider() {
        use elastos_runtime::provider::{ProviderError, ResourceAction};
        let registry = Arc::new(ProviderRegistry::new());
        let source = CatalogInspectSource::new(
            Default::default(),
            Arc::downgrade(&registry),
            Default::default(),
        );
        let provider = Arc::new(InspectProvider::new(Arc::new(source)));
        registry
            .register_sub_provider("inspect", provider)
            .await
            .unwrap();
        let built =
            crate::provider_resource::build_capability_resource("inspect", "capsules", &json!({}))
                .unwrap();
        for uri in ["elastos://inspect/capsules", &built] {
            let registration = registry.registration_for_uri(uri).await;
            assert_eq!(
                registration.map(|row| row.provider).as_deref(),
                Some("inspect"),
                "{uri}"
            );
            // Inspect only accepts raw calls. Its own answer proves the URI reached it.
            let result = registry.route(uri, "app", ResourceAction::Read, None).await;
            assert!(
                matches!(&result, Err(ProviderError::Provider(message)) if message == "inspect provider supports raw runtime calls"),
                "{uri}: {result:?}"
            );
        }
    }

    #[test]
    fn ns1_provided_scheme_accepts_local_and_legacy_names() {
        let mut manifest = model_manifest();
        manifest.validate().unwrap();
        assert_eq!(provided_scheme(&manifest).as_deref(), Some("model"));
        for (uri, expected) in [
            ("localhost://model/*", "model"),
            ("localhost://models", "models"),
            ("localhost://demo-2/*", "demo-2"),
            ("elastos://model/*", "model"),
            ("elastos://demo-2", "demo-2"),
            ("localhost://wallet/meta/status", "wallet"),
            ("elastos://wallet/meta/status", "wallet"),
            ("elastos://chain/*", "chain"),
            ("elastos://peer", "peer"),
            ("elastos://exit:1/*", "exit:1"),
        ] {
            manifest.provides = Some(uri.into());
            assert_eq!(
                provided_scheme(&manifest).as_deref(),
                Some(expected),
                "{uri}"
            );
        }
    }

    #[test]
    fn ns1_provided_scheme_refuses_roots_and_invalid_targets() {
        let mut manifest = model_manifest();
        for uri in [
            "localhost://Users/*",
            "localhost://chain/*",
            "localhost://peer",
            "localhost://exit:1/*",
            "elastos://exit:bad/*",
            "https://model/*",
            "elastos://CHAIN/*",
            "elastos://exit:/*",
            "localhost://wallet/sign",
        ] {
            manifest.provides = Some(uri.into());
            assert_eq!(provided_scheme(&manifest), None, "{uri}");
        }
        let invalid_names = [
            "", "*", ".", "..", "MODEL", "myModel", "UsErS", "users", "[::1]",
        ];
        let suffixes = [
            "?x", "#x", "/", "/.", "/..", "/*?x", "/*#x", "//*", "/path/*",
        ];
        for prefix in ["localhost", "elastos"] {
            for suffix in suffixes {
                manifest.provides = Some(format!("{prefix}://model{suffix}"));
                assert_eq!(provided_scheme(&manifest), None, "{suffix}");
            }
            for name in invalid_names
                .iter()
                .chain(elastos_common::localhost::ALL_ROOTS)
            {
                let uri = format!("{prefix}://{name}");
                manifest.provides = Some(uri.clone());
                assert_eq!(provided_scheme(&manifest), None, "{uri}");
            }
        }
    }
}
