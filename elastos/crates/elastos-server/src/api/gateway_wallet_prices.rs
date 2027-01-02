use super::*;

pub(in crate::api::gateway) async fn wallet_prices(
    State(state): State<GatewayState>,
    headers: HeaderMap,
) -> Response {
    let context = match require_home_launch_token_for_any_context(
        &state.data_dir,
        &headers,
        &[WALLET_CAPSULE_ID, SYSTEM_CAPSULE_ID],
    ) {
        Ok(context) => context,
        Err(err) => return system_error_response(err),
    };
    match wallet_prices_response(&state.data_dir, Some(&context)).await {
        Ok(response) => Json(response).into_response(),
        Err(err) => system_error_response(err),
    }
}

pub(in crate::api::gateway) async fn wallet_receive_qr(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Json(input): Json<WalletQrRequest>,
) -> Response {
    if let Err(err) =
        require_home_launch_token_context(&state.data_dir, &headers, WALLET_CAPSULE_ID)
    {
        return system_error_response(err);
    }
    match wallet_qr_svg(&input.address) {
        Ok(svg) => Json(WalletQrResponse { svg }).into_response(),
        Err(err) => system_error_response(err),
    }
}

static WALLET_PRICE_CACHE: OnceLock<tokio::sync::Mutex<Option<WalletPriceCache>>> = OnceLock::new();

#[derive(Debug, Clone)]
struct WalletPriceCache {
    data_dir: PathBuf,
    as_of: u64,
    prices: BTreeMap<String, WalletPriceQuote>,
}

impl WalletPriceCache {
    /// Prices from after `now` are from before the clock was put back: nobody knows
    /// how old they are.
    fn current_at(&self, now: u64) -> bool {
        now.checked_sub(self.as_of)
            .is_some_and(|age| age <= WALLET_PRICE_CACHE_TTL_SECS)
    }

    // A failed fetch can use old prices only while this Home still uses the source.
    fn usable_by(&self, data_dir: &FsPath) -> bool {
        if self.data_dir != data_dir || validate_wallet_price_source().is_err() {
            return false;
        }
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        {
            url::Url::parse(WALLET_PRICE_API_URL).is_ok_and(|url| {
                url.host_str()
                    .is_some_and(|host| crate::carrier_www::allows_host(data_dir, host))
            })
        }
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        false
    }
}

pub(in crate::api::gateway) async fn wallet_prices_response(
    data_dir: &FsPath,
    context: Option<&HomeLaunchTokenContext>,
) -> anyhow::Result<WalletPricesResponse> {
    let now = now_ts();
    let cache = WALLET_PRICE_CACHE.get_or_init(|| tokio::sync::Mutex::new(None));
    {
        let guard = cache.lock().await;
        if let Some(current) = guard.as_ref().filter(|entry| entry.usable_by(data_dir)) {
            if current.current_at(now) {
                return Ok(WalletPricesResponse {
                    as_of: current.as_of,
                    stale: false,
                    unavailable: false,
                    prices: current.prices.clone(),
                    note: None,
                });
            }
        }
    }

    let fetch_request_id = format!("{WALLET_PRICE_HTTP_REQUEST_ID}:fetch:{now}");
    if let Some(context) = context {
        append_wallet_price_fetch_audit(
            data_dir,
            context,
            &fetch_request_id,
            "requested",
            "Wallet requested approved external HTTP market-price fetch",
        )?;
    }
    match fetch_wallet_prices(data_dir, now).await {
        Ok(prices) => {
            let response = WalletPricesResponse {
                as_of: now,
                stale: false,
                unavailable: false,
                prices,
                note: None,
            };
            *cache.lock().await = Some(WalletPriceCache {
                data_dir: data_dir.to_path_buf(),
                as_of: response.as_of,
                prices: response.prices.clone(),
            });
            if let Some(context) = context {
                append_wallet_price_fetch_audit(
                    data_dir,
                    context,
                    &fetch_request_id,
                    "completed",
                    "Wallet completed approved external HTTP market-price fetch",
                )?;
            }
            Ok(response)
        }
        Err(err) => {
            if let Some(context) = context {
                let _ = append_wallet_price_fetch_audit(
                    data_dir,
                    context,
                    &fetch_request_id,
                    "failed",
                    "Wallet external HTTP market-price fetch failed or was blocked",
                );
            }
            let guard = cache.lock().await;
            if let Some(current) = guard.as_ref().filter(|entry| entry.usable_by(data_dir)) {
                Ok(WalletPricesResponse {
                    as_of: current.as_of,
                    stale: true,
                    unavailable: false,
                    prices: current.prices.clone(),
                    note: Some(err.to_string()),
                })
            } else {
                Ok(wallet_prices_unavailable_response(now, err.to_string()))
            }
        }
    }
}

pub(in crate::api::gateway) fn wallet_prices_unavailable_response(
    now: u64,
    note: String,
) -> WalletPricesResponse {
    WalletPricesResponse {
        as_of: now,
        stale: true,
        unavailable: true,
        prices: BTreeMap::new(),
        note: Some(note),
    }
}

pub(in crate::api::gateway) async fn fetch_wallet_prices(
    data_dir: &FsPath,
    now: u64,
) -> anyhow::Result<BTreeMap<String, WalletPriceQuote>> {
    fetch_wallet_prices_at(data_dir, now, WALLET_PRICE_API_URL).await
}

/// `fetch_wallet_prices` from `endpoint`.
pub(in crate::api::gateway) async fn fetch_wallet_prices_at(
    data_dir: &FsPath,
    now: u64,
    endpoint: &str,
) -> anyhow::Result<BTreeMap<String, WalletPriceQuote>> {
    validate_wallet_price_source()?;
    let ids = WALLET_PRICE_IDS
        .iter()
        .map(|(_, id)| *id)
        .collect::<Vec<_>>()
        .join(",");
    let client = crate::tls_provider::listed_address_client_builder()
        .timeout(Duration::from_secs(4))
        .user_agent("ElastOS-Wallet/0.2")
        .build()?;
    let mut request = client.get(endpoint).query(&[
        ("ids", ids.as_str()),
        ("vs_currencies", "usd"),
        ("include_24hr_change", "true"),
    ]);
    if let Ok(api_key) = std::env::var("COINGECKO_DEMO_API_KEY") {
        let api_key = api_key.trim().to_string();
        if !api_key.is_empty() {
            request = request.header("x-cg-demo-api-key", api_key);
        }
    }
    let answer = async {
        let mut response = request.send().await?;
        let status = response.status();
        let read = outside_answer(&mut response).await;
        if !status.is_success() {
            let (body, _) = read.unwrap_or_default();
            let body = bounded_http_error_body(&String::from_utf8_lossy(&body));
            anyhow::bail!("price source returned {status}: {body}");
        }
        let (body, more) = read?;
        anyhow::ensure!(!more, "price source answered with more than Home reads");
        Ok(serde_json::from_slice::<serde_json::Value>(&body)?)
    };
    let payload = owner_web_access(data_dir, endpoint, answer).await?;
    wallet_prices_from_coingecko_payload(&payload, now)
}

/// A page's outside request runs only while the owner's web access list names
/// its address.
pub(in crate::api::gateway) async fn owner_web_access<T>(
    data_dir: &FsPath,
    url: &str,
    request: impl std::future::Future<Output = anyhow::Result<T>>,
) -> anyhow::Result<T> {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    return crate::carrier_www::while_allowed(data_dir, url, request).await;
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = (data_dir, url, request);
        anyhow::bail!(say!("server.web_access_is_unavailable_on_this_system"))
    }
}

/// CoinGecko is the one source of prices that Home knows. A Home that is set to
/// another one asks nobody. The owner's web access list decides the rest.
pub(in crate::api::gateway) fn validate_wallet_price_source() -> anyhow::Result<()> {
    wallet_price_source_decision(|name| std::env::var(name).ok())
}

pub(in crate::api::gateway) fn wallet_price_source_decision<F>(get_env: F) -> anyhow::Result<()>
where
    F: Fn(&str) -> Option<String>,
{
    let source = get_env(WALLET_PRICE_SOURCE_ENV)
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    if !matches!(source.as_str(), "" | "coingecko") {
        anyhow::bail!("unsupported wallet price source: {source}");
    }
    Ok(())
}

pub(in crate::api::gateway) fn ensure_admin_context(
    data_dir: &FsPath,
    context: &HomeLaunchTokenContext,
) -> anyhow::Result<()> {
    let Some(proof_binding_id) = context.proof_binding_id() else {
        anyhow::bail!("admin passkey required");
    };
    let principal = crate::auth::load_principal_for_proof_binding(data_dir, proof_binding_id)?;
    crate::auth::ensure_proof_binding_not_revoked(&principal)?;
    if !crate::auth::is_admin(&principal) {
        anyhow::bail!("admin passkey required");
    }
    Ok(())
}

pub(in crate::api::gateway) fn append_wallet_price_policy_audit(
    data_dir: &FsPath,
    principal_id: &str,
    session_id: &str,
    result: &str,
    reason: &str,
) -> anyhow::Result<()> {
    append_wallet_approval_audit(
        data_dir,
        WalletApprovalAuditInput {
            capsule_id: WALLET_CAPSULE_ID,
            event_type: "wallet.price_source.policy",
            principal_id,
            session_id,
            request_id: WALLET_PRICE_HTTP_REQUEST_ID,
            result,
            reason,
        },
    )
}

pub(in crate::api::gateway) fn append_wallet_price_fetch_audit(
    data_dir: &FsPath,
    context: &HomeLaunchTokenContext,
    request_id: &str,
    result: &str,
    reason: &str,
) -> anyhow::Result<()> {
    let event_type = match result {
        "requested" => "wallet.price_source.fetch.requested",
        "completed" => "wallet.price_source.fetch.completed",
        "failed" => "wallet.price_source.fetch.failed",
        _ => "wallet.price_source.fetch",
    };
    append_wallet_approval_audit(
        data_dir,
        WalletApprovalAuditInput {
            capsule_id: WALLET_CAPSULE_ID,
            event_type,
            principal_id: context.principal_id(),
            session_id: context.session_id(),
            request_id,
            result,
            reason,
        },
    )
}

pub(in crate::api::gateway) fn wallet_prices_from_coingecko_payload(
    payload: &serde_json::Value,
    _now: u64,
) -> anyhow::Result<BTreeMap<String, WalletPriceQuote>> {
    let mut prices = BTreeMap::new();
    for (symbol, id) in WALLET_PRICE_IDS {
        let Some(item) = payload.get(*id) else {
            continue;
        };
        let Some(usd) = item.get("usd").and_then(|value| value.as_f64()) else {
            continue;
        };
        let change_24h = item
            .get("usd_24h_change")
            .and_then(|value| value.as_f64())
            .unwrap_or(0.0);
        if usd.is_finite() && change_24h.is_finite() {
            prices.insert((*symbol).to_string(), WalletPriceQuote { usd, change_24h });
        }
    }
    if prices.is_empty() {
        anyhow::bail!("price source returned no supported assets");
    }
    Ok(prices)
}

pub(in crate::api::gateway) fn wallet_qr_svg(address: &str) -> anyhow::Result<String> {
    let address = address.trim();
    if address.is_empty()
        || address.len() > 256
        || address
            .chars()
            .any(|ch| ch.is_control() || ch.is_whitespace())
    {
        anyhow::bail!("invalid receive address");
    }
    let qr = qrcodegen::QrCode::encode_text(address, qrcodegen::QrCodeEcc::Medium)
        .map_err(|err| anyhow::anyhow!("could not encode receive QR: {err:?}"))?;
    let size = qr.size();
    let border = 3;
    let view_size = size + border * 2;
    let mut path = String::new();
    for y in 0..size {
        for x in 0..size {
            if qr.get_module(x, y) {
                path.push_str(&format!("M{} {}h1v1h-1z", x + border, y + border));
            }
        }
    }
    Ok(format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {view_size} {view_size}" shape-rendering="crispEdges" role="img" aria-label="Receive address QR"><rect width="100%" height="100%" fill="white"/><path d="{path}" fill="black"/></svg>"#
    ))
}

#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
#[test]
fn cached_prices_belong_to_one_home_while_it_lists_the_source() {
    let first = tempfile::tempdir().unwrap();
    let other = tempfile::tempdir().unwrap();
    let list = |home: &FsPath, enabled| {
        crate::carrier_www::set_policy(home, enabled, Some(vec!["api.coingecko.com".into()]))
            .unwrap();
    };
    let cached = WalletPriceCache {
        data_dir: first.path().to_path_buf(),
        as_of: now_ts(),
        prices: BTreeMap::new(),
    };
    list(first.path(), true);
    list(other.path(), true);
    assert!(cached.usable_by(first.path()));
    assert!(!cached.usable_by(other.path()));
    list(first.path(), false);
    assert!(!cached.usable_by(first.path()));
    list(first.path(), true);
    assert!(cached.usable_by(first.path()));
    crate::carrier_www::set_policy(first.path(), true, Some(vec![])).unwrap();
    assert!(!cached.usable_by(first.path()));
}

#[cfg(test)]
#[test]
fn prices_from_before_the_clock_was_put_back_are_not_current() {
    let cached = WalletPriceCache {
        data_dir: PathBuf::new(),
        as_of: 1_000,
        prices: BTreeMap::new(),
    };
    for (now, current) in [
        (1_000, true),
        (1_000 + WALLET_PRICE_CACHE_TTL_SECS, true),
        (1_001 + WALLET_PRICE_CACHE_TTL_SECS, false),
        (999, false),
        (0, false),
    ] {
        assert_eq!(cached.current_at(now), current, "{now}");
    }
}
