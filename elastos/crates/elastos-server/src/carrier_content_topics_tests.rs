use super::super::tests::{
    register_pinned_ipfs, shutdown_test_carrier_node, MockCarrierProviderPlaneInvoker,
};
use super::*;

fn cid(number: u32) -> String {
    let mut bytes = vec![0x12, 0x20];
    bytes.extend_from_slice(&Sha256::digest(number.to_le_bytes()));
    let hash = cid::multihash::Multihash::<64>::from_bytes(&bytes).unwrap();
    cid::Cid::new_v1(0x55, hash).to_string()
}

fn topic(number: u32) -> String {
    content_availability_topic_name(&cid(number))
}

struct Home {
    dir: tempfile::TempDir,
    registry: Arc<ProviderRegistry>,
    node: CarrierNode,
    availability: CarrierAvailabilityProvider,
}

/// A Home whose own store has every item, and the holders it announced before.
async fn home(seed: u8, announced: std::ops::Range<u32>) -> Home {
    let dir = tempfile::tempdir().unwrap();
    for number in announced {
        let cid = cid(number);
        record_local_holder_announcement(
            dir.path(),
            LocalHolderAnnouncement {
                uri: format!("elastos://{cid}"),
                cid,
                policy: "network_default".into(),
                object_did: None,
                publisher_did: None,
            },
        )
        .unwrap();
    }
    let registry = Arc::new(ProviderRegistry::new());
    registry
        .set_carrier_invoker(Arc::new(MockCarrierProviderPlaneInvoker::default()))
        .await;
    register_pinned_ipfs(&registry).await;
    let (key, did) = elastos_identity::derive_did(&[seed; 32]);
    let node = start_isolated_carrier_node_with_registry(
        &key,
        &did,
        dir.path().to_path_buf(),
        Some(Arc::downgrade(&registry)),
    )
    .await
    .unwrap();
    let availability = CarrierAvailabilityProvider::with_provider_registry_and_data_dir(
        node.gossip_state.clone(),
        Arc::downgrade(&registry),
        dir.path().to_path_buf(),
    );
    Home {
        dir,
        registry,
        node,
        availability,
    }
}

impl Home {
    /// Nobody has the item, so the answer is that no holder was found.
    async fn fetch(&self, number: u32) {
        let answer = self
            .availability
            .send_raw(&serde_json::json!({
                "op": "fetch", "cid": cid(number), "known_holders_only": true
            }))
            .await
            .unwrap();
        assert_eq!(
            answer["code"], CARRIER_FETCH_NO_HOLDER_CODE,
            "{number}: {answer}"
        );
    }

    async fn join_community(&self) {
        let answer = CarrierGossipProvider::new(self.node.gossip_state.clone())
            .send_raw(&serde_json::json!({
                "op": "gossip_join_exact", "topic": "__test/community", "peers": []
            }))
            .await
            .unwrap();
        assert_eq!(answer["status"], "ok", "{answer}");
    }

    /// Everything that a topic holds in memory is there for `items` topics of
    /// items and the `named` others, and for no more.
    async fn holds(&self, items: usize, named: usize) {
        let state = self.node.gossip_state.lock().await;
        assert_eq!(state.content_topics.len(), items);
        assert_eq!(state.joined_topics.len(), items + named);
        // The notices of new apps have one more that nobody joins by name.
        let own = usize::from(state.senders.contains_key(TOPIC));
        assert_eq!(state.senders.len(), items + named + own);
        assert_eq!(state.receiver_tasks.len(), items + named + own);
        assert_eq!(state.topic_joins.len(), items + named + own);
        assert_eq!(state.buffers.lock().await.len(), items + named + own);
    }

    async fn has(&self, number: u32) -> bool {
        let state = self.node.gossip_state.lock().await;
        state.senders.contains_key(&topic(number))
    }

    async fn end(self) {
        let Self {
            dir,
            registry,
            node,
            availability,
        } = self;
        drop(availability);
        shutdown_test_carrier_node(node).await;
        drop((registry, dir));
    }
}

#[test]
fn the_security_document_names_both_limits() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../SECURITY.md");
    let text = std::fs::read_to_string(path).unwrap();
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let limits =
        format!("at most {MAX_TOPICS} joined by name and {MAX_CONTENT_TOPICS} of single items");
    assert!(text.contains(&limits), "{limits}");
    let shared = format!("shares the {MAX_CONTENT_TOPICS} places with the items of the Home");
    assert!(text.contains(&shared), "{shared}");
}

#[tokio::test]
async fn a_home_fetches_as_many_different_items_as_it_wants() {
    let home = home(0x91, 0..0).await;
    let last = MAX_CONTENT_TOPICS as u32 + 9;
    for number in 0..=last {
        home.fetch(number).await;
    }
    home.holds(MAX_CONTENT_TOPICS, 0).await;
    // The first ten were finished first.
    assert!(!home.has(0).await && !home.has(9).await);
    assert!(home.has(10).await && home.has(last).await);

    // An item that is fetched again is the last one to go.
    home.fetch(10).await;
    home.fetch(last + 1).await;
    assert!(home.has(10).await && !home.has(11).await);

    home.join_community().await;
    home.holds(MAX_CONTENT_TOPICS, 1).await;
    home.end().await;
}

#[tokio::test]
async fn a_start_with_every_stored_announcement_leaves_places_for_the_rest() {
    let stored = MAX_TOPICS as u32;
    let home = home(0x92, 0..stored).await;
    let list = carrier_local_holder_announcements_path(home.dir.path());
    let written = std::fs::metadata(&list).unwrap().modified().unwrap();
    home.availability
        .restore_persisted_local_holder_announcements()
        .await;
    home.holds(MAX_TOPICS, 0).await;
    // The list says what it said before, and nobody wrote it again.
    let now = std::fs::metadata(&list).unwrap().modified().unwrap();
    assert_eq!(now, written);
    home.join_community().await;

    // Fetched items take each other's places, not those of announced ones.
    for number in 1000..1040 {
        home.fetch(number).await;
    }
    home.holds(MAX_CONTENT_TOPICS, 1).await;
    for number in 0..stored {
        assert!(home.has(number).await, "{number}");
    }

    // And one more item can be announced.
    let answer = home
        .availability
        .send_raw(&serde_json::json!({
            "op": "ensure", "cid": cid(2000), "requirements": { "min_replicas": 1, "max_replicas": 1 }
        }))
        .await
        .unwrap();
    assert_eq!(answer["status"], "ok", "{answer}");
    assert!(home.has(2000).await && home.has(0).await);
    home.holds(MAX_CONTENT_TOPICS, 1).await;
    home.end().await;
}

#[tokio::test]
async fn an_item_in_use_keeps_its_topic() {
    let home = home(0x93, 0..0).await;
    let mut held = Vec::new();
    {
        let mut state = home.node.gossip_state.lock().await;
        for number in 0..MAX_CONTENT_TOPICS as u32 {
            state.joined_topics.insert(topic(number));
            state.content_topics.joined(&topic(number));
            state.content_topics.set_announced(&topic(number), true);
            held.push(state.content_topics.begin(&topic(number)));
        }
        // Every place is in use: nothing is left, and the next item waits.
        assert!(!make_room(&mut state).await);
        assert_eq!(state.content_topics.len(), MAX_CONTENT_TOPICS);
    }
    let answer = home
        .availability
        .send_raw(&serde_json::json!({
            "op": "fetch", "cid": cid(1000), "known_holders_only": true
        }))
        .await
        .unwrap();
    assert_eq!(answer["code"], "too_many_topics", "{answer}");

    // The fourth is finished before the third; both before all others.
    held[3] = None;
    held[2] = None;
    {
        let mut state = home.node.gossip_state.lock().await;
        assert!(make_room(&mut state).await);
        assert!(!state.joined_topics.contains(&topic(3)));
        assert!(state.joined_topics.contains(&topic(2)));
    }
    home.fetch(1000).await;
    home.fetch(1001).await;
    let state = home.node.gossip_state.lock().await;
    assert!(!state.joined_topics.contains(&topic(1000)));
    for number in [0, 1, 2, 4, 5] {
        assert!(state.joined_topics.contains(&topic(number)), "{number}");
    }
    drop(state);
    drop(held);
    home.end().await;
}
