//! The few questions that a new Home asks an old one.
//!
//! Each question carries the proof that its Home has the code. The answers are
//! signed or sealed for that move, so what is in between can only stop them.

use std::sync::Arc;
use std::time::Duration;

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use elastos_person_parcel::{Address, Head, MoveCode, ParcelKeys, Receipt, PIECE_BYTES};
use elastos_runtime::provider::{
    Provider, ProviderCarrierRoute, ProviderError, ProviderInvocation, ProviderInvocationTransport,
    ProviderRegistry, ProviderTransfer, ResourceRequest, ResourceResponse,
};

use super::leaving::{self, Given};
use super::*;

pub(crate) const TARGET: &str = "person-move";
/// A sealed piece in base64, and the words around it.
pub(crate) const MAX_REPLY_BYTES: usize = PIECE_BYTES / 3 * 4 + 16 * 1024;
const MAX_REQUEST_BYTES: usize = 16 * 1024;
const OPS: [&str; 4] = ["head", "piece", "arrived", "cleared"];
/// How many pieces this Home reads and seals at the same time, for all moves.
const AT_ONCE: usize = 8;
const DIAL: Duration = Duration::from_secs(20);
const REPLY: Duration = Duration::from_secs(120);

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Question {
    op: String,
    parcel: ParcelId,
    proof: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    of: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    digest: Option<String>,
    #[serde(default)]
    index: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    receipt: Option<Signed<Receipt>>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "answer", rename_all = "snake_case")]
pub(super) enum Answer {
    Head {
        head: Box<Signed<Head>>,
    },
    Piece {
        sealed: String,
    },
    /// The file is another one by now. A later round has it.
    Changed,
    /// The receipt counts.
    Noted,
    Cleared {
        note: Box<Signed<Cleared>>,
    },
    NotYet,
    /// Ask again in a moment.
    Busy,
    Locked,
    /// This Home knows no such move, or not for this Home.
    Unknown,
}

pub(crate) struct MoveProvider {
    data_dir: PathBuf,
}

/// Lets other Homes ask. Whether they get an answer is decided at each question.
pub(super) async fn let_homes_ask(data_dir: &Path, registry: &Arc<ProviderRegistry>) -> Result<()> {
    let provider = Arc::new(MoveProvider {
        data_dir: data_dir.to_path_buf(),
    });
    registry
        .register_runtime_provider_target(TARGET, provider)
        .await?;
    Ok(())
}

#[async_trait::async_trait]
impl Provider for MoveProvider {
    async fn handle(&self, _request: ResourceRequest) -> Result<ResourceResponse, ProviderError> {
        Err(refused())
    }

    fn schemes(&self) -> Vec<&'static str> {
        Vec::new()
    }

    fn name(&self) -> &'static str {
        TARGET
    }

    async fn send_raw(
        &self,
        value: &serde_json::Value,
    ) -> Result<serde_json::Value, ProviderError> {
        static PLACES: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(AT_ONCE);
        let (asker, question) = question(value).map_err(|error| {
            tracing::debug!("a question about a move was refused: {error:#}");
            refused()
        })?;
        let Ok(place) = PLACES.try_acquire() else {
            return Ok(serde_json::json!({"answer": "busy"}));
        };
        let data_dir = self.data_dir.clone();
        let answer = tokio::task::spawn_blocking(move || answer(&data_dir, &asker, question))
            .await
            .map_err(|_| refused())?;
        drop(place);
        let answer = answer.unwrap_or_else(|error| {
            if error.is::<crate::home_key_custody::HomeLockedError>() {
                return Answer::Locked;
            }
            tracing::warn!("a question about a move got no answer: {error:#}");
            Answer::Busy
        });
        serde_json::to_value(answer).map_err(|_| refused())
    }
}

fn refused() -> ProviderError {
    ProviderError::Provider("this question about a move was refused".into())
}

/// Who asks is what the connection proved, and never what the question says.
fn question(value: &serde_json::Value) -> Result<(String, Question)> {
    ensure!(
        serde_json::to_vec(value)?.len() <= MAX_REQUEST_BYTES,
        "the question is too long"
    );
    let mut value = value.clone();
    let object = value.as_object_mut().context("this is no question")?;
    let runtime = object.remove("_runtime_invocation");
    let question: Question = serde_json::from_value(value)?;
    ensure!(OPS.contains(&question.op.as_str()), "unknown question");
    let runtime = runtime
        .as_ref()
        .and_then(serde_json::Value::as_object)
        .context("the question came another way")?;
    let capability = format!("provider:{TARGET}->{TARGET}:{}", question.op);
    for (field, expected) in [
        ("schema", "elastos.provider.invocation/v1"),
        ("source", TARGET),
        ("target", TARGET),
        ("op", question.op.as_str()),
        ("capability", capability.as_str()),
        ("transport", "carrier-provider-plane"),
        ("transfer", "json"),
    ] {
        ensure!(
            runtime.get(field).and_then(serde_json::Value::as_str) == Some(expected),
            "the question came another way"
        );
    }
    let asker = crate::collaboration_protocol::authenticated_carrier_source_endpoint(
        runtime.get("carrier"),
    )?;
    Ok((asker, question))
}

/// Every reason not to answer gives the same answer, so nobody learns from it
/// which moves there are.
fn answer(data_dir: &Path, asker: &str, question: Question) -> Result<Answer> {
    if !enabled(data_dir) {
        return Ok(Answer::Unknown);
    }
    let Some(move_) = leaving::by_parcel(data_dir, &question.parcel)? else {
        return Ok(Answer::Unknown);
    };
    let keys = move_.keys(data_dir)?;
    if !keys.proves(&question.proof, asker, &this_home(data_dir)?)
        || move_.ran_out(auth::now_ts())
        || !leaving::admit(data_dir, &move_, asker)?
    {
        return Ok(Answer::Unknown);
    }
    Ok(match question.op.as_str() {
        "head" => match leaving::signed_head(&move_) {
            Some(head) => Answer::Head {
                head: Box::new(head.clone()),
            },
            None => Answer::NotYet,
        },
        "piece" => {
            let (of, digest) = question
                .of
                .zip(question.digest)
                .context("a piece of what")?;
            match leaving::give(data_dir, &move_, &of, &digest, question.index)? {
                Given::Changed => {
                    leaving::list_again(data_dir, &question.parcel)?;
                    Answer::Changed
                }
                Given::Piece(piece) => {
                    let address = Address {
                        of: &of,
                        digest: &digest,
                        index: question.index,
                    };
                    Answer::Piece {
                        sealed: STANDARD.encode(keys.seal(address, &piece)?),
                    }
                }
            }
        }
        "arrived" => {
            let receipt = question.receipt.context("a receipt is missing")?;
            if leaving::arrived(data_dir, &question.parcel, asker, receipt)? {
                Answer::Noted
            } else {
                Answer::NotYet
            }
        }
        _ => {
            if move_.stage == leaving::Stage::Unattended {
                leaving::end_clear(data_dir, &question.parcel)?;
            }
            match leaving::by_parcel(data_dir, &question.parcel)?.and_then(|move_| move_.cleared) {
                Some(note) => Answer::Cleared {
                    note: Box::new(note),
                },
                None => Answer::NotYet,
            }
        }
    })
}

/// The new Home's side of one move.
pub(super) struct Asker {
    registry: Arc<ProviderRegistry>,
    home: String,
    parcel: ParcelId,
    keys: ParcelKeys,
    proof: String,
}

impl Asker {
    pub(super) fn new(
        data_dir: &Path,
        registry: Arc<ProviderRegistry>,
        code: &MoveCode,
    ) -> Result<Self> {
        let keys = ParcelKeys::new(&code.parcel, &code.secret);
        Ok(Self {
            proof: keys.proof(&this_home(data_dir)?, &code.home),
            home: code.home.clone(),
            parcel: code.parcel.clone(),
            registry,
            keys,
        })
    }

    async fn ask(&self, op: &str, more: impl FnOnce(&mut Question)) -> Result<Answer> {
        let mut question = Question {
            op: op.into(),
            parcel: self.parcel.clone(),
            proof: self.proof.clone(),
            of: None,
            digest: None,
            index: 0,
            receipt: None,
        };
        more(&mut question);
        let mut answer = self
            .registry
            .invoke_provider(ProviderInvocation {
                source: TARGET.into(),
                target: TARGET.into(),
                op: op.into(),
                request: serde_json::to_value(&question)?,
                transfer: ProviderTransfer::Json,
                range: None,
                progress: None,
                transport: ProviderInvocationTransport::Carrier(ProviderCarrierRoute::PeerDid {
                    peer_did: self.home.clone(),
                    timeout_ms: Some(DIAL.as_millis() as u64),
                    reply_wait_ms: Some(REPLY.as_millis() as u64),
                }),
            })
            .await
            .map_err(|error| {
                tracing::debug!("the old Home did not answer: {error}");
                told(say!("server.your_old_home_does_not_answer_it_may_be_off"))
            })?;
        if let Some(answer) = answer.as_object_mut() {
            answer.remove("_runtime_transfer");
        }
        match serde_json::from_value(answer).context("the old Home answered something else")? {
            Answer::Unknown => Err(told(UNKNOWN)),
            Answer::Locked => Err(told(say!(
                "server.your_old_home_is_locked_this_home_goes_on_as"
            ))),
            Answer::Busy => Err(told(say!(
                "server.your_old_home_is_busy_this_home_asks_again"
            ))),
            answer => Ok(answer),
        }
    }

    pub(super) async fn head(&self) -> Result<Signed<Head>> {
        match self.ask("head", |_| {}).await? {
            Answer::Head { head } => {
                let says = head.check(HEAD_DOMAIN, &self.home)?;
                says.check()?;
                ensure!(
                    says.parcel == self.parcel && says.from == self.home,
                    "the old Home answered about another move"
                );
                Ok(*head)
            }
            _ => Err(told(say!(
                "server.your_old_home_is_not_ready_yet_this_home_asks"
            ))),
        }
    }

    /// `None` means that this file is another one by now.
    pub(super) async fn piece(&self, address: Address<'_>) -> Result<Option<Zeroizing<Vec<u8>>>> {
        let answer = self
            .ask("piece", |question| {
                question.of = Some(address.of.into());
                question.digest = Some(address.digest.into());
                question.index = address.index;
            })
            .await?;
        match answer {
            Answer::Piece { sealed } => {
                Ok(Some(self.keys.open(address, &STANDARD.decode(sealed)?)?))
            }
            Answer::Changed => Ok(None),
            _ => anyhow::bail!("the old Home answered something else"),
        }
    }

    /// The whole of something that this Home knows the digest and the length of.
    pub(super) async fn whole(
        &self,
        of: &str,
        digest: &str,
        bytes: u64,
    ) -> Result<Zeroizing<Vec<u8>>> {
        let mut whole = Zeroizing::new(Vec::new());
        for index in 0..bytes.div_ceil(PIECE_BYTES as u64) {
            let piece = self.piece(Address { of, digest, index }).await?;
            whole.extend_from_slice(&piece.context("the old Home has another list by now")?);
            ensure!(whole.len() as u64 <= bytes, "the old Home gave too much");
        }
        ensure!(
            elastos_person_parcel::digest(&whole) == digest,
            "something was changed on its way"
        );
        Ok(whole)
    }

    pub(super) async fn arrived(&self, receipt: Signed<Receipt>) -> Result<bool> {
        let answer = self
            .ask("arrived", |question| question.receipt = Some(receipt))
            .await?;
        Ok(matches!(answer, Answer::Noted))
    }

    pub(super) async fn cleared(&self) -> Result<Option<Signed<Cleared>>> {
        match self.ask("cleared", |_| {}).await? {
            Answer::Cleared { note } => {
                let says = note.check(CLEARED_DOMAIN, &self.home)?;
                ensure!(
                    says.parcel == self.parcel,
                    "this note is about another move"
                );
                Ok(Some(*note))
            }
            _ => Ok(None),
        }
    }
}

/// The old Home knows no such move, or it answers only another Home.
pub(super) const UNKNOWN: &str = say!("server.your_old_home_does_not_know_this_move_code");
