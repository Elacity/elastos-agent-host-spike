//! Browser provider envelope and response helpers.

use super::*;
use crate::provider_resource::build_capability_resource;

/// What a person may read of a failed Engine: that only the website did not
/// open, or that Browser itself failed. Chromium names its own lost connection
/// too, and that one is Browser's. A website that never answers has no name
/// from Chromium: only the going there was not done in time.
pub(super) fn engine_failure_words(
    diagnostic: &anyhow::Error,
) -> (BrowserOpenFailureCode, &'static str) {
    const OWN: [&str; 3] = ["PROXY_CONNECTION", "INTERNET_DISCONNECTED", "NETWORK_"];
    const NO_ANSWER: &str = "timed out waiting for browser CDP response Page.navigate";
    let text = format!("{diagnostic:#}");
    let mut named = text.split("net::ERR_").skip(1);
    if named.any(|why| !OWN.iter().any(|own| why.starts_with(own))) || text.contains(NO_ANSWER) {
        return (
            BrowserOpenFailureCode::WebsiteDidNotOpen,
            say!("server.this_website_did_not_open_check_the_address"),
        );
    }
    if let Some(words) = failed_start_step(&text).or_else(|| late_page(&text)) {
        return (BrowserOpenFailureCode::ProviderError, words);
    }
    (
        BrowserOpenFailureCode::ProviderError,
        say!("server.browser_engine_failed_to_start_cleanly"),
    )
}

/// The steps of the start of Browser's machine, as the machine names them and
/// as a person reads them.
const START_STEPS: [(&str, &str); 7] = [
    ("link", "the connection to Home"),
    ("profile", "the stored data"),
    ("display", "the display"),
    ("sound", "the sound"),
    ("pages", "the part that loads websites"),
    ("picture", "the picture"),
    ("control", "the controls"),
];

/// What a person reads when one step of the start failed.
fn start_step_words(at: usize) -> &'static str {
    static SAID: [std::sync::OnceLock<String>; START_STEPS.len()] =
        [const { std::sync::OnceLock::new() }; START_STEPS.len()];
    SAID[at].get_or_init(|| {
        format!(
            say!("server.a_part_of_browser_is_not_ready"),
            tool = START_STEPS[at].1,
            next = say!("server.browser_did_not_start_try_again")
        )
    })
}

fn failed_start_step(text: &str) -> Option<&'static str> {
    let (_, rest) = text.split_once("Browser start step failed: ")?;
    let step = rest.split(|c: char| !c.is_ascii_lowercase()).next()?;
    let at = START_STEPS.iter().position(|(name, _)| *name == step)?;
    Some(start_step_words(at))
}

/// The parts of a Browser that runs which may be late with its first page.
const LATE_PARTS: [&str; 4] = [
    "the part that loads websites or the picture",
    "the sound",
    "the picture",
    "the part that loads websites",
];

/// What a person reads when Browser runs and its first page came late.
fn late_page_words(at: usize) -> &'static str {
    static SAID: [std::sync::OnceLock<String>; LATE_PARTS.len()] =
        [const { std::sync::OnceLock::new() }; LATE_PARTS.len()];
    SAID[at].get_or_init(|| {
        format!(
            say!("server.a_part_of_browser_is_not_ready"),
            tool = LATE_PARTS[at],
            next = say!("server.browser_did_not_open_the_page_try_again")
        )
    })
}

fn late_page(text: &str) -> Option<&'static str> {
    let has = |what: &str| text.contains(what);
    let at = if has("Browser VM stack did not become ready") {
        0
    } else if has("timed out waiting for Selkies audio")
        || has("timed out waiting for legacy Selkies audio")
    {
        1
    } else if has("timed out waiting for Selkies")
        || has("timed out waiting for legacy Selkies")
        || has("Selkies WebSocket connect timed out")
        || has("Selkies WebSocket handshake timed out")
    {
        2
    } else if has("timed out waiting for browser CDP response") {
        3
    } else if has("Browser VM page open timed out")
        || has("Browser VM control HTTP response timed out")
    {
        return Some(say!("server.browser_did_not_open_the_page_try_again"));
    } else {
        return None;
    };
    Some(late_page_words(at))
}

#[cfg(all(test, unix))]
pub(in crate::api::gateway) fn engine_failure_for_test(diagnostic: &str) -> serde_json::Value {
    BrowserOpenFailure::engine_provider(diagnostic)
        .with_outcome(browser_terminal_post_effect_outcome())
        .status_value()
}

/// Whether `message` is one of the sentences of a failed start step or of a
/// first page that came late.
#[cfg(unix)]
pub(in crate::api::gateway) fn is_start_step_words(message: &str) -> bool {
    (0..START_STEPS.len()).any(|at| start_step_words(at) == message)
        || (0..LATE_PARTS.len()).any(|at| late_page_words(at) == message)
        || message == say!("server.browser_did_not_open_the_page_try_again")
}

pub(in crate::api::gateway) fn provider_response_data(
    response: &serde_json::Value,
) -> Option<serde_json::Value> {
    let mut current = response;
    for _ in 0..4 {
        if current.get("status").and_then(|value| value.as_str()) == Some("ok") {
            if let Some(data) = current.get("data").filter(|value| value.is_object()) {
                current = data;
                continue;
            }
        }
        return current.is_object().then(|| current.clone());
    }
    current.is_object().then(|| current.clone())
}

pub(in crate::api::gateway) fn browser_provider_resource_call(
    scheme: &'static str,
    operation: &'static str,
    expected_resource: String,
    mut request: serde_json::Value,
) -> Result<BrowserProviderResourceCall, (StatusCode, String)> {
    if let Some(field) = provider_proxy_runtime_metadata_field(&request) {
        return Err((
            StatusCode::BAD_REQUEST,
            format!("provider request must not predeclare Runtime metadata field {field}"),
        ));
    }
    let resource = build_capability_resource(scheme, operation, &request).map_err(|err| {
        (
            StatusCode::BAD_REQUEST,
            format!("invalid Browser provider resource: {err}"),
        )
    })?;
    let expected = elastos_common::localhost::canonicalize_resource_uri(&expected_resource);
    if resource != expected.as_ref() {
        return Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            format!(
                "Browser provider resource mismatch for {scheme}/{operation}: expected {expected}, got {resource}"
            ),
        ));
    }
    request["op"] = serde_json::Value::String(operation.to_string());
    Ok(BrowserProviderResourceCall {
        scheme,
        resource,
        request,
    })
}

#[derive(Debug)]
pub(in crate::api::gateway) struct BrowserProviderResourceFailure {
    pub(in crate::api::gateway) status: StatusCode,
    pub(in crate::api::gateway) diagnostic: anyhow::Error,
    response_message: String,
}

pub(in crate::api::gateway) async fn browser_provider_resource_response(
    state: &GatewayState,
    call: BrowserProviderResourceCall,
) -> Result<serde_json::Value, (StatusCode, String)> {
    browser_provider_resource_result(state, call)
        .await
        .map_err(|failure| (failure.status, failure.response_message))
}

// Keep the original cause until the operation chooses its public projection.
pub(in crate::api::gateway) async fn browser_provider_resource_result(
    state: &GatewayState,
    call: BrowserProviderResourceCall,
) -> Result<serde_json::Value, BrowserProviderResourceFailure> {
    let registry = state.provider_registry.as_ref().ok_or_else(|| {
        let response_message = format!("{} provider unavailable", call.scheme);
        BrowserProviderResourceFailure {
            status: StatusCode::SERVICE_UNAVAILABLE,
            diagnostic: anyhow::anyhow!(response_message.clone()),
            response_message,
        }
    })?;
    if call.scheme == "browser-engine"
        && (call.request.get("page_id").is_some()
            || call.request.get("lifecycle_generation").is_some())
    {
        match gateway_browser_remote::consumer_binding(&state.data_dir, &call.request) {
            Ok(Some(binding)) => {
                return gateway_browser_remote::dispatch_consumer(state, &binding, &call.request)
                    .await
                    .map_err(|diagnostic| {
                        let message = say!("server.remote_runtime_engine_operation_is");
                        BrowserProviderResourceFailure {
                            status: StatusCode::SERVICE_UNAVAILABLE,
                            diagnostic: diagnostic.context(message),
                            response_message: message.into(),
                        }
                    })
            }
            Ok(None) => {}
            Err(diagnostic) => {
                let message = say!("server.remote_runtime_engine_ownership_is");
                return Err(BrowserProviderResourceFailure {
                    status: StatusCode::SERVICE_UNAVAILABLE,
                    diagnostic: diagnostic.context(message),
                    response_message: message.into(),
                });
            }
        }
    }
    registry
        .send_raw(call.scheme, &call.request)
        .await
        .map_err(|diagnostic| BrowserProviderResourceFailure {
            status: StatusCode::SERVICE_UNAVAILABLE,
            response_message: format!(
                "{} provider unavailable for {}: {}",
                call.scheme, call.resource, diagnostic
            ),
            diagnostic: anyhow::anyhow!(diagnostic).context(format!(
                "{} provider unavailable for {}",
                call.scheme, call.resource
            )),
        })
}

pub(in crate::api::gateway) fn provider_response_admission_error(
    response: &serde_json::Value,
) -> Option<(String, String)> {
    let mut current = response;
    for _ in 0..4 {
        match current.get("status").and_then(|value| value.as_str()) {
            Some("error") => {
                let code = current
                    .get("code")
                    .and_then(|value| value.as_str())
                    .unwrap_or("provider_error")
                    .to_string();
                let message = current
                    .get("message")
                    .and_then(|value| value.as_str())
                    .unwrap_or("provider returned an error")
                    .to_string();
                return Some((code, message));
            }
            Some("ok") => {
                let data = current.get("data").filter(|value| value.is_object())?;
                current = data;
            }
            _ => return None,
        }
    }
    None
}

pub(in crate::api::gateway) fn provider_response_error_message(
    response: &serde_json::Value,
) -> Option<String> {
    provider_response_admission_error(response).map(|(code, message)| format!("{code}: {message}"))
}
