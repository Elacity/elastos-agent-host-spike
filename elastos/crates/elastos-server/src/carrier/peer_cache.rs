//! Generation-tracked peer client cache for long-lived Carrier invocations.

use std::collections::BTreeMap;
use std::sync::Arc;

use anyhow::Result;
use tokio::sync::Mutex;

struct PeerCacheState<K, C> {
    generation: u64,
    clients: BTreeMap<K, Arc<C>>,
}

pub(super) struct PeerClientCache<K, C> {
    state: Mutex<PeerCacheState<K, C>>,
}

impl<K, C> Default for PeerClientCache<K, C> {
    fn default() -> Self {
        Self {
            state: Mutex::new(PeerCacheState {
                generation: 0,
                clients: BTreeMap::new(),
            }),
        }
    }
}

impl<K: Copy + Ord, C> PeerClientCache<K, C> {
    /// The kept client of this peer, or the one that `dial` brings. A peer that
    /// restarted or slept leaves a connection that carries nothing: `is_closed`
    /// says so, and it is replaced.
    pub(super) async fn connected_client_with(
        &self,
        peer: K,
        is_closed: fn(&C) -> bool,
        dial: impl std::future::Future<Output = Result<C>>,
    ) -> Result<Arc<C>> {
        let start_generation = {
            let mut cache = self.state.lock().await;
            if let Some(client) = cache.clients.get(&peer) {
                if !is_closed(client) {
                    return Ok(client.clone());
                }
                cache.clients.remove(&peer);
            }
            cache.generation
        };
        let client = Arc::new(dial.await?);
        let mut cache = self.state.lock().await;
        if cache.generation != start_generation {
            return Ok(client);
        }
        if let Some(existing) = cache.clients.get(&peer) {
            if !is_closed(existing) {
                return Ok(existing.clone());
            }
        }
        cache.clients.insert(peer, client.clone());
        Ok(client)
    }

    pub(super) async fn forget(&self, peer: K) {
        self.state.lock().await.clients.remove(&peer);
    }

    /// Forgets this connection, and not one that replaced it.
    pub(super) async fn forget_client(&self, peer: K, client: &Arc<C>) {
        let mut cache = self.state.lock().await;
        if cache
            .clients
            .get(&peer)
            .is_some_and(|kept| Arc::ptr_eq(kept, client))
        {
            cache.clients.remove(&peer);
        }
    }

    pub(super) async fn reset(&self) {
        let mut cache = self.state.lock().await;
        cache.generation = cache.generation.wrapping_add(1);
        cache.clients.clear();
    }

    #[cfg(test)]
    pub(super) async fn get(&self, peer: &K) -> Option<Arc<C>> {
        self.state.lock().await.clients.get(peer).cloned()
    }

    #[cfg(test)]
    pub(super) async fn keep_for_test(&self, peer: K, client: C) {
        self.state
            .lock()
            .await
            .clients
            .insert(peer, Arc::new(client));
    }

    #[cfg(test)]
    pub(super) async fn len(&self) -> usize {
        self.state.lock().await.clients.len()
    }
}
