use super::*;

pub(super) fn remote_content_receipt_peer_selection_summary(
    peer_selection: Option<&serde_json::Value>,
) -> serde_json::Value {
    let Some(peer_selection) = peer_selection else {
        return serde_json::json!({"mode": "unknown"});
    };
    let replicas = remote_content_receipt_peer_selection_replicas_summary(peer_selection);
    let replica_count = peer_selection
        .get("replicas")
        .and_then(|value| value.as_array())
        .map(|replicas| replicas.len())
        .unwrap_or(0);
    let remote_replicas = peer_selection
        .get("replicas")
        .and_then(|value| value.as_array())
        .map(|replicas| {
            replicas
                .iter()
                .filter(|replica| {
                    replica.get("role").and_then(|value| value.as_str()) == Some("remote")
                })
                .count()
        })
        .unwrap_or(0);
    serde_json::json!({
        "mode": peer_selection
            .get("mode")
            .cloned()
            .unwrap_or(serde_json::Value::Null),
        "strategy": peer_selection
            .get("strategy")
            .cloned()
            .unwrap_or(serde_json::Value::Null),
        "live_multi_peer_proof": peer_selection
            .get("live_multi_peer_proof")
            .cloned()
            .unwrap_or(serde_json::Value::Bool(false)),
        "peer_reputation_policy": peer_selection
            .get("peer_reputation_policy")
            .cloned()
            .unwrap_or_else(default_carrier_peer_reputation_policy_json),
        "peer_attestation_exchange_policy": peer_selection
            .get("peer_attestation_exchange_policy")
            .cloned()
            .unwrap_or_else(default_carrier_peer_attestation_exchange_policy_json),
        "replica_count": replica_count,
        "remote_replicas": remote_replicas,
        "replica_summary_limit": MAX_REMOTE_RECEIPT_REPLICA_SUMMARY_ROWS,
        "replicas_truncated": replica_count > replicas.len(),
        "replicas": replicas,
    })
}

fn default_carrier_peer_reputation_policy_json() -> serde_json::Value {
    serde_json::json!({
        "schema": CARRIER_PEER_REPUTATION_SCHEMA,
        "policy": "not_reported",
        "scope": "content-availability",
        "status": "not_reported",
        "federation": {
            "configured": false,
            "cross_runtime_reputation": false,
        },
    })
}

fn default_carrier_peer_attestation_exchange_policy_json() -> serde_json::Value {
    serde_json::json!({
        "schema": CARRIER_PEER_ATTESTATION_EXCHANGE_POLICY_SCHEMA,
        "policy": "not_reported",
        "scope": "content-availability",
        "status": "not_reported",
        "attestation_exchange": {
            "configured": false,
            "signed_reputation_receipts": false,
            "third_party_attestations": false,
            "cross_runtime_trust_policy": false,
        },
    })
}

fn remote_content_receipt_peer_selection_replicas_summary(
    peer_selection: &serde_json::Value,
) -> Vec<serde_json::Value> {
    peer_selection
        .get("replicas")
        .and_then(|value| value.as_array())
        .into_iter()
        .flatten()
        .take(MAX_REMOTE_RECEIPT_REPLICA_SUMMARY_ROWS)
        .map(|replica| {
            serde_json::json!({
                "role": replica
                    .get("role")
                    .cloned()
                    .unwrap_or(serde_json::Value::Null),
                "node_did": replica
                    .get("node_did")
                    .cloned()
                    .unwrap_or(serde_json::Value::Null),
                "endpoint_id": replica
                    .get("endpoint_id")
                    .cloned()
                    .unwrap_or(serde_json::Value::Null),
                "score": replica
                    .get("score")
                    .cloned()
                    .unwrap_or(serde_json::Value::Null),
                "selection_reason": replica
                    .get("selection_reason")
                    .cloned()
                    .unwrap_or(serde_json::Value::Null),
                "local_reputation": replica
                    .get("local_reputation")
                    .cloned()
                    .unwrap_or(serde_json::Value::Null),
                "status": replica
                    .get("status")
                    .cloned()
                    .unwrap_or(serde_json::Value::Null),
            })
        })
        .collect()
}

pub(super) fn remote_content_receipt_quota_summary(
    quota: Option<&serde_json::Value>,
) -> serde_json::Value {
    let Some(quota) = quota else {
        return serde_json::json!({"policy": "unknown"});
    };
    serde_json::json!({
        "policy": quota.get("policy").cloned().unwrap_or(serde_json::Value::Null),
        "status": quota.get("status").cloned().unwrap_or(serde_json::Value::Null),
        "enforced": quota
            .get("enforced")
            .cloned()
            .unwrap_or(serde_json::Value::Bool(false)),
        "used_replicas": quota
            .get("used_replicas")
            .cloned()
            .unwrap_or(serde_json::Value::Null),
        "effective_max_replicas": quota
            .get("effective_max_replicas")
            .cloned()
            .unwrap_or(serde_json::Value::Null),
        "federated_quota_ledger_policy": quota
            .get("federated_quota_ledger_policy")
            .cloned()
            .unwrap_or_else(default_carrier_federated_quota_ledger_policy_json),
    })
}

pub(super) fn remote_content_receipt_repair_worker_summary(
    repair_worker: Option<&serde_json::Value>,
) -> serde_json::Value {
    let Some(repair_worker) = repair_worker else {
        return serde_json::json!({"status": "unknown"});
    };
    serde_json::json!({
        "scheduled": repair_worker
            .get("scheduled")
            .cloned()
            .unwrap_or(serde_json::Value::Bool(false)),
        "status": repair_worker
            .get("status")
            .cloned()
            .unwrap_or(serde_json::Value::Null),
        "worker": repair_worker
            .get("worker")
            .cloned()
            .unwrap_or(serde_json::Value::Null),
    })
}

pub(super) fn remote_content_receipt_repair_graph_summary(
    repair_graph: Option<&serde_json::Value>,
) -> serde_json::Value {
    let Some(repair_graph) = repair_graph else {
        return serde_json::json!({
            "schema": CONTENT_REPAIR_GRAPH_SCHEMA,
            "status": "not_reported",
        });
    };
    serde_json::json!({
        "schema": repair_graph
            .get("schema")
            .cloned()
            .unwrap_or_else(|| serde_json::Value::String(CONTENT_REPAIR_GRAPH_SCHEMA.to_string())),
        "policy": repair_graph
            .get("policy")
            .cloned()
            .unwrap_or(serde_json::Value::Null),
        "requested_kind": repair_graph
            .get("requested_kind")
            .cloned()
            .unwrap_or(serde_json::Value::Null),
        "status": repair_graph
            .get("status")
            .cloned()
            .unwrap_or(serde_json::Value::Null),
        "refuses_exact_fallback_for_arbitrary_dag": repair_graph
            .get("refuses_exact_fallback_for_arbitrary_dag")
            .cloned()
            .unwrap_or(serde_json::Value::Bool(false)),
    })
}

pub(super) fn remote_content_receipt_accounting_summary(
    accounting: Option<&serde_json::Value>,
) -> serde_json::Value {
    let Some(accounting) = accounting else {
        return serde_json::json!({"observed": false});
    };
    serde_json::json!({
        "schema": accounting
            .get("schema")
            .cloned()
            .unwrap_or(serde_json::Value::Null),
        "observed": accounting
            .get("observed")
            .cloned()
            .unwrap_or(serde_json::Value::Bool(false)),
        "files": accounting
            .get("files")
            .cloned()
            .unwrap_or(serde_json::Value::Null),
        "content_bytes": accounting
            .get("content_bytes")
            .cloned()
            .unwrap_or(serde_json::Value::Null),
        "replica_bytes_estimate": accounting
            .get("replica_bytes_estimate")
            .cloned()
            .unwrap_or(serde_json::Value::Null),
        "storage_quota_status": accounting
            .get("storage_quota")
            .and_then(|quota| quota.get("status"))
            .cloned()
            .unwrap_or(serde_json::Value::Null),
    })
}

pub(super) fn remote_content_receipt_abuse_controls_summary(
    abuse_controls: Option<&serde_json::Value>,
) -> serde_json::Value {
    let Some(abuse_controls) = abuse_controls else {
        return serde_json::json!({"policy": "unknown", "enforced": false});
    };
    serde_json::json!({
        "schema": abuse_controls
            .get("schema")
            .cloned()
            .unwrap_or(serde_json::Value::Null),
        "policy": abuse_controls
            .get("policy")
            .cloned()
            .unwrap_or(serde_json::Value::Null),
        "enforced": abuse_controls
            .get("enforced")
            .cloned()
            .unwrap_or(serde_json::Value::Bool(false)),
        "candidate_count": abuse_controls
            .get("candidate_count")
            .cloned()
            .unwrap_or(serde_json::Value::Null),
        "attempt_limit": abuse_controls
            .get("attempt_limit")
            .cloned()
            .unwrap_or(serde_json::Value::Null),
        "attempted_operations": abuse_controls
            .get("attempted_operations")
            .cloned()
            .unwrap_or(serde_json::Value::Null),
        "failed_operations": abuse_controls
            .get("failed_operations")
            .cloned()
            .unwrap_or(serde_json::Value::Null),
        "throttled": abuse_controls
            .get("throttled")
            .cloned()
            .unwrap_or(serde_json::Value::Bool(false)),
    })
}
