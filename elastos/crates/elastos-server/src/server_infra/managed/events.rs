//! Home learns whether Carrier is available. Runtime retains the live endpoint.
use super::{proxy, Endpoint};
use anyhow::{ensure, Result};
use elastos_server::managed::{CarrierEvent, CarrierOpen, CarrierStatus, Peer};
use std::time::Duration;
use tokio::io::{AsyncReadExt, BufReader};
use tokio::net::UnixStream;

async fn receive<T: serde::de::DeserializeOwned>(stream: &mut BufReader<UnixStream>) -> Result<T> {
    let mut frame = stream.take(512);
    let bytes = proxy::line(&mut frame).await?;
    Ok(serde_json::from_slice(&bytes)?)
}

/// Home keeps this channel open for the lifetime of its generation.
/// Dropping it tells Runtime to retire the listener and local routes.
pub(in crate::server_infra) struct CarrierSession {
    pub(in crate::server_infra) did: String,
    _channel: BufReader<UnixStream>,
}

impl Endpoint {
    pub(super) async fn accept_carrier(self) -> Result<BufReader<UnixStream>> {
        let expected = self.peer;
        let mut channel = self.chain_stream()?;
        // Only the initial request has an admission deadline. Runtime owns
        // startup and closes the channel if it cannot report readiness.
        let CarrierOpen::Carrier { home } =
            tokio::time::timeout(Duration::from_secs(10), receive(&mut channel)).await??;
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
        let event: CarrierEvent = receive(&mut channel).await?;
        ensure!(event.runtime == runtime, "wrong Carrier response");
        match event.status {
            CarrierStatus::Online { did } => {
                elastos_identity::decode_did_key(&did)?;
                Ok(Some(CarrierSession {
                    did,
                    _channel: channel,
                }))
            }
            CarrierStatus::Unavailable => Ok(None),
            CarrierStatus::Failed => anyhow::bail!("Configured Carrier listener could not start"),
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
                assert_eq!(result.unwrap().unwrap().did, did);
            } else {
                assert!(result.is_err());
            }
        }
    }
}
