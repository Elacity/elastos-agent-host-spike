//! Home learns whether Carrier is available. Runtime retains the live endpoint.
use super::{proxy, Endpoint};
use anyhow::{ensure, Context, Result};
use elastos_server::managed::{CarrierEvent, CarrierOpen, CarrierStatus, MembershipEvent, Peer};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio::net::UnixStream;

async fn receive<T: serde::de::DeserializeOwned>(stream: &mut BufReader<UnixStream>) -> Result<T> {
    let mut frame = stream.take(512);
    let bytes = tokio::time::timeout(Duration::from_secs(10), proxy::line(&mut frame)).await??;
    Ok(serde_json::from_slice(&bytes)?)
}

impl Endpoint {
    pub(super) async fn accept_carrier(&self) -> Result<BufReader<UnixStream>> {
        let mut channel = self.chain_stream()?;
        let CarrierOpen::Carrier { home } = receive(&mut channel).await?;
        ensure!(home == self.peer, "wrong Carrier peer");
        Ok(channel)
    }

    /// Keep this endpoint open for the lifetime of the Home generation.
    pub(in crate::server_infra) async fn follow_carrier(
        &self,
        home: Peer,
    ) -> Result<Option<String>> {
        Peer::check_pair(self.peer, home)?;
        #[cfg(test)]
        {
            use super::super::managed_tests::carrier::{LegacyHome, RESTORE};
            if std::env::var_os(RESTORE).is_some()
                && std::env::var_os("ELASTOS_TEST_MANAGED_HOME").is_some()
            {
                return LegacyHome::follow_carrier(self, home).await;
            }
        }
        let (_, status) = self.open_carrier(home).await?;
        match status {
            CarrierStatus::Online { did } | CarrierStatus::Community { did, .. } => Ok(Some(did)),
            CarrierStatus::Unavailable => Ok(None),
            CarrierStatus::Failed => anyhow::bail!("Configured Carrier listener could not start"),
        }
    }

    async fn open_carrier(&self, home: Peer) -> Result<(BufReader<UnixStream>, CarrierStatus)> {
        Peer::check_pair(self.peer, home)?;
        let mut channel = self.chain_stream()?;
        proxy::send(channel.get_mut(), CarrierOpen::Carrier { home }).await?;
        let event: CarrierEvent = receive(&mut channel).await?;
        ensure!(event.runtime == self.peer, "wrong Carrier response");
        if let CarrierStatus::Online { did } | CarrierStatus::Community { did, .. } = &event.status
        {
            elastos_identity::decode_did_key(did)?;
        }
        Ok((channel, event.status))
    }

    pub(in crate::server_infra) async fn follow_collaboration(
        self,
        home: Peer,
    ) -> Result<Subscription> {
        let (channel, status) = self.open_carrier(home).await?;
        let CarrierStatus::Community {
            did,
            joined,
            browser_exit,
        } = status
        else {
            anyhow::bail!("Community subscription unavailable");
        };
        #[cfg(all(test, debug_assertions))]
        {
            use super::super::managed_tests::collaboration::{legacy, RESTORE};
            if std::env::var_os(RESTORE).is_some()
                && std::env::var_os("ELASTOS_TEST_MANAGED_HOME").is_some()
            {
                legacy(&std::env::current_dir()?).await;
            }
        }
        Ok(Subscription {
            channel: Some(channel),
            runtime: self.peer,
            did,
            joined,
            browser_exit,
        })
    }
}

/// Keep the original reader. The first change may already be buffered with
/// the snapshot. Dropping the subscription ends this generation.
pub(in crate::server_infra) struct Subscription {
    channel: Option<BufReader<UnixStream>>,
    runtime: Peer,
    pub did: String,
    pub joined: bool,
    pub browser_exit: bool,
}

impl Subscription {
    pub(in crate::server_infra) async fn next(&mut self) -> Result<bool> {
        // An idle subscription has no deadline. Bound each started frame.
        let mut channel = self.channel.take().context("subscription closed")?;
        channel.fill_buf().await?;
        let event: MembershipEvent = receive(&mut channel).await?;
        ensure!(event.runtime == self.runtime, "wrong membership generation");
        ensure!(event.joined != self.joined, "duplicate membership event");
        self.channel = Some(channel);
        self.joined = event.joined;
        Ok(self.joined)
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
    let mut rx = service.membership_updates();
    let mut joined = *rx.borrow_and_update();
    let status = CarrierStatus::Community {
        did,
        joined,
        browser_exit: carrier.is_some(),
    };
    proxy::send(channel.get_mut(), snapshot(status)).await?;
    #[cfg(all(test, debug_assertions))]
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
                assert_eq!(result.unwrap().as_ref(), Some(&did));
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
                assert!(subscription.joined);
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
