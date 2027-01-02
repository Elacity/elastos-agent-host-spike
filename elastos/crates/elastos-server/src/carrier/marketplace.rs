//! The apps that other Homes publish: what this Home has heard, and what it offers.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};
use std::time::Duration;

use anyhow::{Context as _, Result};
use iroh::Endpoint;
use tokio::sync::Mutex;
use tracing::warn;

use super::{bundle_transfer, now_secs, random_gossip_nonce, CarrierGossipSender, GossipMessage};
use crate::marketplace_capsule_discovery::*;

/// How often a publisher's Home repeats its offers.
const OFFERS_AGAIN: Duration = Duration::from_secs(900);
/// How often a Home joins its meeting points in Marketplace again. After a
/// restart the meeting point knows no Home, and two Homes that have each other
/// would never miss it. Nothing leaves this Home while they are neighbours.
const MEETING_POINT_AGAIN: Duration = Duration::from_secs(60);
/// The offers on disk are written again at most this often.
const KEEP_OFFERS: Duration = Duration::from_secs(60);
pub(crate) struct Market(
    pub Mutex<MarketplaceCapsuleDiscovery>,
    CarrierGossipSender,
    tokio::time::Instant,
);
impl Market {
    /// Until every publisher had the time to repeat its offers, a Home without
    /// any is still looking.
    pub(crate) async fn looking(&self) -> bool {
        self.2.elapsed() < OFFERS_AGAIN && self.0.lock().await.entries().is_empty()
    }

    /// The market of this Home, with the offers that are on its disk.
    pub(super) async fn open(
        home: iroh::EndpointId,
        root: &Path,
        sender: CarrierGossipSender,
    ) -> Arc<Self> {
        let kept = MarketplaceCapsuleDiscovery::kept(root);
        let started = tokio::time::Instant::now();
        let service = Arc::new(Self(Mutex::new(kept), sender, started));
        let mut peers = MARKETS.lock().await;
        peers.retain(|_, p| p.strong_count() > 0);
        peers.insert(home, Arc::downgrade(&service));
        service
    }

    /// Takes in what others announce and repeats what this Home offers.
    pub(super) async fn run(
        self: Arc<Self>,
        mut rx: iroh_gossip::api::GossipReceiver,
        home: PathBuf,
        meeting_points: Vec<iroh::EndpointId>,
    ) {
        use futures_lite::StreamExt as _;
        let mut asked_at = tokio::time::Instant::now();
        // An app published from the command line is announced soon after.
        // The others are announced again now and then: a notice ends after
        // a day, and somebody may have missed it.
        let mut again = tokio::time::interval(Duration::from_secs(10));
        again.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut announced = (Vec::new(), tokio::time::Instant::now());
        // New offers that are not on disk yet, and when they were written.
        let mut unkept = false;
        let mut kept_at = None::<tokio::time::Instant>;
        loop {
            let event = tokio::select! {
                event = rx.next() => match event {
                    Some(event) => Some(event),
                    None => break,
                },
                _ = again.tick() => None,
            };
            if !meeting_points.is_empty() && asked_at.elapsed() >= MEETING_POINT_AGAIN {
                asked_at = tokio::time::Instant::now();
                let _ = self.1.join_peers(meeting_points.clone()).await;
            }
            if let Some(Ok(iroh_gossip::api::Event::Received(msg))) = &event {
                if let Ok(frame) = serde_json::from_slice::<GossipMessage>(&msg.content) {
                    unkept |= self.0.lock().await.receive(&frame.content).is_ok();
                }
            }
            if unkept && kept_at.is_none_or(|at| at.elapsed() >= KEEP_OFFERS) {
                (unkept, kept_at) = (false, Some(tokio::time::Instant::now()));
                let (found, home) = (self.0.lock().await.clone(), home.clone());
                let kept = tokio::task::spawn_blocking(move || found.keep(&home)).await;
                if !matches!(kept, Ok(Ok(()))) {
                    unkept = true;
                    warn!("The apps that Home found were not saved: {kept:?}");
                }
            }
            if matches!(
                event,
                None | Some(Ok(iroh_gossip::api::Event::NeighborUp(_)))
            ) {
                let offered = bundle_transfer::offered(&home);
                let recent = announced.1.elapsed() < OFFERS_AGAIN;
                if event.is_none() && recent && offered == announced.0 {
                    continue;
                }
                let (notices, offered) = bundle_transfer::restore(&home, offered);
                announced = (offered, tokio::time::Instant::now());
                for n in notices {
                    if let Ok(data) = notice_frame(&n) {
                        let _ = self.1.tell_everybody(data).await;
                    }
                }
            }
        }
    }
}
#[cfg(all(test, unix))]
impl Market {
    pub(crate) async fn tell_for_test(&self, notice: &CapsuleAnnouncementV1) {
        self.1
            .broadcast(notice_frame(notice).unwrap())
            .await
            .unwrap();
    }
}
type MarketPeers = HashMap<iroh::EndpointId, Weak<Market>>;
static MARKETS: std::sync::LazyLock<Mutex<MarketPeers>> =
    std::sync::LazyLock::new(Default::default);
pub(crate) async fn market(endpoint: &Endpoint) -> Result<Arc<Market>> {
    let peers = MARKETS.lock().await;
    let market = peers.get(&endpoint.id()).and_then(Weak::upgrade);
    market.context("discovery_unavailable")
}
fn notice_frame(n: &CapsuleAnnouncementV1) -> Result<Vec<u8>> {
    Ok(serde_json::to_vec(
        &serde_json::json!({"sender_id": "","sender_nick": "","content": serde_json::to_string(n)?,"ts": now_secs(),"nonce": random_gossip_nonce() }),
    )?)
}
