//! One plain-word formatter for capsule asks and provider install cards.

use crate::provider_install::{split_ask_entry, InstallRequest};
use elastos_common::ManifestAsk;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HumanCapabilityLine {
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HumanCapabilitySummary {
    pub lines: Vec<HumanCapabilityLine>,
}

impl HumanCapabilitySummary {
    fn push(&mut self, text: impl Into<String>) {
        self.lines.push(HumanCapabilityLine { text: text.into() });
    }
    pub fn render(&self) -> String {
        let parts: Vec<_> = self.lines.iter().map(|l| l.text.as_str()).collect();
        parts.join("\n")
    }
}

/// Empty `asks` means none declared, not no other permissions.
pub fn summarize_manifest_asks(asks: &[ManifestAsk]) -> HumanCapabilitySummary {
    let mut out = HumanCapabilitySummary::default();
    for ask in asks {
        let acts: Vec<_> = ask.actions.iter().map(|a| a.as_str()).collect();
        out.push(describe_ask(&ask.resource, &acts));
    }
    if out.lines.is_empty() {
        out.push("This app declares no asks.");
    }
    out
}

/// Bundle CID and publisher always come from the full `request`.
pub(crate) fn summarize_provider_install(
    request: &InstallRequest,
    update: Option<&InstallRequest>,
) -> HumanCapabilitySummary {
    let shown = update.unwrap_or(request);
    let mut out = HumanCapabilitySummary::default();
    if !shown.scheme.is_empty() {
        let scheme = esc(&shown.scheme);
        out.push(format!("This provider offers the {scheme} service."));
    }
    if !shown.operations.is_empty() {
        let ops: Vec<_> = shown.operations.iter().map(|op| esc(op)).collect();
        let label = if update.is_some() && shown.operations != request.operations {
            "Added operations"
        } else {
            "Supported operations"
        };
        out.push(format!("{label}: {}.", ops.join(", ")));
    }
    for ask in &shown.asks {
        let (res, raw) = split_ask_entry(ask).unwrap_or((ask, ""));
        let acts = raw.split(',').map(str::trim).filter(|s| !s.is_empty());
        out.push(describe_ask(res, &acts.collect::<Vec<_>>()));
    }
    for right in &shown.rights {
        out.push(describe_right(right));
    }
    out.push(format!("Bundle CID: {}", esc(&request.bundle_cid)));
    out.push(format!("Publisher: {}", esc(&request.publisher_did)));
    out
}

fn describe_ask(resource: &str, actions: &[&str]) -> String {
    let words: Vec<String> = actions
        .iter()
        .map(|&a| match a {
            "read" | "write" | "delete" | "message" => a.into(),
            "execute" => "run".into(),
            "admin" => "administer".into(),
            "buy" => "buy through".into(),
            "" => "use (empty)".into(),
            other => format!("use ({})", esc(other)),
        })
        .collect();
    let mut lead = match words.as_slice() {
        [] => "use".into(),
        [one] => one.clone(),
        [head @ .., last] => format!("{} and {last}", head.join(", ")),
    };
    lead[..1].make_ascii_uppercase();
    match resource_phrase(resource) {
        Some(phrase) => format!("{lead} {phrase}."),
        None if resource.is_empty() => format!("{lead} the requested resource (empty)."),
        None => format!("{lead} the requested resource {}.", esc(resource)),
    }
}

/// Drops empty and `.` segments like `ResourceId::normalize`; only final `*` is wildcard.
fn resource_phrase(resource: &str) -> Option<String> {
    let (is_user, rest) = match resource.strip_prefix("localhost://") {
        Some(rest) => (true, rest),
        None => (false, resource.strip_prefix("elastos://")?),
    };
    let parts = rest.split('/').filter(|s| !s.is_empty() && *s != ".");
    let mut parts: Vec<_> = parts.collect();
    let wildcard = parts.last().copied() == Some("*");
    if wildcard {
        parts.pop();
    }
    if !is_user {
        let name = parts.into_iter().map(esc).collect::<Vec<_>>().join("/");
        let lead = if wildcard { "all of the" } else { "the" };
        return (!name.is_empty()).then(|| format!("{lead} {name} service"));
    }
    let mut it = parts.into_iter();
    (it.next()? == "Users").then_some(())?;
    let owner = esc(it.next()?);
    let path = it.map(esc).collect::<Vec<_>>().join("/");
    Some(match (path.is_empty(), wildcard) {
        (true, true) => format!("all personal files for {owner}"),
        (true, false) => format!("the exact personal root for {owner}"),
        (false, true) => format!("personal files in {owner}'s {path} folder and below"),
        (false, false) => format!("the exact personal item {path} for {owner}"),
    })
}

fn describe_right(right: &str) -> String {
    let (id, detail) = match right.split_once(':') {
        Some((id, rest)) => (id.trim(), Some(rest.trim())),
        None => (right.trim(), None),
    };
    let visible = esc(id);
    let count = id.strip_prefix("and ");
    let count = count.and_then(|s| s.strip_suffix(" more"));
    let overflow = detail.is_none()
        && count.is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
    let base = match id {
        "storage" => "Keep files in its own isolated storage".into(),
        "bound-executable" => "Run its signed program".into(),
        "model-gpu" => "Use this device's graphics hardware".into(),
        "engine" => "Run a local AI model runner".into(),
        _ if overflow => visible,
        _ if visible.is_empty() => "Requested right: (empty)".into(),
        _ => format!("Requested right: {visible}"),
    };
    match detail {
        Some(detail) if !detail.is_empty() => format!("{base}: {}", esc(detail)),
        _ => format!("{base}."),
    }
}

fn esc(text: &str) -> String {
    text.escape_debug().to_string()
}
