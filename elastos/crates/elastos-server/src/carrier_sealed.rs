//! The streams between Homes, as the rest of Home uses them.
//!
//! A stream is opened here and nowhere else, and what is written to it is
//! sealed before the built-in connection or a module has it, when the owner
//! turned that on ([`crate::sealed`]). With the switch off a stream carries
//! exactly the bytes that Home writes.
//!
//! Signed downloads (ElastOS itself and published apps) do not come through
//! here. Their bytes are the same for everybody, and a Home that asks for an
//! update must get one also from a publisher without this module.

use std::collections::BTreeMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};
use std::task::{Context, Poll};

use elastos_identity::DidSigner;
use iroh::endpoint::{Connection, RecvStream, SendStream, StoppedError, VarInt};
use iroh::{Endpoint, EndpointId, PublicKey};
use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _, ReadBuf};

use super::{CarrierClient, CarrierProviderDecision, ProviderError, ProviderInvocation};
use crate::sealed::stream::{self, Again, Arrived, SealedReader, SealedWriter};
use crate::sealed::{call, is_on, letterbox};

/// The other Home answered readably: it is without the switch.
pub(crate) const NOT_SEALING: &str = "not_sealing";
/// This Home has the switch and does not give this answer readably.
pub(crate) const SEALED_ONLY: &str = "sealed_only";

/// The Home that a connection belongs to.
struct Owner {
    home: PathBuf,
    /// Asks the process that keeps the key. `None` when the connection has it.
    key: Option<DidSigner>,
}

/// Where each connection of this process belongs.
static HOMES: LazyLock<Mutex<BTreeMap<EndpointId, Owner>>> = LazyLock::new(Mutex::default);

fn homes() -> MutexGuard<'static, BTreeMap<EndpointId, Owner>> {
    HOMES.lock().unwrap_or_else(|error| error.into_inner())
}

/// Says whose connection this is. Without it nothing on it can be sealed, so a
/// Home says it before its connection carries anything, and reads its switch.
pub(super) fn belongs_to(endpoint: &Endpoint, home: &Path, key: &DidSigner) {
    is_on(home);
    let owner = Owner {
        home: home.to_path_buf(),
        key: key.key_here().is_none().then(|| key.clone()),
    };
    homes().insert(endpoint.id(), owner);
}

/// The Home of this connection, when it seals.
fn sealing_home(connection: &EndpointId) -> Option<PathBuf> {
    let home = homes().get(connection).map(|owner| owner.home.clone());
    home.filter(|home| is_on(home))
}

/// Whether the Home of this connection seals.
pub(super) fn seals(connection: &EndpointId) -> bool {
    sealing_home(connection).is_some()
}

/// Who a connection is, to other Homes.
#[derive(Clone)]
pub(crate) struct Own {
    id: EndpointId,
    /// The key, or whom to ask for its seals. `None`: nobody said who keeps it.
    key: Option<DidSigner>,
}

impl Own {
    pub(crate) fn of(endpoint: &Endpoint) -> Self {
        let id = endpoint.id();
        let kept = homes().get(&id).and_then(|owner| owner.key.clone());
        Self::with(id, endpoint.secret_key(), kept)
    }

    fn with(id: EndpointId, secret: &iroh::SecretKey, kept: Option<DidSigner>) -> Self {
        // A key that is kept elsewhere reads as zeros here, which everybody knows.
        let key = ed25519_dalek::SigningKey::from_bytes(&secret.to_bytes());
        let is_ours = key.verifying_key().to_bytes() == *id.as_bytes();
        let kept = kept.filter(|kept| kept.verifying_key().to_bytes() == *id.as_bytes());
        let key = if is_ours { Some(key.into()) } else { kept };
        Self { id, key }
    }

    fn key(&self) -> anyhow::Result<DidSigner> {
        self.key.clone().ok_or_else(|| {
            anyhow::anyhow!("nobody said who keeps the key of this connection, so it cannot seal")
        })
    }
}

/// The sending half that the connection opened. Every byte Home gives the
/// connection for one other Home goes through this write.
struct Given {
    stream: SendStream,
    #[cfg(test)]
    from: Option<EndpointId>,
}

impl Given {
    fn new(stream: SendStream, _from: Option<EndpointId>) -> Self {
        Self {
            stream,
            #[cfg(test)]
            from: _from,
        }
    }
}

impl AsyncWrite for Given {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        let written = AsyncWrite::poll_write(Pin::new(&mut self.stream), cx, bytes);
        #[cfg(test)]
        if let (Poll::Ready(Ok(count)), Some(from)) = (&written, &self.from) {
            kept::note(from, &bytes[..*count]);
        }
        written
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        AsyncWrite::poll_flush(Pin::new(&mut self.stream), cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        AsyncWrite::poll_shutdown(Pin::new(&mut self.stream), cx)
    }
}

/// The half of a stream that this Home writes.
pub struct PeerSend(Sending);

enum Sending {
    Readable(Given),
    Sealed(Box<SealedWriter<Given>>),
}

impl PeerSend {
    fn given(&self) -> &Given {
        match &self.0 {
            Sending::Readable(given) => given,
            Sending::Sealed(sealed) => sealed.get_ref(),
        }
    }

    /// Ends the stream after everything that was written.
    pub async fn finish(&mut self) -> std::io::Result<()> {
        self.shutdown().await
    }

    /// Ends a relayed stream. A sealed end waits for room at the other Home
    /// like all bytes before it, and no longer than a relay may be quiet: a
    /// Home that stopped reading holds nothing here.
    pub(crate) async fn finish_relay(&mut self) {
        let ended = tokio::time::timeout(super::CARRIER_RELAY_IDLE, self.finish()).await;
        if ended.is_err() {
            let _ = self.reset(VarInt::from_u32(0));
        }
    }

    /// Ends the stream now, whatever is still on its way.
    pub fn reset(&mut self, code: VarInt) -> Result<(), iroh::endpoint::ClosedStream> {
        match &mut self.0 {
            Sending::Readable(given) => given.stream.reset(code),
            Sending::Sealed(sealed) => sealed.get_mut().stream.reset(code),
        }
    }

    /// Waits until the other Home has everything, or wants no more.
    pub fn stopped(
        &self,
    ) -> impl Future<Output = Result<Option<VarInt>, StoppedError>> + Send + 'static {
        self.given().stream.stopped()
    }
}

impl From<SendStream> for PeerSend {
    fn from(stream: SendStream) -> Self {
        Self(Sending::Readable(Given::new(stream, None)))
    }
}

impl AsyncWrite for PeerSend {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        match &mut self.0 {
            Sending::Readable(given) => Pin::new(given).poll_write(cx, bytes),
            Sending::Sealed(sealed) => Pin::new(sealed.as_mut()).poll_write(cx, bytes),
        }
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        match &mut self.0 {
            Sending::Readable(given) => Pin::new(given).poll_flush(cx),
            Sending::Sealed(sealed) => Pin::new(sealed.as_mut()).poll_flush(cx),
        }
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        match &mut self.0 {
            Sending::Readable(given) => Pin::new(given).poll_shutdown(cx),
            Sending::Sealed(sealed) => Pin::new(sealed.as_mut()).poll_shutdown(cx),
        }
    }
}

/// The half of a stream that this Home reads.
pub struct PeerRecv(Reading);

enum Reading {
    Readable(Again<RecvStream>),
    Sealed(Box<SealedReader<RecvStream>>),
}

impl PeerRecv {
    /// Everything up to the end of the stream, and at most `most` bytes.
    pub async fn read_to_end(&mut self, most: usize) -> std::io::Result<Vec<u8>> {
        let mut all = Vec::new();
        self.take(most as u64 + 1).read_to_end(&mut all).await?;
        if all.len() > most {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "the stream is longer than its limit",
            ));
        }
        Ok(all)
    }
}

impl From<RecvStream> for PeerRecv {
    fn from(stream: RecvStream) -> Self {
        Self(Reading::Readable(
            std::io::Cursor::new(Vec::new()).chain(stream),
        ))
    }
}

impl AsyncRead for PeerRecv {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        out: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        match &mut self.0 {
            Reading::Readable(reader) => Pin::new(reader).poll_read(cx, out),
            Reading::Sealed(reader) => Pin::new(reader.as_mut()).poll_read(cx, out),
        }
    }
}

/// Opens a stream to the Home this client is connected to.
pub(super) async fn open(client: &CarrierClient) -> anyhow::Result<(PeerSend, PeerRecv)> {
    let own = Own::of(&client._endpoint);
    open_for(&client.conn, &own, seals(&own.id)).await
}

/// The same for a connection made for one errand, whose Home the caller knows.
pub(crate) async fn open_from(
    home: &Path,
    own: &Own,
    conn: &Connection,
) -> anyhow::Result<(PeerSend, PeerRecv)> {
    open_for(conn, own, is_on(home)).await
}

async fn open_for(
    conn: &Connection,
    own: &Own,
    sealed: bool,
) -> anyhow::Result<(PeerSend, PeerRecv)> {
    let (send, recv) = conn.open_bi().await?;
    let given = Given::new(send, Some(own.id));
    if !sealed {
        return Ok((PeerSend(Sending::Readable(given)), recv.into()));
    }
    let other = conn.remote_id().as_verifying_key();
    let (send, recv) = stream::call(given, recv, own.key()?, &other)?;
    Ok((
        PeerSend(Sending::Sealed(Box::new(send))),
        PeerRecv(Reading::Sealed(Box::new(recv))),
    ))
}

/// A stream that another Home opened.
pub(crate) struct PeerCall {
    pub(crate) send: PeerSend,
    pub(crate) recv: PeerRecv,
    /// This Home seals, and the call came readably.
    pub(crate) readable: bool,
}

/// Takes a stream that `caller` opened to the Home `home`.
pub(crate) async fn arrived(
    home: &Path,
    own: &Own,
    caller: PublicKey,
    (send, recv): (SendStream, RecvStream),
) -> anyhow::Result<PeerCall> {
    let given = Given::new(send, Some(own.id));
    if !is_on(home) {
        return Ok(PeerCall {
            send: PeerSend(Sending::Readable(given)),
            recv: recv.into(),
            readable: false,
        });
    }
    let caller = caller.as_verifying_key();
    let start = stream::answer(given, recv, own.key()?, &caller);
    let arrived = tokio::time::timeout(super::CARRIER_PEER_LINE_WAIT, start).await??;
    Ok(match arrived {
        Arrived::Sealed(send, recv) => PeerCall {
            send: PeerSend(Sending::Sealed(send)),
            recv: PeerRecv(Reading::Sealed(recv)),
            readable: false,
        },
        Arrived::Readable(send, recv) => PeerCall {
            send: PeerSend(Sending::Readable(send)),
            recv: PeerRecv(Reading::Readable(recv)),
            readable: true,
        },
    })
}

/// Whether a Home that seals still answers this readable request.
///
/// Its bytes came readably already, and refusing a message would only take it
/// from the owner. So a message is taken, and the answer is a receipt without
/// a word of it. Signed downloads are for everybody. A meeting point serves
/// Homes without the switch as before: what it has for them is a list for
/// everybody, or was left there readably. Letters are asked for sealed, always.
/// All else is refused.
pub(super) fn answers_readably(request: &super::CarrierMessage) -> bool {
    match request.op.as_str() {
        "release_head" | "file" | "content_fetch" | "capsule_bundle_fetch" => true,
        "provider_invoke" => {
            let name = |field: &str| request.data[field].as_str().unwrap_or_default();
            let (target, operation) = (name("target"), name("operation"));
            call::is_a_delivery(target, operation)
                || (target == "collaboration" && !letterbox::is_about_letters(operation))
        }
        _ => false,
    }
}

/// A call between two people, sealed for the one it is meant for.
pub(super) struct PersonsCall {
    pub(super) invocation: ProviderInvocation,
    pub(super) request: serde_json::Value,
    answer: crate::sealed::letter::AnswerKey,
}

impl PersonsCall {
    /// Seals `invocation` when this Home seals and the call goes from person
    /// to person. A call that names nobody is refused before anything is sent.
    pub(super) fn seal(
        endpoint: Option<&Endpoint>,
        dial_did: &str,
        invocation: &ProviderInvocation,
        request: &serde_json::Value,
    ) -> Result<Option<Self>, ProviderError> {
        // Two people of one Home need no connection.
        let home = endpoint
            .filter(|endpoint| {
                call::is_for_a_person(&invocation.target)
                    && super::did_to_public_key(dial_did) != Some(endpoint.id())
            })
            .and_then(|endpoint| sealing_home(&endpoint.id()));
        let Some(home) = home else {
            return Ok(None);
        };
        let message = super::carrier_provider_invoke_message(invocation, request.clone());
        let (request, answer) = call::seal(&home, &message)
            .map_err(|error| ProviderError::Provider(format!("not sent: {error}")))?;
        Ok(Some(Self {
            invocation: ProviderInvocation {
                source: call::TARGET.into(),
                target: call::TARGET.into(),
                op: call::OP.into(),
                request: serde_json::Value::Null,
                transfer: super::ProviderTransfer::Json,
                range: None,
                progress: None,
                transport: invocation.transport.clone(),
            },
            request,
            answer,
        }))
    }

    /// The answer, as if the call had not been sealed.
    pub(super) fn open(
        &self,
        reply: Result<serde_json::Value, ProviderError>,
    ) -> Result<serde_json::Value, ProviderError> {
        let failed = super::peer_route::peer_route_failed;
        let answer = call::open_answer(&reply?, &self.answer).map_err(|_| failed("failed"))?;
        super::carrier_provider_invoke_result("", "", answer).map_err(|error| {
            failed(
                error
                    .downcast_ref::<CarrierProviderDecision>()
                    .map_or("failed", |decision| decision.code),
            )
        })
    }
}

/// Answers a call that another Home sealed for a person of this Home. Who sent
/// it is what the connection of the two Homes proved, sealed or not.
pub(super) async fn answer_persons_call(
    registry: &Arc<super::ProviderRegistry>,
    data: &serde_json::Value,
    transport: &super::CarrierTransportObservation,
    caller: super::CarrierProviderCaller<'_>,
) -> anyhow::Result<serde_json::Value> {
    let is_a_call = ["source", "target"].map(|field| data[field] == call::TARGET) == [true; 2]
        && data["operation"] == call::OP
        && super::validate_carrier_provider_invocation(
            call::TARGET,
            call::TARGET,
            call::OP,
            "json",
            &data["request"],
        )
        .is_ok();
    let opened = match caller {
        super::CarrierProviderCaller::Peer { data_dir, .. } if is_a_call => {
            call::open(data_dir, &data["request"]).ok()
        }
        _ => None,
    };
    let Some((message, key)) = opened else {
        return Ok(serde_json::json!({
            "ok": false,
            "code": "denied",
            "error": say!("server.this_home_does_not_open_this_call"),
        }));
    };
    let answer =
        super::carrier_provider_invoke_registry(registry, &message, transport, caller, None);
    let answer = Box::pin(answer).await?;
    let answer = key.seal(&serde_json::to_vec(&answer)?)?;
    Ok(serde_json::json!({"ok": true, "result": {"status": "ok", "answer": answer}}))
}

/// A connection that keeps everything it is given, for the tests.
#[cfg(test)]
pub(crate) mod kept {
    use super::*;

    static KEPT: LazyLock<Mutex<BTreeMap<EndpointId, Vec<u8>>>> = LazyLock::new(Mutex::default);

    fn all() -> MutexGuard<'static, BTreeMap<EndpointId, Vec<u8>>> {
        KEPT.lock().unwrap_or_else(|error| error.into_inner())
    }

    /// From now on the connection of this Home keeps what Home gives it.
    pub(crate) fn from_now_on(home: EndpointId) {
        all().insert(home, Vec::new());
    }

    pub(super) fn note(home: &EndpointId, bytes: &[u8]) {
        if let Some(kept) = all().get_mut(home) {
            kept.extend_from_slice(bytes);
        }
    }

    /// A broadcast goes to the connection as one piece.
    pub(in crate::carrier) fn broadcast(home: &EndpointId, bytes: &[u8]) {
        note(home, bytes);
    }

    pub(crate) fn by(home: EndpointId) -> Vec<u8> {
        all().get(&home).cloned().unwrap_or_default()
    }
}

#[cfg(test)]
mod key_tests {
    use super::*;
    use iroh_relay::protos::handshake::{KeptKey, ToSign};

    /// Home can have its keys in a process of their own. What stands for the key
    /// here is known to everybody, so Home seals nothing with it. It asks the one
    /// that keeps the key, and only for this same key. Falsifiers: take the bytes
    /// of the key, or the keeper that is named, without a look at whose they are.
    #[test]
    fn a_key_in_another_process_never_seals() {
        struct Elsewhere;
        impl KeptKey for Elsewhere {
            fn sign(&self, _: ToSign<'_>) -> Option<[u8; 64]> {
                None
            }
        }
        let here = iroh::SecretKey::from_bytes(&[5; 32]);
        assert!(Own::with(here.public(), &here, None).key().is_ok());
        let kept = iroh::SecretKey::kept(here.public(), std::sync::Arc::new(Elsewhere));
        assert!(Own::with(here.public(), &kept, None).key().is_err());
        let signer = |seed: u8| DidSigner::from(ed25519_dalek::SigningKey::from_bytes(&[seed; 32]));
        assert!(Own::with(here.public(), &kept, Some(signer(6)))
            .key()
            .is_err());
        let named = Own::with(here.public(), &kept, Some(signer(5)))
            .key()
            .unwrap();
        assert_eq!(named.verifying_key().to_bytes(), *here.public().as_bytes());
    }
}
