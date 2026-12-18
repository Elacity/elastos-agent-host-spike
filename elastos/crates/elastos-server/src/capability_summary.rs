//! One human-readable formatter for capsule asks and provider install cards.
//! Marketplace and Inbox share this path so the same ask always reads the same.
//! Resource names, folder names, and operations stay as the manifest wrote them.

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
            sanitize_visible(&shown.scheme)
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
    if let Some(phrase) = personal_scope_phrase(resource) {
        return format!("{action_words} {phrase}.");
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

/// Segments after the `scheme://` prefix.
///
/// Empty segments and `.` are dropped, the same way `ResourceId::normalize`
/// collapses them before `ResourceId::matches`. A final `*` segment is the
/// only wildcard: that match treats a trailing `/*` as recursive and leaves
/// a `*` inside a name, such as `acme*`, as a literal.
fn authority_segments(after_scheme: &str) -> (Vec<&str>, bool) {
    let mut parts: Vec<&str> = after_scheme
        .split('/')
        .filter(|segment| !segment.is_empty() && *segment != ".")
        .collect();
    let wildcard = parts.last().copied() == Some("*");
    if wildcard {
        parts.pop();
    }
    (parts, wildcard)
}

/// Phrase after the action words for a personal-files ask.
///
/// A user-root ask (`Users/<owner>` or `Users/<owner>/*`) names every file for
/// that owner. A named subfolder keeps the folder name, including a literal
/// `Home` folder, so the two never share one sentence.
fn personal_scope_phrase(resource: &str) -> Option<String> {
    let rest = resource.strip_prefix("localhost://")?;
    let (parts, wildcard) = authority_segments(rest);
    let mut parts = parts.into_iter();
    let users = parts.next()?;
    if !users.eq_ignore_ascii_case("users") {
        return None;
    }
    let owner = parts.next()?;
    let folder = parts.map(escape_single_line).collect::<Vec<_>>().join("/");
    let owner = escape_single_line(owner);
    let base = if folder.is_empty() {
        format!("all personal files for {owner}")
    } else {
        format!("personal files in {owner}'s {folder} folder")
    };
    if wildcard {
        Some(format!("{base} and below"))
    } else {
        Some(base)
    }
}

fn service_name(resource: &str) -> Option<String> {
    let rest = resource.strip_prefix("elastos://")?;
    let (parts, wildcard) = authority_segments(rest);
    if parts.is_empty() {
        return None;
    }
    let mut name = parts
        .into_iter()
        .map(escape_single_line)
        .collect::<Vec<_>>()
        .join("/");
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
        other => format!("Requested right: {}", sanitize_visible_or_empty(other)),
    };
    match detail {
        Some(detail) if !detail.is_empty() => {
            format!("{base}: {}", sanitize_visible(detail))
        }
        _ => format!("{base}."),
    }
}

/// One Inbox line. Controls are escaped so a value cannot forge a fact row.
/// The manifest's own names are not rewritten.
fn sanitize_visible(text: &str) -> String {
    escape_single_line(text)
}

/// Like `sanitize_visible`, with an explicit marker when the value is empty.
fn sanitize_visible_or_empty(text: &str) -> String {
    let visible = sanitize_visible(text);
    if visible.is_empty() {
        "(empty)".into()
    } else {
        visible
    }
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

fn sanitize_resource(resource: &str) -> String {
    escape_single_line(resource)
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
        assert!(text.contains("Read the network/photos/* service."));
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
        for word in ["Internet", "Carrier", "network"] {
            let injected = format!("storage: touch {word}");
            let line = describe_right(&injected);
            assert!(
                line.contains(word),
                "approved right text must keep {word}: {line}"
            );
            assert!(!line.contains('\n'), "{line}");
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
            text.contains("Read the network/* service."),
            "admitted root wildcard must stay visible: {text}"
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
            text.contains("Write all personal files for alice and below."),
            "case-insensitive users, owner, and recursive scope must stay visible: {text}"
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

    /// Names the person approves stay distinct. A trailing `/*` is the only wildcard.
    #[test]
    fn capability_summary_keeps_distinct_authority_scopes() {
        let rows = [
            ("elastos://carrier/*", "Read the carrier/* service."),
            (
                "elastos://network/photos/*",
                "Read the network/photos/* service.",
            ),
            ("elastos://internet/*", "Read the internet/* service."),
            ("elastos://service/*", "Read the service/* service."),
            ("elastos://my-network/*", "Read the my-network/* service."),
            (
                "elastos://carrier-bridge/*",
                "Read the carrier-bridge/* service.",
            ),
            ("elastos://acme*", "Read the acme* service."),
            (
                "localhost://Users/alice/*",
                "Read all personal files for alice and below.",
            ),
            (
                "localhost://Users/alice",
                "Read all personal files for alice.",
            ),
            (
                "localhost://Users/alice/Home/*",
                "Read personal files in alice's Home folder and below.",
            ),
            (
                "localhost://Users/alice/Home",
                "Read personal files in alice's Home folder.",
            ),
            (
                "localhost://Users/alice*",
                "Read all personal files for alice*.",
            ),
            (
                "localhost://Users/me/Notes/*/",
                "Read personal files in me's Notes folder and below.",
            ),
            (
                "localhost://Users/alice/Network/*",
                "Read personal files in alice's Network folder and below.",
            ),
            (
                "localhost://Users/alice/service/*",
                "Read personal files in alice's service folder and below.",
            ),
            (
                "localhost://Users/Carrier/Files",
                "Read personal files in Carrier's Files folder.",
            ),
        ];
        let asks: Vec<ManifestAsk> = rows
            .iter()
            .map(|(resource, _)| ManifestAsk {
                resource: (*resource).into(),
                actions: vec![AskAction::Read],
            })
            .collect();
        let text = summarize_manifest_asks(&asks).render();
        let mut lines = text.lines();
        for (resource, expected) in rows {
            assert_eq!(lines.next(), Some(expected), "{resource} in {text}");
        }
        assert_eq!(lines.next(), None, "{text}");

        let summary = summarize_provider_install(
            &InstallRequest {
                bundle_cid: "bafy-scopes".into(),
                publisher_did: "did:key:z".into(),
                scheme: "carrier".into(),
                operations: vec!["network".into(), "my-network".into()],
                asks: vec!["elastos://internet/status (read)".into()],
                rights: vec!["storage: touch Carrier".into(), "engine".into()],
            },
            None,
        )
        .render();
        assert!(
            summary.contains("This provider offers the carrier service."),
            "{summary}"
        );
        assert!(
            summary.contains("It can run: network, my-network."),
            "{summary}"
        );
        assert!(
            summary.contains("Read the internet/status service."),
            "{summary}"
        );
        assert!(
            summary.contains("Keep files in its own isolated storage: touch Carrier"),
            "{summary}"
        );
        assert_eq!(
            describe_right("storage: touch\nCarrier"),
            "Keep files in its own isolated storage: touch\\nCarrier"
        );
    }

    /// Every action, every approved right, and both fallbacks, in one table.
    #[test]
    fn capability_summary_covers_every_action_right_and_fallback() {
        let unknown_scheme = summarize_manifest_asks(&[ManifestAsk {
            resource: "custom://network/photos".into(),
            actions: vec![AskAction::Read],
        }])
        .render();
        let other_scheme = summarize_manifest_asks(&[ManifestAsk {
            resource: "custom://service/photos".into(),
            actions: vec![AskAction::Read],
        }])
        .render();
        assert_eq!(
            unknown_scheme,
            "Read the requested resource custom://network/photos."
        );
        assert_ne!(unknown_scheme, other_scheme);
        assert_eq!(
            summarize_manifest_asks(&[ManifestAsk {
                resource: "/etc/passwd".into(),
                actions: vec![AskAction::Read],
            }])
            .render(),
            "Read the requested resource /etc/passwd.",
            "leading slash must stay visible"
        );

        let rights = [
            ("storage", "Keep files in its own isolated storage."),
            ("bound-executable", "Run a bound helper program."),
            ("model-gpu", "Use the local model accelerator."),
            ("engine", "Use the local engine."),
            ("teleport", "Requested right: teleport."),
            ("network", "Requested right: network."),
            ("my-network", "Requested right: my-network."),
            ("carrier-bridge", "Requested right: carrier-bridge."),
            ("a/b", "Requested right: a/b."),
            ("a b", "Requested right: a b."),
            ("", "Requested right: (empty)."),
        ];
        for (right, line) in rights {
            assert_eq!(describe_right(right), line, "{right}");
        }
        assert_ne!(
            describe_right("a/b"),
            describe_right("a b"),
            "slash and space must stay distinct right ids"
        );
        let scheme_slash = summarize_provider_install(
            &InstallRequest {
                bundle_cid: "bafy-scheme-slash".into(),
                publisher_did: "did:key:z".into(),
                scheme: "a/b".into(),
                operations: vec![],
                asks: vec![],
                rights: vec![],
            },
            None,
        )
        .render();
        let scheme_colon = summarize_provider_install(
            &InstallRequest {
                bundle_cid: "bafy-scheme-colon".into(),
                publisher_did: "did:key:z".into(),
                scheme: "a:b".into(),
                operations: vec![],
                asks: vec![],
                rights: vec![],
            },
            None,
        )
        .render();
        assert!(
            scheme_slash.contains("This provider offers the a/b service."),
            "{scheme_slash}"
        );
        assert!(
            scheme_colon.contains("This provider offers the a:b service."),
            "{scheme_colon}"
        );
        assert_ne!(scheme_slash.lines().next(), scheme_colon.lines().next());

        let text = summarize_manifest_asks(&[ManifestAsk {
            resource: "elastos://notes/page".into(),
            actions: AskAction::ALL.to_vec(),
        }])
        .render();
        assert_eq!(
            text,
            "Read, Write, Run, Message, Delete, Administer and Buy through the notes/page service."
        );
    }
}
