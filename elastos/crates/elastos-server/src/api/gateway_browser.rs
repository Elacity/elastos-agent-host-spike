//! Browser gateway helper contracts.
//!
//! Keep Browser-specific provider envelope handling here so the public gateway
//! module stays focused on HTTP route registration and response shaping.

use super::*;
use crate::api::browser_engine_protocol::{
    BROWSER_ENGINE_CLEANUP_BINDING_SCHEMA, BROWSER_ENGINE_CLEANUP_RESULT_SCHEMA,
    BROWSER_ENGINE_PROTOCOL_VERSION, BROWSER_ENGINE_PROVIDER_ID,
};
use crate::named_addresses::MadeUpAddress;
use crate::setup::VerifiedBrowserImage;
pub(super) use elastos_common::browser_protocol::{
    browser_display_generation_valid, browser_display_request_id_valid,
    validate_browser_display_attach_result, validate_browser_inspection_result,
    BrowserCompatibilityError, BrowserDisplayAttachment, BrowserDisplayError, BrowserDisplayMode,
    BrowserEngineInventory, BrowserEngineReadinessReason, BrowserGuaranteeLevel,
    BrowserInputRequest, BrowserInspectionError, BrowserInspectionRequest, BrowserOpenRequest,
    BrowserPageCloseRequest, BrowserProfileDescriptor, BrowserViewer,
    BrowserViewport as BrowserViewportRequest, BrowserWebrtcSignalRequest,
    BROWSER_DISPLAY_ATTACH_REQUEST_SCHEMA,
};
use std::sync::{Mutex as StdMutex, Weak};
use tokio::sync::{oneshot, watch, Notify};
#[path = "gateway_browser_engine.rs"]
mod gateway_browser_engine;
#[path = "gateway_browser_operator.rs"]
pub(crate) mod gateway_browser_operator;
#[cfg(unix)]
#[path = "gateway_browser_own_computer.rs"]
mod gateway_browser_own_computer;
#[path = "gateway_browser_profile_lock.rs"]
mod gateway_browser_profile_lock;
#[path = "gateway_browser_remote.rs"]
pub(crate) mod gateway_browser_remote;
#[path = "gateway_browser_response.rs"]
mod gateway_browser_response;
#[path = "gateway_browser_sessions.rs"]
mod gateway_browser_sessions;
#[path = "gateway_browser_stream.rs"]
mod gateway_browser_stream;
#[path = "gateway_browser_transport.rs"]
mod gateway_browser_transport;
#[path = "gateway_browser_validation.rs"]
mod gateway_browser_validation;
#[path = "gateway_browser_wallet.rs"]
mod gateway_browser_wallet;

pub(in crate::api::gateway) use gateway_browser_engine::*;
use gateway_browser_profile_lock::*;
pub(in crate::api::gateway) use gateway_browser_response::*;
#[cfg(unix)]
pub(crate) use gateway_browser_sessions::browser_closed_with_home;
pub(in crate::api::gateway) use gateway_browser_sessions::*;
pub(in crate::api::gateway) use gateway_browser_stream::*;
pub(in crate::api::gateway) use gateway_browser_transport::*;
pub(in crate::api::gateway) use gateway_browser_validation::*;
pub(in crate::api::gateway) use gateway_browser_wallet::*;

const BROWSER_PROFILE_STORAGE: &str = "principal_owned_profile_disk";
const BROWSER_PROFILE_STORAGE_POSTURE: &str = "principal_owned_reset_scoped_unprotected";
const BROWSER_PROFILE_RECOVERY: &str = "not_recovery_kit_packaged";

#[derive(Serialize)]
pub(super) struct BrowserSummaryResponse {
    pub(super) schema: String,
    pub(super) app: HomeCapsuleIdentity,
    pub(super) principal_id: String,
    pub(super) sessions: serde_json::Value,
    pub(super) engine_adapter: serde_json::Value,
    pub(super) net: serde_json::Value,
    pub(super) wallet_bridge: serde_json::Value,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct BrowserSummaryQuery {
    #[serde(default)]
    pub(super) browser_instance: Option<String>,
    /// Session restore reads ownership only. Engine selection still requests live offers.
    #[serde(default)]
    pub(super) remote_services: Option<String>,
}

#[derive(Default, Deserialize)]
pub(super) struct BrowserPageStatusQuery {
    /// "1" asks for the Engine's stored state. It is there also while the page
    /// is busy or waits for an answer from the person.
    #[serde(default)]
    fast: Option<String>,
}

impl BrowserSummaryQuery {
    fn omit_remote_services(&self) -> bool {
        matches!(
            self.remote_services.as_deref(),
            Some("0" | "false" | "omit")
        )
    }
}

fn attach_vm_image(request: &mut serde_json::Value, image: Option<VerifiedBrowserImage>) {
    if let Some((seed, [kernel, initrd])) = image {
        request["verified_rootfs"] = serde_json::json!(seed);
        request["kernel_sha256"] = kernel.into();
        request["initrd_sha256"] = initrd.into();
    }
}

fn local_launch_call(
    mut request: serde_json::Value,
    image: Option<VerifiedBrowserImage>,
) -> Result<BrowserProviderResourceCall, (StatusCode, String)> {
    attach_vm_image(&mut request, image);
    browser_provider_resource_call(
        "browser-engine",
        "launch",
        "localhost://browser-engine/launch".into(),
        request,
    )
}

#[cfg(all(test, unix))]
#[test]
fn local_and_remote_launch_requests_carry_both_boot_hashes() {
    let file = tempfile::NamedTempFile::new().unwrap();
    let seed = elastos_common::browser_vm_seed::BrowserVmSeedIdentity::read(file.path()).unwrap();
    let image = (seed, ["a".repeat(64), "b".repeat(64)]);
    let request = serde_json::json!({"url":"https://example.com/"});
    let local = local_launch_call(request.clone(), Some(image.clone())).unwrap();
    let remote = gateway_browser_remote::remote_launch_request(request, Some(image.clone()));
    for launch in [local.request, remote] {
        assert_eq!(launch["op"], "launch");
        assert_eq!(launch["verified_rootfs"], serde_json::json!(image.0));
        assert_eq!(launch["kernel_sha256"], image.1[0]);
        assert_eq!(launch["initrd_sha256"], image.1[1]);
    }
}

pub(super) struct BrowserProviderResourceCall {
    pub(super) scheme: &'static str,
    pub(super) resource: String,
    pub(super) request: serde_json::Value,
}

// Diagnostics stay private until the failure is consumed by status_value.
// Public messages accept only static copy or closed, typed public errors.
#[derive(Debug)]
pub(in crate::api::gateway) struct BrowserOpenFailure {
    diagnostic: anyhow::Error,
    public: BrowserOpenPublicFailure,
}

#[derive(Debug)]
struct BrowserOpenPublicFailure {
    status: StatusCode,
    body: BrowserOpenFailureBody,
    outcome: serde_json::Value,
}

#[derive(Debug)]
enum BrowserOpenFailureBody {
    Message {
        code: BrowserOpenFailureCode,
        message: &'static str,
    },
    Compatibility(BrowserCompatibilityError),
    Refused(elastos_common::browser_protocol::BrowserLaunchRefusal),
    ExitPolicy {
        host: String,
    },
    HostSetupRequired {
        message: std::borrow::Cow<'static, str>,
    },
}

#[derive(Debug, Clone, Copy)]
enum BrowserOpenFailureCode {
    RequestRejected,
    InternetGrantRequired,
    UpdateFinishing,
    ExitOff,
    RuntimeError,
    ProviderError,
    WebsiteDidNotOpen,
    ProfileTransferRequired,
    BrowserCapacityUnavailable,
    ResourcesInUse,
    ProfileRecoveryRequired,
    RealAddressUnavailable,
}

impl BrowserOpenFailureCode {
    fn as_str(self) -> &'static str {
        match self {
            Self::RequestRejected => "request_rejected",
            Self::ExitOff => "browser_exit_off",
            Self::InternetGrantRequired => "browser_internet_grant_required",
            Self::UpdateFinishing => "browser_update_finishing",
            Self::RuntimeError => "runtime_error",
            Self::ProviderError => "provider_error",
            Self::WebsiteDidNotOpen => "website_did_not_open",
            Self::ProfileTransferRequired => "profile_transfer_required",
            Self::BrowserCapacityUnavailable => "browser_capacity_unavailable",
            Self::ResourcesInUse => "resources_in_use",
            Self::ProfileRecoveryRequired => "profile_recovery_required",
            Self::RealAddressUnavailable => MadeUpAddress::CODE,
        }
    }

    fn capacity(code: &str) -> Option<Self> {
        match code {
            "browser_capacity_unavailable" => Some(Self::BrowserCapacityUnavailable),
            "resources_in_use" => Some(Self::ResourcesInUse),
            "profile_recovery_required" => Some(Self::ProfileRecoveryRequired),
            _ => None,
        }
    }
}

fn browser_open_outcome(
    state: &str,
    page_acquired: bool,
    vm_acquired: bool,
    stream_acquired: bool,
) -> serde_json::Value {
    serde_json::json!({
        "schema": "elastos.browser.open-outcome/v1",
        "state": state,
        "effects": {
            "page_acquired": page_acquired,
            "vm_acquired": vm_acquired,
            "stream_acquired": stream_acquired,
        },
    })
}

fn browser_terminal_pre_effect_outcome() -> serde_json::Value {
    browser_open_outcome("terminal_pre_effect_failure", false, false, false)
}

fn browser_terminal_post_effect_outcome() -> serde_json::Value {
    browser_open_outcome("terminal_post_effect_cleanup", true, true, true)
}

fn browser_terminal_post_dispatch_outcome(
    page_acquired: bool,
    vm_acquired: bool,
) -> serde_json::Value {
    browser_open_outcome(
        "terminal_post_effect_cleanup",
        page_acquired,
        vm_acquired,
        true,
    )
}

fn browser_cleanup_pending_outcome(
    page_acquired: bool,
    vm_acquired: bool,
    stream_acquired: bool,
) -> serde_json::Value {
    browser_open_outcome(
        "cleanup_pending",
        page_acquired,
        vm_acquired,
        stream_acquired,
    )
}

fn browser_launch_reconciliation_pending_outcome() -> serde_json::Value {
    serde_json::json!({
        "schema": "elastos.browser.open-outcome/v1",
        "state": "cleanup_pending",
        "effects": {
            "page_acquired": serde_json::Value::Null,
            "vm_acquired": serde_json::Value::Null,
            "stream_acquired": true,
        },
        "ownership": "launch_reconciliation_pending",
    })
}

#[derive(Debug)]
struct RemoteToolRefused(String);

impl RemoteToolRefused {
    fn check(reply: &serde_json::Value) -> anyhow::Result<()> {
        if reply["status"] == "error" && reply["code"] == "browser_tool_refused" {
            let label = reply["tool"]
                .as_str()
                .and_then(crate::setup::BrowserToolRefused::display_name);
            if let Some(tool) = label {
                anyhow::bail!(Self(tool.to_owned()));
            }
        }
        Ok(())
    }
}

impl std::fmt::Display for RemoteToolRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "remote Browser tool refused: {}", self.0)
    }
}

impl std::error::Error for RemoteToolRefused {}

impl BrowserOpenFailure {
    fn new(status: StatusCode, public: BrowserOpenFailureBody, diagnostic: anyhow::Error) -> Self {
        Self {
            diagnostic,
            public: BrowserOpenPublicFailure {
                status,
                body: public,
                outcome: browser_terminal_pre_effect_outcome(),
            },
        }
    }

    fn message(
        status: StatusCode,
        code: BrowserOpenFailureCode,
        message: &'static str,
        diagnostic: anyhow::Error,
    ) -> Self {
        Self::new(
            status,
            BrowserOpenFailureBody::Message { code, message },
            diagnostic,
        )
    }

    fn host_setup(
        message: impl Into<std::borrow::Cow<'static, str>>,
        diagnostic: anyhow::Error,
    ) -> Self {
        let message = message.into();
        Self::new(
            StatusCode::CONFLICT,
            BrowserOpenFailureBody::HostSetupRequired { message },
            diagnostic,
        )
    }

    /// The person reads which tool of Browser was refused and what to do. Any
    /// other error is handed back.
    fn changed_tool(error: anyhow::Error) -> Result<Self, anyhow::Error> {
        let Some(tool) = error.downcast_ref::<crate::setup::BrowserToolRefused>() else {
            return Err(error);
        };
        Ok(Self::host_setup(tool.for_person(), error))
    }

    fn remote_tool(reply: &serde_json::Value) -> Option<Self> {
        RemoteToolRefused::check(reply)
            .err()
            .map(|error| Self::provider("browser-engine", error))
    }

    fn own_engine(error: anyhow::Error) -> Self {
        Self::changed_tool(error).unwrap_or_else(|error| Self::provider("browser-engine", error))
    }

    fn request(message: &'static str, diagnostic: anyhow::Error) -> Self {
        Self::message(
            StatusCode::BAD_REQUEST,
            BrowserOpenFailureCode::RequestRejected,
            message,
            diagnostic,
        )
    }

    fn update_finishing(diagnostic: anyhow::Error) -> Self {
        Self::message(
            StatusCode::FORBIDDEN,
            BrowserOpenFailureCode::UpdateFinishing,
            say!("server.browser_opens_websites_again_when_the_update"),
            diagnostic,
        )
    }

    fn permission(state: &GatewayState, input: &BrowserOpenRequest, error: anyhow::Error) -> Self {
        if error.is::<crate::saved_permission::UpdateFinishing>() {
            return Self::update_finishing(error);
        }
        // An initial permission request still needs the grant prompt.
        if gateway_browser_internet::revoked(&state.data_dir)
            && input
                .remote_exit_id
                .as_deref()
                .is_none_or(|id| id.trim().is_empty())
        {
            if let Err(exit) = crate::carrier::BrowserExitPermit::admit(&state.data_dir) {
                return Self::runtime(StatusCode::FORBIDDEN, exit.to_string());
            }
        }
        Self::message(
            StatusCode::FORBIDDEN,
            BrowserOpenFailureCode::InternetGrantRequired,
            say!("server.browser_needs_permission_to_use_this"),
            error,
        )
    }

    fn runtime(status: StatusCode, diagnostic: impl Into<String>) -> Self {
        let diagnostic = diagnostic.into();
        // Preserve Runtime admission guidance as fixed public copy. Even an
        // unexpected engine diagnostic here can only select a fixed message.
        let message = match diagnostic.as_str() {
            say!("server.browser_exit_is_off") => {
                return Self::message(
                    status,
                    BrowserOpenFailureCode::ExitOff,
                    say!("server.browser_exit_is_off_open_inbox_and_turn_it"),
                    anyhow::anyhow!(diagnostic),
                )
            }
            "Browser lifecycle already owns a different open intent" => {
                "Browser lifecycle already owns a different open intent"
            }
            "Browser instance already owns an active or in-flight open" => {
                "Browser instance already owns an active or in-flight open"
            }
            "Browser instance already owns an active or launching lifecycle" => {
                "Browser instance already owns an active or launching lifecycle"
            }
            "Browser lifecycle is already active or launching for this verified launch" => {
                "Browser lifecycle is already active or launching for this verified launch"
            }
            say!("server.browser_cleanup_is_pending_for_this_account_2") => {
                say!("server.browser_cleanup_is_pending_for_this_account")
            }
            text if text.starts_with("Browser capacity unavailable:") => {
                say!("server.browser_capacity_is_full_close_an_unused")
            }
            _ => say!("server.browser_could_not_open_try_again"),
        };
        Self::message(
            status,
            BrowserOpenFailureCode::RuntimeError,
            message,
            anyhow::anyhow!(diagnostic),
        )
    }

    fn engine(status: StatusCode, diagnostic: anyhow::Error) -> Self {
        let (code, message) = engine_failure_words(&diagnostic);
        Self::message(status, code, message, diagnostic)
    }

    fn with_outcome(mut self, outcome: serde_json::Value) -> Self {
        self.public.outcome = outcome;
        self
    }

    /// Names the cause that the owner can change, where `page` did not open
    /// through this computer's own connection. When nothing was started for the
    /// page yet, another cause came first and stays.
    async fn or_hidden_address(mut self, data_dir: &FsPath, page: Option<&str>) -> Self {
        let started = matches!(
            self.public.body,
            BrowserOpenFailureBody::Message {
                code: BrowserOpenFailureCode::ProviderError
                    | BrowserOpenFailureCode::WebsiteDidNotOpen,
                ..
            }
        ) && self.public.outcome["state"] != "terminal_pre_effect_failure";
        if let Some(page) = page.filter(|_| started) {
            if page_address_is_made_up(data_dir, page).await {
                self.public.body = BrowserOpenFailureBody::Message {
                    code: BrowserOpenFailureCode::RealAddressUnavailable,
                    message: MadeUpAddress::TEXT,
                };
            }
        }
        self
    }

    fn provider(scheme: &str, diagnostic: anyhow::Error) -> Self {
        if let Some(tool) = diagnostic.downcast_ref::<RemoteToolRefused>() {
            return Self::host_setup(
                format!(say!("server.browser_remote_tool_refused"), tool = tool.0),
                diagnostic,
            );
        }
        let status = gateway_provider_error_status(scheme, &diagnostic);
        match scheme {
            "browser-engine" => Self::engine(status, diagnostic),
            "net" => Self::message(
                status,
                BrowserOpenFailureCode::ProviderError,
                say!("server.net_provider_unavailable"),
                diagnostic,
            ),
            "exit" => Self::message(
                status,
                BrowserOpenFailureCode::ProviderError,
                match diagnostic.to_string().as_str() {
                    exit_provider::REMOTE_EXIT_DENIED_MESSAGE =>
                        say!("server.remote_carrier_exit_is_not_permitted_for_this"),
                    exit_provider::REMOTE_EXIT_QUOTA_MESSAGE =>
                        say!("server.remote_carrier_exit_active_stream_quota_is"),
                    exit_provider::REMOTE_EXIT_EXPIRED_MESSAGE =>
                        say!("server.remote_carrier_exit_grant_is_expired"),
                    "No Browser Exit backend is configured for open_stream; exit-provider refuses direct host networking" =>
                        "No Browser Exit backend is configured for open_stream; exit-provider refuses direct host networking",
                    text if text.starts_with("Selected Browser Exit node does not allow host ")
                        && text.ends_with("; exit-provider refuses direct host networking") =>
                        "Selected Browser Exit node does not allow this host; exit-provider refuses direct host networking",
                    _ => say!("server.exit_provider_unavailable"),
                },
                diagnostic,
            ),
            "browser" if diagnostic.to_string() == "Runtime viewer ingress capacity unavailable" =>
                Self::message(
                    status,
                    BrowserOpenFailureCode::RuntimeError,
                    "Runtime viewer ingress capacity unavailable",
                    diagnostic,
                ),
            _ => Self::message(
                status,
                BrowserOpenFailureCode::ProviderError,
                say!("server.browser_could_not_open_try_again"),
                diagnostic,
            ),
        }
    }

    fn engine_provider(message: impl Into<String>) -> Self {
        Self::provider("browser-engine", anyhow::anyhow!(message.into()))
    }

    fn into_response(self) -> Response {
        let status = self.public.status;
        (status, Json(self.status_value())).into_response()
    }

    // This consuming projection is the single diagnostic boundary for both
    // direct HTTP failures and background open-job results. Polling reuses only
    // the public value, so it cannot log the diagnostic again.
    pub(in crate::api::gateway) fn status_value(self) -> serde_json::Value {
        let BrowserOpenPublicFailure {
            status,
            body,
            outcome,
        } = self.public;
        let mut value = match body {
            BrowserOpenFailureBody::Message { code, message } => serde_json::json!({
                "code": code.as_str(),
                "message": message,
            }),
            BrowserOpenFailureBody::Compatibility(error) => {
                let mut body =
                    serde_json::to_value(&error).expect("Browser compatibility error serializes");
                body["message"] = serde_json::json!(error.to_string());
                body["stage"] = serde_json::json!(if matches!(
                    error,
                    BrowserCompatibilityError::EngineNotReady { .. }
                ) {
                    "engine_readiness"
                } else {
                    "engine_compatibility"
                });
                body
            }
            BrowserOpenFailureBody::HostSetupRequired { message } => serde_json::json!({
                "code": "browser_host_setup_required",
                "stage": "engine_readiness",
                "message": message,
            }),
            BrowserOpenFailureBody::Refused(refusal) => serde_json::json!({
                "code": "launch_refused",
                "message": say!("server.browser_cannot_open"),
                "refusal": refusal,
            }),
            BrowserOpenFailureBody::ExitPolicy { host } => serde_json::json!({
                "code": "exit_policy_blocked",
                "message": format!(say!("server.browser_exit_policy_blocked_host_runtime"), host = host),
            }),
        };
        let code = value["code"]
            .as_str()
            .expect("closed Browser open failure code");
        let changed_tool = self.diagnostic.is::<crate::setup::BrowserToolRefused>();
        if !changed_tool
            && matches!(
                code,
                "request_rejected" | "profile_transfer_required" | "browser_host_setup_required"
            )
        {
            tracing::debug!(status = status.as_u16(), code, "Browser open rejected");
        } else if code == "runtime_error"
            && value["message"] != say!("server.browser_could_not_open_try_again")
        {
            tracing::debug!(
                status = status.as_u16(),
                code,
                error = %format!("{:#}", self.diagnostic),
                "Browser open rejected"
            );
        } else {
            tracing::warn!(
                status = status.as_u16(),
                code,
                error = %format!("{:#}", self.diagnostic),
                "Browser Engine open failed"
            );
        }
        value["schema"] = serde_json::json!("elastos.browser.open-error/v1");
        value["ok"] = serde_json::json!(false);
        value["outcome"] = outcome;
        value["http_status"] = serde_json::json!(status.as_u16());
        value
    }
}

/// The page's address, where it opens through this computer's own connection.
/// Another Home looks names up itself.
fn page_on_own_connection(input: &BrowserOpenRequest) -> Option<String> {
    let own = matches!(
        browser_remote_exit_id(input.remote_exit_id.clone()),
        Ok(None)
    );
    own.then(|| input.url.clone())
}

#[cfg(test)]
mod page_on_own_connection_tests {
    #[test]
    fn a_page_through_another_home_is_not_looked_up_here() {
        let page = |exit: serde_json::Value| {
            let input = serde_json::json!({
                "url": "https://hidden.example/", "remote_exit_id": exit,
                "display_mode": "webrtc_remote_display", "guarantee_level": "mechanism_microvm",
            });
            super::page_on_own_connection(&serde_json::from_value(input).unwrap())
        };
        for own in [serde_json::Value::Null, "".into(), " ".into()] {
            assert_eq!(page(own).as_deref(), Some("https://hidden.example/"));
        }
        for other in ["exit-one", "not a safe id"] {
            assert_eq!(page(other.into()), None);
        }
    }
}

/// Whether a VPN app made up every address of the page's name. Browser's way
/// out asks none of those. One that hands names to a proxy looks none up here,
/// and then Home does not either.
async fn page_address_is_made_up(data_dir: &FsPath, page: &str) -> bool {
    use reqwest::dns::Resolve as _;
    let looked_up_here = std::env::var_os("ELASTOS_BROWSER_LOCAL_EXIT_CONFIG").is_none()
        && std::fs::read(data_dir.join("config/browser-local-exit.json"))
            .ok()
            .and_then(|raw| serde_json::from_slice::<serde_json::Value>(&raw).ok())
            .is_some_and(|config| config["upstream_http_proxy"].is_null());
    let page = url::Url::parse(page).ok();
    let name = page.as_ref().and_then(url::Url::domain);
    let Some(name) = name
        .filter(|_| looked_up_here)
        .and_then(|name| name.parse().ok())
    else {
        return false;
    };
    let found = crate::tls_provider::listed_names().resolve(name);
    matches!(
        tokio::time::timeout(std::time::Duration::from_secs(2), found).await,
        Ok(Err(error)) if MadeUpAddress::caused(&*error)
    )
}

pub(super) async fn browser_app_summary(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Query(query): Query<BrowserSummaryQuery>,
) -> Response {
    let authority =
        match require_runtime_wallet_authority(&state.data_dir, &headers, &[BROWSER_CAPSULE_ID]) {
            Ok(authority) => authority,
            Err(err) => return system_error_response(err),
        };
    let context = authority.home_launch_context();
    let omit_remote_services = query.omit_remote_services();
    let browser_instance = match browser_instance_id(query.browser_instance) {
        Ok(value) => value,
        Err(message) => return (StatusCode::BAD_REQUEST, message).into_response(),
    };
    let mut engine_adapter =
        browser_engine_summary(state.provider_registry.as_ref(), context.principal_id()).await;
    engine_adapter["remote_services"] = if omit_remote_services {
        serde_json::json!({"state":"available","offers":[]})
    } else {
        browser_remote_engine_summary(&state, &context).await
    };
    let remote_adapters = engine_adapter["remote_services"]["offers"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|offer| offer["launch_available"] == true)
        .flat_map(|offer| {
            offer["selectable_adapters"]
                .as_array()
                .into_iter()
                .flatten()
                .cloned()
        })
        .collect::<Vec<_>>();
    if !remote_adapters.is_empty() {
        let mut adapters = engine_adapter["adapters"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        adapters.extend(remote_adapters);
        engine_adapter["adapters"] = serde_json::json!(adapters);
        engine_adapter["status"] = serde_json::json!("configured");
        engine_adapter["protocol_version"] = serde_json::json!(BROWSER_ENGINE_PROTOCOL_VERSION);
    }
    // This flag describes Runtime's request parser, never a guest capability.
    engine_adapter["display_attach_supported"] = serde_json::json!(true);
    let net = browser_net_summary(&state, &context).await;
    let wallet_accounts = system_wallet_accounts_summary(&state, &authority).await;
    let wallet_status = if wallet_accounts.linked_count > 0 {
        "configured"
    } else {
        "no_accounts"
    };
    Json(BrowserSummaryResponse {
        schema: "elastos.browser.runtime/v1".to_string(),
        app: HomeCapsuleIdentity {
            id: BROWSER_CAPSULE_ID.to_string(),
            route: home_launch_target(&state.data_dir, BROWSER_CAPSULE_ID)
                .map(|target| target.route)
                .unwrap_or_default(),
        },
        sessions: browser_gateway_session_status(
            &state.data_dir,
            context.principal_id(),
            Some(authority.verified_context().launch_id()),
            browser_instance.as_deref(),
        )
        .await,
        principal_id: context.principal_id().to_string(),
        engine_adapter,
        net,
        wallet_bridge: serde_json::json!({
            "status": wallet_status,
            "provider": browser_provider_name("wallet"),
            "injection": "runtime-mediated-eip1193",
            "accounts": wallet_accounts.linked_count,
            "reason": say!("server.browser_pages_receive_only_a_constrained")
        }),
    })
    .into_response()
}

pub(super) async fn browser_app_profile_reset(
    State(state): State<GatewayState>,
    headers: HeaderMap,
) -> Response {
    let context =
        match require_home_launch_token_context(&state.data_dir, &headers, BROWSER_CAPSULE_ID) {
            Ok(context) => context,
            Err(err) => return gateway_provider_error_response("browser", err),
        };
    if let Err(error) = gateway_browser_remote::require_profile_placement(
        &state.data_dir,
        context.principal_id(),
        None,
    ) {
        return (StatusCode::CONFLICT, error.to_string()).into_response();
    }
    let (disk_path, _) = match browser_profile_launch_descriptor(
        &state.data_dir,
        context.principal_id(),
        context.root(),
    ) {
        Ok(profile) => profile,
        Err(err) => return gateway_provider_error_response("browser", err),
    };
    let reset_guard = match crate::api::browser_profile_reset::acquire_profile_reset(
        state.data_dir.clone(),
        disk_path,
    )
    .await
    {
        Ok(guard) => guard,
        Err(err) => return browser_profile_reset_error_response(err),
    };
    if browser_principal_has_live_sessions(&state.data_dir, context.principal_id()).await {
        return (
            StatusCode::CONFLICT,
            say!("server.browser_profile_reset_requires_all_browser"),
        )
            .into_response();
    }
    let removed = match reset_guard.remove().await {
        Ok(removed) => removed,
        Err(err) => return browser_profile_reset_error_response(err),
    };
    Json(serde_json::json!({
        "schema": "elastos.browser.profile-reset/v1",
        "status": "ok",
        "profile": {
            "schema": "elastos.browser.profile/v1",
            "scope": "active_principal",
            "storage": BROWSER_PROFILE_STORAGE,
            "storage_posture": BROWSER_PROFILE_STORAGE_POSTURE,
            "protected_storage": false,
            "encrypted": false,
            "recoverable": false,
            "recovery": BROWSER_PROFILE_RECOVERY,
            "uri": "localhost://Users/self/BrowserProfiles/default/profile.ext4",
            "reset": "whole_profile",
        },
        "removed_profile_disk": removed,
    }))
    .into_response()
}

/// Where the app keeps the person's display and way out, beside the stored
/// data of their websites. A reset leaves it: it is a choice, no trace.
#[cfg(unix)]
pub(super) fn browser_choice_path(
    data_dir: &FsPath,
    context: &HomeLaunchTokenContext,
) -> anyhow::Result<PathBuf> {
    let (disk, _) =
        browser_profile_launch_descriptor(data_dir, context.principal_id(), context.root())?;
    Ok(disk.with_file_name("choice.json"))
}

fn browser_profile_launch_descriptor(
    data_dir: &FsPath,
    principal_id: &str,
    root: &crate::auth::ResolvedPrincipalRoot,
) -> anyhow::Result<(PathBuf, serde_json::Value)> {
    let Some(profile_key) = elastos_common::browser_profile_key_from_value(principal_id) else {
        anyhow::bail!("Browser launch requires a principal profile key");
    };
    let principal_root = root.localhost_root();
    let profile_uri = format!("{principal_root}/BrowserProfiles/default/profile.ext4");
    let disk_path = crate::api::browser_profile_reset::profile_disk(data_dir, &profile_uri)?;
    let disk_path_text = disk_path
        .to_str()
        .ok_or_else(|| anyhow::anyhow!("Browser profile disk path must be UTF-8"))?
        .to_string();
    Ok((
        disk_path,
        serde_json::to_value(BrowserProfileDescriptor {
            schema: "elastos.browser.profile/v1".to_string(),
            scope: "active_principal".to_string(),
            storage: BROWSER_PROFILE_STORAGE.to_string(),
            storage_posture: BROWSER_PROFILE_STORAGE_POSTURE.to_string(),
            protected_storage: false,
            encrypted: false,
            recoverable: false,
            recovery: BROWSER_PROFILE_RECOVERY.to_string(),
            uri: profile_uri,
            public_uri: "localhost://Users/self/BrowserProfiles/default/profile.ext4".to_string(),
            profile_key,
            disk_path: disk_path_text,
            reset: "whole_profile".to_string(),
        })?,
    ))
}

pub(super) async fn browser_app_open(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Json(input): Json<BrowserOpenRequest>,
) -> Response {
    let authority =
        match require_runtime_wallet_authority(&state.data_dir, &headers, &[BROWSER_CAPSULE_ID]) {
            Ok(authority) => authority,
            Err(err) => return gateway_provider_error_response("browser", err),
        };
    if let Err(error) =
        gateway_browser_internet::effect_for_authority(&state, &authority, true).await
    {
        return BrowserOpenFailure::permission(&state, &input, error).into_response();
    }
    let context = authority.home_launch_context();
    let home_token = home_launch_token_header(&headers);
    let request_origin = match browser_request_origin(&headers) {
        Ok(origin) => Some(origin),
        Err(err) => {
            return BrowserOpenFailure::request("invalid gateway origin", err).into_response()
        }
    };
    let page = page_on_own_connection(&input);
    if input.async_open {
        let owner_launch_id = authority.verified_context().launch_id();
        let browser_instance = match browser_instance_id(input.browser_instance.clone()) {
            Ok(value) => value,
            Err(message) => {
                return BrowserOpenFailure::request(
                    "invalid Browser instance binding",
                    anyhow::anyhow!(message),
                )
                .into_response()
            }
        };
        let intent_hash = browser_open_intent_hash(&input);
        let reservation = match create_browser_open_job(
            &state.data_dir,
            context.principal_id(),
            owner_launch_id,
            browser_instance.as_deref(),
            &intent_hash,
        )
        .await
        {
            Ok(reservation) => reservation,
            Err((status, message)) => return (status, message).into_response(),
        };
        let job = reservation.handle;
        let open_id = job.id.clone();
        if reservation.should_spawn {
            let state_for_task = state.clone();
            tokio::spawn(async move {
                match execute_browser_open(
                    &state_for_task,
                    context,
                    authority,
                    input,
                    home_token,
                    request_origin,
                    &crate::setup::detect_platform(),
                )
                .await
                {
                    Ok(result) => complete_browser_open_job(&job, result).await,
                    Err(error) => {
                        let error = error
                            .or_hidden_address(&state_for_task.data_dir, page.as_deref())
                            .await;
                        fail_browser_open_job(&job, error.status_value()).await
                    }
                }
            });
        }
        return (
            StatusCode::ACCEPTED,
            Json(serde_json::json!({
                "schema": "elastos.browser.open-accepted/v1",
                "status": "pending",
                "open_id": open_id,
                "status_url": format!("/api/apps/browser/open/{open_id}"),
            })),
        )
            .into_response();
    }
    match execute_browser_open(
        &state,
        context,
        authority,
        input,
        home_token,
        request_origin,
        &crate::setup::detect_platform(),
    )
    .await
    {
        Ok(result) => Json(result).into_response(),
        Err(error) => error
            .or_hidden_address(&state.data_dir, page.as_deref())
            .await
            .into_response(),
    }
}

pub(super) async fn browser_app_open_status(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Path(open_id): Path<String>,
) -> Response {
    let authority =
        match require_runtime_wallet_authority(&state.data_dir, &headers, &[BROWSER_CAPSULE_ID]) {
            Ok(authority) => authority,
            Err(err) => return gateway_provider_error_response("browser", err),
        };
    let context = authority.home_launch_context();
    let owner_launch_id = authority.verified_context().launch_id();
    if !is_safe_runtime_id(&open_id) {
        return (StatusCode::BAD_REQUEST, "invalid Browser open id").into_response();
    }
    let Some(snapshot) = browser_open_job_for_owner(
        &state.data_dir,
        &open_id,
        context.principal_id(),
        owner_launch_id,
    )
    .await
    else {
        return (StatusCode::NOT_FOUND, "Browser open job not found").into_response();
    };
    Json(browser_open_status_value(&open_id, snapshot)).into_response()
}

fn browser_open_intent_hash(input: &BrowserOpenRequest) -> String {
    let intent = serde_json::json!({
        "url": input.url.trim(),
        "reason": input.reason.as_deref().map(str::trim).filter(|value| !value.is_empty()),
        "remote_exit_id": input.remote_exit_id.as_deref().map(str::trim).filter(|value| !value.is_empty()),
        "adapter_id": input.adapter_id.as_deref().map(str::trim).filter(|value| !value.is_empty()),
        "browser_instance": input.browser_instance.as_deref().map(str::trim).filter(|value| !value.is_empty()),
        "viewport": input.viewport.as_ref().map(|viewport| serde_json::json!({
            "width": viewport.width,
            "height": viewport.height,
        })),
        "display_mode": input.display_mode.as_str(),
        "guarantee_level": input.guarantee_level.as_str(),
    });
    let canonical = serde_json::to_vec(&intent).unwrap_or_default();
    hex::encode(Sha256::digest(canonical))
}

fn browser_open_status_value(open_id: &str, snapshot: BrowserOpenJobSnapshot) -> serde_json::Value {
    match snapshot {
        BrowserOpenJobSnapshot::Pending => serde_json::json!({
            "schema": "elastos.browser.open-status/v1",
            "open_id": open_id,
            "status": "pending",
        }),
        BrowserOpenJobSnapshot::Completed(result) => serde_json::json!({
            "schema": "elastos.browser.open-status/v1",
            "open_id": open_id,
            "status": "completed",
            "result": result,
        }),
        BrowserOpenJobSnapshot::Failed(error) => serde_json::json!({
            "schema": "elastos.browser.open-status/v1",
            "open_id": open_id,
            "status": "failed",
            "error": error,
        }),
    }
}

fn browser_host_setup_failure(
    data: &std::path::Path,
    platform: &str,
    adapter_id: Option<&str>,
) -> Option<BrowserOpenFailure> {
    if !crate::setup::names_own_browser_engine(data, adapter_id) {
        return None;
    }
    crate::setup::host_setup_message(data, platform)
        .map(|message| BrowserOpenFailure::host_setup(message, anyhow::anyhow!(message)))
}

/// This computer's own Engine cannot be used. Names the tool that keeps it from
/// starting, or says that Home has to start again. `None` leaves the general
/// answer: the cause is another one, or it is gone by now.
async fn own_engine_failure(
    data_dir: &FsPath,
    registry: &ProviderRegistry,
    platform: &str,
    adapter_id: Option<&str>,
    error: &BrowserCompatibilityError,
    tools_read: &crate::setup::BrowserToolsRead,
) -> Option<BrowserOpenFailure> {
    let refused = matches!(
        error,
        BrowserCompatibilityError::EngineUnavailable
            | BrowserCompatibilityError::EngineNotReady {
                reason: BrowserEngineReadinessReason::ArtifactInvalid
            }
    );
    if !refused || !crate::setup::names_own_browser_engine(data_dir, adapter_id) {
        return None;
    }
    match crate::setup::admit_browser_host_use(data_dir, tools_read).await {
        Err(error) => BrowserOpenFailure::changed_tool(error).ok(),
        Ok(()) if !crate::setup::own_browser_engine_selected(data_dir, platform) => None,
        Ok(()) => {
            let running = registry.sub_provider_schemes().await;
            let stopped = !running.iter().any(|name| name == "browser-engine");
            stopped.then(|| {
                let message = crate::setup::BROWSER_NEEDS_A_START;
                BrowserOpenFailure::host_setup(message, anyhow::anyhow!(message))
            })
        }
    }
}

pub(in crate::api::gateway) async fn execute_browser_open(
    state: &GatewayState,
    context: HomeLaunchTokenContext,
    authority: RuntimeWalletAuthority,
    input: BrowserOpenRequest,
    home_token: Option<String>,
    request_origin: Option<String>,
    platform: &str,
) -> Result<serde_json::Value, BrowserOpenFailure> {
    let internet = gateway_browser_internet::effect_for_authority(state, &authority, true)
        .await
        .map_err(|error| BrowserOpenFailure::permission(state, &input, error))?;
    let BrowserOpenRequest {
        url: requested_url,
        reason,
        remote_exit_id,
        adapter_id,
        browser_instance,
        viewport,
        viewer,
        display_mode,
        guarantee_level,
        async_open: _,
    } = input;
    let (url, target) = match browser_url_to_stream_target(&requested_url) {
        Ok(value) => value,
        Err(err) => {
            return Err(BrowserOpenFailure::request(
                say!("server.only_http_and_https_addresses_with_a_host_and"),
                err,
            ))
        }
    };
    if let Err(err) = validate_browser_launch_contract(display_mode, guarantee_level) {
        return Err(BrowserOpenFailure::request(
            say!("server.browser_requires_a_vm_engine_and_a_webrtc"),
            err,
        ));
    }
    let requested_adapter_id = match browser_engine_adapter_id(adapter_id) {
        Ok(value) => value,
        Err(message) => {
            return Err(BrowserOpenFailure::request(
                "invalid adapter_id",
                anyhow::anyhow!(message),
            ))
        }
    };
    let tools_read = crate::setup::BrowserToolsRead::of_opening(&state.data_dir);
    let data = &state.data_dir;
    if crate::setup::names_own_browser_engine(data, requested_adapter_id.as_deref()) {
        crate::setup::repair_browser_host_components_for_open(data, platform, &tools_read)
            .await
            .map_err(BrowserOpenFailure::own_engine)?;
    }
    if let Some(failure) =
        browser_host_setup_failure(&state.data_dir, platform, requested_adapter_id.as_deref())
    {
        return Err(failure);
    }
    let registry = match state.provider_registry.as_ref().cloned() {
        Some(registry) => registry,
        None => {
            return Err(BrowserOpenFailure::provider(
                "browser",
                anyhow::anyhow!("browser providers unavailable"),
            ));
        }
    };
    cleanup_stale_browser_pages(state).await;
    let reason = reason
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| "open browser page".to_string());
    let open_request_id = browser_effect_request_id("open", &url);
    let stream_nonce = browser_stream_nonce(&open_request_id);
    let remote_exit_id = match browser_remote_exit_id(remote_exit_id) {
        Ok(value) => value,
        Err(message) => {
            return Err(BrowserOpenFailure::request(
                "invalid remote_exit_id",
                anyhow::anyhow!(message),
            ))
        }
    };
    let browser_instance = match browser_instance_id(browser_instance) {
        Ok(value) => value,
        Err(message) => {
            return Err(BrowserOpenFailure::request(
                "invalid Browser instance binding",
                anyhow::anyhow!(message),
            ))
        }
    };
    let viewport = match viewport {
        Some(viewport) => match browser_viewport_value(viewport) {
            Ok(value) => Some(value),
            Err(err) => {
                return Err(BrowserOpenFailure::request(
                    say!("server.browser_viewport_must_be_within_320x240_and"),
                    err,
                ))
            }
        },
        None => None,
    };
    let (remote_choice, viewer) =
        match gateway_browser_remote::select(
            state,
            &context,
            requested_adapter_id.as_deref(),
            display_mode,
            guarantee_level,
        )
        .await
        {
            Ok(Some((choice, takes_viewer))) => (Some(choice), viewer.filter(|_| takes_viewer)),
            Ok(None) => (None, viewer),
            Err(error) => {
                if let Some(transfer) =
                    error.downcast_ref::<gateway_browser_remote::ProfileTransferRequired>()
                {
                    return Err(BrowserOpenFailure::message(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    BrowserOpenFailureCode::ProfileTransferRequired,
                    match transfer {
                        gateway_browser_remote::ProfileTransferRequired::OwningRuntime =>
                            say!("server.this_browser_profile_requires_an_approved"),
                        gateway_browser_remote::ProfileTransferRequired::BeforeRemotePlacement =>
                            say!("server.this_browser_profile_requires_an_approved_2"),
                    },
                    error,
                ));
                }
                return Err(BrowserOpenFailure::provider("browser-engine", error));
            }
        };
    let viewer = viewer.map(|viewer| viewer.checked());
    let engine_route_provider = if let Some(choice) = &remote_choice {
        choice.2.clone()
    } else {
        match registry
            .registration_for_uri("localhost://browser-engine/launch")
            .await
        {
            Some(registration) => registration.provider,
            // Home gives this computer's Engine its route when it starts, and
            // only then.
            None => {
                let named = own_engine_failure(
                    &state.data_dir,
                    registry.as_ref(),
                    platform,
                    requested_adapter_id.as_deref(),
                    &BrowserCompatibilityError::EngineUnavailable,
                    &tools_read,
                );
                return Err(named.await.unwrap_or_else(|| {
                    BrowserOpenFailure::provider(
                        "browser-engine",
                        anyhow::anyhow!("Browser Engine provider route is unavailable"),
                    )
                }));
            }
        }
    };
    let check = EngineHostCheck {
        read: tools_read.clone(),
        ..Default::default()
    };
    let resolved_adapter = if let Some(choice) = &remote_choice {
        Ok((choice.1.clone(), None))
    } else {
        resolve_browser_engine_adapter(
            registry.as_ref(),
            &state.data_dir,
            context.principal_id(),
            requested_adapter_id.as_deref(),
            display_mode,
            guarantee_level,
            &check,
        )
        .await
    };
    let (adapter_id, verified_rootfs) = match resolved_adapter {
        Ok(adapter_id) => adapter_id,
        // The image can only be loaded once the update lets go of the installation.
        Err(
            error @ BrowserCompatibilityError::EngineNotReady {
                reason: BrowserEngineReadinessReason::PreparationRequired,
            },
        ) if crate::update_controller::restart_is_coming(&state.data_dir, GATEWAY_VERSION) => {
            return Err(BrowserOpenFailure::update_finishing(error.into()));
        }
        Err(error) => {
            if let Some(tool) = check.refused.into_inner() {
                return Err(BrowserOpenFailure::own_engine(tool.into()));
            }
            let named = own_engine_failure(
                &state.data_dir,
                registry.as_ref(),
                platform,
                requested_adapter_id.as_deref(),
                &error,
                &tools_read,
            );
            if let Some(failure) = named.await {
                return Err(failure);
            }
            return Err(BrowserOpenFailure::new(
                StatusCode::BAD_REQUEST,
                BrowserOpenFailureBody::Compatibility(error.clone()),
                error.into(),
            ));
        }
    };
    let (_, mut profile) = match browser_profile_launch_descriptor(
        &state.data_dir,
        context.principal_id(),
        context.root(),
    ) {
        Ok(profile) => profile,
        Err(err) => return Err(BrowserOpenFailure::provider("browser", err)),
    };
    // Before anything is started for the page, because the first time can take
    // some seconds. The disk of a page on another computer is not here.
    let disk_key = match remote_choice {
        Some(_) => None,
        None => profile_under_lock(&state.data_dir, &mut profile)
            .await
            .map_err(BrowserOpenFailure::profile_lock)?,
    };
    let profile_key = profile
        .get("profile_key")
        .and_then(|value| value.as_str())
        .unwrap_or_default();
    let lifecycle = BrowserLaunchLifecycle {
        owner_launch_id: authority.verified_context().launch_id().to_string(),
        browser_instance: browser_instance.clone(),
        url: url.clone(),
        exit_id: browser_lifecycle_exit_id(remote_exit_id.as_deref()),
        engine_route_provider: engine_route_provider.clone(),
        selected_engine_adapter: Some(adapter_id.clone()),
        service_selection: Some(BrowserServiceSelection::from_request(
            requested_adapter_id,
            remote_exit_id.clone(),
        )),
        profile_key_hash: browser_lifecycle_hash(profile_key),
        vm_key_hash: browser_lifecycle_vm_key_hash(&[
            profile_key,
            remote_exit_id.as_deref().unwrap_or("local-runtime"),
            &adapter_id,
            display_mode.as_str(),
            guarantee_level.as_str(),
            &target,
        ]),
    };
    let launch_reservation =
        match reserve_browser_launch(&state.data_dir, context.principal_id(), lifecycle).await {
            Ok(reservation) => reservation,
            Err((status, message)) => return Err(BrowserOpenFailure::runtime(status, message)),
        };
    if let Err((status, message)) = append_browser_effect_audit_or_500(
        &state.data_dir,
        BrowserEffectAuditInput {
            event_type: "browser.open.requested",
            principal_id: context.principal_id(),
            session_id: context.session_id(),
            request_id: &open_request_id,
            result: "requested",
            method: display_mode.as_str(),
            resource: &target,
            page_url: &url,
            origin: request_origin.as_deref(),
            decision: "runtime_net_exit_policy",
        },
    ) {
        release_browser_launch(&launch_reservation).await;
        return Err(BrowserOpenFailure::runtime(status, message));
    }
    let local_exit = if remote_exit_id.is_none() {
        match crate::carrier::BrowserExitPermit::admit(&state.data_dir) {
            Ok(permit) => Some(permit),
            Err(error) => {
                release_browser_launch(&launch_reservation).await;
                return Err(BrowserOpenFailure::runtime(
                    StatusCode::FORBIDDEN,
                    error.to_string(),
                ));
            }
        }
    } else {
        None
    };
    mark_browser_launch_preparing_image(&launch_reservation).await;
    let stream_request = serde_json::json!({
        "op": "stream",
        "target": target,
        "principal_id": context.principal_id().to_string(),
        "reason": reason.clone(),
        "stream_nonce": stream_nonce,
        "remote_exit_id": remote_exit_id,
    });
    let stream_session = match internet
        .fence
        .scope(browser_reserve_stream_session(
            state,
            registry.as_ref(),
            &stream_request,
        ))
        .await
    {
        Ok(receipt) => receipt,
        Err((provider, err)) => {
            release_browser_launch(&launch_reservation).await;
            let mut failure = BrowserOpenFailure::provider(provider, err);
            if failure.public.status == StatusCode::FORBIDDEN {
                failure.public.body = BrowserOpenFailureBody::ExitPolicy {
                    host: url::Url::parse(&url)
                        .expect("validated Browser URL")
                        .host_str()
                        .expect("validated Browser host")
                        .to_owned(),
                };
            }
            return Err(failure);
        }
    };
    let stream_cleanup = browser_stream_cleanup(&stream_session);
    let stream_session = match attach_browser_stream_with_permit(
        &state.data_dir,
        local_exit,
        stream_session,
        state.carrier_endpoint.as_ref(),
        internet.clone(),
    )
    .await
    {
        Ok(receipt) => receipt,
        Err(err) => {
            let outcome = release_browser_open_resources(
                state,
                &launch_reservation,
                stream_cleanup.clone(),
                false,
            )
            .await;
            return Err(BrowserOpenFailure::provider("browser", err).with_outcome(outcome));
        }
    };
    let engine_stream_id = match stream_session
        .get("stream_id")
        .and_then(serde_json::Value::as_str)
    {
        Some(stream_id) => stream_id.to_string(),
        None => {
            let outcome = release_browser_open_resources(
                state,
                &launch_reservation,
                stream_cleanup.clone(),
                false,
            )
            .await;
            return Err(BrowserOpenFailure::provider(
                "browser",
                anyhow::anyhow!("Browser stream session omitted its exact stream identity"),
            )
            .with_outcome(outcome));
        }
    };
    let mut remote_viewer = None;
    let prepared_transport = if let Some(choice) = &remote_choice {
        internet.fence.scope(gateway_browser_remote::prepare_consumer(state, choice, &launch_reservation, context.principal_id(),
            &profile, &stream_session, &serde_json::json!({"url":url,"viewport":viewport,"viewer":viewer,"display_mode":display_mode,"guarantee_level":guarantee_level,
                "owner_launch_id":authority.verified_context().launch_id(),"browser_instance":browser_instance}))).await
            .map(|(transport, viewer)| {remote_viewer = Some(viewer); Some(transport)})
    } else {
        prepare_browser_vz_transport_launch(
            &state.data_dir,
            BrowserVzTransportLaunchBinding {
                generation: launch_reservation.generation(),
                page_id: launch_reservation.page_id(),
                vm_id: launch_reservation.vm_id(),
                principal_id: context.principal_id(),
                egress_stream_id: &engine_stream_id,
                egress_target: &target,
                egress_runtime_socket_path: stream_session
                    .pointer("/adapter_ipc/runtime_stream_path")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default(),
            },
        )
        .map_err(anyhow::Error::msg)
    };
    let vz_transport_launch = match prepared_transport {
        Ok(launch) => launch.map(|launch| launch.with_disk_key(disk_key)),
        Err(error) => {
            let outcome = release_browser_open_resources(
                state,
                &launch_reservation,
                stream_cleanup.clone(),
                false,
            )
            .await;
            return Err(BrowserOpenFailure::provider("browser", error).with_outcome(outcome));
        }
    };
    if let Some(transport) = vz_transport_launch.as_ref() {
        if let Err(message) = bind_browser_vz_transport_authority(
            &state.data_dir,
            &launch_reservation,
            &engine_stream_id,
            stream_cleanup.clone(),
            transport.authority.clone(),
        )
        .await
        {
            let outcome = release_browser_open_resources(
                state,
                &launch_reservation,
                stream_cleanup.clone(),
                false,
            )
            .await;
            return Err(
                BrowserOpenFailure::provider("browser", anyhow::anyhow!(message))
                    .with_outcome(outcome),
            );
        }
        let session_ended = internet.cancelled.clone();
        if let Err(err) = if remote_choice.is_none() {
            spawn_browser_vz_fixed_media_listener(&transport.authority, Some(session_ended)).await
        } else {
            crate::carrier::browser_engine_media::end_ingress_with_session(
                &state.data_dir,
                launch_reservation.page_id(),
                session_ended,
            )
            .await;
            Ok(())
        } {
            let outcome = release_browser_open_resources(
                state,
                &launch_reservation,
                stream_cleanup.clone(),
                false,
            )
            .await;
            return Err(BrowserOpenFailure::provider("browser", err).with_outcome(outcome));
        }
    }
    let engine_stream_session = browser_engine_stream_session(&stream_session);
    // The machine runs web pages, so it gets a key for its page's Wallet calls
    // and never the token that opens all of Browser in Home.
    let wallet_key = match home_token.as_deref() {
        Some(token) => {
            issue_browser_wallet_key(
                &launch_reservation,
                token,
                stream_session
                    .pointer("/adapter_ipc/runtime_stream_path")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default(),
                browser_wallet_home_port(request_origin.as_deref()),
            )
            .await
        }
        None => None,
    };
    let wallet = browser_wallet_bridge_payload(
        state,
        &context,
        &authority,
        wallet_key.as_ref().map(|key| key.as_str()),
        request_origin.as_deref(),
    )
    .await;
    let mut engine_launch_request = serde_json::json!({
        "url": url.clone(),
        "stream_session": engine_stream_session,
        "lifecycle_generation": launch_reservation.generation(),
        "principal_id": context.principal_id().to_string(),
        "reason": reason.clone(),
        "profile": profile,
        "wallet": wallet,
        "viewport": viewport,
        "display_mode": display_mode,
        "guarantee_level": guarantee_level,
        "adapter_id": adapter_id,
    });
    if let Some(viewer) = viewer {
        engine_launch_request["viewer"] = serde_json::json!(viewer);
    }
    if let Some(transport) = vz_transport_launch.as_ref() {
        engine_launch_request["page_id"] = serde_json::json!(launch_reservation.page_id());
        engine_launch_request["vm_id"] = serde_json::json!(launch_reservation.vm_id());
        engine_launch_request["transport_authority"] = transport.authority.clone();
        engine_launch_request["transport_secret"] = transport.secret.clone();
    }
    mark_browser_launch_starting_vm(&launch_reservation).await;
    let engine_call = match local_launch_call(engine_launch_request, verified_rootfs) {
        Ok(call) => call,
        Err((status, message)) => {
            mark_browser_launch_failed(&launch_reservation, message.clone()).await;
            let outcome = release_browser_open_resources(
                state,
                &launch_reservation,
                stream_cleanup.clone(),
                false,
            )
            .await;
            return Err(BrowserOpenFailure::runtime(status, message).with_outcome(outcome));
        }
    };
    if remote_choice.is_none() {
        // The image and the streams were prepared since the last check.
        if let Err(error) = crate::setup::admit_browser_host_use(&state.data_dir, &tools_read).await
        {
            mark_browser_launch_failed(&launch_reservation, error.to_string()).await;
            let outcome = release_browser_open_resources(
                state,
                &launch_reservation,
                stream_cleanup.clone(),
                false,
            )
            .await;
            return Err(BrowserOpenFailure::own_engine(error).with_outcome(outcome));
        }
    }
    if vz_transport_launch.is_some() {
        if let Err(message) = mark_browser_vz_transport_dispatched(
            &state.data_dir,
            &launch_reservation,
            &engine_stream_id,
        )
        .await
        {
            let outcome = release_browser_open_resources(
                state,
                &launch_reservation,
                stream_cleanup.clone(),
                false,
            )
            .await;
            return Err(
                BrowserOpenFailure::provider("browser", anyhow::anyhow!(message))
                    .with_outcome(outcome),
            );
        }
    }
    let engine_response = match internet
        .fence
        .scope(browser_provider_resource_result(state, engine_call))
        .await
    {
        Ok(value) => value,
        Err(failure) => {
            let message = format!("{:#}", failure.diagnostic);
            let outcome = reconcile_dispatched_browser_launch_failure(
                state,
                &launch_reservation,
                context.principal_id(),
                authority.verified_context().launch_id(),
                &engine_stream_id,
                stream_cleanup.clone(),
                &message,
            )
            .await;
            return Err(
                BrowserOpenFailure::engine(failure.status, failure.diagnostic)
                    .with_outcome(outcome),
            );
        }
    };
    if engine_response
        .get("status")
        .and_then(|value| value.as_str())
        == Some("error")
    {
        let code = engine_response
            .get("code")
            .and_then(|value| value.as_str())
            .unwrap_or("provider_error");
        let message = engine_response
            .get("message")
            .and_then(|value| value.as_str())
            .unwrap_or(say!("server.browser_engine_adapter_rejected_page_launch"));
        let exact_did_not_act = consume_browser_vz_did_not_act_settlement(
            state,
            &launch_reservation,
            &engine_stream_id,
            stream_cleanup.clone(),
            &engine_response,
        )
        .await;
        if let Some(refusal) = engine_response
            .get("refusal")
            .and_then(elastos_common::browser_protocol::BrowserLaunchRefusal::from_value)
        {
            let outcome = match exact_did_not_act {
                Some(outcome) => outcome,
                None => {
                    reconcile_dispatched_browser_launch_failure(
                        state,
                        &launch_reservation,
                        context.principal_id(),
                        authority.verified_context().launch_id(),
                        &engine_stream_id,
                        stream_cleanup.clone(),
                        say!("server.browser_launch_refused_2"),
                    )
                    .await
                }
            };
            return Err(BrowserOpenFailure::new(
                StatusCode::SERVICE_UNAVAILABLE,
                BrowserOpenFailureBody::Refused(refusal),
                anyhow::anyhow!(message.to_string()),
            )
            .with_outcome(outcome));
        }
        if matches!(
            code,
            "engine_unavailable" | "byte_transport_unavailable" | "display_session_unavailable"
        ) {
            let outcome = match exact_did_not_act {
                Some(outcome) => outcome,
                None => {
                    reconcile_dispatched_browser_launch_failure(
                        state,
                        &launch_reservation,
                        context.principal_id(),
                        authority.verified_context().launch_id(),
                        &engine_stream_id,
                        stream_cleanup.clone(),
                        message,
                    )
                    .await
                }
            };
            return Err(BrowserOpenFailure::engine_provider(format!(
                "browser-engine provider unavailable: {message}",
            ))
            .with_outcome(outcome));
        }
        if let Some(public_code) = BrowserOpenFailureCode::capacity(code) {
            let outcome = match exact_did_not_act {
                Some(outcome) => outcome,
                None => {
                    reconcile_dispatched_browser_launch_failure(
                        state,
                        &launch_reservation,
                        context.principal_id(),
                        authority.verified_context().launch_id(),
                        &engine_stream_id,
                        stream_cleanup.clone(),
                        message,
                    )
                    .await
                }
            };
            return Err(BrowserOpenFailure::message(
                StatusCode::SERVICE_UNAVAILABLE,
                public_code,
                say!("server.browser_launch_refused"),
                anyhow::anyhow!(message.to_string()),
            )
            .with_outcome(outcome));
        }
        let outcome = match exact_did_not_act {
            Some(outcome) => outcome,
            None => {
                reconcile_dispatched_browser_launch_failure(
                    state,
                    &launch_reservation,
                    context.principal_id(),
                    authority.verified_context().launch_id(),
                    &engine_stream_id,
                    stream_cleanup.clone(),
                    message,
                )
                .await
            }
        };
        let failure = remote_choice
            .as_ref()
            .and_then(|_| BrowserOpenFailure::remote_tool(&engine_response))
            .unwrap_or_else(|| BrowserOpenFailure::engine_provider(message));
        return Err(failure.with_outcome(outcome));
    }
    if let Some(message) = provider_response_error_message(&engine_response) {
        let outcome = reconcile_dispatched_browser_launch_failure(
            state,
            &launch_reservation,
            context.principal_id(),
            authority.verified_context().launch_id(),
            &engine_stream_id,
            stream_cleanup.clone(),
            &message,
        )
        .await;
        return Err(BrowserOpenFailure::engine_provider(message).with_outcome(outcome));
    }
    let raw_engine_page = match provider_response_data(&engine_response) {
        Some(data) => data,
        None => {
            let message = "browser-engine provider returned an invalid launch response";
            let outcome = reconcile_dispatched_browser_launch_failure(
                state,
                &launch_reservation,
                context.principal_id(),
                authority.verified_context().launch_id(),
                &engine_stream_id,
                stream_cleanup.clone(),
                message,
            )
            .await;
            return Err(
                BrowserOpenFailure::provider("browser-engine", anyhow::anyhow!(message))
                    .with_outcome(outcome),
            );
        }
    };
    let engine_page = match validate_browser_engine_page(
        raw_engine_page.clone(),
        display_mode,
        guarantee_level,
    ) {
        Ok(data) => data,
        Err(err) => {
            let outcome = reconcile_dispatched_browser_launch_failure(
                state,
                &launch_reservation,
                context.principal_id(),
                authority.verified_context().launch_id(),
                &engine_stream_id,
                stream_cleanup.clone(),
                &err.to_string(),
            )
            .await;
            return Err(BrowserOpenFailure::provider("browser-engine", err).with_outcome(outcome));
        }
    };
    let Some(page_id) = engine_page.get("page_id").and_then(|value| value.as_str()) else {
        let message = "browser-engine provider returned page without page_id";
        let outcome = reconcile_dispatched_browser_launch_failure(
            state,
            &launch_reservation,
            context.principal_id(),
            authority.verified_context().launch_id(),
            &engine_stream_id,
            stream_cleanup.clone(),
            message,
        )
        .await;
        return Err(
            BrowserOpenFailure::provider("browser-engine", anyhow::anyhow!(message))
                .with_outcome(outcome),
        );
    };
    let Some(engine_adapter) = engine_page.get("adapter").and_then(|value| value.as_str()) else {
        let message = "browser-engine provider returned page without adapter binding";
        let outcome = reconcile_dispatched_browser_launch_failure(
            state,
            &launch_reservation,
            context.principal_id(),
            authority.verified_context().launch_id(),
            &engine_stream_id,
            stream_cleanup.clone(),
            message,
        )
        .await;
        return Err(
            BrowserOpenFailure::provider("browser-engine", anyhow::anyhow!(message))
                .with_outcome(outcome),
        );
    };
    let Some(engine) = engine_page.get("engine").and_then(|value| value.as_str()) else {
        let message = "browser-engine provider returned page without engine binding";
        let outcome = reconcile_dispatched_browser_launch_failure(
            state,
            &launch_reservation,
            context.principal_id(),
            authority.verified_context().launch_id(),
            &engine_stream_id,
            stream_cleanup.clone(),
            message,
        )
        .await;
        return Err(
            BrowserOpenFailure::provider("browser-engine", anyhow::anyhow!(message))
                .with_outcome(outcome),
        );
    };
    let Some(engine_provider) = engine_page.get("provider").and_then(|value| value.as_str()) else {
        let message = "browser-engine provider omitted provider identity";
        let outcome = reconcile_dispatched_browser_launch_failure(
            state,
            &launch_reservation,
            context.principal_id(),
            authority.verified_context().launch_id(),
            &engine_stream_id,
            stream_cleanup.clone(),
            message,
        )
        .await;
        return Err(
            BrowserOpenFailure::provider("browser-engine", anyhow::anyhow!(message))
                .with_outcome(outcome),
        );
    };
    let Some(engine_protocol_version) = engine_page
        .get("protocol_version")
        .and_then(|value| value.as_str())
    else {
        let message = "browser-engine provider omitted protocol version";
        let outcome = reconcile_dispatched_browser_launch_failure(
            state,
            &launch_reservation,
            context.principal_id(),
            authority.verified_context().launch_id(),
            &engine_stream_id,
            stream_cleanup.clone(),
            message,
        )
        .await;
        return Err(
            BrowserOpenFailure::provider("browser-engine", anyhow::anyhow!(message))
                .with_outcome(outcome),
        );
    };
    if !is_safe_runtime_id(page_id)
        || vz_transport_launch
            .as_ref()
            .is_some_and(|_| page_id != launch_reservation.page_id())
        || engine_provider != BROWSER_ENGINE_PROVIDER_ID
        || engine_protocol_version != BROWSER_ENGINE_PROTOCOL_VERSION
        || !is_safe_runtime_id(engine_adapter)
        || !is_safe_runtime_id(engine)
    {
        let message = "browser-engine provider returned an unsafe lifecycle binding";
        let outcome = reconcile_dispatched_browser_launch_failure(
            state,
            &launch_reservation,
            context.principal_id(),
            authority.verified_context().launch_id(),
            &engine_stream_id,
            stream_cleanup.clone(),
            message,
        )
        .await;
        return Err(
            BrowserOpenFailure::provider("browser-engine", anyhow::anyhow!(message))
                .with_outcome(outcome),
        );
    }
    let public_transport_proof = if let Some(transport) = vz_transport_launch.as_ref() {
        match browser_vz_public_transport_proof(
            &transport.authority,
            raw_engine_page
                .get("transport_receipt")
                .unwrap_or(&serde_json::Value::Null),
        ) {
            Ok(proof) => Some(proof),
            Err(message) => {
                let outcome = reconcile_dispatched_browser_launch_failure(
                    state,
                    &launch_reservation,
                    context.principal_id(),
                    authority.verified_context().launch_id(),
                    &engine_stream_id,
                    stream_cleanup.clone(),
                    &message,
                )
                .await;
                return Err(BrowserOpenFailure::provider(
                    "browser-engine",
                    anyhow::anyhow!(message),
                )
                .with_outcome(outcome));
            }
        }
    } else {
        None
    };
    let provider_cleanup = match browser_provider_cleanup_binding(
        &raw_engine_page,
        launch_reservation.generation(),
        page_id,
        engine_adapter,
        engine,
        engine_page
            .get("stream_id")
            .and_then(|value| value.as_str()),
        vz_transport_launch
            .as_ref()
            .map(|transport| &transport.authority),
    ) {
        Ok(binding) => binding,
        Err(message) => {
            let outcome = reconcile_dispatched_browser_launch_failure(
                state,
                &launch_reservation,
                context.principal_id(),
                authority.verified_context().launch_id(),
                &engine_stream_id,
                stream_cleanup.clone(),
                &message,
            )
            .await;
            return Err(
                BrowserOpenFailure::provider("browser-engine", anyhow::anyhow!(message))
                    .with_outcome(outcome),
            );
        }
    };
    let mut browser_page = engine_page.clone();
    if let Some(page) = browser_page.as_object_mut() {
        page.remove("runtime_cleanup");
        page.remove("transport_authority");
        page.remove("transport_receipt");
        if let Some(proof) = public_transport_proof {
            page.insert("transport_proof".to_string(), proof);
        }
    }
    let viewer_turn_capability = if let Some(viewer) = remote_viewer {
        Some(viewer)
    } else if let Some(transport) = vz_transport_launch.as_ref() {
        match browser_vz_viewer_turn_capability(&transport.authority, &transport.secret) {
            Ok(capability) => Some(capability),
            Err(message) => {
                let outcome = reconcile_dispatched_browser_launch_failure(
                    state,
                    &launch_reservation,
                    context.principal_id(),
                    authority.verified_context().launch_id(),
                    &engine_stream_id,
                    stream_cleanup.clone(),
                    &message,
                )
                .await;
                return Err(BrowserOpenFailure::provider(
                    "browser-engine",
                    anyhow::anyhow!(message),
                )
                .with_outcome(outcome));
            }
        }
    } else {
        None
    };
    let viewer_browser_page = match (
        vz_transport_launch.as_ref(),
        viewer_turn_capability.as_ref(),
    ) {
        (Some(transport), Some(capability)) => {
            match project_browser_vz_viewer_turn(&browser_page, &transport.authority, capability) {
                Ok(page) => page,
                Err(message) => {
                    let outcome = reconcile_dispatched_browser_launch_failure(
                        state,
                        &launch_reservation,
                        context.principal_id(),
                        authority.verified_context().launch_id(),
                        &engine_stream_id,
                        stream_cleanup.clone(),
                        &message,
                    )
                    .await;
                    return Err(BrowserOpenFailure::provider(
                        "browser-engine",
                        anyhow::anyhow!(message),
                    )
                    .with_outcome(outcome));
                }
            }
        }
        (None, None) => browser_page.clone(),
        _ => unreachable!("Browser VZ viewer capability is derived from the launch transport"),
    };
    let runtime_cleanup = match complete_browser_launch(
        &state.data_dir,
        &launch_reservation,
        BrowserLaunchEffect {
            page_id: page_id.to_string(),
            engine_provider: engine_provider.to_string(),
            engine_protocol_version: engine_protocol_version.to_string(),
            engine_adapter: engine_adapter.to_string(),
            engine: engine.to_string(),
            provider_cleanup,
            browser_page: browser_page.clone(),
            viewer_turn_capability,
            stream_cleanup: stream_cleanup.clone(),
        },
    )
    .await
    {
        Ok(handle) => handle,
        Err(message) => {
            let outcome = reap_browser_open_effect_after_failure(
                state,
                &launch_reservation,
                page_id,
                context.principal_id(),
                authority.verified_context().launch_id(),
                false,
            )
            .await;
            return Err(
                BrowserOpenFailure::provider("browser", anyhow::anyhow!(message))
                    .with_outcome(outcome),
            );
        }
    };
    if let Err((status, message)) = append_browser_effect_audit_or_500(
        &state.data_dir,
        BrowserEffectAuditInput {
            event_type: "browser.open.completed",
            principal_id: context.principal_id(),
            session_id: context.session_id(),
            request_id: &open_request_id,
            result: "allowed",
            method: display_mode.as_str(),
            resource: &target,
            page_url: &url,
            origin: request_origin.as_deref(),
            decision: "browser_engine_provider",
        },
    ) {
        let outcome = reap_browser_open_effect_after_failure(
            state,
            &launch_reservation,
            page_id,
            context.principal_id(),
            authority.verified_context().launch_id(),
            true,
        )
        .await;
        return Err(BrowserOpenFailure::runtime(status, message).with_outcome(outcome));
    }
    Ok(serde_json::json!({
        "schema": "elastos.browser.open-result/v1",
        "url": url,
        "target": target,
        "guarantee_level": guarantee_level.as_str(),
        "stream_session": browser_visible_stream_session(&stream_session),
        "engine_page": viewer_browser_page,
        "runtime_cleanup": runtime_cleanup,
    }))
}

#[path = "gateway_browser/settlements.rs"]
mod settlements;
use settlements::*;

enum BrowserDispatchedLaunchReconciliation {
    DidNotAct,
    TerminalPostEffectCleanup {
        page_acquired: bool,
        vm_acquired: bool,
    },
    EffectAcquired(Box<BrowserLaunchEffect>),
    CleanupPending,
}

enum BrowserLaunchReconciliationDecision {
    DidNotAct,
    TerminalPostEffectCleanup {
        page_acquired: bool,
        vm_acquired: bool,
    },
    CloseExactEffect(Box<BrowserLaunchEffect>),
    RetainIndeterminate(Option<String>),
}

pub(in crate::api::gateway) const BROWSER_LAUNCH_RECONCILIATION_CALL_TIMEOUT: Duration =
    Duration::from_secs(30);
pub(in crate::api::gateway) const BROWSER_LAUNCH_RECONCILIATION_MIN_BACKOFF: Duration =
    Duration::from_millis(100);
const BROWSER_LAUNCH_RECONCILIATION_MAX_BACKOFF: Duration = Duration::from_secs(30);
const BROWSER_LIFECYCLE_RECONCILIATION_BATCH_LIMIT: usize = 8;

static BROWSER_LIFECYCLE_RECONCILER_WAKES: OnceLock<StdMutex<BTreeMap<String, Weak<Notify>>>> =
    OnceLock::new();

struct BrowserLifecycleReconcilerRegistration {
    scope: String,
    wake: Arc<Notify>,
}

impl Drop for BrowserLifecycleReconcilerRegistration {
    fn drop(&mut self) {
        let Some(registry) = BROWSER_LIFECYCLE_RECONCILER_WAKES.get() else {
            return;
        };
        let Ok(mut registry) = registry.lock() else {
            return;
        };
        let wake = Arc::downgrade(&self.wake);
        if registry
            .get(&self.scope)
            .is_some_and(|registered| Weak::ptr_eq(registered, &wake))
        {
            registry.remove(&self.scope);
        }
    }
}

pub(in crate::api::gateway) struct BrowserLifecycleReconciler {
    shutdown: watch::Sender<bool>,
    wake: Arc<Notify>,
    #[cfg(test)]
    sweep_observer: Option<Arc<BrowserLifecycleSweepObserver>>,
    task: tokio::task::JoinHandle<()>,
}

#[cfg(test)]
struct BrowserLifecycleSweepObserver {
    completed: std::sync::atomic::AtomicUsize,
    completed_tx: watch::Sender<usize>,
    backoffs_armed_tx: watch::Sender<usize>,
    continue_sweeps: tokio::sync::Semaphore,
}

#[cfg(test)]
impl BrowserLifecycleSweepObserver {
    fn new() -> Self {
        let (completed_tx, _) = watch::channel(0);
        let (backoffs_armed_tx, _) = watch::channel(0);
        Self {
            completed: std::sync::atomic::AtomicUsize::new(0),
            completed_tx,
            backoffs_armed_tx,
            continue_sweeps: tokio::sync::Semaphore::new(0),
        }
    }

    async fn wait_for(&self, expected: usize) {
        Self::wait_for_count(&self.completed_tx, expected).await;
    }

    async fn wait_for_armed_backoffs(&self, expected: usize) {
        Self::wait_for_count(&self.backoffs_armed_tx, expected).await;
    }

    async fn wait_for_count(count: &watch::Sender<usize>, expected: usize) {
        let mut count = count.subscribe();
        loop {
            if *count.borrow_and_update() >= expected {
                return;
            }
            count
                .changed()
                .await
                .expect("Browser lifecycle sweep observer must remain available");
        }
    }

    // The backoff deadline is fixed when its timer is created, so a test may
    // move the paused clock past it from here on.
    fn backoff_armed(&self) {
        self.backoffs_armed_tx.send_modify(|armed| *armed += 1);
    }

    async fn complete_and_pause(&self) {
        let completed = self
            .completed
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
            .saturating_add(1);
        self.completed_tx.send_replace(completed);
        self.continue_sweeps
            .acquire()
            .await
            .expect("Browser lifecycle sweep observer must remain available")
            .forget();
    }

    fn resume(&self) {
        self.continue_sweeps.add_permits(1);
    }
}

impl BrowserLifecycleReconciler {
    pub(in crate::api::gateway) fn cancel(&self) {
        let _ = self.shutdown.send(true);
        self.wake.notify_waiters();
        #[cfg(test)]
        if let Some(observer) = self.sweep_observer.as_ref() {
            observer.resume();
        }
    }

    pub(in crate::api::gateway) async fn join(self) -> Result<(), String> {
        self.task
            .await
            .map_err(|err| format!("Browser launch reconciler task failed: {err}"))
    }

    #[cfg(test)]
    pub(in crate::api::gateway) async fn wait_for_completed_sweeps(&self, expected: usize) {
        self.sweep_observer
            .as_ref()
            .expect("controlled Browser lifecycle reconciler")
            .wait_for(expected)
            .await;
    }

    #[cfg(test)]
    pub(in crate::api::gateway) async fn wait_for_armed_backoffs(&self, expected: usize) {
        self.sweep_observer
            .as_ref()
            .expect("controlled Browser lifecycle reconciler")
            .wait_for_armed_backoffs(expected)
            .await;
    }

    #[cfg(test)]
    pub(in crate::api::gateway) fn resume_sweeps(&self) {
        self.sweep_observer
            .as_ref()
            .expect("controlled Browser lifecycle reconciler")
            .resume();
    }
}

pub(in crate::api::gateway) fn start_browser_lifecycle_reconciler(
    state: GatewayState,
) -> Result<BrowserLifecycleReconciler, String> {
    start_browser_lifecycle_reconciler_inner(
        state,
        #[cfg(test)]
        None,
    )
}

#[cfg(test)]
pub(in crate::api::gateway) fn start_controlled_browser_lifecycle_reconciler(
    state: GatewayState,
) -> Result<BrowserLifecycleReconciler, String> {
    start_browser_lifecycle_reconciler_inner(
        state,
        Some(Arc::new(BrowserLifecycleSweepObserver::new())),
    )
}

fn start_browser_lifecycle_reconciler_inner(
    state: GatewayState,
    #[cfg(test)] sweep_observer: Option<Arc<BrowserLifecycleSweepObserver>>,
) -> Result<BrowserLifecycleReconciler, String> {
    let scope = state.data_dir.to_string_lossy().into_owned();
    let wake = Arc::new(Notify::new());
    let registry = BROWSER_LIFECYCLE_RECONCILER_WAKES.get_or_init(Default::default);
    {
        let mut registry = registry
            .lock()
            .map_err(|_| "Browser launch reconciler registry is unavailable".to_string())?;
        if registry.get(&scope).and_then(Weak::upgrade).is_some() {
            return Err(
                "Browser launch reconciler is already running for this data root".to_string(),
            );
        }
        registry.insert(scope.clone(), Arc::downgrade(&wake));
    }
    let registration = BrowserLifecycleReconcilerRegistration {
        scope,
        wake: wake.clone(),
    };
    let (shutdown, shutdown_rx) = watch::channel(false);
    let task_wake = wake.clone();
    #[cfg(test)]
    let task_sweep_observer = sweep_observer.clone();
    let task = tokio::spawn(async move {
        #[cfg(test)]
        run_browser_lifecycle_reconciler(
            state,
            task_wake,
            shutdown_rx,
            task_sweep_observer,
            registration,
        )
        .await;
        #[cfg(not(test))]
        run_browser_lifecycle_reconciler(state, task_wake, shutdown_rx, registration).await;
    });
    Ok(BrowserLifecycleReconciler {
        shutdown,
        wake,
        #[cfg(test)]
        sweep_observer,
        task,
    })
}

async fn run_browser_lifecycle_reconciler(
    state: GatewayState,
    wake: Arc<Notify>,
    mut shutdown: watch::Receiver<bool>,
    #[cfg(test)] sweep_observer: Option<Arc<BrowserLifecycleSweepObserver>>,
    _registration: BrowserLifecycleReconcilerRegistration,
) {
    let mut backoff = BROWSER_LAUNCH_RECONCILIATION_MIN_BACKOFF;
    let mut closings = crate::home_key_custody::CLOSINGS.subscribe();
    loop {
        if *shutdown.borrow() {
            break;
        }
        let settled = tokio::select! {
            biased;
            changed = shutdown.changed() => {
                if changed.is_err() || *shutdown.borrow() {
                    release_browser_lifecycle_reconciliation_claims(&state.data_dir).await;
                    break;
                }
                continue;
            }
            settled = cleanup_stale_browser_pages(&state) => settled,
        };
        #[cfg(test)]
        if let Some(observer) = sweep_observer.as_ref() {
            observer.complete_and_pause().await;
        }
        if settled {
            backoff = BROWSER_LAUNCH_RECONCILIATION_MIN_BACKOFF;
        }
        let backoff_elapsed = tokio::time::sleep(backoff);
        #[cfg(test)]
        if let Some(observer) = sweep_observer.as_ref() {
            observer.backoff_armed();
        }
        tokio::select! {
            changed = shutdown.changed() => {
                if changed.is_err() || *shutdown.borrow() {
                    break;
                }
            }
            _ = wake.notified() => {
                backoff = BROWSER_LAUNCH_RECONCILIATION_MIN_BACKOFF;
            }
            Ok(()) = closings.changed() => {
                backoff = BROWSER_LAUNCH_RECONCILIATION_MIN_BACKOFF;
            }
            _ = backoff_elapsed => {
                backoff = backoff
                    .saturating_mul(2)
                    .min(BROWSER_LAUNCH_RECONCILIATION_MAX_BACKOFF);
            }
        }
    }
}

pub(in crate::api::gateway) fn notify_browser_lifecycle_reconciler(data_dir: &FsPath) {
    let Some(registry) = BROWSER_LIFECYCLE_RECONCILER_WAKES.get() else {
        return;
    };
    let scope = data_dir.to_string_lossy().into_owned();
    let wake = registry.lock().ok().and_then(|mut registry| {
        match registry.get(&scope).and_then(Weak::upgrade) {
            Some(wake) => Some(wake),
            None => {
                registry.remove(&scope);
                None
            }
        }
    });
    if let Some(wake) = wake {
        wake.notify_one();
    }
}

fn browser_launch_reconciliation_decision(
    result: Result<BrowserDispatchedLaunchReconciliation, String>,
) -> BrowserLaunchReconciliationDecision {
    match result {
        Ok(BrowserDispatchedLaunchReconciliation::DidNotAct) => {
            BrowserLaunchReconciliationDecision::DidNotAct
        }
        Ok(BrowserDispatchedLaunchReconciliation::TerminalPostEffectCleanup {
            page_acquired,
            vm_acquired,
        }) => BrowserLaunchReconciliationDecision::TerminalPostEffectCleanup {
            page_acquired,
            vm_acquired,
        },
        Ok(BrowserDispatchedLaunchReconciliation::EffectAcquired(effect)) => {
            BrowserLaunchReconciliationDecision::CloseExactEffect(effect)
        }
        Ok(BrowserDispatchedLaunchReconciliation::CleanupPending) => {
            BrowserLaunchReconciliationDecision::RetainIndeterminate(None)
        }
        Err(err) => BrowserLaunchReconciliationDecision::RetainIndeterminate(Some(err)),
    }
}

struct BrowserLaunchReconciliationAttempt<'a> {
    generation: &'a str,
    engine_route_provider: &'a str,
    selected_engine_adapter: Option<&'a str>,
    principal_id: &'a str,
    stream_id: &'a str,
    stream_cleanup: Option<BrowserStreamCleanup>,
    transport_authority: Option<&'a serde_json::Value>,
}

async fn attempt_browser_launch_reconciliation_bounded(
    state: &GatewayState,
    attempt: BrowserLaunchReconciliationAttempt<'_>,
) -> Result<BrowserDispatchedLaunchReconciliation, String> {
    tokio::time::timeout(
        BROWSER_LAUNCH_RECONCILIATION_CALL_TIMEOUT,
        attempt_browser_launch_reconciliation(state, attempt),
    )
    .await
    .map_err(|_| "browser-engine launch reconciliation timed out".to_string())?
}

async fn reconcile_dispatched_browser_launch_failure(
    state: &GatewayState,
    reservation: &BrowserLaunchReservation,
    principal_id: &str,
    owner_launch_id: &str,
    stream_id: &str,
    stream_cleanup: Option<BrowserStreamCleanup>,
    message: &str,
) -> serde_json::Value {
    mark_browser_launch_failed(reservation, message.to_string()).await;
    let transport_authority = browser_launch_transport_authority(reservation).await;
    let reconciliation = attempt_browser_launch_reconciliation_bounded(
        state,
        BrowserLaunchReconciliationAttempt {
            generation: reservation.generation(),
            engine_route_provider: reservation.engine_route_provider(),
            selected_engine_adapter: reservation.selected_engine_adapter(),
            principal_id,
            stream_id,
            stream_cleanup: stream_cleanup.clone(),
            transport_authority: transport_authority.as_ref(),
        },
    )
    .await;
    match browser_launch_reconciliation_decision(reconciliation) {
        BrowserLaunchReconciliationDecision::DidNotAct => {
            release_browser_open_resources(state, reservation, stream_cleanup, true).await
        }
        BrowserLaunchReconciliationDecision::TerminalPostEffectCleanup {
            page_acquired,
            vm_acquired,
        } => {
            let mut outcome =
                release_browser_open_resources(state, reservation, stream_cleanup, true).await;
            outcome["effects"]["page_acquired"] = page_acquired.into();
            outcome["effects"]["vm_acquired"] = vm_acquired.into();
            outcome
        }
        BrowserLaunchReconciliationDecision::CloseExactEffect(effect) => {
            let effect = *effect;
            let page_id = effect.page_id.clone();
            let ownership_persisted = complete_browser_launch(&state.data_dir, reservation, effect)
                .await
                .is_ok();
            reap_browser_open_effect_after_failure(
                state,
                reservation,
                &page_id,
                principal_id,
                owner_launch_id,
                ownership_persisted,
            )
            .await
        }
        BrowserLaunchReconciliationDecision::RetainIndeterminate(reconciliation_error) => {
            if let Some(err) = reconciliation_error {
                tracing::warn!(
                    error = %err,
                    generation = reservation.generation(),
                    stream_id,
                    "Browser dispatched launch reconciliation remains indeterminate"
                );
            }
            if let Err(err) = record_browser_launch_reconciliation_obligation(
                &state.data_dir,
                reservation,
                stream_id,
                stream_cleanup,
                true,
            )
            .await
            {
                tracing::error!(
                    error = %err,
                    generation = reservation.generation(),
                    stream_id,
                    "Browser could not durably persist indeterminate launch ownership"
                );
            }
            browser_launch_reconciliation_pending_outcome()
        }
    }
}

async fn attempt_browser_launch_reconciliation(
    state: &GatewayState,
    attempt: BrowserLaunchReconciliationAttempt<'_>,
) -> Result<BrowserDispatchedLaunchReconciliation, String> {
    let BrowserLaunchReconciliationAttempt {
        generation,
        engine_route_provider,
        selected_engine_adapter,
        principal_id,
        stream_id,
        stream_cleanup,
        transport_authority,
    } = attempt;
    let registry = state.provider_registry.as_ref().ok_or_else(|| {
        "browser-engine provider unavailable during launch reconciliation".to_string()
    })?;
    if !gateway_browser_remote::generation_route_matches(
        state,
        principal_id,
        generation,
        engine_route_provider,
    ) {
        let registration = registry
            .registration_for_uri("localhost://browser-engine/meta/status")
            .await
            .ok_or_else(|| {
                "browser-engine provider status route unavailable during launch reconciliation"
                    .to_string()
            })?;
        if registration.provider != engine_route_provider {
            return Err(
                "browser-engine provider binding changed during launch reconciliation".to_string(),
            );
        }
    }
    let call = browser_provider_resource_call(
        "browser-engine",
        "status",
        "localhost://browser-engine/meta/status".to_string(),
        serde_json::json!({
            "principal_id": principal_id,
            "lifecycle_generation": generation,
            "stream_id": stream_id,
            "adapter_id": selected_engine_adapter,
            "transport_authority": transport_authority,
        }),
    )
    .map_err(|(_, message)| message)?;
    let response = browser_provider_resource_response(state, call)
        .await
        .map_err(|(_, message)| message)?;
    if let Some(message) = provider_response_error_message(&response) {
        return Err(message);
    }
    let data = provider_response_data(&response)
        .ok_or_else(|| "browser-engine launch reconciliation response is invalid".to_string())?;
    if data.get("schema").and_then(serde_json::Value::as_str)
        != Some("elastos.browser.engine.launch-reconciliation/v1")
        || data
            .get("lifecycle_generation")
            .and_then(serde_json::Value::as_str)
            != Some(generation)
        || data.get("stream_id").and_then(serde_json::Value::as_str) != Some(stream_id)
        || (transport_authority.is_some() && data.get("transport_authority") != transport_authority)
    {
        return Err("browser-engine launch reconciliation identity is invalid".to_string());
    }
    match data.get("state").and_then(serde_json::Value::as_str) {
        Some("did_not_act")
            if data
                .pointer("/effects/page_acquired")
                .and_then(serde_json::Value::as_bool)
                == Some(false)
                && data
                    .pointer("/effects/vm_acquired")
                    .and_then(serde_json::Value::as_bool)
                    == Some(false) =>
        {
            Ok(BrowserDispatchedLaunchReconciliation::DidNotAct)
        }
        Some("did_not_act") => {
            Err("browser-engine DidNotAct proof omitted exact no-effect evidence".to_string())
        }
        Some("terminal_post_effect_cleanup") => {
            let effects = data.get("effects").ok_or_else(|| {
                "browser-engine terminal reconciliation omitted effects".to_string()
            })?;
            let page_acquired = effects
                .get("page_acquired")
                .and_then(serde_json::Value::as_bool)
                .ok_or_else(|| {
                    "browser-engine terminal reconciliation omitted page ownership".to_string()
                })?;
            let vm_acquired = effects
                .get("vm_acquired")
                .and_then(serde_json::Value::as_bool)
                .ok_or_else(|| {
                    "browser-engine terminal reconciliation omitted VM ownership".to_string()
                })?;
            if let Some(authority) = transport_authority {
                validate_browser_dispatched_transport_terminal_receipt(
                    data.get("terminal_cleanup_receipt")
                        .unwrap_or(&serde_json::Value::Null),
                    authority,
                    generation,
                    stream_id,
                    selected_engine_adapter,
                    page_acquired,
                    vm_acquired,
                )?;
            }
            Ok(
                BrowserDispatchedLaunchReconciliation::TerminalPostEffectCleanup {
                    page_acquired,
                    vm_acquired,
                },
            )
        }
        Some("effect_acquired") => {
            let effect = data
                .get("effect")
                .filter(|value| value.is_object())
                .ok_or_else(|| {
                    "browser-engine reconciliation omitted its exact effect".to_string()
                })?;
            let page_id = effect
                .get("page_id")
                .and_then(serde_json::Value::as_str)
                .filter(|value| is_safe_runtime_id(value))
                .ok_or_else(|| {
                    "browser-engine reconciliation returned an unsafe page_id".to_string()
                })?;
            if transport_authority.is_some_and(|authority| {
                effect.get("transport_authority") != Some(authority)
                    || authority.get("page_id").and_then(serde_json::Value::as_str) != Some(page_id)
                    || validate_browser_vz_transport_effect_receipt(
                        authority,
                        effect
                            .get("transport_receipt")
                            .unwrap_or(&serde_json::Value::Null),
                    )
                    .is_err()
            }) {
                return Err("browser-engine reconciliation transport authority changed".to_string());
            }
            let engine_provider = effect
                .get("provider")
                .and_then(serde_json::Value::as_str)
                .filter(|value| *value == BROWSER_ENGINE_PROVIDER_ID)
                .ok_or_else(|| {
                    "browser-engine reconciliation provider identity changed".to_string()
                })?;
            let engine_protocol_version = effect
                .get("protocol_version")
                .and_then(serde_json::Value::as_str)
                .filter(|value| *value == BROWSER_ENGINE_PROTOCOL_VERSION)
                .ok_or_else(|| "browser-engine reconciliation protocol changed".to_string())?;
            let engine_adapter = effect
                .get("adapter")
                .and_then(serde_json::Value::as_str)
                .filter(|value| is_safe_runtime_id(value))
                .ok_or_else(|| "browser-engine reconciliation adapter is unsafe".to_string())?;
            if selected_engine_adapter.is_some_and(|selected| selected != engine_adapter) {
                return Err(
                    "browser-engine reconciliation selected adapter identity changed".to_string(),
                );
            }
            let engine = effect
                .get("engine")
                .and_then(serde_json::Value::as_str)
                .filter(|value| is_safe_runtime_id(value))
                .ok_or_else(|| "browser-engine reconciliation engine is unsafe".to_string())?;
            if effect.get("stream_id").and_then(serde_json::Value::as_str) != Some(stream_id) {
                return Err("browser-engine reconciliation stream identity changed".to_string());
            }
            let provider_cleanup = browser_provider_cleanup_binding(
                effect,
                generation,
                page_id,
                engine_adapter,
                engine,
                Some(stream_id),
                transport_authority,
            )?;
            Ok(BrowserDispatchedLaunchReconciliation::EffectAcquired(
                Box::new(BrowserLaunchEffect {
                    page_id: page_id.to_string(),
                    engine_provider: engine_provider.to_string(),
                    engine_protocol_version: engine_protocol_version.to_string(),
                    engine_adapter: engine_adapter.to_string(),
                    engine: engine.to_string(),
                    provider_cleanup,
                    browser_page: serde_json::json!({
                        "schema": "elastos.browser.engine.reconciled-effect/v1",
                        "provider": engine_provider,
                        "protocol_version": engine_protocol_version,
                        "page_id": page_id,
                        "adapter": engine_adapter,
                        "engine": engine,
                        "stream_id": stream_id,
                    }),
                    viewer_turn_capability: None,
                    stream_cleanup,
                }),
            ))
        }
        Some("cleanup_pending") => Ok(BrowserDispatchedLaunchReconciliation::CleanupPending),
        _ => Err("browser-engine launch reconciliation state is invalid".to_string()),
    }
}

fn validate_browser_dispatched_transport_terminal_receipt(
    receipt: &serde_json::Value,
    authority: &serde_json::Value,
    generation: &str,
    stream_id: &str,
    selected_engine_adapter: Option<&str>,
    page_acquired: bool,
    vm_acquired: bool,
) -> Result<(), String> {
    if receipt.get("schema").and_then(serde_json::Value::as_str)
        == Some("elastos.browser.vz-launch-settlement/v1")
    {
        let (acted, _settlement_vm_acquired) =
            validate_browser_vz_launch_settlement_binding(receipt, authority)?;
        if selected_engine_adapter.is_none()
            || receipt.get("state").and_then(serde_json::Value::as_str)
                != Some("terminal_post_effect_cleanup")
            || !acted
            || page_acquired
            || vm_acquired
            || receipt
                .get("generation")
                .and_then(serde_json::Value::as_str)
                != Some(generation)
            || receipt.get("stream_id").and_then(serde_json::Value::as_str) != Some(stream_id)
        {
            return Err("browser-engine terminal VZ launch settlement is not exact".to_string());
        }
        return Ok(());
    }
    let binding = receipt
        .get("binding")
        .ok_or_else(|| "browser-engine terminal transport binding is missing".to_string())?;
    let transport_receipt = binding
        .get("transport_receipt")
        .ok_or_else(|| "browser-engine terminal transport effect receipt is missing".to_string())?;
    validate_browser_vz_transport_effect_receipt(authority, transport_receipt)?;
    let terminal_effects = [
        "page_absent",
        "child_absent",
        "vm_absent",
        "route_absent",
        "socket_absent",
        "transport_session_absent",
        "turn_process_absent",
        "turn_listener_absent",
        "turn_relay_ports_absent",
        "ordinary_vsock_bridge_absent",
        "media_vsock_bridge_absent",
        "bootstrap_vsock_bridge_absent",
        "hibernation_state_absent",
    ];
    if receipt.get("schema").and_then(serde_json::Value::as_str)
        != Some(BROWSER_ENGINE_CLEANUP_RESULT_SCHEMA)
        || receipt.get("page_id") != authority.get("page_id")
        || receipt
            .get("generation")
            .and_then(serde_json::Value::as_str)
            != Some(generation)
        || receipt.get("terminal").and_then(serde_json::Value::as_bool) != Some(true)
        || binding.get("schema").and_then(serde_json::Value::as_str)
            != Some(BROWSER_ENGINE_CLEANUP_BINDING_SCHEMA)
        || binding.get("page_id") != authority.get("page_id")
        || binding
            .get("generation")
            .and_then(serde_json::Value::as_str)
            != Some(generation)
        || binding.get("stream_id").and_then(serde_json::Value::as_str) != Some(stream_id)
        || binding.get("principal_id") != authority.get("principal_id")
        || binding.get("adapter").and_then(serde_json::Value::as_str) != selected_engine_adapter
        || binding.get("engine").and_then(serde_json::Value::as_str) != Some("chromium_microvm")
        || binding
            .get("display_mode")
            .and_then(serde_json::Value::as_str)
            != Some("webrtc_remote_display")
        || binding
            .get("guarantee_level")
            .and_then(serde_json::Value::as_str)
            != Some("mechanism_microvm")
        || binding
            .get("isolated_session")
            .and_then(serde_json::Value::as_bool)
            != Some(true)
        || binding.get("transport_authority") != Some(authority)
        || terminal_effects.iter().any(|effect| {
            receipt
                .pointer(&format!("/effects/{effect}"))
                .and_then(serde_json::Value::as_bool)
                != Some(true)
        })
        || browser_terminal_receipt_contains_transport_secret(receipt)
    {
        return Err("browser-engine terminal transport receipt is not exact".to_string());
    }
    Ok(())
}

fn browser_terminal_receipt_contains_transport_secret(value: &serde_json::Value) -> bool {
    match value {
        serde_json::Value::Array(values) => values
            .iter()
            .any(browser_terminal_receipt_contains_transport_secret),
        serde_json::Value::Object(values) => values.iter().any(|(key, value)| {
            matches!(
                key.as_str(),
                "credential" | "auth_secret" | "transport_secret" | "profile_disk_key"
            ) || browser_terminal_receipt_contains_transport_secret(value)
        }),
        _ => false,
    }
}

fn browser_stream_nonce(request_id: &str) -> String {
    let digest = Sha256::digest(request_id.as_bytes());
    format!("open-{}", hex::encode(&digest[..8]))
}

fn browser_remote_exit_id(value: Option<String>) -> Result<Option<String>, String> {
    let Some(value) = value
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
    else {
        return Ok(None);
    };
    if value.len() > 128
        || !value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b':' | b'-' | b'_'))
    {
        return Err("remote_exit_id must be a safe identifier up to 128 bytes".to_string());
    }
    Ok(Some(value))
}

fn browser_engine_adapter_id(value: Option<String>) -> Result<Option<String>, String> {
    let Some(value) = value
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
    else {
        return Ok(None);
    };
    if value.len() > 128 || !is_safe_runtime_id(&value) {
        return Err(
            "adapter_id must be a safe Browser Engine identifier up to 128 bytes".to_string(),
        );
    }
    Ok(Some(value))
}

fn browser_provider_cleanup_binding(
    engine_page: &serde_json::Value,
    generation: &str,
    page_id: &str,
    adapter: &str,
    engine: &str,
    stream_id: Option<&str>,
    transport_authority: Option<&serde_json::Value>,
) -> Result<serde_json::Value, String> {
    let binding = engine_page
        .get("runtime_cleanup")
        .filter(|value| value.is_object())
        .cloned()
        .ok_or_else(|| {
            "browser-engine provider omitted its Runtime-only cleanup binding".to_string()
        })?;
    let expected_stream_id = stream_id.unwrap_or_default();
    if binding.get("schema").and_then(|value| value.as_str())
        != Some(BROWSER_ENGINE_CLEANUP_BINDING_SCHEMA)
        || binding.get("page_id").and_then(|value| value.as_str()) != Some(page_id)
        || binding.get("generation").and_then(|value| value.as_str()) != Some(generation)
        || binding.get("adapter").and_then(|value| value.as_str()) != Some(adapter)
        || binding.get("engine").and_then(|value| value.as_str()) != Some(engine)
        || binding.get("stream_id").and_then(|value| value.as_str()) != Some(expected_stream_id)
        || transport_authority.is_some()
            && binding.get("transport_authority") != transport_authority
        || transport_authority.is_none() && binding.get("transport_authority").is_some()
        || !browser_provider_cleanup_value_is_safe(&binding, 0)
        || serde_json::to_vec(&binding).map_or(true, |bytes| bytes.len() > 16 * 1024)
    {
        return Err(
            "browser-engine provider returned an invalid Runtime-only cleanup binding".to_string(),
        );
    }
    if let Some(authority) = transport_authority {
        validate_browser_vz_transport_effect_receipt(
            authority,
            binding
                .get("transport_receipt")
                .unwrap_or(&serde_json::Value::Null),
        )?;
    } else if binding.get("transport_receipt").is_some() {
        return Err(
            "browser-engine provider returned an unexpected VZ transport receipt".to_string(),
        );
    }
    Ok(binding)
}

fn browser_provider_cleanup_value_is_safe(value: &serde_json::Value, depth: usize) -> bool {
    if depth > 6 {
        return false;
    }
    match value {
        serde_json::Value::Null | serde_json::Value::Bool(_) | serde_json::Value::Number(_) => true,
        serde_json::Value::String(text) => {
            text.len() <= 1024
                && !text
                    .chars()
                    .any(|character| character == '\0' || character.is_control())
        }
        serde_json::Value::Array(values) => {
            values.len() <= 32
                && values
                    .iter()
                    .all(|value| browser_provider_cleanup_value_is_safe(value, depth + 1))
        }
        serde_json::Value::Object(values) => {
            values.len() <= 32
                && values.iter().all(|(key, value)| {
                    key.len() <= 128
                        && is_safe_runtime_id(key)
                        && browser_provider_cleanup_value_is_safe(value, depth + 1)
                })
        }
    }
}

pub(in crate::api::gateway) async fn cleanup_stale_browser_pages(state: &GatewayState) -> bool {
    let settled = retry_pending_browser_lifecycle_obligations(state).await;
    let stale_pages = match take_stale_browser_pages(&state.data_dir).await {
        Ok(pages) => pages,
        Err(err) => {
            tracing::warn!(
                error = %err,
                "Browser stale ownership could not be transferred into durable cleanup"
            );
            return settled;
        }
    };
    let reaped_stale_page = !stale_pages.is_empty();
    for page in stale_pages {
        close_browser_page_record(state, page).await;
    }
    settled || reaped_stale_page
}

async fn retry_pending_browser_lifecycle_obligations(state: &GatewayState) -> bool {
    let preparation_settled = gateway_browser_remote::retry_consumer_preparations(state).await;
    let launch_settled = retry_pending_browser_launch_reconciliations(state).await;
    let engine_settled = retry_pending_browser_engine_cleanups(state).await;
    let stream_settled = retry_pending_browser_stream_cleanups(state).await;
    preparation_settled || launch_settled || engine_settled || stream_settled
}

async fn finish_browser_launch_reconciliation_without_engine_effects(
    state: &GatewayState,
    reconciliation: &BrowserLaunchReconciliation,
) -> bool {
    if let Some(authority) = reconciliation.transport_authority() {
        if let Err(err) = gateway_browser_remote::close_transport_listener(state, authority).await {
            tracing::warn!(
                error = %err,
                generation = %reconciliation.generation,
                "Browser launch reconciliation could not close its VZ media listener"
            );
            release_browser_launch_reconciliation_claim(&state.data_dir, reconciliation).await;
            return false;
        }
    }
    let stream_result = tokio::time::timeout(
        BROWSER_LAUNCH_RECONCILIATION_CALL_TIMEOUT,
        close_browser_stream_cleanup(state, reconciliation.stream_cleanup.clone()),
    )
    .await
    .map_err(|_| "Browser stream cleanup timed out".to_string())
    .and_then(|result| result);
    if let Err(err) = stream_result {
        tracing::warn!(
            error = %err,
            generation = %reconciliation.generation,
            "Browser launch reconciliation terminal proof could not close its stream"
        );
        release_browser_launch_reconciliation_claim(&state.data_dir, reconciliation).await;
        return false;
    }
    if let Err(error) = gateway_browser_remote::mark_consumer_terminal_retirement(
        &state.data_dir,
        &reconciliation.principal_id,
        &reconciliation.generation,
    ) {
        tracing::warn!(%error, "Remote Engine terminal retirement could not be retained");
        release_browser_launch_reconciliation_claim(&state.data_dir, reconciliation).await;
        return false;
    }
    if let Err(err) =
        forget_browser_launch_reconciliation_obligation(&state.data_dir, reconciliation).await
    {
        tracing::warn!(
            error = %err,
            generation = %reconciliation.generation,
            "Browser launch reconciliation terminal release could not be committed"
        );
        release_browser_launch_reconciliation_claim(&state.data_dir, reconciliation).await;
        return false;
    }
    if let Err(error) = gateway_browser_remote::retire_consumer_generation(
        &state.data_dir,
        &reconciliation.principal_id,
        &reconciliation.generation,
    ) {
        tracing::warn!(%error, "Remote Engine terminal route retirement remains pending");
    }
    release_browser_open_job_instance_for_owner(
        &state.data_dir,
        &reconciliation.principal_id,
        &reconciliation.owner_launch_id,
    )
    .await;
    true
}

async fn retry_pending_browser_launch_reconciliations(state: &GatewayState) -> bool {
    let mut settled = false;
    for reconciliation in claim_pending_browser_launch_reconciliations(
        &state.data_dir,
        BROWSER_LIFECYCLE_RECONCILIATION_BATCH_LIMIT,
    )
    .await
    {
        let terminal_retirement = match gateway_browser_remote::consumer_terminal_retirement(
            &state.data_dir,
            &reconciliation.principal_id,
            &reconciliation.generation,
        ) {
            Ok(value) => value,
            Err(_) => {
                release_browser_launch_reconciliation_claim(&state.data_dir, &reconciliation).await;
                continue;
            }
        };
        if terminal_retirement {
            if forget_browser_launch_reconciliation_obligation(&state.data_dir, &reconciliation)
                .await
                .is_ok()
            {
                let _ = gateway_browser_remote::retire_consumer_generation(
                    &state.data_dir,
                    &reconciliation.principal_id,
                    &reconciliation.generation,
                );
                release_browser_open_job_instance_for_owner(
                    &state.data_dir,
                    &reconciliation.principal_id,
                    &reconciliation.owner_launch_id,
                )
                .await;
                settled = true;
            } else {
                release_browser_launch_reconciliation_claim(&state.data_dir, &reconciliation).await;
            }
            continue;
        }
        let grant_expired = match gateway_browser_remote::consumer_grant_expired(
            &state.data_dir,
            &reconciliation.principal_id,
            &reconciliation.generation,
        ) {
            Ok(value) => value,
            Err(_) => {
                release_browser_launch_reconciliation_claim(&state.data_dir, &reconciliation).await;
                continue;
            }
        };
        if grant_expired {
            if finish_browser_launch_reconciliation_without_engine_effects(state, &reconciliation)
                .await
            {
                settled = true;
            }
            continue;
        }
        let result = if reconciliation.was_dispatched() {
            attempt_browser_launch_reconciliation_bounded(
                state,
                BrowserLaunchReconciliationAttempt {
                    generation: &reconciliation.generation,
                    engine_route_provider: &reconciliation.engine_route_provider,
                    selected_engine_adapter: reconciliation.selected_engine_adapter.as_deref(),
                    principal_id: &reconciliation.principal_id,
                    stream_id: &reconciliation.stream_id,
                    stream_cleanup: reconciliation.stream_cleanup.clone(),
                    transport_authority: reconciliation.transport_authority(),
                },
            )
            .await
        } else {
            Ok(BrowserDispatchedLaunchReconciliation::DidNotAct)
        };
        match browser_launch_reconciliation_decision(result) {
            BrowserLaunchReconciliationDecision::DidNotAct
            | BrowserLaunchReconciliationDecision::TerminalPostEffectCleanup { .. } => {
                if finish_browser_launch_reconciliation_without_engine_effects(
                    state,
                    &reconciliation,
                )
                .await
                {
                    settled = true;
                }
            }
            BrowserLaunchReconciliationDecision::CloseExactEffect(effect) => {
                let effect = *effect;
                let cleanup = BrowserEngineCleanup {
                    cleanup_id: reconciliation.cleanup_id.clone(),
                    page_id: effect.page_id,
                    principal_id: reconciliation.principal_id.clone(),
                    owner_launch_id: reconciliation.owner_launch_id.clone(),
                    browser_instance: reconciliation.browser_instance.clone(),
                    generation: reconciliation.generation.clone(),
                    engine_route_provider: reconciliation.engine_route_provider.clone(),
                    engine_provider: effect.engine_provider,
                    engine_protocol_version: effect.engine_protocol_version,
                    engine_adapter: effect.engine_adapter,
                    engine: effect.engine,
                    stream_id: reconciliation.stream_id.clone(),
                    transport_authority: reconciliation.transport_authority().cloned(),
                    provider_cleanup: effect.provider_cleanup,
                };
                if let Err(err) = promote_browser_launch_reconciliation_effect(
                    &state.data_dir,
                    &reconciliation,
                    cleanup.clone(),
                )
                .await
                {
                    tracing::warn!(
                        error = %err,
                        generation = %reconciliation.generation,
                        "Browser could not promote reconciled launch ownership into exact cleanup"
                    );
                    release_browser_launch_reconciliation_claim(&state.data_dir, &reconciliation)
                        .await;
                    continue;
                }
                let engine_result = tokio::time::timeout(
                    BROWSER_LAUNCH_RECONCILIATION_CALL_TIMEOUT,
                    attempt_browser_engine_cleanup(state, &cleanup),
                )
                .await
                .map_err(|_| "Browser engine cleanup timed out".to_string())
                .and_then(|result| result);
                let stream_result = tokio::time::timeout(
                    BROWSER_LAUNCH_RECONCILIATION_CALL_TIMEOUT,
                    close_browser_stream_cleanup(state, reconciliation.stream_cleanup.clone()),
                )
                .await
                .map_err(|_| "Browser stream cleanup timed out".to_string())
                .and_then(|result| result);
                if engine_result.is_ok() && stream_result.is_ok() {
                    if let Err(err) = commit_browser_terminal_cleanup(
                        state,
                        &cleanup,
                        None,
                        engine_result.as_ref().ok(),
                    )
                    .await
                    {
                        release_browser_engine_cleanup_claim(&state.data_dir, &cleanup).await;
                        tracing::warn!(
                            error = %err,
                            page_id = %cleanup.page_id,
                            "Browser reconciled cleanup terminal receipt and release could not be committed"
                        );
                    } else {
                        release_browser_open_job_instance_for_owner(
                            &state.data_dir,
                            &cleanup.principal_id,
                            &cleanup.owner_launch_id,
                        )
                        .await;
                        settled = true;
                    }
                } else {
                    release_browser_engine_cleanup_claim(&state.data_dir, &cleanup).await;
                    tracing::warn!(
                        page_id = %cleanup.page_id,
                        engine_error = ?engine_result.err(),
                        stream_error = ?stream_result.err(),
                        "Browser reconciled cleanup remains pending"
                    );
                }
            }
            BrowserLaunchReconciliationDecision::RetainIndeterminate(error) => {
                if let Some(error) = error {
                    tracing::warn!(
                        error,
                        generation = %reconciliation.generation,
                        "Browser launch reconciliation retry remains indeterminate"
                    );
                }
                release_browser_launch_reconciliation_claim(&state.data_dir, &reconciliation).await;
            }
        }
    }
    settled
}

async fn retry_pending_browser_engine_cleanups(state: &GatewayState) -> bool {
    let mut settled = false;
    for cleanup in claim_pending_browser_engine_cleanups(
        &state.data_dir,
        BROWSER_LIFECYCLE_RECONCILIATION_BATCH_LIMIT,
    )
    .await
    {
        let terminal_retirement = match gateway_browser_remote::consumer_terminal_retirement(
            &state.data_dir,
            &cleanup.principal_id,
            &cleanup.generation,
        ) {
            Ok(value) => value,
            Err(_) => {
                release_browser_engine_cleanup_claim(&state.data_dir, &cleanup).await;
                continue;
            }
        };
        if terminal_retirement
            && commit_browser_terminal_cleanup(state, &cleanup, None, None)
                .await
                .is_ok()
        {
            release_browser_open_job_instance_for_owner(
                &state.data_dir,
                &cleanup.principal_id,
                &cleanup.owner_launch_id,
            )
            .await;
            settled = true;
            continue;
        }
        let engine_result = tokio::time::timeout(
            BROWSER_LAUNCH_RECONCILIATION_CALL_TIMEOUT,
            attempt_browser_engine_cleanup(state, &cleanup),
        )
        .await
        .map_err(|_| "Browser engine cleanup timed out".to_string())
        .and_then(|result| result);
        let stream_cleanup =
            browser_pending_stream_cleanup_for_engine(&state.data_dir, &cleanup).await;
        let stream_result = tokio::time::timeout(
            BROWSER_LAUNCH_RECONCILIATION_CALL_TIMEOUT,
            close_browser_stream_cleanup(state, stream_cleanup),
        )
        .await
        .map_err(|_| "Browser stream cleanup timed out".to_string())
        .and_then(|result| result);
        if engine_result.is_ok() && stream_result.is_ok() {
            if let Err(err) =
                commit_browser_terminal_cleanup(state, &cleanup, None, engine_result.as_ref().ok())
                    .await
            {
                release_browser_engine_cleanup_claim(&state.data_dir, &cleanup).await;
                tracing::warn!(
                    page_id = %cleanup.page_id,
                    error = %err,
                    "Browser terminal cleanup could not commit its receipt and owner release"
                );
            } else {
                release_browser_open_job_instance_for_owner(
                    &state.data_dir,
                    &cleanup.principal_id,
                    &cleanup.owner_launch_id,
                )
                .await;
                settled = true;
            }
        } else {
            release_browser_engine_cleanup_claim(&state.data_dir, &cleanup).await;
            tracing::warn!(
                page_id = %cleanup.page_id,
                engine_error = ?engine_result.err(),
                stream_error = ?stream_result.err(),
                "Browser pending engine cleanup retry failed"
            );
        }
    }
    settled
}

async fn retry_pending_browser_stream_cleanups(state: &GatewayState) -> bool {
    let mut settled = false;
    for cleanup in claim_pending_browser_stream_cleanups(
        &state.data_dir,
        BROWSER_LIFECYCLE_RECONCILIATION_BATCH_LIMIT,
    )
    .await
    {
        let cleanup_for_release = cleanup.clone();
        let result = tokio::time::timeout(
            BROWSER_LAUNCH_RECONCILIATION_CALL_TIMEOUT,
            close_browser_stream_cleanup(state, Some(cleanup)),
        )
        .await
        .map_err(|_| "Browser stream cleanup timed out".to_string())
        .and_then(|result| result);
        if let Err(err) = result {
            release_browser_stream_cleanup_claim(&state.data_dir, &cleanup_for_release).await;
            tracing::warn!(
                error = %err,
                "Browser pending stream cleanup retry failed"
            );
        } else {
            settled = true;
        }
    }
    settled
}

async fn commit_browser_terminal_cleanup(
    state: &GatewayState,
    cleanup: &BrowserEngineCleanup,
    terminal_owner_launch_id: Option<&str>,
    terminal_receipt: Option<&serde_json::Value>,
) -> Result<(), String> {
    record_browser_reaped_page_tombstone(
        &state.data_dir,
        cleanup,
        terminal_owner_launch_id,
        terminal_receipt,
    )
    .await?;
    gateway_browser_remote::mark_consumer_terminal_retirement(
        &state.data_dir,
        &cleanup.principal_id,
        &cleanup.generation,
    )
    .map_err(|error| error.to_string())?;
    forget_browser_engine_cleanup_obligation(&state.data_dir, cleanup).await?;
    gateway_browser_remote::retire_consumer(
        &state.data_dir,
        &cleanup.principal_id,
        &cleanup.page_id,
        &cleanup.generation,
    )
    .map_err(|error| error.to_string())
}

async fn close_browser_page_record(state: &GatewayState, page: BrowserPageCleanup) {
    forget_browser_page_status(&browser_page_status_cache_key(
        &state.data_dir,
        &page.engine_cleanup.principal_id,
        &page.engine_cleanup.page_id,
    ));
    let engine_cleanup = page.engine_cleanup;
    forget_browser_open_job_for_owner(
        &state.data_dir,
        &engine_cleanup.principal_id,
        &engine_cleanup.owner_launch_id,
    )
    .await;
    let engine_result = tokio::time::timeout(
        BROWSER_LAUNCH_RECONCILIATION_CALL_TIMEOUT,
        attempt_browser_engine_cleanup(state, &engine_cleanup),
    )
    .await
    .map_err(|_| "Browser stale page engine cleanup timed out".to_string())
    .and_then(|result| result);
    let stream_cleanup_for_release = page.stream_cleanup.clone();
    let stream_result = tokio::time::timeout(
        BROWSER_LAUNCH_RECONCILIATION_CALL_TIMEOUT,
        close_browser_stream_cleanup(state, page.stream_cleanup),
    )
    .await
    .map_err(|_| "Browser stale page stream cleanup timed out".to_string())
    .and_then(|result| result);
    if stream_result.is_err() {
        if let Some(cleanup) = stream_cleanup_for_release.as_ref() {
            release_browser_stream_cleanup_claim(&state.data_dir, cleanup).await;
        }
    }
    if engine_result.is_ok() && stream_result.is_ok() {
        if let Err(err) = commit_browser_terminal_cleanup(
            state,
            &engine_cleanup,
            None,
            engine_result.as_ref().ok(),
        )
        .await
        {
            release_browser_engine_cleanup_claim(&state.data_dir, &engine_cleanup).await;
            tracing::warn!(
                page_id = %engine_cleanup.page_id,
                error = %err,
                "Browser stale page terminal receipt and release could not be committed"
            );
        }
    } else {
        release_browser_engine_cleanup_claim(&state.data_dir, &engine_cleanup).await;
        tracing::warn!(
            page_id = %engine_cleanup.page_id,
            engine_error = ?engine_result.as_ref().err(),
            stream_error = ?stream_result.as_ref().err(),
            "Browser stale page engine cleanup failed"
        );
    }
}

async fn attempt_browser_engine_cleanup(
    state: &GatewayState,
    cleanup: &BrowserEngineCleanup,
) -> Result<serde_json::Value, String> {
    require_browser_engine_provider_binding(state, cleanup).await?;
    let mut request = serde_json::json!({
        "page_id": cleanup.page_id,
        "principal_id": cleanup.principal_id,
        "runtime_cleanup": cleanup.provider_cleanup,
    });
    if let Some(profile) =
        browser_profile_on_this_computer(&state.data_dir, &cleanup.principal_id, &cleanup.page_id)
    {
        request["profile"] = profile;
    }
    let call = browser_provider_resource_call(
        "browser-engine",
        "close_page",
        "localhost://browser-engine/close_page".to_string(),
        request,
    )
    .map_err(|(_, message)| message)?;
    let response = browser_provider_resource_response(state, call)
        .await
        .map_err(|(_, message)| message)?;
    if let Some(message) = provider_response_error_message(&response) {
        return Err(message);
    }
    let data = provider_response_data(&response).ok_or_else(|| {
        "browser-engine provider returned an invalid close-page response".to_string()
    })?;
    let receipt = browser_terminal_close_receipt(cleanup, data)?;
    if let Some(authority) = cleanup.transport_authority.as_ref() {
        gateway_browser_remote::close_transport_listener(state, authority).await?;
    }
    Ok(receipt)
}

pub(super) fn browser_page_is_on_this_computer(
    data_dir: &FsPath,
    principal_id: &str,
    page_id: &str,
) -> bool {
    let page = serde_json::json!({"principal_id": principal_id, "page_id": page_id});
    matches!(
        gateway_browser_remote::consumer_binding(data_dir, &page),
        Ok(None)
    )
}

/// The profile of a page that this computer opens. A page that was open when
/// the computer stopped ends once nothing writes this profile. The place of the
/// profile goes to no other computer.
fn browser_profile_on_this_computer(
    data_dir: &FsPath,
    principal_id: &str,
    page_id: &str,
) -> Option<serde_json::Value> {
    if !browser_page_is_on_this_computer(data_dir, principal_id, page_id) {
        return None;
    }
    let root = super::gateway_home_token::wallet_principal_root(data_dir, principal_id).ok()?;
    let (_, profile) = browser_profile_launch_descriptor(data_dir, principal_id, &root).ok()?;
    Some(profile)
}

async fn require_browser_engine_provider_binding(
    state: &GatewayState,
    cleanup: &BrowserEngineCleanup,
) -> Result<(), String> {
    if gateway_browser_remote::route_matches(
        state,
        &cleanup.principal_id,
        &cleanup.page_id,
        &cleanup.engine_route_provider,
    ) {
        return Ok(());
    }
    let registry = state.provider_registry.as_ref().ok_or_else(|| {
        "browser-engine provider unavailable while cleanup is pending".to_string()
    })?;
    let registration = registry
        .registration_for_uri("localhost://browser-engine/close_page")
        .await
        .ok_or_else(|| {
            "browser-engine provider route unavailable while cleanup is pending".to_string()
        })?;
    if registration.provider != cleanup.engine_route_provider {
        return Err(
            "browser-engine provider binding changed while exact cleanup is pending".to_string(),
        );
    }
    let status_call = browser_provider_resource_call(
        "browser-engine",
        "status",
        "localhost://browser-engine/meta/status".to_string(),
        serde_json::json!({
            "principal_id": cleanup.principal_id,
        }),
    )
    .map_err(|(_, message)| message)?;
    let status_response = browser_provider_resource_response(state, status_call)
        .await
        .map_err(|(_, message)| message)?;
    if let Some(message) = provider_response_error_message(&status_response) {
        return Err(message);
    }
    let status = provider_response_data(&status_response)
        .ok_or_else(|| "browser-engine provider returned an invalid status binding".to_string())?;
    if status.get("provider").and_then(|value| value.as_str())
        != Some(cleanup.engine_provider.as_str())
        || status
            .get("protocol_version")
            .and_then(|value| value.as_str())
            != Some(cleanup.engine_protocol_version.as_str())
    {
        return Err(
            "browser-engine provider identity or protocol changed while exact cleanup is pending"
                .to_string(),
        );
    }
    Ok(())
}

async fn release_browser_open_resources(
    state: &GatewayState,
    reservation: &BrowserLaunchReservation,
    stream_cleanup: Option<BrowserStreamCleanup>,
    provider_dispatched: bool,
) -> serde_json::Value {
    if !provider_dispatched {
        match gateway_browser_remote::cancel_consumer_preparation(state, reservation).await {
            Ok(true) => return browser_terminal_pre_effect_outcome(),
            Ok(false) => {}
            Err(error) => {
                tracing::warn!(%error, generation=reservation.generation(), "Remote Engine preparation cleanup remains pending");
                return browser_cleanup_pending_outcome(false, false, true);
            }
        }
    }
    let stream = stream_cleanup.as_ref();
    let hand_over = |only_stream| {
        hand_over_failed_browser_launch(
            state,
            reservation,
            stream,
            provider_dispatched,
            only_stream,
        )
    };
    if let Some(authority) = browser_launch_transport_authority(reservation).await {
        if let Err(err) = gateway_browser_remote::close_transport_listener(state, &authority).await
        {
            tracing::warn!(
                error = %err,
                generation = reservation.generation(),
                "Browser VZ prepared media listener could not be retired"
            );
            hand_over(false).await;
            return browser_cleanup_pending_outcome(false, false, true);
        }
    }
    if let Err(err) = close_browser_stream_cleanup(state, stream_cleanup.clone()).await {
        hand_over(true).await;
        tracing::warn!(
            error = %err,
            "Browser open resource cleanup failed"
        );
        return browser_cleanup_pending_outcome(false, false, true);
    }
    if let Err(error) =
        gateway_browser_remote::mark_consumer_reservation_terminal(&state.data_dir, reservation)
    {
        tracing::warn!(%error, "Remote Engine terminal retirement could not be retained");
        hand_over(false).await;
        return browser_cleanup_pending_outcome(false, false, true);
    }
    if let Err(err) = discard_browser_vz_transport_preparation(&state.data_dir, reservation).await {
        tracing::warn!(
            error = %err,
            generation = reservation.generation(),
            "Browser VZ prepared transport authority could not be retired"
        );
        hand_over(false).await;
        return browser_cleanup_pending_outcome(false, false, true);
    }
    release_browser_launch(reservation).await;
    if let Err(error) =
        gateway_browser_remote::retire_consumer_reservation(&state.data_dir, reservation)
    {
        tracing::warn!(%error, "Remote Engine terminal route retirement remains pending");
    }
    if provider_dispatched {
        browser_terminal_post_dispatch_outcome(false, false)
    } else {
        browser_terminal_pre_effect_outcome()
    }
}

async fn reap_browser_open_effect_after_failure(
    state: &GatewayState,
    reservation: &BrowserLaunchReservation,
    page_id: &str,
    principal_id: &str,
    owner_launch_id: &str,
    ownership_persisted: bool,
) -> serde_json::Value {
    // The open failed, so its machine's key ends now, whatever cleanup finds.
    end_browser_wallet_key(reservation).await;
    let page_cleanup = match browser_page_cleanup_for_principal(
        &state.data_dir,
        page_id,
        principal_id,
        owner_launch_id,
        reservation.cleanup_id(),
    )
    .await
    {
        Ok(Some(cleanup)) => cleanup,
        Ok(None) => {
            tracing::warn!(
                page_id,
                "Browser open failure could not recover its exact cleanup binding"
            );
            return browser_cleanup_pending_outcome(true, true, true);
        }
        Err(err) => {
            tracing::warn!(
                page_id,
                error = %err,
                "Browser open failure could not load its exact cleanup binding"
            );
            return browser_cleanup_pending_outcome(true, true, true);
        }
    };
    let stream_cleanup = page_cleanup.stream_cleanup.clone();
    let engine_cleanup = page_cleanup.engine_cleanup;
    let obligation_persisted = match record_browser_engine_cleanup_obligation(
        &state.data_dir,
        engine_cleanup.clone(),
        stream_cleanup,
    )
    .await
    {
        Ok(()) => true,
        Err(err) => {
            tracing::warn!(
                page_id,
                error = %err,
                "Browser open failure cleanup could not persist its obligation"
            );
            false
        }
    };
    let engine_result = attempt_browser_engine_cleanup(state, &engine_cleanup).await;
    if !ownership_persisted && !obligation_persisted && engine_result.is_err() {
        tracing::warn!(
            page_id,
            error = ?engine_result.as_ref().err(),
            "Browser open failure remains actively owned because neither terminal cleanup nor durable transfer succeeded"
        );
        return browser_cleanup_pending_outcome(true, true, true);
    }
    let stream_result = release_browser_page_and_stream_for_principal(
        state,
        page_id,
        principal_id,
        owner_launch_id,
    )
    .await;
    if engine_result.is_ok() && stream_result.is_ok() {
        if let Err(err) = commit_browser_terminal_cleanup(
            state,
            &engine_cleanup,
            None,
            engine_result.as_ref().ok(),
        )
        .await
        {
            release_browser_engine_cleanup_claim(&state.data_dir, &engine_cleanup).await;
            tracing::warn!(
                page_id,
                error = %err,
                "Browser open failure terminal cleanup could not commit its receipt and release"
            );
            return browser_cleanup_pending_outcome(false, false, false);
        }
        browser_terminal_post_effect_outcome()
    } else {
        release_browser_engine_cleanup_claim(&state.data_dir, &engine_cleanup).await;
        tracing::warn!(
            page_id,
            engine_error = ?engine_result.as_ref().err(),
            stream_error = ?stream_result.as_ref().err(),
            "Browser open failure transferred exact cleanup into a retryable obligation"
        );
        browser_cleanup_pending_outcome(
            engine_result.is_err(),
            engine_result.is_err(),
            stream_result.is_err(),
        )
    }
}

async fn release_browser_page_and_stream_for_principal(
    state: &GatewayState,
    page_id: &str,
    principal_id: &str,
    owner_launch_id: &str,
) -> Result<(), String> {
    let stream_cleanup = browser_page_stream_cleanup_for_principal(
        &state.data_dir,
        page_id,
        principal_id,
        owner_launch_id,
    )
    .await;
    let cleanup_result = close_browser_stream_cleanup(state, stream_cleanup).await;
    let _ =
        release_browser_page_for_principal(&state.data_dir, page_id, principal_id, owner_launch_id)
            .await;
    cleanup_result
}

async fn close_browser_stream_cleanup(
    state: &GatewayState,
    stream_cleanup: Option<BrowserStreamCleanup>,
) -> Result<(), String> {
    let Some(cleanup) = stream_cleanup else {
        return Ok(());
    };
    let cleanup_for_failure = cleanup.clone();
    let listener_result =
        close_browser_runtime_stream_listener(&state.data_dir, &cleanup.stream_id).await;
    let provider_result = match state.provider_registry.as_ref() {
        Some(registry) => match browser_provider_resource_call(
            "exit",
            "close_stream",
            "localhost://exit/close_stream".to_string(),
            serde_json::json!({
                "stream_id": cleanup.stream_id,
                "principal_id": cleanup.principal_id,
            }),
        ) {
            Ok(call) => match registry.send_raw(call.scheme, &call.request).await {
                Ok(response)
                    if response.get("status").and_then(|value| value.as_str()) == Some("ok") =>
                {
                    Ok(())
                }
                Ok(response) => Err(provider_response_error_message(&response).unwrap_or_else(
                    || "exit provider returned an invalid close_stream response".into(),
                )),
                Err(err) => Err(format!("exit provider close_stream failed: {err}")),
            },
            Err((_status, message)) => Err(message),
        },
        None => Err("exit provider unavailable while closing Browser stream".to_string()),
    };
    match (listener_result, provider_result) {
        (Ok(()), Ok(())) => {
            forget_browser_stream_cleanup_failure(&state.data_dir, &cleanup_for_failure).await
        }
        (listener_result, provider_result) => {
            record_browser_stream_cleanup_failure(&state.data_dir, cleanup_for_failure).await?;
            Err(format!(
                "Browser stream cleanup remains pending: listener={}; provider={}",
                listener_result
                    .err()
                    .unwrap_or_else(|| "terminal".to_string()),
                provider_result
                    .err()
                    .unwrap_or_else(|| "terminal".to_string()),
            ))
        }
    }
}

const BROWSER_PAGE_STATUS_INACTIVE: &str = "browser session is not active";

type BrowserPageStatusOutcome = Result<serde_json::Value, String>;

fn browser_page_status_flights() -> &'static StdMutex<
    std::collections::HashMap<String, Vec<oneshot::Sender<BrowserPageStatusOutcome>>>,
> {
    static FLIGHTS: std::sync::OnceLock<
        StdMutex<std::collections::HashMap<String, Vec<oneshot::Sender<BrowserPageStatusOutcome>>>>,
    > = std::sync::OnceLock::new();
    FLIGHTS.get_or_init(|| StdMutex::new(std::collections::HashMap::new()))
}

fn browser_page_status_cache_key(
    data_dir: &std::path::Path,
    principal_id: &str,
    page_id: &str,
) -> String {
    format!("{}\n{principal_id}\n{page_id}", data_dir.display())
}

fn join_browser_page_status_flight(
    key: String,
) -> (bool, Option<oneshot::Receiver<BrowserPageStatusOutcome>>) {
    let mut flights = match browser_page_status_flights().lock() {
        Ok(guard) => guard,
        Err(_) => return (true, None),
    };
    if let Some(waiters) = flights.get_mut(&key) {
        let (tx, rx) = oneshot::channel();
        waiters.push(tx);
        return (false, Some(rx));
    }
    flights.insert(key, Vec::new());
    (true, None)
}

fn complete_browser_page_status_flight(key: &str, outcome: BrowserPageStatusOutcome) {
    let waiters = match browser_page_status_flights().lock() {
        Ok(mut flights) => flights.remove(key).unwrap_or_default(),
        Err(_) => return,
    };
    for waiter in waiters {
        let _ = waiter.send(outcome.clone());
    }
}

/// The quick state never waits behind a full one.
fn quick_browser_page_status_key(key: &str) -> String {
    format!("{key}\nfast")
}

fn forget_browser_page_status(key: &str) {
    for key in [key, &quick_browser_page_status_key(key)] {
        complete_browser_page_status_flight(key, Err(BROWSER_PAGE_STATUS_INACTIVE.to_string()));
    }
}

fn browser_page_status_response(outcome: BrowserPageStatusOutcome) -> Response {
    match outcome {
        Ok(data) => Json(data).into_response(),
        Err(message) if message == BROWSER_PAGE_STATUS_INACTIVE => {
            (StatusCode::NOT_FOUND, BROWSER_PAGE_STATUS_INACTIVE).into_response()
        }
        Err(message) => gateway_provider_error_response("browser-engine", anyhow::anyhow!(message)),
    }
}

#[cfg(test)]
mod browser_page_status_flight_tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::{
        complete_browser_page_status_flight, forget_browser_page_status,
        join_browser_page_status_flight, BROWSER_PAGE_STATUS_INACTIVE,
    };

    fn unique_key() -> String {
        static NEXT_KEY: AtomicU64 = AtomicU64::new(0);
        format!(
            "test-page-status-{}",
            NEXT_KEY.fetch_add(1, Ordering::Relaxed)
        )
    }

    #[test]
    fn overlapping_reads_share_one_probe_and_the_next_read_starts_fresh() {
        let key = unique_key();
        let (leader, waiter) = join_browser_page_status_flight(key.clone());
        assert!(leader);
        assert!(waiter.is_none());
        let (leader, waiter) = join_browser_page_status_flight(key.clone());
        assert!(!leader);
        let waiter = waiter.expect("follower waits for the in-flight probe");
        let first = serde_json::json!({"page_id":"page:one","actual_url":"https://example.test/"});
        complete_browser_page_status_flight(&key, Ok(first.clone()));
        assert_eq!(waiter.blocking_recv().unwrap().unwrap(), first);

        let (leader, _) = join_browser_page_status_flight(key.clone());
        assert!(leader);
        let (leader, waiter) = join_browser_page_status_flight(key.clone());
        assert!(!leader);
        let waiter = waiter.expect("follower waits for the next probe");
        let second =
            serde_json::json!({"page_id":"page:two","actual_url":"https://example.test/next"});
        complete_browser_page_status_flight(&key, Ok(second.clone()));
        assert_eq!(waiter.blocking_recv().unwrap().unwrap(), second);
    }

    #[test]
    fn forget_completes_waiters_and_leaves_no_stored_observation() {
        let key = unique_key();
        let _ = join_browser_page_status_flight(key.clone());
        let (_, waiter) = join_browser_page_status_flight(key.clone());
        let waiter = waiter.expect("follower waits for the in-flight probe");
        forget_browser_page_status(&key);
        assert_eq!(
            waiter.blocking_recv().unwrap(),
            Err(BROWSER_PAGE_STATUS_INACTIVE.to_string())
        );
        let (leader, _) = join_browser_page_status_flight(key);
        assert!(leader);
    }
}

async fn read_browser_page_status(
    state: &GatewayState,
    request: serde_json::Value,
) -> BrowserPageStatusOutcome {
    let call = browser_provider_resource_call(
        "browser-engine",
        "page_status",
        "localhost://browser-engine/page/status".to_string(),
        request,
    )
    .map_err(|(_status, message)| message)?;
    let response = browser_provider_resource_response(state, call)
        .await
        .map_err(|(_status, message)| message)?;
    if let Some(message) = provider_response_error_message(&response) {
        return Err(message);
    }
    provider_response_data(&response).ok_or_else(|| {
        "browser-engine provider returned an invalid page-status response".to_string()
    })
}

pub(super) async fn browser_app_page_status(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Path(page_id): Path<String>,
    Query(query): Query<BrowserPageStatusQuery>,
) -> Response {
    let authority =
        match require_runtime_wallet_authority(&state.data_dir, &headers, &[BROWSER_CAPSULE_ID]) {
            Ok(authority) => authority,
            Err(err) => return gateway_provider_error_response("browser", err),
        };
    let context = authority.home_launch_context();
    let owner_launch_id = authority.verified_context().launch_id().to_string();
    if !is_safe_runtime_id(&page_id) {
        return (StatusCode::BAD_REQUEST, "invalid browser page id").into_response();
    }
    let principal_id = context.principal_id().to_string();
    if !touch_browser_page(&state.data_dir, &page_id, &principal_id, &owner_launch_id).await {
        forget_browser_page_status(&browser_page_status_cache_key(
            &state.data_dir,
            &principal_id,
            &page_id,
        ));
        return (StatusCode::NOT_FOUND, BROWSER_PAGE_STATUS_INACTIVE).into_response();
    }
    // An Engine on another computer can be older and refuse the new word.
    let fast = query.fast.as_deref() == Some("1")
        && browser_page_is_on_this_computer(&state.data_dir, &principal_id, &page_id);
    let mut status_key = browser_page_status_cache_key(&state.data_dir, &principal_id, &page_id);
    if fast {
        status_key = quick_browser_page_status_key(&status_key);
    }
    let (leader, waiter) = join_browser_page_status_flight(status_key.clone());
    if !leader {
        return match waiter {
            Some(rx) => match rx.await {
                Ok(outcome) => browser_page_status_response(outcome),
                Err(_) => gateway_provider_error_response(
                    "browser-engine",
                    anyhow::anyhow!("browser-engine page-status probe closed"),
                ),
            },
            None => gateway_provider_error_response(
                "browser-engine",
                anyhow::anyhow!("browser-engine page-status probe is unavailable"),
            ),
        };
    }
    let mut request = serde_json::json!({
        "page_id": page_id,
        "principal_id": principal_id.clone(),
    });
    if fast {
        request["fast"] = serde_json::json!(true);
    }
    // Other requests can wait for this answer, so it is read in its own task: a
    // request that is cut off ends only itself.
    let read = tokio::spawn({
        let (state, status_key) = (state.clone(), status_key.clone());
        async move {
            let outcome = read_browser_page_status(&state, request).await;
            complete_browser_page_status_flight(&status_key, outcome.clone());
            outcome
        }
    });
    let outcome = read.await.unwrap_or_else(|_| {
        let outcome = Err("browser-engine page-status probe closed".to_string());
        complete_browser_page_status_flight(&status_key, outcome.clone());
        outcome
    });
    if outcome.is_ok() {
        let _ =
            touch_browser_page(&state.data_dir, &page_id, &principal_id, &owner_launch_id).await;
    }
    browser_page_status_response(outcome)
}

pub(super) async fn browser_app_page_diagnostics(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Path(page_id): Path<String>,
) -> Response {
    let authority =
        match require_runtime_wallet_authority(&state.data_dir, &headers, &[BROWSER_CAPSULE_ID]) {
            Ok(authority) => authority,
            Err(err) => return gateway_provider_error_response("browser", err),
        };
    let context = authority.home_launch_context();
    let owner_launch_id = authority.verified_context().launch_id().to_string();
    if !is_safe_runtime_id(&page_id) {
        return (StatusCode::BAD_REQUEST, "invalid browser page id").into_response();
    }
    let principal_id = context.principal_id().to_string();
    if !touch_browser_page(&state.data_dir, &page_id, &principal_id, &owner_launch_id).await {
        return (StatusCode::NOT_FOUND, "browser session is not active").into_response();
    }
    let call = match browser_provider_resource_call(
        "browser-engine",
        "diagnostics",
        "localhost://browser-engine/page/diagnostics".to_string(),
        serde_json::json!({
            "page_id": page_id,
            "principal_id": principal_id.clone(),
        }),
    ) {
        Ok(call) => call,
        Err((status, message)) => return (status, message).into_response(),
    };
    let response = match browser_provider_resource_response(&state, call).await {
        Ok(value) => value,
        Err((_status, message)) => {
            return gateway_provider_error_response("browser-engine", anyhow::anyhow!(message));
        }
    };
    if let Some(message) = provider_response_error_message(&response) {
        return gateway_provider_error_response("browser-engine", anyhow::anyhow!(message));
    }
    match provider_response_data(&response) {
        Some(data) => {
            let _ = touch_browser_page(&state.data_dir, &page_id, &principal_id, &owner_launch_id)
                .await;
            Json(data).into_response()
        }
        None => gateway_provider_error_response(
            "browser-engine",
            anyhow::anyhow!("browser-engine provider returned an invalid diagnostics response"),
        ),
    }
}

pub(super) async fn browser_app_page_inspection_capabilities(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Path(page_id): Path<String>,
) -> Response {
    browser_page_inspection(state, headers, page_id, None).await
}

pub(super) async fn browser_app_page_inspect(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Path(page_id): Path<String>,
    Json(request): Json<BrowserInspectionRequest>,
) -> Response {
    browser_page_inspection(state, headers, page_id, Some(request)).await
}

fn browser_inspection_error(error: BrowserInspectionError) -> Response {
    (
        StatusCode::from_u16(error.http_status()).unwrap(),
        Json(serde_json::json!({
            "schema": "elastos.browser.inspect-error/v1", "code": error.code(),
            "error": say!("server.browser_page_inspection_could_not_complete"),
        })),
    )
        .into_response()
}

async fn browser_page_inspection(
    state: GatewayState,
    headers: HeaderMap,
    page_id: String,
    request: Option<BrowserInspectionRequest>,
) -> Response {
    let authority =
        match require_runtime_wallet_authority(&state.data_dir, &headers, &[BROWSER_CAPSULE_ID]) {
            Ok(authority) => authority,
            Err(err) => return gateway_provider_error_response("browser", err),
        };
    if !is_safe_runtime_id(&page_id) {
        return browser_inspection_error(BrowserInspectionError::Invalid);
    }
    let principal = authority.home_launch_context().principal_id().to_string();
    let launch = authority.verified_context().launch_id();
    let Some(owner) =
        capture_browser_inspection_owner(&state.data_dir, &page_id, &principal, launch).await
    else {
        return (StatusCode::NOT_FOUND, "browser session is not active").into_response();
    };
    if let Some(request) = request.as_ref() {
        if let Err(error) = request.validate() {
            return browser_inspection_error(error);
        }
    }
    let started = tokio::time::Instant::now();
    let outcome = async {
        let registry = state
            .provider_registry
            .as_ref()
            .ok_or(BrowserInspectionError::Unsupported)?;
        if !gateway_browser_remote::route_matches(
            &state,
            &principal,
            &page_id,
            &owner.engine_route_provider,
        ) {
            let registration = registry
                .registration_for_uri("localhost://browser-engine/page/inspect")
                .await
                .ok_or(BrowserInspectionError::Unsupported)?;
            if registration.provider != owner.engine_route_provider {
                return Err(BrowserInspectionError::OwnerChanged);
            }
        }
        if !browser_inspection_owner_current(&state.data_dir, &owner).await {
            return Err(BrowserInspectionError::OwnerChanged);
        }
        let call = browser_provider_resource_call(
            "browser-engine",
            "inspect",
            "localhost://browser-engine/page/inspect".into(),
            serde_json::json!({
                "page_id": page_id, "principal_id": principal, "request": request,
            }),
        )
        .map_err(|_| BrowserInspectionError::Failed)?;
        // The guest spends at most 1.5s collecting, the adapter at most 2.5s on
        // its control exchange. This read timeout creates no retry or cleanup.
        let response = tokio::time::timeout(
            std::time::Duration::from_secs(4),
            browser_provider_resource_response(&state, call),
        )
        .await
        .map_err(|_| BrowserInspectionError::Failed)?
        .map_err(|_| BrowserInspectionError::Failed)?;
        let mut envelope = &response;
        for _ in 0..4 {
            match envelope.get("status").and_then(serde_json::Value::as_str) {
                Some("error") => {
                    return Err(envelope
                        .get("code")
                        .and_then(serde_json::Value::as_str)
                        .and_then(BrowserInspectionError::from_code)
                        .unwrap_or(BrowserInspectionError::Unsupported))
                }
                Some("ok") => match envelope.get("data") {
                    Some(data) => envelope = data,
                    None => break,
                },
                _ => break,
            }
        }
        validate_browser_inspection_result(
            &page_id,
            request.as_ref(),
            provider_response_data(&response).ok_or(BrowserInspectionError::Failed)?,
        )
    }
    .await;
    // Revalidate both the still-live grant and exact owner before publishing
    // content. A late provider success cannot resurrect or disclose a closed page.
    if require_runtime_wallet_authority(&state.data_dir, &headers, &[BROWSER_CAPSULE_ID]).is_err()
        || !browser_inspection_owner_current(&state.data_dir, &owner).await
    {
        return browser_inspection_error(BrowserInspectionError::OwnerChanged);
    }
    match outcome {
        Ok(value) => {
            gateway_browser_operator::remember_inspection(&state, &owner, &value, started).await;
            if require_runtime_wallet_authority(&state.data_dir, &headers, &[BROWSER_CAPSULE_ID])
                .is_err()
                || !browser_inspection_owner_current(&state.data_dir, &owner).await
            {
                return browser_inspection_error(BrowserInspectionError::OwnerChanged);
            }
            Json(value).into_response()
        }
        Err(error) => browser_inspection_error(error),
    }
}

pub(super) async fn browser_app_page_heartbeat(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Path(page_id): Path<String>,
) -> Response {
    let authority =
        match require_runtime_wallet_authority(&state.data_dir, &headers, &[BROWSER_CAPSULE_ID]) {
            Ok(authority) => authority,
            Err(err) => return gateway_provider_error_response("browser", err),
        };
    let context = authority.home_launch_context();
    let owner_launch_id = authority.verified_context().launch_id().to_string();
    if !is_safe_runtime_id(&page_id) {
        return (StatusCode::BAD_REQUEST, "invalid browser page id").into_response();
    }
    let principal_id = context.principal_id().to_string();
    if !touch_browser_page(&state.data_dir, &page_id, &principal_id, &owner_launch_id).await {
        return (StatusCode::NOT_FOUND, "browser session is not active").into_response();
    }
    Json(serde_json::json!({
        "schema": "elastos.browser.page-heartbeat/v1",
        "page_id": page_id,
        "principal_id": principal_id,
        "ok": true,
    }))
    .into_response()
}

pub(super) async fn browser_app_page_input(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Path(page_id): Path<String>,
    Json(input): Json<BrowserInputRequest>,
) -> Response {
    if headers.contains_key(AUTHORIZATION) {
        return gateway_browser_operator::operator_input(state, headers, page_id, input.event)
            .await;
    }
    if input
        .event
        .get("type")
        .and_then(serde_json::Value::as_str)
        .is_some_and(|kind| kind.starts_with("operator_"))
        || input
            .event
            .get("schema")
            .and_then(serde_json::Value::as_str)
            == Some("elastos.browser.ref-input/v1")
    {
        return (
            StatusCode::FORBIDDEN,
            "operator input requires separate writer admission",
        )
            .into_response();
    }
    let authority =
        match require_runtime_wallet_authority(&state.data_dir, &headers, &[BROWSER_CAPSULE_ID]) {
            Ok(authority) => authority,
            Err(err) => return gateway_provider_error_response("browser", err),
        };
    let context = authority.home_launch_context();
    let owner_launch_id = authority.verified_context().launch_id().to_string();
    if !is_safe_runtime_id(&page_id) {
        return (StatusCode::BAD_REQUEST, "invalid browser page id").into_response();
    }
    let principal_id = context.principal_id().to_string();
    if !touch_browser_page(&state.data_dir, &page_id, &principal_id, &owner_launch_id).await {
        return (StatusCode::NOT_FOUND, "browser session is not active").into_response();
    }
    let event = input.event;
    if let Err(response) = gateway_browser_operator::return_page_to_owner(
        &state,
        &page_id,
        &principal_id,
        &owner_launch_id,
    )
    .await
    {
        return response;
    }
    let browser_command = event
        .get("type")
        .and_then(|value| value.as_str())
        .is_some_and(|value| value == "browser_command");
    let command = event
        .get("command")
        .and_then(|value| value.as_str())
        .unwrap_or_default();
    let navigation_url = event.get("url").and_then(|value| value.as_str());
    if browser_command && matches!(command, "navigate" | "back" | "forward" | "reload") {
        let _ = mark_browser_page_navigating(
            &state.data_dir,
            &page_id,
            &principal_id,
            &owner_launch_id,
            navigation_url,
        )
        .await;
    }
    let call = match browser_provider_resource_call(
        "browser-engine",
        "input",
        "localhost://browser-engine/page/input".to_string(),
        serde_json::json!({
            "page_id": page_id,
            "event": event,
            "principal_id": principal_id.clone(),
        }),
    ) {
        Ok(call) => call,
        Err((status, message)) => return (status, message).into_response(),
    };
    let response = match browser_provider_resource_response(&state, call).await {
        Ok(value) => value,
        Err((_status, message)) => {
            let _ = mark_browser_page_failed(
                &state.data_dir,
                &page_id,
                &principal_id,
                &owner_launch_id,
                message.clone(),
            )
            .await;
            return gateway_provider_error_response("browser-engine", anyhow::anyhow!(message));
        }
    };
    if let Some(message) = provider_response_error_message(&response) {
        let _ = mark_browser_page_failed(
            &state.data_dir,
            &page_id,
            &principal_id,
            &owner_launch_id,
            message.clone(),
        )
        .await;
        return gateway_provider_error_response("browser-engine", anyhow::anyhow!(message));
    }
    match provider_response_data(&response) {
        Some(data) => {
            let _ = mark_browser_page_active(
                &state.data_dir,
                &page_id,
                &principal_id,
                &owner_launch_id,
            )
            .await;
            let _ = touch_browser_page(&state.data_dir, &page_id, &principal_id, &owner_launch_id)
                .await;
            Json(data).into_response()
        }
        None => {
            let _ = mark_browser_page_failed(
                &state.data_dir,
                &page_id,
                &principal_id,
                &owner_launch_id,
                "browser-engine provider returned an invalid input response",
            )
            .await;
            gateway_provider_error_response(
                "browser-engine",
                anyhow::anyhow!("browser-engine provider returned an invalid input response"),
            )
        }
    }
}

pub(super) async fn browser_app_page_close(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Path(page_id): Path<String>,
    close_request: Option<Json<BrowserPageCloseRequest>>,
) -> Response {
    let authority =
        match require_runtime_wallet_authority(&state.data_dir, &headers, &[BROWSER_CAPSULE_ID]) {
            Ok(authority) => authority,
            Err(err) => return gateway_provider_error_response("browser", err),
        };
    let context = authority.home_launch_context();
    let owner_launch_id = authority.verified_context().launch_id().to_string();
    if !is_safe_runtime_id(&page_id) {
        return (StatusCode::BAD_REQUEST, "invalid browser page id").into_response();
    }
    let principal_id = context.principal_id().to_string();
    let (cleanup_id, requested_browser_instance) = match close_request {
        Some(Json(request)) => {
            if request.schema != "elastos.browser.close-request/v2"
                || request.cleanup_id.len() > 128
                || !is_safe_runtime_id(&request.cleanup_id)
            {
                return (StatusCode::BAD_REQUEST, "invalid Browser cleanup handle").into_response();
            }
            let browser_instance = match browser_instance_id(request.browser_instance) {
                Ok(browser_instance) => browser_instance,
                Err(message) => return (StatusCode::BAD_REQUEST, message).into_response(),
            };
            (request.cleanup_id, browser_instance)
        }
        None => {
            return (
                StatusCode::BAD_REQUEST,
                "Browser close requires an opaque Runtime cleanup handle",
            )
                .into_response()
        }
    };
    close_browser_page(
        &state,
        &page_id,
        &principal_id,
        &owner_launch_id,
        &cleanup_id,
        requested_browser_instance.as_deref(),
    )
    .await
}

/// Closes the exact page of this launch. The caller has the launch from a
/// verified token, or holds the app's run itself. A run that is over closes
/// its page also when the person's session ended with it.
pub(super) async fn close_browser_page(
    state: &GatewayState,
    page_id: &str,
    principal_id: &str,
    owner_launch_id: &str,
    cleanup_id: &str,
    requested_browser_instance: Option<&str>,
) -> Response {
    let page_cleanup = match browser_page_cleanup_for_principal(
        &state.data_dir,
        page_id,
        principal_id,
        owner_launch_id,
        cleanup_id,
    )
    .await
    {
        Ok(Some(cleanup)) => cleanup,
        Ok(None) => {
            match browser_reaped_page_tombstone_matches(
                &state.data_dir,
                page_id,
                principal_id,
                owner_launch_id,
                cleanup_id,
                requested_browser_instance,
            )
            .await
            {
                Ok(Some(receipt)) => {
                    return Json(browser_public_already_absent_close_receipt(
                        page_id,
                        cleanup_id,
                        receipt.browser_instance.as_deref(),
                        receipt.profile_durability.as_deref(),
                    ))
                    .into_response();
                }
                Ok(None) => {}
                Err(message) => {
                    return (StatusCode::SERVICE_UNAVAILABLE, message).into_response();
                }
            }
            return (StatusCode::NOT_FOUND, "browser session is not active").into_response();
        }
        Err(message) => return (StatusCode::SERVICE_UNAVAILABLE, message).into_response(),
    };
    let cleanup_owner_launch_id = page_cleanup.engine_cleanup.owner_launch_id.clone();
    let cleanup_browser_instance = page_cleanup.engine_cleanup.browser_instance.as_deref();
    let supplied_instance_matches = requested_browser_instance
        .is_some_and(|instance| cleanup_browser_instance == Some(instance));
    if (cleanup_owner_launch_id != owner_launch_id || requested_browser_instance.is_some())
        && !supplied_instance_matches
    {
        return (StatusCode::NOT_FOUND, "browser session is not active").into_response();
    }
    // The page ends in its own task. When the person closes the tab meanwhile,
    // the page still ends, and the next open waits for nothing else.
    tokio::spawn(close_browser_page_for_owner(
        state.clone(),
        page_id.to_owned(),
        principal_id.to_owned(),
        owner_launch_id.to_owned(),
        page_cleanup,
    ))
    .await
    .unwrap_or_else(|_| {
        (
            StatusCode::SERVICE_UNAVAILABLE,
            "Browser page close did not finish",
        )
            .into_response()
    })
}

async fn close_browser_page_for_owner(
    state: GatewayState,
    page_id: String,
    principal_id: String,
    owner_launch_id: String,
    page_cleanup: BrowserPageCleanup,
) -> Response {
    let state = &state;
    let (page_id, principal_id) = (page_id.as_str(), principal_id.as_str());
    let owner_launch_id = owner_launch_id.as_str();
    let cleanup_owner_launch_id = page_cleanup.engine_cleanup.owner_launch_id.clone();
    if page_cleanup.active_session {
        let _ = mark_browser_page_retiring(
            &state.data_dir,
            page_id,
            principal_id,
            &cleanup_owner_launch_id,
        )
        .await;
    }
    let engine_cleanup = page_cleanup.engine_cleanup.clone();
    if let Err(message) = record_browser_engine_cleanup_obligation(
        &state.data_dir,
        engine_cleanup.clone(),
        page_cleanup.stream_cleanup.clone(),
    )
    .await
    {
        return (StatusCode::SERVICE_UNAVAILABLE, message).into_response();
    }
    let engine_result = attempt_browser_engine_cleanup(state, &engine_cleanup).await;
    let stream_result = if page_cleanup.active_session {
        release_browser_page_and_stream_for_principal(
            state,
            page_id,
            principal_id,
            &cleanup_owner_launch_id,
        )
        .await
    } else {
        close_browser_stream_cleanup(state, page_cleanup.stream_cleanup).await
    };
    // Explicit close owns result retirement. Automatic open-failure cleanup
    // keeps the job so its pending callback can publish the public error.
    forget_browser_open_job_for_owner(&state.data_dir, principal_id, &cleanup_owner_launch_id)
        .await;

    let terminal = if engine_result.is_ok() && stream_result.is_ok() {
        commit_browser_terminal_cleanup(
            state,
            &engine_cleanup,
            Some(owner_launch_id),
            engine_result.as_ref().ok(),
        )
        .await
    } else {
        release_browser_engine_cleanup_claim(&state.data_dir, &engine_cleanup).await;
        Ok(())
    };
    if let Err(message) = terminal {
        release_browser_engine_cleanup_claim(&state.data_dir, &engine_cleanup).await;
        return (StatusCode::SERVICE_UNAVAILABLE, message).into_response();
    }
    if let Err(cleanup_err) = stream_result {
        return (StatusCode::SERVICE_UNAVAILABLE, cleanup_err).into_response();
    }
    match engine_result {
        Ok(receipt) => Json(browser_public_terminal_close_receipt(
            &engine_cleanup,
            &receipt,
        ))
        .into_response(),
        Err(message) => gateway_provider_error_response("browser-engine", anyhow::anyhow!(message)),
    }
}

fn browser_public_already_absent_close_receipt(
    page_id: &str,
    cleanup_id: &str,
    browser_instance: Option<&str>,
    profile_durability: Option<&str>,
) -> serde_json::Value {
    let mut receipt = serde_json::json!({
        "schema": "elastos.browser.close-result/v1",
        "page_id": page_id,
        "closed": false,
        "already_closed": true,
        "cleanup_id": cleanup_id,
        "terminal_effects": {
            "page_absent": true
        },
        "cleanup": {
            "schema": "elastos.browser.runtime-session-cleanup/v1",
            "ok": true,
            "action": "already_absent"
        }
    });
    if let Some(browser_instance) = browser_instance {
        receipt["browser_instance"] = serde_json::json!(browser_instance);
    }
    if let Some(durability) =
        profile_durability.filter(|value| matches!(*value, "failed" | "unknown" | "proved"))
    {
        receipt["profile_durability"] = serde_json::json!(durability);
    }
    receipt
}

fn browser_public_terminal_close_receipt(
    cleanup: &BrowserEngineCleanup,
    receipt: &serde_json::Value,
) -> serde_json::Value {
    let mut public_receipt = serde_json::json!({
        "schema": "elastos.browser.close-result/v1",
        "page_id": cleanup.page_id,
        "closed": true,
        "cleanup_id": cleanup.cleanup_id,
        "terminal_effects": {
            "page_absent": receipt["effects"]["page_absent"],
            "child_absent": receipt["effects"]["child_absent"],
            "vm_absent": receipt["effects"]["vm_absent"],
            "route_absent": receipt["effects"]["route_absent"],
            "socket_absent": receipt["effects"]["socket_absent"]
        },
        "cleanup": {
            "schema": "elastos.browser.runtime-session-cleanup/v1",
            "ok": true,
            "action": "released_exact_runtime_browser_ownership"
        }
    });
    if let Some(browser_instance) = cleanup.browser_instance.as_deref() {
        public_receipt["browser_instance"] = serde_json::json!(browser_instance);
    }
    if let Some(durability) = browser_profile_durability_from_receipt(receipt) {
        public_receipt["profile_durability"] = serde_json::json!(durability);
    }
    if let (Some(authority), Some(transport_receipt)) = (
        cleanup.provider_cleanup.get("transport_authority"),
        cleanup.provider_cleanup.get("transport_receipt"),
    ) {
        if let Ok(proof) = browser_vz_public_transport_proof(authority, transport_receipt) {
            public_receipt["transport_proof"] = proof;
            for effect in [
                "transport_session_absent",
                "turn_process_absent",
                "turn_listener_absent",
                "turn_relay_ports_absent",
                "ordinary_vsock_bridge_absent",
                "media_vsock_bridge_absent",
                "bootstrap_vsock_bridge_absent",
                "hibernation_state_absent",
            ] {
                public_receipt["terminal_effects"][effect] = receipt["effects"][effect].clone();
            }
        }
    }
    public_receipt
}

pub(super) fn browser_terminal_close_receipt(
    cleanup: &BrowserEngineCleanup,
    data: serde_json::Value,
) -> Result<serde_json::Value, String> {
    let expected_binding = &cleanup.provider_cleanup;
    let transport_effects_terminal = expected_binding.get("transport_authority").is_none()
        || [
            "transport_session_absent",
            "turn_process_absent",
            "turn_listener_absent",
            "turn_relay_ports_absent",
            "ordinary_vsock_bridge_absent",
            "media_vsock_bridge_absent",
            "bootstrap_vsock_bridge_absent",
            "hibernation_state_absent",
        ]
        .iter()
        .all(|effect| {
            data.pointer(&format!("/effects/{effect}"))
                .and_then(|value| value.as_bool())
                == Some(true)
        });
    let terminal = data.get("schema").and_then(|value| value.as_str())
        == Some(BROWSER_ENGINE_CLEANUP_RESULT_SCHEMA)
        && data.get("page_id").and_then(|value| value.as_str()) == Some(cleanup.page_id.as_str())
        && data.get("generation").and_then(|value| value.as_str())
            == Some(cleanup.generation.as_str())
        && data.get("binding") == Some(expected_binding)
        && data.get("terminal").and_then(|value| value.as_bool()) == Some(true)
        && data
            .pointer("/effects/page_absent")
            .and_then(|value| value.as_bool())
            == Some(true)
        && data
            .pointer("/effects/child_absent")
            .and_then(|value| value.as_bool())
            == Some(true)
        && data
            .pointer("/effects/vm_absent")
            .and_then(|value| value.as_bool())
            == Some(true)
        && data
            .pointer("/effects/route_absent")
            .and_then(|value| value.as_bool())
            == Some(true)
        && data
            .pointer("/effects/socket_absent")
            .and_then(|value| value.as_bool())
            == Some(true)
        && transport_effects_terminal;
    if !terminal {
        return Err(
            "browser-engine provider did not prove exact terminal cleanup ownership".to_string(),
        );
    }
    Ok(data)
}

type BrowserDisplayAttachOutcome = Result<serde_json::Value, BrowserDisplayError>;

fn display_attach_flights() -> &'static StdMutex<
    std::collections::HashMap<String, Vec<oneshot::Sender<BrowserDisplayAttachOutcome>>>,
> {
    static FLIGHTS: std::sync::OnceLock<
        StdMutex<
            std::collections::HashMap<String, Vec<oneshot::Sender<BrowserDisplayAttachOutcome>>>,
        >,
    > = std::sync::OnceLock::new();
    FLIGHTS.get_or_init(|| StdMutex::new(std::collections::HashMap::new()))
}

fn display_attach_flight_key(
    data_dir: &std::path::Path,
    principal_id: &str,
    page_id: &str,
    request_id: &str,
) -> String {
    format!(
        "{}\n{principal_id}\n{page_id}\n{request_id}",
        data_dir.display()
    )
}

#[cfg(all(test, unix))]
pub(super) fn display_attach_waiters(
    dir: &std::path::Path,
    principal: &str,
    page: &str,
    request: &str,
) -> usize {
    let key = display_attach_flight_key(dir, principal, page, request);
    let flights = display_attach_flights().lock().unwrap();
    flights.get(&key).map_or(0, Vec::len)
}

fn join_display_attach_flight(
    key: String,
) -> Result<(bool, oneshot::Receiver<BrowserDisplayAttachOutcome>), ()> {
    let mut flights = display_attach_flights().lock().map_err(|_| ())?;
    let (tx, rx) = oneshot::channel();
    if let Some(waiters) = flights.get_mut(&key) {
        waiters.push(tx);
        return Ok((false, rx));
    }
    flights.insert(key, vec![tx]);
    Ok((true, rx))
}

fn complete_display_attach_flight(key: &str, outcome: BrowserDisplayAttachOutcome) {
    let waiters = match display_attach_flights().lock() {
        Ok(mut flights) => flights.remove(key).unwrap_or_default(),
        Err(_) => return,
    };
    for waiter in waiters {
        let _ = waiter.send(outcome.clone());
    }
}

async fn execute_browser_display_attach(
    state: GatewayState,
    dispatch: BrowserWebrtcDispatch,
    page_id: String,
    principal_id: String,
    signal: serde_json::Value,
    transport_authority: Option<serde_json::Value>,
) -> BrowserDisplayAttachOutcome {
    let request = serde_json::json!({
        "page_id": page_id,
        "signal": signal,
        "principal_id": principal_id,
    });
    let outcome = async {
        let call = browser_provider_resource_call(
            "browser-engine",
            "webrtc_signal",
            "localhost://browser-engine/page/webrtc_signal".to_string(),
            request,
        )
        .map_err(|_| BrowserDisplayError::Uncertain)?;
        let response = match browser_provider_resource_response(&state, call).await {
            Ok(response) => response,
            Err((_status, _message)) => return Err(BrowserDisplayError::Uncertain),
        };
        let mut envelope = &response;
        for _ in 0..4 {
            match envelope.get("status").and_then(serde_json::Value::as_str) {
                Some("error") => {
                    return Err(envelope
                        .get("code")
                        .and_then(serde_json::Value::as_str)
                        .and_then(BrowserDisplayError::from_code)
                        .unwrap_or(BrowserDisplayError::Uncertain));
                }
                Some("ok") => match envelope.get("data") {
                    Some(data) => envelope = data,
                    None => break,
                },
                _ => break,
            }
        }
        let data = provider_response_data(&response).ok_or(BrowserDisplayError::Uncertain)?;
        validate_browser_display_attach_result(
            &data,
            &page_id,
            signal["request_id"].as_str().unwrap_or(""),
            signal["display_generation"].as_str().unwrap_or(""),
        )?;
        Ok(data)
    }
    .await;
    let data = finish_browser_page_webrtc(&dispatch, outcome).await?;
    if let (Some(authority), Some(endpoint)) = (
        transport_authority.as_ref(),
        state.carrier_endpoint.as_ref(),
    ) {
        if let Ok(Some(binding)) = gateway_browser_remote::consumer_binding(
            &state.data_dir,
            &serde_json::json!({
                "principal_id": principal_id,
                "page_id": page_id,
            }),
        ) {
            crate::carrier::browser_engine_media::rearm_media_stream(
                &state.data_dir,
                endpoint,
                &binding.grant,
                authority,
            )
            .await;
        }
    }
    Ok(data)
}

fn browser_display_attach_http_response(outcome: BrowserDisplayAttachOutcome) -> Response {
    match outcome {
        Ok(data) => Json(data).into_response(),
        Err(error) => browser_display_error_response(error),
    }
}

#[cfg(test)]
mod display_attach_flight_tests {
    use super::{complete_display_attach_flight, join_display_attach_flight};
    use elastos_common::browser_protocol::BrowserDisplayError;

    fn unique_key() -> String {
        format!(
            "test-display-attach-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        )
    }

    #[test]
    fn overlapping_same_id_shares_one_flight_and_the_next_starts_fresh() {
        let key = unique_key();
        let (leader, first) = join_display_attach_flight(key.clone()).unwrap();
        assert!(leader);
        let (leader, second) = join_display_attach_flight(key.clone()).unwrap();
        assert!(!leader);
        let receipt = serde_json::json!({"request_id":"a","page_id":"page:one"});
        complete_display_attach_flight(&key, Ok(receipt.clone()));
        assert_eq!(first.blocking_recv().unwrap().unwrap(), receipt);
        assert_eq!(second.blocking_recv().unwrap().unwrap(), receipt);

        let (leader, retry) = join_display_attach_flight(key.clone()).unwrap();
        assert!(leader);
        complete_display_attach_flight(&key, Err(BrowserDisplayError::Uncertain));
        assert_eq!(
            retry.blocking_recv().unwrap(),
            Err(BrowserDisplayError::Uncertain)
        );
    }
}

pub(super) async fn browser_app_page_webrtc(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Path(page_id): Path<String>,
    Json(input): Json<BrowserWebrtcSignalRequest>,
) -> Response {
    let authority =
        match require_runtime_wallet_authority(&state.data_dir, &headers, &[BROWSER_CAPSULE_ID]) {
            Ok(authority) => authority,
            Err(err) => return gateway_provider_error_response("browser", err),
        };
    let context = authority.home_launch_context();
    let owner_launch_id = authority.verified_context().launch_id().to_string();
    if !is_safe_runtime_id(&page_id) {
        return (StatusCode::BAD_REQUEST, "invalid browser page id").into_response();
    }
    let principal_id = context.principal_id().to_string();
    let signal_type = input.signal_type.clone();
    let channel = match input.channel.as_deref() {
        Some("audio") => "audio",
        Some("video") | None => "video",
        _ => {
            return (
                StatusCode::BAD_REQUEST,
                "Browser WebRTC channel is unsupported",
            )
                .into_response()
        }
    }
    .to_string();
    let mut signal = match browser_webrtc_signal_value(input) {
        Ok(signal) => signal,
        Err(err) => return (StatusCode::BAD_REQUEST, err.to_string()).into_response(),
    };
    let transport_authority = match touch_browser_page_transport_authority(
        &state.data_dir,
        &page_id,
        &principal_id,
        &owner_launch_id,
    )
    .await
    {
        Some(authority) => authority,
        None => {
            return (StatusCode::NOT_FOUND, "browser session is not active").into_response();
        }
    };
    if signal_type == "display_attach" {
        if let Some(authority) = transport_authority.as_ref() {
            let data_dir = state.data_dir.clone();
            let authority = authority.clone();
            tokio::spawn(async move {
                crate::carrier::browser_engine_media::preadmit_media_stream(&data_dir, &authority)
                    .await;
            });
        }
    }
    if let Some(authority) = transport_authority.as_ref() {
        if let Err(message) = normalize_browser_vz_webrtc_signal(authority, &mut signal) {
            return gateway_provider_error_response("browser", anyhow::anyhow!(message));
        }
    }
    let dispatch = match begin_browser_page_webrtc(
        &state.data_dir,
        &page_id,
        &principal_id,
        &owner_launch_id,
        &signal,
    )
    .await
    {
        Ok(dispatch) => dispatch,
        Err(error) => return browser_display_error_response(error),
    };
    if let Some(cached) = dispatch.cached.clone() {
        return match finish_browser_page_webrtc(&dispatch, Ok(cached)).await {
            Ok(value) => Json(value).into_response(),
            Err(error) => browser_display_error_response(error),
        };
    }
    if signal_type == "display_attach" {
        let request_id = signal
            .get("request_id")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("")
            .to_string();
        let flight_key =
            display_attach_flight_key(&state.data_dir, &principal_id, &page_id, &request_id);
        return match join_display_attach_flight(flight_key.clone()) {
            Ok((owns, waiter)) => {
                if owns {
                    match begin_browser_page_webrtc(
                        &state.data_dir,
                        &page_id,
                        &principal_id,
                        &owner_launch_id,
                        &signal,
                    )
                    .await
                    {
                        Ok(again) if again.cached.is_some() => {
                            let cached = again
                                .cached
                                .clone()
                                .expect("display attach cache was present");
                            let outcome = finish_browser_page_webrtc(&again, Ok(cached)).await;
                            complete_display_attach_flight(&flight_key, outcome);
                        }
                        Ok(_) => {
                            let work_state = state.clone();
                            tokio::spawn(async move {
                                let outcome = execute_browser_display_attach(
                                    work_state,
                                    dispatch,
                                    page_id,
                                    principal_id,
                                    signal,
                                    transport_authority,
                                )
                                .await;
                                complete_display_attach_flight(&flight_key, outcome);
                            });
                        }
                        Err(error) => {
                            complete_display_attach_flight(&flight_key, Err(error));
                        }
                    }
                }
                match waiter.await {
                    Ok(outcome) => browser_display_attach_http_response(outcome),
                    Err(_) => browser_display_error_response(BrowserDisplayError::Uncertain),
                }
            }
            Err(()) => browser_display_attach_http_response(
                execute_browser_display_attach(
                    state,
                    dispatch,
                    page_id,
                    principal_id,
                    signal,
                    transport_authority,
                )
                .await,
            ),
        };
    }
    let mut request = serde_json::json!({
        "page_id": page_id, "signal": signal, "principal_id": principal_id,
    });
    if signal_type != "display_attach" {
        request["channel"] = serde_json::json!(channel);
    }
    let mut legacy_error = None;
    let outcome = async {
        let call = browser_provider_resource_call(
            "browser-engine",
            "webrtc_signal",
            "localhost://browser-engine/page/webrtc_signal".to_string(),
            request,
        )
        .map_err(|_| BrowserDisplayError::Uncertain)?;
        let response = match browser_provider_resource_response(&state, call).await {
            Ok(response) => response,
            Err((_status, message)) => {
                if signal_type != "display_attach" {
                    legacy_error = Some(message);
                }
                return Err(BrowserDisplayError::Uncertain);
            }
        };
        let mut envelope = &response;
        for _ in 0..4 {
            match envelope.get("status").and_then(serde_json::Value::as_str) {
                Some("error") => {
                    if signal_type != "display_attach"
                        && envelope
                            .get("code")
                            .and_then(serde_json::Value::as_str)
                            .and_then(BrowserDisplayError::from_code)
                            .is_none()
                    {
                        legacy_error = provider_response_error_message(&response);
                    }
                    return Err(envelope
                        .get("code")
                        .and_then(serde_json::Value::as_str)
                        .and_then(BrowserDisplayError::from_code)
                        .unwrap_or(BrowserDisplayError::Uncertain));
                }
                Some("ok") => match envelope.get("data") {
                    Some(data) => envelope = data,
                    None => break,
                },
                _ => break,
            }
        }
        let data = provider_response_data(&response).ok_or(BrowserDisplayError::Uncertain)?;
        if signal_type == "display_attach" {
            validate_browser_display_attach_result(
                &data,
                &page_id,
                signal["request_id"].as_str().unwrap_or(""),
                signal["display_generation"].as_str().unwrap_or(""),
            )?;
            Ok(data)
        } else {
            let data = match validate_browser_webrtc_response(&signal_type, data) {
                Ok(data) => data,
                Err(error) => {
                    legacy_error = Some(error.to_string());
                    return Err(BrowserDisplayError::Uncertain);
                }
            };
            if let Some(generation) = signal.get("display_generation") {
                if data.get("display_generation") != Some(generation)
                    || data.get("page_id") != Some(&serde_json::json!(page_id))
                    || (signal_type != "offer"
                        && data.get("accepted") != Some(&serde_json::json!(true)))
                {
                    return Err(BrowserDisplayError::GenerationMismatch);
                }
            }
            Ok(data)
        }
    }
    .await;
    match finish_browser_page_webrtc(&dispatch, outcome).await {
        Ok(data) => {
            if signal_type == "display_attach" {
                if let (Some(authority), Some(endpoint)) = (
                    transport_authority.as_ref(),
                    state.carrier_endpoint.as_ref(),
                ) {
                    if let Ok(Some(binding)) = gateway_browser_remote::consumer_binding(
                        &state.data_dir,
                        &serde_json::json!({"principal_id": principal_id, "page_id": page_id}),
                    ) {
                        crate::carrier::browser_engine_media::rearm_media_stream(
                            &state.data_dir,
                            endpoint,
                            &binding.grant,
                            authority,
                        )
                        .await;
                    }
                }
            }
            Json(data).into_response()
        }
        Err(BrowserDisplayError::Uncertain) if legacy_error.is_some() => {
            gateway_provider_error_response(
                "browser-engine",
                anyhow::anyhow!(legacy_error.unwrap()),
            )
        }
        Err(error) => browser_display_error_response(error),
    }
}

fn browser_display_error_response(error: BrowserDisplayError) -> Response {
    (
        StatusCode::from_u16(error.http_status()).expect("fixed Browser display HTTP status"),
        Json(serde_json::json!({"code": error.code(), "error": error.message()})),
    )
        .into_response()
}

#[cfg(test)]
mod browser_open_outcome_tests {
    use super::*;

    /// Browser's Engine starts only together with Home. When it was refused then
    /// and its parts were put back since, only a new start of Home helps, so the
    /// person is not sent to another Engine.
    #[tokio::test]
    async fn an_engine_that_did_not_start_with_home_asks_for_a_new_start() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config/browser-engine-adapter.json");
        std::fs::create_dir_all(config.parent().unwrap()).unwrap();
        let select = |launcher: &str| {
            let program = serde_json::json!({"program": launcher});
            let adapter = serde_json::json!({"kind": "chromium_microvm", "supervisor": program});
            std::fs::write(
                &config,
                serde_json::json!({"adapters": [adapter]}).to_string(),
            )
            .unwrap();
        };
        let registry = ProviderRegistry::new();
        let gone = BrowserCompatibilityError::EngineUnavailable;
        let ask = |adapter: Option<&'static str>, error: BrowserCompatibilityError| {
            let (data, registry) = (dir.path(), &registry);
            async move {
                let read = Default::default();
                own_engine_failure(data, registry, "darwin-arm64", adapter, &error, &read).await
            }
        };
        select("bin/browser-vm-engine-supervisor");
        for adapter in [None, Some("browser-vm-product")] {
            let body = ask(adapter, gone.clone()).await.unwrap().status_value();
            assert_eq!(body["code"], "browser_host_setup_required");
            assert_eq!(
                body["message"],
                "Browser did not start together with Home. Its parts are in order now. Close Home, start it again, then open Browser."
            );
        }
        // Another Engine, another cause and an Engine elsewhere keep their answer.
        assert!(ask(Some("other"), gone.clone()).await.is_none());
        let other = BrowserCompatibilityError::NoCompatibleEngine;
        assert!(ask(None, other).await.is_none());
        select("bin/browser-vm-remote-vz-launcher");
        assert!(ask(None, gone).await.is_none());
    }

    #[test]
    fn runtime_viewer_ingress_capacity_copy_keeps_its_cause_private() {
        let diagnostic = anyhow::anyhow!("private listener configuration")
            .context("Runtime viewer ingress capacity unavailable");
        let failure = BrowserOpenFailure::provider("browser", diagnostic);
        assert_eq!(failure.diagnostic.chain().count(), 2);
        let public = failure.status_value();
        assert_eq!(
            public["message"],
            "Runtime viewer ingress capacity unavailable"
        );
        assert!(!public
            .to_string()
            .contains("private listener configuration"));
    }

    #[tokio::test]
    async fn a_failed_open_ends_the_wallet_key_before_its_cleanup() {
        let dir = tempfile::tempdir().unwrap();
        let state = super::super::gateway_tests::test_state(dir.path());
        let reservation = reserve_browser_launch(
            dir.path(),
            "person:local:key",
            BrowserLaunchLifecycle {
                owner_launch_id: "launch:key".to_string(),
                browser_instance: None,
                url: "https://ela.city/".to_string(),
                exit_id: "local-runtime".to_string(),
                engine_route_provider: "browser-engine".to_string(),
                selected_engine_adapter: None,
                service_selection: None,
                profile_key_hash: None,
                vm_key_hash: None,
            },
        )
        .await
        .unwrap();
        let key = issue_browser_wallet_key(&reservation, "launch-token", "/s.sock", Some(8090))
            .await
            .unwrap();
        let token = launch_token_for_browser_wallet_key(dir.path(), &key).await;
        assert_eq!(token.unwrap().as_str(), "launch-token");
        // Cleanup cannot find this page, so its record stays for a later try.
        reap_browser_open_effect_after_failure(
            &state,
            &reservation,
            "page:unknown",
            "person:local:key",
            "launch:key",
            true,
        )
        .await;
        assert!(launch_token_for_browser_wallet_key(dir.path(), &key)
            .await
            .is_none());
        release_browser_launch(&reservation).await;
    }

    #[test]
    fn exit_failure_copy_preserves_each_known_reason_and_keeps_diagnostics_private() {
        let unset = "No Browser Exit backend is configured for open_stream; exit-provider refuses direct host networking";
        let known = [
            "Remote Carrier Exit is not permitted for this principal",
            "Remote Carrier Exit grant is expired",
            "Remote Carrier Exit active stream quota is exhausted",
            unset,
        ];
        let shown = [
            "The remote Exit is not permitted for this principal",
            "The grant for the remote Exit is expired",
            "All streams on the remote Exit are in use",
            unset,
        ];
        for (message, shown) in known.into_iter().zip(shown) {
            let failure = BrowserOpenFailure::provider("exit", anyhow::anyhow!(message));
            assert_eq!(failure.status_value()["message"], shown);
        }
        let public = BrowserOpenFailure::provider("exit", anyhow::anyhow!(
            "exit provider unavailable: No Browser Exit provider is configured for stream; /private/exit/socket failed"
        )).status_value();
        assert_eq!(public["message"], "exit provider unavailable.");
        assert!(!public.to_string().contains("/private/exit/socket"));
    }

    #[test]
    fn selected_exit_host_refusal_keeps_specific_public_copy() {
        let diagnostic = anyhow::anyhow!("private Exit configuration").context(
            "Selected Browser Exit node does not allow host example.com; exit-provider refuses direct host networking"
        );
        let public = BrowserOpenFailure::provider("exit", diagnostic).status_value();
        assert_eq!(
            public["message"],
            "Selected Browser Exit node does not allow this host; exit-provider refuses direct host networking"
        );
        assert!(!public.to_string().contains("private Exit configuration"));
    }

    #[tokio::test]
    async fn engine_provider_constructor_keeps_all_diagnostics_out_of_response_bodies() {
        for message in [
            "browser-engine provider unavailable: /private/engine/rootfs.img",
            "private host blocked: /private/engine/rootfs.img",
            "invalid engine reply: /private/engine/rootfs.img",
            "page not found: /private/engine/rootfs.img",
            "engine failed: /private/engine/rootfs.img",
            "This Browser profile requires an approved transfer: /private/engine/rootfs.img",
        ] {
            let expected_status =
                gateway_provider_error_tuple("browser-engine", anyhow::anyhow!(message)).0;
            let response = BrowserOpenFailure::provider("browser-engine", anyhow::anyhow!(message))
                .into_response();
            assert_eq!(response.status(), expected_status);
            let body = axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap();
            assert!(!String::from_utf8_lossy(&body).contains("/private/engine/rootfs.img"));
            let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(
                payload["message"],
                "Browser Engine failed to start cleanly."
            );
            assert_eq!(payload["code"], "provider_error");
        }
    }

    #[test]
    fn engine_failure_projection_logs_private_error_chain_once() {
        // Parallel route tests use this callsite too. Keep the capture in a
        // fresh process with one subscriber and one selected test.
        const CHILD: &str = "ELASTOS_TEST_BROWSER_OPEN_LOG_CHILD";
        if std::env::var_os(CHILD).is_none() {
            let qualified = concat!(
                module_path!(),
                "::engine_failure_projection_logs_private_error_chain_once"
            );
            let name = qualified.split_once("::").unwrap().1;
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", name, "--nocapture", "--color", "never"])
                .env(CHILD, "1")
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout);
            assert!(
                output.status.success() && stdout.contains("1 passed;"),
                "{stdout}\n{}",
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        }
        #[derive(Clone)]
        struct LogWriter(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);
        impl std::io::Write for LogWriter {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(bytes);
                Ok(bytes.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let output = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let writer = LogWriter(std::sync::Arc::clone(&output));
        let subscriber = tracing_subscriber::fmt()
            .with_max_level(tracing::Level::DEBUG)
            .with_ansi(false)
            .without_time()
            .with_writer(move || writer.clone())
            .finish();
        let _subscriber =
            crate::isolated_test_subscriber::with_isolated_test_subscriber(subscriber);
        let message = "browser-engine provider unavailable: /private/engine/rootfs.img";
        let failure = BrowserOpenFailure::provider(
            "browser-engine",
            anyhow::anyhow!(message)
                .context("browser-engine provider unavailable: open request failed"),
        );
        assert_eq!(failure.public.status, StatusCode::SERVICE_UNAVAILABLE);
        assert!(
            output.lock().unwrap().is_empty(),
            "constructors keep diagnostics for the projection"
        );
        assert!(!failure.status_value().to_string().contains(message));
        let log = String::from_utf8(output.lock().unwrap().clone()).unwrap();
        assert!(log.contains("WARN"), "{log}");
        assert!(log.contains("Browser Engine open failed"), "{log}");
        assert!(log.contains("status=503"), "{log}");
        assert!(log.contains(message), "{log}");
        assert!(log.contains("open request failed"), "{log}");
        assert_eq!(
            log.matches("Browser Engine open failed").count(),
            1,
            "{log}"
        );

        for (status, message, outcome, level) in [
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                "Browser effect audit failed: audit storage unavailable",
                browser_terminal_pre_effect_outcome(),
                "WARN",
            ),
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                "Browser effect audit failed: audit storage unavailable",
                browser_terminal_post_effect_outcome(),
                "WARN",
            ),
            (
                StatusCode::CONFLICT,
                "Browser lifecycle already owns a different open intent",
                browser_terminal_pre_effect_outcome(),
                "DEBUG",
            ),
        ] {
            output.lock().unwrap().clear();
            let mut failure =
                BrowserOpenFailure::runtime(status, message).with_outcome(outcome.clone());
            failure.diagnostic = failure.diagnostic.context("private Runtime fault context");
            assert!(output.lock().unwrap().is_empty());
            let public = failure.status_value();
            assert_eq!(public["http_status"], status.as_u16());
            assert_eq!(public["outcome"], outcome);
            assert!(!public.to_string().contains("private Runtime fault context"));
            if level == "WARN" {
                assert_eq!(public["message"], "Browser could not open. Try again.");
                assert!(!public.to_string().contains(message));
            } else {
                assert_eq!(public["message"], message);
            }
            let log = String::from_utf8(output.lock().unwrap().clone()).unwrap();
            assert_eq!(log.lines().count(), 1, "{log}");
            assert!(log.contains(level), "{log}");
            assert!(log.contains("code=\"runtime_error\""), "{log}");
            assert!(log.contains("error="), "{log}");
            assert_eq!(log.matches(message).count(), 1, "{log}");
            assert_eq!(
                log.matches("private Runtime fault context").count(),
                1,
                "{log}"
            );
            if level == "DEBUG" {
                assert!(!log.contains("WARN"), "{log}");
            }
        }

        output.lock().unwrap().clear();
        let data = tempfile::tempdir().unwrap();
        let failure = browser_host_setup_failure(data.path(), "linux-arm64", None).unwrap();
        assert!(output.lock().unwrap().is_empty());
        let public = failure.status_value();
        let log = String::from_utf8(output.lock().unwrap().clone()).unwrap();
        assert!(log.contains("DEBUG"), "{log}");
        assert!(!log.contains("WARN"), "{log}");
        assert!(log.contains("browser_host_setup_required"), "{log}");
        assert_eq!(log.matches("Browser open rejected").count(), 1, "{log}");
        for _ in 0..2 {
            let polled = browser_open_status_value(
                "setup-refusal",
                BrowserOpenJobSnapshot::Failed(public.clone()),
            );
            assert_eq!(polled["error"], public);
        }
        assert_eq!(*output.lock().unwrap(), log.as_bytes());
    }

    #[test]
    fn runtime_admission_copy_keeps_diagnostic_text_private() {
        let conflict = "Browser lifecycle already owns a different open intent";
        assert_eq!(
            BrowserOpenFailure::runtime(StatusCode::CONFLICT, conflict).status_value()["message"],
            conflict,
        );
        for diagnostic in [
            format!("{conflict}: /private/engine/rootfs.img"),
            "Browser capacity unavailable: /private/engine/rootfs.img".to_string(),
            "/private/engine/rootfs.img".to_string(),
        ] {
            let public = BrowserOpenFailure::runtime(StatusCode::SERVICE_UNAVAILABLE, diagnostic)
                .status_value();
            assert!(!public.to_string().contains("/private/engine/rootfs.img"));
        }
    }

    #[test]
    fn engine_error_keeps_status_while_projection_keeps_diagnostics_private() {
        for (message, status) in [
            (
                "browser-engine provider unavailable: private diagnostic",
                StatusCode::SERVICE_UNAVAILABLE,
            ),
            (
                "private host blocked: private diagnostic",
                StatusCode::FORBIDDEN,
            ),
            (
                "invalid engine reply: private diagnostic",
                StatusCode::BAD_REQUEST,
            ),
            ("page not found: private diagnostic", StatusCode::NOT_FOUND),
            ("private diagnostic", StatusCode::INTERNAL_SERVER_ERROR),
        ] {
            let failure = BrowserOpenFailure::engine_provider(message);
            assert_eq!(failure.public.status, status);
            assert_eq!(
                failure.status_value()["message"],
                "Browser Engine failed to start cleanly."
            );
        }
    }
    #[cfg(unix)]
    #[test]
    fn unprepared_linux_browser_open_explains_setup_and_restart_before_acquiring_effects() {
        let data = tempfile::tempdir().unwrap();
        for adapter in [None, Some("browser-vm-product")] {
            let failure = browser_host_setup_failure(data.path(), "linux-arm64", adapter).unwrap();
            assert_eq!(failure.public.status, StatusCode::CONFLICT);
            let body = failure.status_value();
            assert_eq!(body["code"], "browser_host_setup_required");
            assert_eq!(body["stage"], "engine_readiness");
            let message = body["message"].as_str().unwrap();
            assert!(message.contains("elastos setup --browser"));
            assert!(message.contains("close Home and start it again with elastos home --browser"));
            assert_eq!(body["outcome"]["effects"]["vm_acquired"], false);
        }
        assert!(
            browser_host_setup_failure(data.path(), "linux-arm64", Some("remote-engine")).is_none()
        );
        assert!(browser_host_setup_failure(data.path(), "darwin-arm64", None).is_none());
        assert!(std::fs::read_dir(data.path()).unwrap().next().is_none());
    }

    #[test]
    fn each_browser_host_tool_has_a_label_on_both_computers() {
        let components: serde_json::Value =
            serde_json::from_str(include_str!("../../../../../components.json")).unwrap();
        let host = &components["profiles"]["browser-host"]["components"];
        for name in host.as_array().unwrap() {
            let name = name.as_str().unwrap();
            let label = crate::setup::BrowserToolRefused::display_name(name).unwrap();
            let tool = crate::setup::BrowserToolRefused::changed_for_test(name, "private");
            assert!(tool.for_person().contains(label));
            assert!(!label.contains("network"));
        }
    }

    #[test]
    fn remote_tool_refusal_names_the_tool_and_the_computer_after_cleanup() {
        let tool = crate::setup::BrowserToolRefused::changed_for_test("python3", "lib/os.py");
        let reply = gateway_browser_remote::launch_failure(&tool.into());
        assert_eq!(reply["status"], "error");
        assert!(!reply.to_string().contains("lib/os.py"));
        let outcome = browser_cleanup_pending_outcome(false, false, true);
        let body = BrowserOpenFailure::remote_tool(&reply)
            .unwrap()
            .with_outcome(outcome.clone())
            .status_value();
        assert_eq!(body["outcome"], outcome);
        assert_eq!(body["code"], "browser_host_setup_required");
        assert_eq!(body["message"], "Browser could not use python3. On the computer running the Engine, close Home, run elastos setup, then start Home again.");
        let spoofed = serde_json::json!({"status":"error","code":"browser_tool_refused","tool":"python3/private"});
        assert!(BrowserOpenFailure::remote_tool(&spoofed).is_none());
        let other = gateway_browser_remote::launch_failure(&anyhow::anyhow!("private detail"));
        assert_eq!(other["code"], "browser_engine_unavailable");
        assert!(BrowserOpenFailure::remote_tool(&other).is_none());
    }

    /// Browser's page shows this message as it is. The log keeps the file.
    #[test]
    fn a_refused_tool_of_browser_is_named_on_its_page_without_technical_words() {
        let refused = crate::setup::BrowserToolRefused::changed_for_test("python3", "lib/os.py");
        let error = anyhow::Error::from(refused).context("private place /home/me");
        let body = BrowserOpenFailure::own_engine(error).status_value();
        assert_eq!(body["code"], "browser_host_setup_required");
        assert_eq!(body["stage"], "engine_readiness");
        assert_eq!(
            body["message"],
            "A part of Browser was changed or is damaged: python3. Open Browser again, and Home fetches this part anew. If this message stays, close Home, run: elastos setup, then start Home."
        );
        assert!(!body.to_string().contains("private"), "{body}");
        let other = BrowserOpenFailure::own_engine(anyhow::anyhow!("private diagnostic"));
        assert_eq!(
            other.status_value()["message"],
            "Browser Engine failed to start cleanly."
        );
    }

    #[test]
    fn failed_open_serializes_cleanup_pending_separately_from_pre_effect_failure() {
        let pending = BrowserOpenFailure::runtime(
            StatusCode::SERVICE_UNAVAILABLE,
            "Browser cleanup remains owned by Runtime",
        )
        .with_outcome(browser_cleanup_pending_outcome(true, true, false))
        .status_value();
        let pre_effect = BrowserOpenFailure::runtime(
            StatusCode::SERVICE_UNAVAILABLE,
            "Browser VM was not acquired",
        )
        .status_value();

        assert_eq!(pending["outcome"]["state"], "cleanup_pending");
        assert_eq!(pending["outcome"]["effects"]["page_acquired"], true);
        assert_eq!(
            pre_effect["outcome"]["state"],
            "terminal_pre_effect_failure"
        );
        assert_eq!(pre_effect["outcome"]["effects"]["page_acquired"], false);
        assert_eq!(pre_effect["outcome"]["effects"]["vm_acquired"], false);
    }

    #[test]
    fn dispatched_runtime_failures_remain_indeterminate_without_typed_settlement() {
        assert!(matches!(
            browser_launch_reconciliation_decision(Ok(
                BrowserDispatchedLaunchReconciliation::CleanupPending
            )),
            BrowserLaunchReconciliationDecision::RetainIndeterminate(None)
        ));
        assert!(matches!(
            browser_launch_reconciliation_decision(Err(
                "injected Runtime reconciliation timeout".to_string()
            )),
            BrowserLaunchReconciliationDecision::RetainIndeterminate(Some(message))
                if message == "injected Runtime reconciliation timeout"
        ));
        assert!(matches!(
            browser_launch_reconciliation_decision(Ok(
                BrowserDispatchedLaunchReconciliation::DidNotAct
            )),
            BrowserLaunchReconciliationDecision::DidNotAct
        ));
    }
}

#[cfg(test)]
mod r4_root_tests {
    #[cfg(unix)]
    use super::*;
    #[cfg(unix)]
    use crate::auth::r4_fixture::{store, AGENT_ROOT, HUMAN_ROOT, ID};
    #[cfg(unix)]
    use crate::auth::PrincipalKind;
    #[cfg(unix)]
    #[test]
    fn r4_browser_profile_uses_resolved_root() {
        let missing = tempfile::tempdir().unwrap();
        let result = super::super::gateway_home_token::wallet_principal_root(missing.path(), ID)
            .and_then(|root| browser_profile_launch_descriptor(missing.path(), ID, &root));
        assert_eq!(
            result.unwrap_err().to_string(),
            "Wallet authority principal root unresolved"
        );
        for (kind, expected) in [
            (PrincipalKind::Agent, AGENT_ROOT),
            (PrincipalKind::Human, HUMAN_ROOT),
        ] {
            let dir = tempfile::tempdir().unwrap();
            store(dir.path(), kind);
            let root = super::super::gateway_home_token::wallet_principal_root(
                dir.path(),
                crate::auth::r4_fixture::principal_id(kind),
            )
            .unwrap();
            let (disk, descriptor) = browser_profile_launch_descriptor(
                dir.path(),
                crate::auth::r4_fixture::principal_id(kind),
                &root,
            )
            .unwrap();
            let uri = format!("{expected}/BrowserProfiles/default/profile.ext4");
            assert_eq!(descriptor["uri"], uri, "R4 Browser profile root");
            let mut home = dir.path().to_owned();
            if cfg!(target_os = "linux") && matches!(kind, PrincipalKind::Human) {
                home.push("browser-profiles");
            }
            assert_eq!(disk, rooted_localhost_fs_path(&home, &uri).unwrap());
            assert_eq!(
                descriptor["public_uri"],
                "localhost://Users/self/BrowserProfiles/default/profile.ext4"
            );
        }
    }

    /// The files of Home that hold a key, each where Home itself says that it is.
    #[cfg(unix)]
    #[test]
    fn browsers_machine_reads_no_key_of_home() {
        let name =
            "api::gateway::gateway_browser::r4_root_tests::browsers_machine_reads_no_key_of_home";
        if !crate::binaries::run_isolated(name) {
            return;
        }
        let around = tempfile::tempdir().unwrap();
        let home = around.path().join("elastos");
        std::fs::create_dir(&home).unwrap();
        let links = crate::shares::share_signing_key_path();
        let links = links.strip_prefix(crate::sources::default_data_dir());
        let keys = [
            home.join(links.unwrap()),
            crate::publisher_key::publisher_key_path(&home),
            crate::home_opens_itself::key_path(&home).unwrap(),
            home.join("ElastOS/System/Auth/recovery-archive.key"),
            home.join("identity/device.key"),
        ];
        for key in &keys {
            std::fs::create_dir_all(key.parent().unwrap()).unwrap();
            std::fs::write(key, b"private").unwrap();
        }
        let cat = FsPath::new("/bin/cat").canonicalize().unwrap();
        for key in &keys {
            let plan = elastos_runtime::provider::FencePlan::vm_host(&home, vec![], vec![]);
            let mut machine = plan.unwrap().command(&cat).unwrap();
            let read = machine.arg(key).output().unwrap();
            assert!(read.stdout.is_empty() && !read.status.success(), "{key:?}");
        }
    }

    /// The machine runs in its box before anybody has a disk. It then makes the
    /// disk of a new person, and it finds the one that an earlier Home made.
    #[cfg(unix)]
    #[test]
    fn browsers_machine_opens_the_disk_that_home_names() {
        // Its start holds the open files of other tests for a moment.
        let name = "api::gateway::gateway_browser::r4_root_tests::browsers_machine_opens_the_disk_that_home_names";
        if !crate::binaries::run_isolated(name) {
            return;
        }
        use std::io::Write;
        use std::process::Stdio;
        for earlier in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            store(dir.path(), PrincipalKind::Human);
            let id = crate::auth::r4_fixture::principal_id(PrincipalKind::Human);
            let sh = FsPath::new("/bin/sh").canonicalize().unwrap();
            let plan = elastos_runtime::provider::FencePlan::vm_host(dir.path(), vec![], vec![]);
            let mut machine = plan.unwrap().command(&sh).unwrap();
            machine.env("PATH", "/bin:/usr/bin").stdin(Stdio::piped());
            let mut machine = machine.stdout(Stdio::piped()).spawn().unwrap();

            let old = format!("{HUMAN_ROOT}/BrowserProfiles/default/profile.ext4");
            let old = rooted_localhost_fs_path(dir.path(), &old).unwrap();
            let person = old.ancestors().nth(3).unwrap();
            std::fs::create_dir_all(person).unwrap();
            std::fs::write(person.join("note.txt"), b"private").unwrap();
            if earlier {
                std::fs::create_dir_all(old.parent().unwrap()).unwrap();
                std::fs::write(&old, b"signed in,").unwrap();
            }
            let root = super::super::gateway_home_token::wallet_principal_root(dir.path(), id);
            let root = root.unwrap();
            for _ in 0..2 {
                let (disk, _) = browser_profile_launch_descriptor(dir.path(), id, &root).unwrap();
                let script = format!(
                    "mkdir -p '{}' && printf opened, >> '{}'\ncat '{}'\n",
                    disk.parent().unwrap().display(),
                    disk.display(),
                    person.join("note.txt").display(),
                );
                let words = machine.stdin.as_mut().unwrap();
                words.write_all(script.as_bytes()).unwrap();
            }
            drop(machine.stdin.take());
            let done = machine.wait_with_output().unwrap();
            assert!(done.stdout.is_empty(), "{done:?}");
            // An earlier Home looks in the old place.
            let kept = std::fs::read_to_string(&old).unwrap();
            let before = if earlier { "signed in," } else { "" };
            assert_eq!(kept, format!("{before}opened,opened,"));
            // The whole folder of a Home can be moved.
            let moved = tempfile::tempdir().unwrap();
            let home = moved.path().join("home");
            std::fs::rename(dir.path(), &home).unwrap();
            let there = home.join(old.strip_prefix(dir.path()).unwrap());
            assert_eq!(std::fs::read_to_string(there).unwrap(), kept);
            std::fs::rename(&home, dir.path()).unwrap();
        }
    }
}

#[cfg(test)]
#[test]
fn method_examples_close_receipt() {
    let receipt =
        browser_public_already_absent_close_receipt("page:one", "cleanup", None, Some("proved"));
    for app in ["browser", "browser/sealed"] {
        crate::api::method_examples::check_output(
            &format!("{app}/page.close"),
            std::slice::from_ref(&receipt),
        );
    }
}
