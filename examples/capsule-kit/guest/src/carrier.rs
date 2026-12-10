//! Guest-side Carrier seam; Runtime owns authority and routing.
use crate::v2::{BusError, Transport};

pub const MAX_TARGET_DID_BYTES: usize = 4096;
pub const MAX_PAYLOAD_BYTES: usize = 64 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CarrierRequest {
    target_did: String,
    payload: Vec<u8>,
}

impl CarrierRequest {
    pub fn new(target_did: &str, payload: &[u8]) -> Result<Self, BusError> {
        let parts = target_did
            .strip_prefix("did:")
            .and_then(|s| s.split_once(':'));
        let valid = parts.is_some_and(|(method, id)| {
            !method.is_empty()
                && method
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
                && !id.is_empty()
        });
        if !valid
            || target_did.len() > MAX_TARGET_DID_BYTES
            || !target_did
                .bytes()
                .all(|b| b.is_ascii_graphic() && !b"?#/\\".contains(&b))
        {
            return Err(BusError::Invalid(
                "target must be a bounded DID without a URL or fragment".into(),
            ));
        }
        if payload.len() > MAX_PAYLOAD_BYTES {
            return Err(BusError::Invalid(
                "carrier request payload exceeds the byte limit".into(),
            ));
        }
        Ok(Self {
            target_did: target_did.into(),
            payload: payload.to_vec(),
        })
    }

    pub fn target_did(&self) -> &str {
        &self.target_did
    }

    pub fn payload(&self) -> &[u8] {
        &self.payload
    }
}

/// Opaque response bytes; peer transport supplies no message-author claim.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CarrierReply {
    pub payload: Vec<u8>,
}

#[derive(Default)]
pub struct CurrentRuntimeCarrier;

impl Transport for CurrentRuntimeCarrier {
    type Request = CarrierRequest;
    type Response = CarrierReply;
    async fn call(&mut self, _: CarrierRequest) -> Result<CarrierReply, BusError> {
        Err(BusError::Unavailable(
            "carrier dispatch is not available on the current Runtime bus contract".into(),
        ))
    }
}

pub struct CarrierClient<T = CurrentRuntimeCarrier> {
    transport: T,
}

impl CarrierClient<CurrentRuntimeCarrier> {
    pub fn current_runtime() -> Self {
        Self::with_transport(CurrentRuntimeCarrier)
    }
}

impl<T: Transport<Request = CarrierRequest, Response = CarrierReply>> CarrierClient<T> {
    /// Supply an adapter only after its Runtime contract is approved.
    pub fn with_transport(transport: T) -> Self {
        Self { transport }
    }

    pub async fn send(
        &mut self,
        target_did: &str,
        payload: &[u8],
    ) -> Result<CarrierReply, BusError> {
        let request = CarrierRequest::new(target_did, payload)?;
        let reply = self.transport.call(request).await?;
        if reply.payload.len() > MAX_PAYLOAD_BYTES {
            return Err(BusError::Invalid(
                "carrier reply payload exceeds the byte limit".into(),
            ));
        }
        Ok(reply)
    }
}
