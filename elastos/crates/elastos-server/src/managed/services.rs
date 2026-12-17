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

/// The verified handoff owns the channel and session. Until integration
/// only the test fixture can supply this context.
pub struct ServiceHandoff<'a>(ServiceContext<'a>);

pub(crate) struct ServiceContext<'a> {
    pub(crate) runtime: Peer,
    pub(crate) home: Peer,
    pub(crate) identity: &'a AdmittedIdentity,
    pub(crate) root: &'a Path,
    pub(crate) collaboration: &'a crate::api::gateway::GatewayCollaborationContext,
    pub(crate) registry: &'a std::sync::Arc<elastos_runtime::provider::ProviderRegistry>,
    pub(crate) session_id: &'a str,
    pub(crate) grant_id: &'a str,
}

impl<'a> ServiceHandoff<'a> {
    pub fn permit(self, expected: ServiceIntent) -> ServicePermit<'a> {
        ServicePermit::new(self, expected)
    }

    #[cfg(all(test, unix))]
    pub(crate) fn fixture(context: ServiceContext<'a>) -> Self {
        Self(context)
    }
}

/// One action admitted by Runtime. Only ServiceCall comes from the wire.
pub struct ServicePermit<'a> {
    context: ServiceContext<'a>,
    expected: ServiceIntent,
}

impl<'a> ServicePermit<'a> {
    pub(crate) fn new(handoff: ServiceHandoff<'a>, expected: ServiceIntent) -> Self {
        Self {
            context: handoff.0,
            expected,
        }
    }

    pub(crate) fn admit(self, call: &ServiceCall) -> anyhow::Result<ServiceContext<'a>> {
        Peer::check_pair(self.context.runtime, self.context.home)?;
        anyhow::ensure!(
            call.home == self.context.home && call.intent == self.expected,
            "unexpected Services action"
        );
        Ok(self.context)
    }

    #[cfg(all(test, unix))]
    pub(crate) fn fixture_call(&self) -> ServiceCall {
        ServiceCall {
            home: self.context.home,
            intent: self.expected.clone(),
        }
    }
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
