//! The pass of a paid app in Marketplace: what it costs, and buying it.
//!
//! The publisher's signed offer names the item that opens the app. The chain
//! alone says who sells that item and for how much. The purchase is the one of
//! `gateway_marketplace_buy`: one recorded attempt, one exact request in Wallet,
//! and the chain's own answer at the end. This file adds what an app needs
//! before anybody pays: Home checked the bundle from its publisher, no
//! wallet of this person holds the pass already, and the account has the money.

use super::*;
use crate::access_gate::{AccessDenial, AccessQuery, InstalledGate};
use crate::marketplace_capsule_discovery::{CapsuleAnnouncementV1, Listing};
use crate::protected_content_market::{
    self as market, RuntimeMarketItem, RuntimeMarketOffer, RuntimeMarketPurchaseRecord,
};
use crate::protected_content_runtime as custody;
use crate::update::on_heap;
use anyhow::Context;
use elastos_common::AccessPolicy;
use serde_json::{json, Value};
use std::collections::BTreeMap;

// The other side of a pass: the maker puts it up for sale.
#[path = "gateway_marketplace_sell.rs"]
mod gateway_marketplace_sell;
pub(super) use gateway_marketplace_sell::{
    decimal, paid_apps, pass_channels, passes_on_sale, sell_pass,
};
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(super) use gateway_marketplace_sell::{SellRequest, SwitchRequest};

/// Why a pass is not sold to this person now. Nothing was paid, except where a
/// reason says otherwise. The page has a sentence for each.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PassRefusal {
    /// The owner has not turned paid apps on.
    Off,
    /// This Home has no settings for the chain that holds the pass.
    Unsupported,
    /// The chain or the Wallet gave no answer about the pass or its price.
    Unchecked,
    /// Nobody sells the pass.
    NotSold,
    /// It is sold only in a currency whose name this Home does not know.
    OtherCurrency,
    /// This person has no wallet that the check for the pass counts. An app
    /// would not open for a pass in any other one.
    NoWallet,
    /// The account has less than the price and the fee.
    NotEnoughMoney,
    /// This person bought the pass here before, and no wallet of theirs holds
    /// it now. Home does not pay for it a second time.
    BoughtBefore,
    /// The chain took the payment request and refused it. The fee is spent, the
    /// price is not.
    ChainRefused,
    /// The purchase that this press goes on with is over: another window heard
    /// its end. Only a new press buys anew.
    Ended,
}

impl PassRefusal {
    const fn code(self) -> &'static str {
        match self {
            Self::Off => "paid_apps_off",
            Self::Unsupported => "pass_unsupported",
            Self::Unchecked => "pass_unchecked",
            Self::NotSold => "pass_not_sold",
            Self::OtherCurrency => "pass_other_currency",
            Self::NoWallet => "no_wallet",
            Self::NotEnoughMoney => "not_enough_money",
            Self::BoughtBefore => "bought_before",
            Self::ChainRefused => "chain_refused",
            Self::Ended => "purchase_ended",
        }
    }
}

impl std::fmt::Display for PassRefusal {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.code())
    }
}

impl std::error::Error for PassRefusal {}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PassRequest {
    announcement: CapsuleAnnouncementV1,
    /// The terms the person pressed Buy on.
    #[serde(default)]
    agreed: Option<AgreedTerms>,
    /// Nobody pressed Buy now: this only goes on with a recorded purchase.
    #[serde(default)]
    go_on: bool,
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct AgreedTerms {
    seller: String,
    price: String,
    pay_token: String,
}

impl AgreedTerms {
    fn offer(self) -> anyhow::Result<RuntimeMarketOffer> {
        let offer = RuntimeMarketOffer {
            seller: self.seller,
            price: self.price,
            pay_token: self.pay_token,
            payment_processor: None,
            quantity: "0x1".to_string(),
        };
        offer.validate()?;
        Ok(offer)
    }
}

/// The most gas that Home expects the payment in a token to need. The chain can
/// say what it needs only after the allowance is there, so this stands in for
/// that before. A real one on Base had a limit of 989146.
const TOKEN_PAYMENT_GAS: u128 = 2_000_000;

/// The item that opens an app, on a chain this Home has settings for.
struct Pass {
    app: Listing,
    policy: AccessPolicy,
    /// The item number as the chain counts it.
    token_id: String,
    chain_id: u64,
    chain_name: String,
    /// What the chain's own money is called.
    coin: String,
}

/// The presses on Buy that Home works on now: whose, for which pass, and on
/// which terms. The purchase itself is recorded only after the app came from
/// its publisher, and until then this tells every page that one is under way.
static PRESSED: std::sync::Mutex<Vec<(String, Value)>> = std::sync::Mutex::new(Vec::new());

struct Pressed((String, Value));

impl Pressed {
    fn begin(whose: String, offer: &RuntimeMarketOffer) -> Self {
        // These are the display terms. The chain supplies the processor later.
        let press = (
            whose,
            json!({
                "seller": offer.seller.to_ascii_lowercase(),
                "price": offer.price,
                "pay_token": offer.pay_token.to_ascii_lowercase(),
            }),
        );
        PRESSED.lock().unwrap().push(press.clone());
        Self(press)
    }

    fn offer(whose: &str) -> Option<Value> {
        let all = PRESSED.lock().unwrap();
        let press = all.iter().find(|press| press.0 == whose)?;
        Some(press.1.clone())
    }
}

impl Drop for Pressed {
    fn drop(&mut self) {
        let mut all = PRESSED.lock().unwrap();
        if let Some(at) = all.iter().position(|press| *press == self.0) {
            all.remove(at);
        }
    }
}

/// One person who asks about one pass.
struct Asker {
    state: GatewayState,
    authority: RuntimeWalletAuthority,
    registry: Arc<ProviderRegistry>,
}

/// `POST /api/apps/marketplace/capsules/pass` says what is so now and changes
/// nothing on the chain or in Wallet. `.../buy` starts a purchase or goes on
/// with the one that this Home has recorded.
pub(super) async fn app_pass(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    uri: axum::http::Uri,
    body: Bytes,
) -> Response {
    let allowed = [MARKETPLACE_CAPSULE_ID];
    let authority = match require_runtime_wallet_authority(&state.data_dir, &headers, &allowed) {
        Ok(authority) => authority,
        Err(error) => return system_error_response(error),
    };
    let buying = uri.path().ends_with("/buy");
    if buying {
        // Only the owner can install the app, so nobody else pays for its pass.
        let person = authority.home_launch_context();
        let owner = gateway_marketplace_capsules::owner_with_passkey(&state.data_dir, &person);
        if let Err(refusal) = owner {
            return *refusal;
        }
    }
    let Some(registry) = state.provider_registry.clone() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let Ok(request) = serde_json::from_slice::<PassRequest>(&body) else {
        return refused(&anyhow::anyhow!("invalid_announcement"));
    };
    let asker = Asker {
        state,
        authority,
        registry,
    };
    // The task goes on when the page closes in between, so what it recorded and
    // what it asked of Wallet always agree.
    let done = tokio::spawn(async move {
        if buying {
            asker.buy(request).await
        } else {
            asker.look(&request.announcement).await
        }
    });
    done.await.unwrap_or_else(|error| refused(&error.into()))
}

/// An offer that can have a pass: it names an item, Wallet can show the app's
/// name as it is, and it is signed and current.
fn paid_offer(notice: &CapsuleAnnouncementV1) -> anyhow::Result<()> {
    let app = &notice.payload;
    let plain = |byte: u8| byte.is_ascii_alphanumeric() || b"._-".contains(&byte);
    anyhow::ensure!(
        app.access.is_some() && app.name.bytes().all(plain),
        "invalid_announcement"
    );
    crate::marketplace_capsule_discovery::verify_capsule_announcement(notice)
}

/// Only the day of the offer is over: everything else about it is right.
fn has_ended(error: &anyhow::Error) -> bool {
    error.to_string() == "offer_ended"
}

/// The answer to a press that got no pass yet: a wait, or a name for the page
/// that says why. `started`: a purchase is recorded, so the page does not say
/// that nothing was paid.
fn told(error: &anyhow::Error, started: bool) -> (StatusCode, Value) {
    if let Some(progress) = error.downcast_ref::<custody::RuntimeCustodyBuyProgress>() {
        let stage = progress.stage_label();
        if stage != "declined" {
            return (StatusCode::OK, json!({"state": "waiting", "stage": stage}));
        }
    }
    let mut answer = json!({"state": "refused", "started": started});
    if let Some(refusal) = error.downcast_ref::<PassRefusal>() {
        answer["code"] = json!(refusal.code());
    } else if let Some(refusal) = error.downcast_ref::<RuntimeMarketBuyRefusal>() {
        refusal.project_onto(&mut answer);
    } else if error.is::<custody::RuntimeCustodyBuyProgress>() {
        answer["code"] = json!("declined");
    } else if let Some(closed) = error.downcast_ref::<custody::RuntimeCustodyApprovalClosed>() {
        answer["code"] = json!(closed.reason_label());
        answer["message"] = json!(closed.to_string());
    } else if error.is::<custody::RuntimeCustodyWalletDefaultUnusable>() {
        answer["code"] = json!("no_wallet");
    } else {
        answer["code"] = json!("unavailable");
    }
    tracing::debug!(error = %format!("{error:#}"), %answer, "the pass was not bought");
    (StatusCode::CONFLICT, answer)
}

impl Asker {
    fn person(&self) -> &str {
        self.authority.verified_context().principal_id()
    }

    /// This person's purchase of this pass, in this Home.
    fn whose(&self, pass: &Pass) -> String {
        let item = (&pass.policy.contract, &pass.token_id, pass.chain_id);
        format!("{:?}", (&self.state.data_dir, self.person(), item))
    }

    async fn look(&self, notice: &CapsuleAnnouncementV1) -> Response {
        // What a person bought or buys is still theirs when the offer has ended.
        let ended = match paid_offer(notice) {
            Err(error) if !has_ended(&error) => return refused(&error),
            offer => offer.err(),
        };
        if let Some(copies) = self.numbered(notice) {
            return match ended {
                Some(ended) => refused(&ended),
                None => Json(copies.look().await).into_response(),
            };
        }
        let seen = async {
            let pass = self.pass(notice).await?;
            self.now(&pass).await
        };
        let answer = seen.await.unwrap_or_else(|error| told(&error, false).1);
        match ended {
            Some(ended) if answer["state"] == "offered" => refused(&ended),
            _ => Json(answer).into_response(),
        }
    }

    async fn buy(&self, request: PassRequest) -> Response {
        let notice = request.announcement;
        let agreed = request.agreed.map(AgreedTerms::offer);
        let Some(Ok(agreed)) = agreed else {
            return refused(&anyhow::anyhow!("invalid_announcement"));
        };
        let ended = match paid_offer(&notice) {
            Err(error) if !has_ended(&error) => return refused(&error),
            offer => offer.err(),
        };
        if let Some(copies) = self.numbered(&notice) {
            // The register keeps a copy at once, so there is nothing to go on
            // with.
            if ended.is_some() || request.go_on {
                return self.look(&notice).await;
            }
            // Test coins are worth nothing, and the register keeps the copy. So
            // Install fetches the app and checks it, not this press before it.
            return match self.may_come(&notice, true).await {
                Ok(None) => Json(copies.buy(&agreed.price).await).into_response(),
                Ok(Some(asked)) => (StatusCode::CONFLICT, Json(asked)).into_response(),
                Err(error) => refused(&error),
            };
        }
        let pass = match self.pass(&notice).await {
            Ok(pass) => pass,
            Err(error) => {
                let app = &notice.payload;
                let uri = market::app_pass_uri(&app.publisher_did, &app.name);
                let started =
                    market::has_runtime_market_purchase(&self.state.data_dir, self.person(), &uri);
                let (status, answer) = told(&error, started);
                return (status, Json(answer)).into_response();
            }
        };
        let whose = self.whose(&pass);
        let in_flight = request.go_on && Pressed::offer(&whose).is_some();
        let _pressed = (!request.go_on).then(|| Pressed::begin(whose, &agreed));
        // An app that Home would not take is not worth its price. Once the
        // payment is out, only its end counts.
        let recorded = self.recorded(&pass);
        let started = !matches!(recorded, Ok(None));
        if in_flight && !started {
            return Json(json!({"state": "waiting", "stage": ""})).into_response();
        }
        if let (Some(ended), false, false) = (&ended, started, request.go_on) {
            return refused(ended);
        }
        // Without a purchase to go on with, nothing is asked of the publisher.
        let over = request.go_on && !started;
        if !over && !matches!(&recorded, Ok(Some(record)) if record.is_paid()) {
            let asked = matches!(&recorded, Ok(Some(record))
                if !runtime_market_attempt_unraised(&self.state, record));
            match self.may_come(&notice, asked).await {
                Ok(None) => {}
                Ok(Some(mut asked)) => {
                    asked["started"] = json!(started);
                    return (StatusCode::CONFLICT, Json(asked)).into_response();
                }
                Err(error) => {
                    let mut answer = refusal(&error);
                    answer["started"] = json!(started);
                    return (StatusCode::BAD_REQUEST, Json(answer)).into_response();
                }
            }
        }
        match on_heap(|| self.purchase(&pass, &agreed, request.go_on)).await {
            Ok(answer) => Json(answer).into_response(),
            // A record that cannot be read may be a purchase all the same.
            Err(error) => {
                let started = !matches!(self.recorded(&pass), Ok(None));
                let (status, answer) = told(&error, started);
                (status, Json(answer)).into_response()
            }
        }
    }

    /// The edition of an app whose copies have numbers. A register keeps those,
    /// and no chain is asked.
    fn numbered(&self, notice: &CapsuleAnnouncementV1) -> Option<gateway_owned_copies::Sale> {
        let policy = notice.payload.access.as_ref();
        gateway_owned_copies::Sale::of(&self.state, self.person(), policy)
    }

    /// Whether Home would take the app, and its publisher is approved. `Some`
    /// is the question that waits for the owner, the same as for Install. Until
    /// Wallet is `asked`, the app itself comes from its publisher each time and
    /// has to pass the bundle checks. Install checks the pass before starting a worker.
    async fn may_come(
        &self,
        notice: &CapsuleAnnouncementV1,
        asked: bool,
    ) -> anyhow::Result<Option<Value>> {
        use crate::third_party_install::{could_install, fetch_offered};
        let (home, app) = (&self.state.data_dir, &notice.payload);
        // What waits in Wallet goes on also when the day of the offer is over,
        // and still has to pass what Home knows about the app.
        could_install(home, notice, asked)?;
        let runtime = installing_runtime(home).await?;
        let trusted = app.trusted(runtime.signature_verifier().await.approved_publishers());
        if trusted {
            if !asked {
                let endpoint = self.state.carrier_endpoint.as_ref();
                let endpoint = endpoint.context("publisher_not_reached")?;
                fetch_offered(&runtime, endpoint, home, app, true).await?;
            }
            return Ok(None);
        }
        gateway_home_publisher_trust::ask_owner(home, &app.publisher_did, &app.name)?;
        Ok(Some(
            json!({"code": "publisher_trust_required", "publisher_did": app.publisher_did,
            "fingerprint": app.publisher_fingerprint}),
        ))
    }

    /// The pass that the offer names, on the one chain with that name.
    async fn pass(&self, notice: &CapsuleAnnouncementV1) -> anyhow::Result<Pass> {
        let app = notice.payload.clone();
        let policy = app.access.clone().ok_or(PassRefusal::Unsupported)?;
        let word = crate::paid_apps::paid_apps_word(&self.state.data_dir);
        if word.map_err(|_| PassRefusal::Unchecked)? == Some(false) {
            return Err(PassRefusal::Off.into());
        }
        // Without a word of the owner a new Home knows no chain with passes.
        let unknown = match crate::paid_apps::paid_apps_enabled(&self.state.data_dir) {
            true => PassRefusal::Unsupported,
            false => PassRefusal::Off,
        };
        let token_id = crate::decimal_uint256_to_hex_quantity(&policy.item_id)
            .ok_or(PassRefusal::Unsupported)?;
        let chains = wallet_chain_provider_data(&self.state, json!({"op": "networks"}))
            .await
            .map_err(|_| PassRefusal::Unchecked)?;
        let rows = chains["networks"].as_array().into_iter().flatten();
        let mut named = rows.filter(|row| row["id"] == policy.chain.as_str());
        let (chain, None) = (named.next(), named.next()) else {
            return Err(unknown.into());
        };
        let text = |field: &str| Some(chain?[field].as_str()?.to_string());
        let (Some(chain_id), Some(chain_name), Some(coin)) = (
            chain.and_then(|row| row["chain_id"].as_u64()),
            text("display_name"),
            text("native_symbol"),
        ) else {
            return Err(unknown.into());
        };
        // Wallet knows the same chain without what a pass needs.
        let rights = chain.and_then(|row| row["rights_methods"].as_array());
        if unknown == PassRefusal::Off && rights.is_none_or(|methods| methods.is_empty()) {
            return Err(PassRefusal::Off.into());
        }
        Ok(Pass {
            app,
            policy,
            token_id,
            chain_id,
            chain_name,
            coin,
        })
    }

    /// Whether a wallet of this person holds the pass, by the same check that
    /// the install and every start ask.
    async fn holds(&self, pass: &Pass) -> Result<bool, PassRefusal> {
        let home = home_launch_auth_data_dir(&self.state.data_dir);
        let gate = InstalledGate::default();
        gate.set(crate::provider_access_gate(self.registry.clone(), home).await)
            .await;
        let query = AccessQuery {
            principal_id: self.person().to_string(),
            policy: pass.policy.clone(),
            session: None,
        };
        match gate.check(&query).await {
            Ok(_) => Ok(true),
            Err(AccessDenial::OwnershipDenied) => Ok(false),
            Err(AccessDenial::NoVerifiedWallet) => Err(PassRefusal::NoWallet),
            Err(AccessDenial::NotConfigured | AccessDenial::UnsupportedChain(_)) => {
                Err(PassRefusal::Unsupported)
            }
            Err(denial) => {
                tracing::debug!(%denial, "the pass could not be checked");
                Err(PassRefusal::Unchecked)
            }
        }
    }

    fn recorded(&self, pass: &Pass) -> anyhow::Result<Option<RuntimeMarketPurchaseRecord>> {
        market::load_runtime_market_purchase_by_key(
            &self.state.data_dir,
            self.person(),
            &pass.namespace(),
            &pass.policy.contract,
            &pass.token_id,
        )
    }

    /// One press or look at a time works on a purchase.
    fn driver_lock(&self, pass: &Pass) -> anyhow::Result<Arc<tokio::sync::Mutex<()>>> {
        // The lock goes by the item, whoever serves it.
        let item = pass.item(pass.policy.contract.clone());
        market::runtime_market_purchase_driver_lock(&self.state.data_dir, self.person(), &item)
    }

    /// The chain has given the pass, so a payment that was still waiting for
    /// that ends now. Nothing here can ask Wallet for anything.
    async fn settle(&self, record: Option<RuntimeMarketPurchaseRecord>) {
        let Some(record) = record.filter(|record| self.waits_for_chain(record)) else {
            return;
        };
        if let Err(error) = self.drive(record).await {
            tracing::debug!(%error, "the bought pass is not settled yet");
        }
    }

    /// Go on with a purchase whose payment is out, from the account that paid.
    /// The record keeps who that is and not how it signs, so the rest claims
    /// the least.
    async fn drive(&self, record: RuntimeMarketPurchaseRecord) -> anyhow::Result<Value> {
        let payer = RuntimeCustodyCreatorAccount {
            account_id: record.account_id.clone(),
            address: record.address.clone(),
            external_signer: false,
            connector_id: None,
        };
        on_heap(|| self.drive_from(record, payer, true)).await
    }

    async fn drive_from(
        &self,
        record: RuntimeMarketPurchaseRecord,
        buyer: RuntimeCustodyCreatorAccount,
        resuming: bool,
    ) -> anyhow::Result<Value> {
        let registry = self.registry.clone();
        let (state, authority) = (&self.state, &self.authority);
        drive_runtime_market_purchase(state, authority, registry, record, buyer, resuming).await
    }

    async fn offers(&self, pass: &Pass) -> anyhow::Result<MarketItemOffers> {
        let read = market_offers_by_key(
            &self.state,
            &pass.policy.chain,
            pass.chain_id,
            &pass.policy.contract,
            &pass.token_id,
        );
        read.await.map_err(|refusal| {
            tracing::debug!(?refusal, "the price of the pass could not be read");
            match refusal {
                MarketListingRefusal::Unbound => PassRefusal::NotSold.into(),
                _ => PassRefusal::Unchecked.into(),
            }
        })
    }

    /// What is so now: the pass is held, a purchase of it is under way, or it
    /// is for sale at these prices.
    async fn now(&self, pass: &Pass) -> anyhow::Result<Value> {
        // Before the record: a press that ends in between has left one.
        let pressed = Pressed::offer(&self.whose(pass));
        let record = self
            .recorded(pass)
            .map_err(|_| anyhow::Error::from(PassRefusal::Unchecked))?;
        match self.holds(pass).await {
            Ok(true) => {
                // A press that works on it settles it as well.
                if let Ok(lock) = self.driver_lock(pass) {
                    if let Ok(_driver) = lock.try_lock() {
                        // A press may have gone on with it, or begun, since the first look.
                        self.settle(self.recorded(pass).ok().flatten()).await;
                    }
                }
                return Ok(json!({"state": "held"}));
            }
            // A person without a wallet can still look at the price.
            Ok(false) | Err(PassRefusal::NoWallet) => {}
            Err(refusal) => return Err(refusal.into()),
        }
        let money = self.currencies(pass).await;
        let named = |offer: &Value| {
            let currency = money.get(offer["pay_token"].as_str()?)?;
            let mut offer = offer.clone();
            offer["currency"] = currency.clone();
            Some(offer)
        };
        // Currency names are for display. A pending purchase keeps its exact terms.
        let pending = |offer: Value| named(&offer).unwrap_or(offer);
        if let Some(record) = record {
            if is_complete(&record) {
                return Err(PassRefusal::BoughtBefore.into());
            }
            let offer = runtime_market_recorded_offer(&record.offer);
            // `mine` is false for a purchase that Marketplace started elsewhere.
            return Ok(json!({"state": "buying", "paid": record.is_paid(),
                "mine": record.app_pass().is_some(), "chain": pass.chain_name,
                "offer": offer.map(pending)}));
        }
        if let Some(offer) = pressed {
            return Ok(json!({"state": "buying", "paid": false, "mine": true,
                "chain": pass.chain_name, "offer": pending(offer)}));
        }
        let offers = self.offers(pass).await?.offers;
        if offers.is_empty() {
            return Err(PassRefusal::NotSold.into());
        }
        let offers: Vec<_> = cheapest_of_each(&offers).filter_map(named).collect();
        if offers.is_empty() {
            return Err(PassRefusal::OtherCurrency.into());
        }
        Ok(json!({"state": "offered", "chain": pass.chain_name, "offers": offers}))
    }

    /// What each currency is called, for the chain of this pass.
    async fn currencies(&self, pass: &Pass) -> BTreeMap<String, Value> {
        let own = json!({"symbol": pass.coin, "decimals": 18});
        let mut known = BTreeMap::from([(RUNTIME_CUSTODY_NATIVE_PAY_TOKEN.to_string(), own)]);
        if let Ok(source) = resolve_runtime_custody_creator_mint_source(&self.state).await {
            if source.network == pass.policy.chain {
                known.extend(source.pay_tokens.iter().map(|token| {
                    let currency = json!({"symbol": token.symbol, "decimals": token.decimals});
                    (token.address.to_ascii_lowercase(), currency)
                }));
            }
        }
        known
    }

    /// Start the purchase, or go on with the recorded one. One press or many,
    /// one page or two: there is one record and one request in Wallet.
    /// With `go_on` only a recorded one goes on, and nothing starts.
    async fn purchase(
        &self,
        pass: &Pass,
        agreed: &RuntimeMarketOffer,
        go_on: bool,
    ) -> anyhow::Result<Value> {
        let lock = self.driver_lock(pass)?;
        // One press at a time works on a recorded purchase. Before it is recorded
        // nobody waits: a chain that is silent for the first press would hold up
        // the next one, and of two presses only one makes a record.
        let mut driver = match self.recorded(pass)? {
            Some(_) => Some(lock.lock().await),
            None => None,
        };
        let recorded = self.recorded(pass)?;
        // Another press may have heard the end of it while this one waited.
        let over = recorded.is_none() && (go_on || driver.is_some());
        match self.holds(pass).await {
            // Whoever holds the pass pays for nothing, whatever still waits in
            // Wallet.
            Ok(true) => {
                self.settle(recorded).await;
                return Ok(json!({"state": "held"}));
            }
            _ if over => return Err(PassRefusal::Ended.into()),
            Ok(false) => {}
            // The payment is out. A chain that does not answer changes nothing,
            // and neither does a wallet that is no longer here.
            Err(_) if recorded.as_ref().is_some_and(|record| record.is_paid()) => {
                return Ok(json!({"state": "waiting", "stage": "access_evidence"}));
            }
            Err(refusal) => return Err(refusal.into()),
        }
        if recorded.as_ref().is_some_and(is_complete) {
            return Err(PassRefusal::BoughtBefore.into());
        }
        let done = match recorded {
            // Only the end of a payment that is out counts now, also when the
            // account that paid is no longer in Wallet.
            Some(record) if self.waits_for_chain(&record) => self.drive(record).await,
            recorded => {
                let buyer = resolve_runtime_custody_buyer_account(
                    &self.state,
                    &self.authority,
                    &pass.namespace(),
                )
                .await?;
                // A request in Wallet whose offer is another one now would cost
                // its fee and bring no pass.
                let recorded = match recorded {
                    Some(record) if record.app_pass().is_some() => {
                        let (state, authority) = (&self.state, &self.authority);
                        let raised = !runtime_market_attempt_unraised(state, &record);
                        let ended = raised
                            && close_changed_market_attempt(
                                state,
                                authority,
                                &record,
                                &agreed.seller,
                            )
                            .await?;
                        (!ended).then_some(record)
                    }
                    recorded => recorded,
                };
                let (record, buyer, resuming) = match recorded {
                    Some(record) => {
                        let (record, buyer) =
                            on_heap(|| self.resume(record, agreed, &buyer)).await?;
                        (record, buyer, true)
                    }
                    None => {
                        let (record, buyer, joined) =
                            on_heap(|| self.start(pass, agreed, buyer)).await?;
                        if driver.is_none() {
                            driver = Some(lock.lock().await);
                        }
                        // Another press may have gone on with it meanwhile, or
                        // have ended it. What Home does not keep asks Wallet for
                        // nothing.
                        let now = self.recorded(pass)?;
                        let now = now.filter(|now| now.attempt_id == record.attempt_id);
                        (now.ok_or(PassRefusal::Ended)?, buyer, joined)
                    }
                };
                on_heap(|| self.drive_from(record, buyer, resuming)).await
            }
        };
        drop(driver);
        done.map_err(|error| {
            if error.is::<RuntimeMarketBuyReverted>() {
                return PassRefusal::ChainRefused.into();
            }
            error
        })
    }

    /// The pass is paid for, and the chain has not given it yet.
    fn waits_for_chain(&self, record: &RuntimeMarketPurchaseRecord) -> bool {
        record.app_pass().is_some() && record.is_paid() && !is_complete(record)
    }

    async fn resume(
        &self,
        record: RuntimeMarketPurchaseRecord,
        agreed: &RuntimeMarketOffer,
        buyer: &RuntimeCustodyCreatorAccount,
    ) -> anyhow::Result<(RuntimeMarketPurchaseRecord, RuntimeCustodyCreatorAccount)> {
        // Marketplace started this purchase of the same item elsewhere, and it
        // ends there.
        if record.app_pass().is_none() {
            return Err(RuntimeMarketBuyRefusal::AttemptInProgress { current: None }.into());
        }
        let (item, uri) = (record.item.clone(), record.asset_uri.clone());
        let resumed = resume_runtime_market_attempt(
            &self.state,
            &self.registry,
            record,
            &item,
            &uri,
            agreed,
            buyer,
        )
        .await?;
        let std::ops::ControlFlow::Continue((record, buyer)) = resumed else {
            return Err(PassRefusal::BoughtBefore.into());
        };
        if runtime_market_attempt_unraised(&self.state, &record) {
            has_money(&self.state, &record).await?;
        }
        Ok((record, buyer))
    }

    /// `true`: another press had recorded the purchase first.
    async fn start(
        &self,
        pass: &Pass,
        agreed: &RuntimeMarketOffer,
        buyer: RuntimeCustodyCreatorAccount,
    ) -> anyhow::Result<(
        RuntimeMarketPurchaseRecord,
        RuntimeCustodyCreatorAccount,
        bool,
    )> {
        let (state, person) = (&self.state, self.person());
        let item = pass.item(self.offers(pass).await?.operative);
        let elsewhere = custody::load_runtime_custody_purchase_for_chain_item(
            &state.data_dir,
            person,
            &item.chain_namespace,
            &item.ledger,
            &item.token_id,
        )?;
        if let Some(purchase) = elsewhere {
            return Err(runtime_market_listing_purchase_refusal(&purchase, line!()));
        }
        let plan = read_runtime_custody_purchase_plan(state, &item, &agreed.seller).await?;
        if let Some(refusal) = runtime_market_terms_changed(agreed, plan.as_ref()) {
            return Err(refusal.into());
        }
        let plan = plan.ok_or(PassRefusal::NotSold)?;
        if agreed.seller.eq_ignore_ascii_case(&buyer.address) {
            return Err(RuntimeMarketBuyRefusal::OwnOffer.into());
        }
        let uri = market::app_pass_uri(&pass.app.publisher_did, &pass.app.name);
        let record =
            new_runtime_market_purchase(person, &buyer, &item, &uri, Some(&pass.app.name), &plan)?;
        has_money(state, &record).await?;
        // Recorded before Wallet is asked. Of two presses at once the first one
        // recorded is the purchase, and the other goes on with it.
        use market::RuntimeMarketCreateOutcome::{Created, Existing, ListingPurchase};
        match market::create_runtime_market_purchase(&state.data_dir, &record)? {
            Created => Ok((record, buyer, false)),
            Existing(winner) => {
                let (record, buyer) = Box::pin(self.resume(*winner, agreed, &buyer)).await?;
                Ok((record, buyer, true))
            }
            ListingPurchase(purchase) => {
                Err(runtime_market_listing_purchase_refusal(&purchase, line!()))
            }
        }
    }
}

/// The provider estimates the data fee per transaction. Before a token
/// allowance, reserve it for both the allowance and the payment.
fn transaction_fee(step: &Value, later_gas: u128) -> Option<u128> {
    let gas = saturating_amount(step["gas_limit"].as_str()?)?.saturating_add(later_gas);
    let price = saturating_amount(step["gas_price"].as_str()?)?;
    let data = saturating_amount(step["funds"].get("data_fee")?.as_str()?)?;
    let transactions = if later_gas == 0 { 1 } else { 2 };
    Some(
        gas.saturating_mul(price)
            .saturating_add(data.saturating_mul(transactions)),
    )
}

/// Whether the account has the price and the highest fee of each request that is
/// still to come. Asked before Wallet is, because a payment that the chain
/// refuses for want of money cannot be taken back by asking again.
pub(super) async fn has_money(
    state: &GatewayState,
    purchase: &RuntimeMarketPurchaseRecord,
) -> anyhow::Result<()> {
    let ask = |mut request: Value| {
        request["network"] = json!(purchase.item.network);
        wallet_chain_provider_data(state, request)
    };
    let no_answer = |(_, why): (StatusCode, String)| {
        tracing::debug!(%why, "the money for the pass could not be checked");
        PassRefusal::Unchecked
    };
    let amount = |value: &Value| {
        let amount = value.as_str().and_then(saturating_amount);
        amount.ok_or(PassRefusal::Unchecked)
    };
    let allowed = matches!(
        purchase.progress,
        custody::RuntimeCustodyPurchaseProgress::Pending {
            confirmed_approval: Some(_),
            ..
        }
    );
    let (next, later_gas) = match &purchase.approval_stage {
        Some(allowance) if !allowed => (allowance, TOKEN_PAYMENT_GAS),
        _ => (&purchase.acquisition_stage, 0),
    };
    let from = purchase.address.as_str();
    let own = ask(json!({"op": "balance", "address": from}))
        .await
        .map_err(no_answer)?;
    let (own, value) = (amount(&own["balance_hex"])?, amount(&json!(next.value))?);
    // Nobody can say what the fee is of a payment that has no cover.
    if own < value {
        return Err(PassRefusal::NotEnoughMoney.into());
    }
    let step = json!({"op": "prepare_transaction", "with_funds": true, "from": from, "to": next.to, "value": next.value, "data": next.data});
    let step = ask(step).await.map_err(|error| {
        // An estimate can fail for lack of funds before it gives a fee.
        let why = error.1.to_ascii_lowercase();
        if why.contains("eth_estimategas") && why.contains("insufficient funds") {
            PassRefusal::NotEnoughMoney
        } else {
            no_answer(error)
        }
    })?;
    let own = own.min(amount(&step["funds"]["balance"])?);
    let fee = transaction_fee(&step, later_gas).ok_or(PassRefusal::Unchecked)?;
    let needed = value.saturating_add(fee);
    let mut enough = needed < u128::MAX && own >= needed;
    let offer = &purchase.offer;
    if offer.pay_token != RUNTIME_CUSTODY_NATIVE_PAY_TOKEN {
        // balanceOf(address)
        let data = format!("0x70a08231{:0>64}", from.trim_start_matches("0x"));
        let held = ask(json!({"op": "contract_call", "to": offer.pay_token, "data": data.to_ascii_lowercase()}))
            .await
            .map_err(no_answer)?;
        enough &= amount(&held["result"])? >= amount(&json!(offer.price))?;
    }
    if !enough {
        return Err(PassRefusal::NotEnoughMoney.into());
    }
    Ok(())
}

impl Pass {
    fn namespace(&self) -> String {
        format!("eip155:{}", self.chain_id)
    }

    fn item(&self, operative: String) -> RuntimeMarketItem {
        RuntimeMarketItem {
            chain_namespace: self.namespace(),
            network: self.policy.chain.clone(),
            ledger: self.policy.contract.clone(),
            token_id: self.token_id.clone(),
            operative,
            kid: None,
        }
    }
}

fn is_complete(record: &RuntimeMarketPurchaseRecord) -> bool {
    matches!(
        record.progress,
        custody::RuntimeCustodyPurchaseProgress::Complete { .. }
    )
}

/// The lowest price in each currency. Prices in two currencies cannot be
/// compared, so each one is shown.
fn cheapest_of_each(offers: &[Value]) -> impl Iterator<Item = &Value> {
    let price = |offer: &Value| {
        let price = offer["price"].as_str().unwrap_or_default().to_string();
        // Both are written without leading zeros, so the longer one is higher.
        (price.len(), price)
    };
    let mut best: BTreeMap<&str, &Value> = BTreeMap::new();
    for offer in offers {
        let Some(currency) = offer["pay_token"].as_str() else {
            continue;
        };
        let old = best.entry(currency).or_insert(offer);
        if price(offer) < price(old) {
            *old = offer;
        }
    }
    best.into_values()
}

/// A hex amount of money. More than 2^128 of the smallest unit is more than any
/// account has, so it counts as that.
pub(super) fn saturating_amount(hex: &str) -> Option<u128> {
    let digits = hex.strip_prefix("0x")?;
    if digits.is_empty() || !digits.bytes().all(|digit| digit.is_ascii_hexdigit()) {
        return None;
    }
    let digits = digits.trim_start_matches('0');
    Some(match digits.len() {
        0 => 0,
        1..=32 => u128::from_str_radix(digits, 16).ok()?,
        _ => u128::MAX,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pending_usdc_press_keeps_the_terms_for_continue() -> anyhow::Result<()> {
        let terms = AgreedTerms {
            seller: "0x1111111111111111111111111111111111111111".into(),
            price: "0xf4240".into(),
            pay_token: "0x833589fcd6edb6e08f4c7c32d4f71b54bda02913".into(),
        }
        .offer()?;
        let id = "pending-usdc";
        let press = Pressed::begin(id.into(), &terms);
        let shown = Pressed::offer(id).unwrap();
        assert_eq!(shown["seller"], terms.seller);
        assert_eq!(shown["price"], terms.price);
        assert_eq!(shown["pay_token"], terms.pay_token);
        drop(press);
        assert!(Pressed::offer(id).is_none());
        Ok(())
    }

    #[test]
    fn the_lowest_price_of_each_currency_is_shown() {
        let offer = |seller: &str, price: &str, pay_token: &str| json!({"seller": seller, "price": price, "pay_token": pay_token});
        let offers = [
            offer("a", "0x100", "0x0"),
            offer("b", "0xff", "0x0"),
            offer("c", "0x99", "0x1"),
        ];
        let shown: Vec<_> = cheapest_of_each(&offers)
            .map(|offer| offer["seller"].as_str().unwrap())
            .collect();
        assert_eq!(shown, ["b", "c"]);
    }

    /// A request that nobody answered in time was not declined, and one that may
    /// have been sent is neither.
    #[test]
    fn a_closed_wallet_request_is_named_for_what_became_of_it() {
        use custody::{RuntimeCustodyApprovalClosed, RuntimeCustodyApprovalClosedReason as Reason};
        use RuntimeCustodyPurchaseStageOutcome as Outcome;
        let account = RuntimeCustodyCreatorAccount {
            account_id: String::new(),
            address: String::new(),
            external_signer: false,
            connector_id: None,
        };
        let after = |outcome: Outcome| {
            assert!(outcome.ends_attempt());
            let stage = custody::RuntimeCustodyBuyStage::PurchaseApproval;
            told(
                &runtime_custody_buy_stage_answer(outcome, stage, &account, line!()),
                false,
            )
            .1
        };
        assert_eq!(after(Outcome::Declined)["code"], "declined");
        let lapsed = after(Outcome::Lapsed);
        assert_eq!(lapsed["code"], "approval_expired");
        assert_eq!(
            lapsed["message"],
            "This request expired before you answered it in your wallet. Try again."
        );
        let given_up = after(Outcome::SaidNotSent);
        assert_eq!(given_up["code"], "maybe_sent");
        assert_eq!(
            given_up["message"],
            custody::RUNTIME_CUSTODY_SAID_NOT_SENT_MESSAGE
        );
        assert_eq!(
            given_up["message"],
            "This request may be sent already. Look in Wallet under Activity before you start again."
        );
        let forgotten = after(Outcome::Forgotten);
        assert_eq!(forgotten["code"], "maybe_sent");
        assert_eq!(
            forgotten["message"],
            custody::RUNTIME_CUSTODY_APPROVAL_HANDOFF_EXPIRED_MESSAGE
        );
        for (reason, code) in [
            (Reason::Rejected, "approval_rejected"),
            (Reason::Expired, "approval_expired"),
            (Reason::MaybeSent, "maybe_sent"),
            (Reason::SaidNotSent, "maybe_sent"),
            (Reason::Forgotten, "maybe_sent"),
        ] {
            let closed = RuntimeCustodyApprovalClosed::new(reason);
            assert_eq!(told(&anyhow::Error::new(closed), true).1["code"], code);
        }
    }

    #[test]
    fn an_amount_is_never_read_as_less_than_it_is() {
        assert_eq!(saturating_amount("0x0"), Some(0));
        assert_eq!(saturating_amount(&format!("0x{:064x}", 7)), Some(7));
        assert_eq!(saturating_amount("0x2386f26fc10000"), Some(10u128.pow(16)));
        let most = format!("0x{}", "f".repeat(64));
        assert_eq!(saturating_amount(&most), Some(u128::MAX));
        for bad in ["", "7", "0x", "0xg"] {
            assert_eq!(saturating_amount(bad), None);
        }
    }
}
