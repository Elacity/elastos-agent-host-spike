//! The Marketplace's view of on-chain state: the channels that publish
//! protected items, and what this Home's account already holds on them.
//!
//! The channel list is read from the index described in
//! `gateway_onchain_directory`; what the account holds is read from the chain
//! itself, because it decides what a card offers. Neither is authority: the
//! index says which channels exist, the chain decides every access and every
//! payment when it happens, and a Home that cannot reach the index loses a
//! view and no capability at all.
//!
//! The account is resolved inside the Runtime from the launch context's wallet
//! authority and is never returned to the page. A capsule that never had to
//! learn this Home's address should not learn it to decide which button to
//! draw.

use super::*;
use elastos_runtime::provider::dispatch::DispatchFence;
use tokio::time::Instant;

static MARKET_CHANNELS_CACHE: OnceLock<tokio::sync::Mutex<Option<MarketChannelsCache>>> =
    OnceLock::new();

struct MarketChannelsCache {
    data_dir: PathBuf,
    read: DirectoryRead,
    channels: Vec<MarketChannelEntry>,
}

impl MarketChannelsCache {
    fn is_recent_for(&self, data_dir: &FsPath, now: u64) -> bool {
        self.data_dir == data_dir && self.read.is_recent(now)
    }
}

/// When a list of the directory was asked for. The clock can be put back, and
/// the time that a Home counts itself stands still while the computer sleeps:
/// a list is recent only by both.
#[derive(Clone, Copy)]
pub(in crate::api::gateway) struct DirectoryRead {
    pub(in crate::api::gateway) as_of: u64,
    pub(in crate::api::gateway) at: std::time::Instant,
}

impl DirectoryRead {
    pub(in crate::api::gateway) fn now(as_of: u64) -> Self {
        let at = std::time::Instant::now();
        Self { as_of, at }
    }

    /// The longer of the two, for a page that counts on from here.
    fn age_secs(&self, now: u64) -> u64 {
        now.saturating_sub(self.as_of)
            .max(self.at.elapsed().as_secs())
    }

    pub(in crate::api::gateway) fn is_recent(&self, now: u64) -> bool {
        self.at.elapsed().as_secs() <= MARKETPLACE_DIRECTORY_CACHE_TTL_SECS
            && now
                .checked_sub(self.as_of)
                .is_some_and(|age| age <= MARKETPLACE_DIRECTORY_CACHE_TTL_SECS)
    }
}

/// The market's items as they were read last. The index needs about 6 s for
/// them, and Explore is empty that long. So a page that only opens again gets
/// these, up to the age of the channels beside them.
/// Kept by this Home's folder, the index and the coins that priced them.
type KeptMarketCatalogs =
    BTreeMap<(PathBuf, String, Vec<(String, u8)>), (DirectoryRead, Vec<MarketCatalogItem>)>;

static MARKET_CATALOGS: std::sync::Mutex<KeptMarketCatalogs> =
    std::sync::Mutex::new(BTreeMap::new());

/// The Marketplace's view of the shared read-only public directory grant.
pub(in crate::api::gateway) const MARKET_DIRECTORY: OnchainDirectory = OnchainDirectory {
    capsule_id: MARKETPLACE_CAPSULE_ID,
    subject: "market directory",
    request_id: MARKETPLACE_DIRECTORY_HTTP_REQUEST_ID,
    approve_action_id: MARKETPLACE_DIRECTORY_HTTP_APPROVE_ACTION_ID,
    deny_action_prefix: MARKETPLACE_DIRECTORY_HTTP_DENY_ACTION_PREFIX,
    deny_action_suffix: "onchain-graphql",
    source_env: MARKETPLACE_DIRECTORY_SOURCE_ENV,
    approved_env: MARKETPLACE_DIRECTORY_HTTP_APPROVED_ENV,
    policy_schema: PUBLIC_DIRECTORY_POLICY_SCHEMA,
    policy_root: PUBLIC_DIRECTORY_POLICY_ROOT,
    policy_file: PUBLIC_DIRECTORY_POLICY_FILE,
    legacy_policies: &[
        LegacyOnchainDirectoryPolicy {
            schema: MARKETPLACE_DIRECTORY_LEGACY_POLICY_SCHEMA,
            root: MARKETPLACE_DIRECTORY_LEGACY_POLICY_ROOT,
            file: MARKETPLACE_DIRECTORY_LEGACY_POLICY_FILE,
        },
        LegacyOnchainDirectoryPolicy {
            schema: CREATOR_CHANNELS_LEGACY_POLICY_SCHEMA,
            root: CREATOR_CHANNELS_LEGACY_POLICY_ROOT,
            file: CREATOR_CHANNELS_LEGACY_POLICY_FILE,
        },
    ],
    audit_prefix: "marketplace.market_directory",
    request_title: say!("server.marketplace_requests_the_channel_list"),
    request_body: say!("server.marketplace_asks_to_fetch_the_list_of"),
    user_agent: "ElastOS-Marketplace/0.1",
};

/// `GET /api/apps/marketplace/channels` -- the Shops surface.
pub(in crate::api::gateway) async fn marketplace_channels(
    State(state): State<GatewayState>,
    headers: HeaderMap,
) -> Response {
    if !crate::protected_content_runtime::protected_content_enabled(&state.data_dir) {
        return super::gateway_custody::custody_refusal_response("protected_content_off", None);
    }
    let context = match require_home_launch_token_for_any_context(
        &state.data_dir,
        &headers,
        &[MARKETPLACE_CAPSULE_ID, SYSTEM_CAPSULE_ID],
    ) {
        Ok(context) => context,
        Err(err) => return system_error_response(err),
    };
    match market_channels_response(&state.data_dir, Some(&context)).await {
        Ok(response) => {
            // Asking is what raises the approval, so a Home whose owner never
            // opened Shops is never asked about it.
            if response.needs_approval {
                let _ = MARKET_DIRECTORY.upsert_request(&state.data_dir, &context, now_ts());
            }
            Json(response).into_response()
        }
        Err(err) => system_error_response(err),
    }
}

/// A list that Home keeps for some minutes is shown only while it might be read
/// again: the person's yes and the owner's web access list are asked each time,
/// so a right that ended ends at once.
async fn may_read_market_channels(data_dir: &FsPath) -> bool {
    let endpoint = MARKET_DIRECTORY.endpoint();
    let allowed = owner_web_access(data_dir, &endpoint, async { Ok(()) });
    MARKET_DIRECTORY.validate_source(data_dir).is_ok() && allowed.await.is_ok()
}

pub(in crate::api::gateway) async fn market_channels_response(
    data_dir: &FsPath,
    context: Option<&HomeLaunchTokenContext>,
) -> anyhow::Result<MarketChannelsResponse> {
    let now = now_ts();
    let cache = MARKET_CHANNELS_CACHE.get_or_init(|| tokio::sync::Mutex::new(None));
    if may_read_market_channels(data_dir).await {
        let guard = cache.lock().await;
        if let Some(current) = guard.as_ref() {
            if current.is_recent_for(data_dir, now) {
                return Ok(MarketChannelsResponse {
                    as_of: current.read.as_of,
                    stale: false,
                    unavailable: false,
                    needs_approval: false,
                    channels: current.channels.clone(),
                    note: None,
                });
            }
        }
    }

    let read = DirectoryRead::now(now);
    let fetch_request_id = format!("{MARKETPLACE_DIRECTORY_HTTP_REQUEST_ID}:channels:{now}");
    if let Some(context) = context {
        let _ = MARKET_DIRECTORY.append_fetch_audit(
            data_dir,
            context,
            &fetch_request_id,
            "requested",
            "Marketplace requested approved external HTTP channel-directory fetch",
        );
    }
    match fetch_market_channels(data_dir).await {
        Ok(channels) => {
            if let Some(context) = context {
                let _ = MARKET_DIRECTORY.append_fetch_audit(
                    data_dir,
                    context,
                    &fetch_request_id,
                    "completed",
                    "Marketplace completed approved external HTTP channel-directory fetch",
                );
            }
            let mut guard = cache.lock().await;
            *guard = Some(MarketChannelsCache {
                data_dir: data_dir.to_path_buf(),
                read,
                channels: channels.clone(),
            });
            Ok(MarketChannelsResponse {
                as_of: now,
                stale: false,
                unavailable: false,
                needs_approval: false,
                channels,
                note: None,
            })
        }
        Err(err) => {
            let note = err.to_string();
            tracing::warn!(error = %format!("{err:#}"), "marketplace channels fetch failed");
            if let Some(context) = context {
                let _ = MARKET_DIRECTORY.append_fetch_audit(
                    data_dir,
                    context,
                    &fetch_request_id,
                    "failed",
                    &note,
                );
            }
            // A directory that cannot be read is a surface with nothing on it
            // and a reason, never an error that stops the app.
            let needs_approval = MARKET_DIRECTORY.note_should_request_approval(&note);
            Ok(MarketChannelsResponse {
                as_of: now,
                stale: false,
                unavailable: true,
                needs_approval,
                channels: Vec::new(),
                note: Some(note),
            })
        }
    }
}

/// `POST /api/apps/marketplace/channel-access` -- which Shops cards should
/// offer a subscription.
///
/// A second call rather than part of the channel list, because the list comes
/// from one HTTP request and this is two chain reads per channel across
/// several sources. Folding them together would make a directory of fifty
/// channels wait on two hundred RPC calls before a single card appeared.
///
/// The page sends the channels it is showing and learns their state. It does
/// not send, and never learns, the account those states are about.
pub(in crate::api::gateway) async fn marketplace_channel_access(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Json(request): Json<MarketChannelAccessRequest>,
) -> Response {
    if !crate::protected_content_runtime::protected_content_enabled(&state.data_dir) {
        return super::gateway_custody::custody_refusal_response("protected_content_off", None);
    }
    if let Err(err) = require_home_launch_token_for_any_context(
        &state.data_dir,
        &headers,
        &[MARKETPLACE_CAPSULE_ID, SYSTEM_CAPSULE_ID],
    ) {
        return system_error_response(err);
    }
    let authority = match require_app_runtime_wallet_authority(
        &state.data_dir,
        &headers,
        &[MARKETPLACE_CAPSULE_ID, SYSTEM_CAPSULE_ID],
    ) {
        Ok(authority) => authority,
        Err(err) => return system_error_response(err),
    };
    if request.channels.len() > MARKET_CHANNEL_ACCESS_MAX {
        return Json(serde_json::json!({
            "channels": [],
            "unavailable": true,
            "note": "too many channels in one request",
        }))
        .into_response();
    }
    let channels: Vec<String> = request
        .channels
        .iter()
        .map(|channel| channel.trim().to_ascii_lowercase())
        .filter(|channel| is_evm_address_lowercase(channel))
        .collect();
    match runtime_custody_channel_access(&state, &authority, &channels).await {
        Ok(states) => Json(serde_json::json!({
            "channels": states
                .into_iter()
                .map(|(channel, state)| serde_json::json!({ "channel": channel, "state": state }))
                .collect::<Vec<_>>(),
            "unavailable": false,
        }))
        .into_response(),
        Err(error) => {
            // Not an error the surface stops for. Every card simply does not
            // know yet, which is a state it already renders.
            tracing::debug!(%error, "marketplace channel access unavailable");
            Json(serde_json::json!({
                "channels": [],
                "unavailable": true,
            }))
            .into_response()
        }
    }
}

/// One page of Shops. Larger than this is a caller asking for more than the
/// surface shows.
const MARKET_CHANNEL_ACCESS_MAX: usize = 64;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::api::gateway) struct MarketChannelAccessRequest {
    #[serde(default)]
    pub channels: Vec<String>,
}

/// `GET /api/apps/marketplace/pay-tokens` -- what a price is denominated in.
///
/// A listing carries a price as a uint256 and the address it is priced in.
/// Neither says how many decimals that token has or what it is called, so a
/// shelf showing "100000" is showing a number nobody can read.
///
/// The allow-list is local configuration -- the same one a mint is priced
/// against -- so this answers whether or not any external service is
/// reachable, and a token missing from it is shown in base units rather than
/// guessed at.
pub(in crate::api::gateway) async fn marketplace_pay_tokens(
    State(state): State<GatewayState>,
    headers: HeaderMap,
) -> Response {
    if !crate::protected_content_runtime::protected_content_enabled(&state.data_dir) {
        return super::gateway_custody::custody_refusal_response("protected_content_off", None);
    }
    if let Err(err) = require_home_launch_token_for_any_context(
        &state.data_dir,
        &headers,
        &[
            MARKETPLACE_CAPSULE_ID,
            LIBRARY_CAPSULE_ID,
            SYSTEM_CAPSULE_ID,
        ],
    ) {
        return system_error_response(err);
    }
    match runtime_custody_pay_token_table(&state).await {
        Ok(tokens) => Json(serde_json::json!({ "payTokens": tokens })).into_response(),
        Err(error) => {
            // A shelf without this shows base units, which is honest and
            // useless rather than wrong.
            tracing::debug!(%error, "marketplace pay tokens unavailable");
            Json(serde_json::json!({ "payTokens": [], "unavailable": true })).into_response()
        }
    }
}

/// The purchase check gets its own fresh read, independent of the Buy sheet.
pub(in crate::api::gateway) async fn read_market_pay_token_balance(
    state: &GatewayState,
    network: &str,
    pay_token: &str,
    address: &str,
) -> Result<String, (StatusCode, String)> {
    let deadline = Instant::now() + Duration::from_secs(3);
    market_pay_token_balance_until(state, network, pay_token, address, deadline).await
}

/// Native coin for the zero address, otherwise ERC-20 `balanceOf`, in base
/// units as a canonical hex quantity. The chain decides every payment.
async fn market_pay_token_balance_until(
    state: &GatewayState,
    network: &str,
    pay_token: &str,
    address: &str,
    deadline: Instant,
) -> Result<String, (StatusCode, String)> {
    let (request, field) = if pay_token.eq_ignore_ascii_case(RUNTIME_CUSTODY_NATIVE_PAY_TOKEN) {
        let request = serde_json::json!({
            "op": "balance", "network": network, "address": address, "block": "latest",
        });
        (request, "balance_hex")
    } else {
        let holder = address.trim_start_matches("0x").to_ascii_lowercase();
        let request = serde_json::json!({
            "op": "contract_call", "network": network, "to": pay_token,
            "data": format!("0x70a08231{holder:0>64}"), "block": "latest",
        });
        (request, "result")
    };
    // Stop queued provider writes as well as the wait for a reply.
    let fence = DispatchFence::current()
        .unwrap_or_else(|| DispatchFence::new(|| Ok(())))
        .with_deadline(deadline);
    let read = fence.scope(wallet_chain_provider_data(state, request));
    let data = tokio::time::timeout_at(deadline, read)
        .await
        .map_err(|_| {
            (
                StatusCode::SERVICE_UNAVAILABLE,
                "balance read timed out".to_string(),
            )
        })??;
    data.get(field)
        .and_then(serde_json::Value::as_str)
        .and_then(market_hex_quantity_digits)
        .map(|digits| format!("0x{}", if digits.is_empty() { "0" } else { &digits }))
        .ok_or_else(|| {
            let message = format!("chain provider balance answer has no {field}");
            (StatusCode::SERVICE_UNAVAILABLE, message)
        })
}

/// The buyer's holding of each distinct pay token `pay_tokens` names, for the
/// Buy sheet; the account itself never leaves Runtime. A token whose balance
/// cannot be read is left out, and the sheet then shows nothing for it.
pub(in crate::api::gateway) async fn market_buyer_pay_token_balances<'a>(
    state: &GatewayState,
    network: &str,
    address: &str,
    pay_tokens: impl Iterator<Item = &'a str>,
    listing_deadline: Instant,
) -> Vec<serde_json::Value> {
    use futures_util::StreamExt;

    // Leave room for the listing response even if every balance read stalls.
    let deadline = Instant::now() + Duration::from_secs(1);
    if deadline + Duration::from_millis(100) > listing_deadline {
        return Vec::new();
    }
    let mut tokens: Vec<String> = pay_tokens.map(str::to_ascii_lowercase).collect();
    tokens.sort();
    tokens.dedup();
    let mut reads = futures_util::stream::iter(tokens)
        .take_while(|_| std::future::ready(Instant::now() < deadline))
        .map(|token| async move {
            let read =
                market_pay_token_balance_until(state, network, &token, address, deadline).await;
            (token, read)
        })
        .buffer_unordered(4);
    let mut balances = BTreeMap::new();
    while let Some((token, read)) = reads.next().await {
        match read {
            Ok(balance) => {
                balances.insert(token, balance);
            }
            Err(error) => {
                tracing::debug!(?error, %token, "market listing: buyer balance unread");
            }
        }
    }
    balances
        .into_iter()
        .map(|(token, balance)| serde_json::json!({ "pay_token": token, "balance": balance }))
        .collect()
}

/// `held < price`, both hex quantities; `None` when either is not one.
pub(in crate::api::gateway) fn market_balance_below_price(held: &str, price: &str) -> Option<bool> {
    let (held, price) = (
        market_hex_quantity_digits(held)?,
        market_hex_quantity_digits(price)?,
    );
    Some((held.len(), held.as_str()) < (price.len(), price.as_str()))
}

/// The significant hex digits of a `0x` quantity, lowercase ("" for zero).
fn market_hex_quantity_digits(value: &str) -> Option<String> {
    let digits = value.strip_prefix("0x")?;
    if digits.is_empty() || digits.len() > 64 || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    Some(digits.trim_start_matches('0').to_ascii_lowercase())
}

/// `GET /api/apps/marketplace/items` -- what anyone has minted.
///
/// Explore shows the market rather than this Home's own shelf, so the items
/// come from the index. What this Home already holds is merged over them by
/// the capsule, which knows its own listings: the index says what exists, and
/// Runtime says what this person may do about it.
///
/// `?kept=1` is a page that opens, or shows what the person holds now: a list
/// of the last five minutes will do. Whoever refreshes gets a new one.
pub(in crate::api::gateway) async fn marketplace_catalog_items(
    State(state): State<GatewayState>,
    axum::extract::RawQuery(query): axum::extract::RawQuery,
    headers: HeaderMap,
) -> Response {
    market_items(&state, query.as_deref() == Some("kept=1"), &headers, true).await
}

/// `marked`: the rows say what this person holds or bought. Without it they are
/// as the index has them, for an app that the person let see the market only.
pub(in crate::api::gateway) async fn market_items(
    state: &GatewayState,
    kept: bool,
    headers: &HeaderMap,
    marked: bool,
) -> Response {
    if !crate::protected_content_runtime::protected_content_enabled(&state.data_dir) {
        return super::gateway_custody::custody_refusal_response("protected_content_off", None);
    }
    let context = match require_home_launch_token_for_any_context(
        &state.data_dir,
        headers,
        &[MARKETPLACE_CAPSULE_ID, SYSTEM_CAPSULE_ID],
    ) {
        Ok(context) => context,
        Err(err) => return system_error_response(err),
    };
    // Prices arrive in token units and every other price on this Home is in
    // base units, so the table that says how to convert is read first. It is
    // local configuration; an index being reachable does not make it so.
    // The same source names the chain the index answers for, which is the
    // chain this Home's holdings are joined on.
    let source = resolve_runtime_custody_creator_mint_source(state)
        .await
        .map_err(|error| {
            tracing::warn!(error = %format!("{error:#}"), "market catalog: market source unreadable");
        })
        .ok();
    let pay_tokens: Vec<(String, u8)> = source
        .iter()
        .flat_map(|source| source.pay_tokens.iter())
        .map(|token| (token.address.to_ascii_lowercase(), token.decimals))
        .collect();
    let chain_namespace = source.as_ref().map(|source| source.chain_namespace.clone());
    let now = now_ts();
    let endpoint = MARKET_DIRECTORY.endpoint();
    let mark = |items: &mut [MarketCatalogItem]| {
        if marked {
            let chain = chain_namespace.as_deref();
            mark_held_market_catalog_items(&state.data_dir, context.principal_id(), chain, items);
        }
    };
    if kept {
        if let Some((read, mut items)) =
            kept_market_catalog(&state.data_dir, &pay_tokens, &endpoint, now)
        {
            mark(&mut items);
            let mut answer = market_catalog_items_answer(read.as_of, &items);
            answer["ageSecs"] = read.age_secs(now).into();
            return Json(answer).into_response();
        }
    }
    let fetch_request_id = format!("{MARKETPLACE_DIRECTORY_HTTP_REQUEST_ID}:catalog:{now}");
    let _ = MARKET_DIRECTORY.append_fetch_audit(
        &state.data_dir,
        &context,
        &fetch_request_id,
        "requested",
        "Marketplace requested approved external HTTP catalog fetch",
    );
    let timeouts = OnchainDirectoryTimeouts::DEFAULT;
    match fetch_market_catalog_at(&state.data_dir, &pay_tokens, &endpoint, timeouts).await {
        Ok(mut items) => {
            mark(&mut items);
            let _ = MARKET_DIRECTORY.append_fetch_audit(
                &state.data_dir,
                &context,
                &fetch_request_id,
                "completed",
                "Marketplace completed approved external HTTP catalog fetch",
            );
            Json(market_catalog_items_answer(now, &items)).into_response()
        }
        Err(error) => {
            let note = error.to_string();
            // Said in the log as well as audited. The audit chain stores an
            // event id and a hash, so a reason recorded only there cannot be
            // read back when someone asks why a shelf is empty.
            tracing::warn!(error = %format!("{error:#}"), "marketplace catalog fetch failed");
            let _ = MARKET_DIRECTORY.append_fetch_audit(
                &state.data_dir,
                &context,
                &fetch_request_id,
                "failed",
                &note,
            );
            let needs_approval = MARKET_DIRECTORY.note_should_request_approval(&note);
            if needs_approval {
                let _ = MARKET_DIRECTORY.upsert_request(&state.data_dir, &context, now);
            }
            // An index that cannot be read leaves Explore with this Home's own
            // items and a reason, never an error that stops the app.
            Json(market_catalog_unavailable_answer(
                now,
                needs_approval,
                &note,
            ))
            .into_response()
        }
    }
}

/// What this Home already holds, joined onto the index's rows on the names
/// the chain uses. Done here because the channel an item lives on is not
/// published to a surface, so a surface could not make this join.
///
/// A listing this Home holds answers first, with its mint. A copy that only
/// another person here holds says nothing: its mint would sell on the terms
/// that this person paid, beside the market's own. An item this
/// person completed a market purchase of is `purchased` too, even when no
/// listing exists for it -- a foreign asset, or one whose adoption has not
/// finished yet: they own it either way.
///
/// The index answers for one chain -- the market source's -- so only what this
/// Home holds on that chain is joined (T8-M2): the same ledger and token id on
/// another chain is another item. `None` when the market source could not be
/// read; then the chain is not known and nothing is claimed about it.
pub(in crate::api::gateway) fn mark_held_market_catalog_items(
    data_dir: &std::path::Path,
    principal_id: &str,
    chain_namespace: Option<&str>,
    items: &mut [MarketCatalogItem],
) {
    let Some(chain_namespace) = chain_namespace else {
        tracing::warn!("market catalog: the market chain is unknown; nothing is marked held");
        return;
    };
    let held = crate::protected_content_runtime::runtime_custody_listing_chain_index(
        data_dir,
        principal_id,
    )
    .unwrap_or_else(|error| {
        tracing::warn!(%error, "market catalog could not read local listings");
        Vec::new()
    });
    let bought =
        crate::protected_content_market::completed_runtime_market_purchases(data_dir, principal_id);
    for item in items.iter_mut() {
        if let Some(local) = held.iter().find(|entry| {
            !entry.of_others
                && entry.chain_namespace == chain_namespace
                && entry.ledger.eq_ignore_ascii_case(&item.ledger)
                && entry.token_id.eq_ignore_ascii_case(&item.token_id)
        }) {
            item.mint_id = local.mint_id.clone();
            item.content_kind = held_listing_content_kind(data_dir, &local.mint_id);
            item.access_state = local.access_state.clone();
            // Whoever buys a mint buys on the terms of its listing, so a row
            // with a mint for sale names those and not the index's.
            if local.access_state == "available" {
                item.price = gateway_marketplace_pass::decimal(&local.price).unwrap_or_default();
                item.pay_token = local.pay_token.clone();
                item.seller_address = local.seller_address.clone();
            }
        }
        if matches!(
            item.access_state.as_str(),
            "available" | "price_unavailable"
        ) && bought.iter().any(|record| {
            record.item.chain_namespace == chain_namespace
                && record.item.ledger.eq_ignore_ascii_case(&item.ledger)
                && record.item.token_id.eq_ignore_ascii_case(&item.token_id)
        }) {
            item.access_state = "purchased".to_string();
        }
    }
}

/// What this person bought on the market and `held`, the rows of what they
/// hold here, does not have: no copy could be made yet, or the item opens
/// elsewhere. They paid for it, so it is named also when the index does not
/// list it or cannot be read (D4). The passes of apps are not items. The second
/// value says whether there are more. Only `gateway_catalog_service` asks, so
/// this is compiled where that is.
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(in crate::api::gateway) fn market_purchases_without_a_copy(
    data_dir: &std::path::Path,
    principal_id: &str,
    held: &serde_json::Value,
) -> (Vec<serde_json::Value>, bool) {
    /// How many purchases one answer names, the newest first.
    const MOST: usize = 128;
    let mut bought =
        crate::protected_content_market::completed_runtime_market_purchases(data_dir, principal_id);
    bought.retain(|record| {
        let same = |row: &serde_json::Value, name: &str, value: &str| {
            row[name]
                .as_str()
                .is_some_and(|known| known.eq_ignore_ascii_case(value))
        };
        let here = held.as_array().into_iter().flatten().any(|row| {
            row["access_state"] != "available"
                && same(row, "chain_namespace", &record.item.chain_namespace)
                && same(row, "ledger", &record.item.ledger)
                && same(row, "token_id", &record.item.token_id)
        });
        !here && record.app_pass().is_none()
    });
    bought.sort_by_key(|record| std::cmp::Reverse(record.created_at));
    let cut = bought.len() > MOST;
    bought.truncate(MOST);
    let rows = bought.iter().map(|record| {
        serde_json::json!({
            "chain_namespace": record.item.chain_namespace,
            "ledger": record.item.ledger.to_ascii_lowercase(),
            "token_id": record.item.token_id.to_ascii_lowercase(),
            "metadata_cid": record.asset_uri.strip_prefix("elastos://"),
            "seller_address": record.offer.seller.to_ascii_lowercase(),
            "bought_at": record.created_at,
        })
    });
    (rows.collect(), cut)
}

/// The kind of the listing this Home holds under `mint_id`, as its shelf row
/// names it; empty, and logged, when its record cannot say. Read from the
/// listing's own content identity, the rule the open path enforces.
fn held_listing_content_kind(data_dir: &std::path::Path, mint_id: &str) -> String {
    use crate::protected_content_runtime::{
        load_runtime_custody_listing, parse_mint_id_hex, runtime_custody_package_content_kind,
    };
    let kind = parse_mint_id_hex(mint_id)
        .and_then(|mint| load_runtime_custody_listing(data_dir, mint))
        .and_then(|record| {
            record
                .map(|record| runtime_custody_package_content_kind(&record.package))
                .transpose()
        });
    match kind {
        Ok(kind) => kind.unwrap_or_default().to_string(),
        Err(error) => {
            tracing::warn!(%mint_id, %error, "market catalog could not read a held listing's kind");
            String::new()
        }
    }
}

/// The items kept from the last read of the same index with the same coins,
/// and when that read began. Nothing is given after the approval is gone, or
/// after the owner took the address of the index off the web access list.
pub(in crate::api::gateway) fn kept_market_catalog(
    data_dir: &FsPath,
    pay_tokens: &[(String, u8)],
    endpoint: &str,
    now: u64,
) -> Option<(DirectoryRead, Vec<MarketCatalogItem>)> {
    MARKET_DIRECTORY.validate_source(data_dir).ok()?;
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        let index = url::Url::parse(endpoint).ok()?;
        if !crate::carrier_www::allows_host(data_dir, index.host_str()?) {
            return None;
        }
    }
    let asked = (
        data_dir.to_path_buf(),
        endpoint.to_string(),
        pay_tokens.to_vec(),
    );
    let kept = MARKET_CATALOGS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (read, items) = kept.get(&asked)?;
    read.is_recent(now).then(|| (*read, items.clone()))
}

/// The market's items from `endpoint`, each request bounded by `timeouts`. An
/// answer is kept for [`kept_market_catalog`]; a failure leaves what was kept.
pub(in crate::api::gateway) async fn fetch_market_catalog_at(
    data_dir: &FsPath,
    pay_tokens: &[(String, u8)],
    endpoint: &str,
    timeouts: OnchainDirectoryTimeouts,
) -> anyhow::Result<Vec<MarketCatalogItem>> {
    MARKET_DIRECTORY.validate_source(data_dir)?;
    let read = DirectoryRead::now(now_ts());
    let payload = MARKET_DIRECTORY
        .post_graphql_at(
            data_dir,
            endpoint,
            MARKET_CATALOG_QUERY,
            serde_json::json!({
                "query": market_catalog_query_input(),
                "filters": { "limit": MARKET_CATALOG_PAGE_LIMIT, "offset": 0 },
            }),
            timeouts,
        )
        .await?;
    let items = market_catalog_from_payload(&payload, pay_tokens)?;
    keep_market_catalog(data_dir, pay_tokens, endpoint, read, &items);
    Ok(items)
}

pub(in crate::api::gateway) fn keep_market_catalog(
    data_dir: &FsPath,
    pay_tokens: &[(String, u8)],
    endpoint: &str,
    read: DirectoryRead,
    items: &[MarketCatalogItem],
) {
    let asked = (
        data_dir.to_path_buf(),
        endpoint.to_string(),
        pay_tokens.to_vec(),
    );
    let mut kept = MARKET_CATALOGS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    // Two reads can end in the other order: the one that began last stays.
    if kept.get(&asked).is_none_or(|(kept, _)| kept.at <= read.at) {
        kept.insert(asked, (read, items.to_vec()));
    }
}

/// The catalog's answer when the index was read.
///
/// Both catalog answers carry `finalityLagSecs` for wire compatibility (0 now
/// that reads corroborate `latest` rather than waiting for L1 finality).
pub(in crate::api::gateway) fn market_catalog_items_answer(
    now: u64,
    items: &[MarketCatalogItem],
) -> serde_json::Value {
    serde_json::json!({
        "asOf": now,
        "unavailable": false,
        "needsApproval": false,
        "items": items,
        "finalityLagSecs": 0,
    })
}

/// The catalog's answer when the index could not be read: no items and the
/// reason, never an error that stops the app.
pub(in crate::api::gateway) fn market_catalog_unavailable_answer(
    now: u64,
    needs_approval: bool,
    note: &str,
) -> serde_json::Value {
    serde_json::json!({
        "asOf": now,
        "unavailable": true,
        "needsApproval": needs_approval,
        "items": [],
        "note": note,
        "finalityLagSecs": 0,
    })
}

/// The catalog: what anyone has minted, as this Home can show it.
///
/// The index answers in its own dialect, and every value below is converted
/// before it reaches a capsule, because the alternative is each surface
/// learning the index's shapes for itself:
///
/// ```text
/// price        0.1                 a float in TOKEN units   -> base units, as a uint256 string
/// createdAt    1790138251000       milliseconds             -> seconds
/// kid          "27df70c5…"         no 0x                    -> 0x-prefixed
/// tokenURI     ipfs://Qm…/metadata.json                     -> the directory CID
/// media.uri    ipfs://Qm…                                   -> the content CID
/// contentType  "video"             a category, not a MIME   -> carried as a category
/// ```
///
/// None of it is authority. A price shown here is the index's claim; the terms
/// of a sale are read from chain before anything is signed, exactly as they
/// are for a listing this Home already holds.
pub(in crate::api::gateway) const MARKET_CATALOG_QUERY: &str = "query FetchNFTItems($query: NFTItemQueryInput, $filters: FilterPaginationInput) { result: fetchNFTItems(query: $query, filters: $filters) { total data { __typename ... on ProtectedAsset { contractAddress hexTokenID name description tokenURI imageURL price paymentToken priceInUSD views createdAt unpublished metadata { kid media { uri contentType size } } operative { address opType contentId owner access { totalSupply listings { seller price quantity payToken } } } } } } }";

/// One page of the shelf. The index counts in the hundreds; a surface that
/// shows three of each kind does not need them all at once.
pub(in crate::api::gateway) const MARKET_CATALOG_PAGE_LIMIT: u32 = 60;

/// `type` and `filterby` are required by the index's own validator -- a query
/// without them is refused with a 422 rather than answered -- and `variant`
/// narrows it to protected assets, which are the only ones this Home can do
/// anything with.
pub(in crate::api::gateway) fn market_catalog_query_input() -> serde_json::Value {
    serde_json::json!({ "type": "single", "variant": "drm", "filterby": [] })
}

pub(in crate::api::gateway) fn market_catalog_from_payload(
    payload: &serde_json::Value,
    pay_tokens: &[(String, u8)],
) -> anyhow::Result<Vec<MarketCatalogItem>> {
    let entries = MARKET_DIRECTORY.rows(payload, "result")?;
    let mut items = Vec::new();
    // No more than was asked for, whatever came.
    for entry in entries.iter().take(MARKET_CATALOG_PAGE_LIMIT as usize) {
        // An item the index has withdrawn is not on anyone's shelf.
        if entry
            .get("unpublished")
            .and_then(serde_json::Value::as_bool)
            == Some(true)
        {
            continue;
        }
        let Some(item) = market_catalog_item(entry, pay_tokens) else {
            continue;
        };
        items.push(item);
    }
    Ok(items)
}

/// One row, or nothing.
///
/// A row missing anything this Home would need to act on it is dropped rather
/// than shown as a card that cannot do what its buttons say. The ledger and
/// the token are that minimum: without them there is no asset to name and no
/// chain to ask about it. The content id is not (D4, STAB-03): the index
/// stores a row before it has read the item's document, nothing downstream
/// reads the catalog's KID, and the card's own listing read proves the
/// binding by ledger and token.
fn market_catalog_item(
    entry: &serde_json::Value,
    pay_tokens: &[(String, u8)],
) -> Option<MarketCatalogItem> {
    let ledger = evm_address(entry.get("contractAddress"))?;
    let token_id = hex_quantity(entry.get("hexTokenID"))?;
    let metadata = entry.get("metadata");
    let content_access_id =
        content_access_id(metadata.and_then(|value| value.get("kid"))).unwrap_or_default();
    let operative = entry.get("operative");
    let left = |listing: &serde_json::Value| {
        listing
            .get("quantity")
            .and_then(whole_number)
            .unwrap_or_default()
    };
    // The first seller who has a copy left. A sold-out one speaks for the item
    // only when nobody else sells it.
    let listing = operative
        .and_then(|value| value.get("access"))
        .and_then(|value| value.get("listings"))
        .and_then(serde_json::Value::as_array)
        .and_then(|all| all.iter().find(|listing| left(listing) > 0).or(all.first()));
    // The listing's own terms when the index has them, and the item's
    // headline price when it does not. Both are the index's claim and neither
    // is what a purchase is signed against.
    //
    // They are NOT in the same scale, which is the trap here: a listing's
    // price is already in base units -- 200000 for 0.2 USDC -- while the
    // item's headline price is in token units -- 0.2. Scaling both multiplied
    // every listed item by a million and put $200000 on a twenty-cent card.
    //
    // A price and its coin come from the same place: half an ETH from the one
    // and USDC from the other is a price that nobody asks for.
    let listed = listing.and_then(|value| {
        let coin = evm_address(value.get("payToken"))?;
        let price = value.get("price").and_then(whole_digits)?;
        Some((coin, price))
    });
    let (pay_token, price) = listed.unwrap_or_else(|| {
        let coin = evm_address(entry.get("paymentToken"))
            .unwrap_or_else(|| RUNTIME_CUSTODY_NATIVE_PAY_TOKEN.to_string());
        let decimals = pay_tokens
            .iter()
            .find(|(address, _)| address == &coin)
            .map(|(_, decimals)| *decimals);
        let price = entry
            .get("price")
            .and_then(|value| base_units(value, decimals))
            .unwrap_or_default();
        (coin, price)
    });
    let access_state = if price.is_empty() {
        "price_unavailable"
    } else {
        "available"
    };
    Some(MarketCatalogItem {
        ledger,
        token_id,
        operative: evm_address(operative.and_then(|value| value.get("address")))
            .unwrap_or_default(),
        seller_address: evm_address(
            listing
                .and_then(|value| value.get("seller"))
                .or_else(|| operative.and_then(|value| value.get("owner"))),
        )
        .unwrap_or_default(),
        content_access_id,
        content_cid: ipfs_cid(
            metadata
                .and_then(|value| value.get("media"))
                .and_then(|value| value.get("uri")),
        )
        .unwrap_or_default(),
        metadata_cid: ipfs_directory_cid(entry.get("tokenURI")).unwrap_or_default(),
        display_name: bounded_directory_text(entry.get("name")),
        content_category: bounded_directory_text(
            metadata
                .and_then(|value| value.get("media"))
                .and_then(|value| value.get("contentType")),
        )
        .to_ascii_lowercase(),
        price,
        pay_token,
        quantity: listing.map(left).unwrap_or_default(),
        op_type: operative
            .and_then(|value| value.get("opType"))
            .and_then(serde_json::Value::as_u64)
            .unwrap_or_default() as u16,
        views: entry
            .get("views")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or_default(),
        // The index counts in milliseconds and this Home counts in seconds.
        published_at: entry
            .get("createdAt")
            .and_then(serde_json::Value::as_u64)
            .map(|value| value / 1000)
            .unwrap_or_default(),
        // Filled by the join against this Home's own listings. An item it
        // holds nothing for is one to buy.
        mint_id: String::new(),
        content_kind: String::new(),
        access_state: access_state.to_string(),
    })
}

/// A token amount the index states in token units, as the base units every
/// other price on this Home is carried in.
///
/// The index answers with a JSON number, so the digits are taken from its
/// own text rather than through a float: `0.1` at six decimals is exactly
/// `100000`, and arriving there by multiplication is how a price becomes
/// `99999.99999999999`.
///
/// Refused when this Home does not know the token's decimals. A price whose
/// scale is unknown is not a price, and a guess here is a card that lies
/// about money.
fn base_units(value: &serde_json::Value, decimals: Option<u8>) -> Option<String> {
    let decimals = usize::from(decimals?);
    let text = match value {
        serde_json::Value::Number(number) => number.to_string(),
        serde_json::Value::String(text) => text.trim().to_string(),
        _ => return None,
    };
    // A JSON number may arrive in exponent form -- 0.000001 is `1e-6` once
    // serialised -- so it is written out before its digits are read.
    let text = expand_exponent(&text)?;
    if text.is_empty()
        || !text
            .bytes()
            .all(|byte| byte.is_ascii_digit() || byte == b'.')
    {
        return None;
    }
    let (whole, fraction) = match text.split_once('.') {
        Some((whole, fraction)) => (whole, fraction),
        None => (text.as_str(), ""),
    };
    if fraction.len() > decimals {
        // More precision than the token has. Refused rather than rounded:
        // rounding a price is changing it.
        return None;
    }
    let mut digits = String::with_capacity(whole.len() + decimals);
    digits.push_str(if whole.is_empty() { "0" } else { whole });
    digits.push_str(fraction);
    digits.extend(std::iter::repeat_n('0', decimals - fraction.len()));
    let trimmed = digits.trim_start_matches('0');
    Some(if trimmed.is_empty() {
        "0".to_string()
    } else {
        trimmed.to_string()
    })
}

/// `1e-6` as `0.000001`, and `1.5e3` as `1500`. A plain decimal is returned
/// unchanged.
///
/// Digits are moved, never multiplied: the point of reading a price as text
/// is that no step of it goes through a float. The largest number of a chain
/// has 78 digits, so an exponent beyond that is no price and nothing is written
/// out for it.
fn expand_exponent(text: &str) -> Option<String> {
    let Some((mantissa, exponent)) = text.split_once(['e', 'E']) else {
        return Some(text.to_string());
    };
    let exponent: i32 = exponent.parse().ok()?;
    if !(-78..=78).contains(&exponent) {
        return None;
    }
    let (whole, fraction) = match mantissa.split_once('.') {
        Some((whole, fraction)) => (whole.to_string(), fraction.to_string()),
        None => (mantissa.to_string(), String::new()),
    };
    let digits = format!("{whole}{fraction}");
    if !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    // Where the point sits once the exponent has moved it.
    let point = i32::try_from(whole.len()).ok()? + exponent;
    if point <= 0 {
        let zeros = usize::try_from(-point).ok()?;
        return Some(format!("0.{}{digits}", "0".repeat(zeros)));
    }
    let point = usize::try_from(point).ok()?;
    if point >= digits.len() {
        return Some(format!("{digits}{}", "0".repeat(point - digits.len())));
    }
    Some(format!("{}.{}", &digits[..point], &digits[point..]))
}

/// A value already in base units, as the digits it is written with.
///
/// Refused when it is not a whole number: base units have no fraction, so a
/// fractional one means the field is not what it is taken to be, and reading
/// it anyway would be how a price quietly changes scale.
fn whole_digits(value: &serde_json::Value) -> Option<String> {
    let text = match value {
        serde_json::Value::Number(number) => number.to_string(),
        serde_json::Value::String(text) => text.trim().to_string(),
        _ => return None,
    };
    let text = expand_exponent(&text)?;
    if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let trimmed = text.trim_start_matches('0');
    Some(if trimmed.is_empty() {
        "0".to_string()
    } else {
        trimmed.to_string()
    })
}

/// A whole number the index may answer as either a number or a string.
fn whole_number(value: &serde_json::Value) -> Option<u64> {
    match value {
        serde_json::Value::Number(number) => number.as_u64(),
        serde_json::Value::String(text) => text.trim().parse().ok(),
        _ => None,
    }
}

fn evm_address(value: Option<&serde_json::Value>) -> Option<String> {
    let address = value
        .and_then(serde_json::Value::as_str)?
        .trim()
        .to_ascii_lowercase();
    is_evm_address_lowercase(&address).then_some(address)
}

/// A uint256 as this Home writes one: `0x`, then hex with no leading zeros.
fn hex_quantity(value: Option<&serde_json::Value>) -> Option<String> {
    let text = value.and_then(serde_json::Value::as_str)?.trim();
    let digits = text
        .strip_prefix("0x")
        .or_else(|| text.strip_prefix("0X"))?;
    if digits.is_empty()
        || digits.len() > 64
        || !digits.bytes().all(|byte| byte.is_ascii_hexdigit())
    {
        return None;
    }
    let trimmed = digits.trim_start_matches('0');
    Some(format!(
        "0x{}",
        if trimmed.is_empty() {
            "0".to_string()
        } else {
            trimmed.to_ascii_lowercase()
        }
    ))
}

/// The content access id, which the index writes without its `0x`.
fn content_access_id(value: Option<&serde_json::Value>) -> Option<String> {
    let text = value
        .and_then(serde_json::Value::as_str)?
        .trim()
        .trim_start_matches("0x")
        .to_ascii_lowercase();
    (text.len() == 32 && text.bytes().all(|byte| byte.is_ascii_hexdigit()))
        .then(|| format!("0x{text}"))
}

/// `ipfs://<cid>` as the CID alone.
fn ipfs_cid(value: Option<&serde_json::Value>) -> Option<String> {
    let text = value.and_then(serde_json::Value::as_str)?.trim();
    let cid = text.strip_prefix("ipfs://")?.trim_end_matches('/');
    is_plausible_cid(cid).then(|| cid.to_string())
}

/// `ipfs://<cid>/metadata.json` as the directory it names. The token URI
/// points at the document; what this Home asks its own node for is the
/// directory that holds it.
fn ipfs_directory_cid(value: Option<&serde_json::Value>) -> Option<String> {
    let text = value.and_then(serde_json::Value::as_str)?.trim();
    let path = text.strip_prefix("ipfs://")?;
    let cid = path.split('/').next()?;
    is_plausible_cid(cid).then(|| cid.to_string())
}

#[derive(Debug, Clone, Serialize)]
pub(in crate::api::gateway) struct MarketCatalogItem {
    pub ledger: String,
    #[serde(rename = "tokenId")]
    pub token_id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub operative: String,
    #[serde(rename = "sellerAddress", skip_serializing_if = "String::is_empty")]
    pub seller_address: String,
    /// Empty while the index has not read the item's document yet.
    #[serde(rename = "contentAccessId", skip_serializing_if = "String::is_empty")]
    pub content_access_id: String,
    #[serde(rename = "contentCid", skip_serializing_if = "String::is_empty")]
    pub content_cid: String,
    #[serde(rename = "metadataCid", skip_serializing_if = "String::is_empty")]
    pub metadata_cid: String,
    #[serde(rename = "displayName")]
    pub display_name: String,
    #[serde(rename = "contentCategory")]
    pub content_category: String,
    pub price: String,
    #[serde(rename = "payToken")]
    pub pay_token: String,
    pub quantity: u64,
    #[serde(rename = "opType")]
    pub op_type: u16,
    pub views: u64,
    #[serde(rename = "publishedAt")]
    pub published_at: u64,
    /// This Home's own listing for the same asset, when it has one. Its
    /// absence is what makes an item something to buy rather than to open.
    #[serde(rename = "mintId", skip_serializing_if = "String::is_empty")]
    pub mint_id: String,
    /// The kind of that listing, `media` or `object`, in the words its shelf
    /// row uses: it decides the viewer an Open goes to. A Granted or bought
    /// copy is on no shelf, so this row is the page's only record of it.
    #[serde(rename = "contentKind", skip_serializing_if = "String::is_empty")]
    pub content_kind: String,
    /// `creator` and `purchased` identify this person's holdings. Other items
    /// are `available` with a known price or `price_unavailable` without one.
    #[serde(rename = "accessState")]
    pub access_state: String,
}

/// Every channel the index knows, newest page first.
///
/// No `access` filter, unlike the Creator's picker: Shops is a place to look
/// at what others publish, not a list of what this account may publish into.
/// The two questions differ, so they are asked differently even though the
/// same call answers both.
pub(in crate::api::gateway) async fn fetch_market_channels(
    data_dir: &FsPath,
) -> anyhow::Result<Vec<MarketChannelEntry>> {
    MARKET_DIRECTORY.validate_source(data_dir)?;
    let payload = MARKET_DIRECTORY
        .post_graphql(
            data_dir,
            MARKET_CHANNELS_QUERY,
            serde_json::json!({
                "query": {},
                "filters": { "limit": MARKET_CHANNELS_PAGE_LIMIT, "offset": 0 },
            }),
        )
        .await?;
    market_channels_from_directory_payload(&payload)
}

/// What a shop card shows and nothing else. `itemsCount` and `floorPrice` are
/// the index's own arithmetic over chain state: useful on a card, never a term
/// of a sale, which is read from the chain when one is made.
pub(in crate::api::gateway) const MARKET_CHANNELS_QUERY: &str = "query FetchChannels($query: ChannelQueryInput, $filters: FilterPaginationInput) { result: fetchChannels(query: $query, filters: $filters) { total data { address name description categories itemsCount image coverImage } } }";

pub(in crate::api::gateway) const MARKET_CHANNELS_PAGE_LIMIT: u32 = 50;

pub(in crate::api::gateway) fn market_channels_from_directory_payload(
    payload: &serde_json::Value,
) -> anyhow::Result<Vec<MarketChannelEntry>> {
    let entries = MARKET_DIRECTORY.rows(payload, "result")?;
    let mut channels = Vec::new();
    for entry in entries.iter().take(MARKET_CHANNELS_PAGE_LIMIT as usize) {
        let Some(address) = entry
            .get("address")
            .and_then(serde_json::Value::as_str)
            .map(|address| address.trim().to_ascii_lowercase())
        else {
            continue;
        };
        // A row this Runtime cannot address is not a channel it can show.
        if !is_evm_address_lowercase(&address) {
            continue;
        }
        channels.push(MarketChannelEntry {
            image_cid: directory_image_cid(entry.get("image"))
                .or_else(|| directory_image_cid(entry.get("coverImage")))
                .unwrap_or_default(),
            address,
            name: bounded_directory_text(entry.get("name")),
            description: bounded_directory_text(entry.get("description")),
            categories: entry
                .get("categories")
                .and_then(serde_json::Value::as_array)
                .map(|values| {
                    values
                        .iter()
                        .filter_map(|value| value.as_str())
                        .map(|value| bounded_directory_text(Some(&serde_json::json!(value))))
                        .filter(|value| !value.is_empty())
                        .take(MARKET_DIRECTORY_MAX_CATEGORIES)
                        .collect()
                })
                .unwrap_or_default(),
            items_count: entry
                .get("itemsCount")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or_default(),
        });
    }
    Ok(channels)
}

/// A channel picture, but only when the index answered with something this
/// Home can fetch for itself.
///
/// The index's own URL fields are unusable and must not be followed. An
/// answer can include an internal gateway address in `imageURL` and
/// `coverImageURL: "thumbnail:1789921246918.jpg"`, which is not a URL at all
/// but an instruction to their thumbnail service. Following either would have
/// this Home fetching from a private network or depending on someone else's
/// image host.
///
/// The `image` and `coverImage` fields do carry a plain CID when a channel has
/// a picture, and a CID is content this Home already knows how to fetch. So
/// only a CID is accepted: `""`, `initials:W`, anything with a scheme, a slash
/// or a colon is not one, and a channel keeps its glyph instead.
fn directory_image_cid(value: Option<&serde_json::Value>) -> Option<String> {
    let text = value
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .trim();
    if !is_plausible_cid(text) {
        return None;
    }
    Some(text.to_string())
}

/// CIDv0 (`Qm…`, base58) or CIDv1 (`b…`, base32). Deliberately narrow: this
/// decides what this Home will ask its own IPFS node to fetch, so a value that
/// is merely string-like does not qualify.
fn is_plausible_cid(value: &str) -> bool {
    if value.len() < 46 || value.len() > 96 {
        return false;
    }
    if value.starts_with("Qm") {
        return value.bytes().all(|byte| {
            byte.is_ascii_alphanumeric()
                && byte != b'0'
                && byte != b'I'
                && byte != b'O'
                && byte != b'l'
        });
    }
    if value.starts_with('b') {
        return value
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit());
    }
    false
}

/// Text from a source outside this Home, cut to a length a card can hold.
///
/// Bounded here rather than in the page: a directory is free to answer with a
/// megabyte of prose, and the first thing that should refuse it is the half
/// that decided to ask.
fn bounded_directory_text(value: Option<&serde_json::Value>) -> String {
    let text = value
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .trim();
    if text.chars().count() <= MARKET_DIRECTORY_MAX_TEXT_CHARS {
        return text.to_string();
    }
    text.chars().take(MARKET_DIRECTORY_MAX_TEXT_CHARS).collect()
}

/// The bound every text shown on a market card is held to, index or shared
/// document alike, in Unicode scalar values.
pub(in crate::api::gateway) const MARKET_DIRECTORY_MAX_TEXT_CHARS: usize = 256;
const MARKET_DIRECTORY_MAX_CATEGORIES: usize = 8;

/// `0x` + 40 lowercase hex. Local to this module: it screens an address the
/// index reported, not a wallet this Runtime will act on.
fn is_evm_address_lowercase(value: &str) -> bool {
    value.len() == 42
        && value.starts_with("0x")
        && value[2..]
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

#[derive(Debug, Clone, Serialize)]
pub(in crate::api::gateway) struct MarketChannelEntry {
    pub address: String,
    /// The channel's picture, as a CID.
    ///
    /// Served to the page, which asks this Home's own `/ipfs/:cid` for it --
    /// the route that already fetches from the local node and caches to disk,
    /// and the one Explore's covers will use too. A picture is content this
    /// Home serves, not a second content path built for one surface.
    ///
    /// Only a CID reaches here, never a URL the index supplied: what this Home
    /// fetches stays a CID it resolves through its own node.
    #[serde(rename = "imageCid", skip_serializing_if = "String::is_empty")]
    pub image_cid: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub description: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub categories: Vec<String>,
    #[serde(rename = "itemsCount")]
    pub items_count: u64,
}

#[derive(Debug, Serialize)]
pub(in crate::api::gateway) struct MarketChannelsResponse {
    #[serde(rename = "asOf")]
    pub as_of: u64,
    pub stale: bool,
    pub unavailable: bool,
    #[serde(rename = "needsApproval")]
    pub needs_approval: bool,
    pub channels: Vec<MarketChannelEntry>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
mod tests {
    use super::*;

    #[test]
    fn a_kept_channel_list_belongs_to_one_home() {
        let now = now_ts();
        let cached = MarketChannelsCache {
            data_dir: PathBuf::from("first-home"),
            read: DirectoryRead::now(now),
            channels: Vec::new(),
        };
        assert!(cached.is_recent_for(&cached.data_dir, now));
        assert!(!cached.is_recent_for(FsPath::new("second-home"), now));
        let expired = now + MARKETPLACE_DIRECTORY_CACHE_TTL_SECS + 1;
        assert!(!cached.is_recent_for(&cached.data_dir, expired));
    }

    /// The person's yes ends, or the owner takes the address back. What Home
    /// fetched before is not shown any more, and nothing goes out.
    #[tokio::test]
    async fn a_kept_channel_list_ends_with_the_right_to_read_it() {
        let home = tempfile::tempdir().unwrap();
        let keep = || async {
            let cache = MARKET_CHANNELS_CACHE.get_or_init(|| tokio::sync::Mutex::new(None));
            *cache.lock().await = Some(MarketChannelsCache {
                data_dir: home.path().to_path_buf(),
                read: DirectoryRead::now(now_ts()),
                channels: Vec::new(),
            });
        };
        keep().await;
        let without = market_channels_response(home.path(), None).await.unwrap();
        assert!(without.unavailable && without.needs_approval);
        assert!(!may_read_market_channels(home.path()).await);

        MARKET_DIRECTORY
            .store_policy(home.path(), "owner", now_ts())
            .unwrap();
        // The yes is there again, and the web access list still names nobody.
        assert!(!may_read_market_channels(home.path()).await);
        let endpoint = reqwest::Url::parse(&MARKET_DIRECTORY.endpoint()).unwrap();
        let host = endpoint.host_str().unwrap().to_string();
        crate::carrier_www::set_policy(home.path(), true, Some(vec![host])).unwrap();
        keep().await;
        let with = market_channels_response(home.path(), None).await.unwrap();
        assert!(!with.unavailable && with.note.is_none());
        let cache = MARKET_CHANNELS_CACHE.get_or_init(|| tokio::sync::Mutex::new(None));
        *cache.lock().await = None;
    }
}
