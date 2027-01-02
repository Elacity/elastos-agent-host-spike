use super::*;

const ESP_INITIALIZE_SCHEMA: &str = "elastos.esp.initialize/v0";
const ESP_PROTOCOL: &str = "elastos-shell-protocol";
const ESP_VERSION: &str = "0";
const ESP_TRANSPORT: &str = "http-json";
const ESP_TRANSPORT_SCOPE: &str = "local_runtime_adapter";

const SUPPORTED_SCHEMAS: &[&str] = &[
    "elastos.capsules.catalog/v1",
    "elastos.capsules.interfaces/v1",
    "elastos.inspect.capsules/v1",
    "elastos.inspect.object/v1",
    "elastos.inspect.gate-preview/v1",
    "elastos.inspect.action-request/v1",
    "elastos.inspect.action-result/v1",
    "elastos.esp.request-binding/v1",
    "elastos.inspect.dispatch-result/v1",
    "elastos.capsules.invoke-result/v1",
];

const FACTS: &[EspFact] = &[
    EspFact {
        family: "capsule_catalog",
        schema: "elastos.capsules.catalog/v1",
        operation: "capsules.catalog",
        method: "GET",
        route: "/api/capsules/catalog",
        auth: "Home, System, Marketplace, or launchable shell token",
        authority: say!("server.read_only_installed_capsule_and_affordance"),
    },
    EspFact {
        family: "capsule_interfaces",
        schema: "elastos.capsules.interfaces/v1",
        operation: "capsules.interfaces",
        method: "GET",
        route: "/api/capsules/interfaces",
        auth: "Home, System, Marketplace, or launchable shell token",
        authority: say!("server.read_only_interface_registry_derived_from"),
    },
    EspFact {
        family: "inspect_capsules",
        schema: "elastos.inspect.capsules/v1",
        operation: "inspect.capsules",
        method: "POST",
        route: "/api/provider/inspect/capsules",
        auth: "System launch token",
        authority: say!("server.system_mirror_list_ordinary_capsules_do_not"),
    },
    EspFact {
        family: "inspect_object",
        schema: "elastos.inspect.object/v1",
        operation: "inspect.object",
        method: "POST",
        route: "/api/provider/inspect/capsule",
        auth: "System launch token",
        authority: say!("server.redacted_capsule_provider_object_projection"),
    },
    EspFact {
        family: "gate_preview",
        schema: "elastos.inspect.gate-preview/v1",
        operation: "inspect.gate_preview",
        method: "POST",
        route: "/api/provider/inspect/plan",
        auth: "System launch token",
        authority: say!("server.preview_only_authority_reflection_cannot"),
    },
    EspFact {
        family: "inspect_action_request",
        schema: "elastos.inspect.action-request/v1",
        operation: "inspect.request_act",
        method: "POST",
        route: "/api/provider/inspect/request_act",
        auth: "System launch token",
        authority: say!("server.creates_a_principal_bound_inbox_approval"),
    },
];

const VERBS: &[EspVerb] = &[
    EspVerb {
        name: "inspect.request_act",
        method: "POST",
        route: "/api/provider/inspect/request_act",
        auth: "System launch token",
        effect: say!("server.stores_a_pending_inspector_action_request"),
        gate: say!("server.inbox_approval_required_before_dispatch"),
    },
    EspVerb {
        name: "inbox.approve_inspect_action",
        method: "POST",
        route: "/api/apps/inbox/actions",
        auth: "Inbox launch token plus fresh same-principal passkey Home token",
        effect: say!("server.revalidates_the_exact_request_binding_and"),
        gate: say!("server.fails_closed_when_request_body_authority_plan"),
    },
    EspVerb {
        name: "inbox.deny_inspect_action",
        method: "POST",
        route: "/api/apps/inbox/actions",
        auth: "Inbox launch token",
        effect: say!("server.marks_only_the_exactly_bound_inspector_action"),
        gate: say!("server.fail_safe_direction_only_denial_never_mutates"),
    },
    EspVerb {
        name: "capsule.invoke_runtime_policy_affordance",
        method: "POST",
        route: "/api/capsules/interfaces/invoke",
        auth: "Target capsule launch token",
        effect: say!("server.invokes_only_executable_generic_runtime"),
        gate: say!("server.provider_path_only_unbound_unknown_and"),
    },
];

const INVARIANTS: &[&str] = &[
    say!("server.esp_is_a_projection_and_consent_surface_not"),
    say!("server.facts_name_existing_runtime_routes_the_route"),
    "HTTP method and route fields describe the current local adapter, not the ESP authority model.",
    say!("server.future_carrier_transport_may_expose_the_same"),
    say!("server.preview_only_facts_must_not_mutate_or"),
    say!("server.approved_dispatch_must_go_through_inbox"),
    say!("server.shells_must_ignore_unknown_fact_fields_and"),
    say!("server.verification_proves_evidence_only_it_does_not"),
    say!("server.declared_risk_is_advisory_metadata_runtime"),
    say!("server.missing_trust_permission_binding_or_policy"),
    say!("server.routes_frames_iframe_placement_and_http"),
    say!("server.effect_completion_requires_an_exact_request"),
];

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct EspInitializeRequest {
    #[serde(default)]
    esp_version: Option<String>,
    #[serde(default)]
    accepts: Vec<String>,
}

#[derive(Debug, Serialize)]
struct EspFact {
    family: &'static str,
    schema: &'static str,
    operation: &'static str,
    method: &'static str,
    route: &'static str,
    auth: &'static str,
    authority: &'static str,
}

#[derive(Debug, Serialize)]
struct EspVerb {
    name: &'static str,
    method: &'static str,
    route: &'static str,
    auth: &'static str,
    effect: &'static str,
    gate: &'static str,
}

#[derive(Debug, Serialize)]
struct EspInitializeResponse {
    schema: &'static str,
    protocol: &'static str,
    esp_version: &'static str,
    transport: &'static str,
    transport_scope: &'static str,
    supported_schemas: &'static [&'static str],
    facts: &'static [EspFact],
    verbs: &'static [EspVerb],
    invariants: &'static [&'static str],
    accepted: Vec<String>,
    unsupported: Vec<String>,
}

pub(super) async fn esp_descriptor() -> Response {
    Json(esp_initialize_response(&[])).into_response()
}

pub(super) async fn esp_initialize(Json(request): Json<EspInitializeRequest>) -> Response {
    let version = request.esp_version.as_deref().unwrap_or(ESP_VERSION);
    if version != ESP_VERSION {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({
                "schema": ESP_INITIALIZE_SCHEMA,
                "status": "error",
                "code": "unsupported_esp_version",
                "supported": [ESP_VERSION],
            })),
        )
            .into_response();
    }
    Json(esp_initialize_response(&request.accepts)).into_response()
}

fn esp_initialize_response(accepts: &[String]) -> EspInitializeResponse {
    let mut accepted = Vec::new();
    let mut unsupported = Vec::new();
    for schema in accepts {
        if SUPPORTED_SCHEMAS.contains(&schema.as_str()) {
            accepted.push(schema.clone());
        } else {
            unsupported.push(schema.clone());
        }
    }

    EspInitializeResponse {
        schema: ESP_INITIALIZE_SCHEMA,
        protocol: ESP_PROTOCOL,
        esp_version: ESP_VERSION,
        transport: ESP_TRANSPORT,
        transport_scope: ESP_TRANSPORT_SCOPE,
        supported_schemas: SUPPORTED_SCHEMAS,
        facts: FACTS,
        verbs: VERBS,
        invariants: INVARIANTS,
        accepted,
        unsupported,
    }
}
