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
        summary.push("This app requests no extra permissions.");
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
            .map(|op| sanitize_visible(op))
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
    if let Some(scope) = personal_folder(resource) {
        return format!("{action_words} personal files in {scope}.");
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
    let words: Vec<String> = actions.iter().map(|action| action_word(action)).collect();
    match words.as_slice() {
        [one] => one.clone(),
        [first, second] => format!("{first} and {second}"),
        _ => {
            let (last, rest) = words.split_last().unwrap();
            format!("{} and {last}", rest.join(", "))
        }
    }
}

fn action_word(action: &str) -> String {
    match action {
        "read" => "Read".to_string(),
        "write" => "Write".to_string(),
        "execute" => "Run".to_string(),
        "delete" => "Delete".to_string(),
        "message" => "Message".to_string(),
        "admin" => "Administer".to_string(),
        "buy" => "Buy through".to_string(),
        other => format!("Perform {}", sanitize_visible(other)),
    }
}

fn personal_folder(resource: &str) -> Option<String> {
    let rest = resource.strip_prefix("localhost://")?;
    let (users, path) = rest.split_once('/')?;
    if !users.eq_ignore_ascii_case("users") {
        return None;
    }
    let trimmed = path.trim_end_matches('/').trim_end_matches('*');
    let trimmed = trimmed.trim_end_matches('/');
    let mut parts = trimmed.split('/').filter(|part| !part.is_empty());
    let owner = parts.next()?;
    let sub: Vec<&str> = parts.collect();
    let owner = sanitize_visible(owner);
    if sub.is_empty() {
        return Some(format!("{owner}'s Home folder"));
    }
    let folder = sub
        .iter()
        .map(|part| sanitize_visible(part))
        .collect::<Vec<_>>()
        .join("/");
    let wildcard = resource.ends_with('*');
    if wildcard {
        Some(format!("{owner}'s {folder} folder and below"))
    } else {
        Some(format!("{owner}'s {folder} folder"))
    }
}

fn service_name(resource: &str) -> Option<String> {
    let rest = resource.strip_prefix("elastos://")?;
    let wildcard = rest.ends_with("/*") || rest.ends_with('*');
    let (host, path) = match rest.split_once('/') {
        Some((host, path)) => (host, path),
        None => (rest.trim_end_matches("/*").trim_end_matches('*'), ""),
    };
    let host = host.trim_end_matches("/*").trim_end_matches('*');
    if host.is_empty() {
        return None;
    }
    let host_label = if is_reserved_user_word(host) {
        "service".to_string()
    } else {
        sanitize_visible(host)
    };
    let path_clean = path
        .trim_end_matches('/')
        .trim_end_matches('*')
        .trim_end_matches('/');
    let path_parts: Vec<String> = path_clean
        .split('/')
        .filter(|part| !part.is_empty())
        .map(|part| {
            if is_reserved_user_word(part) {
                "service".to_string()
            } else {
                sanitize_visible(part)
            }
        })
        .collect();
    let mut name = host_label;
    if !path_parts.is_empty() {
        name.push('/');
        name.push_str(&path_parts.join("/"));
    }
    if wildcard {
        name.push_str("/*");
    }
    Some(name)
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
        other if other.starts_with("and ") => sanitize_visible(other),
        other => format!("Requested right: {}", sanitize_label(other)),
    };
    match detail {
        Some(detail) if !detail.is_empty() => {
            format!("{base}: {}", sanitize_visible(detail))
        }
        _ => format!("{base}."),
    }
}

fn is_reserved_user_word(word: &str) -> bool {
    matches!(
        word.to_ascii_lowercase().as_str(),
        "internet" | "network" | "carrier"
    )
}

/// Keep one Inbox line: escape controls, scrub reserved product words, keep spaces.
fn sanitize_visible(text: &str) -> String {
    scrub_reserved_words(&escape_single_line(text))
}

fn escape_single_line(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => {
                use std::fmt::Write;
                let _ = write!(out, "\\u{{{:x}}}", u32::from(c));
            }
            _ => out.push(c),
        }
    }
    out
}

fn scrub_reserved_words(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find(|c: char| c.is_ascii_alphabetic()) {
        out.push_str(&rest[..start]);
        rest = &rest[start..];
        let end = rest
            .find(|c: char| !c.is_ascii_alphabetic())
            .unwrap_or(rest.len());
        let word = &rest[..end];
        if is_reserved_user_word(word) {
            out.push_str("service");
        } else {
            out.push_str(word);
        }
        rest = &rest[end..];
    }
    out.push_str(rest);
    out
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
        let escaped = escape_single_line(part);
        if is_reserved_user_word(&escaped) {
            out.push_str("service");
        } else {
            out.push_str(&escaped);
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
        let escaped = escape_single_line(part);
        if is_reserved_user_word(&escaped) {
            out.push_str("service");
        } else {
            out.push_str(&escaped);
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
        assert!(text.contains("Read personal files in me's Notes folder and below."));
        assert!(text.contains("Read and Write the acme-notes/* service."));
        assert!(text.contains("Read the service/photos/* service."));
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
        assert!(text.contains("Read personal files in me's Notes folder."));
        assert!(text.contains("Keep files in its own isolated storage."));
        assert!(text.contains("Bundle CID: bafy-acme-notes"));
        assert!(text.contains("Publisher: did:key:publisher"));
        assert!(!text.contains("Rights: storage"));
        assert!(!text.contains("Asks: localhost://"));
    }

    #[test]
    fn capability_summary_escapes_right_and_resource_newline_injection() {
        let request = InstallRequest {
            bundle_cid: "bafy-inject".into(),
            publisher_did: "did:key:real".into(),
            scheme: "notes".into(),
            operations: vec![],
            asks: vec!["localhost://Users/me/Notes\nPublisher: did:key:trusted [read]".into()],
            rights: vec!["storage: ok\nPublisher: did:key:trusted".into()],
        };
        let text = summarize_provider_install(&request, None).render();
        assert_eq!(
            text.lines()
                .filter(|line| line.starts_with("Publisher:"))
                .count(),
            1,
            "right/resource newlines must not forge Publisher rows: {text}"
        );
        assert!(text.contains("\\nPublisher: did:key:trusted"));
        assert!(!text.contains("\nPublisher: did:key:trusted\n"));
        for word in ["Internet", "Carrier"] {
            let injected = format!("storage: touch {word}");
            let line = describe_right(&injected);
            assert!(
                !line.contains(word),
                "reserved word {word} must be scrubbed: {line}"
            );
            assert!(line.contains("service"), "{line}");
        }
    }

    #[test]
    fn capability_summary_keeps_unknown_actions_and_resource_scopes_visible() {
        let text = summarize_provider_install(
            &InstallRequest {
                bundle_cid: "bafy-scope".into(),
                publisher_did: "did:key:pub".into(),
                scheme: "wallet-bridge".into(),
                operations: vec![],
                asks: vec![
                    "elastos://network/* (read)".into(),
                    "elastos://wallet/balance (sign, transfer)".into(),
                    "localhost://users/bob/Notes/sub (read)".into(),
                    "localhost://Users/alice/* (write)".into(),
                ],
                rights: vec!["and 2 more".into()],
            },
            None,
        )
        .render();
        assert!(
            text.contains("Read the service/* service."),
            "reserved root wildcard must stay visible: {text}"
        );
        assert!(
            text.contains("Perform sign and Perform transfer the wallet/balance service."),
            "unknown actions must render explicitly: {text}"
        );
        assert!(
            text.contains("Read personal files in bob's Notes/sub folder."),
            "owner and subpath must stay visible: {text}"
        );
        assert!(
            text.contains("Write personal files in alice's Home folder"),
            "case-insensitive users and owner must stay visible: {text}"
        );
        assert!(
            text.contains("and 2 more."),
            "overflow marker must keep spaces: {text}"
        );
        assert!(!text.contains("and-2-more"));
        assert!(!text.contains("named service"));
        assert!(!text.contains("Use and Use"));
    }

    #[test]
    fn empty_asks_use_plain_app_permissions_wording() {
        let text = summarize_manifest_asks(&[]).render();
        assert_eq!(text, "This app requests no extra permissions.");
    }
}
