use super::*;

/// The text a caller receives in place of an error text that names a local
/// file path. The full error goes to the Runtime log.
const GATEWAY_INTERNAL_ERROR_TEXT: &str =
    "request failed on this Runtime; the Runtime log has the cause";

/// An error's text for the caller: its own sentence, unless that names an
/// absolute local path (`library::hides_a_local_path`), in which case the
/// fixed sentence, and the full error goes to the Runtime log.
pub(in crate::api) fn gateway_error_text(what: &str, err: &anyhow::Error) -> String {
    gateway_shown_text(what, err.to_string(), err)
}

/// `text` as a caller may see it: unchanged, unless it names an absolute
/// local path, in which case the fixed sentence (and `err` goes to the log).
pub(in crate::api) fn gateway_shown_text(what: &str, text: String, err: &anyhow::Error) -> String {
    if crate::library::hides_a_local_path(&text) || crate::library::is_raw_fault(err) {
        gateway_private_error_text(what, err)
    } else {
        text
    }
}

pub(super) fn gateway_private_error_text(what: &str, err: &anyhow::Error) -> String {
    tracing::warn!("{what} request failed: {err:#}");
    format!("{what} {GATEWAY_INTERNAL_ERROR_TEXT}")
}

/// What a page hears when one of Home's helpers fails. One that has ended can
/// answer nothing, so the person hears what helps.
pub(super) fn helper_failure_text(err: &elastos_runtime::provider::ProviderError) -> String {
    if elastos_runtime::provider::is_bridge_transport_failure(err) {
        say!("server.a_part_of_home_has_stopped_stop_home_and").into()
    } else {
        err.to_string()
    }
}

pub(super) fn gateway_internal_error(err: anyhow::Error) -> (StatusCode, Json<serde_json::Value>) {
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        Json(serde_json::json!({ "error": gateway_error_text("gateway", &err) })),
    )
}

pub(super) fn gateway_provider_error_response(scheme: &str, err: anyhow::Error) -> Response {
    let (status, text) = gateway_provider_error_tuple(scheme, err);
    (status, text).into_response()
}

pub(super) fn gateway_provider_error_tuple(
    scheme: &str,
    err: anyhow::Error,
) -> (StatusCode, String) {
    (
        gateway_provider_error_status(scheme, &err),
        gateway_error_text(scheme, &err),
    )
}

pub(super) fn gateway_provider_error_status(scheme: &str, err: &anyhow::Error) -> StatusCode {
    let text = err.to_string();
    let unavailable = format!("{scheme} provider unavailable");
    let forbidden = text.contains("home launch token")
        || text.contains("not allowlisted")
        || text.contains("No Browser Exit backend allows host")
        || text.contains("policy blocked")
        || text.contains("private host blocked")
        || text.contains("private IP blocked")
        || text.contains("private network")
        // Somebody else's file is a no, not a fault of Home.
        || text.contains("outside the active principal root");
    if forbidden {
        StatusCode::FORBIDDEN
    } else if text.contains(&unavailable) {
        StatusCode::SERVICE_UNAVAILABLE
    } else if text.contains("not found") {
        StatusCode::NOT_FOUND
    } else if err.is::<crate::library::LibraryArchiveTooLarge>()
        || text.contains("invalid")
        || text.contains("empty")
        || text.contains("must not")
        || text.contains("missing")
    {
        StatusCode::BAD_REQUEST
    } else {
        StatusCode::INTERNAL_SERVER_ERROR
    }
}
