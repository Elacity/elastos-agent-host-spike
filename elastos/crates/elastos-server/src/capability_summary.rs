//! One human-readable formatter for capsule asks and provider install cards.
//! Marketplace and Inbox share this path so the same ask always reads the same.

use crate::provider_install::InstallRequest;
use elastos_common::ManifestAsk;
use std::fmt;

/// One plain-word sentence about a capability, right, or identity field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HumanCapabilityLine {
    pub text: String,
}

/// Ordered plain-word lines for one ask set or provider install card.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HumanCapabilitySummary {
    pub lines: Vec<HumanCapabilityLine>,
}

impl HumanCapabilitySummary {
    fn push(&mut self, text: impl Into<String>) {
        self.lines.push(HumanCapabilityLine { text: text.into() });
    }

    /// Join lines with newlines for an Inbox or Marketplace body.
    pub fn render(&self) -> String {
        self.lines
            .iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>()
            .join("\n")
    }
}

impl fmt::Display for HumanCapabilitySummary {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.render())
    }
}

/// Translate structured manifest asks into plain sentences.
pub fn summarize_manifest_asks(asks: &[ManifestAsk]) -> HumanCapabilitySummary {
    let mut summary = HumanCapabilitySummary::default();
    for ask in asks {
        let actions: Vec<&str> = ask.actions.iter().map(|action| action.as_str()).collect();
        summary.push(describe_resource_ask(&ask.resource, &actions));
    }
    if summary.lines.is_empty() {
        summary.push("This capsule declares no capability asks.");
    }
    summary
}

/// Translate a pending provider install (or its update delta) into plain sentences.
///
/// `update` is the stored update-card delta when the Inbox shows an update.
/// Bundle CID and publisher always come from the full `request`.
pub(crate) fn summarize_provider_install(
    request: &InstallRequest,
    update: Option<&InstallRequest>,
) -> HumanCapabilitySummary {
    let shown = update.unwrap_or(request);
    let mut summary = HumanCapabilitySummary::default();
    if !shown.scheme.is_empty() {
        summary.push(format!(
            "This provider offers the {} service.",
            sanitize_label(&shown.scheme)
        ));
    }
    if !shown.operations.is_empty() {
        let ops: Vec<String> = shown
            .operations
            .iter()
            .map(|op| sanitize_label(op))
            .collect();
        summary.push(format!("It can run: {}.", ops.join(", ")));
    }
    for ask in &shown.asks {
        let (resource, actions) = split_ask_entry(ask);
        summary.push(describe_resource_ask(resource, &actions));
    }
    for right in &shown.rights {
        summary.push(describe_right(right));
    }
    summary.push(format!("Bundle CID: {}", request.bundle_cid));
    summary.push(format!("Publisher: {}", request.publisher_did));
    summary
}

fn split_ask_entry(ask: &str) -> (&str, Vec<&str>) {
    if let Some((resource, rest)) = ask.rsplit_once(" (") {
        if let Some(actions) = rest.strip_suffix(')') {
            return (resource, split_actions(actions));
        }
    }
    if let Some((resource, rest)) = ask.rsplit_once(" [") {
        if let Some(actions) = rest.strip_suffix(']') {
            return (resource, split_actions(actions));
        }
    }
    (ask, Vec::new())
}

fn split_actions(actions: &str) -> Vec<&str> {
    actions
        .split(',')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .collect()
}

fn describe_resource_ask(resource: &str, actions: &[&str]) -> String {
    let action_words = describe_actions(actions);
    if let Some(folder) = personal_folder(resource) {
        return format!("{action_words} personal files in the {folder} folder.");
    }
    if let Some(service) = service_name(resource) {
        return format!("{action_words} the {service} service.");
    }
    format!(
        "{action_words} the requested resource {}.",
        sanitize_resource(resource)
    )
}

fn describe_actions(actions: &[&str]) -> String {
    if actions.is_empty() {
        return "Use".to_string();
    }
    let words: Vec<&str> = actions.iter().map(|action| action_word(action)).collect();
    match words.as_slice() {
        [one] => (*one).to_string(),
        [first, second] => format!("{first} and {second}"),
        _ => {
            let (last, rest) = words.split_last().unwrap();
            format!("{} and {last}", rest.join(", "))
        }
    }
}

fn action_word(action: &str) -> &'static str {
    match action {
        "read" => "Read",
        "write" => "Write",
        "execute" => "Run",
        "delete" => "Delete",
        "message" => "Message",
        "admin" => "Administer",
        "buy" => "Buy through",
        _ => "Use",
    }
}

fn personal_folder(resource: &str) -> Option<String> {
    let rest = resource.strip_prefix("localhost://Users/")?;
    let trimmed = rest.trim_end_matches('/').trim_end_matches('*');
    let trimmed = trimmed.trim_end_matches('/');
    let mut parts = trimmed.split('/').filter(|part| !part.is_empty());
    let _owner = parts.next()?;
    let folder = parts.next().unwrap_or("Home");
    Some(sanitize_label(folder))
}

fn service_name(resource: &str) -> Option<String> {
    let rest = resource.strip_prefix("elastos://")?;
    let (host, path) = match rest.split_once('/') {
        Some((host, path)) => (host, path),
        None => (rest.trim_end_matches("/*").trim_end_matches('*'), ""),
    };
    let host = host.trim_end_matches("/*").trim_end_matches('*');
    if host.is_empty() {
        return None;
    }
    if is_reserved_user_word(host) {
        let seg = path
            .trim_matches(|c| c == '/' || c == '*')
            .split('/')
            .find(|part| !part.is_empty())
            .unwrap_or("named");
        return Some(sanitize_label(seg));
    }
    Some(sanitize_label(host))
}

fn describe_right(right: &str) -> String {
    let (id, detail) = match right.split_once(':') {
        Some((id, rest)) => (id.trim(), Some(rest.trim())),
        None => (right.trim(), None),
    };
    let base = match id {
        "storage" => "Keep files in its own isolated storage".to_string(),
        "bound-executable" => "Run a bound helper program".to_string(),
        "model-gpu" => "Use the local model accelerator".to_string(),
        "engine" => "Use the local engine".to_string(),
        other if other.starts_with("and ") => sanitize_label(other),
        other => format!("Requested right: {}", sanitize_label(other)),
    };
    match detail {
        Some(detail) if !detail.is_empty() => format!("{base}: {detail}"),
        _ => format!("{base}."),
    }
}

fn is_reserved_user_word(word: &str) -> bool {
    matches!(
        word.to_ascii_lowercase().as_str(),
        "internet" | "network" | "carrier"
    )
}

fn sanitize_label(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for part in text.split(|c: char| c.is_whitespace() || c == '/' || c == ':') {
        if part.is_empty() {
            continue;
        }
        if !out.is_empty() {
            out.push('-');
        }
        if is_reserved_user_word(part) {
            out.push_str("service");
        } else {
            out.push_str(part);
        }
    }
    if out.is_empty() {
        "named".into()
    } else {
        out
    }
}

fn sanitize_resource(resource: &str) -> String {
    let mut out = String::with_capacity(resource.len());
    for part in resource.split('/') {
        if !out.is_empty() {
            out.push('/');
        }
        if is_reserved_user_word(part) {
            out.push_str("service");
        } else {
            out.push_str(part);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use elastos_common::AskAction;

    #[test]
    fn manifest_asks_describe_personal_files_and_services() {
        let asks = vec![
            ManifestAsk {
                resource: "localhost://Users/me/Notes/*".into(),
                actions: vec![AskAction::Read],
            },
            ManifestAsk {
                resource: "elastos://acme-notes/*".into(),
                actions: vec![AskAction::Read, AskAction::Write],
            },
            ManifestAsk {
                resource: "elastos://network/photos/*".into(),
                actions: vec![AskAction::Read],
            },
        ];
        let text = summarize_manifest_asks(&asks).render();
        assert!(text.contains("Read personal files in the Notes folder."));
        assert!(text.contains("Read and Write the acme-notes service."));
        assert!(text.contains("Read the photos service."));
        assert!(!text.contains("network"));
        assert!(!text.contains("Internet"));
        assert!(!text.contains("Carrier"));
    }

    #[test]
    fn provider_install_summary_covers_scheme_ops_asks_and_storage() {
        let request = InstallRequest {
            bundle_cid: "bafy-acme-notes".into(),
            publisher_did: "did:key:publisher".into(),
            scheme: "acme-notes".into(),
            operations: vec!["get".into(), "put".into()],
            asks: vec!["localhost://Users/me/Notes [read]".into()],
            rights: vec!["storage".into()],
        };
        let text = summarize_provider_install(&request, None).render();
        assert!(text.contains("This provider offers the acme-notes service."));
        assert!(text.contains("It can run: get, put."));
        assert!(text.contains("Read personal files in the Notes folder."));
        assert!(text.contains("Keep files in its own isolated storage."));
        assert!(text.contains("Bundle CID: bafy-acme-notes"));
        assert!(text.contains("Publisher: did:key:publisher"));
        assert!(!text.contains("Rights: storage"));
        assert!(!text.contains("Asks: localhost://"));
    }
}
