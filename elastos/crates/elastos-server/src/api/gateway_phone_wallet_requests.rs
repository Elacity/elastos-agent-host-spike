//! What the phone is asked for, once for each yes, and what becomes of the answer.
use super::*;
use crate::api::auth_gateway;

/// What Wallet may take at one look. After that the next look goes on.
const FOR_WALLET: Duration = Duration::from_secs(20);
const WEBSITE_WORDS: &str = "browser_personal_sign";
/// These a phone wallet cannot show as words. For any other kind Wallet says
/// with the yes which words are to be signed.
const NOT_WORDS: [&str; 2] = ["browser_typed_data_sign", "browser_account_access"];

/// The phone surely did not get this request.
#[derive(Debug)]
pub(super) struct NotAsked;
impl std::fmt::Display for NotAsked {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(say!("server.your_connected_wallet_was_not_asked_nothing"))
    }
}
impl std::error::Error for NotAsked {}

/// The signed-in window that said yes. Wallet takes an answer only for it.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Window {
    principal_id: String,
    session_id: String,
    proof_binding_id: Option<String>,
    grant_id: String,
    actor: String,
    launch_id: String,
}

impl Window {
    fn of(owner: &RuntimeWalletAuthority) -> Self {
        let context = owner.verified_context();
        Self {
            principal_id: context.principal_id().to_owned(),
            session_id: context.session_id().to_owned(),
            proof_binding_id: context.proof_binding_id().map(ToOwned::to_owned),
            grant_id: context.grant_id().to_owned(),
            actor: context.actor().to_owned(),
            launch_id: context.launch_id().to_owned(),
        }
    }
    /// Only to write down what became of a request that this window started: money
    /// that moved, and a no, are told also after the person signed out and in again.
    /// A signature is never handed over with it.
    fn of_then(&self, data: &FsPath) -> anyhow::Result<RuntimeWalletAuthority> {
        let context = elastos_wallet_contract::VerifiedWalletInvocationContext::new(
            self.principal_id.clone(),
            self.session_id.clone(),
            self.proof_binding_id.clone(),
            self.grant_id.clone(),
            self.actor.clone(),
            self.launch_id.clone(),
        )?;
        RuntimeWalletAuthority::from_persisted_transaction_authority(data, context)
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Purpose {
    /// The words with which the person proves that an address is theirs.
    Link { message: String },
    Request {
        request_id: String,
        payload_hash: String,
        signer: String,
        payment: bool,
    },
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Outcome {
    Signed(String),
    Paid(String),
    Declined,
    NotAsked,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Asked {
    purpose: Purpose,
    window: Window,
    /// `None`: the yes is being used up, and the phone does not have it yet.
    pub(super) question: Option<u64>,
    pub(super) outcome: Option<Outcome>,
    /// The phone sent something that is neither a yes nor a no, and the news said so.
    pub(super) unclear: bool,
}

impl Asked {
    pub(super) fn request_id(&self) -> Option<&str> {
        match &self.purpose {
            Purpose::Link { .. } => None,
            Purpose::Request { request_id, .. } => Some(request_id),
        }
    }
    pub(super) fn view(&self, talk: &Talk) -> serde_json::Value {
        let waiting = talk.waiting();
        let waiting = waiting.iter().find(|one| Some(one.id.0) == self.question);
        let kind = match &self.purpose {
            Purpose::Link { .. } => "link",
            Purpose::Request { payment: true, .. } => "payment",
            Purpose::Request { .. } => "signature",
        };
        let hash = match &self.outcome {
            Some(Outcome::Paid(hash)) => Some(hash),
            _ => None,
        };
        json!({
            "kind": kind,
            "request_id": self.request_id(),
            "state": match (&self.outcome, waiting) {
                (Some(_), _) => "answered",
                (None, Some(one)) if one.late => "late",
                _ => "waiting",
            },
            "relay_has_it": waiting.is_some_and(|one| one.relay_has_it),
            "transaction_hash": hash,
        })
    }
}

/// The person proves that an address of the phone is theirs. The newest wish
/// counts: an older one that still waits is void.
pub(super) async fn link(
    state: &GatewayState,
    headers: &HeaderMap,
    owner: &RuntimeWalletAuthority,
    held: &mut Held,
    address: &str,
    chain: u64,
) -> anyhow::Result<()> {
    let ask = |words: Vec<u8>| Ask {
        chain,
        address: address.to_owned(),
        what: What::Words(words),
        seconds: 300,
    };
    held.talk.check(&ask(b"?".to_vec()), now())?;
    let context = auth_gateway::verified_wallet_link_context(
        state,
        WALLET_WALLETCONNECT_CAPSULE_ID,
        owner.clone(),
    )
    .await?;
    let challenge = auth_gateway::EvmChallengeRequest {
        address: address.to_owned(),
        chain_id: chain,
    };
    let message = auth_gateway::evm_challenge_for_wallet_link(state, headers, challenge, context)
        .await?
        .message;
    let ask = ask(message.clone().into_bytes());
    held.talk.check(&ask, now())?;
    let is_link = |asked: &Asked| matches!(asked.purpose, Purpose::Link { .. });
    while let Some(place) = held.asked.iter().position(is_link) {
        if let Some(id) = held.asked.remove(place).question {
            held.talk.withdraw(AskId(id));
        }
    }
    make_room(held)?;
    held.asked.push(Asked {
        purpose: Purpose::Link { message },
        window: Window::of(owner),
        question: None,
        outcome: None,
        unclear: false,
    });
    put_to_phone(state, held, &ask).await
}

/// The one yes for a request. All that can refuse it is looked at first; then
/// Home writes down that it is on its way, Wallet uses the yes up, and the phone
/// is asked. Wherever that stops, the next start knows whether the phone was asked.
pub(super) async fn ask(
    state: &GatewayState,
    owner: &RuntimeWalletAuthority,
    held: &mut Held,
    request_id: &str,
    payload_hash: &str,
    reviewed: Option<&Reviewed>,
) -> anyhow::Result<()> {
    #[cfg(unix)]
    if let Some(reviewed) = reviewed {
        reviewed.still_there(state, held)?;
    }
    let known = held
        .asked
        .iter()
        .find(|asked| asked.request_id() == Some(request_id));
    if let Some(known) = known {
        // Home locked or stopped after the yes, before the question.
        if matches!(known.outcome, Some(Outcome::NotAsked)) {
            settle(state, held).await?;
            return Err(NotAsked.into());
        }
        anyhow::bail!(say!("server.your_connected_wallet_has_this_request"));
    }
    let binding = walletconnect_request_binding(state, owner, request_id, "pending").await?;
    #[cfg(unix)]
    if let Some(reviewed) = reviewed {
        reviewed.same(&binding)?;
    }
    anyhow::ensure!(
        binding["payload_hash"] == payload_hash,
        say!("server.this_request_changed_review_it_again_before")
    );
    let intent = binding["intent"].as_str().unwrap_or_default();
    let payment = intent == "transaction_intent";
    anyhow::ensure!(
        payment || !NOT_WORDS.contains(&intent),
        say!("server.your_connected_wallet_cannot_show_this")
    );
    let signer = binding["address"].as_str().unwrap_or_default().to_owned();
    let left = binding["expires_at"]
        .as_u64()
        .unwrap_or(0)
        .saturating_sub(now_ts());
    // A question at a phone lasts five minutes at least.
    anyhow::ensure!(
        left > 0 && (!payment || left >= 300),
        say!("server.this_request_ends_soon_start_a_new_one")
    );
    let ask = |what: What| -> anyhow::Result<Ask> {
        Ok(Ask {
            chain: (binding["chain_namespace"].as_str())
                .and_then(|chain| chain.strip_prefix("eip155:")?.parse().ok())
                .ok_or(Refusal::AddressNotAllowed)?,
            address: signer.clone(),
            what,
            seconds: left.clamp(300, 600),
        })
    };
    let shown = payment.then(|| payment_of(&binding["payload"]));
    let first = match (&shown, binding["payload"]["message"].as_str()) {
        (Some(fields), _) => What::Payment(fields.clone()),
        (None, Some(words)) if intent == WEBSITE_WORDS => What::Words(words_of(intent, words)),
        // The other words Wallet writes itself, and gives out only with the yes.
        (None, _) => What::Words(b"?".to_vec()),
    };
    held.talk.check(&ask(first)?, now())?;
    make_room(held)?;
    held.asked.push(Asked {
        purpose: Purpose::Request {
            request_id: request_id.to_owned(),
            payload_hash: payload_hash.to_owned(),
            signer: signer.clone(),
            payment,
        },
        window: Window::of(owner),
        question: None,
        outcome: None,
        unclear: false,
    });
    held.keep(state)?;

    let context = owner.home_launch_context();
    let approved = approve_external_wallet_request(
        state,
        &state.data_dir,
        &context,
        owner,
        request_id,
        "Sent over WalletConnect",
        WALLET_WALLETCONNECT_CAPSULE_ID,
    );
    let approved = tokio::time::timeout(FOR_WALLET, approved).await;
    let approved = approved.map_err(anyhow::Error::from).and_then(|done| done);
    let handoff = approved.and_then(|outcome| {
        let handoff = outcome.handoff.unwrap_or_default();
        validate_walletconnect_handoff(request_id, &binding, &outcome.approval_request, &handoff)?;
        let what = match &shown {
            Some(fields) => {
                anyhow::ensure!(
                    handoff["transaction"].as_object() == Some(fields),
                    "Wallet gave out another payment than the one that was shown"
                );
                What::Payment(fields.clone())
            }
            None => {
                let words = handoff["message"]
                    .as_str()
                    .filter(|words| !words.is_empty());
                let words = words.filter(|_| handoff["signature_type"] == "personal_sign");
                let words = words_of(intent, words.ok_or(NotAsked)?);
                anyhow::ensure!(
                    reviewed.is_none_or(|reviewed| reviewed.words() == Some(&words[..])),
                    "Wallet gave out other words than the ones that were shown"
                );
                What::Words(words)
            }
        };
        ask(what)
    });
    match handoff {
        Ok(ask) => put_to_phone(state, held, &ask).await,
        Err(error) => {
            tracing::warn!("a request did not reach the WalletConnect phone: {error:#}");
            not_asked(state, held).await
        }
    }
}

/// What Home showed the person before their yes.
#[cfg(unix)]
pub(super) struct Reviewed {
    pub(super) request_id: String,
    pub(super) payload_hash: String,
    /// The whole request as it was shown.
    pub(super) binding: serde_json::Value,
    /// The connection it was shown for.
    pub(super) connection: String,
    /// The words that the phone signs, when it is no payment.
    pub(super) words: Option<Vec<u8>>,
    pub(super) window: picture::Window,
}

#[cfg(unix)]
impl Reviewed {
    fn words(&self) -> Option<&[u8]> {
        self.words.as_deref()
    }

    fn still_there(&self, state: &GatewayState, held: &Held) -> anyhow::Result<()> {
        anyhow::ensure!(self.window.is_open(state), picture::Closed);
        let stands = held.talk.connection().and_then(|_| held.talk.mark());
        anyhow::ensure!(
            stands.as_ref() == Some(&self.connection),
            Refusal::NoConnection
        );
        Ok(())
    }

    fn same(&self, binding: &serde_json::Value) -> anyhow::Result<()> {
        let fields = [
            "schema",
            "resource",
            "reason",
            "intent",
            "address",
            "account_id",
            "chain_namespace",
            "requested_by_actor",
            "capsule_id",
            "connector_id",
            "expires_at",
            "payload",
        ];
        anyhow::ensure!(
            stored_payload_hash(binding).as_ref() == Some(&self.payload_hash)
                && fields
                    .iter()
                    .all(|field| binding[*field] == self.binding[*field]),
            Changed
        );
        Ok(())
    }
}

#[cfg(not(unix))]
pub(super) enum Reviewed {}

#[cfg(not(unix))]
impl Reviewed {
    fn words(&self) -> Option<&[u8]> {
        match *self {}
    }
}

/// The request is not the one that was shown.
#[cfg(unix)]
#[derive(Debug)]
pub(super) struct Changed;
#[cfg(unix)]
impl std::fmt::Display for Changed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(say!("server.this_request_changed_review_it_again_before"))
    }
}
#[cfg(unix)]
impl std::error::Error for Changed {}

/// The words that a phone signs for this request, as Home shows them.
#[cfg(unix)]
pub(super) fn shown_words(
    binding: &serde_json::Value,
    review: &serde_json::Value,
) -> Option<Vec<u8>> {
    let intent = binding["intent"].as_str()?;
    match intent {
        WEBSITE_WORDS => Some(words_of(intent, binding["payload"]["message"].as_str()?)),
        "bitcoin_bip322_proof" => None,
        // The other words are the ones that Wallet writes and Home shows.
        _ if review["kind"] == "message" => Some(words_of(intent, review["text"].as_str()?)),
        _ => None,
    }
}

/// Asks the phone for the last entry of the list.
async fn put_to_phone(state: &GatewayState, held: &mut Held, ask: &Ask) -> anyhow::Result<()> {
    let Ok((id, step)) = held.talk.ask(ask, now()) else {
        return not_asked(state, held).await;
    };
    held.asked.last_mut().expect("pushed before").question = Some(id.0);
    // Kept before it goes out. What cannot be kept is not sent.
    match held.take(state, step) {
        Ok(true) => Ok(()),
        Ok(false) => {
            held.talk.withdraw(id);
            held.asked.last_mut().expect("pushed before").question = None;
            not_asked(state, held).await
        }
        Err(error) => {
            tracing::warn!("a question to the WalletConnect phone could not be kept: {error:#}");
            Err(NotAsked.into())
        }
    }
}

async fn not_asked(state: &GatewayState, held: &mut Held) -> anyhow::Result<()> {
    held.asked.last_mut().expect("pushed before").outcome = Some(Outcome::NotAsked);
    held.keep(state)?;
    settle(state, held).await?;
    Err(NotAsked.into())
}

/// A payment whose hash Wallet does not take must not close the way for ever:
/// its hash goes to the news.
fn make_room(held: &mut Held) -> anyhow::Result<()> {
    while held.asked.len() >= MAX_ASKED {
        let paid = |asked: &Asked| matches!(asked.outcome, Some(Outcome::Paid(_)));
        let oldest = (held.asked.iter().position(paid)).ok_or(Refusal::TooManyOpen)?;
        let asked = held.asked.remove(oldest);
        if let Some(Outcome::Paid(hash)) = asked.outcome.clone() {
            held.tell_paid("paid_not_recorded", request_of(&asked), Some(hash));
        }
    }
    Ok(())
}

fn request_of(asked: &Asked) -> Option<String> {
    asked.request_id().map(ToOwned::to_owned)
}

/// A website may give its words as hex digits; the phone signs what they stand
/// for, and that is what Wallet checks.
fn words_of(intent: &str, words: &str) -> Vec<u8> {
    let digits = words
        .strip_prefix("0x")
        .or_else(|| words.strip_prefix("0X"))
        .filter(|_| intent == WEBSITE_WORDS);
    digits
        .and_then(|digits| hex::decode(digits).ok())
        .unwrap_or_else(|| words.as_bytes().to_vec())
}

/// The fields of a payment as Wallet will give them out.
fn payment_of(payload: &serde_json::Value) -> serde_json::Map<String, serde_json::Value> {
    let mut fields = serde_json::Map::new();
    for (field, kept) in [
        ("from", "from"),
        ("to", "to"),
        ("value", "value"),
        ("data", "data"),
        ("gas", "gas_limit"),
        ("gasPrice", "gas_price"),
        ("nonce", "nonce"),
    ] {
        fields.insert(field.into(), payload[kept].clone());
    }
    let chain = payload["chain_id"].as_u64().unwrap_or(0);
    fields.insert("chainId".into(), json!(format!("0x{chain:x}")));
    fields
}

/// What became of one answer.
enum Settled {
    Told(&'static str),
    /// Wallet could not be asked. The answer stays.
    Later,
}

/// Brings every answer of the phone to its place. What does not work now is
/// tried again at the next look.
pub(super) async fn settle(state: &GatewayState, held: &mut Held) -> anyhow::Result<()> {
    let deadline = Instant::now() + FOR_WALLET;
    let mut index = 0;
    while let Some(asked) = held.asked.get(index).cloned() {
        let Some(outcome) = &asked.outcome else {
            index += 1;
            continue;
        };
        let settled = write_down(state, held, &asked, outcome);
        let settled = tokio::time::timeout_at(deadline, settled);
        let what = match settled.await.unwrap_or(Settled::Later) {
            Settled::Later => {
                index += 1;
                continue;
            }
            Settled::Told(what) => what,
        };
        held.asked.remove(index);
        let hash = match outcome {
            Outcome::Paid(hash) => Some(hash.clone()),
            _ => None,
        };
        held.tell_paid(what, request_of(&asked), hash);
        // Home can lock while the next one waits for Wallet.
        held.keep(state)?;
    }
    held.keep(state)
}

/// The window that asked. A signature counts for it alone, while it is signed in.
enum Asker {
    Here(Box<RuntimeWalletAuthority>),
    /// It is signed in as far as Home knows, and has not looked since Home
    /// started. That is not the same as gone.
    NotSeen,
    SignedOut,
}

async fn asker(state: &GatewayState, held: &Held, window: &Window) -> Asker {
    let theirs = |(session, _): &&(String, HeaderMap)| *session == window.session_id;
    if let Some((_, headers)) = held.windows.iter().find(theirs) {
        if let Ok(owner) = super::owner(state, headers).await {
            return Asker::Here(Box::new(owner));
        }
    }
    let auth = home_launch_auth_data_dir(&state.data_dir);
    match crate::auth::is_auth_session_active(&auth, &window.session_id, now_ts()) {
        Ok(false) => Asker::SignedOut,
        Ok(true) | Err(_) => Asker::NotSeen,
    }
}

async fn write_down(
    state: &GatewayState,
    held: &Held,
    asked: &Asked,
    outcome: &Outcome,
) -> Settled {
    let (request_id, payload_hash, signer) = match &asked.purpose {
        Purpose::Link { message } => {
            let signature = match outcome {
                Outcome::Signed(signature) => signature,
                Outcome::Declined => return Settled::Told("link_declined"),
                Outcome::Paid(_) | Outcome::NotAsked => return Settled::Told("link_failed"),
            };
            let phone = held.talk.connection().map(|phone| phone.phone);
            let linked = match asker(state, held, &asked.window).await {
                Asker::Here(owner) => write_link(state, *owner, message, signature, phone).await,
                Asker::NotSeen => return Settled::Later,
                Asker::SignedOut => Err(NotAsked.into()),
            };
            return Settled::Told(if linked.is_ok() {
                "linked"
            } else {
                "link_failed"
            });
        }
        Purpose::Request {
            request_id,
            payload_hash,
            signer,
            ..
        } => (request_id, payload_hash, signer),
    };
    let Ok(then) = asked.window.of_then(&state.data_dir) else {
        return Settled::Later;
    };
    let owner = match outcome {
        Outcome::Signed(_) => match asker(state, held, &asked.window).await {
            Asker::Here(owner) => *owner,
            // It waits for its window, as long as the request lasts.
            Asker::NotSeen => return look_again(state, &then, request_id, outcome).await,
            Asker::SignedOut => return Settled::Told("signature_unused"),
        },
        // These hand nothing over.
        Outcome::Paid(_) | Outcome::Declined | Outcome::NotAsked => then,
    };
    let (signature, transaction_hash) = match outcome {
        Outcome::Signed(signature) => (Some(signature.clone()), None),
        Outcome::Paid(hash) => (None, Some(hash.clone())),
        Outcome::Declined | Outcome::NotAsked => (None, None),
    };
    let input = WalletApprovalCompleteRequest {
        declined: matches!(outcome, Outcome::Declined | Outcome::NotAsked),
        not_asked: matches!(outcome, Outcome::NotAsked),
        payload_hash: payload_hash.clone(),
        signature_type: signature.as_ref().map(|_| "personal_sign".to_owned()),
        signature,
        public_key: None,
        signer: signer.clone(),
        transaction_hash,
    };
    let written = async {
        check_walletconnect_completion(state, &owner, request_id, &input).await?;
        complete_external_wallet_approval(
            state,
            &owner.home_launch_context(),
            &owner,
            request_id,
            input,
            WALLET_WALLETCONNECT_CAPSULE_ID,
            "Answered over WalletConnect",
        )
        .await
    };
    match written.await {
        Ok(summary) => Settled::Told(match (outcome, summary.receipt_status.as_deref()) {
            (Outcome::Declined, _) => "declined",
            (Outcome::NotAsked, _) => "not_asked",
            (_, Some("sent_after_dismissal")) => "sent_after_dismissal",
            (Outcome::Paid(_), _) => "paid",
            (Outcome::Signed(_), _) => "signed",
        }),
        Err(error) => {
            tracing::warn!("Wallet did not take an answer of the WalletConnect phone: {error:#}");
            look_again(state, &owner, request_id, outcome).await
        }
    }
}

/// Wallet did not take the answer: did it have it already, will it take it
/// later, or never?
async fn look_again(
    state: &GatewayState,
    owner: &RuntimeWalletAuthority,
    request_id: &str,
    outcome: &Outcome,
) -> Settled {
    let list = elastos_wallet_contract::WalletProviderOperationV2::ListApprovals {
        include_resolved: true,
    };
    let Ok(data) = runtime_wallet_data(state, owner, list).await else {
        return Settled::Later;
    };
    let Some(requests) = data["approval_requests"].as_array() else {
        return Settled::Later;
    };
    let request = requests.iter().find(|one| one["request_id"] == request_id);
    // Nobody wrote an outcome down for it yet.
    let open = request.is_some_and(|one| {
        one["status"] == "approved"
            && one["signed_result"].is_null()
            && one["signature_receipt"].is_null()
            && one["wallet_outcome"].is_null()
    });
    match outcome {
        Outcome::Paid(hash) => {
            let known = request.and_then(|one| one["signed_result"]["transaction_hash"].as_str());
            match known {
                Some(known) if known.eq_ignore_ascii_case(hash) => Settled::Told("paid"),
                _ if open => Settled::Later,
                _ => Settled::Told("paid_not_recorded"),
            }
        }
        Outcome::Signed(_) => {
            let in_time = |one: &serde_json::Value| {
                (one["expires_at"].as_u64()).is_some_and(|until| until > now_ts())
            };
            if request.is_some_and(|one| one["status"] == "completed") {
                Settled::Told("signed")
            } else if open && request.is_some_and(in_time) {
                Settled::Later
            } else {
                Settled::Told("signature_unused")
            }
        }
        Outcome::Declined | Outcome::NotAsked if open => Settled::Later,
        // Wallet did not use the yes up, or its answer is still on the way. The
        // request ends here, so that no late answer leaves it half done.
        Outcome::NotAsked if request.is_some_and(|one| one["status"] == "pending") => {
            match end_request(state, owner, request_id).await {
                Ok(()) => Settled::Told("not_asked"),
                Err(_) => Settled::Later,
            }
        }
        // Wallet knows the end already. The person hears it all the same.
        Outcome::Declined => Settled::Told("declined"),
        Outcome::NotAsked => Settled::Told("not_asked"),
    }
}

async fn end_request(
    state: &GatewayState,
    owner: &RuntimeWalletAuthority,
    request_id: &str,
) -> anyhow::Result<()> {
    let reason = elastos_wallet_contract::CONNECTOR_NOT_ASKED_REASON;
    let end = elastos_wallet_contract::WalletProviderOperationV2::RejectApproval {
        request_id: request_id.to_owned(),
        reason: reason.to_owned(),
    };
    runtime_wallet_data(state, owner, end).await?;
    let context = owner.verified_context();
    append_wallet_approval_audit(
        &state.data_dir,
        WalletApprovalAuditInput {
            capsule_id: WALLET_WALLETCONNECT_CAPSULE_ID,
            event_type: "wallet.approval.declined",
            principal_id: context.principal_id(),
            session_id: context.session_id(),
            request_id,
            result: "declined",
            reason,
        },
    )
}

async fn write_link(
    state: &GatewayState,
    owner: RuntimeWalletAuthority,
    message: &str,
    signature: &str,
    phone: Option<String>,
) -> anyhow::Result<()> {
    let app = WALLET_WALLETCONNECT_CAPSULE_ID;
    let context = auth_gateway::verified_wallet_link_context(state, app, owner).await?;
    let proof = auth_gateway::EvmVerifyRequest {
        wallet_peer_name: phone.filter(|name| !name.is_empty()),
        message: message.to_owned(),
        signature: signature.to_owned(),
    };
    auth_gateway::evm_verify_for_wallet_link(state, proof, context).await?;
    Ok(())
}
