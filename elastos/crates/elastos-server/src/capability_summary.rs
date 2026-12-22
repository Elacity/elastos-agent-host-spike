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

/// What an app asks for, in the same words in Marketplace, in Inbox and in a
/// terminal. Its own folder is named as such, not by its address.
pub(crate) fn summarize_app_asks(name: &str, asks: &[ManifestAsk]) -> HumanCapabilitySummary {
    let app = crate::app_data::AppData::new("", name);
    let mut out = HumanCapabilitySummary::default();
    for ask in asks {
        let acts: Vec<_> = ask.actions.iter().map(|a| a.as_str()).collect();
        let own = app.own_address(&ask.resource).ok();
        out.push(match own.and_then(|own| app.own_place(&own)) {
            Some(place) => format!("{} {place}.", lead_words(&acts)),
            None => describe_ask(&ask.resource, &acts),
        });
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
    let lead = lead_words(actions);
    match resource_phrase(resource) {
        Some(phrase) => format!("{lead} {phrase}."),
        None if resource.is_empty() => format!("{lead} the requested resource (empty)."),
        None => format!("{lead} the requested resource {}.", esc(resource)),
    }
}

fn lead_words(actions: &[&str]) -> String {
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
    lead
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

#[cfg(test)]
mod tests {
    use super::*;
    use elastos_common::AskAction;

    fn one(resource: &str) -> String {
        describe_ask(resource, &["read"])
    }

    fn card(scheme: &str, ops: &[&str], rights: &[&str]) -> InstallRequest {
        InstallRequest {
            bundle_cid: "bafy-new".into(),
            publisher_did: "did:key:publisher".into(),
            scheme: scheme.into(),
            operations: ops.iter().map(|op| (*op).into()).collect(),
            asks: vec![],
            rights: rights.iter().map(|right| (*right).into()).collect(),
        }
    }

    #[test]
    fn an_apps_own_folder_is_named_as_such() {
        let asks: Vec<ManifestAsk> = serde_json::from_value(serde_json::json!([
            {"resource": "localhost://Users/self/.AppData/notes/note.txt", "actions": ["read", "write"]},
            {"resource": "localhost://Users/self/.AppData/notes/*", "actions": ["read"]},
            {"resource": "localhost://Users/self/.AppData/tasks/*", "actions": ["read"]},
            {"resource": "elastos://acme/*", "actions": ["read"]},
        ]))
        .unwrap();
        assert_eq!(
            summarize_app_asks("notes", &asks).render(),
            "Read and write \"note.txt\" in its own folder.\nRead its own folder.\nRead personal \
             files in self's .AppData/tasks folder and below.\nRead all of the acme service."
        );
    }

    #[test]
    fn summarizes_asks_scopes_rights_and_escaping() {
        assert_eq!(
            summarize_manifest_asks(&[]).render(),
            "This app declares no asks."
        );
        for line in "\
localhost://Users/a/*|Read all personal files for a.
localhost://Users/a|Read the exact personal root for a.
localhost://Users/me/Notes|Read the exact personal item Notes for me.
localhost://Users/m/N/*|Read personal files in m's N folder and below.
localhost://Users/m/../N/*|Read personal files in m's ../N folder and below.
localhost://Users/m/N|Read the exact personal item N for m.
localhost://Users/./m/My: 1?a#b|Read the exact personal item My: 1?a#b for m.
elastos://acme*|Read the acme* service.
elastos://[::1]/s|Read the [::1]/s service.
localhost://users/b/N|Read the requested resource localhost://users/b/N.
localhost://Users/*|Read the requested resource localhost://Users/*.
elastos://*|Read the requested resource elastos://*.
/etc/p|Read the requested resource /etc/p.
|Read the requested resource (empty)."
            .lines()
        {
            let (resource, want) = line.split_once('|').expect(line);
            assert_eq!(one(resource), want, "{resource}");
        }
        let all = ManifestAsk {
            resource: "elastos://n/p".into(),
            actions: AskAction::ALL.to_vec(),
        };
        assert_eq!(
            summarize_manifest_asks(&[all]).render(),
            "Read, write, run, message, delete, administer and buy through the n/p service."
        );
        let req = InstallRequest {
            bundle_cid: "cid\nPublisher: fake".into(),
            publisher_did: "did:key:real\nBundle CID: fake".into(),
            scheme: "acme".into(),
            operations: vec!["get".into()],
            asks: vec![
                "localhost://Users/m/N\nPublisher: x [read]".into(),
                "elastos://w/b (sign, transfer)".into(),
            ],
            rights: vec!["storage: ok\nPublisher: x".into(), "and 2 more".into()],
        };
        assert_eq!(
            summarize_provider_install(&req, None).render(),
            "This provider offers the acme service.\nSupported operations: get.\nUse the exact personal item N\\nPublisher: x [read] for m.\nUse (sign) and use (transfer) the w/b service.\nKeep files in its own isolated storage: ok\\nPublisher: x\nand 2 more.\nBundle CID: cid\\nPublisher: fake\nPublisher: did:key:real\\nBundle CID: fake"
        );
        for line in "\
model-gpu|Use this device's graphics hardware.
engine|Run a local AI model runner.
and 2 more: x|Requested right: and 2 more: x
and a more|Requested right: and a more.
|Requested right: (empty)."
            .lines()
        {
            let (right, want) = line.split_once('|').expect(line);
            assert_eq!(describe_right(right), want, "{right}");
        }
    }

    #[test]
    fn capability_summary_update_card_labels_added_operations() {
        let request = card("updated", &["get", "put"], &["storage"]);
        let update = card("updated", &["put"], &["storage"]);
        let delta = summarize_provider_install(&request, Some(&update)).render();
        assert!(delta.contains("Added operations: put."), "{delta}");
        assert!(!delta.contains("Supported operations:"), "{delta}");
        let full = "Supported operations: get, put.";
        let install = summarize_provider_install(&request, None).render();
        assert!(install.contains(full), "{install}");
        let fallback = summarize_provider_install(&request, Some(&request)).render();
        assert!(fallback.contains(full), "{fallback}");
    }

    #[test]
    fn capability_summary_escapes_unicode_separators_and_bidi() {
        let ops = [
            "get put",
            "a:b",
            "emoji 😀",
            "get\u{2028}Rights: none",
            "put\u{202e}x",
        ];
        let request = card("notes", &ops, &["storage: ok\u{2029}Publisher: x"]);
        let text = summarize_provider_install(&request, None).render();
        let want = "get put, a:b, emoji 😀, get\\u{2028}Rights: none, put\\u{202e}x.";
        assert!(text.contains(want), "{text}");
        assert!(text.contains("ok\\u{2029}Publisher: x"), "{text}");
        assert!(
            !text.contains('\u{2028}') && !text.contains('\u{2029}') && !text.contains('\u{202e}')
        );
        assert_eq!(text.lines().count(), 5, "{text}");
    }
}
