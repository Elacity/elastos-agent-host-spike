//! One of Home's own helper programs, started again when it has ended.
//!
//! It is asked for by a click, so that is when it is started again: at once the
//! first time, then after growing pauses, and not more often than a helper that
//! the owner approved. A request that was under way when the helper ended is
//! never repeated, because nobody knows how far it came.

use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use elastos_runtime::provider::bridge::BridgeError;
use elastos_runtime::provider::dispatch::DispatchFence;
use elastos_runtime::provider::{
    is_bridge_transport_failure, CapsuleProvider, Provider, ProviderBridge, ProviderError,
    ResourceRequest, ResourceResponse,
};
use serde_json::Value;
use tokio::time::Instant;

use crate::provider_install::{LIVE_START_ATTEMPTS, LIVE_START_BACKOFF_FLOOR};

type Started = Pin<Box<dyn Future<Output = anyhow::Result<Arc<ProviderBridge>>> + Send>>;

/// Starts the helper with every check that Home's own start makes.
pub type Start = Box<dyn Fn() -> Started + Send + Sync>;

pub struct OwnHelper {
    scheme: &'static str,
    start: Arc<Start>,
    state: Arc<tokio::sync::Mutex<State>>,
    closed: AtomicBool,
}

struct State {
    running: Option<Arc<Running>>,
    starts: u32,
    next_start: Instant,
}

struct Running {
    provider: CapsuleProvider,
    exit: Option<tokio::sync::watch::Receiver<Option<i32>>>,
    failed: AtomicBool,
}

impl Running {
    async fn new(bridge: Arc<ProviderBridge>, scheme: &'static str) -> Arc<Self> {
        Arc::new(Self {
            exit: bridge.clone_exit_watch().await,
            provider: CapsuleProvider::with_scheme(bridge, scheme),
            failed: AtomicBool::new(false),
        })
    }

    fn has_ended(&self) -> bool {
        self.failed.load(Ordering::Acquire)
            || self
                .exit
                .as_ref()
                .is_some_and(|exit| exit.borrow().is_some())
    }

    fn noted<T>(&self, answer: Result<T, ProviderError>) -> Result<T, ProviderError> {
        if answer.as_ref().is_err_and(is_bridge_transport_failure) {
            self.failed.store(true, Ordering::Release);
        }
        answer
    }
}

impl State {
    fn may_start(&mut self) -> bool {
        let now = Instant::now();
        if self.starts >= LIVE_START_ATTEMPTS || now < self.next_start {
            return false;
        }
        self.next_start = now + LIVE_START_BACKOFF_FLOOR * (1_u32 << self.starts);
        self.starts += 1;
        true
    }
}

impl OwnHelper {
    /// `first` is the helper of Home's start, or `None` when it did not come up.
    pub async fn new(
        scheme: &'static str,
        first: Option<Arc<ProviderBridge>>,
        start: Start,
    ) -> Self {
        let mut state = State {
            running: None,
            starts: 0,
            next_start: Instant::now(),
        };
        match first {
            Some(bridge) => state.running = Some(Running::new(bridge, scheme).await),
            None => {
                state.may_start();
            }
        }
        Self {
            scheme,
            start: Arc::new(start),
            state: Arc::new(tokio::sync::Mutex::new(state)),
            closed: AtomicBool::new(false),
        }
    }

    /// The helper that takes the next request. The one that has ended answers
    /// with its own failure while it may not be started again.
    async fn current(&self) -> Result<Arc<Running>, ProviderError> {
        let mut state = self.state.clone().lock_owned().await;
        let ended = state.running.as_ref().is_none_or(|now| now.has_ended());
        if ended && !self.closed.load(Ordering::Acquire) && state.may_start() {
            let (scheme, start) = (self.scheme, self.start.clone());
            // A caller that leaves does not stop a start halfway.
            let started = tokio::spawn(async move {
                tracing::warn!("the {scheme} helper does not run; starting it again");
                if let Some(ended) = &state.running {
                    let _ = ended.provider.shutdown().await;
                }
                match start().await {
                    Ok(bridge) => state.running = Some(Running::new(bridge, scheme).await),
                    Err(error) => tracing::warn!("the {scheme} helper did not start: {error:#}"),
                }
                state
            });
            state = started
                .await
                .map_err(|error| ProviderError::Provider(error.to_string()))?;
        }
        let running = state.running.clone();
        running.ok_or_else(|| ProviderError::Provider(BridgeError::ProcessExited.to_string()))
    }
}

#[async_trait::async_trait]
impl Provider for OwnHelper {
    async fn handle(&self, request: ResourceRequest) -> Result<ResourceResponse, ProviderError> {
        let running = self.current().await?;
        running.noted(running.provider.handle(request).await)
    }

    fn schemes(&self) -> Vec<&'static str> {
        vec![self.scheme]
    }

    fn name(&self) -> &'static str {
        "capsule-provider"
    }

    async fn send_raw(&self, request: &Value) -> Result<Value, ProviderError> {
        self.send_raw_fenced(request, DispatchFence::current())
            .await
    }

    async fn send_raw_fenced(
        &self,
        request: &Value,
        fence: Option<DispatchFence>,
    ) -> Result<Value, ProviderError> {
        let running = self.current().await?;
        running.noted(running.provider.send_raw_fenced(request, fence).await)
    }

    /// Home stops: what runs ends, and nothing is started after it.
    async fn shutdown(&self) -> Result<(), ProviderError> {
        self.closed.store(true, Ordering::Release);
        let running = self.state.lock().await.running.clone();
        match running {
            Some(running) => running.provider.shutdown().await,
            None => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU32;
    use std::time::Duration;

    /// A helper that has ended: it takes a request and closes its answer.
    fn ended() -> Arc<ProviderBridge> {
        Arc::new(ProviderBridge::from_io(
            tokio::io::empty(),
            tokio::io::sink(),
        ))
    }

    /// A helper that ends each time is started with growing pauses and then no
    /// more. One that did not come up with Home waits its first pause, and none
    /// is started after Home has stopped.
    #[tokio::test(start_paused = true)]
    async fn a_helper_that_ends_each_time_is_started_with_pauses_and_a_limit() {
        for first in [Some(ended()), None] {
            let starts = Arc::new(AtomicU32::new(0));
            let counted = starts.clone();
            let start: Start = Box::new(move || {
                counted.fetch_add(1, Ordering::AcqRel);
                Box::pin(async { Ok(ended()) })
            });
            let came_up = first.is_some();
            let helper = OwnHelper::new("object", first, start).await;
            let ask = async || {
                let answer = helper.send_raw(&serde_json::json!({"op": "status"})).await;
                assert!(is_bridge_transport_failure(&answer.unwrap_err()));
                starts.load(Ordering::Acquire)
            };
            // `starts` counts the starts after Home's own. That one is the first
            // of the four when it brought no helper.
            let limit = 3 + u32::from(came_up);
            assert_eq!(ask().await, 0);
            if came_up {
                assert_eq!(ask().await, 1);
            }
            for (done, pause) in [2, 4, 8, 3600].into_iter().enumerate() {
                let before = done as u32 + u32::from(came_up);
                tokio::time::advance(Duration::from_secs(pause) - Duration::from_millis(1)).await;
                assert_eq!(ask().await, before.min(limit));
                tokio::time::advance(Duration::from_millis(1)).await;
                assert_eq!(ask().await, (before + 1).min(limit), "{came_up} {pause}");
            }
        }
        let start: Start = Box::new(|| panic!("started after Home had stopped"));
        let helper = OwnHelper::new("object", Some(ended()), start).await;
        let _ = helper.shutdown().await;
        let answer = helper.send_raw(&serde_json::json!({"op": "status"})).await;
        assert!(is_bridge_transport_failure(&answer.unwrap_err()));
    }
}
