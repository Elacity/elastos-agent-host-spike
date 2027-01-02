use super::*;

impl Asker<'_> {
    async fn model_runtime(&self, id: &str) -> Result<Value, Refusal> {
        if !is_model(id) {
            return Err(refused(
                Why::NotFound,
                say!("server.this_model_is_not_on_the_list"),
            ));
        }
        let project = || {
            crate::api::capsule_inventory::preparation::model_runtime_projection(
                &self.state.data_dir,
                self.state.provider_registry.as_deref(),
                self.context,
                id,
                None,
            )
        };
        let runtime = project().await;
        let state = runtime["preparation"]["state"].as_str().unwrap_or("");
        let unfinished = matches!(
            state,
            "capacity_pending"
                | "reserved"
                | "preparing"
                | "verifying"
                | "admission_pending"
                | "uncertain"
        );
        let Some(operation_id) = runtime["preparation"]["operation_id"]
            .as_str()
            .filter(|_| unfinished)
        else {
            return Ok(runtime);
        };
        let owner = gateway_capsule_catalog::preparation_owner(&self.state.data_dir);
        let idle = |owner: &gateway_capsule_catalog::ModelPreparationOwner| {
            owner.worker.lock().map_or(true, |worker| {
                worker
                    .as_ref()
                    .is_none_or(tokio::task::JoinHandle::is_finished)
            })
        };
        let waiting = owner.as_ref().is_none_or(&idle);
        let request_id = format!("model-{}", uuid_like_token());
        let request = wanted(json!({
            "request_id": request_id,
            "capsule": MARKETPLACE_CAPSULE_ID,
            "interface": CATALOG_INTERFACE,
            "method": "content.status",
            "input": {"operation_id": operation_id},
        }));
        if let Ok(request) = request {
            let owner = owner.clone();
            let (state, headers) = self.at();
            let reply =
                capsule_interface_invoke(state, headers, owner.map(Extension), Json(request));
            let _ = heard(reply.await).await;
        }
        if waiting {
            if let Some(owner) = owner.as_ref() {
                let started = tokio::time::Instant::now();
                while !idle(owner) && started.elapsed() < std::time::Duration::from_secs(5) {
                    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                }
            }
        }
        Ok(project().await)
    }

    pub(super) async fn model(&self, id: &str) -> Result<Value, Refusal> {
        Ok(json!({"id": id, "runtime": model_state(&self.model_runtime(id).await?)}))
    }

    pub(super) async fn on_model(
        &self,
        id: &str,
        operation: &str,
        input: Value,
    ) -> Result<Value, Refusal> {
        let request_id = match operation {
            // A request of its own for each press, with the time it was made.
            "use" => format!("model-v1:{}:{}", now_ts() * 1000, uuid_like_token()),
            _ => format!("model-{}", uuid_like_token()),
        };
        let request = json!({
            "request_id": request_id,
            "capsule": MARKETPLACE_CAPSULE_ID,
            "interface": CATALOG_INTERFACE,
            "method": format!("content.{operation}"),
            "input": input,
        });
        let request = wanted(request)?;
        let owner = gateway_capsule_catalog::preparation_owner(&self.state.data_dir);
        let (state, headers) = self.at();
        let reply = capsule_interface_invoke(state, headers, owner.map(Extension), Json(request));
        heard(reply.await).await.ok(model_refusal)?;
        self.model(id).await
    }

    pub(super) async fn stop_model(&self, id: &str) -> Result<Value, Refusal> {
        let runtime = self.model_runtime(id).await?;
        let work = &runtime["preparation"];
        if matches!(
            work["state"].as_str(),
            Some("failed" | "cancelled" | "expired" | "reclaimed" | "admitted") | None
        ) {
            return Ok(json!({"id": id, "runtime": model_state(&runtime)}));
        }
        self.on_model(id, "cancel", json!({"operation_id": work["operation_id"]}))
            .await
    }
}
