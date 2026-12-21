//! A private stream for one admitted generation. Runtime verifies the
//! authority for each list and committed removal. Storage errors stay here.
use super::enrollment::{Enrollment, Enrollments, Handle};
use super::Peer;
use crate::api::auth_gateway::{managed_passkey_list, CredentialReadError, PasskeyListResponse};
use anyhow::{ensure, Context, Result};
use elastos_identity::webauthn::managed::{
    ManagedCredentials, RegistrationFacts, RegistrationScope,
};
use elastos_identity::RegistrationResponse;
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
    BeginEnrollment(Enrollment),
    FinishEnrollment(Enrollment, Box<RegistrationResponse>),
    CancelEnrollment(Enrollment),
    RegistrationChallenge(RegistrationScope),
    VerifyRegistration(RegistrationScope, Box<RegistrationResponse>),
    List { session: String, grant: String },
    RemoveRevoked { proof: String },
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
enum Reply {
    Status(bool),
    Candidate(Handle),
    Cancelled,
    Challenge(String),
    Verified(RegistrationFacts),
    List(PasskeyListResponse),
    Removed,
    Denied,
    Failed,
}

fn receive<T: DeserializeOwned>(stream: &mut impl BufRead, limit: u64) -> Result<(T, usize)> {
    let mut bytes = Vec::new();
    stream.take(limit).read_until(b'\n', &mut bytes)?;
    ensure!(bytes.last() == Some(&b'\n'), "incomplete credential frame");
    Ok((serde_json::from_slice(&bytes)?, bytes.len()))
}

fn send(stream: &mut BufReader<UnixStream>, value: impl Serialize) -> Result<()> {
    let mut bytes = serde_json::to_vec(&value)?;
    bytes.push(b'\n');
    Ok(stream.get_mut().write_all(&bytes)?)
}

pub fn serve(root: &Path, did: &str, runtime: Peer, home: Peer, stream: UnixStream) -> Result<()> {
    Peer::check_pair(runtime, home)?;
    let mut enrollments = Enrollments::open(root, did)?;
    serve_stream(root, runtime, home, stream, &mut enrollments)
}

fn serve_stream(
    root: &Path,
    runtime: Peer,
    home: Peer,
    stream: UnixStream,
    enrollments: &mut Enrollments,
) -> Result<()> {
    let mut stream = BufReader::new(stream);
    while !stream.fill_buf()?.is_empty() {
        let ((sender, query), size) = receive::<(Peer, Query)>(&mut stream, 64 << 10)?;
        ensure!(
            size <= 4096
                || matches!(
                    query,
                    Query::VerifyRegistration(..) | Query::FinishEnrollment(..)
                ),
            "oversized credential request"
        );
        ensure!(sender == home, "wrong credential peer");
        let store = &mut enrollments.store;
        let reply = match query {
            Query::BeginEnrollment(request) => enrollments
                .begin(&request)
                .map(Reply::Challenge)
                .map_err(|_| CredentialReadError::Failed("enrollment challenge")),
            Query::FinishEnrollment(request, response) => enrollments
                .verify(request, &response)
                .map(Reply::Candidate)
                .map_err(|_| CredentialReadError::Failed("enrollment verification")),
            Query::CancelEnrollment(request) => enrollments
                .cancel(&request)
                .map(|()| Reply::Cancelled)
                .map_err(|_| CredentialReadError::Failed("enrollment cancellation")),
            Query::RegistrationChallenge(scope) => store
                .registration_challenge(&scope)
                .map(Reply::Challenge)
                .map_err(|_| CredentialReadError::Failed("registration challenge")),
            Query::VerifyRegistration(scope, response) => store
                .verify_registration(&scope, &response)
                .map(Reply::Verified)
                .map_err(|_| CredentialReadError::Failed("registration verification")),
            Query::Status => store
                .status()
                .map(|s| Reply::Status(s.registered))
                .map_err(|_| CredentialReadError::Failed("credential status")),
            Query::List { session, grant } => {
                managed_passkey_list(root, store, &session, &grant).map(Reply::List)
            }
            Query::RemoveRevoked { proof } => remove_revoked(root, store, &proof)
                .map(|()| Reply::Removed)
                .map_err(|_| CredentialReadError::Failed("credential removal")),
        };
        let reply = reply.unwrap_or_else(|error| match error {
            CredentialReadError::Denied => {
                tracing::warn!("Runtime denied passkey list");
                Reply::Denied
            }
            CredentialReadError::Failed(operation) => {
                tracing::warn!(operation, "Runtime credential operation failed");
                Reply::Failed
            }
        });
        send(&mut stream, (runtime, reply))?;
    }
    Ok(())
}

#[cfg(test)]
pub(crate) fn serve_revoke_fixture(
    root: &Path,
    did: &str,
    runtime: Peer,
    home: Peer,
    stream: UnixStream,
    rp_id: &str,
) -> Result<()> {
    Peer::check_pair(runtime, home)?;
    elastos_identity::webauthn::managed::check_revocation_challenge(root, did, rp_id, |store| {
        let mut enrollments = Enrollments::from_store(store, did);
        serve_stream(root, runtime, home, stream, &mut enrollments)?;
        Ok(enrollments.store)
    })
}

fn remove_revoked(root: &Path, store: &mut ManagedCredentials, proof: &str) -> Result<()> {
    let principal = crate::auth::load_principal_for_proof_binding(root, proof)?;
    ensure!(
        principal.kind == crate::auth::PrincipalKind::Human,
        "expected a human passkey"
    );
    let key = principal
        .proof_binding
        .passkey
        .filter(|key| key.revoked_at.is_some())
        .context("expected committed passkey revocation")?;
    store.remove_revoked(&key.credential_id, &key.rp_id, &key.public_key)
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
            let ((sender, reply), _) = receive::<(Peer, Reply)>(&mut stream, 4 << 20)?;
            ensure!(sender == runtime, "wrong credential response");
            match (&query, &reply) {
                (Query::Status, Reply::Status(_))
                | (Query::BeginEnrollment(_), Reply::Challenge(_))
                | (Query::FinishEnrollment(..), Reply::Candidate(_))
                | (Query::CancelEnrollment(_), Reply::Cancelled)
                | (Query::RegistrationChallenge(_), Reply::Challenge(_))
                | (Query::VerifyRegistration(..), Reply::Verified(_))
                | (Query::RemoveRevoked { .. }, Reply::Removed)
                | (Query::List { .. }, Reply::List(_) | Reply::Denied)
                | (_, Reply::Failed) => {}
                _ => anyhow::bail!("wrong credential operation"),
            }
            *slot = Some(stream);
            Ok(reply)
        })
        .await?
    }

    pub async fn begin_enrollment(&self, request: Enrollment) -> Result<String> {
        match self.request(Query::BeginEnrollment(request)).await {
            Ok(Reply::Challenge(value)) => Ok(value),
            _ => anyhow::bail!("enrollment challenge failed"),
        }
    }

    pub async fn finish_enrollment(
        &self,
        request: Enrollment,
        response: RegistrationResponse,
    ) -> Result<Handle> {
        match self
            .request(Query::FinishEnrollment(request, Box::new(response)))
            .await
        {
            Ok(Reply::Candidate(handle)) => Ok(handle),
            _ => anyhow::bail!("enrollment verification failed"),
        }
    }

    pub async fn cancel_enrollment(&self, request: Enrollment) -> Result<()> {
        match self.request(Query::CancelEnrollment(request)).await {
            Ok(Reply::Cancelled) => Ok(()),
            _ => anyhow::bail!("enrollment cancellation failed"),
        }
    }

    pub async fn registration_challenge(&self, scope: RegistrationScope) -> Result<String> {
        match self.request(Query::RegistrationChallenge(scope)).await {
            Ok(Reply::Challenge(value)) => Ok(value),
            _ => anyhow::bail!("registration challenge failed"),
        }
    }

    pub async fn verify_registration(
        &self,
        scope: RegistrationScope,
        response: RegistrationResponse,
    ) -> Result<RegistrationFacts> {
        let query = Query::VerifyRegistration(scope, Box::new(response));
        match self.request(query).await {
            Ok(Reply::Verified(facts)) => Ok(facts),
            _ => anyhow::bail!("registration verification failed"),
        }
    }

    pub(crate) async fn registered(&self) -> Result<bool> {
        match self.request(Query::Status).await {
            Ok(Reply::Status(registered)) => Ok(registered),
            _ => anyhow::bail!("credential storage failure"),
        }
    }

    pub(crate) async fn remove_revoked(&self, proof: &str) -> Result<()> {
        let query = Query::RemoveRevoked {
            proof: proof.into(),
        };
        match self.request(query).await {
            Ok(Reply::Removed) => Ok(()),
            _ => anyhow::bail!("credential removal failed"),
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

#[cfg(test)]
impl From<crate::managed_tests::registration::FixtureScope<'_>> for RegistrationScope {
    fn from(scope: crate::managed_tests::registration::FixtureScope<'_>) -> Self {
        Self {
            ceremony: scope.ceremony.into(),
            rp_id: scope.rp_id.into(),
            origin: scope.origin.into(),
        }
    }
}
