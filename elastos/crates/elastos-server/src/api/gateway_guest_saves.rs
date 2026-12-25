//! On a Home that its operator runs for visitors, a guest's web apps can read
//! but not save. What they save would stay after the guest signs out.
//!
//! A route added later is refused for guests until it is listed here.
use super::{gateway_home_token::signed_principals, GatewayState, HomeLaunchTokenContext};
use crate::collaboration_product::CollaborationChatProductPort;
use crate::resource_bridge::BridgePrincipal;
use axum::{
    extract::{MatchedPath, Request, State},
    http::StatusCode,
    middleware::Next,
    response::{IntoResponse, Response},
    Json,
};
use std::path::PathBuf;

pub(super) const REFUSED: &str = "Guests cannot save on this Home.";
/// Provider operations share one route, so the operation decides.
const PROVIDER: &str = "/api/provider/:scheme/:op";

/// Routes a guest may call although they are not plain reads.
const OPEN_TO_GUESTS: &[&str] = &[
    // Sign up, sign in, sign out and leave. These keep the account and session
    // records that SECURITY.md lists, and no files.
    "/api/auth/btc/challenge",
    "/api/auth/btc/verify",
    "/api/auth/evm/challenge",
    "/api/auth/evm/verify",
    "/api/auth/owner-recovery/begin",
    "/api/auth/owner-recovery/complete",
    "/api/auth/passkey/authenticate/begin",
    "/api/auth/passkey/authenticate/cancel",
    "/api/auth/passkey/authenticate/complete",
    "/api/auth/passkey/register/begin",
    "/api/auth/passkey/register/complete",
    "/api/auth/passkeys/:proof_binding_id/revoke",
    "/api/auth/sessions/:session_id/revoke",
    "/api/auth/sessions/refresh",
    "/api/auth/sessions/sign-out",
    "/api/auth/wallet/cancel",
    "/api/auth/wallet/signin/begin",
    "/api/auth/wallet/signin/complete",
    "/api/auth/wallet/signin/select",
    // Open an app. The Runtime puts a Component app's files in guest storage.
    "/api/apps/home/external-link",
    "/api/apps/home/launch",
    "/api/apps/home/launch/open",
    "/api/apps/home/runtime/ensure",
    "/api/home/launch/content",
    // Use an open Component app.
    "/api/apps/home/frame/change",
    "/api/apps/home/frame/press",
    "/api/apps/home/frame/submit",
    "/api/apps/home/press",
    // Draws a code and keeps nothing.
    "/api/wallet/qr",
];

pub(super) async fn refuse_guest_saves(
    State(data_dir): State<PathBuf>,
    request: Request,
    next: Next,
) -> Response {
    // The cheap checks come first. Only the last one reads the sign-in file.
    if !request.method().is_safe()
        && crate::host_trust::hosts_visitors(&data_dir)
        && !open_to_guests(&request)
        && signed_principals(&data_dir, request.headers())
            .iter()
            .any(|id| is_visitor(&data_dir, id))
    {
        let body = serde_json::json!({
            "status": "error", "code": "guest_save_refused", "error": REFUSED, "message": REFUSED,
        });
        return (StatusCode::FORBIDDEN, Json(body)).into_response();
    }
    next.run(request).await
}

/// Somebody Home cannot look up counts as a visitor.
pub(super) fn is_visitor(data_dir: &std::path::Path, id: &str) -> bool {
    BridgePrincipal::visitor_id(data_dir, id).unwrap_or(true)
}

impl GatewayState {
    /// Whether Home may record what this person has read. Not for a visitor.
    pub(super) fn keeps_reads(&self, context: &HomeLaunchTokenContext) -> bool {
        !is_visitor(&self.data_dir, context.principal_id())
    }

    /// Community chat for a read. Asking it what is unread stores a record of
    /// the reader, so a visitor gets none.
    pub(super) fn community_reads(
        &self,
        context: &HomeLaunchTokenContext,
    ) -> Option<&CollaborationChatProductPort> {
        let port = self.collaboration_chat_product_port.as_ref()?;
        self.keeps_reads(context).then_some(port)
    }
}

fn open_to_guests(request: &Request) -> bool {
    let Some(route) = request.extensions().get::<MatchedPath>() else {
        return false;
    };
    if route.as_str() == PROVIDER {
        let mut names = request.uri().path().rsplit('/');
        let (op, scheme) = (names.next(), names.next());
        return op.zip(scheme).is_some_and(|(op, scheme)| {
            crate::provider_resource::provider_operation_action(scheme, op)
                == Some(elastos_runtime::capability::Action::Read)
        });
    }
    OPEN_TO_GUESTS.contains(&route.as_str())
}

#[cfg(all(test, unix))]
#[path = "gateway_guest_saves/tests.rs"]
mod tests;
