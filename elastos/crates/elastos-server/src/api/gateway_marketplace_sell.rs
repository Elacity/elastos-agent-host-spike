//! Selling the pass of an app, and the owner's switch for paid apps.
//!
//! The maker says the app's name, a price, how many passes there are, and the
//! channel on the chain where they are made. The chain provider writes the one
//! instruction that makes the passes and puts them up for sale, Wallet asks the
//! maker once, and the chain's own answer names the item. `app_pass_sale` keeps
//! one record of that, from before Wallet is asked.

use super::*;
use crate::app_pass_sale::{self as sales, NewSale, PassSale, Progress, Terms};
use crate::marketplace_capsule_publish::{publication_lock, room_for_name, TOO_MANY_NAMES};
use crate::protected_content_runtime as custody;
use anyhow::Context;
use elastos_common::AccessPolicy;
use elastos_protected_content_contracts::ProtectedContentCreatorMintV1;
use serde_json::{json, Value};

/// Each pass opens the app for one wallet and is not sold on.
const BUY_ONCE: u16 = 1;
const MOST_COPIES: u64 = 1_000_000_000;

/// Why nothing goes on now. The page has a sentence for each.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SellRefusal {
    /// The owner has not turned paid apps on.
    Off,
    /// The app's name, the price, the number or the channel cannot be used.
    BadName,
    TooManyNames,
    BadPrice,
    BadCopies,
    BadChannel,
    /// The chain or Wallet gave no answer.
    Unchecked,
    /// The owner has not allowed an address that the chain is asked at.
    WebAccess,
    NoWallet,
    NotEnoughMoney,
    /// The chain would refuse the request, so Wallet is not asked. Mostly this
    /// wallet may not publish in this channel.
    ChannelRefused,
    /// This app has a pass, or gets one, on other terms.
    OtherTerms,
    /// Another person of this Home sells the pass.
    OtherPerson,
    /// The record of this pass cannot be read.
    Unread,
    /// Nothing is recorded under this name.
    NotStarted,
    /// The chain took the transaction and refused it. The fee is spent.
    ChainRefused,
    /// What the chain made is not what was asked for.
    MadeOtherwise,
}

impl SellRefusal {
    const fn code(self) -> &'static str {
        match self {
            Self::Off => "paid_apps_off",
            Self::BadName => "bad_name",
            Self::TooManyNames => "too_many_names",
            Self::BadPrice => "bad_price",
            Self::BadCopies => "bad_copies",
            Self::BadChannel => "bad_channel",
            Self::Unchecked => "pass_unchecked",
            Self::WebAccess => "web_access",
            Self::NoWallet => "no_wallet",
            Self::NotEnoughMoney => "not_enough_money",
            Self::ChannelRefused => "channel_refused",
            Self::OtherTerms => "other_terms",
            Self::OtherPerson => "other_person",
            Self::Unread => "unread",
            Self::NotStarted => "not_started",
            Self::ChainRefused => "chain_refused",
            Self::MadeOtherwise => "made_otherwise",
        }
    }
}

impl std::fmt::Display for SellRefusal {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.code())
    }
}

impl std::error::Error for SellRefusal {}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::api::gateway) struct SellRequest {
    app_name: String,
    /// What the maker pressed Sell on. Without it Home goes on with the pass
    /// that it has recorded, and starts none.
    #[serde(default)]
    terms: Option<AskedTerms>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AskedTerms {
    /// As a person writes it: "0.01".
    price: String,
    pay_token: String,
    copies: u64,
    channel: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::api::gateway) struct SwitchRequest {
    on: bool,
}

struct Seller {
    state: GatewayState,
    authority: RuntimeWalletAuthority,
}

fn owners_only(
    state: &GatewayState,
    headers: &HeaderMap,
) -> Result<RuntimeWalletAuthority, Box<Response>> {
    let home = &state.data_dir;
    let authority = require_runtime_wallet_authority(home, headers, &[MARKETPLACE_CAPSULE_ID])
        .map_err(|error| Box::new(system_error_response(error)))?;
    gateway_marketplace_capsules::owner_with_passkey(home, &authority.home_launch_context())?;
    Ok(authority)
}

/// `GET /api/apps/marketplace/passes`: whether paid apps are on, the passes that
/// this Home sells, and what a price can be in. Asks nothing of Wallet.
pub(in crate::api::gateway) async fn passes_on_sale(
    State(state): State<GatewayState>,
    headers: HeaderMap,
) -> Response {
    let authority = match owners_only(&state, &headers) {
        Ok(authority) => authority,
        Err(refusal) => return *refusal,
    };
    let on = crate::paid_apps::paid_apps_enabled(&state.data_dir);
    let seller = Seller { state, authority };
    let currencies = match on {
        true => seller.currencies().await.ok(),
        false => None,
    };
    let mut answer = json!({"on": on, "currencies": currencies});
    // Unknown is not "none": the page then says that it could not look.
    match sales::all(&seller.state.data_dir) {
        Ok((all, unread)) => {
            use futures_util::StreamExt;
            let read = |sale| seller.refreshed(sale, currencies.as_deref(), on);
            let rows = futures_util::stream::iter(all.into_iter().map(read));
            answer["passes"] = Value::Array(rows.buffered(4).collect().await);
            answer["unread"] = json!(unread);
        }
        Err(error) => {
            tracing::warn!(%error, "the passes of this Home could not be listed");
            answer["passes"] = Value::Null;
        }
    }
    Json(answer).into_response()
}

/// `POST /api/apps/marketplace/passes/channels`: the channels that the directory
/// names for the maker's wallet. A help for the form and no permission: the chain
/// decides, and an address can always be typed.
pub(in crate::api::gateway) async fn pass_channels(
    State(state): State<GatewayState>,
    headers: HeaderMap,
) -> Response {
    let authority = match owners_only(&state, &headers) {
        Ok(authority) => authority,
        Err(refusal) => return *refusal,
    };
    let context = authority.home_launch_context();
    let known = async {
        if !crate::paid_apps::paid_apps_enabled(&state.data_dir) {
            return Err(SellRefusal::Off.into());
        }
        let (account, _) = runtime_custody_creator_choices(&state, &authority)
            .await
            .map_err(|_| SellRefusal::Unchecked)?;
        let account = account.map_err(|_| SellRefusal::NoWallet)?;
        let home = &state.data_dir;
        creator_channels_response(home, &account, Some(&context)).await
    };
    match known.await {
        Ok(found) => {
            if found.needs_approval {
                // The question goes to Inbox because the maker pressed for it.
                let _ = upsert_creator_channels_http_request(&state.data_dir, &context, now_ts());
            }
            let answer = json!({"channels": found.channels, "needs_approval": found.needs_approval,
                "known": !found.unavailable});
            Json(answer).into_response()
        }
        Err(error) => refused(&error),
    }
}

/// `POST /api/apps/marketplace/passes/sell`: put a pass up for sale, or go on
/// with the one that is under way.
pub(in crate::api::gateway) async fn sell_pass(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let authority = match owners_only(&state, &headers) {
        Ok(authority) => authority,
        Err(refusal) => return *refusal,
    };
    let Ok(request) = serde_json::from_slice::<SellRequest>(&body) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let seller = Seller { state, authority };
    // The task goes on when the page closes in between, so what it recorded and
    // what it asked of Wallet always agree.
    let done = tokio::spawn(async move { seller.sell(request).await });
    match done.await {
        Ok(Ok(answer)) => Json(answer).into_response(),
        Ok(Err(error)) => refused(&error),
        Err(error) => refused(&error.into()),
    }
}

/// `POST /api/apps/marketplace/paid-apps`: the owner's switch. It counts at once.
pub(in crate::api::gateway) async fn paid_apps(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if let Err(refusal) = owners_only(&state, &headers) {
        return *refusal;
    }
    let Ok(request) = serde_json::from_slice::<SwitchRequest>(&body) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    // Two presses at once: the later one finds what the first one did.
    static ONE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let done = tokio::spawn(async move {
        let _one = ONE.lock().await;
        turn(&state, request.on).await.map(|()| state)
    });
    match done.await {
        Ok(Ok(state)) => Json(json!({"on": crate::paid_apps::paid_apps_enabled(&state.data_dir)}))
            .into_response(),
        Ok(Err(error)) => {
            tracing::warn!(error = %format!("{error:#}"), "paid apps stay as they were");
            let answer = json!({"state": "refused", "code": "not_switched"});
            (StatusCode::CONFLICT, Json(answer)).into_response()
        }
        Err(error) => refused(&error.into()),
    }
}

/// Write the owner's word, and make it true now. What cannot be made true is
/// taken back, so the page never shows a switch that does nothing.
async fn turn(state: &GatewayState, on: bool) -> anyhow::Result<()> {
    let home = &state.data_dir;
    let before = crate::paid_apps::paid_apps_word(home)?;
    let write = |word: Option<bool>| {
        crate::config_file::update(home, |table| {
            let key = crate::paid_apps::PAID_APPS_CONFIG_KEY.to_string();
            match word {
                Some(word) => table.insert(key, toml::Value::Boolean(word)),
                None => table.remove(&key),
            };
            Ok(())
        })
    };
    write(Some(on))?;
    if !on {
        // The check of every pass reads the word, so nothing else has to end.
        return Ok(());
    }
    let made_true = async {
        let made = crate::protected_content_config::ensure_default_chain_provider_config(home)?;
        let used = use_saved_chain(state).await;
        if used.is_err() && made {
            crate::paid_apps::remove_default_chain_provider_config(home)?;
        }
        used
    };
    if let Err(error) = made_true.await {
        write(before).context("and the switch could not be put back")?;
        return Err(error);
    }
    Ok(())
}

async fn use_saved_chain(state: &GatewayState) -> anyhow::Result<()> {
    let registry = state.provider_registry.as_ref();
    let registry = registry.context("this Home has no services")?;
    let request = json!({"op": crate::paid_apps::USE_SAVED_CHAIN_OP});
    let answer = registry.send_raw("chain", &request).await?;
    let said = answer["message"].as_str().unwrap_or("no answer");
    anyhow::ensure!(answer["status"] == "ok", "the chain is not in use: {said}");
    Ok(())
}

/// A wait, or a name for the page that says why nothing goes on.
fn refused(error: &anyhow::Error) -> Response {
    let mut answer = json!({"state": "refused", "code": "unavailable"});
    if let Some(refusal) = error.downcast_ref::<SellRefusal>() {
        answer["code"] = json!(refusal.code());
        if *refusal == SellRefusal::TooManyNames {
            answer["message"] = json!(TOO_MANY_NAMES);
        }
    } else if let Some(progress) = error.downcast_ref::<custody::RuntimeCustodyBuyProgress>() {
        let stage = progress.stage_label();
        if stage != "declined" {
            return Json(json!({"state": "waiting", "stage": stage})).into_response();
        }
        answer["code"] = json!("declined");
    } else if let Some(closed) = error.downcast_ref::<custody::RuntimeCustodyApprovalClosed>() {
        answer["code"] = json!(closed.reason_label());
    } else if error.is::<custody::RuntimeCustodyWalletDefaultUnusable>() {
        answer["code"] = json!(SellRefusal::NoWallet.code());
    }
    tracing::debug!(error = %format!("{error:#}"), %answer, "the pass is not on sale");
    (StatusCode::CONFLICT, Json(answer)).into_response()
}

/// Whether Home could publish and install an app under this name.
fn usable_name(name: &str) -> bool {
    let plain = |byte: u8| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-';
    (1..=64).contains(&name.len())
        && name.starts_with(|first: char| first.is_ascii_lowercase())
        && !name.ends_with('-')
        && name.bytes().all(plain)
        && !crate::runtime::reserved_resident_name(name)
}

/// A number as the chain writes it, in the digits that people and
/// `capsule.json` use.
pub(in crate::api::gateway) fn decimal(hex: &str) -> Option<String> {
    let digits = hex.strip_prefix("0x")?;
    if digits.is_empty() || digits.len() > 64 {
        return None;
    }
    // Multiply by sixteen and add each digit, in decimal.
    let mut number = vec![0u8];
    for digit in digits.chars() {
        let mut carry = digit.to_digit(16)?;
        for place in number.iter_mut() {
            carry += u32::from(*place) * 16;
            *place = (carry % 10) as u8;
            carry /= 10;
        }
        while carry > 0 {
            number.push((carry % 10) as u8);
            carry /= 10;
        }
    }
    Some(
        number
            .iter()
            .rev()
            .map(|digit| char::from(b'0' + digit))
            .collect(),
    )
}

/// Why the chain said nothing: Home may not ask it, or it is silent.
fn unanswered(why: &str) -> SellRefusal {
    tracing::debug!(%why, "the chain did not answer about a pass");
    match why.starts_with("carrier_www_unavailable") {
        true => SellRefusal::WebAccess,
        false => SellRefusal::Unchecked,
    }
}

fn same_number(one: &Value, other: &str) -> bool {
    let bare = |text: &str| {
        let digits = text.strip_prefix("0x")?;
        Some(digits.trim_start_matches('0').to_ascii_lowercase())
    };
    one.as_str()
        .and_then(bare)
        .is_some_and(|one| Some(one) == bare(other))
}

impl Seller {
    fn person(&self) -> &str {
        self.authority.verified_context().principal_id()
    }

    /// What a price can be in.
    async fn currencies(&self) -> anyhow::Result<Vec<Value>> {
        runtime_custody_pay_token_table(&self.state).await
    }

    /// The sale record names the item even after its last pass sells.
    async fn refreshed(&self, sale: PassSale, currencies: Option<&[Value]>, on: bool) -> Value {
        let mut row = self.shown(&sale, currencies);
        if let Progress::OnSale { item, .. } = &sale.progress {
            let stock = if on {
                self.in_stock(&sale, item).await
            } else {
                None
            };
            row["state"] = json!(match stock {
                Some(true) => "on_sale",
                Some(false) => "sold_out",
                None => "stock_unknown",
            });
        }
        row
    }

    async fn in_stock(&self, sale: &PassSale, item: &AccessPolicy) -> Option<bool> {
        let chain_id = sale
            .request
            .chain_namespace
            .strip_prefix("eip155:")?
            .parse()
            .ok()?;
        let token = crate::decimal_uint256_to_hex_quantity(&item.item_id)?;
        let live = market_offers_by_key(&self.state, &item.chain, chain_id, &item.contract, &token)
            .await
            .ok()?;
        // The buyer's read already excludes zero quantities. A partial list
        // can prove a seller is present, but cannot prove absence.
        let found = live.offers.iter().any(|offer| {
            offer["seller"]
                .as_str()
                .is_some_and(|seller| seller.eq_ignore_ascii_case(&sale.address))
        });
        (found || !live.truncated).then_some(found)
    }

    /// One sale for the page.
    fn shown(&self, sale: &PassSale, currencies: Option<&[Value]>) -> Value {
        let known = currencies.into_iter().flatten();
        let currency = known.clone().find(|one| {
            let address = one["address"].as_str().unwrap_or_default();
            address.eq_ignore_ascii_case(&sale.terms.pay_token)
        });
        let state = match &sale.progress {
            Progress::Asked => "asked",
            Progress::Sent { .. } => "sent",
            Progress::OnSale { .. } => "on_sale",
        };
        let mut shown = json!({
            "app_name": sale.app_name,
            "state": state,
            "price": sale.terms.price,
            "pay_token": sale.terms.pay_token,
            "currency": currency,
            "copies": sale.terms.copies,
            "channel": sale.terms.channel,
            "address": sale.address,
            "mine": sale.principal_id == self.person(),
        });
        if let Progress::OnSale { item, .. } = &sale.progress {
            shown["item"] = json!(item);
        }
        shown
    }

    async fn sell(&self, request: SellRequest) -> anyhow::Result<Value> {
        let home = &self.state.data_dir;
        if !crate::paid_apps::paid_apps_enabled(home) {
            return Err(SellRefusal::Off.into());
        }
        let name = request.app_name.as_str();
        if !usable_name(name) {
            return Err(SellRefusal::BadName.into());
        }
        let load = || sales::load(home, name).map_err(|_| SellRefusal::Unread);
        let recorded = load()?;
        let sale = match (recorded, request.terms) {
            (None, None) => return Err(SellRefusal::NotStarted.into()),
            (Some(sale), None) => sale,
            (Some(sale), Some(asked)) => {
                // Checked before anything is asked: the words on the page are
                // another sale than the recorded one, and there is only one.
                if self.terms(&asked).await? != sale.terms {
                    return Err(SellRefusal::OtherTerms.into());
                }
                sale
            }
            (None, Some(asked)) => {
                anyhow::ensure!(room_for_name(home, name), SellRefusal::TooManyNames);
                let new = self.start(name, self.terms(&asked).await?).await?;
                let _lock = publication_lock(home)?;
                anyhow::ensure!(room_for_name(home, name), SellRefusal::TooManyNames);
                match sales::create(home, &new).map_err(|_| SellRefusal::Unread)? {
                    None => new,
                    Some(first) if first.terms == new.terms => first,
                    Some(_) => return Err(SellRefusal::OtherTerms.into()),
                }
            }
        };
        if sale.principal_id != self.person() {
            return Err(SellRefusal::OtherPerson.into());
        }
        let sale = self.go_on(sale).await?;
        let currencies = self.currencies().await.ok();
        Ok(self.shown(&sale, currencies.as_deref()))
    }

    async fn terms(&self, asked: &AskedTerms) -> anyhow::Result<Terms> {
        let currencies = self
            .currencies()
            .await
            .map_err(|_| SellRefusal::Unchecked)?;
        let currency = currencies.iter().find(|one| {
            let address = one["address"].as_str().unwrap_or_default();
            address.eq_ignore_ascii_case(asked.pay_token.trim())
        });
        let currency = currency.ok_or(SellRefusal::BadPrice)?;
        let decimals = currency["decimals"]
            .as_u64()
            .and_then(|it| u32::try_from(it).ok());
        let decimals = decimals.ok_or(SellRefusal::Unchecked)?;
        let price = native_amount_to_hex_quantity(&asked.price, decimals)
            .map_err(|_| SellRefusal::BadPrice)?;
        if !(1..=MOST_COPIES).contains(&asked.copies) {
            return Err(SellRefusal::BadCopies.into());
        }
        let channel = asked.channel.trim().to_ascii_lowercase();
        let nowhere = channel
            .trim_start_matches("0x")
            .bytes()
            .all(|digit| digit == b'0');
        if nowhere || elastos_runtime::auth::validate_evm_address(&channel).is_err() {
            return Err(SellRefusal::BadChannel.into());
        }
        let pay_token = currency["address"].as_str().unwrap_or_default();
        Ok(Terms {
            price,
            pay_token: pay_token.to_ascii_lowercase(),
            copies: asked.copies,
            channel,
        })
    }

    /// A new attempt, with everything checked that can be checked before Wallet
    /// is asked. Nothing is recorded here.
    async fn start(&self, name: &str, terms: Terms) -> anyhow::Result<PassSale> {
        let state = &self.state;
        let source = resolve_runtime_custody_creator_mint_source(state)
            .await
            .map_err(|_| SellRefusal::Unchecked)?;
        let account =
            resolve_runtime_custody_buyer_account(state, &self.authority, &source.chain_namespace)
                .await?;
        let home = state.data_dir.clone();
        let key = tokio::task::spawn_blocking(move || {
            crate::publisher_key::open_publisher_key(&home).map(|key| key.did().to_string())
        });
        let new = NewSale {
            app_name: name.into(),
            publisher_did: key.await??,
            principal_id: self.person().into(),
            account_id: account.account_id.clone(),
            address: account.address.to_ascii_lowercase(),
            attempt_id: crate::protected_content_market::new_runtime_market_attempt_id()?,
            content_access_id: format!(
                "0x{}",
                crate::protected_content_market::new_runtime_market_attempt_id()?
            ),
            terms,
        };
        let made = self.instruction(&new, &source.network).await?;
        let request = transaction_request(
            &new,
            &source.chain_namespace,
            &source.network,
            &made.to.to_ascii_lowercase(),
            &made.value,
            &made.data,
        )?;
        self.can_pay(&request).await?;
        let stage = runtime_custody_purchase_stage_record("sale", &request)?;
        Ok(new.asking(stage))
    }

    /// The one instruction that makes the passes and puts them up for sale.
    async fn instruction(
        &self,
        new: &NewSale,
        network: &str,
    ) -> anyhow::Result<ProtectedContentCreatorMintV1> {
        let terms = &new.terms;
        let copies = format!("0x{:x}", terms.copies);
        let asked = json!({
            "op": "resolve_protected_content_creator_mint",
            "creator": new.address,
            "token_uri": token_uri(&new.publisher_did, &new.app_name),
            "content_access_id": new.content_access_id,
            "copies": copies,
            "price": terms.price,
            "op_type_code": BUY_ONCE,
            "ledger": terms.channel,
            "pay_token": terms.pay_token,
        });
        let answer = wallet_chain_provider_data(&self.state, asked).await;
        let answer = answer.map_err(|(_, why)| unanswered(&why))?;
        let made: ProtectedContentCreatorMintV1 =
            serde_json::from_value(answer).map_err(|_| SellRefusal::Unchecked)?;
        let as_asked = made.network == network
            && made.ledger.eq_ignore_ascii_case(&terms.channel)
            && made.to.eq_ignore_ascii_case(&terms.channel)
            && made.pay_token.eq_ignore_ascii_case(&terms.pay_token)
            && made
                .content_access_id
                .eq_ignore_ascii_case(&new.content_access_id)
            && made.op_type_code == BUY_ONCE
            && made.reseller_cut.is_none()
            && made.value == "0x0"
            && !made.signed;
        anyhow::ensure!(as_asked, SellRefusal::Unchecked);
        Ok(made)
    }

    /// Whether the chain would take the request now, and the wallet has the fee.
    async fn can_pay(&self, request: &RuntimeTransactionRequest) -> anyhow::Result<()> {
        let ask = |mut asked: Value| {
            asked["network"] = json!(request.network);
            wallet_chain_provider_data(&self.state, asked)
        };
        let own = ask(json!({"op": "balance", "address": request.address})).await;
        let own = own.map_err(|(_, why)| unanswered(&why))?;
        let step = json!({"op": "prepare_transaction", "with_funds": true, "from": request.address, "to": request.to,
            "value": request.value, "data": request.data});
        let step = ask(step).await.map_err(|(_, why)| {
            let known = unanswered(&why);
            let why = why.to_ascii_lowercase();
            if known == SellRefusal::WebAccess {
                known
            } else if why.contains("insufficient funds") {
                SellRefusal::NotEnoughMoney
            } else if why.contains("revert") {
                SellRefusal::ChannelRefused
            } else {
                SellRefusal::Unchecked
            }
        })?;
        let amount = |value: &Value| {
            let amount = value
                .as_str()
                .and_then(gateway_marketplace_pass::saturating_amount);
            amount.ok_or(SellRefusal::Unchecked)
        };
        let fee = transaction_fee(&step, 0).ok_or(SellRefusal::Unchecked)?;
        let balance = amount(&own["balance_hex"])?.min(amount(&step["funds"]["balance"])?);
        if fee == u128::MAX || balance < fee {
            return Err(SellRefusal::NotEnoughMoney.into());
        }
        Ok(())
    }

    /// From where the record stands to the item, as far as it goes now.
    async fn go_on(&self, mut sale: PassSale) -> anyhow::Result<PassSale> {
        let home = &self.state.data_dir;
        // One driver for a sale at a time. Another press waits and finds what
        // this one did.
        let one = driver(home, &sale.app_name);
        let _one = one.lock().await;
        let now = sales::load(home, &sale.app_name).map_err(|_| SellRefusal::Unread)?;
        match now {
            Some(now) if now.attempt_id == sale.attempt_id => sale = now,
            _ => return Err(SellRefusal::NotStarted.into()),
        }
        if sale.progress == Progress::Asked {
            let transaction = self.ask_wallet(&sale).await?;
            sale.progress = Progress::Sent { transaction };
            sales::update(home, &sale)?;
        }
        if let Progress::Sent { transaction } = &sale.progress {
            let transaction = transaction.clone();
            let item = self.item(&sale, &transaction).await?;
            sale.progress = Progress::OnSale { transaction, item };
            sales::update(home, &sale)?;
        }
        Ok(sale)
    }

    /// Ask Wallet, or look what it said. The transaction, once the chain has it.
    async fn ask_wallet(&self, sale: &PassSale) -> anyhow::Result<String> {
        let (state, home) = (&self.state, &self.state.data_dir);
        let stage = &sale.request;
        let account = RuntimeCustodyCreatorAccount {
            account_id: sale.account_id.clone(),
            address: sale.address.clone(),
            external_signer: false,
            connector_id: None,
        };
        // Made again from the record. A record that somebody changed asks for
        // nothing.
        let request = transaction_request(
            &again(sale),
            &stage.chain_namespace,
            &stage.network,
            &stage.to,
            &stage.value,
            &stage.data,
        )?;
        let same = runtime_custody_purchase_stage_record("sale", &request)? == *stage;
        anyhow::ensure!(same, SellRefusal::Unread);
        let raised = || {
            runtime_transaction_approval_raised(
                state,
                &sale.principal_id,
                &stage.approval_request_id,
            )
        };
        // Another publication may have filled the last place during preparation.
        // A request already in Wallet can still settle.
        if !room_for_name(home, &sale.app_name) && !raised() {
            sales::retire(home, sale)?;
            return Err(SellRefusal::TooManyNames.into());
        }
        let outcome =
            complete_runtime_custody_purchase_stage(state, &self.authority, &request).await;
        let outcome = match outcome {
            // `Closed` here says that it may have been sent, so the record stays.
            Err(error) if !raised() && !error.is::<custody::RuntimeCustodyApprovalClosed>() => {
                // Wallet never had it, so nothing can come of it.
                sales::retire(home, sale)?;
                return Err(error);
            }
            outcome => outcome?,
        };
        let done = match outcome {
            RuntimeCustodyPurchaseStageOutcome::Confirmed(done) => done,
            outcome => {
                if outcome.ends_attempt() {
                    sales::retire(home, sale)?;
                }
                let asked = custody::RuntimeCustodyBuyStage::PurchaseApproval;
                return Err(runtime_custody_buy_stage_answer(
                    outcome,
                    asked,
                    &account,
                    line!(),
                ));
            }
        };
        if runtime_market_receipt_reverted(done.receipt.as_ref()) {
            sales::retire(home, sale)?;
            return Err(SellRefusal::ChainRefused.into());
        }
        Ok(done.transaction_hash.clone())
    }

    /// The item that the transaction made, when enough of the chain's sources
    /// agree and it is on sale as it was asked for.
    async fn item(&self, sale: &PassSale, transaction: &str) -> anyhow::Result<AccessPolicy> {
        let asked = json!({
            "op": "resolve_protected_content_mint_receipt",
            "network": sale.request.network,
            "hash": transaction,
            "creator": sale.address,
            "ledger": sale.terms.channel,
            "token_uri": token_uri(&sale.publisher_did, &sale.app_name),
            "op_type_code": BUY_ONCE,
        });
        let made = match wallet_chain_provider_data(&self.state, asked).await {
            Ok(made) => made,
            Err((_, why)) => {
                let code = why.split(':').next().unwrap_or_default().trim().to_string();
                tracing::debug!(%why, "the chain has not named the item");
                if code == "protected_content_mint_receipt_finalized_revert" {
                    sales::retire(&self.state.data_dir, sale)?;
                    return Err(SellRefusal::ChainRefused.into());
                }
                // Every other answer can be another one later. The transaction is
                // out, so the record stays.
                let stage = custody::RuntimeCustodyBuyStage::ChainSettlement;
                return Err(custody::RuntimeCustodyBuyProgress::waiting(stage).into());
            }
        };
        let terms = &sale.terms;
        let as_asked = made["network"] == sale.request.network.as_str()
            && same_number(&made["price"], &terms.price)
            && same_number(&made["quantity"], &format!("0x{:x}", terms.copies))
            && same_number(&made["pay_token"], &terms.pay_token);
        let item_id = made["token_id"].as_str().and_then(decimal);
        let Some(item_id) = item_id.filter(|_| as_asked) else {
            return Err(SellRefusal::MadeOtherwise.into());
        };
        Ok(AccessPolicy {
            chain: sale.request.network.clone(),
            contract: terms.channel.clone(),
            item_id,
            witnesses: Vec::new(),
        })
    }
}

/// What stands on the chain as the item's own text: the publisher and the app,
/// the same that a purchase of the pass records. The publisher's signed offer
/// names the item, so each of the two names the other.
fn token_uri(publisher_did: &str, app_name: &str) -> String {
    crate::protected_content_market::app_pass_uri(publisher_did, app_name)
}

fn again(sale: &PassSale) -> NewSale {
    NewSale {
        app_name: sale.app_name.clone(),
        publisher_did: sale.publisher_did.clone(),
        principal_id: sale.principal_id.clone(),
        account_id: sale.account_id.clone(),
        address: sale.address.clone(),
        attempt_id: sale.attempt_id.clone(),
        content_access_id: sale.content_access_id.clone(),
        terms: sale.terms.clone(),
    }
}

type Drivers = std::collections::HashMap<PathBuf, std::sync::Weak<tokio::sync::Mutex<()>>>;

fn driver(home: &FsPath, app_name: &str) -> Arc<tokio::sync::Mutex<()>> {
    static ALL: std::sync::LazyLock<std::sync::Mutex<Drivers>> =
        std::sync::LazyLock::new(Default::default);
    let mut all = ALL.lock().unwrap_or_else(|held| held.into_inner());
    all.retain(|_, one| one.strong_count() > 0);
    let whose = home.join(app_name);
    if let Some(one) = all.get(&whose).and_then(std::sync::Weak::upgrade) {
        return one;
    }
    let one = Arc::new(tokio::sync::Mutex::new(()));
    all.insert(whose, Arc::downgrade(&one));
    one
}

/// The request that Wallet shows and signs. Its identity covers the terms, the
/// attempt and every byte of the instruction.
fn transaction_request(
    sale: &NewSale,
    chain_namespace: &str,
    network: &str,
    to: &str,
    value: &str,
    data: &str,
) -> anyhow::Result<RuntimeTransactionRequest> {
    let uri = token_uri(&sale.publisher_did, &sale.app_name);
    let copies = format!("0x{:x}", sale.terms.copies);
    let stable = json!({
        "domain": "elastos.marketplace.app-pass-sale-request/v1",
        "effect_id": "",
        "wallet_account_id": sale.account_id,
        "address": sale.address,
        "chain_namespace": chain_namespace,
        "network": network,
        "to": to,
        "value": value,
        "data": data,
        "app": uri,
        "attempt_id": sale.attempt_id,
        "content_access_id": sale.content_access_id,
        "ledger": sale.terms.channel,
        "price": sale.terms.price,
        "pay_token": sale.terms.pay_token,
        "copies": copies,
    });
    let mut request = RuntimeTransactionRequest {
        source: NATIVE_TRANSACTION_SOURCE,
        effect_id: String::new(),
        request_sha256: runtime_transaction_request_sha256(&stable)?,
        account_id: sale.account_id.clone(),
        address: sale.address.clone(),
        chain_namespace: chain_namespace.into(),
        network: network.into(),
        to: to.into(),
        value: value.into(),
        data: data.into(),
        approval_reason: format!("Put the pass of {} up for sale", sale.app_name),
        metadata: json!({
            "product_operation": "protected_content_creator_mint",
            "ledger": sale.terms.channel,
            "pay_token": sale.terms.pay_token,
            "price": sale.terms.price,
            "copies": copies,
            "token_uri": uri,
            "app_name": sale.app_name,
        }),
    };
    let binding = transaction_request_binding(&request);
    request.effect_id = exact_runtime_transaction_effect_id(
        NATIVE_TRANSACTION_SOURCE,
        &sale.principal_id,
        &request.request_sha256,
        &binding,
    )?;
    Ok(request)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_item_number_is_written_as_people_write_numbers() {
        for (hex, number) in [
            ("0x0", "0"),
            ("0x7", "7"),
            ("0x00ff", "255"),
            ("0x10000000000000000", "18446744073709551616"),
        ] {
            assert_eq!(decimal(hex).as_deref(), Some(number), "{hex}");
            // And back to what the check of the pass asks for.
            let back = crate::decimal_uint256_to_hex_quantity(number).unwrap();
            assert!(same_number(&json!(back), hex), "{hex}");
        }
        let most = decimal(&format!("0x{}", "f".repeat(64))).unwrap();
        assert!(most.starts_with("1157920892373161954235709850086879078532699846656"));
        assert!(crate::decimal_uint256_to_hex_quantity(&most).is_some());
        for bad in ["", "7", "0x", "0xg", &format!("0x{}", "1".repeat(65))] {
            assert_eq!(decimal(bad), None, "{bad}");
        }
        assert!(!same_number(&Value::Null, "0x0"));
        assert!(!same_number(&json!("0x1"), "0x10"));
    }

    #[test]
    fn only_a_name_that_an_app_can_have_gets_a_pass() {
        for good in ["notes", "pro-notes", "a1"] {
            assert!(usable_name(good), "{good}");
        }
        for bad in [
            "", "1notes", "-notes", "notes-", "Notes", "my notes", "a/b", "homework",
        ] {
            assert!(!usable_name(bad), "{bad}");
        }
        assert!(!usable_name(&"a".repeat(65)));
    }
}
