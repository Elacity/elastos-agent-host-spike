//! Paid apps that do not have to believe their Home: the witnesses.
//!
//! The signed manifest of such an app names 3 to 7 other nodes. Home puts the
//! app's own challenge to all of them. Each looks at the chain itself and signs
//! what it found, and the app counts them ([`WitnessCount`]). A Home that lies
//! has nothing to show: it cannot sign for the witnesses.
//!
//! Who holds an item is public, so a Home could name the wallet of a stranger.
//! That is why a witness wants two signatures: the wallet's own yes, given once
//! for this item and this Home, and Home's over every single question.
//!
//! Any Home can be a witness. Its owner turns it on with `paid_witness`.

use crate::access_gate::{sign, AccessDenial, AccessGrant, LOOKS_FOR_A_PROOF, PROOF_SECONDS};
use elastos_common::access_witness::{needed, WitnessCount, WitnessQuestion, WITNESS_PATH};
use elastos_common::{AccessPolicy, AccessProof};
use futures_util::{stream::FuturesUnordered, StreamExt};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// `config.toml` key for `elastos config set`. Off when absent.
pub const SWITCH: &str = "paid_witness";
/// What Home signs over every question, before the question itself.
const QUESTION_DOMAIN: &str = "elastos.paid-witness.question/v1";
/// How long the yes of a wallet lasts. A witness takes no longer one.
const YES_SECONDS: u64 = 30 * 24 * 60 * 60;
/// A yes that ends sooner is asked for again, so that no app loses it at once.
const YES_LEFT: u64 = 10 * 60;
/// Of a question and of an answer.
pub(crate) const LIMIT: usize = 4096;
/// One witness may take this long. The others do not wait for it.
const ONE_WITNESS: Duration = Duration::from_secs(30);
/// Questions that a witness looks up at the same time.
static LOOKS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(8);

/// Off when the key is absent, is no boolean, or cannot be read.
pub fn enabled(home: &Path) -> bool {
    let config = crate::config_file::read(home).unwrap_or_default();
    config
        .get(SWITCH)
        .and_then(toml::Value::as_bool)
        .unwrap_or(false)
}

/// What a wallet signs, once for an item and a Home.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Yes {
    /// The Home that may open the item, by its public name.
    pub(crate) home: String,
    /// Unix seconds.
    pub(crate) until: u64,
    /// `personal_sign` over [`yes_text`]: `0x` and 65 bytes in hex.
    pub(crate) signature: String,
}

/// The words that a person reads in their wallet and signs there. Every Home
/// and every witness writes the same ones, so they are in one language.
pub(crate) fn yes_text(item: &str, home: &str, until: u64) -> String {
    let day = elastos_runtime::auth::rfc3339(until);
    format!(
        "Open the paid item {item} in the Home {home} until {day}. This moves no money and \
         gives nothing away. The nodes that this app names see this wallet and when the app \
         is opened."
    )
}

/// One question of a Home to a witness.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Question {
    /// The item. It never names witnesses.
    pub(crate) item: AccessPolicy,
    pub(crate) holder: String,
    pub(crate) session: String,
    /// The app's challenge, in hex.
    pub(crate) nonce: String,
    pub(crate) yes: Yes,
    /// Home's Ed25519 signature over all of this, in hex.
    pub(crate) signature: String,
}

impl Question {
    /// Signed with the key of the Home at `home`, which the wallet's yes names.
    pub(crate) fn sign(
        home: &Path,
        policy: &AccessPolicy,
        ask: &WitnessAsk,
        session: &str,
        yes: Yes,
    ) -> Option<Self> {
        let item = AccessPolicy {
            witnesses: Vec::new(),
            ..policy.clone()
        };
        let mut question = Self {
            item,
            holder: ask.holder.clone(),
            session: session.into(),
            nonce: ask.nonce.clone(),
            yes,
            signature: String::new(),
        };
        let key = elastos_identity::existing_runtime_signer(home).ok()?;
        let signature = key.sign_statement(&question.signed_bytes()).ok()?;
        question.signature = hex::encode(signature);
        Some(question)
    }

    fn signed_bytes(&self) -> Vec<u8> {
        let Yes {
            home,
            until,
            signature,
        } = &self.yes;
        let said = serde_json::json!([
            self.item.canonical_item_id(),
            self.holder,
            self.session,
            self.nonce,
            home,
            until,
            signature,
        ]);
        format!("{QUESTION_DOMAIN}\0{said}").into_bytes()
    }

    /// The wallet that said yes, when this question is whole: signed by the
    /// Home that the wallet named, for this item, and not over.
    fn wallet(&self, now: u64) -> Option<String> {
        let item = &self.item;
        let plain = |text: &str| !text.is_empty() && !text.contains(':');
        let fits = item.witnesses.is_empty()
            && plain(&item.chain)
            && elastos_runtime::auth::validate_evm_address(&item.contract).is_ok()
            && crate::decimal_uint256_to_hex_quantity(&item.item_id).is_some()
            && (now..=now.saturating_add(YES_SECONDS)).contains(&self.yes.until)
            && self.yes.until > now;
        let key = elastos_identity::decode_did_key(&self.yes.home).ok()?;
        let signature: [u8; 64] = hex::decode(&self.signature).ok()?.try_into().ok()?;
        let signature = ed25519_dalek::Signature::from_bytes(&signature);
        if !fits || key.verify_strict(&self.signed_bytes(), &signature).is_err() {
            return None;
        }
        self.yes.wallet(&item.canonical_item_id())
    }
}

impl Yes {
    /// The wallet that signed exactly these words for `item`.
    pub(crate) fn wallet(&self, item: &str) -> Option<String> {
        let text = yes_text(item, &self.home, self.until);
        let signer = elastos_runtime::auth::recover_evm_address(&text, &self.signature);
        Some(signer.ok()?.0)
    }
}

/// What Home needs from the witnesses for one challenge of an app.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WitnessAsk {
    /// The person of this start, by the name that the app knows.
    pub holder: String,
    /// In hex.
    pub nonce: String,
}

/// The yes of one witness. What it signed stands in the question.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WitnessSaid {
    pub block: u64,
    pub expires_at: u64,
    /// In hex.
    pub signature: String,
}

/// What a witness answers when it could find out. A refusal by anything on the
/// way is neither, so a no is said in words and never by a status alone.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Answer {
    Yes(WitnessSaid),
    NotHeld,
}

/// The same, with the witness it came from: its place in the manifest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WitnessYes {
    pub witness: usize,
    pub said: WitnessSaid,
}

impl WitnessYes {
    /// The proof that the witness signed, whole again.
    pub(crate) fn proof(
        &self,
        policy: &AccessPolicy,
        ask: &WitnessAsk,
        session: &str,
    ) -> Option<(AccessProof, Vec<u8>)> {
        let proof = AccessProof {
            item_id: policy.canonical_item_id(),
            holder_did: ask.holder.clone(),
            block: self.said.block,
            session: session.into(),
            expires_at: self.said.expires_at,
            signer_did: policy.witnesses.get(self.witness)?.key.clone(),
            nonce: hex::decode(&ask.nonce).ok()?,
        };
        Some((proof, hex::decode(&self.said.signature).ok()?))
    }
}

/// Why a witness signs nothing. Its asker learns only which of the three.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum No {
    /// The question is not one that this witness answers.
    Invalid,
    NotHeld,
    /// The witness could not find out, or has too much to do.
    Unknown,
}

/// What a witness says: it looks with `look`, on the chain that its own owner
/// set up, whether the wallet that said yes holds the item now. `look` gives
/// the answer, the block and the second of the look.
pub(crate) async fn answer<Look>(
    home: &Path,
    question: Question,
    now: u64,
    look: impl Fn(AccessPolicy, String) -> Look,
) -> Result<WitnessSaid, No>
where
    Look: std::future::Future<Output = Result<(bool, u64, u64), AccessDenial>>,
{
    let wallet = question.wallet(now).ok_or(No::Invalid)?;
    let nonce = hex::decode(&question.nonce).map_err(|_| No::Invalid)?;
    let _one = LOOKS.try_acquire().map_err(|_| No::Unknown)?;
    for _ in 0..LOOKS_FOR_A_PROOF {
        let (held, block, checked_at) = look(question.item.clone(), wallet.clone())
            .await
            .map_err(|_| No::Unknown)?;
        if !held {
            return Err(No::NotHeld);
        }
        let grant = AccessGrant {
            holder_did: String::new(),
            block,
            checked_at,
            copy: None,
        };
        let (home, nonce) = (home.to_path_buf(), nonce.clone());
        let item = question.item.canonical_item_id();
        let (holder, session) = (question.holder.clone(), question.session.clone());
        let signed =
            tokio::task::spawn_blocking(move || sign(home, item, session, holder, grant, nonce));
        if let Some((proof, signature)) = signed.await.ok().flatten() {
            return Ok(WitnessSaid {
                block: proof.block,
                expires_at: proof.expires_at,
                signature: hex::encode(signature),
            });
        }
    }
    Err(No::Unknown)
}

/// What came back from one witness.
enum Reply {
    Yes(WitnessSaid),
    NotHeld,
    /// The owner of this Home does not allow the address.
    NotAllowed(String),
    Nothing,
}

/// Puts one question to every witness of `policy` and stops when enough of
/// them said yes. `home` is the folder with the owner's web access list.
pub(crate) async fn ask(
    home: &Path,
    policy: &AccessPolicy,
    question: &Question,
) -> Result<Vec<WitnessYes>, AccessDenial> {
    let ask = WitnessAsk {
        holder: question.holder.clone(),
        nonce: question.nonce.clone(),
    };
    let nonce = hex::decode(&ask.nonce).unwrap_or_default();
    let item = policy.canonical_item_id();
    let mut count = WitnessCount::new(WitnessQuestion {
        witnesses: &policy.witnesses,
        item_id: &item,
        holder: &question.holder,
        session: &question.session,
        nonce: &nonce,
    });
    let mut replies: FuturesUnordered<_> = policy
        .witnesses
        .iter()
        .enumerate()
        .map(|(place, witness)| async move { (place, one(home, &witness.address, question).await) })
        .collect();
    let (mut yes, mut not_held, mut not_allowed) = (Vec::new(), 0, None);
    while let Some((witness, reply)) = replies.next().await {
        match reply {
            // Only what the app will accept counts here too.
            Reply::Yes(said) => {
                let said = WitnessYes { witness, said };
                let signed = said.proof(policy, &ask, &question.session);
                if signed.is_some_and(|(proof, signature)| count.add(&proof, &signature).is_ok()) {
                    yes.push(said);
                }
            }
            Reply::NotHeld => not_held += 1,
            Reply::NotAllowed(why) => not_allowed = Some(why),
            Reply::Nothing => {}
        }
        if count.enough() {
            return Ok(yes);
        }
    }
    // A no needs as many as a yes. Anything else means that nobody knows.
    if not_held >= needed(policy.witnesses.len()) {
        return Err(AccessDenial::OwnershipDenied);
    }
    Err(match not_allowed {
        Some(why) => AccessDenial::WebAccess(why),
        None => AccessDenial::Unavailable(
            say!("server.too_few_of_the_nodes_that_this_app_believes").into(),
        ),
    })
}

async fn one(home: &Path, address: &str, question: &Question) -> Reply {
    use crate::carrier_www::{check_allowed, refusal_text, while_allowed};
    let url = format!("{address}{WITNESS_PATH}");
    let Ok(parsed) = url::Url::parse(&url) else {
        return Reply::Nothing;
    };
    if check_allowed(home, &parsed).is_err() {
        return Reply::NotAllowed(refusal_text(&parsed));
    }
    let request = async {
        let client = crate::tls_provider::listed_address_client_builder()
            .timeout(ONE_WITNESS)
            .build()?;
        let mut response = client.post(parsed.clone()).json(question).send().await?;
        let mut body = Vec::new();
        anyhow::ensure!(response.status().is_success(), "{}", response.status());
        while let Some(part) = response.chunk().await? {
            anyhow::ensure!(body.len() + part.len() <= LIMIT, "too long");
            body.extend_from_slice(&part);
        }
        Ok(match serde_json::from_slice(&body)? {
            Answer::Yes(said) => Reply::Yes(said),
            Answer::NotHeld => Reply::NotHeld,
        })
    };
    while_allowed(home, &url, request)
        .await
        .unwrap_or_else(|error| {
            tracing::debug!(%error, address, "a witness gave no answer");
            Reply::Nothing
        })
}

/// What Home keeps about the yes of a wallet: wanted, asked for, or given.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Kept {
    pub(crate) person: String,
    pub(crate) item: String,
    /// Which wallet holds the item, and what Wallet calls it.
    pub(crate) address: String,
    pub(crate) account_id: String,
    pub(crate) chain_namespace: String,
    /// Shown with the request, as the one who asks.
    pub(crate) witness: String,
    pub(crate) home: String,
    pub(crate) until: u64,
    /// The request in Wallet, once it is there.
    pub(crate) request: Option<String>,
    pub(crate) signature: Option<String>,
}

impl Kept {
    pub(crate) fn text(&self) -> String {
        yes_text(&self.item, &self.home, self.until)
    }

    /// The yes, when `address` gave it to this Home and it lasts a while.
    pub(crate) fn yes(&self, address: &str, home: &str, now: u64) -> Option<Yes> {
        let yes = Yes {
            home: self.home.clone(),
            until: self.until,
            signature: self.signature.clone()?,
        };
        let fits = self.home == home && self.until > now.saturating_add(YES_LEFT);
        let signer = yes.wallet(&self.item)?;
        (fits && signer.eq_ignore_ascii_case(address)).then_some(yes)
    }
}

/// Whoever changes a record reads it again under this. Home's rights check and
/// the request to Wallet both do, in one process.
pub(crate) static RECORDS: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// The place of what is kept for one person and one item.
fn place(home: &Path, person: &str, item: &str) -> PathBuf {
    use sha2::Digest;
    let mut hash = sha2::Sha256::new_with_prefix(b"elastos.paid-witness.kept/v1\0");
    hash.update(person);
    hash.update([0]);
    hash.update(item);
    let name = format!("{}.json", hex::encode(hash.finalize()));
    home.join("ElastOS/System/PaidWitness").join(name)
}

/// `None` when nothing is kept. What cannot be read is no yes, but it is an
/// error and not "nothing": a second request must not replace it unseen.
pub(crate) fn kept(home: &Path, person: &str, item: &str) -> anyhow::Result<Option<Kept>> {
    let bytes = match std::fs::read(place(home, person, item)) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let kept: Kept = serde_json::from_slice(&bytes)?;
    anyhow::ensure!(kept.person == person && kept.item == item, "another record");
    Ok(Some(kept))
}

pub(crate) fn keep(home: &Path, kept: &Kept) -> anyhow::Result<()> {
    let path = place(home, &kept.person, &kept.item);
    crate::auth::atomic_write(&path, &serde_json::to_vec(kept)?)
}

/// When a yes that is asked for now ends.
pub(crate) fn yes_until(now: u64) -> u64 {
    // A witness whose clock is a little behind takes it too.
    now.saturating_add(YES_SECONDS - YES_LEFT)
}

/// The app gets a proof as long as it lasts; its second of the look.
pub(crate) fn checked_at(said: &WitnessSaid) -> u64 {
    said.expires_at.saturating_sub(PROOF_SECONDS)
}

#[cfg(test)]
pub(crate) mod tests;
