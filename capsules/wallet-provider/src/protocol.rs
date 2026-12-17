use super::*;

fn deserialize_required_option<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(deserializer)
}

// The contract embeds opaque recovery keys in both single and batch messages.
// Own the JSON until it is wiped or moved to the next guarded representation.
#[derive(Clone, Serialize, Deserialize, PartialEq)]
#[serde(transparent)]
pub(super) struct WalletJson(pub(super) Value);

impl std::fmt::Debug for WalletJson {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("WalletJson(<redacted>)")
    }
}

impl std::ops::Deref for WalletJson {
    type Target = Value;
    fn deref(&self) -> &Value {
        &self.0
    }
}

impl Zeroize for WalletJson {
    fn zeroize(&mut self) {
        wipe_recovery_keys(&mut self.0);
    }
}

// Observe the wipe before the allocation is freed, without retaining key bytes.
#[cfg(test)]
thread_local! {
    pub(super) static WIPED_KEYS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

pub(super) fn wipe_recovery_keys(value: &mut Value) {
    match value {
        Value::Object(fields) => {
            if let Some(Value::String(key)) = fields.get_mut("private_key_hex") {
                key.zeroize();
                #[cfg(test)]
                if key.is_empty() {
                    WIPED_KEYS.set(WIPED_KEYS.get() + 1);
                }
            }
            fields.values_mut().for_each(wipe_recovery_keys);
        }
        Value::Array(items) => items.iter_mut().for_each(wipe_recovery_keys),
        _ => {}
    }
}

pub(super) struct RecoverySet(pub(super) ManagedRecoverySetV1);

impl Drop for RecoverySet {
    fn drop(&mut self) {
        wipe_set(&mut self.0);
    }
}

fn wipe_set(set: &mut ManagedRecoverySetV1) {
    for entry in &mut set.keys {
        wipe_recovery_keys(&mut entry.recovery_key);
    }
}

pub(super) struct ContractRequest(pub(super) WalletProviderRequestV2);

impl Drop for ContractRequest {
    fn drop(&mut self) {
        match &mut self.0.operation {
            WalletProviderOperationV2::ImportManagedRecoveryKey { recovery_key, .. } => {
                wipe_recovery_keys(recovery_key)
            }
            WalletProviderOperationV2::ImportManagedRecoverySet { recovery_set } => {
                wipe_set(recovery_set)
            }
            _ => {}
        }
    }
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Request {
    Init {
        #[serde(default)]
        config: Value,
    },
    Unlock {
        storage_key_hex: Zeroizing<String>,
    },
    Lock,
    Status,
    WalletContract {
        request: Zeroizing<WalletJson>,
        #[serde(rename = "_runtime_invocation")]
        runtime_invocation: Box<RuntimeInvocationEnvelope>,
    },
    Shutdown,
}

// The request may contain storage or recovery keys, including on error paths.
impl std::fmt::Debug for Request {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Request(<redacted>)")
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RuntimeInvocationEnvelope {
    schema: String,
    source: String,
    target: String,
    op: String,
    capability: String,
    transport: String,
    #[serde(deserialize_with = "deserialize_required_option")]
    carrier: Option<Value>,
    transfer: String,
    #[serde(deserialize_with = "deserialize_required_option")]
    range: Option<Value>,
    #[serde(deserialize_with = "deserialize_required_option")]
    progress: Option<Value>,
    abi: RuntimeInvocationAbi,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RuntimeInvocationAbi {
    schema: String,
    transfer: String,
    transport: String,
    range_supported: bool,
    progress_supported: bool,
    progress_mode: String,
    transport_native_stream: bool,
    backpressure: String,
    cancel_supported: bool,
}

impl RuntimeInvocationEnvelope {
    pub(super) fn validate_wallet_contract(&self) -> Result<(), String> {
        let exact = [
            (
                "schema",
                self.schema.as_str(),
                "elastos.provider.invocation/v1",
            ),
            ("source", self.source.as_str(), "runtime"),
            ("target", self.target.as_str(), "wallet"),
            ("op", self.op.as_str(), WALLET_BUS_OPERATION),
            (
                "capability",
                self.capability.as_str(),
                "provider:runtime->wallet:wallet_contract",
            ),
            (
                "transport",
                self.transport.as_str(),
                "runtime-local-provider-plane",
            ),
            ("transfer", self.transfer.as_str(), "json"),
        ];
        for (field, actual, expected) in exact {
            if actual != expected {
                return Err(format!(
                    "Wallet contract requires {field}={expected}, received {actual}"
                ));
            }
        }
        if self.carrier.is_some() || self.range.is_some() || self.progress.is_some() {
            return Err(
                "Wallet contract forbids Carrier, range, and progress invocation metadata"
                    .to_string(),
            );
        }
        let abi = &self.abi;
        if abi.schema != "elastos.provider.transfer-abi/v1"
            || abi.transfer != "json"
            || abi.transport != "runtime-local-provider-plane"
            || abi.range_supported
            || abi.progress_supported
            || abi.progress_mode != "none"
            || abi.transport_native_stream
            || abi.backpressure != "not_applicable"
            || abi.cancel_supported
        {
            return Err("Wallet contract requires the exact Runtime-local JSON ABI".to_string());
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Response {
    Ok {
        #[serde(skip_serializing_if = "Option::is_none")]
        data: Option<Zeroizing<WalletJson>>,
    },
    Error {
        code: String,
        message: String,
    },
}

impl Response {
    pub(super) fn ok(data: Value) -> Self {
        Self::Ok {
            data: Some(Zeroizing::new(WalletJson(data))),
        }
    }

    pub(super) fn empty_ok() -> Self {
        Self::Ok { data: None }
    }

    pub(super) fn error(code: &str, message: impl Into<String>) -> Self {
        Self::Error {
            code: code.to_string(),
            message: message.into(),
        }
    }

    pub(super) fn is_ok(&self) -> bool {
        matches!(self, Self::Ok { .. })
    }
}
