//! Words Home's page already has for a start that failed.

/// Show only the named part and its known reason, never a runtime diagnostic.
pub(super) fn refused_part(text: &str) -> Option<String> {
    let answer: serde_json::Value = serde_json::from_str(text).ok()?;
    let part = answer["part"].as_str()?;
    Some(match answer["code"].as_str()? {
        "bundle_part_changed" => format!(say!("server.app_part_changed"), part = part),
        "bundle_part_missing" => format!(say!("server.app_part_missing"), part = part),
        "bundle_part_not_pinned" => format!(say!("server.app_part_not_pinned"), part = part),
        "bundle_part_other_signer" => format!(say!("server.app_part_other_signer"), part = part),
        "bundle_part_bad_record" => format!(say!("server.app_part_bad_record"), part = part),
        "bundle_part_no_signature" => format!(say!("server.app_part_no_signature"), part = part),
        "bundle_part_unsigned" => format!(say!("server.app_part_unsigned"), part = part),
        "bundle_part_bad_file" => format!(say!("server.app_part_bad_file"), part = part),
        "bundle_part_too_large" => format!(say!("server.app_part_too_large"), part = part),
        _ => return None,
    })
}

/// Why an installed app did not start, for Home's page, which has a sentence
/// for each of these causes. Any other stays in the log: it can name a path of
/// this computer.
pub(super) fn told_start_failure(error: &str) -> &'static str {
    const TOLD: [&str; 9] = [
        "runtime_launch_deadline",
        "runtime_unavailable",
        "runtime_attach_failed",
        "app_worker_unavailable:",
        "app_not_prepared:",
        "app_too_large:",
        "v2 resident cap",
        "v2 person share",
        "v2 places are busy",
    ];
    let known = TOLD.into_iter().find(|cause| error.contains(cause));
    known.unwrap_or(say!("server.runtime_could_not_start_this_app"))
}
