//! Home owns per-key publisher approval. Requester secrets deliver a decision, never a grant.
use super::*;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

const OPERATION: &str = "home.publisher-trust.approve";
const TTL: u64 = 300;
const CAPACITY: usize = 8;
type HomeTable = Arc<Mutex<HashMap<String, PublisherRequest>>>;
type Tables = HashMap<PathBuf, HomeTable>;
static TABLES: OnceLock<Mutex<Tables>> = OnceLock::new();
#[derive(Clone, Serialize)]
struct PublisherRequest {
    request_id: String,
    did: String,
    fingerprint: String,
    app_name: String,
    expires_at: u64,
    state: String,
    #[serde(skip)]
    secret_hash: [u8; 32],
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RequestBody {
    requester_secret: String,
    did: String,
    app_name: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ClaimBody {
    request_id: String,
    requester_secret: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct DecisionBody {
    request_id: String,
    #[serde(default)]
    step_up_token: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RevokeBody {
    did: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct UninstallBody {
    cid: String,
}

pub(super) async fn uninstall(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Json(input): Json<UninstallBody>,
) -> Response {
    // The task owns settlement even when the requesting connection closes.
    reply(
        tokio::spawn(async move {
            gateway_home_cli_mint::home_admin_context(&state.data_dir, &headers)?;
            crate::provider_install::uninstall_provider_bundle(&state.data_dir, &input.cid).await?;
            Ok(json!({"uninstalled": input.cid}))
        })
        .await
        .unwrap_or_else(|error| Err(error.into())),
    )
}

// The registry lock only selects a Home. Each Home owns its decision ordering.
fn table(data_dir: &Path) -> anyhow::Result<HomeTable> {
    let mut tables = TABLES
        .get_or_init(Default::default)
        .lock()
        .map_err(|_| anyhow::anyhow!("publisher registry lock unavailable"))?;
    Ok(tables
        .entry(crate::auth_state_files::home_key(data_dir))
        .or_default()
        .clone())
}
#[derive(Debug)]
struct ConfigFailure;
impl std::fmt::Display for ConfigFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Home could not read or save publisher approvals. Check config.toml and its lock, then try again.")
    }
}
impl std::error::Error for ConfigFailure {}
fn fingerprint(did: &str) -> anyhow::Result<String> {
    let key = crate::crypto::decode_did_key(did)?;
    let text = hex::encode(&Sha256::digest(key.as_bytes())[..8]);
    Ok(text
        .as_bytes()
        .chunks(4)
        .map(|chunk| std::str::from_utf8(chunk).unwrap_or_default())
        .collect::<Vec<_>>()
        .join("-"))
}
fn secret_hash(secret: &str) -> anyhow::Result<[u8; 32]> {
    anyhow::ensure!(
        (43..=128).contains(&secret.len())
            && secret
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'),
        "invalid publisher requester secret"
    );
    Ok(Sha256::digest(secret.as_bytes()).into())
}
fn reply(result: anyhow::Result<serde_json::Value>) -> Response {
    match result {
        Ok(value) => Json(value).into_response(),
        Err(error) => (
            if error.is::<ConfigFailure>() {
                StatusCode::INTERNAL_SERVER_ERROR
            } else if error
                .downcast_ref::<std::io::Error>()
                .is_some_and(|e| e.kind() == std::io::ErrorKind::WouldBlock)
            {
                StatusCode::CONFLICT
            } else if error.is::<std::io::Error>() {
                StatusCode::INTERNAL_SERVER_ERROR
            } else {
                StatusCode::FORBIDDEN
            },
            Json(json!({"error": error.to_string()})),
        )
            .into_response(),
    }
}
fn request_origin(headers: &HeaderMap) -> anyhow::Result<()> {
    anyhow::ensure!(
        gateway_frontdoor::cli_mint_request_origin_allowed(headers),
        "publisher request origin refused"
    );
    Ok(())
}
pub(super) async fn request(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Json(input): Json<RequestBody>,
) -> Response {
    blocking(move || {
        request_origin(&headers)?;
        let hash = secret_hash(&input.requester_secret)?;
        let fingerprint = fingerprint(&input.did)?;
        anyhow::ensure!(
            !input.app_name.trim().is_empty()
                && input.app_name.len() <= 128
                && !input.app_name.chars().any(char::is_control),
            "invalid publisher app name"
        );
        let home = table(&state.data_dir)?;
        let mut records = home
            .lock()
            .map_err(|_| anyhow::anyhow!("publisher request lock unavailable"))?;
        records.retain(|_, record| record.expires_at > now_ts());
        anyhow::ensure!(records.len() < CAPACITY, "publisher request capacity");
        let record = PublisherRequest {
            request_id: gateway_home_token::uuid_like_token(),
            did: input.did,
            fingerprint,
            app_name: input.app_name,
            expires_at: now_ts().saturating_add(TTL),
            state: "waiting".into(),
            secret_hash: hash,
        };
        let response = serde_json::to_value(&record)?;
        records.insert(record.request_id.clone(), record);
        Ok(response)
    })
    .await
}
pub(super) async fn waiting(State(state): State<GatewayState>, headers: HeaderMap) -> Response {
    blocking(move || {
        gateway_home_cli_mint::home_admin_context(&state.data_dir, &headers)?;
        let home = table(&state.data_dir)?;
        let records = home.lock().map_err(|_| anyhow::anyhow!("publisher request lock unavailable"))?;
        let requests: Vec<_> = records.values()
            .filter(|record| record.expires_at > now_ts() && record.state == "waiting")
            .cloned()
            .collect();
        drop(records);
        let config = read_config(&state.data_dir).map_err(|e| e.context(ConfigFailure))?;
        Ok(
            json!({"requests": requests, "trusted_publishers": config.get("trusted_publishers").cloned().unwrap_or_else(|| toml::Value::Array(vec![]))}),
        )
    }).await
}
pub(super) async fn claim(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Json(input): Json<ClaimBody>,
) -> Response {
    blocking(move || {
        request_origin(&headers)?;
        let hash = secret_hash(&input.requester_secret)?;
        let home = table(&state.data_dir)?;
        let records = home.lock().map_err(|_| anyhow::anyhow!("publisher request lock unavailable"))?;
        let record = records.get(&input.request_id)
            .ok_or_else(|| anyhow::anyhow!("publisher request unavailable"))?;
        anyhow::ensure!(
            record.secret_hash == hash && record.expires_at > now_ts(),
            "publisher request unavailable"
        );
        Ok(
            json!({"approved": record.state == "approved", "did": record.did, "state": record.state}),
        )
    }).await
}
pub(super) async fn approve(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Json(input): Json<DecisionBody>,
) -> Response {
    blocking(move || approve_request(&state.data_dir, &headers, input)).await
}
fn approve_request(
    data_dir: &Path,
    headers: &HeaderMap,
    input: DecisionBody,
) -> anyhow::Result<serde_json::Value> {
    let context = gateway_home_cli_mint::home_admin_context(data_dir, headers)?;
    let launch = gateway_home_token::require_home_launch_grant(data_dir, headers, HOME_CAPSULE_ID)?;
    require_hosted_step_up_launch(&context, &launch)?;
    let home = table(data_dir)?;
    let mut records = home
        .lock()
        .map_err(|_| anyhow::anyhow!("publisher request lock unavailable"))?;
    let record = records
        .get_mut(&input.request_id)
        .ok_or_else(|| anyhow::anyhow!("publisher request unavailable"))?;
    anyhow::ensure!(
        record.expires_at > now_ts() && record.state == "waiting",
        "publisher request is not waiting"
    );
    consume_passkey_step_up_token(
        data_dir,
        &input.step_up_token,
        &launch,
        60,
        OPERATION,
        &approval_intent(record),
    )?;
    write_trust(data_dir, &record.did, true)?;
    record.state = "approved".into();
    Ok(json!({"approved": true, "did": record.did}))
}
fn approval_intent(record: &PublisherRequest) -> serde_json::Value {
    json!({"request_id": record.request_id, "did": record.did, "fingerprint": record.fingerprint})
}
pub(super) async fn cancel(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Json(input): Json<DecisionBody>,
) -> Response {
    blocking(move || {
        gateway_home_cli_mint::home_admin_context(&state.data_dir, &headers)?;
        let home = table(&state.data_dir)?;
        let mut records = home
            .lock()
            .map_err(|_| anyhow::anyhow!("publisher request lock unavailable"))?;
        let record = records
            .get_mut(&input.request_id)
            .ok_or_else(|| anyhow::anyhow!("publisher request unavailable"))?;
        anyhow::ensure!(
            record.expires_at > now_ts() && record.state == "waiting",
            "publisher request is not waiting"
        );
        record.state = "cancelled".into();
        Ok(json!({"state": "cancelled"}))
    })
    .await
}
pub(super) async fn revoke(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Json(input): Json<RevokeBody>,
) -> Response {
    reply(
        tokio::spawn(async move {
            gateway_home_cli_mint::home_admin_context(&state.data_dir, &headers)?;
            crate::provider_install::revoke_publisher(&state.data_dir, &input.did, || {
                let home = table(&state.data_dir)?;
                let mut records = home
                    .lock()
                    .map_err(|_| anyhow::anyhow!("publisher request lock unavailable"))?;
                write_trust(&state.data_dir, &input.did, false)?;
                for record in records
                    .values_mut()
                    .filter(|record| record.did == input.did)
                {
                    record.state = "cancelled".into();
                }
                Ok(())
            })
            .await?;
            Ok(json!({"revoked": input.did}))
        })
        .await
        .unwrap_or_else(|error| Err(error.into())),
    )
}
fn read_config(data_dir: &Path) -> anyhow::Result<toml::Table> {
    let config = crate::config_file::read(data_dir)?;
    if let Some(value) = config.get("trusted_publishers") {
        let rows = value
            .as_array()
            .ok_or_else(|| anyhow::anyhow!("trusted_publishers must be an array"))?;
        for row in rows {
            let did = row
                .get("did")
                .and_then(toml::Value::as_str)
                .ok_or_else(|| anyhow::anyhow!("publisher DID missing"))?;
            anyhow::ensure!(
                row.get("fingerprint").and_then(toml::Value::as_str)
                    == Some(fingerprint(did)?.as_str()),
                "publisher fingerprint mismatch"
            );
            anyhow::ensure!(
                row.get("approved_at")
                    .and_then(toml::Value::as_integer)
                    .is_some_and(|time| time > 0),
                "publisher approval time missing"
            );
        }
    }
    Ok(config)
}
async fn blocking(
    work: impl FnOnce() -> anyhow::Result<serde_json::Value> + Send + 'static,
) -> Response {
    match tokio::task::spawn_blocking(work).await {
        Ok(result) => reply(result),
        Err(error) => reply(Err(error.into())),
    }
}
fn write_trust(data_dir: &Path, did: &str, approve: bool) -> anyhow::Result<()> {
    let fingerprint = fingerprint(did)?;
    crate::config_file::update(data_dir, |config| {
        let rows = config
            .entry("trusted_publishers")
            .or_insert_with(|| toml::Value::Array(vec![]))
            .as_array_mut()
            .ok_or_else(|| anyhow::anyhow!("trusted_publishers must be an array"))?;
        // One row per DID. Keep the first approval time when an already trusted key is approved again.
        let existing = rows
            .iter()
            .find(|row| row.get("did").and_then(toml::Value::as_str) == Some(did))
            .cloned();
        rows.retain(|row| row.get("did").and_then(toml::Value::as_str) != Some(did));
        if approve {
            let mut row = toml::Table::new();
            row.insert("did".into(), did.into());
            row.insert("fingerprint".into(), fingerprint.into());
            row.insert(
                "approved_at".into(),
                existing
                    .and_then(|row| row.get("approved_at").cloned())
                    .unwrap_or_else(|| toml::Value::Integer(now_ts() as i64)),
            );
            rows.push(toml::Value::Table(row));
        }
        Ok(())
    })
    .map_err(|e| e.context(ConfigFailure))
}

#[cfg(all(test, unix))]
pub(super) fn expire_for_test(data_dir: &Path, request_id: &str) {
    table(data_dir)
        .unwrap()
        .lock()
        .unwrap()
        .get_mut(request_id)
        .unwrap()
        .expires_at = now_ts() - 1;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn publisher_trust_operational_errors_report_retry_or_server_failure() {
        for (kind, expected) in [
            (std::io::ErrorKind::WouldBlock, StatusCode::CONFLICT),
            (
                std::io::ErrorKind::PermissionDenied,
                StatusCode::INTERNAL_SERVER_ERROR,
            ),
            (std::io::ErrorKind::Other, StatusCode::INTERNAL_SERVER_ERROR),
        ] {
            let error =
                anyhow::Error::from(std::io::Error::from(kind)).context("provider lifecycle");
            assert_eq!(reply(Err(error)).status(), expected);
        }
        assert_eq!(
            reply(Err(anyhow::anyhow!("owner refused"))).status(),
            StatusCode::FORBIDDEN
        );
    }

    #[test]
    fn publisher_trust_config_failure_takes_precedence_over_lock_contention() {
        let error = anyhow::Error::from(std::io::Error::from(std::io::ErrorKind::WouldBlock))
            .context(ConfigFailure)
            .context("config writer");
        assert_eq!(
            reply(Err(error)).status(),
            StatusCode::INTERNAL_SERVER_ERROR
        );
    }

    #[test]
    fn publisher_trust_registry_releases_global_lock_before_home_work() {
        let first = tempfile::tempdir().unwrap();
        let second = tempfile::tempdir().unwrap();
        let home = table(first.path()).unwrap();
        let held = home.lock().unwrap();
        // Another Home can enter while this Home consumes a proof or writes disk.
        let (send, receive) = std::sync::mpsc::channel();
        let other_path = second.path().to_path_buf();
        let worker = std::thread::spawn(move || send.send(table(&other_path)).unwrap());
        let result = receive.recv_timeout(std::time::Duration::from_secs(2));
        drop(held);
        worker.join().unwrap();
        let other = result
            .expect("Home work must leave the registry available")
            .unwrap();
        assert!(!Arc::ptr_eq(&home, &other));
        assert!(other.try_lock().is_ok());
        assert!(Arc::ptr_eq(&home, &table(first.path()).unwrap()));
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn provider_grants_r16_combined_revoke_error_preserves_http_status_types() {
        for config_failure in [false, true] {
            let home = tempfile::tempdir().unwrap();
            let cid = "bafybeihdwdcefgh4dqkjv67uzcmw7ojee6xedzdetojuzjevtenxquvyku";
            crate::provider_install::plant_pending_install_for_test(
                home.path(),
                crate::provider_install::InstallRequest {
                    bundle_cid: cid.into(),
                    publisher_did: "fixture".into(),
                    scheme: "example".into(),
                    operations: vec!["read".into()],
                    asks: vec![],
                    rights: vec![],
                },
            );
            let path = home.path().join("ElastOS/System/Auth/provider-grants.json");
            crate::auth::atomic_write(&path, b"{").unwrap();
            let error = crate::provider_install::revoke_publisher(home.path(), "fixture", || {
                let error = anyhow::Error::from(std::io::Error::new(
                    std::io::ErrorKind::WouldBlock,
                    "trust save fixture",
                ));
                Err(if config_failure {
                    error.context(ConfigFailure)
                } else {
                    error
                })
            })
            .await
            .unwrap_err();
            assert!(error.is::<std::io::Error>());
            assert_eq!(error.is::<ConfigFailure>(), config_failure);
            let message = error.to_string();
            assert!(
                message.contains("trust save fixture") || message.contains("publisher approvals"),
                "{message}"
            );
            assert!(message.contains("EOF"), "grant error missing: {message}");
            assert_eq!(
                reply(Err(error)).status(),
                if config_failure {
                    StatusCode::INTERNAL_SERVER_ERROR
                } else {
                    StatusCode::CONFLICT
                }
            );
        }
    }
}
