//! Home's service `catalog`: what a sealed app hears about the apps, the
//! models and the protected items of this Home, and what it may ask for.
//!
//! Every answer comes from the same handler as the request of the Marketplace
//! page, with a launch token for the person who opened the app. So each rule,
//! each limit and each audit line stays in its one place. This file picks what
//! a screen needs, leaves out addresses, tokens and places on the disk, and
//! says a refusal in words for a person. `docs/UI_V03.md` lists the operations.

use super::gateway_home_token::uuid_like_token;
use super::gateway_marketplace_capsules::{capsules_for, MarketView};
use super::*;
use crate::update::on_heap;
use serde::de::DeserializeOwned;
use serde_json::{json, Value};
use std::collections::HashMap;

/// Passes, pools, services and numbered copies.
#[path = "gateway_catalog_service/goods.rs"]
mod goods;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::api) enum Why {
    Denied,
    NotFound,
    Invalid,
    Unavailable,
    Conflict,
}

/// Why it did not happen, for the person who reads it.
#[derive(Debug, PartialEq, Eq)]
pub(in crate::api) struct Refusal {
    pub kind: Why,
    pub text: String,
}

fn refused(kind: Why, text: impl Into<String>) -> Refusal {
    let text = text.into();
    Refusal { kind, text }
}

/// Home's own question before an operation of the kind "Home asks".
#[derive(Debug, PartialEq, Eq)]
pub(in crate::api) struct Question {
    pub title: String,
    pub says: Vec<String>,
    /// The word on the button that says yes.
    pub yes: String,
    pub danger: bool,
    /// The passkey step that goes with the yes: its operation and its intent.
    pub passkey: Option<(&'static str, Value)>,
}

/// The person's passkey step for a [`Question`] that has one. It is good for
/// one launch of the page only, so that launch stands beside it.
pub(in crate::api) struct Proof<'a> {
    pub launch: &'a str,
    pub step_up_token: &'a str,
}

const NOT_SIGNED_IN: &str = say!("server.sign_in_to_home_again_then_open_marketplace");
const OWNER_INSTALLS: &str = say!("server.only_the_owner_of_this_home_can_install_apps");
const OWNER_REMOVES: &str = say!("server.only_the_owner_of_this_home_can_remove_apps");
const GONE_OFFER: &str = say!("server.this_app_is_no_longer_offered");
const OFFERS_AWAY: &str = say!("server.apps_of_other_people_could_not_be_loaded_try");
const COINS_AWAY: &str = say!("server.the_coins_that_prices_are_in_could_not_be");
const GONE_APP: &str = say!("server.this_app_is_no_longer_on_this_home_or_it_was");
const NOT_APPROVED: &str = say!("server.the_publisher_was_not_approved_the_app_was");
const NOT_INSTALLED: &str = say!("server.the_app_was_not_installed_something_went");
const NOT_REMOVED: &str = say!("server.the_app_was_not_removed_close_it_and_try");
const MODELS_AWAY: &str = say!("server.models_are_not_available_right_now_check_your");
const NOT_ALLOWED: &str = say!("server.nothing_was_changed_confirm_with_an_owners");
const LIST_FULL: &str = say!("server.the_list_of_allowed_addresses_is_full_remove");
const NOT_A_NAME: &str = say!("server.home_can_allow_names_like_example_com_but_not");
const PUBLISHERS_FULL: &str = say!("server.home_can_use_16_publisher_addresses_remove");
const OWNER_ASKS: &str = say!("server.only_the_owner_of_this_home_can_approve_a");
const CATALOG_INTERFACE: &str = "elastos.marketplace.catalog";
/// Titles and covers that one call may ask for.
const FACTS_AT_ONCE: usize = 32;
const FACTS_READ_TOGETHER: usize = 4;
const MAX_TITLE_CHARS: usize = 120;
const MAX_ABOUT_CHARS: usize = 2_000;
/// What a list tells of the asks of one app. 256 offers may stand in one.
const MOST_ASKS_TOLD: usize = 60;
const MOST_ASK_BYTES_TOLD: usize = 3 * 1024;
/// How often Home looks whether an offer is still there while the owner is asked
/// about its publisher.
const LOOK_AT_OFFER: std::time::Duration = std::time::Duration::from_secs(2);
/// The largest answer of a page's request. The catalog is the largest.
const MAX_BODY: usize = 8 * 1024 * 1024;

/// The person who opened the app, as the handlers of the page know them.
struct Asker<'a> {
    state: &'a GatewayState,
    context: &'a HomeLaunchTokenContext,
    headers: HeaderMap,
}

/// What one handler answered.
struct Reply {
    status: StatusCode,
    body: Value,
}

impl Reply {
    fn ok(self, otherwise: impl FnOnce(&Reply) -> Refusal) -> Result<Value, Refusal> {
        match self.status.is_success() {
            true => Ok(self.body),
            false => Err(otherwise(&self)),
        }
    }

    fn code(&self) -> &str {
        self.body["code"].as_str().unwrap_or_default()
    }
}

async fn heard(response: Response) -> Reply {
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), MAX_BODY).await;
    let body = bytes
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or(Value::Null);
    Reply { status, body }
}

fn wanted<T: DeserializeOwned>(params: Value) -> Result<T, Refusal> {
    serde_json::from_value(params).map_err(|_| {
        refused(
            Why::Invalid,
            say!("server.the_app_asked_for_something_home_does_not"),
        )
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Nothing {}

/// `kept` is a page that opens, or shows what the person holds now: a list of
/// the last five minutes will do. Whoever refreshes gets a new one.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Items {
    #[serde(default)]
    kept: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ById {
    id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ByIds {
    ids: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Keep {
    id: String,
    keep: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AddItem {
    link: String,
}

fn short_hash(parts: [&str; 2]) -> String {
    let digest = Sha256::digest(format!("{}\n{}", parts[0], parts[1]).as_bytes());
    hex::encode(&digest[..16])
}

/// One installation of an app from another publisher. The number changes when
/// the app is installed again, so an old screen cannot remove the new one.
fn app_id(row: &Value) -> String {
    let field = |name: &str| row[name].as_str().unwrap_or_default();
    let number = row["install_number"].as_u64().unwrap_or_default();
    installation_id(field("publisher_did"), field("name"), number)
}

fn installation_id(publisher: &str, name: &str, number: u64) -> String {
    format!("app:{}:{number}", short_hash([publisher, name]))
}

/// Two publishers can offer the very same files, so both name the offer.
fn offer_id(row: &Value) -> String {
    let field = |name: &str| row[name].as_str().unwrap_or_default();
    published_id(field("publisher_did"), field("bundle_cid"))
}

pub(super) fn published_id(publisher: &str, cid: &str) -> String {
    format!("offer:{}", short_hash([publisher, cid]))
}

/// Words of the program that nobody has to know.
fn is_technical(text: &str) -> bool {
    const WORDS: &[&str] = &[
        "runtime",
        "capsule",
        "capsules",
        "provider",
        "providers",
        "projection",
        "schema",
        "affordance",
        "affordances",
        "boundary",
        "adapter",
        "carrier",
        "did",
    ];
    let lower = text.to_ascii_lowercase();
    let mut words = lower.split(|ch: char| !ch.is_ascii_alphanumeric());
    words.any(|word| WORDS.contains(&word))
}

fn title(row: &Value) -> String {
    let named = row["title"].as_str().unwrap_or_default().trim();
    match named {
        "" => "App".into(),
        // The one title of Home's parts that is a word of the trade.
        "Network" => "Connections".into(),
        named => named.into(),
    }
}

fn about(row: &Value) -> String {
    let said = row["description"].as_str().unwrap_or_default().trim();
    if !said.is_empty() && !is_technical(said) {
        return said.into();
    }
    let title = title(row);
    match row["role"].as_str() {
        Some("viewer") => format!(
            say!("server.title_opens_compatible_files_and_content"),
            title = title
        ),
        Some("content") => format!(say!("server.title_content"), title = title),
        _ => format!(say!("server.title_app"), title = title),
    }
}

/// The lines of a summary, without the marks that a terminal shows.
fn sentences(text: &str) -> Vec<String> {
    let bare = |line: &str| {
        line.trim_start_matches(|ch: char| ch.is_whitespace() || ch == '•' || ch == '-')
            .trim()
            .to_string()
    };
    let lines: Vec<_> = text
        .lines()
        .map(bare)
        .filter(|line| !line.is_empty())
        .collect();
    match lines.is_empty() {
        true => vec![say!("server.it_asks_for_nothing").into()],
        false => lines,
    }
}

/// As many of them as a list has room for. It says when there are more, so
/// nobody takes a part for the whole.
fn few(mut asks: Vec<String>, more: &str) -> Vec<String> {
    let mut bytes = 0;
    let fits = asks.iter().take(MOST_ASKS_TOLD).take_while(|ask| {
        bytes += ask.len();
        bytes <= MOST_ASK_BYTES_TOLD
    });
    let fits = fits.count();
    let left = asks.len() - fits;
    if left > 0 {
        asks.truncate(fits);
        asks.push(format!("And {left} more.{more}"));
    }
    asks
}

fn capital(word: &str) -> String {
    let mut chars = word.chars();
    let first = chars
        .next()
        .map(|first| first.to_uppercase().collect::<String>());
    first.unwrap_or_default() + chars.as_str()
}

/// What a person can do with it, by the calls that Home does carry out.
fn can(entries: &[&Value]) -> Vec<String> {
    let mut can = Vec::new();
    let bindings = entries
        .iter()
        .filter_map(|entry| entry["bindings"].as_array());
    for binding in bindings.flatten() {
        if binding["executable"] != true {
            continue;
        }
        let method = binding["method"].as_str().unwrap_or_default();
        let last = method
            .rsplit('.')
            .find(|part| !part.is_empty())
            .unwrap_or_default();
        let words = last.split(['-', '_']).filter(|part| !part.is_empty());
        let words = words.map(capital).collect::<Vec<_>>().join(" ");
        if !words.is_empty() && !can.contains(&words) {
            can.push(words);
        }
    }
    can
}

/// What opens in it: named contents, and the endings of files.
fn takes(row: &Value, entries: &[&Value], names: &HashMap<String, String>) -> Vec<String> {
    let mut takes = Vec::new();
    let mut add = |text: String| {
        if !text.is_empty() && !takes.contains(&text) {
            takes.push(text);
        }
    };
    for content in row["accepted_content"].as_array().into_iter().flatten() {
        let name = content["name"].as_str().unwrap_or_default();
        let title = content["title"].as_str().filter(|title| !title.is_empty());
        add(title
            .map(str::to_owned)
            .unwrap_or_else(|| names.get(name).cloned().unwrap_or_else(|| name.to_string())));
    }
    let mut endings: Vec<&str> = Vec::new();
    for entry in entries {
        for method in entry["interface"]["methods"]
            .as_array()
            .into_iter()
            .flatten()
        {
            let accepts = method["input_schema"]["accepts"].as_array();
            for accepted in accepts.into_iter().flatten() {
                if accepted["mode"] == "unsupported_family_diagnostic" {
                    continue;
                }
                let named = accepted["extensions"].as_array().into_iter().flatten();
                for ending in named.filter_map(Value::as_str) {
                    if !ending.is_empty() && !endings.contains(&ending) {
                        endings.push(ending);
                    }
                }
            }
        }
    }
    if !endings.is_empty() {
        add(format!("{} files", endings.join(", ")));
    }
    takes
}

/// Wallet owns the window of WalletConnect, so Home opens it through Wallet.
fn opens(row: &Value) -> Value {
    let name = row["name"].as_str().unwrap_or_default();
    if row["launchable"] != true {
        return Value::Null;
    }
    match (name, row["launch_target"].as_str()) {
        (_, None | Some("")) => Value::Null,
        ("wallet-walletconnect", _) => {
            json!({"app": WALLET_CAPSULE_ID, "start": {"connect": name}})
        }
        (_, Some(target)) => json!({"app": target, "start": {}}),
    }
}

/// Only what a person can open or get. An installed app stays on the list when
/// it cannot open, so it can be removed.
fn is_listed(row: &Value) -> bool {
    match row["source"].as_str() {
        Some("signed-model-catalog") => false,
        Some("installed-app") => true,
        _ => !opens(row).is_null() && row["role"] != "shell",
    }
}

/// What an installed app was allowed, and what its next version asks for.
struct Allowed {
    asks: Vec<String>,
    next: Option<(String, Vec<String>)>,
}

fn allowed(home: &FsPath) -> HashMap<(String, String), Allowed> {
    let apps = crate::app_install::list_installed_apps(home).unwrap_or_default();
    let words = |name: &str, asks: &[elastos_common::ManifestAsk]| {
        let all = crate::capability_summary::summarize_app_asks(name, asks).render();
        few(sentences(&all), "")
    };
    let rows = apps.into_iter().map(|app| {
        let next = app.pending_update.as_ref();
        let allowed = Allowed {
            asks: words(&app.app_name, &app.approved_asks),
            next: next.map(|next| (next.version.clone(), words(&app.app_name, &next.asks))),
        };
        ((app.publisher_did, app.app_name), allowed)
    });
    rows.collect()
}

#[path = "gateway_catalog_service/shown.rs"]
mod shown;
pub(super) use shown::*;

/// A launch of the Marketplace page for this person, as Home itself gives it.
pub(in crate::api) fn launch(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
) -> Result<String, Refusal> {
    let app = MARKETPLACE_CAPSULE_ID;
    issue_home_projection_launch_token_with_context(&state.data_dir, app, app, context)
        .map_err(|_| refused(Why::Denied, NOT_SIGNED_IN))
}

impl<'a> Asker<'a> {
    fn new(state: &'a GatewayState, context: &'a HomeLaunchTokenContext) -> Result<Self, Refusal> {
        Self::with(state, context, launch(state, context)?)
    }

    fn with(
        state: &'a GatewayState,
        context: &'a HomeLaunchTokenContext,
        launch: String,
    ) -> Result<Self, Refusal> {
        let token = HeaderValue::from_str(&launch).ok();
        let token = token.ok_or_else(|| refused(Why::Denied, NOT_SIGNED_IN))?;
        let mut headers = HeaderMap::new();
        headers.insert(
            axum::http::header::HOST,
            HeaderValue::from_static("localhost"),
        );
        headers.insert(axum::http::header::ORIGIN, HeaderValue::from_static("null"));
        headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        headers.insert("x-elastos-home-token", token);
        Ok(Self {
            state,
            context,
            headers,
        })
    }

    fn at(&self) -> (State<GatewayState>, HeaderMap) {
        (State(self.state.clone()), self.headers.clone())
    }

    async fn catalog(&self) -> Result<Value, Refusal> {
        let (state, headers) = self.at();
        heard(capsule_catalog(state, headers).await).await.ok(|_| {
            refused(
                Why::Unavailable,
                say!("server.apps_could_not_be_loaded_try_again"),
            )
        })
    }

    async fn installed(&self) -> Result<Value, Refusal> {
        let catalog = self.app_catalog().await?;
        let (state, headers) = self.at();
        let interfaces = heard(capsule_interfaces(state, headers).await).await;
        let home = self.state.data_dir.clone();
        let auth = home_launch_auth_data_dir(&self.state.data_dir);
        let owner = gateway_home_system::require_admin_principal(&auth, self.context).is_ok();
        let can_read_updates = owner
            || gateway_home_system::require_admin_signin_principal(&auth, self.context).is_ok();
        let person = self.context.principal_id().to_owned();
        let (allowed, notices) = tokio::task::spawn_blocking(move || {
            let notices = if can_read_updates {
                crate::app_update_news::for_person(&auth, &person).unwrap_or_else(|error| {
                    tracing::warn!("The news of new app versions cannot be read: {error:#}");
                    Vec::new()
                })
            } else {
                Vec::new()
            };
            (allowed(&home), notices)
        })
        .await
        .unwrap_or_default();
        let mut apps = installed_apps(&catalog, &interfaces.body, &allowed);
        show_updates(&mut apps, notices);
        Ok(json!({
            "apps": apps,
            "protected_items": catalog["policy"]["protected_content"] == true,
            "numbered_copies": catalog["policy"]["owned_copies"] == true,
            "owner": owner,
        }))
    }

    async fn market(&self) -> Result<Value, Refusal> {
        self.market_view(MarketView::Summary).await
    }

    /// The handler selects the requested data before the response size check.
    /// An unavailable list is different from an empty one.
    async fn market_view(&self, view: MarketView<'_>) -> Result<Value, Refusal> {
        let (state, headers) = self.at();
        let list = axum::http::Uri::from_static("/api/apps/marketplace/capsules");
        let reply = heard(capsules_for(state, headers, list, Bytes::new(), view).await).await;
        let known = reply.status.is_success() && reply.body["capsules"].is_array();
        match known {
            true => Ok(reply.body),
            false => Err(refused(Why::Unavailable, OFFERS_AWAY)),
        }
    }

    async fn published(&self, id: &str) -> Result<Vec<Value>, Refusal> {
        let mut market = self.market_view(MarketView::Offer(id)).await?;
        let rows = market["capsules"].as_array_mut();
        Ok(rows.map(std::mem::take).unwrap_or_default())
    }

    async fn offers(&self) -> Result<Value, Refusal> {
        let market = self.market().await?;
        let rows = market["capsules"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default();
        let told = rows.iter().map(|row| {
            let mut told = row["summary"].clone();
            told["needs"] = json!(needs(row, rows));
            told
        });
        // Other Homes repeat their offers only now and then. A Home without a
        // way to them waits for nothing.
        let looking = market["looking"] == true && market["other_homes"] != false;
        Ok(json!({
            "items": told.collect::<Vec<_>>(),
            "looking": looking,
            "services": goods::services(&market),
            "webspaces": goods::webspaces(&market),
        }))
    }

    async fn offered(&self, id: &str) -> Result<Value, Refusal> {
        let rows = self.published(id).await?;
        let row = rows.into_iter().find(|row| offer_id(row) == id);
        row.ok_or_else(|| refused(Why::NotFound, GONE_OFFER))
    }

    async fn to_market(&self, uri: &'static str, body: &Value) -> Reply {
        let (state, headers) = self.at();
        let uri = axum::http::Uri::from_static(uri);
        heard(capsules(state, headers, uri, Bytes::from(body.to_string())).await).await
    }

    /// Installs or updates one offered app, after the services that it uses and
    /// that are not here. The owner says yes to each of those in Inbox.
    async fn install(&self, id: &str) -> Result<Value, Refusal> {
        let rows = self.published(id).await?;
        let row = rows.iter().find(|row| offer_id(row) == id);
        let row = row.ok_or_else(|| refused(Why::NotFound, GONE_OFFER))?;
        let needs = row["needs"].as_array().into_iter().flatten();
        let mut asked: Vec<&str> = Vec::new();
        let failed = |mut failure: Refusal, asked: &[&str]| {
            if !asked.is_empty() {
                failure.text = format!(
                    say!("marketplace.message_the_request_for_asked_is_still_in_inbox"),
                    message = failure.text,
                    asked = asked.join(" and ")
                );
            }
            failure
        };
        for need in needs.filter(|need| need["here"] != true) {
            let word = need["word"].as_str().unwrap_or_default();
            let Some(offer) = offer_of_service(&rows, &need["service"]) else {
                let name = row["name"].as_str().unwrap_or("The app");
                let said = format!(
                    say!("server.name_needs_the_service_word_and_nobody_offers"),
                    name = name,
                    word = word
                );
                return Err(failed(refused(Why::Conflict, said), &asked));
            };
            if let Some(why) = offer["incompatible"].as_str() {
                let reason = refused(Why::Conflict, format!("{word}. {why}"));
                return Err(failed(reason, &asked));
            }
            let service = self
                .bring(&offer_id(offer))
                .await
                .map_err(|e| failed(e, &asked))?;
            if service["waiting"] == true {
                asked.push(word);
            }
        }
        let mut done = self.bring(id).await.map_err(|e| failed(e, &asked))?;
        if let Some(said) = done["said"].as_str().filter(|_| !asked.is_empty()) {
            done["said"] = json!(format!(
                say!("server.said_it_uses_the_service_asked_say_yes_to"),
                said = said,
                asked = asked.join(" and ")
            ));
        }
        Ok(done)
    }

    /// Ends when the offer is gone. A look that failed says nothing about it.
    async fn offer_ended(&self, id: &str) {
        loop {
            tokio::time::sleep(LOOK_AT_OFFER).await;
            if matches!(self.offered(id).await, Err(gone) if gone.kind == Why::NotFound) {
                return;
            }
        }
    }

    /// The owner's answer to Home's card for a publisher, as long as the offer
    /// that it is about is there.
    async fn publisher_approved(
        &self,
        id: &str,
        decision: gateway_home_publisher_trust::Decision<'_>,
    ) -> Result<(), Refusal> {
        let approved = tokio::select! {
            approved = decision.approved() => approved.unwrap_or(false),
            () = self.offer_ended(id) => return Err(refused(Why::NotFound, GONE_OFFER)),
        };
        match approved {
            true => Ok(()),
            false => Err(refused(Why::Denied, NOT_APPROVED)),
        }
    }

    /// One offer, from the press to the end. A new publisher needs the owner's
    /// yes with a passkey first: Home shows that card, this waits for its end
    /// and goes on by itself.
    async fn bring(&self, id: &str) -> Result<Value, Refusal> {
        let mut row = self.offered(id).await?;
        let name = row["name"].as_str().unwrap_or("The app").to_string();
        let did = row["publisher_did"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        let mut asked = false;
        loop {
            let decision = gateway_home_publisher_trust::decision(&self.state.data_dir, &did);
            let install = "/api/apps/marketplace/capsules/install";
            let reply = self.to_market(install, &row["announcement"]).await;
            if reply.status.is_success() {
                return Ok(install_result(&name, &reply.body));
            }
            match reply.code() {
                "app_update_pending" => {
                    let said = say!("server.this_version_asks_for_more_review_it_in_inbox");
                    return Ok(json!({"done": false, "review": true, "said": said}));
                }
                "publisher_trust_required" if !asked => {
                    asked = true;
                    self.publisher_approved(id, decision).await?;
                    // The offer may have been signed again in the meantime.
                    row = self.offered(id).await?;
                }
                "publisher_trust_required" => return Err(refused(Why::Denied, NOT_APPROVED)),
                _ => return Err(install_refusal(&reply)),
            }
        }
    }

    // A partial catalog still lists models, but says nothing about an
    // installation that Home could not read.
    async fn app_catalog(&self) -> Result<Value, Refusal> {
        let catalog = self.catalog().await?;
        if catalog["apps_unread"] == true || !catalog["capsules"].is_array() {
            return Err(refused(
                Why::Unavailable,
                say!("server.apps_could_not_be_loaded_try_again"),
            ));
        }
        Ok(catalog)
    }

    async fn installation(&self, id: &str) -> Result<Value, Refusal> {
        let catalog = self.app_catalog().await?;
        let rows = catalog["capsules"].as_array().into_iter().flatten();
        let mut rows = rows.filter(|row| row["source"] == "installed-app");
        let row = rows.find(|row| app_id(row) == id).cloned();
        row.ok_or_else(|| refused(Why::NotFound, GONE_APP))
    }

    async fn remove(&self, id: &str) -> Result<Value, Refusal> {
        let row = self.installation(id).await?;
        let body = json!({
            "publisher_did": row["publisher_did"],
            "app_name": row["name"],
            "install_number": row["install_number"],
        });
        let reply = self
            .to_market("/api/apps/marketplace/capsules/remove", &body)
            .await;
        let said = reply.body["message"].as_str().map(str::to_owned);
        if reply.status == StatusCode::FORBIDDEN {
            return Err(refused(Why::Denied, owner_only(&reply, OWNER_REMOVES)));
        }
        match reply.status.is_success() {
            true => Ok(
                json!({"said": said.unwrap_or_else(|| say!("server.the_app_is_removed").into())}),
            ),
            false => Err(refused(
                Why::Conflict,
                said.unwrap_or_else(|| NOT_REMOVED.into()),
            )),
        }
    }

    async fn shared_models(&self) -> Result<Value, Refusal> {
        let reply = self.provider("model", "offers_list", &json!({})).await;
        let away = || {
            refused(
                Why::Unavailable,
                say!("server.shared_models_could_not_be_loaded_try_again"),
            )
        };
        match reply {
            Ok(answer) => Ok(shared_models(&answer, now_ts())),
            Err(_) => Err(away()),
        }
    }

    /// `Ok` is what the operation brought, `Err` its whole refusal: what comes
    /// next can stand in it as data.
    async fn provider(&self, scheme: &str, operation: &str, body: &Value) -> Result<Value, Value> {
        let (state, headers) = self.at();
        let path = Path((scheme.to_string(), operation.to_string()));
        let body = Bytes::from(body.to_string());
        let reply = heard(gateway_provider_proxy(state, path, headers, body).await).await;
        if !reply.status.is_success() {
            // An app reads the code of a refusal, so there always is one.
            let none = json!({"code": "unavailable"});
            return Err(if reply.body.is_object() {
                reply.body
            } else {
                none
            });
        }
        if reply.body["status"] == "error" {
            let error = reply.body["error"].clone();
            return Err(if error.is_object() { error } else { reply.body });
        }
        match reply.body.get("data") {
            Some(data) => Ok(data.clone()),
            None => Ok(reply.body),
        }
    }

    async fn access(&self) -> Result<Value, Refusal> {
        let (state, headers) = self.at();
        let reply = gateway_web_access::marketplace_read(state, headers).await;
        let away = |_: &Reply| {
            refused(
                Why::Unavailable,
                say!("server.home_did_not_answer_try_again"),
            )
        };
        let answer = heard(reply).await.ok(away)?;
        Ok(json!({"needs": answer["needs"], "can_allow": answer["can_allow"] == true}))
    }

    async fn needed_hosts(&self) -> Result<Vec<String>, Refusal> {
        let access = self.access().await?;
        let needs = access["needs"].as_array().into_iter().flatten();
        let mut hosts: Vec<String> = Vec::new();
        for host in needs.filter_map(|need| need["host"].as_str()) {
            if !hosts.iter().any(|seen| seen == host) {
                hosts.push(host.into());
            }
        }
        match access["can_allow"] == true {
            true => Ok(hosts),
            false => Err(refused(
                Why::Denied,
                say!("server.an_owner_of_this_home_can_allow_this"),
            )),
        }
    }

    async fn allow_access(&self, proof: Option<&Proof<'_>>) -> Result<Value, Refusal> {
        let hosts = self.needed_hosts().await?;
        if hosts.is_empty() {
            return Ok(json!({}));
        }
        let Some(proof) = proof else {
            return Err(refused(Why::Denied, NOT_ALLOWED));
        };
        self.allow_hosts(&json!(hosts), proof).await
    }

    async fn allow_hosts(&self, hosts: &Value, proof: &Proof<'_>) -> Result<Value, Refusal> {
        let change = wanted(json!({"hosts": hosts, "step_up_token": proof.step_up_token}))?;
        let (state, headers) = self.at();
        let reply = gateway_web_access::marketplace_allow(state, headers, Json(change));
        let reply = heard(reply.await).await;
        reply
            .ok(|reply| access_refusal(reply.status))
            .map(|_| json!({}))
    }

    async fn channels(&self) -> Result<Value, Refusal> {
        let (state, headers) = self.at();
        let reply = heard(marketplace_channels(state, headers).await).await;
        let away = |_: &Reply| {
            refused(
                Why::Unavailable,
                say!("server.channels_could_not_be_loaded_try_again"),
            )
        };
        Ok(channels(&reply.ok(away)?))
    }

    async fn channel_access(&self, ids: Vec<String>) -> Result<Value, Refusal> {
        let request = wanted(json!({"channels": ids}))?;
        let (state, headers) = self.at();
        let reply = marketplace_channel_access(state, headers, Json(request)).await;
        let away = |_: &Reply| {
            refused(
                Why::Unavailable,
                say!("server.channels_could_not_be_checked"),
            )
        };
        let answer = heard(reply).await.ok(away)?;
        let rows = answer["channels"].as_array().into_iter().flatten();
        let rows = rows.map(|row| json!({"id": row["channel"], "state": row["state"]}));
        Ok(json!({"channels": rows.collect::<Vec<_>>()}))
    }

    /// `marked`: with what this person holds or bought.
    async fn items(&self, kept: bool, marked: bool) -> Result<Value, Refusal> {
        let reply = heard(market_items(self.state, kept, &self.headers, marked).await).await;
        let away = |_: &Reply| {
            refused(
                Why::Unavailable,
                say!("server.the_market_could_not_be_reached_try_again"),
            )
        };
        let answer = reply.ok(away)?;
        let items = answer["items"].as_array().cloned().unwrap_or_default();
        // An app has no clock of the day, and a new item waits for a time of it.
        let state = outside_state(&answer);
        let age = answer["ageSecs"].as_u64().unwrap_or_default();
        let wait = answer["finalityLagSecs"].as_u64().unwrap_or_default();
        Ok(json!({"state": state, "items": items, "at": now_ts(), "age": age, "wait": wait}))
    }

    async fn mine(&self) -> Result<Value, Refusal> {
        let listed = self
            .provider("object", "list_runtime_custody", &json!({}))
            .await;
        let mut mine = listed.map_err(|_| {
            refused(
                Why::Unavailable,
                say!("server.your_items_could_not_be_loaded_try_again"),
            )
        })?;
        let (home, person) = (&self.state.data_dir, self.context.principal_id());
        let (bought, cut) = market_purchases_without_a_copy(home, person, &mine["listings"]);
        mine["bought"] = json!(bought);
        mine["truncated"] = json!(cut || mine["truncated"] == true);
        Ok(mine)
    }

    /// The page's request answers a look that failed with no coins and says so
    /// beside them. An app gets a refusal, and keeps the coins it knows.
    async fn prices(&self) -> Result<Value, Refusal> {
        let (state, headers) = self.at();
        let reply = heard(marketplace_pay_tokens(state, headers).await).await;
        let known = reply.status.is_success() && reply.body["unavailable"] != true;
        let coins = reply.body["payTokens"].as_array().filter(|_| known);
        let coins = coins.ok_or_else(|| refused(Why::Unavailable, COINS_AWAY))?;
        Ok(json!({"coins": coins}))
    }

    /// One item with its offers. Why there is none is data for the app: an
    /// item can be waiting for the chain, or be one that only imports.
    async fn item(&self, params: Value) -> Value {
        let (state, headers) = self.at();
        let request = serde_json::from_value(params).map(Json);
        let request = match request {
            Ok(request) => request,
            Err(_) => return json!({"code": "invalid_start"}),
        };
        let mut reply = heard(marketplace_listing(state, headers, Ok(request)).await).await;
        if !reply.status.is_success() {
            let ready_at = reply.body["ready_at"].clone();
            let code = if reply.code().is_empty() {
                "unavailable"
            } else {
                reply.code()
            };
            return json!({"code": code, "ready_at": ready_at});
        }
        if reply.body["legacy_listing"] == true {
            return json!({"code": "legacy_listing"});
        }
        let picture = cover(&reply.body["asset"]["cover_cid"]);
        reply.body["asset"]["picture"] = picture;
        json!({"listing": reply.body})
    }

    async fn facts(&self, ids: Vec<String>) -> Result<Value, Refusal> {
        use futures_util::StreamExt;
        if ids.len() > FACTS_AT_ONCE {
            let said = format!(
                say!("server.home_reads_at_most_facts_at_once_titles_at"),
                FACTS_AT_ONCE = FACTS_AT_ONCE
            );
            return Err(refused(Why::Invalid, said));
        }
        let read = |id: String| async move {
            if !is_valid_cid(&id) {
                return None;
            }
            let (state, headers) = self.at();
            let path = Path((id.clone(), "metadata.json".to_string()));
            let reply = heard(serve_cid_file(state, headers, path).await).await;
            reply
                .status
                .is_success()
                .then(|| facts_of(&id, &reply.body))
                .flatten()
        };
        let facts = futures_util::stream::iter(ids.into_iter().map(read));
        let facts = facts
            .buffered(FACTS_READ_TOGETHER)
            .collect::<Vec<_>>()
            .await;
        Ok(json!({"facts": facts.into_iter().flatten().collect::<Vec<_>>()}))
    }

    /// An operation of protected items. Its refusal carries the next step as
    /// data, so the app gets it whole.
    async fn on_item(&self, operation: &str, body: &Value) -> Value {
        match self.provider("object", operation, body).await {
            Ok(done) => json!({"done": done}),
            Err(answer) => json!({"refused": answer}),
        }
    }

    async fn buy(&self, params: Value) -> Value {
        // An item this Home holds is bought by its own name, one of the market
        // by the seller and the terms that the person saw.
        let held = params.get("mint_id").is_some();
        self.on_item(if held { "buy" } else { "buy_offer" }, &params)
            .await
    }
}

/// The owner's yes to the addresses that stood in a question of "allow-access",
/// whatever Home needs besides them by now.
pub(in crate::api) async fn allow_shown(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
    shown: &Value,
    proof: &Proof<'_>,
) -> Result<Value, Refusal> {
    let asker = Asker::with(state, context, proof.launch.into())?;
    on_heap(|| asker.allow_hosts(&shown["hosts"], proof)).await
}

/// `items` for an app that is not Marketplace. It is read anew: the list that Home
/// keeps, and its age, tell when the person looked at the market.
pub(in crate::api) async fn items_for_any_app(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
    params: Value,
) -> Result<Value, Refusal> {
    let Nothing {} = wanted(params)?;
    let ask = Asker::new(state, context)?;
    on_heap(|| ask.items(false, false)).await
}

/// Home's answer to one call, for the person who opened the app.
pub(in crate::api) async fn answer(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
    operation: &str,
    params: Value,
    proof: Option<&Proof<'_>>,
) -> Result<Value, Refusal> {
    let asker = match proof {
        Some(proof) => Asker::with(state, context, proof.launch.into())?,
        None => Asker::new(state, context)?,
    };
    let ask = &asker;
    // Each operation asks other places in turn, and starts on the heap: all together would fill the stack of a thread.
    match operation {
        "installed" => {
            let Nothing {} = wanted(params)?;
            // Read first, so a change meanwhile is told as one.
            let lists = gateway_marketplace_capsules::version(state).await;
            let mut told = on_heap(|| ask.installed()).await?;
            told["lists"] = json!(lists);
            Ok(told)
        }
        "offers" => {
            let Nothing {} = wanted(params)?;
            let lists = gateway_marketplace_capsules::version(state).await;
            let mut told = on_heap(|| ask.offers()).await?;
            told["lists"] = json!(lists);
            Ok(told)
        }
        "models" => {
            let Nothing {} = wanted(params)?;
            models(&on_heap(|| ask.catalog()).await?)
        }
        "model" => {
            let ById { id } = wanted(params)?;
            on_heap(|| ask.model(&id)).await
        }
        "shared-models" => {
            let Nothing {} = wanted(params)?;
            on_heap(|| ask.shared_models()).await
        }
        "get-model" => {
            let ById { id } = wanted(params)?;
            on_heap(|| ask.on_model(&id, "use", json!({"cid": id}))).await
        }
        "stop-model" => {
            let ById { id } = wanted(params)?;
            on_heap(|| ask.stop_model(&id)).await
        }
        "keep-model" => {
            let Keep { id, keep } = wanted(params)?;
            on_heap(|| ask.on_model(&id, "retention", json!({"cid": id, "keep": keep}))).await
        }
        "access" => {
            let Nothing {} = wanted(params)?;
            on_heap(|| ask.access()).await
        }
        "allow-access" => {
            let Nothing {} = wanted(params)?;
            on_heap(|| ask.allow_access(proof)).await
        }
        "channels" => {
            let Nothing {} = wanted(params)?;
            on_heap(|| ask.channels()).await
        }
        "channel-access" => {
            let ByIds { ids } = wanted(params)?;
            on_heap(|| ask.channel_access(ids)).await
        }
        "items" => {
            let Items { kept } = wanted(params)?;
            on_heap(|| ask.items(kept, true)).await
        }
        "mine" => {
            let Nothing {} = wanted(params)?;
            on_heap(|| ask.mine()).await
        }
        "prices" => {
            let Nothing {} = wanted(params)?;
            on_heap(|| ask.prices()).await
        }
        "item" => {
            let mut item = on_heap(|| ask.item(params)).await;
            item["at"] = json!(now_ts());
            Ok(item)
        }
        "facts" => {
            let ByIds { ids } = wanted(params)?;
            on_heap(|| ask.facts(ids)).await
        }
        "add-item" => {
            let AddItem { link } = wanted(params)?;
            let named = json!({"listing_uri": link});
            Ok(on_heap(|| ask.on_item("import_runtime_custody", &named)).await)
        }
        "buy" => Ok(on_heap(|| ask.buy(params)).await),
        "copy" => Ok(on_heap(|| ask.on_item("download_owned_copy", &params)).await),
        "install" => {
            // The person said yes, and says it about a new publisher next. What
            // they agreed to is done even when the app is closed meanwhile.
            let ById { id } = wanted(params)?;
            let (state, context) = (state.clone(), context.clone());
            let work = async move { Asker::new(&state, &context)?.install(&id).await };
            let done = tokio::spawn(work).await;
            done.unwrap_or_else(|_| Err(refused(Why::Unavailable, NOT_INSTALLED)))
        }
        "remove" => {
            let ById { id } = wanted(params)?;
            on_heap(|| ask.remove(&id)).await
        }
        "ask-publisher" => {
            let ById { id } = wanted(params)?;
            on_heap(|| ask.ask_publisher(&id)).await
        }
        "passes" | "paid-apps" | "sell-pass" | "pass-channels" => {
            let (state, headers) = ask.at();
            let response = match operation {
                "paid-apps" => {
                    wanted::<gateway_marketplace_pass::SwitchRequest>(params.clone())?;
                    on_heap(|| paid_apps(state, headers, Bytes::from(params.to_string()))).await
                }
                "sell-pass" => {
                    wanted::<gateway_marketplace_pass::SellRequest>(params.clone())?;
                    on_heap(|| sell_pass(state, headers, Bytes::from(params.to_string()))).await
                }
                _ => {
                    let Nothing {} = wanted(params)?;
                    if operation == "passes" {
                        on_heap(|| passes_on_sale(state, headers)).await
                    } else {
                        on_heap(|| pass_channels(state, headers)).await
                    }
                }
            };
            let mut reply = heard(response).await;
            if reply.status == StatusCode::FORBIDDEN {
                let said = owner_only(
                    &reply,
                    say!("marketplace.only_the_owner_of_this_home_can_do_this"),
                );
                return Ok(json!({"state":"refused","code":"not_owner","message":said}));
            }
            if reply.body["state"] == "refused" {
                return Ok(reply.body);
            }
            // The screen needs the terms and item, not the wallet address.
            if let Some(rows) = reply.body.get_mut("passes").and_then(Value::as_array_mut) {
                for row in rows {
                    if let Some(fields) = row.as_object_mut() {
                        fields.remove("address");
                    }
                }
            }
            if operation == "sell-pass" && reply.body["state"] == "on_sale" {
                return Ok(json!({"state":"on_sale"}));
            }
            reply.ok(|_| {
                refused(
                    Why::Unavailable,
                    say!("marketplace.home_did_not_answer_try_again"),
                )
            })
        }
        "pass" => {
            let ById { id } = wanted(params)?;
            on_heap(|| ask.pass(&id)).await
        }
        "buy-pass" => {
            let bought = wanted(params)?;
            on_heap(|| ask.buy_pass(bought)).await
        }
        "replace-fee" => on_heap(|| ask.replace_fee(params)).await,
        "connect-pool" => {
            let Nothing {} = wanted(params)?;
            on_heap(|| ask.connect_pool(proof)).await
        }
        "remove-service" => {
            let named = wanted(params)?;
            on_heap(|| ask.remove_service(named)).await
        }
        "remove-webspace" => {
            let named = wanted(params)?;
            on_heap(|| ask.remove_webspace(named)).await
        }
        "copies" => {
            let Nothing {} = wanted(params)?;
            on_heap(|| ask.copies(None)).await
        }
        "copy-step" => on_heap(|| ask.copies(Some(params))).await,
        _ => {
            let said = format!("catalog has no operation named {operation}");
            Err(refused(Why::NotFound, said))
        }
    }
}

fn install_question(row: &Value, offers: &[Value]) -> Question {
    let field = |name: &str| row[name].as_str().unwrap_or_default();
    let update = row["install_state"] == "update";
    let yes = if update { "Update" } else { "Install" };
    let key = field("publisher_fingerprint");
    let trusted = field("trust_state") == "trusted";
    let who = match trusted {
        true => format!("You approved its publisher. Key: {key}"),
        false => format!(
            say!("server.a_new_publisher_made_it_key_key_home_asks_you"),
            key = key
        ),
    };
    let mut says = vec![who, "What it asks for:".to_string()];
    says.extend(sentences(field("human_asks")));
    let missing = needs(row, offers).into_iter();
    let missing: Vec<_> = missing.filter(|need| need["here"] != true).collect();
    if !missing.is_empty() {
        says.push("Services that come with it:".into());
        says.extend(missing.iter().map(|need| {
            let text = |name: &str| need[name].as_str().unwrap_or_default().to_string();
            format!(
                say!("server.word_from_the_publisher_with_the_key_key_home"),
                word = text("word"),
                key = text("key")
            )
        }));
    }
    Question {
        title: format!("{yes} “{}” {}?", field("name"), field("version")),
        says,
        yes: yes.into(),
        danger: false,
        passkey: None,
    }
}

/// What Home asks before an operation of the kind "Home asks", from what is
/// true now and not from what the app says.
pub(in crate::api) async fn question(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
    operation: &str,
    params: Value,
) -> Result<Question, Refusal> {
    let ask = Asker::new(state, context)?;
    match operation {
        "install" => {
            let ById { id } = wanted(params)?;
            let rows = ask.published(&id).await?;
            let row = rows.iter().find(|row| offer_id(row) == id);
            let row = row.ok_or_else(|| refused(Why::NotFound, GONE_OFFER))?;
            Ok(install_question(row, &rows))
        }
        "connect-pool" => {
            let Nothing {} = wanted(params)?;
            ask.pool_question()
        }
        "remove-service" => ask.service_question(wanted(params)?).await,
        "remove-webspace" => ask.webspace_question(wanted(params)?).await,
        "remove" => {
            let row = ask.installation(&wanted::<ById>(params)?.id).await?;
            Ok(Question {
                title: format!(say!("server.remove_row"), row = title(&row)),
                says: vec![say!("server.its_windows_close_your_saved_data_stays_on").into()],
                yes: "Remove".into(),
                danger: true,
                passkey: None,
            })
        }
        "allow-access" => {
            let Nothing {} = wanted(params)?;
            let hosts = ask.needed_hosts().await?;
            let intent = json!({"hosts": hosts});
            Ok(Question {
                title: say!("server.allow_these_addresses").into(),
                says: hosts,
                yes: "Allow".into(),
                danger: false,
                passkey: Some((gateway_web_access::OPERATION, intent)),
            })
        }
        _ => {
            let said = format!("catalog asks nothing for {operation}");
            Err(refused(Why::NotFound, said))
        }
    }
}

pub(super) fn screenshot_ref(image: &str) -> String {
    format!(
        "catalog/screenshot/{}",
        hex::encode(Sha256::digest(image.as_bytes()))
    )
}

/// The bytes of a picture that an answer named, and their kind.
pub(in crate::api) async fn picture(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
    name: &str,
) -> Result<Vec<u8>, Refusal> {
    let none = || refused(Why::NotFound, say!("server.home_has_no_such_picture"));
    let ask = Asker::new(state, context)?;
    let (state, headers) = ask.at();
    if name.starts_with("catalog/screenshot/") {
        let market = ask.market_view(MarketView::Picture(name)).await?;
        return market["picture"]
            .as_str()
            .filter(|image| screenshot_ref(image) == name)
            .and_then(crate::marketplace_capsule_discovery::screenshot)
            .ok_or_else(none);
    }
    let response = if let Some(cid) = name.strip_prefix("catalog/cover/") {
        serve_ipfs_cid_root(state, headers, Path(cid.to_string())).await
    } else {
        let app = name.strip_prefix("catalog/icon/").ok_or_else(none)?;
        let catalog = ask.catalog().await?;
        let rows = catalog["capsules"].as_array().into_iter().flatten();
        let row = rows
            .into_iter()
            .find(|row| row["name"] == app)
            .ok_or_else(none)?;
        let icons = row["icon"].as_array().into_iter().flatten();
        let size = |icon: &&Value| icon["size"].as_u64().unwrap_or_default().abs_diff(128);
        let route = icons
            .min_by_key(size)
            .and_then(|icon| icon["route"].as_str());
        let path = route.and_then(|route| route.strip_prefix(&format!("/apps/{app}/")));
        let path = Path((app.to_string(), path.ok_or_else(none)?.to_string()));
        let asset = crate::api::browser_capsules::serve_browser_app_asset;
        asset(state, headers, path, RawQuery(None)).await
    };
    if !response.status().is_success() {
        return Err(none());
    }
    let limit = 8 * 1024 * 1024;
    let bytes = axum::body::to_bytes(response.into_body(), limit).await;
    bytes.map(|bytes| bytes.to_vec()).map_err(|_| none())
}

#[path = "gateway_catalog_service/model.rs"]
mod model;

#[cfg(test)]
#[path = "gateway_catalog_service/tests.rs"]
mod tests;

#[test]
fn method_examples_catalog() {
    use crate::api::method_examples::check;
    check("marketplace/sealed", "capsules.browse", |v| {
        wanted::<Nothing>(v).is_ok()
    });
    check("marketplace/sealed", "capsule.install", |v| {
        wanted::<ById>(v).is_ok()
    });
}
