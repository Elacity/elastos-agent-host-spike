//! On a Home that its operator runs for visitors, a guest's web apps can read
//! but not save. What they save would stay after the guest signs out.
//!
//! A route added later is refused for guests until it is listed here.
use super::{gateway_home_token::signed_principals, GatewayState, HomeLaunchTokenContext};
use crate::collaboration_product::CollaborationChatProductPort;
use crate::resource_bridge::BridgePrincipal;
use axum::{
    extract::{MatchedPath, Request, State},
    http::{HeaderMap, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
    Json,
};
use std::path::PathBuf;

pub(super) const REFUSED: &str = say!("server.guests_cannot_save_on_this_home");
/// A guest proves a passkey for this alone: removing an account needs one.
const LEAVE: &str = "auth.account.remove";
/// Provider operations share one route, so the operation decides.
pub(super) const PROVIDER: &str = "/api/provider/:scheme/:op";

/// The parts of an app's larger screen share one route too, so the part decides.
const SCREEN: &str = "/api/apps/:app/screen/:part";
/// What a guest does in an app and what they answer it. What the app saves for
/// them is refused where it saves, a yes in `gateway_screen`, and a file of
/// their device gets no copy here.
const SCREEN_PARTS: &[&str] = &["say", "answer"];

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
    // `begin` refuses a guest every operation but `LEAVE`.
    "/api/auth/passkey-step-up/begin",
    "/api/auth/passkey-step-up/cancel",
    "/api/auth/passkey-step-up/complete",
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
    "/api/auth/wallet/signin/phone",
    "/api/auth/wallet/signin/select",
    // Open an app. The Runtime puts a Component app's files in guest storage.
    "/api/apps/home/external-link",
    "/api/apps/home/launch",
    "/api/apps/home/launch/open",
    "/api/apps/home/runtime/ensure",
    "/api/home/launch/content",
    // Take back what they allowed an app. This only takes something away.
    "/api/apps/system/app-rights/withdraw",
    // Use an open Component app, or the desktop that shows it.
    "/api/apps/home/desk",
    "/api/apps/home/frame/change",
    "/api/apps/home/frame/press",
    "/api/apps/home/frame/shown",
    "/api/apps/home/frame/submit",
    "/api/apps/home/press",
    "/api/apps/home/screen-news",
    // The openings of apps in a browser tab. Home keeps them in memory only.
    "/api/apps/home/tab",
    "/api/apps/home/window-closed",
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
        && !open_to_guests(&request)
        && from_a_visitor(&data_dir, request.headers())
    {
        return refusal();
    }
    next.run(request).await
}

pub(super) fn refusal() -> Response {
    let body = serde_json::json!({
        "status": "error", "code": "guest_save_refused", "error": REFUSED, "message": REFUSED,
    });
    (StatusCode::FORBIDDEN, Json(body)).into_response()
}

/// A signed-in guest of a Home that is run for visitors.
pub(super) fn from_a_visitor(data_dir: &std::path::Path, headers: &HeaderMap) -> bool {
    crate::host_trust::hosts_visitors(data_dir)
        && signed_principals(data_dir, headers)
            .iter()
            .any(|id| is_visitor(data_dir, id))
}

/// The refusal for a visitor who asks to prove a passkey for anything but
/// removing their own account. Nothing else they may do needs one.
pub(super) fn refuse_step_up(
    data_dir: &std::path::Path,
    headers: &HeaderMap,
    operation: &str,
) -> Option<Response> {
    (operation != LEAVE && from_a_visitor(data_dir, headers)).then(refusal)
}

/// Somebody Home cannot look up counts as a visitor.
pub(super) fn is_visitor(data_dir: &std::path::Path, id: &str) -> bool {
    BridgePrincipal::visitor_id(data_dir, id).unwrap_or(true)
}

impl GatewayState {
    /// The refusal of everything that would stay after this visitor signs out,
    /// for one of Home's services that calls a page's functions itself.
    pub(super) fn why_nothing_is_kept(
        &self,
        context: &HomeLaunchTokenContext,
    ) -> Option<&'static str> {
        let visits =
            crate::host_trust::hosts_visitors(&self.data_dir) && !self.keeps_reads(context);
        visits.then_some(REFUSED)
    }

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
        return only_reads(request.uri().path());
    }
    if route.as_str() == SCREEN {
        let part = request.uri().path().rsplit('/').next();
        return part.is_some_and(|part| SCREEN_PARTS.contains(&part));
    }
    OPEN_TO_GUESTS.contains(&route.as_str())
}

/// Whether the provider operation that this path names changes nothing.
pub(super) fn only_reads(path: &str) -> bool {
    let mut names = path.rsplit('/');
    let (op, scheme) = (names.next(), names.next());
    op.zip(scheme).is_some_and(|(op, scheme)| {
        crate::provider_resource::provider_operation_action(scheme, op)
            == Some(elastos_runtime::capability::Action::Read)
    })
}

#[cfg(all(test, unix))]
#[path = "gateway_guest_saves/tests.rs"]
mod tests;
