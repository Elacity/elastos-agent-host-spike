//! Home's service `wallet`: what the sealed Wallet app hears, what it may
//! change, and what Home asks the person itself.
//!
//! Every answer comes from the same handler as the request of the Wallet page,
//! with a launch token for the person who opened the app. So each rule, each
//! limit and each audit line stays in its one place. No key goes to the app: a
//! recovery key is shown and asked for by Home's own page.
//! `docs/UI_V03.md` lists the operations.

use super::*;
use elastos_compute::providers::screen::words::{
    operation as known, Kind, Refused, Service, Why, MAX_ANSWER,
};
use serde::de::DeserializeOwned;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Mutex;

#[path = "gateway_wallet_service/words.rs"]
pub(in crate::api) mod words;

use gateway_walletconnect::phone::service as phone;
use words::{about, for_a_person, receive_code, visible_name, who_asks, Parts};

const BITCOIN: &str = "bip122:000000000019d6689c085ae165831e93";
const REQUESTS_AT_ONCE: usize = 200;
const BALANCES_AT_ONCE: usize = 32;
const BALANCES_READ_TOGETHER: usize = 8;
/// The largest answer of a handler: the summary of a full wallet.
const MAX_BODY: usize = 8 * 1024 * 1024;
/// The largest review that one answer holds beside the rest of its request.
const MAX_REVIEW: usize = MAX_ANSWER - 64 * 1024;

/// The passkey step that goes with a yes. Home's page gives these words to the
/// passkey step it does for every app.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::api) struct PasskeyStep {
    pub operation: &'static str,
    pub request: Value,
}

/// The step that a wallet in the person's browser does after the yes. An
/// extension gives its object only to Home's own page, so that page does it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::api) struct WalletStep {
    pub connector: &'static str,
    /// The launch token of that connection, for this one question.
    pub token: String,
    /// `{"kind": "link"}` or `{"kind": "approve", …}`, as Home's page knows them.
    pub action: Value,
    /// What the page confirms to Home first: the payment that stood there.
    pub confirms: Option<Value>,
}

/// Home's own question before an operation that Home asks about.
pub(in crate::api) struct Question {
    pub title: String,
    /// The whole of what the person says yes to; see `words`.
    pub parts: Parts,
    /// The word on the button that says yes.
    pub yes: &'static str,
    pub danger: bool,
    pub passkey: Option<PasskeyStep>,
    pub wallet: Option<WalletStep>,
    /// Home's page asks for a recovery key and a name, and puts them into the
    /// passkey step as `recovery_key` and `label`.
    pub asks_for_key: bool,
    /// The launch token that the passkey step is for. Only Home's page gets it.
    pub app_token: String,
    act: Act,
}

/// What the yes does.
enum Act {
    Send(WalletSendReviewRequest, String),
    Approve { id: String, review_hash: String },
    Connect(&'static str),
    HandOver(String),
    Remove(String),
    ShowKey(String),
    ImportKey,
    Allow(Vec<String>),
}

/// What Home's page brings back from the person.
#[derive(Default)]
pub(in crate::api) struct Proof {
    pub step_up_token: String,
    /// `{recovery_key, label}` when the question asked for a key.
    pub filled: Option<elastos_wallet_contract::WipingJson>,
    /// Home's page saw that the other wallet signed nothing.
    pub not_signed: bool,
}

#[derive(Default)]
pub(in crate::api) struct Done {
    /// For the app.
    pub answer: Value,
    /// For Home's page alone: the recovery key.
    pub shows: Option<elastos_wallet_contract::WipingJson>,
}

const NOT_SIGNED_IN: &str = say!("server.sign_in_to_home_again_then_open_wallet_again");
const NOT_DONE: &str = say!("server.home_could_not_do_this_try_again_later");
const NO_ACCOUNT: &str = say!("server.this_address_is_not_in_your_wallet_any_more");
const GONE: &str = say!("server.this_request_is_not_there_any_more");
const CHANGED: &str = say!("server.this_request_changed_review_it_again_before");
const OTHER_PAYMENT: &str = say!("server.this_payment_is_not_the_one_wallet_showed");
const CANNOT_SHOW: &str = say!("server.wallet_cannot_show_what_this_would_sign_so_it");
const NOT_ALLOWED: &str = say!("server.nothing_was_changed_confirm_with_an_owners");
const LIST_FULL: &str = say!("server.the_list_of_allowed_addresses_is_full_remove");
const NOT_A_NAME: &str = say!("server.home_can_allow_names_like_example_com_but_not");
const PUBLISHERS_FULL: &str = say!("server.home_can_use_16_publisher_addresses_remove");

fn nobody_knows() -> Refused {
    Refused::new(
        Why::Timeout,
        say!("server.home_does_not_know_what_your_wallet_did"),
    )
}

/// What one handler answered.
struct Reply {
    status: StatusCode,
    body: Value,
    text: String,
}

impl Reply {
    fn ok(self) -> Result<Value, Refused> {
        if self.status.is_success() {
            return Ok(self.body);
        }
        let text = for_a_person(&self.text, NOT_DONE);
        let kind = match self.status {
            _ if text.contains("eview it again") => Why::Conflict,
            // Something in between gave up, so Home may have done it.
            StatusCode::BAD_GATEWAY | StatusCode::GATEWAY_TIMEOUT => Why::Timeout,
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => Why::Denied,
            StatusCode::NOT_FOUND => Why::NotFound,
            StatusCode::BAD_REQUEST | StatusCode::UNPROCESSABLE_ENTITY => Why::Invalid,
            _ => Why::Unavailable,
        };
        Err(Refused::new(kind, text))
    }
}

async fn heard(response: Response) -> Reply {
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), MAX_BODY)
        .await
        .unwrap_or_default();
    let body: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    let text = match body["error"].as_str().or_else(|| body["message"].as_str()) {
        Some(text) => text.to_string(),
        None => String::from_utf8_lossy(&bytes).into_owned(),
    };
    Reply { status, body, text }
}

fn wanted<T: DeserializeOwned>(params: Value) -> Result<T, Refused> {
    let unknown = say!("server.the_app_asked_for_something_home_does_not");
    serde_json::from_value(params).map_err(|_| Refused::new(Why::Invalid, unknown))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Nothing {}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct After {
    #[serde(default)]
    after: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ById {
    id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Named {
    id: String,
    label: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Create {
    kind: String,
    label: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Page {
    #[serde(default)]
    from: usize,
    #[serde(default)]
    max: Option<usize>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Balances {
    of: Vec<BalanceOf>,
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct BalanceOf {
    chain_namespace: String,
    address: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Prices {
    /// Whether the person looks at them. Home asks nobody about prices any more:
    /// the owner's web access list decides, so this changes nothing.
    #[serde(default, rename = "shown")]
    _shown: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Payment {
    id: String,
    chain_namespace: String,
    to: String,
    amount: String,
    #[serde(default)]
    review_hash: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Approval {
    id: String,
    review_hash: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HandOver {
    id: String,
    #[serde(default)]
    payload_hash: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Connect {
    wallet: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Hosts {
    hosts: Vec<String>,
}

/// Every payment that Home could not confirm, or the one that is named here:
/// another wallet got it and did not say what became of it.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Check {
    #[serde(default)]
    id: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Reject {
    id: String,
    /// The person looked into their other wallet, and it did not send this.
    #[serde(default)]
    not_sent: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ViewChange {
    #[serde(default)]
    hidden: Option<bool>,
    #[serde(default)]
    currency: Option<String>,
}

/// The answer to an operation that needs no question. `context` is the person
/// who opened the app.
pub(in crate::api) async fn answer(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
    operation: &str,
    params: Value,
) -> Result<Value, Refused> {
    let asker = Asker::new(state, context).await?;
    if known(Service::Wallet, operation).is_ok_and(|kind| kind != Kind::Read) {
        asker.may_change()?;
    }
    match operation {
        "read" => asker.read(wanted(params)?).await,
        "balances" => asker.balances(wanted(params)?).await,
        "prices" => asker.prices(wanted(params)?).await,
        "requests" => asker.requests(wanted(params)?).await,
        "check-activity" => {
            let Check { id } = wanted(params)?;
            let named = id.is_some();
            let request = Json(WalletActivityCheckRequest { request_id: id });
            let (state, headers) = asker.at();
            let reply = wallet_app_activity_check(state, headers, Some(request)).await;
            let seen = heard(reply).await.ok()?;
            Ok(match named {
                true => json!({"number_used": seen["number_used"]}),
                false => json!({}),
            })
        }
        "request" => {
            let ById { id } = wanted(params)?;
            Ok(json!({"request": asker.request(&id).await?}))
        }
        "receive" => asker.receive(wanted(params)?).await,
        "access" => {
            wanted::<Nothing>(params)?;
            asker.access().await
        }
        "view" => {
            let change: ViewChange = wanted(params)?;
            let change = json!({"hidden": change.hidden, "currency": change.currency});
            let view = serde_json::from_value(change)
                .map_err(anyhow::Error::from)
                .and_then(|change| save_view(&state.data_dir, context, change));
            let view = view.map_err(|error| {
                tracing::warn!(%error, "the view of Wallet was not saved");
                Refused::new(
                    Why::Unavailable,
                    say!("server.home_could_not_keep_this_setting"),
                )
            })?;
            Ok(json!({"view": view}))
        }
        "create" => asker.create(wanted(params)?).await,
        "rename" => asker.rename(wanted(params)?).await,
        "default" => asker.default(wanted(params)?).await,
        "reject" => asker.reject(wanted(params)?).await,
        "prepare" => asker.prepare_payment(wanted(params)?).await,
        other => Err(match known(Service::Wallet, other) {
            Ok(_) => Refused::denied(say!("server.home_asks_the_person_for_this")),
            Err(why) => why,
        }),
    }
}

/// What Home asks before an operation that Home asks about.
pub(super) async fn question(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
    operation: &str,
    params: Value,
) -> Result<Question, Refused> {
    let asker = Asker::new(state, context).await?;
    asker.may_change()?;
    match operation {
        "send" => asker.ask_send(wanted(params)?).await,
        "approve" => asker.ask_approve(wanted(params)?).await,
        "connect" => asker.ask_connect(wanted(params)?).await,
        "hand-over" => asker.ask_hand_over(wanted(params)?).await,
        "remove" => asker.ask_remove(wanted(params)?).await,
        "show-key" => asker.ask_show_key(wanted(params)?).await,
        "import-key" => {
            wanted::<Nothing>(params)?;
            Ok(asker.ask_import_key())
        }
        "allow-access" => asker.ask_allow(wanted(params)?).await,
        _ => Err(Refused::new(
            Why::NotFound,
            say!("server.home_asks_nothing_before_this"),
        )),
    }
}

/// Does what the person said yes to. The question is used once.
pub(super) async fn settle(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
    question: Question,
    proof: Proof,
) -> Result<Done, Refused> {
    let headers = headers_for(&question.app_token)?;
    let asker = Asker {
        state,
        context,
        headers,
        token: question.app_token,
    };
    // The person and the sign-in of the question, still there now. If not, that
    // says nothing about what another wallet did with the request meanwhile.
    let theirs = matches!(question.act, Act::Connect(_) | Act::HandOver(_));
    let stands = asker.authority().and_then(|_| asker.may_change());
    stands.map_err(|why| if theirs { nobody_knows() } else { why })?;
    if question.passkey.is_some() && proof.step_up_token.is_empty() {
        return Err(Refused::new(
            Why::Denied,
            say!("server.confirm_with_your_passkey_to_go_on"),
        ));
    }
    match question.act {
        Act::Send(payment, review_hash) => asker.send(payment, review_hash, proof).await,
        Act::Approve { id, review_hash } => asker.approve(id, review_hash, proof).await,
        Act::Connect(connector) => asker.connected(connector, proof.not_signed).await,
        Act::HandOver(id) => asker.handed_over(id, proof.not_signed).await,
        Act::Remove(id) => asker.remove(id, proof).await,
        Act::ShowKey(id) => asker.show_key(id, proof).await,
        Act::ImportKey => asker.import_key(proof).await,
        Act::Allow(hosts) => asker.allow(hosts, proof).await,
    }
}

/// The person who opened the app, as the handlers of the page know them.
struct Asker<'a> {
    state: &'a GatewayState,
    context: &'a HomeLaunchTokenContext,
    headers: HeaderMap,
    token: String,
}

fn headers_for(token: &str) -> Result<HeaderMap, Refused> {
    let token = HeaderValue::from_str(token);
    let token = token.map_err(|_| Refused::new(Why::Denied, NOT_SIGNED_IN))?;
    let mut headers = HeaderMap::new();
    headers.insert(
        axum::http::header::HOST,
        HeaderValue::from_static("localhost"),
    );
    headers.insert(axum::http::header::ORIGIN, HeaderValue::from_static("null"));
    headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    headers.insert("x-elastos-home-token", token);
    Ok(headers)
}

impl<'a> Asker<'a> {
    async fn new(
        state: &'a GatewayState,
        context: &'a HomeLaunchTokenContext,
    ) -> Result<Self, Refused> {
        #[cfg(unix)]
        if gateway_frontdoor::is_locked(&state.data_dir).await {
            return Err(Refused::denied(say!("server.unlock_home_first")));
        }
        let app = WALLET_CAPSULE_ID;
        let token =
            issue_home_projection_launch_token_with_context(&state.data_dir, app, app, context)
                .map_err(|_| Refused::new(Why::Denied, NOT_SIGNED_IN))?;
        let headers = headers_for(&token)?;
        Ok(Self {
            state,
            context,
            headers,
            token,
        })
    }

    fn at(&self) -> (State<GatewayState>, HeaderMap) {
        (State(self.state.clone()), self.headers.clone())
    }

    /// A visitor of this Home changes nothing in a wallet, as on the page.
    fn may_change(&self) -> Result<(), Refused> {
        let kept = self.state.why_nothing_is_kept(self.context);
        kept.map_or(Ok(()), |why| Err(Refused::denied(why)))
    }

    fn authority(&self) -> Result<RuntimeWalletAuthority, Refused> {
        require_wallet_app_launch_authority(&self.state.data_dir, &self.headers)
            .map_err(|_| Refused::new(Why::Denied, NOT_SIGNED_IN))
    }

    fn question(self, title: &str, parts: Parts, yes: &'static str, act: Act) -> Question {
        Question {
            title: title.into(),
            parts,
            yes,
            danger: false,
            passkey: None,
            wallet: None,
            asks_for_key: false,
            app_token: self.token,
            act,
        }
    }

    // -- reading --

    async fn accounts(&self) -> Result<SystemWalletAccountsSummary, Refused> {
        let authority = self.authority()?;
        let accounts = system_wallet_accounts_summary(self.state, &authority).await;
        if !accounts.available {
            let why = accounts.note.unwrap_or_default();
            return Err(Refused::new(Why::Unavailable, for_a_person(&why, NOT_DONE)));
        }
        Ok(accounts)
    }

    async fn account(&self, id: &str) -> Result<SystemWalletAccountSummary, Refused> {
        let accounts = self.accounts().await?.accounts;
        let account = accounts
            .into_iter()
            .find(|account| account.account_id == id);
        account.ok_or_else(|| Refused::new(Why::NotFound, NO_ACCOUNT))
    }

    /// The wallet, with as many addresses as one answer holds. `more` says that
    /// others follow, and `after` names the last one that the app has.
    async fn read(&self, After { after }: After) -> Result<Value, Refused> {
        let authority = self.authority()?;
        let ((state, headers), (state_too, headers_too)) = (self.at(), self.at());
        let (summary, inventory, accounts) = tokio::join!(
            async { heard(wallet_app_summary(state, headers).await).await },
            async { heard(wallet_inventory(state_too, headers_too).await).await },
            system_wallet_accounts_summary(self.state, &authority),
        );
        let methods = summary.ok()?["approval_methods"].take();
        let available = |name: &str| methods[name]["available"] == true;
        let inventory = inventory.ok();
        let sign_in: Vec<Value> = inventory
            .iter()
            .flat_map(|inventory| inventory["entries"].as_array().into_iter().flatten())
            .filter(|entry| entry["sign_in"].is_object())
            .map(|entry| {
                json!({
                    "address": entry["address"],
                    "chain_namespace": entry["chain_namespace"],
                    "connector": entry["sign_in"]["connector"],
                    "wallet_display_name": entry["wallet_display_name"].as_str().map(visible_name),
                })
            })
            .collect();
        let from = match after.filter(|_| accounts.available) {
            None => 0,
            Some(id) => {
                let of = |account: &SystemWalletAccountSummary| account.account_id == id;
                let at = accounts.accounts.iter().position(of);
                1 + at.ok_or_else(|| Refused::new(Why::NotFound, NO_ACCOUNT))?
            }
        };
        let note = accounts
            .note
            .map(|note| for_a_person(&note, say!("server.wallet_could_not_load_your_addresses")));
        let mut told = json!({
            "ready": accounts.available,
            "note": note,
            "accounts": [],
            "more": false,
            "default_accounts": accounts.default_accounts,
            "sign_in": sign_in,
            "sign_in_ready": inventory.is_ok(),
            "connections": {
                "metamask": available("metamask"),
                "unisat": available("unisat"),
                "walletconnect": available("walletconnect"),
            },
            "view": kept_view(&self.state.data_dir, self.context),
        });
        let (mut rows, mut size) = (Vec::new(), told.to_string().len());
        for mut account in accounts.accounts.into_iter().skip(from) {
            account.label = account.label.as_deref().map(visible_name);
            account.wallet_display_name = account.wallet_display_name.as_deref().map(visible_name);
            let row = json!(account);
            size += row.to_string().len() + 1;
            if size > MAX_ANSWER && !rows.is_empty() {
                told["more"] = json!(true);
                break;
            }
            rows.push(row);
        }
        told["accounts"] = json!(rows);
        Ok(told)
    }

    async fn balances(&self, wanted: Balances) -> Result<Value, Refused> {
        if wanted.of.is_empty() || wanted.of.len() > BALANCES_AT_ONCE {
            let text = format!(
                say!("server.home_checks_1_to_balances_at_once_balances_at"),
                BALANCES_AT_ONCE = BALANCES_AT_ONCE
            );
            return Err(Refused::new(Why::Invalid, text));
        }
        let accounts = self.accounts().await?.accounts;
        let own = |of: &BalanceOf| {
            accounts.iter().any(|account| {
                let chain = account.chain_namespace == of.chain_namespace
                    // A key serves every EVM chain; a contract wallet only its own.
                    || (account.chain_namespace.starts_with("eip155:")
                        && of.chain_namespace.starts_with("eip155:")
                        && matches!(account.proof_type.as_str(), "managed_evm" | "siwe"));
                let evm = of.chain_namespace.starts_with("eip155:");
                chain
                    && (account.address == of.address
                        || (evm && account.address.eq_ignore_ascii_case(&of.address)))
            })
        };
        if !wanted.of.iter().all(own) {
            return Err(Refused::new(Why::Denied, NO_ACCOUNT));
        }
        let mut rows = Vec::with_capacity(wanted.of.len());
        for some in wanted.of.chunks(BALANCES_READ_TOGETHER) {
            let reads = some.iter().cloned().map(|of| self.balance(of));
            rows.extend(futures_util::future::join_all(reads).await);
        }
        Ok(json!({"balances": rows}))
    }

    async fn balance(&self, of: BalanceOf) -> Value {
        let mut row = json!({
            "chain_namespace": of.chain_namespace, "address": of.address, "state": "unknown"
        });
        let network = match of.chain_namespace.as_str() {
            BITCOIN => "btc-mainnet",
            chain => match wallet_chain_namespace_network(chain) {
                Some(network) => network,
                None => return row,
            },
        };
        let (state, headers) = self.at();
        let path = Path(("chain".to_string(), "balance".to_string()));
        let body = json!({"network": network, "address": of.address}).to_string();
        let reply = gateway_provider_proxy(state, path, headers, Bytes::from(body)).await;
        let reply = heard(reply).await.body;
        if reply["code"] == "carrier_www_unavailable" {
            row["state"] = json!("refused");
        } else if reply["code"] == crate::named_addresses::MadeUpAddress::CODE {
            // A VPN app makes up addresses, and only the person can end that.
            row["why"] = json!("made_up_address");
        } else if reply["status"] == "ok" {
            let data = &reply["data"];
            let value = if data["balance_hex"].is_null() {
                &data["balance_sats"]
            } else {
                &data["balance_hex"]
            };
            if let Some(units) = units(value) {
                row["state"] = json!("known");
                row["units"] = json!(units.to_string());
            }
        }
        row
    }

    async fn prices(&self, _: Prices) -> Result<Value, Refused> {
        let (state, headers) = self.at();
        let mut prices = heard(wallet_prices(state, headers).await).await.ok()?;
        Ok(json!({
            "stale": prices["stale"] == true,
            "unavailable": prices["unavailable"] == true,
            "prices": prices["prices"].take(),
        }))
    }

    /// Every request of the person: what waits for them first, then the
    /// newest, without what it signs.
    async fn all_requests(&self) -> Result<SystemWalletApprovalsSummary, Refused> {
        let authority = self.authority()?;
        let mut all = system_wallet_approvals_summary(self.state, &authority, true).await;
        newest_first(&mut all.approval_requests);
        Ok(all)
    }

    async fn requests(&self, page: Page) -> Result<Value, Refused> {
        let max = page.max.unwrap_or(REQUESTS_AT_ONCE);
        if max == 0 || max > REQUESTS_AT_ONCE {
            let text = format!(
                say!("server.home_gives_1_to_requests_at_once_requests_at"),
                REQUESTS_AT_ONCE = REQUESTS_AT_ONCE
            );
            return Err(Refused::new(Why::Invalid, text));
        }
        let all = self.all_requests().await?;
        let total = all.approval_requests.len();
        let rows: Vec<Value> = all.approval_requests.into_iter().map(in_a_list).collect();
        let waiting: Vec<&Value> = rows.iter().filter(|row| waits(row)).collect();
        let part: Vec<&Value> = rows.iter().skip(page.from).take(max).collect();
        Ok(json!({
            "ready": all.available,
            "total": total,
            "waiting": waiting,
            "requests": part,
        }))
    }

    /// One request with everything it would sign, or without a review.
    async fn request(&self, id: &str) -> Result<Value, Refused> {
        let all = self.all_requests().await?;
        if !all.available {
            let why = all.note.unwrap_or_default();
            return Err(Refused::new(Why::Unavailable, for_a_person(&why, NOT_DONE)));
        }
        let found = all
            .approval_requests
            .into_iter()
            .find(|request| request.request_id == id);
        let found = found.ok_or_else(|| Refused::new(Why::NotFound, GONE))?;
        let (review, hash) = (found.review.clone(), found.review_hash.clone());
        let mut row = in_a_list(found);
        let danger = review.as_ref().is_some_and(words::could_take_money);
        if row["status"] != "pending" {
            return Ok(row);
        }
        let address = row["address"].as_str().unwrap_or_default();
        let parts = review.and_then(|review| words::parts_of(&review, address));
        // One that no answer holds whole is not told in part.
        let parts = parts.filter(|parts| json!(parts).to_string().len() <= MAX_REVIEW);
        if let (Some(parts), Some(hash)) = (parts, hash) {
            row["review"] = json!({"parts": parts});
            row["review_hash"] = json!(hash);
            row["danger"] = json!(danger);
        } else if row["intent"] == "transaction_intent"
            && row["connector_id"] == WALLET_METAMASK_CAPSULE_ID
        {
            match self.other_wallets_payment(id).await {
                Ok((parts, payload_hash)) => {
                    row["review"] = json!({"parts": parts});
                    row["payload_hash"] = json!(payload_hash);
                }
                // Home could not check it now. That is not "cannot be shown".
                Err(why) => row["review_failed"] = json!(why.why != Why::Invalid),
            }
        }
        Ok(row)
    }

    /// The payment that another wallet signs after the person confirmed it
    /// here, and its hash.
    async fn other_wallets_payment(&self, id: &str) -> Result<(Parts, String), Refused> {
        let authority = self.authority()?;
        let review =
            gateway_transaction_effects::checked_tx_review(self.state, &authority, id).await;
        let review = review
            .map_err(|_| Refused::new(Why::Conflict, CHANGED))?
            .view;
        let transaction = &review["transaction"];
        let from = transaction["from"].as_str().unwrap_or_default();
        match (
            words::payment(transaction, from),
            review["payload_hash"].as_str(),
        ) {
            (Some(parts), Some(hash)) => Ok((parts, hash.into())),
            _ => Err(Refused::new(Why::Invalid, CANNOT_SHOW)),
        }
    }

    async fn receive(&self, wanted: ById) -> Result<Value, Refused> {
        let address = self.account(&wanted.id).await?.address;
        let code = receive_code(&address);
        let code = code.ok_or_else(|| {
            Refused::new(
                Why::Unavailable,
                say!("server.home_cannot_draw_a_code_for_this_address"),
            )
        })?;
        Ok(json!({"address": address, "code": code}))
    }

    async fn access(&self) -> Result<Value, Refused> {
        let (state, headers) = self.at();
        heard(gateway_web_access::wallet_read(state, headers).await)
            .await
            .ok()
    }

    // -- changing --

    async fn create(&self, wanted: Create) -> Result<Value, Refused> {
        let chain = match wanted.kind.as_str() {
            "evm" => "eip155:20",
            "bitcoin" => BITCOIN,
            _ => {
                return Err(Refused::new(
                    Why::Invalid,
                    say!("server.home_creates_evm_and_bitcoin_addresses"),
                ))
            }
        };
        let request = SystemWalletManagedCreateRequest {
            chain_namespace: Some(chain.into()),
            label: Some(wanted.label),
            create_new: true,
        };
        let (state, headers) = self.at();
        heard(wallet_app_managed_create(state, headers, Json(request)).await)
            .await
            .ok()?;
        Ok(json!({}))
    }

    async fn rename(&self, wanted: Named) -> Result<Value, Refused> {
        let (state, headers) = self.at();
        let label = Json(WalletAccountRenameRequest {
            label: wanted.label,
        });
        heard(wallet_app_account_rename(state, Path(wanted.id), headers, label).await)
            .await
            .ok()?;
        Ok(json!({}))
    }

    async fn default(&self, wanted: ById) -> Result<Value, Refused> {
        let account = self.account(&wanted.id).await?;
        let intent = match account.chain_namespace.as_str() {
            BITCOIN => "bitcoin_bip322_proof",
            _ => "transaction_intent",
        };
        let request = SystemWalletDefaultRequest {
            account_id: account.account_id,
            chain_namespace: account.chain_namespace,
            intent: intent.into(),
        };
        let (state, headers) = self.at();
        heard(wallet_app_default_update(state, headers, Json(request)).await)
            .await
            .ok()?;
        Ok(json!({}))
    }

    async fn reject(&self, wanted: Reject) -> Result<Value, Refused> {
        let (state, headers) = self.at();
        // Home itself says whether another wallet already had it.
        let reason = Json(WalletApprovalRejectRequest {
            reason: None,
            not_sent: wanted.not_sent,
        });
        let reply = wallet_app_approval_reject(state, headers, Path(wanted.id), reason).await;
        let reply = heard(reply).await.ok()?;
        let outcome = match reply["receipt_status"].as_str() {
            Some("dismissed") => "dismissed",
            Some("not_sent") => "not_sent",
            _ => "rejected",
        };
        Ok(json!({"outcome": outcome}))
    }

    async fn prepare_payment(&self, wanted: Payment) -> Result<Value, Refused> {
        let request = WalletSendReviewRequest {
            account_id: wanted.id,
            chain_namespace: wanted.chain_namespace,
            to: wanted.to,
            amount: wanted.amount,
        };
        let chain = request.chain_namespace.clone();
        let (state, headers) = self.at();
        let mut shown = heard(wallet_app_send_review(state, headers, Json(request)).await).await;
        if !shown.status.is_success() {
            // A chain and a helper speak their own words. Wallet says what to do.
            shown.text = public_wallet_send_error_message(shown.status, &shown.text);
        }
        let shown = shown.ok()?;
        if let Some(why) = words::short_funds(&shown["short"], &chain) {
            return Err(Refused::new(Why::Invalid, why));
        }
        let address = shown["address"].as_str().unwrap_or_default();
        let review = &shown["review"];
        let whole = words::parts_of(review, address).zip(words::cost(review));
        let (parts, (value, fee, coin)) = whole.ok_or_else(|| {
            Refused::new(
                Why::Invalid,
                say!("server.wallet_cannot_show_this_payment_so_it_cannot"),
            )
        })?;
        // The amounts stand in the parts. As numbers they are for the app's own
        // sum of what that is worth.
        Ok(json!({
            "address": address,
            "review": {"parts": parts},
            "review_hash": shown["review_hash"],
            "units": value.to_string(),
            "fee_units": fee.map(|fee| fee.to_string()),
            "coin": coin,
        }))
    }

    // -- what Home asks --

    async fn ask_send(self, wanted: Payment) -> Result<Question, Refused> {
        let other = || Refused::new(Why::Conflict, OTHER_PAYMENT);
        let review_hash = wanted.review_hash.ok_or_else(other)?;
        let payment = WalletSendReviewRequest {
            account_id: wanted.id,
            chain_namespace: wanted.chain_namespace,
            to: wanted.to,
            amount: wanted.amount,
        };
        let authority = self.authority()?;
        // Home keeps the payment that it prepared. What the app says about it
        // is only which one it is.
        let (address, review) =
            shown_payment(self.state, &authority, &payment, &review_hash).ok_or_else(other)?;
        let parts = words::parts_of(&review, &address).ok_or_else(other)?;
        let request = json!({
            "account_id": payment.account_id,
            "chain_namespace": payment.chain_namespace,
            "to": payment.to,
            "amount": payment.amount,
            "review_hash": review_hash,
        });
        let act = Act::Send(payment, review_hash);
        let mut question = self.question(
            say!("server.send_this_payment"),
            parts,
            "Sign and send",
            act,
        );
        question.passkey = Some(PasskeyStep {
            operation: "wallet.send",
            request,
        });
        Ok(question)
    }

    async fn ask_approve(self, wanted: Approval) -> Result<Question, Refused> {
        let request = self.request(&wanted.id).await?;
        if request["status"] != "pending" {
            return Err(Refused::new(
                Why::NotFound,
                say!("server.this_request_is_already_answered"),
            ));
        }
        if request["connector_id"].is_string() {
            return Err(Refused::new(
                Why::Invalid,
                say!("server.another_wallet_signs_this_request"),
            ));
        }
        let Some(parts) = request["review"]["parts"].as_array() else {
            return Err(Refused::new(Why::Invalid, CANNOT_SHOW));
        };
        if request["review_hash"] != json!(wanted.review_hash) {
            return Err(Refused::new(Why::Conflict, CHANGED));
        }
        let mut all = who_asks(&request);
        all.extend(parts.iter().cloned());
        let access = request["intent"] == "browser_account_access";
        let (title, yes) = if access {
            (
                say!("server.share_your_wallet_address_with_this_site"),
                "Allow",
            )
        } else if request["intent"] == "transaction_intent" {
            (say!("server.send_this_transaction"), "Approve")
        } else {
            (say!("server.sign_this"), "Approve")
        };
        let step = json!({
            "request_id": wanted.id,
            "reason": APPROVED_IN_WALLET,
            "review_hash": wanted.review_hash,
        });
        let act = Act::Approve {
            id: wanted.id,
            review_hash: wanted.review_hash,
        };
        let mut question = self.question(title, all, yes, act);
        question.passkey = Some(PasskeyStep {
            operation: "wallet.approve",
            request: step,
        });
        Ok(question)
    }

    /// A connection of the person's browser, as Home's page knows it.
    fn wallet_step(&self, connector: &'static str, action: Value) -> Result<WalletStep, Refused> {
        let token = issue_home_projection_launch_token_with_context(
            &self.state.data_dir,
            connector,
            connector,
            self.context,
        );
        let token = token.map_err(|_| Refused::new(Why::Denied, NOT_SIGNED_IN))?;
        Ok(WalletStep {
            connector,
            token,
            action,
            confirms: None,
        })
    }

    async fn ask_connect(self, wanted: Connect) -> Result<Question, Refused> {
        let (connector, title, note) = match wanted.wallet.as_str() {
            "metamask" => (
                WALLET_METAMASK_CAPSULE_ID,
                "Connect a wallet of this browser",
                say!("server.metamask_or_another_wallet_that_you_added_to"),
            ),
            "unisat" => (
                WALLET_UNISAT_CAPSULE_ID,
                "Connect UniSat",
                say!("server.unisat_asks_you_which_address_to_share_then"),
            ),
            _ => {
                return Err(Refused::new(
                    Why::Invalid,
                    say!("server.home_does_not_know_this_wallet"),
                ))
            }
        };
        // With an address of this wallet here already, the person wants another
        // one. The wallet then asks which, and the same one is not linked twice.
        let accounts = self.accounts().await?.accounts;
        let known: std::collections::BTreeSet<&str> = accounts
            .iter()
            .filter(|account| account.connector_id.as_deref() == Some(connector))
            .map(|account| account.address.as_str())
            .collect();
        let mut action = json!({"kind": "link"});
        let mut parts = vec![json!({"note": note})];
        if !known.is_empty() {
            parts.push(json!({"note": say!("server.choose_an_address_in_your_wallet_that_is")}));
            action["known"] = known.into_iter().take(100).collect();
        }
        let step = self.wallet_step(connector, action)?;
        let mut question = self.question(title, parts, "Connect", Act::Connect(connector));
        question.wallet = Some(step);
        Ok(question)
    }

    async fn ask_hand_over(self, wanted: HandOver) -> Result<Question, Refused> {
        let request = self.request(&wanted.id).await?;
        if request["status"] != "pending" {
            return Err(Refused::new(
                Why::NotFound,
                say!("server.this_request_is_already_answered"),
            ));
        }
        let bitcoin = request["intent"] == "bitcoin_bip322_proof";
        let connector = match request["connector_id"].as_str() {
            Some(WALLET_METAMASK_CAPSULE_ID) if !bitcoin => WALLET_METAMASK_CAPSULE_ID,
            Some(WALLET_UNISAT_CAPSULE_ID) if bitcoin => WALLET_UNISAT_CAPSULE_ID,
            _ => {
                return Err(Refused::new(
                    Why::Invalid,
                    say!("server.home_does_not_give_this_request_to_another"),
                ))
            }
        };
        let mut action = json!({"kind": "approve", "approvalRequestId": wanted.id});
        if connector == WALLET_METAMASK_CAPSULE_ID {
            action["linkedAddress"] = request["address"].clone();
        }
        let mut step = self.wallet_step(connector, action)?;
        let mut all = who_asks(&request);
        if request["intent"] == "transaction_intent" {
            let (parts, payload_hash) = self.other_wallets_payment(&wanted.id).await?;
            if wanted.payload_hash.as_deref() != Some(payload_hash.as_str()) {
                return Err(Refused::new(Why::Conflict, CHANGED));
            }
            let authority = self.authority()?;
            let shown =
                tx_consent::<false>(self.state, &authority, &wanted.id, &payload_hash, None).await;
            let shown = shown.map_err(|_| Refused::new(Why::Conflict, CHANGED))?;
            step.confirms = Some(json!({
                "id": wanted.id,
                "wallet_token": self.token,
                "payload_hash": payload_hash,
                "review_id": shown["review_id"],
            }));
            all.extend(parts);
        } else {
            all.push(json!({"note": say!("server.your_wallet_shows_what_you_sign_read_it_there")}));
        }
        let act = Act::HandOver(wanted.id);
        let mut question = self.question(say!("server.go_on_in_your_wallet"), all, "Continue", act);
        question.wallet = Some(step);
        Ok(question)
    }

    async fn ask_remove(self, wanted: ById) -> Result<Question, Refused> {
        let account = self.account(&wanted.id).await?;
        let mut parts = vec![about(&account)];
        parts.push(if is_managed_wallet_proof_type(&account.proof_type) {
            json!({"warning": say!("server.without_its_recovery_key_nobody_can_use_this")})
        } else {
            json!({"note": say!("server.your_funds_stay_unchanged_in_the_wallet_that")})
        });
        let request = json!({"account_id": wanted.id});
        let mut question = self.question(
            say!("server.remove_this_address_from_wallet"),
            parts,
            "Remove",
            Act::Remove(wanted.id),
        );
        question.danger = true;
        question.passkey = Some(PasskeyStep {
            operation: "wallet.account.delete",
            request,
        });
        Ok(question)
    }

    async fn ask_show_key(self, wanted: ById) -> Result<Question, Refused> {
        let account = self.account(&wanted.id).await?;
        if !is_managed_wallet_proof_type(&account.proof_type) {
            let text = say!("server.another_wallet_controls_this_address_you_find");
            return Err(Refused::new(Why::Invalid, text));
        }
        let parts = vec![
            about(&account),
            json!({"warning": say!("server.whoever_has_this_key_can_take_everything_at")}),
            json!({"note": say!("server.nobody_from_elastos_ever_asks_for_it")}),
        ];
        let request = json!({"account_id": wanted.id});
        let act = Act::ShowKey(wanted.id);
        let mut question = self.question(
            say!("server.show_the_recovery_key"),
            parts,
            "Show the key",
            act,
        );
        question.passkey = Some(PasskeyStep {
            operation: "wallet.recovery-key.export",
            request,
        });
        Ok(question)
    }

    fn ask_import_key(self) -> Question {
        let parts =
            vec![json!({"note": say!("server.paste_one_wallet_recovery_key_to_restore_from")})];
        let mut question = self.question(
            "Import a Wallet recovery key",
            parts,
            "Import",
            Act::ImportKey,
        );
        question.asks_for_key = true;
        question.passkey = Some(PasskeyStep {
            operation: "wallet.recovery-key.import",
            request: Value::Null,
        });
        question
    }

    async fn ask_allow(self, wanted: Hosts) -> Result<Question, Refused> {
        let access = self.access().await?;
        if access["can_allow"] != true {
            return Err(Refused::new(Why::Denied, NOT_ALLOWED));
        }
        let needs = access["needs"].as_array().cloned().unwrap_or_default();
        let needed = |host: &String| needs.iter().any(|need| need["host"] == json!(host));
        if wanted.hosts.is_empty() || !wanted.hosts.iter().all(needed) {
            return Err(Refused::new(Why::Denied, NOT_ALLOWED));
        }
        let facts: Vec<Value> = wanted
            .hosts
            .iter()
            .map(|host| {
                let purposes = needs.iter().filter(|need| need["host"] == json!(host));
                let purpose = if purposes.into_iter().any(|need| need["purpose"] == "prices") {
                    "for prices"
                } else {
                    "to check balances"
                };
                json!({"label": visible_name(host), "value": purpose})
            })
            .collect();
        let parts = vec![
            json!({"note": say!("server.home_asks_nobody_outside_this_computer")}),
            json!({"facts": facts}),
        ];
        let request = json!({"hosts": wanted.hosts});
        let act = Act::Allow(wanted.hosts);
        let mut question = self.question(
            say!("server.may_wallet_ask_these_addresses"),
            parts,
            "Allow",
            act,
        );
        question.passkey = Some(PasskeyStep {
            operation: "web-access.allow",
            request,
        });
        Ok(question)
    }

    // -- after the person's yes --

    async fn send(
        self,
        payment: WalletSendReviewRequest,
        review_hash: String,
        proof: Proof,
    ) -> Result<Done, Refused> {
        let request = WalletSendTransactionRequest {
            account_id: payment.account_id,
            chain_namespace: payment.chain_namespace,
            to: payment.to,
            amount: payment.amount,
            step_up_token: proof.step_up_token,
            review_hash: Some(review_hash),
        };
        let (state, headers) = self.at();
        let sent = heard(wallet_app_send_transaction(state, headers, Json(request)).await)
            .await
            .ok()?;
        let state = match sent["completion_status"].as_str() {
            Some("complete") => "sent",
            Some("pending") => "pending",
            _ => "unknown",
        };
        let answer = json!({"state": state, "transaction_hash": sent["transaction_hash"]});
        Ok(Done {
            answer,
            ..Done::default()
        })
    }

    async fn approve(self, id: String, review_hash: String, proof: Proof) -> Result<Done, Refused> {
        let request = WalletManagedApproveRequest {
            reason: Some(APPROVED_IN_WALLET.into()),
            step_up_token: Some(proof.step_up_token),
            review_hash: Some(review_hash),
        };
        let (state, headers) = self.at();
        let reply = wallet_app_managed_approval_approve(state, headers, Path(id), Json(request));
        heard(reply.await).await.ok()?;
        Ok(Done {
            answer: json!({}),
            ..Done::default()
        })
    }

    /// Home's own record says whether the address is there now. An older address
    /// of the same wallet is no news when Home's page never asked the wallet.
    async fn connected(self, connector: &'static str, never_asked: bool) -> Result<Done, Refused> {
        let there = !never_asked && {
            let accounts = self.accounts().await.map_err(|_| nobody_knows())?;
            let mut accounts = accounts.accounts.iter();
            accounts.any(|account| account.connector_id.as_deref() == Some(connector))
        };
        if !there {
            return Err(Refused::new(
                Why::Unavailable,
                say!("server.your_wallet_was_not_connected_try_again"),
            ));
        }
        Ok(Done {
            answer: json!({}),
            ..Done::default()
        })
    }

    /// What Home's record says about the request after the other wallet had it.
    /// Without that record nobody knows. Every other refusal here says that
    /// nothing was signed.
    async fn handed_over(self, id: String, not_signed: bool) -> Result<Done, Refused> {
        let request = self.request(&id).await.map_err(|_| nobody_knows())?;
        match request["status"].as_str() {
            Some("completed") => Ok(Done {
                answer: json!({"state": "done"}),
                ..Done::default()
            }),
            // Its owner gave it up, and the wallet sent it all the same.
            Some("rejected") if request["transaction_hash"].is_string() => Ok(Done {
                answer: json!({"state": "done"}),
                ..Done::default()
            }),
            // Its owner put it away while the wallet had it, or says that the
            // wallet did not send it. The wallet itself said nothing.
            Some("rejected")
                if !request["approved_at"].is_null()
                    && (request["wallet_outcome"].is_null()
                        || request["wallet_outcome"] == "owner_not_sent") =>
            {
                Err(nobody_knows())
            }
            // Home stopped before the wallet showed its question, or no wallet got it.
            Some("rejected")
                if request["wallet_outcome"].is_null()
                    || request["wallet_outcome"] == "not_asked" =>
            {
                Err(Refused::new(
                    Why::Denied,
                    say!("server.your_wallet_was_not_asked_so_nothing_was"),
                ))
            }
            Some("rejected") => Err(Refused::new(
                Why::Denied,
                say!("server.your_wallet_said_no_nothing_was_signed"),
            )),
            // The record says at once that a wallet has a payment. Of other
            // requests only Home's page knows that the wallet did not get them:
            // when the person stopped waiting, it can still sign.
            Some("pending") if not_signed || request["intent"] == "transaction_intent" => {
                Err(Refused::new(
                    Why::Unavailable,
                    say!("server.your_wallet_did_not_get_this_request_try"),
                ))
            }
            // The page knows only of its own question. A request that a wallet
            // got from another window of Home may be signed there.
            _ if not_signed && request["approved_at"].is_null() => Err(Refused::new(
                Why::Invalid,
                say!("server.your_wallet_signed_nothing_start_a_new"),
            )),
            _ => Err(nobody_knows()),
        }
    }

    async fn remove(self, id: String, proof: Proof) -> Result<Done, Refused> {
        let request = WalletAccountDeleteRequest {
            step_up_token: proof.step_up_token,
            account_ids: None,
        };
        let (state, headers) = self.at();
        let reply = wallet_app_account_delete(state, Path(id), headers, Json(request)).await;
        heard(reply).await.ok()?;
        Ok(Done {
            answer: json!({}),
            ..Done::default()
        })
    }

    async fn show_key(self, id: String, proof: Proof) -> Result<Done, Refused> {
        let request = WalletAccountRecoveryKeyRequest {
            step_up_token: proof.step_up_token,
        };
        let (state, headers) = self.at();
        let reply = wallet_app_account_recovery_key(state, Path(id), headers, Json(request)).await;
        let mut key = elastos_wallet_contract::WipingJson::from(heard(reply).await.ok()?);
        key.insert("schema", RECOVERY_KEY_SCHEMA);
        Ok(Done {
            answer: json!({}),
            shows: Some(key),
        })
    }

    async fn import_key(self, proof: Proof) -> Result<Done, Refused> {
        let not_a_key = || {
            Refused::new(
                Why::Invalid,
                say!("server.this_is_not_a_valid_wallet_recovery_key"),
            )
        };
        let mut request = proof.filled.ok_or_else(not_a_key)?;
        if request["recovery_key"]["schema"] != RECOVERY_KEY_SCHEMA {
            return Err(not_a_key());
        }
        request.insert("step_up_token", proof.step_up_token);
        let request = serde_json::from_value(request.into_value()).map_err(|_| not_a_key())?;
        let (state, headers) = self.at();
        let reply = wallet_app_account_import_recovery_key(state, headers, Json(request)).await;
        heard(reply).await.ok()?;
        Ok(Done {
            answer: json!({}),
            ..Done::default()
        })
    }

    async fn allow(self, hosts: Vec<String>, proof: Proof) -> Result<Done, Refused> {
        let request = json!({"hosts": hosts, "step_up_token": proof.step_up_token});
        let request = wanted(request)?;
        let (state, headers) = self.at();
        let reply = gateway_web_access::wallet_allow(state, headers, Json(request)).await;
        match reply.status() {
            status if status.is_success() => Ok(Done {
                answer: json!({}),
                ..Done::default()
            }),
            StatusCode::BAD_REQUEST => Err(Refused::new(Why::Invalid, NOT_A_NAME)),
            StatusCode::CONFLICT => Err(Refused::new(Why::Unavailable, LIST_FULL)),
            StatusCode::UNPROCESSABLE_ENTITY => {
                Err(Refused::new(Why::Unavailable, PUBLISHERS_FULL))
            }
            StatusCode::FORBIDDEN => Err(Refused::new(Why::Denied, NOT_ALLOWED)),
            _ => Err(Refused::new(Why::Unavailable, NOT_DONE)),
        }
    }
}

#[path = "gateway_wallet_service/questions.rs"]
mod questions;
#[cfg(test)]
pub(in crate::api) use questions::{age_for_test, finish_yes_for_test, hold_yes_for_test};
pub(in crate::api) use questions::{ended, put};
pub(super) use questions::{home_wallet_answer, home_wallet_question};

const APPROVED_IN_WALLET: &str = "Approved in Wallet";
const RECOVERY_KEY_SCHEMA: &str = "elastos.wallet.recovery-key/v1";

fn units(value: &Value) -> Option<u128> {
    match value {
        Value::String(text) => match text.strip_prefix("0x") {
            Some(digits) => u128::from_str_radix(digits, 16).ok(),
            None => text.parse().ok(),
        },
        Value::Number(number) => number.as_u64().map(u128::from),
        _ => None,
    }
}

/// A request as a list shows it: names are made visible, and what it signs
/// stays out.
fn in_a_list(mut request: SystemWalletApprovalSummary) -> Value {
    // How much went to whom is said of a payment that was sent, and of one that
    // nobody knows the end of: then the person has to look for it. Their own word
    // that it was not sent changes nothing about that.
    let given_up = request.wallet_outcome.as_deref() == Some("owner_not_sent");
    let known = request.transaction_hash.is_some() || unanswered(&request) || given_up;
    let paid = request.review.take().filter(|_| known);
    let paid = paid.and_then(|review| words::sent(&review));
    request.review_hash = None;
    request.reason = visible_name(&request.reason).chars().take(1_000).collect();
    request.requesting_app_name = request.requesting_app_name.as_deref().map(visible_name);
    request.requesting_origin = request.requesting_origin.as_deref().map(visible_name);
    let unanswered = unanswered(&request);
    let mut row = serde_json::to_value(request).unwrap_or_default();
    if let Some(row) = row.as_object_mut() {
        // Where Home keeps it is no answer for a screen.
        row.remove("resource");
        if let Some(paid) = paid {
            row.insert("paid".into(), json!(paid));
        }
        if unanswered {
            row.insert("unanswered".into(), json!(true));
        }
    }
    row
}

/// Another wallet got this payment, and nobody knows whether it sent it.
/// What waits for the person first, then what was answered last, with a yes or
/// a no. Wallet keeps the requests in their order, and its times are whole
/// seconds: of two in one second the one that came later is the newer one. The
/// second in which one came can be ahead of the clock a little, and an answer
/// that Wallet wrote down before it knew that is never before it.
pub(in crate::api::gateway) fn newest_first(requests: &mut [SystemWalletApprovalSummary]) {
    requests.reverse();
    requests.sort_by_key(|request| {
        let first = request.status == "pending" || unanswered(request);
        let answered = request.completed_at.or(request.rejected_at);
        let at = answered.unwrap_or(0).max(request.created_at);
        std::cmp::Reverse((first, at))
    });
}

fn unanswered(request: &SystemWalletApprovalSummary) -> bool {
    request.intent == "transaction_intent"
        && request.connector_id.is_some()
        && request.approved_at.is_some()
        && matches!(request.status.as_str(), "approved" | "expired" | "rejected")
        && request.wallet_outcome.is_none()
        && request.transaction_hash.is_none()
        && request.signed_transaction_hash.is_none()
}

fn waits(request: &Value) -> bool {
    request["status"] == "pending"
        || (request["status"] == "approved"
            && request["intent"] == "transaction_intent"
            && request["connector_id"] == WALLET_WALLETCONNECT_CAPSULE_ID)
}
