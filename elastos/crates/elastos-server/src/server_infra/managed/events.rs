//! Home learns whether Carrier is available. Runtime retains the live endpoint.
use super::{proxy, Endpoint};
use anyhow::{ensure, Result};
use elastos_server::managed::{CarrierEvent, CarrierOpen, CarrierStatus, Peer};
use std::time::Duration;
use tokio::io::{AsyncReadExt, BufReader};
use tokio::net::UnixStream;
use tokio::sync::watch;
use tokio::time::timeout;

const STARTUP_WAIT: Duration = Duration::from_secs(10);

async fn receive<T: serde::de::DeserializeOwned>(stream: &mut BufReader<UnixStream>) -> Result<T> {
    let mut frame = stream.take(512);
    let bytes = proxy::line(&mut frame).await?;
    Ok(serde_json::from_slice(&bytes)?)
}

// The session owns the channel even after the follower publishes the route.
type Route = (String, BufReader<UnixStream>);
pub(in crate::server_infra) struct CarrierSession(watch::Receiver<Option<Route>>);

impl CarrierSession {
    pub(in crate::server_infra) fn did(&self) -> Option<String> {
        self.0.borrow().as_ref().map(|(did, _)| did.clone())
    }
}

async fn ready(mut channel: BufReader<UnixStream>, runtime: Peer) -> Result<Option<Route>> {
    let event: CarrierEvent = receive(&mut channel).await?;
    ensure!(event.runtime == runtime, "wrong Carrier response");
    match event.status {
        CarrierStatus::Online { did } => {
            elastos_identity::decode_did_key(&did)?;
            Ok(Some((did, channel)))
        }
        CarrierStatus::Unavailable => Ok(None),
        CarrierStatus::Failed => anyhow::bail!("Configured Carrier listener could not start"),
    }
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
        let mut channel = self.chain_stream()?;
        proxy::send(channel.get_mut(), CarrierOpen::Carrier { home }).await?;
        // Keep the same read across the deadline, including any partial frame.
        let mut response = Box::pin(ready(channel, runtime));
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
}
