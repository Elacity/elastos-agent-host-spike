//! Bus-only IDs and bounded reads, through the real resource invoke path.
#![cfg(unix)]
use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};

struct ModelRead {
    calls: AtomicUsize,
    complete_after: usize,
    stall: bool,
    state: &'static str,
    requests: Mutex<Vec<serde_json::Value>>,
}

#[async_trait::async_trait]
impl Provider for ModelRead {
    async fn handle(&self, _: ResourceRequest) -> Result<ResourceResponse, ProviderError> {
        Err(ProviderError::Provider("raw model fixture".into()))
    }
    fn schemes(&self) -> Vec<&'static str> {
        vec!["model"]
    }
    fn name(&self) -> &'static str {
        "s1-model"
    }
    async fn send_raw(
        &self,
        request: &serde_json::Value,
    ) -> Result<serde_json::Value, ProviderError> {
        self.requests.lock().await.push(request.clone());
        let call = self.calls.fetch_add(1, Ordering::SeqCst);
        if self.stall {
            std::future::pending::<()>().await;
        }
        if request["op"] == "runs_create" {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_millis() as u64;
            if elastos_model_contract::validate_new_model_request_id(
                request["runtime_binding"]["request_id"].as_str().unwrap(),
                now,
                0,
            )
            .is_err()
            {
                return Ok(serde_json::json!({"status":"error", "code":"request_expired"}));
            }
        }
        Ok(serde_json::json!({"status":"ok", "data":{
            "status": if call >= self.complete_after { "completed" } else { self.state },
            "run_id": format!("run:sha256:{}", "a".repeat(64))
        }}))
    }
}

async fn fixture(
    complete_after: usize,
    stall: bool,
    state: &'static str,
) -> (BridgeContext, Arc<ModelRead>, tempfile::TempDir) {
    let (mut ctx, _, temp) = model_bus(Some(ALICE), "s1-guest").await;
    ctx.provider_registry = Arc::new(elastos_runtime::provider::ProviderRegistry::new());
    let provider = Arc::new(ModelRead {
        calls: AtomicUsize::new(0),
        complete_after,
        stall,
        state,
        requests: Mutex::new(vec![]),
    });
    ctx.provider_registry
        .register_sub_provider("model", provider.clone())
        .await
        .unwrap();
    (ctx, provider, temp)
}

fn get() -> serde_json::Value {
    serde_json::json!({"run_id":format!("run:sha256:{}", "a".repeat(64)), "request_id":""})
}

#[tokio::test]
async fn s1_bus_empty_ids_are_stamped_and_accepted() {
    let (ctx, provider, _temp) = fixture(0, false, "running").await;
    let mut create = model_create("m");
    create["request_id"] = serde_json::json!("");
    for (op, action, body) in [
        ("runs_create", Action::Execute, create),
        ("runs_get", Action::Read, get()),
    ] {
        let response = model_invoke(&ctx, op, action, body).await;
        assert_eq!(response["response"]["result"]["status"], "ok", "{response}");
    }
    let requests = provider.requests.lock().await;
    let ids: Vec<_> = requests
        .iter()
        .map(|r| r["runtime_binding"]["request_id"].as_str().unwrap())
        .collect();
    assert_eq!(ids.len(), 2);
    assert_ne!(ids[0], ids[1]);
    assert!(ids
        .iter()
        .all(|id| elastos_model_contract::model_request_issued_ms(id).is_some()));
}

#[tokio::test]
async fn s1_guest_expired_id_reaches_provider_unchanged_and_is_refused() {
    let (ctx, provider, _temp) = fixture(0, false, "running").await;
    let body = model_create("m");
    let response = model_invoke(&ctx, "runs_create", Action::Execute, body.clone()).await;
    assert_eq!(
        response["response"]["result"]["code"], "request_expired",
        "{response}"
    );
    let requests = provider.requests.lock().await;
    assert_eq!(
        requests[0]["runtime_binding"]["request_id"],
        body["request_id"]
    );
}

// Measure the provider deadline on Tokio time, independent of host scheduling.
#[tokio::test(start_paused = true)]
async fn s1_runs_get_wait_is_bounded_for_pending_and_stalled_providers() {
    for (stall, state) in [
        (false, "prepared"),
        (false, "running"),
        (false, "reconciling"),
        (true, "running"),
    ] {
        let (ctx, provider, _temp) = fixture(usize::MAX, stall, state).await;
        let start = tokio::time::Instant::now();
        let response = tokio::time::timeout(
            std::time::Duration::from_secs(4),
            model_invoke(&ctx, "runs_get", Action::Read, get()),
        )
        .await
        .expect("Bus read exceeded the outer bound");
        assert_eq!(
            response["response"]["result"]["code"], "model_run_wait_timeout",
            "{response}"
        );
        assert!(start.elapsed() >= std::time::Duration::from_secs(2));
        let calls = provider.calls.load(Ordering::SeqCst);
        // One initial read plus eight 250 ms intervals fit the two-second window.
        // When both futures are ready, the timeout may poll the read at the boundary.
        assert!((1..=9).contains(&calls), "polling must park: {calls}");
    }
}

#[tokio::test(start_paused = true)]
async fn s1_runs_get_parks_then_returns_completion() {
    let (ctx, provider, _temp) = fixture(1, false, "running").await;
    let start = tokio::time::Instant::now();
    let response = model_invoke(&ctx, "runs_get", Action::Read, get()).await;
    assert_eq!(
        response["response"]["result"]["data"]["status"], "completed",
        "{response}"
    );
    assert!(start.elapsed() >= std::time::Duration::from_millis(250));
    assert_eq!(provider.calls.load(Ordering::SeqCst), 2);
    let requests = provider.requests.lock().await;
    assert_eq!(requests[0], requests[1], "polls keep the same binding");
}

#[tokio::test]
async fn s1_runs_get_preserves_terminal_results() {
    for state in ["completed", "failed", "cancelled", "settlement_unknown"] {
        let (ctx, provider, _temp) = fixture(usize::MAX, false, state).await;
        let response = model_invoke(&ctx, "runs_get", Action::Read, get()).await;
        assert_eq!(response["response"]["result"]["data"]["status"], state);
        assert_eq!(provider.calls.load(Ordering::SeqCst), 1);
    }
}
