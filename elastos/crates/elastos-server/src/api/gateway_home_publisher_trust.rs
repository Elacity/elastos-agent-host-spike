//! Home owns per-key publisher approval. Requester secrets deliver a decision, never a grant.
use super::*;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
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
            let cid = input.cid;
            let change = AppChange::RemoveService { cid: cid.clone() };
            AppChange::owner(Some(&change), &state.data_dir, &headers)?;
            // Home's own page may also clear a request, or ask twice.
            let terminal = gateway_home_token::from_terminal(&headers);
            crate::provider_install::remove_service(&state.data_dir, &cid, terminal).await?;
            let message = "The service is removed. Its saved data stays on this computer.";
            let message = terminal.then_some(message);
            Ok(json!({"uninstalled": cid, "message": message}))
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
/// Home adds a publisher only while no update has the installation.
#[derive(Debug)]
struct UpdateNotFinished;
impl std::fmt::Display for UpdateNotFinished {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(
            "An update of Home has not finished yet. Trust this publisher when it has finished.",
        )
    }
}
impl std::error::Error for UpdateNotFinished {}
/// The approval is gone, and one Runtime did not answer when it was told.
#[derive(Debug)]
struct NotEveryAppStopped;
impl std::fmt::Display for NotEveryAppStopped {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("The publisher is no longer approved, but Home could not make sure that all its open apps have stopped. Restart Home.")
    }
}
impl std::error::Error for NotEveryAppStopped {}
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
            if error.is::<ConfigFailure>() || error.is::<UpdateNotFinished>() {
                StatusCode::INTERNAL_SERVER_ERROR
            } else if error.is::<NotEveryAppStopped>() {
                StatusCode::SERVICE_UNAVAILABLE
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
        add_request(&state.data_dir, input.did, input.app_name, hash)
    })
    .await
}
fn add_request(
    data_dir: &Path,
    did: String,
    app_name: String,
    secret_hash: [u8; 32],
) -> anyhow::Result<serde_json::Value> {
    let fingerprint = fingerprint(&did)?;
    anyhow::ensure!(
        !app_name.trim().is_empty()
            && app_name.len() <= 128
            && !app_name.chars().any(char::is_control),
        "invalid publisher app name"
    );
    let home = table(data_dir)?;
    let mut records = home
        .lock()
        .map_err(|_| anyhow::anyhow!("publisher request lock unavailable"))?;
    records.retain(|_, record| record.expires_at > now_ts());
    if let Some(existing) = records
        .values()
        .find(|record| record.did == did && record.state == "waiting")
    {
        return Ok(serde_json::to_value(existing)?);
    }
    anyhow::ensure!(records.len() < CAPACITY, "publisher request capacity");
    let record = PublisherRequest {
        request_id: gateway_home_token::uuid_like_token(),
        did,
        fingerprint,
        app_name,
        expires_at: now_ts().saturating_add(TTL),
        state: "waiting".into(),
        secret_hash,
    };
    let response = serde_json::to_value(&record)?;
    records.insert(record.request_id.clone(), record);
    Ok(response)
}
/// The owner chose Install in Marketplace. Home shows the same card as for a
/// terminal, but nobody waits with a secret. One card for each publisher.
pub(super) fn ask_owner(data_dir: &Path, did: &str, app_name: &str) -> anyhow::Result<()> {
    if waiting_publishers(data_dir)?.contains(did) {
        return Ok(());
    }
    let mut nobody = [0u8; 32];
    getrandom::getrandom(&mut nobody).map_err(|_| anyhow::anyhow!("random source unavailable"))?;
    add_request(data_dir, did.into(), app_name.into(), nobody).map(|_| ())
}
/// The publishers whose card waits for the owner. An approval is written down
/// before its card leaves this list.
pub(super) fn waiting_publishers(data_dir: &Path) -> anyhow::Result<HashSet<String>> {
    let home = table(data_dir)?;
    let records = home
        .lock()
        .map_err(|_| anyhow::anyhow!("publisher request lock unavailable"))?;
    let waiting =
        |record: &&PublisherRequest| record.state == "waiting" && record.expires_at > now_ts();
    let dids = records
        .values()
        .filter(waiting)
        .map(|record| record.did.clone());
    Ok(dids.collect())
}
fn is_waiting(record: &PublisherRequest) -> bool {
    record.expires_at > now_ts() && record.state == "waiting"
}

/// The ids that `waiting` shows now, for the event stream of an admin.
pub(super) fn waiting_ids(data_dir: &Path) -> anyhow::Result<Vec<String>> {
    let home = table(data_dir)?;
    let records = home
        .lock()
        .map_err(|_| anyhow::anyhow!("publisher request lock unavailable"))?;
    let waiting = records.values().filter(|record| is_waiting(record));
    Ok(waiting.map(|record| record.request_id.clone()).collect())
}

pub(super) async fn waiting(State(state): State<GatewayState>, headers: HeaderMap) -> Response {
    blocking(move || {
        if !gateway_home_cli_mint::owner_reads_questions(&state.data_dir, &headers)? {
            let waits = !waiting_publishers(&state.data_dir)?.is_empty();
            let sign_in = waits.then_some(SIGN_IN_WITH_PASSKEY);
            return Ok(json!({"requests": [], "trusted_publishers": [], "sign_in": sign_in}));
        }
        let home = table(&state.data_dir)?;
        let records = home
            .lock()
            .map_err(|_| anyhow::anyhow!("publisher request lock unavailable"))?;
        let requests: Vec<_> = records
            .values()
            .filter(|record| is_waiting(record))
            .cloned()
            .collect();
        drop(records);
        let config = read_config(&state.data_dir).map_err(|e| e.context(ConfigFailure))?;
        let mut trusted = config
            .get("trusted_publishers")
            .map_or(json!([]), |rows| json!(rows));
        // What stops when the owner takes the approval back.
        let installed =
            crate::app_install::list_installed_apps(&state.data_dir).unwrap_or_default();
        for row in trusted.as_array_mut().into_iter().flatten() {
            let theirs = installed
                .iter()
                .filter(|app| row["did"] == app.publisher_did);
            let names: Vec<_> = theirs.map(|app| app.app_name.clone()).collect();
            row["apps"] = json!(names);
        }
        Ok(json!({"requests": requests, "trusted_publishers": trusted}))
    })
    .await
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
    let intent = approval_intent(record);
    save_approval(data_dir, record, || {
        consume_passkey_step_up_token(
            data_dir,
            &input.step_up_token,
            &launch,
            60,
            OPERATION,
            &intent,
        )
    })?;
    Ok(json!({"approved": true, "did": record.did}))
}
/// Home has all that saving needs before it uses up the passkey approval, and
/// keeps it until the publisher is saved. An update starts before or after that.
fn save_approval(
    data_dir: &Path,
    record: &mut PublisherRequest,
    use_passkey_approval: impl FnOnce() -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    let writer = crate::config_file::Writer::adding(data_dir).map_err(|error| {
        if error.is::<crate::install_transaction::WriterUnavailable>() {
            error.context(UpdateNotFinished)
        } else {
            error.context(ConfigFailure)
        }
    })?;
    use_passkey_approval()?;
    write_trust(writer, &record.did, true)?;
    record.state = "approved".into();
    Ok(())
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
// Revoke boundary: revoking a publisher applies to every admission that starts
// after the atomic `config.toml` replace. An admission already in flight that
// took its trust reading before the replace is asked again before its app runs.
// What already runs of this publisher is stopped here, with every right it holds.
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
                let writer = crate::config_file::Writer::withdrawing(&state.data_dir)
                    .map_err(|error| error.context(ConfigFailure))?;
                write_trust(writer, &input.did, false)?;
                for record in records
                    .values_mut()
                    .filter(|record| record.did == input.did)
                {
                    record.state = "cancelled".into();
                }
                Ok(())
            })
            .await?;
            let stopped = super::gateway_home_runtime::enforce_home_revocations(&state.data_dir);
            let stopped = stopped.await;
            #[cfg(unix)]
            super::super::home_door::retire_ended(&state.data_dir);
            stopped.map_err(|error| error.context(NotEveryAppStopped))?;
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
fn write_trust(writer: crate::config_file::Writer, did: &str, approve: bool) -> anyhow::Result<()> {
    let fingerprint = fingerprint(did)?;
    let change = |config: &mut toml::Table| -> anyhow::Result<()> {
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
    };
    writer.change(change).map_err(|e| e.context(ConfigFailure))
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

    /// An update asks for the installation while Home checks the passkey.
    #[cfg(unix)]
    #[test]
    fn an_update_that_starts_beside_an_approval_does_not_use_up_the_passkey() {
        use crate::install_transaction::InstallationGuard;
        let home = tempfile::tempdir().unwrap();
        let bin = home.path().join("bin");
        std::fs::create_dir(&bin).unwrap();
        let bin = std::fs::canonicalize(bin).unwrap();
        std::fs::write(
            home.path().join("sources.json"),
            serde_json::to_vec(&json!({
                "schema": "elastos.trusted-sources/v1", "default_source": "fixture",
                "sources": [{"name": "fixture", "install_path": bin.join("elastos")}]
            }))
            .unwrap(),
        )
        .unwrap();
        let key = ed25519_dalek::SigningKey::from_bytes(&[37; 32]).verifying_key();
        let did = crate::crypto::encode_did_key(&key).unwrap();
        add_request(home.path(), did, "My first capsule".into(), [0; 32]).unwrap();
        let table = table(home.path()).unwrap();
        let mut records = table.lock().unwrap();
        let record = records.values_mut().next().unwrap();

        let mut update = None;
        save_approval(home.path(), record, || {
            update = InstallationGuard::acquire(&bin).ok();
            Ok(())
        })
        .unwrap();
        assert!(update.is_none(), "the update waits until Home has saved");
        assert_eq!(record.state, "approved");
        let saved = read_config(home.path()).unwrap();
        assert_eq!(saved["trusted_publishers"].as_array().unwrap().len(), 1);

        // An update that came first keeps the passkey approval whole. So does
        // another writer of the settings.
        let update = InstallationGuard::acquire(&bin).unwrap();
        let unused = || -> anyhow::Result<()> { panic!("the passkey approval is used up") };
        let error = save_approval(home.path(), record, unused).unwrap_err();
        assert!(error.is::<UpdateNotFinished>(), "{error:#}");
        drop(update);
        let settings = crate::config_file::Writer::withdrawing(home.path()).unwrap();
        let error = save_approval(home.path(), record, unused).unwrap_err();
        assert!(error.is::<ConfigFailure>(), "{error:#}");
        drop(settings);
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
}
