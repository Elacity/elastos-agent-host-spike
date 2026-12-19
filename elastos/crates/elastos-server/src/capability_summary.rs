//! One plain-word formatter for capsule asks and provider install cards.

use crate::provider_install::InstallRequest;
use elastos_common::ManifestAsk;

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

/// Translate structured manifest asks into plain sentences.
/// An empty list means the manifest declares no asks, not that it has no other permissions.
pub fn summarize_manifest_asks(asks: &[ManifestAsk]) -> HumanCapabilitySummary {
    let mut summary = HumanCapabilitySummary::default();
    for ask in asks {
        let actions: Vec<&str> = ask.actions.iter().map(|action| action.as_str()).collect();
        summary.push(describe_resource_ask(&ask.resource, &actions));
    }
    if summary.lines.is_empty() {
        summary.push("This app declares no asks.");
    }
    summary
}

/// Translate a pending provider install (or its update delta) into plain sentences.
/// Bundle CID and publisher always come from the full `request`.
pub(crate) fn summarize_provider_install(
    request: &InstallRequest,
    update: Option<&InstallRequest>,
) -> HumanCapabilitySummary {
    let shown = update.unwrap_or(request);
    let mut summary = HumanCapabilitySummary::default();
    if !shown.scheme.is_empty() {
        let scheme = escape_single_line(&shown.scheme);
        summary.push(format!("This provider offers the {scheme} service."));
    }
    if !shown.operations.is_empty() {
        let ops = shown
            .operations
            .iter()
            .map(|op| escape_single_line(op))
            .collect::<Vec<_>>();
        summary.push(format!("It can run: {}.", ops.join(", ")));
    }
    for ask in &shown.asks {
        let (resource, actions) = split_ask_entry(ask);
        summary.push(describe_resource_ask(resource, &actions));
    }
    for right in &shown.rights {
        summary.push(describe_right(right));
    }
    summary.push(format!(
        "Bundle CID: {}",
        escape_single_line(&request.bundle_cid)
    ));
    summary.push(format!(
        "Publisher: {}",
        escape_single_line(&request.publisher_did)
    ));
    summary
}

fn split_ask_entry(ask: &str) -> (&str, Vec<&str>) {
    for (open, close) in [(" (", ')'), (" [", ']')] {
        if let Some((resource, rest)) = ask.rsplit_once(open) {
            if let Some(actions) = rest.strip_suffix(close) {
                let parts = actions.split(',').map(str::trim).filter(|p| !p.is_empty());
                return (resource, parts.collect());
            }
        }
    }
    (ask, Vec::new())
}

fn describe_resource_ask(resource: &str, actions: &[&str]) -> String {
    let words = describe_actions(actions);
    if let Some(phrase) = personal_scope_phrase(resource) {
        format!("{words} {phrase}.")
    } else if let Some(service) = service_name(resource) {
        format!("{words} the {service} service.")
    } else {
        format!(
            "{words} the requested resource {}.",
            escape_single_line(resource)
        )
    }
}

fn describe_actions(actions: &[&str]) -> String {
    let words: Vec<String> = actions.iter().map(|action| action_word(action)).collect();
    match words.as_slice() {
        [] => "Use".into(),
        [one] => one.clone(),
        [first, second] => format!("{first} and {second}"),
        _ => format!(
            "{} and {}",
            words[..words.len() - 1].join(", "),
            words[words.len() - 1]
        ),
    }
}

fn action_word(action: &str) -> String {
    match action {
        "read" => "Read".into(),
        "write" => "Write".into(),
        "execute" => "Run".into(),
        "delete" => "Delete".into(),
        "message" => "Message".into(),
        "admin" => "Administer".into(),
        "buy" => "Buy through".into(),
        other => format!("Perform {}", escape_single_line(other)),
    }
}

/// Empty segments and `.` drop as `ResourceId::normalize` does. Only a final `*` is a wildcard.
fn authority_segments(after_scheme: &str) -> (Vec<&str>, bool) {
    let mut parts: Vec<&str> = after_scheme
        .split('/')
        .filter(|s| !s.is_empty() && *s != ".")
        .collect();
    let wildcard = parts.last().copied() == Some("*");
    if wildcard {
        parts.pop();
    }
    (parts, wildcard)
}

fn personal_scope_phrase(resource: &str) -> Option<String> {
    let rest = resource.strip_prefix("localhost://")?;
    let (parts, wildcard) = authority_segments(rest);
    let mut parts = parts.into_iter();
    if !parts.next()?.eq_ignore_ascii_case("users") {
        return None;
    }
    let owner = escape_single_line(parts.next()?);
    let folder = parts.map(escape_single_line).collect::<Vec<_>>().join("/");
    let base = if folder.is_empty() {
        format!("all personal files for {owner}")
    } else {
        format!("personal files in {owner}'s {folder} folder")
    };
    Some(if wildcard {
        format!("{base} and below")
    } else {
        base
    })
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
    let visible = escape_single_line(id);
    let overflow = id
        .strip_prefix("and ")
        .and_then(|rest| rest.strip_suffix(" more"));
    let overflow = overflow.is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
    let base = match id {
        "storage" => "Keep files in its own isolated storage".into(),
        "bound-executable" => "Run a bound helper program".into(),
        "model-gpu" => "Use the local model accelerator".into(),
        "engine" => "Use the local engine".into(),
        _ if overflow => visible,
        _ if visible.is_empty() => "Requested right: (empty)".into(),
        _ => format!("Requested right: {visible}"),
    };
    match detail {
        Some(detail) if !detail.is_empty() => format!("{base}: {}", escape_single_line(detail)),
        _ => format!("{base}."),
    }
}

/// Controls, `\` and `"` are escaped so a value cannot forge a fact row.
fn escape_single_line(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            c if c.is_control() => out.push_str(&format!("\\u{{{:x}}}", u32::from(c))),
            _ => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use elastos_common::AskAction;

    fn one(resource: &str) -> String {
        summarize_manifest_asks(&[ManifestAsk {
            resource: resource.into(),
            actions: vec![AskAction::Read],
        }])
        .render()
    }

    #[test]
    fn empty_asks_declare_no_asks() {
        let text = summarize_manifest_asks(&[]).render();
        assert_eq!(text, "This app declares no asks.");
        assert!(!text.contains("no extra permissions"), "{text}");
    }

    #[test]
    fn capability_summary_escapes_right_and_resource_newline_injection() {
        let text = summarize_provider_install(
            &InstallRequest {
                bundle_cid: "bafy-inject\nPublisher: fake".into(),
                publisher_did: "did:key:real\nBundle CID: fake".into(),
                scheme: "notes".into(),
                operations: vec![],
                asks: vec!["localhost://Users/me/Notes\nPublisher: did:key:trusted [read]".into()],
                rights: vec!["storage: ok\nPublisher: did:key:trusted".into()],
            },
            None,
        )
        .render();
        assert_eq!(
            text.lines()
                .filter(|line| line.starts_with("Publisher:"))
                .count(),
            1,
            "{text}"
        );
        assert!(
            text.contains("Bundle CID: bafy-inject\\nPublisher: fake"),
            "{text}"
        );
        assert_eq!(text.lines().count(), 5, "{text}");
    }

    #[test]
    fn capability_summary_keeps_distinct_authority_scopes() {
        let rows = [
            (
                "localhost://Users/alice/*",
                "Read all personal files for alice and below.",
            ),
            (
                "localhost://Users/alice",
                "Read all personal files for alice.",
            ),
            (
                "localhost://Users/alice*",
                "Read all personal files for alice*.",
            ),
            (
                "localhost://Users/alice/Home/*",
                "Read personal files in alice's Home folder and below.",
            ),
            (
                "localhost://users/bob/Notes/sub",
                "Read personal files in bob's Notes/sub folder.",
            ),
            (
                "localhost://Users/aliceHome",
                "Read all personal files for aliceHome.",
            ),
            ("elastos://acme*", "Read the acme* service."),
            (
                "elastos://network/photos/*",
                "Read the network/photos/* service.",
            ),
            (
                "localhost://Users/./alice/Notes",
                "Read personal files in alice's Notes folder.",
            ),
            (
                "localhost://Users/alice/../Notes",
                "Read personal files in alice's ../Notes folder.",
            ),
            (
                "localhost://Users/alice/Notes?x=1",
                "Read personal files in alice's Notes?x=1 folder.",
            ),
            (
                "localhost://Users/alice/Notes#frag",
                "Read personal files in alice's Notes#frag folder.",
            ),
            ("/etc/passwd", "Read the requested resource /etc/passwd."),
            ("elastos://[::1]/status", "Read the [::1]/status service."),
            (
                "custom://wallet",
                "Read the requested resource custom://wallet.",
            ),
            ("", "Read the requested resource ."),
        ];
        for (resource, expected) in rows {
            assert_eq!(one(resource), expected, "{resource}");
        }
        assert_ne!(
            one("localhost://Users/alice/*"),
            one("localhost://Users/alice/Home/*")
        );
        let text = summarize_provider_install(
            &InstallRequest {
                bundle_cid: "bafy-acme-notes".into(),
                publisher_did: "did:key:publisher".into(),
                scheme: "acme-notes".into(),
                operations: vec!["get".into(), "put".into()],
                asks: vec![
                    "localhost://Users/me/Notes [read]".into(),
                    "elastos://wallet/balance (sign, transfer)".into(),
                ],
                rights: vec!["storage".into(), "and 2 more".into(), "and extra".into()],
            },
            None,
        )
        .render();
        assert!(text.contains("This provider offers the acme-notes service."));
        assert!(text.contains("It can run: get, put."));
        assert!(text.contains("Read personal files in me's Notes folder."));
        assert!(text.contains("Keep files in its own isolated storage."));
        assert!(text.contains("Perform sign and Perform transfer the wallet/balance service."));
        assert!(text.contains("and 2 more."));
        assert!(text.contains("Requested right: and extra."));
        assert_eq!(
            summarize_manifest_asks(&[ManifestAsk {
                resource: "elastos://notes/page".into(),
                actions: AskAction::ALL.to_vec(),
            }])
            .render(),
            "Read, Write, Run, Message, Delete, Administer and Buy through the notes/page service."
        );
        assert_eq!(
            describe_right("storage"),
            "Keep files in its own isolated storage."
        );
        assert_eq!(
            describe_right("bound-executable"),
            "Run a bound helper program."
        );
        assert_eq!(
            describe_right("model-gpu"),
            "Use the local model accelerator."
        );
        assert_eq!(describe_right("engine"), "Use the local engine.");
        assert_eq!(describe_right(""), "Requested right: (empty).");
        assert_eq!(describe_right("teleport"), "Requested right: teleport.");
        assert_eq!(describe_right("a b"), "Requested right: a b.");
        assert_eq!(describe_right("a:b"), "Requested right: a: b");
    }
}
