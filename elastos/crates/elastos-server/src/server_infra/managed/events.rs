//! Home learns whether Carrier is available. Runtime retains the live endpoint.
use super::{proxy, Endpoint};
use anyhow::{ensure, Result};
use elastos_server::managed::{CarrierEvent, CarrierOpen, CarrierStatus, Peer};
use std::time::Duration;
use tokio::io::{AsyncReadExt, BufReader};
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
        let mut channel = self.chain_stream()?;
        proxy::send(channel.get_mut(), CarrierOpen::Carrier { home }).await?;
        let event: CarrierEvent = receive(&mut channel).await?;
        ensure!(event.runtime == self.peer, "wrong Carrier response");
        match event.status {
            CarrierStatus::Online { did } => {
                elastos_identity::decode_did_key(&did)?;
                Ok(Some(did))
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
                assert_eq!(result.unwrap().as_ref(), Some(&did));
            } else {
                assert!(result.is_err());
            }
        }
    }
}
