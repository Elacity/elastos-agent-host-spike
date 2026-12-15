//! A private stream for one admitted generation. Only public status and
//! the caller's authorized list cross it. Storage errors stay in Runtime.
use super::Peer;
use crate::api::auth_gateway::{managed_passkey_list, CredentialReadError, PasskeyListResponse};
use anyhow::{ensure, Context, Result};
use elastos_identity::webauthn::managed::ManagedCredentials;
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::Arc;
use tokio::sync::Mutex;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
enum Query {
    Status,
    List { session: String, grant: String },
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
enum Reply {
    Status(bool),
    List(PasskeyListResponse),
    Denied,
    Failed,
}

fn receive<T: DeserializeOwned>(stream: &mut BufReader<UnixStream>, limit: u64) -> Result<T> {
    let mut bytes = Vec::new();
    stream.take(limit).read_until(b'\n', &mut bytes)?;
    ensure!(bytes.last() == Some(&b'\n'), "incomplete credential frame");
    Ok(serde_json::from_slice(&bytes)?)
}

fn send(stream: &mut BufReader<UnixStream>, value: impl Serialize) -> Result<()> {
    let mut bytes = serde_json::to_vec(&value)?;
    bytes.push(b'\n');
    Ok(stream.get_mut().write_all(&bytes)?)
}

pub fn serve(root: &Path, did: &str, runtime: Peer, home: Peer, stream: UnixStream) -> Result<()> {
    Peer::check_pair(runtime, home)?;
    let mut store = ManagedCredentials::open(root, did)?;
    let mut stream = BufReader::new(stream);
    while !stream.fill_buf()?.is_empty() {
        let (sender, query): (Peer, Query) = receive(&mut stream, 4096)?;
        ensure!(sender == home, "wrong credential peer");
        let reply = match query {
            Query::Status => store
                .status()
                .map(|s| Reply::Status(s.registered))
                .map_err(|_| CredentialReadError::Failed("credential status")),
            Query::List { session, grant } => {
                managed_passkey_list(root, &mut store, &session, &grant).map(Reply::List)
            }
        };
        let reply = reply.unwrap_or_else(|error| match error {
            CredentialReadError::Denied => {
                tracing::warn!("Runtime denied passkey list");
                Reply::Denied
            }
            CredentialReadError::Failed(operation) => {
                tracing::warn!(operation, "Runtime credential read failed");
                Reply::Failed
            }
        });
        send(&mut stream, (runtime, reply))?;
    }
    Ok(())
}

#[derive(Clone)]
pub struct Client {
    runtime: Peer,
    home: Peer,
    stream: Arc<Mutex<Option<BufReader<UnixStream>>>>,
}

impl Client {
    #[cfg(test)]
    pub(crate) fn connect(runtime: Peer, home: Peer, stream: UnixStream) -> Result<Self> {
        Peer::check_pair(runtime, home)?;
        let limit = Some(std::time::Duration::from_secs(10));
        stream.set_read_timeout(limit)?;
        stream.set_write_timeout(limit)?;
        Ok(Self {
            runtime,
            home,
            stream: Arc::new(Mutex::new(Some(BufReader::new(stream)))),
        })
    }

    async fn request(&self, query: Query) -> Result<Reply> {
        let mut slot = self.stream.clone().lock_owned().await;
        let (home, runtime) = (self.home, self.runtime);
        tokio::task::spawn_blocking(move || {
            // Retire the channel if a frame is lost or the response is unexpected.
            let mut stream = slot.take().context("credential channel closed")?;
            send(&mut stream, (home, &query))?;
            let (sender, reply): (Peer, Reply) = receive(&mut stream, 4 << 20)?;
            ensure!(sender == runtime, "wrong credential response");
            ensure!(
                matches!(
                    (&query, &reply),
                    (Query::Status, Reply::Status(_))
                        | (Query::List { .. }, Reply::List(_) | Reply::Denied)
                        | (_, Reply::Failed)
                ),
                "wrong credential operation"
            );
            *slot = Some(stream);
            Ok(reply)
        })
        .await?
    }

    pub(crate) async fn registered(&self) -> Result<bool> {
        match self.request(Query::Status).await {
            Ok(Reply::Status(registered)) => Ok(registered),
            _ => anyhow::bail!("credential storage failure"),
        }
    }

    pub(crate) async fn list(&self, session: &str, grant: &str) -> Result<PasskeyListResponse> {
        let query = Query::List {
            session: session.into(),
            grant: grant.into(),
        };
        match self.request(query).await {
            Ok(Reply::List(list)) => Ok(list),
            Ok(Reply::Denied) => anyhow::bail!("passkey list not authorized"),
            _ => anyhow::bail!("credential list failed"),
        }
    }
}
