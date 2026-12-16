//! Home learns whether Carrier is available. Runtime retains the live endpoint.
use super::{proxy, Endpoint};
use anyhow::{ensure, Context, Result};
use elastos_server::managed::{CarrierEvent, CarrierOpen, CarrierStatus, MembershipEvent, Peer};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio::net::UnixStream;
use tokio::sync::watch;
use tokio::time::{timeout, timeout_at, Instant};

const FRAME_LIMIT: usize = 512;
const STARTUP_WAIT: Duration = Duration::from_secs(10);

async fn receive<T: serde::de::DeserializeOwned>(stream: &mut BufReader<UnixStream>) -> Result<T> {
    let mut frame = stream.take(FRAME_LIMIT as u64);
    let bytes = proxy::line(&mut frame).await?;
    Ok(serde_json::from_slice(&bytes)?)
}

// The session owns the channel even after the follower publishes the route.
struct Route {
    did: String,
    community: Option<Community>,
    // The sole subscriber takes the buffered reader once, after startup.
    channel: std::sync::Mutex<Option<BufReader<UnixStream>>>,
}

struct Community {
    joined: bool,
    browser_exit: bool,
}

pub(in crate::server_infra) struct CarrierSession(watch::Receiver<Option<Route>>);

impl CarrierSession {
    pub(in crate::server_infra) fn did(&self) -> Option<String> {
        self.0.borrow().as_ref().map(|route| route.did.clone())
    }
}

async fn status(channel: &mut BufReader<UnixStream>, runtime: Peer) -> Result<CarrierStatus> {
    let event: CarrierEvent = receive(channel).await?;
    ensure!(event.runtime == runtime, "wrong Carrier response");
    if let CarrierStatus::Online { did } | CarrierStatus::Community { did, .. } = &event.status {
        elastos_identity::decode_did_key(did)?;
    }
    Ok(event.status)
}

async fn ready(
    mut channel: BufReader<UnixStream>,
    runtime: Peer,
    subscribe: bool,
) -> Result<Option<Route>> {
    let (did, community) = match status(&mut channel, runtime).await? {
        CarrierStatus::Community {
            did,
            joined,
            browser_exit,
        } => (
            did,
            Some(Community {
                joined,
                browser_exit,
            }),
        ),
        CarrierStatus::Online { did } if !subscribe => (did, None),
        CarrierStatus::Unavailable if !subscribe => return Ok(None),
        CarrierStatus::Failed => anyhow::bail!("Configured Carrier listener could not start"),
        _ => anyhow::bail!("Community subscription unavailable"),
    };
    Ok(Some(Route {
        did,
        community,
        channel: std::sync::Mutex::new(Some(channel)),
    }))
}

impl Endpoint {
    pub(super) async fn accept_carrier(self) -> Result<BufReader<UnixStream>> {
        let expected = self.peer;
        let mut channel = self.chain_stream()?;
        let CarrierOpen::Carrier { home } = timeout(STARTUP_WAIT, receive(&mut channel)).await??;
        ensure!(home == expected, "wrong Carrier peer");
        Ok(channel)
    }

    pub(in crate::server_infra) async fn follow_carrier(
        self,
        home: Peer,
    ) -> Result<Option<CarrierSession>> {
        let runtime = self.peer;
        Peer::check_pair(runtime, home)?;
        #[cfg(test)]
        {
            use super::super::managed_tests::carrier::{LegacyHome, RESTORE};
            if std::env::var_os(RESTORE).is_some()
                && std::env::var_os("ELASTOS_TEST_MANAGED_HOME").is_some()
            {
                return LegacyHome::follow_carrier(self, home).await;
            }
        }
        self.follow(home, false).await
    }

    async fn follow(self, home: Peer, subscribe: bool) -> Result<Option<CarrierSession>> {
        let runtime = self.peer;
        let channel = self.open_carrier(home).await?;
        // Keep the same read across the deadline, including any partial frame.
        let mut response = Box::pin(ready(channel, runtime, subscribe));
        let (publish, route) = watch::channel(None);
        match timeout(STARTUP_WAIT, &mut response).await {
            Ok(result) => {
                let Some(online) = result? else {
                    return Ok(None);
                };
                publish.send_replace(Some(online));
            }
            Err(_) => {
                tokio::spawn(async move {
                    tokio::select! {
                        _ = publish.closed() => (),
                        result = response => match result {
                            Ok(online) => { publish.send_replace(online); }
                            Err(error) => tracing::warn!("Carrier startup failed: {error:#}"),
                        }
                    }
                });
            }
        }
        Ok(Some(CarrierSession(route)))
    }

    async fn open_carrier(self, home: Peer) -> Result<BufReader<UnixStream>> {
        let mut channel = self.chain_stream()?;
        proxy::send(channel.get_mut(), CarrierOpen::Carrier { home }).await?;
        Ok(channel)
    }

    pub(in crate::server_infra) async fn follow_collaboration(
        self,
        home: Peer,
    ) -> Result<Subscription> {
        let runtime = self.peer;
        Peer::check_pair(runtime, home)?;
        let session = self
            .follow(home, true)
            .await?
            .context("Community subscription unavailable")?;
        #[cfg(any(test, feature = "test-hooks"))]
        super::super::managed_tests::collaboration::restore_home_handoff().await;
        Ok(Subscription {
            session,
            runtime,
            channel: None,
            joined: None,
            frame: Vec::new(),
            deadline: None,
        })
    }
}

/// Keep the original reader. The first change may already be buffered with
/// the snapshot. Dropping the subscription ends this generation.
pub(in crate::server_infra) struct Subscription {
    session: CarrierSession,
    runtime: Peer,
    channel: Option<BufReader<UnixStream>>,
    joined: Option<bool>,
    frame: Vec<u8>,
    deadline: Option<Instant>,
}

impl Subscription {
    pub(in crate::server_infra) async fn snapshot(&mut self) -> Result<(String, bool, bool)> {
        let ready = self
            .session
            .0
            .wait_for(Option::is_some)
            .await
            .context("Community subscription unavailable")?;
        let route = ready.as_ref().context("missing Carrier route")?;
        let community = route
            .community
            .as_ref()
            .context("missing Community snapshot")?;
        if self.joined.is_none() {
            self.channel = route.channel.lock().unwrap().take();
            self.joined = Some(community.joined);
        }
        Ok((route.did.clone(), community.joined, community.browser_exit))
    }

    pub(in crate::server_infra) async fn next(&mut self) -> Result<bool> {
        if self.joined.is_none() {
            self.snapshot().await?;
        }
        let result = self.read_change().await;
        if result.is_err() {
            self.channel = None;
        }
        result
    }

    async fn read_change(&mut self) -> Result<bool> {
        let channel = self.channel.as_mut().context("subscription closed")?;
        // An idle subscription has no deadline. Keep partial bytes and the
        // original frame deadline even if the caller cancels this read.
        if self.deadline.is_none() {
            ensure!(
                !channel.fill_buf().await?.is_empty(),
                "membership stream ended"
            );
        }
        let deadline = *self
            .deadline
            .get_or_insert_with(|| Instant::now() + STARTUP_WAIT);
        ensure!(Instant::now() < deadline, "membership frame timed out");
        let mut input = channel.take((FRAME_LIMIT - self.frame.len()) as u64);
        timeout_at(deadline, input.read_until(b'\n', &mut self.frame)).await??;
        ensure!(
            self.frame.last() == Some(&b'\n'),
            "incomplete membership frame"
        );
        let event: MembershipEvent = serde_json::from_slice(&self.frame)?;
        ensure!(event.runtime == self.runtime, "wrong membership generation");
        ensure!(
            Some(event.joined) != self.joined,
            "duplicate membership event"
        );
        self.frame.clear();
        self.deadline = None;
        self.joined = Some(event.joined);
        Ok(event.joined)
    }
}

pub(super) async fn publish(
    channel: &mut BufReader<UnixStream>,
    runtime: Peer,
    did: String,
    service: Option<&elastos_server::collaboration_startup::CollaborationRuntimeService>,
    carrier: Option<&elastos_server::carrier::CarrierRuntimeService>,
) -> Result<()> {
    let snapshot = |status| CarrierEvent { runtime, status };
    let Some(service) = service else {
        proxy::send(channel.get_mut(), snapshot(CarrierStatus::Online { did })).await?;
        ensure!(
            channel.read(&mut [0]).await? == 0,
            "unexpected Carrier request"
        );
        return Ok(());
    };
    let browser_exit = match carrier {
        Some(carrier) => service.configure_browser_exit_carrier(carrier).await,
        None => false,
    };
    let mut rx = service.membership_updates();
    let mut joined = *rx.borrow_and_update();
    let status = CarrierStatus::Community {
        did,
        joined,
        browser_exit,
    };
    proxy::send(channel.get_mut(), snapshot(status)).await?;
    #[cfg(any(test, feature = "test-hooks"))]
    super::super::managed_tests::collaboration::observe(service, carrier).await;
    loop {
        let mut byte = [0];
        tokio::select! {
            read = channel.read(&mut byte) => {
                ensure!(read? == 0, "unexpected Community request");
                return Ok(());
            }
            changed = rx.changed() => changed?,
        }
        let next = *rx.borrow_and_update();
        if next != joined {
            let event = MembershipEvent {
                runtime,
                joined: next,
            };
            tokio::time::timeout(
                Duration::from_secs(10),
                proxy::send(channel.get_mut(), event),
            )
            .await??;
            joined = next;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server_infra::managed_tests::{HOME, RUNTIME};
    use serde_json::json;

    #[tokio::test(start_paused = true)]
    async fn offline_home_starts_before_carrier_is_ready() {
        use tokio::io::AsyncWriteExt;
        let dir = tempfile::tempdir().unwrap();
        let (_, did) = elastos_identity::load_or_create_did(dir.path()).unwrap();
        let (stream, peer) = std::os::unix::net::UnixStream::pair().unwrap();
        let server = Endpoint { stream, peer: HOME };
        let client = Endpoint {
            stream: peer,
            peer: RUNTIME,
        };
        let home = tokio::spawn(client.follow_carrier(HOME));
        let mut channel = server.accept_carrier().await.unwrap();
        // Relay contact and saved object restoration can outlast Home startup.
        let mut reply =
            serde_json::to_vec(&json!({"runtime":RUNTIME,"status":{"Online":{"did":did}}}))
                .unwrap();
        reply.push(b'\n');
        channel.get_mut().write_all(&reply[..1]).await.unwrap();
        tokio::time::advance(Duration::from_secs(11)).await;
        let mut session = tokio::time::timeout(Duration::from_secs(1), home)
            .await
            .expect("offline Home startup stalled")
            .unwrap()
            .expect("offline Home startup failed")
            .unwrap();
        assert_eq!(session.did(), None);
        channel.get_mut().write_all(&reply[1..]).await.unwrap();
        timeout(Duration::from_secs(1), session.0.changed())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(session.did(), Some(did));
        drop(session);
        assert_eq!(channel.read(&mut [0]).await.unwrap(), 0);
    }

    async fn community_start() -> (
        tokio::task::JoinHandle<Result<Subscription>>,
        BufReader<UnixStream>,
        Vec<u8>,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let (_, did) = elastos_identity::load_or_create_did(dir.path()).unwrap();
        let (stream, peer) = std::os::unix::net::UnixStream::pair().unwrap();
        let server = Endpoint { stream, peer: HOME };
        let client = Endpoint {
            stream: peer,
            peer: RUNTIME,
        };
        let home = tokio::spawn(client.follow_collaboration(HOME));
        let channel = server.accept_carrier().await.unwrap();
        let mut reply = serde_json::to_vec(&CarrierEvent {
            runtime: RUNTIME,
            status: CarrierStatus::Community {
                did,
                joined: true,
                browser_exit: true,
            },
        })
        .unwrap();
        reply.push(b'\n');
        (home, channel, reply)
    }

    #[tokio::test(start_paused = true)]
    async fn offline_home_keeps_carrier_until_collaboration_is_ready() {
        use tokio::io::AsyncWriteExt;
        let (home, mut channel, reply) = community_start().await;
        channel.get_mut().write_all(&reply[..1]).await.unwrap();
        tokio::time::advance(STARTUP_WAIT + Duration::from_secs(1)).await;
        let mut events = timeout(Duration::from_secs(1), home)
            .await
            .expect("offline Home startup stalled")
            .unwrap()
            .expect("offline Home startup failed");
        assert!(timeout(Duration::from_secs(1), channel.read(&mut [0]))
            .await
            .is_err());
        channel.get_mut().write_all(&reply[1..]).await.unwrap();
        proxy::send(
            channel.get_mut(),
            MembershipEvent {
                runtime: RUNTIME,
                joined: false,
            },
        )
        .await
        .unwrap();
        assert!(!timeout(Duration::from_secs(1), events.next())
            .await
            .unwrap()
            .unwrap());
        drop(events);
        assert_eq!(channel.read(&mut [0]).await.unwrap(), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn cancelled_next_preserves_idle_and_partial_membership_reads() {
        use tokio::io::AsyncWriteExt;
        let (home, mut channel, reply) = community_start().await;
        channel.get_mut().write_all(&reply).await.unwrap();
        let mut events = home.await.unwrap().unwrap();
        let mut change = serde_json::to_vec(&MembershipEvent {
            runtime: RUNTIME,
            joined: false,
        })
        .unwrap();
        change.push(b'\n');
        for part in [&change[..0], &change[..1]] {
            channel.get_mut().write_all(part).await.unwrap();
            assert!(timeout(Duration::from_secs(1), events.next())
                .await
                .is_err());
        }
        channel.get_mut().write_all(&change[1..]).await.unwrap();
        assert!(!timeout(Duration::from_secs(1), events.next())
            .await
            .unwrap()
            .unwrap());
    }

    #[tokio::test(start_paused = true)]
    async fn cancelled_partial_read_keeps_the_original_deadline() {
        use tokio::io::AsyncWriteExt;
        let (home, mut channel, reply) = community_start().await;
        channel.get_mut().write_all(&reply).await.unwrap();
        let mut events = home.await.unwrap().unwrap();
        channel.get_mut().write_all(b"{").await.unwrap();
        assert!(timeout(Duration::from_secs(1), events.next())
            .await
            .is_err());
        tokio::time::advance(STARTUP_WAIT).await;
        assert!(timeout(Duration::from_secs(1), events.next())
            .await
            .unwrap()
            .is_err());
        assert_eq!(channel.read(&mut [0]).await.unwrap(), 0);
    }

    #[tokio::test]
    async fn only_the_admitted_runtime_can_report_a_public_carrier_identity() {
        let dir = tempfile::tempdir().unwrap();
        let (_, did) = elastos_identity::load_or_create_did(dir.path()).unwrap();
        let online = json!({"Online":{"did":did}});
        for (reply, accepted) in [
            (json!({"runtime":RUNTIME,"status":online}), true),
            (json!({"runtime":HOME,"status":online}), false),
            (
                json!({"runtime":RUNTIME,"status":{"Online":{"did":"invalid"}}}),
                false,
            ),
            (
                json!({"runtime":RUNTIME,"status":online,"endpoint":"unexpected"}),
                false,
            ),
        ] {
            let (stream, peer) = std::os::unix::net::UnixStream::pair().unwrap();
            let server = Endpoint { stream, peer: HOME };
            let client = Endpoint {
                stream: peer,
                peer: RUNTIME,
            };
            let respond = async {
                let mut channel = server.accept_carrier().await.unwrap();
                proxy::send(channel.get_mut(), reply).await.unwrap();
            };
            let ((), result) = tokio::join!(respond, client.follow_carrier(HOME));
            if accepted {
                assert_eq!(result.unwrap().unwrap().did(), Some(did.clone()));
            } else {
                assert!(result.is_err());
            }
        }
    }

    #[tokio::test]
    async fn typed_membership_rejects_wrong_generation_duplicate_extra_oversize_and_eof() {
        let dir = tempfile::tempdir().unwrap();
        let (_, did) = elastos_identity::load_or_create_did(dir.path()).unwrap();
        let mut stale = RUNTIME;
        stale.generation = 2.try_into().unwrap();
        for invalid in [
            Some(json!({"runtime":stale,"joined":true})),
            Some(json!({"runtime":HOME,"joined":true})),
            Some(json!({"runtime":RUNTIME,"joined":false})),
            Some(json!({"runtime":RUNTIME,"joined":true,"endpoint":{}})),
            Some(json!({"runtime":RUNTIME,"joined":"x".repeat(512)})),
            None,
        ] {
            let (stream, peer) = std::os::unix::net::UnixStream::pair().unwrap();
            let client = Endpoint {
                stream,
                peer: RUNTIME,
            };
            let public = did.clone();
            let respond = async move {
                let server = Endpoint {
                    stream: peer,
                    peer: HOME,
                };
                let mut channel = server.accept_carrier().await.unwrap();
                let out = channel.get_mut();
                proxy::send(
                    out,
                    CarrierEvent {
                        runtime: RUNTIME,
                        status: CarrierStatus::Community {
                            did: public,
                            joined: true,
                            browser_exit: true,
                        },
                    },
                )
                .await
                .unwrap();
                let event = MembershipEvent {
                    runtime: RUNTIME,
                    joined: false,
                };
                assert_eq!(
                    serde_json::to_value(&event).unwrap(),
                    json!({"runtime":RUNTIME,"joined":false})
                );
                proxy::send(out, event).await.unwrap();
                if let Some(reply) = invalid {
                    proxy::send(out, reply).await.unwrap();
                }
            };
            let read = async {
                let mut subscription = client.follow_collaboration(HOME).await.unwrap();
                assert!(subscription.snapshot().await.unwrap().1);
                assert!(!subscription.next().await.unwrap());
                assert!(subscription.next().await.is_err());
                assert_eq!(
                    subscription.next().await.unwrap_err().to_string(),
                    "subscription closed"
                );
            };
            tokio::time::timeout(Duration::from_secs(2), async {
                tokio::join!(respond, read)
            })
            .await
            .unwrap();
        }
    }
}
