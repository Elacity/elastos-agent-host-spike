//! Helpers that work with a key. The keeper starts them and hands them their key;
//! Home asks them through it and never sees one.
//!
//! Each helper has one lane, and one question at a time is on it. A helper that
//! ends breaks only the question it had: the next one finds a new helper, which
//! starts closed, as after a start of Home.

use std::collections::HashMap;
use std::future::Future;
use std::io;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard};
use std::task::{Context as Task, Poll};

use anyhow::{Context, Result};
use elastos_runtime::provider::{BridgeProviderConfig, ProviderBridge};
use elastos_wallet_contract::{
    WalletProviderOperationV2, WalletProviderRequestV2, WalletProviderResponseV2, WipingJson,
    WALLET_BUS_OPERATION,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::io::{
    AsyncBufRead, AsyncBufReadExt as _, AsyncRead, AsyncReadExt as _, AsyncWriteExt as _,
    BufReader, ReadBuf,
};
use tokio::net::UnixStream;
use zeroize::Zeroizing;

use super::secrets::Secrets;
use super::token::Kind;
use super::Keeper;
use crate::home_key_custody::SecretKey32;

/// A helper that works with a key of the Home.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Helper {
    /// The Home's name, and what it signs for a chat.
    Did,
    /// The files of local apps.
    LocalApps,
    /// The Library's files.
    Files,
    Wallet,
}

impl Helper {
    pub(super) const ALL: [Self; 4] = [Self::Did, Self::LocalApps, Self::Files, Self::Wallet];

    pub(super) fn place(self) -> usize {
        match self {
            Self::Did => 0,
            Self::LocalApps => 1,
            Self::Files => 2,
            Self::Wallet => 3,
        }
    }
}

type Starting = Pin<Box<dyn Future<Output = Result<Arc<ProviderBridge>>> + Send>>;

/// What the program knows about its helpers and the local app files.
pub trait HelperStarts: Send + Sync {
    /// Before the first folder is made: decide about a marker of another key.
    fn prepare_local_apps(&self, data_dir: &Path) -> Result<()>;
    fn other_local_apps_marker(&self, data_dir: &Path) -> bool;
    /// Moves old files to their own key. The error is the sentence for people.
    fn bring_up_local_apps(
        &self,
        data_dir: &Path,
        device_key: &[u8; 32],
    ) -> std::result::Result<BridgeProviderConfig, String>;
    /// `config` comes from [`Self::bring_up_local_apps`], for that helper only.
    fn start(
        &self,
        helper: Helper,
        data_dir: PathBuf,
        device_key: Zeroizing<[u8; 32]>,
        config: Option<BridgeProviderConfig>,
    ) -> Starting;
}

/// A question to a helper and its answer are one line each. The Library's are the
/// longest.
const LONGEST_QUESTION: u64 = elastos_common::MAX_WHOLE_CONTENT_BYTES as u64 + 1024;
const LONGEST_ANSWER: u64 = 8 * LONGEST_QUESTION;
/// In the place of an answer: the helper gave none. Home's words follow. No answer
/// of a helper begins like this, because each is a JSON object.
const NO_ANSWER: u8 = b'!';
/// The whole answer to a lock or a shutdown of a helper that has ended already, which
/// is all that these want. Home starts a new one for its next question.
const ENDED: &str = r#"{"helper":"ended","status":"ok"}"#;

async fn read_line(
    lane: &mut (impl AsyncBufRead + Unpin),
    longest: u64,
) -> io::Result<Option<Zeroizing<Vec<u8>>>> {
    let mut line = Zeroizing::new(Vec::new());
    lane.take(longest).read_until(b'\n', &mut line).await?;
    match line.pop() {
        None => Ok(None),
        Some(b'\n') => Ok(Some(line)),
        Some(_) => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "a question to a helper, or its answer, is too large",
        )),
    }
}

/// The next line on a lane. One that is too long is read to its end and refused, so
/// the one after it finds its place. `None`: the other side has gone.
async fn next_line(lane: &mut (impl AsyncBufRead + Unpin), longest: u64) -> Option<Given> {
    let too_long = match read_line(lane, longest).await {
        Ok(line) => return line.map(Ok),
        Err(error) if error.kind() == io::ErrorKind::InvalidData => error,
        Err(_) => return None,
    };
    loop {
        match read_line(lane, longest).await {
            Ok(Some(_)) => return Some(Err(too_long)),
            Err(error) if error.kind() == io::ErrorKind::InvalidData => {}
            _ => return None,
        }
    }
}

// -- the keeper's side --------------------------------------------------------

type Running = Arc<Mutex<Option<Arc<ProviderBridge>>>>;

pub(super) struct Helpers {
    /// A lane is taken by the first start of its helper and serves all later ones.
    lanes: Mutex<HashMap<Helper, std::os::unix::net::UnixStream>>,
    running: HashMap<Helper, Running>,
    local_apps: Mutex<Option<BridgeProviderConfig>>,
}

fn open<T>(lock: &Mutex<T>) -> MutexGuard<'_, T> {
    lock.lock().unwrap_or_else(|error| error.into_inner())
}

impl Helpers {
    pub(super) fn new(lanes: Vec<std::os::unix::net::UnixStream>) -> Result<Self> {
        for lane in &lanes {
            lane.set_nonblocking(true)?;
        }
        Ok(Self {
            lanes: Mutex::new(Helper::ALL.into_iter().zip(lanes).collect()),
            running: Helper::ALL
                .into_iter()
                .map(|helper| (helper, Running::default()))
                .collect(),
            local_apps: Mutex::default(),
        })
    }

    pub(super) fn keep_config(&self, config: BridgeProviderConfig) {
        *open(&self.local_apps) = Some(config);
    }

    pub(super) fn config(&self) -> Option<BridgeProviderConfig> {
        open(&self.local_apps).clone()
    }

    /// From now on `bridge` answers what comes on the lane of this helper.
    pub(super) async fn serve(
        &self,
        helper: Helper,
        bridge: Arc<ProviderBridge>,
        secrets: &Arc<Secrets>,
    ) -> Result<()> {
        let running = Arc::clone(&self.running[&helper]);
        let before = open(&running).replace(bridge);
        if let Some(before) = before {
            let _ = before.shutdown().await;
        }
        let lane = open(&self.lanes).remove(&helper);
        if let Some(lane) = lane {
            let lane = UnixStream::from_std(lane)?;
            tokio::spawn(answer_lane(helper, lane, running, Arc::clone(secrets)));
        }
        Ok(())
    }

    pub(super) async fn end(&self) {
        let running: Vec<_> = self
            .running
            .values()
            .filter_map(|bridge| open(bridge).take())
            .collect();
        for bridge in running {
            let _ = bridge.shutdown().await;
        }
    }
}

async fn answer_lane(helper: Helper, lane: UnixStream, running: Running, secrets: Arc<Secrets>) {
    let (read, mut write) = lane.into_split();
    let mut read = BufReader::new(read);
    while let Some(line) = next_line(&mut read, LONGEST_QUESTION).await {
        let answered = match line {
            Ok(line) => answer(helper, &line, &running, &secrets).await,
            Err(error) => Err(error.into()),
        };
        let mut answer = match answered {
            Ok(answer) => Zeroizing::new(answer.to_string().into_bytes()),
            Err(error) => {
                let words = error.to_string().replace('\n', " ");
                Zeroizing::new([&[NO_ANSWER], words.as_bytes()].concat())
            }
        };
        answer.push(b'\n');
        if write.write_all(&answer).await.is_err() {
            return;
        }
    }
}

async fn answer(
    helper: Helper,
    line: &[u8],
    running: &Running,
    secrets: &Secrets,
) -> Result<Value> {
    // Only a helper that gave no answer is an error here, because Home starts another
    // one then.
    let refused = |code: &str, message: &str| {
        Ok(json!({"status": "error", "code": code, "message": message}))
    };
    let request = match serde_json::from_slice::<Value>(line) {
        Ok(request) => WipingJson::from(request),
        Err(error) => return refused("invalid_request", &error.to_string()),
    };
    let bridge = open(running).clone();
    let bridge = match bridge {
        Some(bridge) => bridge,
        None if ends_a_helper(&request) => return Ok(serde_json::from_str(ENDED)?),
        None => anyhow::bail!("the helper has ended"),
    };
    match request.get("op").and_then(Value::as_str) {
        Some("shutdown") => {
            return match bridge.shutdown().await {
                Ok(()) => {
                    open(running).take();
                    Ok(json!({"status": "ok"}))
                }
                Err(error) => refused("shutdown_failed", &error.to_string()),
            };
        }
        // Its start gave it its settings and its key.
        Some("init") => return refused("invalid_request", "this helper has started already"),
        _ => {}
    }
    let keys = match helper {
        Helper::Wallet => WalletKeys::of(&request, secrets),
        _ => Ok(WalletKeys::None),
    };
    let keys = match keys {
        Ok(keys) => keys,
        Err(error) => return refused("key_refused", &error.to_string()),
    };
    let mut answer = bridge.send_raw(keys.question().unwrap_or(&request)).await;
    match &mut answer {
        Ok(answer) => {
            if let Err(error) = keys.settle(answer, secrets) {
                return refused("invalid_answer", &error.to_string());
            }
        }
        // Its next question finds a new helper. This one is not left behind with what
        // it knows; when it does not end, the next start asks it again.
        Err(_) => {
            // The first answer can be the fault that ended it.
            if bridge.shutdown().await.is_ok() || bridge.shutdown().await.is_ok() {
                let _ = open(running).take_if(|now| Arc::ptr_eq(now, &bridge));
                // It had ended before anybody knew, and that is what these want.
                if ends_a_helper(&request) {
                    return Ok(serde_json::from_str(ENDED)?);
                }
            }
        }
    }
    Ok(answer?)
}

/// The keys in a question to Wallet or in its answer. Home only names them.
enum WalletKeys {
    None,
    /// The key of its own files.
    Unlock(WipingJson),
    /// The person takes the keys of their accounts along in a Kit.
    Take,
    /// The person brought them in a Kit. Home asked with their names, and gets its
    /// answer to that question.
    Bring {
        asked: Box<WalletProviderRequestV2>,
        with_keys: Box<WalletProviderRequestV2>,
        filled: WipingJson,
    },
}

impl WalletKeys {
    fn of(request: &Value, secrets: &Secrets) -> Result<Self> {
        let question = &request["request"];
        match request["op"].as_str() {
            Some("unlock") => {
                let token = request[crate::wallet_key_custody::KEPT_KEY]
                    .as_str()
                    .context("the wallet key comes from the key keeper")?;
                let (_, _, key) = secrets.open(Kind::Wallet, token)?;
                let key = SecretKey32::from_slice(&key, "no wallet key")?;
                let unlock = crate::wallet_key_custody::unlock_request_here(&key);
                return Ok(Self::Unlock(unlock));
            }
            Some(WALLET_BUS_OPERATION) => {}
            _ => return Ok(Self::None),
        }
        match question["operation"]["kind"].as_str() {
            Some("export_managed_recovery_set") => return Ok(Self::Take),
            Some("import_managed_recovery_set") => {}
            _ => return Ok(Self::None),
        }
        let asked = WalletProviderRequestV2::deserialize(question)?;
        let mut operation = asked.operation.clone();
        let WalletProviderOperationV2::ImportManagedRecoverySet { recovery_set } = &mut operation
        else {
            anyhow::bail!("another question than it says");
        };
        let mut any = false;
        for entry in &mut recovery_set.keys {
            any |= secrets.fill_wallet_keys(&mut entry.recovery_key)?;
        }
        if !any {
            return Ok(Self::None);
        }
        let with_keys = asked.with_operation(operation)?;
        // What Runtime wrote beside the question stays with it.
        let mut filled = WipingJson::from(request.clone());
        filled.insert("request", serde_json::to_value(&with_keys)?);
        Ok(Self::Bring {
            asked: Box::new(asked),
            with_keys: Box::new(with_keys),
            filled,
        })
    }

    /// The question as Wallet gets it, when it is another one than Home's.
    fn question(&self) -> Option<&Value> {
        match self {
            Self::None | Self::Take => None,
            Self::Unlock(filled) | Self::Bring { filled, .. } => Some(filled),
        }
    }

    fn settle(&self, answer: &mut Value, secrets: &Secrets) -> Result<()> {
        match self {
            Self::None | Self::Unlock(_) => Ok(()),
            Self::Take => secrets.keep_wallet_keys(answer),
            Self::Bring {
                asked, with_keys, ..
            } => {
                if answer["status"] == "ok" {
                    let given = WalletProviderResponseV2::deserialize(&answer["data"])?;
                    given.validate_for_request(with_keys)?;
                    let given = WalletProviderResponseV2::for_request(asked, given.result);
                    answer["data"] = serde_json::to_value(given)?;
                }
                Ok(())
            }
        }
    }
}

/// A helper that has ended has done what this asks.
fn ends_a_helper(request: &Value) -> bool {
    matches!(request["op"].as_str(), Some("lock" | "shutdown"))
}

// -- Home's side ----------------------------------------------------------------

/// A bridge to a helper that the keeper starts. It outlives the helper and the
/// keeper: a question that had no answer fails, and the next one starts both anew.
pub(super) fn bridge(
    keeper: &Arc<Keeper>,
    helper: Helper,
    first: (u64, std::os::unix::net::UnixStream),
) -> Result<Arc<ProviderBridge>> {
    let (ours, theirs) = tokio::io::duplex(256 * 1024);
    let (answers, given) = tokio::sync::mpsc::channel(1);
    let first = Lane::new(first)?;
    tokio::spawn(ask_lane(Arc::clone(keeper), helper, first, theirs, answers));
    let answers = Answers {
        given,
        now: Zeroizing::default(),
        at: 0,
    };
    Ok(Arc::new(ProviderBridge::from_io(answers, ours)))
}

struct Lane {
    /// Which keeper this lane leads to.
    keeper: u64,
    read: BufReader<tokio::net::unix::OwnedReadHalf>,
    write: tokio::net::unix::OwnedWriteHalf,
}

impl Lane {
    fn new((keeper, lane): (u64, std::os::unix::net::UnixStream)) -> Result<Self> {
        lane.set_nonblocking(true)?;
        let (read, write) = UnixStream::from_std(lane)?.into_split();
        Ok(Self {
            keeper,
            read: BufReader::new(read),
            write,
        })
    }

    /// An error inside is about this answer alone. One outside is the end of the
    /// lane.
    async fn ask(&mut self, line: &[u8]) -> io::Result<Given> {
        self.write.write_all(line).await?;
        self.write.write_all(b"\n").await?;
        next_line(&mut self.read, LONGEST_ANSWER)
            .await
            .ok_or_else(|| io::ErrorKind::UnexpectedEof.into())
    }
}

type Given = io::Result<Zeroizing<Vec<u8>>>;

async fn ask_lane(
    keeper: Arc<Keeper>,
    helper: Helper,
    first: Lane,
    asked: tokio::io::DuplexStream,
    answers: tokio::sync::mpsc::Sender<Given>,
) {
    let mut asked = BufReader::new(asked);
    let mut lane = Some(first);
    let mut started = true;
    // Wallet has taken its key, and nobody has closed it since.
    let mut open = false;
    'questions: while let Some(line) = next_line(&mut asked, LONGEST_QUESTION).await {
        let line = match line {
            Ok(line) => line,
            Err(error) => {
                if answers.send(Err(error)).await.is_err() {
                    return;
                }
                continue;
            }
        };
        let (ends, shutdown, unlock) = {
            let request = serde_json::from_slice::<Value>(&line).map(WipingJson::from);
            request.map_or((false, false, false), |request| {
                let is = |op: &str| request["op"] == op;
                (ends_a_helper(&request), is("shutdown"), is("unlock"))
            })
        };
        // Whoever asks for an end does not get the key back afterwards.
        open &= !ends;
        // Its keeper has ended since the last question, and the helper with it. This
        // question is not on its way yet, so it goes to the next one.
        if lane
            .as_ref()
            .is_some_and(|lane| !keeper.is_now(lane.keeper))
        {
            (lane, started) = (None, false);
        }
        // Home learns only from its next question that a helper has ended. When that one
        // opens Wallet it is asked once more, or the person who opens Home has none.
        let mut again = unlock;
        let answer = loop {
            if !started && !ends {
                match start_again(&keeper, helper, &mut lane, &mut open).await {
                    Ok(()) => started = true,
                    Err(error) => {
                        let lost = io::Error::new(io::ErrorKind::BrokenPipe, format!("{error:#}"));
                        if answers.send(Err(lost)).await.is_err() {
                            return;
                        }
                        continue 'questions;
                    }
                }
            }
            let ended = || Ok(Zeroizing::new(ENDED.as_bytes().to_vec()));
            let answer = match lane.as_mut() {
                None => ended(),
                Some(now) => match now.ask(&line).await {
                    Ok(Ok(answer)) if answer.first() == Some(&NO_ANSWER) => {
                        started = false;
                        let words = String::from_utf8_lossy(&answer[1..]).into_owned();
                        Err(io::Error::new(io::ErrorKind::BrokenPipe, words))
                    }
                    Ok(answer) => {
                        started &= !answer
                            .as_ref()
                            .is_ok_and(|text| text[..] == *ENDED.as_bytes());
                        answer
                    }
                    Err(error) => {
                        // A keeper that does not answer here any more has nothing to say
                        // elsewhere. When this returns it has ended, and with it the line
                        // that its helper reads from.
                        let (keeper, number) = (Arc::clone(&keeper), now.keeper);
                        let gone = tokio::task::spawn_blocking(move || keeper.gone(number)).await;
                        (lane, started) = (None, false);
                        match gone {
                            Ok(()) if ends => ended(),
                            _ => Err(error),
                        }
                    }
                },
            };
            if answer.is_ok() || !std::mem::take(&mut again) {
                break answer;
            }
        };
        open |= unlock && answer.as_ref().is_ok_and(|answer| says_ok(answer));
        let ended = shutdown && answer.is_ok();
        if answers.send(answer).await.is_err() || ended {
            return;
        }
        // The owner opens Home again soon, and Wallet is to be there then.
        if ends && lane.is_none() {
            match start_again(&keeper, helper, &mut lane, &mut open).await {
                Ok(()) => started = true,
                Err(error) => tracing::warn!("a helper waits for its next question: {error:#}"),
            }
        }
    }
    // Nobody asks this helper any more.
    if let Some(mut lane) = lane {
        let _ = lane.ask(br#"{"op":"shutdown"}"#).await;
    }
}

fn says_ok(answer: &[u8]) -> bool {
    serde_json::from_slice::<Value>(answer).is_ok_and(|answer| answer["status"] == "ok")
}

/// Starts the helper once more. A lane to a keeper that still runs stays, also when
/// the helper does not start: there is no other one to it. `open`: Wallet had its key
/// when it ended, so the next one gets it too, if the keeper still gives it. It gives
/// none for a Home that is closed.
async fn start_again(
    keeper: &Arc<Keeper>,
    helper: Helper,
    lane: &mut Option<Lane>,
    open: &mut bool,
) -> Result<()> {
    let asked = Arc::clone(keeper);
    let known = lane.as_ref().map(|lane| lane.keeper);
    let new = tokio::task::spawn_blocking(move || asked.start_helper(helper, known)).await??;
    if let Some(new) = new {
        *lane = Some(Lane::new(new)?);
    }
    let lane = lane.as_mut().context("the helper has no lane")?;
    if std::mem::take(open) {
        let asked = Arc::clone(keeper);
        let key = tokio::task::spawn_blocking(move || asked.wallet_key_now()).await?;
        if let Ok(Some(key)) = key {
            let request = crate::wallet_key_custody::unlock_request_kept(&key);
            let answer = lane.ask(request.to_string().as_bytes()).await??;
            *open = says_ok(&answer);
        }
    }
    Ok(())
}

/// The answers of a helper as a bridge reads them: line after line, and an error for
/// a question that has none.
struct Answers {
    given: tokio::sync::mpsc::Receiver<Given>,
    now: Zeroizing<Vec<u8>>,
    at: usize,
}

impl AsyncBufRead for Answers {
    fn poll_fill_buf(self: Pin<&mut Self>, task: &mut Task<'_>) -> Poll<io::Result<&[u8]>> {
        let this = self.get_mut();
        if this.at >= this.now.len() {
            match this.given.poll_recv(task) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(None) => return Poll::Ready(Ok(&[])),
                Poll::Ready(Some(Err(error))) => return Poll::Ready(Err(error)),
                Poll::Ready(Some(Ok(mut line))) => {
                    line.push(b'\n');
                    (this.now, this.at) = (line, 0);
                }
            }
        }
        Poll::Ready(Ok(&this.now[this.at..]))
    }

    fn consume(self: Pin<&mut Self>, amount: usize) {
        self.get_mut().at += amount;
    }
}

impl AsyncRead for Answers {
    fn poll_read(
        mut self: Pin<&mut Self>,
        task: &mut Task<'_>,
        into: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let given = match self.as_mut().poll_fill_buf(task) {
            Poll::Ready(Ok(given)) => given,
            Poll::Ready(Err(error)) => return Poll::Ready(Err(error)),
            Poll::Pending => return Poll::Pending,
        };
        let amount = given.len().min(into.remaining());
        into.put_slice(&given[..amount]);
        self.consume(amount);
        Poll::Ready(Ok(()))
    }
}
