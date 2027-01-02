//! Content availability provider.
//!
//! This is the capsule-facing `elastos://content/*` contract. The first
//! implementation delegates bytes to the existing low-level IPFS/Kubo backend,
//! then asks the Carrier/provider availability plane to advertise or replicate
//! that CID without exposing raw IPFS/Kubo authority to ordinary capsules.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::OpenOptions;
use std::io::{BufRead, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use base64::Engine as _;
use elastos_runtime::provider::{
    Provider, ProviderByteRange, ProviderCarrierRoute, ProviderError, ProviderInvocation,
    ProviderInvocationTransport, ProviderProgress, ProviderRegistry, ProviderStreamOptions,
    ProviderTransfer, ResourceRequest, ResourceResponse, STAGED_CONTENT_PUBLISH_OP,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::Digest;

use crate::notifications::ShareRestoreNotice;

const AVAILABILITY_RECEIPT_SCHEMA: &str = "elastos.content.availability.receipt/v1";
const AVAILABILITY_RECEIPT_DOMAIN: &str = "elastos.content.availability.receipt.v1";
const HOLDER_SERVE_RECEIPT_SCHEMA: &str = "elastos.content.serve.receipt/v1";
const HOLDER_SERVE_RECEIPT_DOMAIN: &str = "elastos.content.serve.receipt.v1";
pub const MAX_FETCH_RECEIPT_ATTEMPTS: u8 = 8;
const FETCH_RECEIPT_SET_SCHEMA: &str = "elastos.content.fetch.receipt-set/v2";
const FETCH_RECEIPT_SET_DOMAIN: &str = "elastos.content.fetch.receipt-set.v2";
pub(crate) const FETCH_RECEIPT_SET_ATTESTATION: &str = "requester-signed-holder-countersigned";
const AVAILABILITY_DASHBOARD_SCHEMA: &str = "elastos.content.availability.dashboard/v1";
mod admission_receipt;
pub(crate) use admission_receipt::MINT_HANDOFF_PROTOCOL;
const CONTENT_ADMISSION_DOMAIN: &str = "elastos.content.admission.v1";
/// The policies a publisher sends when it asks one admitted peer to hold one
/// copy on itself. `carrier_replica` asks for the copy; `carrier_block_graph_import`
/// confirms one whose blocks the publisher has just delivered. Both are answered
/// by that peer's own verified pin.
/// See `ContentProvider::is_local_replica_request`.
pub(crate) const LOCAL_REPLICA_AVAILABILITY_POLICIES: [&str; 2] =
    ["carrier_replica", "carrier_block_graph_import"];
const CONTENT_ACCOUNTING_SCHEMA: &str = "elastos.content.accounting/v1";
const CONTENT_STORAGE_ACCOUNTING_LEDGER_SCHEMA: &str =
    "elastos.content.storage-accounting.ledger/v1";
const CONTENT_STORAGE_ACCOUNTING_ENTRY_SCHEMA: &str = "elastos.content.storage-accounting.entry/v1";
const CONTENT_STORAGE_QUOTA_SCHEMA: &str = "elastos.content.storage-quota/v1";
const CONTENT_FEDERATED_QUOTA_LEDGER_POLICY_SCHEMA: &str =
    "elastos.content.federated-quota-ledger-policy/v1";
const CONTENT_FEDERATED_QUOTA_LEDGER_EXCHANGE_REQUEST_SCHEMA: &str =
    "elastos.content.federated-quota-ledger.exchange-request/v1";
const CONTENT_FEDERATED_QUOTA_LEDGER_EXCHANGE_REQUEST_DOMAIN: &str =
    "elastos.content.federated-quota-ledger.exchange-request.v1";
const CONTENT_FEDERATED_QUOTA_LEDGER_EXCHANGE_RECEIPT_SCHEMA: &str =
    "elastos.content.federated-quota-ledger.exchange-receipt/v1";
const CONTENT_FEDERATED_QUOTA_LEDGER_EXCHANGE_RECEIPT_DOMAIN: &str =
    "elastos.content.federated-quota-ledger.exchange-receipt.v1";
const CONTENT_ADMISSION_SCHEMA: &str = "elastos.content.admission/v1";
const CONTENT_ABUSE_CONTROLS_SCHEMA: &str = "elastos.content.abuse-controls/v1";
const CONTENT_NETWORK_ABUSE_POLICY_SCHEMA: &str = "elastos.content.network-abuse-policy/v1";
const CONTENT_FEDERATED_ABUSE_CONTROL_EXCHANGE_REQUEST_SCHEMA: &str =
    "elastos.content.federated-abuse-control.exchange-request/v1";
const CONTENT_FEDERATED_ABUSE_CONTROL_EXCHANGE_REQUEST_DOMAIN: &str =
    "elastos.content.federated-abuse-control.exchange-request.v1";
const CONTENT_FEDERATED_ABUSE_CONTROL_EXCHANGE_RECEIPT_SCHEMA: &str =
    "elastos.content.federated-abuse-control.exchange-receipt/v1";
const CONTENT_FEDERATED_ABUSE_CONTROL_EXCHANGE_RECEIPT_DOMAIN: &str =
    "elastos.content.federated-abuse-control.exchange-receipt.v1";
const CONTENT_OPERATOR_DASHBOARD_SCHEMA: &str = "elastos.content.operator-dashboard/v1";
const CONTENT_FEDERATED_OPERATOR_ALERTING_POLICY_SCHEMA: &str =
    "elastos.content.federated-operator-alerting-policy/v1";
const CONTENT_OPERATOR_ALERT_SCHEMA: &str = "elastos.content.operator-alert/v1";
const CONTENT_OPERATOR_ALERT_RECEIPT_SCHEMA: &str = "elastos.content.operator-alert.receipt/v1";
const CONTENT_FEDERATED_OPERATOR_ALERT_EXCHANGE_REQUEST_SCHEMA: &str =
    "elastos.content.federated-operator-alert.exchange-request/v1";
const CONTENT_FEDERATED_OPERATOR_ALERT_EXCHANGE_RECEIPT_SCHEMA: &str =
    "elastos.content.federated-operator-alert.exchange-receipt/v1";
const CARRIER_PEER_ATTESTATION_EXCHANGE_POLICY_SCHEMA: &str =
    "elastos.carrier.peer-attestation-exchange-policy/v1";
const CONTENT_STORAGE_SETTLEMENT_POLICY_SCHEMA: &str =
    "elastos.content.storage-settlement-policy/v1";
const CONTENT_STORAGE_MARKET_ADMISSION_POLICY_SCHEMA: &str =
    "elastos.content.storage-market-admission-policy/v1";
const CONTENT_STORAGE_MARKET_ADMISSION_REQUEST_SCHEMA: &str =
    "elastos.content.storage-market-admission.request/v1";
const CONTENT_STORAGE_MARKET_ADMISSION_DECISION_SCHEMA: &str =
    "elastos.content.storage-market-admission.decision/v1";
const REPAIR_TASK_SCHEMA: &str = "elastos.content.repair-task/v1";
const REPAIR_WORKER_RUN_SCHEMA: &str = "elastos.content.repair-worker.run/v1";
const REPAIR_WORKER_ABUSE_CONTROLS_SCHEMA: &str = "elastos.content.repair-worker.abuse-controls/v1";
const REPAIR_FLEET_SCHEMA: &str = "elastos.content.repair-fleet/v1";
const EXTERNAL_REPAIR_FLEET_POLICY_SCHEMA: &str = "elastos.content.external-repair-fleet-policy/v1";
const EXTERNAL_REPAIR_FLEET_DISPATCH_REQUEST_SCHEMA: &str =
    "elastos.content.external-repair-fleet.dispatch-request/v1";
const EXTERNAL_REPAIR_FLEET_DISPATCH_RECEIPT_SCHEMA: &str =
    "elastos.content.external-repair-fleet.dispatch-receipt/v1";
const REPAIR_RETRY_DELAY_SECS: u64 = 5 * 60;
const REPAIR_HEALTH_CHECK_DELAY_SECS: u64 = 60 * 60;
const REPAIR_WORKER_DEFAULT_LIMIT: usize = 25;
const REPAIR_WORKER_MAX_LIMIT: usize = 100;
const REPAIR_WORKER_DEFAULT_MAX_ATTEMPTS: u32 = 3;
const REPAIR_WORKER_MAX_ATTEMPTS_LIMIT: u32 = 25;
const REPAIR_WORKER_DEFAULT_FAILURE_BUDGET: u32 = 10;
const REPAIR_WORKER_MAX_FAILURE_BUDGET: u32 = 100;
const IMPORT_EXACT_MAX_BYTES: usize = 64 * 1024 * 1024;
/// Publish policy that pins on this node only and never asks availability to replicate.
pub(crate) const LOCAL_PIN_AVAILABILITY_POLICY: &str = "local_pin";
const AVAILABILITY_DASHBOARD_REMOTE_ROW_LIMIT: usize = 10;
const OBJECT_MANIFEST_SCHEMA: &str = "elastos.content.object.manifest/v1";
const OBJECT_MANIFEST_PATH: &str = "_elastos_object.json";

pub const CONTENT_OBJECT_MANIFEST_PATH: &str = OBJECT_MANIFEST_PATH;
const MAX_LOCAL_OBJECT_DIRS: usize = 16;
const MAX_LOCAL_OBJECT_WALK_DEPTH: usize = 8;
// Bounds the one local object file Runtime reads whole: 4096 manifest entries.
pub(crate) const MAX_LOCAL_OBJECT_MANIFEST_BYTES: u64 = 1024 * 1024;
const LOCAL_OBJECT_WALK_SKIP: &[&str] = &[
    "ipfs-repo",
    "ipfs-in",
    "ipfs-out",
    "logs",
    "bin",
    "managed-runtimes",
    // Runtime-private model inventory. Admitted models are verified at
    // admission and this Home's Kubo does not hold them in 0.8.0; serving
    // them to peers is the holder role of #324.
    "model-preparation",
    "target",
    ".git",
];

// Library can withdraw a copy through a different ContentProvider on this Home.
pub(crate) static RESTORE_OR_WITHDRAW: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

pub struct ContentProvider {
    data_dir: PathBuf,
    registry: Weak<ProviderRegistry>,
    operator_alert_sink: Option<ContentOperatorAlertSink>,
    federated_abuse_control_exchange: Option<ContentFederatedAbuseControlExchangeClient>,
    federated_quota_ledger_exchange: Option<ContentFederatedQuotaLedgerExchangeClient>,
    federated_operator_alert_exchange: Option<ContentFederatedOperatorAlertExchangeClient>,
    storage_market_admission: Option<ContentStorageMarketAdmissionClient>,
    external_repair_fleet: Option<ContentExternalRepairFleetClient>,
}

#[derive(Default)]
pub struct ContentProviderExternalConfigs {
    pub operator_alert_sink: Option<Value>,
    pub storage_market_admission: Option<Value>,
    pub external_repair_fleet: Option<Value>,
    pub federated_operator_alert_exchange: Option<Value>,
    pub federated_quota_ledger_exchange: Option<Value>,
    pub federated_abuse_control_exchange: Option<Value>,
}

#[derive(Debug, Clone)]
struct ContentOperatorAlertSink {
    url: String,
    authorization: Option<String>,
    timeout_secs: u64,
}

#[derive(Debug, Clone)]
struct ContentFederatedAbuseControlExchangeClient {
    endpoints: Vec<ContentFederatedAbuseControlExchangeEndpoint>,
    quorum: usize,
}

#[derive(Debug, Clone)]
struct ContentFederatedAbuseControlExchangeEndpoint {
    id: String,
    url: String,
    authorization: Option<String>,
    timeout_secs: u64,
}

#[derive(Debug, Clone)]
struct ContentFederatedQuotaLedgerExchangeClient {
    endpoints: Vec<ContentFederatedQuotaLedgerExchangeEndpoint>,
    quorum: usize,
}

#[derive(Debug, Clone)]
struct ContentFederatedQuotaLedgerExchangeEndpoint {
    id: String,
    url: String,
    authorization: Option<String>,
    timeout_secs: u64,
}

#[derive(Debug, Clone)]
struct ContentFederatedOperatorAlertExchangeClient {
    url: String,
    authorization: Option<String>,
    timeout_secs: u64,
}

#[derive(Debug, Clone)]
struct ContentStorageMarketAdmissionClient {
    endpoints: Vec<ContentStorageMarketAdmissionEndpoint>,
    quorum: usize,
}

#[derive(Debug, Clone)]
struct ContentStorageMarketAdmissionEndpoint {
    id: String,
    url: String,
    authorization: Option<String>,
    timeout_secs: u64,
}

#[derive(Debug, Clone)]
struct ContentExternalRepairFleetClient {
    endpoints: Vec<ContentExternalRepairFleetEndpoint>,
    quorum: usize,
}

#[derive(Debug, Clone)]
struct ContentExternalRepairFleetEndpoint {
    id: String,
    url: String,
    authorization: Option<String>,
    timeout_secs: u64,
}

struct ContentFetchResult {
    payload: ContentFetchPayload,
    availability: Option<Value>,
    transfer: Option<Value>,
}

// The file stays local to a single availability call. Only a successful
// holder answer can put a file here, after verification and receipt checks.
tokio::task_local! {
    static AVAILABLE_FILE: std::cell::RefCell<Option<tokio::fs::File>>;
}

pub(crate) fn hand_off_file(file: tokio::fs::File) -> Option<tokio::fs::File> {
    let mut file = Some(file);
    let _ = AVAILABLE_FILE.try_with(|slot| slot.replace(file.take()));
    file
}

pub(crate) async fn receive_file(
    fetch: impl std::future::Future<Output = Result<Value, ProviderError>>,
) -> Result<(Value, Option<tokio::fs::File>), ProviderError> {
    AVAILABLE_FILE
        .scope(Default::default(), async {
            Ok((fetch.await?, AVAILABLE_FILE.with(|slot| slot.take())))
        })
        .await
}

// Only a final JSON byte response requires a complete base64 string.
pub(crate) async fn encode_file(file: tokio::fs::File) -> Result<String, ProviderError> {
    let mut file = file.into_std().await;
    tokio::task::spawn_blocking(move || {
        let mut out =
            base64::write::EncoderStringWriter::new(&base64::engine::general_purpose::STANDARD);
        std::io::copy(&mut file, &mut out)?;
        Ok(out.into_inner())
    })
    .await
    .map_err(|e| ProviderError::Provider(e.to_string()))?
}

enum ContentFetchPayload {
    File(tokio::fs::File),
    Bytes(String),
    Stream(Value),
}

/// The availability fallback's answer for one content fetch. A distinct-holder
/// refusal keeps its code and receipts, so the caller reports what was and was
/// not proven instead of a bare error.
enum AvailabilityFallback {
    Fetched(ContentFetchResult),
    Unavailable,
    Refused {
        code: String,
        message: String,
        data: Value,
    },
}

/// The content boundary's decision for one distinct-holder success answer.
/// The count comes from the receipts, not from a field on that answer.
enum DistinctHolderGate {
    /// The receipts name this CID and show enough distinct verified holders.
    Proven,
    /// At least one receipt was signed, and it does not prove the request.
    Refused { message: String, data: Value },
    /// Nothing signable was observed, so the bytes stay unreturned.
    Unproven,
}

fn distinct_holder_boundary_fallback(boundary: DistinctHolderGate) -> AvailabilityFallback {
    match boundary {
        DistinctHolderGate::Refused { message, data } => AvailabilityFallback::Refused {
            code: "carrier_fetch_distinct_holders".to_string(),
            message,
            data,
        },
        DistinctHolderGate::Unproven | DistinctHolderGate::Proven => {
            AvailabilityFallback::Unavailable
        }
    }
}

/// The caller's `min_distinct_holders`, when it is a count this mode can
/// prove. Absent and malformed values are `None`. The availability answer's
/// copy of the count is not consulted.
fn required_distinct_holders_from_caller(value: &Option<Value>) -> Option<u8> {
    let count = value.as_ref()?.as_u64()?;
    if (1..=u64::from(MAX_FETCH_RECEIPT_ATTEMPTS)).contains(&count) {
        u8::try_from(count).ok()
    } else {
        None
    }
}

fn distinct_holder_signer_dir(signer_data_dir: Option<&Path>) -> Result<&Path, ProviderError> {
    signer_data_dir.ok_or_else(|| {
        ProviderError::Provider("distinct-holder answers require the requester node key".into())
    })
}

/// Decode the receipt rows on an availability answer. A missing field, a
/// value that is not an array, or rows that are not receipts is `None`:
/// there is then nothing to sign.
fn decode_fetch_receipts(value: Option<&Value>) -> Option<Vec<FetchReceipt>> {
    let value = value?;
    if !value.is_array() {
        return None;
    }
    if value.as_array().is_some_and(|rows| rows.is_empty()) {
        return Some(Vec::new());
    }
    serde_json::from_value(value.clone()).ok()
}

#[derive(Debug, Clone)]
struct ContentFetchTransfer {
    transfer: ProviderTransfer,
    range: Option<ProviderByteRange>,
    progress: Option<ProviderProgress>,
    bounded_read: bool,
    max_bytes: Option<u64>,
    /// A local whole read or a capped prefix sets the backend's byte limit.
    whole_max_bytes: Option<u64>,
    /// After a local miss, ask only the holders Carrier knows now rather
    /// than wait for one to announce itself.
    known_holders_only: bool,
}

impl ContentFetchTransfer {
    fn from_request(request: &Value) -> Result<Self, ProviderError> {
        let transfer = match request
            .get("transfer")
            .and_then(|value| value.as_str())
            .unwrap_or("bytes")
        {
            "bytes" => ProviderTransfer::Bytes,
            "stream" => ProviderTransfer::Stream,
            "json" => {
                return Err(ProviderError::Provider(
                    "content fetch transfer must be bytes or stream".into(),
                ));
            }
            value => {
                return Err(ProviderError::Provider(format!(
                    "content fetch transfer must be bytes or stream, got {value}"
                )));
            }
        };
        let range = match request.get("range") {
            Some(range) => {
                let start = range
                    .get("start")
                    .and_then(|value| value.as_u64())
                    .ok_or_else(|| {
                        ProviderError::Provider("content fetch range requires start".into())
                    })?;
                let end = match range.get("end") {
                    Some(value) if value.is_null() => None,
                    Some(value) => Some(value.as_u64().ok_or_else(|| {
                        ProviderError::Provider(
                            "content fetch range end must be an unsigned integer".into(),
                        )
                    })?),
                    None => None,
                };
                Some(ProviderByteRange { start, end })
            }
            None => None,
        };
        let progress = match request.get("progress") {
            Some(progress) => {
                let request_id = progress
                    .get("request_id")
                    .and_then(|value| value.as_str())
                    .filter(|value| !value.trim().is_empty())
                    .ok_or_else(|| {
                        ProviderError::Provider("content fetch progress requires request_id".into())
                    })?;
                let expected_bytes = match progress.get("expected_bytes") {
                    Some(value) if value.is_null() => None,
                    Some(value) => Some(value.as_u64().ok_or_else(|| {
                        ProviderError::Provider(
                            "content fetch progress expected_bytes must be an unsigned integer"
                                .into(),
                        )
                    })?),
                    None => None,
                };
                Some(ProviderProgress {
                    request_id: request_id.to_string(),
                    expected_bytes,
                })
            }
            None => None,
        };
        let max_bytes = request
            .get("max_bytes")
            .map(|value| {
                value
                    .as_u64()
                    .filter(|n| (1..=65536).contains(n))
                    .ok_or_else(|| {
                        ProviderError::Provider("invalid complete metadata bound".into())
                    })
            })
            .transpose()?;
        if max_bytes.is_some()
            && (request.get("bounded_read") != Some(&Value::Bool(true))
                || request.get("path").and_then(Value::as_str) != Some(OBJECT_MANIFEST_PATH)
                || range.is_some()
                || progress.as_ref().and_then(|p| p.expected_bytes).is_some())
        {
            return Err(ProviderError::Provider(
                "complete metadata requires a local bounded whole index".into(),
            ));
        }
        let whole_max_bytes = request
            .get("whole_max_bytes")
            .map(|value| {
                value
                    .as_u64()
                    .filter(|n| (1..=elastos_common::MAX_WHOLE_CONTENT_BYTES as u64).contains(n))
                    .ok_or_else(|| ProviderError::Provider("invalid whole read bound".into()))
            })
            .transpose()?;
        if whole_max_bytes.is_some()
            && (request.get("local_only") != Some(&Value::Bool(true))
                || request.get("bounded_read").is_some()
                || max_bytes.is_some()
                || range.is_some())
        {
            return Err(ProviderError::Provider(
                "a whole read bound requires a local whole read".into(),
            ));
        }
        // A normal range slices the result even when the file is larger.
        // Only the capped helpers ask both backends to refuse a larger file.
        let whole_max_bytes = match request.get("capped_prefix") {
            None | Some(Value::Bool(false)) => whole_max_bytes,
            Some(Value::Bool(true)) => {
                let end = range
                    .filter(|r| r.start == 0)
                    .and_then(|r| r.end)
                    .filter(|_| request.get("bounded_read").is_none())
                    .ok_or_else(|| ProviderError::Provider("invalid capped prefix".into()))?;
                Some(
                    end.saturating_add(1)
                        .min(elastos_common::MAX_WHOLE_CONTENT_BYTES as u64),
                )
            }
            _ => {
                return Err(ProviderError::Provider(
                    "capped_prefix must be a boolean".into(),
                ))
            }
        };
        Ok(Self {
            transfer,
            range,
            progress,
            max_bytes,
            whole_max_bytes,
            known_holders_only: match request.get("known_holders_only") {
                None | Some(Value::Bool(false)) => false,
                Some(Value::Bool(true)) => true,
                _ => {
                    return Err(ProviderError::Provider(
                        "known_holders_only must be a boolean".into(),
                    ))
                }
            },
            bounded_read: match request.get("bounded_read") {
                None | Some(Value::Bool(false)) => false,
                Some(Value::Bool(true)) => true,
                _ => {
                    return Err(ProviderError::Provider(
                        "bounded_read must be a boolean".into(),
                    ))
                }
            },
        })
    }
}

impl ContentProvider {
    pub fn new(data_dir: PathBuf, registry: Weak<ProviderRegistry>) -> Self {
        Self::new_with_operator_alert_sink_config(data_dir, registry, None)
    }

    pub fn new_with_operator_alert_sink_config(
        data_dir: PathBuf,
        registry: Weak<ProviderRegistry>,
        operator_alert_sink_config: Option<Value>,
    ) -> Self {
        Self::new_with_operator_alert_and_storage_market_config(
            data_dir,
            registry,
            operator_alert_sink_config,
            None,
        )
    }

    pub fn new_with_operator_alert_and_storage_market_config(
        data_dir: PathBuf,
        registry: Weak<ProviderRegistry>,
        operator_alert_sink_config: Option<Value>,
        storage_market_admission_config: Option<Value>,
    ) -> Self {
        Self::new_with_operator_alert_storage_market_and_repair_fleet_config(
            data_dir,
            registry,
            operator_alert_sink_config,
            storage_market_admission_config,
            None,
        )
    }

    pub fn new_with_operator_alert_storage_market_and_repair_fleet_config(
        data_dir: PathBuf,
        registry: Weak<ProviderRegistry>,
        operator_alert_sink_config: Option<Value>,
        storage_market_admission_config: Option<Value>,
        external_repair_fleet_config: Option<Value>,
    ) -> Self {
        Self::new_with_operator_alert_storage_market_repair_fleet_and_alert_exchange_config(
            data_dir,
            registry,
            operator_alert_sink_config,
            storage_market_admission_config,
            external_repair_fleet_config,
            None,
        )
    }

    pub fn new_with_operator_alert_storage_market_repair_fleet_and_alert_exchange_config(
        data_dir: PathBuf,
        registry: Weak<ProviderRegistry>,
        operator_alert_sink_config: Option<Value>,
        storage_market_admission_config: Option<Value>,
        external_repair_fleet_config: Option<Value>,
        federated_operator_alert_exchange_config: Option<Value>,
    ) -> Self {
        Self::new_with_operator_alert_storage_market_repair_fleet_alert_exchange_and_quota_ledger_config(
            data_dir,
            registry,
            operator_alert_sink_config,
            storage_market_admission_config,
            external_repair_fleet_config,
            federated_operator_alert_exchange_config,
            None,
        )
    }

    pub fn new_with_operator_alert_storage_market_repair_fleet_alert_exchange_and_quota_ledger_config(
        data_dir: PathBuf,
        registry: Weak<ProviderRegistry>,
        operator_alert_sink_config: Option<Value>,
        storage_market_admission_config: Option<Value>,
        external_repair_fleet_config: Option<Value>,
        federated_operator_alert_exchange_config: Option<Value>,
        federated_quota_ledger_exchange_config: Option<Value>,
    ) -> Self {
        Self::new_with_external_configs(
            data_dir,
            registry,
            ContentProviderExternalConfigs {
                operator_alert_sink: operator_alert_sink_config,
                storage_market_admission: storage_market_admission_config,
                external_repair_fleet: external_repair_fleet_config,
                federated_operator_alert_exchange: federated_operator_alert_exchange_config,
                federated_quota_ledger_exchange: federated_quota_ledger_exchange_config,
                federated_abuse_control_exchange: None,
            },
        )
    }

    pub fn new_with_external_configs(
        data_dir: PathBuf,
        registry: Weak<ProviderRegistry>,
        configs: ContentProviderExternalConfigs,
    ) -> Self {
        let operator_alert_sink = configs.operator_alert_sink.and_then(|config| {
            match ContentOperatorAlertSink::from_config(config) {
                Ok(sink) => Some(sink),
                Err(err) => {
                    tracing::warn!("content operator alert sink disabled: {}", err);
                    None
                }
            }
        });
        let storage_market_admission = configs.storage_market_admission.and_then(|config| {
            match ContentStorageMarketAdmissionClient::from_config(config) {
                Ok(client) => Some(client),
                Err(err) => {
                    tracing::warn!("content storage-market admission disabled: {}", err);
                    None
                }
            }
        });
        let external_repair_fleet = configs.external_repair_fleet.and_then(|config| {
            match ContentExternalRepairFleetClient::from_config(config) {
                Ok(client) => Some(client),
                Err(err) => {
                    tracing::warn!("content external repair fleet disabled: {}", err);
                    None
                }
            }
        });
        let federated_operator_alert_exchange =
            configs
                .federated_operator_alert_exchange
                .and_then(
                    |config| match ContentFederatedOperatorAlertExchangeClient::from_config(config)
                    {
                        Ok(sink) => Some(sink),
                        Err(err) => {
                            tracing::warn!(
                                "content federated operator alert exchange disabled: {}",
                                err
                            );
                            None
                        }
                    },
                );
        let federated_abuse_control_exchange =
            configs.federated_abuse_control_exchange.and_then(|config| {
                match ContentFederatedAbuseControlExchangeClient::from_config(config) {
                    Ok(client) => Some(client),
                    Err(err) => {
                        tracing::warn!(
                            "content federated abuse-control exchange disabled: {}",
                            err
                        );
                        None
                    }
                }
            });
        let federated_quota_ledger_exchange =
            configs.federated_quota_ledger_exchange.and_then(|config| {
                match ContentFederatedQuotaLedgerExchangeClient::from_config(config) {
                    Ok(client) => Some(client),
                    Err(err) => {
                        tracing::warn!("content federated quota-ledger exchange disabled: {}", err);
                        None
                    }
                }
            });
        Self {
            data_dir,
            registry,
            operator_alert_sink,
            federated_abuse_control_exchange,
            federated_quota_ledger_exchange,
            federated_operator_alert_exchange,
            storage_market_admission,
            external_repair_fleet,
        }
    }

    fn registry(&self) -> Result<Arc<ProviderRegistry>, ProviderError> {
        self.registry.upgrade().ok_or_else(|| {
            ProviderError::Provider("content provider registry unavailable".to_string())
        })
    }

    fn effective_publisher_did(
        &self,
        requested_publisher_did: Option<&str>,
    ) -> Result<String, ProviderError> {
        if let Some(publisher_did) =
            requested_publisher_did.filter(|value| !value.trim().is_empty())
        {
            return Ok(publisher_did.to_string());
        }

        let default_did = elastos_identity::runtime_did(&self.data_dir).map_err(|err| {
            ProviderError::Provider(format!("content default publisher DID unavailable: {err}"))
        })?;
        Ok(default_did)
    }
}

impl ContentOperatorAlertSink {
    fn from_config(config: Value) -> Result<Self, String> {
        let payload = config
            .get("extra")
            .filter(|extra| !extra.is_null())
            .unwrap_or(&config);
        let url = payload
            .get("url")
            .or_else(|| payload.get("endpoint_url"))
            .and_then(|value| value.as_str())
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .ok_or_else(|| "content operator alert sink requires url".to_string())?;
        validate_operator_alert_sink_url(url)?;
        let authorization = payload
            .get("authorization")
            .and_then(|value| value.as_str())
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string);
        if let Some(value) = &authorization {
            validate_operator_alert_header_value(value)?;
        }
        let timeout_secs = payload
            .get("timeout_secs")
            .and_then(|value| value.as_u64())
            .unwrap_or(5)
            .clamp(1, 60);
        Ok(Self {
            url: url.to_string(),
            authorization,
            timeout_secs,
        })
    }

    fn redacted_status_json(&self) -> Value {
        let parsed = url::Url::parse(&self.url).ok();
        json!({
            "configured": true,
            "delivery": "provider_local_webhook",
            "scheme": parsed.as_ref().map(|url| url.scheme()).unwrap_or("unknown"),
            "host": parsed
                .as_ref()
                .and_then(|url| url.host_str())
                .unwrap_or("unknown"),
            "port": parsed.as_ref().and_then(|url| url.port()),
            "path_configured": parsed
                .as_ref()
                .map(|url| !url.path().trim_matches('/').is_empty())
                .unwrap_or(false),
            "authorization_configured": self.authorization.is_some(),
            "timeout_secs": self.timeout_secs,
            "credential_exposed": false,
        })
    }

    async fn deliver(&self, alert: &Value) -> Result<Value, String> {
        let client = crate::tls_provider::reqwest_client_builder()
            .timeout(Duration::from_secs(self.timeout_secs))
            .build()
            .map_err(|err| format!("operator alert client build failed: {err}"))?;
        let mut request = client.post(&self.url).json(alert);
        if let Some(authorization) = &self.authorization {
            request = request.header("Authorization", authorization);
        }
        let response = request
            .send()
            .await
            .map_err(|err| format!("operator alert delivery failed: {err}"))?;
        let status = response.status();
        if status.is_success() {
            Ok(json!({
                "configured": true,
                "delivered": true,
                "status": "delivered",
                "http_status": status.as_u16(),
                "sink": self.redacted_status_json(),
            }))
        } else {
            Err(format!(
                "operator alert sink returned HTTP {}",
                status.as_u16()
            ))
        }
    }
}

impl ContentFederatedAbuseControlExchangeClient {
    fn from_config(config: Value) -> Result<Self, String> {
        let payload = config
            .get("extra")
            .filter(|extra| !extra.is_null())
            .unwrap_or(&config);
        let default_authorization = payload
            .get("authorization")
            .and_then(|value| value.as_str())
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string);
        if let Some(value) = &default_authorization {
            validate_operator_alert_header_value(value)?;
        }
        let default_timeout_secs = payload
            .get("timeout_secs")
            .and_then(|value| value.as_u64())
            .unwrap_or(5)
            .clamp(1, 60);
        let endpoints = match payload.get("endpoints").and_then(|value| value.as_array()) {
            Some(values) if !values.is_empty() => values
                .iter()
                .enumerate()
                .map(|(index, endpoint)| {
                    ContentFederatedAbuseControlExchangeEndpoint::from_config(
                        endpoint,
                        index,
                        default_authorization.as_deref(),
                        default_timeout_secs,
                    )
                })
                .collect::<Result<Vec<_>, _>>()?,
            _ => vec![ContentFederatedAbuseControlExchangeEndpoint::from_config(
                payload,
                0,
                default_authorization.as_deref(),
                default_timeout_secs,
            )?],
        };
        if endpoints.len() > 5 {
            return Err(
                "content federated abuse-control exchange supports at most 5 endpoints".to_string(),
            );
        }
        let quorum = payload
            .get("quorum")
            .or_else(|| payload.get("required_quorum"))
            .and_then(|value| value.as_u64())
            .map(|value| value as usize)
            .unwrap_or(endpoints.len());
        if quorum == 0 || quorum > endpoints.len() {
            return Err(format!(
                "content federated abuse-control exchange quorum must be between 1 and {}",
                endpoints.len()
            ));
        }
        Ok(Self { endpoints, quorum })
    }

    fn redacted_status_json(&self) -> Value {
        let first = self.endpoints.first();
        let parsed = first.and_then(|endpoint| url::Url::parse(&endpoint.url).ok());
        json!({
            "configured": true,
            "delivery": "federated_abuse_control_exchange",
            "endpoint_count": self.endpoints.len(),
            "multi_endpoint": self.endpoints.len() > 1,
            "quorum_required": self.quorum,
            "endpoints": self
                .endpoints
                .iter()
                .map(ContentFederatedAbuseControlExchangeEndpoint::redacted_status_json)
                .collect::<Vec<_>>(),
            "scheme": parsed.as_ref().map(|url| url.scheme()).unwrap_or("unknown"),
            "host": parsed
                .as_ref()
                .and_then(|url| url.host_str())
                .unwrap_or("unknown"),
            "port": parsed.as_ref().and_then(|url| url.port()),
            "path_configured": parsed
                .as_ref()
                .map(|url| !url.path().trim_matches('/').is_empty())
                .unwrap_or(false),
            "authorization_configured": self
                .endpoints
                .iter()
                .any(|endpoint| endpoint.authorization.is_some()),
            "timeout_secs": first.map(|endpoint| endpoint.timeout_secs).unwrap_or(0),
            "credential_exposed": false,
        })
    }

    async fn exchange(&self, signed_request: &Value) -> Result<Value, String> {
        let mut endpoint_receipts = Vec::new();
        let mut accepted_receipts = 0_usize;
        let mut rejected_receipts = 0_usize;
        let mut failed_receipts = 0_usize;
        let mut verified_receipts = 0_usize;
        let mut first_verified_signed_receipt = None;
        let mut reasons = Vec::new();

        for endpoint in &self.endpoints {
            let receipt = endpoint
                .exchange(signed_request)
                .await
                .unwrap_or_else(|err| {
                    failed_receipts = failed_receipts.saturating_add(1);
                    federated_abuse_control_endpoint_unavailable(err, endpoint)
                });
            if receipt
                .get("accepted")
                .and_then(|value| value.as_bool())
                .unwrap_or(false)
            {
                accepted_receipts = accepted_receipts.saturating_add(1);
            } else if receipt
                .get("signed_receipt")
                .and_then(|value| value.get("verified"))
                .and_then(|value| value.as_bool())
                .unwrap_or(false)
            {
                rejected_receipts = rejected_receipts.saturating_add(1);
            }
            if receipt
                .get("signed_receipt")
                .and_then(|value| value.get("verified"))
                .and_then(|value| value.as_bool())
                .unwrap_or(false)
            {
                verified_receipts = verified_receipts.saturating_add(1);
                if first_verified_signed_receipt.is_none() {
                    first_verified_signed_receipt = receipt.get("signed_receipt").cloned();
                }
            }
            if let Some(reason) = receipt.get("reason").and_then(|value| value.as_str()) {
                reasons.push(reason.to_string());
            }
            endpoint_receipts.push(receipt);
        }

        let accepted = accepted_receipts >= self.quorum;
        let reason = if accepted {
            format!(
                "federated abuse-control quorum accepted: {accepted_receipts}/{} verified endpoints accepted",
                self.endpoints.len()
            )
        } else if reasons.is_empty() {
            format!(
                "federated abuse-control quorum rejected: {accepted_receipts}/{} accepted, quorum {}",
                self.endpoints.len(),
                self.quorum
            )
        } else {
            format!(
                "federated abuse-control quorum rejected: {accepted_receipts}/{} accepted, quorum {}; {}",
                self.endpoints.len(),
                self.quorum,
                reasons.join("; ")
            )
        };
        let mut signed_receipt = first_verified_signed_receipt.unwrap_or_else(|| {
            json!({
                "verified": false,
            })
        });
        signed_receipt["verified"] = Value::Bool(verified_receipts > 0);
        signed_receipt["verified_receipts"] = Value::from(verified_receipts);

        Ok(json!({
            "schema": CONTENT_FEDERATED_ABUSE_CONTROL_EXCHANGE_RECEIPT_SCHEMA,
            "policy": "configured_federated_abuse_control_exchange",
            "provider": "content-provider",
            "scope": "content-availability",
            "configured": true,
            "accepted": accepted,
            "status": if accepted { "accepted" } else { "rejected" },
            "exchange": self.redacted_status_json(),
            "quorum": {
                "required": self.quorum,
                "endpoint_count": self.endpoints.len(),
                "accepted": accepted_receipts,
                "rejected": rejected_receipts,
                "failed": failed_receipts,
                "verified": verified_receipts,
            },
            "endpoint_receipts": endpoint_receipts,
            "signed_receipt": signed_receipt,
            "reason": reason,
            "credential_exposed": false,
            "app_visible": false,
        }))
    }
}

impl ContentFederatedAbuseControlExchangeEndpoint {
    fn from_config(
        payload: &Value,
        index: usize,
        default_authorization: Option<&str>,
        default_timeout_secs: u64,
    ) -> Result<Self, String> {
        let url = payload
            .get("url")
            .or_else(|| payload.get("exchange_url"))
            .or_else(|| payload.get("endpoint_url"))
            .and_then(|value| value.as_str())
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .ok_or_else(|| {
                "content federated abuse-control exchange endpoint requires url".to_string()
            })?;
        validate_operator_alert_sink_url(url)?;
        let authorization = payload
            .get("authorization")
            .and_then(|value| value.as_str())
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .or(default_authorization)
            .map(str::to_string);
        if let Some(value) = &authorization {
            validate_operator_alert_header_value(value)?;
        }
        let timeout_secs = payload
            .get("timeout_secs")
            .and_then(|value| value.as_u64())
            .unwrap_or(default_timeout_secs)
            .clamp(1, 60);
        let id = payload
            .get("id")
            .or_else(|| payload.get("provider_id"))
            .and_then(|value| value.as_str())
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| format!("abuse-control-{}", index + 1));
        Ok(Self {
            id,
            url: url.to_string(),
            authorization,
            timeout_secs,
        })
    }

    fn redacted_status_json(&self) -> Value {
        let parsed = url::Url::parse(&self.url).ok();
        json!({
            "id": self.id,
            "scheme": parsed.as_ref().map(|url| url.scheme()).unwrap_or("unknown"),
            "host": parsed
                .as_ref()
                .and_then(|url| url.host_str())
                .unwrap_or("unknown"),
            "port": parsed.as_ref().and_then(|url| url.port()),
            "path_configured": parsed
                .as_ref()
                .map(|url| !url.path().trim_matches('/').is_empty())
                .unwrap_or(false),
            "authorization_configured": self.authorization.is_some(),
            "timeout_secs": self.timeout_secs,
            "credential_exposed": false,
        })
    }

    async fn exchange(&self, signed_request: &Value) -> Result<Value, String> {
        let client = crate::tls_provider::reqwest_client_builder()
            .timeout(Duration::from_secs(self.timeout_secs))
            .build()
            .map_err(|err| {
                format!("federated abuse-control exchange client build failed: {err}")
            })?;
        let mut request = client.post(&self.url).json(signed_request);
        if let Some(authorization) = &self.authorization {
            request = request.header("Authorization", authorization);
        }
        let response = request
            .send()
            .await
            .map_err(|err| format!("federated abuse-control exchange request failed: {err}"))?;
        let status = response.status();
        if !status.is_success() {
            return Err(format!(
                "federated abuse-control exchange returned HTTP {}",
                status.as_u16()
            ));
        }
        let response_json = response.json::<Value>().await.map_err(|err| {
            format!("federated abuse-control exchange response decode failed: {err}")
        })?;
        federated_abuse_control_exchange_receipt_from_response(
            &response_json,
            self.redacted_status_json(),
            status.as_u16(),
        )
    }
}

impl ContentFederatedQuotaLedgerExchangeClient {
    fn from_config(config: Value) -> Result<Self, String> {
        let payload = config
            .get("extra")
            .filter(|extra| !extra.is_null())
            .unwrap_or(&config);
        let default_authorization = payload
            .get("authorization")
            .and_then(|value| value.as_str())
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string);
        if let Some(value) = &default_authorization {
            validate_operator_alert_header_value(value)?;
        }
        let default_timeout_secs = payload
            .get("timeout_secs")
            .and_then(|value| value.as_u64())
            .unwrap_or(5)
            .clamp(1, 60);
        let endpoints = match payload.get("endpoints").and_then(|value| value.as_array()) {
            Some(values) if !values.is_empty() => values
                .iter()
                .enumerate()
                .map(|(index, endpoint)| {
                    ContentFederatedQuotaLedgerExchangeEndpoint::from_config(
                        endpoint,
                        index,
                        default_authorization.as_deref(),
                        default_timeout_secs,
                    )
                })
                .collect::<Result<Vec<_>, _>>()?,
            _ => vec![ContentFederatedQuotaLedgerExchangeEndpoint::from_config(
                payload,
                0,
                default_authorization.as_deref(),
                default_timeout_secs,
            )?],
        };
        if endpoints.len() > 5 {
            return Err(
                "content federated quota-ledger exchange supports at most 5 endpoints".to_string(),
            );
        }
        let quorum = payload
            .get("quorum")
            .or_else(|| payload.get("required_quorum"))
            .and_then(|value| value.as_u64())
            .map(|value| value as usize)
            .unwrap_or(endpoints.len());
        if quorum == 0 || quorum > endpoints.len() {
            return Err(format!(
                "content federated quota-ledger exchange quorum must be between 1 and {}",
                endpoints.len()
            ));
        }
        Ok(Self { endpoints, quorum })
    }

    fn redacted_status_json(&self) -> Value {
        let first = self.endpoints.first();
        let parsed = first.and_then(|endpoint| url::Url::parse(&endpoint.url).ok());
        json!({
            "configured": true,
            "delivery": "federated_quota_ledger_exchange",
            "endpoint_count": self.endpoints.len(),
            "multi_endpoint": self.endpoints.len() > 1,
            "quorum_required": self.quorum,
            "endpoints": self
                .endpoints
                .iter()
                .map(ContentFederatedQuotaLedgerExchangeEndpoint::redacted_status_json)
                .collect::<Vec<_>>(),
            "scheme": parsed.as_ref().map(|url| url.scheme()).unwrap_or("unknown"),
            "host": parsed
                .as_ref()
                .and_then(|url| url.host_str())
                .unwrap_or("unknown"),
            "port": parsed.as_ref().and_then(|url| url.port()),
            "path_configured": parsed
                .as_ref()
                .map(|url| !url.path().trim_matches('/').is_empty())
                .unwrap_or(false),
            "authorization_configured": self
                .endpoints
                .iter()
                .any(|endpoint| endpoint.authorization.is_some()),
            "timeout_secs": first.map(|endpoint| endpoint.timeout_secs).unwrap_or(0),
            "credential_exposed": false,
        })
    }

    async fn exchange(&self, signed_request: &Value) -> Result<Value, String> {
        let mut endpoint_receipts = Vec::new();
        let mut accepted_receipts = 0_usize;
        let mut rejected_receipts = 0_usize;
        let mut failed_receipts = 0_usize;
        let mut verified_receipts = 0_usize;
        let mut reasons = Vec::new();

        for endpoint in &self.endpoints {
            let receipt = endpoint
                .exchange(signed_request)
                .await
                .unwrap_or_else(|err| {
                    failed_receipts = failed_receipts.saturating_add(1);
                    federated_quota_ledger_endpoint_unavailable(err, endpoint)
                });
            if receipt
                .get("accepted")
                .and_then(|value| value.as_bool())
                .unwrap_or(false)
            {
                accepted_receipts = accepted_receipts.saturating_add(1);
            } else if receipt
                .get("signed_receipt")
                .and_then(|value| value.get("verified"))
                .and_then(|value| value.as_bool())
                .unwrap_or(false)
            {
                rejected_receipts = rejected_receipts.saturating_add(1);
            }
            if receipt
                .get("signed_receipt")
                .and_then(|value| value.get("verified"))
                .and_then(|value| value.as_bool())
                .unwrap_or(false)
            {
                verified_receipts = verified_receipts.saturating_add(1);
            }
            if let Some(reason) = receipt.get("reason").and_then(|value| value.as_str()) {
                reasons.push(reason.to_string());
            }
            endpoint_receipts.push(receipt);
        }

        let accepted = accepted_receipts >= self.quorum;
        let reason = if accepted {
            format!(
                "federated quota-ledger quorum accepted: {accepted_receipts}/{} verified endpoints accepted",
                self.endpoints.len()
            )
        } else if reasons.is_empty() {
            format!(
                "federated quota-ledger quorum rejected: {accepted_receipts}/{} accepted, quorum {}",
                self.endpoints.len(),
                self.quorum
            )
        } else {
            format!(
                "federated quota-ledger quorum rejected: {accepted_receipts}/{} accepted, quorum {}; {}",
                self.endpoints.len(),
                self.quorum,
                reasons.join("; ")
            )
        };

        Ok(json!({
            "schema": CONTENT_FEDERATED_QUOTA_LEDGER_EXCHANGE_RECEIPT_SCHEMA,
            "policy": "configured_federated_quota_ledger_exchange",
            "provider": "content-provider",
            "scope": "content-availability",
            "configured": true,
            "accepted": accepted,
            "status": if accepted { "accepted" } else { "rejected" },
            "exchange": self.redacted_status_json(),
            "quorum": {
                "required": self.quorum,
                "endpoint_count": self.endpoints.len(),
                "accepted": accepted_receipts,
                "rejected": rejected_receipts,
                "failed": failed_receipts,
                "verified": verified_receipts,
            },
            "endpoint_receipts": endpoint_receipts,
            "signed_receipt": {
                "verified": verified_receipts > 0,
                "verified_receipts": verified_receipts,
            },
            "reason": reason,
            "credential_exposed": false,
            "app_visible": false,
        }))
    }
}

impl ContentFederatedQuotaLedgerExchangeEndpoint {
    fn from_config(
        payload: &Value,
        index: usize,
        default_authorization: Option<&str>,
        default_timeout_secs: u64,
    ) -> Result<Self, String> {
        let url = payload
            .get("url")
            .or_else(|| payload.get("exchange_url"))
            .or_else(|| payload.get("endpoint_url"))
            .and_then(|value| value.as_str())
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .ok_or_else(|| {
                "content federated quota-ledger exchange endpoint requires url".to_string()
            })?;
        validate_operator_alert_sink_url(url)?;
        let authorization = payload
            .get("authorization")
            .and_then(|value| value.as_str())
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .or(default_authorization)
            .map(str::to_string);
        if let Some(value) = &authorization {
            validate_operator_alert_header_value(value)?;
        }
        let timeout_secs = payload
            .get("timeout_secs")
            .and_then(|value| value.as_u64())
            .unwrap_or(default_timeout_secs)
            .clamp(1, 60);
        let id = payload
            .get("id")
            .or_else(|| payload.get("provider_id"))
            .and_then(|value| value.as_str())
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| format!("quota-ledger-{}", index + 1));
        Ok(Self {
            id,
            url: url.to_string(),
            authorization,
            timeout_secs,
        })
    }

    fn redacted_status_json(&self) -> Value {
        let parsed = url::Url::parse(&self.url).ok();
        json!({
            "id": self.id,
            "scheme": parsed.as_ref().map(|url| url.scheme()).unwrap_or("unknown"),
            "host": parsed
                .as_ref()
                .and_then(|url| url.host_str())
                .unwrap_or("unknown"),
            "port": parsed.as_ref().and_then(|url| url.port()),
            "path_configured": parsed
                .as_ref()
                .map(|url| !url.path().trim_matches('/').is_empty())
                .unwrap_or(false),
            "authorization_configured": self.authorization.is_some(),
            "timeout_secs": self.timeout_secs,
            "credential_exposed": false,
        })
    }

    async fn exchange(&self, signed_request: &Value) -> Result<Value, String> {
        let client = crate::tls_provider::reqwest_client_builder()
            .timeout(Duration::from_secs(self.timeout_secs))
            .build()
            .map_err(|err| format!("federated quota-ledger exchange client build failed: {err}"))?;
        let mut request = client.post(&self.url).json(signed_request);
        if let Some(authorization) = &self.authorization {
            request = request.header("Authorization", authorization);
        }
        let response = request
            .send()
            .await
            .map_err(|err| format!("federated quota-ledger exchange request failed: {err}"))?;
        let status = response.status();
        if !status.is_success() {
            return Err(format!(
                "federated quota-ledger exchange returned HTTP {}",
                status.as_u16()
            ));
        }
        let response_json = response.json::<Value>().await.map_err(|err| {
            format!("federated quota-ledger exchange response decode failed: {err}")
        })?;
        federated_quota_ledger_exchange_receipt_from_response(
            &response_json,
            self.redacted_status_json(),
            status.as_u16(),
        )
    }
}

impl ContentFederatedOperatorAlertExchangeClient {
    fn from_config(config: Value) -> Result<Self, String> {
        let payload = config
            .get("extra")
            .filter(|extra| !extra.is_null())
            .unwrap_or(&config);
        let url = payload
            .get("url")
            .or_else(|| payload.get("exchange_url"))
            .or_else(|| payload.get("endpoint_url"))
            .and_then(|value| value.as_str())
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .ok_or_else(|| "content federated operator alert exchange requires url".to_string())?;
        validate_operator_alert_sink_url(url)?;
        let authorization = payload
            .get("authorization")
            .and_then(|value| value.as_str())
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string);
        if let Some(value) = &authorization {
            validate_operator_alert_header_value(value)?;
        }
        let timeout_secs = payload
            .get("timeout_secs")
            .and_then(|value| value.as_u64())
            .unwrap_or(5)
            .clamp(1, 60);
        Ok(Self {
            url: url.to_string(),
            authorization,
            timeout_secs,
        })
    }

    fn redacted_status_json(&self) -> Value {
        let parsed = url::Url::parse(&self.url).ok();
        json!({
            "configured": true,
            "delivery": "federated_operator_alert_exchange",
            "scheme": parsed.as_ref().map(|url| url.scheme()).unwrap_or("unknown"),
            "host": parsed
                .as_ref()
                .and_then(|url| url.host_str())
                .unwrap_or("unknown"),
            "port": parsed.as_ref().and_then(|url| url.port()),
            "path_configured": parsed
                .as_ref()
                .map(|url| !url.path().trim_matches('/').is_empty())
                .unwrap_or(false),
            "authorization_configured": self.authorization.is_some(),
            "timeout_secs": self.timeout_secs,
            "credential_exposed": false,
        })
    }

    async fn exchange(&self, request_payload: &Value) -> Result<Value, String> {
        let client = crate::tls_provider::reqwest_client_builder()
            .timeout(Duration::from_secs(self.timeout_secs))
            .build()
            .map_err(|err| {
                format!("federated operator alert exchange client build failed: {err}")
            })?;
        let mut request = client.post(&self.url).json(request_payload);
        if let Some(authorization) = &self.authorization {
            request = request.header("Authorization", authorization);
        }
        let response = request
            .send()
            .await
            .map_err(|err| format!("federated operator alert exchange request failed: {err}"))?;
        let status = response.status();
        if !status.is_success() {
            return Err(format!(
                "federated operator alert exchange returned HTTP {}",
                status.as_u16()
            ));
        }
        let response_json = response.json::<Value>().await.map_err(|err| {
            format!("federated operator alert exchange response decode failed: {err}")
        })?;
        federated_operator_alert_exchange_receipt_from_response(
            &response_json,
            self,
            status.as_u16(),
        )
    }
}

impl ContentStorageMarketAdmissionClient {
    fn from_config(config: Value) -> Result<Self, String> {
        let payload = config
            .get("extra")
            .filter(|extra| !extra.is_null())
            .unwrap_or(&config);
        let default_authorization = payload
            .get("authorization")
            .and_then(|value| value.as_str())
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string);
        if let Some(value) = &default_authorization {
            validate_operator_alert_header_value(value)?;
        }
        let default_timeout_secs = payload
            .get("timeout_secs")
            .and_then(|value| value.as_u64())
            .unwrap_or(5)
            .clamp(1, 60);
        let endpoints = match payload.get("endpoints").and_then(|value| value.as_array()) {
            Some(values) if !values.is_empty() => values
                .iter()
                .enumerate()
                .map(|(index, endpoint)| {
                    ContentStorageMarketAdmissionEndpoint::from_config(
                        endpoint,
                        index,
                        default_authorization.as_deref(),
                        default_timeout_secs,
                    )
                })
                .collect::<Result<Vec<_>, _>>()?,
            _ => vec![ContentStorageMarketAdmissionEndpoint::from_config(
                payload,
                0,
                default_authorization.as_deref(),
                default_timeout_secs,
            )?],
        };
        if endpoints.len() > 5 {
            return Err(
                "content storage-market admission supports at most 5 endpoints".to_string(),
            );
        }
        let quorum = payload
            .get("quorum")
            .or_else(|| payload.get("required_quorum"))
            .and_then(|value| value.as_u64())
            .map(|value| value as usize)
            .unwrap_or(endpoints.len());
        if quorum == 0 || quorum > endpoints.len() {
            return Err(format!(
                "content storage-market admission quorum must be between 1 and {}",
                endpoints.len()
            ));
        }
        Ok(Self { endpoints, quorum })
    }

    fn redacted_status_json(&self) -> Value {
        let first = self.endpoints.first();
        let parsed = first.and_then(|endpoint| url::Url::parse(&endpoint.url).ok());
        json!({
            "configured": true,
            "delivery": "external_storage_market_admission",
            "endpoint_count": self.endpoints.len(),
            "multi_endpoint": self.endpoints.len() > 1,
            "quorum_required": self.quorum,
            "endpoints": self
                .endpoints
                .iter()
                .map(ContentStorageMarketAdmissionEndpoint::redacted_status_json)
                .collect::<Vec<_>>(),
            "scheme": parsed.as_ref().map(|url| url.scheme()).unwrap_or("unknown"),
            "host": parsed
                .as_ref()
                .and_then(|url| url.host_str())
                .unwrap_or("unknown"),
            "port": parsed.as_ref().and_then(|url| url.port()),
            "path_configured": parsed
                .as_ref()
                .map(|url| !url.path().trim_matches('/').is_empty())
                .unwrap_or(false),
            "authorization_configured": self
                .endpoints
                .iter()
                .any(|endpoint| endpoint.authorization.is_some()),
            "timeout_secs": first.map(|endpoint| endpoint.timeout_secs).unwrap_or(0),
            "credential_exposed": false,
        })
    }

    async fn decide(&self, request_payload: &Value) -> Result<Value, String> {
        let mut endpoint_decisions = Vec::new();
        let mut accepted_decisions = 0_usize;
        let mut rejected_decisions = 0_usize;
        let mut failed_decisions = 0_usize;
        let mut first_accepted_decision = None;
        let mut reasons = Vec::new();

        for endpoint in &self.endpoints {
            let decision = endpoint
                .decide(request_payload)
                .await
                .unwrap_or_else(|err| {
                    failed_decisions = failed_decisions.saturating_add(1);
                    storage_market_admission_endpoint_unavailable(err, endpoint)
                });
            if decision
                .get("accepted")
                .and_then(|value| value.as_bool())
                .unwrap_or(false)
            {
                accepted_decisions = accepted_decisions.saturating_add(1);
                if first_accepted_decision.is_none() {
                    first_accepted_decision = Some(decision.clone());
                }
            } else if decision
                .get("status")
                .and_then(|value| value.as_str())
                .is_some_and(|status| status == "rejected")
            {
                rejected_decisions = rejected_decisions.saturating_add(1);
            }
            if let Some(reason) = decision.get("reason").and_then(|value| value.as_str()) {
                reasons.push(reason.to_string());
            }
            endpoint_decisions.push(decision);
        }

        let accepted = accepted_decisions >= self.quorum;
        let reason = if accepted {
            format!(
                "storage-market admission quorum accepted: {accepted_decisions}/{} endpoints accepted",
                self.endpoints.len()
            )
        } else if reasons.is_empty() {
            format!(
                "storage-market admission quorum rejected: {accepted_decisions}/{} accepted, quorum {}",
                self.endpoints.len(),
                self.quorum
            )
        } else {
            format!(
                "storage-market admission quorum rejected: {accepted_decisions}/{} accepted, quorum {}; {}",
                self.endpoints.len(),
                self.quorum,
                reasons.join("; ")
            )
        };
        let first_accepted = first_accepted_decision.unwrap_or(Value::Null);

        Ok(json!({
            "schema": CONTENT_STORAGE_MARKET_ADMISSION_DECISION_SCHEMA,
            "policy": "external_storage_market_admission",
            "scope": "content-availability",
            "configured": true,
            "accepted": accepted,
            "status": if accepted { "accepted" } else { "rejected" },
            "reason": reason,
            "market_id": first_accepted.get("market_id").cloned().unwrap_or(Value::Null),
            "offer_id": first_accepted.get("offer_id").cloned().unwrap_or(Value::Null),
            "receipt": first_accepted.get("receipt").cloned().unwrap_or(Value::Null),
            "client": self.redacted_status_json(),
            "quorum": {
                "required": self.quorum,
                "endpoint_count": self.endpoints.len(),
                "accepted": accepted_decisions,
                "rejected": rejected_decisions,
                "failed": failed_decisions,
            },
            "endpoint_decisions": endpoint_decisions,
            "checked_at": now_unix_secs(),
            "app_visible": false,
        }))
    }
}

impl ContentStorageMarketAdmissionEndpoint {
    fn from_config(
        payload: &Value,
        index: usize,
        default_authorization: Option<&str>,
        default_timeout_secs: u64,
    ) -> Result<Self, String> {
        let url = payload
            .get("url")
            .or_else(|| payload.get("admission_url"))
            .or_else(|| payload.get("endpoint_url"))
            .and_then(|value| value.as_str())
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .ok_or_else(|| "content storage-market admission endpoint requires url".to_string())?;
        validate_operator_alert_sink_url(url)?;
        let authorization = payload
            .get("authorization")
            .and_then(|value| value.as_str())
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .or(default_authorization)
            .map(str::to_string);
        if let Some(value) = &authorization {
            validate_operator_alert_header_value(value)?;
        }
        let timeout_secs = payload
            .get("timeout_secs")
            .and_then(|value| value.as_u64())
            .unwrap_or(default_timeout_secs)
            .clamp(1, 60);
        let id = payload
            .get("id")
            .or_else(|| payload.get("provider_id"))
            .and_then(|value| value.as_str())
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| format!("storage-market-{}", index + 1));
        Ok(Self {
            id,
            url: url.to_string(),
            authorization,
            timeout_secs,
        })
    }

    fn redacted_status_json(&self) -> Value {
        let parsed = url::Url::parse(&self.url).ok();
        json!({
            "id": self.id,
            "scheme": parsed.as_ref().map(|url| url.scheme()).unwrap_or("unknown"),
            "host": parsed
                .as_ref()
                .and_then(|url| url.host_str())
                .unwrap_or("unknown"),
            "port": parsed.as_ref().and_then(|url| url.port()),
            "path_configured": parsed
                .as_ref()
                .map(|url| !url.path().trim_matches('/').is_empty())
                .unwrap_or(false),
            "authorization_configured": self.authorization.is_some(),
            "timeout_secs": self.timeout_secs,
            "credential_exposed": false,
        })
    }

    async fn decide(&self, request_payload: &Value) -> Result<Value, String> {
        let client = crate::tls_provider::reqwest_client_builder()
            .timeout(Duration::from_secs(self.timeout_secs))
            .build()
            .map_err(|err| format!("storage-market admission client build failed: {err}"))?;
        let mut request = client.post(&self.url).json(request_payload);
        if let Some(authorization) = &self.authorization {
            request = request.header("Authorization", authorization);
        }
        let response = request
            .send()
            .await
            .map_err(|err| format!("storage-market admission request failed: {err}"))?;
        let status = response.status();
        if !status.is_success() {
            return Err(format!(
                "storage-market admission returned HTTP {}",
                status.as_u16()
            ));
        }
        let response_json = response
            .json::<Value>()
            .await
            .map_err(|err| format!("storage-market admission response decode failed: {err}"))?;
        storage_market_admission_decision_from_response(&response_json, self.redacted_status_json())
    }
}

impl ContentExternalRepairFleetClient {
    fn from_config(config: Value) -> Result<Self, String> {
        let payload = config
            .get("extra")
            .filter(|extra| !extra.is_null())
            .unwrap_or(&config);
        let default_authorization = payload
            .get("authorization")
            .and_then(|value| value.as_str())
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string);
        if let Some(value) = &default_authorization {
            validate_operator_alert_header_value(value)?;
        }
        let default_timeout_secs = payload
            .get("timeout_secs")
            .and_then(|value| value.as_u64())
            .unwrap_or(5)
            .clamp(1, 60);
        let endpoints = match payload.get("endpoints").and_then(|value| value.as_array()) {
            Some(values) if !values.is_empty() => values
                .iter()
                .enumerate()
                .map(|(index, endpoint)| {
                    ContentExternalRepairFleetEndpoint::from_config(
                        endpoint,
                        index,
                        default_authorization.as_deref(),
                        default_timeout_secs,
                    )
                })
                .collect::<Result<Vec<_>, _>>()?,
            _ => vec![ContentExternalRepairFleetEndpoint::from_config(
                payload,
                0,
                default_authorization.as_deref(),
                default_timeout_secs,
            )?],
        };
        if endpoints.len() > 5 {
            return Err("content external repair fleet supports at most 5 endpoints".to_string());
        }
        let quorum = payload
            .get("quorum")
            .or_else(|| payload.get("required_quorum"))
            .and_then(|value| value.as_u64())
            .map(|value| value as usize)
            .unwrap_or(endpoints.len());
        if quorum == 0 || quorum > endpoints.len() {
            return Err(format!(
                "content external repair fleet quorum must be between 1 and {}",
                endpoints.len()
            ));
        }
        Ok(Self { endpoints, quorum })
    }

    fn endpoint_count(&self) -> usize {
        self.endpoints.len()
    }

    fn redacted_status_json(&self) -> Value {
        let first = self.endpoints.first();
        let parsed = first.and_then(|endpoint| url::Url::parse(&endpoint.url).ok());
        json!({
            "configured": true,
            "delivery": "external_repair_fleet_dispatch",
            "endpoint_count": self.endpoints.len(),
            "multi_endpoint": self.endpoints.len() > 1,
            "quorum_required": self.quorum,
            "endpoints": self
                .endpoints
                .iter()
                .map(ContentExternalRepairFleetEndpoint::redacted_status_json)
                .collect::<Vec<_>>(),
            "scheme": parsed.as_ref().map(|url| url.scheme()).unwrap_or("unknown"),
            "host": parsed
                .as_ref()
                .and_then(|url| url.host_str())
                .unwrap_or("unknown"),
            "port": parsed.as_ref().and_then(|url| url.port()),
            "path_configured": parsed
                .as_ref()
                .map(|url| !url.path().trim_matches('/').is_empty())
                .unwrap_or(false),
            "authorization_configured": self
                .endpoints
                .iter()
                .any(|endpoint| endpoint.authorization.is_some()),
            "timeout_secs": first.map(|endpoint| endpoint.timeout_secs).unwrap_or(0),
            "credential_exposed": false,
        })
    }

    async fn dispatch(&self, request_payload: &Value) -> Result<Value, String> {
        let mut endpoint_receipts = Vec::new();
        let mut accepted_receipts = 0_usize;
        let mut rejected_receipts = 0_usize;
        let mut failed_receipts = 0_usize;
        let mut first_accepted_receipt = None;
        let mut reasons = Vec::new();

        for endpoint in &self.endpoints {
            let receipt = endpoint
                .dispatch(request_payload)
                .await
                .unwrap_or_else(|err| {
                    failed_receipts = failed_receipts.saturating_add(1);
                    external_repair_fleet_endpoint_dispatch_failed(err, endpoint)
                });
            if receipt
                .get("accepted")
                .and_then(|value| value.as_bool())
                .unwrap_or(false)
            {
                accepted_receipts = accepted_receipts.saturating_add(1);
                if first_accepted_receipt.is_none() {
                    first_accepted_receipt = Some(receipt.clone());
                }
            } else if receipt
                .get("status")
                .and_then(|value| value.as_str())
                .is_some_and(|status| status == "rejected")
            {
                rejected_receipts = rejected_receipts.saturating_add(1);
            }
            if let Some(reason) = receipt.get("reason").and_then(|value| value.as_str()) {
                reasons.push(reason.to_string());
            }
            endpoint_receipts.push(receipt);
        }

        let accepted = accepted_receipts >= self.quorum;
        let status = if accepted {
            "accepted"
        } else {
            "dispatch_failed"
        };
        let reason = if accepted {
            format!(
                "external repair-fleet quorum accepted: {accepted_receipts}/{} endpoints accepted",
                self.endpoints.len()
            )
        } else if reasons.is_empty() {
            format!(
                "external repair-fleet quorum rejected: {accepted_receipts}/{} accepted, quorum {}",
                self.endpoints.len(),
                self.quorum
            )
        } else {
            format!(
                "external repair-fleet quorum rejected: {accepted_receipts}/{} accepted, quorum {}; {}",
                self.endpoints.len(),
                self.quorum,
                reasons.join("; ")
            )
        };
        let first_accepted = first_accepted_receipt.unwrap_or(Value::Null);

        Ok(json!({
            "schema": EXTERNAL_REPAIR_FLEET_DISPATCH_RECEIPT_SCHEMA,
            "policy": "external_repair_fleet_dispatch",
            "scope": "content-availability",
            "configured": true,
            "accepted": accepted,
            "status": status,
            "reason": reason,
            "fleet_id": first_accepted.get("fleet_id").cloned().unwrap_or(Value::Null),
            "job_id": first_accepted.get("job_id").cloned().unwrap_or(Value::Null),
            "receipt": first_accepted.get("receipt").cloned().unwrap_or(Value::Null),
            "client": self.redacted_status_json(),
            "quorum": {
                "required": self.quorum,
                "endpoint_count": self.endpoints.len(),
                "accepted": accepted_receipts,
                "rejected": rejected_receipts,
                "failed": failed_receipts,
            },
            "endpoint_receipts": endpoint_receipts,
            "dispatched_at": now_unix_secs(),
            "app_visible": false,
        }))
    }
}

impl ContentExternalRepairFleetEndpoint {
    fn from_config(
        payload: &Value,
        index: usize,
        default_authorization: Option<&str>,
        default_timeout_secs: u64,
    ) -> Result<Self, String> {
        let url = payload
            .get("url")
            .or_else(|| payload.get("dispatch_url"))
            .or_else(|| payload.get("endpoint_url"))
            .and_then(|value| value.as_str())
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .ok_or_else(|| "content external repair fleet endpoint requires url".to_string())?;
        validate_operator_alert_sink_url(url)?;
        let authorization = payload
            .get("authorization")
            .and_then(|value| value.as_str())
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .or(default_authorization)
            .map(str::to_string);
        if let Some(value) = &authorization {
            validate_operator_alert_header_value(value)?;
        }
        let timeout_secs = payload
            .get("timeout_secs")
            .and_then(|value| value.as_u64())
            .unwrap_or(default_timeout_secs)
            .clamp(1, 60);
        let id = payload
            .get("id")
            .or_else(|| payload.get("provider_id"))
            .and_then(|value| value.as_str())
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| format!("repair-fleet-{}", index + 1));
        Ok(Self {
            id,
            url: url.to_string(),
            authorization,
            timeout_secs,
        })
    }

    fn redacted_status_json(&self) -> Value {
        let parsed = url::Url::parse(&self.url).ok();
        json!({
            "id": self.id,
            "scheme": parsed.as_ref().map(|url| url.scheme()).unwrap_or("unknown"),
            "host": parsed
                .as_ref()
                .and_then(|url| url.host_str())
                .unwrap_or("unknown"),
            "port": parsed.as_ref().and_then(|url| url.port()),
            "path_configured": parsed
                .as_ref()
                .map(|url| !url.path().trim_matches('/').is_empty())
                .unwrap_or(false),
            "authorization_configured": self.authorization.is_some(),
            "timeout_secs": self.timeout_secs,
            "credential_exposed": false,
        })
    }

    async fn dispatch(&self, request_payload: &Value) -> Result<Value, String> {
        let client = crate::tls_provider::reqwest_client_builder()
            .timeout(Duration::from_secs(self.timeout_secs))
            .build()
            .map_err(|err| format!("external repair fleet client build failed: {err}"))?;
        let mut request = client.post(&self.url).json(request_payload);
        if let Some(authorization) = &self.authorization {
            request = request.header("Authorization", authorization);
        }
        let response = request
            .send()
            .await
            .map_err(|err| format!("external repair fleet dispatch failed: {err}"))?;
        let status = response.status();
        if !status.is_success() {
            return Err(format!(
                "external repair fleet returned HTTP {}",
                status.as_u16()
            ));
        }
        let response_json = response
            .json::<Value>()
            .await
            .map_err(|err| format!("external repair fleet response decode failed: {err}"))?;
        external_repair_fleet_dispatch_receipt_from_response(
            &response_json,
            self.redacted_status_json(),
        )
    }
}

fn validate_operator_alert_sink_url(raw: &str) -> Result<(), String> {
    let url = url::Url::parse(raw).map_err(|err| format!("invalid operator alert URL: {err}"))?;
    if !url.username().is_empty() || url.password().is_some() {
        return Err("operator alert URL must not contain inline credentials".to_string());
    }
    match url.scheme() {
        "https" => Ok(()),
        "http" if matches!(url.host_str(), Some("127.0.0.1" | "localhost" | "::1")) => Ok(()),
        _ => Err("operator alert URL must use https or local loopback http".to_string()),
    }
}

fn validate_operator_alert_header_value(value: &str) -> Result<(), String> {
    if value.bytes().any(|byte| matches!(byte, b'\r' | b'\n')) {
        return Err("operator alert authorization header contains invalid newline".to_string());
    }
    Ok(())
}

fn federated_operator_alert_exchange_request(alert: &Value, emitted_at: u64) -> Value {
    json!({
        "schema": CONTENT_FEDERATED_OPERATOR_ALERT_EXCHANGE_REQUEST_SCHEMA,
        "provider": "content-provider",
        "scope": "content-availability",
        "emitted_at": emitted_at,
        "alert": alert,
        "authority": {
            "runtime_invocation_required": true,
            "provider_owned_exchange": true,
            "credential_exposed": false,
            "raw_backend_access": false,
        },
    })
}

fn federated_operator_alert_exchange_receipt_from_response(
    response: &Value,
    client: &ContentFederatedOperatorAlertExchangeClient,
    http_status: u16,
) -> Result<Value, String> {
    let accepted = response
        .get("accepted")
        .and_then(|value| value.as_bool())
        .ok_or_else(|| {
            "federated operator alert exchange response requires accepted boolean".to_string()
        })?;
    Ok(json!({
        "schema": CONTENT_FEDERATED_OPERATOR_ALERT_EXCHANGE_RECEIPT_SCHEMA,
        "provider": "content-provider",
        "scope": "content-availability",
        "configured": true,
        "delivered": accepted,
        "accepted": accepted,
        "status": if accepted { "accepted" } else { "rejected" },
        "http_status": http_status,
        "exchange": client.redacted_status_json(),
        "remote_schema": response.get("schema").cloned().unwrap_or(Value::Null),
        "remote_exchange_id": response.get("exchange_id").cloned().unwrap_or(Value::Null),
        "remote_receipt_id": response.get("receipt_id").cloned().unwrap_or(Value::Null),
        "reason": response.get("reason").cloned().unwrap_or(Value::Null),
        "credential_exposed": false,
    }))
}

fn federated_abuse_control_exchange_request(local_admission: &Value, request: &Value) -> Value {
    json!({
        "schema": CONTENT_FEDERATED_ABUSE_CONTROL_EXCHANGE_REQUEST_SCHEMA,
        "provider": "content-provider",
        "scope": "content-availability",
        "cid": local_admission.get("cid").cloned().unwrap_or(Value::Null),
        "publisher_did": local_admission
            .get("publisher_did")
            .cloned()
            .unwrap_or(Value::Null),
        "estimated_content_bytes": local_admission
            .get("estimated_content_bytes")
            .cloned()
            .unwrap_or(Value::Null),
        "quota": local_admission.get("quota").cloned().unwrap_or(Value::Null),
        "availability_requirements": request
            .get("availability_requirements")
            .cloned()
            .unwrap_or_else(|| json!({})),
        "local_admission": local_admission,
        "requested_at": now_unix_secs(),
        "authority": {
            "runtime_invocation_required": true,
            "provider_owned_exchange": true,
            "preflight_only": true,
            "app_visible": false,
            "credential_exposed": false,
            "raw_backend_access": false,
            "raw_peer_authority": false,
        },
    })
}

fn federated_abuse_control_exchange_receipt_from_response(
    response: &Value,
    exchange: Value,
    http_status: u16,
) -> Result<Value, String> {
    let payload = response
        .get("data")
        .filter(|value| value.is_object())
        .unwrap_or(response);
    let accepted = payload
        .get("accepted")
        .and_then(|value| value.as_bool())
        .ok_or_else(|| {
            "federated abuse-control exchange response requires accepted boolean".to_string()
        })?;
    let signed_receipt = payload.get("receipt").ok_or_else(|| {
        "federated abuse-control exchange response requires signed receipt".to_string()
    })?;
    let signer_did = signed_receipt
        .get("signer_did")
        .and_then(|value| value.as_str())
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| {
            "federated abuse-control exchange receipt requires signer_did".to_string()
        })?;
    let receipt_bytes = serde_json::to_vec(signed_receipt)
        .map_err(|err| format!("federated abuse-control exchange receipt encode failed: {err}"))?;
    let expected_signers = [signer_did.to_string()];
    crate::crypto::verify_signed_json_envelope_against_dids(
        &receipt_bytes,
        CONTENT_FEDERATED_ABUSE_CONTROL_EXCHANGE_RECEIPT_DOMAIN,
        &expected_signers,
    )
    .map_err(|err| {
        format!("federated abuse-control exchange receipt verification failed: {err}")
    })?;
    let receipt_payload = signed_receipt
        .get("payload")
        .filter(|value| value.is_object())
        .ok_or_else(|| "federated abuse-control exchange receipt requires payload".to_string())?;
    if receipt_payload
        .get("schema")
        .and_then(|value| value.as_str())
        != Some(CONTENT_FEDERATED_ABUSE_CONTROL_EXCHANGE_RECEIPT_SCHEMA)
    {
        return Err("federated abuse-control exchange receipt schema mismatch".to_string());
    }

    Ok(json!({
        "schema": CONTENT_FEDERATED_ABUSE_CONTROL_EXCHANGE_RECEIPT_SCHEMA,
        "policy": "configured_federated_abuse_control_exchange",
        "provider": "content-provider",
        "scope": "content-availability",
        "configured": true,
        "accepted": accepted,
        "status": if accepted { "accepted" } else { "rejected" },
        "http_status": http_status,
        "exchange": exchange,
        "remote_schema": payload.get("schema").cloned().unwrap_or(Value::Null),
        "remote_exchange_id": payload.get("exchange_id").cloned().unwrap_or(Value::Null),
        "remote_receipt_id": payload.get("receipt_id").cloned().unwrap_or(Value::Null),
        "signed_receipt": {
            "verified": true,
            "signer_did": signer_did,
            "payload_schema": receipt_payload
                .get("schema")
                .cloned()
                .unwrap_or(Value::Null),
            "exchange_id": receipt_payload
                .get("exchange_id")
                .cloned()
                .unwrap_or(Value::Null),
            "receipt_id": receipt_payload
                .get("receipt_id")
                .cloned()
                .unwrap_or(Value::Null),
            "abuse_ledger_id": receipt_payload
                .get("abuse_ledger_id")
                .cloned()
                .unwrap_or(Value::Null),
        },
        "reason": payload.get("reason").cloned().unwrap_or(Value::Null),
        "credential_exposed": false,
        "app_visible": false,
    }))
}

fn federated_abuse_control_exchange_unavailable(
    reason: String,
    client: &ContentFederatedAbuseControlExchangeClient,
) -> Value {
    json!({
        "schema": CONTENT_FEDERATED_ABUSE_CONTROL_EXCHANGE_RECEIPT_SCHEMA,
        "policy": "configured_federated_abuse_control_exchange",
        "provider": "content-provider",
        "scope": "content-availability",
        "configured": true,
        "accepted": false,
        "status": "abuse_control_unavailable",
        "exchange": client.redacted_status_json(),
        "signed_receipt": {
            "verified": false,
            "reason": reason,
        },
        "reason": reason,
        "credential_exposed": false,
        "app_visible": false,
    })
}

fn federated_abuse_control_endpoint_unavailable(
    reason: String,
    endpoint: &ContentFederatedAbuseControlExchangeEndpoint,
) -> Value {
    json!({
        "schema": CONTENT_FEDERATED_ABUSE_CONTROL_EXCHANGE_RECEIPT_SCHEMA,
        "policy": "configured_federated_abuse_control_exchange",
        "provider": "content-provider",
        "scope": "content-availability",
        "configured": true,
        "accepted": false,
        "status": "abuse_control_unavailable",
        "exchange": endpoint.redacted_status_json(),
        "signed_receipt": {
            "verified": false,
            "reason": reason,
        },
        "reason": reason,
        "credential_exposed": false,
        "app_visible": false,
    })
}

fn federated_quota_ledger_exchange_request(local_admission: &Value, request: &Value) -> Value {
    json!({
        "schema": CONTENT_FEDERATED_QUOTA_LEDGER_EXCHANGE_REQUEST_SCHEMA,
        "provider": "content-provider",
        "scope": "content-availability",
        "cid": local_admission.get("cid").cloned().unwrap_or(Value::Null),
        "publisher_did": local_admission
            .get("publisher_did")
            .cloned()
            .unwrap_or(Value::Null),
        "estimated_content_bytes": local_admission
            .get("estimated_content_bytes")
            .cloned()
            .unwrap_or(Value::Null),
        "quota": local_admission.get("quota").cloned().unwrap_or(Value::Null),
        "availability_requirements": request
            .get("availability_requirements")
            .cloned()
            .unwrap_or_else(|| json!({})),
        "local_admission": local_admission,
        "requested_at": now_unix_secs(),
        "authority": {
            "runtime_invocation_required": true,
            "provider_owned_exchange": true,
            "preflight_only": true,
            "app_visible": false,
            "credential_exposed": false,
            "raw_backend_access": false,
        },
    })
}

fn federated_quota_ledger_exchange_receipt_from_response(
    response: &Value,
    exchange: Value,
    http_status: u16,
) -> Result<Value, String> {
    let payload = response
        .get("data")
        .filter(|value| value.is_object())
        .unwrap_or(response);
    let accepted = payload
        .get("accepted")
        .and_then(|value| value.as_bool())
        .ok_or_else(|| {
            "federated quota-ledger exchange response requires accepted boolean".to_string()
        })?;
    let signed_receipt = payload.get("receipt").ok_or_else(|| {
        "federated quota-ledger exchange response requires signed receipt".to_string()
    })?;
    let signer_did = signed_receipt
        .get("signer_did")
        .and_then(|value| value.as_str())
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| "federated quota-ledger exchange receipt requires signer_did".to_string())?;
    let receipt_bytes = serde_json::to_vec(signed_receipt)
        .map_err(|err| format!("federated quota-ledger exchange receipt encode failed: {err}"))?;
    let expected_signers = [signer_did.to_string()];
    crate::crypto::verify_signed_json_envelope_against_dids(
        &receipt_bytes,
        CONTENT_FEDERATED_QUOTA_LEDGER_EXCHANGE_RECEIPT_DOMAIN,
        &expected_signers,
    )
    .map_err(|err| format!("federated quota-ledger exchange receipt verification failed: {err}"))?;
    let receipt_payload = signed_receipt
        .get("payload")
        .filter(|value| value.is_object())
        .ok_or_else(|| "federated quota-ledger exchange receipt requires payload".to_string())?;
    if receipt_payload
        .get("schema")
        .and_then(|value| value.as_str())
        != Some(CONTENT_FEDERATED_QUOTA_LEDGER_EXCHANGE_RECEIPT_SCHEMA)
    {
        return Err("federated quota-ledger exchange receipt schema mismatch".to_string());
    }

    Ok(json!({
        "schema": CONTENT_FEDERATED_QUOTA_LEDGER_EXCHANGE_RECEIPT_SCHEMA,
        "policy": "configured_federated_quota_ledger_exchange",
        "provider": "content-provider",
        "scope": "content-availability",
        "configured": true,
        "accepted": accepted,
        "status": if accepted { "accepted" } else { "rejected" },
        "http_status": http_status,
        "exchange": exchange,
        "remote_schema": payload.get("schema").cloned().unwrap_or(Value::Null),
        "remote_exchange_id": payload.get("exchange_id").cloned().unwrap_or(Value::Null),
        "remote_receipt_id": payload.get("receipt_id").cloned().unwrap_or(Value::Null),
        "signed_receipt": {
            "verified": true,
            "signer_did": signer_did,
            "payload_schema": receipt_payload
                .get("schema")
                .cloned()
                .unwrap_or(Value::Null),
            "exchange_id": receipt_payload
                .get("exchange_id")
                .cloned()
                .unwrap_or(Value::Null),
            "receipt_id": receipt_payload
                .get("receipt_id")
                .cloned()
                .unwrap_or(Value::Null),
        },
        "reason": payload.get("reason").cloned().unwrap_or(Value::Null),
        "credential_exposed": false,
        "app_visible": false,
    }))
}

fn federated_quota_ledger_exchange_unavailable(
    reason: String,
    client: &ContentFederatedQuotaLedgerExchangeClient,
) -> Value {
    json!({
        "schema": CONTENT_FEDERATED_QUOTA_LEDGER_EXCHANGE_RECEIPT_SCHEMA,
        "policy": "configured_federated_quota_ledger_exchange",
        "provider": "content-provider",
        "scope": "content-availability",
        "configured": true,
        "accepted": false,
        "status": "quota_ledger_unavailable",
        "exchange": client.redacted_status_json(),
        "signed_receipt": {
            "verified": false,
            "reason": reason,
        },
        "reason": reason,
        "credential_exposed": false,
        "app_visible": false,
    })
}

fn federated_quota_ledger_endpoint_unavailable(
    reason: String,
    endpoint: &ContentFederatedQuotaLedgerExchangeEndpoint,
) -> Value {
    json!({
        "schema": CONTENT_FEDERATED_QUOTA_LEDGER_EXCHANGE_RECEIPT_SCHEMA,
        "policy": "configured_federated_quota_ledger_exchange",
        "provider": "content-provider",
        "scope": "content-availability",
        "configured": true,
        "accepted": false,
        "status": "quota_ledger_unavailable",
        "exchange": endpoint.redacted_status_json(),
        "signed_receipt": {
            "verified": false,
            "reason": reason,
        },
        "reason": reason,
        "credential_exposed": false,
        "app_visible": false,
    })
}

fn storage_market_admission_request(local_admission: &Value, request: &Value) -> Value {
    json!({
        "schema": CONTENT_STORAGE_MARKET_ADMISSION_REQUEST_SCHEMA,
        "provider": "content-provider",
        "scope": "content-availability",
        "cid": local_admission.get("cid").cloned().unwrap_or(Value::Null),
        "publisher_did": local_admission
            .get("publisher_did")
            .cloned()
            .unwrap_or(Value::Null),
        "estimated_content_bytes": local_admission
            .get("estimated_content_bytes")
            .cloned()
            .unwrap_or(Value::Null),
        "quota": local_admission.get("quota").cloned().unwrap_or(Value::Null),
        "availability_requirements": request
            .get("availability_requirements")
            .cloned()
            .unwrap_or_else(|| json!({})),
        "local_admission": local_admission,
        "requested_at": now_unix_secs(),
        "app_visible": false,
    })
}

fn storage_market_admission_decision_from_response(
    response: &Value,
    client: Value,
) -> Result<Value, String> {
    let payload = response
        .get("data")
        .filter(|value| value.is_object())
        .unwrap_or(response);
    let accepted = payload
        .get("accepted")
        .and_then(|value| value.as_bool())
        .ok_or_else(|| "storage-market admission response requires accepted boolean".to_string())?;
    let status = payload
        .get("status")
        .and_then(|value| value.as_str())
        .filter(|value| !value.trim().is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| {
            if accepted {
                "accepted".to_string()
            } else {
                "rejected".to_string()
            }
        });
    Ok(json!({
        "schema": CONTENT_STORAGE_MARKET_ADMISSION_DECISION_SCHEMA,
        "policy": "external_storage_market_admission",
        "scope": "content-availability",
        "configured": true,
        "accepted": accepted,
        "status": status,
        "reason": payload
            .get("reason")
            .and_then(|value| value.as_str())
            .map(str::to_string),
        "market_id": payload
            .get("market_id")
            .and_then(|value| value.as_str())
            .map(str::to_string),
        "offer_id": payload
            .get("offer_id")
            .and_then(|value| value.as_str())
            .map(str::to_string),
        "receipt": payload.get("receipt").cloned().unwrap_or(Value::Null),
        "client": client,
        "checked_at": now_unix_secs(),
        "app_visible": false,
    }))
}

fn storage_market_admission_endpoint_unavailable(
    reason: String,
    endpoint: &ContentStorageMarketAdmissionEndpoint,
) -> Value {
    json!({
        "schema": CONTENT_STORAGE_MARKET_ADMISSION_DECISION_SCHEMA,
        "policy": "external_storage_market_admission",
        "scope": "content-availability",
        "configured": true,
        "accepted": false,
        "status": "market_unavailable",
        "reason": reason,
        "receipt": Value::Null,
        "client": endpoint.redacted_status_json(),
        "checked_at": now_unix_secs(),
        "app_visible": false,
    })
}

fn storage_market_admission_unavailable(reason: String) -> Value {
    json!({
        "schema": CONTENT_STORAGE_MARKET_ADMISSION_DECISION_SCHEMA,
        "policy": "external_storage_market_admission",
        "scope": "content-availability",
        "configured": true,
        "accepted": false,
        "status": "market_unavailable",
        "reason": reason,
        "receipt": Value::Null,
        "checked_at": now_unix_secs(),
        "app_visible": false,
    })
}

fn external_repair_fleet_dispatch_request(task: &ContentRepairTask, now: u64) -> Value {
    json!({
        "schema": EXTERNAL_REPAIR_FLEET_DISPATCH_REQUEST_SCHEMA,
        "provider": "content-provider",
        "scope": "content-availability",
        "cid": task.cid,
        "uri": format!("elastos://{}", task.cid),
        "object_did": task.object_did.clone(),
        "publisher_did": task.publisher_did.clone(),
        "availability_policy": task.policy.clone(),
        "availability_requirements": task.requirements.clone(),
        "repair_task": {
            "schema": REPAIR_TASK_SCHEMA,
            "status": task.status.clone(),
            "attempts": task.attempts,
            "next_check_after": task.next_check_after,
            "checked_at": task.checked_at,
        },
        "requested_at": now,
        "runtime_invocation_required": true,
        "app_visible": false,
    })
}

fn external_repair_fleet_dispatch_receipt_from_response(
    response: &Value,
    client: Value,
) -> Result<Value, String> {
    let payload = response
        .get("data")
        .filter(|value| value.is_object())
        .unwrap_or(response);
    let accepted = payload
        .get("accepted")
        .and_then(|value| value.as_bool())
        .ok_or_else(|| "external repair fleet response requires accepted boolean".to_string())?;
    let status = payload
        .get("status")
        .and_then(|value| value.as_str())
        .filter(|value| !value.trim().is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| {
            if accepted {
                "accepted".to_string()
            } else {
                "rejected".to_string()
            }
        });
    Ok(json!({
        "schema": EXTERNAL_REPAIR_FLEET_DISPATCH_RECEIPT_SCHEMA,
        "policy": "external_repair_fleet_dispatch",
        "scope": "content-availability",
        "configured": true,
        "accepted": accepted,
        "status": status,
        "reason": payload
            .get("reason")
            .and_then(|value| value.as_str())
            .map(str::to_string),
        "fleet_id": payload
            .get("fleet_id")
            .and_then(|value| value.as_str())
            .map(str::to_string),
        "job_id": payload
            .get("job_id")
            .and_then(|value| value.as_str())
            .map(str::to_string),
        "receipt": payload.get("receipt").cloned().unwrap_or(Value::Null),
        "client": client,
        "dispatched_at": now_unix_secs(),
        "app_visible": false,
    }))
}

fn external_repair_fleet_endpoint_dispatch_failed(
    reason: String,
    endpoint: &ContentExternalRepairFleetEndpoint,
) -> Value {
    json!({
        "schema": EXTERNAL_REPAIR_FLEET_DISPATCH_RECEIPT_SCHEMA,
        "policy": "external_repair_fleet_dispatch",
        "scope": "content-availability",
        "configured": true,
        "accepted": false,
        "status": "dispatch_failed",
        "reason": reason,
        "receipt": Value::Null,
        "client": endpoint.redacted_status_json(),
        "dispatched_at": now_unix_secs(),
        "app_visible": false,
    })
}

fn external_repair_fleet_dispatch_failed(reason: String) -> Value {
    json!({
        "schema": EXTERNAL_REPAIR_FLEET_DISPATCH_RECEIPT_SCHEMA,
        "policy": "external_repair_fleet_dispatch",
        "scope": "content-availability",
        "configured": true,
        "accepted": false,
        "status": "dispatch_failed",
        "reason": reason,
        "receipt": Value::Null,
        "dispatched_at": now_unix_secs(),
        "app_visible": false,
    })
}

/// What one content publish acts on. A later publish mode adds its input
/// here and leaves the request dispatch alone.
struct ContentPublishInput<'a> {
    request: &'a Value,
    staged: Option<&'a StagedContentPublish>,
}

impl<'a> ContentPublishInput<'a> {
    fn new(request: &'a Value) -> Self {
        Self {
            request,
            staged: None,
        }
    }

    /// A publish of content the staged publication already prepared.
    fn staged(self, staged: &'a StagedContentPublish) -> Self {
        Self {
            staged: Some(staged),
            ..self
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ContentPublishRequirements {
    min_replicas: u32,
    require_live_multi_peer_proof: bool,
    /// Availability policy name recorded in the signed availability receipt
    /// (`ensure_network_availability` reads it as `availability_policy`).
    /// Callers that verify the receipt against a named policy must set it;
    /// otherwise the provider records its `network_default`.
    availability_policy: Option<String>,
    /// MEMBER-COPIES: the Carrier DIDs the remote placement targets, every
    /// one of them, instead of the one placement the shortfall asks for.
    placement_targets: Vec<String>,
    /// A scoped mint placement can only use this active transfer's signed grants.
    mint_replica_scope: Option<String>,
    include_file_cids: bool,
}

impl ContentPublishRequirements {
    pub(crate) fn new(
        min_replicas: u32,
        require_live_multi_peer_proof: bool,
    ) -> anyhow::Result<Self> {
        if min_replicas == 0 {
            anyhow::bail!("content publish minimum replicas must be positive");
        }
        Ok(Self {
            min_replicas,
            require_live_multi_peer_proof,
            availability_policy: None,
            placement_targets: Vec::new(),
            mint_replica_scope: None,
            include_file_cids: false,
        })
    }

    /// MEMBER-COPIES: every one of `targets` is asked to keep a copy.
    pub(crate) fn with_placement_targets(mut self, targets: Vec<String>) -> Self {
        self.placement_targets = targets;
        self
    }

    pub(crate) fn with_mint_replica_scope(mut self, scope: &str) -> Self {
        self.mint_replica_scope = Some(scope.to_owned());
        self
    }

    pub(crate) fn with_availability_policy(mut self, policy: &str) -> anyhow::Result<Self> {
        let policy = policy.trim();
        if policy.is_empty() {
            anyhow::bail!("content publish availability policy must not be empty");
        }
        self.availability_policy = Some(policy.to_string());
        Ok(self)
    }

    fn to_json(&self) -> Value {
        let mut requirements = json!({
            "min_replicas": self.min_replicas,
            "require_live_multi_peer_proof": self.require_live_multi_peer_proof,
        });
        if !self.placement_targets.is_empty() {
            requirements[PLACEMENT_TARGETS] = json!(self.placement_targets);
        }
        if let Some(scope) = &self.mint_replica_scope {
            requirements[MINT_REPLICA_SCOPE] = json!(scope);
        }
        requirements
    }

    fn apply_to_publish_request(&self, request: &mut Value) {
        request["availability_requirements"] = self.to_json();
        if let Some(policy) = &self.availability_policy {
            request["availability_policy"] = Value::String(policy.clone());
        }
        if self.include_file_cids {
            request["include_file_cids"] = Value::Bool(true);
        }
    }
}

pub async fn publish_directory_via_provider_with_kind(
    registry: &ProviderRegistry,
    dir: &Path,
    object_kind: &str,
    object_did: Option<&str>,
    publisher_did: Option<&str>,
) -> anyhow::Result<String> {
    publish_directory_via_provider_impl(
        registry,
        dir,
        object_kind,
        object_did,
        publisher_did,
        &[],
        None,
    )
    .await
    .and_then(|response| content_response_cid(&response))
}

pub(crate) async fn publish_directory_via_provider_with_kind_and_requirements(
    registry: &ProviderRegistry,
    dir: &Path,
    object_kind: &str,
    object_did: Option<&str>,
    publisher_did: Option<&str>,
    requirements: ContentPublishRequirements,
) -> anyhow::Result<String> {
    publish_directory_via_provider_impl(
        registry,
        dir,
        object_kind,
        object_did,
        publisher_did,
        &[],
        Some(requirements),
    )
    .await
    .and_then(|response| content_response_cid(&response))
}

/// Stream a verified, Runtime-owned protected package through Content.
#[cfg(test)]
pub(crate) async fn publish_staged_protected_content(
    registry: &ProviderRegistry,
    dir: &Path,
    object_did: &str,
    publisher_did: &str,
    requirements: ContentPublishRequirements,
) -> anyhow::Result<(String, BTreeMap<String, String>)> {
    let mut request = json!({
        "op": STAGED_CONTENT_PUBLISH_OP,
        "directory": dir,
        "kind": "directory",
        "object_kind": "protected-content",
        "object_did": object_did,
        "publisher_did": publisher_did,
        "include_file_cids": true,
        "pin": true,
    });
    requirements.apply_to_publish_request(&mut request);
    let response = registry.publish_staged_content(&request).await?;
    published_directory_cids(&response)
}

#[cfg(test)]
async fn publish_directory_with_file_cids(
    registry: &ProviderRegistry,
    dir: &Path,
    object_kind: &str,
    object_did: &str,
    publisher_did: &str,
    mut requirements: ContentPublishRequirements,
) -> anyhow::Result<(String, BTreeMap<String, String>)> {
    requirements.include_file_cids = true;
    let response = publish_directory_via_provider_impl(
        registry,
        dir,
        object_kind,
        Some(object_did),
        Some(publisher_did),
        &[],
        Some(requirements),
    )
    .await?;
    published_directory_cids(&response)
}

#[cfg(test)]
fn published_directory_cids(
    response: &Value,
) -> anyhow::Result<(String, BTreeMap<String, String>)> {
    let cid = content_response_cid(response)?;
    let mut files: BTreeMap<String, String> =
        serde_json::from_value(response["data"]["file_cids"].clone())?;
    anyhow::ensure!(
        files.remove(CONTENT_OBJECT_MANIFEST_PATH).is_some(),
        "published directory has no Content manifest CID"
    );
    Ok((cid, files))
}

pub(crate) async fn publish_directory_via_provider_with_kind_links_and_requirements(
    registry: &ProviderRegistry,
    dir: &Path,
    object_kind: &str,
    object_did: Option<&str>,
    publisher_did: Option<&str>,
    links: &[(String, String)],
    requirements: ContentPublishRequirements,
) -> anyhow::Result<String> {
    publish_directory_via_provider_impl(
        registry,
        dir,
        object_kind,
        object_did,
        publisher_did,
        links,
        Some(requirements),
    )
    .await
    .and_then(|response| content_response_cid(&response))
}

/// MEMBER-COPIES: asks the placement targets in `requirements` to keep a copy
/// of `cid`, which this Home holds: the content `ensure` a publish sends, on
/// its own. Answers the ensure's response, whose availability says which
/// targets confirmed (STAB-07).
pub(crate) async fn ensure_placement_via_provider(
    registry: &ProviderRegistry,
    cid: &str,
    identity: Option<(&str, &str)>,
    requirements: ContentPublishRequirements,
) -> anyhow::Result<Value> {
    let mut request = json!({ "op": "ensure", "cid": cid });
    if let Some((object_did, publisher_did)) = identity {
        request["object_did"] = json!(object_did);
        request["publisher_did"] = json!(publisher_did);
    }
    requirements.apply_to_publish_request(&mut request);
    let response = registry
        .send_raw("content", &request)
        .await
        .map_err(|error| anyhow::anyhow!("content ensure failed: {error}"))?;
    provider_response_ok(&response, "content ensure")?;
    Ok(response)
}

pub async fn publish_directory_via_provider_with_kind_and_links(
    registry: &ProviderRegistry,
    dir: &Path,
    object_kind: &str,
    object_did: Option<&str>,
    publisher_did: Option<&str>,
    links: &[(String, String)],
) -> anyhow::Result<String> {
    publish_directory_via_provider_impl(
        registry,
        dir,
        object_kind,
        object_did,
        publisher_did,
        links,
        None,
    )
    .await
    .and_then(|response| content_response_cid(&response))
}

async fn publish_directory_via_provider_impl(
    registry: &ProviderRegistry,
    dir: &Path,
    object_kind: &str,
    object_did: Option<&str>,
    publisher_did: Option<&str>,
    links: &[(String, String)],
    requirements: Option<ContentPublishRequirements>,
) -> anyhow::Result<Value> {
    let mut files = Vec::new();
    crate::ipfs::collect_files_for_ipfs(dir, dir, &mut files)?;
    if files.is_empty() {
        anyhow::bail!("No files found in {}", dir.display());
    }

    let mut entries = Vec::new();
    for rel_path in &files {
        let bytes = crate::ipfs::read_collected_file(dir, rel_path)?;
        entries.push(json!({
            "path": rel_path.to_string_lossy().replace('\\', "/"),
            "data": base64::engine::general_purpose::STANDARD.encode(bytes),
        }));
    }

    let mut request = json!({
        "op": "publish",
        "kind": "directory",
        "object_kind": object_kind,
        "files": entries,
        "pin": true,
    });
    if let Some(object_did) = object_did {
        request["object_did"] = Value::String(object_did.to_string());
    }
    if let Some(publisher_did) = publisher_did {
        request["publisher_did"] = Value::String(publisher_did.to_string());
    }
    if let Some(requirements) = requirements {
        requirements.apply_to_publish_request(&mut request);
    }
    if !links.is_empty() {
        request["links"] = Value::Array(
            links
                .iter()
                .map(|(rel, cid)| {
                    json!({
                        "rel": rel,
                        "cid": cid,
                    })
                })
                .collect(),
        );
    }

    let response = registry
        .send_raw("content", &request)
        .await
        .map_err(|err| anyhow::anyhow!("content provider unavailable: {err}"))?;
    Ok(response)
}

pub async fn publish_bytes_via_provider(
    registry: &ProviderRegistry,
    filename: &str,
    bytes: &[u8],
    object_did: Option<&str>,
    publisher_did: Option<&str>,
) -> anyhow::Result<String> {
    let mut request = json!({
        "op": "publish",
        "kind": "file",
        "filename": filename,
        "data": base64::engine::general_purpose::STANDARD.encode(bytes),
        "pin": true,
    });
    if let Some(object_did) = object_did {
        request["object_did"] = Value::String(object_did.to_string());
    }
    if let Some(publisher_did) = publisher_did {
        request["publisher_did"] = Value::String(publisher_did.to_string());
    }

    let response = registry
        .send_raw("content", &request)
        .await
        .map_err(|err| anyhow::anyhow!("content provider unavailable: {err}"))?;
    content_response_cid(&response)
}

#[cfg(any(unix, test))]
const MODEL_PREPARATION_SOURCE: &str = "runtime-model-preparation";

/// One preparation's read route for its package parts. Parts come from the
/// local backend until it misses once; every later part of that package goes
/// straight to Carrier holders, so a package this Home lacks pays one local
/// miss instead of one per 64 KiB part. Reads take `&self` so preparation can
/// keep several parts in flight. Preparation still checks each file's SHA-256
/// and the package CID, whichever route served the bytes.
#[cfg(any(unix, test))]
#[derive(Debug, Default)]
pub(crate) struct ModelPartReads {
    holders_only: std::sync::atomic::AtomicBool,
}

#[cfg(any(unix, test))]
impl ModelPartReads {
    /// Complete one bounded model read. Preparation owns aggregate accounting,
    /// ordering, integrity and settlement.
    pub(crate) async fn fetch(
        &self,
        registry: &ProviderRegistry,
        cid: &str,
        path: &str,
        range: Option<(u64, u64)>,
    ) -> anyhow::Result<Vec<u8>> {
        let mut request = json!({"op":"fetch", "cid":cid, "path":path, "bounded_read":true,
            "transfer":"stream", "local_only":true});
        let (limit, byte_range) = if let Some((offset, length)) = range {
            anyhow::ensure!((1..=65536).contains(&length), "invalid model read bound");
            let end = offset
                .checked_add(length - 1)
                .ok_or_else(|| anyhow::anyhow!("model range overflow"))?;
            request["range"] = json!({"start":offset,"end":end});
            (
                length,
                Some(ProviderByteRange {
                    start: offset,
                    end: Some(end),
                }),
            )
        } else {
            anyhow::ensure!(
                path == CONTENT_OBJECT_MANIFEST_PATH,
                "complete model index required"
            );
            request["max_bytes"] = json!(65536);
            (65536, None)
        };
        let index_read = range.is_none();
        if !self.holders_only.load(std::sync::atomic::Ordering::Acquire) {
            match read_local_model_part(registry, request).await {
                Ok(bytes) => return checked_model_part(bytes, limit, range.is_some(), index_read),
                Err(_) => self
                    .holders_only
                    .store(true, std::sync::atomic::Ordering::Release),
            }
        }
        let transfer = ContentFetchTransfer {
            transfer: ProviderTransfer::Bytes,
            range: byte_range,
            progress: None,
            bounded_read: true,
            max_bytes: index_read.then_some(limit),
            whole_max_bytes: None,
            known_holders_only: false,
        };
        let fetched = ContentProvider::fetch_from_availability_provider(
            None,
            registry,
            MODEL_PREPARATION_SOURCE,
            cid,
            path,
            &transfer,
            None,
        )
        .await;
        if index_read {
            let outcome = match &fetched {
                Ok(AvailabilityFallback::Fetched(_)) => "completed",
                Ok(AvailabilityFallback::Unavailable) => "unavailable",
                Ok(AvailabilityFallback::Refused { .. }) | Err(_) => "failed",
            };
            tracing::warn!(target: "elastos::model_index_read", stage = "availability_fallback",
                outcome, "model index read fallback settled");
        }
        let fetched = match fetched {
            Ok(AvailabilityFallback::Fetched(result)) => Some(result),
            Ok(AvailabilityFallback::Unavailable) => None,
            Ok(AvailabilityFallback::Refused { code, message, .. }) => {
                anyhow::bail!("availability fetch refused ({code}): {message}")
            }
            Err(err) => return Err(err.into()),
        };
        let ContentFetchPayload::Bytes(data) = fetched
            .ok_or_else(|| anyhow::anyhow!("Carrier availability is unavailable"))?
            .payload
        else {
            anyhow::bail!("availability returned a stream for a bytes read");
        };
        let bytes = base64::engine::general_purpose::STANDARD.decode(data)?;
        checked_model_part(bytes, limit, range.is_some(), index_read)
    }
}

/// One part through the local Content path only; a miss never reaches Carrier.
#[cfg(any(unix, test))]
async fn read_local_model_part(
    registry: &ProviderRegistry,
    request: Value,
) -> anyhow::Result<Vec<u8>> {
    let mut stream = registry
        .open_provider_stream(
            ProviderInvocation {
                source: MODEL_PREPARATION_SOURCE.into(),
                target: "content".into(),
                op: "fetch".into(),
                request,
                transfer: ProviderTransfer::Stream,
                range: None,
                progress: None,
                transport: ProviderInvocationTransport::Local,
            },
            ProviderStreamOptions::default(),
        )
        .await?;
    Ok(stream.drain_to_vec()?)
}

#[cfg(any(unix, test))]
fn checked_model_part(
    bytes: Vec<u8>,
    limit: u64,
    exact: bool,
    index_read: bool,
) -> anyhow::Result<Vec<u8>> {
    if bytes.len() as u64 > limit {
        if index_read {
            tracing::warn!(target: "elastos::model_index_read", stage = "runtime_stream_validation",
                "model index read substage failed");
        }
        anyhow::bail!("model read exceeds bound");
    }
    if exact {
        anyhow::ensure!(bytes.len() as u64 == limit, "incomplete model range");
    }
    Ok(bytes)
}

/// One part with a fresh route: local first, then Carrier holders.
#[cfg(test)]
pub(crate) async fn fetch_model_part(
    registry: &ProviderRegistry,
    cid: &str,
    path: &str,
    range: Option<(u64, u64)>,
) -> anyhow::Result<Vec<u8>> {
    ModelPartReads::default()
        .fetch(registry, cid, path, range)
        .await
}

pub async fn fetch_bytes_via_provider(
    registry: &ProviderRegistry,
    cid: &str,
    path: Option<&str>,
) -> anyhow::Result<Vec<u8>> {
    fetch_bytes_via_content(registry, cid, path, None, None, false).await
}

/// Retain already local material through Content's Runtime-owned backend
/// contract. This pin changes neither publication nor availability duties:
/// those remain with their existing Content operations and ledgers.
pub(crate) async fn retain_local_via_provider(
    registry: &ProviderRegistry,
    cid: &str,
) -> Result<(), ProviderError> {
    if !is_valid_cid(cid) {
        return Err(ProviderError::Provider(
            "local content retention requires a valid CID".into(),
        ));
    }
    let response = registry
        .invoke_provider(ProviderInvocation {
            source: "content-provider".to_string(),
            target: "ipfs".to_string(),
            op: "pin".to_string(),
            request: json!({"op":"pin", "cid":cid}),
            transfer: ProviderTransfer::Json,
            range: None,
            progress: None,
            transport: ProviderInvocationTransport::Local,
        })
        .await?;
    if response.get("status").and_then(Value::as_str) != Some("ok") {
        return Err(ProviderError::Provider(format!(
            "local content pin was not confirmed: {}",
            response
                .get("code")
                .and_then(Value::as_str)
                .unwrap_or("invalid_response")
        )));
    }
    Ok(())
}

/// Read from this node's IPFS repo only, refused once the file passes
/// `max_bytes`; a local miss never searches the network or reaches
/// availability holders.
pub(crate) async fn fetch_verified_local_bytes_via_provider(
    registry: &ProviderRegistry,
    cid: &str,
    path: Option<&str>,
    max_bytes: usize,
) -> anyhow::Result<Vec<u8>> {
    fetch_bytes_via_content(registry, cid, path, Some(max_bytes), None, false).await
}

/// How far a bounded CID read may reach, after the caller admits the read.
pub(crate) enum CidReadScope {
    LocalOnly,
    LocalThenKnownHolders,
}

/// The holder fallback is for metadata and covers, with its own tighter limit.
const CID_HOLDER_READ_MAX_BYTES: usize = 4 * 1024 * 1024;
const CID_HOLDER_READ_TIMEOUT: Duration = Duration::from_secs(20);

/// Read a CID from the verified local store and, when allowed, try known
/// Carrier holders on a local read failure. Reads do not change pin state.
pub(crate) async fn fetch_bounded_cid_bytes(
    registry: &ProviderRegistry,
    cid: &str,
    path: Option<&str>,
    max_bytes: usize,
    scope: CidReadScope,
) -> anyhow::Result<Vec<u8>> {
    let local = fetch_verified_local_bytes_via_provider(registry, cid, path, max_bytes).await;
    let bytes = match (local, scope) {
        (Ok(bytes), _) => bytes,
        (Err(error), CidReadScope::LocalOnly) => return Err(error),
        (Err(error), CidReadScope::LocalThenKnownHolders) => {
            tracing::debug!(%cid, %error, "cid route: not held here; asking known holders");
            let bytes = tokio::time::timeout(
                CID_HOLDER_READ_TIMEOUT,
                fetch_bytes_from_known_holders_capped(
                    registry,
                    cid,
                    path,
                    CID_HOLDER_READ_MAX_BYTES,
                ),
            )
            .await
            .map_err(|_| anyhow::anyhow!("holder read timed out"))??;
            anyhow::ensure!(
                bytes.len() <= CID_HOLDER_READ_MAX_BYTES,
                "file exceeds the holder read limit"
            );
            bytes
        }
    };
    anyhow::ensure!(bytes.len() <= max_bytes, "file exceeds size limit");
    Ok(bytes)
}

/// Fetch at most `max_bytes + 1` bytes of a file: the range travels with the
/// request, so the content plane answers no more than that, and a caller that
/// gets more than `max_bytes` back knows the file is larger than it accepts
/// without ever holding the rest of it (R30).
pub async fn fetch_bytes_via_provider_capped(
    registry: &ProviderRegistry,
    cid: &str,
    path: Option<&str>,
    max_bytes: usize,
) -> anyhow::Result<Vec<u8>> {
    let range = ProviderByteRange {
        start: 0,
        end: Some(u64::try_from(max_bytes).unwrap_or(u64::MAX)),
    };
    fetch_bytes_via_content(registry, cid, path, None, Some(range), false).await
}

/// [`fetch_bytes_via_provider_capped`] that asks only the holders Carrier
/// knows now: a file no known holder serves fails as soon as each of them has
/// answered, rather than after the wait for a holder to announce itself.
pub(crate) async fn fetch_bytes_from_known_holders_capped(
    registry: &ProviderRegistry,
    cid: &str,
    path: Option<&str>,
    max_bytes: usize,
) -> anyhow::Result<Vec<u8>> {
    let range = ProviderByteRange {
        start: 0,
        end: Some(u64::try_from(max_bytes).unwrap_or(u64::MAX)),
    };
    fetch_bytes_via_content(registry, cid, path, None, Some(range), true).await
}

/// `local_max_bytes` makes the read local-only and bounds it at the backend;
/// `range` bounds what the content plane answers; `known_holders_only` asks
/// Carrier only the holders it knows now.
async fn fetch_bytes_via_content(
    registry: &ProviderRegistry,
    cid: &str,
    path: Option<&str>,
    local_max_bytes: Option<usize>,
    range: Option<ProviderByteRange>,
    known_holders_only: bool,
) -> anyhow::Result<Vec<u8>> {
    let mut request = json!({
        "op": "fetch",
        "cid": cid,
        "transfer": "stream",
        "progress": {
            "request_id": format!("content-fetch:{cid}:{}", path.unwrap_or("root")),
            "expected_bytes": Value::Null,
        },
    });
    if let Some(max_bytes) = local_max_bytes {
        request["local_only"] = Value::Bool(true);
        request["whole_max_bytes"] = json!(max_bytes);
    }
    if let Some(path) = path.filter(|path| !path.is_empty()) {
        request["path"] = Value::String(path.to_string());
    }
    if let Some(range) = range {
        request["range"] = json!({ "start": range.start, "end": range.end });
        request["capped_prefix"] = Value::Bool(true);
    }
    if known_holders_only {
        request["known_holders_only"] = Value::Bool(true);
    }

    let mut invocation = ProviderInvocation {
        source: "runtime-content-consumer".to_string(),
        target: "content".to_string(),
        op: "fetch".to_string(),
        request,
        transfer: ProviderTransfer::Stream,
        range,
        progress: Some(ProviderProgress {
            request_id: format!("content-fetch:{cid}:{}", path.unwrap_or("root")),
            expected_bytes: None,
        }),
        transport: ProviderInvocationTransport::Local,
    };
    if range.is_none() && local_max_bytes.is_none() {
        // Content still asks the local backend for its validated stream.
        // A remote file moves by handle until this caller needs owned bytes.
        invocation.transfer = ProviderTransfer::Bytes;
        let (response, file) = receive_file(registry.invoke_provider(invocation)).await?;
        provider_response_ok(&response, "content provider stream unavailable")?;
        if let Some(mut file) = file {
            let mut bytes = Vec::new();
            tokio::io::copy(&mut file, &mut bytes).await?;
            return Ok(bytes);
        }
        if let Some(stream) = response.pointer("/data/stream") {
            return Ok(elastos_runtime::provider::decode_provider_stream_payload(
                stream,
                elastos_common::MAX_WHOLE_CONTENT_BYTES,
            )?);
        }
        return Ok(base64::engine::general_purpose::STANDARD
            .decode(provider_response_data(&response, "content")?)?);
    }
    let mut session = registry
        .open_provider_stream(invocation, ProviderStreamOptions::default())
        .await
        .map_err(|err| anyhow::anyhow!("content provider stream unavailable: {err}"))?;
    session
        .drain_to_vec()
        .map_err(|err| anyhow::anyhow!("content provider stream read failed: {err}"))
}

/// Runtime provider source for Home getting a file a contact shared in Chat.
pub(crate) const HOME_SHARED_CONTENT_SOURCE: &str = "home-shared-content";
/// Largest file Home gets from a contact: `import_exact`'s own bound.
pub(crate) const HOME_SHARED_CONTENT_MAX_BYTES: usize = IMPORT_EXACT_MAX_BYTES;
/// How long Home connects to the sender's Home before calling it offline.
const HOME_SHARED_CONTENT_CONNECT_MS: u64 = 5_000;

/// The outcome of getting a shared file from its sender's Home.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SharedContentGet {
    /// The exact bytes are pinned here now.
    Local,
    SenderOffline,
    /// The sender's Home refused or no longer pins the CID.
    NotShared,
    TooLarge,
    /// The bytes did not hash to the link's CID; nothing was pinned.
    Mismatch,
    Timeout,
}

impl SharedContentGet {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::SenderOffline => "sender_offline",
            Self::NotShared => "not_shared",
            Self::TooLarge => "too_large",
            Self::Mismatch => "mismatch",
            Self::Timeout => "timeout",
        }
    }
}

/// An incoming Chat file needs its own pin. A publication directory can
/// disappear on Unpublish, so both Check and Get require the recursive pin.
pub(crate) async fn content_pinned_here(registry: &ProviderRegistry, cid: &str) -> bool {
    crate::carrier::local_cid_pinned(registry, cid).await == Some(true)
}

/// How long a person waits for the look at a file that a message names.
const LOOK_AT_NAMED_FILE: Duration = Duration::from_secs(15);

/// A source-less preview only asks whether the bytes are readable now. `None`:
/// nobody can tell, because the file store failed or gave no answer in time. A
/// Home without a file store has no such file.
pub(crate) async fn content_readable_here(registry: &ProviderRegistry, cid: &str) -> Option<bool> {
    let request = json!({"op":"pin_status","cid":cid,"include_indirect":true});
    let look = registry.send_raw("ipfs", &request);
    match tokio::time::timeout(LOOK_AT_NAMED_FILE, look).await {
        Ok(Ok(reply)) if reply["status"] == "ok" => reply["data"]["pinned"].as_bool(),
        Ok(Err(ProviderError::NoProvider(_))) => Some(false),
        _ => None,
    }
}

/// Whether the file store says that it has nothing at `cid`, pinned or not. A
/// store that fails, or gives no answer in time, does not say so.
pub(crate) async fn content_is_missing_here(registry: &ProviderRegistry, cid: &str) -> bool {
    let look = fetch_verified_local_bytes_via_provider(registry, cid, None, 1);
    match tokio::time::timeout(LOOK_AT_NAMED_FILE, look).await {
        // Kubo's own words for it.
        Ok(Err(error)) => format!("{error:#}").contains("not found locally"),
        _ => false,
    }
}

// Only the local get may pass an already verified handle to import_exact.
// The peer and the JSON caller cannot supply a filesystem path.
tokio::task_local! {
    static IMPORT_FILE: std::cell::RefCell<Option<tokio::fs::File>>;
    // Library alone supplies this pin target. Receipts and tasks name the file.
    pub(crate) static LIBRARY_REPAIR_ROOT: Option<String>;
}

/// Imports what a contact sent: the file, or the bytes in the request.
pub(crate) async fn import_received(
    registry: &ProviderRegistry,
    file: Option<tokio::fs::File>,
    request: Value,
) -> Result<Value, ProviderError> {
    IMPORT_FILE
        .scope(
            file.into(),
            registry.invoke_provider(ProviderInvocation {
                source: HOME_SHARED_CONTENT_SOURCE.to_string(),
                target: "content".to_string(),
                op: "import_exact".to_string(),
                request,
                transfer: ProviderTransfer::Json,
                range: None,
                progress: None,
                transport: ProviderInvocationTransport::Local,
            }),
        )
        .await
}

pub(crate) use crate::library::ComesFor;

/// Gets `cid` from the Home at `peer_did` with its existing local-only
/// `content/fetch`, waiting at most `reply_wait` for the answer, then imports
/// it with `import_exact`: added unpinned, compared with `cid`, pinned only on
/// a match. The holder reads at most [`HOME_SHARED_CONTENT_MAX_BYTES`], and the
/// answer this Home accepts is bounded to match. Before the import, and not
/// earlier, Home notes that the file is there for `person` alone: a file that
/// the other Home never gave leaves no note.
pub(crate) async fn get_shared_content_from_peer(
    registry: &ProviderRegistry,
    person: ComesFor<'_>,
    peer_did: &str,
    cid: &str,
    filename: &str,
    reply_wait: Duration,
) -> anyhow::Result<SharedContentGet> {
    anyhow::ensure!(is_valid_cid(cid), "shared content requires a valid CID");
    let reply_wait_ms = u64::try_from(reply_wait.as_millis())
        .unwrap_or(u64::MAX)
        .max(1);
    let fetched =
        crate::carrier::fetch_peer_content(registry.invoke_provider(ProviderInvocation {
            source: HOME_SHARED_CONTENT_SOURCE.to_string(),
            target: "content".to_string(),
            op: "fetch".to_string(),
            request: json!({
                "op": "fetch",
                "cid": cid,
                "local_only": true,
                "transfer": "bytes",
                "whole_max_bytes": HOME_SHARED_CONTENT_MAX_BYTES,
            }),
            transfer: ProviderTransfer::Bytes,
            range: None,
            progress: None,
            transport: ProviderInvocationTransport::Carrier(ProviderCarrierRoute::PeerDid {
                peer_did: peer_did.to_string(),
                timeout_ms: Some(HOME_SHARED_CONTENT_CONNECT_MS),
                reply_wait_ms: Some(reply_wait_ms),
            }),
        }))
        .await;
    let (mut response, staged) = match fetched {
        Ok(response) => response,
        Err(ProviderError::Unavailable(_)) => return Ok(SharedContentGet::SenderOffline),
        Err(ProviderError::Io(err)) if err.kind() == std::io::ErrorKind::TimedOut => {
            return Ok(SharedContentGet::Timeout)
        }
        Err(err) => {
            let text = err.to_string();
            return Ok(
                if text.ends_with(crate::carrier::CARRIER_CONTENT_TOO_LARGE) {
                    SharedContentGet::TooLarge
                } else if matches!(
                    text.rsplit(' ').next(),
                    Some(
                        crate::carrier::PEER_ROUTE_IN_TRANSIT
                            | crate::carrier::CARRIER_CONTENT_BUSY
                    )
                ) {
                    SharedContentGet::SenderOffline
                } else {
                    SharedContentGet::NotShared
                },
            );
        }
    };
    if response["code"] == "cid_mismatch" {
        return Ok(SharedContentGet::Mismatch);
    }
    if response.get("status").and_then(Value::as_str) != Some("ok") {
        return Ok(SharedContentGet::NotShared);
    }
    // Move the payload out so only one copy of the bytes is held at a time.
    let mut import = json!({ "op": "import_exact", "cid": cid, "filename": filename });
    if staged.is_none() {
        match response.get_mut("data") {
            Some(data) if data.get("stream").is_some() => import["stream"] = data["stream"].take(),
            Some(data) if data.get("data").is_some_and(Value::is_string) => {
                import["data"] = data["data"].take()
            }
            _ => return Ok(SharedContentGet::NotShared),
        }
    }
    drop(response);
    let imported = async {
        match import_received(registry, staged, import).await {
            Ok(response) if response.get("status").and_then(Value::as_str) == Some("ok") => {
                Ok(SharedContentGet::Local)
            }
            Ok(response)
                if response.get("code").and_then(Value::as_str) == Some("cid_mismatch") =>
            {
                Ok(SharedContentGet::Mismatch)
            }
            Err(err) if err.to_string().contains("import_exact payload exceeds") => {
                Ok(SharedContentGet::TooLarge)
            }
            Ok(response) => Err(anyhow::anyhow!(
                "shared content import failed: {}",
                response
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown error")
            )),
            Err(err) => Err(anyhow::anyhow!("shared content import failed: {err}")),
        }
    };
    crate::library::store_for_person(person.data_dir, cid, person.principal_id, imported).await
}

/// Validate signed catalog metadata using the existing content closure list.
/// This proves descriptive consistency only; payload verification and admission
/// require the later bounded content transfer.
pub(crate) fn validate_model_content_closure_metadata(
    capsule: &Value,
    object: &Value,
) -> anyhow::Result<(elastos_common::CapsuleManifest, u64)> {
    let capsule_bytes = serde_json::to_vec(capsule)?;
    if capsule_bytes.len() > 64 * 1024 {
        anyhow::bail!("model capsule manifest exceeds its byte limit");
    }
    let manifest: elastos_common::CapsuleManifest = serde_json::from_value(capsule.clone())?;
    manifest.validate().map_err(anyhow::Error::msg)?;
    let model = manifest
        .model_content
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("model catalog requires model_content metadata"))?;
    let fields = object
        .as_object()
        .ok_or_else(|| anyhow::anyhow!("invalid content closure"))?;
    if fields.keys().any(|key| {
        !matches!(
            key.as_str(),
            "schema"
                | "kind"
                | "content_digest"
                | "files"
                | "links"
                | "object_did"
                | "publisher_did"
        )
    }) {
        anyhow::bail!("unknown model content closure field");
    }
    let files = object
        .get("files")
        .and_then(Value::as_array)
        .ok_or_else(|| anyhow::anyhow!("missing model content closure files"))?;
    if files.is_empty() || files.len() > 32 {
        anyhow::bail!("model content closure file count exceeds its limit");
    }
    for file in files {
        if file.as_object().is_none_or(|fields| {
            fields.len() != 3
                || fields
                    .keys()
                    .any(|key| !matches!(key.as_str(), "path" | "sha256" | "size"))
        }) {
            anyhow::bail!("invalid model content file fields");
        }
    }
    let closure = parse_content_object_manifest("model-catalog", &serde_json::to_vec(object)?)?;
    if closure.kind != "capsule" || !closure.links.is_empty() || closure.object_did.is_some() {
        anyhow::bail!("model catalog requires a self-contained capsule closure");
    }
    let mut total = 0_u64;
    let mut paths = BTreeSet::new();
    let mut previous = "";
    let mut digest = sha2::Sha256::new();
    for file in &closure.files {
        elastos_common::validate_model_content_path(&file.path).map_err(anyhow::Error::msg)?;
        if file.path.as_str() <= previous
            || !paths.insert(file.path.to_ascii_lowercase())
            || file.path.eq_ignore_ascii_case(CONTENT_OBJECT_MANIFEST_PATH)
            || file.size == 0
            || file.size > 16 * 1024 * 1024 * 1024
            || (file.path != manifest.entrypoint && file.size > 1024 * 1024)
            || file.sha256.len() != 64
            || !file
                .sha256
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            anyhow::bail!("invalid, aliased or unbounded model content file");
        }
        previous = &file.path;
        total = total
            .checked_add(file.size)
            .ok_or_else(|| anyhow::anyhow!("model size overflow"))?;
        digest.update(file.path.as_bytes());
        digest.update(b"\0");
        digest.update(file.sha256.as_bytes());
        digest.update(b"\0");
        digest.update(file.size.to_string().as_bytes());
        digest.update(b"\0");
    }
    if total > 16 * 1024 * 1024 * 1024
        || closure.content_digest != format!("sha256:{:x}", digest.finalize())
    {
        anyhow::bail!("model closure size or digest mismatch");
    }
    for path in [
        &manifest.entrypoint,
        &model.license.path,
        &model.provenance.base_license.path,
        &model.provenance.path,
    ] {
        if !closure.files.iter().any(|file| &file.path == path) {
            anyhow::bail!("model content reference is absent from the closure");
        }
    }
    for path in [
        &model.license.path,
        &model.provenance.base_license.path,
        &model.provenance.path,
    ] {
        if path == &manifest.entrypoint || path == "capsule.json" {
            anyhow::bail!("model notice must be a distinct closure file");
        }
    }
    let capsule_file = closure
        .files
        .iter()
        .find(|file| file.path == "capsule.json")
        .ok_or_else(|| anyhow::anyhow!("model closure lacks capsule.json"))?;
    verify_content_object_file("model-catalog", capsule_file, &capsule_bytes)?;
    Ok((manifest, total))
}

pub async fn fetch_content_object_manifest(
    registry: &ProviderRegistry,
    cid: &str,
) -> anyhow::Result<ContentObjectManifest> {
    let bytes = fetch_bytes_via_provider(registry, cid, Some(CONTENT_OBJECT_MANIFEST_PATH)).await?;
    parse_content_object_manifest(cid, &bytes)
}

pub fn parse_content_object_manifest(
    cid: &str,
    bytes: &[u8],
) -> anyhow::Result<ContentObjectManifest> {
    let manifest: ContentObjectManifest = serde_json::from_slice(bytes).map_err(|err| {
        anyhow::anyhow!("content object {cid} has invalid {CONTENT_OBJECT_MANIFEST_PATH}: {err}")
    })?;
    if manifest.schema != OBJECT_MANIFEST_SCHEMA {
        anyhow::bail!(
            "content object {cid} uses unsupported object manifest schema {}",
            manifest.schema
        );
    }
    Ok(manifest)
}

/// What `elastos run/serve --cid` say for a CID this Home's store lacks. The
/// CLI has no Carrier node and Kubo is offline, so only Home can fetch it.
pub const CID_NOT_ON_THIS_HOME: &str = say!("server.this_content_isnt_on_this_home_open_it_from");

/// Materialize a published capsule through the content availability contract.
///
/// Data capsules must carry `_elastos_object.json`; that manifest is the file
/// list and integrity contract above the low-level block backend.
pub async fn prepare_capsule_from_content_provider(
    registry: &ProviderRegistry,
    cid: &str,
) -> anyhow::Result<PathBuf> {
    Ok(materialize_capsule_for_preview(registry, cid).await?.keep())
}

/// Keep the materialized files alive only for the duration of a preview.
pub async fn materialize_capsule_for_preview(
    registry: &ProviderRegistry,
    cid: &str,
) -> anyhow::Result<tempfile::TempDir> {
    let manifest_bytes = match fetch_bytes_via_provider(registry, cid, Some("capsule.json")).await {
        Ok(bytes) => bytes,
        Err(capsule_err) => {
            match fetch_content_object_manifest(registry, cid).await {
                Ok(object_manifest) => anyhow::bail!(
                    "content object {cid} has kind '{}' and is not a launchable capsule; use `elastos open elastos://{cid}` to inspect release objects or open it with a matching viewer once one is installed",
                    object_manifest.kind
                ),
                Err(_) => {
                    tracing::debug!(%cid, error = %capsule_err, "capsule CID not in this Home's store");
                    anyhow::bail!(CID_NOT_ON_THIS_HOME);
                }
            }
        }
    };
    // Materialization needs the ordinary fields. The folder admission gate
    // closes the pins on the original manifest bytes after the fetch.
    let manifest = crate::bundle_admission::ordinary_manifest(&manifest_bytes)
        .map_err(|err| anyhow::anyhow!("Invalid manifest from CID {cid}: {err}"))?;

    tracing::info!(
        "Loading capsule '{}' ({:?}) through content availability",
        manifest.name,
        manifest.capsule_type
    );

    let temp_dir = tempfile::Builder::new()
        .prefix("elastos-capsule-")
        .tempdir()?;
    let capsule_dir = temp_dir.path().to_path_buf();
    write_materialized_file(&capsule_dir, "capsule.json", &manifest_bytes).await?;

    match manifest.capsule_type {
        elastos_common::CapsuleType::MicroVM => {
            anyhow::bail!(
                "MicroVM capsule opens still require the explicit operator path until content availability supports streamed large-object materialization"
            );
        }
        elastos_common::CapsuleType::Data => {
            materialize_data_capsule(registry, cid, &manifest, &manifest_bytes, &capsule_dir)
                .await?;
        }
        _ => {
            materialize_component_capsule(registry, cid, &manifest, &manifest_bytes, &capsule_dir)
                .await?;
        }
    }

    Ok(temp_dir)
}

#[async_trait]
impl Provider for ContentProvider {
    async fn handle(&self, _request: ResourceRequest) -> Result<ResourceResponse, ProviderError> {
        Err(ProviderError::Provider(
            "content provider only supports capability-scoped raw operations".into(),
        ))
    }

    fn schemes(&self) -> Vec<&'static str> {
        vec!["content"]
    }

    fn name(&self) -> &'static str {
        "content-provider"
    }

    async fn send_raw(&self, request: &Value) -> Result<Value, ProviderError> {
        match request.get("op").and_then(|op| op.as_str()) {
            Some("publish") => self.publish(ContentPublishInput::new(request)).await,
            Some(STAGED_CONTENT_PUBLISH_OP) => self.publish_staged(request).await,
            Some("fetch") => self.fetch(request).await,
            Some("import_exact") => self.import_exact(request).await,
            Some("admission") => self.admission(request).await,
            Some("ensure") => self.ensure(request).await,
            Some("repair") => self.repair(request).await,
            Some("repair_worker") => self.run_repair_worker(request).await,
            Some("unpublish") => self.unpublish(request).await,
            Some("status") => self.status(request).await,
            Some(op) => Ok(provider_error(
                "unsupported_operation",
                &format!("unsupported content operation: {op}"),
            )),
            None => Ok(provider_error(
                "invalid_request",
                "missing content operation",
            )),
        }
    }
}

fn local_backend_needs_prepare(err: &ProviderError) -> bool {
    let text = err.to_string();
    text.contains("Bounded content read failed") || text.contains("bounded_read_failed")
}

impl ContentProvider {
    async fn invoke_provider(
        &self,
        registry: &ProviderRegistry,
        target: &str,
        op: &str,
        request: Value,
        transfer: ProviderTransfer,
    ) -> Result<Value, ProviderError> {
        registry
            .invoke_provider(ProviderInvocation {
                source: self.name().to_string(),
                target: target.to_string(),
                op: op.to_string(),
                request,
                transfer,
                range: None,
                progress: None,
                transport: ProviderInvocationTransport::Local,
            })
            .await
    }

    async fn invoke_provider_with_fetch_transfer(
        &self,
        registry: &ProviderRegistry,
        target: &str,
        op: &str,
        request: Value,
        transfer: &ContentFetchTransfer,
    ) -> Result<Value, ProviderError> {
        registry
            .invoke_provider(ProviderInvocation {
                source: self.name().to_string(),
                target: target.to_string(),
                op: op.to_string(),
                request,
                transfer: transfer.transfer,
                range: transfer.range,
                progress: transfer.progress.clone(),
                transport: ProviderInvocationTransport::Local,
            })
            .await
    }

    async fn fetch(&self, request: &Value) -> Result<Value, ProviderError> {
        let cid = request
            .get("cid")
            .and_then(|cid| cid.as_str())
            .filter(|cid| !cid.trim().is_empty())
            .ok_or_else(|| ProviderError::Provider("content fetch requires cid".into()))?;
        if !is_valid_cid(cid) {
            return Ok(provider_error(
                "invalid_cid",
                "content fetch requires a valid CID",
            ));
        }

        let path = request
            .get("path")
            .and_then(|path| path.as_str())
            .unwrap_or("");
        if let Err(message) = validate_content_path(path) {
            return Ok(provider_error("invalid_path", &message));
        }

        let registry = self.registry()?;
        let transfer = ContentFetchTransfer::from_request(request)?;
        let local_only = request.get("local_only").and_then(|value| value.as_bool()) == Some(true);
        let min_distinct_holders = request.get("min_distinct_holders").cloned();
        // The field's presence is the mode. A local hit does not satisfy it.
        let distinct_holders = min_distinct_holders.is_some();
        let model_index = path == CONTENT_OBJECT_MANIFEST_PATH
            && transfer.bounded_read
            && transfer.max_bytes.is_some();
        let local = self
            .fetch_from_local_backend(&registry, cid, path, &transfer)
            .await;
        if model_index && local.is_err() {
            tracing::warn!(target: "elastos::model_index_read", stage = "local_bounded_index_cat",
                "model index read substage failed");
        }
        let result = match local {
            Ok(result) if !distinct_holders => result,
            // local_only stays on this machine. The same error is true when the
            // local backend has the bytes and when it does not: neither case
            // is a distinct-holder answer, and availability is not called.
            _ if distinct_holders && local_only => {
                return Err(ProviderError::Provider(
                    "a local-only fetch does not answer a distinct-holder request".into(),
                ));
            }
            Err(local_err)
                if local_err
                    .to_string()
                    .contains(elastos_common::WHOLE_CONTENT_TOO_LARGE) =>
            {
                return Err(local_err);
            }
            Err(local_err) if local_only => {
                // A small read that was cut off is made once more. A long one is
                // not: it could take its whole time a second time.
                let cut_off = transfer.bounded_read
                    && local_err
                        .to_string()
                        .contains(elastos_common::SHARED_READ_CUT_OFF);
                if (cut_off || local_backend_needs_prepare(&local_err))
                    && registry.prepare_local_ipfs_backend().await.is_ok()
                {
                    match self
                        .fetch_from_local_backend(&registry, cid, path, &transfer)
                        .await
                    {
                        Ok(result) => result,
                        Err(err) => return Err(err),
                    }
                } else {
                    return Err(local_err);
                }
            }
            local_outcome => {
                let fallback = Self::fetch_from_availability_provider(
                    Some(&self.data_dir),
                    &registry,
                    self.name(),
                    cid,
                    path,
                    &transfer,
                    min_distinct_holders,
                )
                .await;
                if model_index && local_outcome.is_err() {
                    let outcome = match &fallback {
                        Ok(AvailabilityFallback::Fetched(_)) => "completed",
                        Ok(AvailabilityFallback::Unavailable) => "unavailable",
                        Ok(AvailabilityFallback::Refused { .. }) | Err(_) => "failed",
                    };
                    tracing::warn!(target: "elastos::model_index_read", stage = "availability_fallback",
                        outcome, "model index read fallback settled");
                }
                match fallback {
                    Ok(AvailabilityFallback::Fetched(result)) => result,
                    Ok(AvailabilityFallback::Unavailable) => {
                        return Err(match local_outcome {
                            Err(local_err) => local_err,
                            Ok(_) => ProviderError::Provider(
                                "availability fetch failed (carrier_fetch_unavailable): no availability provider is available for this CID".into(),
                            ),
                        });
                    }
                    Ok(AvailabilityFallback::Refused {
                        code,
                        message,
                        data,
                    }) => {
                        let mut response = provider_error(&code, &message);
                        response["data"] = data;
                        return Ok(response);
                    }
                    Err(availability_err) => {
                        return Err(match local_outcome {
                            // A missing path in an already resolved immutable CID is
                            // conclusive for a listing lookup, even when peers refuse.
                            Err(local_err @ ProviderError::NotFound(_))
                                if transfer.known_holders_only =>
                            {
                                local_err
                            }
                            Err(local_err) => ProviderError::Provider(format!(
                                "{local_err}; availability fetch failed: {availability_err}"
                            )),
                            Ok(_) => ProviderError::Provider(format!(
                                "local copy does not satisfy a distinct-holder fetch; availability fetch failed: {availability_err}"
                            )),
                        });
                    }
                }
            }
        };

        let receipt_availability = self
            .latest_receipt_for_cid(cid)
            .transpose()?
            .map(|receipt| {
                json!({
                    "status": receipt.payload.status,
                    "provider": receipt.payload.provider,
                    "replicas": receipt.payload.replicas,
                    "checked_at": receipt.payload.checked_at,
                })
            })
            .unwrap_or_else(|| {
                json!({
                    "status": "unknown",
                    "provider": "content-provider",
                })
            });
        let availability = result.availability.unwrap_or(receipt_availability);

        let mut response = json!({
            "cid": cid,
            "uri": format!("elastos://{cid}"),
            "path": path,
            "availability": availability,
        });
        match result.payload {
            ContentFetchPayload::File(file) => {
                if let Some(file) = hand_off_file(file) {
                    response["data"] = encode_file(file).await?.into();
                }
            }
            ContentFetchPayload::Bytes(data) => {
                response["data"] = Value::String(data);
            }
            ContentFetchPayload::Stream(stream) => {
                response["stream"] = stream;
            }
        }
        if let Some(transfer) = result.transfer {
            response["transfer"] = transfer;
        }
        Ok(provider_ok(response))
    }

    async fn fetch_from_local_backend(
        &self,
        registry: &ProviderRegistry,
        cid: &str,
        path: &str,
        transfer: &ContentFetchTransfer,
    ) -> Result<ContentFetchResult, ProviderError> {
        let mut ipfs_request = json!({
            "op": "cat",
            "cid": cid,
        });
        if transfer.bounded_read {
            ipfs_request["bounded_read"] = Value::Bool(true);
        }
        if let Some(max_bytes) = transfer.max_bytes {
            ipfs_request["max_bytes"] = json!(max_bytes);
        }
        if let Some(whole_max_bytes) = transfer.whole_max_bytes {
            ipfs_request["whole_max_bytes"] = json!(whole_max_bytes);
        }
        if !path.is_empty() {
            ipfs_request["path"] = Value::String(path.to_string());
        }

        let ipfs_response = self
            .invoke_provider_with_fetch_transfer(registry, "ipfs", "cat", ipfs_request, transfer)
            .await?;
        // DEMO-ISSUES B: the folder is held here and has no such file. Typed,
        // so a Carrier holder can say so with a fixed token.
        if ipfs_response.get("code").and_then(Value::as_str) == Some("not_found") {
            if let Err(ProviderError::Provider(message)) =
                provider_response_ok(&ipfs_response, "content fetch")
            {
                return Err(ProviderError::NotFound(message));
            }
        }
        provider_response_ok(&ipfs_response, "content fetch")?;
        Ok(ContentFetchResult {
            payload: provider_response_payload(&ipfs_response, "content backend", transfer)?,
            availability: None,
            transfer: provider_transfer_value(&ipfs_response),
        })
    }

    /// Read through the availability plane only. Content uses this after a
    /// local miss; model preparation uses it for a package its backend lacks.
    async fn fetch_from_availability_provider(
        signer_data_dir: Option<&Path>,
        registry: &ProviderRegistry,
        source: &str,
        cid: &str,
        path: &str,
        transfer: &ContentFetchTransfer,
        min_distinct_holders: Option<Value>,
    ) -> Result<AvailabilityFallback, ProviderError> {
        let mut request = json!({
            "op": "fetch",
            "cid": cid,
            "uri": format!("elastos://{cid}"),
        });
        if !path.is_empty() {
            request["path"] = Value::String(path.to_string());
        }
        // The ordinary Get omits this field. When the caller set it, forward
        // the value unchanged so a string, a negative, or a fraction is the
        // availability provider's refusal and not a silent ordinary Get.
        if let Some(required) = &min_distinct_holders {
            request["min_distinct_holders"] = required.clone();
        }
        let request_nonce = min_distinct_holders
            .as_ref()
            .and_then(|value| required_distinct_holders_from_caller(&Some(value.clone())))
            .map(|_| fresh_serve_request_nonce());
        if let Some(nonce) = &request_nonce {
            request["serve_request_nonce"] = json!(nonce);
        }
        if transfer.known_holders_only {
            request["known_holders_only"] = Value::Bool(true);
        }
        if let Some(limit) = transfer.whole_max_bytes {
            request["whole_max_bytes"] = json!(limit);
        }
        // A bounded read travels as its own request so the holder applies the
        // exact range or metadata bound once and returns only those bytes.
        // Runtime's outer invocation carries no range to slice again.
        let mut hop = transfer.clone();
        if transfer.bounded_read {
            request["bounded_read"] = Value::Bool(true);
            if let Some(range) = transfer.range {
                request["range"] = json!({ "start": range.start, "end": range.end });
            }
            if let Some(max_bytes) = transfer.max_bytes {
                request["max_bytes"] = json!(max_bytes);
            }
            hop.range = None;
            hop.progress = None;
        }

        let by_file = !transfer.bounded_read
            && transfer.range.is_none()
            && (transfer.transfer == ProviderTransfer::Bytes
                || AVAILABLE_FILE.try_with(|_| ()).is_ok());
        if by_file {
            // The registry leaves an un-ranged byte response intact. Content
            // owns the final output, including any stream requested above it.
            hop.transfer = ProviderTransfer::Bytes;
        }
        let fetch = registry.invoke_provider(ProviderInvocation {
            source: source.to_string(),
            target: "availability".to_string(),
            op: "fetch".to_string(),
            request,
            transfer: hop.transfer,
            range: hop.range,
            progress: hop.progress.clone(),
            transport: ProviderInvocationTransport::Local,
        });
        let (mut response, file) = match if by_file {
            receive_file(fetch).await
        } else {
            fetch.await.map(|reply| (reply, None))
        } {
            Ok(pair) => pair,
            Err(ProviderError::NoProvider(_)) => return Ok(AvailabilityFallback::Unavailable),
            Err(err) => return Err(err),
        };
        if response.get("status").and_then(|status| status.as_str()) == Some("error") {
            let code = response
                .get("code")
                .and_then(|value| value.as_str())
                .unwrap_or("availability_error");
            let message = response
                .get("message")
                .and_then(|value| value.as_str())
                .unwrap_or("Carrier availability fetch failed");
            // A distinct-holder refusal carries its receipts. Sign them with
            // this requester's node key and the caller's required count. The
            // availability answer's holder-count fields are not read. A
            // caller value this mode cannot prove is not replaced from the
            // answer. Answers without rows keep the existing error shapes.
            if let Some(required) = required_distinct_holders_from_caller(&min_distinct_holders) {
                let mut data = response
                    .get("data")
                    .cloned()
                    .filter(Value::is_object)
                    .unwrap_or_else(|| json!({}));
                let signer_data_dir = signer_data_dir.ok_or_else(|| {
                    ProviderError::Provider(
                        "distinct-holder answers require the requester node key".into(),
                    )
                })?;
                if Self::attach_signed_fetch_receipt_set(
                    signer_data_dir,
                    cid,
                    required,
                    request_nonce.as_deref().unwrap(),
                    &mut data,
                )? {
                    return Ok(AvailabilityFallback::Refused {
                        code: code.to_string(),
                        message: message.to_string(),
                        data,
                    });
                }
            }
            let message = format!("availability fetch failed ({code}): {message}");
            // Only failures in transit stay typed as I/O, so a bounded reader
            // can repeat them; refusals and bad answers stay provider errors.
            return Err(if code == crate::carrier::CARRIER_FETCH_IN_TRANSIT_CODE {
                ProviderError::Io(std::io::Error::new(std::io::ErrorKind::TimedOut, message))
            } else {
                ProviderError::Provider(message)
            });
        }
        if transfer.bounded_read {
            check_bounded_availability_payload(&response, transfer)?;
        }
        let whole_object = path.is_empty() && !transfer.bounded_read && transfer.range.is_none();
        if whole_object && file.is_none() {
            let verified = match hop.transfer {
                ProviderTransfer::Stream => verify_carrier_content_cid_stream(
                    cid,
                    response.pointer("/data/stream").ok_or_else(|| {
                        ProviderError::Provider(
                            "availability response missing stream payload".into(),
                        )
                    })?,
                )?,
                _ => verify_carrier_content_cid_base64(
                    cid,
                    response
                        .pointer("/data/data")
                        .and_then(Value::as_str)
                        .ok_or_else(|| {
                            ProviderError::Provider(
                                "availability response missing base64 data".into(),
                            )
                        })?,
                )?,
            };
            if !verified {
                return Err(ProviderError::Provider("availability CID mismatch".into()));
            }
        }
        let payload = if let Some(file) = file {
            ContentFetchPayload::File(file)
        } else {
            provider_response_payload_owned(&mut response, "availability provider", &hop)?
        };
        let mut availability = response
            .get("data")
            .and_then(|data| data.get("availability"))
            .cloned()
            .filter(Value::is_object)
            .unwrap_or_else(|| json!({}));
        availability["cid_verified"] = Value::Bool(whole_object);
        if let Some(required) = required_distinct_holders_from_caller(&min_distinct_holders) {
            let boundary = Self::settle_distinct_holder_success(
                signer_data_dir,
                cid,
                required,
                request_nonce.as_deref().unwrap(),
                &mut availability,
            )?;
            // Bytes leave only when the receipts themselves prove the caller's
            // count. The availability answer's count fields are not read.
            if !matches!(boundary, DistinctHolderGate::Proven) {
                return Ok(distinct_holder_boundary_fallback(boundary));
            }
        } else if min_distinct_holders.is_some() {
            // The field is set, and it is not a count this mode can prove.
            // A bridge that still answers success does not return the bytes.
            return Ok(AvailabilityFallback::Unavailable);
        }
        Ok(AvailabilityFallback::Fetched(ContentFetchResult {
            payload,
            availability: Some(availability),
            transfer: provider_transfer_value(&response),
        }))
    }

    /// Count distinct verified holder DIDs from the receipts and sign that
    /// observation. A success answer becomes bytes only when those receipts
    /// name the requested CID and meet the caller's count. Count fields on
    /// the availability answer are not read.
    fn settle_distinct_holder_success(
        signer_data_dir: Option<&Path>,
        requested_cid: &str,
        required: u8,
        request_nonce: &str,
        availability: &mut Value,
    ) -> Result<DistinctHolderGate, ProviderError> {
        let Some(receipts) = decode_fetch_receipts(availability.get("receipts")) else {
            return Ok(DistinctHolderGate::Unproven);
        };
        if receipts.is_empty() {
            return Ok(DistinctHolderGate::Unproven);
        }
        let mut for_request = Vec::new();
        for receipt in &receipts {
            if receipt.requested_cid == requested_cid {
                for_request.push(receipt.clone());
            }
        }
        if for_request.is_empty() {
            return Ok(DistinctHolderGate::Unproven);
        }
        // The content boundary owns the final byte release. Check the holder
        // proofs against this Home's DID before a provider row can count.
        let data_dir = distinct_holder_signer_dir(signer_data_dir)?;
        let requester_did = elastos_identity::runtime_did(data_dir)
            .map_err(|_| ProviderError::Provider("content receipt signer unavailable".into()))?;
        if for_request.iter().any(|receipt| {
            receipt.verified
                && serve_attempt_nonce(request_nonce, receipt.attempt)
                    .as_deref()
                    .zip(receipt.serve_nonce.as_deref())
                    .zip(receipt.countersignature.as_ref())
                    .is_none_or(|((issued, row_nonce), signed)| {
                        if issued != row_nonce {
                            return true;
                        }
                        verify_holder_serve_receipt(
                            signed,
                            &receipt.peer_did,
                            &receipt.requested_cid,
                            &requester_did,
                            receipt.bytes_received,
                            issued,
                        )
                        .is_err()
                    })
        }) {
            return Ok(DistinctHolderGate::Unproven);
        }
        let observed = fetch_receipt_distinct_holders(&for_request);
        let names_another = for_request.len() != receipts.len();
        if !names_another && observed >= usize::from(required) {
            Self::attach_signed_rows(
                data_dir,
                requested_cid,
                required,
                request_nonce,
                receipts,
                availability,
            )?;
            return Ok(DistinctHolderGate::Proven);
        }
        // Only rows for this request can enter its refusal set.
        let mut data = json!({});
        Self::attach_signed_rows(
            data_dir,
            requested_cid,
            required,
            request_nonce,
            for_request,
            &mut data,
        )?;
        let message = format!(
            "content fetch verified {observed} distinct holder(s) for the requested CID; {required} required"
        );
        Ok(DistinctHolderGate::Refused { message, data })
    }

    /// Attach one signed set and drop the unsigned copies of the counts and
    /// receipts. Readers use the verified payload.
    fn attach_signed_rows(
        data_dir: &Path,
        cid: &str,
        required: u8,
        request_nonce: &str,
        receipts: Vec<FetchReceipt>,
        answer: &mut Value,
    ) -> Result<(), ProviderError> {
        let signing_key = elastos_identity::runtime_signer(data_dir).map_err(|err| {
            ProviderError::Provider(format!("content receipt signer unavailable: {err}"))
        })?;
        let signed = sign_fetch_receipt_set(&signing_key, cid, required, request_nonce, receipts)?;
        answer["receipt_set"] = serde_json::to_value(&signed).map_err(|err| {
            ProviderError::Provider(format!("fetch receipt set encode failed: {err}"))
        })?;
        answer["receipt_attestation"] = json!(FETCH_RECEIPT_SET_ATTESTATION);
        if let Some(object) = answer.as_object_mut() {
            object.remove("receipts");
            object.remove("distinct_holders");
            object.remove("required_distinct_holders");
        }
        Ok(())
    }

    /// Sign one distinct-holder refusal and attach that set. `required` is the
    /// caller's count on this path, as on a success. The availability answer's
    /// holder-count fields are not read. Unsigned copies of the counts and
    /// receipts are dropped: readers use the verified payload. An answer
    /// without rows is left unchanged.
    fn attach_signed_fetch_receipt_set(
        data_dir: &Path,
        cid: &str,
        required: u8,
        request_nonce: &str,
        answer: &mut Value,
    ) -> Result<bool, ProviderError> {
        let Some(receipts) = answer.get("receipts").filter(|value| value.is_array()) else {
            return Ok(false);
        };
        let receipts: Vec<FetchReceipt> =
            serde_json::from_value(receipts.clone()).map_err(|err| {
                ProviderError::Provider(format!("fetch receipt set decode failed: {err}"))
            })?;
        let for_request: Vec<FetchReceipt> = receipts
            .into_iter()
            .filter(|receipt| receipt.requested_cid == cid)
            .collect();
        if for_request.is_empty() {
            return Ok(false);
        }
        let requester_did = elastos_identity::runtime_did(data_dir)
            .map_err(|_| ProviderError::Provider("content receipt signer unavailable".into()))?;
        if for_request.iter().any(|receipt| {
            receipt.verified
                && serve_attempt_nonce(request_nonce, receipt.attempt)
                    .as_deref()
                    .zip(receipt.serve_nonce.as_deref())
                    .zip(receipt.countersignature.as_ref())
                    .is_none_or(|((issued, row_nonce), signed)| {
                        issued != row_nonce
                            || verify_holder_serve_receipt(
                                signed,
                                &receipt.peer_did,
                                &receipt.requested_cid,
                                &requester_did,
                                receipt.bytes_received,
                                issued,
                            )
                            .is_err()
                    })
        }) {
            return Ok(false);
        }
        Self::attach_signed_rows(data_dir, cid, required, request_nonce, for_request, answer)?;
        Ok(true)
    }

    async fn publish_staged(&self, request: &Value) -> Result<Value, ProviderError> {
        let parent = crate::protected_content_runtime::protected_content_root(&self.data_dir);
        let root = request["directory"]
            .as_str()
            .map(PathBuf::from)
            .filter(|path| {
                path.parent() == Some(parent.as_path())
                    || crate::custody_pool_seal::storage::is_remote_seal_spool(&self.data_dir, path)
            })
            .filter(|path| {
                path.file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.starts_with("publish-"))
            })
            .ok_or_else(|| {
                ProviderError::Provider("invalid protected publication directory".into())
            })?;
        let object_did = request["object_did"].as_str().map(str::to_owned);
        let publisher_did = request["publisher_did"].as_str().map(str::to_owned);
        let staged = tokio::task::spawn_blocking(move || {
            stage_content_publish(root, object_did, publisher_did)
        })
        .await
        .map_err(|_| {
            ProviderError::Provider("protected publication preparation failed".into())
        })??;
        self.publish(ContentPublishInput::new(request).staged(&staged))
            .await
    }

    async fn publish(&self, input: ContentPublishInput<'_>) -> Result<Value, ProviderError> {
        let ContentPublishInput { request, staged } = input;
        let kind = request.get("kind").and_then(|kind| kind.as_str());
        let include_file_cids = request.get("include_file_cids") == Some(&Value::Bool(true));
        let pin = request
            .get("pin")
            .and_then(|pin| pin.as_bool())
            .unwrap_or(true);
        let registry = self.registry()?;

        let (ipfs_op, ipfs_request, expected_files, accounting_observation) =
            if let Some(staged) = staged {
                (
                    "runtime_add_local_object".to_string(),
                    Value::Null,
                    staged.files.iter().map(|(path, _)| path.clone()).collect(),
                    staged.accounting,
                )
            } else {
                let mut ipfs_request = match kind {
                    Some("directory") => {
                        let files = request
                            .get("files")
                            .cloned()
                            .unwrap_or_else(|| Value::Array(Vec::new()));
                        if !files.is_array() {
                            return Ok(provider_error("invalid_request", "files must be an array"));
                        }
                        let files = with_directory_object_manifest(
                            files,
                            request
                                .get("object_kind")
                                .and_then(|value| value.as_str())
                                .unwrap_or("directory"),
                            request.get("object_did").and_then(|value| value.as_str()),
                            request
                                .get("publisher_did")
                                .and_then(|value| value.as_str()),
                            request.get("links"),
                        )?;
                        json!({
                            "op": "add_directory",
                            "files": files,
                            "pin": pin,
                        })
                    }
                    Some("file") => {
                        let data = request
                            .get("data")
                            .and_then(|data| data.as_str())
                            .filter(|data| !data.trim().is_empty())
                            .ok_or_else(|| {
                                ProviderError::Provider("content file publish requires data".into())
                            })?;
                        let filename = request
                            .get("filename")
                            .and_then(|filename| filename.as_str())
                            .filter(|filename| !filename.trim().is_empty())
                            .unwrap_or("content.bin");
                        json!({
                            "op": "add_bytes",
                            "data": data,
                            "filename": filename,
                            "pin": pin,
                        })
                    }
                    Some(_) | None => {
                        return Ok(provider_error(
                            "unsupported_content_kind",
                            "content publish supports kind=directory or kind=file",
                        ));
                    }
                };
                if let (Some("file"), Some(id)) = (kind, request["copy_id"].as_str()) {
                    ipfs_request["filename"] = json!(id);
                    ipfs_request["wrap"] = json!(true);
                }
                if include_file_cids {
                    if kind != Some("directory") {
                        return Ok(provider_error(
                            "invalid_request",
                            "file CIDs require a directory publish",
                        ));
                    }
                    ipfs_request["include_file_cids"] = Value::Bool(true);
                }
                let expected_files: BTreeSet<String> = if include_file_cids {
                    ipfs_request["files"]
                        .as_array()
                        .expect("directory files are an array")
                        .iter()
                        .filter_map(|file| file["path"].as_str().map(str::to_owned))
                        .collect()
                } else {
                    Default::default()
                };

                let ipfs_op = ipfs_request["op"].as_str().unwrap_or("publish").to_string();
                (
                    ipfs_op,
                    ipfs_request,
                    expected_files,
                    content_accounting_observation_from_publish_request(request),
                )
            };
        let requirements = AvailabilityRequirements::from_request(request);
        let object_did = request
            .get("object_did")
            .and_then(|value| value.as_str())
            .map(str::to_string);
        let publisher_did = request
            .get("publisher_did")
            .and_then(|value| value.as_str())
            .map(str::to_string);
        let publisher_did = Some(self.effective_publisher_did(publisher_did.as_deref())?);
        let storage_quota = self.principal_storage_quota_for_request(
            publisher_did.as_deref().unwrap_or_default(),
            &requirements,
            if pin {
                accounting_observation.bytes
            } else {
                Some(0)
            },
            None,
        )?;
        if storage_quota.get("status").and_then(|value| value.as_str()) == Some("quota_exceeded") {
            return Ok(provider_error(
                "storage_quota_exceeded",
                "content publish exceeds the principal storage quota",
            ));
        }
        // Writing bytes into the local store and replicating them across the
        // availability plane are different orders of magnitude -- the first is
        // local I/O, the second waits on other nodes -- so they are timed
        // apart. A publish that takes minutes is almost always the second, and
        // saying so should not require inferring it.
        let started = std::time::Instant::now();
        let staging = staged
            .filter(|_| pin)
            .map(|_| crate::ipfs_exchange::staging_guard(&self.data_dir))
            .transpose()
            .map_err(ProviderError::Io)?;
        let ipfs_response = if let Some(staged) = staged {
            use crate::custody_pool_seal::storage::{
                is_remote_seal_spool, reserve_spool_import, settle_spool_import,
            };
            let seal_spool = is_remote_seal_spool(&self.data_dir, &staged.root);
            if seal_spool {
                let bytes = staged
                    .files
                    .iter()
                    .fold(0_u64, |total, (_, bytes)| total.saturating_add(*bytes));
                reserve_spool_import(&self.data_dir, &staged.root, bytes)
                    .await
                    .map_err(|error| ProviderError::Provider(error.to_string()))?;
            }
            let handed = hand_over_object(&self.data_dir, &staged.root, &staged.files).await?;
            let (cid, file_cids) = registry
                .add_local_ipfs_object_with_file_cids(&handed.path, &staged.files)
                .await?;
            if seal_spool {
                settle_spool_import(&self.data_dir, &staged.root)
                    .map_err(|error| ProviderError::Provider(error.to_string()))?;
            }
            provider_ok(json!({"cid": cid, "file_cids": file_cids}))
        } else {
            self.invoke_provider(
                &registry,
                "ipfs",
                &ipfs_op,
                ipfs_request,
                ProviderTransfer::Bytes,
            )
            .await?
        };
        let cid = provider_response_cid(&ipfs_response)?;
        let file_cids = include_file_cids
            .then(|| {
                let table = ipfs_response["data"]["file_cids"]
                    .as_object()
                    .ok_or_else(|| {
                        ProviderError::Provider("content backend response missing file CIDs".into())
                    })?;
                if table.len() != expected_files.len()
                    || !expected_files.iter().all(|path| {
                        table
                            .get(path)
                            .and_then(Value::as_str)
                            .is_some_and(is_valid_cid)
                    })
                {
                    return Err(ProviderError::Provider(
                        "content backend returned an invalid file CID table".into(),
                    ));
                }
                Ok(Value::Object(table.clone()))
            })
            .transpose()?;
        if staged.is_some() && pin {
            self.pin_imported_cid(&registry, &cid, "content staged publication")
                .await?;
        }
        drop(staging);
        tracing::debug!(
            phase = "ipfs_add",
            op = %ipfs_op,
            bytes = accounting_observation.bytes.unwrap_or_default(),
            elapsed_ms = started.elapsed().as_millis(),
            "content publish phase"
        );
        let local_outcome = AvailabilityOutcome::local_publish(pin);
        // `local_pin` keeps the object on this node only; no network replication is attempted.
        let local_only_policy = request
            .get("availability_policy")
            .and_then(|value| value.as_str())
            == Some(LOCAL_PIN_AVAILABILITY_POLICY);
        let outcome = if pin && !local_only_policy {
            let started = std::time::Instant::now();
            let ensured = self
                .ensure_network_availability(
                    &registry,
                    &cid,
                    request,
                    &local_outcome,
                    AvailabilityRequestContext {
                        object_did: object_did.as_deref(),
                        publisher_did: publisher_did.as_deref(),
                        accounting_observation,
                    },
                )
                .await?
                .unwrap_or(local_outcome);
            tracing::debug!(
                phase = "availability_ensure",
                status = %ensured.status,
                replicas = ensured.replicas,
                elapsed_ms = started.elapsed().as_millis(),
                "content publish phase"
            );
            ensured
        } else {
            local_outcome
        };
        // The tail after availability. Measured at ~14 s for a 29 KB object
        // while a Mainline DHT put_mutable timed out on the same millisecond,
        // which is a coincidence worth either proving or discarding: the work
        // here is local file writes and should be immeasurable.
        let tail_started = std::time::Instant::now();
        let receipt = self.write_receipt(ReceiptInput {
            cid: cid.clone(),
            object_did,
            publisher_did,
            provider: outcome.provider.clone(),
            policy: outcome.policy.clone(),
            status: outcome.status.clone(),
            replicas: outcome.replicas,
            peer_selection: outcome.peer_selection.clone(),
            quota: outcome.quota.clone(),
            repair_worker: outcome.repair_worker.clone(),
            storage_market: outcome.storage_market.clone(),
            repair_graph: outcome.repair_graph.clone(),
            abuse_controls: outcome.abuse_controls.clone(),
            accounting: content_accounting_json_with_storage_quota(
                "publish_request",
                accounting_observation,
                outcome.replicas,
                storage_quota,
            ),
        })?;
        let receipt_ms = tail_started.elapsed().as_millis();
        let repair_task = self.record_repair_task(&receipt, &outcome, requirements, false)?;
        tracing::debug!(
            phase = "publish_tail",
            receipt_ms,
            repair_task_ms = tail_started
                .elapsed()
                .as_millis()
                .saturating_sub(receipt_ms),
            total_ms = tail_started.elapsed().as_millis(),
            "content publish phase"
        );

        let mut data = json!({
            "cid": cid,
            "uri": format!("elastos://{cid}"),
            "availability": outcome.to_json(),
            "repair_task": repair_task,
            "receipt": receipt,
        });
        if let Some(root) = ipfs_response["data"].get("stored_root") {
            data["stored_root"] = root.clone();
        }
        if let Some(file_cids) = file_cids {
            data["file_cids"] = file_cids;
        }
        Ok(provider_ok(data))
    }

    async fn admission(&self, request: &Value) -> Result<Value, ProviderError> {
        let cid = request
            .get("cid")
            .and_then(|cid| cid.as_str())
            .filter(|cid| !cid.trim().is_empty())
            .ok_or_else(|| ProviderError::Provider("content admission requires cid".into()))?;
        if !is_valid_cid(cid) {
            return Ok(provider_error(
                "invalid_cid",
                "content admission requires a valid CID",
            ));
        }

        let requirements = AvailabilityRequirements::from_request(request);
        let publisher_did = request
            .get("publisher_did")
            .and_then(|value| value.as_str())
            .map(str::to_string);
        let publisher_did = self.effective_publisher_did(publisher_did.as_deref())?;
        let incoming_content_bytes = admission_content_bytes_from_request(request);
        let mut storage_quota = if requirements.max_storage_bytes_per_principal.is_some()
            && incoming_content_bytes.is_none()
        {
            json!({
                "schema": CONTENT_STORAGE_QUOTA_SCHEMA,
                "policy": "principal_storage_quota",
                "scope": "content-availability",
                "enforced": true,
                "status": "known_size_required",
                "principal_did": publisher_did,
                "reason": "remote admission with a storage quota requires estimated content bytes before transfer",
            })
        } else {
            self.principal_storage_quota_for_request(
                &publisher_did,
                &requirements,
                incoming_content_bytes,
                Some(cid),
            )?
        };
        let quota_status = storage_quota
            .get("status")
            .and_then(|value| value.as_str())
            .unwrap_or("unknown");
        let accepted = !matches!(quota_status, "quota_exceeded" | "known_size_required");
        let reason = match quota_status {
            "quota_exceeded" => {
                Some("remote content replica would exceed the principal storage quota")
            }
            "known_size_required" => Some("remote content admission requires known content bytes"),
            _ => None,
        };

        let mut admission = json!({
            "schema": CONTENT_ADMISSION_SCHEMA,
            "policy": "content_provider_principal_quota_preflight",
            "scope": "content-availability",
            "accepted": accepted,
            "status": if accepted { "accepted" } else { "rejected" },
            "reason": reason,
            "cid": cid,
            "publisher_did": publisher_did,
            "estimated_content_bytes": incoming_content_bytes,
            "quota": storage_quota,
            "checked_at": now_unix_secs(),
            "app_visible": false,
        });
        if accepted {
            if let Some(federated_abuse_control_exchange) = &self.federated_abuse_control_exchange {
                let signed_exchange_request =
                    self.sign_federated_abuse_control_exchange_request(&admission, request)?;
                let abuse_control_exchange = federated_abuse_control_exchange
                    .exchange(&signed_exchange_request)
                    .await
                    .unwrap_or_else(|err| {
                        federated_abuse_control_exchange_unavailable(
                            err,
                            federated_abuse_control_exchange,
                        )
                    });
                if abuse_control_exchange
                    .get("accepted")
                    .and_then(|value| value.as_bool())
                    != Some(true)
                {
                    admission["accepted"] = Value::Bool(false);
                    admission["status"] = Value::String("rejected".to_string());
                    let abuse_reason = abuse_control_exchange
                        .get("reason")
                        .and_then(|value| value.as_str())
                        .unwrap_or("federated abuse control rejected admission");
                    admission["reason"] = Value::String(format!(
                        "federated abuse control rejected admission: {abuse_reason}"
                    ));
                }
                admission["federated_abuse_control_exchange"] = abuse_control_exchange;
            }
        }
        if admission.get("accepted").and_then(|value| value.as_bool()) == Some(true) {
            if let Some(federated_quota_ledger_exchange) = &self.federated_quota_ledger_exchange {
                let signed_exchange_request =
                    self.sign_federated_quota_ledger_exchange_request(&admission, request)?;
                let quota_ledger_exchange = federated_quota_ledger_exchange
                    .exchange(&signed_exchange_request)
                    .await
                    .unwrap_or_else(|err| {
                        federated_quota_ledger_exchange_unavailable(
                            err,
                            federated_quota_ledger_exchange,
                        )
                    });
                let quota_ledger_policy = federated_quota_ledger_policy_from_exchange(
                    &storage_quota,
                    &quota_ledger_exchange,
                );
                if let Some(quota) = storage_quota.as_object_mut() {
                    quota.insert(
                        "federated_quota_ledger_policy".to_string(),
                        quota_ledger_policy,
                    );
                }
                admission["quota"] = storage_quota.clone();
                if quota_ledger_exchange
                    .get("accepted")
                    .and_then(|value| value.as_bool())
                    != Some(true)
                {
                    admission["accepted"] = Value::Bool(false);
                    admission["status"] = Value::String("rejected".to_string());
                    let quota_reason = quota_ledger_exchange
                        .get("reason")
                        .and_then(|value| value.as_str())
                        .unwrap_or("federated quota ledger rejected admission");
                    admission["reason"] = Value::String(format!(
                        "federated quota ledger rejected admission: {quota_reason}"
                    ));
                }
                admission["federated_quota_ledger_exchange"] = quota_ledger_exchange;
            }
        }
        if admission.get("accepted").and_then(|value| value.as_bool()) == Some(true) {
            if let Some(storage_market_admission) = &self.storage_market_admission {
                let market_request = storage_market_admission_request(&admission, request);
                let market_decision = storage_market_admission
                    .decide(&market_request)
                    .await
                    .unwrap_or_else(storage_market_admission_unavailable);
                if market_decision
                    .get("accepted")
                    .and_then(|value| value.as_bool())
                    != Some(true)
                {
                    admission["accepted"] = Value::Bool(false);
                    admission["status"] = Value::String("rejected".to_string());
                    let market_reason = market_decision
                        .get("reason")
                        .and_then(|value| value.as_str())
                        .unwrap_or("external storage market rejected admission");
                    admission["reason"] = Value::String(format!(
                        "storage market admission rejected: {market_reason}"
                    ));
                }
                admission["storage_market_admission"] = market_decision;
            }
        }
        let receipt = self.sign_admission_receipt(request, &mut admission)?;

        Ok(provider_ok(json!({
            "cid": cid,
            "admission": admission,
            "receipt": receipt,
        })))
    }

    async fn import_exact(&self, request: &Value) -> Result<Value, ProviderError> {
        validate_import_exact_invocation(request)?;
        let cid = request
            .get("cid")
            .and_then(|cid| cid.as_str())
            .filter(|cid| !cid.trim().is_empty())
            .ok_or_else(|| ProviderError::Provider("content import_exact requires cid".into()))?;
        if !is_valid_cid(cid) {
            return Ok(provider_error(
                "invalid_cid",
                "content import_exact requires a valid CID",
            ));
        }
        let staged = IMPORT_FILE.try_with(|slot| slot.take()).ok().flatten();
        let mut inline = Vec::new();
        let size = if let Some(file) = &staged {
            let size = file.metadata().await.map_err(ProviderError::Io)?.len();
            if size > IMPORT_EXACT_MAX_BYTES as u64 {
                return Err(ProviderError::Provider(format!(
                    "content import_exact payload exceeds {IMPORT_EXACT_MAX_BYTES} bytes"
                )));
            }
            size
        } else {
            inline = import_exact_payload_bytes(request)?;
            inline.len() as u64
        };
        let requirements = AvailabilityRequirements::from_request(request);
        let publisher_did = request
            .get("publisher_did")
            .and_then(|value| value.as_str())
            .map(str::to_string);
        let publisher_did = Some(self.effective_publisher_did(publisher_did.as_deref())?);
        let storage_quota = self.principal_storage_quota_for_request(
            publisher_did.as_deref().unwrap_or_default(),
            &requirements,
            Some(size),
            Some(cid),
        )?;
        if storage_quota.get("status").and_then(|value| value.as_str()) == Some("quota_exceeded") {
            return Ok(provider_error(
                "storage_quota_exceeded",
                "content import_exact exceeds the principal storage quota",
            ));
        }
        let filename = request
            .get("filename")
            .and_then(|filename| filename.as_str())
            .filter(|filename| !filename.trim().is_empty())
            .unwrap_or("content.bin");
        let registry = self.registry()?;
        let staging =
            crate::ipfs_exchange::staging_guard(&self.data_dir).map_err(ProviderError::Io)?;
        let matches = if let Some(mut file) = staged {
            // The storage provider reads it from this operation's own folder,
            // which stays until add_path ends.
            let handed =
                crate::ipfs_exchange::receive(&self.data_dir, size).map_err(ProviderError::Io)?;
            let path = handed.path.join("content");
            let mut dest = tokio::fs::File::create_new(&path)
                .await
                .map_err(ProviderError::Io)?;
            let (cid_version, raw_leaves) =
                cid_import_layout(cid, size, &mut file, &mut dest).await?;
            tokio::io::AsyncWriteExt::flush(&mut dest)
                .await
                .map_err(ProviderError::Io)?;
            let added = self
                .invoke_provider(
                    &registry,
                    "ipfs",
                    "add_path",
                    json!({
                        "op": "add_path",
                        "path": path,
                        "pin": false,
                        "cid_version": cid_version,
                        "raw_leaves": raw_leaves
                    }),
                    ProviderTransfer::Json,
                )
                .await?;
            provider_response_ok(&added, "content exact-CID check")?;
            provider_response_cid(&added)? == cid
        } else {
            verify_exact_content_cid_with_filename(&registry, cid, &inline, filename).await?
        };
        if !matches {
            return Ok(provider_error(
                "cid_mismatch",
                "content import_exact produced a different CID; exact-CID import requires block-level compatible bytes",
            ));
        }
        self.pin_imported_cid(&registry, cid, "content import_exact")
            .await?;
        drop(staging);

        let outcome = AvailabilityOutcome {
            provider: "ipfs-provider".to_string(),
            policy: "carrier_exact_import".to_string(),
            status: "local_pinned".to_string(),
            replicas: 1,
            reason: None,
            peer_selection: local_peer_selection_json(),
            quota: local_quota_json(),
            repair_worker: repair_worker_json(false),
            storage_market: local_storage_market_json(),
            repair_graph: local_repair_graph_json(),
            abuse_controls: local_abuse_controls_json(),
        };
        let object_did = request
            .get("object_did")
            .and_then(|value| value.as_str())
            .map(str::to_string);
        let receipt = self.write_receipt(ReceiptInput {
            cid: cid.to_string(),
            object_did,
            publisher_did,
            provider: outcome.provider.clone(),
            policy: outcome.policy.clone(),
            status: outcome.status.clone(),
            replicas: outcome.replicas,
            peer_selection: outcome.peer_selection.clone(),
            quota: outcome.quota.clone(),
            repair_worker: outcome.repair_worker.clone(),
            storage_market: outcome.storage_market.clone(),
            repair_graph: outcome.repair_graph.clone(),
            abuse_controls: outcome.abuse_controls.clone(),
            accounting: content_accounting_json_with_storage_quota(
                "carrier_exact_import",
                ContentAccountingObservation {
                    files: Some(1),
                    bytes: Some(size),
                },
                outcome.replicas,
                storage_quota,
            ),
        })?;
        let repair_task = self.record_repair_task(&receipt, &outcome, requirements, false)?;

        Ok(provider_ok(json!({
            "cid": cid,
            "uri": format!("elastos://{cid}"),
            "availability": outcome.to_json(),
            "repair_task": repair_task,
            "receipt": receipt,
            "import": {
                "schema": "elastos.content.import-exact/v1",
                "method": "carrier_provider_stream",
                "bytes": size,
                "verified_cid": true,
            }
        })))
    }

    /// Pins `cid` once an import has added its blocks unpinned and produced
    /// exactly that CID.
    async fn pin_imported_cid(
        &self,
        registry: &ProviderRegistry,
        cid: &str,
        label: &str,
    ) -> Result<(), ProviderError> {
        let response = self
            .invoke_provider(
                registry,
                "ipfs",
                "pin",
                json!({ "op": "pin", "cid": cid }),
                ProviderTransfer::Json,
            )
            .await?;
        provider_response_ok(&response, label)
    }

    async fn unpublish(&self, request: &Value) -> Result<Value, ProviderError> {
        let cid = request
            .get("cid")
            .and_then(|cid| cid.as_str())
            .filter(|cid| !cid.trim().is_empty())
            .ok_or_else(|| ProviderError::Provider("content unpublish requires cid".into()))?;
        if !is_valid_cid(cid) {
            return Ok(provider_error(
                "invalid_cid",
                "content unpublish requires a valid CID",
            ));
        }

        let registry = self.registry()?;
        let _guard = RESTORE_OR_WITHDRAW.lock().await;
        let ipfs_response = self
            .invoke_provider(
                &registry,
                "ipfs",
                "unpin",
                json!({
                    "op": "unpin",
                    "cid": cid,
                }),
                ProviderTransfer::Json,
            )
            .await?;
        if ipfs_response.get("status").and_then(Value::as_str) == Some("error") {
            // An unpin that fails because the CID is no longer pinned (an
            // earlier unpublish got this far before it was interrupted)
            // completes the unpublish: verified absence, not a guess.
            let status = self
                .invoke_provider(
                    &registry,
                    "ipfs",
                    "pin_status",
                    json!({ "op": "pin_status", "cid": cid }),
                    ProviderTransfer::Json,
                )
                .await?;
            if !(status.get("status").and_then(Value::as_str) == Some("ok")
                && status["data"]["pinned"] == false)
            {
                provider_response_ok(&ipfs_response, "content unpublish")?;
            }
        }
        self.record_withdrawal(request, cid)
    }

    pub(crate) fn record_withdrawal(
        &self,
        request: &Value,
        cid: &str,
    ) -> Result<Value, ProviderError> {
        let previous_receipt = self.latest_receipt_for_cid(cid).transpose()?;
        let outcome = AvailabilityOutcome {
            provider: "ipfs-provider".to_string(),
            policy: "local_unpublish".to_string(),
            status: "local_unpinned".to_string(),
            replicas: 0,
            reason: None,
            peer_selection: local_peer_selection_json(),
            quota: local_quota_json(),
            repair_worker: repair_worker_json(false),
            storage_market: local_storage_market_json(),
            repair_graph: local_repair_graph_json(),
            abuse_controls: local_abuse_controls_json(),
        };
        let receipt = self.write_receipt(ReceiptInput {
            cid: cid.to_string(),
            object_did: request
                .get("object_did")
                .and_then(|value| value.as_str())
                .map(str::to_string)
                .or_else(|| {
                    previous_receipt
                        .as_ref()
                        .and_then(|receipt| receipt.payload.object_did.clone())
                }),
            publisher_did: request
                .get("publisher_did")
                .and_then(|value| value.as_str())
                .map(str::to_string)
                .or_else(|| {
                    previous_receipt
                        .as_ref()
                        .map(|receipt| receipt.payload.publisher_did.clone())
                }),
            provider: outcome.provider.clone(),
            policy: outcome.policy.clone(),
            status: outcome.status.clone(),
            replicas: outcome.replicas,
            peer_selection: outcome.peer_selection.clone(),
            quota: outcome.quota.clone(),
            repair_worker: outcome.repair_worker.clone(),
            storage_market: outcome.storage_market.clone(),
            repair_graph: outcome.repair_graph.clone(),
            abuse_controls: outcome.abuse_controls.clone(),
            accounting: self.content_accounting_from_previous_or_unknown(
                cid,
                "local_unpublish",
                outcome.replicas,
            )?,
        })?;
        let repair_task = self.record_repair_task(
            &receipt,
            &outcome,
            AvailabilityRequirements::from_request(request),
            false,
        )?;

        Ok(provider_ok(json!({
            "cid": cid,
            "uri": format!("elastos://{cid}"),
            "availability": outcome.to_json(),
            "repair_task": repair_task,
            "receipt": receipt,
        })))
    }

    async fn ensure(&self, request: &Value) -> Result<Value, ProviderError> {
        self.pin_for_availability(request, "local_ensure_pin", "local_ensure_failed", false)
            .await
    }

    /// Distinguishes the two facts an availability request can ask for.
    ///
    /// The publisher asking this admitted peer for one copy on itself is
    /// answered completely by a verified local pin, and the publisher counts
    /// this node as one distinct peer. That covers `carrier_replica`, and
    /// `carrier_block_graph_import` for a graph whose blocks the publisher has
    /// just delivered.
    ///
    /// Every other policy is this node asking the network for placement, which
    /// still goes to the configured availability provider under its requested
    /// requirements.
    fn is_local_replica_request(request: &Value) -> bool {
        request
            .get("availability_policy")
            .and_then(|value| value.as_str())
            .is_some_and(|policy| LOCAL_REPLICA_AVAILABILITY_POLICIES.contains(&policy))
    }

    async fn repair(&self, request: &Value) -> Result<Value, ProviderError> {
        self.pin_for_availability(request, "local_repair_pin", "local_repair_failed", false)
            .await
    }

    async fn pin_for_availability(
        &self,
        request: &Value,
        success_policy: &str,
        failure_policy: &str,
        repair_worker_attempt: bool,
    ) -> Result<Value, ProviderError> {
        let cid = request
            .get("cid")
            .and_then(|cid| cid.as_str())
            .filter(|cid| !cid.trim().is_empty())
            .ok_or_else(|| ProviderError::Provider("content repair requires cid".into()))?;
        let root = LIBRARY_REPAIR_ROOT.try_with(Clone::clone).ok().flatten();
        if !is_valid_cid(cid) || root.as_deref().is_some_and(|r| !is_valid_cid(r)) {
            return Ok(provider_error(
                "invalid_cid",
                "content repair requires a valid CID",
            ));
        }

        let registry = self.registry()?;
        let ipfs_response = self
            .invoke_provider(
                &registry,
                "ipfs",
                "pin",
                json!({
                    "op": "pin",
                    "cid": root.as_deref().unwrap_or(cid),
                }),
                ProviderTransfer::Json,
            )
            .await?;

        let pin_failed = ipfs_response
            .get("status")
            .and_then(|status| status.as_str())
            == Some("error");
        // A generic retry would pin the file independently of its directory.
        if pin_failed && root.is_some() {
            return Ok(ipfs_response);
        }
        let imported_local_object = if pin_failed {
            self.import_complete_local_object_matching(&registry, cid)
                .await?
        } else {
            false
        };
        let (status, policy, replicas, reason) = if pin_failed && !imported_local_object {
            (
                "repair_needed",
                failure_policy,
                0,
                ipfs_response
                    .get("message")
                    .and_then(|message| message.as_str())
                    .map(str::to_string),
            )
        } else if imported_local_object {
            ("local_pinned", "local_object_import", 1, None)
        } else {
            ("local_pinned", success_policy, 1, None)
        };
        // A local retention request stays local after a failed attempt too:
        // the repair task carries this policy into its later pin retry.
        let local_only_policy = request
            .get("availability_policy")
            .and_then(|value| value.as_str())
            == Some(LOCAL_PIN_AVAILABILITY_POLICY);
        let policy = if local_only_policy {
            LOCAL_PIN_AVAILABILITY_POLICY
        } else {
            policy
        };

        let local_outcome = AvailabilityOutcome {
            provider: "ipfs-provider".to_string(),
            policy: policy.to_string(),
            status: status.to_string(),
            replicas,
            reason,
            peer_selection: local_peer_selection_json(),
            quota: local_quota_json(),
            repair_worker: repair_worker_json(status == "repair_needed"),
            storage_market: local_storage_market_json(),
            repair_graph: local_repair_graph_json(),
            abuse_controls: local_abuse_controls_json(),
        };
        let object_did = request
            .get("object_did")
            .and_then(|value| value.as_str())
            .map(str::to_string);
        let publisher_did = request
            .get("publisher_did")
            .and_then(|value| value.as_str())
            .map(str::to_string);
        let accounting_observation = self
            .latest_receipt_for_cid(cid)
            .transpose()?
            .map(|receipt| content_accounting_observation_from_value(&receipt.payload.accounting))
            .unwrap_or_default();
        // `local_pin` keeps the object on this node only, for repair as for
        // publish, and a peer's own replica copy is answered by its local pin.
        let outcome = if local_outcome.status == "local_pinned"
            && !local_only_policy
            && !Self::is_local_replica_request(request)
        {
            self.ensure_network_availability(
                &registry,
                cid,
                request,
                &local_outcome,
                AvailabilityRequestContext {
                    object_did: object_did.as_deref(),
                    publisher_did: publisher_did.as_deref(),
                    accounting_observation,
                },
            )
            .await?
            .unwrap_or(local_outcome)
        } else {
            local_outcome
        };

        let receipt = self.write_receipt(ReceiptInput {
            cid: cid.to_string(),
            object_did,
            publisher_did,
            provider: outcome.provider.clone(),
            policy: outcome.policy.clone(),
            status: outcome.status.clone(),
            replicas: outcome.replicas,
            peer_selection: outcome.peer_selection.clone(),
            quota: outcome.quota.clone(),
            repair_worker: outcome.repair_worker.clone(),
            storage_market: outcome.storage_market.clone(),
            repair_graph: outcome.repair_graph.clone(),
            abuse_controls: outcome.abuse_controls.clone(),
            accounting: self.content_accounting_from_previous_or_unknown(
                cid,
                if repair_worker_attempt {
                    "repair_worker"
                } else {
                    outcome.policy.as_str()
                },
                outcome.replicas,
            )?,
        })?;
        let repair_task = self.record_repair_task(
            &receipt,
            &outcome,
            AvailabilityRequirements::from_request(request),
            repair_worker_attempt,
        )?;

        Ok(provider_ok(json!({
            "cid": cid,
            "uri": format!("elastos://{cid}"),
            "availability": outcome.to_json(),
            "repair_task": repair_task,
            "receipt": receipt,
        })))
    }

    async fn import_complete_local_object_matching(
        &self,
        registry: &ProviderRegistry,
        cid: &str,
    ) -> Result<bool, ProviderError> {
        let dirs = match complete_local_object_dirs(&self.data_dir).await {
            Ok(dirs) => dirs,
            Err(error) => {
                // The original pin failure still needs a receipt and a retry.
                tracing::warn!(%error, "content: repair could not scan local objects");
                return Ok(false);
            }
        };
        for dir in dirs {
            let _staging =
                crate::ipfs_exchange::staging_guard(&self.data_dir).map_err(ProviderError::Io)?;
            match self.import_local_object_dir(registry, &dir).await {
                // The import is unpinned; only the requested CID is pinned.
                Ok(imported_cid) if imported_cid == cid => {
                    let pinned = self
                        .invoke_provider(
                            registry,
                            "ipfs",
                            "pin",
                            json!({ "op": "pin", "cid": cid }),
                            ProviderTransfer::Json,
                        )
                        .await?;
                    return Ok(pinned["status"] == "ok");
                }
                Ok(_) => {}
                Err(err) => {
                    tracing::debug!(
                        dir = %dir.display(),
                        error = %err,
                        "content: local object import skipped"
                    );
                }
            }
        }
        Ok(false)
    }

    async fn import_local_object_dir(
        &self,
        registry: &ProviderRegistry,
        dir: &Path,
    ) -> Result<String, ProviderError> {
        import_local_object_dir(registry, &self.data_dir, dir).await
    }

    /// Restores the replicas this Content plane recorded: a complete local
    /// object is pinned and announced only when its imported CID has a Content
    /// receipt that was not withdrawn by unpublish.
    pub async fn restore_complete_local_objects(&self) {
        let notice = match self.restore_shares().await {
            Ok(notice) => notice,
            Err(error) => {
                tracing::warn!(%error, "content: share restore stopped");
                Some(ShareRestoreNotice::Failed)
            }
        };
        self.share_restore_notice(notice);
    }

    fn share_restore_notice(&self, notice: Option<ShareRestoreNotice>) {
        if let Err(error) = crate::notifications::share_restore_notice(&self.data_dir, notice) {
            tracing::warn!(%error, "content: could not update the share restore notice");
        }
    }

    async fn restore_shares(&self) -> Result<Option<ShareRestoreNotice>, ProviderError> {
        let mut receipts = match self.latest_receipts() {
            Ok(receipts) => receipts,
            Err(error) => {
                // A damaged ledger alone says nothing about local shares.
                if complete_local_object_dirs(&self.data_dir).await?.is_empty() {
                    tracing::warn!(%error, "content: cannot read receipts, no local objects to restore");
                    return Ok(None);
                }
                return Err(error);
            }
        };
        receipts.retain(|receipt| receipt.payload.status != "local_unpinned");
        let held: BTreeSet<String> = receipts.into_iter().map(|r| r.payload.cid).collect();
        // Finding an object's CID copies all its files into Kubo and starts it.
        if held.is_empty() {
            return Ok(None);
        }
        let registry = self.registry()?;
        let mut notice = None;
        let mut wait_deadline = None;
        for dir in complete_local_object_dirs(&self.data_dir).await? {
            // Retry this folder without holding up startup. Shutdown can cancel
            // the wait. All folders share the minute named in the notice.
            let _staging = loop {
                match crate::ipfs_exchange::staging_guard(&self.data_dir) {
                    Ok(guard) => break guard,
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        let deadline = wait_deadline.get_or_insert_with(|| {
                            tracing::warn!("content: share restore waiting for collection");
                            self.share_restore_notice(Some(ShareRestoreNotice::Waiting));
                            tokio::time::Instant::now() + Duration::from_secs(60)
                        });
                        if tokio::time::Instant::now() >= *deadline {
                            tracing::warn!("content: collection still busy after one minute");
                            return Ok(Some(ShareRestoreNotice::Failed));
                        }
                        let next = tokio::time::Instant::now() + Duration::from_millis(250);
                        tokio::time::sleep_until(next.min(*deadline)).await;
                    }
                    Err(error) => return Err(ProviderError::Io(error)),
                }
            };
            // Import returns the CID without pinning. Serialize only the
            // current receipt check and ensure with withdrawal.
            let imported = self.import_local_object_dir(&registry, &dir).await;
            let _guard = RESTORE_OR_WITHDRAW.lock().await;
            match imported {
                Ok(cid) if !held.contains(&cid) => tracing::warn!(
                    dir = %dir.display(),
                    cid = %cid,
                    "content: local object CID has no Content receipt; not restored"
                ),
                Ok(cid)
                    if !matches!(
                        self.latest_receipt_for_cid(&cid),
                        Some(Ok(receipt)) if receipt.payload.status != "local_unpinned"
                    ) =>
                {
                    continue
                }
                Ok(cid) => match self
                    .ensure(&json!({
                        "cid": cid,
                        "availability_requirements": {
                            "min_replicas": 1,
                            "max_replicas": 1,
                            "require_live_multi_peer_proof": false
                        }
                    }))
                    .await
                {
                    Ok(reply)
                        if reply["status"] != "ok"
                            || reply["data"]["availability"]["status"] == "repair_needed" =>
                    {
                        notice = Some(ShareRestoreNotice::Failed);
                        tracing::warn!(%cid, "content: restored object still needs repair");
                    }
                    Ok(_) => tracing::info!(
                        cid = %cid,
                        "content: restored complete local object replica"
                    ),
                    Err(err) => {
                        notice = Some(ShareRestoreNotice::Failed);
                        tracing::warn!(%cid, error = %err, "content: restore local object replica failed");
                    }
                },
                Err(err) => {
                    notice = Some(ShareRestoreNotice::Failed);
                    tracing::warn!(dir = %dir.display(), error = %err, "content: restore local object import skipped");
                }
            }
        }
        Ok(notice)
    }

    async fn ensure_network_availability(
        &self,
        registry: &ProviderRegistry,
        cid: &str,
        request: &Value,
        local: &AvailabilityOutcome,
        context: AvailabilityRequestContext<'_>,
    ) -> Result<Option<AvailabilityOutcome>, ProviderError> {
        let policy = request
            .get("availability_policy")
            .and_then(|value| value.as_str())
            .filter(|value| !value.trim().is_empty())
            .unwrap_or("network_default");
        let requirements = AvailabilityRequirements::from_request(request);
        let mut availability_request = json!({
            "op": "ensure",
            "cid": cid,
            "uri": format!("elastos://{cid}"),
            "policy": policy,
            "local": local.to_json(),
            "requirements": requirements.to_json(),
            "accounting": content_accounting_json(
                "availability_admission_estimate",
                context.accounting_observation,
                local.replicas,
            ),
        });
        if let Some(content_bytes) = context.accounting_observation.bytes {
            availability_request["estimated_content_bytes"] = Value::from(content_bytes);
        }
        if let Some(object_did) = context.object_did {
            availability_request["object_did"] = Value::String(object_did.to_string());
        }
        if let Some(publisher_did) = context.publisher_did {
            availability_request["publisher_did"] = Value::String(publisher_did.to_string());
        }

        match self
            .invoke_provider(
                registry,
                "availability",
                "ensure",
                availability_request,
                ProviderTransfer::Json,
            )
            .await
        {
            Ok(response) => Ok(Some(parse_availability_provider_response(
                &response,
                policy,
                local,
                &requirements,
            ))),
            Err(ProviderError::NoProvider(_)) => Ok(None),
            Err(err) => Ok(Some(AvailabilityOutcome::repair_needed(
                "availability-provider",
                policy,
                local.replicas,
                err.to_string(),
            ))),
        }
    }

    async fn run_repair_worker(&self, request: &Value) -> Result<Value, ProviderError> {
        validate_repair_worker_invocation(request)?;
        let force = request
            .get("force")
            .and_then(|value| value.as_bool())
            .unwrap_or(false);
        let include_healthy_check = request
            .get("include_healthy_check")
            .and_then(|value| value.as_bool())
            .unwrap_or(false);
        let limit = request
            .get("limit")
            .and_then(|value| value.as_u64())
            .and_then(|value| usize::try_from(value).ok())
            .unwrap_or(REPAIR_WORKER_DEFAULT_LIMIT)
            .clamp(1, REPAIR_WORKER_MAX_LIMIT);
        let max_attempts = request
            .get("max_attempts")
            .and_then(|value| value.as_u64())
            .and_then(|value| u32::try_from(value).ok())
            .unwrap_or(REPAIR_WORKER_DEFAULT_MAX_ATTEMPTS)
            .clamp(1, REPAIR_WORKER_MAX_ATTEMPTS_LIMIT);
        let failure_budget = request
            .get("failure_budget")
            .and_then(|value| value.as_u64())
            .and_then(|value| u32::try_from(value).ok())
            .unwrap_or(REPAIR_WORKER_DEFAULT_FAILURE_BUDGET)
            .clamp(1, REPAIR_WORKER_MAX_FAILURE_BUDGET);
        let now = now_unix_secs();
        let tasks = self.latest_repair_tasks()?;
        let total_tasks = tasks.len();
        let mut checked = 0_u32;
        let mut repaired = 0_u32;
        let mut failed = 0_u32;
        let mut skipped = 0_u32;
        let mut exhausted_attempts_skipped = 0_u32;
        let mut throttled = false;
        let mut external_dispatches = 0_u32;
        let mut external_dispatch_accepted = 0_u32;
        let mut external_dispatch_failed = 0_u32;
        let mut results = Vec::new();

        for task in tasks {
            if results.len() >= limit {
                skipped = skipped.saturating_add(1);
                continue;
            }
            if !task.is_repair_candidate(include_healthy_check) {
                skipped = skipped.saturating_add(1);
                continue;
            }
            if !force && !task.is_due(now) {
                skipped = skipped.saturating_add(1);
                continue;
            }
            if task.attempts >= max_attempts {
                skipped = skipped.saturating_add(1);
                exhausted_attempts_skipped = exhausted_attempts_skipped.saturating_add(1);
                continue;
            }
            if failed >= failure_budget {
                skipped = skipped.saturating_add(1);
                throttled = true;
                continue;
            }

            checked = checked.saturating_add(1);
            let external_dispatch = if let Some(external_repair_fleet) = self
                .external_repair_fleet
                .as_ref()
                .filter(|_| task.policy != LOCAL_PIN_AVAILABILITY_POLICY)
            {
                external_dispatches = external_dispatches.saturating_add(1);
                let dispatch_request = external_repair_fleet_dispatch_request(&task, now);
                let receipt = external_repair_fleet
                    .dispatch(&dispatch_request)
                    .await
                    .unwrap_or_else(external_repair_fleet_dispatch_failed);
                if receipt.get("accepted").and_then(|value| value.as_bool()) == Some(true) {
                    external_dispatch_accepted = external_dispatch_accepted.saturating_add(1);
                } else {
                    external_dispatch_failed = external_dispatch_failed.saturating_add(1);
                }
                Some(receipt)
            } else {
                None
            };
            let mut repair_request = json!({
                "op": "repair",
                "cid": task.cid,
                "availability_policy": task.policy,
                "availability_requirements": task.requirements,
            });
            if let Some(object_did) = task.object_did {
                repair_request["object_did"] = Value::String(object_did);
            }
            if let Some(publisher_did) = task.publisher_did {
                repair_request["publisher_did"] = Value::String(publisher_did);
            }

            match self
                .pin_for_availability(
                    &repair_request,
                    "local_repair_pin",
                    "local_repair_failed",
                    true,
                )
                .await
            {
                Ok(response)
                    if response.get("status").and_then(|value| value.as_str()) == Some("ok") =>
                {
                    let availability = response
                        .get("data")
                        .and_then(|data| data.get("availability"))
                        .cloned()
                        .unwrap_or_else(|| json!({"status": "unknown"}));
                    let status = availability
                        .get("status")
                        .and_then(|value| value.as_str())
                        .unwrap_or("unknown")
                        .to_string();
                    if status != "repair_needed" {
                        repaired = repaired.saturating_add(1);
                    } else {
                        failed = failed.saturating_add(1);
                    }
                    results.push(json!({
                        "cid": repair_request["cid"],
                        "status": status,
                        "availability": availability,
                        "external_repair_fleet_dispatch": external_dispatch,
                    }));
                }
                Ok(response) => {
                    failed = failed.saturating_add(1);
                    results.push(json!({
                        "cid": repair_request["cid"],
                        "status": "failed",
                        "response": response,
                        "external_repair_fleet_dispatch": external_dispatch,
                    }));
                }
                Err(err) => {
                    failed = failed.saturating_add(1);
                    results.push(json!({
                        "cid": repair_request["cid"],
                        "status": "failed",
                        "message": err.to_string(),
                        "external_repair_fleet_dispatch": external_dispatch,
                    }));
                }
            }
        }

        Ok(provider_ok(json!({
            "schema": REPAIR_WORKER_RUN_SCHEMA,
            "total_tasks": total_tasks,
            "checked": checked,
            "repaired": repaired,
            "failed": failed,
            "skipped": skipped,
            "quota": {
                "policy": "content_repair_worker_guardrail",
                "scope": "content-availability",
                "limit": limit,
                "max_limit": REPAIR_WORKER_MAX_LIMIT,
                "max_attempts": max_attempts,
                "failure_budget": failure_budget,
            },
            "abuse_controls": {
                "schema": REPAIR_WORKER_ABUSE_CONTROLS_SCHEMA,
                "runtime_invocation_required": true,
                "app_visible": false,
                "force_due_override": force,
                "exhausted_attempts_skipped": exhausted_attempts_skipped,
                "throttled": throttled,
            },
            "network_abuse_policy": network_abuse_policy_run_json(
                checked,
                failed,
                exhausted_attempts_skipped,
                throttled,
            ),
            "repair_fleet": repair_fleet_run_json(
                checked,
                repaired,
                failed,
                skipped,
                exhausted_attempts_skipped,
                throttled,
            ),
            "external_repair_fleet_policy": external_repair_fleet_run_policy_json(
                ExternalRepairFleetRunSummary {
                    checked,
                    repaired,
                    failed,
                    skipped,
                    exhausted_attempts_skipped,
                    throttled,
                    external_dispatches,
                    external_dispatch_accepted,
                    external_dispatch_failed,
                },
                self.external_repair_fleet.as_ref(),
            ),
            "results": results,
        })))
    }

    async fn status(&self, request: &Value) -> Result<Value, ProviderError> {
        if let Some(cid) = request.get("cid").and_then(|cid| cid.as_str()) {
            if !is_valid_cid(cid) {
                return Ok(provider_error(
                    "invalid_cid",
                    "content status requires a valid CID",
                ));
            }
            if let Some(receipt) = self.latest_receipt_for_cid(cid) {
                let receipt = receipt?;
                let repair_task = self.latest_repair_task_for_cid(cid).transpose()?;
                let mut availability = json!({
                        "status": receipt.payload.status,
                        "provider": receipt.payload.provider,
                        "policy": receipt.payload.policy,
                        "replicas": receipt.payload.replicas,
                "peer_selection": receipt.payload.peer_selection,
                "quota": receipt.payload.quota,
                "federated_quota_ledger_policy": federated_quota_ledger_policy_from_quota_json(
                    &receipt.payload.quota,
                    false,
                ),
                "repair_worker": receipt.payload.repair_worker,
                "storage_market": receipt.payload.storage_market,
                "storage_settlement_policy": storage_settlement_policy_from_market_json(
                    &receipt.payload.storage_market,
                ),
                "storage_market_admission_policy": storage_market_admission_policy_from_market_json(
                    &receipt.payload.storage_market,
                ),
                "repair_graph": receipt.payload.repair_graph,
                "abuse_controls": receipt.payload.abuse_controls,
                "network_abuse_policy": network_abuse_policy_for_availability_json(
                    &receipt.payload.abuse_controls,
                    &receipt.payload.peer_selection,
                ),
                "accounting": receipt.payload.accounting,
                "checked_at": receipt.payload.checked_at,
                    });
                if let Some(repair_task) = repair_task {
                    availability["repair_task"] =
                        serde_json::to_value(repair_task).map_err(|err| {
                            ProviderError::Provider(format!(
                                "content repair task encode failed: {err}"
                            ))
                        })?;
                }
                if let Some(storage_accounting) = self
                    .latest_storage_accounting_entry_for_cid(cid)
                    .transpose()?
                {
                    availability["storage_accounting"] = serde_json::to_value(storage_accounting)
                        .map_err(|err| {
                        ProviderError::Provider(format!(
                            "content storage accounting encode failed: {err}"
                        ))
                    })?;
                }
                return Ok(provider_ok(json!({
                    "cid": receipt.payload.cid,
                    "uri": receipt.payload.uri,
                    "availability": availability,
                    "receipt": receipt,
                })));
            }
            return Ok(provider_error(
                "missing",
                "content status has no availability receipt for this CID",
            ));
        }

        let emit_operator_alert = request
            .get("emit_operator_alert")
            .or_else(|| request.get("emit_operator_alerts"))
            .and_then(|value| value.as_bool())
            .unwrap_or(false);
        self.availability_dashboard(emit_operator_alert).await
    }

    fn write_receipt(
        &self,
        input: ReceiptInput,
    ) -> Result<SignedAvailabilityReceipt, ProviderError> {
        let signing_key =
            elastos_identity::runtime_signer(&self.data_dir).map_err(receipt_not_signed)?;
        let publisher_did = input
            .publisher_did
            .unwrap_or_else(|| signing_key.did().to_string());
        let receipt = AvailabilityReceipt {
            schema: AVAILABILITY_RECEIPT_SCHEMA.to_string(),
            cid: input.cid.clone(),
            uri: format!("elastos://{}", input.cid),
            object_did: input.object_did,
            publisher_did,
            provider: input.provider,
            policy: input.policy,
            status: input.status,
            replicas: input.replicas,
            peer_selection: input.peer_selection,
            quota: input.quota,
            repair_worker: input.repair_worker,
            storage_market: input.storage_market,
            repair_graph: input.repair_graph,
            abuse_controls: input.abuse_controls,
            accounting: input.accounting,
            checked_at: now_unix_secs(),
        };
        let payload_value = serde_json::to_value(&receipt).map_err(|err| {
            ProviderError::Provider(format!("content receipt encode failed: {err}"))
        })?;
        let payload = serde_json::to_string(&payload_value).map_err(|err| {
            ProviderError::Provider(format!("content receipt encode failed: {err}"))
        })?;
        let (signature, signer_did) = crate::crypto::sign_in_domain(
            &signing_key,
            AVAILABILITY_RECEIPT_DOMAIN,
            payload.as_bytes(),
        )
        .map_err(receipt_not_signed)?;
        let signed = SignedAvailabilityReceipt {
            payload: receipt,
            signature,
            signer_did,
        };
        append_jsonl(&self.receipts_path(), &signed)?;
        self.record_storage_accounting(&signed.payload)?;
        Ok(signed)
    }

    fn record_storage_accounting(
        &self,
        receipt: &AvailabilityReceipt,
    ) -> Result<ContentStorageAccountingEntry, ProviderError> {
        let entry = content_storage_accounting_entry_from_receipt(receipt);
        append_jsonl(&self.storage_accounting_path(), &entry)?;
        Ok(entry)
    }

    fn latest_receipt_for_cid(
        &self,
        cid: &str,
    ) -> Option<Result<SignedAvailabilityReceipt, ProviderError>> {
        self.receipts_for_cid(cid)
            .map(|mut receipts| receipts.pop())
            .transpose()
    }

    /// Every receipt of `cid`, oldest first.
    fn receipts_for_cid(&self, cid: &str) -> Result<Vec<SignedAvailabilityReceipt>, ProviderError> {
        let mut receipts = Vec::new();
        let path = self.receipts_path();
        if !path.exists() {
            return Ok(receipts);
        }
        let file = std::fs::File::open(path)?;
        for line in std::io::BufReader::new(file).lines() {
            let line = line?;
            if line.trim().is_empty() {
                continue;
            }
            let envelope: Value = serde_json::from_str(&line).map_err(|err| {
                ProviderError::Provider(format!("content receipt ledger decode failed: {err}"))
            })?;
            let row_cid = envelope
                .get("payload")
                .and_then(|payload| payload.get("cid"))
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    ProviderError::Provider(
                        "content receipt ledger decode failed: missing payload CID".into(),
                    )
                })?;
            if row_cid != cid {
                continue;
            }
            let receipt: SignedAvailabilityReceipt =
                serde_json::from_str(&line).map_err(|err| {
                    ProviderError::Provider(format!("content receipt ledger decode failed: {err}"))
                })?;
            verify_signed_receipt(&receipt)?;
            receipts.push(receipt);
        }
        Ok(receipts)
    }

    /// Whether the file's own pin is the one that an earlier Library share
    /// left: Home 2.0.2 pinned the shared file itself, Home now pins a
    /// directory for each share. Only a person's Library share writes a
    /// `local_pin` receipt in that person's name; a received file and an app's
    /// file have other receipts. `None` when the store or its receipts do not say.
    pub(crate) async fn pinned_by_an_older_share(&self, cid: &str) -> Option<bool> {
        let registry = self.registry().ok()?;
        if !crate::carrier::local_cid_pinned(&registry, cid).await? {
            return Some(false);
        }
        let mut receipts = self.receipts_for_cid(cid).ok()?;
        receipts.retain(|receipt| receipt.payload.status != "local_unpinned");
        (!receipts.is_empty()).then(|| {
            receipts.iter().all(|receipt| {
                receipt.payload.policy == LOCAL_PIN_AVAILABILITY_POLICY
                    && receipt.payload.publisher_did != receipt.signer_did
            })
        })
    }

    fn latest_receipts(&self) -> Result<Vec<SignedAvailabilityReceipt>, ProviderError> {
        let path = self.receipts_path();
        if !path.exists() {
            return Ok(Vec::new());
        }

        let file = std::fs::File::open(&path)?;
        let reader = std::io::BufReader::new(file);
        let mut latest = BTreeMap::new();
        for line in reader.lines() {
            let line = line?;
            if line.trim().is_empty() {
                continue;
            }
            let receipt: SignedAvailabilityReceipt =
                serde_json::from_str(&line).map_err(|err| {
                    ProviderError::Provider(format!("content receipt ledger decode failed: {err}"))
                })?;
            verify_signed_receipt(&receipt)?;
            latest.insert(receipt.payload.cid.clone(), receipt);
        }
        Ok(latest.into_values().collect())
    }

    fn latest_storage_accounting_entry_for_cid(
        &self,
        cid: &str,
    ) -> Option<Result<ContentStorageAccountingEntry, ProviderError>> {
        match self.latest_storage_accounting_entries() {
            Ok(entries) => entries.into_iter().find(|entry| entry.cid == cid).map(Ok),
            Err(err) => Some(Err(err)),
        }
    }

    fn latest_storage_accounting_entries(
        &self,
    ) -> Result<Vec<ContentStorageAccountingEntry>, ProviderError> {
        Ok(Self::storage_accounting_entries(&self.latest_receipts()?))
    }

    fn storage_accounting_entries(
        receipts: &[SignedAvailabilityReceipt],
    ) -> Vec<ContentStorageAccountingEntry> {
        receipts
            .iter()
            .map(|receipt| content_storage_accounting_entry_from_receipt(&receipt.payload))
            .collect()
    }

    async fn availability_dashboard(
        &self,
        emit_operator_alert: bool,
    ) -> Result<Value, ProviderError> {
        let receipts = self.latest_receipts()?;
        let tasks = self.latest_repair_tasks()?;
        let storage_accounting_entries = Self::storage_accounting_entries(&receipts);
        let storage_accounting_ledger =
            Self::storage_accounting_ledger_status(&storage_accounting_entries);
        let mut by_status: BTreeMap<String, u32> = BTreeMap::new();
        let mut by_provider: BTreeMap<String, u32> = BTreeMap::new();
        let mut by_quota_status: BTreeMap<String, u32> = BTreeMap::new();
        let mut total_replicas = 0_u32;
        let mut latest_checked_at = 0_u64;
        let mut quota_enforced = 0_u32;
        let mut quota_requirements_exceeded = 0_u32;
        let mut live_multi_peer_proofs = 0_u32;
        let mut remote_replicas = 0_u32;
        let mut remote_receipts = 0_u32;
        let mut verified_remote_receipts = 0_u32;
        let mut recent_remote_replicas = Vec::new();
        let mut peer_reputation_by_status: BTreeMap<String, u32> = BTreeMap::new();
        let mut peer_reputation_local_history_applied = 0_u32;
        let mut peer_reputation_federated = 0_u32;
        let mut accounted_objects = 0_u32;
        let mut accounted_files = 0_u64;
        let mut accounted_content_bytes = 0_u64;
        let mut accounted_replica_bytes = 0_u64;
        let mut storage_quota_enforced = 0_u32;
        let mut by_accounting_source: BTreeMap<String, u32> = BTreeMap::new();
        let mut abuse_controls_enforced = 0_u32;
        let mut abuse_controls_throttled = 0_u32;
        let mut abuse_attempted_operations = 0_u64;
        let mut abuse_failed_operations = 0_u64;
        let mut by_abuse_policy: BTreeMap<String, u32> = BTreeMap::new();
        for receipt in &receipts {
            *by_status.entry(receipt.payload.status.clone()).or_insert(0) += 1;
            *by_provider
                .entry(receipt.payload.provider.clone())
                .or_insert(0) += 1;
            total_replicas = total_replicas.saturating_add(receipt.payload.replicas);
            latest_checked_at = latest_checked_at.max(receipt.payload.checked_at);

            let quota_status = availability_quota_status(&receipt.payload.quota);
            *by_quota_status.entry(quota_status).or_insert(0) += 1;
            if receipt
                .payload
                .quota
                .get("enforced")
                .and_then(|value| value.as_bool())
                .unwrap_or(false)
            {
                quota_enforced = quota_enforced.saturating_add(1);
            }
            if receipt
                .payload
                .quota
                .get("requirements_exceed_quota")
                .and_then(|value| value.as_bool())
                .unwrap_or(false)
            {
                quota_requirements_exceeded = quota_requirements_exceeded.saturating_add(1);
            }
            if receipt
                .payload
                .peer_selection
                .get("live_multi_peer_proof")
                .and_then(|value| value.as_bool())
                .unwrap_or(false)
            {
                live_multi_peer_proofs = live_multi_peer_proofs.saturating_add(1);
            }
            let peer_reputation_policy =
                receipt.payload.peer_selection.get("peer_reputation_policy");
            let peer_attestation_exchange_policy = receipt
                .payload
                .peer_selection
                .get("peer_attestation_exchange_policy");
            let peer_reputation_status = peer_reputation_policy
                .and_then(|policy| policy.get("status"))
                .and_then(|value| value.as_str())
                .unwrap_or("not_reported")
                .to_string();
            *peer_reputation_by_status
                .entry(peer_reputation_status.clone())
                .or_insert(0) += 1;
            if peer_reputation_status == "local_history_applied" {
                peer_reputation_local_history_applied =
                    peer_reputation_local_history_applied.saturating_add(1);
            }
            if peer_reputation_policy
                .and_then(|policy| policy.get("federation"))
                .and_then(|federation| federation.get("configured"))
                .and_then(|value| value.as_bool())
                .unwrap_or(false)
            {
                peer_reputation_federated = peer_reputation_federated.saturating_add(1);
            }
            for replica in receipt
                .payload
                .peer_selection
                .get("replicas")
                .and_then(|value| value.as_array())
                .into_iter()
                .flatten()
            {
                if replica.get("role").and_then(|value| value.as_str()) == Some("remote") {
                    remote_replicas = remote_replicas.saturating_add(1);
                    let remote_receipt = replica.get("remote_receipt");
                    recent_remote_replicas.push(json!({
                        "cid": receipt.payload.cid,
                        "node_did": replica
                            .get("node_did")
                            .cloned()
                            .unwrap_or(Value::Null),
                        "endpoint_id": replica
                            .get("endpoint_id")
                            .cloned()
                            .unwrap_or(Value::Null),
                        "score": replica
                            .get("score")
                            .cloned()
                            .unwrap_or(Value::Null),
                        "selection_reason": replica
                            .get("selection_reason")
                            .cloned()
                            .unwrap_or(Value::Null),
                        "peer_reputation_policy": peer_reputation_policy
                            .cloned()
                            .unwrap_or(Value::Null),
                        "peer_attestation_exchange_policy": peer_attestation_exchange_policy
                            .cloned()
                            .unwrap_or(Value::Null),
                        "local_reputation": replica
                            .get("local_reputation")
                            .cloned()
                            .unwrap_or(Value::Null),
                        "status": replica
                            .get("status")
                            .cloned()
                            .unwrap_or(Value::Null),
                        "checked_at": receipt.payload.checked_at,
                        "remote_receipt": {
                            "verified": remote_receipt
                                .and_then(|receipt| receipt.get("verified"))
                                .cloned()
                                .unwrap_or(Value::Bool(false)),
                            "status": remote_receipt
                                .and_then(|receipt| receipt.get("status"))
                                .cloned()
                                .unwrap_or(Value::Null),
                            "signer_did": remote_receipt
                                .and_then(|receipt| receipt.get("signer_did"))
                                .cloned()
                                .unwrap_or(Value::Null),
                            "quota_status": remote_receipt
                                .and_then(|receipt| receipt.get("quota"))
                                .and_then(|quota| quota.get("status"))
                                .cloned()
                                .unwrap_or(Value::Null),
                            "content_bytes": remote_receipt
                                .and_then(|receipt| receipt.get("accounting"))
                                .and_then(|accounting| accounting.get("content_bytes"))
                                .cloned()
                                .unwrap_or(Value::Null),
                            "abuse_controls": remote_receipt
                                .and_then(|receipt| receipt.get("abuse_controls"))
                                .cloned()
                                .unwrap_or(Value::Null),
                        },
                    }));
                }
                if let Some(remote_receipt) = replica.get("remote_receipt") {
                    remote_receipts = remote_receipts.saturating_add(1);
                    if remote_receipt
                        .get("verified")
                        .and_then(|value| value.as_bool())
                        .unwrap_or(false)
                    {
                        verified_remote_receipts = verified_remote_receipts.saturating_add(1);
                    }
                }
            }

            let accounting = &receipt.payload.accounting;
            if accounting.get("schema").and_then(|value| value.as_str())
                == Some(CONTENT_ACCOUNTING_SCHEMA)
                && accounting
                    .get("observed")
                    .and_then(|value| value.as_bool())
                    .unwrap_or(false)
            {
                accounted_objects = accounted_objects.saturating_add(1);
                if let Some(files) = accounting.get("files").and_then(|value| value.as_u64()) {
                    accounted_files = accounted_files.saturating_add(files);
                }
                if let Some(bytes) = accounting
                    .get("content_bytes")
                    .and_then(|value| value.as_u64())
                {
                    accounted_content_bytes = accounted_content_bytes.saturating_add(bytes);
                }
                if let Some(bytes) = accounting
                    .get("replica_bytes_estimate")
                    .and_then(|value| value.as_u64())
                {
                    accounted_replica_bytes = accounted_replica_bytes.saturating_add(bytes);
                }
                if accounting
                    .get("storage_quota")
                    .and_then(|quota| quota.get("enforced"))
                    .and_then(|value| value.as_bool())
                    .unwrap_or(false)
                {
                    storage_quota_enforced = storage_quota_enforced.saturating_add(1);
                }
                let source = accounting
                    .get("source")
                    .and_then(|value| value.as_str())
                    .unwrap_or("unknown")
                    .to_string();
                *by_accounting_source.entry(source).or_insert(0) += 1;
            }

            let abuse_controls = &receipt.payload.abuse_controls;
            if abuse_controls
                .get("schema")
                .and_then(|value| value.as_str())
                == Some(CONTENT_ABUSE_CONTROLS_SCHEMA)
            {
                if abuse_controls
                    .get("enforced")
                    .and_then(|value| value.as_bool())
                    .unwrap_or(false)
                {
                    abuse_controls_enforced = abuse_controls_enforced.saturating_add(1);
                }
                if abuse_controls
                    .get("throttled")
                    .and_then(|value| value.as_bool())
                    .unwrap_or(false)
                {
                    abuse_controls_throttled = abuse_controls_throttled.saturating_add(1);
                }
                if let Some(attempted) = abuse_controls
                    .get("attempted_operations")
                    .and_then(|value| value.as_u64())
                {
                    abuse_attempted_operations =
                        abuse_attempted_operations.saturating_add(attempted);
                }
                if let Some(failed) = abuse_controls
                    .get("failed_operations")
                    .and_then(|value| value.as_u64())
                {
                    abuse_failed_operations = abuse_failed_operations.saturating_add(failed);
                }
                let policy = abuse_controls
                    .get("policy")
                    .and_then(|value| value.as_str())
                    .unwrap_or("unknown")
                    .to_string();
                *by_abuse_policy.entry(policy).or_insert(0) += 1;
            }
        }

        let mut repair_status_counts: BTreeMap<String, u32> = BTreeMap::new();
        let mut queued = 0_u32;
        let mut due = 0_u32;
        let mut healthy = 0_u32;
        let now = now_unix_secs();
        for task in &tasks {
            *repair_status_counts.entry(task.status.clone()).or_insert(0) += 1;
            if task.status == "queued" {
                queued = queued.saturating_add(1);
                if task.is_due(now) {
                    due = due.saturating_add(1);
                }
            }
            if task.status == "healthy" {
                healthy = healthy.saturating_add(1);
            }
        }

        let mut recent_tasks = tasks.clone();
        recent_tasks.sort_by(|a, b| {
            b.checked_at
                .cmp(&a.checked_at)
                .then_with(|| a.cid.cmp(&b.cid))
        });
        let recent_tasks = recent_tasks
            .iter()
            .take(10)
            .map(|task| {
                json!({
                    "cid": task.cid,
                    "status": task.status,
                    "attempts": task.attempts,
                    "checked_at": task.checked_at,
                    "next_check_after": task.next_check_after,
                    "due": task.is_due(now),
                })
            })
            .collect::<Vec<_>>();
        recent_remote_replicas.sort_by(|a, b| {
            b.get("checked_at")
                .and_then(|value| value.as_u64())
                .unwrap_or(0)
                .cmp(
                    &a.get("checked_at")
                        .and_then(|value| value.as_u64())
                        .unwrap_or(0),
                )
                .then_with(|| {
                    a.get("cid")
                        .and_then(|value| value.as_str())
                        .unwrap_or("")
                        .cmp(b.get("cid").and_then(|value| value.as_str()).unwrap_or(""))
                })
        });
        let recent_remote_replicas = recent_remote_replicas
            .into_iter()
            .take(AVAILABILITY_DASHBOARD_REMOTE_ROW_LIMIT)
            .collect::<Vec<_>>();
        let recent_remote_replicas_truncated =
            remote_replicas as usize > recent_remote_replicas.len();

        let mut dashboard = json!({
            "schema": AVAILABILITY_DASHBOARD_SCHEMA,
            "provider": "content-provider",
            "objects": {
                "tracked": receipts.len(),
                "by_status": by_status,
                "by_provider": by_provider,
                "total_replicas": total_replicas,
                "latest_checked_at": latest_checked_at,
            },
            "quota": {
                "by_status": by_quota_status,
                "enforced": quota_enforced,
                "requirements_exceed_quota": quota_requirements_exceeded,
            },
            "federated_quota_ledger_policy": federated_quota_ledger_policy_status_json(
                &receipts,
                &storage_accounting_ledger,
                self.federated_quota_ledger_exchange.as_ref(),
            ),
            "proofs": {
                "live_multi_peer": live_multi_peer_proofs,
                "remote_replicas": remote_replicas,
                "remote_receipts": remote_receipts,
                "verified_remote_receipts": verified_remote_receipts,
                "recent_remote_replica_limit": AVAILABILITY_DASHBOARD_REMOTE_ROW_LIMIT,
                "recent_remote_replicas_truncated": recent_remote_replicas_truncated,
                "recent_remote_replicas": recent_remote_replicas,
                "peer_reputation_policy": {
                    "schema": "elastos.carrier.peer-reputation/v1",
                    "policy": "local_runtime_reputation",
                    "scope": "content-availability",
                    "by_status": peer_reputation_by_status,
                    "local_history_applied": peer_reputation_local_history_applied,
                    "federated_policy_receipts": peer_reputation_federated,
                    "federation": {
                        "configured": peer_reputation_federated > 0,
                        "cross_runtime_reputation": peer_reputation_federated > 0,
                        "reason": if peer_reputation_federated > 0 {
                            "federated reputation receipts were observed"
                        } else {
                            "this branch records local Runtime success/failure reputation only"
                        },
                    },
                },
                "peer_attestation_exchange_policy": peer_attestation_exchange_policy_status_json(
                    &receipts,
                ),
            },
            "accounting": {
                "schema": CONTENT_ACCOUNTING_SCHEMA,
                "accounted_objects": accounted_objects,
                "accounted_files": accounted_files,
                "content_bytes": accounted_content_bytes,
                "replica_bytes_estimate": accounted_replica_bytes,
                "by_source": by_accounting_source,
                "storage_quota_enforced": storage_quota_enforced,
                "storage_quota_policy": "principal_ledger",
                "ledger": storage_accounting_ledger,
            },
            "abuse_controls": {
                "schema": CONTENT_ABUSE_CONTROLS_SCHEMA,
                "enforced": abuse_controls_enforced,
                "throttled": abuse_controls_throttled,
                "attempted_operations": abuse_attempted_operations,
                "failed_operations": abuse_failed_operations,
                "by_policy": by_abuse_policy,
            },
            "network_abuse_policy": network_abuse_policy_status_json(
                NetworkAbusePolicyStatusCounters {
                    tracked_objects: receipts.len(),
                    remote_replicas,
                    remote_receipts,
                    abuse_controls_enforced,
                    abuse_controls_throttled,
                    abuse_attempted_operations,
                    abuse_failed_operations,
                },
                self.federated_abuse_control_exchange.as_ref(),
            ),
            "storage_settlement_policy": storage_settlement_policy_status_json(
                &receipts,
                &storage_accounting_ledger,
            ),
            "storage_market_admission_policy": storage_market_admission_policy_status_json(
                &receipts,
                &storage_accounting_ledger,
                self.storage_market_admission.as_ref(),
            ),
            "repair": {
                "tracked_tasks": tasks.len(),
                "by_status": repair_status_counts,
                "queued": queued,
                "due": due,
                "healthy": healthy,
                "recent": recent_tasks,
            },
            "scheduler": {
                "manual_trigger": "elastos content repair-worker",
                "env": "ELASTOS_CONTENT_REPAIR_SCHEDULER",
                "enabled_by_default": false,
                "provider_invocation_required": true,
            },
            "repair_fleet": repair_fleet_status_json(&tasks, now),
            "external_repair_fleet_policy": external_repair_fleet_policy_json(
                &tasks,
                now,
                self.external_repair_fleet.as_ref(),
            ),
            "federated_operator_alerting_policy": federated_operator_alerting_policy_json(
                &receipts,
                &tasks,
                &storage_accounting_entries,
                &storage_accounting_ledger,
                now,
                self.operator_alert_sink.as_ref(),
                self.federated_operator_alert_exchange.as_ref(),
            ),
            "operator_dashboard": operator_dashboard_json(
                &receipts,
                &tasks,
                &storage_accounting_entries,
                &storage_accounting_ledger,
                now,
                ContentOperatorDashboardIntegrations {
                    operator_alert_sink: self.operator_alert_sink.as_ref(),
                    external_repair_fleet: self.external_repair_fleet.as_ref(),
                    federated_quota_ledger_exchange: self
                        .federated_quota_ledger_exchange
                        .as_ref(),
                    federated_operator_alert_exchange: self
                        .federated_operator_alert_exchange
                        .as_ref(),
                },
            ),
        });
        if emit_operator_alert {
            dashboard["operator_alert_delivery"] = self.emit_operator_alert(&dashboard).await?;
        }
        Ok(provider_ok(dashboard))
    }

    fn content_accounting_from_previous_or_unknown(
        &self,
        cid: &str,
        source: &str,
        replicas: u32,
    ) -> Result<Value, ProviderError> {
        let observation = self
            .latest_receipt_for_cid(cid)
            .transpose()?
            .map(|receipt| content_accounting_observation_from_value(&receipt.payload.accounting))
            .unwrap_or_default();
        Ok(content_accounting_json(source, observation, replicas))
    }

    fn principal_storage_quota_for_request(
        &self,
        principal_did: &str,
        requirements: &AvailabilityRequirements,
        incoming_content_bytes: Option<u64>,
        exclude_cid: Option<&str>,
    ) -> Result<Value, ProviderError> {
        let Some(max_content_bytes) = requirements.max_storage_bytes_per_principal else {
            return Ok(default_storage_quota_json());
        };
        let incoming_content_bytes = incoming_content_bytes.ok_or_else(|| {
            ProviderError::Provider(
                "content storage quota requires known incoming content bytes".to_string(),
            )
        })?;
        let active_content_bytes =
            self.principal_active_content_bytes(principal_did, exclude_cid)?;
        let projected_content_bytes = active_content_bytes.saturating_add(incoming_content_bytes);
        let quota_exceeded = projected_content_bytes > max_content_bytes;
        let status = if quota_exceeded {
            "quota_exceeded"
        } else {
            "within_quota"
        };
        Ok(json!({
            "schema": CONTENT_STORAGE_QUOTA_SCHEMA,
            "policy": "principal_storage_quota",
            "scope": "content-availability",
            "enforced": true,
            "status": status,
            "principal_did": principal_did,
            "active_content_bytes": active_content_bytes,
            "incoming_content_bytes": incoming_content_bytes,
            "projected_content_bytes": projected_content_bytes,
            "max_content_bytes": max_content_bytes,
            "federated_quota_ledger_policy": federated_quota_ledger_policy_json(
                "principal_storage_quota",
                status,
                true,
                false,
                true,
            ),
        }))
    }

    fn principal_active_content_bytes(
        &self,
        principal_did: &str,
        exclude_cid: Option<&str>,
    ) -> Result<u64, ProviderError> {
        Ok(self
            .latest_storage_accounting_entries()?
            .into_iter()
            .filter(|entry| {
                entry.principal_did == principal_did
                    && Some(entry.cid.as_str()) != exclude_cid
                    && entry.replicas > 0
                    && entry.status != "local_unpinned"
            })
            .filter_map(|entry| entry.content_bytes)
            .fold(0_u64, u64::saturating_add))
    }

    fn record_repair_task(
        &self,
        receipt: &SignedAvailabilityReceipt,
        outcome: &AvailabilityOutcome,
        requirements: AvailabilityRequirements,
        repair_worker_attempt: bool,
    ) -> Result<ContentRepairTask, ProviderError> {
        let previous_attempts = self
            .latest_repair_task_for_cid(&receipt.payload.cid)
            .transpose()?
            .map(|task| task.attempts)
            .unwrap_or(0);
        let attempts = previous_attempts.saturating_add(if repair_worker_attempt { 1 } else { 0 });
        let status = repair_task_status_for_availability(&outcome.status).to_string();
        let next_check_after =
            repair_task_next_check_after(&status, receipt.payload.checked_at, outcome);
        let mut repair_worker = outcome.repair_worker.clone();
        if !repair_worker.is_object() {
            repair_worker = repair_worker_json(status == "queued");
        }
        if let Some(metadata) = repair_worker.as_object_mut() {
            metadata.insert(
                "worker".to_string(),
                Value::String("content-provider".to_string()),
            );
            metadata.insert("status".to_string(), Value::String(status.clone()));
            metadata.insert(
                "scheduled".to_string(),
                Value::Bool(matches!(status.as_str(), "queued" | "healthy")),
            );
            metadata.insert(
                "next_check_after".to_string(),
                Value::from(next_check_after),
            );
        }
        let task = ContentRepairTask {
            schema: REPAIR_TASK_SCHEMA.to_string(),
            cid: receipt.payload.cid.clone(),
            uri: receipt.payload.uri.clone(),
            object_did: receipt.payload.object_did.clone(),
            publisher_did: Some(receipt.payload.publisher_did.clone()),
            policy: outcome.policy.clone(),
            status,
            reason: outcome.reason.clone(),
            attempts,
            requirements: requirements.to_json(),
            availability: outcome.to_json(),
            repair_worker,
            checked_at: receipt.payload.checked_at,
            next_check_after,
        };
        append_jsonl(&self.repair_tasks_path(), &task)?;
        Ok(task)
    }

    fn latest_repair_task_for_cid(
        &self,
        cid: &str,
    ) -> Option<Result<ContentRepairTask, ProviderError>> {
        match self.latest_repair_tasks() {
            Ok(tasks) => tasks.into_iter().find(|task| task.cid == cid).map(Ok),
            Err(err) => Some(Err(err)),
        }
    }

    fn latest_repair_tasks(&self) -> Result<Vec<ContentRepairTask>, ProviderError> {
        let path = self.repair_tasks_path();
        if !path.exists() {
            return Ok(Vec::new());
        }

        let file = std::fs::File::open(&path)?;
        let reader = std::io::BufReader::new(file);
        let mut latest = BTreeMap::new();
        for line in reader.lines() {
            let line = line?;
            if line.trim().is_empty() {
                continue;
            }
            let task: ContentRepairTask = serde_json::from_str(&line).map_err(|err| {
                ProviderError::Provider(format!("content repair task ledger decode failed: {err}"))
            })?;
            latest.insert(task.cid.clone(), task);
        }
        Ok(latest.into_values().collect())
    }

    fn receipts_path(&self) -> PathBuf {
        self.data_dir
            .join("ElastOS")
            .join("SystemServices")
            .join("Content")
            .join("availability-receipts.jsonl")
    }

    fn repair_tasks_path(&self) -> PathBuf {
        self.data_dir
            .join("ElastOS")
            .join("SystemServices")
            .join("Content")
            .join(concat!("repair-", "tasks.", "jsonl"))
    }

    fn storage_accounting_path(&self) -> PathBuf {
        self.data_dir
            .join("ElastOS")
            .join("SystemServices")
            .join("Content")
            .join("storage-accounting.jsonl")
    }

    fn operator_alert_receipts_path(&self) -> PathBuf {
        self.data_dir
            .join("ElastOS")
            .join("SystemServices")
            .join("Content")
            .join("operator-alert-receipts.jsonl")
    }

    async fn emit_operator_alert(&self, dashboard: &Value) -> Result<Value, ProviderError> {
        let emitted_at = now_unix_secs();
        let alert = operator_alert_payload(dashboard, emitted_at);
        let local_delivery = match &self.operator_alert_sink {
            Some(sink) => sink.deliver(&alert).await,
            None => Ok(json!({
                "configured": false,
                "delivered": false,
                "status": "not_configured",
                "reason": "no content operator alert sink is configured",
            })),
        };
        let delivery = match local_delivery {
            Ok(delivery) => delivery,
            Err(err) => json!({
                "configured": true,
                "delivered": false,
                "status": "failed",
                "reason": err,
            }),
        };
        let federated_exchange = match &self.federated_operator_alert_exchange {
            Some(exchange) => {
                let request = federated_operator_alert_exchange_request(&alert, emitted_at);
                match exchange.exchange(&request).await {
                    Ok(receipt) => receipt,
                    Err(err) => json!({
                        "schema": CONTENT_FEDERATED_OPERATOR_ALERT_EXCHANGE_RECEIPT_SCHEMA,
                        "provider": "content-provider",
                        "scope": "content-availability",
                        "configured": true,
                        "delivered": false,
                        "accepted": false,
                        "status": "failed",
                        "reason": err,
                        "exchange": exchange.redacted_status_json(),
                        "credential_exposed": false,
                    }),
                }
            }
            None => json!({
                "schema": CONTENT_FEDERATED_OPERATOR_ALERT_EXCHANGE_RECEIPT_SCHEMA,
                "provider": "content-provider",
                "scope": "content-availability",
                "configured": false,
                "delivered": false,
                "accepted": false,
                "status": "not_configured",
                "reason": "no federated operator alert exchange is configured",
            }),
        };
        let receipt = json!({
            "schema": CONTENT_OPERATOR_ALERT_RECEIPT_SCHEMA,
            "provider": "content-provider",
            "scope": "content-availability",
            "emitted_at": emitted_at,
            "requested": true,
            "alert": alert,
            "delivery": delivery,
            "federated_exchange": federated_exchange,
        });
        append_jsonl(&self.operator_alert_receipts_path(), &receipt)?;
        Ok(receipt)
    }

    fn sign_federated_quota_ledger_exchange_request(
        &self,
        local_admission: &Value,
        request: &Value,
    ) -> Result<Value, ProviderError> {
        let signing_key = elastos_identity::runtime_signer(&self.data_dir).map_err(|err| {
            ProviderError::Provider(format!(
                "content federated quota-ledger exchange signer unavailable: {err}"
            ))
        })?;
        let payload = federated_quota_ledger_exchange_request(local_admission, request);
        let canonical = serde_json::to_string(&payload).map_err(|err| {
            ProviderError::Provider(format!(
                "content federated quota-ledger exchange request encode failed: {err}"
            ))
        })?;
        let (signature, signer_did) = crate::crypto::sign_in_domain(
            &signing_key,
            CONTENT_FEDERATED_QUOTA_LEDGER_EXCHANGE_REQUEST_DOMAIN,
            canonical.as_bytes(),
        )
        .map_err(receipt_not_signed)?;
        Ok(json!({
            "payload": payload,
            "signature": signature,
            "signer_did": signer_did,
        }))
    }

    fn sign_federated_abuse_control_exchange_request(
        &self,
        local_admission: &Value,
        request: &Value,
    ) -> Result<Value, ProviderError> {
        let signing_key = elastos_identity::runtime_signer(&self.data_dir).map_err(|err| {
            ProviderError::Provider(format!(
                "content federated abuse-control exchange signer unavailable: {err}"
            ))
        })?;
        let payload = federated_abuse_control_exchange_request(local_admission, request);
        let canonical = serde_json::to_string(&payload).map_err(|err| {
            ProviderError::Provider(format!(
                "content federated abuse-control exchange request encode failed: {err}"
            ))
        })?;
        let (signature, signer_did) = crate::crypto::sign_in_domain(
            &signing_key,
            CONTENT_FEDERATED_ABUSE_CONTROL_EXCHANGE_REQUEST_DOMAIN,
            canonical.as_bytes(),
        )
        .map_err(receipt_not_signed)?;
        Ok(json!({
            "payload": payload,
            "signature": signature,
            "signer_did": signer_did,
        }))
    }

    fn storage_accounting_ledger_status(entries: &[ContentStorageAccountingEntry]) -> Value {
        #[derive(Default)]
        struct PrincipalTotals {
            tracked_objects: u32,
            active_objects: u32,
            files: u64,
            content_bytes: u64,
            replica_bytes_estimate: u64,
            quota_enforced: u32,
            latest_recorded_at: u64,
            by_status: BTreeMap<String, u32>,
            by_quota_status: BTreeMap<String, u32>,
        }

        let mut by_principal: BTreeMap<String, PrincipalTotals> = BTreeMap::new();
        let mut active_objects = 0_u32;
        let mut active_principals = BTreeSet::new();
        let mut content_bytes = 0_u64;
        let mut replica_bytes_estimate = 0_u64;
        let mut quota_enforced = 0_u32;
        let mut latest_recorded_at = 0_u64;

        for entry in entries {
            let active = entry.replicas > 0 && entry.status != "local_unpinned";
            let quota_status = availability_quota_status(&entry.quota);
            let storage_quota_enforced = entry
                .storage_quota
                .get("enforced")
                .and_then(|value| value.as_bool())
                .unwrap_or(false)
                || entry
                    .quota
                    .get("enforced")
                    .and_then(|value| value.as_bool())
                    .unwrap_or(false);

            let principal = by_principal.entry(entry.principal_did.clone()).or_default();
            principal.tracked_objects = principal.tracked_objects.saturating_add(1);
            *principal.by_status.entry(entry.status.clone()).or_insert(0) += 1;
            *principal.by_quota_status.entry(quota_status).or_insert(0) += 1;
            principal.latest_recorded_at = principal.latest_recorded_at.max(entry.recorded_at);

            if storage_quota_enforced {
                quota_enforced = quota_enforced.saturating_add(1);
                principal.quota_enforced = principal.quota_enforced.saturating_add(1);
            }

            if active {
                active_objects = active_objects.saturating_add(1);
                active_principals.insert(entry.principal_did.clone());
                principal.active_objects = principal.active_objects.saturating_add(1);
                if let Some(files) = entry.files {
                    principal.files = principal.files.saturating_add(files);
                }
                if let Some(bytes) = entry.content_bytes {
                    content_bytes = content_bytes.saturating_add(bytes);
                    principal.content_bytes = principal.content_bytes.saturating_add(bytes);
                }
                if let Some(bytes) = entry.replica_bytes_estimate {
                    replica_bytes_estimate = replica_bytes_estimate.saturating_add(bytes);
                    principal.replica_bytes_estimate =
                        principal.replica_bytes_estimate.saturating_add(bytes);
                }
            }

            latest_recorded_at = latest_recorded_at.max(entry.recorded_at);
        }

        let by_principal = by_principal
            .into_iter()
            .map(|(principal_did, totals)| {
                (
                    principal_did,
                    json!({
                        "tracked_objects": totals.tracked_objects,
                        "active_objects": totals.active_objects,
                        "files": totals.files,
                        "content_bytes": totals.content_bytes,
                        "replica_bytes_estimate": totals.replica_bytes_estimate,
                        "quota_enforced": totals.quota_enforced,
                        "by_status": totals.by_status,
                        "by_quota_status": totals.by_quota_status,
                        "latest_recorded_at": totals.latest_recorded_at,
                    }),
                )
            })
            .collect::<BTreeMap<_, _>>();

        json!({
            "schema": CONTENT_STORAGE_ACCOUNTING_LEDGER_SCHEMA,
            "durable": true,
            "source": "signed_availability_receipts",
            "tracked_objects": entries.len(),
            "active_objects": active_objects,
            "tracked_principals": by_principal.len(),
            "active_principals": active_principals.len(),
            "content_bytes": content_bytes,
            "replica_bytes_estimate": replica_bytes_estimate,
            "quota_enforced": quota_enforced,
            "latest_recorded_at": latest_recorded_at,
            "by_principal": by_principal,
            "market_policy": {
                "schema": "elastos.content.storage-market/v1",
                "mode": "provider_receipt_accounting",
                "status": if quota_enforced > 0 {
                    "quota_policy_recorded_no_settlement"
                } else {
                    "accounting_recorded_no_settlement"
                },
                "settlement": "not_configured",
                "escrow": "not_configured",
                "admission_policy": storage_market_admission_policy_json(
                    "provider_receipt_accounting",
                    if quota_enforced > 0 {
                        "quota_policy_recorded_no_settlement"
                    } else {
                        "accounting_recorded_no_settlement"
                    },
                    quota_enforced > 0,
                    false,
                    false,
                ),
                "settlement_policy": storage_settlement_policy_json(
                    "provider_receipt_accounting",
                    if quota_enforced > 0 {
                        "quota_policy_recorded_no_settlement"
                    } else {
                        "accounting_recorded_no_settlement"
                    },
                    quota_enforced > 0,
                ),
                "next": say!("server.external_pricing_escrow_settlement_storage")
            },
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AvailabilityReceipt {
    pub schema: String,
    pub cid: String,
    pub uri: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub object_did: Option<String>,
    pub publisher_did: String,
    pub provider: String,
    pub policy: String,
    pub status: String,
    pub replicas: u32,
    pub peer_selection: Value,
    pub quota: Value,
    pub repair_worker: Value,
    #[serde(
        default = "default_content_storage_market_json",
        skip_serializing_if = "is_default_content_storage_market_json"
    )]
    pub storage_market: Value,
    #[serde(
        default = "default_content_repair_graph_json",
        skip_serializing_if = "is_default_content_repair_graph_json"
    )]
    pub repair_graph: Value,
    #[serde(default = "default_content_abuse_controls_json")]
    pub abuse_controls: Value,
    #[serde(default = "default_content_accounting_json")]
    pub accounting: Value,
    pub checked_at: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SignedAvailabilityReceipt {
    pub payload: AvailabilityReceipt,
    pub signature: String,
    pub signer_did: String,
}

/// The holder's statement about the complete bytes served to one requester.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HolderServeReceipt {
    pub schema: String,
    pub cid: String,
    pub requester_did: String,
    pub bytes: u64,
    pub nonce: String,
    pub time: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SignedHolderServeReceipt {
    pub payload: HolderServeReceipt,
    pub signature: String,
    pub signer_did: String,
}

fn receipt_not_signed(error: anyhow::Error) -> ProviderError {
    ProviderError::Provider(format!("content receipt signer unavailable: {error}"))
}

/// The holder node key signs a canonical payload in the serve-receipt domain.
pub(crate) fn sign_holder_serve_receipt(
    signing_key: &impl crate::crypto::DomainSigner,
    cid: &str,
    requester_did: &str,
    bytes: u64,
    nonce: &str,
    time: u64,
) -> Result<SignedHolderServeReceipt, ProviderError> {
    let payload = HolderServeReceipt {
        schema: HOLDER_SERVE_RECEIPT_SCHEMA.into(),
        cid: cid.into(),
        requester_did: requester_did.into(),
        bytes,
        nonce: nonce.into(),
        time,
    };
    require_fetch_receipt_cid(cid).map_err(ProviderError::Provider)?;
    if elastos_identity::decode_did_key(requester_did).is_err()
        || !valid_serve_nonce(nonce)
        || time == 0
    {
        return Err(ProviderError::Provider(
            "invalid holder serve receipt fields".into(),
        ));
    }
    let canonical = serde_json::to_string(
        &serde_json::to_value(&payload)
            .map_err(|_| ProviderError::Provider("holder serve receipt encode failed".into()))?,
    )
    .map_err(|_| ProviderError::Provider("holder serve receipt encode failed".into()))?;
    let (signature, signer_did) = crate::crypto::sign_in_domain(
        signing_key,
        HOLDER_SERVE_RECEIPT_DOMAIN,
        canonical.as_bytes(),
    )
    .map_err(receipt_not_signed)?;
    Ok(SignedHolderServeReceipt {
        payload,
        signature,
        signer_did,
    })
}

fn valid_serve_nonce(nonce: &str) -> bool {
    nonce.len() == 32
        && nonce
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
}

fn fresh_serve_request_nonce() -> String {
    let mut bytes = [0u8; 16];
    getrandom::getrandom(&mut bytes).expect("OS entropy source unavailable for serve nonce");
    hex::encode(bytes)
}

/// A request nonce is private to Content until it invokes availability. The
/// attempt number gives each holder fetch a separate challenge.
pub(crate) fn serve_attempt_nonce(request_nonce: &str, attempt: u8) -> Option<String> {
    if !valid_serve_nonce(request_nonce) || !(1..=MAX_FETCH_RECEIPT_ATTEMPTS).contains(&attempt) {
        return None;
    }
    let mut hash = sha2::Sha256::new();
    hash.update(b"elastos.content.serve.attempt.v1");
    hash.update(request_nonce.as_bytes());
    hash.update([attempt]);
    Some(hex::encode(&hash.finalize()[..16]))
}

/// The expected holder and request facts come from the authenticated transfer.
pub(crate) fn verify_holder_serve_receipt(
    signed: &SignedHolderServeReceipt,
    holder_did: &str,
    cid: &str,
    requester_did: &str,
    bytes: u64,
    nonce: &str,
) -> Result<(), ProviderError> {
    let payload = &signed.payload;
    if payload.schema != HOLDER_SERVE_RECEIPT_SCHEMA
        || payload.cid != cid
        || payload.requester_did != requester_did
        || payload.bytes != bytes
        || payload.nonce != nonce
        || !valid_serve_nonce(&payload.nonce)
        || payload.time == 0
    {
        return Err(ProviderError::Provider(
            "holder serve receipt fields mismatch".into(),
        ));
    }
    let envelope = serde_json::to_vec(signed)
        .map_err(|_| ProviderError::Provider("holder serve receipt encode failed".into()))?;
    crate::crypto::verify_signed_json_envelope_against_dids(
        &envelope,
        HOLDER_SERVE_RECEIPT_DOMAIN,
        &[holder_did.to_string()],
    )
    .map_err(|_| ProviderError::Provider("holder serve receipt verification failed".into()))?;
    Ok(())
}

/// One bounded attempt to fetch the requested CID from an authenticated peer.
/// The caller records `verified` only after checking the received bytes against
/// that CID. `time` is Unix time in seconds. This type carries facts, not the
/// fetched content or credentials.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FetchReceipt {
    requested_cid: String,
    peer_did: String,
    bytes_received: u64,
    verified: bool,
    result: FetchResult,
    attempt: u8,
    time: u64,
    /// Nonce issued by the requester collector for this holder attempt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    serve_nonce: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    countersignature: Option<SignedHolderServeReceipt>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", content = "reason_code", rename_all = "kebab-case")]
pub enum FetchResult {
    Ok,
    RefusedCorrupt,
    Failed(FetchFailureReason),
}

/// Closed reason codes keep peer-provided error text and secrets out of receipts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FetchFailureReason {
    Timeout,
    PeerUnavailable,
    PeerRefused,
    Transport,
    InvalidResponse,
    ResponseTooLarge,
    NoCountersignature,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FetchReceiptWire {
    requested_cid: String,
    peer_did: String,
    bytes_received: u64,
    verified: bool,
    result: FetchResult,
    attempt: u8,
    time: u64,
    #[serde(default)]
    serve_nonce: Option<String>,
    #[serde(default)]
    countersignature: Option<SignedHolderServeReceipt>,
}

/// The only CID shape a fetch receipt may name: canonical and SHA2-256.
/// Other multihashes can carry caller-chosen bytes in their digest, including
/// credentials under the identity code.
pub(crate) fn require_fetch_receipt_cid(requested_cid: &str) -> Result<(), String> {
    let cid = cid::Cid::try_from(requested_cid)
        .map_err(|_| "fetch receipt requires a valid requested CID".to_string())?;
    if cid.to_string() != requested_cid {
        return Err("fetch receipt requires a canonical requested CID".into());
    }
    if cid.hash().code() != 0x12 || cid.hash().digest().len() != 32 {
        return Err("fetch receipt requires a SHA2-256 requested CID".into());
    }
    Ok(())
}

impl FetchReceipt {
    /// Construct an uncountersigned receipt for tests of invalid or failed rows.
    pub fn new(
        requested_cid: &str,
        peer_did: &str,
        bytes_received: u64,
        verified: bool,
        result: FetchResult,
        attempt: u8,
        time: u64,
    ) -> Result<Self, String> {
        Self::new_with(
            requested_cid,
            peer_did,
            bytes_received,
            verified,
            result,
            attempt,
            time,
            None,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new_with(
        requested_cid: &str,
        peer_did: &str,
        bytes_received: u64,
        verified: bool,
        result: FetchResult,
        attempt: u8,
        time: u64,
        serve_nonce: Option<&str>,
        countersignature: Option<SignedHolderServeReceipt>,
    ) -> Result<Self, String> {
        require_fetch_receipt_cid(requested_cid)?;
        elastos_identity::decode_did_key(peer_did)
            .map_err(|_| "fetch receipt requires a valid peer DID".to_string())?;
        if !(1..=MAX_FETCH_RECEIPT_ATTEMPTS).contains(&attempt) {
            return Err("fetch receipt attempt exceeds the request limit".into());
        }
        if time == 0 {
            return Err("fetch receipt requires a time".into());
        }
        if serve_nonce.is_some_and(|nonce| !valid_serve_nonce(nonce)) {
            return Err("fetch receipt requires a valid serve nonce".into());
        }
        match &result {
            FetchResult::Ok if !verified || bytes_received == 0 => {
                return Err("successful fetch requires verified bytes".into());
            }
            FetchResult::RefusedCorrupt if verified || bytes_received == 0 => {
                return Err("corrupt fetch requires unverified bytes".into());
            }
            FetchResult::Failed(_) if verified => {
                return Err("failed fetch cannot be verified".into());
            }
            _ => {}
        }
        if let Some(signed) = &countersignature {
            if !verified
                || signed.signer_did != peer_did
                || signed.payload.cid != requested_cid
                || signed.payload.bytes != bytes_received
                || !valid_serve_nonce(&signed.payload.nonce)
            {
                return Err("fetch receipt countersignature fields mismatch".into());
            }
        }
        Ok(Self {
            requested_cid: requested_cid.into(),
            peer_did: peer_did.into(),
            bytes_received,
            verified,
            result,
            attempt,
            time,
            serve_nonce: serve_nonce.map(str::to_owned),
            countersignature,
        })
    }

    /// The peer DID when this runtime verified the bytes against the CID.
    /// Distinct-holder counting compares these DIDs, never addresses or
    /// tickets, so two announcements for one key remain one holder.
    pub fn peer_did_verified(&self) -> Option<&str> {
        self.verified.then_some(self.peer_did.as_str())
    }

    /// A counted row carries a holder statement for this CID and byte count.
    /// The signed set verifier checks its cryptographic and requester binding.
    pub(crate) fn counted_holder_did(&self) -> Option<&str> {
        let signed = self.countersignature.as_ref()?;
        let nonce = self.serve_nonce.as_deref()?;
        (self.verified
            && signed.signer_did == self.peer_did
            && signed.payload.cid == self.requested_cid
            && signed.payload.bytes == self.bytes_received
            && signed.payload.nonce == nonce)
            .then_some(self.peer_did.as_str())
    }

    pub fn encode_canonical(&self) -> Result<Vec<u8>, serde_json::Error> {
        serde_json::to_vec(self)
    }

    pub fn decode_canonical(encoded: &[u8]) -> Result<Self, String> {
        let wire: FetchReceiptWire = serde_json::from_slice(encoded)
            .map_err(|_| "fetch receipt contains invalid JSON or fields".to_string())?;
        let receipt = Self::new_with(
            &wire.requested_cid,
            &wire.peer_did,
            wire.bytes_received,
            wire.verified,
            wire.result,
            wire.attempt,
            wire.time,
            wire.serve_nonce.as_deref(),
            wire.countersignature,
        )?;
        if receipt.encode_canonical().map_err(|err| err.to_string())? != encoded {
            return Err("fetch receipt is not canonically encoded".into());
        }
        Ok(receipt)
    }
}

impl<'de> Deserialize<'de> for FetchReceipt {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let wire = FetchReceiptWire::deserialize(deserializer)?;
        Self::new_with(
            &wire.requested_cid,
            &wire.peer_did,
            wire.bytes_received,
            wire.verified,
            wire.result,
            wire.attempt,
            wire.time,
            wire.serve_nonce.as_deref(),
            wire.countersignature,
        )
        .map_err(serde::de::Error::custom)
    }
}

/// Peer DIDs, never addresses or tickets, with verified bytes for one CID.
pub(crate) fn fetch_receipt_distinct_holders(receipts: &[FetchReceipt]) -> usize {
    receipts
        .iter()
        .filter_map(FetchReceipt::counted_holder_did)
        .collect::<BTreeSet<_>>()
        .len()
}

/// One distinct-holder answer: the CID this requester fetched, the required
/// and observed holder counts, the time, and one receipt per holder answer.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FetchReceiptSet {
    pub schema: String,
    pub requested_cid: String,
    pub required_distinct_holders: u8,
    pub observed_distinct_holders: u32,
    pub checked_at: u64,
    pub serve_request_nonce: String,
    pub receipts: Vec<FetchReceipt>,
}

/// The signed set. It states what this requester observed after its own CID
/// check, with each holder's signed serve statement nested in its receipt.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SignedFetchReceiptSet {
    pub payload: FetchReceiptSet,
    pub signature: String,
    pub signer_did: String,
}

/// Sign one distinct-holder answer with the requester's own node key, using the
/// same signing helper as availability receipts. A receipt that names another
/// CID is refused. The observed holder count is computed here from verified
/// peer DIDs; the caller's required count is stored beside it and is not used
/// as the observed count.
pub(crate) fn sign_fetch_receipt_set(
    signing_key: &impl crate::crypto::DomainSigner,
    cid: &str,
    required_distinct_holders: u8,
    request_nonce: &str,
    receipts: Vec<FetchReceipt>,
) -> Result<SignedFetchReceiptSet, ProviderError> {
    require_fetch_receipt_cid(cid).map_err(ProviderError::Provider)?;
    if !valid_serve_nonce(request_nonce) {
        return Err(ProviderError::Provider(
            "invalid Content serve request nonce".into(),
        ));
    }
    if receipts.iter().any(|receipt| receipt.requested_cid != cid) {
        return Err(ProviderError::Provider(
            "fetch receipt set receipt names another CID".into(),
        ));
    }
    // From the receipts. Not the required count the caller passed in.
    let observed_distinct_holders = fetch_receipt_distinct_holders(&receipts) as u32;
    let payload = FetchReceiptSet {
        schema: FETCH_RECEIPT_SET_SCHEMA.to_string(),
        requested_cid: cid.to_string(),
        required_distinct_holders,
        observed_distinct_holders,
        checked_at: now_unix_secs(),
        serve_request_nonce: request_nonce.to_string(),
        receipts,
    };
    let payload_value = serde_json::to_value(&payload).map_err(|err| {
        ProviderError::Provider(format!("fetch receipt set encode failed: {err}"))
    })?;
    let canonical = serde_json::to_string(&payload_value).map_err(|err| {
        ProviderError::Provider(format!("fetch receipt set encode failed: {err}"))
    })?;
    let (signature, signer_did) =
        crate::crypto::sign_in_domain(signing_key, FETCH_RECEIPT_SET_DOMAIN, canonical.as_bytes())
            .map_err(receipt_not_signed)?;
    Ok(SignedFetchReceiptSet {
        payload,
        signature,
        signer_did,
    })
}

/// Verify one signed receipt set against the requester's DID and return its
/// receipts. The signature covers the nested payload. After the signature and
/// the DID pin, the set is refused when the schema is not
/// `elastos.content.fetch.receipt-set/v2`, the requested CID is not a
/// canonical SHA2-256 CID, the required holder count is outside 1 to 8, the
/// receipt list is empty, the set has no time, a receipt names another CID,
/// or the stated observed count differs from the distinct verified holder
/// DIDs in the list. Each verified row also needs the holder's signature for
/// this requester, CID, byte count and nonce.
pub fn verify_signed_fetch_receipt_set(
    signed: &SignedFetchReceiptSet,
    requester_did: &str,
) -> Result<Vec<FetchReceipt>, ProviderError> {
    let envelope = serde_json::to_vec(signed).map_err(|err| {
        ProviderError::Provider(format!("fetch receipt set encode failed: {err}"))
    })?;
    crate::crypto::verify_signed_json_envelope_against_dids(
        &envelope,
        FETCH_RECEIPT_SET_DOMAIN,
        std::slice::from_ref(&requester_did.to_string()),
    )
    .map_err(|err| {
        ProviderError::Provider(format!("fetch receipt set verification failed: {err}"))
    })?;
    let set = &signed.payload;
    if set.schema != FETCH_RECEIPT_SET_SCHEMA {
        return Err(ProviderError::Provider(
            "fetch receipt set schema mismatch".into(),
        ));
    }
    require_fetch_receipt_cid(&set.requested_cid).map_err(ProviderError::Provider)?;
    if !(1..=MAX_FETCH_RECEIPT_ATTEMPTS).contains(&set.required_distinct_holders) {
        return Err(ProviderError::Provider(
            "fetch receipt set required holder count is invalid".into(),
        ));
    }
    if set.receipts.is_empty() || set.checked_at == 0 {
        return Err(ProviderError::Provider(
            "fetch receipt set requires receipts and a time".into(),
        ));
    }
    if !valid_serve_nonce(&set.serve_request_nonce) {
        return Err(ProviderError::Provider(
            "fetch receipt set request nonce is invalid".into(),
        ));
    }
    if set
        .receipts
        .iter()
        .any(|receipt| receipt.requested_cid != set.requested_cid)
    {
        return Err(ProviderError::Provider(
            "fetch receipt set receipt names another CID".into(),
        ));
    }
    for receipt in &set.receipts {
        if receipt.verified {
            let signed = receipt.countersignature.as_ref().ok_or_else(|| {
                ProviderError::Provider("verified fetch receipt requires a countersignature".into())
            })?;
            let nonce = serve_attempt_nonce(&set.serve_request_nonce, receipt.attempt).ok_or_else(
                || ProviderError::Provider("fetch receipt attempt nonce is invalid".into()),
            )?;
            if receipt.serve_nonce.as_deref() != Some(nonce.as_str()) {
                return Err(ProviderError::Provider(
                    "fetch receipt nonce was not issued for this attempt".into(),
                ));
            }
            verify_holder_serve_receipt(
                signed,
                &receipt.peer_did,
                &receipt.requested_cid,
                requester_did,
                receipt.bytes_received,
                &nonce,
            )?;
        }
    }
    if u64::from(set.observed_distinct_holders)
        != fetch_receipt_distinct_holders(&set.receipts) as u64
    {
        return Err(ProviderError::Provider(
            "fetch receipt set observed holder count does not match its receipts".into(),
        ));
    }
    Ok(set.receipts.clone())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ContentRepairTask {
    schema: String,
    cid: String,
    uri: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    object_did: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    publisher_did: Option<String>,
    policy: String,
    status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<String>,
    attempts: u32,
    requirements: Value,
    availability: Value,
    repair_worker: Value,
    checked_at: u64,
    next_check_after: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ContentStorageAccountingEntry {
    schema: String,
    cid: String,
    uri: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    object_did: Option<String>,
    principal_did: String,
    provider: String,
    policy: String,
    status: String,
    source: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    files: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    content_bytes: Option<u64>,
    replicas: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    replica_bytes_estimate: Option<u64>,
    quota: Value,
    storage_quota: Value,
    recorded_at: u64,
}

impl ContentRepairTask {
    fn is_repair_candidate(&self, include_healthy_check: bool) -> bool {
        matches!(self.status.as_str(), "queued" | "repair_needed")
            || (include_healthy_check && self.status == "healthy")
    }

    fn is_due(&self, now: u64) -> bool {
        self.next_check_after == 0 || self.next_check_after <= now
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ContentObjectManifest {
    pub schema: String,
    pub kind: String,
    pub content_digest: String,
    pub files: Vec<ContentObjectFile>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub links: Vec<ContentObjectLink>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub object_did: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub publisher_did: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ContentObjectFile {
    pub path: String,
    pub sha256: String,
    pub size: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ContentObjectLink {
    pub rel: String,
    pub cid: String,
}

struct ReceiptInput {
    cid: String,
    object_did: Option<String>,
    publisher_did: Option<String>,
    provider: String,
    policy: String,
    status: String,
    replicas: u32,
    peer_selection: Value,
    quota: Value,
    repair_worker: Value,
    storage_market: Value,
    repair_graph: Value,
    abuse_controls: Value,
    accounting: Value,
}

struct AvailabilityRequestContext<'a> {
    object_did: Option<&'a str>,
    publisher_did: Option<&'a str>,
    accounting_observation: ContentAccountingObservation,
}

#[derive(Debug, Clone)]
struct AvailabilityRequirements {
    min_replicas: u32,
    max_replicas: Option<u32>,
    require_live_multi_peer_proof: bool,
    max_storage_bytes_per_principal: Option<u64>,
    repair_graph_kind: Option<String>,
    /// See `ContentPublishRequirements::placement_targets`.
    placement_targets: Vec<String>,
    /// A scoped mint placement can only use this active transfer's signed grants.
    mint_replica_scope: Option<String>,
}

impl AvailabilityRequirements {
    fn from_request(request: &Value) -> Self {
        let requirements = request
            .get("availability_requirements")
            .or_else(|| request.get("replication_requirements"));
        let min_replicas = requirements
            .and_then(|value| value.get("min_replicas"))
            .and_then(|value| value.as_u64())
            .and_then(|value| u32::try_from(value).ok())
            .unwrap_or(1)
            .max(1);
        let max_replicas = requirements
            .and_then(|value| value.get("max_replicas"))
            .and_then(|value| value.as_u64())
            .and_then(|value| u32::try_from(value).ok())
            .filter(|value| *value > 0);
        let require_live_multi_peer_proof = requirements
            .and_then(|value| value.get("require_live_multi_peer_proof"))
            .and_then(|value| value.as_bool())
            .unwrap_or(false);
        let max_storage_bytes_per_principal = requirements
            .and_then(|value| {
                value
                    .get("max_storage_bytes_per_principal")
                    .or_else(|| value.get("max_principal_storage_bytes"))
                    .or_else(|| value.get("max_storage_bytes"))
                    .or_else(|| value.get("storage_quota_bytes"))
            })
            .and_then(|value| value.as_u64())
            .filter(|value| *value > 0);
        let repair_graph_kind = requirements
            .and_then(|value| {
                value
                    .get("repair_graph_kind")
                    .or_else(|| value.get("content_graph_kind"))
                    .or_else(|| value.get("graph_kind"))
                    .or_else(|| {
                        value
                            .get("repair_graph")
                            .and_then(|graph| graph.get("kind"))
                    })
                    .or_else(|| {
                        value
                            .get("content_graph")
                            .and_then(|graph| graph.get("kind"))
                    })
            })
            .and_then(|value| value.as_str())
            .filter(|value| !value.trim().is_empty())
            .map(str::to_string);
        Self {
            min_replicas,
            max_replicas,
            require_live_multi_peer_proof,
            max_storage_bytes_per_principal,
            repair_graph_kind,
            placement_targets: placement_targets(requirements),
            // Preserve a malformed marker as an unmatchable scope. Dropping it
            // would turn a restricted request into an ordinary placement.
            mint_replica_scope: requirements
                .and_then(|req| req.get(MINT_REPLICA_SCOPE))
                .map(|scope| {
                    scope
                        .as_str()
                        .filter(|id| id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()))
                        .unwrap_or_default()
                        .to_owned()
                }),
        }
    }

    fn to_json(&self) -> Value {
        let mut requirements = json!({
            "min_replicas": self.min_replicas,
            "max_replicas": self.max_replicas,
            "require_live_multi_peer_proof": self.require_live_multi_peer_proof,
            "max_storage_bytes_per_principal": self.max_storage_bytes_per_principal,
            "repair_graph_kind": self.repair_graph_kind,
        });
        // Only when set, so every other request keeps its exact shape.
        if !self.placement_targets.is_empty() {
            requirements[PLACEMENT_TARGETS] = json!(self.placement_targets);
        }
        if let Some(scope) = &self.mint_replica_scope {
            requirements[MINT_REPLICA_SCOPE] = json!(scope);
        }
        requirements
    }
}

impl Default for AvailabilityRequirements {
    fn default() -> Self {
        Self {
            min_replicas: 1,
            max_replicas: None,
            require_live_multi_peer_proof: false,
            max_storage_bytes_per_principal: None,
            repair_graph_kind: None,
            placement_targets: Vec::new(),
            mint_replica_scope: None,
        }
    }
}

/// MEMBER-COPIES: the availability requirement naming every Carrier DID the
/// remote placement targets.
pub(crate) const PLACEMENT_TARGETS: &str = "placement_targets";
pub(crate) const MINT_REPLICA_SCOPE: &str = "mint_replica_scope";

/// The placement targets `requirements` names: at most one candidate walk's
/// worth of distinct `did:key` DIDs.
pub(crate) fn placement_targets(requirements: Option<&Value>) -> Vec<String> {
    let mut targets: Vec<String> = Vec::new();
    for did in requirements
        .and_then(|value| value.get(PLACEMENT_TARGETS))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
    {
        if targets.len() == MAX_PLACEMENT_TARGETS {
            break;
        }
        if did.starts_with("did:key:") && did.len() <= 128 && !targets.iter().any(|t| t == did) {
            targets.push(did.to_string());
        }
    }
    targets
}

/// The placement targets one replica `ensure` names: every other member of
/// a pool of the largest size (MC-F5). `carrier.rs` dials them in batches.
pub(crate) const MAX_PLACEMENT_TARGETS: usize =
    elastos_protected_content_contracts::MAX_POOL_MEMBERS_V1;

#[derive(Debug, Clone)]
struct AvailabilityOutcome {
    provider: String,
    policy: String,
    status: String,
    replicas: u32,
    reason: Option<String>,
    peer_selection: Value,
    quota: Value,
    repair_worker: Value,
    storage_market: Value,
    repair_graph: Value,
    abuse_controls: Value,
}

impl AvailabilityOutcome {
    fn local_publish(pin: bool) -> Self {
        if pin {
            Self {
                provider: "ipfs-provider".to_string(),
                policy: LOCAL_PIN_AVAILABILITY_POLICY.to_string(),
                status: "local_pinned".to_string(),
                replicas: 1,
                reason: None,
                peer_selection: local_peer_selection_json(),
                quota: local_quota_json(),
                repair_worker: repair_worker_json(false),
                storage_market: local_storage_market_json(),
                repair_graph: local_repair_graph_json(),
                abuse_controls: local_abuse_controls_json(),
            }
        } else {
            Self {
                provider: "ipfs-provider".to_string(),
                policy: "local_add".to_string(),
                status: "local_unpinned".to_string(),
                replicas: 0,
                reason: None,
                peer_selection: local_peer_selection_json(),
                quota: local_quota_json(),
                repair_worker: repair_worker_json(false),
                storage_market: local_storage_market_json(),
                repair_graph: local_repair_graph_json(),
                abuse_controls: local_abuse_controls_json(),
            }
        }
    }

    fn repair_needed(provider: &str, policy: &str, replicas: u32, reason: String) -> Self {
        Self {
            provider: provider.to_string(),
            policy: policy.to_string(),
            status: "repair_needed".to_string(),
            replicas,
            reason: Some(reason),
            peer_selection: local_peer_selection_json(),
            quota: local_quota_json(),
            repair_worker: repair_worker_json(true),
            storage_market: local_storage_market_json(),
            repair_graph: local_repair_graph_json(),
            abuse_controls: local_abuse_controls_json(),
        }
    }

    fn to_json(&self) -> Value {
        let mut availability = json!({
            "status": self.status,
            "provider": self.provider,
            "policy": self.policy,
            "replicas": self.replicas,
            "peer_selection": self.peer_selection,
            "quota": self.quota,
            "federated_quota_ledger_policy": federated_quota_ledger_policy_from_quota_json(
                &self.quota,
                false,
            ),
            "repair_worker": self.repair_worker,
            "storage_market": self.storage_market,
            "storage_settlement_policy": storage_settlement_policy_from_market_json(
                &self.storage_market,
            ),
            "storage_market_admission_policy": storage_market_admission_policy_from_market_json(
                &self.storage_market,
            ),
            "repair_graph": self.repair_graph,
            "abuse_controls": self.abuse_controls,
            "network_abuse_policy": network_abuse_policy_for_availability_json(
                &self.abuse_controls,
                &self.peer_selection,
            ),
        });
        if let Some(reason) = &self.reason {
            availability["reason"] = Value::String(reason.clone());
        }
        availability
    }
}

fn repair_task_status_for_availability(status: &str) -> &'static str {
    match status {
        "repair_needed" => "queued",
        "network_available" | "carrier_announced" => "healthy",
        "local_unpinned" => "retired",
        "local_pinned" => "local_only",
        _ => "observed",
    }
}

fn repair_task_next_check_after(
    task_status: &str,
    checked_at: u64,
    outcome: &AvailabilityOutcome,
) -> u64 {
    match task_status {
        "queued" => checked_at.saturating_add(REPAIR_RETRY_DELAY_SECS),
        "healthy" => checked_at.saturating_add(REPAIR_HEALTH_CHECK_DELAY_SECS),
        "local_only" if outcome.status == "local_pinned" => 0,
        _ => 0,
    }
}

fn network_abuse_policy_for_availability_json(
    abuse_controls: &Value,
    peer_selection: &Value,
) -> Value {
    let enforced = abuse_controls
        .get("enforced")
        .and_then(|value| value.as_bool())
        .unwrap_or(false);
    let throttled = abuse_controls
        .get("throttled")
        .and_then(|value| value.as_bool())
        .unwrap_or(false);
    let attempted_operations = abuse_controls
        .get("attempted_operations")
        .and_then(|value| value.as_u64())
        .unwrap_or(0);
    let failed_operations = abuse_controls
        .get("failed_operations")
        .and_then(|value| value.as_u64())
        .unwrap_or(0);
    let remote_replicas = peer_selection
        .get("replicas")
        .and_then(|value| value.as_array())
        .map(|replicas| {
            replicas
                .iter()
                .filter(|replica| {
                    replica.get("role").and_then(|value| value.as_str()) == Some("remote")
                })
                .count()
        })
        .unwrap_or(0);
    json!({
        "schema": CONTENT_NETWORK_ABUSE_POLICY_SCHEMA,
        "policy": "provider_plane_local_guardrails",
        "scope": "content-availability",
        "status": if enforced {
            "local_provider_guardrails_recorded"
        } else {
            "local_backend_no_network_guardrail"
        },
        "authority": {
            "provider": "content-provider",
            "runtime_invocation_required": true,
            "app_visible": false,
        },
        "receipt": {
            "abuse_controls_policy": abuse_controls
                .get("policy")
                .cloned()
                .unwrap_or(Value::String("not_reported".to_string())),
            "enforced": enforced,
            "throttled": throttled,
            "attempted_operations": attempted_operations,
            "failed_operations": failed_operations,
            "remote_replicas": remote_replicas,
        },
        "local_guardrails": {
            "signed_availability_receipts": true,
            "carrier_provider_candidate_cap": enforced,
            "carrier_provider_admission_preflight": enforced && remote_replicas > 0,
            "repair_worker_attempt_budget": true,
            "provider_invocation_required": true,
        },
        "network_federation": {
            "configured": false,
            "cross_peer_rate_limit": false,
            "federated_banlist": false,
            "federated_abuse_ledger": false,
            "reason": "this receipt exposes provider-owned local guardrails; production network-wide throttles, banlists, and abuse ledgers require a configured policy plane",
        },
    })
}

struct NetworkAbusePolicyStatusCounters {
    tracked_objects: usize,
    remote_replicas: u32,
    remote_receipts: u32,
    abuse_controls_enforced: u32,
    abuse_controls_throttled: u32,
    abuse_attempted_operations: u64,
    abuse_failed_operations: u64,
}

fn network_abuse_policy_status_json(
    counters: NetworkAbusePolicyStatusCounters,
    federated_abuse_control_exchange: Option<&ContentFederatedAbuseControlExchangeClient>,
) -> Value {
    json!({
        "schema": CONTENT_NETWORK_ABUSE_POLICY_SCHEMA,
        "policy": "provider_plane_local_guardrails",
        "scope": "content-availability",
        "status": if federated_abuse_control_exchange.is_some() {
            "configured_federated_abuse_control_exchange"
        } else if counters.abuse_controls_enforced > 0 || counters.remote_replicas > 0 {
            "local_guardrails_recorded_no_federated_throttle"
        } else {
            "local_only_no_network_activity"
        },
        "authority": {
            "provider": "content-provider",
            "runtime_invocation_required": true,
            "app_visible": false,
        },
        "local_guardrails": {
            "signed_availability_receipts": true,
            "carrier_provider_candidate_cap": true,
            "carrier_provider_admission_preflight": true,
            "repair_worker_attempt_budget": true,
            "repair_worker_failure_budget": true,
            "provider_invocation_required": true,
        },
        "counters": {
            "tracked_objects": counters.tracked_objects,
            "remote_replicas": counters.remote_replicas,
            "remote_receipts": counters.remote_receipts,
            "guardrail_receipts": counters.abuse_controls_enforced,
            "throttled_receipts": counters.abuse_controls_throttled,
            "attempted_provider_operations": counters.abuse_attempted_operations,
            "failed_provider_operations": counters.abuse_failed_operations,
        },
        "network_federation": {
            "configured": federated_abuse_control_exchange.is_some(),
            "cross_peer_rate_limit": federated_abuse_control_exchange.is_some(),
            "federated_banlist": false,
            "federated_abuse_ledger": federated_abuse_control_exchange.is_some(),
            "exchange_client": federated_abuse_control_exchange
                .map(ContentFederatedAbuseControlExchangeClient::redacted_status_json)
                .unwrap_or_else(|| {
                    json!({
                        "configured": false,
                        "delivery": "not_configured",
                        "authorization_configured": false,
                    })
                }),
            "reason": if federated_abuse_control_exchange.is_some() {
                "configured federated abuse-control exchange is enforced by content/admission before remote bytes or DAG repair data move; production banlists and network-wide abuse policy remain external infrastructure"
            } else {
                "cross-peer throttles, banlists, and abuse ledgers are production-network policy, not app-visible Library authority"
            },
        },
    })
}

fn network_abuse_policy_run_json(
    checked: u32,
    failed: u32,
    exhausted_attempts_skipped: u32,
    throttled: bool,
) -> Value {
    json!({
        "schema": CONTENT_NETWORK_ABUSE_POLICY_SCHEMA,
        "policy": "provider_plane_local_guardrails",
        "scope": "content-availability",
        "status": if throttled || exhausted_attempts_skipped > 0 {
            "local_worker_throttled"
        } else {
            "local_worker_within_budget"
        },
        "authority": {
            "provider": "content-provider",
            "runtime_invocation_required": true,
            "app_visible": false,
        },
        "local_guardrails": {
            "repair_worker_attempt_budget": true,
            "repair_worker_failure_budget": true,
            "force_due_override_audited": true,
        },
        "run": {
            "checked": checked,
            "failed": failed,
            "exhausted_attempts_skipped": exhausted_attempts_skipped,
            "throttled": throttled,
        },
        "network_federation": {
            "configured": false,
            "cross_peer_rate_limit": false,
            "federated_banlist": false,
            "federated_abuse_ledger": false,
        },
    })
}

fn peer_attestation_exchange_policy_status_json(receipts: &[SignedAvailabilityReceipt]) -> Value {
    let mut by_status: BTreeMap<String, u32> = BTreeMap::new();
    let mut policy_receipts = 0_u32;
    let mut configured_receipts = 0_u32;
    let mut remote_provider_proofs = 0_u64;
    let mut verified_remote_content_receipts = 0_u64;

    for receipt in receipts {
        let policy = receipt
            .payload
            .peer_selection
            .get("peer_attestation_exchange_policy");
        if policy.is_some() {
            policy_receipts = policy_receipts.saturating_add(1);
        }
        let status = policy
            .and_then(|policy| policy.get("status"))
            .and_then(|value| value.as_str())
            .unwrap_or("not_reported")
            .to_string();
        *by_status.entry(status).or_insert(0) += 1;
        if policy
            .and_then(|policy| policy.get("attestation_exchange"))
            .and_then(|exchange| exchange.get("configured"))
            .and_then(|value| value.as_bool())
            .unwrap_or(false)
        {
            configured_receipts = configured_receipts.saturating_add(1);
        }
        if let Some(proofs) = policy
            .and_then(|policy| policy.get("local_proof"))
            .and_then(|proof| proof.get("remote_provider_proofs"))
            .and_then(|value| value.as_u64())
        {
            remote_provider_proofs = remote_provider_proofs.saturating_add(proofs);
        }
        if let Some(verified) = policy
            .and_then(|policy| policy.get("local_proof"))
            .and_then(|proof| proof.get("verified_remote_content_receipts"))
            .and_then(|value| value.as_u64())
        {
            verified_remote_content_receipts =
                verified_remote_content_receipts.saturating_add(verified);
        }
    }

    json!({
        "schema": CARRIER_PEER_ATTESTATION_EXCHANGE_POLICY_SCHEMA,
        "policy": "provider_receipt_attestation_exchange_status",
        "scope": "content-availability",
        "status": if configured_receipts > 0 {
            "attestation_exchange_observed"
        } else if remote_provider_proofs > 0 {
            "live_peer_proof_without_attestation_exchange"
        } else {
            "attestation_exchange_not_configured"
        },
        "receipt_count": receipts.len(),
        "policy_receipts": policy_receipts,
        "by_status": by_status,
        "local_proof": {
            "signed_availability_announcements": true,
            "remote_provider_proofs": remote_provider_proofs,
            "verified_remote_content_receipts": verified_remote_content_receipts,
            "local_runtime_reputation": true,
        },
        "attestation_exchange": {
            "configured": configured_receipts > 0,
            "signed_reputation_receipts": configured_receipts > 0,
            "third_party_attestations": false,
            "cross_runtime_trust_policy": false,
            "revocation": "not_configured",
            "reason": if configured_receipts > 0 {
                "one or more receipts reported cross-runtime reputation attestations"
            } else {
                "no signed cross-runtime reputation attestation exchange is configured"
            },
        },
    })
}

#[derive(Clone, Copy)]
struct ContentOperatorDashboardIntegrations<'a> {
    operator_alert_sink: Option<&'a ContentOperatorAlertSink>,
    external_repair_fleet: Option<&'a ContentExternalRepairFleetClient>,
    federated_quota_ledger_exchange: Option<&'a ContentFederatedQuotaLedgerExchangeClient>,
    federated_operator_alert_exchange: Option<&'a ContentFederatedOperatorAlertExchangeClient>,
}

fn operator_dashboard_json(
    receipts: &[SignedAvailabilityReceipt],
    tasks: &[ContentRepairTask],
    storage_entries: &[ContentStorageAccountingEntry],
    storage_ledger: &Value,
    now: u64,
    integrations: ContentOperatorDashboardIntegrations<'_>,
) -> Value {
    #[derive(Default)]
    struct PrincipalPressure {
        active_objects: u32,
        files: u64,
        content_bytes: u64,
        replica_bytes_estimate: u64,
        quota_enforced: u32,
        latest_recorded_at: u64,
    }

    let mut principals: BTreeMap<String, PrincipalPressure> = BTreeMap::new();
    let mut quota_exceeded_records = 0_u32;
    for entry in storage_entries {
        let active = entry.replicas > 0 && entry.status != "local_unpinned";
        if entry
            .storage_quota
            .get("status")
            .or_else(|| entry.quota.get("status"))
            .and_then(|value| value.as_str())
            == Some("quota_exceeded")
        {
            quota_exceeded_records = quota_exceeded_records.saturating_add(1);
        }
        if !active {
            continue;
        }

        let principal = principals.entry(entry.principal_did.clone()).or_default();
        principal.active_objects = principal.active_objects.saturating_add(1);
        principal.latest_recorded_at = principal.latest_recorded_at.max(entry.recorded_at);
        if let Some(files) = entry.files {
            principal.files = principal.files.saturating_add(files);
        }
        if let Some(bytes) = entry.content_bytes {
            principal.content_bytes = principal.content_bytes.saturating_add(bytes);
        }
        if let Some(bytes) = entry.replica_bytes_estimate {
            principal.replica_bytes_estimate =
                principal.replica_bytes_estimate.saturating_add(bytes);
        }
        if entry
            .storage_quota
            .get("enforced")
            .or_else(|| entry.quota.get("enforced"))
            .and_then(|value| value.as_bool())
            .unwrap_or(false)
        {
            principal.quota_enforced = principal.quota_enforced.saturating_add(1);
        }
    }

    let mut top_principals = principals
        .into_iter()
        .map(|(principal_did, totals)| {
            json!({
                "principal_did": principal_did,
                "active_objects": totals.active_objects,
                "files": totals.files,
                "content_bytes": totals.content_bytes,
                "replica_bytes_estimate": totals.replica_bytes_estimate,
                "quota_enforced": totals.quota_enforced,
                "latest_recorded_at": totals.latest_recorded_at,
            })
        })
        .collect::<Vec<_>>();
    top_principals.sort_by(|a, b| {
        b.get("content_bytes")
            .and_then(|value| value.as_u64())
            .unwrap_or(0)
            .cmp(
                &a.get("content_bytes")
                    .and_then(|value| value.as_u64())
                    .unwrap_or(0),
            )
            .then_with(|| {
                a.get("principal_did")
                    .and_then(|value| value.as_str())
                    .unwrap_or("")
                    .cmp(
                        b.get("principal_did")
                            .and_then(|value| value.as_str())
                            .unwrap_or(""),
                    )
            })
    });
    let top_principals_truncated = top_principals.len() > AVAILABILITY_DASHBOARD_REMOTE_ROW_LIMIT;
    top_principals.truncate(AVAILABILITY_DASHBOARD_REMOTE_ROW_LIMIT);

    let active_objects = storage_ledger
        .get("active_objects")
        .and_then(|value| value.as_u64())
        .unwrap_or(0);
    let quota_enforced = storage_ledger
        .get("quota_enforced")
        .and_then(|value| value.as_u64())
        .unwrap_or(0);
    let pressure_level = if quota_exceeded_records > 0 {
        "quota_exceeded"
    } else if quota_enforced > 0 {
        "quota_enforced"
    } else if active_objects > 0 {
        "accounting_observed"
    } else {
        "idle"
    };

    let mut by_task_status: BTreeMap<String, u32> = BTreeMap::new();
    let mut due = 0_u32;
    let mut next_due_after: Option<u64> = None;
    let mut total_attempts = 0_u64;
    let mut tasks_with_failures = 0_u32;
    for task in tasks {
        *by_task_status.entry(task.status.clone()).or_insert(0) += 1;
        total_attempts = total_attempts.saturating_add(task.attempts as u64);
        if task.attempts > 0 && !matches!(task.status.as_str(), "healthy" | "local_only") {
            tasks_with_failures = tasks_with_failures.saturating_add(1);
        }
        if task.is_repair_candidate(true) {
            if task.is_due(now) {
                due = due.saturating_add(1);
            } else if task.next_check_after > 0 {
                next_due_after = Some(
                    next_due_after
                        .map(|current| current.min(task.next_check_after))
                        .unwrap_or(task.next_check_after),
                );
            }
        }
    }

    let mut recent_tasks = tasks.to_vec();
    recent_tasks.sort_by(|a, b| {
        b.checked_at
            .cmp(&a.checked_at)
            .then_with(|| a.cid.cmp(&b.cid))
    });
    let recent_fleet_history = recent_tasks
        .iter()
        .take(AVAILABILITY_DASHBOARD_REMOTE_ROW_LIMIT)
        .map(|task| {
            json!({
                "cid": task.cid,
                "status": task.status,
                "policy": task.policy,
                "attempts": task.attempts,
                "checked_at": task.checked_at,
                "next_check_after": task.next_check_after,
                "due": task.is_due(now),
                "reason": task.reason.clone(),
            })
        })
        .collect::<Vec<_>>();

    let live_multi_peer_proofs = receipts
        .iter()
        .filter(|receipt| {
            receipt
                .payload
                .peer_selection
                .get("live_multi_peer_proof")
                .and_then(|value| value.as_bool())
                .unwrap_or(false)
        })
        .count();

    json!({
        "schema": CONTENT_OPERATOR_DASHBOARD_SCHEMA,
        "provider": "content-provider",
        "scope": "content-availability",
        "authority": {
            "runtime_invocation_required": true,
            "app_visible": false,
            "raw_backend_access": false,
        },
        "storage_pressure": {
            "status": pressure_level,
            "tracked_objects": storage_ledger
                .get("tracked_objects")
                .cloned()
                .unwrap_or(Value::from(storage_entries.len() as u64)),
            "active_objects": active_objects,
            "tracked_principals": storage_ledger
                .get("tracked_principals")
                .cloned()
                .unwrap_or(Value::from(0)),
            "active_principals": storage_ledger
                .get("active_principals")
                .cloned()
                .unwrap_or(Value::from(0)),
            "content_bytes": storage_ledger
                .get("content_bytes")
                .cloned()
                .unwrap_or(Value::from(0)),
            "replica_bytes_estimate": storage_ledger
                .get("replica_bytes_estimate")
                .cloned()
                .unwrap_or(Value::from(0)),
            "quota_enforced": quota_enforced,
            "quota_exceeded_records": quota_exceeded_records,
            "quota_ledger_policy": federated_quota_ledger_policy_status_json(
                receipts,
                storage_ledger,
                integrations.federated_quota_ledger_exchange,
            ),
            "top_principal_limit": AVAILABILITY_DASHBOARD_REMOTE_ROW_LIMIT,
            "top_principals_truncated": top_principals_truncated,
            "top_principals_by_content_bytes": top_principals,
            "market_policy": storage_ledger
                .get("market_policy")
                .cloned()
                .unwrap_or_else(default_content_storage_market_json),
            "settlement_policy": storage_ledger
                .get("market_policy")
                .map(storage_settlement_policy_from_market_json)
                .unwrap_or_else(default_storage_settlement_policy_json),
            "market_admission_policy": storage_ledger
                .get("market_policy")
                .map(storage_market_admission_policy_from_market_json)
                .unwrap_or_else(default_storage_market_admission_policy_json),
        },
        "fleet_history": {
            "tracked_tasks": tasks.len(),
            "by_status": by_task_status,
            "due": due,
            "next_due_after": next_due_after,
            "total_attempts": total_attempts,
            "tasks_with_failures": tasks_with_failures,
            "recent_limit": AVAILABILITY_DASHBOARD_REMOTE_ROW_LIMIT,
            "recent": recent_fleet_history,
            "external_repair_fleet_policy": external_repair_fleet_policy_json(
                tasks,
                now,
                integrations.external_repair_fleet,
            ),
        },
        "proof_summary": {
            "signed_receipts": receipts.len(),
            "live_multi_peer_proofs": live_multi_peer_proofs,
            "peer_attestation_exchange_policy": peer_attestation_exchange_policy_status_json(
                receipts,
            ),
        },
        "federated_operator_alerting_policy": federated_operator_alerting_policy_json(
            receipts,
            tasks,
            storage_entries,
            storage_ledger,
            now,
            integrations.operator_alert_sink,
            integrations.federated_operator_alert_exchange,
        ),
        "production_federation": {
            "configured": integrations.federated_operator_alert_exchange.is_some(),
            "external_repair_fleets": false,
            "federated_storage_pressure": false,
            "operator_alerting": if integrations.federated_operator_alert_exchange.is_some() {
                "configured_federated_alert_exchange"
            } else if integrations.operator_alert_sink.is_some() {
                "provider_local_webhook"
            } else {
                "provider_status_only"
            },
            "reason": if integrations.federated_operator_alert_exchange.is_some() {
                "this branch can exchange provider alert receipts with one configured operator-owned federated endpoint; production dashboards still need subscribed provider fleets, peer-health feeds, and operator UI"
            } else if integrations.operator_alert_sink.is_some() {
                "this branch can deliver provider-local alert receipts to one configured operator sink; production dashboards still need federated ledgers, repair fleets, and alert exchange across independent providers"
            } else {
                "this branch exposes provider-local storage pressure and fleet history; production dashboards need federated ledgers, repair fleets, and alerting across independent providers"
            },
        },
    })
}

fn operator_alert_payload(dashboard: &Value, emitted_at: u64) -> Value {
    let alerting_policy = dashboard
        .get("federated_operator_alerting_policy")
        .cloned()
        .unwrap_or(Value::Null);
    let local_signals = alerting_policy
        .get("local_signals")
        .cloned()
        .unwrap_or(Value::Null);
    let federation = alerting_policy
        .get("federation")
        .cloned()
        .unwrap_or(Value::Null);
    let operator_dashboard = dashboard.get("operator_dashboard").unwrap_or(&Value::Null);
    json!({
        "schema": CONTENT_OPERATOR_ALERT_SCHEMA,
        "provider": "content-provider",
        "scope": "content-availability",
        "emitted_at": emitted_at,
        "dashboard_schema": dashboard.get("schema").cloned().unwrap_or(Value::Null),
        "policy": alerting_policy
            .get("policy")
            .cloned()
            .unwrap_or(Value::Null),
        "status": alerting_policy
            .get("status")
            .cloned()
            .unwrap_or(Value::Null),
        "local_signals": local_signals,
        "storage_pressure": operator_dashboard
            .get("storage_pressure")
            .cloned()
            .unwrap_or(Value::Null),
        "repair_pressure": operator_dashboard
            .get("fleet_history")
            .cloned()
            .unwrap_or(Value::Null),
        "authority": {
            "runtime_invocation_required": true,
            "provider_owned_sink": true,
            "credential_exposed": false,
            "raw_backend_access": false,
        },
        "production_federation": {
            "configured": federation
                .get("configured")
                .cloned()
                .unwrap_or(Value::Bool(false)),
            "cross_provider_dashboard": federation
                .get("cross_provider_dashboard")
                .cloned()
                .unwrap_or(Value::Bool(false)),
            "fleet_alert_exchange": federation
                .get("fleet_alert_exchange")
                .cloned()
                .unwrap_or(Value::Bool(false)),
            "federated_alert_receipts": federation
                .get("federated_alert_receipts")
                .cloned()
                .unwrap_or(Value::Bool(false)),
            "reason": federation
                .get("reason")
                .cloned()
                .unwrap_or_else(|| Value::String("provider alert payload follows the current provider-owned alerting policy".to_string())),
        },
    })
}

fn federated_operator_alerting_policy_json(
    receipts: &[SignedAvailabilityReceipt],
    tasks: &[ContentRepairTask],
    storage_entries: &[ContentStorageAccountingEntry],
    storage_ledger: &Value,
    now: u64,
    operator_alert_sink: Option<&ContentOperatorAlertSink>,
    federated_operator_alert_exchange: Option<&ContentFederatedOperatorAlertExchangeClient>,
) -> Value {
    let active_objects = storage_ledger
        .get("active_objects")
        .and_then(|value| value.as_u64())
        .unwrap_or(0);
    let content_bytes = storage_ledger
        .get("content_bytes")
        .and_then(|value| value.as_u64())
        .unwrap_or(0);
    let replica_bytes_estimate = storage_ledger
        .get("replica_bytes_estimate")
        .and_then(|value| value.as_u64())
        .unwrap_or(0);
    let quota_enforced = storage_ledger
        .get("quota_enforced")
        .and_then(|value| value.as_u64())
        .unwrap_or(0);
    let quota_exceeded_records = storage_entries
        .iter()
        .filter(|entry| {
            entry
                .storage_quota
                .get("status")
                .or_else(|| entry.quota.get("status"))
                .and_then(|value| value.as_str())
                == Some("quota_exceeded")
        })
        .count();
    let storage_pressure_status = if quota_exceeded_records > 0 {
        "quota_exceeded"
    } else if quota_enforced > 0 {
        "quota_enforced"
    } else if active_objects > 0 {
        "accounting_observed"
    } else {
        "idle"
    };

    let queued_tasks = tasks.iter().filter(|task| task.status == "queued").count();
    let due_tasks = tasks
        .iter()
        .filter(|task| task.is_repair_candidate(true) && task.is_due(now))
        .count();
    let failed_tasks = tasks
        .iter()
        .filter(|task| {
            task.attempts > 0 && !matches!(task.status.as_str(), "healthy" | "local_only")
        })
        .count();
    let repair_pressure_status = if due_tasks > 0 {
        "repair_due"
    } else if queued_tasks > 0 {
        "repair_queued"
    } else if failed_tasks > 0 {
        "repair_failures_observed"
    } else {
        "idle"
    };

    let live_multi_peer_proofs = receipts
        .iter()
        .filter(|receipt| {
            receipt
                .payload
                .peer_selection
                .get("live_multi_peer_proof")
                .and_then(|value| value.as_bool())
                .unwrap_or(false)
        })
        .count();
    let mut remote_replicas = 0_u32;
    let mut verified_remote_receipts = 0_u32;
    for receipt in receipts {
        for replica in receipt
            .payload
            .peer_selection
            .get("replicas")
            .and_then(|value| value.as_array())
            .into_iter()
            .flatten()
        {
            if replica.get("role").and_then(|value| value.as_str()) == Some("remote") {
                remote_replicas = remote_replicas.saturating_add(1);
            }
            if replica
                .get("remote_receipt")
                .and_then(|remote| remote.get("verified"))
                .and_then(|value| value.as_bool())
                .unwrap_or(false)
            {
                verified_remote_receipts = verified_remote_receipts.saturating_add(1);
            }
        }
    }

    json!({
        "schema": CONTENT_FEDERATED_OPERATOR_ALERTING_POLICY_SCHEMA,
        "policy": if federated_operator_alert_exchange.is_some() {
            "provider_local_dashboard_with_federated_alert_exchange"
        } else if operator_alert_sink.is_some() {
            "provider_local_dashboard_with_operator_alert_sink"
        } else {
            "provider_local_dashboard_no_federated_alerting"
        },
        "scope": "content-availability",
        "status": if federated_operator_alert_exchange.is_some() {
            "federated_alert_exchange_configured"
        } else if operator_alert_sink.is_some() {
            "provider_local_alert_sink_configured"
        } else if receipts.is_empty() && tasks.is_empty() && active_objects == 0 {
            "idle_no_federated_dashboard"
        } else {
            "provider_local_dashboard_only"
        },
        "authority": {
            "provider": "content-provider",
            "runtime_invocation_required": true,
            "app_visible": false,
            "raw_backend_access": false,
        },
        "local_dashboard": {
            "available": true,
            "schema": CONTENT_OPERATOR_DASHBOARD_SCHEMA,
            "provider_wide_status": true,
            "per_cid_status": true,
            "repair_worker_runs": true,
            "status_json_only": true,
            "operator_ui": "not_configured",
        },
        "operator_alert_sink": operator_alert_sink
            .map(ContentOperatorAlertSink::redacted_status_json)
            .unwrap_or_else(|| {
                json!({
                    "configured": false,
                    "delivery": "not_configured",
                    "authorization_configured": false,
                })
            }),
        "federated_alert_exchange": federated_operator_alert_exchange
            .map(ContentFederatedOperatorAlertExchangeClient::redacted_status_json)
            .unwrap_or_else(|| {
                json!({
                    "configured": false,
                    "delivery": "not_configured",
                    "authorization_configured": false,
                })
            }),
        "local_signals": {
            "signed_receipts": receipts.len(),
            "tracked_tasks": tasks.len(),
            "queued_tasks": queued_tasks,
            "due_tasks": due_tasks,
            "failed_tasks": failed_tasks,
            "storage_pressure_status": storage_pressure_status,
            "active_objects": active_objects,
            "content_bytes": content_bytes,
            "replica_bytes_estimate": replica_bytes_estimate,
            "quota_enforced": quota_enforced,
            "quota_exceeded_records": quota_exceeded_records,
            "live_multi_peer_proofs": live_multi_peer_proofs,
            "remote_replicas": remote_replicas,
            "verified_remote_receipts": verified_remote_receipts,
            "repair_pressure_status": repair_pressure_status,
        },
        "federation": {
            "configured": federated_operator_alert_exchange.is_some(),
            "cross_provider_dashboard": false,
            "alert_delivery": operator_alert_sink.is_some() || federated_operator_alert_exchange.is_some(),
            "fleet_alert_exchange": federated_operator_alert_exchange.is_some(),
            "federated_alert_receipts": federated_operator_alert_exchange.is_some(),
            "peer_health_subscription": false,
            "storage_pressure_alerts": if federated_operator_alert_exchange.is_some() {
                "federated_alert_exchange"
            } else if operator_alert_sink.is_some() {
                "provider_local_webhook"
            } else {
                "provider_status_only"
            },
            "repair_pressure_alerts": if federated_operator_alert_exchange.is_some() {
                "federated_alert_exchange"
            } else if operator_alert_sink.is_some() {
                "provider_local_webhook"
            } else {
                "provider_status_only"
            },
            "reason": if federated_operator_alert_exchange.is_some() {
                "provider alert receipts can be delivered to one configured operator-owned federated exchange; cross-provider dashboards, peer-health subscriptions, operator UI, and fleet-wide SLA policy remain production-network work"
            } else if operator_alert_sink.is_some() {
                "provider-local alert delivery can post signed local signals to one configured operator sink; configure a federated operator alert exchange for exchange receipts, while production dashboards, peer-health subscriptions, operator UI, and fleet-wide SLA policy remain production-network work"
            } else {
                "this branch exposes provider-local status JSON only; federated dashboards and alert delivery require independent provider networks, signed operator subscriptions, and cross-provider alert receipts"
            },
        },
    })
}

fn repair_fleet_status_json(tasks: &[ContentRepairTask], now: u64) -> Value {
    let mut by_status: BTreeMap<String, u32> = BTreeMap::new();
    let mut queued = 0_u32;
    let mut due = 0_u32;
    let mut healthy = 0_u32;
    let mut eligible_now = 0_u32;
    let mut next_due_after: Option<u64> = None;

    for task in tasks {
        *by_status.entry(task.status.clone()).or_insert(0) += 1;
        if task.status == "queued" {
            queued = queued.saturating_add(1);
        }
        if task.status == "healthy" {
            healthy = healthy.saturating_add(1);
        }
        if task.is_repair_candidate(false) && task.is_due(now) {
            eligible_now = eligible_now.saturating_add(1);
        }
        if matches!(task.status.as_str(), "queued" | "healthy") {
            if task.is_due(now) {
                due = due.saturating_add(1);
            } else if task.next_check_after > 0 {
                next_due_after = Some(
                    next_due_after
                        .map(|current| current.min(task.next_check_after))
                        .unwrap_or(task.next_check_after),
                );
            }
        }
    }

    json!({
        "schema": REPAIR_FLEET_SCHEMA,
        "policy": "single_runtime_provider_repair_fleet",
        "scope": "content-availability",
        "status": if due > 0 {
            "work_due"
        } else if queued > 0 {
            "scheduled"
        } else if healthy > 0 {
            "healthy_monitoring"
        } else {
            "idle"
        },
        "coordinator": {
            "provider": "content-provider",
            "authority": "provider-owned-repair-ledger",
            "app_visible": false,
        },
        "workers": [{
            "provider": "content-provider",
            "role": "local_repair_worker",
            "manual_trigger": "elastos content repair-worker",
            "scheduler_env": "ELASTOS_CONTENT_REPAIR_SCHEDULER",
            "enabled_by_default": false,
            "runtime_invocation_required": true,
        }],
        "scheduling": {
            "source": "content_repair_task_ledger",
            "retry_delay_secs": REPAIR_RETRY_DELAY_SECS,
            "healthy_check_delay_secs": REPAIR_HEALTH_CHECK_DELAY_SECS,
            "default_limit": REPAIR_WORKER_DEFAULT_LIMIT,
            "max_limit": REPAIR_WORKER_MAX_LIMIT,
            "default_max_attempts": REPAIR_WORKER_DEFAULT_MAX_ATTEMPTS,
            "default_failure_budget": REPAIR_WORKER_DEFAULT_FAILURE_BUDGET,
            "eligible_now": eligible_now,
            "next_due_after": next_due_after,
        },
        "task_pressure": {
            "tracked": tasks.len(),
            "queued": queued,
            "due": due,
            "healthy": healthy,
            "by_status": by_status,
        },
        "production_federation": {
            "configured": false,
            "external_workers": false,
            "fleet_settlement": "not_configured",
            "storage_market_admission": "not_configured",
            "reason": "this branch exposes the provider-owned repair-fleet policy; external repair fleets and storage markets remain production-network work",
        },
    })
}

fn external_repair_fleet_policy_json(
    tasks: &[ContentRepairTask],
    now: u64,
    external_repair_fleet: Option<&ContentExternalRepairFleetClient>,
) -> Value {
    let queued = tasks.iter().filter(|task| task.status == "queued").count();
    let due = tasks
        .iter()
        .filter(|task| task.is_repair_candidate(false) && task.is_due(now))
        .count();
    let healthy = tasks.iter().filter(|task| task.status == "healthy").count();
    json!({
        "schema": EXTERNAL_REPAIR_FLEET_POLICY_SCHEMA,
        "policy": if external_repair_fleet.is_some() {
            "provider_owned_repair_with_external_dispatch"
        } else {
            "single_runtime_provider_owned_repair"
        },
        "scope": "content-availability",
        "status": if external_repair_fleet.is_some() {
            "external_repair_fleet_dispatch_configured"
        } else {
            "external_repair_fleet_not_configured"
        },
        "local_runtime": {
            "coordinator": "content-provider",
            "worker": "content-provider",
            "task_ledger": REPAIR_TASK_SCHEMA,
            "manual_trigger": "elastos content repair-worker",
            "scheduler_env": "ELASTOS_CONTENT_REPAIR_SCHEDULER",
            "tracked_tasks": tasks.len(),
            "queued": queued,
            "due": due,
            "healthy": healthy,
        },
        "external_fleet": {
            "configured": external_repair_fleet.is_some(),
            "coordinator": if external_repair_fleet.is_some() {
                "operator_configured_dispatch_endpoint_quorum"
            } else {
                "not_configured"
            },
            "dispatch": external_repair_fleet
                .map(ContentExternalRepairFleetClient::redacted_status_json)
                .unwrap_or_else(|| {
                    json!({
                        "configured": false,
                        "delivery": "not_configured",
                        "authorization_configured": false,
                    })
                }),
            "workers": external_repair_fleet
                .map(ContentExternalRepairFleetClient::endpoint_count)
                .unwrap_or(0),
            "volunteer_workers": false,
            "supernode_workers": external_repair_fleet.is_some(),
            "cross_provider_repair_queue": external_repair_fleet.is_some(),
            "fleet_settlement": "not_configured",
            "storage_market_admission": "not_configured",
        },
        "federation": {
            "configured": external_repair_fleet.is_some(),
            "repair_task_exchange": external_repair_fleet.is_some(),
            "worker_attestation_receipts": false,
            "cross_provider_repair_sla": false,
            "reason": if external_repair_fleet.is_some() {
                "content repair-worker can dispatch due tasks to a configured external repair-fleet endpoint quorum; worker attestations, settlement, and cross-provider repair SLAs remain production work"
            } else {
                "this branch exposes a provider-owned local repair worker and scheduler posture only; production external repair fleets require cross-provider task exchange, worker attestations, and SLA policy"
            },
        },
    })
}

struct ExternalRepairFleetRunSummary {
    checked: u32,
    repaired: u32,
    failed: u32,
    skipped: u32,
    exhausted_attempts_skipped: u32,
    throttled: bool,
    external_dispatches: u32,
    external_dispatch_accepted: u32,
    external_dispatch_failed: u32,
}

fn external_repair_fleet_run_policy_json(
    run: ExternalRepairFleetRunSummary,
    external_repair_fleet: Option<&ContentExternalRepairFleetClient>,
) -> Value {
    json!({
        "schema": EXTERNAL_REPAIR_FLEET_POLICY_SCHEMA,
        "policy": if external_repair_fleet.is_some() {
            "provider_owned_repair_with_external_dispatch"
        } else {
            "single_runtime_provider_owned_repair"
        },
        "scope": "content-availability",
        "status": if external_repair_fleet.is_some() {
            "external_repair_fleet_dispatch_configured"
        } else {
            "external_repair_fleet_not_configured"
        },
        "run": {
            "worker": "content-provider",
            "checked": run.checked,
            "repaired": run.repaired,
            "failed": run.failed,
            "skipped": run.skipped,
            "exhausted_attempts_skipped": run.exhausted_attempts_skipped,
            "throttled": run.throttled,
            "external_dispatches": run.external_dispatches,
            "external_dispatch_accepted": run.external_dispatch_accepted,
            "external_dispatch_failed": run.external_dispatch_failed,
        },
        "external_fleet": {
            "configured": external_repair_fleet.is_some(),
            "coordinator": if external_repair_fleet.is_some() {
                "operator_configured_dispatch_endpoint_quorum"
            } else {
                "not_configured"
            },
            "dispatch": external_repair_fleet
                .map(ContentExternalRepairFleetClient::redacted_status_json)
                .unwrap_or_else(|| {
                    json!({
                        "configured": false,
                        "delivery": "not_configured",
                        "authorization_configured": false,
                    })
                }),
            "workers": external_repair_fleet
                .map(ContentExternalRepairFleetClient::endpoint_count)
                .unwrap_or(0),
            "cross_provider_repair_queue": external_repair_fleet.is_some(),
            "fleet_settlement": "not_configured",
        },
    })
}

fn repair_fleet_run_json(
    checked: u32,
    repaired: u32,
    failed: u32,
    skipped: u32,
    exhausted_attempts_skipped: u32,
    throttled: bool,
) -> Value {
    json!({
        "schema": REPAIR_FLEET_SCHEMA,
        "policy": "single_runtime_provider_repair_fleet",
        "scope": "content-availability",
        "run_mode": "provider_owned_worker",
        "coordinator": "content-provider",
        "worker": "content-provider",
        "checked": checked,
        "repaired": repaired,
        "failed": failed,
        "skipped": skipped,
        "exhausted_attempts_skipped": exhausted_attempts_skipped,
        "throttled": throttled,
        "production_federation": {
            "configured": false,
            "external_workers": false,
            "fleet_settlement": "not_configured",
        },
    })
}

fn local_peer_selection_json() -> Value {
    json!({
        "mode": "single_local",
        "live_multi_peer_proof": false,
    })
}

fn federated_quota_ledger_policy_json(
    mode: &str,
    quota_status: &str,
    local_principal_ledger: bool,
    remote_admission_preflight: bool,
    enforced: bool,
) -> Value {
    json!({
        "schema": CONTENT_FEDERATED_QUOTA_LEDGER_POLICY_SCHEMA,
        "policy": "local_principal_ledger_plus_remote_admission_preflight",
        "scope": "content-availability",
        "status": "federated_quota_ledger_not_configured",
        "quota": {
            "mode": mode,
            "status": quota_status,
            "enforced": enforced,
        },
        "local": {
            "principal_storage_ledger": local_principal_ledger,
            "ledger_schema": CONTENT_STORAGE_ACCOUNTING_LEDGER_SCHEMA,
            "storage_quota_schema": CONTENT_STORAGE_QUOTA_SCHEMA,
        },
        "remote": {
            "admission_preflight": remote_admission_preflight,
            "signed_admission_receipts": remote_admission_preflight,
            "admission_schema": CONTENT_ADMISSION_SCHEMA,
            "admission_receipt_domain": CONTENT_ADMISSION_DOMAIN,
        },
        "federation": {
            "configured": false,
            "cross_provider_quota_ledger": false,
            "storage_admission_network": false,
            "signed_admission_receipt_exchange": remote_admission_preflight,
            "quota_receipt_exchange": false,
            "production_quota_receipt_exchange": false,
            "reason": if remote_admission_preflight {
                "signed remote content/admission receipt exchange exists for the proof path; federated quota ledgers and production storage-admission networks remain unconfigured"
            } else {
                "local per-principal quota exists, but remote signed admission and federated quota ledgers are not configured for this path"
            },
        },
    })
}

fn default_federated_quota_ledger_policy_json() -> Value {
    federated_quota_ledger_policy_json("not_reported", "not_reported", false, false, false)
}

fn federated_quota_ledger_policy_from_quota_json(
    quota: &Value,
    remote_admission_preflight: bool,
) -> Value {
    if let Some(policy) = quota.get("federated_quota_ledger_policy") {
        return policy.clone();
    }
    let quota_policy = quota
        .get("policy")
        .and_then(|value| value.as_str())
        .unwrap_or("not_reported");
    let local_principal_ledger = matches!(
        quota_policy,
        "principal_storage_quota" | "carrier_provider_quota"
    );
    federated_quota_ledger_policy_json(
        quota_policy,
        quota
            .get("status")
            .and_then(|value| value.as_str())
            .unwrap_or("not_reported"),
        local_principal_ledger,
        remote_admission_preflight,
        quota
            .get("enforced")
            .and_then(|value| value.as_bool())
            .unwrap_or(false),
    )
}

fn federated_quota_ledger_policy_from_exchange(quota: &Value, exchange: &Value) -> Value {
    let quota_policy = quota
        .get("policy")
        .and_then(|value| value.as_str())
        .unwrap_or("not_reported");
    let quota_status = quota
        .get("status")
        .and_then(|value| value.as_str())
        .unwrap_or("not_reported");
    let local_principal_ledger = matches!(
        quota_policy,
        "principal_storage_quota" | "carrier_provider_quota"
    );
    let enforced = quota
        .get("enforced")
        .and_then(|value| value.as_bool())
        .unwrap_or(false);
    let exchange_accepted = exchange
        .get("accepted")
        .and_then(|value| value.as_bool())
        .unwrap_or(false);
    let exchange_status = exchange
        .get("status")
        .and_then(|value| value.as_str())
        .unwrap_or("not_reported");
    json!({
        "schema": CONTENT_FEDERATED_QUOTA_LEDGER_POLICY_SCHEMA,
        "policy": "configured_federated_quota_ledger_exchange",
        "scope": "content-availability",
        "status": if exchange_accepted {
            "federated_quota_ledger_accepted"
        } else {
            "federated_quota_ledger_rejected"
        },
        "quota": {
            "mode": quota_policy,
            "status": quota_status,
            "enforced": enforced,
        },
        "local": {
            "principal_storage_ledger": local_principal_ledger,
            "ledger_schema": CONTENT_STORAGE_ACCOUNTING_LEDGER_SCHEMA,
            "storage_quota_schema": CONTENT_STORAGE_QUOTA_SCHEMA,
        },
        "remote": {
            "admission_preflight": true,
            "signed_admission_receipts": true,
            "admission_schema": CONTENT_ADMISSION_SCHEMA,
            "admission_receipt_domain": CONTENT_ADMISSION_DOMAIN,
        },
        "federation": {
            "configured": true,
            "cross_provider_quota_ledger": true,
            "storage_admission_network": false,
            "signed_admission_receipt_exchange": true,
            "quota_receipt_exchange": true,
            "production_quota_receipt_exchange": false,
            "exchange_schema": CONTENT_FEDERATED_QUOTA_LEDGER_EXCHANGE_REQUEST_SCHEMA,
            "exchange_receipt_schema": CONTENT_FEDERATED_QUOTA_LEDGER_EXCHANGE_RECEIPT_SCHEMA,
            "exchange_status": exchange_status,
            "signed_exchange_receipt_verified": exchange
                .get("signed_receipt")
                .and_then(|value| value.get("verified"))
                .and_then(|value| value.as_bool())
                .unwrap_or(false),
            "reason": if exchange_accepted {
                "configured federated quota-ledger exchange accepted this admission preflight"
            } else {
                "configured federated quota-ledger exchange rejected or could not verify this admission preflight"
            },
        },
    })
}

fn federated_quota_ledger_policy_status_json(
    receipts: &[SignedAvailabilityReceipt],
    storage_ledger: &Value,
    federated_quota_ledger_exchange: Option<&ContentFederatedQuotaLedgerExchangeClient>,
) -> Value {
    let mut by_status: BTreeMap<String, u32> = BTreeMap::new();
    let mut local_quota_receipts = 0_u32;
    let mut remote_admission_receipts = 0_u32;
    let mut federated_policy_receipts = 0_u32;

    for receipt in receipts {
        let mut receipt_remote_admission = false;
        for replica in receipt
            .payload
            .peer_selection
            .get("replicas")
            .and_then(|value| value.as_array())
            .into_iter()
            .flatten()
        {
            if replica.get("admission").is_some() {
                receipt_remote_admission = true;
                remote_admission_receipts = remote_admission_receipts.saturating_add(1);
            }
        }
        let policy = federated_quota_ledger_policy_from_quota_json(
            &receipt.payload.quota,
            receipt_remote_admission,
        );
        let status = policy
            .get("status")
            .and_then(|value| value.as_str())
            .unwrap_or("not_reported")
            .to_string();
        *by_status.entry(status).or_insert(0) += 1;
        if policy
            .get("local")
            .and_then(|value| value.get("principal_storage_ledger"))
            .and_then(|value| value.as_bool())
            .unwrap_or(false)
        {
            local_quota_receipts = local_quota_receipts.saturating_add(1);
        }
        if policy
            .get("federation")
            .and_then(|value| value.get("configured"))
            .and_then(|value| value.as_bool())
            .unwrap_or(false)
        {
            federated_policy_receipts = federated_policy_receipts.saturating_add(1);
        }
    }

    json!({
        "schema": CONTENT_FEDERATED_QUOTA_LEDGER_POLICY_SCHEMA,
        "policy": "provider_receipt_quota_ledger_status",
        "scope": "content-availability",
        "status": if federated_policy_receipts > 0 || federated_quota_ledger_exchange.is_some() {
            "federated_quota_ledger_observed"
        } else {
            "federated_quota_ledger_not_configured"
        },
        "receipt_count": receipts.len(),
        "by_status": by_status,
        "local": {
            "principal_storage_ledger": true,
            "ledger_schema": CONTENT_STORAGE_ACCOUNTING_LEDGER_SCHEMA,
            "tracked_objects": storage_ledger
                .get("tracked_objects")
                .cloned()
                .unwrap_or(Value::from(0)),
            "quota_enforced": storage_ledger
                .get("quota_enforced")
                .cloned()
                .unwrap_or(Value::from(0)),
            "quota_receipts": local_quota_receipts,
        },
        "remote": {
            "admission_preflight": remote_admission_receipts > 0,
            "admission_receipts": remote_admission_receipts,
            "signed_admission_receipts": remote_admission_receipts,
            "admission_schema": CONTENT_ADMISSION_SCHEMA,
            "admission_receipt_domain": CONTENT_ADMISSION_DOMAIN,
        },
        "federation": {
            "configured": federated_policy_receipts > 0 || federated_quota_ledger_exchange.is_some(),
            "cross_provider_quota_ledger": federated_policy_receipts > 0 || federated_quota_ledger_exchange.is_some(),
            "storage_admission_network": false,
            "signed_admission_receipt_exchange": remote_admission_receipts > 0,
            "quota_receipt_exchange": federated_policy_receipts > 0 || federated_quota_ledger_exchange.is_some(),
            "production_quota_receipt_exchange": false,
            "exchange_client": federated_quota_ledger_exchange
                .map(ContentFederatedQuotaLedgerExchangeClient::redacted_status_json)
                .unwrap_or_else(|| {
                    json!({
                        "configured": false,
                        "delivery": "not_configured",
                        "authorization_configured": false,
                    })
                }),
            "reason": if federated_policy_receipts > 0 {
                "one or more receipts reported federated quota-ledger policy"
            } else if federated_quota_ledger_exchange.is_some() {
                "configured federated quota-ledger exchange is enforced by content/admission before remote bytes or DAG repair data move"
            } else if remote_admission_receipts > 0 {
                "signed remote content/admission receipts were observed, but no federated quota ledger or production storage-admission network is configured"
            } else {
                "no federated quota ledger or cross-provider quota-receipt exchange is configured"
            },
        },
    })
}

fn local_quota_json() -> Value {
    json!({
        "policy": "not_enforced",
        "scope": "local_content_backend",
        "federated_quota_ledger_policy": default_federated_quota_ledger_policy_json(),
    })
}

fn storage_market_admission_policy_json(
    mode: &str,
    market_status: &str,
    quota_enforced: bool,
    live_multi_peer_proof: bool,
    remote_admission_preflight: bool,
) -> Value {
    json!({
        "schema": CONTENT_STORAGE_MARKET_ADMISSION_POLICY_SCHEMA,
        "policy": "proof_path_admission_no_production_market",
        "scope": "content-availability",
        "status": if remote_admission_preflight {
            "remote_admission_preflight_no_market_admission"
        } else if quota_enforced {
            "local_quota_admission_no_market_admission"
        } else {
            "production_storage_market_admission_not_configured"
        },
        "market": {
            "mode": mode,
            "status": market_status,
            "quota_enforced": quota_enforced,
            "live_multi_peer_proof": live_multi_peer_proof,
        },
        "current_admission": {
            "local_principal_quota_ledger": quota_enforced,
            "remote_content_admission_preflight": remote_admission_preflight,
            "signed_admission_receipts": remote_admission_preflight,
            "content_admission_schema": CONTENT_ADMISSION_SCHEMA,
            "content_admission_receipt_domain": CONTENT_ADMISSION_DOMAIN,
            "provider_invocation_required": true,
            "signed_availability_receipts": true,
        },
        "production_market": {
            "configured": false,
            "provider_admission_network": false,
            "provider_offer_receipts": false,
            "price_discovery": false,
            "sla_admission": false,
            "abuse_economic_controls": false,
            "reason": "this branch admits storage through local quota and signed bounded remote content/admission receipts; production storage-market admission needs provider offers, pricing, SLA, and trust policy receipts",
        },
    })
}

fn default_storage_market_admission_policy_json() -> Value {
    storage_market_admission_policy_json("not_reported", "not_reported", false, false, false)
}

fn storage_market_admission_policy_from_market_json(storage_market: &Value) -> Value {
    if let Some(policy) = storage_market.get("admission_policy") {
        return policy.clone();
    }
    storage_market_admission_policy_json(
        storage_market
            .get("mode")
            .and_then(|value| value.as_str())
            .unwrap_or("not_reported"),
        storage_market
            .get("status")
            .and_then(|value| value.as_str())
            .unwrap_or("not_reported"),
        storage_market
            .get("quota_enforced")
            .and_then(|value| value.as_bool())
            .unwrap_or(false),
        storage_market
            .get("live_multi_peer_proof")
            .and_then(|value| value.as_bool())
            .unwrap_or(false),
        storage_market
            .get("remote_admission_preflight")
            .and_then(|value| value.as_bool())
            .unwrap_or(false),
    )
}

fn storage_market_admission_policy_status_json(
    receipts: &[SignedAvailabilityReceipt],
    storage_ledger: &Value,
    storage_market_admission: Option<&ContentStorageMarketAdmissionClient>,
) -> Value {
    let mut by_status: BTreeMap<String, u32> = BTreeMap::new();
    let mut policy_receipts = 0_u32;
    let mut production_configured = 0_u32;
    let mut local_quota_admission = 0_u32;
    let mut remote_admission_preflight = 0_u32;

    for receipt in receipts {
        let policy =
            storage_market_admission_policy_from_market_json(&receipt.payload.storage_market);
        policy_receipts = policy_receipts.saturating_add(1);
        let status = policy
            .get("status")
            .and_then(|value| value.as_str())
            .unwrap_or("not_reported")
            .to_string();
        *by_status.entry(status).or_insert(0) += 1;
        if policy
            .get("production_market")
            .and_then(|value| value.get("configured"))
            .and_then(|value| value.as_bool())
            .unwrap_or(false)
        {
            production_configured = production_configured.saturating_add(1);
        }
        if policy
            .get("current_admission")
            .and_then(|value| value.get("local_principal_quota_ledger"))
            .and_then(|value| value.as_bool())
            .unwrap_or(false)
        {
            local_quota_admission = local_quota_admission.saturating_add(1);
        }
        if policy
            .get("current_admission")
            .and_then(|value| value.get("remote_content_admission_preflight"))
            .and_then(|value| value.as_bool())
            .unwrap_or(false)
        {
            remote_admission_preflight = remote_admission_preflight.saturating_add(1);
        }
    }

    let ledger_policy = storage_ledger
        .get("market_policy")
        .map(storage_market_admission_policy_from_market_json)
        .unwrap_or_else(default_storage_market_admission_policy_json);
    json!({
        "schema": CONTENT_STORAGE_MARKET_ADMISSION_POLICY_SCHEMA,
        "policy": "provider_receipt_storage_market_admission_status",
        "scope": "content-availability",
        "status": if production_configured > 0 || storage_market_admission.is_some() {
            "production_storage_market_admission_observed"
        } else if remote_admission_preflight > 0 {
            "remote_admission_preflight_no_market_admission"
        } else if local_quota_admission > 0 {
            "local_quota_admission_no_market_admission"
        } else {
            "production_storage_market_admission_not_configured"
        },
        "receipt_count": receipts.len(),
        "policy_receipts": policy_receipts,
        "by_status": by_status,
        "ledger_policy": ledger_policy,
        "current_admission": {
            "local_quota_receipts": local_quota_admission,
            "remote_admission_preflight_receipts": remote_admission_preflight,
            "signed_admission_receipts": remote_admission_preflight,
            "content_admission_schema": CONTENT_ADMISSION_SCHEMA,
            "content_admission_receipt_domain": CONTENT_ADMISSION_DOMAIN,
            "provider_invocation_required": true,
        },
        "external_admission_client": storage_market_admission
            .map(ContentStorageMarketAdmissionClient::redacted_status_json)
            .unwrap_or_else(|| {
                json!({
                    "configured": false,
                    "delivery": "not_configured",
                    "authorization_configured": false,
                })
            }),
        "production_market": {
            "configured": production_configured > 0 || storage_market_admission.is_some(),
            "admission_policy_receipts": production_configured,
            "provider_admission_network": production_configured > 0 || storage_market_admission.is_some(),
            "provider_offer_receipts": storage_market_admission.is_some(),
            "price_discovery": false,
            "sla_admission": false,
            "reason": if production_configured > 0 {
                "one or more receipts reported production storage-market admission"
            } else if storage_market_admission.is_some() {
                "external storage-market admission is configured and enforced by content/admission before remote bytes or DAG repair data move"
            } else {
                "no production storage-market admission, offer, pricing, or SLA policy is configured"
            },
        },
    })
}

fn storage_settlement_policy_json(mode: &str, market_status: &str, quota_enforced: bool) -> Value {
    json!({
        "schema": CONTENT_STORAGE_SETTLEMENT_POLICY_SCHEMA,
        "policy": "no_settlement_receipt_policy",
        "scope": "content-availability",
        "status": "settlement_not_configured",
        "market": {
            "mode": mode,
            "status": market_status,
            "quota_enforced": quota_enforced,
        },
        "authority": {
            "provider": "content-provider",
            "runtime_invocation_required": true,
            "app_visible": false,
        },
        "settlement": {
            "pricing": "not_configured",
            "escrow": "not_configured",
            "payment_settlement": "not_configured",
            "sla_enforcement": "not_configured",
        },
        "production_federation": {
            "configured": false,
            "storage_market_admission": false,
            "cross_provider_escrow": false,
            "settlement_receipts": false,
            "reason": "this branch records availability/accounting/quota posture only; pricing, escrow, settlement, and SLA policy require production storage-market providers",
        },
    })
}

fn default_storage_settlement_policy_json() -> Value {
    storage_settlement_policy_json("not_reported", "not_reported", false)
}

fn storage_settlement_policy_from_market_json(storage_market: &Value) -> Value {
    if let Some(policy) = storage_market.get("settlement_policy") {
        return policy.clone();
    }
    storage_settlement_policy_json(
        storage_market
            .get("mode")
            .and_then(|value| value.as_str())
            .unwrap_or("not_reported"),
        storage_market
            .get("status")
            .and_then(|value| value.as_str())
            .unwrap_or("not_reported"),
        storage_market
            .get("quota_enforced")
            .and_then(|value| value.as_bool())
            .unwrap_or(false),
    )
}

fn storage_settlement_policy_status_json(
    receipts: &[SignedAvailabilityReceipt],
    storage_ledger: &Value,
) -> Value {
    let mut by_status: BTreeMap<String, u32> = BTreeMap::new();
    let mut settlement_configured = 0_u32;
    for receipt in receipts {
        let policy = storage_settlement_policy_from_market_json(&receipt.payload.storage_market);
        let status = policy
            .get("status")
            .and_then(|value| value.as_str())
            .unwrap_or("not_reported")
            .to_string();
        *by_status.entry(status).or_insert(0) += 1;
        if policy
            .get("production_federation")
            .and_then(|value| value.get("configured"))
            .and_then(|value| value.as_bool())
            .unwrap_or(false)
        {
            settlement_configured = settlement_configured.saturating_add(1);
        }
    }
    let ledger_policy = storage_ledger
        .get("market_policy")
        .map(storage_settlement_policy_from_market_json)
        .unwrap_or_else(default_storage_settlement_policy_json);
    json!({
        "schema": CONTENT_STORAGE_SETTLEMENT_POLICY_SCHEMA,
        "policy": "provider_receipt_settlement_status",
        "scope": "content-availability",
        "status": if settlement_configured > 0 {
            "settlement_policy_observed"
        } else {
            "settlement_not_configured"
        },
        "receipt_count": receipts.len(),
        "by_status": by_status,
        "ledger_policy": ledger_policy,
        "production_federation": {
            "configured": settlement_configured > 0,
            "settlement_policy_receipts": settlement_configured,
            "storage_market_admission": false,
            "cross_provider_escrow": false,
            "reason": if settlement_configured > 0 {
                "one or more receipts reported settlement policy"
            } else {
                "no production storage-market settlement, escrow, or pricing policy is configured"
            },
        },
    })
}

fn local_storage_market_json() -> Value {
    json!({
        "schema": "elastos.content.storage-market/v1",
        "mode": "local_content_backend",
        "status": "local_no_market_settlement",
        "settlement": "not_configured",
        "escrow": "not_configured",
        "quota_enforced": false,
        "admission_policy": storage_market_admission_policy_json(
            "local_content_backend",
            "local_no_market_settlement",
            false,
            false,
            false,
        ),
        "settlement_policy": storage_settlement_policy_json(
            "local_content_backend",
            "local_no_market_settlement",
            false,
        ),
    })
}

fn default_content_storage_market_json() -> Value {
    json!({
        "schema": "elastos.content.storage-market/v1",
        "mode": "not_reported",
        "status": "not_reported",
        "settlement": "not_configured",
        "escrow": "not_configured",
        "quota_enforced": false,
        "admission_policy": default_storage_market_admission_policy_json(),
        "settlement_policy": default_storage_settlement_policy_json(),
    })
}

fn is_default_content_storage_market_json(value: &Value) -> bool {
    value == &default_content_storage_market_json()
}

fn local_repair_graph_json() -> Value {
    json!({
        "schema": "elastos.content.repair-graph/v1",
        "policy": "content_provider_local_backend",
        "requested_kind": "auto",
        "status": "local_backend_only",
        "supported_import_fallbacks": ["object_manifest", "exact_bytes"],
        "refuses_exact_fallback_for_arbitrary_dag": true,
    })
}

fn default_content_repair_graph_json() -> Value {
    json!({
        "schema": "elastos.content.repair-graph/v1",
        "policy": "not_reported",
        "requested_kind": "auto",
        "status": "not_reported",
        "supported_import_fallbacks": ["object_manifest", "exact_bytes"],
        "refuses_exact_fallback_for_arbitrary_dag": true,
    })
}

fn is_default_content_repair_graph_json(value: &Value) -> bool {
    value == &default_content_repair_graph_json()
}

fn local_abuse_controls_json() -> Value {
    json!({
        "schema": CONTENT_ABUSE_CONTROLS_SCHEMA,
        "policy": "local_content_backend",
        "scope": "content-availability",
        "enforced": false,
        "throttled": false,
        "attempted_operations": 0,
        "failed_operations": 0,
    })
}

fn provider_abuse_controls_json() -> Value {
    json!({
        "schema": CONTENT_ABUSE_CONTROLS_SCHEMA,
        "policy": "availability_provider_not_reported",
        "scope": "content-availability",
        "enforced": false,
        "throttled": false,
        "attempted_operations": 0,
        "failed_operations": 0,
    })
}

fn default_content_abuse_controls_json() -> Value {
    provider_abuse_controls_json()
}

#[derive(Debug, Clone, Copy, Default)]
struct ContentAccountingObservation {
    files: Option<u64>,
    bytes: Option<u64>,
}

fn content_accounting_observation_from_publish_request(
    request: &Value,
) -> ContentAccountingObservation {
    match request.get("kind").and_then(|kind| kind.as_str()) {
        Some("file") => ContentAccountingObservation {
            files: Some(1),
            bytes: request.get("data").and_then(decoded_base64_len),
        },
        Some("directory") => content_accounting_observation_from_files(
            request.get("files").unwrap_or(&Value::Array(Vec::new())),
        ),
        _ => ContentAccountingObservation::default(),
    }
}

fn content_accounting_observation_from_files(files: &Value) -> ContentAccountingObservation {
    let Some(files) = files.as_array() else {
        return ContentAccountingObservation::default();
    };
    let mut bytes = 0_u64;
    for file in files {
        let Some(file_bytes) = file.get("data").and_then(decoded_base64_len) else {
            return ContentAccountingObservation {
                files: Some(files.len() as u64),
                bytes: None,
            };
        };
        bytes = bytes.saturating_add(file_bytes);
    }
    ContentAccountingObservation {
        files: Some(files.len() as u64),
        bytes: Some(bytes),
    }
}

fn content_accounting_observation_from_value(accounting: &Value) -> ContentAccountingObservation {
    ContentAccountingObservation {
        files: accounting.get("files").and_then(|value| value.as_u64()),
        bytes: accounting
            .get("content_bytes")
            .and_then(|value| value.as_u64()),
    }
}

fn admission_content_bytes_from_request(request: &Value) -> Option<u64> {
    ["estimated_content_bytes", "incoming_content_bytes"]
        .into_iter()
        .find_map(|field| request.get(field).and_then(|value| value.as_u64()))
        .or_else(|| {
            request
                .get("accounting")
                .and_then(|accounting| accounting.get("content_bytes"))
                .and_then(|value| value.as_u64())
        })
        .or_else(|| {
            request
                .get("local")
                .and_then(|local| local.get("accounting"))
                .and_then(|accounting| accounting.get("content_bytes"))
                .and_then(|value| value.as_u64())
        })
}

fn decoded_base64_len(value: &Value) -> Option<u64> {
    base64::engine::general_purpose::STANDARD
        .decode(value.as_str()?)
        .ok()
        .map(|bytes| bytes.len() as u64)
}

fn content_accounting_json(
    source: &str,
    observation: ContentAccountingObservation,
    replicas: u32,
) -> Value {
    content_accounting_json_with_storage_quota(
        source,
        observation,
        replicas,
        default_storage_quota_json(),
    )
}

fn content_accounting_json_with_storage_quota(
    source: &str,
    observation: ContentAccountingObservation,
    replicas: u32,
    storage_quota: Value,
) -> Value {
    let replica_bytes = observation
        .bytes
        .map(|bytes| bytes.saturating_mul(replicas as u64));
    json!({
        "schema": CONTENT_ACCOUNTING_SCHEMA,
        "policy": "content_provider_local_accounting",
        "scope": "content-availability",
        "source": source,
        "observed": observation.files.is_some() || observation.bytes.is_some(),
        "files": observation.files,
        "content_bytes": observation.bytes,
        "replicas": replicas,
        "replica_bytes_estimate": replica_bytes,
        "storage_quota": storage_quota,
    })
}

fn default_storage_quota_json() -> Value {
    json!({
        "schema": CONTENT_STORAGE_QUOTA_SCHEMA,
        "policy": "observed_not_enforced",
        "scope": "content-availability",
        "enforced": false,
        "status": "observed_not_enforced",
        "reason": "content-provider records local storage accounting; no principal storage quota was requested",
        "federated_quota_ledger_policy": federated_quota_ledger_policy_json(
            "observed_not_enforced",
            "observed_not_enforced",
            true,
            false,
            false,
        ),
    })
}

fn content_storage_accounting_entry_from_receipt(
    receipt: &AvailabilityReceipt,
) -> ContentStorageAccountingEntry {
    let observation = content_accounting_observation_from_value(&receipt.accounting);
    let replica_bytes_estimate = receipt
        .accounting
        .get("replica_bytes_estimate")
        .and_then(|value| value.as_u64())
        .or_else(|| {
            observation
                .bytes
                .map(|bytes| bytes.saturating_mul(receipt.replicas as u64))
        });
    let storage_quota = receipt
        .accounting
        .get("storage_quota")
        .filter(|value| value.is_object())
        .cloned()
        .unwrap_or_else(|| {
            json!({
                "schema": CONTENT_STORAGE_QUOTA_SCHEMA,
                "policy": "not_reported",
                "scope": "content-availability",
                "enforced": false,
                "status": "not_reported",
            })
        });

    ContentStorageAccountingEntry {
        schema: CONTENT_STORAGE_ACCOUNTING_ENTRY_SCHEMA.to_string(),
        cid: receipt.cid.clone(),
        uri: receipt.uri.clone(),
        object_did: receipt.object_did.clone(),
        principal_did: receipt.publisher_did.clone(),
        provider: receipt.provider.clone(),
        policy: receipt.policy.clone(),
        status: receipt.status.clone(),
        source: receipt
            .accounting
            .get("source")
            .and_then(|value| value.as_str())
            .unwrap_or("unknown")
            .to_string(),
        files: observation.files,
        content_bytes: observation.bytes,
        replicas: receipt.replicas,
        replica_bytes_estimate,
        quota: receipt.quota.clone(),
        storage_quota,
        recorded_at: receipt.checked_at,
    }
}

fn default_content_accounting_json() -> Value {
    content_accounting_json("legacy_receipt", ContentAccountingObservation::default(), 0)
}

fn availability_quota_status(quota: &Value) -> String {
    quota
        .get("status")
        .and_then(|value| value.as_str())
        .or_else(|| {
            quota
                .get("policy")
                .and_then(|value| value.as_str())
                .filter(|policy| *policy == "not_enforced")
        })
        .unwrap_or("unknown")
        .to_string()
}

fn repair_worker_json(scheduled: bool) -> Value {
    json!({
        "scheduled": scheduled,
        "status": if scheduled { "needed" } else { "not_scheduled" },
    })
}

fn provider_ok(data: Value) -> Value {
    json!({
        "status": "ok",
        "data": data,
    })
}

fn provider_error(code: &str, message: &str) -> Value {
    json!({
        "status": "error",
        "code": code,
        "message": message,
    })
}

fn validate_import_exact_invocation(request: &Value) -> Result<(), ProviderError> {
    let runtime = runtime_invocation_object(
        request,
        "content import_exact requires Runtime provider invocation metadata",
    )?;
    // A peer's replica push arrives over Carrier; Home's own `get` of a file a
    // contact shared imports locally. No other caller may import.
    let (source, transport) = match runtime.get("source").and_then(|value| value.as_str()) {
        Some(HOME_SHARED_CONTENT_SOURCE) => {
            (HOME_SHARED_CONTENT_SOURCE, "runtime-local-provider-plane")
        }
        _ => ("carrier-availability", "carrier-provider-plane"),
    };
    validate_runtime_invocation_fields(
        runtime,
        "content import_exact",
        &[
            ("schema", "elastos.provider.invocation/v1"),
            ("source", source),
            ("target", "content"),
            ("op", "import_exact"),
            ("transport", transport),
        ],
    )?;
    if !matches!(
        runtime.get("transfer").and_then(|value| value.as_str()),
        Some("json" | "bytes" | "stream")
    ) {
        return Err(ProviderError::Provider(
            "content import_exact transfer must be json, bytes, or stream".into(),
        ));
    }
    Ok(())
}

fn validate_repair_worker_invocation(request: &Value) -> Result<(), ProviderError> {
    let runtime = runtime_invocation_object(
        request,
        "content repair_worker requires Runtime provider invocation metadata",
    )?;
    validate_runtime_invocation_fields(
        runtime,
        "content repair_worker",
        &[
            ("schema", "elastos.provider.invocation/v1"),
            ("source", "content-provider"),
            ("target", "content"),
            ("op", "repair_worker"),
            ("transport", "runtime-local-provider-plane"),
            ("transfer", "json"),
        ],
    )
}

fn runtime_invocation_object<'a>(
    request: &'a Value,
    missing_message: &str,
) -> Result<&'a serde_json::Map<String, Value>, ProviderError> {
    request
        .get("_runtime_invocation")
        .and_then(|value| value.as_object())
        .ok_or_else(|| ProviderError::Provider(missing_message.to_string()))
}

fn validate_runtime_invocation_fields(
    runtime: &serde_json::Map<String, Value>,
    label: &str,
    fields: &[(&str, &str)],
) -> Result<(), ProviderError> {
    for (field, expected) in fields {
        let actual = runtime
            .get(*field)
            .and_then(|value| value.as_str())
            .unwrap_or_default();
        if actual != *expected {
            return Err(ProviderError::Provider(format!(
                "{label} runtime field {field} mismatch: expected {expected}, got {actual}"
            )));
        }
    }
    Ok(())
}

pub(crate) fn import_exact_payload_bytes(request: &Value) -> Result<Vec<u8>, ProviderError> {
    let bytes = if let Some(data) = request.get("data").and_then(|value| value.as_str()) {
        base64::engine::general_purpose::STANDARD
            .decode(data)
            .map_err(|err| {
                ProviderError::Provider(format!("content import_exact data must be base64: {err}"))
            })?
    } else if let Some(stream) = request.get("stream") {
        provider_stream_payload_bytes(stream)?
    } else {
        return Err(ProviderError::Provider(
            "content import_exact requires data or stream".into(),
        ));
    };
    if bytes.len() > IMPORT_EXACT_MAX_BYTES {
        return Err(ProviderError::Provider(format!(
            "content import_exact payload exceeds {} bytes",
            IMPORT_EXACT_MAX_BYTES
        )));
    }
    Ok(bytes)
}

fn provider_stream_payload_bytes(stream: &Value) -> Result<Vec<u8>, ProviderError> {
    elastos_runtime::provider::decode_provider_stream_payload(stream, IMPORT_EXACT_MAX_BYTES)
        .map_err(|err| {
            if err.to_string().contains("payload exceeds") {
                ProviderError::Provider(format!(
                    "content import_exact payload exceeds {IMPORT_EXACT_MAX_BYTES} bytes"
                ))
            } else {
                ProviderError::Provider(format!("content import_exact stream: {err}"))
            }
        })
}

fn parse_availability_provider_response(
    response: &Value,
    requested_policy: &str,
    local: &AvailabilityOutcome,
    requirements: &AvailabilityRequirements,
) -> AvailabilityOutcome {
    if response.get("status").and_then(|status| status.as_str()) == Some("error") {
        let message = response
            .get("message")
            .and_then(|message| message.as_str())
            .unwrap_or("availability provider returned an error")
            .to_string();
        return AvailabilityOutcome::repair_needed(
            "availability-provider",
            requested_policy,
            local.replicas,
            message,
        );
    }

    let data = response.get("data").unwrap_or(response);
    let availability = data.get("availability").unwrap_or(data);
    let provider = availability
        .get("provider")
        .and_then(|value| value.as_str())
        .filter(|value| !value.trim().is_empty())
        .unwrap_or("availability-provider");
    let policy = availability
        .get("policy")
        .and_then(|value| value.as_str())
        .filter(|value| !value.trim().is_empty())
        .unwrap_or(requested_policy);
    let replicas = availability
        .get("replicas")
        .and_then(|value| value.as_u64())
        .and_then(|value| u32::try_from(value).ok())
        .unwrap_or(local.replicas);
    let status = availability
        .get("status")
        .and_then(|value| value.as_str())
        .unwrap_or("");

    match status {
        "network_available" if replicas > 0 => {
            match validate_network_availability_claim(status, replicas, availability, requirements)
            {
                Ok(policy_metadata) => AvailabilityOutcome {
                    provider: provider.to_string(),
                    policy: policy.to_string(),
                    status: status.to_string(),
                    replicas,
                    reason: None,
                    peer_selection: policy_metadata.0,
                    quota: policy_metadata.1,
                    repair_worker: policy_metadata.2,
                    storage_market: policy_metadata.3,
                    repair_graph: policy_metadata.4,
                    abuse_controls: policy_metadata.5,
                },
                Err(reason) => {
                    AvailabilityOutcome::repair_needed(provider, policy, local.replicas, reason)
                }
            }
        }
        "carrier_announced" if replicas > 0 => {
            match validate_network_availability_claim(status, replicas, availability, requirements)
            {
                Ok(policy_metadata) => AvailabilityOutcome {
                    provider: provider.to_string(),
                    policy: policy.to_string(),
                    status: status.to_string(),
                    replicas,
                    reason: availability
                        .get("reason")
                        .and_then(|value| value.as_str())
                        .map(str::to_string),
                    peer_selection: policy_metadata.0,
                    quota: policy_metadata.1,
                    repair_worker: policy_metadata.2,
                    storage_market: policy_metadata.3,
                    repair_graph: policy_metadata.4,
                    abuse_controls: policy_metadata.5,
                },
                Err(reason) => {
                    AvailabilityOutcome::repair_needed(provider, policy, local.replicas, reason)
                }
            }
        }
        "repair_needed" => AvailabilityOutcome::repair_needed(
            provider,
            policy,
            replicas,
            availability
                .get("reason")
                .and_then(|value| value.as_str())
                .unwrap_or("availability provider reported repair_needed")
                .to_string(),
        ),
        "network_available" => AvailabilityOutcome::repair_needed(
            provider,
            policy,
            local.replicas,
            "availability provider reported network_available without replicas".to_string(),
        ),
        "carrier_announced" => AvailabilityOutcome::repair_needed(
            provider,
            policy,
            local.replicas,
            "Carrier availability announcement did not include a local replica".to_string(),
        ),
        _ => AvailabilityOutcome::repair_needed(
            provider,
            policy,
            local.replicas,
            "availability provider returned an unsupported status".to_string(),
        ),
    }
}

fn validate_network_availability_claim(
    status: &str,
    replicas: u32,
    availability: &Value,
    requirements: &AvailabilityRequirements,
) -> Result<(Value, Value, Value, Value, Value, Value), String> {
    if replicas < requirements.min_replicas {
        return Err(format!(
            "availability provider reported {replicas} replicas below required {}",
            requirements.min_replicas
        ));
    }
    if let Some(max_replicas) = requirements.max_replicas {
        if replicas > max_replicas {
            return Err(format!(
                "availability provider reported {replicas} replicas over quota {max_replicas}"
            ));
        }
    }

    let peer_selection = availability
        .get("peer_selection")
        .filter(|value| value.is_object())
        .cloned()
        .ok_or_else(|| "network availability requires peer_selection metadata".to_string())?;
    let quota = availability
        .get("quota")
        .filter(|value| value.is_object())
        .cloned()
        .ok_or_else(|| "network availability requires quota metadata".to_string())?;
    let repair_worker = availability
        .get("repair_worker")
        .filter(|value| value.is_object())
        .cloned()
        .ok_or_else(|| "network availability requires repair_worker metadata".to_string())?;
    let abuse_controls = availability
        .get("abuse_controls")
        .filter(|value| value.is_object())
        .cloned()
        .unwrap_or_else(provider_abuse_controls_json);
    let storage_market = availability
        .get("storage_market")
        .filter(|value| value.is_object())
        .cloned()
        .unwrap_or_else(default_content_storage_market_json);
    let repair_graph = availability
        .get("repair_graph")
        .filter(|value| value.is_object())
        .cloned()
        .unwrap_or_else(default_content_repair_graph_json);

    let peer_selection_mode = peer_selection
        .get("mode")
        .or_else(|| peer_selection.get("strategy"))
        .and_then(|value| value.as_str())
        .filter(|value| !value.trim().is_empty());
    if peer_selection_mode.is_none() {
        return Err("network availability peer_selection requires mode or strategy".to_string());
    }

    let quota_policy = quota
        .get("policy")
        .and_then(|value| value.as_str())
        .filter(|value| !value.trim().is_empty());
    if quota_policy.is_none() {
        return Err("network availability quota requires policy".to_string());
    }
    if let Some(max_replicas) = quota
        .get("max_replicas")
        .and_then(|value| value.as_u64())
        .and_then(|value| u32::try_from(value).ok())
    {
        if replicas > max_replicas {
            return Err(format!(
                "availability provider reported {replicas} replicas above quota max_replicas {max_replicas}"
            ));
        }
    }

    let repair_status = repair_worker
        .get("status")
        .and_then(|value| value.as_str())
        .filter(|value| !value.trim().is_empty());
    if repair_status.is_none() {
        return Err("network availability repair_worker requires status".to_string());
    }

    let live_proof = peer_selection
        .get("live_multi_peer_proof")
        .and_then(|value| value.as_bool())
        .unwrap_or(false);
    if replicas > 1 && !live_proof {
        return Err("multi-peer availability requires live_multi_peer_proof=true".to_string());
    }
    if requirements.require_live_multi_peer_proof && !live_proof {
        return Err("availability requirements demand live_multi_peer_proof=true".to_string());
    }
    if status == "carrier_announced" {
        let topic = peer_selection
            .get("topic")
            .or_else(|| availability.get("topic"))
            .and_then(|value| value.as_str())
            .filter(|value| !value.trim().is_empty());
        if topic.is_none() {
            return Err("Carrier availability announcement requires a topic".to_string());
        }
    }

    Ok((
        peer_selection,
        quota,
        repair_worker,
        storage_market,
        repair_graph,
        abuse_controls,
    ))
}

fn provider_response_cid(response: &Value) -> Result<String, ProviderError> {
    provider_response_ok(response, "content publish")?;
    response
        .get("data")
        .and_then(|data| data.get("cid"))
        .and_then(|cid| cid.as_str())
        .map(str::to_string)
        .ok_or_else(|| ProviderError::Provider("content backend response missing cid".into()))
}

fn content_response_cid(response: &Value) -> anyhow::Result<String> {
    if response.get("status").and_then(|status| status.as_str()) == Some("error") {
        let message = response
            .get("message")
            .and_then(|message| message.as_str())
            .unwrap_or("unknown error");
        anyhow::bail!("content publish failed: {message}");
    }
    response
        .get("data")
        .and_then(|data| data.get("cid"))
        .and_then(|cid| cid.as_str())
        .map(str::to_string)
        .ok_or_else(|| anyhow::anyhow!("No CID in content provider response"))
}

fn provider_response_ok(response: &Value, operation: &str) -> Result<(), ProviderError> {
    if response.get("status").and_then(|status| status.as_str()) == Some("error") {
        let message = response
            .get("message")
            .and_then(|message| message.as_str())
            .unwrap_or("unknown error");
        // A sentence for the person. With words before it, it is said half in
        // English in every other language.
        if message == elastos_common::SHARED_READ_CUT_OFF {
            return Err(ProviderError::Provider(message.into()));
        }
        return Err(ProviderError::Provider(format!(
            "{operation} failed: {message}"
        )));
    }
    Ok(())
}

// Carrier-only Homes have no local IPFS provider. Check Kubo's legacy file
// import profiles used by Content from the received bytes, before returning
// them to the caller. A CID with another codec or import recipe fails closed.
pub(crate) fn verify_carrier_content_cid(cid: &str, bytes: &[u8]) -> Result<bool, ProviderError> {
    verify_carrier_content_cid_reader(cid, bytes)
}

// A multi-chunk CIDv1 file has a DAG-PB root with either leaf layout.
// Check the raw layout during the copy. Kubo still has to return the exact CID.
async fn cid_import_layout(
    cid: &str,
    size: u64,
    mut source: impl tokio::io::AsyncRead + Unpin,
    mut dest: impl tokio::io::AsyncWrite + Unpin,
) -> Result<(u8, bool), ProviderError> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let requested = cid::Cid::try_from(cid)
        .map_err(|err| ProviderError::Provider(format!("invalid content CID: {err}")))?;
    let v1 = requested.version() == cid::Version::V1;
    if !v1 || requested.codec() != 0x70 || size <= UNIXFS_CHUNK_BYTES as u64 {
        tokio::io::copy(&mut source, &mut dest).await?;
        return Ok((u8::from(v1), requested.codec() == 0x55));
    }
    let mut raw = FileCidReducer::new(&requested);
    raw.legacy_enabled = false;
    let mut buffer = vec![0; 32 * 1024];
    loop {
        let n = source.read(&mut buffer).await?;
        if n == 0 {
            return Ok((1, raw.matches(&requested)));
        }
        raw.push(&buffer[..n]);
        dest.write_all(&buffer[..n]).await?;
    }
}

fn verify_carrier_content_cid_base64(cid: &str, data: &str) -> Result<bool, ProviderError> {
    let reader = base64::read::DecoderReader::new(
        data.as_bytes(),
        &base64::engine::general_purpose::STANDARD,
    );
    verify_carrier_content_cid_reader(cid, reader)
}

// The stream digest identifies raw blocks directly, including single blocks
// larger than a UnixFS leaf. Check DAG-PB roots with the existing file reducer.
pub(crate) async fn verified_peer_file(
    cid: &str,
    mut file: tokio::fs::File,
    digest: [u8; 32],
) -> anyhow::Result<Option<tokio::fs::File>> {
    use tokio::io::AsyncSeekExt;
    file.rewind().await?;
    let requested = cid::Cid::try_from(cid)?;
    if requested.codec() == 0x55 {
        return Ok((requested.to_string() == cid
            && requested.hash().code() == 0x12
            && requested.hash().digest() == digest)
            .then_some(file));
    }
    let mut file = file.into_std().await;
    let cid = cid.to_owned();
    tokio::task::spawn_blocking(move || {
        use std::io::Seek;
        let matches = verify_carrier_content_cid_reader(&cid, &mut file)?;
        file.rewind()?;
        Ok(matches.then(|| tokio::fs::File::from_std(file)))
    })
    .await?
}

/// Whether these bytes are the file `cid` names.
pub(crate) fn verify_content_cid(cid: &str, reader: impl Read) -> Result<bool, ProviderError> {
    verify_carrier_content_cid_reader(cid, reader)
}

fn verify_carrier_content_cid_reader(
    cid: &str,
    mut reader: impl Read,
) -> Result<bool, ProviderError> {
    let requested = cid::Cid::try_from(cid)
        .map_err(|err| ProviderError::Provider(format!("invalid content CID: {err}")))?;
    if requested.to_string() != cid {
        return Ok(false);
    }
    if requested.hash().code() != 0x12 || requested.hash().digest().len() != 32 {
        return Ok(false);
    }
    if !matches!(
        (requested.version(), requested.codec()),
        (cid::Version::V1, 0x55) | (cid::Version::V0 | cid::Version::V1, 0x70)
    ) {
        return Ok(false);
    }
    let mut reducer = FileCidReducer::new(&requested);
    feed_file_cid_reader(&mut reducer, &mut reader)?;
    Ok(reducer.matches(&requested))
}

fn feed_file_cid_reader(
    reducer: &mut FileCidReducer,
    reader: &mut impl Read,
) -> Result<u64, ProviderError> {
    let mut buffer = [0u8; 32 * 1024];
    let mut length = 0u64;
    loop {
        let count = reader
            .read(&mut buffer)
            .map_err(|err| ProviderError::Provider(format!("availability data: {err}")))?;
        if count == 0 {
            return Ok(length);
        }
        length = length
            .checked_add(count as u64)
            .ok_or_else(|| ProviderError::Provider("availability data length overflow".into()))?;
        reducer.push(&buffer[..count]);
    }
}

fn verify_carrier_content_cid_stream(cid: &str, stream: &Value) -> Result<bool, ProviderError> {
    let requested = cid::Cid::try_from(cid)
        .map_err(|err| ProviderError::Provider(format!("invalid content CID: {err}")))?;
    let invalid = |detail: &str| ProviderError::Provider(format!("availability stream {detail}"));
    if requested.to_string() != cid
        || requested.hash().code() != 0x12
        || requested.hash().digest().len() != 32
        || !matches!(
            (requested.version(), requested.codec()),
            (cid::Version::V1, 0x55) | (cid::Version::V0 | cid::Version::V1, 0x70)
        )
    {
        return Ok(false);
    }
    if stream.get("schema").and_then(Value::as_str) != Some("elastos.provider.stream/v1")
        || stream.get("encoding").and_then(Value::as_str) != Some("base64-chunks")
        || stream.get("completed").and_then(Value::as_bool) != Some(true)
    {
        return Err(invalid("has invalid header"));
    }
    let chunks = stream
        .get("chunks")
        .and_then(Value::as_array)
        .ok_or_else(|| invalid("requires chunks"))?;
    let mut reducer = FileCidReducer::new(&requested);
    let mut offset = 0u64;
    for (index, chunk) in chunks.iter().enumerate() {
        if chunk.get("index").and_then(Value::as_u64) != Some(index as u64)
            || chunk.get("offset").and_then(Value::as_u64) != Some(offset)
        {
            return Err(invalid("chunk index or offset mismatch"));
        }
        let data = chunk
            .get("data")
            .and_then(Value::as_str)
            .ok_or_else(|| invalid("chunk requires base64 data"))?;
        let mut reader = base64::read::DecoderReader::new(
            data.as_bytes(),
            &base64::engine::general_purpose::STANDARD,
        );
        let length = feed_file_cid_reader(&mut reducer, &mut reader)?;
        if chunk
            .get("length")
            .and_then(Value::as_u64)
            .is_some_and(|v| v != length)
        {
            return Err(invalid("chunk length mismatch"));
        }
        offset = offset
            .checked_add(length)
            .ok_or_else(|| invalid("length overflow"))?;
    }
    if stream
        .get("total_bytes")
        .and_then(Value::as_u64)
        .is_some_and(|v| v != offset)
    {
        return Err(invalid("total length mismatch"));
    }
    Ok(reducer.matches(&requested))
}

mod file_cids;
pub(crate) use file_cids::*;

async fn verify_exact_content_cid_with_filename(
    registry: &ProviderRegistry,
    cid: &str,
    bytes: &[u8],
    filename: &str,
) -> Result<bool, ProviderError> {
    if bytes.len() > IMPORT_EXACT_MAX_BYTES {
        return Err(ProviderError::Provider(
            "content exceeds exact-CID read limit".into(),
        ));
    }
    let (cid_version, raw_leaves) =
        cid_import_layout(cid, bytes.len() as u64, bytes, tokio::io::sink()).await?;
    let response = registry
        .invoke_provider(ProviderInvocation {
            source: "content-provider".into(),
            target: "ipfs".into(),
            op: "add_bytes".into(),
            request: json!({
                "op": "add_bytes",
                "data": base64::engine::general_purpose::STANDARD.encode(bytes),
                "filename": filename,
                "pin": false,
                "cid_version": cid_version,
                "raw_leaves": raw_leaves,
            }),
            transfer: ProviderTransfer::Bytes,
            range: None,
            progress: None,
            transport: ProviderInvocationTransport::Local,
        })
        .await?;
    provider_response_ok(&response, "content exact-CID check")?;
    Ok(provider_response_cid(&response)? == cid)
}

fn provider_response_data(response: &Value, provider_name: &str) -> Result<String, ProviderError> {
    response
        .get("data")
        .and_then(|data| data.get("data"))
        .and_then(|data| data.as_str())
        .map(str::to_string)
        .ok_or_else(|| {
            ProviderError::Provider(format!("{provider_name} response missing base64 data"))
        })
}

fn provider_response_stream(response: &Value, provider_name: &str) -> Result<Value, ProviderError> {
    response
        .get("data")
        .and_then(|data| data.get("stream"))
        .cloned()
        .ok_or_else(|| {
            ProviderError::Provider(format!("{provider_name} response missing stream payload"))
        })
}

fn provider_response_payload(
    response: &Value,
    provider_name: &str,
    transfer: &ContentFetchTransfer,
) -> Result<ContentFetchPayload, ProviderError> {
    match transfer.transfer {
        ProviderTransfer::Stream => Ok(ContentFetchPayload::Stream(provider_response_stream(
            response,
            provider_name,
        )?)),
        _ => Ok(ContentFetchPayload::Bytes(provider_response_data(
            response,
            provider_name,
        )?)),
    }
}

fn provider_response_payload_owned(
    response: &mut Value,
    provider_name: &str,
    transfer: &ContentFetchTransfer,
) -> Result<ContentFetchPayload, ProviderError> {
    let field = match transfer.transfer {
        ProviderTransfer::Stream => "stream",
        _ => "data",
    };
    let value = response
        .get_mut("data")
        .and_then(Value::as_object_mut)
        .and_then(|data| data.remove(field))
        .ok_or_else(|| {
            ProviderError::Provider(format!("{provider_name} response missing {field} payload"))
        })?;
    match transfer.transfer {
        ProviderTransfer::Stream => Ok(ContentFetchPayload::Stream(value)),
        _ => match value {
            Value::String(data) => Ok(ContentFetchPayload::Bytes(data)),
            _ => Err(ProviderError::Provider(format!(
                "{provider_name} response {field} is not a string"
            ))),
        },
    }
}

fn provider_transfer_value(response: &Value) -> Option<Value> {
    response.get("_runtime_transfer").cloned()
}

/// A holder answering a bounded read returns base64 bytes whose length is the
/// requested range exactly, or one to `max_bytes` for complete metadata.
fn check_bounded_availability_payload(
    response: &Value,
    transfer: &ContentFetchTransfer,
) -> Result<(), ProviderError> {
    let invalid =
        |detail: &str| ProviderError::Provider(format!("bounded availability payload {detail}"));
    let expected = match (transfer.range, transfer.max_bytes) {
        (Some(range), None) => range
            .end
            .and_then(|end| end.checked_sub(range.start))
            .and_then(|size| size.checked_add(1))
            .ok_or_else(|| invalid("requires a closed range"))?,
        (None, Some(max_bytes)) => max_bytes,
        _ => return Err(invalid("requires a range or a metadata bound")),
    };
    // Runtime normalized a stream transfer from the decoded bytes already;
    // a bytes transfer still carries the holder's base64 payload.
    let length = if let Some(stream) = response.pointer("/data/stream") {
        stream
            .get("total_bytes")
            .and_then(Value::as_u64)
            .ok_or_else(|| invalid("stream lacks total_bytes"))?
    } else {
        let encoded = response
            .pointer("/data/data")
            .and_then(Value::as_str)
            .ok_or_else(|| invalid("must be base64 data or a stream"))?;
        if encoded.len() as u64 > expected.div_ceil(3) * 4 {
            return Err(invalid("exceeds the requested bound"));
        }
        base64::engine::general_purpose::STANDARD
            .decode(encoded)
            .map_err(|_| invalid("is not valid base64"))?
            .len() as u64
    };
    let accepted = if transfer.range.is_some() {
        length == expected
    } else {
        (1..=expected).contains(&length)
    };
    if !accepted {
        return Err(invalid("length does not match the requested bound"));
    }
    Ok(())
}

fn is_valid_cid(value: &str) -> bool {
    cid::Cid::try_from(value).is_ok()
}

fn validate_content_path(path: &str) -> Result<(), String> {
    if path.is_empty() {
        return Ok(());
    }
    if path.starts_with('/') || path.starts_with('\\') {
        return Err("content fetch path must be relative".to_string());
    }
    if path.contains('\\') || path.contains('\0') {
        return Err("content fetch path contains invalid characters".to_string());
    }
    for segment in path.split('/') {
        if segment.is_empty() || segment == "." || segment == ".." {
            return Err("content fetch path contains an invalid segment".to_string());
        }
    }
    Ok(())
}

/// Hashing a share can take much longer than starting or stopping Home.
/// Dropping the receiver tells the blocking worker to stop between reads.
async fn complete_local_object_dirs(data_dir: &Path) -> Result<Vec<PathBuf>, ProviderError> {
    let data_dir = data_dir.to_owned();
    let (send, receive) = tokio::sync::oneshot::channel();
    tokio::task::spawn_blocking(move || {
        let result = scan_local_object_dirs(&data_dir, &|| send.is_closed());
        let _ = send.send(result);
    });
    receive
        .await
        .map_err(|_| ProviderError::Provider(say!("server.share_scan_stopped").into()))?
        .map_err(ProviderError::Io)
}

fn scan_local_object_dirs(
    data_dir: &Path,
    cancelled: &dyn Fn() -> bool,
) -> std::io::Result<Vec<PathBuf>> {
    let mut found = Vec::new();
    walk_local_object_dirs(data_dir, 0, &mut found, cancelled)?;
    if let Some(owner) = managed_home_owner_data_dir() {
        if owner != data_dir {
            walk_local_object_dirs(&owner, 0, &mut found, cancelled)?;
        }
    }
    Ok(found)
}

fn managed_home_owner_data_dir() -> Option<PathBuf> {
    if let Ok(raw) = std::env::var("ELASTOS_MANAGED_GATEWAY_OWNER") {
        if let Ok(value) = serde_json::from_str::<Value>(&raw) {
            if let Some(dir) = value.get("data_dir").and_then(|v| v.as_str()) {
                let path = PathBuf::from(dir);
                if path.is_absolute() && path.is_dir() {
                    return Some(path);
                }
            }
        }
    }
    std::env::var("ELASTOS_HOME_LAUNCH_TRUSTED_AUTH_DATA_DIR")
        .ok()
        .map(PathBuf::from)
        .filter(|path| path.is_absolute() && path.is_dir())
}

fn walk_local_object_dirs(
    dir: &Path,
    depth: usize,
    found: &mut Vec<PathBuf>,
    cancelled: &dyn Fn() -> bool,
) -> std::io::Result<()> {
    if found.len() >= MAX_LOCAL_OBJECT_DIRS || depth > MAX_LOCAL_OBJECT_WALK_DEPTH {
        return Ok(());
    }
    // Only a failed root listing stops the scan. Children can disappear mid-walk.
    let skipped = |error: std::io::Error| {
        if error.kind() != std::io::ErrorKind::NotFound {
            tracing::warn!(dir = %dir.display(), %error, "content: share scan skipped an entry");
        }
    };
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if depth == 0 => return Err(error),
        Err(error) => {
            skipped(error);
            return Ok(());
        }
    };
    for entry in entries {
        if cancelled() || found.len() >= MAX_LOCAL_OBJECT_DIRS {
            return Ok(());
        }
        let entry = match entry.and_then(|entry| entry.file_type().map(|kind| (entry, kind))) {
            Ok((entry, kind)) if kind.is_dir() => entry,
            Ok((entry, kind)) if kind.is_symlink() => {
                tracing::warn!(path = %entry.path().display(), "content: share scan skipped a symbolic link");
                continue;
            }
            Ok(_) => continue,
            Err(error) => {
                skipped(error);
                continue;
            }
        };
        let path = entry.path();
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if LOCAL_OBJECT_WALK_SKIP
            .iter()
            .any(|skip| *skip == name.as_ref())
        {
            continue;
        }
        if crate::setup::is_installer_folder(&path, &name) {
            continue;
        }
        if path.join(OBJECT_MANIFEST_PATH).is_file() {
            if local_object_dir_is_complete(&path, cancelled) {
                found.push(path);
            }
            continue;
        }
        walk_local_object_dirs(&path, depth + 1, found, cancelled)?;
    }
    Ok(())
}

/// Imports the local object `dir` unpinned and answers its CID. The provider
/// streams the files from disk into Kubo; Runtime sends only their paths and
/// recorded sizes, whatever the object's size.
async fn import_local_object_dir(
    registry: &ProviderRegistry,
    data_dir: &Path,
    dir: &Path,
) -> Result<String, ProviderError> {
    let files = local_object_dir_files(dir)?;
    let handed = hand_over_object(data_dir, dir, &files).await?;
    registry.add_local_ipfs_object(&handed.path, &files).await
}

/// Writes one complete local object holding a single file.
#[cfg(test)]
pub(crate) fn write_object_for_test(dir: &Path, name: &str, bytes: &[u8]) {
    std::fs::write(dir.join(name), bytes).unwrap();
    let file = ContentObjectFile {
        path: name.into(),
        sha256: hex::encode(sha2::Sha256::digest(bytes)),
        size: bytes.len() as u64,
    };
    let manifest = manifest_from_files(vec![file], "document".into(), None, None, Vec::new());
    let manifest = serde_json::to_vec(&manifest).unwrap();
    std::fs::write(dir.join(OBJECT_MANIFEST_PATH), manifest).unwrap();
}

/// Puts copies of an object's files where ipfs-provider may read them.
async fn hand_over_object(
    data_dir: &Path,
    dir: &Path,
    files: &[(String, u64)],
) -> Result<crate::ipfs_exchange::Exchange, ProviderError> {
    let names: Vec<String> = files.iter().map(|(name, _)| name.clone()).collect();
    let (data_dir, dir) = (data_dir.to_owned(), dir.to_owned());
    tokio::task::spawn_blocking(move || {
        crate::ipfs_exchange::hand_over(&data_dir, &dir, &names).map_err(ProviderError::Io)
    })
    .await
    .map_err(|_| ProviderError::Provider("content hand-over failed".into()))?
}

/// MEMBER-COPIES: imports the object a member staged in `dir` from its pool's
/// owner, unpinned, and answers its CID; `None` when a file is missing or
/// differs from the folder's manifest. The caller compares the CID.
pub(crate) async fn import_complete_local_object(
    registry: &ProviderRegistry,
    data_dir: &Path,
    dir: &Path,
) -> Result<Option<String>, ProviderError> {
    if !local_object_dir_is_complete(dir, &|| false) {
        return Ok(None);
    }
    import_local_object_dir(registry, data_dir, dir)
        .await
        .map(Some)
}

fn local_object_dir_is_complete(dir: &Path, cancelled: &dyn Fn() -> bool) -> bool {
    let Some((_, manifest)) = local_object_manifest(dir) else {
        return false;
    };
    manifest.files.iter().all(|file| {
        validate_content_path(&file.path).is_ok()
            && local_object_file_sha256(&dir.join(&file.path), file.size, cancelled).as_deref()
                == Some(file.sha256.as_str())
    })
}

fn local_object_manifest(dir: &Path) -> Option<(u64, ContentObjectManifest)> {
    let mut bytes = Vec::new();
    open_local_object_file(&dir.join(OBJECT_MANIFEST_PATH))?
        .take(MAX_LOCAL_OBJECT_MANIFEST_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    let manifest: ContentObjectManifest = serde_json::from_slice(&bytes).ok()?;
    (bytes.len() as u64 <= MAX_LOCAL_OBJECT_MANIFEST_BYTES
        && manifest.schema == OBJECT_MANIFEST_SCHEMA
        && !manifest.files.is_empty())
    .then_some((bytes.len() as u64, manifest))
}

/// A pipe can wait for a writer even before the first read. Check the
/// opened handle so a change between the directory walk and open is safe.
fn open_local_object_file(path: &Path) -> Option<std::fs::File> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(&mut options, libc::O_NONBLOCK);
    let file = options.open(path).ok()?;
    file.metadata().ok()?.is_file().then_some(file)
}

/// Streams a file that must be exactly `size` bytes through SHA-256.
fn local_object_file_sha256(
    path: &Path,
    size: u64,
    cancelled: &dyn Fn() -> bool,
) -> Option<String> {
    let mut file = open_local_object_file(path)?.take(size.checked_add(1)?);
    let mut digest = sha2::Sha256::new();
    let mut buffer = [0; 64 * 1024];
    let mut read = 0;
    while !cancelled() {
        match file.read(&mut buffer) {
            Ok(0) => return (read == size).then(|| format!("{:x}", digest.finalize())),
            Ok(n) => {
                digest.update(&buffer[..n]);
                read += n as u64;
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return None,
        }
    }
    None
}

/// Paths and recorded sizes of a local object, manifest last, as the original
/// directory import sent them.
fn local_object_dir_files(dir: &Path) -> Result<Vec<(String, u64)>, ProviderError> {
    let (manifest_bytes, manifest) = local_object_manifest(dir).ok_or_else(|| {
        ProviderError::Provider("content local object manifest is invalid".into())
    })?;
    let mut files = Vec::with_capacity(manifest.files.len().saturating_add(1));
    for file in manifest.files {
        if validate_content_path(&file.path).is_err() {
            return Err(ProviderError::Provider(format!(
                "content local object path {} is invalid",
                file.path
            )));
        }
        files.push((file.path, file.size));
    }
    files.push((OBJECT_MANIFEST_PATH.to_string(), manifest_bytes));
    Ok(files)
}

fn with_directory_object_manifest(
    files: Value,
    kind: &str,
    object_did: Option<&str>,
    publisher_did: Option<&str>,
    links: Option<&Value>,
) -> Result<Value, ProviderError> {
    let mut files = files
        .as_array()
        .cloned()
        .ok_or_else(|| ProviderError::Provider("files must be an array".into()))?;
    let manifest = directory_object_manifest(&files, kind, object_did, publisher_did, links)?;
    let manifest_bytes = serde_json::to_vec_pretty(&manifest).map_err(|err| {
        ProviderError::Provider(format!("content object manifest encode failed: {err}"))
    })?;
    files.push(json!({
        "path": OBJECT_MANIFEST_PATH,
        "data": base64::engine::general_purpose::STANDARD.encode(manifest_bytes),
    }));
    sort_directory_entries(&mut files)?;
    Ok(Value::Array(files))
}

/// The CID `elastos capsule publish` prints for a component folder.
///
/// Publication collects the folder's files and adds `_elastos_object.json`.
/// The folder on disk is unchanged. The manifest is added in memory, so it
/// does not consume a staging entry.
#[cfg(test)]
pub(crate) fn component_publication_cid(
    folder: &Path,
) -> Result<elastos_bundle_identity::LabCid, String> {
    let bundle = crate::stage_cmd::staged_bundle(folder).map_err(|error| error.to_string())?;
    if bundle.entry(OBJECT_MANIFEST_PATH).is_some() {
        return Err(format!(
            "{OBJECT_MANIFEST_PATH} is reserved for the content object manifest"
        ));
    }
    publication_cid(&bundle).map_err(|error| error.to_string())
}

pub(crate) fn publication_cid(
    bundle: &elastos_bundle_identity::CheckedBundle,
) -> Result<elastos_bundle_identity::LabCid, crate::bundle_admission::BundleRefusal> {
    use crate::bundle_admission::walk_refusal;
    let bytes = publication_manifest_bytes(bundle)?;
    bundle
        .cid_replacing(OBJECT_MANIFEST_PATH, Some((OBJECT_MANIFEST_PATH, &bytes)))
        .map_err(walk_refusal)
}

/// The pretty-printed `_elastos_object.json` bytes `elastos publish` stores
/// for `bundle`. The folder on disk is not read and not changed.
pub(crate) fn publication_manifest_bytes(
    bundle: &elastos_bundle_identity::CheckedBundle,
) -> Result<Vec<u8>, crate::bundle_admission::BundleRefusal> {
    use crate::bundle_admission::BundleRefusal;
    let mut files = Vec::new();
    for entry in bundle.entries() {
        if entry.path == OBJECT_MANIFEST_PATH {
            continue;
        }
        validate_content_path(&entry.path).map_err(BundleRefusal::ManifestInvalid)?;
        files.push(ContentObjectFile {
            path: entry.path.clone(),
            sha256: format!("{:x}", sha2::Sha256::digest(&entry.content)),
            size: entry.content.len() as u64,
        });
    }
    let manifest = manifest_from_files(files, "capsule".to_string(), None, None, Vec::new());
    let bytes = serde_json::to_vec_pretty(&manifest).map_err(|error| {
        BundleRefusal::ManifestInvalid(format!("content object manifest encode failed: {error}"))
    })?;
    if bytes.len() as u64 > MAX_LOCAL_OBJECT_MANIFEST_BYTES {
        return Err(BundleRefusal::ManifestInvalid(
            "content object manifest exceeds its bound".into(),
        ));
    }
    Ok(bytes)
}

fn directory_object_manifest(
    files: &[Value],
    kind: &str,
    object_did: Option<&str>,
    publisher_did: Option<&str>,
    links: Option<&Value>,
) -> Result<ContentObjectManifest, ProviderError> {
    let kind = validate_content_object_kind(kind)?;
    let links = parse_content_object_links(links)?;
    let mut seen_paths = BTreeSet::new();
    let mut object_files = Vec::with_capacity(files.len());
    for file in files {
        let path = file
            .get("path")
            .and_then(|path| path.as_str())
            .filter(|path| !path.trim().is_empty())
            .ok_or_else(|| {
                ProviderError::Provider("directory publish file is missing path".into())
            })?;
        if path == OBJECT_MANIFEST_PATH {
            return Err(ProviderError::Provider(format!(
                "{OBJECT_MANIFEST_PATH} is reserved for the content object manifest"
            )));
        }
        validate_content_path(path).map_err(ProviderError::Provider)?;
        if !seen_paths.insert(path.to_string()) {
            return Err(ProviderError::Provider(format!(
                "duplicate directory publish path: {path}"
            )));
        }
        let data = file
            .get("data")
            .and_then(|data| data.as_str())
            .ok_or_else(|| {
                ProviderError::Provider(format!(
                    "directory publish file {path} is missing base64 data"
                ))
            })?;
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(data)
            .map_err(|err| {
                ProviderError::Provider(format!(
                    "directory publish file {path} has invalid base64 data: {err}"
                ))
            })?;
        object_files.push(ContentObjectFile {
            path: path.to_string(),
            sha256: format!("{:x}", sha2::Sha256::digest(&bytes)),
            size: bytes.len() as u64,
        });
    }
    Ok(manifest_from_files(
        object_files,
        kind,
        object_did.map(str::to_owned),
        publisher_did.map(str::to_owned),
        links,
    ))
}

struct StagedContentPublish {
    root: PathBuf,
    files: Vec<(String, u64)>,
    accounting: ContentAccountingObservation,
}

impl Drop for StagedContentPublish {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(self.root.join(OBJECT_MANIFEST_PATH));
    }
}

fn stage_content_publish(
    root: PathBuf,
    object_did: Option<String>,
    publisher_did: Option<String>,
) -> Result<StagedContentPublish, ProviderError> {
    fn failed() -> ProviderError {
        ProviderError::Provider("protected publication staging is invalid".into())
    }

    // The sealer exclusively owns this spool. Still refuse symbolic links
    // and special files before reading, and bound the metadata retained here.
    if !root.symlink_metadata().map_err(|_| failed())?.is_dir() {
        return Err(failed());
    }
    let mut entries = vec![root.clone()];
    let mut files = Vec::new();
    let mut bytes = 0_u64;
    let mut visited = 0;
    while let Some(dir) = entries.pop() {
        for entry in std::fs::read_dir(dir).map_err(|_| failed())? {
            visited += 1;
            if visited >= 4096 {
                return Err(failed());
            }
            let entry = entry.map_err(|_| failed())?;
            let file_type = entry.file_type().map_err(|_| failed())?;
            let absolute = entry.path();
            let path = absolute
                .strip_prefix(&root)
                .ok()
                .and_then(Path::to_str)
                .filter(|path| *path != OBJECT_MANIFEST_PATH && validate_content_path(path).is_ok())
                .ok_or_else(failed)?;
            if file_type.is_dir() {
                entries.push(absolute);
            } else if file_type.is_file() {
                let size = entry.metadata().map_err(|_| failed())?.len();
                bytes = bytes.checked_add(size).ok_or_else(failed)?;
                let sha256 =
                    local_object_file_sha256(&absolute, size, &|| false).ok_or_else(failed)?;
                files.push(ContentObjectFile {
                    path: path.to_owned(),
                    sha256,
                    size,
                });
            } else {
                return Err(failed());
            }
        }
    }
    if files.is_empty() {
        return Err(failed());
    }
    let manifest = manifest_from_files(
        files,
        "protected-content".into(),
        object_did,
        publisher_did,
        Vec::new(),
    );
    let encoded = serde_json::to_vec(&manifest).map_err(|_| failed())?;
    if encoded.len() as u64 > MAX_LOCAL_OBJECT_MANIFEST_BYTES {
        return Err(failed());
    }
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(root.join(OBJECT_MANIFEST_PATH))
        .map_err(|_| failed())?;
    let accounting = ContentAccountingObservation {
        files: Some(manifest.files.len() as u64),
        bytes: Some(bytes),
    };
    let mut staged = StagedContentPublish {
        root,
        files: manifest
            .files
            .into_iter()
            .map(|file| (file.path, file.size))
            .collect(),
        accounting,
    };
    file.write_all(&encoded).map_err(|_| failed())?;
    staged
        .files
        .push((OBJECT_MANIFEST_PATH.into(), encoded.len() as u64));
    // Match the part order of the existing JSON directory publish.
    staged.files.sort_by(|left, right| left.0.cmp(&right.0));
    Ok(staged)
}

fn manifest_from_files(
    mut object_files: Vec<ContentObjectFile>,
    kind: String,
    object_did: Option<String>,
    publisher_did: Option<String>,
    links: Vec<ContentObjectLink>,
) -> ContentObjectManifest {
    object_files.sort_by(|a, b| a.path.cmp(&b.path));

    let mut hasher = sha2::Sha256::new();
    for file in &object_files {
        hasher.update(file.path.as_bytes());
        hasher.update(b"\0");
        hasher.update(file.sha256.as_bytes());
        hasher.update(b"\0");
        hasher.update(file.size.to_string().as_bytes());
        hasher.update(b"\0");
    }

    ContentObjectManifest {
        schema: OBJECT_MANIFEST_SCHEMA.to_string(),
        kind,
        content_digest: format!("sha256:{:x}", hasher.finalize()),
        files: object_files,
        links,
        object_did,
        publisher_did,
    }
}

fn validate_content_object_kind(kind: &str) -> Result<String, ProviderError> {
    match kind {
        "capsule"
        | "directory"
        | "document"
        | "protected-content"
        | "protected-content-listing"
        | "release"
        | "share"
        | "site" => Ok(kind.to_string()),
        _ => Err(ProviderError::Provider(format!(
            "unsupported content object kind: {kind}"
        ))),
    }
}

fn parse_content_object_links(
    links: Option<&Value>,
) -> Result<Vec<ContentObjectLink>, ProviderError> {
    let Some(links) = links else {
        return Ok(Vec::new());
    };
    let links = links
        .as_array()
        .ok_or_else(|| ProviderError::Provider("content object links must be an array".into()))?;
    let mut parsed = Vec::with_capacity(links.len());
    let mut seen = BTreeSet::new();
    for link in links {
        let rel = link
            .get("rel")
            .and_then(|rel| rel.as_str())
            .filter(|rel| !rel.trim().is_empty())
            .ok_or_else(|| ProviderError::Provider("content object link is missing rel".into()))?;
        validate_content_object_link_rel(rel)?;
        let cid = link
            .get("cid")
            .and_then(|cid| cid.as_str())
            .filter(|cid| !cid.trim().is_empty())
            .ok_or_else(|| ProviderError::Provider("content object link is missing cid".into()))?;
        cid::Cid::try_from(cid).map_err(|err| {
            ProviderError::Provider(format!("invalid content object link cid: {err}"))
        })?;
        if !seen.insert((rel.to_string(), cid.to_string())) {
            return Err(ProviderError::Provider(format!(
                "duplicate content object link: {rel} {cid}"
            )));
        }
        parsed.push(ContentObjectLink {
            rel: rel.to_string(),
            cid: cid.to_string(),
        });
    }
    parsed.sort_by(|a, b| a.rel.cmp(&b.rel).then_with(|| a.cid.cmp(&b.cid)));
    Ok(parsed)
}

fn validate_content_object_link_rel(rel: &str) -> Result<(), ProviderError> {
    if rel.len() > 64 {
        return Err(ProviderError::Provider(
            "content object link rel is too long".into(),
        ));
    }
    if !rel.bytes().all(|b| {
        b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_' || b == b'.'
    }) {
        return Err(ProviderError::Provider(
            "content object link rel must use lowercase ASCII, digits, '-', '_', or '.'".into(),
        ));
    }
    Ok(())
}

fn sort_directory_entries(files: &mut [Value]) -> Result<(), ProviderError> {
    for file in files.iter() {
        file.get("path")
            .and_then(|path| path.as_str())
            .filter(|path| !path.trim().is_empty())
            .ok_or_else(|| {
                ProviderError::Provider("directory publish file is missing path".into())
            })?;
    }
    files.sort_by(|a, b| {
        let a = a.get("path").and_then(|path| path.as_str()).unwrap_or("");
        let b = b.get("path").and_then(|path| path.as_str()).unwrap_or("");
        a.cmp(b)
    });
    Ok(())
}

async fn materialize_data_capsule(
    registry: &ProviderRegistry,
    cid: &str,
    manifest: &elastos_common::CapsuleManifest,
    manifest_bytes: &[u8],
    capsule_dir: &Path,
) -> anyhow::Result<()> {
    let object_manifest_bytes =
        fetch_bytes_via_provider(registry, cid, Some(OBJECT_MANIFEST_PATH))
            .await
            .map_err(|err| {
                anyhow::anyhow!(
                    "published data capsule {cid} is missing {OBJECT_MANIFEST_PATH}; republish it through content availability: {err}"
                )
            })?;
    write_published_files(
        registry,
        cid,
        manifest,
        manifest_bytes,
        capsule_dir,
        &object_manifest_bytes,
    )
    .await
}

/// A component published through content availability lists every file in
/// `_elastos_object.json`. Fetch and check that list. A component with no
/// object manifest keeps the entrypoint-only materialization.
async fn materialize_component_capsule(
    registry: &ProviderRegistry,
    cid: &str,
    manifest: &elastos_common::CapsuleManifest,
    manifest_bytes: &[u8],
    capsule_dir: &Path,
) -> anyhow::Result<()> {
    let listed = match fetch_bytes_via_provider(registry, cid, Some(OBJECT_MANIFEST_PATH)).await {
        Ok(bytes) => Some(parse_content_object_manifest(cid, &bytes).map(|_| bytes)?),
        Err(error) if error.to_string().contains("resource not found:") => None,
        Err(error) => return Err(error),
    };
    if let Some(object_manifest_bytes) = listed {
        return write_published_files(
            registry,
            cid,
            manifest,
            manifest_bytes,
            capsule_dir,
            &object_manifest_bytes,
        )
        .await;
    }
    let entrypoint_bytes =
        fetch_bytes_via_provider(registry, cid, Some(&manifest.entrypoint)).await?;
    write_materialized_file(capsule_dir, &manifest.entrypoint, &entrypoint_bytes).await
}

async fn write_published_files(
    registry: &ProviderRegistry,
    cid: &str,
    manifest: &elastos_common::CapsuleManifest,
    manifest_bytes: &[u8],
    capsule_dir: &Path,
    object_manifest_bytes: &[u8],
) -> anyhow::Result<()> {
    let object_manifest = parse_content_object_manifest(cid, object_manifest_bytes)?;
    write_materialized_file(capsule_dir, OBJECT_MANIFEST_PATH, object_manifest_bytes).await?;

    let mut saw_capsule_manifest = false;
    for file in &object_manifest.files {
        validate_content_path(&file.path).map_err(|err| anyhow::anyhow!("{err}"))?;
        if file.path == OBJECT_MANIFEST_PATH {
            anyhow::bail!("{OBJECT_MANIFEST_PATH} cannot appear inside its own file list");
        }

        let bytes = if file.path == "capsule.json" {
            saw_capsule_manifest = true;
            manifest_bytes.to_vec()
        } else {
            fetch_bytes_via_provider(registry, cid, Some(&file.path)).await?
        };
        verify_content_object_file(cid, file, &bytes)?;
        write_materialized_file(capsule_dir, &file.path, &bytes).await?;
    }

    if !saw_capsule_manifest {
        let label = if manifest.capsule_type == elastos_common::CapsuleType::Data {
            "published data capsule"
        } else {
            "published component"
        };
        anyhow::bail!("{label} {cid} object manifest is missing capsule.json");
    }

    let entrypoint_path = capsule_dir.join(&manifest.entrypoint);
    if !entrypoint_path.is_file() {
        if manifest.capsule_type == elastos_common::CapsuleType::Data {
            anyhow::bail!(
                "Data capsule entrypoint '{}' missing after content materialization from CID {}",
                manifest.entrypoint,
                cid
            );
        }
        anyhow::bail!(
            "Component entrypoint '{}' missing after content materialization from CID {}",
            manifest.entrypoint,
            cid
        );
    }

    Ok(())
}

pub fn verify_content_object_file(
    cid: &str,
    file: &ContentObjectFile,
    bytes: &[u8],
) -> anyhow::Result<()> {
    if file.size != bytes.len() as u64 {
        anyhow::bail!(
            "content object file size mismatch for {}/{}: expected {}, got {}",
            cid,
            file.path,
            file.size,
            bytes.len()
        );
    }
    let actual_hash = format!("{:x}", sha2::Sha256::digest(bytes));
    if file.sha256 != actual_hash {
        anyhow::bail!(
            "content object file hash mismatch for {}/{}",
            cid,
            file.path
        );
    }
    Ok(())
}

async fn write_materialized_file(base: &Path, rel_path: &str, bytes: &[u8]) -> anyhow::Result<()> {
    validate_content_path(rel_path).map_err(|err| anyhow::anyhow!("{err}"))?;
    let path = base.join(rel_path);
    if let Some(parent) = path.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    tokio::fs::write(path, bytes).await?;
    Ok(())
}

#[path = "content_jsonl.rs"]
mod jsonl;
use jsonl::append_jsonl;
#[cfg(test)]
use jsonl::append_whole_line;
pub use jsonl::mend_content_lists;

fn verify_signed_receipt(receipt: &SignedAvailabilityReceipt) -> Result<(), ProviderError> {
    let envelope = serde_json::to_vec(receipt)
        .map_err(|err| ProviderError::Provider(format!("content receipt encode failed: {err}")))?;
    crate::crypto::verify_signed_json_envelope_against_dids(
        &envelope,
        AVAILABILITY_RECEIPT_DOMAIN,
        std::slice::from_ref(&receipt.signer_did),
    )
    .map_err(|err| {
        ProviderError::Provider(format!("content receipt verification failed: {err}"))
    })?;
    Ok(())
}

fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use tokio::sync::Mutex;

    const TEST_CID: &str = "bafybeigdyrzt5sfp7udm7hu76uh7y26nf3efuylqabf3oclgtqy55fbzdi";

    /// A capped prefix read must tell the local backend the limit, so a large
    /// file is not decoded whole before the range is sliced.
    #[tokio::test]
    async fn a_capped_content_read_asks_the_local_backend_for_the_limit() {
        let (_data_dir, registry, ipfs, _content) = registry_with_content_and_ipfs().await;
        ipfs.cat_files
            .lock()
            .await
            .insert(String::new(), b"hello capped content".to_vec());
        let bytes = fetch_bytes_via_provider_capped(&registry, TEST_CID, None, 5)
            .await
            .unwrap();
        assert_eq!(bytes, b"hello ");
        let cat = ipfs
            .requests
            .lock()
            .await
            .iter()
            .find(|request| request["op"] == "cat")
            .cloned()
            .expect("local cat");
        assert_eq!(
            cat["whole_max_bytes"], 6,
            "the backend must see the prefix limit: {cat}"
        );
    }

    #[tokio::test]
    async fn capped_prefix_requires_a_boolean_before_fetch() {
        let (_dir, _registry, ipfs, content) = registry_with_content_and_ipfs().await;
        for flag in [json!("true"), json!(1), Value::Null, json!([]), json!({})] {
            let reply = content
                .send_raw(&json!({
                    "op":"fetch", "cid":TEST_CID, "range":{"start":0,"end":4}, "capped_prefix":flag
                }))
                .await;
            assert!(reply.is_err(), "{flag}: {reply:?}");
        }
        assert!(ipfs.requests.lock().await.is_empty());
    }

    #[tokio::test]
    async fn capped_reads_respect_the_ceiling_and_plain_ranges_still_slice() {
        let (_dir, registry, ipfs, content) = registry_with_content_and_ipfs().await;
        *ipfs.enforce_whole_limit.lock().await = true;
        let ceiling = elastos_common::MAX_WHOLE_CONTENT_BYTES;
        for cap in [ceiling, usize::MAX] {
            let bytes = fetch_bytes_via_provider_capped(&registry, TEST_CID, None, cap)
                .await
                .unwrap();
            assert_eq!(bytes, b"hello content");
            assert_eq!(
                ipfs.requests.lock().await.last().unwrap()["whole_max_bytes"],
                ceiling
            );
        }
        let reply = content
            .send_raw(&json!({
                "op": "fetch", "cid": TEST_CID, "range": {"start":0, "end":4}
            }))
            .await
            .unwrap();
        assert_eq!(reply["data"]["data"], "aGVsbG8=");
        assert!(ipfs
            .requests
            .lock()
            .await
            .last()
            .unwrap()
            .get("whole_max_bytes")
            .is_none());
    }

    #[tokio::test]
    async fn capped_reads_stop_at_local_refusal_and_pass_the_limit_on_a_miss() {
        let (_dir, registry, ipfs, _content) = registry_with_content_and_ipfs().await;
        let availability = Arc::new(MockAvailabilityProvider {
            requests: Mutex::new(Vec::new()),
            response: Mutex::new(provider_ok(json!({"data": "aGVsbG8="}))),
        });
        crate::provider_claims::replace_builtin(&registry, "test", availability.clone())
            .await
            .unwrap();
        *ipfs.enforce_whole_limit.lock().await = true;
        let error = fetch_bytes_via_provider_capped(&registry, TEST_CID, None, 5)
            .await
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains(elastos_common::WHOLE_CONTENT_TOO_LARGE),
            "{error}"
        );
        assert!(availability.requests.lock().await.is_empty());

        ipfs.missing_paths.lock().await.push(String::new());
        let bytes = fetch_bytes_from_known_holders_capped(&registry, TEST_CID, None, 5)
            .await
            .unwrap();
        assert_eq!(bytes, b"hello");
        let sent = availability.requests.lock().await;
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0]["whole_max_bytes"], 6);
        assert_eq!(sent[0]["known_holders_only"], true);
    }

    #[test]
    fn mint_replica_scope_survives_content_ensure_and_repair_requirements() {
        let nonce = "deed0000deed0000deed0000deed0000";
        let mut request = json!({});
        ContentPublishRequirements::new(3, true)
            .unwrap()
            .with_mint_replica_scope(nonce)
            .apply_to_publish_request(&mut request);
        let repair = AvailabilityRequirements::from_request(&request).to_json();
        assert_eq!(repair[MINT_REPLICA_SCOPE], nonce);
        let retry =
            AvailabilityRequirements::from_request(&json!({"availability_requirements":repair}))
                .to_json();
        assert_eq!(retry[MINT_REPLICA_SCOPE], nonce);
        for invalid in [
            Value::Null,
            json!(7),
            json!("broken"),
            json!("a".repeat(1024)),
        ] {
            request["availability_requirements"][MINT_REPLICA_SCOPE] = invalid;
            assert_eq!(
                AvailabilityRequirements::from_request(&request).to_json()[MINT_REPLICA_SCOPE],
                ""
            );
        }
        assert!(AvailabilityRequirements::from_request(&json!({}))
            .to_json()
            .get(MINT_REPLICA_SCOPE)
            .is_none());
    }

    #[test]
    fn carrier_cid_check_matches_isolated_kubo_file_imports() {
        // Kubo 0.40.1 `add --only-hash`, using its legacy profile and the
        // workflow's explicit CIDv1 option. These pins cover raw leaves,
        // dag-pb parents, and the empty CIDv0 file special case.
        let small = b"carrier provider bytes";
        assert!(verify_carrier_content_cid(
            "QmUbwMMFXd4fo4VuPz5NLSKA1e5NdNQ2Tdr6UYkdj8v7tp",
            small,
        )
        .unwrap());
        assert!(verify_carrier_content_cid(
            "bafkreiermf3pekqicqpks77bbjoszjblcapl7vgvdaafl7qbn6enegjo5e",
            small,
        )
        .unwrap());
        assert!(
            verify_carrier_content_cid("QmbFMke1KXqnYyBBWxB74N4c5SBnJMVAiMNRcGu6x1AwQH", b"",)
                .unwrap()
        );
        let generic = [
            sha2::Sha256::digest(b"issue89 generic file").repeat(65_536),
            b"complete".to_vec(),
        ]
        .concat();
        let generic_cid = "bafybeihkdt7gm3dap774urwmlqcnymhfvhtctkvnzb6vdcxmmad3cnbawy";
        assert!(verify_carrier_content_cid(generic_cid, &generic).unwrap());
        assert!(verify_carrier_content_cid(
            "QmbBXPq7tPW63A7hTYFJXKVZaRxXd4u1TRtQRvr3mmd4LF",
            &generic,
        )
        .unwrap());
        let mut changed = generic;
        changed[0] ^= 1;
        assert!(!verify_carrier_content_cid(generic_cid, &changed).unwrap());
    }

    #[test]
    fn carrier_cid_check_matches_kubo_above_one_file_link_layer() {
        let mut bytes = Vec::with_capacity(175 * UNIXFS_CHUNK_BYTES + 1);
        for index in 0..175 {
            bytes.extend(std::iter::repeat_n((index % 251) as u8, UNIXFS_CHUNK_BYTES));
        }
        bytes.push(b'X');
        assert!(verify_carrier_content_cid(
            "bafybeicxfrgbvn3264uulnvvg77cnxxobo3nggiylvggg66em3mvrdlmzu",
            &bytes,
        )
        .unwrap());
    }

    #[test]
    fn carrier_cid_check_matches_kubo_zero_file_boundaries() {
        // Generated with pinned Kubo 0.40.1 from an all-zero stream:
        // `ipfs add --only-hash --quieter --pin=false --hash=sha2-256
        // --chunker=size-262144 --max-file-links=174`, once with
        // `--cid-version=0 --raw-leaves=false` and once with
        // `--cid-version=1 --raw-leaves=true`.
        let vectors = [
            (
                0,
                "QmbFMke1KXqnYyBBWxB74N4c5SBnJMVAiMNRcGu6x1AwQH",
                "bafkreihdwdcefgh4dqkjv67uzcmw7ojee6xedzdetojuzjevtenxquvyku",
            ),
            (
                1,
                "QmS9JArPwa55ePgDnyg6TzX24mYTS1b1vLqWNebyVotKxQ",
                "bafkreidogqfzz75tpkmjzjke425xqcrmpcib2p5tg44hnbirumdbpl5adu",
            ),
            (
                UNIXFS_CHUNK_BYTES,
                "QmRk1rduJvo5DfEYAaLobS2za9tDszk35hzaNSDCJ74DA7",
                "bafkreiekhhjkxu4ztk3tyng3er3ijhg56mb44oe3gwbgquhzu4afrg2ksa",
            ),
            (
                UNIXFS_CHUNK_BYTES + 1,
                "QmbVuw4C4vcmVKqxoWtgDVobvcHrSn51qsmQmyxjk4sB2Q",
                "bafybeigllfqgfpqydppr6cmv56g7ax4wyhruzswvcefv6j5kj77nzttfki",
            ),
            (
                174 * UNIXFS_CHUNK_BYTES,
                "QmY4HSz1oVGdUzb8poVYPLsoqBZjH6LZrtgnme9wWn2Qko",
                "bafybeibxsa3ioclowpaq7b6gxl65gzqneopfr3fnhedak6sqr4bjz5lnyq",
            ),
            (
                174 * UNIXFS_CHUNK_BYTES + 1,
                "QmehMASWcBsX7VcEQqs6rpR5AHoBfKyBVEgmkJHjpPg8jq",
                "bafybeihqwzd3o6q6v3pmwhzjy22vokhr767burokmqemg63hptx2nqd7ym",
            ),
            (
                175 * UNIXFS_CHUNK_BYTES,
                "QmaL1KiQRV8secNszpjjFPg722T53c77k2dz5UsNua59ZT",
                "bafybeigfps5vzivfspwgm3uwsfyl5s6bn3ysh7uqidgauxgopw4yi66lse",
            ),
        ];
        for (size, legacy_cid, raw_cid) in vectors {
            let mut bytes = vec![0; size];
            assert!(
                verify_carrier_content_cid(legacy_cid, &bytes).unwrap(),
                "legacy Kubo vector for {size} bytes"
            );
            assert!(
                verify_carrier_content_cid(raw_cid, &bytes).unwrap(),
                "raw-leaf Kubo vector for {size} bytes"
            );
            if size == 174 * UNIXFS_CHUNK_BYTES + 1 {
                bytes[0] ^= 1;
                assert!(!verify_carrier_content_cid(legacy_cid, &bytes).unwrap());
                assert!(!verify_carrier_content_cid(raw_cid, &bytes).unwrap());
            }
        }
    }

    #[test]
    fn carrier_cid_check_streams_file_above_64_mib() {
        #[cfg(unix)]
        let _heavy = crate::test_support::enter_heavy_test_blocking();
        use std::io::{Seek, SeekFrom};

        // Kubo 0.42.0, with the same pinned recipe as the 0.40.1 vectors:
        // `ipfs add --only-hash --quieter --pin=false --hash=sha2-256
        //  --chunker=size-262144 --max-file-links=174 --cid-version=1
        //  --raw-leaves=true` on a 67,108,865-byte all-zero file.
        const SIZE: u64 = 64 * 1024 * 1024 + 1;
        const CID: &str = "bafybeifky37h74hoftm3v3ecyfh5bg6ozwbplp7bavvbjf2ari2jbqtuyu";
        let mut file = tempfile::tempfile().unwrap();
        file.set_len(SIZE).unwrap();
        assert!(verify_carrier_content_cid_reader(CID, &mut file).unwrap());

        file.rewind().unwrap();
        let mut encoded = Vec::new();
        {
            let mut encoder = base64::write::EncoderWriter::new(
                &mut encoded,
                &base64::engine::general_purpose::STANDARD,
            );
            std::io::copy(&mut file, &mut encoder).unwrap();
            encoder.finish().unwrap();
        }
        let encoded = String::from_utf8(encoded).unwrap();
        assert!(verify_carrier_content_cid_base64(CID, &encoded).unwrap());
        let mut stream = json!({
            "schema": "elastos.provider.stream/v1",
            "encoding": "base64-chunks",
            "completed": true,
            "total_bytes": SIZE,
            "chunks": [{"index": 0, "offset": 0, "length": SIZE, "data": encoded}],
        });
        assert!(verify_carrier_content_cid_stream(CID, &stream).unwrap());
        if let Value::String(data) = &mut stream["chunks"][0]["data"] {
            data.replace_range(0..1, "B");
        } else {
            panic!("stream chunk data is a string");
        }
        assert!(!verify_carrier_content_cid_stream(CID, &stream).unwrap());

        file.seek(SeekFrom::Start(0)).unwrap();
        file.write_all(&[1]).unwrap();
        file.rewind().unwrap();
        assert!(!verify_carrier_content_cid_reader(CID, &mut file).unwrap());
    }

    #[test]
    fn carrier_cid_check_matches_kubo_three_file_link_layers() {
        // This represents a 7,936,933,888-byte all-zero file without allocating
        // it. Kubo 0.40.1 computed both CIDs from the complete streamed input.
        const CHUNKS: usize = 174 * 174 + 1;
        let chunk = vec![0; UNIXFS_CHUNK_BYTES];
        for (version, raw, expected) in [
            (
                cid::Version::V0,
                false,
                "QmaTv4QL4SrnRDVUXJ9C6FgK2eDzXm2nYEgaAxdtZHoWMf",
            ),
            (
                cid::Version::V1,
                true,
                "bafybeibqr5nnenx3ea57tdg3kla3rkb7hvbv7meogyxrubwrc5vmicaw5u",
            ),
        ] {
            let leaf = file_leaf(&chunk, version, raw);
            let cid = file_cid_from_leaves(vec![leaf; CHUNKS], version);
            assert_eq!(cid.to_string(), expected);
        }
    }

    fn fetch_receipt(result: FetchResult, verified: bool, attempt: u8) -> FetchReceipt {
        fetch_receipt_for(TEST_CID, result, verified, attempt)
    }

    fn fetch_receipt_for(
        cid: &str,
        result: FetchResult,
        verified: bool,
        attempt: u8,
    ) -> FetchReceipt {
        let (_, peer_did) = elastos_identity::derive_did(&[7; 32]);
        FetchReceipt::new(cid, &peer_did, 42, verified, result, attempt, 1_700_000_000).unwrap()
    }

    const TEST_NONCE: &str = "0123456789abcdef0123456789abcdef";
    const TEST_REQUEST_NONCE: &str = "fedcba9876543210fedcba9876543210";

    fn served_receipt(
        cid: &str,
        holder_seed: [u8; 32],
        requester_did: &str,
        attempt: u8,
        time: u64,
    ) -> FetchReceipt {
        let (holder_key, holder_did) = elastos_identity::derive_did(&holder_seed);
        let nonce = serve_attempt_nonce(TEST_REQUEST_NONCE, attempt).unwrap();
        let signed =
            sign_holder_serve_receipt(&holder_key, cid, requester_did, 42, &nonce, time).unwrap();
        FetchReceipt::new_with(
            cid,
            &holder_did,
            42,
            true,
            FetchResult::Ok,
            attempt,
            time,
            Some(&nonce),
            Some(signed),
        )
        .unwrap()
    }

    #[test]
    fn holder_serve_receipt_round_trips_and_binds_every_field() {
        let (holder_key, holder_did) = elastos_identity::derive_did(&[7; 32]);
        let (_, requester_did) = elastos_identity::derive_did(&[21; 32]);
        let signed = sign_holder_serve_receipt(
            &holder_key,
            TEST_CID,
            &requester_did,
            42,
            TEST_NONCE,
            1_700_000_000,
        )
        .unwrap();
        let round_trip: SignedHolderServeReceipt =
            serde_json::from_slice(&serde_json::to_vec(&signed).unwrap()).unwrap();
        verify_holder_serve_receipt(
            &round_trip,
            &holder_did,
            TEST_CID,
            &requester_did,
            42,
            TEST_NONCE,
        )
        .unwrap();
        for changed in [
            {
                let mut copy = signed.clone();
                copy.payload.cid = OTHER_CID.into();
                copy
            },
            {
                let mut copy = signed.clone();
                copy.payload.requester_did = holder_did.clone();
                copy
            },
            {
                let mut copy = signed.clone();
                copy.payload.bytes = 43;
                copy
            },
            {
                let mut copy = signed.clone();
                copy.payload.nonce = "f".repeat(32);
                copy
            },
            {
                let mut copy = signed.clone();
                copy.signature = "00".repeat(64);
                copy
            },
            {
                let mut copy = signed.clone();
                copy.signer_did = elastos_identity::derive_did(&[22; 32]).1;
                copy
            },
        ] {
            assert!(verify_holder_serve_receipt(
                &changed,
                &holder_did,
                TEST_CID,
                &requester_did,
                42,
                TEST_NONCE
            )
            .is_err());
        }
        assert!(verify_holder_serve_receipt(
            &signed,
            &holder_did,
            TEST_CID,
            &requester_did,
            42,
            "f".repeat(32).as_str()
        )
        .is_err());
    }

    #[test]
    fn holder_serve_receipt_refuses_another_signer_and_zero_time() {
        let (holder_key, holder_did) = elastos_identity::derive_did(&[7; 32]);
        let (_, other_did) = elastos_identity::derive_did(&[22; 32]);
        let (_, requester_did) = elastos_identity::derive_did(&[21; 32]);
        let signed =
            sign_holder_serve_receipt(&holder_key, TEST_CID, &requester_did, 42, TEST_NONCE, 1)
                .unwrap();
        assert!(verify_holder_serve_receipt(
            &signed,
            &other_did,
            TEST_CID,
            &requester_did,
            42,
            TEST_NONCE
        )
        .is_err());
        let mut changed = signed.clone();
        changed.payload.time = 0;
        assert!(verify_holder_serve_receipt(
            &changed,
            &holder_did,
            TEST_CID,
            &requester_did,
            42,
            TEST_NONCE
        )
        .is_err());
        assert!(sign_holder_serve_receipt(
            &holder_key,
            TEST_CID,
            &requester_did,
            42,
            TEST_NONCE,
            0
        )
        .is_err());
    }

    #[test]
    fn holder_serve_receipt_refuses_noncanonical_nonce() {
        let (holder_key, _) = elastos_identity::derive_did(&[7; 32]);
        let (_, requester_did) = elastos_identity::derive_did(&[21; 32]);
        assert!(
            sign_holder_serve_receipt(&holder_key, TEST_CID, &requester_did, 42, "abc", 1,)
                .is_err()
        );
        assert!(sign_holder_serve_receipt(
            &holder_key,
            TEST_CID,
            &requester_did,
            42,
            &"A".repeat(32),
            1,
        )
        .is_err());
    }

    #[test]
    fn fetch_receipt_canonical_round_trip() {
        for (result, verified, status) in [
            (FetchResult::Ok, true, "ok"),
            (FetchResult::RefusedCorrupt, false, "refused-corrupt"),
            (
                FetchResult::Failed(FetchFailureReason::Timeout),
                false,
                "failed",
            ),
        ] {
            let receipt = fetch_receipt(result, verified, 1);
            let encoded = receipt.encode_canonical().unwrap();
            assert_eq!(FetchReceipt::decode_canonical(&encoded).unwrap(), receipt);
            assert_eq!(
                serde_json::from_slice::<Value>(&encoded).unwrap()["result"]["status"],
                status
            );
            let mut padded = encoded.clone();
            padded.push(b' ');
            assert!(FetchReceipt::decode_canonical(&padded).is_err());
        }
    }

    #[test]
    fn fetch_receipt_accepts_only_sha2_256_content_cids() {
        let token = "sk_live_peer_token_1234567890abcdef";
        assert_eq!(token.len(), 35);
        let cid_with = |code, digest: &[u8]| {
            cid::Cid::new_v1(
                0x55,
                cid::multihash::Multihash::<64>::wrap(code, digest).unwrap(),
            )
            .to_string()
        };
        let token_cid = cid_with(0x00, token.as_bytes());
        assert_eq!(
            cid::Cid::try_from(token_cid.as_str())
                .unwrap()
                .hash()
                .digest(),
            token.as_bytes()
        );
        let rows = [
            ("normal content CID", TEST_CID.to_string(), true),
            ("identity multihash", cid_with(0x00, &[7; 32]), false),
            ("identity with redaction token", token_cid, false),
            ("unsupported hash code", cid_with(0x1e, &[7; 32]), false),
            ("short SHA2-256 digest", cid_with(0x12, &[7; 31]), false),
        ];
        let (_, peer_did) = elastos_identity::derive_did(&[7; 32]);
        let canonical = String::from_utf8(
            fetch_receipt(FetchResult::Ok, true, 1)
                .encode_canonical()
                .unwrap(),
        )
        .unwrap();
        for (label, requested_cid, accepted) in rows {
            let parsed = cid::Cid::try_from(requested_cid.as_str()).unwrap();
            assert_eq!(parsed.to_string(), requested_cid, "{label}");
            let result = FetchReceipt::new(
                &requested_cid,
                &peer_did,
                42,
                true,
                FetchResult::Ok,
                1,
                1_700_000_000,
            );
            assert_eq!(result.is_ok(), accepted, "{label}");
            let encoded = canonical.replace(TEST_CID, &requested_cid);
            assert_eq!(
                FetchReceipt::decode_canonical(encoded.as_bytes()).is_ok(),
                accepted,
                "decode: {label}"
            );
        }
    }

    #[test]
    fn fetch_receipt_refuses_unknown_fields() {
        let receipt = fetch_receipt(FetchResult::Failed(FetchFailureReason::Timeout), false, 1);
        let mut value = serde_json::to_value(receipt).unwrap();
        value["token"] = json!("secret");
        assert!(FetchReceipt::decode_canonical(&serde_json::to_vec(&value).unwrap()).is_err());
        value.as_object_mut().unwrap().remove("token");
        value["result"]["peer_message"] = json!("secret");
        assert!(FetchReceipt::decode_canonical(&serde_json::to_vec(&value).unwrap()).is_err());
    }

    #[test]
    fn fetch_receipt_caps_attempts_and_uses_closed_reason_codes() {
        assert!(FetchReceipt::new(
            TEST_CID,
            &elastos_identity::derive_did(&[7; 32]).1,
            42,
            true,
            FetchResult::Ok,
            MAX_FETCH_RECEIPT_ATTEMPTS + 1,
            1_700_000_000,
        )
        .is_err());
        assert!(FetchReceipt::new(
            TEST_CID,
            &elastos_identity::derive_did(&[7; 32]).1,
            42,
            true,
            FetchResult::Ok,
            0,
            1_700_000_000,
        )
        .is_err());
        assert!(FetchReceipt::new(
            TEST_CID,
            &elastos_identity::derive_did(&[7; 32]).1,
            42,
            true,
            FetchResult::Ok,
            MAX_FETCH_RECEIPT_ATTEMPTS,
            1_700_000_000,
        )
        .is_ok());
        for reason in [
            FetchFailureReason::Timeout,
            FetchFailureReason::PeerUnavailable,
            FetchFailureReason::PeerRefused,
            FetchFailureReason::Transport,
            FetchFailureReason::InvalidResponse,
            FetchFailureReason::ResponseTooLarge,
        ] {
            let code = serde_json::to_value(reason).unwrap();
            assert!(code.as_str().unwrap().len() <= 32);
        }
        let mut value = serde_json::to_value(fetch_receipt(FetchResult::Ok, true, 1)).unwrap();
        value["attempt"] = json!(MAX_FETCH_RECEIPT_ATTEMPTS + 1);
        assert!(FetchReceipt::decode_canonical(&serde_json::to_vec(&value).unwrap()).is_err());
    }

    #[test]
    fn fetch_receipt_refuses_token_like_peer_facts() {
        let token = "sk_live_peer_token_1234567890abcdef";
        let mut value = serde_json::to_value(fetch_receipt(
            FetchResult::Failed(FetchFailureReason::Transport),
            false,
            1,
        ))
        .unwrap();
        value["result"]["reason_code"] = json!(token);
        let err = FetchReceipt::decode_canonical(&serde_json::to_vec(&value).unwrap()).unwrap_err();
        assert!(!err.contains(token));
        assert!(FetchReceipt::new(
            TEST_CID,
            token,
            42,
            false,
            FetchResult::Failed(FetchFailureReason::Transport),
            1,
            1_700_000_000,
        )
        .is_err());
        let safe = fetch_receipt(FetchResult::Failed(FetchFailureReason::Transport), false, 1)
            .encode_canonical()
            .unwrap();
        assert!(!safe
            .windows(token.len())
            .any(|window| window == token.as_bytes()));
    }

    fn two_verified_holder_receipts() -> Vec<FetchReceipt> {
        two_verified_holder_receipts_for(TEST_CID)
    }

    fn two_verified_holder_receipts_for(cid: &str) -> Vec<FetchReceipt> {
        let (_, requester_did) = elastos_identity::derive_did(&[21; 32]);
        vec![
            served_receipt(cid, [7; 32], &requester_did, 1, 1_700_000_000),
            served_receipt(cid, [22; 32], &requester_did, 2, 1_700_000_001),
        ]
    }

    /// Existing mock answers use fixed holder keys. Act as the collector:
    /// issue a nonce and bind holder rows to each isolated test Home's key.
    fn bind_mock_holder_rows(value: &mut Value, requester_did: &str, request_nonce: &str) {
        if let Some(rows) = value.as_array_mut() {
            for row in rows {
                bind_mock_holder_rows(row, requester_did, request_nonce);
            }
        } else if let Some(object) = value.as_object_mut() {
            if object.get("verified") == Some(&json!(true)) {
                if let (Some(cid), Some(peer_did), Some(bytes), Some(attempt), Some(time)) = (
                    object.get("requested_cid").and_then(Value::as_str),
                    object.get("peer_did").and_then(Value::as_str),
                    object.get("bytes_received").and_then(Value::as_u64),
                    object.get("attempt").and_then(Value::as_u64),
                    object.get("time").and_then(Value::as_u64),
                ) {
                    for seed in [[7; 32], [22; 32]] {
                        let (key, did) = elastos_identity::derive_did(&seed);
                        if did == peer_did {
                            let nonce = serve_attempt_nonce(request_nonce, attempt as u8).unwrap();
                            let signed = sign_holder_serve_receipt(
                                &key,
                                cid,
                                requester_did,
                                bytes,
                                &nonce,
                                time,
                            )
                            .unwrap();
                            object.insert("serve_nonce".into(), json!(nonce));
                            object.insert(
                                "countersignature".into(),
                                serde_json::to_value(signed).unwrap(),
                            );
                            break;
                        }
                    }
                }
            } else {
                for nested in object.values_mut() {
                    bind_mock_holder_rows(nested, requester_did, request_nonce);
                }
            }
        }
    }

    #[cfg(unix)]
    fn requester_bound_mock_answer(mut body: Value, data_dir: &Path) -> Value {
        let (_, requester_did) = elastos_identity::load_or_create_did(data_dir).unwrap();
        body["__test_requester_did"] = json!(requester_did);
        body
    }

    /// A valid CIDv0 that is not the set's CID.
    const OTHER_CID: &str = "QmVQXWedLDxL2XRFTp62qxoHjP1hXNo9f9vCZgbhqCQ8d2";

    fn signed_test_fetch_receipt_set() -> (SignedFetchReceiptSet, String) {
        let (signing_key, requester_did) = elastos_identity::derive_did(&[21; 32]);
        let signed = sign_fetch_receipt_set(
            &signing_key,
            TEST_CID,
            2,
            TEST_REQUEST_NONCE,
            two_verified_holder_receipts(),
        )
        .unwrap();
        (signed, requester_did)
    }

    #[test]
    fn verified_receipt_without_countersignature_does_not_count() {
        let unsigned = fetch_receipt(FetchResult::Ok, true, 1);
        assert_eq!(
            fetch_receipt_distinct_holders(std::slice::from_ref(&unsigned)),
            0
        );
        assert!(unsigned.counted_holder_did().is_none());
        assert!(unsigned.peer_did_verified().is_some());
    }

    #[test]
    fn signed_set_v2_refuses_an_uncountersigned_verified_receipt() {
        let (requester_key, requester_did) = elastos_identity::derive_did(&[21; 32]);
        let signed = sign_fetch_receipt_set(
            &requester_key,
            TEST_CID,
            1,
            TEST_REQUEST_NONCE,
            vec![fetch_receipt(FetchResult::Ok, true, 1)],
        )
        .unwrap();
        assert_eq!(signed.payload.observed_distinct_holders, 0);
        assert!(verify_signed_fetch_receipt_set(&signed, &requester_did).is_err());
    }

    #[test]
    fn signed_set_v2_refuses_a_countersignature_for_another_requester() {
        let (requester_key, requester_did) = elastos_identity::derive_did(&[21; 32]);
        let (_, other_did) = elastos_identity::derive_did(&[23; 32]);
        let receipt = served_receipt(TEST_CID, [7; 32], &other_did, 1, 1_700_000_000);
        let signed = sign_fetch_receipt_set(
            &requester_key,
            TEST_CID,
            1,
            TEST_REQUEST_NONCE,
            vec![receipt],
        )
        .unwrap();
        assert_eq!(signed.payload.observed_distinct_holders, 1);
        assert!(verify_signed_fetch_receipt_set(&signed, &requester_did).is_err());
    }

    #[test]
    fn signed_set_v1_is_not_accepted_as_proof() {
        let (requester_key, requester_did) = elastos_identity::derive_did(&[21; 32]);
        let mut payload = consistent_receipt_set(two_verified_holder_receipts(), TEST_CID);
        payload.schema = "elastos.content.fetch.receipt-set/v1".into();
        let canonical = serde_json::to_string(&serde_json::to_value(&payload).unwrap()).unwrap();
        let (signature, signer_did) = crate::crypto::domain_separated_sign(
            &requester_key,
            "elastos.content.fetch.receipt-set.v1",
            canonical.as_bytes(),
        );
        let signed = SignedFetchReceiptSet {
            payload,
            signature,
            signer_did,
        };
        assert!(verify_signed_fetch_receipt_set(&signed, &requester_did).is_err());
    }

    #[test]
    fn fetch_receipt_wire_rejects_mismatched_countersignature() {
        let (_, requester_did) = elastos_identity::derive_did(&[21; 32]);
        let receipt = served_receipt(TEST_CID, [7; 32], &requester_did, 1, 1_700_000_000);
        let encoded = receipt.encode_canonical().unwrap();
        assert_eq!(FetchReceipt::decode_canonical(&encoded).unwrap(), receipt);
        let mut value = serde_json::to_value(receipt).unwrap();
        value["countersignature"]["payload"]["bytes"] = json!(43);
        assert!(serde_json::from_value::<FetchReceipt>(value.clone()).is_err());
        assert!(FetchReceipt::decode_canonical(&serde_json::to_vec(&value).unwrap()).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn content_boundary_refuses_forged_holder_signature() {
        let data_dir = tempfile::tempdir().unwrap();
        let (_, requester_did) = elastos_identity::load_or_create_did(data_dir.path()).unwrap();
        let mut rows = vec![
            served_receipt(TEST_CID, [7; 32], &requester_did, 1, 1_700_000_000),
            served_receipt(TEST_CID, [22; 32], &requester_did, 2, 1_700_000_001),
        ];
        rows[0].countersignature.as_mut().unwrap().signature = "00".repeat(64);
        let mut availability = json!({"receipts": rows});
        let result = ContentProvider::settle_distinct_holder_success(
            Some(data_dir.path()),
            TEST_CID,
            2,
            TEST_REQUEST_NONCE,
            &mut availability,
        )
        .unwrap();
        assert!(matches!(result, DistinctHolderGate::Unproven));
    }

    #[cfg(unix)]
    #[test]
    fn plant_boundary_refuses_old_signature_with_matching_row_nonce() {
        let data_dir = tempfile::tempdir().unwrap();
        let (_, requester_did) = elastos_identity::load_or_create_did(data_dir.path()).unwrap();
        let receipt = served_receipt(TEST_CID, [7; 32], &requester_did, 1, 1_700_000_000);
        let mut availability = json!({"receipts": [receipt]});
        let result = ContentProvider::settle_distinct_holder_success(
            Some(data_dir.path()),
            TEST_CID,
            1,
            "abcdef0123456789abcdef0123456789",
            &mut availability,
        )
        .unwrap();
        assert!(matches!(result, DistinctHolderGate::Unproven));
        eprintln!("P26B plant boundary replay: RED, old signed row refused");
    }

    #[cfg(unix)]
    #[test]
    fn content_boundary_refuses_a_row_without_collector_nonce() {
        let data_dir = tempfile::tempdir().unwrap();
        let (_, requester_did) = elastos_identity::load_or_create_did(data_dir.path()).unwrap();
        let mut receipt = served_receipt(TEST_CID, [7; 32], &requester_did, 1, 1_700_000_000);
        receipt.serve_nonce = None;
        let mut availability = json!({"receipts": [receipt]});
        let result = ContentProvider::settle_distinct_holder_success(
            Some(data_dir.path()),
            TEST_CID,
            1,
            TEST_REQUEST_NONCE,
            &mut availability,
        )
        .unwrap();
        assert!(matches!(result, DistinctHolderGate::Unproven));
    }

    #[cfg(unix)]
    #[test]
    fn distinct_holder_refusal_does_not_sign_a_foreign_cid_row() {
        let data_dir = tempfile::tempdir().unwrap();
        let (_, requester_did) = elastos_identity::load_or_create_did(data_dir.path()).unwrap();
        let mut answer = json!({
            "receipts": [served_receipt(OTHER_CID, [7; 32], &requester_did, 1, 1_700_000_000)]
        });
        assert!(!ContentProvider::attach_signed_fetch_receipt_set(
            data_dir.path(),
            TEST_CID,
            2,
            TEST_REQUEST_NONCE,
            &mut answer,
        )
        .unwrap());
        assert!(answer.get("receipt_set").is_none());
    }

    #[cfg(unix)]
    #[test]
    fn distinct_holder_refusal_signs_only_rows_for_the_requested_cid() {
        let data_dir = tempfile::tempdir().unwrap();
        let (_, requester_did) = elastos_identity::load_or_create_did(data_dir.path()).unwrap();
        let mut answer = json!({
            "receipts": [
                served_receipt(OTHER_CID, [7; 32], &requester_did, 1, 1_700_000_000),
                served_receipt(TEST_CID, [22; 32], &requester_did, 2, 1_700_000_001),
            ]
        });
        assert!(ContentProvider::attach_signed_fetch_receipt_set(
            data_dir.path(),
            TEST_CID,
            2,
            TEST_REQUEST_NONCE,
            &mut answer,
        )
        .unwrap());
        let signed: SignedFetchReceiptSet =
            serde_json::from_value(answer["receipt_set"].clone()).unwrap();
        let receipts = verify_signed_fetch_receipt_set(&signed, &requester_did).unwrap();
        assert_eq!(signed.payload.requested_cid, TEST_CID);
        assert_eq!(signed.payload.observed_distinct_holders, 1);
        assert_eq!(receipts.len(), 1);
        assert_eq!(receipts[0].requested_cid, TEST_CID);
    }

    #[cfg(unix)]
    #[test]
    fn content_boundary_does_not_sign_only_foreign_cid_rows() {
        let data_dir = tempfile::tempdir().unwrap();
        let (_, requester_did) = elastos_identity::load_or_create_did(data_dir.path()).unwrap();
        let mut availability = json!({
            "receipts": [served_receipt(OTHER_CID, [7; 32], &requester_did, 1, 1_700_000_000)]
        });
        let result = ContentProvider::settle_distinct_holder_success(
            Some(data_dir.path()),
            TEST_CID,
            2,
            TEST_REQUEST_NONCE,
            &mut availability,
        )
        .unwrap();
        assert!(matches!(result, DistinctHolderGate::Unproven));
        assert!(availability.get("receipt_set").is_none());
    }

    fn reparse_signed_set(value: Value) -> SignedFetchReceiptSet {
        serde_json::from_value(value).unwrap()
    }

    /// The saved set round-trips through its JSON shape and verifies against
    /// the requester's DID, returning the two verified holder receipts.
    #[test]
    fn signed_fetch_receipt_set_round_trip_verifies_for_the_requester() {
        let (signed, requester_did) = signed_test_fetch_receipt_set();
        let parsed: SignedFetchReceiptSet =
            serde_json::from_str(&serde_json::to_string(&signed).unwrap()).unwrap();
        let receipts = verify_signed_fetch_receipt_set(&parsed, &requester_did).unwrap();
        assert_eq!(receipts.len(), 2);
        assert_eq!(parsed.payload.required_distinct_holders, 2);
        assert_eq!(parsed.payload.observed_distinct_holders, 2);
        assert_eq!(parsed.payload.requested_cid, TEST_CID);
        assert_eq!(
            parsed.payload.schema,
            "elastos.content.fetch.receipt-set/v2"
        );
        assert_eq!(
            FETCH_RECEIPT_SET_ATTESTATION,
            "requester-signed-holder-countersigned"
        );
        assert_eq!(parsed.signer_did, requester_did);
    }

    #[test]
    fn plant_set_verifier_refuses_old_signature_with_matching_row_nonce() {
        let (_, requester_did) = elastos_identity::derive_did(&[21; 32]);
        let receipt = served_receipt(TEST_CID, [7; 32], &requester_did, 1, 1_700_000_000);
        let mut payload = consistent_receipt_set(vec![receipt], TEST_CID);
        payload.serve_request_nonce = "abcdef0123456789abcdef0123456789".into();
        let (signed, requester_did) = sign_payload_with_test_key(payload);
        assert!(verify_signed_fetch_receipt_set(&signed, &requester_did).is_err());
        eprintln!("P26B plant set verifier replay: RED, old signed row refused");
    }

    #[cfg(unix)]
    #[test]
    fn plant_fresh_honest_answer_passes_boundary_and_set_verifier() {
        let data_dir = tempfile::tempdir().unwrap();
        let (_, requester_did) = elastos_identity::load_or_create_did(data_dir.path()).unwrap();
        let receipt = served_receipt(TEST_CID, [7; 32], &requester_did, 1, 1_700_000_000);
        let mut availability = json!({"receipts": [receipt]});
        let result = ContentProvider::settle_distinct_holder_success(
            Some(data_dir.path()),
            TEST_CID,
            1,
            TEST_REQUEST_NONCE,
            &mut availability,
        )
        .unwrap();
        assert!(matches!(result, DistinctHolderGate::Proven));
        let signed: SignedFetchReceiptSet =
            serde_json::from_value(availability["receipt_set"].clone()).unwrap();
        assert_eq!(
            verify_signed_fetch_receipt_set(&signed, &requester_did)
                .unwrap()
                .len(),
            1
        );
        eprintln!("P26B plant fresh honest answer: RED, valid signed row accepted");
    }

    #[test]
    fn signed_fetch_receipt_set_refuses_a_row_without_collector_nonce() {
        let (_, requester_did) = elastos_identity::derive_did(&[21; 32]);
        let mut receipt = served_receipt(TEST_CID, [7; 32], &requester_did, 1, 1_700_000_000);
        receipt.serve_nonce = None;
        let payload = consistent_receipt_set(vec![receipt], TEST_CID);
        let (signed, requester_did) = sign_payload_with_test_key(payload);
        assert!(verify_signed_fetch_receipt_set(&signed, &requester_did).is_err());
    }

    /// A changed byte in one receipt refuses: the signature covers every row.
    #[test]
    fn signed_fetch_receipt_set_refuses_a_changed_receipt() {
        let (signed, requester_did) = signed_test_fetch_receipt_set();
        let mut value = serde_json::to_value(&signed).unwrap();
        value["payload"]["receipts"][0]["bytes_received"] = json!(41);
        value["payload"]["receipts"][0]["countersignature"]["payload"]["bytes"] = json!(41);
        assert!(
            verify_signed_fetch_receipt_set(&reparse_signed_set(value), &requester_did).is_err()
        );
    }

    /// Relabelling the whole set to another CID refuses: the CID is signed.
    #[test]
    fn signed_fetch_receipt_set_refuses_a_changed_cid() {
        let (signed, requester_did) = signed_test_fetch_receipt_set();
        let mut value = serde_json::to_value(&signed).unwrap();
        value["payload"]["requested_cid"] = json!(OTHER_CID);
        for index in 0..2 {
            value["payload"]["receipts"][index]["requested_cid"] = json!(OTHER_CID);
            value["payload"]["receipts"][index]["countersignature"]["payload"]["cid"] =
                json!(OTHER_CID);
        }
        assert!(
            verify_signed_fetch_receipt_set(&reparse_signed_set(value), &requester_did).is_err()
        );
    }

    /// The required and observed holder counts are signed facts.
    #[test]
    fn signed_fetch_receipt_set_refuses_a_changed_count() {
        let (signed, requester_did) = signed_test_fetch_receipt_set();
        let mut value = serde_json::to_value(&signed).unwrap();
        value["payload"]["required_distinct_holders"] = json!(3);
        assert!(verify_signed_fetch_receipt_set(
            &reparse_signed_set(value.clone()),
            &requester_did
        )
        .is_err());
        value["payload"]["required_distinct_holders"] = json!(2);
        value["payload"]["observed_distinct_holders"] = json!(3);
        assert!(
            verify_signed_fetch_receipt_set(&reparse_signed_set(value), &requester_did).is_err()
        );
    }

    fn verified_receipt_for(cid: &str, seed: [u8; 32], attempt: u8, time: u64) -> FetchReceipt {
        let (_, requester_did) = elastos_identity::derive_did(&[21; 32]);
        served_receipt(cid, seed, &requester_did, attempt, time)
    }

    fn consistent_receipt_set(receipts: Vec<FetchReceipt>, cid: &str) -> FetchReceiptSet {
        FetchReceiptSet {
            schema: FETCH_RECEIPT_SET_SCHEMA.to_string(),
            requested_cid: cid.to_string(),
            required_distinct_holders: 2,
            observed_distinct_holders: fetch_receipt_distinct_holders(&receipts) as u32,
            checked_at: 1_700_000_000,
            serve_request_nonce: TEST_REQUEST_NONCE.into(),
            receipts,
        }
    }

    /// Sign a payload with the test key, including a payload `sign_fetch_receipt_set`
    /// would refuse. The signature is valid; later checks decide the row.
    fn sign_payload_with_test_key(payload: FetchReceiptSet) -> (SignedFetchReceiptSet, String) {
        let (signing_key, requester_did) = elastos_identity::derive_did(&[21; 32]);
        let canonical = serde_json::to_string(&serde_json::to_value(&payload).unwrap()).unwrap();
        let (signature, signer_did) = crate::crypto::domain_separated_sign(
            &signing_key,
            FETCH_RECEIPT_SET_DOMAIN,
            canonical.as_bytes(),
        );
        (
            SignedFetchReceiptSet {
                payload,
                signature,
                signer_did,
            },
            requester_did,
        )
    }

    /// The observed count is the distinct verified DIDs, not the required
    /// count the caller passed to sign.
    #[test]
    fn sign_fetch_receipt_set_counts_distinct_holders_from_the_receipts() {
        let (signing_key, requester_did) = elastos_identity::derive_did(&[21; 32]);
        let signed = sign_fetch_receipt_set(
            &signing_key,
            TEST_CID,
            2,
            TEST_REQUEST_NONCE,
            vec![verified_receipt_for(TEST_CID, [7; 32], 1, 1_700_000_000)],
        )
        .unwrap();
        assert_eq!(signed.payload.required_distinct_holders, 2);
        assert_eq!(signed.payload.observed_distinct_holders, 1);
        let receipts = verify_signed_fetch_receipt_set(&signed, &requester_did).unwrap();
        assert_eq!(receipts.len(), 1);
    }

    /// Sign refuses a row that names a CID other than the set's.
    #[test]
    fn sign_fetch_receipt_set_refuses_a_receipt_for_another_cid() {
        let (signing_key, _) = elastos_identity::derive_did(&[21; 32]);
        let receipts = vec![
            verified_receipt_for(TEST_CID, [7; 32], 1, 1_700_000_000),
            verified_receipt_for(OTHER_CID, [22; 32], 2, 1_700_000_001),
        ];
        let err = sign_fetch_receipt_set(&signing_key, TEST_CID, 2, TEST_REQUEST_NONCE, receipts)
            .unwrap_err();
        assert!(err.to_string().contains("another CID"), "{err}");
    }

    /// A valid signature over a lied observed count is refused. The bytes were
    /// not changed after signing.
    #[test]
    fn signed_fetch_receipt_set_refuses_a_valid_signature_with_the_wrong_count() {
        let payload = consistent_receipt_set(two_verified_holder_receipts(), TEST_CID);
        let (signed, requester_did) = sign_payload_with_test_key(payload.clone());
        verify_signed_fetch_receipt_set(&signed, &requester_did).unwrap();
        let mut lying = payload;
        lying.observed_distinct_holders = 9;
        let (signed, requester_did) = sign_payload_with_test_key(lying);
        assert!(verify_signed_fetch_receipt_set(&signed, &requester_did).is_err());
    }

    /// A valid signature over receipts for another CID is refused. The
    /// observed count matches those receipts, so the CID check is the refusal.
    #[test]
    fn signed_fetch_receipt_set_refuses_a_valid_signature_for_another_cid() {
        let receipts = vec![
            verified_receipt_for(OTHER_CID, [7; 32], 1, 1_700_000_000),
            verified_receipt_for(OTHER_CID, [22; 32], 2, 1_700_000_001),
        ];
        let payload = consistent_receipt_set(receipts, TEST_CID);
        assert_eq!(payload.observed_distinct_holders, 2);
        let (signed, requester_did) = sign_payload_with_test_key(payload);
        assert!(verify_signed_fetch_receipt_set(&signed, &requester_did).is_err());
    }

    /// A valid signature over the wrong schema is refused.
    #[test]
    fn signed_fetch_receipt_set_refuses_a_valid_signature_with_the_wrong_schema() {
        let mut payload = consistent_receipt_set(two_verified_holder_receipts(), TEST_CID);
        payload.schema = "elastos.content.fetch.receipt-set/v0".to_string();
        let (signed, requester_did) = sign_payload_with_test_key(payload);
        assert!(verify_signed_fetch_receipt_set(&signed, &requester_did).is_err());
    }

    /// An empty receipt list is refused even when the observed count is 0.
    #[test]
    fn signed_fetch_receipt_set_refuses_an_empty_receipt_list() {
        let payload = consistent_receipt_set(Vec::new(), TEST_CID);
        assert_eq!(payload.observed_distinct_holders, 0);
        let (signed, requester_did) = sign_payload_with_test_key(payload);
        assert!(verify_signed_fetch_receipt_set(&signed, &requester_did).is_err());
    }

    /// A changed signature byte refuses.
    #[test]
    fn signed_fetch_receipt_set_refuses_a_changed_signature() {
        let (signed, requester_did) = signed_test_fetch_receipt_set();
        let mut value = serde_json::to_value(&signed).unwrap();
        let signature = value["signature"].as_str().unwrap().to_string();
        let mut bytes = signature.into_bytes();
        bytes[0] = if bytes[0] == b'0' { b'1' } else { b'0' };
        value["signature"] = json!(String::from_utf8(bytes).unwrap());
        assert!(
            verify_signed_fetch_receipt_set(&reparse_signed_set(value), &requester_did).is_err()
        );
    }

    /// A set signed by another key is that key's statement, not this
    /// requester's: the DID pin refuses it even though the signature is valid.
    #[test]
    fn signed_fetch_receipt_set_refuses_another_keys_set_for_this_did() {
        let (other_key, other_did) = elastos_identity::derive_did(&[23; 32]);
        let (_, requester_did) = elastos_identity::derive_did(&[21; 32]);
        let other = sign_fetch_receipt_set(
            &other_key,
            TEST_CID,
            2,
            TEST_REQUEST_NONCE,
            vec![
                served_receipt(TEST_CID, [7; 32], &other_did, 1, 1_700_000_000),
                served_receipt(TEST_CID, [22; 32], &other_did, 2, 1_700_000_001),
            ],
        )
        .unwrap();
        verify_signed_fetch_receipt_set(&other, &other_did).unwrap();
        assert_ne!(other_did, requester_did);
        assert!(verify_signed_fetch_receipt_set(&other, &requester_did).is_err());
    }

    /// The ordinary Get keeps its answer shape: with the mode off nothing is
    /// signed, and an answer without rows is left byte-for-byte unchanged.
    #[tokio::test]
    async fn ordinary_fetch_answer_is_unchanged_without_a_receipt_set() {
        let (data_dir, _registry, _ipfs, _content) = registry_with_content_and_ipfs().await;
        let mut answer = json!({
            "status": "network_available",
            "provider": "carrier-availability",
            "policy": "carrier_provider_invoke",
            "replicas": 1,
            "cid_verified": true,
            "checked_at": 1_700_000_000,
        });
        let before = answer.clone();
        assert!(!ContentProvider::attach_signed_fetch_receipt_set(
            data_dir.path(),
            TEST_CID,
            2,
            TEST_REQUEST_NONCE,
            &mut answer,
        )
        .unwrap());
        assert_eq!(answer, before);
    }

    /// A distinct-holder answer gains the requester's signed set and the
    /// honest attestation label, replacing the self-attested one.
    #[cfg(unix)]
    #[tokio::test]
    async fn distinct_holder_answer_carries_a_requester_signed_set() {
        let (data_dir, registry, _ipfs, _content) = registry_with_content_and_ipfs().await;
        let cid = fixture_file_cid(b"carrier bytes");
        let availability = Arc::new(MockAvailabilityProvider {
            requests: Mutex::new(Vec::new()),
            response: Mutex::new(requester_bound_mock_answer(
                provider_ok(json!({
                    "data": base64::engine::general_purpose::STANDARD.encode(b"carrier bytes"),
                    "availability": {
                        "status": "network_available",
                        "provider": "carrier-availability",
                        "policy": "carrier_provider_invoke_distinct_holders",
                        "distinct_holders": 2,
                        "required_distinct_holders": 2,
                        "receipt_attestation": "self",
                        "receipts": two_verified_holder_receipts_for(&cid),
                    }
                })),
                data_dir.path(),
            )),
        });
        crate::provider_claims::replace_builtin(&registry, "test", availability.clone())
            .await
            .expect("test provider claim");
        let transfer = ContentFetchTransfer {
            transfer: ProviderTransfer::Bytes,
            range: None,
            progress: None,
            bounded_read: false,
            max_bytes: None,
            whole_max_bytes: None,
            known_holders_only: false,
        };
        let answer = ContentProvider::fetch_from_availability_provider(
            Some(data_dir.path()),
            &registry,
            "content-provider",
            &cid,
            "",
            &transfer,
            Some(json!(2)),
        )
        .await
        .unwrap();
        let AvailabilityFallback::Fetched(result) = answer else {
            panic!("expected a fetched answer");
        };
        let availability_payload = result.availability.unwrap();
        assert_eq!(
            availability_payload["receipt_attestation"],
            FETCH_RECEIPT_SET_ATTESTATION
        );
        assert!(availability_payload.get("receipts").is_none());
        assert!(availability_payload.get("distinct_holders").is_none());
        assert!(availability_payload
            .get("required_distinct_holders")
            .is_none());
        let signed: SignedFetchReceiptSet =
            serde_json::from_value(availability_payload["receipt_set"].clone()).unwrap();
        let (_, requester_did) = elastos_identity::load_or_create_did(data_dir.path()).unwrap();
        let receipts = verify_signed_fetch_receipt_set(&signed, &requester_did).unwrap();
        assert_eq!(receipts.len(), 2);
        assert_eq!(signed.payload.observed_distinct_holders, 2);
        let requests = availability.requests.lock().await;
        assert_eq!(requests.len(), 1);
        let issued = requests[0]["serve_request_nonce"].as_str().unwrap();
        assert_eq!(signed.payload.serve_request_nonce, issued);
        for receipt in receipts {
            assert_eq!(
                receipt.serve_nonce.as_deref(),
                serve_attempt_nonce(issued, receipt.attempt).as_deref()
            );
        }
    }

    /// A distinct-holder refusal keeps its code and signed rows instead of
    /// collapsing into an error string.
    #[cfg(unix)]
    #[tokio::test]
    async fn distinct_holder_refusal_answer_keeps_its_signed_set() {
        let (data_dir, registry, _ipfs, _content) = registry_with_content_and_ipfs().await;
        let availability = Arc::new(MockAvailabilityProvider {
            requests: Mutex::new(Vec::new()),
            response: Mutex::new(requester_bound_mock_answer(
                json!({
                    "status": "error",
                    "code": "carrier_fetch_distinct_holders",
                    "message": "Carrier content fetch verified 1 distinct holder(s); 2 required",
                    "data": {
                        "distinct_holders": 1,
                        "required_distinct_holders": 2,
                        "receipt_attestation": "self",
                        "receipts": [verified_receipt_for(TEST_CID, [7; 32], 1, 1_700_000_000)],
                    }
                }),
                data_dir.path(),
            )),
        });
        crate::provider_claims::replace_builtin(&registry, "test", availability)
            .await
            .expect("test provider claim");
        let transfer = ContentFetchTransfer {
            transfer: ProviderTransfer::Bytes,
            range: None,
            progress: None,
            bounded_read: false,
            max_bytes: None,
            whole_max_bytes: None,
            known_holders_only: false,
        };
        let answer = ContentProvider::fetch_from_availability_provider(
            Some(data_dir.path()),
            &registry,
            "content-provider",
            TEST_CID,
            "",
            &transfer,
            Some(json!(2)),
        )
        .await
        .unwrap();
        let AvailabilityFallback::Refused { code, data, .. } = answer else {
            panic!("expected a refusal answer");
        };
        assert_eq!(code, "carrier_fetch_distinct_holders");
        assert!(data.get("distinct_holders").is_none());
        assert!(data.get("receipts").is_none());
        assert!(data.get("required_distinct_holders").is_none());
        assert_eq!(data["receipt_attestation"], FETCH_RECEIPT_SET_ATTESTATION);
        let signed: SignedFetchReceiptSet =
            serde_json::from_value(data["receipt_set"].clone()).unwrap();
        let (_, requester_did) = elastos_identity::load_or_create_did(data_dir.path()).unwrap();
        let receipts = verify_signed_fetch_receipt_set(&signed, &requester_did).unwrap();
        assert_eq!(receipts.len(), 1);
        assert_eq!(signed.payload.observed_distinct_holders, 1);
    }

    /// A refusal with no holder answer keeps the existing retryable error and
    /// signs nothing.
    #[tokio::test]
    async fn refusal_without_receipts_keeps_the_existing_error_shape() {
        let (data_dir, registry, _ipfs, _content) = registry_with_content_and_ipfs().await;
        let availability = Arc::new(MockAvailabilityProvider {
            requests: Mutex::new(Vec::new()),
            response: Mutex::new(json!({
                "status": "error",
                "code": crate::carrier::CARRIER_FETCH_IN_TRANSIT_CODE,
                "message": "Carrier content fetch is in transit",
                "data": null,
            })),
        });
        crate::provider_claims::replace_builtin(&registry, "test", availability)
            .await
            .expect("test provider claim");
        let transfer = ContentFetchTransfer {
            transfer: ProviderTransfer::Bytes,
            range: None,
            progress: None,
            bounded_read: false,
            max_bytes: None,
            whole_max_bytes: None,
            known_holders_only: false,
        };
        let err = match ContentProvider::fetch_from_availability_provider(
            Some(data_dir.path()),
            &registry,
            "content-provider",
            TEST_CID,
            "",
            &transfer,
            Some(json!(2)),
        )
        .await
        {
            Ok(_) => panic!("a refusal without receipts must stay an error"),
            Err(err) => err,
        };
        assert!(matches!(err, ProviderError::Io(_)));
    }

    #[cfg(unix)]
    fn fixture_file_cid(bytes: &[u8]) -> String {
        file_cid(bytes, cid::Version::V1, true).to_string()
    }

    fn two_holder_availability_body(bytes: &[u8], cid: &str) -> Value {
        provider_ok(json!({
            "data": base64::engine::general_purpose::STANDARD.encode(bytes),
            "availability": {
                "status": "network_available",
                "provider": "carrier-availability",
                "policy": "carrier_provider_invoke_distinct_holders",
                "distinct_holders": 2,
                "required_distinct_holders": 2,
                "receipt_attestation": "self",
                "receipts": two_verified_holder_receipts_for(cid),
            }
        }))
    }

    /// A local copy does not answer a distinct-holder fetch. Two verified
    /// holders still produce their receipts and the signed set.
    #[cfg(unix)]
    #[tokio::test]
    async fn local_copy_with_distinct_holders_returns_holder_receipts() {
        let (data_dir, registry, ipfs, content) = registry_with_content_and_ipfs().await;
        let cid = fixture_file_cid(b"carrier bytes");
        ipfs.cat_files
            .lock()
            .await
            .insert(String::new(), b"carrier bytes".to_vec());
        let availability = Arc::new(MockAvailabilityProvider {
            requests: Mutex::new(Vec::new()),
            response: Mutex::new(requester_bound_mock_answer(
                two_holder_availability_body(b"carrier bytes", &cid),
                data_dir.path(),
            )),
        });
        crate::provider_claims::replace_builtin(&registry, "test", availability.clone())
            .await
            .expect("test provider claim");
        let response = content
            .send_raw(&json!({
                "op": "fetch",
                "cid": cid,
                "min_distinct_holders": 2,
            }))
            .await
            .unwrap();
        assert_eq!(response["status"], "ok", "{response}");
        assert_eq!(
            response["data"]["data"],
            base64::engine::general_purpose::STANDARD.encode(b"carrier bytes")
        );
        let body = &response["data"]["availability"];
        assert_eq!(body["receipt_attestation"], FETCH_RECEIPT_SET_ATTESTATION);
        assert!(body.get("receipts").is_none());
        assert!(body.get("distinct_holders").is_none());
        assert!(body.get("required_distinct_holders").is_none());
        let signed: SignedFetchReceiptSet =
            serde_json::from_value(body["receipt_set"].clone()).unwrap();
        let (_, requester_did) = elastos_identity::load_or_create_did(data_dir.path()).unwrap();
        let receipts = verify_signed_fetch_receipt_set(&signed, &requester_did).unwrap();
        assert_eq!(receipts.len(), 2);
        assert_eq!(signed.payload.required_distinct_holders, 2);
        assert_eq!(signed.payload.observed_distinct_holders, 2);
        let sent = availability.requests.lock().await;
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0]["min_distinct_holders"], 2);
    }

    /// A local copy plus the mode and no verified holder is the refusal or the
    /// existing unavailable error, never the local bytes.
    #[tokio::test]
    async fn local_copy_with_distinct_holders_and_no_holders_is_not_a_local_success() {
        let (_data_dir, registry, _ipfs, content) = registry_with_content_and_ipfs().await;
        let availability = Arc::new(MockAvailabilityProvider {
            requests: Mutex::new(Vec::new()),
            response: Mutex::new(json!({
                "status": "error",
                "code": "carrier_fetch_unavailable",
                "message": "no Carrier availability announcement with a fetch ticket is available for this CID",
            })),
        });
        crate::provider_claims::replace_builtin(&registry, "test", availability.clone())
            .await
            .expect("test provider claim");
        let err = content
            .send_raw(&json!({
                "op": "fetch",
                "cid": TEST_CID,
                "min_distinct_holders": 2,
            }))
            .await
            .expect_err("a local copy must not satisfy a distinct-holder fetch");
        let text = err.to_string();
        assert!(text.contains("carrier_fetch_unavailable"), "{text}");
        assert!(!text.contains("hello content"), "{text}");
        assert_eq!(availability.requests.lock().await.len(), 1);
    }

    /// Mode off still returns the local copy and does not call availability.
    /// The answer is the pre-mode shape, byte for byte.
    #[tokio::test]
    async fn ordinary_fetch_with_a_local_copy_keeps_todays_answer() {
        let (_data_dir, registry, _ipfs, content) = registry_with_content_and_ipfs().await;
        let availability = Arc::new(MockAvailabilityProvider {
            requests: Mutex::new(Vec::new()),
            response: Mutex::new(two_holder_availability_body(b"carrier bytes", TEST_CID)),
        });
        crate::provider_claims::replace_builtin(&registry, "test", availability.clone())
            .await
            .expect("test provider claim");
        let response = content
            .send_raw(&json!({
                "op": "fetch",
                "cid": TEST_CID,
            }))
            .await
            .unwrap();
        assert!(availability.requests.lock().await.is_empty());
        let expected = json!({
            "status": "ok",
            "data": {
                "cid": TEST_CID,
                "uri": format!("elastos://{TEST_CID}"),
                "path": "",
                "availability": {
                    "status": "unknown",
                    "provider": "content-provider",
                },
                "data": base64::engine::general_purpose::STANDARD.encode(b"hello content"),
                "transfer": {
                    "schema": "elastos.provider.transfer/v1",
                    "source": "content-provider",
                    "target": "ipfs",
                    "op": "cat",
                    "capability": "provider:content-provider->ipfs:cat",
                    "transport": "runtime-local-provider-plane",
                    "carrier": null,
                    "transfer": "bytes",
                    "range": null,
                    "progress": null,
                    "abi": {
                        "schema": "elastos.provider.transfer-abi/v1",
                        "transfer": "bytes",
                        "transport": "runtime-local-provider-plane",
                        "range_supported": true,
                        "progress_supported": false,
                        "progress_mode": "none",
                        "transport_native_stream": false,
                        "backpressure": "not_applicable",
                        "cancel_supported": false,
                    },
                    "status": "completed",
                },
            },
        });
        assert_eq!(
            serde_json::to_vec(&response).unwrap(),
            serde_json::to_vec(&expected).unwrap(),
            "{response}"
        );
    }

    const BRIDGE_BYTES: &[u8] = b"bridge-only-bytes";

    fn bridge_success(availability: Value) -> Value {
        provider_ok(json!({
            "data": base64::engine::general_purpose::STANDARD.encode(BRIDGE_BYTES),
            "availability": availability,
        }))
    }

    fn assert_hides_bridge_and_local_bytes(text: &str) {
        let bridge = base64::engine::general_purpose::STANDARD.encode(BRIDGE_BYTES);
        let local = base64::engine::general_purpose::STANDARD.encode(b"hello content");
        assert!(!text.contains("bridge-only-bytes"), "{text}");
        assert!(!text.contains(bridge.as_str()), "{text}");
        assert!(!text.contains("hello content"), "{text}");
        assert!(!text.contains(local.as_str()), "{text}");
    }

    #[cfg(unix)]
    async fn content_fetch_against_bridge(
        body: Value,
    ) -> (
        tempfile::TempDir,
        Arc<MockAvailabilityProvider>,
        Result<Value, ProviderError>,
    ) {
        content_fetch_against_bridge_for_cid(TEST_CID, body).await
    }

    #[cfg(unix)]
    async fn content_fetch_against_bridge_for_cid(
        cid: &str,
        body: Value,
    ) -> (
        tempfile::TempDir,
        Arc<MockAvailabilityProvider>,
        Result<Value, ProviderError>,
    ) {
        let (data_dir, registry, ipfs, content) = registry_with_content_and_ipfs().await;
        if cid != TEST_CID {
            ipfs.cat_files
                .lock()
                .await
                .insert(String::new(), BRIDGE_BYTES.to_vec());
        }
        let body = requester_bound_mock_answer(body, data_dir.path());
        let availability = Arc::new(MockAvailabilityProvider {
            requests: Mutex::new(Vec::new()),
            response: Mutex::new(body),
        });
        crate::provider_claims::replace_builtin(&registry, "test", availability.clone())
            .await
            .expect("test provider claim");
        let response = content
            .send_raw(&json!({
                "op": "fetch",
                "cid": cid,
                "min_distinct_holders": 2,
            }))
            .await;
        (data_dir, availability, response)
    }

    /// A bridge that answers success with no receipts is refused. The bytes
    /// stay unreturned, including the local copy.
    #[cfg(unix)]
    #[tokio::test]
    async fn availability_success_without_receipts_returns_no_bytes() {
        let cid = fixture_file_cid(BRIDGE_BYTES);
        let (_data_dir, availability, response) = content_fetch_against_bridge_for_cid(
            &cid,
            bridge_success(json!({
                "status": "network_available",
                "provider": "bridge",
                "distinct_holders": 9,
                "required_distinct_holders": 2,
            })),
        )
        .await;
        assert_eq!(availability.requests.lock().await.len(), 1);
        let err = response.expect_err("a success with no receipts must not return bytes");
        let text = err.to_string();
        assert!(text.contains("carrier_fetch_unavailable"), "{text}");
        assert_hides_bridge_and_local_bytes(&text);
    }

    /// One verified receipt does not prove a request for two, even when the
    /// answer's own count fields say the requirement is met.
    #[cfg(unix)]
    #[tokio::test]
    async fn availability_success_with_one_holder_when_two_are_required_is_refused() {
        let cid = fixture_file_cid(BRIDGE_BYTES);
        let (data_dir, availability, response) = content_fetch_against_bridge_for_cid(
            &cid,
            bridge_success(json!({
                "status": "network_available",
                "provider": "bridge",
                "distinct_holders": 9,
                "required_distinct_holders": 1,
                "receipts": [fetch_receipt_for(&cid, FetchResult::Ok, true, 1)],
            })),
        )
        .await;
        assert_eq!(availability.requests.lock().await.len(), 1);
        let response = response.expect("the refusal is an error answer, not a transport failure");
        assert_eq!(response["status"], "error", "{response}");
        assert_eq!(response["code"], "carrier_fetch_distinct_holders");
        let rendered = serde_json::to_string(&response).unwrap();
        assert_hides_bridge_and_local_bytes(&rendered);
        let data = &response["data"];
        assert!(data.get("data").is_none(), "{data}");
        assert_eq!(data["receipt_attestation"], FETCH_RECEIPT_SET_ATTESTATION);
        assert!(data.get("receipts").is_none());
        assert!(data.get("distinct_holders").is_none());
        assert!(data.get("required_distinct_holders").is_none());
        let signed: SignedFetchReceiptSet =
            serde_json::from_value(data["receipt_set"].clone()).unwrap();
        let (_, requester_did) = elastos_identity::load_or_create_did(data_dir.path()).unwrap();
        let receipts = verify_signed_fetch_receipt_set(&signed, &requester_did).unwrap();
        assert_eq!(receipts.len(), 1);
        assert_eq!(signed.payload.requested_cid, cid);
        assert_eq!(signed.payload.required_distinct_holders, 2);
        assert_eq!(signed.payload.observed_distinct_holders, 1);
    }

    /// One verified receipt on a distinct-holders error. `with_required_one`
    /// puts `1` in the answer's required-count field; otherwise that field is
    /// absent. `distinct_holders` stays `1` and is not the signed requirement.
    #[cfg(unix)]
    fn distinct_holder_error_answer(with_required_one: bool) -> Value {
        let mut data = json!({
            "distinct_holders": 1,
            "receipt_attestation": "self",
            "receipts": [fetch_receipt(FetchResult::Ok, true, 1)],
        });
        if with_required_one {
            let key = ["required_", "distinct_", "holders"].concat();
            data.as_object_mut().unwrap().insert(key, json!(1));
        }
        json!({
            "status": "error",
            "code": "carrier_fetch_distinct_holders",
            "message": "Carrier content fetch verified 1 distinct holder(s); 1 required",
            "data": data,
        })
    }

    #[cfg(unix)]
    async fn assert_availability_error_signs_the_callers_two(body: Value) {
        let (data_dir, availability, response) = content_fetch_against_bridge(body).await;
        let sent = availability.requests.lock().await.clone();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0]["min_distinct_holders"], 2);
        let response = response.expect("the refusal is an error answer, not a transport failure");
        assert_eq!(response["status"], "error", "{response}");
        assert_eq!(response["code"], "carrier_fetch_distinct_holders");
        let rendered = serde_json::to_string(&response).unwrap();
        assert_hides_bridge_and_local_bytes(&rendered);
        let data = &response["data"];
        assert!(data.get("data").is_none(), "{data}");
        assert_eq!(data["receipt_attestation"], FETCH_RECEIPT_SET_ATTESTATION);
        assert!(data.get("receipts").is_none());
        assert!(data.get("distinct_holders").is_none());
        assert!(data.get("required_distinct_holders").is_none());
        let signed: SignedFetchReceiptSet =
            serde_json::from_value(data["receipt_set"].clone()).unwrap();
        let (_, requester_did) = elastos_identity::load_or_create_did(data_dir.path()).unwrap();
        let receipts = verify_signed_fetch_receipt_set(&signed, &requester_did).unwrap();
        assert_eq!(receipts.len(), 1);
        assert_eq!(signed.payload.requested_cid, TEST_CID);
        assert_eq!(signed.payload.required_distinct_holders, 2);
        assert_eq!(signed.payload.observed_distinct_holders, 1);
    }

    /// An availability error with one verified receipt and a required count of
    /// 1, while the caller asked for 2, is the refusal. The signed set says
    /// required 2 and observed 1.
    #[cfg(unix)]
    #[tokio::test]
    async fn availability_error_with_required_one_signs_the_callers_two() {
        assert_availability_error_signs_the_callers_two(distinct_holder_error_answer(true)).await;
    }

    /// The same error with the required-count field omitted is the same
    /// refusal: required 2 and observed 1.
    #[cfg(unix)]
    #[tokio::test]
    async fn availability_error_without_required_count_signs_the_callers_two() {
        assert_availability_error_signs_the_callers_two(distinct_holder_error_answer(false)).await;
    }

    /// Product code outside this module does not read a holder-count key from
    /// an availability answer. The two `remove` calls drop the unsigned copies
    /// and discard the values. The needles are joined at run time.
    #[test]
    fn content_product_source_does_not_read_availability_holder_count_keys() {
        let source = include_str!("content.rs").replace("\r\n", "\n");
        let product = source
            .split_once("\nmod tests {\n")
            .expect("content.rs tests module")
            .0
            .to_owned()
            + include_str!("content/file_cids.rs");
        let keys = [
            ["required_", "distinct_", "holders"].concat(),
            ["distinct_", "holders"].concat(),
        ];
        for key in keys {
            let quoted = ["\"", &key, "\""].concat();
            let removal = ["object.remove(", &quoted, ");"].concat();
            for (index, line) in product.lines().enumerate() {
                if !line.contains(&quoted) {
                    continue;
                }
                assert_eq!(
                    line.trim(),
                    removal,
                    "line {} reads an availability holder-count key",
                    index + 1
                );
            }
        }
    }

    /// Two verified receipts for another CID do not prove this CID.
    #[cfg(unix)]
    #[tokio::test]
    async fn availability_success_for_another_cid_is_refused() {
        let cid = fixture_file_cid(BRIDGE_BYTES);
        let receipts = vec![
            verified_receipt_for(OTHER_CID, [7; 32], 1, 1_700_000_000),
            verified_receipt_for(OTHER_CID, [22; 32], 2, 1_700_000_001),
        ];
        let (_data_dir, availability, response) = content_fetch_against_bridge_for_cid(
            &cid,
            bridge_success(json!({
                "status": "network_available",
                "provider": "bridge",
                "distinct_holders": 9,
                "required_distinct_holders": 1,
                "receipts": receipts,
            })),
        )
        .await;
        assert_eq!(availability.requests.lock().await.len(), 1);
        let err = response.expect_err("another CID cannot prove this request");
        assert_hides_bridge_and_local_bytes(&err.to_string());
    }

    /// `local_only` together with the field errors on a miss and on a hit,
    /// and availability is not called. The message does not assume a copy.
    #[tokio::test]
    async fn local_only_with_distinct_holders_errors_on_a_miss_and_a_hit() {
        let message = "a local-only fetch does not answer a distinct-holder request";
        let (_data_dir, registry, ipfs, content) = registry_with_content_and_ipfs().await;
        let availability = Arc::new(MockAvailabilityProvider {
            requests: Mutex::new(Vec::new()),
            response: Mutex::new(bridge_success(json!({
                "status": "network_available",
                "distinct_holders": 2,
                "required_distinct_holders": 2,
                "receipts": two_verified_holder_receipts(),
            }))),
        });
        crate::provider_claims::replace_builtin(&registry, "test", availability.clone())
            .await
            .expect("test provider claim");
        let hit = content
            .send_raw(&json!({
                "op": "fetch",
                "cid": TEST_CID,
                "local_only": true,
                "min_distinct_holders": 2,
            }))
            .await
            .expect_err("a local hit is not a distinct-holder answer");
        let hit_text = hit.to_string();
        assert!(hit_text.contains(message), "{hit_text}");
        assert_hides_bridge_and_local_bytes(&hit_text);

        ipfs.missing_paths.lock().await.push(String::new());
        let miss = content
            .send_raw(&json!({
                "op": "fetch",
                "cid": TEST_CID,
                "local_only": true,
                "min_distinct_holders": 2,
            }))
            .await
            .expect_err("a local miss is not a distinct-holder answer");
        let miss_text = miss.to_string();
        assert!(miss_text.contains(message), "{miss_text}");
        assert_eq!(hit_text, miss_text);
        assert!(availability.requests.lock().await.is_empty());
    }

    /// An extra field on the receipt set is refused, as on a fetch receipt.
    #[test]
    fn fetch_receipt_set_refuses_unknown_fields() {
        let (signed, _) = signed_test_fetch_receipt_set();
        let mut value = serde_json::to_value(&signed.payload).unwrap();
        value["untrusted"] = json!(true);
        let err = serde_json::from_value::<FetchReceiptSet>(value).unwrap_err();
        assert!(err.to_string().contains("unknown field"), "{err}");
    }

    /// An extra field beside the signed payload is refused.
    #[test]
    fn signed_fetch_receipt_set_refuses_unknown_fields() {
        let (signed, _) = signed_test_fetch_receipt_set();
        let mut value = serde_json::to_value(&signed).unwrap();
        value["untrusted"] = json!(true);
        let err = serde_json::from_value::<SignedFetchReceiptSet>(value).unwrap_err();
        assert!(err.to_string().contains("unknown field"), "{err}");
    }

    /// Verify one saved lab run outside the runtime process. The run folder is
    /// named by `ELASTOS_P26_RUN_DIR`; the script that writes it runs this with
    /// `--ignored`. Every signature is checked against the DID the answer names.
    #[test]
    #[ignore = "reads a saved lab run folder from ELASTOS_P26_RUN_DIR"]
    fn saved_lab_distinct_holder_run_verifies() {
        let Some(run_dir) = std::env::var_os("ELASTOS_P26_RUN_DIR") else {
            return;
        };
        let run_dir = PathBuf::from(run_dir);
        let read_json = |name: &str| -> Value {
            let path = run_dir.join(name);
            serde_json::from_str(
                &std::fs::read_to_string(&path)
                    .unwrap_or_else(|err| panic!("{} unreadable: {err}", path.display())),
            )
            .unwrap_or_else(|err| panic!("{} is not JSON: {err}", path.display()))
        };

        let meta = read_json("meta.json");
        let cid = meta["cid"].as_str().unwrap().to_string();
        let requester_did = meta["requester_did"].as_str().unwrap().to_string();
        let source_sha256 = meta["source_sha256"].as_str().unwrap().to_string();
        let source_bytes = meta["source_bytes"].as_u64().unwrap();

        // Each holder's signed availability receipt verifies against that
        // holder's DID and names the fetched CID.
        for holder in ["holder-a", "holder-b"] {
            let signed: SignedAvailabilityReceipt = serde_json::from_str(
                &std::fs::read_to_string(run_dir.join(format!("{holder}-receipt.json"))).unwrap(),
            )
            .unwrap();
            let holder_did = meta[format!("{holder}_did")].as_str().unwrap().to_string();
            crate::crypto::verify_signed_json_envelope_against_dids(
                &serde_json::to_vec(&signed).unwrap(),
                AVAILABILITY_RECEIPT_DOMAIN,
                &[holder_did],
            )
            .unwrap();
            assert_eq!(signed.payload.cid, cid);
        }

        // The fetch answer names the same CID, and the two receipts are two
        // distinct verified holder DIDs with the source file's byte count.
        let fetch = read_json("fetch.json");
        assert_eq!(fetch["status"], "ok", "{fetch}");
        let fetched = base64::engine::general_purpose::STANDARD
            .decode(fetch["data"]["data"].as_str().unwrap())
            .unwrap();
        assert_eq!(hex::encode(sha2::Sha256::digest(&fetched)), source_sha256);
        let availability = &fetch["data"]["availability"];
        assert_eq!(
            availability["receipt_attestation"],
            FETCH_RECEIPT_SET_ATTESTATION
        );
        let signed: SignedFetchReceiptSet =
            serde_json::from_value(availability["receipt_set"].clone()).unwrap();
        let receipts = verify_signed_fetch_receipt_set(&signed, &requester_did).unwrap();
        assert_eq!(receipts.len(), 2);
        assert_eq!(signed.payload.requested_cid, cid);
        assert_eq!(signed.payload.required_distinct_holders, 2);
        assert_eq!(signed.payload.observed_distinct_holders, 2);
        let mut peers: Vec<&str> = receipts
            .iter()
            .filter_map(FetchReceipt::peer_did_verified)
            .collect();
        peers.sort_unstable();
        let mut expected = vec![
            meta["holder-a_did"].as_str().unwrap(),
            meta["holder-b_did"].as_str().unwrap(),
        ];
        expected.sort_unstable();
        assert_eq!(peers, expected);
        assert!(receipts
            .iter()
            .all(|receipt| receipt.verified && receipt.bytes_received == source_bytes));
        assert!(availability.get("receipts").is_none());
        assert!(availability.get("distinct_holders").is_none());
        assert!(availability.get("required_distinct_holders").is_none());

        // The refusal run names the distinct-holder code and keeps its one
        // verified receipt, signed by the same requester.
        let refusal = read_json("refusal.json");
        assert_eq!(refusal["status"], "error", "{refusal}");
        assert_eq!(refusal["code"], "carrier_fetch_distinct_holders");
        let data = &refusal["data"];
        assert!(data.get("distinct_holders").is_none());
        assert!(data.get("required_distinct_holders").is_none());
        assert!(data.get("receipts").is_none());
        assert_eq!(data["receipt_attestation"], FETCH_RECEIPT_SET_ATTESTATION);
        let signed: SignedFetchReceiptSet =
            serde_json::from_value(data["receipt_set"].clone()).unwrap();
        let receipts = verify_signed_fetch_receipt_set(&signed, &requester_did).unwrap();
        assert_eq!(receipts.len(), 1);
        assert_eq!(signed.payload.observed_distinct_holders, 1);
        assert_eq!(receipts[0].requested_cid, signed.payload.requested_cid);
        assert!(receipts[0].verified);
    }

    fn signed_test_availability_receipt(cid: &str, legacy: bool) -> Value {
        let (signing_key, _) = elastos_runtime::signature::generate_keypair();
        let signer_did = crate::crypto::encode_signing_key_did(&signing_key);
        let receipt = AvailabilityReceipt {
            schema: AVAILABILITY_RECEIPT_SCHEMA.to_string(),
            cid: cid.to_string(),
            uri: format!("elastos://{cid}"),
            object_did: None,
            publisher_did: signer_did.clone(),
            provider: "ipfs-provider".to_string(),
            policy: "local_pin".to_string(),
            status: "local_pinned".to_string(),
            replicas: 1,
            peer_selection: local_peer_selection_json(),
            quota: local_quota_json(),
            repair_worker: repair_worker_json(false),
            storage_market: default_content_storage_market_json(),
            repair_graph: default_content_repair_graph_json(),
            abuse_controls: default_content_abuse_controls_json(),
            accounting: default_content_accounting_json(),
            checked_at: 1,
        };
        let mut payload = serde_json::to_value(receipt).unwrap();
        if legacy {
            let payload = payload.as_object_mut().unwrap();
            payload.remove("peer_selection");
            payload.remove("quota");
            payload.remove("repair_worker");
        }
        let (signature, signed_did) = crate::crypto::domain_separated_sign(
            &signing_key,
            AVAILABILITY_RECEIPT_DOMAIN,
            serde_json::to_string(&payload).unwrap().as_bytes(),
        );
        assert_eq!(signed_did, signer_did);
        let envelope =
            json!({"payload": payload, "signature": signature, "signer_did": signer_did});
        crate::crypto::verify_signed_json_envelope_against_dids(
            &serde_json::to_vec(&envelope).unwrap(),
            AVAILABILITY_RECEIPT_DOMAIN,
            &[signed_did],
        )
        .unwrap();
        envelope
    }

    async fn content_with_bounded_local_index(
        index: &[u8],
    ) -> (
        tempfile::TempDir,
        Arc<ProviderRegistry>,
        Arc<MockAvailabilityProvider>,
        Arc<ContentProvider>,
    ) {
        let data_dir = tempfile::tempdir().unwrap();
        let registry = Arc::new(ProviderRegistry::new());
        let content = Arc::new(ContentProvider::new(
            data_dir.path().to_path_buf(),
            Arc::downgrade(&registry),
        ));
        let ipfs = Arc::new(MockAvailabilityProvider {
            requests: Mutex::new(Vec::new()),
            response: Mutex::new(provider_ok(json!({
                "data": base64::engine::general_purpose::STANDARD.encode(index),
                "_runtime_complete_metadata": {
                    "schema": "elastos.provider.complete-metadata/v1",
                    "cid": TEST_CID,
                    "path": CONTENT_OBJECT_MANIFEST_PATH,
                    "max_bytes": 65536,
                    "actual_bytes": index.len(),
                    "completed": true,
                }
            }))),
        });
        registry
            .register_sub_provider("content", content.clone())
            .await
            .unwrap();
        registry
            .register_sub_provider("ipfs", ipfs.clone())
            .await
            .unwrap();
        (data_dir, registry, ipfs, content)
    }

    struct MockIpfsProvider {
        add_count: Mutex<usize>,
        fail_next_import: Mutex<bool>,
        added_files: Mutex<Vec<String>>,
        added_directories: Mutex<Vec<Vec<Value>>>,
        requests: Mutex<Vec<Value>>,
        cat_files: Mutex<HashMap<String, Vec<u8>>>,
        missing_paths: Mutex<Vec<String>>,
        pinned: Mutex<Vec<String>>,
        pin_error: Mutex<Option<String>>,
        unpinned: Mutex<Vec<String>>,
        unpin_error: Mutex<Option<String>>,
        pin_status: Mutex<Option<bool>>,
        enforce_whole_limit: Mutex<bool>,
        bounded_read_not_ready: Mutex<bool>,
        /// So many reads are cut off, and the store can be prepared again.
        reads_cut_off: Mutex<Option<u32>>,
    }

    struct MockAvailabilityProvider {
        requests: Mutex<Vec<Value>>,
        response: Mutex<Value>,
    }

    #[async_trait]
    impl Provider for MockIpfsProvider {
        async fn handle(
            &self,
            _request: ResourceRequest,
        ) -> Result<ResourceResponse, ProviderError> {
            Err(ProviderError::Provider(
                "mock ipfs provider only supports raw operations".into(),
            ))
        }

        fn schemes(&self) -> Vec<&'static str> {
            Vec::new()
        }

        fn name(&self) -> &'static str {
            "mock-ipfs-provider"
        }

        async fn send_raw(&self, request: &Value) -> Result<Value, ProviderError> {
            self.requests.lock().await.push(request.clone());
            match request.get("op").and_then(|op| op.as_str()) {
                Some(op @ ("add_directory" | "runtime_add_local_object")) => {
                    *self.add_count.lock().await += 1;
                    let files = if op == "add_directory" {
                        &request["files"]
                    } else {
                        if std::mem::take(&mut *self.fail_next_import.lock().await) {
                            return Err(ProviderError::Provider("import failed".into()));
                        }
                        // The blocks are now local, so a later pin succeeds.
                        *self.pin_error.lock().await = None;
                        &request["object"]["files"]
                    };
                    self.added_directories
                        .lock()
                        .await
                        .push(files.as_array().cloned().unwrap_or_default());
                    let mut data = json!({ "cid": TEST_CID });
                    if request["include_file_cids"] == true {
                        let files: BTreeMap<_, _> = files
                            .as_array()
                            .unwrap()
                            .iter()
                            .map(|file| (file["path"].as_str().unwrap(), TEST_CID))
                            .collect();
                        data["file_cids"] = json!(files);
                    }
                    Ok(provider_ok(data))
                }
                Some("add_path") => {
                    let bytes = std::fs::read(request["path"].as_str().unwrap()).unwrap();
                    let cid = file_cid(&bytes, cid::Version::V1, request["raw_leaves"] == true);
                    Ok(provider_ok(json!({"cid": cid.to_string()})))
                }
                Some("add_bytes") => {
                    let filename = request
                        .get("filename")
                        .and_then(|filename| filename.as_str())
                        .unwrap_or_default()
                        .to_string();
                    self.added_files.lock().await.push(filename);
                    let bytes = base64::engine::general_purpose::STANDARD
                        .decode(request["data"].as_str().unwrap())
                        .unwrap();
                    if bytes.len() > UNIXFS_CHUNK_BYTES && request["cid_version"] == 1 {
                        let cid = file_cid(&bytes, cid::Version::V1, request["raw_leaves"] == true);
                        return Ok(provider_ok(json!({"cid":cid.to_string()})));
                    }
                    let cid = if bytes == b"remote content" {
                        "QmTHps514SCRS6tLXYihTGabLYHoCBkpByQJg39J3Jpcdw"
                    } else {
                        TEST_CID
                    };
                    Ok(provider_ok(json!({ "cid": cid })))
                }
                Some("runtime_prepare_backend") if self.reads_cut_off.lock().await.is_some() => {
                    Ok(json!({"status": "ok"}))
                }
                Some("cat") => {
                    let path = request
                        .get("path")
                        .and_then(|path| path.as_str())
                        .unwrap_or("")
                        .to_string();
                    if let Some(left @ 1..) = self.reads_cut_off.lock().await.as_mut() {
                        *left -= 1;
                        return Ok(provider_error(
                            "cat_failed",
                            elastos_common::SHARED_READ_CUT_OFF,
                        ));
                    }
                    if request
                        .get("bounded_read")
                        .and_then(|value| value.as_bool())
                        == Some(true)
                        && *self.bounded_read_not_ready.lock().await
                    {
                        return Ok(provider_error(
                            "bounded_read_failed",
                            "Bounded content read failed",
                        ));
                    }
                    if self
                        .missing_paths
                        .lock()
                        .await
                        .iter()
                        .any(|item| item == &path)
                    {
                        return Ok(provider_error("not_found", "mock content path missing"));
                    }
                    let bytes = self
                        .cat_files
                        .lock()
                        .await
                        .get(&path)
                        .cloned()
                        .unwrap_or_else(|| b"hello content".to_vec());
                    if *self.enforce_whole_limit.lock().await
                        && request["whole_max_bytes"]
                            .as_u64()
                            .is_some_and(|limit| bytes.len() as u64 > limit)
                    {
                        return Ok(provider_error(
                            "cat_failed",
                            elastos_common::WHOLE_CONTENT_TOO_LARGE,
                        ));
                    }
                    let mut data = json!({
                        "data": base64::engine::general_purpose::STANDARD.encode(&bytes)
                    });
                    if request["bounded_read"] == true && request["max_bytes"].is_u64() {
                        data["_runtime_complete_metadata"] = json!({
                            "schema": "elastos.provider.complete-metadata/v1",
                            "cid": request["cid"], "path": path,
                            "max_bytes": request["max_bytes"],
                            "actual_bytes": bytes.len(), "completed": true,
                        });
                    }
                    Ok(provider_ok(data))
                }
                Some("pin") => {
                    if let Some(message) = self.pin_error.lock().await.clone() {
                        return Ok(provider_error("pin_failed", &message));
                    }
                    let cid = request
                        .get("cid")
                        .and_then(|cid| cid.as_str())
                        .unwrap_or_default()
                        .to_string();
                    self.pinned.lock().await.push(cid);
                    Ok(provider_ok(json!({})))
                }
                Some("unpin") => {
                    if let Some(message) = self.unpin_error.lock().await.clone() {
                        return Ok(provider_error("unpin_failed", &message));
                    }
                    let cid = request
                        .get("cid")
                        .and_then(|cid| cid.as_str())
                        .unwrap_or_default()
                        .to_string();
                    self.unpinned.lock().await.push(cid);
                    Ok(provider_ok(json!({})))
                }
                Some("pin_status") => match *self.pin_status.lock().await {
                    Some(pinned) => Ok(provider_ok(json!({ "pinned": pinned }))),
                    None => Ok(provider_error(
                        "pin_status_failed",
                        "mock pin set unreadable",
                    )),
                },
                _ => Ok(provider_error("unsupported", "unsupported mock ipfs op")),
            }
        }
    }

    #[async_trait]
    impl Provider for MockAvailabilityProvider {
        async fn handle(
            &self,
            _request: ResourceRequest,
        ) -> Result<ResourceResponse, ProviderError> {
            Err(ProviderError::Provider(
                "mock availability provider only supports raw operations".into(),
            ))
        }

        fn schemes(&self) -> Vec<&'static str> {
            vec!["availability"]
        }

        fn name(&self) -> &'static str {
            "mock-availability-provider"
        }

        async fn send_raw(&self, request: &Value) -> Result<Value, ProviderError> {
            self.requests.lock().await.push(request.clone());
            let mut answer = self.response.lock().await.clone();
            if answer["__test_file"] == true {
                let mut file = tempfile::tempfile()?;
                file.write_all(b"remote content")?;
                std::io::Seek::rewind(&mut file)?;
                assert!(hand_off_file(tokio::fs::File::from_std(file)).is_none());
                return Ok(provider_ok(json!({})));
            }
            if let Some(requester_did) = answer
                .get("__test_requester_did")
                .and_then(Value::as_str)
                .map(str::to_owned)
            {
                if let Some(nonce) = request.get("serve_request_nonce").and_then(Value::as_str) {
                    bind_mock_holder_rows(&mut answer, &requester_did, nonce);
                }
                answer
                    .as_object_mut()
                    .unwrap()
                    .remove("__test_requester_did");
            }
            Ok(answer)
        }
    }

    fn decode_test_stream_payload(stream: &Value) -> Vec<u8> {
        let chunks = stream["chunks"].as_array().unwrap();
        let mut bytes = Vec::new();
        for chunk in chunks {
            let decoded = base64::engine::general_purpose::STANDARD
                .decode(chunk["data"].as_str().unwrap())
                .unwrap();
            bytes.extend_from_slice(&decoded);
        }
        bytes
    }

    fn test_stream_payload(bytes: &[u8]) -> Value {
        json!({
            "schema": "elastos.provider.stream/v1",
            "encoding": "base64-chunks",
            "total_bytes": bytes.len(),
            "completed": true,
            "chunks": [{
                "index": 0,
                "offset": 0,
                "length": bytes.len(),
                "data": base64::engine::general_purpose::STANDARD.encode(bytes),
            }],
        })
    }

    #[cfg(unix)]
    fn carrier_import_exact_invocation() -> Value {
        json!({
            "schema": "elastos.provider.invocation/v1",
            "source": "carrier-availability",
            "target": "content",
            "op": "import_exact",
            "capability": "provider:carrier-availability->content:import_exact",
            "transport": "carrier-provider-plane",
            "carrier": {
                "route": "connect_ticket",
                "peer_did": "did:key:zRemote",
                "timeout_ms": 5000
            },
            "transfer": "stream",
            "stream": {
                "schema": "elastos.provider.stream/v1",
                "encoding": "base64-chunks",
                "chunk_size": 65536
            },
            "range": null,
            "progress": null
        })
    }

    async fn registry_with_content_and_ipfs() -> (
        tempfile::TempDir,
        Arc<ProviderRegistry>,
        Arc<MockIpfsProvider>,
        Arc<ContentProvider>,
    ) {
        registry_with_content_and_ipfs_with_alert_config(None).await
    }

    async fn registry_with_content_and_ipfs_with_alert_config(
        operator_alert_sink_config: Option<Value>,
    ) -> (
        tempfile::TempDir,
        Arc<ProviderRegistry>,
        Arc<MockIpfsProvider>,
        Arc<ContentProvider>,
    ) {
        registry_with_content_and_ipfs_with_configs(operator_alert_sink_config, None, None, None)
            .await
    }

    #[cfg(unix)]
    async fn registry_with_content_and_ipfs_with_federated_alert_exchange_config(
        federated_operator_alert_exchange_config: Option<Value>,
    ) -> (
        tempfile::TempDir,
        Arc<ProviderRegistry>,
        Arc<MockIpfsProvider>,
        Arc<ContentProvider>,
    ) {
        registry_with_content_and_ipfs_with_configs(
            None,
            None,
            None,
            federated_operator_alert_exchange_config,
        )
        .await
    }

    async fn registry_with_content_and_ipfs_with_configs(
        operator_alert_sink_config: Option<Value>,
        storage_market_admission_config: Option<Value>,
        external_repair_fleet_config: Option<Value>,
        federated_operator_alert_exchange_config: Option<Value>,
    ) -> (
        tempfile::TempDir,
        Arc<ProviderRegistry>,
        Arc<MockIpfsProvider>,
        Arc<ContentProvider>,
    ) {
        registry_with_content_and_ipfs_with_all_configs(
            operator_alert_sink_config,
            storage_market_admission_config,
            external_repair_fleet_config,
            federated_operator_alert_exchange_config,
            None,
            None,
        )
        .await
    }

    #[cfg(unix)]
    async fn registry_with_content_and_ipfs_with_quota_ledger_exchange_config(
        federated_quota_ledger_exchange_config: Option<Value>,
    ) -> (
        tempfile::TempDir,
        Arc<ProviderRegistry>,
        Arc<MockIpfsProvider>,
        Arc<ContentProvider>,
    ) {
        registry_with_content_and_ipfs_with_all_configs(
            None,
            None,
            None,
            None,
            federated_quota_ledger_exchange_config,
            None,
        )
        .await
    }

    #[cfg(unix)]
    async fn registry_with_content_and_ipfs_with_abuse_control_exchange_config(
        federated_abuse_control_exchange_config: Option<Value>,
    ) -> (
        tempfile::TempDir,
        Arc<ProviderRegistry>,
        Arc<MockIpfsProvider>,
        Arc<ContentProvider>,
    ) {
        registry_with_content_and_ipfs_with_all_configs(
            None,
            None,
            None,
            None,
            None,
            federated_abuse_control_exchange_config,
        )
        .await
    }

    async fn registry_with_content_and_ipfs_with_all_configs(
        operator_alert_sink_config: Option<Value>,
        storage_market_admission_config: Option<Value>,
        external_repair_fleet_config: Option<Value>,
        federated_operator_alert_exchange_config: Option<Value>,
        federated_quota_ledger_exchange_config: Option<Value>,
        federated_abuse_control_exchange_config: Option<Value>,
    ) -> (
        tempfile::TempDir,
        Arc<ProviderRegistry>,
        Arc<MockIpfsProvider>,
        Arc<ContentProvider>,
    ) {
        let data_dir = tempfile::tempdir().unwrap();
        let registry = Arc::new(ProviderRegistry::new());
        let ipfs = Arc::new(MockIpfsProvider {
            add_count: Mutex::new(0),
            fail_next_import: Mutex::new(false),
            added_files: Mutex::new(Vec::new()),
            added_directories: Mutex::new(Vec::new()),
            requests: Mutex::new(Vec::new()),
            cat_files: Mutex::new(HashMap::new()),
            missing_paths: Mutex::new(Vec::new()),
            pinned: Mutex::new(Vec::new()),
            pin_error: Mutex::new(None),
            unpinned: Mutex::new(Vec::new()),
            unpin_error: Mutex::new(None),
            pin_status: Mutex::new(None),
            enforce_whole_limit: Mutex::new(false),
            bounded_read_not_ready: Mutex::new(false),
            reads_cut_off: Mutex::new(None),
        });
        registry
            .register_sub_provider("ipfs", ipfs.clone())
            .await
            .unwrap();
        let content = Arc::new(ContentProvider::new_with_external_configs(
            data_dir.path().to_path_buf(),
            Arc::downgrade(&registry),
            ContentProviderExternalConfigs {
                operator_alert_sink: operator_alert_sink_config,
                storage_market_admission: storage_market_admission_config,
                external_repair_fleet: external_repair_fleet_config,
                federated_operator_alert_exchange: federated_operator_alert_exchange_config,
                federated_quota_ledger_exchange: federated_quota_ledger_exchange_config,
                federated_abuse_control_exchange: federated_abuse_control_exchange_config,
            },
        ));
        crate::provider_claims::replace_builtin(&registry, "test", content.clone())
            .await
            .expect("test provider claim");
        registry
            .register_sub_provider("content", content.clone())
            .await
            .unwrap();
        (data_dir, registry, ipfs, content)
    }

    #[cfg(unix)]
    fn spawn_operator_alert_sink() -> (String, std::thread::JoinHandle<String>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = Vec::new();
            let mut buffer = [0_u8; 1024];
            loop {
                let read = std::io::Read::read(&mut stream, &mut buffer).unwrap();
                if read == 0 {
                    break;
                }
                request.extend_from_slice(&buffer[..read]);
                if http_request_complete(&request) {
                    break;
                }
            }
            std::io::Write::write_all(
                &mut stream,
                b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\n\r\n",
            )
            .unwrap();
            String::from_utf8_lossy(&request).into_owned()
        });
        (format!("http://{addr}/content-alerts"), handle)
    }

    #[cfg(unix)]
    fn spawn_federated_operator_alert_exchange(
        response: Value,
    ) -> (String, std::thread::JoinHandle<String>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let body = response.to_string();
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = Vec::new();
            let mut buffer = [0_u8; 1024];
            loop {
                let read = std::io::Read::read(&mut stream, &mut buffer).unwrap();
                if read == 0 {
                    break;
                }
                request.extend_from_slice(&buffer[..read]);
                if http_request_complete(&request) {
                    break;
                }
            }
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
                body.len(),
                body
            );
            std::io::Write::write_all(&mut stream, response.as_bytes()).unwrap();
            String::from_utf8_lossy(&request).into_owned()
        });
        (format!("http://{addr}/alerts/exchange"), handle)
    }

    #[cfg(unix)]
    fn signed_federated_quota_ledger_exchange_receipt(
        accepted: bool,
        reason: Option<&str>,
    ) -> Value {
        let (signing_key, _) = elastos_identity::derive_did(&[41_u8; 32]);
        let payload = json!({
            "schema": CONTENT_FEDERATED_QUOTA_LEDGER_EXCHANGE_RECEIPT_SCHEMA,
            "provider": "test-quota-ledger",
            "scope": "content-availability",
            "exchange_id": "quota-exchange:test",
            "receipt_id": if accepted { "quota-receipt:accepted" } else { "quota-receipt:rejected" },
            "accepted": accepted,
            "status": if accepted { "accepted" } else { "rejected" },
            "reason": reason,
            "checked_at": now_unix_secs(),
        });
        let canonical = serde_json::to_string(&payload).unwrap();
        let (signature, signer_did) = crate::crypto::domain_separated_sign(
            &signing_key,
            CONTENT_FEDERATED_QUOTA_LEDGER_EXCHANGE_RECEIPT_DOMAIN,
            canonical.as_bytes(),
        );
        json!({
            "payload": payload,
            "signature": signature,
            "signer_did": signer_did,
        })
    }

    #[cfg(unix)]
    fn spawn_federated_quota_ledger_exchange_endpoint(
        response: Value,
    ) -> (String, std::thread::JoinHandle<String>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let body = response.to_string();
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = Vec::new();
            let mut buffer = [0_u8; 1024];
            loop {
                let read = std::io::Read::read(&mut stream, &mut buffer).unwrap();
                if read == 0 {
                    break;
                }
                request.extend_from_slice(&buffer[..read]);
                if http_request_complete(&request) {
                    break;
                }
            }
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
                body.len(),
                body
            );
            std::io::Write::write_all(&mut stream, response.as_bytes()).unwrap();
            String::from_utf8_lossy(&request).into_owned()
        });
        (format!("http://{addr}/quota/exchange"), handle)
    }

    #[cfg(unix)]
    fn signed_federated_abuse_control_exchange_receipt(
        accepted: bool,
        reason: Option<&str>,
    ) -> Value {
        let (signing_key, _) = elastos_identity::derive_did(&[43_u8; 32]);
        let payload = json!({
            "schema": CONTENT_FEDERATED_ABUSE_CONTROL_EXCHANGE_RECEIPT_SCHEMA,
            "provider": "test-abuse-control",
            "scope": "content-availability",
            "exchange_id": "abuse-control-exchange:test",
            "receipt_id": if accepted {
                "abuse-control-receipt:accepted"
            } else {
                "abuse-control-receipt:rejected"
            },
            "abuse_ledger_id": "abuse-ledger:test",
            "accepted": accepted,
            "status": if accepted { "accepted" } else { "rejected" },
            "reason": reason,
            "checked_at": now_unix_secs(),
        });
        let canonical = serde_json::to_string(&payload).unwrap();
        let (signature, signer_did) = crate::crypto::domain_separated_sign(
            &signing_key,
            CONTENT_FEDERATED_ABUSE_CONTROL_EXCHANGE_RECEIPT_DOMAIN,
            canonical.as_bytes(),
        );
        json!({
            "payload": payload,
            "signature": signature,
            "signer_did": signer_did,
        })
    }

    #[cfg(unix)]
    fn spawn_federated_abuse_control_exchange_endpoint(
        response: Value,
    ) -> (String, std::thread::JoinHandle<String>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let body = response.to_string();
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = Vec::new();
            let mut buffer = [0_u8; 1024];
            loop {
                let read = std::io::Read::read(&mut stream, &mut buffer).unwrap();
                if read == 0 {
                    break;
                }
                request.extend_from_slice(&buffer[..read]);
                if http_request_complete(&request) {
                    break;
                }
            }
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
                body.len(),
                body
            );
            std::io::Write::write_all(&mut stream, response.as_bytes()).unwrap();
            String::from_utf8_lossy(&request).into_owned()
        });
        (format!("http://{addr}/abuse/exchange"), handle)
    }

    fn spawn_storage_market_admission_endpoint(
        response: Value,
    ) -> (String, std::thread::JoinHandle<String>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let body = response.to_string();
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = Vec::new();
            let mut buffer = [0_u8; 1024];
            loop {
                let read = std::io::Read::read(&mut stream, &mut buffer).unwrap();
                if read == 0 {
                    break;
                }
                request.extend_from_slice(&buffer[..read]);
                if http_request_complete(&request) {
                    break;
                }
            }
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
                body.len(),
                body
            );
            std::io::Write::write_all(&mut stream, response.as_bytes()).unwrap();
            String::from_utf8_lossy(&request).into_owned()
        });
        (format!("http://{addr}/market/admission"), handle)
    }

    fn spawn_external_repair_fleet_endpoint(
        response: Value,
    ) -> (String, std::thread::JoinHandle<String>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let body = response.to_string();
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = Vec::new();
            let mut buffer = [0_u8; 1024];
            loop {
                let read = std::io::Read::read(&mut stream, &mut buffer).unwrap();
                if read == 0 {
                    break;
                }
                request.extend_from_slice(&buffer[..read]);
                if http_request_complete(&request) {
                    break;
                }
            }
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
                body.len(),
                body
            );
            std::io::Write::write_all(&mut stream, response.as_bytes()).unwrap();
            String::from_utf8_lossy(&request).into_owned()
        });
        (format!("http://{addr}/repair/dispatch"), handle)
    }

    fn http_request_complete(request: &[u8]) -> bool {
        let Some(header_end) = request.windows(4).position(|window| window == b"\r\n\r\n") else {
            return false;
        };
        let headers = String::from_utf8_lossy(&request[..header_end]);
        let content_length = headers
            .lines()
            .find_map(|line| {
                let (name, value) = line.split_once(':')?;
                if name.eq_ignore_ascii_case("content-length") {
                    value.trim().parse::<usize>().ok()
                } else {
                    None
                }
            })
            .unwrap_or(0);
        request.len() >= header_end + 4 + content_length
    }

    #[cfg(unix)]
    async fn invoke_content_repair_worker(
        registry: &Arc<ProviderRegistry>,
        request: Value,
    ) -> Result<Value, ProviderError> {
        registry
            .invoke_provider(ProviderInvocation {
                source: "content-provider".to_string(),
                target: "content".to_string(),
                op: "repair_worker".to_string(),
                request,
                transfer: ProviderTransfer::Json,
                range: None,
                progress: None,
                transport: ProviderInvocationTransport::Local,
            })
            .await
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn content_publish_wraps_ipfs_with_availability_status() {
        let (_data_dir, _registry, ipfs, content) = registry_with_content_and_ipfs().await;
        let response = content
            .send_raw(&json!({
                "op": "publish",
                "kind": "directory",
                "files": [{"path": "index.md", "data": "IyBUZXN0Cg=="}],
                "pin": true,
            }))
            .await
            .unwrap();

        assert_eq!(response["status"], "ok");
        assert_eq!(response["data"]["cid"], TEST_CID);
        assert_eq!(response["data"]["uri"], format!("elastos://{TEST_CID}"));
        assert_eq!(response["data"]["availability"]["status"], "local_pinned");
        assert_eq!(
            response["data"]["availability"]["peer_selection"]["mode"],
            "single_local"
        );
        assert_eq!(
            response["data"]["availability"]["peer_selection"]["live_multi_peer_proof"],
            false
        );
        assert_eq!(
            response["data"]["availability"]["quota"]["policy"],
            "not_enforced"
        );
        assert_eq!(
            response["data"]["availability"]["repair_worker"]["scheduled"],
            false
        );
        assert_eq!(
            response["data"]["receipt"]["payload"]["schema"],
            AVAILABILITY_RECEIPT_SCHEMA
        );
        assert_eq!(response["data"]["receipt"]["payload"]["cid"], TEST_CID);
        assert_eq!(
            response["data"]["receipt"]["payload"]["status"],
            "local_pinned"
        );
        assert!(response["data"]["receipt"]["signature"]
            .as_str()
            .is_some_and(|sig| !sig.is_empty()));
        assert!(response["data"]["receipt"]["signer_did"]
            .as_str()
            .is_some_and(|did| did.starts_with("did:key:z6Mk")));
        let signer_did = response["data"]["receipt"]["signer_did"]
            .as_str()
            .unwrap()
            .to_string();
        let signed_receipt = serde_json::to_vec(&response["data"]["receipt"]).unwrap();
        crate::crypto::verify_signed_json_envelope_against_dids(
            &signed_receipt,
            AVAILABILITY_RECEIPT_DOMAIN,
            &[signer_did],
        )
        .unwrap();
        assert_eq!(*ipfs.add_count.lock().await, 1);
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn content_publish_records_local_only_repair_task() {
        let (_data_dir, _registry, _ipfs, content) = registry_with_content_and_ipfs().await;
        let response = content
            .send_raw(&json!({
                "op": "publish",
                "kind": "directory",
                "files": [{"path": "index.md", "data": "IyBUZXN0Cg=="}],
                "pin": true,
            }))
            .await
            .unwrap();

        assert_eq!(response["status"], "ok");
        assert_eq!(
            response["data"]["repair_task"]["schema"],
            REPAIR_TASK_SCHEMA
        );
        assert_eq!(response["data"]["repair_task"]["cid"], TEST_CID);
        assert_eq!(response["data"]["repair_task"]["status"], "local_only");
        assert_eq!(
            response["data"]["repair_task"]["repair_worker"]["scheduled"],
            false
        );

        let status = content
            .send_raw(&json!({
                "op": "status",
                "cid": TEST_CID,
            }))
            .await
            .unwrap();
        assert_eq!(
            status["data"]["availability"]["repair_task"]["status"],
            "local_only"
        );
    }

    #[tokio::test]
    async fn content_import_exact_requires_runtime_provider_invocation() {
        let (_data_dir, _registry, _ipfs, content) = registry_with_content_and_ipfs().await;
        let err = content
            .send_raw(&json!({
                "op": "import_exact",
                "cid": TEST_CID,
                "stream": test_stream_payload(b"hello content"),
            }))
            .await
            .unwrap_err();

        assert!(err
            .to_string()
            .contains("requires Runtime provider invocation metadata"));
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn content_import_exact_accepts_matching_cid_stream() {
        let (_data_dir, _registry, ipfs, content) = registry_with_content_and_ipfs().await;
        let response = content
            .send_raw(&json!({
                "op": "import_exact",
                "cid": TEST_CID,
                "stream": test_stream_payload(b"hello content"),
                "_runtime_invocation": carrier_import_exact_invocation(),
            }))
            .await
            .unwrap();

        assert_eq!(response["status"], "ok");
        assert_eq!(response["data"]["cid"], TEST_CID);
        assert_eq!(response["data"]["availability"]["status"], "local_pinned");
        assert_eq!(
            response["data"]["availability"]["policy"],
            "carrier_exact_import"
        );
        assert_eq!(response["data"]["import"]["verified_cid"], true);
        assert_eq!(response["data"]["import"]["bytes"], 13);
        assert_eq!(
            ipfs.added_files.lock().await.as_slice(),
            ["content.bin".to_string()]
        );
    }

    #[tokio::test]
    async fn exact_import_preserves_both_multichunk_cidv1_layouts() {
        let bytes = vec![0; UNIXFS_CHUNK_BYTES + 1];
        let raw = "bafybeigllfqgfpqydppr6cmv56g7ax4wyhruzswvcefv6j5kj77nzttfki";
        let legacy = "bafybeigzrlx5fjmx5vt2ii74zustfyqpdhlv2kq26lydnxqawjcrlapwtu";
        for cid in [raw, legacy] {
            for staged in [false, true] {
                let (dir, registry, ipfs, _content) = registry_with_content_and_ipfs().await;
                let mut request = json!({"op":"import_exact","cid":cid});
                let file = if staged {
                    let path = dir.path().join("received");
                    std::fs::write(&path, &bytes).unwrap();
                    Some(tokio::fs::File::open(path).await.unwrap())
                } else {
                    request["data"] = base64::engine::general_purpose::STANDARD
                        .encode(&bytes)
                        .into();
                    None
                };
                let reply = import_received(&registry, file, request).await.unwrap();
                assert_eq!(reply["status"], "ok", "{cid} staged={staged}: {reply}");
                assert_eq!(ipfs.pinned.lock().await.as_slice(), [cid]);
                let op = if staged { "add_path" } else { "add_bytes" };
                let requests = ipfs.requests.lock().await;
                let add = requests.iter().find(|r| r["op"] == op).unwrap();
                assert_eq!(add["cid_version"], 1);
                assert_eq!(add["raw_leaves"], cid == raw);
                assert_eq!(add["pin"], false);
            }
        }
    }

    /// Home accepts a CIDv1 file, then import_exact must add it with that
    /// version. Kubo's default add is CIDv0, which would fail the match.
    #[cfg(unix)]
    #[tokio::test]
    async fn content_import_exact_adds_with_the_requested_cid_version() {
        let (_data_dir, _registry, ipfs, content) = registry_with_content_and_ipfs().await;
        let response = content
            .send_raw(&json!({
                "op": "import_exact",
                "cid": TEST_CID,
                "stream": test_stream_payload(b"hello content"),
                "_runtime_invocation": carrier_import_exact_invocation(),
            }))
            .await
            .unwrap();
        assert_eq!(response["status"], "ok", "{response}");
        let adds: Vec<_> = ipfs
            .requests
            .lock()
            .await
            .iter()
            .filter(|request| request["op"] == "add_bytes")
            .cloned()
            .collect();
        assert_eq!(adds.len(), 1, "{adds:?}");
        assert_eq!(adds[0]["cid_version"], 1);
        assert_eq!(adds[0]["raw_leaves"], false);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn content_import_with_a_wrong_expected_cid_leaves_existing_pins_untouched() {
        let (_data_dir, _registry, ipfs, content) = registry_with_content_and_ipfs().await;
        // The bytes hash to TEST_CID, which this node already pins; the peer
        // names a different CID.
        let other_cid = "QmRSEtAyq7Xgr5YCFVWuYsBdqbR5X9fJDsdpNQuvm9yaic";
        let response = content
            .send_raw(&json!({
                "op": "import_exact",
                "cid": other_cid,
                "stream": test_stream_payload(b"hello content"),
                "_runtime_invocation": carrier_import_exact_invocation(),
            }))
            .await
            .unwrap();
        assert_eq!(response["status"], "error", "{response}");
        assert_eq!(response["code"], "cid_mismatch");
        assert!(ipfs.unpinned.lock().await.is_empty(), "no pin is removed");
        assert!(ipfs.pinned.lock().await.is_empty(), "nothing is pinned");
        for request in ipfs.requests.lock().await.iter() {
            if matches!(request["op"].as_str(), Some("add_bytes" | "add_directory")) {
                assert_eq!(request["pin"], false, "an import adds unpinned first");
            }
        }
    }

    #[test]
    fn content_ledger_appends_stay_parseable_under_concurrency() {
        let data_dir = tempfile::tempdir().unwrap();
        let path = data_dir.path().join("ledger.jsonl");
        let threads = (0..16)
            .map(|thread| {
                let path = path.clone();
                std::thread::spawn(move || {
                    for index in 0..64 {
                        let entry = json!({
                            "thread": thread,
                            "index": index,
                            "padding": "x".repeat(16 * 1024),
                        });
                        append_jsonl(&path, &entry).unwrap();
                    }
                })
            })
            .collect::<Vec<_>>();
        for thread in threads {
            thread.join().unwrap();
        }
        let ledger = std::fs::read_to_string(&path).unwrap();
        let lines = ledger.lines().collect::<Vec<_>>();
        assert_eq!(lines.len(), 16 * 64);
        for line in lines {
            serde_json::from_str::<Value>(line).expect("every ledger line is one JSON entry");
        }
    }

    /// A full disk or a power cut leaves half an entry in each list, and an
    /// older Home wrote the next one directly behind it. After a start, sharing
    /// and opening go on, and every whole entry is still there.
    #[tokio::test]
    async fn a_half_written_entry_does_not_end_sharing_or_opening() {
        let publish = json!({
            "op": "publish",
            "kind": "directory",
            "files": [{"path": "index.md", "data": "IyBUZXN0Cg=="}],
            "pin": true,
        });
        let fetch = json!({ "op": "fetch", "cid": TEST_CID, "path": "index.md" });
        for behind in [false, true] {
            let (data_dir, _registry, _ipfs, content) = registry_with_content_and_ipfs().await;
            assert_eq!(content.send_raw(&publish).await.unwrap()["status"], "ok");
            let lists = [
                content.receipts_path(),
                content.repair_tasks_path(),
                content.storage_accounting_path(),
            ];
            let mut whole = Vec::new();
            for list in &lists {
                let entry = std::fs::read_to_string(list).unwrap();
                let half = &entry[..entry.len() / 2];
                let after = if behind { entry.as_str() } else { "" };
                std::fs::write(list, format!("{entry}{half}{after}")).unwrap();
                whole.push((entry, if behind { 2 } else { 1 }));
            }
            assert!(
                content.send_raw(&publish).await.is_err(),
                "the lists are torn"
            );
            mend_content_lists(data_dir.path());
            for (list, (entry, count)) in lists.iter().zip(&whole) {
                let mended = std::fs::read_to_string(list).unwrap();
                let lines: Vec<_> = mended.lines().map(str::trim_start).collect();
                assert!(lines[..*count].iter().all(|line| *line == entry.trim_end()));
                // The try above wrote its own entry behind a half.
                for line in lines {
                    serde_json::from_str::<Value>(line).expect("one whole entry per line");
                }
            }
            assert_eq!(content.send_raw(&publish).await.unwrap()["status"], "ok");
            assert_eq!(content.send_raw(&fetch).await.unwrap()["status"], "ok");
            content.send_raw(&json!({ "op": "status" })).await.unwrap();
            // A list without a fault is left as it is.
            let before: Vec<_> = lists
                .iter()
                .map(|list| std::fs::read(list).unwrap())
                .collect();
            mend_content_lists(data_dir.path());
            let after: Vec<_> = lists
                .iter()
                .map(|list| std::fs::read(list).unwrap())
                .collect();
            assert_eq!(before, after);
        }
    }

    /// Wherever an entry was cut, nothing of the rest passes for an entry.
    #[tokio::test]
    async fn no_part_of_an_entry_is_kept_as_one() {
        let (data_dir, _registry, _ipfs, content) = registry_with_content_and_ipfs().await;
        let publish = json!({
            "op": "publish",
            "kind": "directory",
            "files": [{"path": "index.md", "data": "IyBUZXN0Cg=="}],
            "pin": true,
        });
        content.send_raw(&publish).await.unwrap();
        for list in [
            content.receipts_path(),
            content.repair_tasks_path(),
            content.storage_accounting_path(),
        ] {
            let entry = std::fs::read_to_string(&list).unwrap();
            let braces = entry.trim_end().match_indices(['{', '}']);
            let cuts: Vec<_> = braces.map(|(at, _)| at + 1).collect();
            assert!(cuts.len() > 4, "the entry has parts");
            for &cut in &cuts {
                let half = &entry[..cut];
                for behind in ["", entry.as_str()] {
                    std::fs::write(&list, format!("{half}{behind}")).unwrap();
                    mend_content_lists(data_dir.path());
                    let mended = std::fs::read_to_string(&list).unwrap();
                    // The last cut lost the end of the line and nothing else.
                    let whole_half = cut + 1 == entry.len();
                    let expected = if behind.is_empty() {
                        if whole_half {
                            entry.clone()
                        } else {
                            String::new()
                        }
                    } else if whole_half {
                        format!("{entry}{entry}")
                    } else {
                        entry.clone()
                    };
                    assert_eq!(mended, expected, "cut at {cut}");
                }
            }
            std::fs::write(&list, &entry).unwrap();
        }
    }

    #[cfg(unix)]
    #[test]
    fn recovery_only_needs_read_access_to_the_old_list() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("ElastOS/SystemServices/Content");
        std::fs::create_dir_all(&folder).unwrap();
        let path = folder.join("availability-receipts.jsonl");
        let entry = r#"{"payload":{},"signature":"ok"}"#;
        std::fs::write(&path, entry).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o400)).unwrap();
        mend_content_lists(dir.path());
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            format!("{entry}\n")
        );
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o400
        );
    }

    /// Two whole entries on one line stay two entries. A damaged line that
    /// already ends is taken out, so a later read still works. An append after
    /// a line without its newline starts a line of its own.
    #[tokio::test]
    async fn recovery_keeps_each_joined_entry_and_drops_a_damaged_line() {
        let (data_dir, _registry, _ipfs, content) = registry_with_content_and_ipfs().await;
        let publish = json!({
            "op": "publish",
            "kind": "directory",
            "files": [{"path": "index.md", "data": "IyBUZXN0Cg=="}],
            "pin": true,
        });
        assert_eq!(content.send_raw(&publish).await.unwrap()["status"], "ok");
        let path = content.receipts_path();
        let entry = std::fs::read_to_string(&path).unwrap();
        let whole = entry.trim_end();
        let joined = format!("{whole}{entry}");
        std::fs::write(&path, &joined).unwrap();
        // Stop after staging the replacement, before it gets the list's name.
        let stopped =
            elastos_common::durable_file::stop_after(2, || mend_content_lists(data_dir.path()));
        assert!(stopped.is_none());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), joined);
        let mut reader = std::fs::File::open(&path).unwrap();
        mend_content_lists(data_dir.path());
        let mut original = String::new();
        reader.read_to_string(&mut original).unwrap();
        assert_eq!(original, joined, "recovery changed an open reader's file");
        let mended = std::fs::read_to_string(&path).unwrap();
        let lines: Vec<_> = mended
            .lines()
            .filter(|line| !line.trim().is_empty())
            .collect();
        assert_eq!(lines, [whole, whole], "{mended:?}");
        assert_eq!(
            content.send_raw(&json!({ "op": "status" })).await.unwrap()["status"],
            "ok"
        );

        std::fs::write(&path, format!("{entry}{{not an entry\n")).unwrap();
        assert!(
            content.send_raw(&json!({ "op": "status" })).await.is_err(),
            "a damaged line still blocks a read"
        );
        mend_content_lists(data_dir.path());
        assert_eq!(
            content.send_raw(&json!({ "op": "status" })).await.unwrap()["status"],
            "ok"
        );
        let kept = std::fs::read_to_string(&path).unwrap();
        assert_eq!(kept.trim_end(), whole, "{kept:?}");

        std::fs::write(&path, whole).unwrap();
        append_jsonl(&path, &json!({"payload": {}, "signature": "next"})).unwrap();
        let appended = std::fs::read_to_string(&path).unwrap();
        let lines: Vec<_> = appended.lines().collect();
        assert_eq!(lines.len(), 2, "{appended:?}");
        assert_eq!(lines[0], whole);
        serde_json::from_str::<Value>(lines[1]).expect("the next entry is on its own line");
    }

    #[test]
    fn an_entry_that_does_not_fit_is_taken_back() {
        let data_dir = tempfile::tempdir().unwrap();
        let path = data_dir.path().join("list.jsonl");
        append_jsonl(&path, &json!({"entry": 1})).unwrap();
        let file = OpenOptions::new().append(true).open(&path).unwrap();
        let full = append_whole_line(&file, |mut file| {
            file.write_all(b"{\"entry\":")?;
            Err(std::io::ErrorKind::StorageFull.into())
        });
        assert_eq!(full.unwrap_err().kind(), std::io::ErrorKind::StorageFull);
        append_jsonl(&path, &json!({"entry": 3})).unwrap();
        let list = std::fs::read_to_string(&path).unwrap();
        assert_eq!(list, "{\"entry\":1}\n{\"entry\":3}\n");
    }

    #[tokio::test]
    async fn content_status_of_an_unknown_cid_is_missing_not_the_dashboard() {
        let (_data_dir, _registry, _ipfs, content) = registry_with_content_and_ipfs().await;
        let status = content
            .send_raw(&json!({ "op": "status", "cid": TEST_CID }))
            .await
            .unwrap();
        assert_eq!(status["status"], "error", "{status}");
        assert_eq!(status["code"], "missing");
        assert!(status.get("data").is_none());
    }

    #[tokio::test]
    async fn content_refuses_an_older_peers_replica_object_import() {
        let (_data_dir, _registry, ipfs, content) = registry_with_content_and_ipfs().await;
        let refused = content
            .send_raw(&json!({
                "op": "import_object",
                "cid": TEST_CID,
                "files": [{"path": "index.md", "data": "IyBUZXN0Cg=="}],
                "_runtime_invocation": {
                    "schema": "elastos.provider.invocation/v1",
                    "source": "carrier-availability",
                    "target": "content",
                    "op": "import_object",
                    "transport": "carrier-provider-plane",
                    "transfer": "json",
                },
            }))
            .await;
        assert!(
            !matches!(&refused, Ok(response) if response["status"] == "ok"),
            "{refused:?}"
        );
        assert!(ipfs.added_directories.lock().await.is_empty());
        assert!(ipfs.pinned.lock().await.is_empty());
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn content_publish_uses_registered_availability_provider() {
        let (_data_dir, registry, _ipfs, content) = registry_with_content_and_ipfs().await;
        let availability = Arc::new(MockAvailabilityProvider {
            requests: Mutex::new(Vec::new()),
            response: Mutex::new(provider_ok(json!({
                "availability": {
                    "status": "network_available",
                    "provider": "elacity-supernode",
                    "policy": "smartweb_default",
                    "replicas": 3,
                    "peer_selection": {
                        "mode": "carrier_topic",
                        "strategy": "closest_peer",
                        "live_multi_peer_proof": true,
                        "peer_reputation_policy": {
                            "schema": "elastos.carrier.peer-reputation/v1",
                            "policy": "local_runtime_reputation",
                            "status": "local_history_applied",
                            "federation": {
                                "configured": false
                            }
                        },
                        "replicas": [{
                            "role": "remote",
                            "node_did": "did:key:zRemote",
                            "score": 94,
                            "selection_reason": "signed_announcement+endpoint_advertised+fresh+local_reputation_positive",
                            "local_reputation": {
                                "scope": "local_runtime",
                                "score_delta": 4,
                                "reason": "local_runtime_successes:1;failures:0"
                            },
                            "remote_receipt": {
                                "schema": "elastos.content.availability.receipt/v1",
                                "status": "local_pinned",
                                "verified": true,
                                "signer_did": "did:key:zRemoteContentProvider",
                                "quota": {
                                    "status": "within_quota"
                                },
                                "accounting": {
                                    "content_bytes": 7
                                },
                                "abuse_controls": {
                                    "policy": "carrier_provider_invocation_guardrail",
                                    "enforced": true,
                                    "attempted_operations": 1,
                                    "failed_operations": 0,
                                    "throttled": false
                                }
                            }
                        }]
                    },
                    "quota": {
                        "policy": "operator_default",
                        "status": "within_quota",
                        "enforced": true,
                        "max_replicas": 3
                    },
                    "repair_worker": {
                        "scheduled": false,
                        "status": "healthy"
                    }
                }
            }))),
        });
        crate::provider_claims::replace_builtin(&registry, "test", availability.clone())
            .await
            .expect("test provider claim");

        let response = content
            .send_raw(&json!({
                "op": "publish",
                "kind": "directory",
                "files": [{"path": "index.md", "data": "IyBUZXN0Cg=="}],
                "object_did": "did:key:z6Mkobject",
                "publisher_did": "did:key:z6Mkpublisher",
                "pin": true,
            }))
            .await
            .unwrap();

        assert_eq!(response["status"], "ok");
        assert_eq!(
            response["data"]["availability"]["status"],
            "network_available"
        );
        assert_eq!(
            response["data"]["availability"]["provider"],
            "elacity-supernode"
        );
        assert_eq!(response["data"]["availability"]["replicas"], 3);
        assert_eq!(
            response["data"]["availability"]["peer_selection"]["mode"],
            "carrier_topic"
        );
        assert_eq!(
            response["data"]["availability"]["peer_selection"]["live_multi_peer_proof"],
            true
        );
        assert_eq!(
            response["data"]["availability"]["quota"]["policy"],
            "operator_default"
        );
        assert_eq!(
            response["data"]["availability"]["repair_worker"]["status"],
            "healthy"
        );
        assert_eq!(
            response["data"]["receipt"]["payload"]["status"],
            "network_available"
        );
        assert_eq!(
            response["data"]["receipt"]["payload"]["provider"],
            "elacity-supernode"
        );
        assert_eq!(
            response["data"]["receipt"]["payload"]["policy"],
            "smartweb_default"
        );
        assert_eq!(
            response["data"]["receipt"]["payload"]["peer_selection"]["strategy"],
            "closest_peer"
        );
        assert_eq!(
            response["data"]["receipt"]["payload"]["quota"]["max_replicas"],
            3
        );

        let requests = availability.requests.lock().await;
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0]["op"], "ensure");
        assert_eq!(requests[0]["cid"], TEST_CID);
        assert_eq!(requests[0]["uri"], format!("elastos://{TEST_CID}"));
        assert_eq!(requests[0]["local"]["status"], "local_pinned");
        assert_eq!(requests[0]["requirements"]["min_replicas"], 1);
        assert_eq!(
            requests[0]["requirements"]["require_live_multi_peer_proof"],
            false
        );
        assert!(requests[0]["requirements"]["max_replicas"].is_null());
        assert_eq!(
            requests[0]["local"]["peer_selection"]["mode"],
            "single_local"
        );
        assert_eq!(requests[0]["object_did"], "did:key:z6Mkobject");
        assert_eq!(requests[0]["publisher_did"], "did:key:z6Mkpublisher");
        drop(requests);

        let dashboard = content
            .send_raw(&json!({
                "op": "status",
            }))
            .await
            .unwrap();

        assert_eq!(dashboard["data"]["quota"]["by_status"]["within_quota"], 1);
        assert_eq!(dashboard["data"]["quota"]["enforced"], 1);
        assert_eq!(dashboard["data"]["proofs"]["live_multi_peer"], 1);
        assert_eq!(dashboard["data"]["proofs"]["remote_replicas"], 1);
        assert_eq!(dashboard["data"]["proofs"]["remote_receipts"], 1);
        assert_eq!(dashboard["data"]["proofs"]["verified_remote_receipts"], 1);
        assert_eq!(
            dashboard["data"]["proofs"]["recent_remote_replica_limit"].as_u64(),
            Some(AVAILABILITY_DASHBOARD_REMOTE_ROW_LIMIT as u64)
        );
        assert_eq!(
            dashboard["data"]["proofs"]["recent_remote_replicas_truncated"],
            false
        );
        assert_eq!(
            dashboard["data"]["proofs"]["recent_remote_replicas"][0]["node_did"],
            "did:key:zRemote"
        );
        assert_eq!(
            dashboard["data"]["proofs"]["recent_remote_replicas"][0]["score"],
            94
        );
        assert_eq!(
            dashboard["data"]["proofs"]["recent_remote_replicas"][0]["local_reputation"]["scope"],
            "local_runtime"
        );
        assert_eq!(
            dashboard["data"]["proofs"]["recent_remote_replicas"][0]["peer_reputation_policy"]
                ["status"],
            "local_history_applied"
        );
        assert_eq!(
            dashboard["data"]["proofs"]["recent_remote_replicas"][0]["local_reputation"]
                ["score_delta"],
            4
        );
        assert_eq!(
            dashboard["data"]["proofs"]["peer_reputation_policy"]["by_status"]
                ["local_history_applied"],
            1
        );
        assert_eq!(
            dashboard["data"]["proofs"]["peer_reputation_policy"]["local_history_applied"],
            1
        );
        assert_eq!(
            dashboard["data"]["proofs"]["peer_reputation_policy"]["federation"]["configured"],
            false
        );
        assert_eq!(
            dashboard["data"]["proofs"]["recent_remote_replicas"][0]["remote_receipt"]["verified"],
            true
        );
        assert_eq!(
            dashboard["data"]["proofs"]["recent_remote_replicas"][0]["remote_receipt"]
                ["quota_status"],
            "within_quota"
        );
        assert_eq!(
            dashboard["data"]["proofs"]["recent_remote_replicas"][0]["remote_receipt"]
                ["content_bytes"],
            7
        );
        assert_eq!(
            dashboard["data"]["proofs"]["recent_remote_replicas"][0]["remote_receipt"]
                ["abuse_controls"]["policy"],
            "carrier_provider_invocation_guardrail"
        );
        assert_eq!(
            dashboard["data"]["proofs"]["recent_remote_replicas"][0]["remote_receipt"]
                ["abuse_controls"]["attempted_operations"],
            1
        );
        assert!(!dashboard.to_string().contains("connect_ticket"));
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn content_publish_local_pin_policy_never_calls_availability() {
        let (_data_dir, registry, ipfs, content) = registry_with_content_and_ipfs().await;
        let availability = Arc::new(MockAvailabilityProvider {
            requests: Mutex::new(Vec::new()),
            response: Mutex::new(provider_ok(json!({}))),
        });
        crate::provider_claims::replace_builtin(&registry, "test", availability.clone())
            .await
            .expect("test provider claim");

        let response = content
            .send_raw(&json!({
                "op": "publish",
                "kind": "file",
                "filename": "notes.txt",
                "data": "aGVsbG8K",
                "pin": true,
                "availability_policy": LOCAL_PIN_AVAILABILITY_POLICY,
            }))
            .await
            .unwrap();

        assert_eq!(response["status"], "ok", "{response}");
        assert_eq!(response["data"]["availability"]["status"], "local_pinned");
        assert_eq!(
            response["data"]["receipt"]["payload"]["policy"],
            LOCAL_PIN_AVAILABILITY_POLICY
        );
        assert_eq!(response["data"]["repair_task"]["status"], "local_only");
        assert!(availability.requests.lock().await.is_empty());
        assert_eq!(
            *ipfs.added_files.lock().await,
            vec!["notes.txt".to_string()]
        );
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn content_repair_and_ensure_with_local_pin_policy_never_call_availability() {
        let (_data_dir, registry, ipfs, content) = registry_with_content_and_ipfs().await;
        let availability = Arc::new(MockAvailabilityProvider {
            requests: Mutex::new(Vec::new()),
            response: Mutex::new(provider_ok(json!({}))),
        });
        crate::provider_claims::replace_builtin(&registry, "test", availability.clone())
            .await
            .expect("test provider claim");

        for op in ["repair", "ensure"] {
            let response = content
                .send_raw(&json!({
                    "op": op,
                    "cid": TEST_CID,
                    "availability_policy": LOCAL_PIN_AVAILABILITY_POLICY,
                }))
                .await
                .unwrap();
            assert_eq!(response["status"], "ok", "{response}");
            assert_eq!(response["data"]["availability"]["status"], "local_pinned");
        }
        assert!(availability.requests.lock().await.is_empty());
        assert_eq!(ipfs.pinned.lock().await.len(), 2);

        // Without the policy, repair still asks availability as before.
        content
            .send_raw(&json!({ "op": "repair", "cid": TEST_CID }))
            .await
            .unwrap();
        assert_eq!(availability.requests.lock().await.len(), 1);
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn local_retention_preserves_existing_network_duties_and_receipt_bindings() {
        let network_status = "repair_needed";
        let task_status = "queued";
        let (_data_dir, registry, _ipfs, content) = registry_with_content_and_ipfs().await;
        let availability = Arc::new(MockAvailabilityProvider {
            requests: Mutex::new(Vec::new()),
            response: Mutex::new(provider_ok(json!({"availability": {
                "status":network_status, "provider":"carrier-availability", "policy":"network_default",
                "replicas":2, "peer_selection":{"live_multi_peer_proof":true},
            }}))),
        });
        crate::provider_claims::replace_builtin(&registry, "test", availability.clone())
            .await
            .expect("test provider claim");
        let publisher = "did:key:z6MkRetainedPublisherFixture";
        let object = "content:retained-object-fixture";
        let published = content
            .send_raw(&json!({"op":"publish", "kind":"directory",
                "files":[{"path":"index.md", "data":"bmV0d29yayBkdXR5"}], "pin":true,
                "publisher_did":publisher, "object_did":object,
            }))
            .await
            .unwrap();
        let cid = published["data"]["cid"].as_str().unwrap();
        let before = content.latest_repair_task_for_cid(cid).unwrap().unwrap();
        let receipt_before = content.latest_receipt_for_cid(cid).unwrap().unwrap();
        assert_eq!(before.status, task_status);
        assert_eq!(receipt_before.payload.publisher_did, publisher);
        assert_eq!(receipt_before.payload.object_did.as_deref(), Some(object));

        retain_local_via_provider(&registry, cid).await.unwrap();

        let after = content.latest_repair_task_for_cid(cid).unwrap().unwrap();
        let receipt_after = content.latest_receipt_for_cid(cid).unwrap().unwrap();
        assert!(
            serde_json::to_value(&before).unwrap() == serde_json::to_value(&after).unwrap(),
            "local retention preserves the exact active network repair task"
        );
        assert!(
            serde_json::to_value(&receipt_before).unwrap()
                == serde_json::to_value(&receipt_after).unwrap(),
            "local retention preserves the signed receipt and its publisher/object bindings"
        );
        assert_eq!(
            availability.requests.lock().await.len(),
            1,
            "only the original publish requested network availability"
        );
        let worker = invoke_content_repair_worker(
            &registry,
            json!({"op":"repair_worker", "force":true, "include_healthy_check":true}),
        )
        .await
        .unwrap();
        assert_eq!(worker["data"]["checked"], 1);
        assert_eq!(
            availability.requests.lock().await.len(),
            2,
            "the original network duty still runs at its next repair"
        );
    }

    #[tokio::test]
    async fn local_pin_failed_ensure_retries_locally_without_placement_or_external_dispatch() {
        let fleet_listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        fleet_listener.set_nonblocking(true).unwrap();
        let (_data_dir, registry, ipfs, content) = registry_with_content_and_ipfs_with_configs(
            None, None,
            Some(json!({"url": format!("http://{}/repair", fleet_listener.local_addr().unwrap()), "timeout_secs": 1})),
            None,
        ).await;
        let availability = Arc::new(MockAvailabilityProvider {
            requests: Mutex::new(Vec::new()),
            response: Mutex::new(provider_ok(json!({}))),
        });
        crate::provider_claims::replace_builtin(&registry, "test", availability.clone())
            .await
            .expect("test provider claim");
        *ipfs.pin_error.lock().await = Some("blocks are temporarily unavailable".to_string());
        let failed = content
            .send_raw(&json!({"op":"ensure", "cid":TEST_CID,
            "availability_policy":LOCAL_PIN_AVAILABILITY_POLICY}))
            .await
            .unwrap();
        assert_eq!(failed["data"]["availability"]["status"], "repair_needed",);
        assert_eq!(failed["data"]["availability"]["replicas"], 0);
        *ipfs.pin_error.lock().await = None;
        let worker =
            invoke_content_repair_worker(&registry, json!({"op":"repair_worker", "force":true}))
                .await
                .unwrap();
        assert_eq!(
            worker["data"]["checked"], 1,
            "a useful local retry still runs"
        );
        let external = worker["data"]["external_repair_fleet_policy"]["run"]["external_dispatches"]
            .as_u64()
            .unwrap();
        let fleet_was_contacted = match fleet_listener.accept() {
            Ok(_) => true,
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => false,
            Err(error) => panic!("test fleet listener: {error}"),
        };
        assert_eq!(
            (
                failed["data"]["repair_task"]["policy"].as_str(),
                availability.requests.lock().await.len(),
                external,
                fleet_was_contacted
            ),
            (Some(LOCAL_PIN_AVAILABILITY_POLICY), 0, 0, false),
            "local retention must stay local when its pin recovers",
        );
        assert_eq!(worker["data"]["repaired"], 1);
        let task = content
            .latest_repair_task_for_cid(TEST_CID)
            .unwrap()
            .unwrap();
        assert_eq!(task.policy, LOCAL_PIN_AVAILABILITY_POLICY);
        assert_eq!(task.status, "local_only");
    }

    #[tokio::test]
    async fn chat_checks_indirect_pins_without_changing_pin_ownership() {
        let (_dir, registry, ipfs, _content) = registry_with_content_and_ipfs().await;
        *ipfs.pin_status.lock().await = Some(true);
        assert_eq!(content_readable_here(&registry, TEST_CID).await, Some(true));
        assert_eq!(
            crate::carrier::local_cid_pinned(&registry, TEST_CID).await,
            Some(true)
        );
        let calls = ipfs.requests.lock().await;
        assert_eq!(calls[0]["include_indirect"], true);
        assert!(calls[1].get("include_indirect").is_none());
    }

    /// Nobody reads "This file isn't on your Home." from a Home that cannot tell.
    #[tokio::test(start_paused = true)]
    async fn a_look_at_a_named_file_that_fails_is_not_a_no() {
        let (_dir, registry, ipfs, _content) = registry_with_content_and_ipfs().await;
        for known in [None, Some(false), Some(true)] {
            *ipfs.pin_status.lock().await = known;
            assert_eq!(content_readable_here(&registry, TEST_CID).await, known);
        }
        // A file store that never answers. The person hears so while they still look.
        let held = ipfs.pin_status.lock().await;
        let asked = tokio::time::Instant::now();
        assert_eq!(content_readable_here(&registry, TEST_CID).await, None);
        assert_eq!(asked.elapsed(), LOOK_AT_NAMED_FILE);
        drop(held);
        let without = ProviderRegistry::new();
        assert_eq!(content_readable_here(&without, TEST_CID).await, Some(false));
    }

    #[tokio::test]
    async fn chat_receive_requires_the_files_own_pin() {
        let (_dir, registry, ipfs, _content) = registry_with_content_and_ipfs().await;
        for pinned in [None, Some(false), Some(true)] {
            *ipfs.pin_status.lock().await = pinned;
            assert_eq!(
                content_pinned_here(&registry, TEST_CID).await,
                pinned == Some(true)
            );
            assert_eq!(
                ipfs.requests.lock().await.pop().unwrap(),
                json!({"op":"pin_status","cid":TEST_CID})
            );
        }
    }

    #[tokio::test]
    async fn content_unpublish_completes_when_the_cid_is_verified_no_longer_pinned() {
        let (_data_dir, _registry, ipfs, content) = registry_with_content_and_ipfs().await;
        let unpublish = json!({ "op": "unpublish", "cid": TEST_CID });
        *ipfs.unpin_error.lock().await = Some("not pinned or pinned indirectly".to_string());

        // The pin set can't be read: the failure stands, so Unpublish is retried.
        assert!(content.send_raw(&unpublish).await.is_err());
        // Still pinned: the failure stands.
        *ipfs.pin_status.lock().await = Some(true);
        assert!(content.send_raw(&unpublish).await.is_err());
        // Verified not pinned (an earlier unpin got through): done.
        *ipfs.pin_status.lock().await = Some(false);
        let response = content.send_raw(&unpublish).await.unwrap();
        assert_eq!(response["status"], "ok", "{response}");
        assert_eq!(
            response["data"]["receipt"]["payload"]["status"],
            "local_unpinned"
        );
    }

    #[tokio::test]
    async fn content_repair_worker_requires_runtime_provider_invocation() {
        let (_data_dir, _registry, _ipfs, content) = registry_with_content_and_ipfs().await;
        let err = content
            .send_raw(&json!({
                "op": "repair_worker",
                "force": true,
            }))
            .await
            .unwrap_err();

        assert!(err
            .to_string()
            .contains("repair_worker requires Runtime provider invocation metadata"));
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn content_repair_worker_retries_queued_availability_task() {
        let (_data_dir, registry, ipfs, content) = registry_with_content_and_ipfs().await;
        let availability = Arc::new(MockAvailabilityProvider {
            requests: Mutex::new(Vec::new()),
            response: Mutex::new(provider_ok(json!({
                "availability": {
                    "status": "network_available",
                    "provider": "elacity-supernode",
                    "policy": "smartweb_default",
                    "replicas": 2,
                    "peer_selection": {
                        "mode": "carrier_topic",
                        "live_multi_peer_proof": false
                    },
                    "quota": {
                        "policy": "operator_default",
                        "max_replicas": 2
                    },
                    "repair_worker": {
                        "scheduled": true,
                        "status": "healthy"
                    }
                }
            }))),
        });
        crate::provider_claims::replace_builtin(&registry, "test", availability.clone())
            .await
            .expect("test provider claim");

        let publish = content
            .send_raw(&json!({
                "op": "publish",
                "kind": "directory",
                "files": [{"path": "index.md", "data": "IyBUZXN0Cg=="}],
                "object_did": "did:key:z6Mkobject",
                "publisher_did": "did:key:z6Mkpublisher",
                "pin": true,
            }))
            .await
            .unwrap();

        assert_eq!(publish["status"], "ok");
        assert_eq!(publish["data"]["availability"]["status"], "repair_needed");
        assert_eq!(publish["data"]["repair_task"]["status"], "queued");
        assert_eq!(publish["data"]["repair_task"]["attempts"], 0);
        assert_eq!(
            publish["data"]["repair_task"]["repair_worker"]["scheduled"],
            true
        );

        *availability.response.lock().await = provider_ok(json!({
            "availability": {
                "status": "network_available",
                "provider": "elacity-supernode",
                "policy": "smartweb_default",
                "replicas": 2,
                "peer_selection": {
                    "mode": "carrier_topic",
                    "live_multi_peer_proof": true
                },
                "quota": {
                    "policy": "operator_default",
                    "max_replicas": 2
                },
                "repair_worker": {
                    "scheduled": true,
                    "status": "healthy"
                }
            }
        }));

        let worker = invoke_content_repair_worker(
            &registry,
            json!({
                "op": "repair_worker",
                "force": true,
            }),
        )
        .await
        .unwrap();

        assert_eq!(worker["status"], "ok");
        assert_eq!(worker["data"]["schema"], REPAIR_WORKER_RUN_SCHEMA);
        assert_eq!(worker["data"]["checked"], 1);
        assert_eq!(worker["data"]["repaired"], 1);
        assert_eq!(worker["data"]["failed"], 0);
        assert_eq!(
            worker["data"]["quota"]["policy"],
            "content_repair_worker_guardrail"
        );
        assert_eq!(
            worker["data"]["abuse_controls"]["schema"],
            REPAIR_WORKER_ABUSE_CONTROLS_SCHEMA
        );
        assert_eq!(
            worker["data"]["abuse_controls"]["runtime_invocation_required"],
            true
        );
        assert_eq!(
            worker["data"]["network_abuse_policy"]["schema"],
            CONTENT_NETWORK_ABUSE_POLICY_SCHEMA
        );
        assert_eq!(
            worker["data"]["network_abuse_policy"]["local_guardrails"]
                ["repair_worker_attempt_budget"],
            true
        );
        assert_eq!(
            worker["data"]["network_abuse_policy"]["network_federation"]["configured"],
            false
        );
        assert_eq!(
            worker["data"]["repair_fleet"]["schema"],
            REPAIR_FLEET_SCHEMA
        );
        assert_eq!(
            worker["data"]["repair_fleet"]["policy"],
            "single_runtime_provider_repair_fleet"
        );
        assert_eq!(worker["data"]["repair_fleet"]["checked"], 1);
        assert_eq!(
            worker["data"]["repair_fleet"]["production_federation"]["configured"],
            false
        );
        assert_eq!(
            worker["data"]["external_repair_fleet_policy"]["schema"],
            EXTERNAL_REPAIR_FLEET_POLICY_SCHEMA
        );
        assert_eq!(
            worker["data"]["external_repair_fleet_policy"]["external_fleet"]["configured"],
            false
        );
        assert_eq!(worker["data"]["results"][0]["cid"], TEST_CID);
        assert_eq!(worker["data"]["results"][0]["status"], "network_available");
        assert_eq!(ipfs.pinned.lock().await.as_slice(), &[TEST_CID.to_string()]);

        let status = content
            .send_raw(&json!({
                "op": "status",
                "cid": TEST_CID,
            }))
            .await
            .unwrap();
        assert_eq!(
            status["data"]["availability"]["status"],
            "network_available"
        );
        assert_eq!(
            status["data"]["availability"]["repair_task"]["status"],
            "healthy"
        );
        assert_eq!(
            status["data"]["availability"]["network_abuse_policy"]["schema"],
            CONTENT_NETWORK_ABUSE_POLICY_SCHEMA
        );
        assert_eq!(
            status["data"]["availability"]["network_abuse_policy"]["network_federation"]
                ["cross_peer_rate_limit"],
            false
        );
        assert_eq!(status["data"]["availability"]["repair_task"]["attempts"], 1);

        let requests = availability.requests.lock().await;
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0]["op"], "ensure");
        assert_eq!(requests[1]["op"], "ensure");
        assert_eq!(requests[1]["requirements"]["min_replicas"], 1);
        assert_eq!(
            requests[1]["requirements"]["require_live_multi_peer_proof"],
            false
        );
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn content_repair_worker_reuses_three_replica_live_requirement_after_replica_loss() {
        let (_data_dir, registry, _ipfs, content) = registry_with_content_and_ipfs().await;
        let availability_response = |replicas| {
            provider_ok(json!({
                "availability": {
                    "status": "network_available",
                    "provider": "elacity-supernode",
                    "policy": "protected-content-replication/v1",
                    "replicas": replicas,
                    "peer_selection": {
                        "mode": "carrier_topic",
                        "live_multi_peer_proof": true
                    },
                    "quota": {
                        "policy": "operator_default"
                    },
                    "repair_worker": {
                        "scheduled": true,
                        "status": "healthy"
                    }
                }
            }))
        };
        let availability = Arc::new(MockAvailabilityProvider {
            requests: Mutex::new(Vec::new()),
            response: Mutex::new(availability_response(3)),
        });
        crate::provider_claims::replace_builtin(&registry, "test", availability.clone())
            .await
            .expect("test provider claim");

        let publish = content
            .send_raw(&json!({
                "op": "publish",
                "kind": "directory",
                "files": [{"path": "index.md", "data": "IyBQcm90ZWN0ZWQK"}],
                "object_did": "did:key:z6Mkprotected",
                "publisher_did": "did:key:z6Mkpublisher",
                "pin": true,
                "availability_requirements": {
                    "min_replicas": 3,
                    "require_live_multi_peer_proof": true
                }
            }))
            .await
            .unwrap();

        assert_eq!(
            publish["data"]["availability"]["status"],
            "network_available"
        );
        assert_eq!(
            publish["data"]["repair_task"]["requirements"]["min_replicas"],
            3
        );
        assert_eq!(
            publish["data"]["repair_task"]["requirements"]["require_live_multi_peer_proof"],
            true
        );
        assert!(publish["data"]["repair_task"]["requirements"]["max_replicas"].is_null());

        *availability.response.lock().await = availability_response(2);
        let worker = invoke_content_repair_worker(
            &registry,
            json!({
                "op": "repair_worker",
                "force": true,
                "include_healthy_check": true,
            }),
        )
        .await
        .unwrap();

        assert_eq!(worker["data"]["checked"], 1);
        assert_eq!(worker["data"]["repaired"], 0);
        assert_eq!(worker["data"]["failed"], 1);
        assert_eq!(worker["data"]["results"][0]["status"], "repair_needed");

        let requests = availability.requests.lock().await;
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[1]["requirements"]["min_replicas"], 3);
        assert_eq!(
            requests[1]["requirements"]["require_live_multi_peer_proof"],
            true
        );
        assert!(requests[1]["requirements"]["max_replicas"].is_null());
        drop(requests);

        let status = content
            .send_raw(&json!({
                "op": "status",
                "cid": TEST_CID,
            }))
            .await
            .unwrap();
        assert_eq!(status["data"]["availability"]["status"], "repair_needed");
        assert_eq!(
            status["data"]["availability"]["repair_task"]["requirements"]["min_replicas"],
            3
        );
        assert_eq!(
            status["data"]["availability"]["repair_task"]["requirements"]
                ["require_live_multi_peer_proof"],
            true
        );
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn content_repair_worker_dispatches_configured_external_repair_fleet() {
        let (url, handle) = spawn_external_repair_fleet_endpoint(json!({
            "accepted": true,
            "status": "accepted",
            "fleet_id": "fleet:supernode",
            "job_id": "repair:123",
            "receipt": {
                "schema": "elastos.test.external-repair-fleet.receipt/v1",
                "job_id": "repair:123"
            }
        }));
        let (_data_dir, registry, _ipfs, content) = registry_with_content_and_ipfs_with_configs(
            None,
            None,
            Some(json!({
                "url": url,
                "authorization": "Bearer fleet-test",
                "timeout_secs": 5,
            })),
            None,
        )
        .await;
        let availability = Arc::new(MockAvailabilityProvider {
            requests: Mutex::new(Vec::new()),
            response: Mutex::new(provider_ok(json!({
                "availability": {
                    "status": "repair_needed",
                    "provider": "carrier-availability",
                    "policy": "network_default",
                    "replicas": 1,
                    "reason": "remote peer could not pin content yet",
                    "peer_selection": {
                        "mode": "carrier_provider_replication",
                        "live_multi_peer_proof": false
                    },
                    "quota": {
                        "policy": "carrier_provider_quota",
                        "max_replicas": 2
                    },
                    "repair_worker": {
                        "scheduled": true,
                        "status": "queued"
                    }
                }
            }))),
        });
        crate::provider_claims::replace_builtin(&registry, "test", availability.clone())
            .await
            .expect("test provider claim");

        let publish = content
            .send_raw(&json!({
                "op": "publish",
                "kind": "directory",
                "files": [{"path": "index.md", "data": "IyBUZXN0Cg=="}],
                "pin": true,
            }))
            .await
            .unwrap();
        assert_eq!(publish["data"]["repair_task"]["status"], "queued");

        *availability.response.lock().await = provider_ok(json!({
            "availability": {
                "status": "network_available",
                "provider": "elacity-supernode",
                "policy": "smartweb_default",
                "replicas": 2,
                "peer_selection": {
                    "mode": "carrier_topic",
                    "live_multi_peer_proof": true
                },
                "quota": {
                    "policy": "operator_default",
                    "max_replicas": 2
                },
                "repair_worker": {
                    "scheduled": true,
                    "status": "healthy"
                }
            }
        }));

        let worker = invoke_content_repair_worker(
            &registry,
            json!({
                "op": "repair_worker",
                "force": true,
            }),
        )
        .await
        .unwrap();

        assert_eq!(worker["status"], "ok");
        assert_eq!(worker["data"]["checked"], 1);
        assert_eq!(worker["data"]["repaired"], 1);
        assert_eq!(
            worker["data"]["external_repair_fleet_policy"]["status"],
            "external_repair_fleet_dispatch_configured"
        );
        assert_eq!(
            worker["data"]["external_repair_fleet_policy"]["run"]["external_dispatches"],
            1
        );
        assert_eq!(
            worker["data"]["external_repair_fleet_policy"]["run"]["external_dispatch_accepted"],
            1
        );
        assert_eq!(
            worker["data"]["external_repair_fleet_policy"]["external_fleet"]["configured"],
            true
        );
        assert_eq!(
            worker["data"]["results"][0]["external_repair_fleet_dispatch"]["schema"],
            EXTERNAL_REPAIR_FLEET_DISPATCH_RECEIPT_SCHEMA
        );
        assert_eq!(
            worker["data"]["results"][0]["external_repair_fleet_dispatch"]["job_id"],
            "repair:123"
        );
        assert_eq!(
            worker["data"]["results"][0]["external_repair_fleet_dispatch"]["client"]
                ["credential_exposed"],
            false
        );
        assert!(!worker.to_string().contains("fleet-test"));

        let status = content
            .send_raw(&json!({
                "op": "status",
            }))
            .await
            .unwrap();
        assert_eq!(
            status["data"]["external_repair_fleet_policy"]["external_fleet"]["configured"],
            true
        );
        assert_eq!(
            status["data"]["operator_dashboard"]["fleet_history"]["external_repair_fleet_policy"]
                ["external_fleet"]["configured"],
            true
        );
        assert!(!status.to_string().contains("fleet-test"));

        let request = handle.join().unwrap();
        assert!(request.contains(EXTERNAL_REPAIR_FLEET_DISPATCH_REQUEST_SCHEMA));
        assert!(request
            .lines()
            .any(|line| line.eq_ignore_ascii_case("authorization: Bearer fleet-test")));
        assert!(!request
            .split("\r\n\r\n")
            .nth(1)
            .unwrap_or("")
            .contains("fleet-test"));
    }

    #[tokio::test]
    async fn content_external_repair_fleet_dispatch_accepts_endpoint_quorum() {
        let (url_a, handle_a) = spawn_external_repair_fleet_endpoint(json!({
            "accepted": true,
            "status": "accepted",
            "fleet_id": "fleet:a",
            "job_id": "repair:a",
            "receipt": {
                "schema": "elastos.test.external-repair-fleet.receipt/v1",
                "job_id": "repair:a"
            }
        }));
        let (url_b, handle_b) = spawn_external_repair_fleet_endpoint(json!({
            "accepted": true,
            "status": "accepted",
            "fleet_id": "fleet:b",
            "job_id": "repair:b",
            "receipt": {
                "schema": "elastos.test.external-repair-fleet.receipt/v1",
                "job_id": "repair:b"
            }
        }));
        let client = ContentExternalRepairFleetClient::from_config(json!({
            "quorum": 2,
            "endpoints": [
                {
                    "id": "repair-a",
                    "url": url_a,
                    "authorization": "Bearer repair-secret-a",
                    "timeout_secs": 5
                },
                {
                    "id": "repair-b",
                    "url": url_b,
                    "authorization": "Bearer repair-secret-b",
                    "timeout_secs": 5
                }
            ]
        }))
        .unwrap();

        let receipt = client
            .dispatch(&json!({
                "schema": EXTERNAL_REPAIR_FLEET_DISPATCH_REQUEST_SCHEMA,
                "cid": TEST_CID,
                "requested_at": 1_700_000_000,
            }))
            .await
            .unwrap();

        assert_eq!(
            receipt["schema"],
            EXTERNAL_REPAIR_FLEET_DISPATCH_RECEIPT_SCHEMA
        );
        assert_eq!(receipt["accepted"], true);
        assert_eq!(receipt["status"], "accepted");
        assert_eq!(receipt["job_id"], "repair:a");
        assert_eq!(receipt["quorum"]["required"], 2);
        assert_eq!(receipt["quorum"]["endpoint_count"], 2);
        assert_eq!(receipt["quorum"]["accepted"], 2);
        assert_eq!(receipt["client"]["multi_endpoint"], true);
        assert_eq!(receipt["client"]["endpoint_count"], 2);
        assert!(!receipt.to_string().contains("repair-secret-a"));
        assert!(!receipt.to_string().contains("repair-secret-b"));

        let request_a = handle_a.join().unwrap();
        let request_b = handle_b.join().unwrap();
        assert!(request_a
            .lines()
            .any(|line| line.eq_ignore_ascii_case("authorization: Bearer repair-secret-a")));
        assert!(request_b
            .lines()
            .any(|line| line.eq_ignore_ascii_case("authorization: Bearer repair-secret-b")));
        assert!(request_a.contains(EXTERNAL_REPAIR_FLEET_DISPATCH_REQUEST_SCHEMA));
        assert!(request_b.contains(EXTERNAL_REPAIR_FLEET_DISPATCH_REQUEST_SCHEMA));
        assert!(!request_a
            .split("\r\n\r\n")
            .nth(1)
            .unwrap_or("")
            .contains("repair-secret-a"));
        assert!(!request_b
            .split("\r\n\r\n")
            .nth(1)
            .unwrap_or("")
            .contains("repair-secret-b"));
    }

    #[tokio::test]
    async fn content_external_repair_fleet_dispatch_rejects_endpoint_quorum_failure() {
        let (accepted_url, accepted_handle) = spawn_external_repair_fleet_endpoint(json!({
            "accepted": true,
            "status": "accepted",
            "fleet_id": "fleet:a",
            "job_id": "repair:a",
        }));
        let (rejected_url, rejected_handle) = spawn_external_repair_fleet_endpoint(json!({
            "accepted": false,
            "status": "rejected",
            "reason": "fleet capacity exhausted",
        }));
        let client = ContentExternalRepairFleetClient::from_config(json!({
            "quorum": 2,
            "endpoints": [
                {"id": "repair-a", "url": accepted_url, "timeout_secs": 5},
                {"id": "repair-b", "url": rejected_url, "timeout_secs": 5}
            ]
        }))
        .unwrap();

        let receipt = client
            .dispatch(&json!({
                "schema": EXTERNAL_REPAIR_FLEET_DISPATCH_REQUEST_SCHEMA,
                "cid": TEST_CID,
                "requested_at": 1_700_000_000,
            }))
            .await
            .unwrap();

        assert_eq!(receipt["accepted"], false);
        assert_eq!(receipt["status"], "dispatch_failed");
        assert_eq!(receipt["quorum"]["required"], 2);
        assert_eq!(receipt["quorum"]["accepted"], 1);
        assert_eq!(receipt["quorum"]["rejected"], 1);
        assert!(receipt["reason"]
            .as_str()
            .unwrap()
            .contains("fleet capacity exhausted"));

        let accepted_request = accepted_handle.join().unwrap();
        let rejected_request = rejected_handle.join().unwrap();
        assert!(accepted_request.contains(EXTERNAL_REPAIR_FLEET_DISPATCH_REQUEST_SCHEMA));
        assert!(rejected_request.contains(EXTERNAL_REPAIR_FLEET_DISPATCH_REQUEST_SCHEMA));
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn content_repair_worker_enforces_attempt_budget() {
        let (_data_dir, registry, _ipfs, content) = registry_with_content_and_ipfs().await;
        let availability = Arc::new(MockAvailabilityProvider {
            requests: Mutex::new(Vec::new()),
            response: Mutex::new(provider_ok(json!({
                "availability": {
                    "status": "repair_needed",
                    "provider": "carrier-availability",
                    "policy": "network_default",
                    "replicas": 1,
                    "reason": "remote peer could not pin content yet",
                    "peer_selection": {
                        "mode": "carrier_provider_replication",
                        "live_multi_peer_proof": false
                    },
                    "quota": {
                        "policy": "carrier_provider_quota",
                        "max_replicas": 2
                    },
                    "repair_worker": {
                        "scheduled": true,
                        "status": "queued"
                    }
                }
            }))),
        });
        crate::provider_claims::replace_builtin(&registry, "test", availability.clone())
            .await
            .expect("test provider claim");

        let publish = content
            .send_raw(&json!({
                "op": "publish",
                "kind": "directory",
                "files": [{"path": "index.md", "data": "IyBUZXN0Cg=="}],
                "pin": true,
            }))
            .await
            .unwrap();
        assert_eq!(publish["data"]["repair_task"]["status"], "queued");
        assert_eq!(publish["data"]["repair_task"]["attempts"], 0);

        let first = invoke_content_repair_worker(
            &registry,
            json!({
                "op": "repair_worker",
                "force": true,
                "max_attempts": 1,
            }),
        )
        .await
        .unwrap();
        assert_eq!(first["data"]["checked"], 1);
        assert_eq!(first["data"]["failed"], 1);
        assert_eq!(first["data"]["results"][0]["status"], "repair_needed");

        let second = invoke_content_repair_worker(
            &registry,
            json!({
                "op": "repair_worker",
                "force": true,
                "max_attempts": 1,
            }),
        )
        .await
        .unwrap();
        assert_eq!(second["data"]["checked"], 0);
        assert_eq!(
            second["data"]["abuse_controls"]["exhausted_attempts_skipped"],
            1
        );
        assert_eq!(
            second["data"]["network_abuse_policy"]["schema"],
            CONTENT_NETWORK_ABUSE_POLICY_SCHEMA
        );
        assert_eq!(
            second["data"]["network_abuse_policy"]["status"],
            "local_worker_throttled"
        );
        assert_eq!(
            second["data"]["repair_fleet"]["exhausted_attempts_skipped"],
            1
        );
        assert_eq!(
            second["data"]["repair_fleet"]["production_federation"]["external_workers"],
            false
        );
        assert_eq!(
            second["data"]["external_repair_fleet_policy"]["run"]["exhausted_attempts_skipped"],
            1
        );
        assert_eq!(
            second["data"]["external_repair_fleet_policy"]["external_fleet"]["configured"],
            false
        );

        let requests = availability.requests.lock().await;
        assert_eq!(requests.len(), 2);
    }

    /// A `carrier_replica` ensure asks this peer for exactly one copy on
    /// itself. The publisher admitted it and counts it as one distinct peer,
    /// so its own verified local pin is the whole requested placement.
    ///
    /// Before this, a successful local pin was still forwarded to the
    /// configured external placement service. On the custody hosts that target
    /// was then the Compose placeholder `https://replica.invalid/ensure`, so a
    /// pin that had already succeeded came back `repair_needed` and the
    /// publisher re-imported the entire object it had just placed.
    #[tokio::test]
    async fn carrier_replica_ensure_proves_the_local_pin_without_external_placement() {
        let (_data_dir, registry, ipfs, content) = registry_with_content_and_ipfs().await;
        let availability = Arc::new(MockAvailabilityProvider {
            requests: Mutex::new(Vec::new()),
            response: Mutex::new(provider_ok(json!({
                "availability": {
                    "status": "repair_needed",
                    "provider": "availability-provider",
                    "policy": "network_default",
                    "replicas": 0,
                    "reason": "https://replica.invalid/ensure is unreachable",
                }
            }))),
        });
        crate::provider_claims::replace_builtin(&registry, "test", availability.clone())
            .await
            .expect("test provider claim");

        // Both policies mean the same thing to this peer: the publisher has
        // handed it the object and wants it held. `carrier_block_graph_import`
        // is the arbitrary-DAG path, where the blocks arrived immediately
        // before this call.
        // Listed literally rather than read from the production constant, so
        // dropping a policy from that constant fails here instead of quietly
        // shrinking what this test covers.
        for policy in ["carrier_replica", "carrier_block_graph_import"] {
            let response = content
                .send_raw(&json!({
                    "op": "ensure",
                    "cid": TEST_CID,
                    "availability_policy": policy,
                    "availability_requirements": {
                        "min_replicas": 1,
                        "max_replicas": 1,
                        "require_live_multi_peer_proof": false,
                    },
                }))
                .await
                .unwrap();

            assert_eq!(response["status"], "ok", "policy {policy}");
            assert_eq!(
                response["data"]["availability"]["status"], "local_pinned",
                "policy {policy}"
            );
            assert_eq!(
                response["data"]["availability"]["replicas"], 1,
                "policy {policy}"
            );
            assert!(
                ipfs.pinned.lock().await.iter().any(|cid| cid == TEST_CID),
                "the local replica must be really pinned before it is claimed ({policy})"
            );
            assert!(
                availability.requests.lock().await.is_empty(),
                "one local copy must not depend on an unrelated external \
                 placement service ({policy})"
            );
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn content_publish_accepts_carrier_announced_availability() {
        let (_data_dir, registry, _ipfs, content) = registry_with_content_and_ipfs().await;
        let availability = Arc::new(MockAvailabilityProvider {
            requests: Mutex::new(Vec::new()),
            response: Mutex::new(provider_ok(json!({
                "availability": {
                    "status": "carrier_announced",
                    "provider": "carrier-availability",
                    "policy": "network_default",
                    "replicas": 1,
                    "transport": "carrier-gossip",
                    "topic": "elastos://carrier/content/test/availability",
                    "peer_selection": {
                        "mode": "carrier_topic",
                        "topic": "elastos://carrier/content/test/availability",
                        "live_multi_peer_proof": true
                    },
                    "quota": {
                        "policy": "carrier_policy",
                        "max_replicas": 1
                    },
                    "repair_worker": {
                        "scheduled": false,
                        "status": "carrier_announced"
                    }
                }
            }))),
        });
        crate::provider_claims::replace_builtin(&registry, "test", availability.clone())
            .await
            .expect("test provider claim");

        let response = content
            .send_raw(&json!({
                "op": "publish",
                "kind": "directory",
                "files": [{"path": "index.md", "data": "IyBDYXJyaWVyCg=="}],
                "object_did": "did:key:z6Mkobject",
                "publisher_did": "did:key:z6Mkpublisher",
                "pin": true,
            }))
            .await
            .unwrap();

        assert_eq!(response["status"], "ok");
        assert_eq!(
            response["data"]["availability"]["status"],
            "carrier_announced"
        );
        assert_eq!(
            response["data"]["availability"]["provider"],
            "carrier-availability"
        );
        assert_eq!(
            response["data"]["receipt"]["payload"]["status"],
            "carrier_announced"
        );
        assert_eq!(
            response["data"]["receipt"]["payload"]["provider"],
            "carrier-availability"
        );
        assert_eq!(
            response["data"]["receipt"]["payload"]["policy"],
            "network_default"
        );
        assert_eq!(
            response["data"]["receipt"]["payload"]["peer_selection"]["topic"],
            "elastos://carrier/content/test/availability"
        );
        assert_eq!(
            response["data"]["receipt"]["payload"]["quota"]["policy"],
            "carrier_policy"
        );

        let requests = availability.requests.lock().await;
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0]["op"], "ensure");
        assert_eq!(requests[0]["local"]["replicas"], 1);
        assert_eq!(requests[0]["policy"], "network_default");
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn content_publish_rejects_unproven_multi_peer_availability_claim() {
        let (_data_dir, registry, _ipfs, content) = registry_with_content_and_ipfs().await;
        let availability = Arc::new(MockAvailabilityProvider {
            requests: Mutex::new(Vec::new()),
            response: Mutex::new(provider_ok(json!({
                "availability": {
                    "status": "network_available",
                    "provider": "thin-availability-provider",
                    "policy": "network_default",
                    "replicas": 2
                }
            }))),
        });
        crate::provider_claims::replace_builtin(&registry, "test", availability.clone())
            .await
            .expect("test provider claim");

        let response = content
            .send_raw(&json!({
                "op": "publish",
                "kind": "directory",
                "files": [{"path": "index.md", "data": "IyBVbnByb3Zlbgo="}],
                "pin": true,
            }))
            .await
            .unwrap();

        assert_eq!(response["status"], "ok");
        assert_eq!(response["data"]["availability"]["status"], "repair_needed");
        assert_eq!(
            response["data"]["availability"]["provider"],
            "thin-availability-provider"
        );
        assert!(response["data"]["availability"]["reason"]
            .as_str()
            .unwrap()
            .contains("peer_selection"));
        assert_eq!(
            response["data"]["receipt"]["payload"]["status"],
            "repair_needed"
        );
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn content_publish_enforces_availability_requirements() {
        let (_data_dir, registry, _ipfs, content) = registry_with_content_and_ipfs().await;
        let availability = Arc::new(MockAvailabilityProvider {
            requests: Mutex::new(Vec::new()),
            response: Mutex::new(provider_ok(json!({
                "availability": {
                    "status": "network_available",
                    "provider": "elacity-supernode",
                    "policy": "smartweb_default",
                    "replicas": 2,
                    "peer_selection": {
                        "mode": "carrier_topic",
                        "live_multi_peer_proof": true
                    },
                    "quota": {
                        "policy": "operator_default",
                        "max_replicas": 2
                    },
                    "repair_worker": {
                        "scheduled": false,
                        "status": "healthy"
                    }
                }
            }))),
        });
        crate::provider_claims::replace_builtin(&registry, "test", availability.clone())
            .await
            .expect("test provider claim");

        let response = content
            .send_raw(&json!({
                "op": "publish",
                "kind": "directory",
                "files": [{"path": "index.md", "data": "IyBSZXF1aXJlbWVudAo="}],
                "pin": true,
                "availability_requirements": {
                    "min_replicas": 3,
                    "max_replicas": 3,
                    "require_live_multi_peer_proof": true
                }
            }))
            .await
            .unwrap();

        assert_eq!(response["status"], "ok");
        assert_eq!(response["data"]["availability"]["status"], "repair_needed");
        assert!(response["data"]["availability"]["reason"]
            .as_str()
            .unwrap()
            .contains("below required 3"));
        assert_eq!(
            response["data"]["receipt"]["payload"]["status"],
            "repair_needed"
        );

        let requests = availability.requests.lock().await;
        assert_eq!(requests[0]["requirements"]["min_replicas"], 3);
        assert_eq!(requests[0]["requirements"]["max_replicas"], 3);
        assert_eq!(
            requests[0]["requirements"]["require_live_multi_peer_proof"],
            true
        );
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn content_publish_requires_peer_selection_policy_metadata() {
        let (_data_dir, registry, _ipfs, content) = registry_with_content_and_ipfs().await;
        let availability = Arc::new(MockAvailabilityProvider {
            requests: Mutex::new(Vec::new()),
            response: Mutex::new(provider_ok(json!({
                "availability": {
                    "status": "network_available",
                    "provider": "policyless-availability",
                    "policy": "network_default",
                    "replicas": 1,
                    "peer_selection": {
                        "live_multi_peer_proof": false
                    },
                    "quota": {
                        "policy": "operator_default",
                        "max_replicas": 1
                    },
                    "repair_worker": {
                        "scheduled": false,
                        "status": "healthy"
                    }
                }
            }))),
        });
        crate::provider_claims::replace_builtin(&registry, "test", availability.clone())
            .await
            .expect("test provider claim");

        let response = content
            .send_raw(&json!({
                "op": "publish",
                "kind": "directory",
                "files": [{"path": "index.md", "data": "IyBQb2xpY3kK"}],
                "pin": true,
            }))
            .await
            .unwrap();

        assert_eq!(response["status"], "ok");
        assert_eq!(response["data"]["availability"]["status"], "repair_needed");
        assert!(response["data"]["availability"]["reason"]
            .as_str()
            .unwrap()
            .contains("peer_selection requires mode or strategy"));
        assert_eq!(
            response["data"]["receipt"]["payload"]["status"],
            "repair_needed"
        );
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn content_publish_directory_injects_object_manifest() {
        let (_data_dir, _registry, ipfs, content) = registry_with_content_and_ipfs().await;
        let response = content
            .send_raw(&json!({
                "op": "publish",
                "kind": "directory",
                "object_kind": "document",
                "files": [{"path": "index.md", "data": "IyBUZXN0Cg=="}],
                "object_did": "did:key:z6Mkobject",
                "publisher_did": "did:key:z6Mkpublisher",
            }))
            .await
            .unwrap();

        assert_eq!(response["status"], "ok");
        let directories = ipfs.added_directories.lock().await;
        let manifest_entry = directories[0]
            .iter()
            .find(|entry| entry["path"].as_str() == Some(OBJECT_MANIFEST_PATH))
            .expect("object manifest should be injected");
        let manifest_bytes = base64::engine::general_purpose::STANDARD
            .decode(manifest_entry["data"].as_str().unwrap())
            .unwrap();
        let manifest: ContentObjectManifest = serde_json::from_slice(&manifest_bytes).unwrap();

        assert_eq!(manifest.schema, OBJECT_MANIFEST_SCHEMA);
        assert_eq!(manifest.kind, "document");
        assert_eq!(manifest.object_did.as_deref(), Some("did:key:z6Mkobject"));
        assert_eq!(
            manifest.publisher_did.as_deref(),
            Some("did:key:z6Mkpublisher")
        );
        assert_eq!(manifest.files.len(), 1);
        assert_eq!(manifest.files[0].path, "index.md");
        assert!(manifest.content_digest.starts_with("sha256:"));
    }

    #[tokio::test]
    async fn content_publish_file_cids_returns_only_leafs_in_the_content_package() {
        let (_data_dir, registry, ipfs, _) = registry_with_content_and_ipfs().await;
        let directory = tempfile::tempdir().unwrap();
        std::fs::write(directory.path().join("index.md"), b"content").unwrap();
        let (cid, files) = publish_directory_with_file_cids(
            &registry,
            directory.path(),
            "document",
            "did:key:z6Mkobject",
            "did:key:z6Mkpublisher",
            ContentPublishRequirements::new(1, false).unwrap(),
        )
        .await
        .unwrap();
        assert_eq!(cid, TEST_CID);
        assert_eq!(
            files,
            [("index.md".into(), TEST_CID.into())].into_iter().collect()
        );
        assert_eq!(ipfs.requests.lock().await[0]["include_file_cids"], true);
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[tokio::test]
    async fn content_staged_publication_streams_private_files_before_pin() {
        use crate::custody_pool_seal::storage::RemoteSealStorage;
        use crate::protected_content_runtime::host_custody_storage_bytes;

        let (data_dir, registry, ipfs, _) = registry_with_content_and_ipfs().await;
        crate::host_trust::write_host_trust(
            data_dir.path(),
            crate::host_trust::HostTrustModeV1::WciOperated,
            Some(2048),
        )
        .unwrap();
        let staged = RemoteSealStorage::reserve(data_dir.path(), 2048)
            .await
            .unwrap();
        let root = staged.directory();
        std::fs::write(root.join("encrypted.bin"), b"ciphertext").unwrap();
        let public_attempt = json!({"op": STAGED_CONTENT_PUBLISH_OP, "directory": root});
        assert!(registry.send_raw("content", &public_attempt).await.is_err());
        let policy = ContentPublishRequirements::new(1, false)
            .unwrap()
            .with_availability_policy(LOCAL_PIN_AVAILABILITY_POLICY)
            .unwrap();
        let refused = publish_staged_protected_content(
            &registry,
            root,
            "did:key:z6Mkobject",
            "did:key:z6Mkpublisher",
            policy.clone(),
        )
        .await
        .unwrap_err();
        assert!(refused
            .to_string()
            .contains(crate::host_trust::HOST_STORAGE_FULL));
        assert!(ipfs.requests.lock().await.is_empty());
        assert_eq!(host_custody_storage_bytes(data_dir.path()).unwrap(), 2048);
        crate::host_trust::write_host_trust(
            data_dir.path(),
            crate::host_trust::HostTrustModeV1::WciOperated,
            Some(4096),
        )
        .unwrap();
        let (cid, files) = publish_staged_protected_content(
            &registry,
            root,
            "did:key:z6Mkobject",
            "did:key:z6Mkpublisher",
            policy,
        )
        .await
        .unwrap();
        assert_eq!(cid, TEST_CID);
        assert_eq!(
            files,
            BTreeMap::from([("encrypted.bin".into(), TEST_CID.into())])
        );
        let requests = ipfs.requests.lock().await;
        assert_eq!(
            requests
                .iter()
                .map(|req| req["op"].as_str().unwrap())
                .collect::<Vec<_>>(),
            ["runtime_add_local_object", "pin"]
        );
        assert_eq!(requests[0]["include_file_cids"], true);
        assert_eq!(
            requests[0]["object"]["files"][1],
            json!({"path": "encrypted.bin", "size": 10})
        );
        assert!(!root.join(OBJECT_MANIFEST_PATH).exists());
        let imported: u64 = requests[0]["object"]["files"]
            .as_array()
            .unwrap()
            .iter()
            .map(|file| file["size"].as_u64().unwrap())
            .sum();
        assert_eq!(
            host_custody_storage_bytes(data_dir.path()).unwrap(),
            2048 + imported
        );
        drop(staged);
        assert_eq!(
            host_custody_storage_bytes(data_dir.path()).unwrap(),
            imported
        );
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn content_publish_directory_accepts_linked_release_manifest() {
        let (_data_dir, _registry, ipfs, content) = registry_with_content_and_ipfs().await;
        let release_response = content
            .send_raw(&json!({
                "op": "publish",
                "kind": "directory",
                "object_kind": "release",
                "links": [{"rel": "payload", "cid": TEST_CID}],
                "files": [{"path": "release.json", "data": "e30="}],
            }))
            .await
            .unwrap();
        assert_eq!(release_response["status"], "ok");

        let directories = ipfs.added_directories.lock().await;
        let manifest_entry = directories[0]
            .iter()
            .find(|entry| entry["path"].as_str() == Some(OBJECT_MANIFEST_PATH))
            .expect("object manifest should be injected");
        let manifest_bytes = base64::engine::general_purpose::STANDARD
            .decode(manifest_entry["data"].as_str().unwrap())
            .unwrap();
        let manifest: ContentObjectManifest = serde_json::from_slice(&manifest_bytes).unwrap();
        assert_eq!(manifest.kind, "release");
        assert_eq!(manifest.links.len(), 1);
        assert_eq!(manifest.links[0].rel, "payload");
        assert_eq!(manifest.links[0].cid, TEST_CID);
    }

    #[tokio::test]
    async fn content_publish_directory_rejects_retired_sealed_object_kind() {
        let (_data_dir, _registry, _ipfs, content) = registry_with_content_and_ipfs().await;
        let error = content
            .send_raw(&json!({
                "op": "publish",
                "kind": "directory",
                "object_kind": "sealed",
                "files": [{"path": "sealed.json", "data": "e30="}],
            }))
            .await
            .expect_err("the retired provisional sealed object kind must fail closed");

        assert!(
            error
                .to_string()
                .contains("unsupported content object kind"),
            "unexpected error: {error}"
        );
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn content_publish_directory_sorts_entries_for_stable_cids() {
        let (_data_dir, _registry, ipfs, content) = registry_with_content_and_ipfs().await;
        let response = content
            .send_raw(&json!({
                "op": "publish",
                "kind": "directory",
                "object_kind": "share",
                "files": [
                    {"path": "z.md", "data": "eg=="},
                    {"path": "a.md", "data": "YQ=="}
                ],
            }))
            .await
            .unwrap();

        assert_eq!(response["status"], "ok");
        let directories = ipfs.added_directories.lock().await;
        let paths = directories[0]
            .iter()
            .map(|entry| entry["path"].as_str().unwrap().to_string())
            .collect::<Vec<_>>();
        assert_eq!(paths, vec![OBJECT_MANIFEST_PATH, "a.md", "z.md"]);
    }

    /// A folder that holds a link to an outside file or an outside folder is
    /// refused before the provider is asked for anything.
    #[cfg(unix)]
    #[tokio::test]
    async fn publish_directory_refuses_links_and_sends_the_provider_nothing() {
        let (_data_dir, registry, ipfs, _content) = registry_with_content_and_ipfs().await;
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("other.md"), b"outside-text").unwrap();
        std::fs::create_dir(outside.path().join("dir")).unwrap();
        std::fs::write(outside.path().join("dir/inner.md"), b"outside-text").unwrap();

        for (target, link) in [("other.md", "linked.md"), ("dir", "linked")] {
            let folder = tempfile::tempdir().unwrap();
            std::fs::write(folder.path().join("ok.md"), b"own").unwrap();
            std::os::unix::fs::symlink(outside.path().join(target), folder.path().join(link))
                .unwrap();
            let error = publish_directory_via_provider_with_kind(
                &registry,
                folder.path(),
                "share",
                None,
                None,
            )
            .await
            .unwrap_err();
            assert!(
                error
                    .to_string()
                    .contains(crate::ipfs::LINKED_PUBLISH_ENTRY),
                "{error}"
            );
            assert!(ipfs.requests.lock().await.is_empty());
            assert!(ipfs.added_directories.lock().await.is_empty());

            // No link: the same folder publishes its own file only.
            std::fs::remove_file(folder.path().join(link)).unwrap();
            publish_directory_via_provider_with_kind(&registry, folder.path(), "share", None, None)
                .await
                .unwrap();
            let mut directories = ipfs.added_directories.lock().await;
            let sent = serde_json::to_string(&*directories).unwrap();
            assert!(sent.contains("ok.md"), "{sent}");
            let other = base64::engine::general_purpose::STANDARD.encode(b"outside-text");
            assert!(!sent.contains(&other) && !sent.contains("linked"), "{sent}");
            directories.clear();
            ipfs.requests.lock().await.clear();
        }
    }

    #[tokio::test]
    async fn content_publish_directory_rejects_ambiguous_object_shape() {
        let (_data_dir, _registry, _ipfs, content) = registry_with_content_and_ipfs().await;
        let duplicate_path = content
            .send_raw(&json!({
                "op": "publish",
                "kind": "directory",
                "object_kind": "share",
                "files": [
                    {"path": "index.md", "data": "YQ=="},
                    {"path": "index.md", "data": "Yg=="}
                ],
            }))
            .await
            .unwrap_err();
        assert!(duplicate_path
            .to_string()
            .contains("duplicate directory publish path"));

        let unknown_kind = content
            .send_raw(&json!({
                "op": "publish",
                "kind": "directory",
                "object_kind": "random",
                "files": [{"path": "index.md", "data": "YQ=="}],
            }))
            .await
            .unwrap_err();
        assert!(unknown_kind
            .to_string()
            .contains("unsupported content object kind"));

        let invalid_link = content
            .send_raw(&json!({
                "op": "publish",
                "kind": "directory",
                "object_kind": "release",
                "links": [{"rel": "Bad Rel", "cid": TEST_CID}],
                "files": [{"path": "release.json", "data": "e30="}],
            }))
            .await
            .unwrap_err();
        assert!(invalid_link.to_string().contains("content object link rel"));

        let invalid_link_cid = content
            .send_raw(&json!({
                "op": "publish",
                "kind": "directory",
                "object_kind": "release",
                "links": [{"rel": "release", "cid": "not-a-cid"}],
                "files": [{"path": "release.json", "data": "e30="}],
            }))
            .await
            .unwrap_err();
        assert!(invalid_link_cid
            .to_string()
            .contains("invalid content object link cid"));
    }

    #[test]
    fn content_object_kind_accepts_protected_content_listing() {
        assert_eq!(
            validate_content_object_kind("protected-content-listing").unwrap(),
            "protected-content-listing"
        );
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn content_unpublish_wraps_ipfs_unpin() {
        let (_data_dir, _registry, ipfs, content) = registry_with_content_and_ipfs().await;
        let response = content
            .send_raw(&json!({
                "op": "unpublish",
                "cid": TEST_CID,
            }))
            .await
            .unwrap();

        assert_eq!(response["status"], "ok");
        assert_eq!(response["data"]["cid"], TEST_CID);
        assert_eq!(
            response["data"]["receipt"]["payload"]["status"],
            "local_unpinned"
        );
        assert_eq!(
            ipfs.unpinned.lock().await.as_slice(),
            [TEST_CID.to_string()]
        );
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn content_repair_pins_cid_and_records_receipt() {
        let (_data_dir, _registry, ipfs, content) = registry_with_content_and_ipfs().await;
        let response = content
            .send_raw(&json!({
                "op": "repair",
                "cid": TEST_CID,
            }))
            .await
            .unwrap();

        assert_eq!(response["status"], "ok");
        assert_eq!(response["data"]["availability"]["status"], "local_pinned");
        assert_eq!(
            response["data"]["receipt"]["payload"]["policy"],
            "local_repair_pin"
        );
        assert_eq!(ipfs.pinned.lock().await.as_slice(), [TEST_CID.to_string()]);
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn content_ensure_pins_cid_and_records_policy() {
        let (_data_dir, _registry, ipfs, content) = registry_with_content_and_ipfs().await;
        let response = content
            .send_raw(&json!({
                "op": "ensure",
                "cid": TEST_CID,
            }))
            .await
            .unwrap();

        assert_eq!(response["status"], "ok");
        assert_eq!(response["data"]["availability"]["status"], "local_pinned");
        assert_eq!(
            response["data"]["receipt"]["payload"]["policy"],
            "local_ensure_pin"
        );
        assert_eq!(ipfs.pinned.lock().await.as_slice(), [TEST_CID.to_string()]);
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn content_repair_records_repair_needed_when_pin_fails() {
        let (_data_dir, _registry, ipfs, content) = registry_with_content_and_ipfs().await;
        *ipfs.pin_error.lock().await = Some("not available".to_string());

        let response = content
            .send_raw(&json!({
                "op": "repair",
                "cid": TEST_CID,
            }))
            .await
            .unwrap();

        assert_eq!(response["status"], "ok");
        assert_eq!(response["data"]["availability"]["status"], "repair_needed");
        assert_eq!(response["data"]["availability"]["reason"], "not available");
        assert_eq!(
            response["data"]["availability"]["repair_worker"]["scheduled"],
            true
        );
        assert_eq!(
            response["data"]["receipt"]["payload"]["status"],
            "repair_needed"
        );
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn content_ensure_imports_complete_local_object_when_pin_fails() {
        let (data_dir, registry, ipfs, content) = registry_with_content_and_ipfs().await;
        *ipfs.pin_error.lock().await = Some("not in local repo".to_string());
        let body = b"hello object";
        let digest = format!("{:x}", sha2::Sha256::digest(body));
        let object_dir = data_dir.path().join("held-object");
        std::fs::create_dir_all(&object_dir).unwrap();
        std::fs::write(object_dir.join("index.md"), body).unwrap();
        std::fs::write(
            object_dir.join(OBJECT_MANIFEST_PATH),
            serde_json::to_vec(&json!({
                "schema": OBJECT_MANIFEST_SCHEMA,
                "kind": "directory",
                "content_digest": format!("sha256:{digest}"),
                "files": [{
                    "path": "index.md",
                    "sha256": digest,
                    "size": body.len() as u64
                }],
            }))
            .unwrap(),
        )
        .unwrap();
        let availability = Arc::new(MockAvailabilityProvider {
            requests: Mutex::new(Vec::new()),
            response: Mutex::new(provider_ok(json!({
                "availability": {
                    "status": "carrier_announced",
                    "provider": "carrier-availability",
                    "policy": "network_default",
                    "replicas": 1,
                    "peer_selection": {
                        "mode": "carrier_topic",
                        "strategy": "local_holder",
                        "topic": "elastos.content.availability"
                    },
                    "quota": {
                        "policy": "local_holder",
                        "status": "within_quota"
                    },
                    "repair_worker": {
                        "scheduled": false,
                        "status": "idle"
                    }
                }
            }))),
        });
        crate::provider_claims::replace_builtin(&registry, "test", availability.clone())
            .await
            .expect("test provider claim");

        let response = content
            .send_raw(&json!({
                "op": "ensure",
                "cid": TEST_CID,
            }))
            .await
            .unwrap();

        assert_eq!(response["status"], "ok", "{response}");
        assert_ne!(
            response["data"]["availability"]["status"], "repair_needed",
            "complete local object must become a Content replica: {response}"
        );
        assert_eq!(response["data"]["availability"]["replicas"], 1);
        assert_eq!(ipfs.added_directories.lock().await.len(), 1);
        let sent = availability.requests.lock().await;
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0]["op"], "ensure");
        assert_eq!(sent[0]["local"]["replicas"], 1);
        assert_eq!(sent[0]["local"]["policy"], "local_object_import");
        assert_eq!(
            response["data"]["availability"]["status"],
            "carrier_announced"
        );
    }

    #[test]
    fn shared_folder_scan_can_stop_between_reads() {
        let root = tempfile::tempdir().unwrap();
        write_object_for_test(root.path(), "film", &vec![1; 256 * 1024]);
        let reading = std::cell::Cell::new(false);
        assert!(!local_object_dir_is_complete(root.path(), &|| reading.replace(true)));
        assert!(reading.get());
        assert!(local_object_dir_is_complete(root.path(), &|| false));
    }

    #[cfg(unix)]
    #[test]
    fn shared_folder_scan_skips_a_pipe_without_waiting_for_a_writer() {
        let root = tempfile::tempdir().unwrap();
        let songs = root.path().join("songs");
        let films = root.path().join("films");
        for dir in [&songs, &films] {
            std::fs::create_dir(dir).unwrap();
            write_object_for_test(dir, "track", b"music");
        }
        let pipe = films.join("track");
        std::fs::remove_file(&pipe).unwrap();
        use nix::sys::stat::Mode;
        nix::unistd::mkfifo(&pipe, Mode::S_IRUSR | Mode::S_IWUSR).unwrap();
        let (send, receive) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .build()
                .unwrap();
            let found = runtime
                .block_on(complete_local_object_dirs(root.path()))
                .unwrap();
            drop(runtime);
            send.send(found).unwrap();
        });
        let result = receive.recv_timeout(Duration::from_secs(2));
        if matches!(result, Err(std::sync::mpsc::RecvTimeoutError::Timeout)) {
            // Release the reader if a regression made the open block.
            use std::os::unix::fs::OpenOptionsExt;
            let _ = OpenOptions::new()
                .write(true)
                .custom_flags(libc::O_NONBLOCK)
                .open(pipe);
        }
        worker.join().unwrap();
        assert_eq!(result.unwrap(), [songs]);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn startup_returns_before_the_shared_folder_scan_and_restores_it_later() {
        use crate::carrier::{
            start_isolated_carrier_node_with_registry, CarrierAvailabilityProvider,
            CarrierRuntimeService,
        };
        let (home, registry, ipfs, content) = registry_with_content_and_ipfs().await;
        let ensure = json!({"op": "ensure", "cid": TEST_CID});
        assert_eq!(content.send_raw(&ensure).await.unwrap()["status"], "ok");
        ipfs.pinned.lock().await.clear();
        let (key, did) = elastos_identity::derive_did(&[78; 32]);
        let node = start_isolated_carrier_node_with_registry(
            &key,
            &did,
            home.path().to_owned(),
            Some(Arc::downgrade(&registry)),
        )
        .await
        .unwrap();
        let availability = CarrierAvailabilityProvider::with_provider_registry_and_data_dir(
            node.gossip_state.clone(),
            Arc::downgrade(&registry),
            home.path().to_owned(),
        );
        let mut service = CarrierRuntimeService::new(node);
        service.restore_later(Arc::new(availability), Some(content));
        // On this single-thread runtime the worker cannot run until we yield.
        // A share created after startup must be part of the first scan.
        let songs = home.path().join("songs");
        std::fs::create_dir(&songs).unwrap();
        write_object_for_test(&songs, "song", b"music");
        tokio::time::timeout(Duration::from_secs(5), async {
            while ipfs.pinned.lock().await.is_empty() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        service.shutdown().await.unwrap();
        assert_eq!(ipfs.added_directories.lock().await.len(), 1);
        assert_eq!(ipfs.pinned.lock().await.as_slice(), [TEST_CID.to_string()]);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn share_restore_reports_a_failed_import_and_continues() {
        let (home, _registry, ipfs, content) = registry_with_content_and_ipfs().await;
        content.ensure(&json!({"cid": TEST_CID})).await.unwrap();
        ipfs.pinned.lock().await.clear();
        for name in ["songs", "films"] {
            let dir = home.path().join(name);
            std::fs::create_dir(&dir).unwrap();
            write_object_for_test(&dir, "track", b"music");
        }
        *ipfs.fail_next_import.lock().await = true;
        content.restore_complete_local_objects().await;
        assert_eq!(ipfs.pinned.lock().await.as_slice(), [TEST_CID]);
        assert!(restore_failed(home.path()));
        content.restore_complete_local_objects().await;
        assert!(!restore_failed(home.path()));
    }

    #[cfg(unix)]
    fn restore_failed(home: &Path) -> bool {
        crate::notifications::load_summary(home)
            .unwrap()
            .entries
            .iter()
            .any(|entry| entry.kind == "share_restore" && entry.body.contains("Restart Home"))
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn share_restore_reports_a_replica_that_needs_repair() {
        let (home, registry, _ipfs, content) = registry_with_content_and_ipfs().await;
        content.ensure(&json!({"cid": TEST_CID})).await.unwrap();
        let dir = home.path().join("songs");
        std::fs::create_dir(&dir).unwrap();
        write_object_for_test(&dir, "song", b"music");
        let availability = Arc::new(MockAvailabilityProvider {
            requests: Mutex::new(Vec::new()),
            response: Mutex::new(provider_error("unavailable", "try later")),
        });
        crate::provider_claims::replace_builtin(&registry, "test", availability)
            .await
            .unwrap();
        content.restore_complete_local_objects().await;
        assert_eq!(
            content
                .latest_repair_task_for_cid(TEST_CID)
                .unwrap()
                .unwrap()
                .status,
            "queued"
        );
        assert!(restore_failed(home.path()));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn share_restore_checks_for_local_objects_before_reporting_a_damaged_ledger() {
        let (home, _registry, ipfs, content) = registry_with_content_and_ipfs().await;
        let ledger = content.receipts_path();
        std::fs::create_dir_all(ledger.parent().unwrap()).unwrap();
        // Startup removes torn lines. A whole but malformed entry survives.
        std::fs::write(ledger, br#"{"payload":{},"signature":""}"#).unwrap();
        mend_content_lists(home.path());
        assert!(content.latest_receipts().is_err());
        content.restore_complete_local_objects().await;
        assert!(!restore_failed(home.path()));
        let dir = home.path().join("songs");
        std::fs::create_dir(&dir).unwrap();
        write_object_for_test(&dir, "song", b"music");
        content.restore_complete_local_objects().await;
        assert!(restore_failed(home.path()));
        assert!(ipfs.added_directories.lock().await.is_empty());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn share_restore_without_receipts_needs_no_registry() {
        let home = tempfile::tempdir().unwrap();
        let content = ContentProvider::new(home.path().to_owned(), Weak::new());
        content.restore_complete_local_objects().await;
        assert!(!restore_failed(home.path()));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn share_restore_reports_stalled_collection() {
        let (home, _registry, ipfs, content) = registry_with_content_and_ipfs().await;
        content.ensure(&json!({"cid": TEST_CID})).await.unwrap();
        let dir = home.path().join("songs");
        std::fs::create_dir(&dir).unwrap();
        write_object_for_test(&dir, "song", b"music");
        let _collection = crate::ipfs_exchange::collection_guard(home.path()).unwrap();
        let mut restore = std::pin::pin!(content.restore_complete_local_objects());
        tokio::select! {
            _ = &mut restore => panic!("restore skipped the wait"),
            _ = tokio::time::sleep(Duration::from_secs(5)) => panic!("missing restore notice"),
            _ = async {
                while crate::notifications::load_summary(home.path()).unwrap().entries.is_empty() {
                    tokio::task::yield_now().await;
                }
            } => {}
        }
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(61)).await;
        tokio::time::timeout(Duration::from_secs(1), restore)
            .await
            .unwrap();
        assert!(restore_failed(home.path()));
        assert!(ipfs.added_directories.lock().await.is_empty());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn share_restore_scan_failure_keeps_the_repair_queued() {
        let (_home, _registry, ipfs, content) = registry_with_content_and_ipfs().await;
        *ipfs.pin_error.lock().await = Some("not available".into());
        let pool = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let stopped = pool.handle().clone();
        pool.shutdown_background();
        let _entered = stopped.enter();
        let response = content.repair(&json!({"cid": TEST_CID})).await.unwrap();
        assert_eq!(response["status"], "ok");
        assert_eq!(response["data"]["availability"]["status"], "repair_needed");
        assert_eq!(response["data"]["availability"]["reason"], "not available");
        assert_eq!(response["data"]["repair_task"]["status"], "queued");
        assert_eq!(
            content
                .latest_receipt_for_cid(TEST_CID)
                .unwrap()
                .unwrap()
                .payload
                .status,
            "repair_needed"
        );
        assert_eq!(
            content
                .latest_repair_task_for_cid(TEST_CID)
                .unwrap()
                .unwrap()
                .status,
            "queued"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn startup_restore_reports_collection_then_resumes_the_same_share() {
        let (home, _registry, ipfs, content) = registry_with_content_and_ipfs().await;
        let ensure = json!({"op": "ensure", "cid": TEST_CID});
        assert_eq!(content.send_raw(&ensure).await.unwrap()["status"], "ok");
        ipfs.pinned.lock().await.clear();
        let dir = home.path().join("songs");
        std::fs::create_dir(&dir).unwrap();
        write_object_for_test(&dir, "song", b"music");
        let collection = crate::ipfs_exchange::collection_guard(home.path()).unwrap();
        let notice = || {
            crate::notifications::load_summary(home.path())
                .unwrap()
                .entries
                .into_iter()
                .find(|entry| entry.kind == "share_restore")
        };
        let mut restore = std::pin::pin!(content.restore_complete_local_objects());
        tokio::select! {
            _ = &mut restore => panic!("restore stopped while collection was busy"),
            _ = tokio::time::sleep(Duration::from_secs(5)) => panic!("missing restore notice"),
            _ = async {
                while notice().is_none() {
                    tokio::task::yield_now().await;
                }
            } => {}
        }
        let waiting = notice().unwrap();
        assert!(waiting.body.contains("automatically"));
        assert!(waiting.body.contains("up to one minute"));
        assert!(ipfs.added_directories.lock().await.is_empty());
        drop(collection);
        tokio::time::timeout(Duration::from_secs(5), restore)
            .await
            .unwrap();
        assert_eq!(ipfs.pinned.lock().await.as_slice(), [TEST_CID.to_string()]);
        assert!(notice().is_none());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn share_restore_keeps_readable_shares_beside_an_unreadable_folder() {
        use std::os::unix::fs::PermissionsExt;

        let (home, _registry, ipfs, content) = registry_with_content_and_ipfs().await;
        let ensure = json!({"op": "ensure", "cid": TEST_CID});
        assert_eq!(content.send_raw(&ensure).await.unwrap()["status"], "ok");
        ipfs.pinned.lock().await.clear();
        let songs = home.path().join("songs");
        std::fs::create_dir(&songs).unwrap();
        write_object_for_test(&songs, "song", b"music");
        let private = home.path().join("private");
        std::fs::create_dir(&private).unwrap();
        std::fs::set_permissions(&private, std::fs::Permissions::from_mode(0o000)).unwrap();

        content.restore_complete_local_objects().await;
        *ipfs.pin_error.lock().await = Some("not in local repo".into());
        let fallback = content.send_raw(&ensure).await;
        std::fs::set_permissions(&private, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(
            fallback.unwrap()["data"]["receipt"]["payload"]["policy"],
            "local_object_import"
        );
        assert_eq!(ipfs.added_directories.lock().await.len(), 2);
        assert_eq!(ipfs.pinned.lock().await.as_slice(), [TEST_CID, TEST_CID]);
    }

    #[test]
    fn share_restore_skips_a_child_that_disappeared() {
        let home = tempfile::tempdir().unwrap();
        let gone = home.path().join("gone");
        std::fs::create_dir(&gone).unwrap();
        let mut found = Vec::new();
        // The iterator has returned the entry, but the walk has not opened it yet.
        let removed = std::cell::Cell::new(false);
        walk_local_object_dirs(home.path(), 0, &mut found, &|| {
            if !removed.replace(true) {
                std::fs::remove_dir(&gone).unwrap();
            }
            false
        })
        .unwrap();
        assert!(removed.get());
        assert!(found.is_empty());
        walk_local_object_dirs(&gone, 1, &mut Vec::new(), &|| false).unwrap();
        assert_eq!(
            walk_local_object_dirs(&gone, 0, &mut Vec::new(), &|| false)
                .unwrap_err()
                .kind(),
            std::io::ErrorKind::NotFound
        );
    }

    #[cfg(unix)]
    #[test]
    fn share_restore_does_not_follow_directory_links() {
        let home = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        write_object_for_test(outside.path(), "song", b"music");
        std::os::unix::fs::symlink(outside.path(), home.path().join("link")).unwrap();
        let log = tempfile::NamedTempFile::new().unwrap();
        let subscriber = tracing_subscriber::fmt()
            .with_max_level(tracing::Level::WARN)
            .with_writer(log.reopen().unwrap())
            .finish();
        let _guard = crate::isolated_test_subscriber::with_isolated_test_subscriber(subscriber);
        let mut found = Vec::new();
        walk_local_object_dirs(home.path(), 0, &mut found, &|| false).unwrap();
        assert!(found.is_empty());
        assert!(std::fs::read_to_string(log.path())
            .unwrap()
            .contains("share scan skipped a symbolic link"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn shared_folder_scan_reports_a_root_that_cannot_be_listed() {
        let home = tempfile::tempdir().unwrap();
        let file = home.path().join("file");
        std::fs::write(&file, b"file").unwrap();
        assert!(matches!(
            complete_local_object_dirs(&file).await,
            Err(ProviderError::Io(_))
        ));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn startup_restore_reports_a_lost_scan_instead_of_an_empty_home() {
        let (home, registry, ipfs, content) = registry_with_content_and_ipfs().await;
        let ensure = json!({"op": "ensure", "cid": TEST_CID});
        assert_eq!(content.send_raw(&ensure).await.unwrap()["status"], "ok");
        ipfs.pinned.lock().await.clear();
        // A stopped pool drops the sender before the walk can answer.
        let pool = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let stopped = pool.handle().clone();
        pool.shutdown_background();
        {
            let _entered = stopped.enter();
            content.restore_complete_local_objects().await;
            assert!(matches!(
                complete_local_object_dirs(home.path()).await,
                Err(ProviderError::Provider(message)) if message == say!("server.share_scan_stopped")
            ));
            assert!(!content
                .import_complete_local_object_matching(&registry, TEST_CID)
                .await
                .unwrap());
        }
        let summary = crate::notifications::load_summary(home.path()).unwrap();
        assert!(summary
            .entries
            .iter()
            .any(|entry| entry.kind == "share_restore"
                && entry.body.contains("Restart Home")
                && !entry.read));
        assert!(ipfs.pinned.lock().await.is_empty());
        assert!(!content
            .import_complete_local_object_matching(&registry, TEST_CID)
            .await
            .unwrap());
        content.restore_complete_local_objects().await;
        assert!(crate::notifications::load_summary(home.path())
            .unwrap()
            .entries
            .iter()
            .all(|entry| entry.kind != "share_restore"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn startup_restore_respects_withdrawal_during_the_scan() {
        let (home, _registry, ipfs, content) = registry_with_content_and_ipfs().await;
        let dir = home.path().join("held-object");
        std::fs::create_dir(&dir).unwrap();
        write_object_for_test(&dir, "song", b"music");
        let ensure = json!({"op": "ensure", "cid": TEST_CID});
        assert_eq!(content.send_raw(&ensure).await.unwrap()["status"], "ok");
        ipfs.pinned.lock().await.clear();

        // Start the scan after reading the receipts, then let unpublish finish
        // before the caller processes the directories.
        let imports = ipfs.added_directories.lock().await;
        let mut restore = std::pin::pin!(content.restore_complete_local_objects());
        assert!(futures_util::poll!(&mut restore).is_pending());
        let withdraw = json!({"op": "unpublish", "cid": TEST_CID});
        let result = tokio::time::timeout(Duration::from_secs(5), content.send_raw(&withdraw))
            .await
            .expect("unpublish can finish during the scan")
            .unwrap();
        assert_eq!(result["status"], "ok");
        drop(imports);
        restore.await;
        assert!(ipfs.pinned.lock().await.is_empty());
        let latest = content.latest_receipt_for_cid(TEST_CID).unwrap().unwrap();
        assert_eq!(latest.payload.status, "local_unpinned");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn startup_restore_finishes_an_in_flight_pin_before_unpublish() {
        let (home, _registry, ipfs, content) = registry_with_content_and_ipfs().await;
        let dir = home.path().join("held-object");
        std::fs::create_dir(&dir).unwrap();
        write_object_for_test(&dir, "song", b"music");
        let ensure = json!({"op": "ensure", "cid": TEST_CID});
        assert_eq!(content.send_raw(&ensure).await.unwrap()["status"], "ok");
        ipfs.requests.lock().await.clear();

        // Stop the mock inside pin, after the final receipt check.
        let pins = ipfs.pinned.lock().await;
        let mut restore = std::pin::pin!(content.restore_complete_local_objects());
        tokio::select! {
            _ = &mut restore => panic!("restore did not reach pin"),
            _ = tokio::time::sleep(Duration::from_secs(5)) => panic!("pin timed out"),
            _ = async {
                while !ipfs.requests.lock().await.iter().any(|r| r["op"] == "pin") {
                    tokio::task::yield_now().await;
                }
            } => {}
        }
        let withdraw = json!({"op": "unpublish", "cid": TEST_CID});
        let mut unpublish = std::pin::pin!(content.send_raw(&withdraw));
        assert!(futures_util::poll!(&mut unpublish).is_pending());
        assert!(ipfs.unpinned.lock().await.is_empty());
        drop(pins);
        restore.await;
        assert_eq!(unpublish.await.unwrap()["status"], "ok");
        let latest = content.latest_receipt_for_cid(TEST_CID).unwrap().unwrap();
        assert_eq!(latest.payload.status, "local_unpinned");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn content_restore_pins_only_local_objects_with_a_content_receipt() {
        let (data_dir, _registry, ipfs, content) = registry_with_content_and_ipfs().await;
        let body = b"hello object";
        let digest = format!("{:x}", sha2::Sha256::digest(body));
        let object_dir = data_dir.path().join("held-object");
        std::fs::create_dir_all(&object_dir).unwrap();
        std::fs::write(object_dir.join("index.md"), body).unwrap();
        std::fs::write(
            object_dir.join(OBJECT_MANIFEST_PATH),
            serde_json::to_vec(&json!({
                "schema": OBJECT_MANIFEST_SCHEMA,
                "kind": "directory",
                "content_digest": format!("sha256:{digest}"),
                "files": [{
                    "path": "index.md",
                    "sha256": digest,
                    "size": body.len() as u64
                }],
            }))
            .unwrap(),
        )
        .unwrap();

        // There is nothing to restore: no file is copied and no Kubo is asked.
        content.restore_complete_local_objects().await;
        assert!(ipfs.added_directories.lock().await.is_empty());

        // No Content receipt names the imported CID: it is never pinned.
        let other = json!({"op": "ensure", "cid": OTHER_CID});
        assert_eq!(content.send_raw(&other).await.unwrap()["status"], "ok");
        ipfs.pinned.lock().await.clear();
        content.restore_complete_local_objects().await;
        assert_eq!(ipfs.added_directories.lock().await.len(), 1);
        assert!(ipfs.pinned.lock().await.is_empty());

        // A recorded replica is pinned again on restore.
        let ensure = json!({"op": "ensure", "cid": TEST_CID});
        assert_eq!(content.send_raw(&ensure).await.unwrap()["status"], "ok");
        ipfs.pinned.lock().await.clear();
        content.restore_complete_local_objects().await;
        assert_eq!(ipfs.pinned.lock().await.as_slice(), [TEST_CID.to_string()]);

        // Unpublish withdraws the replica; restore does not pin it again.
        let unpublish = json!({"op": "unpublish", "cid": TEST_CID});
        assert_eq!(content.send_raw(&unpublish).await.unwrap()["status"], "ok");
        ipfs.pinned.lock().await.clear();
        content.restore_complete_local_objects().await;
        assert!(ipfs.pinned.lock().await.is_empty());
    }
    /// An update that changes the AI engine has some ten copies of it in its own
    /// folders while the new Home starts. Handing each to IPFS took most of the time
    /// that the start has, and more than the walk's limit left no room for the owner's.
    #[cfg(unix)]
    #[tokio::test]
    async fn content_restore_leaves_the_folders_of_an_update_alone() {
        let (data_dir, registry, ipfs, content) = registry_with_content_and_ipfs().await;
        let object = |place: &str| {
            let dir = data_dir.path().join(place);
            std::fs::create_dir_all(&dir).unwrap();
            write_object_for_test(&dir, "engine", b"program");
            dir
        };
        for copy in 0..MAX_LOCAL_OBJECT_DIRS {
            object(&format!(".elastos.update-support/activate-{copy}"));
        }
        object(".elastos.update-support.1f/rollback-0");
        object(".tmp-update-l1iMjI/libexec/llama.cpp/b1/host");
        object(".tmpXN3Yla/libexec/llama.cpp/b1/host");
        object("libexec/llama.cpp/b1/.elastos.removing.host");
        object("libexec/llama.cpp/b1/.host.elastos-replace");
        let kept = [
            object("libexec/llama.cpp/b1/host"),
            object(".tmp-notes/mine"),
            object("Documents/mine"),
        ];

        let mut found = complete_local_object_dirs(data_dir.path()).await.unwrap();
        found.sort();
        let mut expected = kept.to_vec();
        expected.sort();
        assert_eq!(found, expected);
        // A Home that holds nothing published looks at no folder at all.
        content.restore_complete_local_objects().await;
        assert!(ipfs.added_directories.lock().await.is_empty());
        publish_bytes_via_provider(&registry, "note.json", b"{}", None, None)
            .await
            .unwrap();
        content.restore_complete_local_objects().await;
        assert_eq!(ipfs.added_directories.lock().await.len(), kept.len());
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn content_publish_file_wraps_ipfs_bytes_with_receipt() {
        let (_data_dir, registry, ipfs, content) = registry_with_content_and_ipfs().await;
        let cid = publish_bytes_via_provider(
            &registry,
            "provenance.json",
            br#"{"ok":true}"#,
            Some("did:key:z6Mkobject"),
            Some("did:key:z6Mkpublisher"),
        )
        .await
        .unwrap();

        assert_eq!(cid, TEST_CID);
        assert_eq!(
            ipfs.added_files.lock().await.as_slice(),
            ["provenance.json".to_string()]
        );
        let status = content
            .send_raw(&json!({
                "op": "status",
                "cid": TEST_CID,
            }))
            .await
            .unwrap();
        assert_eq!(
            status["data"]["receipt"]["payload"]["accounting"]["source"],
            "publish_request"
        );
        assert_eq!(
            status["data"]["receipt"]["payload"]["accounting"]["files"],
            1
        );
        assert_eq!(
            status["data"]["receipt"]["payload"]["accounting"]["content_bytes"],
            br#"{"ok":true}"#.len() as u64
        );
        assert_eq!(
            status["data"]["availability"]["accounting"]["storage_quota"]["enforced"],
            false
        );
    }

    #[tokio::test]
    async fn content_fetch_wraps_ipfs_cat() {
        let (_data_dir, registry, ipfs, _content) = registry_with_content_and_ipfs().await;
        let bytes = fetch_bytes_via_provider(&registry, TEST_CID, Some("capsule.json"))
            .await
            .unwrap();

        assert_eq!(bytes, b"hello content");
        let requests = ipfs.requests.lock().await;
        let cat = requests
            .iter()
            .find(|request| request["op"] == "cat")
            .expect("content helper should fetch through ipfs cat");
        assert_eq!(cat["_runtime_invocation"]["transfer"], "stream");
        assert_eq!(
            cat["_runtime_invocation"]["stream"]["mode"],
            "runtime_stream_session"
        );
        assert_eq!(
            cat["_runtime_invocation"]["abi"]["backpressure"],
            "read_next"
        );
        assert_eq!(cat["_runtime_invocation"]["abi"]["cancel_supported"], true);
    }

    #[tokio::test]
    async fn content_fetch_ignores_unrelated_signed_old_receipt() {
        let index = b"{\"signed_index\":true}";
        let (_data_dir, _registry, ipfs, content) = content_with_bounded_local_index(index).await;
        let old_cid = "bafybeigdyrzt5sfp7udm7hu76uh7y26nf3efuylqabf3oclgtqy55fbzdj";
        append_jsonl(
            &content.receipts_path(),
            &signed_test_availability_receipt(old_cid, true),
        )
        .unwrap();
        append_jsonl(
            &content.receipts_path(),
            &signed_test_availability_receipt(TEST_CID, false),
        )
        .unwrap();
        let response = content
            .send_raw(&json!({
                "op": "fetch",
                "cid": TEST_CID,
                "path": CONTENT_OBJECT_MANIFEST_PATH,
                "bounded_read": true,
                "max_bytes": 65536,
                "transfer": "stream",
            }))
            .await
            .unwrap();
        assert_eq!(
            decode_test_stream_payload(&response["data"]["stream"]),
            index
        );
        assert_eq!(response["data"]["availability"]["status"], "local_pinned");
        assert_eq!(ipfs.requests.lock().await.len(), 1);

        let dashboard_error = content
            .send_raw(&json!({"op": "status"}))
            .await
            .expect_err("the dashboard must report its incompatible old ledger");
        assert!(dashboard_error
            .to_string()
            .contains("receipt ledger decode failed"));
    }

    #[tokio::test]
    async fn content_fetch_rejects_matching_signed_receipt_corruption() {
        let (_data_dir, _registry, ipfs, content) = content_with_bounded_local_index(b"{}").await;
        let mut receipt = signed_test_availability_receipt(TEST_CID, false);
        receipt["payload"]["status"] = json!("tampered");
        append_jsonl(&content.receipts_path(), &receipt).unwrap();

        let error = content
            .send_raw(&json!({
                "op": "fetch",
                "cid": TEST_CID,
                "path": CONTENT_OBJECT_MANIFEST_PATH,
                "bounded_read": true,
                "max_bytes": 65536,
                "transfer": "stream",
            }))
            .await
            .expect_err("matching corrupt receipt must fail closed");
        assert!(error.to_string().contains("receipt verification failed"));
        assert_eq!(ipfs.requests.lock().await.len(), 1);
    }

    #[tokio::test]
    async fn content_fetch_rejects_matching_signed_old_receipt() {
        let (_data_dir, _registry, ipfs, content) = content_with_bounded_local_index(b"{}").await;
        append_jsonl(
            &content.receipts_path(),
            &signed_test_availability_receipt(TEST_CID, true),
        )
        .unwrap();

        let error = content
            .send_raw(&json!({
                "op": "fetch",
                "cid": TEST_CID,
                "path": CONTENT_OBJECT_MANIFEST_PATH,
                "bounded_read": true,
                "max_bytes": 65536,
                "transfer": "stream",
            }))
            .await
            .expect_err("a matching old receipt needs an explicit schema decision");
        assert!(error.to_string().contains("missing field `peer_selection`"));
        assert_eq!(ipfs.requests.lock().await.len(), 1);
    }

    #[tokio::test]
    async fn content_fetch_propagates_range_progress_transfer_receipt() {
        let (_data_dir, _registry, _ipfs, content) = registry_with_content_and_ipfs().await;
        let response = content
            .send_raw(&json!({
                "op": "fetch",
                "cid": TEST_CID,
                "path": "capsule.json",
                "range": {
                    "start": 0,
                    "end": 4
                },
                "progress": {
                    "request_id": "content-fetch:test",
                    "expected_bytes": 5
                }
            }))
            .await
            .unwrap();

        assert_eq!(response["status"], "ok");
        assert_eq!(
            response["data"]["data"],
            base64::engine::general_purpose::STANDARD.encode(b"hello")
        );
        assert_eq!(
            response["data"]["transfer"]["schema"],
            "elastos.provider.transfer/v1"
        );
        assert_eq!(response["data"]["transfer"]["source"], "content-provider");
        assert_eq!(response["data"]["transfer"]["target"], "ipfs");
        assert_eq!(response["data"]["transfer"]["op"], "cat");
        assert_eq!(
            response["data"]["transfer"]["transport"],
            "runtime-local-provider-plane"
        );
        assert_eq!(response["data"]["transfer"]["range"]["start"], 0);
        assert_eq!(response["data"]["transfer"]["range"]["end"], 4);
        assert_eq!(
            response["data"]["transfer"]["progress"]["request_id"],
            "content-fetch:test"
        );
        assert_eq!(
            response["data"]["transfer"]["progress"]["expected_bytes"],
            5
        );
    }

    #[tokio::test]
    async fn content_fetch_stream_returns_provider_stream_payload() {
        let (_data_dir, _registry, _ipfs, content) = registry_with_content_and_ipfs().await;
        let response = content
            .send_raw(&json!({
                "op": "fetch",
                "cid": TEST_CID,
                "path": "capsule.json",
                "transfer": "stream",
                "range": {
                    "start": 0,
                    "end": 4
                },
                "progress": {
                    "request_id": "content-stream:test",
                    "expected_bytes": 5
                }
            }))
            .await
            .unwrap();

        assert_eq!(response["status"], "ok");
        assert!(response["data"].get("data").is_none());
        assert_eq!(
            response["data"]["stream"]["schema"],
            "elastos.provider.stream/v1"
        );
        assert_eq!(
            decode_test_stream_payload(&response["data"]["stream"]),
            b"hello"
        );
        assert_eq!(response["data"]["transfer"]["transfer"], "stream");
        assert_eq!(
            response["data"]["transfer"]["stream"]["schema"],
            "elastos.provider.stream/v1"
        );
        assert_eq!(response["data"]["transfer"]["range"]["start"], 0);
        assert_eq!(response["data"]["transfer"]["range"]["end"], 4);
        assert_eq!(
            response["data"]["transfer"]["progress"]["request_id"],
            "content-stream:test"
        );
        assert_eq!(
            response["data"]["transfer"]["progress"]["expected_bytes"],
            5
        );
    }

    #[tokio::test]
    async fn availability_file_reaches_consumer_without_inline_data() {
        let cid = crate::carrier::tests::raw_bytes_cid(b"remote content");
        let (_dir, registry, ipfs, content) = registry_with_content_and_ipfs().await;
        ipfs.missing_paths.lock().await.push(String::new());
        let availability = Arc::new(MockAvailabilityProvider {
            requests: Mutex::new(Vec::new()),
            response: Mutex::new(json!({"__test_file":true})),
        });
        crate::provider_claims::replace_builtin(&registry, "test", availability)
            .await
            .unwrap();
        let request = json!({"op":"fetch","cid":cid});
        let (reply, file) = receive_file(content.send_raw(&request)).await.unwrap();
        assert!(reply.pointer("/data/data").is_none() && reply.pointer("/data/stream").is_none());
        assert_eq!(file.unwrap().metadata().await.unwrap().len(), 14);
        let bytes = fetch_bytes_via_provider(&registry, &cid, None)
            .await
            .unwrap();
        assert_eq!(bytes, b"remote content");
        let reply = content.send_raw(&request).await.unwrap();
        assert_eq!(reply["data"]["data"], "cmVtb3RlIGNvbnRlbnQ=");
    }

    #[tokio::test]
    async fn content_fetch_uses_availability_provider_when_local_backend_misses() {
        let cid = "QmTHps514SCRS6tLXYihTGabLYHoCBkpByQJg39J3Jpcdw";
        let (_data_dir, registry, ipfs, content) = registry_with_content_and_ipfs().await;
        ipfs.missing_paths.lock().await.push(String::new());
        let availability = Arc::new(MockAvailabilityProvider {
            requests: Mutex::new(Vec::new()),
            response: Mutex::new(provider_ok(json!({
                "data": base64::engine::general_purpose::STANDARD.encode(b"remote content"),
                "availability": {
                    "status": "network_available",
                    "provider": "mock-availability",
                    "policy": "network_default",
                    "replicas": 2
                }
            }))),
        });
        crate::provider_claims::replace_builtin(&registry, "test", availability.clone())
            .await
            .expect("test provider claim");

        let response = content
            .send_raw(&json!({
                "op": "fetch",
                "cid": cid,
            }))
            .await
            .unwrap();

        assert_eq!(response["status"], "ok");
        assert_eq!(
            response["data"]["data"],
            base64::engine::general_purpose::STANDARD.encode(b"remote content")
        );
        assert_eq!(
            response["data"]["availability"]["provider"],
            "mock-availability"
        );
        assert_eq!(
            response["data"]["availability"]["status"],
            "network_available"
        );
        assert_eq!(response["data"]["availability"]["cid_verified"], true);

        ipfs.missing_paths.lock().await.push("remote.md".into());
        let path_response = content
            .send_raw(&json!({ "op": "fetch", "cid": cid, "path": "remote.md" }))
            .await
            .unwrap();
        assert_eq!(path_response["data"]["availability"]["cid_verified"], false);

        let requests = availability.requests.lock().await;
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0]["op"], "fetch");
        assert_eq!(requests[0]["cid"], cid);
        assert_eq!(requests[0]["uri"], format!("elastos://{cid}"));
        assert!(requests[0].get("path").is_none());
        assert_eq!(requests[1]["path"], "remote.md");
    }

    #[tokio::test]
    async fn carrier_only_content_fetch_verifies_without_local_ipfs() {
        let data_dir = tempfile::tempdir().unwrap();
        let registry = Arc::new(ProviderRegistry::new());
        let content =
            ContentProvider::new(data_dir.path().to_path_buf(), Arc::downgrade(&registry));
        crate::provider_claims::replace_builtin(
            &registry,
            "test",
            Arc::new(MockAvailabilityProvider {
                requests: Mutex::new(Vec::new()),
                response: Mutex::new(provider_ok(json!({
                    "data": base64::engine::general_purpose::STANDARD.encode(b"remote content"),
                }))),
            }),
        )
        .await
        .expect("test provider claim");
        let response = content
            .send_raw(&json!({
                "op": "fetch",
                "cid": "QmTHps514SCRS6tLXYihTGabLYHoCBkpByQJg39J3Jpcdw",
            }))
            .await
            .unwrap();
        assert_eq!(response["status"], "ok");
        assert_eq!(response["data"]["availability"]["cid_verified"], true);
        assert_eq!(
            response["data"]["data"],
            base64::engine::general_purpose::STANDARD.encode(b"remote content")
        );
    }

    #[tokio::test]
    async fn content_fetch_refuses_availability_bytes_for_a_different_cid() {
        let cid = "QmTHps514SCRS6tLXYihTGabLYHoCBkpByQJg39J3Jpcdw";
        let (_data_dir, registry, ipfs, content) = registry_with_content_and_ipfs().await;
        ipfs.missing_paths.lock().await.push(String::new());
        crate::provider_claims::replace_builtin(
            &registry,
            "test",
            Arc::new(MockAvailabilityProvider {
                requests: Mutex::new(Vec::new()),
                response: Mutex::new(provider_ok(json!({
                    "data": base64::engine::general_purpose::STANDARD.encode(b"other bytes"),
                }))),
            }),
        )
        .await
        .expect("test provider claim");
        let err = content
            .send_raw(&json!({ "op": "fetch", "cid": cid }))
            .await
            .expect_err("different bytes must be refused");
        assert!(err.to_string().contains("CID mismatch"));
        assert!(ipfs.pinned.lock().await.is_empty());
    }

    #[tokio::test]
    async fn content_bounded_read_validates_native_receipt_once_without_fallback() {
        let root = tempfile::tempdir().unwrap();
        let registry = Arc::new(ProviderRegistry::new());
        let content = Arc::new(ContentProvider::new(
            root.path().to_path_buf(),
            Arc::downgrade(&registry),
        ));
        registry
            .register_sub_provider("content", content)
            .await
            .unwrap();
        // Reuse the fixture's fixed-response provider at the existing IPFS slot.
        let backend = Arc::new(MockAvailabilityProvider {
            requests: Mutex::new(Vec::new()),
            response: Mutex::new(provider_ok(json!({
                "data": base64::engine::general_purpose::STANDARD.encode(b"89ab"),
                "_runtime_applied_range": { "schema": "elastos.provider.applied-range/v1",
                    "cid": TEST_CID, "path": "weights.gguf", "start": 8, "end": 11 }
            }))),
        });
        registry
            .register_sub_provider("ipfs", backend.clone())
            .await
            .unwrap();
        let availability = Arc::new(MockAvailabilityProvider {
            requests: Mutex::new(Vec::new()),
            response: Mutex::new(provider_ok(json!({}))),
        });
        crate::provider_claims::replace_builtin(&registry, "test", availability.clone())
            .await
            .expect("test provider claim");
        let request = json!({ "op": "fetch", "cid": TEST_CID, "path": "weights.gguf",
            "bounded_read": true, "range": { "start": 8, "end": 11 },
            "progress": { "request_id": "bounded-content", "expected_bytes": 4 } });
        for (transfer, outer_transfer) in [
            ("bytes", ProviderTransfer::Bytes),
            ("stream", ProviderTransfer::Stream),
        ] {
            let mut request = request.clone();
            request["transfer"] = json!(transfer);
            let response = registry
                .invoke_provider(ProviderInvocation {
                    source: "fixture-runtime".into(),
                    target: "content".into(),
                    op: "fetch".into(),
                    request,
                    transfer: outer_transfer,
                    range: None,
                    progress: None,
                    transport: ProviderInvocationTransport::Local,
                })
                .await
                .unwrap();
            let bytes = if transfer == "bytes" {
                base64::engine::general_purpose::STANDARD
                    .decode(response["data"]["data"].as_str().unwrap())
                    .unwrap()
            } else {
                decode_test_stream_payload(&response["data"]["stream"])
            };
            assert_eq!(bytes, b"89ab");
            assert!(!response.to_string().contains("_runtime_applied_range"));
            assert_eq!(
                response["data"]["transfer"]["range"],
                json!({ "start": 8, "end": 11 })
            );
        }
        let sent = backend.requests.lock().await;
        assert_eq!(sent.len(), 2);
        for request in sent.iter() {
            assert_eq!(request["bounded_read"], true);
            assert_eq!(
                request["_runtime_invocation"]["range"],
                json!({ "start": 8, "end": 11 })
            );
        }
        drop(sent);
        let mut stream_request = request.clone();
        stream_request["transfer"] = json!("stream");
        let mut session = registry
            .open_provider_stream(
                ProviderInvocation {
                    source: "runtime-content-consumer".into(),
                    target: "content".into(),
                    op: "fetch".into(),
                    request: stream_request,
                    transfer: ProviderTransfer::Stream,
                    range: None,
                    progress: Some(ProviderProgress {
                        request_id: "bounded-content".into(),
                        expected_bytes: Some(4),
                    }),
                    transport: ProviderInvocationTransport::Local,
                },
                ProviderStreamOptions::default(),
            )
            .await
            .unwrap();
        assert_eq!(session.drain_to_vec().unwrap(), b"89ab");
        for response in [
            provider_error("not_found", "missing"),
            provider_ok(
                json!({ "data": base64::engine::general_purpose::STANDARD.encode(b"89ab") }),
            ),
            provider_ok(json!({ "data": "ODlhYg==", "_runtime_applied_range": {
                "schema": "elastos.provider.applied-range/v1", "cid": TEST_CID,
                "path": "other.gguf", "start": 8, "end": 11 } })),
        ] {
            *backend.response.lock().await = response;
            assert!(registry
                .invoke_provider(ProviderInvocation {
                    source: "fixture-runtime".into(),
                    target: "content".into(),
                    op: "fetch".into(),
                    request: request.clone(),
                    transfer: ProviderTransfer::Json,
                    range: None,
                    progress: None,
                    transport: ProviderInvocationTransport::Local,
                })
                .await
                .is_err());
        }
        assert_eq!(backend.requests.lock().await.len(), 6);
        // Each local failure consults the availability plane once with the
        // same bound; its empty answer leaves the read failed.
        let forwarded = availability.requests.lock().await;
        assert_eq!(forwarded.len(), 3);
        for request in forwarded.iter() {
            assert_eq!(request["bounded_read"], true);
            assert_eq!(request["range"], json!({ "start": 8, "end": 11 }));
            assert!(request["_runtime_invocation"]["range"].is_null());
        }
    }

    #[tokio::test]
    async fn content_bounded_read_retrieves_exact_range_from_availability_when_local_misses() {
        let (_root, registry, ipfs, _content) = registry_with_content_and_ipfs().await;
        {
            let mut missing = ipfs.missing_paths.lock().await;
            missing.push("weights.gguf".to_string());
            missing.push(CONTENT_OBJECT_MANIFEST_PATH.to_string());
        }
        let encode = |bytes: &[u8]| base64::engine::general_purpose::STANDARD.encode(bytes);
        let availability = Arc::new(MockAvailabilityProvider {
            requests: Mutex::new(Vec::new()),
            response: Mutex::new(provider_ok(json!({
                "data": encode(b"89ab"),
                "availability": {
                    "status": "network_available", "provider": "mock-availability",
                    "policy": "carrier_provider_invoke", "replicas": 1
                }
            }))),
        });
        crate::provider_claims::replace_builtin(&registry, "test", availability.clone())
            .await
            .expect("test provider claim");
        let invoke = |request: Value, transfer: ProviderTransfer| {
            registry.invoke_provider(ProviderInvocation {
                source: "runtime-model-preparation".into(),
                target: "content".into(),
                op: "fetch".into(),
                request,
                transfer,
                range: None,
                progress: None,
                transport: ProviderInvocationTransport::Local,
            })
        };
        let range_request = json!({ "op": "fetch", "cid": TEST_CID, "path": "weights.gguf",
            "bounded_read": true, "range": { "start": 8, "end": 11 }, "transfer": "bytes" });
        let response = invoke(range_request.clone(), ProviderTransfer::Bytes)
            .await
            .unwrap();
        assert_eq!(response["data"]["data"], encode(b"89ab"));
        assert_eq!(response["data"]["availability"]["cid_verified"], false);
        assert_eq!(
            response["data"]["availability"]["provider"],
            "mock-availability"
        );
        {
            let sent = availability.requests.lock().await;
            assert_eq!(sent.len(), 1);
            assert_eq!(sent[0]["cid"], TEST_CID);
            assert_eq!(sent[0]["path"], "weights.gguf");
            assert_eq!(sent[0]["bounded_read"], true);
            assert_eq!(sent[0]["range"], json!({ "start": 8, "end": 11 }));
            assert!(
                sent[0]["_runtime_invocation"]["range"].is_null(),
                "the holder applies the range once; Runtime must not slice again"
            );
        }
        let mut stream_request = range_request.clone();
        stream_request["transfer"] = json!("stream");
        let response = invoke(stream_request, ProviderTransfer::Stream)
            .await
            .unwrap();
        assert_eq!(
            decode_test_stream_payload(&response["data"]["stream"]),
            b"89ab"
        );
        for bytes in [b"89abc".as_slice(), b"89a".as_slice(), b"".as_slice()] {
            *availability.response.lock().await = provider_ok(json!({ "data": encode(bytes) }));
            assert!(
                invoke(range_request.clone(), ProviderTransfer::Bytes)
                    .await
                    .is_err(),
                "{} bytes for a 4-byte range",
                bytes.len()
            );
        }
        let metadata_request = json!({ "op": "fetch", "cid": TEST_CID,
            "path": CONTENT_OBJECT_MANIFEST_PATH, "bounded_read": true,
            "max_bytes": 65536, "transfer": "bytes" });
        *availability.response.lock().await =
            provider_ok(json!({ "data": encode(b"{\"schema\":\"fixture\"}") }));
        let response = invoke(metadata_request.clone(), ProviderTransfer::Bytes)
            .await
            .unwrap();
        assert_eq!(
            response["data"]["data"],
            encode(b"{\"schema\":\"fixture\"}")
        );
        assert_eq!(
            availability.requests.lock().await.last().unwrap()["max_bytes"],
            65536
        );
        *availability.response.lock().await =
            provider_ok(json!({ "data": encode(&vec![b'x'; 65537]) }));
        assert!(invoke(metadata_request, ProviderTransfer::Bytes)
            .await
            .is_err());
        let sent_before_local_only = availability.requests.lock().await.len();
        let mut local_only = range_request.clone();
        local_only["local_only"] = json!(true);
        assert!(invoke(local_only, ProviderTransfer::Bytes).await.is_err());
        assert_eq!(
            availability.requests.lock().await.len(),
            sent_before_local_only,
            "local_only never reaches the availability plane"
        );
    }

    #[tokio::test]
    async fn content_bounded_read_invalid_contract_has_no_provider_effect() {
        let (_root, registry, ipfs, content) = registry_with_content_and_ipfs().await;
        for invalid in [json!("true"), Value::Null, json!(1)] {
            assert!(content
                .send_raw(&json!({ "op": "fetch", "cid": TEST_CID,
                    "bounded_read": invalid, "range": { "start": 8, "end": 11 }
                }))
                .await
                .is_err());
        }
        for range in [
            Value::Null,
            json!({ "start": 8 }),
            json!({ "start": 9, "end": 8 }),
            json!({ "start": 0, "end": 65536 }),
        ] {
            assert!(content
                .send_raw(&json!({ "op": "fetch", "cid": TEST_CID,
                    "bounded_read": true, "range": range
                }))
                .await
                .is_err());
        }
        assert!(ipfs.requests.lock().await.is_empty());
        assert!(registry.get("availability").await.is_none());
    }

    #[tokio::test]
    async fn content_complete_metadata_preserves_exact_bytes_without_fallback() {
        let root = tempfile::tempdir().unwrap();
        let registry = Arc::new(ProviderRegistry::new());
        let content = Arc::new(ContentProvider::new(
            root.path().to_path_buf(),
            Arc::downgrade(&registry),
        ));
        registry
            .register_sub_provider("content", content)
            .await
            .unwrap();
        let bytes = b" \n{ \"files\": [] }\t\n";
        let valid = provider_ok(json!({
            "data":base64::engine::general_purpose::STANDARD.encode(bytes),
            "_runtime_complete_metadata":{
                "schema":"elastos.provider.complete-metadata/v1", "cid":TEST_CID,
                "path":OBJECT_MANIFEST_PATH, "max_bytes":65536,
                "actual_bytes":bytes.len(), "completed":true
            }
        }));
        let backend = Arc::new(MockAvailabilityProvider {
            requests: Mutex::new(Vec::new()),
            response: Mutex::new(valid.clone()),
        });
        registry
            .register_sub_provider("ipfs", backend.clone())
            .await
            .unwrap();
        let availability = Arc::new(MockAvailabilityProvider {
            requests: Mutex::new(Vec::new()),
            response: Mutex::new(provider_ok(json!({}))),
        });
        crate::provider_claims::replace_builtin(&registry, "test", availability.clone())
            .await
            .expect("test provider claim");
        let invocation = |transfer, name| ProviderInvocation {
            source: "fixture-runtime".into(),
            target: "content".into(),
            op: "fetch".into(),
            request: json!({"op":"fetch", "cid":TEST_CID, "path":OBJECT_MANIFEST_PATH,
                "bounded_read":true, "max_bytes":65536, "transfer":name}),
            transfer,
            range: None,
            progress: None,
            transport: ProviderInvocationTransport::Local,
        };
        for (transfer, name) in [
            (ProviderTransfer::Bytes, "bytes"),
            (ProviderTransfer::Stream, "stream"),
        ] {
            let response = registry
                .invoke_provider(invocation(transfer, name))
                .await
                .unwrap();
            let actual = if name == "bytes" {
                base64::engine::general_purpose::STANDARD
                    .decode(response["data"]["data"].as_str().unwrap())
                    .unwrap()
            } else {
                decode_test_stream_payload(&response["data"]["stream"])
            };
            assert_eq!(actual, bytes);
            assert!(!response.to_string().contains("_runtime_complete_metadata"));
            assert!(!response.to_string().contains("_runtime_applied_range"));
        }
        let mut failures = vec![
            provider_error("bounded_read_failed", "Bounded content read failed"),
            provider_ok(json!({"data":base64::engine::general_purpose::STANDARD.encode(bytes)})),
        ];
        for (field, value) in [
            ("cid", json!("other-cid")),
            ("path", json!("other.json")),
            ("completed", json!(false)),
            ("actual_bytes", json!(bytes.len() + 1)),
            ("max_bytes", json!(65535)),
        ] {
            let mut invalid = valid.clone();
            invalid["data"]["_runtime_complete_metadata"][field] = value;
            failures.push(invalid);
        }
        let count = 2 + failures.len();
        for failure in failures {
            *backend.response.lock().await = failure;
            assert!(registry
                .invoke_provider(invocation(ProviderTransfer::Bytes, "bytes"))
                .await
                .is_err());
        }
        let sent = backend.requests.lock().await;
        assert_eq!(sent.len(), count);
        for request in sent.iter() {
            assert_eq!(request["cid"], TEST_CID);
            assert_eq!(request["path"], OBJECT_MANIFEST_PATH);
            assert_eq!(request["max_bytes"], 65536);
            assert_eq!(request["bounded_read"], true);
            assert!(request["_runtime_invocation"]["range"].is_null());
            assert!(request["_runtime_invocation"]["progress"]["expected_bytes"].is_null());
        }
        drop(sent);
        // Each local failure forwards the same metadata bound to the
        // availability plane once; its empty answer leaves the read failed.
        let forwarded = availability.requests.lock().await;
        assert_eq!(forwarded.len(), count - 2);
        for request in forwarded.iter() {
            assert_eq!(request["bounded_read"], true);
            assert_eq!(request["max_bytes"], 65536);
            assert_eq!(request["path"], OBJECT_MANIFEST_PATH);
            assert!(request["_runtime_invocation"]["range"].is_null());
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn model_index_diagnostic_names_local_and_fallback_failure_without_payload() {
        use std::io::Write;
        use std::sync::{Arc as StdArc, Mutex as StdMutex};

        #[derive(Clone)]
        struct LogWriter(StdArc<StdMutex<Vec<u8>>>);
        impl Write for LogWriter {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(bytes);
                Ok(bytes.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }

        let (_root, registry, ipfs, _content) = registry_with_content_and_ipfs().await;
        *ipfs.bounded_read_not_ready.lock().await = true;
        let availability = Arc::new(MockAvailabilityProvider {
            requests: Mutex::new(Vec::new()),
            response: Mutex::new(provider_error("unavailable", "private-fixture-marker")),
        });
        crate::provider_claims::replace_builtin(&registry, "test", availability.clone())
            .await
            .expect("test provider claim");
        let log = StdArc::new(StdMutex::new(Vec::new()));
        let subscriber = tracing_subscriber::fmt()
            .with_ansi(false)
            .with_max_level(tracing::Level::WARN)
            .with_writer({
                let log = log.clone();
                move || LogWriter(log.clone())
            })
            .finish();
        let _guard = crate::isolated_test_subscriber::with_isolated_test_subscriber(subscriber);

        fetch_model_part(&registry, TEST_CID, OBJECT_MANIFEST_PATH, None)
            .await
            .expect_err("the bounded index read must fail in the controlled fixture");
        let output = String::from_utf8(log.lock().unwrap().clone()).unwrap();
        assert!(
            output.contains("stage=\"local_bounded_index_cat\""),
            "{output}"
        );
        assert!(
            output.contains("stage=\"availability_fallback\""),
            "{output}"
        );
        assert!(output.contains("outcome=\"failed\""), "{output}");
        assert!(!output.contains("stage=\"runtime_stream_validation\""));
        assert!(!output.contains(TEST_CID));
        assert!(!output.contains("private-fixture-marker"));
        // The not-ready read is one call. Linux and macOS then ask the local
        // backend to prepare. Other platforms refuse that preparation first.
        let local_backend_calls = if cfg!(any(target_os = "linux", target_os = "macos")) {
            2
        } else {
            1
        };
        assert_eq!(ipfs.requests.lock().await.len(), local_backend_calls);
        assert_eq!(availability.requests.lock().await.len(), 1);
    }

    #[tokio::test]
    async fn content_complete_metadata_invalid_contract_has_no_provider_effect() {
        let (_root, registry, ipfs, content) = registry_with_content_and_ipfs().await;
        let request = json!({"op":"fetch", "cid":TEST_CID, "path":OBJECT_MANIFEST_PATH,
            "bounded_read":true, "max_bytes":65536});
        for (field, value) in [
            ("max_bytes", Value::Null),
            ("max_bytes", json!("65536")),
            ("max_bytes", json!(0)),
            ("max_bytes", json!(65537)),
            ("range", json!({"start":0,"end":3})),
            (
                "progress",
                json!({"request_id":"metadata","expected_bytes":4}),
            ),
            ("path", json!("weights.gguf")),
            ("bounded_read", json!(false)),
            ("transfer", json!("json")),
        ] {
            let mut invalid = request.clone();
            invalid[field] = value;
            assert!(content.send_raw(&invalid).await.is_err(), "{field}");
        }
        assert!(ipfs.requests.lock().await.is_empty());
        assert!(registry.get("availability").await.is_none());
    }

    #[tokio::test]
    async fn content_fetch_rejects_max_bytes_for_a_non_index_path_and_forwards_declared_range() {
        // Exclusive LICENSE miss: max_bytes is the whole-index metadata bound.
        // A non-index file uses the signed size as a closed 64 KiB range.
        let (_root, registry, ipfs, content) = registry_with_content_and_ipfs().await;
        let err = content
            .send_raw(&json!({
                "op": "fetch",
                "cid": TEST_CID,
                "path": "docs/readme.md",
                "bounded_read": true,
                "max_bytes": 65536,
                "transfer": "stream"
            }))
            .await
            .expect_err("max_bytes stays the whole-index bound");
        assert!(
            err.to_string()
                .contains("complete metadata requires a local bounded whole index"),
            "{err}"
        );
        assert!(ipfs.requests.lock().await.is_empty());
        assert!(registry.get("availability").await.is_none());

        ipfs.missing_paths
            .lock()
            .await
            .push("docs/readme.md".to_string());
        let encode = |bytes: &[u8]| base64::engine::general_purpose::STANDARD.encode(bytes);
        let availability = Arc::new(MockAvailabilityProvider {
            requests: Mutex::new(Vec::new()),
            response: Mutex::new(provider_ok(json!({
                "data": encode(b"89ab"),
                "availability": {
                    "status": "network_available",
                    "provider": "mock-availability",
                    "policy": "carrier_provider_invoke",
                    "replicas": 1
                }
            }))),
        });
        crate::provider_claims::replace_builtin(&registry, "test", availability.clone())
            .await
            .expect("test provider claim");
        let response = registry
            .invoke_provider(ProviderInvocation {
                source: "runtime-model-preparation".into(),
                target: "content".into(),
                op: "fetch".into(),
                request: json!({
                    "op": "fetch",
                    "cid": TEST_CID,
                    "path": "docs/readme.md",
                    "bounded_read": true,
                    "range": { "start": 0, "end": 3 },
                    "transfer": "stream"
                }),
                transfer: ProviderTransfer::Stream,
                range: None,
                progress: None,
                transport: ProviderInvocationTransport::Local,
            })
            .await
            .unwrap();
        assert_eq!(
            decode_test_stream_payload(&response["data"]["stream"]),
            b"89ab"
        );
        let sent = availability.requests.lock().await;
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0]["path"], "docs/readme.md");
        assert_eq!(sent[0]["bounded_read"], true);
        assert_eq!(sent[0]["range"], json!({ "start": 0, "end": 3 }));
        assert!(sent[0].get("max_bytes").is_none());
        assert!(sent[0]["_runtime_invocation"]["range"].is_null());
    }

    #[tokio::test]
    async fn fetch_model_part_requires_a_declared_range_for_a_non_index_path() {
        let (_root, registry, _ipfs, _content) = registry_with_content_and_ipfs().await;
        let err = fetch_model_part(&registry, TEST_CID, "docs/readme.md", None)
            .await
            .expect_err("non-index files use a declared range");
        assert!(
            err.to_string().contains("complete model index required"),
            "{err}"
        );
    }

    #[tokio::test]
    async fn content_fetch_ranges_availability_provider_when_local_backend_misses() {
        let (_data_dir, registry, ipfs, content) = registry_with_content_and_ipfs().await;
        ipfs.missing_paths
            .lock()
            .await
            .push("remote.md".to_string());
        let availability = Arc::new(MockAvailabilityProvider {
            requests: Mutex::new(Vec::new()),
            response: Mutex::new(provider_ok(json!({
                "data": base64::engine::general_purpose::STANDARD.encode(b"remote content"),
                "availability": {
                    "status": "network_available",
                    "provider": "mock-availability",
                    "policy": "network_default",
                    "replicas": 2
                }
            }))),
        });
        crate::provider_claims::replace_builtin(&registry, "test", availability.clone())
            .await
            .expect("test provider claim");

        let response = content
            .send_raw(&json!({
                "op": "fetch",
                "cid": TEST_CID,
                "path": "remote.md",
                "range": {
                    "start": 7,
                    "end": 13
                },
                "progress": {
                    "request_id": "availability-fetch:test",
                    "expected_bytes": 7
                }
            }))
            .await
            .unwrap();

        assert_eq!(response["status"], "ok");
        assert_eq!(
            response["data"]["data"],
            base64::engine::general_purpose::STANDARD.encode(b"content")
        );
        assert_eq!(response["data"]["transfer"]["target"], "availability");
        assert_eq!(
            response["data"]["transfer"]["transport"],
            "runtime-local-provider-plane"
        );
        assert_eq!(response["data"]["transfer"]["range"]["start"], 7);
        assert_eq!(response["data"]["transfer"]["range"]["end"], 13);
        assert_eq!(
            response["data"]["transfer"]["progress"]["request_id"],
            "availability-fetch:test"
        );

        let requests = availability.requests.lock().await;
        assert_eq!(
            requests[0]["_runtime_invocation"]["source"],
            "content-provider"
        );
        assert_eq!(requests[0]["_runtime_invocation"]["target"], "availability");
        assert_eq!(requests[0]["_runtime_invocation"]["range"]["start"], 7);
    }

    #[tokio::test]
    async fn content_fetch_stream_ranges_availability_provider_when_local_backend_misses() {
        let (_data_dir, registry, ipfs, content) = registry_with_content_and_ipfs().await;
        ipfs.missing_paths
            .lock()
            .await
            .push("remote.md".to_string());
        let availability = Arc::new(MockAvailabilityProvider {
            requests: Mutex::new(Vec::new()),
            response: Mutex::new(provider_ok(json!({
                "data": base64::engine::general_purpose::STANDARD.encode(b"remote content"),
                "availability": {
                    "status": "network_available",
                    "provider": "mock-availability",
                    "policy": "network_default",
                    "replicas": 2
                }
            }))),
        });
        crate::provider_claims::replace_builtin(&registry, "test", availability.clone())
            .await
            .expect("test provider claim");

        let response = content
            .send_raw(&json!({
                "op": "fetch",
                "cid": TEST_CID,
                "path": "remote.md",
                "transfer": "stream",
                "range": {
                    "start": 7,
                    "end": 13
                },
                "progress": {
                    "request_id": "availability-stream:test",
                    "expected_bytes": 7
                }
            }))
            .await
            .unwrap();

        assert_eq!(response["status"], "ok");
        assert!(response["data"].get("data").is_none());
        assert_eq!(
            decode_test_stream_payload(&response["data"]["stream"]),
            b"content"
        );
        assert_eq!(
            response["data"]["availability"]["provider"],
            "mock-availability"
        );
        assert_eq!(response["data"]["transfer"]["target"], "availability");
        assert_eq!(response["data"]["transfer"]["transfer"], "stream");
        assert_eq!(
            response["data"]["transfer"]["progress"]["request_id"],
            "availability-stream:test"
        );

        let requests = availability.requests.lock().await;
        assert_eq!(
            requests[0]["_runtime_invocation"]["source"],
            "content-provider"
        );
        assert_eq!(requests[0]["_runtime_invocation"]["target"], "availability");
        assert_eq!(requests[0]["_runtime_invocation"]["transfer"], "stream");
        assert_eq!(
            requests[0]["_runtime_invocation"]["stream"]["schema"],
            "elastos.provider.stream/v1"
        );
        assert_eq!(requests[0]["_runtime_invocation"]["range"]["start"], 7);
    }

    #[tokio::test]
    async fn content_fetch_local_only_skips_availability_provider() {
        let (_data_dir, registry, ipfs, content) = registry_with_content_and_ipfs().await;
        ipfs.missing_paths
            .lock()
            .await
            .push("remote.md".to_string());
        let availability = Arc::new(MockAvailabilityProvider {
            requests: Mutex::new(Vec::new()),
            response: Mutex::new(provider_ok(json!({
                "data": base64::engine::general_purpose::STANDARD.encode(b"remote content"),
                "availability": {
                    "status": "network_available",
                    "provider": "mock-availability"
                }
            }))),
        });
        crate::provider_claims::replace_builtin(&registry, "test", availability.clone())
            .await
            .expect("test provider claim");

        let err = content
            .send_raw(&json!({
                "op": "fetch",
                "cid": TEST_CID,
                "path": "remote.md",
                "local_only": true,
            }))
            .await
            .expect_err("local_only fetch must fail on local backend miss");

        assert!(err.to_string().contains("content fetch"));
        assert!(availability.requests.lock().await.is_empty());
    }

    /// A read that asks only the holders known now says so to the
    /// availability plane after a local miss; any other read does not.
    #[tokio::test]
    async fn content_fetch_passes_known_holders_only_to_the_availability_plane() {
        let (_data_dir, registry, ipfs, content) = registry_with_content_and_ipfs().await;
        ipfs.missing_paths
            .lock()
            .await
            .push("metadata.json".to_string());
        let availability = Arc::new(MockAvailabilityProvider {
            requests: Mutex::new(Vec::new()),
            response: Mutex::new(provider_ok(json!({
                "data": base64::engine::general_purpose::STANDARD.encode(b"{}"),
                "availability": { "status": "network_available" }
            }))),
        });
        crate::provider_claims::replace_builtin(&registry, "test", availability.clone())
            .await
            .expect("test provider claim");

        for known_holders_only in [true, false] {
            let mut request = json!({ "op": "fetch", "cid": TEST_CID, "path": "metadata.json" });
            if known_holders_only {
                request["known_holders_only"] = json!(true);
            }
            let response = content.send_raw(&request).await.unwrap();
            assert_eq!(response["status"], "ok", "{response}");
            let forwarded = availability.requests.lock().await.pop().unwrap();
            assert_eq!(
                forwarded.get("known_holders_only") == Some(&json!(true)),
                known_holders_only,
                "{forwarded}"
            );
        }
    }

    #[tokio::test]
    async fn known_holder_fetch_preserves_local_missing_path_when_peers_refuse() {
        let (_data_dir, registry, ipfs, content) = registry_with_content_and_ipfs().await;
        ipfs.missing_paths.lock().await.push("metadata.json".into());
        let availability = Arc::new(MockAvailabilityProvider {
            requests: Mutex::new(Vec::new()),
            response: Mutex::new(provider_error(
                crate::carrier::CARRIER_FETCH_FAILED_CODE,
                "unauthorized_provider_peer",
            )),
        });
        crate::provider_claims::replace_builtin(&registry, "test", availability.clone())
            .await
            .expect("test provider claim");

        let error = content
            .send_raw(&json!({
                "op": "fetch",
                "cid": TEST_CID,
                "path": "metadata.json",
                "known_holders_only": true,
            }))
            .await
            .expect_err("neither source has the requested file");

        assert!(matches!(error, ProviderError::NotFound(_)), "{error}");
        assert_eq!(availability.requests.lock().await.len(), 1);
    }

    #[test]
    fn local_backend_needs_prepare_matches_holder_cold_bounded_read() {
        assert!(local_backend_needs_prepare(&ProviderError::Provider(
            "content fetch failed: Bounded content read failed".into(),
        )));
        assert!(local_backend_needs_prepare(&ProviderError::Provider(
            "bounded_read_failed".into(),
        )));
        assert!(!local_backend_needs_prepare(&ProviderError::Provider(
            "content fetch failed: mock content path missing".into(),
        )));
    }

    #[tokio::test]
    async fn content_fetch_local_only_cold_bounded_read_does_not_use_availability() {
        let (_data_dir, registry, ipfs, content) = registry_with_content_and_ipfs().await;
        let availability = Arc::new(MockAvailabilityProvider {
            requests: Mutex::new(Vec::new()),
            response: Mutex::new(provider_ok(json!({
                "data": base64::engine::general_purpose::STANDARD.encode(b"remote content"),
            }))),
        });
        crate::provider_claims::replace_builtin(&registry, "test", availability.clone())
            .await
            .expect("test provider claim");
        *ipfs.bounded_read_not_ready.lock().await = true;
        let err = content
            .send_raw(&json!({
                "op": "fetch",
                "cid": TEST_CID,
                "path": CONTENT_OBJECT_MANIFEST_PATH,
                "bounded_read": true,
                "max_bytes": 65536,
                "local_only": true,
            }))
            .await
            .expect_err("cold bounded local_only fetch must fail closed");
        assert!(
            err.to_string().contains("Bounded content read failed"),
            "{err}"
        );
        assert!(availability.requests.lock().await.is_empty());
        assert!(
            ipfs.requests.lock().await.len() <= 2,
            "one bounded miss plus at most one prepare retry"
        );
    }

    #[tokio::test]
    async fn content_fetch_local_only_makes_a_small_read_that_was_cut_off_once_more() {
        let (_data_dir, _registry, ipfs, content) = registry_with_content_and_ipfs().await;
        ipfs.cat_files
            .lock()
            .await
            .insert(OBJECT_MANIFEST_PATH.into(), b"whole".to_vec());
        for (small, cut_off, answers, reads) in [
            (true, 1, true, 2),
            (true, 2, false, 2),
            (false, 1, false, 1),
        ] {
            *ipfs.reads_cut_off.lock().await = Some(cut_off);
            ipfs.requests.lock().await.clear();
            let mut request = json!({"op": "fetch", "cid": TEST_CID, "path": OBJECT_MANIFEST_PATH, "local_only": true});
            if small {
                request["bounded_read"] = json!(true);
                request["max_bytes"] = json!(65536);
            }
            let answer = content.send_raw(&request).await;
            assert_eq!(answer.is_ok(), answers, "{answer:?}");
            if let Err(error) = answer {
                // Nothing stands before the sentence, so it is translated whole.
                let ProviderError::Provider(said) = error else {
                    panic!("{error}");
                };
                assert_eq!(said, elastos_common::SHARED_READ_CUT_OFF);
            }
            let asked = ipfs.requests.lock().await;
            assert_eq!(asked.iter().filter(|it| it["op"] == "cat").count(), reads);
        }
    }

    /// A pin does not change which capsule types content can materialize.
    #[tokio::test]
    async fn content_prepare_refuses_microvm_with_or_without_a_requirement_pin() {
        use crate::runtime::tests::{unpinned_manifest, PINNED_MANIFEST};
        let (_data_dir, registry, ipfs, _content) = registry_with_content_and_ipfs().await;
        for manifest in [PINNED_MANIFEST.to_string(), unpinned_manifest()] {
            ipfs.cat_files
                .lock()
                .await
                .insert("capsule.json".to_string(), manifest.into_bytes());
            let error = prepare_capsule_from_content_provider(&registry, TEST_CID)
                .await
                .unwrap_err();
            assert!(
                error.to_string().starts_with("MicroVM capsule opens"),
                "{error}"
            );
        }
    }

    #[tokio::test]
    async fn content_prepare_data_capsule_materializes_verified_manifest_files() {
        let (_data_dir, registry, ipfs, _content) = registry_with_content_and_ipfs().await;
        let capsule_json = serde_json::json!({
            "schema": elastos_common::SCHEMA_V1,
            "version": "0.1.0",
            "name": "shared-doc",
            "role": "content",
            "type": "data",
            "entrypoint": "index.html",
            "requires": [{
                "name": "viewer",
                "kind": "capsule",
                "cid": "bafybeicesjf2ejdmnav65ijpbr3qq2blx4ldp6c5tdtczmv5bwim3ndbsy"
            }]
        });
        let capsule_bytes = serde_json::to_vec(&capsule_json).unwrap();
        let index_bytes = b"<html>viewer</html>".to_vec();
        let markdown_bytes = b"# Hello\n".to_vec();
        let object_manifest = ContentObjectManifest {
            schema: OBJECT_MANIFEST_SCHEMA.to_string(),
            kind: "share".to_string(),
            content_digest: "sha256:test".to_string(),
            files: vec![
                object_file("capsule.json", &capsule_bytes),
                object_file("docs/readme.md", &markdown_bytes),
                object_file("index.html", &index_bytes),
            ],
            links: Vec::new(),
            object_did: None,
            publisher_did: None,
        };
        let object_manifest_bytes = serde_json::to_vec(&object_manifest).unwrap();

        {
            let mut cat_files = ipfs.cat_files.lock().await;
            cat_files.insert("capsule.json".to_string(), capsule_bytes.clone());
            cat_files.insert(OBJECT_MANIFEST_PATH.to_string(), object_manifest_bytes);
            cat_files.insert("index.html".to_string(), index_bytes.clone());
            cat_files.insert("docs/readme.md".to_string(), markdown_bytes.clone());
        }

        let capsule_dir = prepare_capsule_from_content_provider(&registry, TEST_CID)
            .await
            .unwrap();
        assert_eq!(
            std::fs::read(capsule_dir.join("capsule.json")).unwrap(),
            capsule_bytes,
            "folder admission needs the original manifest and its pin"
        );
        assert_eq!(
            std::fs::read(capsule_dir.join("index.html")).unwrap(),
            index_bytes
        );
        assert_eq!(
            std::fs::read(capsule_dir.join("docs/readme.md")).unwrap(),
            markdown_bytes
        );
        assert!(capsule_dir.join(OBJECT_MANIFEST_PATH).is_file());
        std::fs::remove_dir_all(capsule_dir).unwrap();
    }

    #[tokio::test]
    async fn content_prepare_data_capsule_rejects_object_hash_mismatch() {
        let (_data_dir, registry, ipfs, _content) = registry_with_content_and_ipfs().await;
        let capsule_json = serde_json::json!({
            "schema": elastos_common::SCHEMA_V1,
            "version": "0.1.0",
            "name": "shared-doc",
            "role": "content",
            "type": "data",
            "entrypoint": "index.html"
        });
        let capsule_bytes = serde_json::to_vec(&capsule_json).unwrap();
        let original_index = b"<html>viewer</html>".to_vec();
        let tampered_index = b"<html>viewed</html>".to_vec();
        let object_manifest = ContentObjectManifest {
            schema: OBJECT_MANIFEST_SCHEMA.to_string(),
            kind: "share".to_string(),
            content_digest: "sha256:test".to_string(),
            files: vec![
                object_file("capsule.json", &capsule_bytes),
                object_file("index.html", &original_index),
            ],
            links: Vec::new(),
            object_did: None,
            publisher_did: None,
        };
        let object_manifest_bytes = serde_json::to_vec(&object_manifest).unwrap();

        {
            let mut cat_files = ipfs.cat_files.lock().await;
            cat_files.insert("capsule.json".to_string(), capsule_bytes);
            cat_files.insert(OBJECT_MANIFEST_PATH.to_string(), object_manifest_bytes);
            cat_files.insert("index.html".to_string(), tampered_index);
        }

        let err = prepare_capsule_from_content_provider(&registry, TEST_CID)
            .await
            .unwrap_err();
        assert!(err
            .to_string()
            .contains("content object file hash mismatch"));
    }

    #[tokio::test]
    async fn content_prepare_component_materializes_every_listed_file() {
        use crate::runtime::tests::{component_manifest_json, quiet_component};
        let (_data_dir, registry, ipfs, _content) = registry_with_content_and_ipfs().await;
        let capsule_bytes = component_manifest_json("multi").into_bytes();
        let wasm = quiet_component();
        let extra = b"published extra\n".to_vec();
        let object_manifest = ContentObjectManifest {
            schema: OBJECT_MANIFEST_SCHEMA.to_string(),
            kind: "capsule".to_string(),
            content_digest: "sha256:test".to_string(),
            files: vec![
                object_file("capsule.json", &capsule_bytes),
                object_file("app.component.wasm", &wasm),
                object_file("notes.txt", &extra),
            ],
            links: Vec::new(),
            object_did: None,
            publisher_did: None,
        };
        let object_manifest_bytes = serde_json::to_vec(&object_manifest).unwrap();
        {
            let mut cat_files = ipfs.cat_files.lock().await;
            cat_files.insert("capsule.json".to_string(), capsule_bytes.clone());
            cat_files.insert(OBJECT_MANIFEST_PATH.to_string(), object_manifest_bytes);
            cat_files.insert("app.component.wasm".to_string(), wasm.clone());
            cat_files.insert("notes.txt".to_string(), extra.clone());
        }

        let capsule_dir = prepare_capsule_from_content_provider(&registry, TEST_CID)
            .await
            .unwrap();
        assert_eq!(std::fs::read(capsule_dir.join("notes.txt")).unwrap(), extra);
        assert_eq!(
            std::fs::read(capsule_dir.join("app.component.wasm")).unwrap(),
            wasm
        );
        assert!(capsule_dir.join(OBJECT_MANIFEST_PATH).is_file());
        let source = tempfile::tempdir().unwrap();
        std::fs::write(source.path().join("capsule.json"), &capsule_bytes).unwrap();
        std::fs::write(source.path().join("app.component.wasm"), &wasm).unwrap();
        std::fs::write(source.path().join("notes.txt"), &extra).unwrap();
        let published = component_publication_cid(source.path()).unwrap();
        let payload = crate::stage_cmd::bundle_cid(source.path()).unwrap();
        let manifest_path = capsule_dir.join(OBJECT_MANIFEST_PATH);
        let manifest_bytes = std::fs::read(&manifest_path).unwrap();
        let named = crate::stage_cmd::bundle_named_by_asked(&capsule_dir, &published).unwrap();
        assert_eq!(named.to_string(), payload);
        assert_eq!(std::fs::read(&manifest_path).unwrap(), manifest_bytes);
        std::fs::remove_dir_all(capsule_dir).unwrap();
    }

    #[tokio::test]
    async fn component_materialization_keeps_a_missing_manifest_and_refuses_a_corrupt_one() {
        use crate::runtime::tests::{component_manifest_json, quiet_component};
        let capsule_bytes = component_manifest_json("kept").into_bytes();
        let wasm = quiet_component();
        let (_data_dir, registry, ipfs, _content) = registry_with_content_and_ipfs().await;
        ipfs.missing_paths
            .lock()
            .await
            .push(OBJECT_MANIFEST_PATH.to_string());
        {
            let mut cat_files = ipfs.cat_files.lock().await;
            cat_files.insert("capsule.json".to_string(), capsule_bytes.clone());
            cat_files.insert("app.component.wasm".to_string(), wasm.clone());
        }
        let capsule_dir = prepare_capsule_from_content_provider(&registry, TEST_CID)
            .await
            .unwrap();
        assert_eq!(
            std::fs::read(capsule_dir.join("app.component.wasm")).unwrap(),
            wasm
        );
        assert!(!capsule_dir.join(OBJECT_MANIFEST_PATH).exists());

        let (_data_dir, registry, ipfs, _content) = registry_with_content_and_ipfs().await;
        {
            let mut cat_files = ipfs.cat_files.lock().await;
            cat_files.insert("capsule.json".to_string(), capsule_bytes);
            cat_files.insert(OBJECT_MANIFEST_PATH.to_string(), b"not-json".to_vec());
            cat_files.insert("app.component.wasm".to_string(), wasm);
        }
        let error = prepare_capsule_from_content_provider(&registry, TEST_CID)
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("invalid")
                && !error.to_string().contains("resource not found:"),
            "{error}"
        );
    }

    #[tokio::test]
    async fn content_prepare_component_rejects_a_substituted_listed_file() {
        use crate::runtime::tests::{component_manifest_json, quiet_component};
        let (_data_dir, registry, ipfs, _content) = registry_with_content_and_ipfs().await;
        let capsule_bytes = component_manifest_json("multi").into_bytes();
        let wasm = quiet_component();
        let listed = b"published extra\n".to_vec();
        let substituted = b"substuted extra\n".to_vec();
        let object_manifest = ContentObjectManifest {
            schema: OBJECT_MANIFEST_SCHEMA.to_string(),
            kind: "capsule".to_string(),
            content_digest: "sha256:test".to_string(),
            files: vec![
                object_file("capsule.json", &capsule_bytes),
                object_file("app.component.wasm", &wasm),
                object_file("notes.txt", &listed),
            ],
            links: Vec::new(),
            object_did: None,
            publisher_did: None,
        };
        {
            let mut cat_files = ipfs.cat_files.lock().await;
            cat_files.insert("capsule.json".to_string(), capsule_bytes);
            cat_files.insert(
                OBJECT_MANIFEST_PATH.to_string(),
                serde_json::to_vec(&object_manifest).unwrap(),
            );
            cat_files.insert("app.component.wasm".to_string(), wasm);
            cat_files.insert("notes.txt".to_string(), substituted);
        }

        let err = prepare_capsule_from_content_provider(&registry, TEST_CID)
            .await
            .unwrap_err();
        assert!(
            err.to_string()
                .contains("content object file hash mismatch"),
            "{err}"
        );
    }

    #[tokio::test]
    async fn content_prepare_capsule_rejects_release_object_as_not_launchable() {
        let (_data_dir, registry, ipfs, _content) = registry_with_content_and_ipfs().await;
        let release_bytes = br#"{"payload":{},"signature":"00","signer_did":"did:key:z6Mk"}"#;
        let object_manifest = ContentObjectManifest {
            schema: OBJECT_MANIFEST_SCHEMA.to_string(),
            kind: "release".to_string(),
            content_digest: "sha256:test".to_string(),
            files: vec![object_file("release.json", release_bytes)],
            links: Vec::new(),
            object_did: Some("elastos://release/stable/0.2.0".to_string()),
            publisher_did: Some("did:key:z6Mkpublisher".to_string()),
        };
        let object_manifest_bytes = serde_json::to_vec(&object_manifest).unwrap();

        {
            let mut cat_files = ipfs.cat_files.lock().await;
            cat_files.insert(OBJECT_MANIFEST_PATH.to_string(), object_manifest_bytes);
        }
        ipfs.missing_paths
            .lock()
            .await
            .push("capsule.json".to_string());

        let err = prepare_capsule_from_content_provider(&registry, TEST_CID)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("kind 'release'"));
        assert!(err.to_string().contains("not a launchable capsule"));
    }

    #[tokio::test]
    async fn content_prepare_capsule_says_a_missing_cid_is_not_on_this_home() {
        let (_data_dir, registry, ipfs, _content) = registry_with_content_and_ipfs().await;
        {
            let mut missing = ipfs.missing_paths.lock().await;
            missing.push("capsule.json".to_string());
            missing.push(OBJECT_MANIFEST_PATH.to_string());
        }
        let err = prepare_capsule_from_content_provider(&registry, TEST_CID)
            .await
            .unwrap_err();
        assert_eq!(err.to_string(), CID_NOT_ON_THIS_HOME);
    }

    #[tokio::test]
    async fn content_fetch_rejects_invalid_cid_and_path() {
        let (_data_dir, _registry, _ipfs, content) = registry_with_content_and_ipfs().await;
        let invalid_cid = content
            .send_raw(&json!({
                "op": "fetch",
                "cid": "not-a-cid",
            }))
            .await
            .unwrap();
        assert_eq!(invalid_cid["status"], "error");
        assert_eq!(invalid_cid["code"], "invalid_cid");

        let invalid_path = content
            .send_raw(&json!({
                "op": "fetch",
                "cid": TEST_CID,
                "path": "../secret",
            }))
            .await
            .unwrap();
        assert_eq!(invalid_path["status"], "error");
        assert_eq!(invalid_path["code"], "invalid_path");
    }

    #[tokio::test]
    async fn content_status_rejects_invalid_cid() {
        let (_data_dir, _registry, _ipfs, content) = registry_with_content_and_ipfs().await;
        let invalid_cid = content
            .send_raw(&json!({
                "op": "status",
                "cid": "not-a-cid",
            }))
            .await
            .unwrap();

        assert_eq!(invalid_cid["status"], "error");
        assert_eq!(invalid_cid["code"], "invalid_cid");
    }

    fn object_file(path: &str, bytes: &[u8]) -> ContentObjectFile {
        ContentObjectFile {
            path: path.to_string(),
            sha256: format!("{:x}", sha2::Sha256::digest(bytes)),
            size: bytes.len() as u64,
        }
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn content_status_reads_latest_availability_receipt() {
        let (_data_dir, _registry, _ipfs, content) = registry_with_content_and_ipfs().await;
        content
            .send_raw(&json!({
                "op": "publish",
                "kind": "directory",
                "files": [{"path": "index.md", "data": "IyBUZXN0Cg=="}],
                "pin": true,
                "object_did": "did:key:z6Mkobject",
                "publisher_did": "did:key:z6Mkpublisher",
            }))
            .await
            .unwrap();
        content
            .send_raw(&json!({
                "op": "unpublish",
                "cid": TEST_CID,
            }))
            .await
            .unwrap();

        let status = content
            .send_raw(&json!({
                "op": "status",
                "cid": TEST_CID,
            }))
            .await
            .unwrap();

        assert_eq!(status["status"], "ok");
        assert_eq!(status["data"]["cid"], TEST_CID);
        assert_eq!(status["data"]["availability"]["status"], "local_unpinned");
        assert_eq!(status["data"]["availability"]["policy"], "local_unpublish");
        assert_eq!(
            status["data"]["availability"]["peer_selection"]["mode"],
            "single_local"
        );
        assert_eq!(
            status["data"]["availability"]["quota"]["policy"],
            "not_enforced"
        );
        assert_eq!(
            status["data"]["availability"]["repair_worker"]["scheduled"],
            false
        );
        assert_eq!(
            status["data"]["availability"]["abuse_controls"]["policy"],
            "local_content_backend"
        );
        assert_eq!(
            status["data"]["availability"]["repair_task"]["status"],
            "retired"
        );
        assert_eq!(
            status["data"]["receipt"]["payload"]["schema"],
            AVAILABILITY_RECEIPT_SCHEMA
        );
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn content_status_without_cid_returns_availability_dashboard() {
        let (_data_dir, _registry, _ipfs, content) = registry_with_content_and_ipfs().await;
        content
            .send_raw(&json!({
                "op": "publish",
                "kind": "directory",
                "files": [{"path": "index.md", "data": "IyBUZXN0Cg=="}],
                "pin": true,
            }))
            .await
            .unwrap();

        let status = content
            .send_raw(&json!({
                "op": "status",
            }))
            .await
            .unwrap();

        assert_eq!(status["status"], "ok");
        assert_eq!(status["data"]["schema"], AVAILABILITY_DASHBOARD_SCHEMA);
        assert_eq!(status["data"]["objects"]["tracked"], 1);
        assert_eq!(status["data"]["objects"]["by_status"]["local_pinned"], 1);
        assert_eq!(status["data"]["objects"]["by_provider"]["ipfs-provider"], 1);
        assert_eq!(status["data"]["quota"]["by_status"]["not_enforced"], 1);
        assert_eq!(status["data"]["quota"]["enforced"], 0);
        assert_eq!(
            status["data"]["federated_quota_ledger_policy"]["schema"],
            CONTENT_FEDERATED_QUOTA_LEDGER_POLICY_SCHEMA
        );
        assert_eq!(
            status["data"]["federated_quota_ledger_policy"]["status"],
            "federated_quota_ledger_not_configured"
        );
        assert_eq!(
            status["data"]["federated_quota_ledger_policy"]["federation"]["configured"],
            false
        );
        assert_eq!(
            status["data"]["federated_quota_ledger_policy"]["remote"]["signed_admission_receipts"],
            0
        );
        assert_eq!(
            status["data"]["federated_quota_ledger_policy"]["federation"]
                ["signed_admission_receipt_exchange"],
            false
        );
        assert_eq!(status["data"]["proofs"]["live_multi_peer"], 0);
        assert_eq!(status["data"]["proofs"]["remote_receipts"], 0);
        assert_eq!(
            status["data"]["proofs"]["peer_attestation_exchange_policy"]["schema"],
            CARRIER_PEER_ATTESTATION_EXCHANGE_POLICY_SCHEMA
        );
        assert_eq!(
            status["data"]["proofs"]["peer_attestation_exchange_policy"]["status"],
            "attestation_exchange_not_configured"
        );
        assert_eq!(
            status["data"]["proofs"]["peer_attestation_exchange_policy"]["attestation_exchange"]
                ["configured"],
            false
        );
        assert_eq!(status["data"]["accounting"]["accounted_objects"], 1);
        assert_eq!(status["data"]["accounting"]["accounted_files"], 1);
        assert_eq!(status["data"]["accounting"]["content_bytes"], 7);
        assert_eq!(status["data"]["accounting"]["replica_bytes_estimate"], 7);
        assert_eq!(
            status["data"]["accounting"]["by_source"]["publish_request"],
            1
        );
        assert_eq!(
            status["data"]["accounting"]["storage_quota_policy"],
            "principal_ledger"
        );
        assert_eq!(
            status["data"]["accounting"]["ledger"]["schema"],
            CONTENT_STORAGE_ACCOUNTING_LEDGER_SCHEMA
        );
        assert_eq!(status["data"]["accounting"]["ledger"]["durable"], true);
        assert_eq!(status["data"]["accounting"]["ledger"]["tracked_objects"], 1);
        assert_eq!(status["data"]["accounting"]["ledger"]["active_objects"], 1);
        assert_eq!(
            status["data"]["accounting"]["ledger"]["tracked_principals"],
            1
        );
        assert_eq!(status["data"]["accounting"]["ledger"]["content_bytes"], 7);
        assert_eq!(
            status["data"]["accounting"]["ledger"]["replica_bytes_estimate"],
            7
        );
        assert_eq!(
            status["data"]["accounting"]["ledger"]["market_policy"]["settlement"],
            "not_configured"
        );
        assert_eq!(
            status["data"]["accounting"]["ledger"]["market_policy"]["admission_policy"]["schema"],
            CONTENT_STORAGE_MARKET_ADMISSION_POLICY_SCHEMA
        );
        assert_eq!(
            status["data"]["accounting"]["ledger"]["market_policy"]["settlement_policy"]["schema"],
            CONTENT_STORAGE_SETTLEMENT_POLICY_SCHEMA
        );
        assert_eq!(
            status["data"]["storage_settlement_policy"]["schema"],
            CONTENT_STORAGE_SETTLEMENT_POLICY_SCHEMA
        );
        assert_eq!(
            status["data"]["storage_settlement_policy"]["status"],
            "settlement_not_configured"
        );
        assert_eq!(
            status["data"]["storage_settlement_policy"]["production_federation"]["configured"],
            false
        );
        assert_eq!(
            status["data"]["storage_market_admission_policy"]["schema"],
            CONTENT_STORAGE_MARKET_ADMISSION_POLICY_SCHEMA
        );
        assert_eq!(
            status["data"]["storage_market_admission_policy"]["status"],
            "production_storage_market_admission_not_configured"
        );
        assert_eq!(
            status["data"]["storage_market_admission_policy"]["production_market"]["configured"],
            false
        );
        assert_eq!(
            status["data"]["storage_market_admission_policy"]["current_admission"]
                ["signed_admission_receipts"],
            0
        );
        let principals = status["data"]["accounting"]["ledger"]["by_principal"]
            .as_object()
            .expect("ledger should group by principal");
        assert_eq!(principals.len(), 1);
        let principal = principals.values().next().unwrap();
        assert_eq!(principal["active_objects"], 1);
        assert_eq!(principal["content_bytes"], 7);
        assert_eq!(status["data"]["abuse_controls"]["enforced"], 0);
        assert_eq!(status["data"]["abuse_controls"]["throttled"], 0);
        assert_eq!(
            status["data"]["abuse_controls"]["by_policy"]["local_content_backend"],
            1
        );
        assert_eq!(
            status["data"]["network_abuse_policy"]["schema"],
            CONTENT_NETWORK_ABUSE_POLICY_SCHEMA
        );
        assert_eq!(
            status["data"]["network_abuse_policy"]["local_guardrails"]
                ["provider_invocation_required"],
            true
        );
        assert_eq!(
            status["data"]["network_abuse_policy"]["network_federation"]["configured"],
            false
        );
        assert_eq!(
            status["data"]["operator_dashboard"]["schema"],
            CONTENT_OPERATOR_DASHBOARD_SCHEMA
        );
        assert_eq!(
            status["data"]["operator_dashboard"]["storage_pressure"]["status"],
            "accounting_observed"
        );
        assert_eq!(
            status["data"]["operator_dashboard"]["storage_pressure"]["content_bytes"],
            7
        );
        assert_eq!(
            status["data"]["operator_dashboard"]["storage_pressure"]["settlement_policy"]["status"],
            "settlement_not_configured"
        );
        assert_eq!(
            status["data"]["operator_dashboard"]["storage_pressure"]["market_admission_policy"]
                ["schema"],
            CONTENT_STORAGE_MARKET_ADMISSION_POLICY_SCHEMA
        );
        assert_eq!(
            status["data"]["operator_dashboard"]["storage_pressure"]["quota_ledger_policy"]
                ["schema"],
            CONTENT_FEDERATED_QUOTA_LEDGER_POLICY_SCHEMA
        );
        assert_eq!(
            status["data"]["operator_dashboard"]["storage_pressure"]
                ["top_principals_by_content_bytes"][0]["content_bytes"],
            7
        );
        assert_eq!(
            status["data"]["operator_dashboard"]["fleet_history"]["tracked_tasks"],
            1
        );
        assert_eq!(
            status["data"]["operator_dashboard"]["fleet_history"]["recent"][0]["status"],
            "local_only"
        );
        assert_eq!(
            status["data"]["operator_dashboard"]["fleet_history"]["external_repair_fleet_policy"]
                ["schema"],
            EXTERNAL_REPAIR_FLEET_POLICY_SCHEMA
        );
        assert_eq!(
            status["data"]["operator_dashboard"]["production_federation"]["configured"],
            false
        );
        assert_eq!(
            status["data"]["operator_dashboard"]["proof_summary"]
                ["peer_attestation_exchange_policy"]["schema"],
            CARRIER_PEER_ATTESTATION_EXCHANGE_POLICY_SCHEMA
        );
        assert_eq!(
            status["data"]["operator_dashboard"]["proof_summary"]
                ["peer_attestation_exchange_policy"]["status"],
            "attestation_exchange_not_configured"
        );
        assert_eq!(status["data"]["repair"]["tracked_tasks"], 1);
        assert_eq!(status["data"]["repair"]["by_status"]["local_only"], 1);
        assert_eq!(
            status["data"]["scheduler"]["manual_trigger"],
            "elastos content repair-worker"
        );
        assert_eq!(
            status["data"]["scheduler"]["provider_invocation_required"],
            true
        );
        assert_eq!(
            status["data"]["repair_fleet"]["schema"],
            REPAIR_FLEET_SCHEMA
        );
        assert_eq!(
            status["data"]["repair_fleet"]["policy"],
            "single_runtime_provider_repair_fleet"
        );
        assert_eq!(
            status["data"]["repair_fleet"]["coordinator"]["provider"],
            "content-provider"
        );
        assert_eq!(
            status["data"]["repair_fleet"]["workers"][0]["runtime_invocation_required"],
            true
        );
        assert_eq!(
            status["data"]["repair_fleet"]["task_pressure"]["tracked"],
            1
        );
        assert_eq!(
            status["data"]["repair_fleet"]["production_federation"]["configured"],
            false
        );
        assert_eq!(
            status["data"]["external_repair_fleet_policy"]["schema"],
            EXTERNAL_REPAIR_FLEET_POLICY_SCHEMA
        );
        assert_eq!(
            status["data"]["external_repair_fleet_policy"]["external_fleet"]["configured"],
            false
        );
        assert_eq!(
            status["data"]["federated_operator_alerting_policy"]["schema"],
            CONTENT_FEDERATED_OPERATOR_ALERTING_POLICY_SCHEMA
        );
        assert_eq!(
            status["data"]["federated_operator_alerting_policy"]["status"],
            "provider_local_dashboard_only"
        );
        assert_eq!(
            status["data"]["federated_operator_alerting_policy"]["local_signals"]
                ["storage_pressure_status"],
            "accounting_observed"
        );
        assert_eq!(
            status["data"]["federated_operator_alerting_policy"]["local_signals"]["content_bytes"],
            7
        );
        assert_eq!(
            status["data"]["federated_operator_alerting_policy"]["federation"]["configured"],
            false
        );
        assert_eq!(
            status["data"]["operator_dashboard"]["federated_operator_alerting_policy"]["schema"],
            CONTENT_FEDERATED_OPERATOR_ALERTING_POLICY_SCHEMA
        );
        assert_eq!(
            status["data"]["operator_dashboard"]["federated_operator_alerting_policy"]
                ["local_dashboard"]["schema"],
            CONTENT_OPERATOR_DASHBOARD_SCHEMA
        );
        assert_eq!(
            status["data"]["federated_operator_alerting_policy"]["operator_alert_sink"]
                ["configured"],
            false
        );
        assert_eq!(
            status["data"]["federated_operator_alerting_policy"]["federation"]["alert_delivery"],
            false
        );
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn content_status_can_emit_operator_alert_receipt_without_sink() {
        let (_data_dir, _registry, _ipfs, content) = registry_with_content_and_ipfs().await;
        content
            .send_raw(&json!({
                "op": "publish",
                "kind": "directory",
                "files": [{"path": "index.md", "data": "IyBUZXN0Cg=="}],
                "pin": true,
            }))
            .await
            .unwrap();

        let status = content
            .send_raw(&json!({
                "op": "status",
                "emit_operator_alert": true,
            }))
            .await
            .unwrap();

        assert_eq!(
            status["data"]["operator_alert_delivery"]["schema"],
            CONTENT_OPERATOR_ALERT_RECEIPT_SCHEMA
        );
        assert_eq!(
            status["data"]["operator_alert_delivery"]["delivery"]["status"],
            "not_configured"
        );
        assert_eq!(
            status["data"]["operator_alert_delivery"]["alert"]["schema"],
            CONTENT_OPERATOR_ALERT_SCHEMA
        );
        assert_eq!(
            status["data"]["operator_alert_delivery"]["alert"]["local_signals"]
                ["storage_pressure_status"],
            "accounting_observed"
        );
        let outbox = std::fs::read_to_string(content.operator_alert_receipts_path()).unwrap();
        assert!(outbox.contains(CONTENT_OPERATOR_ALERT_RECEIPT_SCHEMA));
        assert!(outbox.contains(CONTENT_OPERATOR_ALERT_SCHEMA));
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn content_status_delivers_operator_alert_to_configured_loopback_sink() {
        let (url, handle) = spawn_operator_alert_sink();
        let (_data_dir, _registry, _ipfs, content) =
            registry_with_content_and_ipfs_with_alert_config(Some(json!({
                "url": url,
                "authorization": "Bearer operator-alert-test",
                "timeout_secs": 5,
            })))
            .await;
        content
            .send_raw(&json!({
                "op": "publish",
                "kind": "directory",
                "files": [{"path": "index.md", "data": "IyBUZXN0Cg=="}],
                "pin": true,
            }))
            .await
            .unwrap();

        let status = content
            .send_raw(&json!({
                "op": "status",
                "emit_operator_alert": true,
            }))
            .await
            .unwrap();

        assert_eq!(
            status["data"]["federated_operator_alerting_policy"]["status"],
            "provider_local_alert_sink_configured"
        );
        assert_eq!(
            status["data"]["federated_operator_alerting_policy"]["operator_alert_sink"]
                ["configured"],
            true
        );
        assert_eq!(
            status["data"]["federated_operator_alerting_policy"]["operator_alert_sink"]
                ["credential_exposed"],
            false
        );
        assert_eq!(
            status["data"]["federated_operator_alerting_policy"]["federation"]["alert_delivery"],
            true
        );
        assert_eq!(
            status["data"]["federated_operator_alerting_policy"]["federation"]["configured"],
            false
        );
        assert_eq!(
            status["data"]["operator_alert_delivery"]["delivery"]["status"],
            "delivered"
        );
        assert_eq!(
            status["data"]["operator_alert_delivery"]["delivery"]["http_status"],
            204
        );
        let request = handle.join().unwrap();
        assert!(request.starts_with("POST /content-alerts HTTP/1.1"));
        assert!(request
            .lines()
            .any(|line| line.eq_ignore_ascii_case("authorization: Bearer operator-alert-test")));
        assert!(request.contains(CONTENT_OPERATOR_ALERT_SCHEMA));
        assert!(!request
            .split("\r\n\r\n")
            .nth(1)
            .unwrap_or("")
            .contains("operator-alert-test"));
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn content_status_exchanges_operator_alert_with_configured_federated_endpoint() {
        let (url, handle) = spawn_federated_operator_alert_exchange(json!({
            "accepted": true,
            "status": "accepted",
            "exchange_id": "operator-alert-exchange:test",
            "receipt_id": "operator-alert-receipt:123",
        }));
        let (_data_dir, _registry, _ipfs, content) =
            registry_with_content_and_ipfs_with_federated_alert_exchange_config(Some(json!({
                "url": url,
                "authorization": "Bearer federated-alert-test",
                "timeout_secs": 5,
            })))
            .await;
        content
            .send_raw(&json!({
                "op": "publish",
                "kind": "directory",
                "files": [{"path": "index.md", "data": "IyBUZXN0Cg=="}],
                "pin": true,
            }))
            .await
            .unwrap();

        let status = content
            .send_raw(&json!({
                "op": "status",
                "emit_operator_alert": true,
            }))
            .await
            .unwrap();

        assert_eq!(
            status["data"]["federated_operator_alerting_policy"]["status"],
            "federated_alert_exchange_configured"
        );
        assert_eq!(
            status["data"]["federated_operator_alerting_policy"]["federated_alert_exchange"]
                ["configured"],
            true
        );
        assert_eq!(
            status["data"]["federated_operator_alerting_policy"]["federated_alert_exchange"]
                ["credential_exposed"],
            false
        );
        assert_eq!(
            status["data"]["federated_operator_alerting_policy"]["federation"]["configured"],
            true
        );
        assert_eq!(
            status["data"]["federated_operator_alerting_policy"]["federation"]
                ["fleet_alert_exchange"],
            true
        );
        assert_eq!(
            status["data"]["operator_alert_delivery"]["delivery"]["status"],
            "not_configured"
        );
        assert_eq!(
            status["data"]["operator_alert_delivery"]["federated_exchange"]["schema"],
            CONTENT_FEDERATED_OPERATOR_ALERT_EXCHANGE_RECEIPT_SCHEMA
        );
        assert_eq!(
            status["data"]["operator_alert_delivery"]["federated_exchange"]["status"],
            "accepted"
        );
        assert_eq!(
            status["data"]["operator_alert_delivery"]["federated_exchange"]["remote_exchange_id"],
            "operator-alert-exchange:test"
        );
        let request = handle.join().unwrap();
        assert!(request.starts_with("POST /alerts/exchange HTTP/1.1"));
        assert!(request
            .lines()
            .any(|line| line.eq_ignore_ascii_case("authorization: Bearer federated-alert-test")));
        assert!(request.contains(CONTENT_FEDERATED_OPERATOR_ALERT_EXCHANGE_REQUEST_SCHEMA));
        assert!(request.contains(CONTENT_OPERATOR_ALERT_SCHEMA));
        assert!(!request
            .split("\r\n\r\n")
            .nth(1)
            .unwrap_or("")
            .contains("federated-alert-test"));
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn content_storage_accounting_ledger_is_durable_per_principal() {
        let (data_dir, registry, _ipfs, content) = registry_with_content_and_ipfs().await;
        content
            .send_raw(&json!({
                "op": "publish",
                "kind": "directory",
                "files": [{"path": "index.md", "data": "IyBUZXN0Cg=="}],
                "pin": true,
                "object_did": "did:key:z6Mkobject",
                "publisher_did": "did:key:z6Mkpublisher",
            }))
            .await
            .unwrap();

        let restarted_content =
            ContentProvider::new(data_dir.path().to_path_buf(), Arc::downgrade(&registry));
        let status = restarted_content
            .send_raw(&json!({
                "op": "status",
            }))
            .await
            .unwrap();
        let principal =
            &status["data"]["accounting"]["ledger"]["by_principal"]["did:key:z6Mkpublisher"];
        assert_eq!(principal["tracked_objects"], 1);
        assert_eq!(principal["active_objects"], 1);
        assert_eq!(principal["content_bytes"], 7);
        assert_eq!(principal["replica_bytes_estimate"], 7);

        content
            .send_raw(&json!({
                "op": "unpublish",
                "cid": TEST_CID,
            }))
            .await
            .unwrap();
        let status = restarted_content
            .send_raw(&json!({
                "op": "status",
            }))
            .await
            .unwrap();
        let ledger = &status["data"]["accounting"]["ledger"];
        assert_eq!(ledger["tracked_objects"], 1);
        assert_eq!(ledger["active_objects"], 0);
        let principal = &ledger["by_principal"]["did:key:z6Mkpublisher"];
        assert_eq!(principal["tracked_objects"], 1);
        assert_eq!(principal["active_objects"], 0);
        assert_eq!(principal["by_status"]["local_unpinned"], 1);

        let object_status = restarted_content
            .send_raw(&json!({
                "op": "status",
                "cid": TEST_CID,
            }))
            .await
            .unwrap();
        assert_eq!(
            object_status["data"]["availability"]["storage_accounting"]["principal_did"],
            "did:key:z6Mkpublisher"
        );
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn content_publish_enforces_principal_storage_quota() {
        let (_data_dir, _registry, ipfs, content) = registry_with_content_and_ipfs().await;
        let rejected = content
            .send_raw(&json!({
                "op": "publish",
                "kind": "directory",
                "files": [{"path": "index.md", "data": "IyBUZXN0Cg=="}],
                "pin": true,
                "publisher_did": "did:key:z6Mkpublisher",
                "availability_requirements": {
                    "max_storage_bytes_per_principal": 6
                }
            }))
            .await
            .unwrap();

        assert_eq!(rejected["status"], "error");
        assert_eq!(rejected["code"], "storage_quota_exceeded");
        assert_eq!(*ipfs.add_count.lock().await, 0);

        let accepted = content
            .send_raw(&json!({
                "op": "publish",
                "kind": "directory",
                "files": [{"path": "index.md", "data": "IyBUZXN0Cg=="}],
                "pin": true,
                "publisher_did": "did:key:z6Mkpublisher",
                "availability_requirements": {
                    "max_storage_bytes_per_principal": 7
                }
            }))
            .await
            .unwrap();

        assert_eq!(accepted["status"], "ok");
        assert_eq!(
            accepted["data"]["receipt"]["payload"]["accounting"]["storage_quota"]["policy"],
            "principal_storage_quota"
        );
        assert_eq!(
            accepted["data"]["receipt"]["payload"]["accounting"]["storage_quota"]["status"],
            "within_quota"
        );

        let status = content
            .send_raw(&json!({
                "op": "status",
            }))
            .await
            .unwrap();
        assert_eq!(status["data"]["accounting"]["storage_quota_enforced"], 1);
        assert_eq!(status["data"]["accounting"]["ledger"]["quota_enforced"], 1);
        assert_eq!(
            status["data"]["accounting"]["ledger"]["by_principal"]["did:key:z6Mkpublisher"]
                ["quota_enforced"],
            1
        );
    }

    /// Receipt is written first. A stop before the accounting line must not
    /// keep unpublished content counted as active.
    #[tokio::test]
    async fn unpublished_content_is_not_active_when_accounting_lags_the_receipt() {
        let (_data_dir, _registry, _ipfs, content) = registry_with_content_and_ipfs().await;
        let published = content
            .send_raw(&json!({
                "op": "publish",
                "kind": "directory",
                "files": [{"path": "index.md", "data": "IyBUZXN0Cg=="}],
                "pin": true,
                "publisher_did": "did:key:z6Mkpublisher",
            }))
            .await
            .unwrap();
        assert_eq!(published["status"], "ok", "{published}");
        let held = std::fs::read(content.storage_accounting_path()).unwrap();
        content
            .send_raw(&json!({ "op": "unpublish", "cid": TEST_CID }))
            .await
            .unwrap();
        std::fs::write(content.storage_accounting_path(), held).unwrap();
        let status = content.send_raw(&json!({ "op": "status" })).await.unwrap();
        assert_eq!(
            status["data"]["accounting"]["ledger"]["active_objects"], 0,
            "{status}"
        );
        assert_eq!(
            status["data"]["accounting"]["ledger"]["content_bytes"], 0,
            "{status}"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn content_admission_accepts_within_principal_quota() {
        let (_data_dir, _registry, _ipfs, content) = registry_with_content_and_ipfs().await;
        content
            .send_raw(&json!({
                "op": "publish",
                "kind": "directory",
                "files": [{"path": "index.md", "data": "IyBUZXN0Cg=="}],
                "pin": true,
                "publisher_did": "did:key:z6Mkpublisher",
            }))
            .await
            .unwrap();

        let admission = content
            .send_raw(&json!({
                "op": "admission",
                "cid": "bafkreihdwdcefgh4dqkjv67uzcmw7ojee6xedzdetojuzjevtenxquvyku",
                "publisher_did": "did:key:z6Mkpublisher",
                "estimated_content_bytes": 3,
                "availability_requirements": {
                    "max_storage_bytes_per_principal": 10
                }
            }))
            .await
            .unwrap();

        assert_eq!(admission["status"], "ok");
        assert_eq!(admission["data"]["admission"]["accepted"], true);
        assert_eq!(
            admission["data"]["admission"]["quota"]["status"],
            "within_quota"
        );
        assert_eq!(
            admission["data"]["admission"]["quota"]["active_content_bytes"],
            7
        );
        assert_eq!(
            admission["data"]["admission"]["quota"]["projected_content_bytes"],
            10
        );
        let signer_did = admission["data"]["receipt"]["signer_did"]
            .as_str()
            .unwrap()
            .to_string();
        let signed_receipt = serde_json::to_vec(&admission["data"]["receipt"]).unwrap();
        crate::crypto::verify_signed_json_envelope_against_dids(
            &signed_receipt,
            CONTENT_ADMISSION_DOMAIN,
            &[signer_did],
        )
        .unwrap();
        assert_eq!(
            admission["data"]["receipt"]["payload"],
            admission["data"]["admission"]
        );
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn content_admission_rejects_quota_exceeded() {
        let (_data_dir, _registry, _ipfs, content) = registry_with_content_and_ipfs().await;
        content
            .send_raw(&json!({
                "op": "publish",
                "kind": "directory",
                "files": [{"path": "index.md", "data": "IyBUZXN0Cg=="}],
                "pin": true,
                "publisher_did": "did:key:z6Mkpublisher",
            }))
            .await
            .unwrap();

        let admission = content
            .send_raw(&json!({
                "op": "admission",
                "cid": "bafkreihdwdcefgh4dqkjv67uzcmw7ojee6xedzdetojuzjevtenxquvyku",
                "publisher_did": "did:key:z6Mkpublisher",
                "estimated_content_bytes": 4,
                "availability_requirements": {
                    "max_storage_bytes_per_principal": 10
                }
            }))
            .await
            .unwrap();

        assert_eq!(admission["status"], "ok");
        assert_eq!(admission["data"]["admission"]["accepted"], false);
        assert_eq!(admission["data"]["admission"]["status"], "rejected");
        assert_eq!(
            admission["data"]["admission"]["quota"]["status"],
            "quota_exceeded"
        );
        assert_eq!(
            admission["data"]["admission"]["quota"]["projected_content_bytes"],
            11
        );
        let signer_did = admission["data"]["receipt"]["signer_did"]
            .as_str()
            .unwrap()
            .to_string();
        let signed_receipt = serde_json::to_vec(&admission["data"]["receipt"]).unwrap();
        crate::crypto::verify_signed_json_envelope_against_dids(
            &signed_receipt,
            CONTENT_ADMISSION_DOMAIN,
            &[signer_did],
        )
        .unwrap();
        assert_eq!(
            admission["data"]["receipt"]["payload"],
            admission["data"]["admission"]
        );
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn content_admission_records_configured_federated_quota_ledger_acceptance() {
        let receipt = signed_federated_quota_ledger_exchange_receipt(true, None);
        let (url, handle) = spawn_federated_quota_ledger_exchange_endpoint(json!({
            "accepted": true,
            "status": "accepted",
            "exchange_id": "quota-exchange:test",
            "receipt_id": "quota-receipt:accepted",
            "receipt": receipt,
        }));
        let (_data_dir, _registry, _ipfs, content) =
            registry_with_content_and_ipfs_with_quota_ledger_exchange_config(Some(json!({
                "url": url,
                "authorization": "Bearer quota-test",
                "timeout_secs": 5,
            })))
            .await;

        let admission = content
            .send_raw(&json!({
                "op": "admission",
                "cid": "bafkreihdwdcefgh4dqkjv67uzcmw7ojee6xedzdetojuzjevtenxquvyku",
                "publisher_did": "did:key:z6Mkpublisher",
                "estimated_content_bytes": 3,
                "availability_requirements": {
                    "max_storage_bytes_per_principal": 10
                }
            }))
            .await
            .unwrap();

        assert_eq!(admission["status"], "ok");
        assert_eq!(admission["data"]["admission"]["accepted"], true);
        assert_eq!(
            admission["data"]["admission"]["federated_quota_ledger_exchange"]["schema"],
            CONTENT_FEDERATED_QUOTA_LEDGER_EXCHANGE_RECEIPT_SCHEMA
        );
        assert_eq!(
            admission["data"]["admission"]["federated_quota_ledger_exchange"]["signed_receipt"]
                ["verified"],
            true
        );
        assert_eq!(
            admission["data"]["admission"]["quota"]["federated_quota_ledger_policy"]["status"],
            "federated_quota_ledger_accepted"
        );
        assert_eq!(
            admission["data"]["admission"]["quota"]["federated_quota_ledger_policy"]["federation"]
                ["configured"],
            true
        );
        let signer_did = admission["data"]["receipt"]["signer_did"]
            .as_str()
            .unwrap()
            .to_string();
        let signed_receipt = serde_json::to_vec(&admission["data"]["receipt"]).unwrap();
        crate::crypto::verify_signed_json_envelope_against_dids(
            &signed_receipt,
            CONTENT_ADMISSION_DOMAIN,
            &[signer_did],
        )
        .unwrap();
        assert_eq!(
            admission["data"]["receipt"]["payload"],
            admission["data"]["admission"]
        );

        let status = content
            .send_raw(&json!({
                "op": "status",
            }))
            .await
            .unwrap();
        assert_eq!(
            status["data"]["federated_quota_ledger_policy"]["federation"]["configured"],
            true
        );
        assert_eq!(
            status["data"]["federated_quota_ledger_policy"]["federation"]["exchange_client"]
                ["authorization_configured"],
            true
        );
        assert!(!status.to_string().contains("quota-test"));

        let request = handle.join().unwrap();
        assert!(request.starts_with("POST /quota/exchange HTTP/1.1"));
        assert!(request
            .lines()
            .any(|line| line.eq_ignore_ascii_case("authorization: Bearer quota-test")));
        assert!(request.contains(CONTENT_FEDERATED_QUOTA_LEDGER_EXCHANGE_REQUEST_SCHEMA));
        let body = request.split("\r\n\r\n").nth(1).unwrap_or("");
        assert!(!body.contains("quota-test"));
        let signed_request: Value = serde_json::from_str(body).unwrap();
        assert_eq!(
            signed_request["payload"]["schema"],
            CONTENT_FEDERATED_QUOTA_LEDGER_EXCHANGE_REQUEST_SCHEMA
        );
        assert_eq!(
            signed_request["payload"]["authority"]["credential_exposed"],
            false
        );
        let request_signer = signed_request["signer_did"].as_str().unwrap().to_string();
        let signed_request_bytes = serde_json::to_vec(&signed_request).unwrap();
        crate::crypto::verify_signed_json_envelope_against_dids(
            &signed_request_bytes,
            CONTENT_FEDERATED_QUOTA_LEDGER_EXCHANGE_REQUEST_DOMAIN,
            &[request_signer],
        )
        .unwrap();
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn content_admission_accepts_configured_federated_quota_ledger_quorum() {
        let receipt_a = signed_federated_quota_ledger_exchange_receipt(true, None);
        let (url_a, handle_a) = spawn_federated_quota_ledger_exchange_endpoint(json!({
            "accepted": true,
            "status": "accepted",
            "exchange_id": "quota-exchange:a",
            "receipt_id": "quota-receipt:a",
            "receipt": receipt_a,
        }));
        let receipt_b = signed_federated_quota_ledger_exchange_receipt(true, None);
        let (url_b, handle_b) = spawn_federated_quota_ledger_exchange_endpoint(json!({
            "accepted": true,
            "status": "accepted",
            "exchange_id": "quota-exchange:b",
            "receipt_id": "quota-receipt:b",
            "receipt": receipt_b,
        }));
        let (_data_dir, _registry, _ipfs, content) =
            registry_with_content_and_ipfs_with_quota_ledger_exchange_config(Some(json!({
                "quorum": 2,
                "endpoints": [
                    {
                        "id": "ledger-a",
                        "url": url_a,
                        "authorization": "Bearer quota-a",
                        "timeout_secs": 5
                    },
                    {
                        "id": "ledger-b",
                        "url": url_b,
                        "authorization": "Bearer quota-b",
                        "timeout_secs": 5
                    }
                ]
            })))
            .await;

        let admission = content
            .send_raw(&json!({
                "op": "admission",
                "cid": "bafkreihdwdcefgh4dqkjv67uzcmw7ojee6xedzdetojuzjevtenxquvyku",
                "publisher_did": "did:key:z6Mkpublisher",
                "estimated_content_bytes": 3,
                "availability_requirements": {
                    "max_storage_bytes_per_principal": 10
                }
            }))
            .await
            .unwrap();

        let exchange = &admission["data"]["admission"]["federated_quota_ledger_exchange"];
        assert_eq!(admission["status"], "ok");
        assert_eq!(admission["data"]["admission"]["accepted"], true);
        assert_eq!(exchange["accepted"], true);
        assert_eq!(exchange["quorum"]["required"], 2);
        assert_eq!(exchange["quorum"]["endpoint_count"], 2);
        assert_eq!(exchange["quorum"]["accepted"], 2);
        assert_eq!(exchange["signed_receipt"]["verified"], true);
        assert_eq!(exchange["exchange"]["multi_endpoint"], true);
        assert_eq!(exchange["exchange"]["endpoint_count"], 2);
        assert_eq!(
            admission["data"]["admission"]["quota"]["federated_quota_ledger_policy"]["status"],
            "federated_quota_ledger_accepted"
        );

        let status = content
            .send_raw(&json!({
                "op": "status",
            }))
            .await
            .unwrap();
        assert_eq!(
            status["data"]["federated_quota_ledger_policy"]["federation"]["exchange_client"]
                ["endpoint_count"],
            2
        );
        assert_eq!(
            status["data"]["federated_quota_ledger_policy"]["federation"]["exchange_client"]
                ["quorum_required"],
            2
        );
        assert!(!status.to_string().contains("quota-a"));
        assert!(!status.to_string().contains("quota-b"));

        let request_a = handle_a.join().unwrap();
        let request_b = handle_b.join().unwrap();
        assert!(request_a
            .lines()
            .any(|line| line.eq_ignore_ascii_case("authorization: Bearer quota-a")));
        assert!(request_b
            .lines()
            .any(|line| line.eq_ignore_ascii_case("authorization: Bearer quota-b")));
        assert!(!request_a
            .split("\r\n\r\n")
            .nth(1)
            .unwrap_or("")
            .contains("quota-a"));
        assert!(!request_b
            .split("\r\n\r\n")
            .nth(1)
            .unwrap_or("")
            .contains("quota-b"));
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn content_admission_rejects_when_configured_federated_quota_ledger_rejects() {
        let receipt =
            signed_federated_quota_ledger_exchange_receipt(false, Some("ledger exhausted"));
        let (url, handle) = spawn_federated_quota_ledger_exchange_endpoint(json!({
            "accepted": false,
            "status": "rejected",
            "reason": "ledger exhausted",
            "receipt": receipt,
        }));
        let (_data_dir, _registry, _ipfs, content) =
            registry_with_content_and_ipfs_with_quota_ledger_exchange_config(Some(json!({
                "url": url,
                "authorization": "Bearer quota-test",
                "timeout_secs": 5,
            })))
            .await;

        let admission = content
            .send_raw(&json!({
                "op": "admission",
                "cid": "bafkreihdwdcefgh4dqkjv67uzcmw7ojee6xedzdetojuzjevtenxquvyku",
                "publisher_did": "did:key:z6Mkpublisher",
                "estimated_content_bytes": 3,
                "availability_requirements": {
                    "max_storage_bytes_per_principal": 10
                }
            }))
            .await
            .unwrap();

        assert_eq!(admission["status"], "ok");
        assert_eq!(admission["data"]["admission"]["accepted"], false);
        assert_eq!(admission["data"]["admission"]["status"], "rejected");
        assert!(admission["data"]["admission"]["reason"]
            .as_str()
            .unwrap()
            .contains("ledger exhausted"));
        assert_eq!(
            admission["data"]["admission"]["federated_quota_ledger_exchange"]["status"],
            "rejected"
        );
        assert_eq!(
            admission["data"]["admission"]["federated_quota_ledger_exchange"]["signed_receipt"]
                ["verified"],
            true
        );
        assert_eq!(
            admission["data"]["admission"]["quota"]["federated_quota_ledger_policy"]["status"],
            "federated_quota_ledger_rejected"
        );
        assert_eq!(
            admission["data"]["receipt"]["payload"],
            admission["data"]["admission"]
        );

        let request = handle.join().unwrap();
        assert!(request.contains(CONTENT_FEDERATED_QUOTA_LEDGER_EXCHANGE_REQUEST_SCHEMA));
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn content_admission_rejects_configured_federated_quota_ledger_quorum_failure() {
        let accepted_receipt = signed_federated_quota_ledger_exchange_receipt(true, None);
        let (accepted_url, accepted_handle) =
            spawn_federated_quota_ledger_exchange_endpoint(json!({
                "accepted": true,
                "status": "accepted",
                "receipt": accepted_receipt,
            }));
        let rejected_receipt =
            signed_federated_quota_ledger_exchange_receipt(false, Some("ledger exhausted"));
        let (rejected_url, rejected_handle) =
            spawn_federated_quota_ledger_exchange_endpoint(json!({
                "accepted": false,
                "status": "rejected",
                "reason": "ledger exhausted",
                "receipt": rejected_receipt,
            }));
        let (_data_dir, _registry, _ipfs, content) =
            registry_with_content_and_ipfs_with_quota_ledger_exchange_config(Some(json!({
                "quorum": 2,
                "endpoints": [
                    {"id": "ledger-a", "url": accepted_url, "timeout_secs": 5},
                    {"id": "ledger-b", "url": rejected_url, "timeout_secs": 5}
                ]
            })))
            .await;

        let admission = content
            .send_raw(&json!({
                "op": "admission",
                "cid": "bafkreihdwdcefgh4dqkjv67uzcmw7ojee6xedzdetojuzjevtenxquvyku",
                "publisher_did": "did:key:z6Mkpublisher",
                "estimated_content_bytes": 3,
                "availability_requirements": {
                    "max_storage_bytes_per_principal": 10
                }
            }))
            .await
            .unwrap();

        let exchange = &admission["data"]["admission"]["federated_quota_ledger_exchange"];
        assert_eq!(admission["status"], "ok");
        assert_eq!(admission["data"]["admission"]["accepted"], false);
        assert_eq!(admission["data"]["admission"]["status"], "rejected");
        assert!(admission["data"]["admission"]["reason"]
            .as_str()
            .unwrap()
            .contains("ledger exhausted"));
        assert_eq!(exchange["accepted"], false);
        assert_eq!(exchange["quorum"]["required"], 2);
        assert_eq!(exchange["quorum"]["accepted"], 1);
        assert_eq!(exchange["quorum"]["rejected"], 1);
        assert_eq!(exchange["signed_receipt"]["verified"], true);
        assert_eq!(
            admission["data"]["admission"]["quota"]["federated_quota_ledger_policy"]["status"],
            "federated_quota_ledger_rejected"
        );

        let accepted_request = accepted_handle.join().unwrap();
        let rejected_request = rejected_handle.join().unwrap();
        assert!(accepted_request.contains(CONTENT_FEDERATED_QUOTA_LEDGER_EXCHANGE_REQUEST_SCHEMA));
        assert!(rejected_request.contains(CONTENT_FEDERATED_QUOTA_LEDGER_EXCHANGE_REQUEST_SCHEMA));
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn content_admission_records_configured_federated_abuse_control_acceptance() {
        let receipt = signed_federated_abuse_control_exchange_receipt(true, None);
        let (url, handle) = spawn_federated_abuse_control_exchange_endpoint(json!({
            "accepted": true,
            "status": "accepted",
            "exchange_id": "abuse-control-exchange:test",
            "receipt_id": "abuse-control-receipt:accepted",
            "receipt": receipt,
        }));
        let (_data_dir, _registry, _ipfs, content) =
            registry_with_content_and_ipfs_with_abuse_control_exchange_config(Some(json!({
                "url": url,
                "authorization": "Bearer abuse-test",
                "timeout_secs": 5,
            })))
            .await;

        let admission = content
            .send_raw(&json!({
                "op": "admission",
                "cid": "bafkreihdwdcefgh4dqkjv67uzcmw7ojee6xedzdetojuzjevtenxquvyku",
                "publisher_did": "did:key:z6Mkpublisher",
                "estimated_content_bytes": 3,
                "availability_requirements": {
                    "max_storage_bytes_per_principal": 10
                }
            }))
            .await
            .unwrap();

        assert_eq!(admission["status"], "ok");
        assert_eq!(admission["data"]["admission"]["accepted"], true);
        assert_eq!(
            admission["data"]["admission"]["federated_abuse_control_exchange"]["schema"],
            CONTENT_FEDERATED_ABUSE_CONTROL_EXCHANGE_RECEIPT_SCHEMA
        );
        assert_eq!(
            admission["data"]["admission"]["federated_abuse_control_exchange"]["signed_receipt"]
                ["verified"],
            true
        );
        assert_eq!(
            admission["data"]["admission"]["federated_abuse_control_exchange"]["signed_receipt"]
                ["abuse_ledger_id"],
            "abuse-ledger:test"
        );
        let signer_did = admission["data"]["receipt"]["signer_did"]
            .as_str()
            .unwrap()
            .to_string();
        let signed_receipt = serde_json::to_vec(&admission["data"]["receipt"]).unwrap();
        crate::crypto::verify_signed_json_envelope_against_dids(
            &signed_receipt,
            CONTENT_ADMISSION_DOMAIN,
            &[signer_did],
        )
        .unwrap();
        assert_eq!(
            admission["data"]["receipt"]["payload"],
            admission["data"]["admission"]
        );

        let status = content
            .send_raw(&json!({
                "op": "status",
            }))
            .await
            .unwrap();
        assert_eq!(
            status["data"]["network_abuse_policy"]["status"],
            "configured_federated_abuse_control_exchange"
        );
        assert_eq!(
            status["data"]["network_abuse_policy"]["network_federation"]["configured"],
            true
        );
        assert_eq!(
            status["data"]["network_abuse_policy"]["network_federation"]["exchange_client"]
                ["authorization_configured"],
            true
        );
        assert!(!status.to_string().contains("abuse-test"));

        let request = handle.join().unwrap();
        assert!(request.starts_with("POST /abuse/exchange HTTP/1.1"));
        assert!(request
            .lines()
            .any(|line| line.eq_ignore_ascii_case("authorization: Bearer abuse-test")));
        assert!(request.contains(CONTENT_FEDERATED_ABUSE_CONTROL_EXCHANGE_REQUEST_SCHEMA));
        let body = request.split("\r\n\r\n").nth(1).unwrap_or("");
        assert!(!body.contains("abuse-test"));
        let signed_request: Value = serde_json::from_str(body).unwrap();
        assert_eq!(
            signed_request["payload"]["schema"],
            CONTENT_FEDERATED_ABUSE_CONTROL_EXCHANGE_REQUEST_SCHEMA
        );
        assert_eq!(
            signed_request["payload"]["authority"]["credential_exposed"],
            false
        );
        assert_eq!(
            signed_request["payload"]["authority"]["raw_peer_authority"],
            false
        );
        let request_signer = signed_request["signer_did"].as_str().unwrap().to_string();
        let signed_request_bytes = serde_json::to_vec(&signed_request).unwrap();
        crate::crypto::verify_signed_json_envelope_against_dids(
            &signed_request_bytes,
            CONTENT_FEDERATED_ABUSE_CONTROL_EXCHANGE_REQUEST_DOMAIN,
            &[request_signer],
        )
        .unwrap();
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn content_admission_accepts_configured_federated_abuse_control_quorum() {
        let receipt_a = signed_federated_abuse_control_exchange_receipt(true, None);
        let (url_a, handle_a) = spawn_federated_abuse_control_exchange_endpoint(json!({
            "accepted": true,
            "status": "accepted",
            "exchange_id": "abuse-control-exchange:a",
            "receipt_id": "abuse-control-receipt:a",
            "receipt": receipt_a,
        }));
        let receipt_b = signed_federated_abuse_control_exchange_receipt(true, None);
        let (url_b, handle_b) = spawn_federated_abuse_control_exchange_endpoint(json!({
            "accepted": true,
            "status": "accepted",
            "exchange_id": "abuse-control-exchange:b",
            "receipt_id": "abuse-control-receipt:b",
            "receipt": receipt_b,
        }));
        let (_data_dir, _registry, _ipfs, content) =
            registry_with_content_and_ipfs_with_abuse_control_exchange_config(Some(json!({
                "quorum": 2,
                "endpoints": [
                    {
                        "id": "abuse-a",
                        "url": url_a,
                        "authorization": "Bearer abuse-secret-a",
                        "timeout_secs": 5
                    },
                    {
                        "id": "abuse-b",
                        "url": url_b,
                        "authorization": "Bearer abuse-secret-b",
                        "timeout_secs": 5
                    }
                ]
            })))
            .await;

        let admission = content
            .send_raw(&json!({
                "op": "admission",
                "cid": "bafkreihdwdcefgh4dqkjv67uzcmw7ojee6xedzdetojuzjevtenxquvyku",
                "publisher_did": "did:key:z6Mkpublisher",
                "estimated_content_bytes": 3,
                "availability_requirements": {
                    "max_storage_bytes_per_principal": 10
                }
            }))
            .await
            .unwrap();

        let exchange = &admission["data"]["admission"]["federated_abuse_control_exchange"];
        assert_eq!(admission["status"], "ok");
        assert_eq!(admission["data"]["admission"]["accepted"], true);
        assert_eq!(exchange["accepted"], true);
        assert_eq!(exchange["quorum"]["required"], 2);
        assert_eq!(exchange["quorum"]["endpoint_count"], 2);
        assert_eq!(exchange["quorum"]["accepted"], 2);
        assert_eq!(exchange["signed_receipt"]["verified"], true);
        assert_eq!(exchange["exchange"]["multi_endpoint"], true);
        assert_eq!(exchange["exchange"]["endpoint_count"], 2);

        let status = content
            .send_raw(&json!({
                "op": "status",
            }))
            .await
            .unwrap();
        assert_eq!(
            status["data"]["network_abuse_policy"]["network_federation"]["exchange_client"]
                ["endpoint_count"],
            2
        );
        assert_eq!(
            status["data"]["network_abuse_policy"]["network_federation"]["exchange_client"]
                ["quorum_required"],
            2
        );
        assert!(!status.to_string().contains("abuse-secret-a"));
        assert!(!status.to_string().contains("abuse-secret-b"));

        let request_a = handle_a.join().unwrap();
        let request_b = handle_b.join().unwrap();
        assert!(request_a
            .lines()
            .any(|line| line.eq_ignore_ascii_case("authorization: Bearer abuse-secret-a")));
        assert!(request_b
            .lines()
            .any(|line| line.eq_ignore_ascii_case("authorization: Bearer abuse-secret-b")));
        assert!(!request_a
            .split("\r\n\r\n")
            .nth(1)
            .unwrap_or("")
            .contains("abuse-secret-a"));
        assert!(!request_b
            .split("\r\n\r\n")
            .nth(1)
            .unwrap_or("")
            .contains("abuse-secret-b"));
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn content_admission_rejects_when_configured_federated_abuse_control_rejects() {
        let receipt = signed_federated_abuse_control_exchange_receipt(
            false,
            Some("abuse threshold exceeded"),
        );
        let (url, handle) = spawn_federated_abuse_control_exchange_endpoint(json!({
            "accepted": false,
            "status": "rejected",
            "reason": "abuse threshold exceeded",
            "receipt": receipt,
        }));
        let (_data_dir, _registry, _ipfs, content) =
            registry_with_content_and_ipfs_with_abuse_control_exchange_config(Some(json!({
                "url": url,
                "authorization": "Bearer abuse-test",
                "timeout_secs": 5,
            })))
            .await;

        let admission = content
            .send_raw(&json!({
                "op": "admission",
                "cid": "bafkreihdwdcefgh4dqkjv67uzcmw7ojee6xedzdetojuzjevtenxquvyku",
                "publisher_did": "did:key:z6Mkpublisher",
                "estimated_content_bytes": 3,
                "availability_requirements": {
                    "max_storage_bytes_per_principal": 10
                }
            }))
            .await
            .unwrap();

        assert_eq!(admission["status"], "ok");
        assert_eq!(admission["data"]["admission"]["accepted"], false);
        assert_eq!(admission["data"]["admission"]["status"], "rejected");
        assert!(admission["data"]["admission"]["reason"]
            .as_str()
            .unwrap()
            .contains("abuse threshold exceeded"));
        assert_eq!(
            admission["data"]["admission"]["federated_abuse_control_exchange"]["status"],
            "rejected"
        );
        assert_eq!(
            admission["data"]["admission"]["federated_abuse_control_exchange"]["signed_receipt"]
                ["verified"],
            true
        );
        assert_eq!(
            admission["data"]["receipt"]["payload"],
            admission["data"]["admission"]
        );

        let request = handle.join().unwrap();
        assert!(request.contains(CONTENT_FEDERATED_ABUSE_CONTROL_EXCHANGE_REQUEST_SCHEMA));
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn content_admission_rejects_configured_federated_abuse_control_quorum_failure() {
        let accepted_receipt = signed_federated_abuse_control_exchange_receipt(true, None);
        let (accepted_url, accepted_handle) =
            spawn_federated_abuse_control_exchange_endpoint(json!({
                "accepted": true,
                "status": "accepted",
                "receipt": accepted_receipt,
            }));
        let rejected_receipt = signed_federated_abuse_control_exchange_receipt(
            false,
            Some("abuse threshold exceeded"),
        );
        let (rejected_url, rejected_handle) =
            spawn_federated_abuse_control_exchange_endpoint(json!({
                "accepted": false,
                "status": "rejected",
                "reason": "abuse threshold exceeded",
                "receipt": rejected_receipt,
            }));
        let (_data_dir, _registry, _ipfs, content) =
            registry_with_content_and_ipfs_with_abuse_control_exchange_config(Some(json!({
                "quorum": 2,
                "endpoints": [
                    {"id": "abuse-a", "url": accepted_url, "timeout_secs": 5},
                    {"id": "abuse-b", "url": rejected_url, "timeout_secs": 5}
                ]
            })))
            .await;

        let admission = content
            .send_raw(&json!({
                "op": "admission",
                "cid": "bafkreihdwdcefgh4dqkjv67uzcmw7ojee6xedzdetojuzjevtenxquvyku",
                "publisher_did": "did:key:z6Mkpublisher",
                "estimated_content_bytes": 3,
                "availability_requirements": {
                    "max_storage_bytes_per_principal": 10
                }
            }))
            .await
            .unwrap();

        let exchange = &admission["data"]["admission"]["federated_abuse_control_exchange"];
        assert_eq!(admission["status"], "ok");
        assert_eq!(admission["data"]["admission"]["accepted"], false);
        assert_eq!(admission["data"]["admission"]["status"], "rejected");
        assert!(admission["data"]["admission"]["reason"]
            .as_str()
            .unwrap()
            .contains("abuse threshold exceeded"));
        assert_eq!(exchange["accepted"], false);
        assert_eq!(exchange["quorum"]["required"], 2);
        assert_eq!(exchange["quorum"]["accepted"], 1);
        assert_eq!(exchange["quorum"]["rejected"], 1);
        assert_eq!(exchange["signed_receipt"]["verified"], true);

        let accepted_request = accepted_handle.join().unwrap();
        let rejected_request = rejected_handle.join().unwrap();
        assert!(accepted_request.contains(CONTENT_FEDERATED_ABUSE_CONTROL_EXCHANGE_REQUEST_SCHEMA));
        assert!(rejected_request.contains(CONTENT_FEDERATED_ABUSE_CONTROL_EXCHANGE_REQUEST_SCHEMA));
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn content_admission_records_configured_storage_market_acceptance() {
        let (url, handle) = spawn_storage_market_admission_endpoint(json!({
            "accepted": true,
            "status": "accepted",
            "market_id": "market:test",
            "offer_id": "offer:123",
            "receipt": {
                "schema": "elastos.test.storage-market.offer/v1",
                "offer_id": "offer:123"
            }
        }));
        let (_data_dir, _registry, _ipfs, content) = registry_with_content_and_ipfs_with_configs(
            None,
            Some(json!({
                "url": url,
                "authorization": "Bearer market-test",
                "timeout_secs": 5,
            })),
            None,
            None,
        )
        .await;

        let admission = content
            .send_raw(&json!({
                "op": "admission",
                "cid": "bafkreihdwdcefgh4dqkjv67uzcmw7ojee6xedzdetojuzjevtenxquvyku",
                "publisher_did": "did:key:z6Mkpublisher",
                "estimated_content_bytes": 3,
                "availability_requirements": {
                    "max_storage_bytes_per_principal": 10
                }
            }))
            .await
            .unwrap();

        assert_eq!(admission["status"], "ok");
        assert_eq!(admission["data"]["admission"]["accepted"], true);
        assert_eq!(
            admission["data"]["admission"]["storage_market_admission"]["schema"],
            CONTENT_STORAGE_MARKET_ADMISSION_DECISION_SCHEMA
        );
        assert_eq!(
            admission["data"]["admission"]["storage_market_admission"]["accepted"],
            true
        );
        assert_eq!(
            admission["data"]["admission"]["storage_market_admission"]["offer_id"],
            "offer:123"
        );
        assert_eq!(
            admission["data"]["admission"]["storage_market_admission"]["client"]
                ["credential_exposed"],
            false
        );
        let signer_did = admission["data"]["receipt"]["signer_did"]
            .as_str()
            .unwrap()
            .to_string();
        let signed_receipt = serde_json::to_vec(&admission["data"]["receipt"]).unwrap();
        crate::crypto::verify_signed_json_envelope_against_dids(
            &signed_receipt,
            CONTENT_ADMISSION_DOMAIN,
            &[signer_did],
        )
        .unwrap();
        assert_eq!(
            admission["data"]["receipt"]["payload"],
            admission["data"]["admission"]
        );

        let status = content
            .send_raw(&json!({
                "op": "status",
            }))
            .await
            .unwrap();
        assert_eq!(
            status["data"]["storage_market_admission_policy"]["production_market"]["configured"],
            true
        );
        assert_eq!(
            status["data"]["storage_market_admission_policy"]["external_admission_client"]
                ["authorization_configured"],
            true
        );
        assert!(!status.to_string().contains("market-test"));

        let request = handle.join().unwrap();
        assert!(request.contains(CONTENT_STORAGE_MARKET_ADMISSION_REQUEST_SCHEMA));
        assert!(request
            .lines()
            .any(|line| line.eq_ignore_ascii_case("authorization: Bearer market-test")));
        assert!(!request
            .split("\r\n\r\n")
            .nth(1)
            .unwrap_or("")
            .contains("market-test"));
    }

    #[tokio::test]
    async fn content_storage_market_admission_accepts_endpoint_quorum() {
        let (url_a, handle_a) = spawn_storage_market_admission_endpoint(json!({
            "accepted": true,
            "status": "accepted",
            "market_id": "market:a",
            "offer_id": "offer:a",
            "receipt": {
                "schema": "elastos.test.storage-market.offer/v1",
                "offer_id": "offer:a"
            }
        }));
        let (url_b, handle_b) = spawn_storage_market_admission_endpoint(json!({
            "accepted": true,
            "status": "accepted",
            "market_id": "market:b",
            "offer_id": "offer:b",
            "receipt": {
                "schema": "elastos.test.storage-market.offer/v1",
                "offer_id": "offer:b"
            }
        }));
        let client = ContentStorageMarketAdmissionClient::from_config(json!({
            "quorum": 2,
            "endpoints": [
                {
                    "id": "market-a",
                    "url": url_a,
                    "authorization": "Bearer market-secret-a",
                    "timeout_secs": 5
                },
                {
                    "id": "market-b",
                    "url": url_b,
                    "authorization": "Bearer market-secret-b",
                    "timeout_secs": 5
                }
            ]
        }))
        .unwrap();

        let decision = client
            .decide(&json!({
                "schema": CONTENT_STORAGE_MARKET_ADMISSION_REQUEST_SCHEMA,
                "cid": TEST_CID,
                "estimated_content_bytes": 22,
            }))
            .await
            .unwrap();

        assert_eq!(
            decision["schema"],
            CONTENT_STORAGE_MARKET_ADMISSION_DECISION_SCHEMA
        );
        assert_eq!(decision["accepted"], true);
        assert_eq!(decision["status"], "accepted");
        assert_eq!(decision["offer_id"], "offer:a");
        assert_eq!(decision["quorum"]["required"], 2);
        assert_eq!(decision["quorum"]["endpoint_count"], 2);
        assert_eq!(decision["quorum"]["accepted"], 2);
        assert_eq!(decision["client"]["multi_endpoint"], true);
        assert_eq!(decision["client"]["endpoint_count"], 2);
        assert!(!decision.to_string().contains("market-secret-a"));
        assert!(!decision.to_string().contains("market-secret-b"));

        let request_a = handle_a.join().unwrap();
        let request_b = handle_b.join().unwrap();
        assert!(request_a
            .lines()
            .any(|line| line.eq_ignore_ascii_case("authorization: Bearer market-secret-a")));
        assert!(request_b
            .lines()
            .any(|line| line.eq_ignore_ascii_case("authorization: Bearer market-secret-b")));
        assert!(request_a.contains(CONTENT_STORAGE_MARKET_ADMISSION_REQUEST_SCHEMA));
        assert!(request_b.contains(CONTENT_STORAGE_MARKET_ADMISSION_REQUEST_SCHEMA));
        assert!(!request_a
            .split("\r\n\r\n")
            .nth(1)
            .unwrap_or("")
            .contains("market-secret-a"));
        assert!(!request_b
            .split("\r\n\r\n")
            .nth(1)
            .unwrap_or("")
            .contains("market-secret-b"));
    }

    #[tokio::test]
    async fn content_storage_market_admission_rejects_endpoint_quorum_failure() {
        let (accepted_url, accepted_handle) = spawn_storage_market_admission_endpoint(json!({
            "accepted": true,
            "status": "accepted",
            "market_id": "market:a",
            "offer_id": "offer:a",
        }));
        let (rejected_url, rejected_handle) = spawn_storage_market_admission_endpoint(json!({
            "accepted": false,
            "status": "rejected",
            "reason": "market capacity exhausted",
        }));
        let client = ContentStorageMarketAdmissionClient::from_config(json!({
            "quorum": 2,
            "endpoints": [
                {"id": "market-a", "url": accepted_url, "timeout_secs": 5},
                {"id": "market-b", "url": rejected_url, "timeout_secs": 5}
            ]
        }))
        .unwrap();

        let decision = client
            .decide(&json!({
                "schema": CONTENT_STORAGE_MARKET_ADMISSION_REQUEST_SCHEMA,
                "cid": TEST_CID,
                "estimated_content_bytes": 22,
            }))
            .await
            .unwrap();

        assert_eq!(decision["accepted"], false);
        assert_eq!(decision["status"], "rejected");
        assert_eq!(decision["quorum"]["required"], 2);
        assert_eq!(decision["quorum"]["accepted"], 1);
        assert_eq!(decision["quorum"]["rejected"], 1);
        assert!(decision["reason"]
            .as_str()
            .unwrap()
            .contains("market capacity exhausted"));

        let accepted_request = accepted_handle.join().unwrap();
        let rejected_request = rejected_handle.join().unwrap();
        assert!(accepted_request.contains(CONTENT_STORAGE_MARKET_ADMISSION_REQUEST_SCHEMA));
        assert!(rejected_request.contains(CONTENT_STORAGE_MARKET_ADMISSION_REQUEST_SCHEMA));
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn content_admission_rejects_when_configured_storage_market_rejects() {
        let (url, handle) = spawn_storage_market_admission_endpoint(json!({
            "accepted": false,
            "status": "rejected",
            "reason": "capacity exhausted"
        }));
        let (_data_dir, _registry, _ipfs, content) = registry_with_content_and_ipfs_with_configs(
            None,
            Some(json!({
                "url": url,
                "authorization": "Bearer market-test",
                "timeout_secs": 5,
            })),
            None,
            None,
        )
        .await;

        let admission = content
            .send_raw(&json!({
                "op": "admission",
                "cid": "bafkreihdwdcefgh4dqkjv67uzcmw7ojee6xedzdetojuzjevtenxquvyku",
                "publisher_did": "did:key:z6Mkpublisher",
                "estimated_content_bytes": 3,
                "availability_requirements": {
                    "max_storage_bytes_per_principal": 10
                }
            }))
            .await
            .unwrap();

        assert_eq!(admission["status"], "ok");
        assert_eq!(admission["data"]["admission"]["accepted"], false);
        assert_eq!(admission["data"]["admission"]["status"], "rejected");
        assert!(admission["data"]["admission"]["reason"]
            .as_str()
            .unwrap()
            .contains("capacity exhausted"));
        assert_eq!(
            admission["data"]["admission"]["storage_market_admission"]["status"],
            "rejected"
        );
        assert_eq!(
            admission["data"]["receipt"]["payload"],
            admission["data"]["admission"]
        );

        let request = handle.join().unwrap();
        assert!(request.contains(CONTENT_STORAGE_MARKET_ADMISSION_REQUEST_SCHEMA));
    }
}
