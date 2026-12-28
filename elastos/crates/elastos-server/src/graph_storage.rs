//! The graph helper works with the storage engine that the storage helper keeps.
//!
//! The storage helper stops its engine after ten minutes without use, and only
//! its own requests count as use. The graph helper may read where the engine
//! answers and may write nothing, so it cannot say that it uses it. Home asks
//! the storage helper for a ready engine before each graph operation instead.
//! One operation takes less than six minutes, and only one runs at a time, so
//! the engine stays until each has ended.
use std::sync::{Arc, Weak};

use elastos_runtime::provider::dispatch::DispatchFence;
use elastos_runtime::provider::{
    Provider, ProviderError, ProviderRegistry, ResourceRequest, ResourceResponse,
};
use serde_json::{json, Value};

pub struct GraphWithStorage {
    graph: Arc<dyn Provider>,
    /// Weak, because the registry holds this provider.
    registry: Weak<ProviderRegistry>,
    turn: tokio::sync::Mutex<()>,
}

impl GraphWithStorage {
    pub fn new(graph: Arc<dyn Provider>, registry: &Arc<ProviderRegistry>) -> Self {
        Self {
            graph,
            registry: Arc::downgrade(registry),
            turn: tokio::sync::Mutex::new(()),
        }
    }

    /// Without an engine the graph helper refuses by itself and says why, so an
    /// answer that is not "ready" only goes to the log.
    async fn ready_engine(&self) {
        let Some(registry) = self.registry.upgrade() else {
            return;
        };
        let question = json!({"op": "ensure_started"});
        match registry.send_raw("ipfs", &question).await {
            Ok(answer) if answer["status"] == "ok" => {}
            Ok(answer) => tracing::warn!(
                code = answer["code"].as_str().unwrap_or("unknown"),
                "the storage engine is not ready for a graph operation"
            ),
            Err(error) => {
                tracing::warn!(%error, "the storage engine is not ready for a graph operation")
            }
        }
    }
}

#[async_trait::async_trait]
impl Provider for GraphWithStorage {
    async fn handle(&self, request: ResourceRequest) -> Result<ResourceResponse, ProviderError> {
        self.graph.handle(request).await
    }

    fn schemes(&self) -> Vec<&'static str> {
        self.graph.schemes()
    }

    fn name(&self) -> &'static str {
        self.graph.name()
    }

    async fn send_raw(&self, request: &Value) -> Result<Value, ProviderError> {
        self.send_raw_fenced(request, None).await
    }

    async fn send_raw_fenced(
        &self,
        request: &Value,
        fence: Option<DispatchFence>,
    ) -> Result<Value, ProviderError> {
        if !matches!(
            request["op"].as_str(),
            Some("export_graph" | "import_graph")
        ) {
            return self.graph.send_raw_fenced(request, fence).await;
        }
        let _turn = self.turn.lock().await;
        self.ready_engine().await;
        self.graph.send_raw_fenced(request, fence).await
    }

    async fn shutdown(&self) -> Result<(), ProviderError> {
        self.graph.shutdown().await
    }

    fn top_level_scheme(&self) -> bool {
        self.graph.top_level_scheme()
    }

    fn scheme_refusal(&self) -> Option<&'static str> {
        self.graph.scheme_refusal()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// Writes down each request it gets, when it starts and when it ends.
    struct Recorder {
        said: Arc<Mutex<Vec<String>>>,
        answer: Value,
    }

    #[async_trait::async_trait]
    impl Provider for Recorder {
        async fn handle(&self, _: ResourceRequest) -> Result<ResourceResponse, ProviderError> {
            Err(ProviderError::Provider("raw requests only".into()))
        }

        fn schemes(&self) -> Vec<&'static str> {
            Vec::new()
        }

        fn name(&self) -> &'static str {
            "recorder"
        }

        async fn send_raw(&self, request: &Value) -> Result<Value, ProviderError> {
            let op = request["op"].as_str().unwrap().to_string();
            self.said.lock().unwrap().push(op.clone());
            for _ in 0..8 {
                tokio::task::yield_now().await; // others get their turn while this one works
            }
            self.said.lock().unwrap().push(format!("{op} done"));
            Ok(self.answer.clone())
        }
    }

    async fn home(storage: Value) -> (Arc<ProviderRegistry>, Arc<Mutex<Vec<String>>>) {
        let (registry, said) = (Arc::new(ProviderRegistry::new()), Arc::default());
        let recorder = |answer| {
            Arc::new(Recorder {
                said: Arc::clone(&said),
                answer,
            })
        };
        let graph = GraphWithStorage::new(recorder(json!({"status": "ok"})), &registry);
        for (name, provider) in [
            ("ipfs", recorder(storage) as Arc<dyn Provider>),
            ("block-graph", Arc::new(graph)),
        ] {
            registry
                .register_sub_provider(name, provider)
                .await
                .unwrap();
        }
        (registry, said)
    }

    #[tokio::test]
    async fn each_graph_operation_starts_with_a_ready_engine() {
        let (registry, said) = home(json!({"status": "ok", "data": {"peer_id": "peer"}})).await;
        let (export, import) = (json!({"op": "export_graph"}), json!({"op": "import_graph"}));
        let (one, two) = tokio::join!(
            registry.send_raw("block-graph", &export),
            registry.send_raw("block-graph", &import),
        );
        assert_eq!(one.unwrap()["status"], "ok");
        assert_eq!(two.unwrap()["status"], "ok");
        // The second operation asks after the first has ended, not while it waits.
        let started = ["ensure_started", "ensure_started done"];
        let first = [started, ["export_graph", "export_graph done"]];
        let second = [started, ["import_graph", "import_graph done"]];
        assert_eq!(
            *said.lock().unwrap(),
            [first.concat(), second.concat()].concat()
        );
    }

    #[tokio::test]
    async fn a_question_about_the_graph_helper_starts_no_engine() {
        let (registry, said) = home(json!({"status": "ok"})).await;
        let status = json!({"op": "status"});
        registry.send_raw("block-graph", &status).await.unwrap();
        assert_eq!(*said.lock().unwrap(), ["status", "status done"]);
    }

    #[tokio::test]
    async fn without_an_engine_the_graph_helper_gives_the_answer_itself() {
        let refused = json!({"status": "error", "code": "kubo_unavailable"});
        let (registry, said) = home(refused).await;
        let import = json!({"op": "import_graph"});
        let answer = registry.send_raw("block-graph", &import).await.unwrap();
        assert_eq!(answer["status"], "ok");
        assert_eq!(said.lock().unwrap().last().unwrap(), "import_graph done");
    }
}
