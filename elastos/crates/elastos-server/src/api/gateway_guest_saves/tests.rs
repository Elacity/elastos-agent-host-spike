use super::*;
use crate::api::gateway::{
    gateway_router_with_api_url, issue_home_launch_token_for_auth_grant, GatewayState,
};
use crate::auth::RuntimePrincipalRole as Role;
use axum::{body::Body, http::Request as HttpRequest};
use elastos_runtime::auth::{AuthSessionGrantV1, ProofBinding};
use std::{collections::BTreeSet, path::Path, sync::Arc};
use tower::ServiceExt;

/// Every other route that can change something. A guest is refused on each.
/// A new route belongs here, or in `OPEN_TO_GUESTS` if it keeps nothing.
const REFUSED_TO_GUESTS: &[&str] = &[
    "POST /api/apps/:wallet_connector/wallet/approvals/:request_id/approve",
    "POST /api/apps/:wallet_connector/wallet/approvals/:request_id/complete",
    "PUT /api/apps/assistant/workspace",
    "PUT /api/apps/assistant/workspace-v2",
    "POST /api/apps/browser/internet",
    "POST /api/apps/browser/open",
    "POST /api/apps/browser/pages/:page_id/close",
    "POST /api/apps/browser/pages/:page_id/heartbeat",
    "POST /api/apps/browser/pages/:page_id/input",
    "POST /api/apps/browser/pages/:page_id/inspect",
    "POST /api/apps/browser/pages/:page_id/operator-requests",
    "DELETE /api/apps/browser/pages/:page_id/operator-requests/:id",
    "POST /api/apps/browser/pages/:page_id/operator-requests/:id",
    "POST /api/apps/browser/pages/:page_id/operator-requests/:id/detach",
    "POST /api/apps/browser/pages/:page_id/operator-requests/:id/inspect",
    "POST /api/apps/browser/pages/:page_id/webrtc",
    "POST /api/apps/browser/profile/reset",
    "POST /api/apps/browser/wallet/broadcast-transaction",
    "POST /api/apps/browser/wallet/read",
    "POST /api/apps/browser/wallet/request-accounts",
    "POST /api/apps/browser/wallet/request-signature",
    "POST /api/apps/browser/wallet/request-transaction",
    "POST /api/apps/chat-room/access-policy",
    "POST /api/apps/chat-room/attach-library",
    "POST /api/apps/chat-room/community-presence/request",
    "POST /api/apps/chat-room/contacts/profile-id",
    "POST /api/apps/chat-room/contacts/request",
    "POST /api/apps/chat-room/direct/conversations/:conversation_id/files",
    "POST /api/apps/chat-room/direct/conversations/:conversation_id/files/from-library",
    "POST /api/apps/chat-room/direct/conversations/:conversation_id/mark",
    "POST /api/apps/chat-room/direct/conversations/:conversation_id/send",
    "POST /api/apps/chat-room/direct/messages/send",
    "POST /api/apps/chat-room/direct/quiet-hours",
    "POST /api/apps/chat-room/find",
    "POST /api/apps/chat-room/guests/:session_id/kick",
    "POST /api/apps/chat-room/invites/acceptance",
    "POST /api/apps/chat-room/invites/claim",
    "POST /api/apps/chat-room/invites/create-link",
    "POST /api/apps/chat-room/invites/join",
    "POST /api/apps/chat-room/invites/revoke",
    "POST /api/apps/chat-room/members/invite",
    "POST /api/apps/chat-room/members/remove",
    "POST /api/apps/chat-room/objects/send",
    "POST /api/apps/chat-room/poll",
    "POST /api/apps/chat-room/presence",
    "POST /api/apps/chat-room/requests/:request_id/approve",
    "POST /api/apps/chat-room/requests/:request_id/deny",
    "POST /api/apps/chat-room/session/leave",
    "POST /api/apps/chat-room/session/start",
    "POST /api/apps/chat-room/upload/:upload_id/chunk",
    "POST /api/apps/chat-room/upload/:upload_id/finish",
    "POST /api/apps/chat-room/upload/start",
    "PUT /api/apps/home-agent/workspace",
    "POST /api/apps/home/active-shell",
    "POST /api/apps/home/appearance/preferences",
    "POST /api/apps/home/film",
    "POST /api/apps/home/frame/answer",
    "POST /api/apps/home/launch/resident",
    "POST /api/apps/home/search",
    "POST /api/apps/home/share-file/list",
    "POST /api/apps/home/share-file/look",
    "POST /api/apps/home/share-file/send",
    "POST /api/apps/home/share-file/stop",
    "POST /api/apps/home/shared-content/check",
    "POST /api/apps/home/shared-content/get",
    "POST /api/apps/home/state",
    "POST /api/apps/home/wallet-connector/approvals/:request_id/check",
    "POST /api/apps/home/wallet-connector/approvals/:request_id/complete",
    "POST /api/apps/home/wallet-connector/approvals/:request_id/confirm",
    "POST /api/apps/home/wallet-connector/approvals/:request_id/handoff",
    "POST /api/apps/home/wallet-connector/approvals/:request_id/review",
    "POST /api/apps/home/wallet-connector/bitcoin/link/challenge",
    "POST /api/apps/home/wallet-connector/bitcoin/link/verify",
    "POST /api/apps/home/wallet-connector/evm/link/challenge",
    "POST /api/apps/home/wallet-connector/evm/link/verify",
    "POST /api/apps/home/wallet-question",
    "POST /api/apps/home/wallet-question/answer",
    "POST /api/apps/inbox/actions",
    "POST /api/apps/library/photos/turn",
    "POST /api/apps/library/search",
    "POST /api/apps/marketplace/capsules/ask-publisher",
    "POST /api/apps/marketplace/capsules/buy",
    "POST /api/apps/marketplace/capsules/install",
    "POST /api/apps/marketplace/capsules/pass",
    "POST /api/apps/marketplace/capsules/remove",
    "POST /api/apps/marketplace/capsules/remove-service",
    "POST /api/apps/marketplace/capsules/remove-webspace",
    "POST /api/apps/marketplace/channel-access",
    "POST /api/apps/marketplace/copies",
    "POST /api/apps/marketplace/listing",
    "POST /api/apps/marketplace/paid-apps",
    "POST /api/apps/marketplace/passes/channels",
    "POST /api/apps/marketplace/passes/sell",
    "POST /api/apps/people/contacts/look",
    // New with 2.1. It writes down which payment took the place of another one: only for
    // Creator and Marketplace, and only for the payments of the person who asks.
    "POST /api/apps/protected-content/fee-replacement",
    "POST /api/apps/people/contacts/remove",
    "POST /api/apps/people/contacts/request",
    "POST /api/apps/people/discovery",
    "POST /api/apps/people/discovery/refresh",
    "POST /api/apps/people/discovery/requests",
    "POST /api/apps/people/profile",
    "POST /api/apps/system/access/guest-registration",
    "POST /api/apps/system/agents/activate",
    "POST /api/apps/system/agents/create",
    "POST /api/apps/system/agents/disable",
    "POST /api/apps/system/agents/document",
    "POST /api/apps/marketplace/web-access",
    "POST /api/apps/system/agents/enable",
    "POST /api/apps/system/agents/exchange-key",
    "POST /api/apps/system/agents/launch",
    "POST /api/apps/system/agents/rename",
    "POST /api/apps/system/agents/retire",
    "POST /api/apps/system/agents/screen",
    "POST /api/apps/system/agents/stop",
    "DELETE /api/apps/system/ai-provider",
    "POST /api/apps/system/ai-provider",
    "POST /api/apps/system/ai-provider/limit",
    "POST /api/apps/system/ai-provider/share",
    "DELETE /api/apps/system/ai-provider/staged",
    "POST /api/apps/system/ai-provider/validate",
    "DELETE /api/apps/system/appearance/background-image",
    "POST /api/apps/system/appearance/background-image",
    "POST /api/apps/system/appearance/background-overlay",
    "POST /api/apps/system/appearance/preferences",
    "POST /api/apps/system/approval-lens/revoke",
    "POST /api/apps/system/community",
    "POST /api/apps/system/community/presence",
    "POST /api/apps/system/connection",
    "POST /api/apps/system/connection/addresses",
    "POST /api/apps/system/connection/addresses/forget",
    "POST /api/apps/system/connection/remove",
    "POST /api/apps/system/connections",
    "POST /api/apps/system/move/:step",
    "POST /api/apps/system/number",
    "POST /api/apps/system/rights/allow",
    "POST /api/apps/services/offers",
    "POST /api/apps/system/rights/lasts",
    "POST /api/apps/system/rights/take-back",
    "POST /api/apps/system/sleep",
    "POST /api/apps/system/identity-key",
    "POST /api/apps/system/identity-key/file",
    "POST /api/apps/system/identity-key/keep",
    "POST /api/apps/system/storage/cache",
    "POST /api/apps/system/summary",
    "POST /api/apps/system/update-background",
    "POST /api/apps/system/update-channel",
    "POST /api/apps/system/wallet/approvals/:request_id/reject",
    "POST /api/apps/system/wallet/default",
    "POST /api/apps/system/wallet/managed",
    "POST /api/apps/system/www-policy",
    "POST /api/apps/wallet/view",
    "POST /api/apps/wallet/web-access",
    "POST /api/apps/wallet-walletconnect/internet",
    // New with 3.0. It connects and ends a phone wallet, links its address and asks it to sign.
    "DELETE /api/apps/wallet-walletconnect/phone",
    "POST /api/apps/wallet-walletconnect/phone",
    "POST /api/apps/wallet-walletconnect/phone/link",
    "POST /api/apps/wallet-walletconnect/phone/requests/:request_id",
    "POST /api/apps/wallet-walletconnect/relay-admission",
    "DELETE /api/apps/wallet-walletconnect/storage",
    "POST /api/apps/wallet-walletconnect/storage",
    "POST /api/apps/wallet/wallet/activity/check",
    "DELETE /api/apps/wallet/wallet/accounts/:account_id",
    "PUT /api/apps/wallet/wallet/accounts/:account_id",
    "POST /api/apps/wallet/wallet/accounts/:account_id/recovery-key",
    "POST /api/apps/wallet/wallet/accounts/import-recovery-key",
    "POST /api/apps/wallet/wallet/approvals/:request_id/approve",
    "POST /api/apps/wallet/wallet/approvals/:request_id/complete",
    "POST /api/apps/wallet/wallet/approvals/:request_id/reject",
    "POST /api/apps/wallet/wallet/default",
    "POST /api/apps/wallet/wallet/managed",
    "POST /api/apps/wallet/wallet/managed-approvals/:request_id/approve",
    "POST /api/apps/wallet/wallet/send",
    "POST /api/apps/wallet/wallet/send/review",
    "POST /api/auth/home/key-store",
    "POST /api/auth/home/key-store/turn-off",
    "POST /api/auth/home/key-store/turn-on",
    "POST /api/auth/home/key-store/unlock",
    "POST /api/auth/home/change-passphrase",
    "POST /api/auth/home/lock",
    "POST /api/auth/home/open-by-itself",
    "POST /api/auth/home/stay-locked",
    "POST /api/auth/home/unlock",
    "POST /api/auth/home/wrap-keys",
    "POST /api/auth/passkey/add/begin",
    "POST /api/auth/passkey/add/complete",
    "POST /api/auth/passkeys/:proof_binding_id/demote-guest",
    "POST /api/auth/passkeys/:proof_binding_id/promote-admin",
    "POST /api/auth/recovery/full-export",
    "POST /api/auth/recovery/kit-saved",
    // New with 2.1. It deletes Recovery Kits that lie on this Home, after a new passkey check.
    "POST /api/auth/recovery/local-archives/remove",
    "POST /api/apps/home/frame/picker",
    "POST /api/auth/home/later",
    "POST /api/auth/recovery/full-import",
    "POST /api/auth/wallet-methods/begin",
    "POST /api/auth/wallet-methods/complete",
    "POST /api/browser/session/request",
    "POST /api/capsules/interfaces/invoke",
    "POST /api/esp/initialize",
    "POST /api/home/apps/install",
    "POST /api/home/apps/remove",
    "POST /api/home/services/remove",
    "POST /api/home/catalog/refresh",
    "POST /api/home/system/carrier-www",
    "POST /api/home/cli-mint/approve",
    "POST /api/home/cli-mint/begin",
    "POST /api/home/cli-mint/cancel",
    "POST /api/home/cli-mint/claim",
    "POST /api/home/cli-mint/request",
    "POST /api/home/cli-mint/waiting",
    "POST /api/home/provider-bundles/uninstall",
    "POST /api/home/publisher-trust/approve",
    "POST /api/home/publisher-trust/cancel",
    "POST /api/home/publisher-trust/claim",
    "POST /api/home/publisher-trust/request",
    "POST /api/home/publisher-trust/revoke",
    "POST /api/home/publisher-trust/waiting",
    // New with 2.1. It changes where this Home keeps its shares, so it is the owner's alone.
    "POST /api/protected-content/default-pool/connect",
    "POST /api/paid-witness",
    "PUT /api/provider/object/upload",
    "DELETE /api/provider/object/upload/:upload_id",
    "PUT /api/provider/object/upload/:upload_id/chunk",
    "POST /api/provider/object/upload/:upload_id/finish",
    "POST /api/provider/object/upload/start",
    "PUT /api/viewers/:viewer/storage/:capsule/:scope/:name",
    "DELETE crate::custody_surface::ROUTE_LOCAL_NODE",
    "POST crate::custody_surface::ROUTE_LOCAL_NODE",
    "POST crate::custody_surface::ROUTE_MESSAGES_ENABLE",
    "POST crate::custody_surface::ROUTE_NODES_FIND",
    "POST crate::custody_surface::ROUTE_NODE_CARDS_FETCH",
    "POST crate::custody_surface::ROUTE_NODE_CARDS_READ",
    "POST crate::custody_surface::ROUTE_NODE_REQUESTS",
    "POST crate::custody_surface::ROUTE_OFFER",
    "POST crate::custody_surface::ROUTE_POOL",
    "POST crate::custody_surface::ROUTE_POOLS_KNOWN",
    "POST crate::custody_surface::ROUTE_POOL_CHECK",
    "POST crate::custody_surface::ROUTE_POOL_MEMBER_REGISTER",
    "POST crate::custody_surface::ROUTE_POOL_NOTIFY",
    "POST crate::custody_surface::ROUTE_POOL_ROLLOVER_CONSENT",
    "POST crate::custody_surface::ROUTE_POOL_ROLLOVER_PREPARE",
    "DELETE crate::custody_surface::ROUTE_POOL_SERVED",
    "POST crate::custody_surface::ROUTE_POOL_SERVED_PUBLISHER",
    "POST crate::custody_surface::ROUTE_POOL_VERIFY",
    "POST crate::custody_surface::ROUTE_SIGNING_KEY",
];

/// Each route in the gateway's own source, and in the files of the connection, of
/// Sharing and of the phone wallet, that takes anything but a read, by method and path. A path given as a constant is listed by the constant's name.
fn changing_routes() -> BTreeSet<String> {
    let source = include_str!("../gateway.rs");
    let start = source.find("fn gateway_routes(").unwrap();
    let end = start + source[start..].find("// Handlers\n").unwrap();
    let mut found = BTreeSet::new();
    // Two routes that change what opens Home stand beside their handlers.
    let keys = include_str!("../home_key_store_gateway.rs");
    let from = keys.find("fn opening_routes()").unwrap();
    let keys = &keys[from..from + keys[from..].find("\n}\n").unwrap()];
    assert!(source[start..end].contains("home_key_store_gateway::opening_routes()"));
    let source = format!("{}{keys}", &source[start..end]);
    // A platform condition also says `any(`. It is no method.
    let source = source.replace("(any(", "(");
    // The whole name of a method is the method too.
    let source = source.replace("axum::routing::", "");
    // Two routes share this handler, which is a `post`.
    assert!(source.contains("let save_www = post("));
    let source = source.replace("save_www", "post(save_www)");
    let connection = include_str!("../gateway_home_connection.rs");
    let connection = connection.split_once("fn routes(").unwrap().1;
    let connection = connection.split_once("\n}\n").unwrap().0;
    let phone = include_str!("../gateway_phone_wallet.rs");
    let phone = phone.split_once("fn routes(").unwrap().1;
    let phone = phone.split_once("\n}\n").unwrap().0;
    let place = phone.split_once("const PHONE: &str = \"").unwrap().1;
    let place = place.split_once('"').unwrap().0;
    let phone = phone
        .replace("&format!(\"{PHONE}", &format!("\"{place}"))
        .replace("\"), post", "\", post")
        .replace("route(PHONE,", &format!("route(\"{place}\","));
    let sharing = include_str!("../gateway_sharing.rs");
    let sharing = sharing.split_once("fn routes(").unwrap().1;
    let sharing = sharing.split_once("\n    }\n").unwrap().0;
    let source = source + connection + sharing + &phone;
    for route in source.split(".route(").skip(1) {
        let path = route.split_once(',').unwrap().0;
        let path = path.trim().trim_matches('"');
        for method in ["post", "put", "patch", "delete", "any"] {
            let named = |(at, _): (usize, &str)| {
                let part_of_a_name = |c: char| c.is_ascii_alphanumeric() || "_:".contains(c);
                !route[..at].ends_with(part_of_a_name)
            };
            if route.match_indices(&format!("{method}(")).any(named) {
                found.insert(format!("{} {path}", method.to_uppercase()));
            }
        }
    }
    found
}

#[test]
fn every_changing_route_has_a_decision_for_guests() {
    let refused: BTreeSet<_> = REFUSED_TO_GUESTS.iter().map(|r| r.to_string()).collect();
    // What is open to a guest is open for POST alone.
    let mut open: BTreeSet<_> = OPEN_TO_GUESTS.iter().map(|r| format!("POST {r}")).collect();
    open.insert(format!("POST {PROVIDER}"));
    // Its parts are tried one by one below.
    open.insert(format!("ANY {SCREEN}"));
    assert!(open.is_disjoint(&refused));
    // A route on one side only was added, renamed or removed without a decision.
    let decided: BTreeSet<_> = open.union(&refused).cloned().collect();
    assert_eq!(changing_routes(), decided);
}

struct Home {
    dir: tempfile::TempDir,
    router: axum::Router,
    state: GatewayState,
}

impl Home {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        elastos_identity::load_or_create_did(dir.path()).unwrap();
        let state = GatewayState {
            provider_registry: None,
            collaboration_chat_product_port: None,
            collaboration_presence_product_port: None,
            carrier_endpoint: None,
            collaboration_discovery_service: None,
            browser_internet: Default::default(),
            walletconnect: Default::default(),
            identity_manager: Arc::new(std::sync::OnceLock::new()),
            cache_dir: dir.path().to_path_buf(),
            data_dir: dir.path().to_path_buf(),
        };
        let router = gateway_router_with_api_url(state.clone(), "http://localhost:61180".into());
        Self { dir, router, state }
    }

    fn path(&self) -> &Path {
        self.dir.path()
    }

    fn id(role: Role) -> String {
        let digit = if role == Role::Guest { "1" } else { "2" };
        format!("person:local:{digit}")
    }

    /// A person of this role, signed in, with Home and an app open.
    fn sign_in(&self, role: Role) -> Person {
        Person {
            home: self.token(role, "home"),
            app: self.token(role, "library"),
        }
    }

    fn token(&self, role: Role, app: &str) -> String {
        let now = crate::auth::now_ts();
        let id = Self::id(role);
        let digit = &id[id.len() - 1..];
        let address = format!("0x{}", digit.repeat(40));
        let person = crate::auth::upsert_principal_for_binding_as_role(
            self.path(),
            ProofBinding::evm_account(20, &address, now),
            id.clone(),
            role,
            now,
        )
        .unwrap();
        let grant = AuthSessionGrantV1 {
            principal_did: None,
            schema: AuthSessionGrantV1::SCHEMA.into(),
            grant_id: format!("grant:{digit}:{app}"),
            session_id: format!("auth:{digit}:{app}"),
            principal_id: id,
            proof_binding_id: person.proof_binding_id,
            issued_at: now,
            expires_at: now + 600,
            apps: vec![app.into(), "home".into()],
        };
        crate::auth::store_session_grant(self.path(), grant.clone()).unwrap();
        issue_home_launch_token_for_auth_grant(self.path(), app, &grant).unwrap()
    }

    /// Whether the gateway answered this call with the guest refusal.
    async fn refused(&self, method: &str, uri: &str, person: &Person) -> bool {
        self.answer(method, uri, person).await.0
    }

    async fn answer(&self, method: &str, uri: &str, person: &Person) -> (bool, String) {
        self.send(method, uri, person, "{}").await
    }

    async fn send(
        &self,
        method: &str,
        uri: &str,
        person: &Person,
        body: &'static str,
    ) -> (bool, String) {
        // The front door takes Home's own calls from its page, and an app's from
        // its frame. Everything else is the same.
        let page = ["/api/apps/home/", "/api/home/", "/api/auth/"]
            .iter()
            .any(|own| uri.starts_with(own));
        let (origin, token) = if page {
            ("http://localhost:61180", &person.home)
        } else {
            ("null", &person.app)
        };
        let mut request = HttpRequest::builder()
            .method(method)
            .uri(uri)
            // The front door takes a terminal's request from this computer only.
            .extension(axum::extract::ConnectInfo(std::net::SocketAddr::from((
                [127, 0, 0, 1],
                50_000,
            ))))
            .header("host", "localhost:61180")
            .header("origin", origin)
            .header("content-type", "application/json")
            .header("x-elastos-home-token", token);
        if page {
            request = request
                .header("sec-fetch-site", "same-origin")
                .header("referer", "http://localhost:61180/home/");
        }
        let request = request.body(Body::from(body)).unwrap();
        let response = self.router.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let shown = format!("{status} {}", String::from_utf8_lossy(&body));
        let body: serde_json::Value = serde_json::from_slice(&body).unwrap_or_default();
        if body["code"] != "guest_save_refused" {
            return (false, shown);
        }
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(body["message"], "Guests cannot save on this Home.");
        assert_eq!(body["error"], body["message"]);
        (true, shown)
    }
}

struct Person {
    home: String,
    app: String,
}

/// The path behind a route constant, from the file that declares it.
fn named_route(name: &str) -> &'static str {
    let source = include_str!("../../custody_surface.rs");
    let (_, rest) = source.split_once(&format!("const {name}: &str =")).unwrap();
    rest.split('"').nth(1).unwrap()
}

/// A real address for a route: each `:name` becomes a plain word.
fn address(route: &str) -> String {
    let route = match route.strip_prefix("crate::custody_surface::") {
        Some(name) => named_route(name),
        None => route,
    };
    let word = |part: &str| if part.starts_with(':') { "x" } else { part }.to_owned();
    route.split('/').map(word).collect::<Vec<_>>().join("/")
}

#[tokio::test]
async fn a_visitor_is_refused_on_every_route_that_saves() {
    let home = Home::new();
    crate::host_trust::seed_for_test(home.path(), true);
    let guest = home.sign_in(Role::Guest);
    let before = files(home.path());
    let mut others = Vec::new();
    for route in REFUSED_TO_GUESTS {
        let (method, path) = route.split_once(' ').unwrap();
        let (refused, answer) = home.answer(method, &address(path), &guest).await;
        if !refused {
            others.push(format!("{route}: {answer}"));
        }
    }
    // Two meet another refusal first: the front door of the key routes, which
    // wants the owner's own page, and the one route that no page may ask.
    let earlier = ["POST /api/auth/home/", "POST /api/paid-witness: 403 "];
    others.retain(|answer| !earlier.iter().any(|route| answer.starts_with(route)));
    assert_eq!(others, Vec::<String>::new());
    assert_eq!(files(home.path()), before, "a refused save left something");
}

/// Sharing has no route. Home answers the app itself, by the same rule: a
/// visitor can look and changes nothing.
#[tokio::test]
async fn a_visitor_sees_sharing_and_changes_nothing() {
    let home = Home::new();
    let bin = home.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::write(bin.join("model-provider"), "").unwrap();
    crate::host_trust::seed_for_test(home.path(), true);
    let ask = async |role: Role, operation: &str, request: serde_json::Value| {
        let person = home.token(role, "library");
        let person = super::super::gateway_home_token::require_carried_home_launch_token(
            home.path(),
            &person,
            &["library"],
        )
        .unwrap()
        .context;
        let call = super::super::SharingCall::read(operation, &request).unwrap();
        let registry = Arc::default();
        super::super::answer_sharing(home.path(), &person, None, registry, &call).await
    };
    let share = serde_json::json!({
        "offer_id": "local:provider:model", "section": "mine", "selected": true
    });
    let looked = ask(Role::Guest, "list", serde_json::json!({})).await;
    assert_eq!(looked["data"]["mine"][0]["shared"], false, "{looked}");
    let refused = ask(Role::Guest, "change", share.clone()).await;
    assert_eq!(refused["code"], "not_allowed", "{refused}");
    assert_eq!(refused["message"], "Guests cannot save on this Home.");
    let looked = ask(Role::Guest, "list", serde_json::json!({})).await;
    assert_eq!(looked["data"]["mine"][0]["shared"], false, "{looked}");
    // The rule is about visitors. Somebody who lives here shares.
    let shared = ask(Role::Admin, "change", share).await;
    assert_eq!(shared["status"], "ok", "{shared}");
}

/// An app in a browser tab names its opening where a page has its launch. The
/// rule finds the visitor behind that name.
#[tokio::test]
async fn a_visitor_in_a_tab_of_an_app_saves_nothing_either() {
    use super::super::{gateway_home_tab, gateway_home_token};
    const START: &str = "/api/provider/object/upload/start";
    let home = Home::new();
    crate::host_trust::seed_for_test(home.path(), true);
    for (role, refused) in [(Role::Guest, true), (Role::Admin, false)] {
        let token = home.token(role, "creator");
        let carried = gateway_home_token::require_carried_home_launch_token;
        let launched = gateway_home_tab::Launched {
            app: "creator",
            title: "Creator",
            source: "Home",
            query: &Default::default(),
            revision: None,
            token: &token,
            grant: &carried(home.path(), &token, &["creator"]).unwrap(),
        };
        let app = gateway_home_tab::open(home.path(), launched).unwrap();
        let person = Person {
            home: home.token(role, "home"),
            app,
        };
        let (was, answer) = home.answer("POST", START, &person).await;
        assert_eq!(was, refused, "{answer}");
        assert!(!answer.contains("Open this item again"), "{answer}");
    }
}

#[tokio::test]
async fn a_refused_upload_leaves_no_readable_copy() {
    const START: &str = "/api/provider/object/upload/start";
    let home = Home::new();
    let sessions = home.path().join("Runtime/ObjectUploadSessions");
    // An upload keeps its parts there. A visitor gets no upload session.
    crate::host_trust::seed_for_test(home.path(), true);
    let guest = home.sign_in(Role::Guest);
    assert!(home.refused("POST", START, &guest).await);
    for (method, path) in [
        (
            "PUT",
            "/api/provider/object/upload?uri=localhost://Users/self/a.txt",
        ),
        ("PUT", "/api/provider/object/upload/x/chunk"),
        ("POST", "/api/provider/object/upload/x/finish"),
        ("DELETE", "/api/provider/object/upload/x"),
    ] {
        assert!(home.refused(method, path, &guest).await, "{path}");
    }
    assert!(!sessions.exists());
}

#[tokio::test]
async fn a_visitor_can_still_read_open_apps_and_sign_out() {
    let home = Home::new();
    crate::host_trust::seed_for_test(home.path(), true);
    let guest = home.sign_in(Role::Guest);
    // Only the refusal matters here. Each handler answers for itself.
    for route in OPEN_TO_GUESTS {
        assert!(
            !home.refused("POST", &address(route), &guest).await,
            "{route}"
        );
    }
    for (method, path, refused) in [
        ("GET", "/api/apps/assistant/workspace", false),
        ("POST", "/api/apps/home/launch", false),
        ("POST", "/api/provider/object/list", false),
        ("POST", "/api/provider/model/offers_list", false),
        ("POST", "/api/provider/object/write", true),
        ("POST", "/api/provider/object/publish", true),
        // New with 2.1: Marketplace buys one item of a seller with it.
        ("POST", "/api/provider/object/buy_offer", true),
        ("POST", "/api/provider/model/runs_create", true),
        // A provider operation nobody has classified.
        ("POST", "/api/provider/object/unknown", true),
        ("POST", "/api/provider/unknown/list", true),
        ("POST", "/api/auth/sessions/sign-out", false),
    ] {
        assert_eq!(home.refused(method, path, &guest).await, refused, "{path}");
    }
}

/// Library, Chat and the other apps of Home take every press here. A guest
/// uses them, and nothing of theirs is written down.
#[tokio::test]
async fn a_visitor_uses_the_larger_screen_of_an_app_and_leaves_nothing_in_home() {
    let home = Home::new();
    for (visitors, role) in [
        (true, Role::Guest),
        (true, Role::Admin),
        (false, Role::Guest),
    ] {
        crate::host_trust::seed_for_test(home.path(), visitors);
        let person = home.sign_in(role);
        for (part, body, saves) in [
            (
                "say",
                r#"[{"did":{"window":0,"what":{"pressed":"up"}}}]"#,
                false,
            ),
            ("answer", r#"{"question":{"number":1}}"#, false),
            ("answer", r#"{"place":{"save":1}}"#, false),
            ("answer", r#"{"question":{"number":1,"consent":{}}}"#, true),
            (
                "answer",
                r#"{"place":{"save":1,"place":{"folder":"","name":"a"}}}"#,
                true,
            ),
            ("upload", "{}", true),
            ("part", "abc", true),
            ("give", "{}", true),
        ] {
            let path = format!("/api/apps/library/screen/{part}?run=r");
            let (refused, answer) = home.send("POST", &path, &person, body).await;
            let visits = visitors && role == Role::Guest;
            assert_eq!(refused, visits && saves, "{role:?} {part} {body}: {answer}");
        }
    }
}

#[tokio::test]
async fn owners_and_guests_of_an_ordinary_home_save_as_before() {
    const SAVES: &[&str] = &[
        "/api/provider/object/upload/start",
        "/api/provider/object/write",
        "/api/apps/home/state",
        "/api/apps/chat-room/objects/send",
    ];
    for (trusted, role, refused) in [
        // The first row shows that these calls do reach the check.
        (true, Role::Guest, true),
        (true, Role::Admin, false),
        (false, Role::Admin, false),
        (false, Role::Guest, false),
    ] {
        let home = Home::new();
        crate::host_trust::seed_for_test(home.path(), trusted);
        let token = home.sign_in(role);
        for route in SAVES {
            let answer = home.answer("POST", route, &token).await;
            assert_eq!(answer.0, refused, "{trusted} {route} {}", answer.1);
        }
    }
}

#[tokio::test]
async fn a_guest_of_an_ordinary_home_saves_and_reads_back() {
    const STATE: &str = "/api/apps/home/state";
    let saved = r#"{"layout":{"note":"guest-notes"}}"#;
    for (visitors, kept) in [(false, true), (true, false)] {
        let home = Home::new();
        crate::host_trust::seed_for_test(home.path(), visitors);
        let guest = home.sign_in(Role::Guest);
        let (refused, answer) = home.send("POST", STATE, &guest, saved).await;
        assert_eq!(refused, visitors, "{answer}");
        assert_eq!(answer.starts_with("200 "), kept, "{answer}");
        let (_, read) = home.answer("GET", STATE, &guest).await;
        assert!(read.starts_with("200 "), "{read}");
        assert_eq!(read.contains("guest-notes"), kept, "{read}");
    }
}

#[tokio::test]
async fn community_records_no_reader_who_is_a_visitor() {
    let mut home = Home::new();
    let path = home.path().to_path_buf();
    home.state.collaboration_chat_product_port = Some(
        crate::collaboration_product::test_chat_product_port(&path, "network", "community"),
    );
    for (visitors, role, asked) in [
        (true, Role::Guest, false),
        (true, Role::Admin, true),
        (false, Role::Guest, true),
    ] {
        crate::host_trust::seed_for_test(&path, visitors);
        home.sign_in(role);
        let reader = HomeLaunchTokenContext::for_test(
            Home::id(role),
            "auth:reader",
            None,
            "grant:reader",
            crate::auth::PrincipalKind::Human,
        );
        assert_eq!(home.state.community_reads(&reader).is_some(), asked);
        assert_eq!(home.state.keeps_reads(&reader), asked);
    }
}

/// People asks Home without a route, so the list above does not hold here.
#[cfg(unix)]
#[tokio::test]
async fn a_visitor_looks_at_people_and_changes_nothing() {
    use crate::api::people_app::{answer, PeopleCall};
    let home = Home::new();
    for (visitors, role, refused) in [
        (true, Role::Guest, true),
        (true, Role::Admin, false),
        (false, Role::Guest, false),
    ] {
        crate::host_trust::seed_for_test(home.path(), visitors);
        home.sign_in(role);
        let person = HomeLaunchTokenContext::for_test(
            Home::id(role),
            "auth:people",
            None,
            "grant:people",
            crate::auth::PrincipalKind::Human,
        );
        for (operation, params) in [
            ("profile", serde_json::json!({ "name": "New" })),
            ("public", serde_json::json!({ "enabled": true })),
            ("refresh", serde_json::json!({})),
            ("request", serde_json::json!({ "visible": "ad:a" })),
            ("look", serde_json::json!({ "id": "did:key:z6MkBo" })),
            ("add", serde_json::json!({ "id": "did:key:z6MkBo" })),
            ("remove", serde_json::json!({ "contact": "contact:a" })),
            ("unblock", serde_json::json!({ "contact": "contact:a" })),
            ("summary", serde_json::json!({})),
        ] {
            let call = PeopleCall::read(operation, params).unwrap();
            let now = std::time::Instant::now();
            let told = answer(&home.state, &person, &call, now, || false, || true).await;
            let refused = refused && operation != "summary";
            assert_eq!(told["message"] == REFUSED, refused, "{operation}: {told}");
            assert_eq!(told["code"] == "denied", refused, "{operation}: {told}");
            assert!(operation != "summary" || told["status"] == "ok", "{told}");
        }
    }
}

#[tokio::test]
async fn somebody_home_cannot_look_up_may_not_save() {
    let home = Home::new();
    crate::host_trust::seed_for_test(home.path(), true);
    let owner = home.sign_in(Role::Admin);
    let id = Home::id(Role::Admin);
    assert!(!is_visitor(home.path(), &id));
    assert!(is_visitor(home.path(), "person:local:unknown"));
    let records = home.path().join("ElastOS/System/Auth/auth-state.json");
    std::fs::write(&records, "damaged").unwrap();
    assert!(is_visitor(home.path(), &id));
    // The front door already turns this request away.
    let start = "/api/provider/object/upload/start";
    let (_, answer) = home.answer("POST", start, &owner).await;
    assert!(answer.starts_with("403 "), "{answer}");
}

#[tokio::test]
async fn a_damaged_host_setting_keeps_visitors_from_saving() {
    let home = Home::new();
    crate::host_trust::seed_wci_host_for_test(home.path());
    std::fs::write(crate::host_trust::host_trust_path(home.path()), b"{").unwrap();
    crate::host_trust::restart_for_test(home.path());
    let guest = home.sign_in(Role::Guest);
    assert!(!crate::host_trust::host_trusted(home.path()));
    assert!(home.refused("POST", "/api/apps/home/state", &guest).await);
}

fn files(dir: &Path) -> BTreeSet<PathBuf> {
    let mut found = BTreeSet::new();
    for item in std::fs::read_dir(dir).unwrap() {
        let path = item.unwrap().path();
        if path.is_dir() {
            found.extend(files(&path));
        }
        found.insert(path);
    }
    found
}
