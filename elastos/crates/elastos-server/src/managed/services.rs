//! Home names a choice. The admitted Runtime owns the session, contacts,
//! request records, provider registry and delivery channel.
use super::{AdmittedIdentity, Peer};
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum ServiceIntent {
    Request {
        offer_id: String,
        model: Option<(String, String)>,
    },
    CatalogRequest {
        offer_id: String,
    },
    CatalogResponse {
        peer_id: String,
        request_id: String,
    },
    Decision {
        request_id: String,
        approve: bool,
        revision: u64,
    },
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServiceCall {
    pub home: Peer,
    pub intent: ServiceIntent,
}

/// One action admitted by Runtime. Only ServiceCall comes from the wire.
/// The handoff supplies both peers and the authorized choice independently.
pub struct ServicePermit<'a> {
    pub runtime: Peer,
    pub home: Peer,
    pub identity: &'a AdmittedIdentity,
    pub root: &'a Path,
    pub collaboration: &'a crate::api::gateway::GatewayCollaborationContext,
    pub registry: &'a std::sync::Arc<elastos_runtime::provider::ProviderRegistry>,
    pub session_id: &'a str,
    pub grant_id: &'a str,
    pub expected: ServiceIntent,
}

pub(crate) struct ServiceMessage<'a>(
    pub &'a mut serde_json::Value,
    pub Option<&'a AdmittedIdentity>,
);

#[cfg(test)]
impl<'a> From<&'a mut serde_json::Value> for ServiceMessage<'a> {
    fn from(payload: &'a mut serde_json::Value) -> Self {
        Self(payload, None)
    }
}
