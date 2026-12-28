//! The gossip topics of single shared items.
//!
//! Every item that this Home fetches or announces has a topic of its own. Chat
//! and Community name their topics and leave them; nobody leaves the topic of
//! an item. So these have places of their own, and a new item takes the place
//! of the one that was finished first: a fetched one before an announced one.

use std::sync::atomic::{AtomicU64, Ordering};

use super::*;

/// Every item that a restart announces again, and some that are only fetched.
pub(super) const MAX_CONTENT_TOPICS: usize = MAX_TOPICS + 28;

/// Counts the finished uses, so that two of them have an order.
static FINISHED: AtomicU64 = AtomicU64::new(1);

/// The joined topics of items. Each one is in `GossipState::topics` too.
#[derive(Default)]
pub(super) struct ContentTopics(HashMap<String, ContentTopic>);

struct ContentTopic {
    announced: bool,
    finished: Arc<AtomicU64>,
}

/// While this is held, the topic keeps its place.
pub(super) struct ContentTopicUse(Arc<AtomicU64>);

impl Drop for ContentTopicUse {
    fn drop(&mut self) {
        let now = FINISHED.fetch_add(1, Ordering::Relaxed);
        self.0.store(now, Ordering::Relaxed);
    }
}

impl ContentTopics {
    pub(super) fn len(&self) -> usize {
        self.0.len()
    }

    pub(super) fn clear(&mut self) {
        self.0.clear();
    }

    pub(super) fn forget(&mut self, topic: &str) {
        self.0.remove(topic);
    }

    /// Notes a topic that was joined for an item just now.
    pub(super) fn joined(&mut self, topic: &str) {
        self.0.entry(topic.to_string()).or_insert(ContentTopic {
            announced: false,
            finished: Arc::default(),
        });
    }

    /// `None` for a topic that was joined by its name and not for an item.
    pub(super) fn begin(&self, topic: &str) -> Option<ContentTopicUse> {
        let topic = self.0.get(topic)?;
        Some(ContentTopicUse(topic.finished.clone()))
    }

    pub(super) fn set_announced(&mut self, topic: &str, announced: bool) {
        if let Some(topic) = self.0.get_mut(topic) {
            topic.announced = announced;
        }
    }

    fn first_finished(&self) -> Option<String> {
        self.0
            .iter()
            .filter(|(_, topic)| Arc::strong_count(&topic.finished) == 1)
            .min_by_key(|(_, topic)| (topic.announced, topic.finished.load(Ordering::Relaxed)))
            .map(|(name, _)| name.clone())
    }
}

/// Leaves topics until one more item has a place. `false` when every place is
/// in use at this moment.
pub(super) async fn make_room(state: &mut GossipState) -> bool {
    while state.content_topics.len() >= MAX_CONTENT_TOPICS {
        let Some(topic) = state.content_topics.first_finished() else {
            return false;
        };
        if let Err(error) = leave_gossip_topic(state, &topic).await {
            warn!("carrier: the topic of an item could not be left: {error:#}");
            return false;
        }
    }
    true
}

#[cfg(test)]
#[path = "carrier_content_topics_tests.rs"]
mod tests;
