//! One plain-word formatter for what an app asks for.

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

/// What an app asks for, in the same words in Marketplace, in Inbox and in a
/// terminal. Its own folder is named as such, not by its address. Empty `asks`
/// means none declared, not no other permissions.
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
        out.push(say!("server.this_app_declares_no_asks"));
    }
    out
}

fn describe_ask(resource: &str, actions: &[&str]) -> String {
    use elastos_common::command_set;
    if command_set::is_about_people(resource) && actions == ["message"] {
        if let Some(words) = command_set::in_plain_words(resource) {
            return format!("{words}.");
        }
    }
    let lead = lead_words(actions);
    if let Some(does) = crate::principal_did::connection_words(resource) {
        if actions == ["message"] {
            return format!("{}{}.", does[..1].to_uppercase(), &does[1..]);
        }
    }
    if let Some(service) = outside_service_phrase(resource) {
        return format!("{lead} {service}.");
    }
    match resource_phrase(resource) {
        Some(phrase) => format!("{lead} {phrase}."),
        None if resource.is_empty() => format!(
            say!("server.lead_the_requested_resource_empty"),
            lead = lead
        ),
        None => format!(
            say!("server.lead_the_requested_resource_resource"),
            lead = lead,
            resource = esc(resource)
        ),
    }
}

/// What a service of another maker is asked for. Its name has the maker's key,
/// which a person compares, and no number that nobody can read.
pub(crate) fn outside_service_phrase(resource: &str) -> Option<String> {
    let name = elastos_common::outside_service::of_resource(resource)?;
    let (key, word) = crate::outside_services::told_name(name)?;
    let whole = elastos_common::localhost::canonicalize_resource_uri(resource);
    let rest = whole.strip_prefix(&format!("localhost://{name}"))?;
    let what = match rest.trim_start_matches('/') {
        "" | "*" => "everything".to_owned(),
        operation => format!("\"{}\"", esc(&operation.replace('_', " "))),
    };
    Some(format!(
        "{what} with the service \"{word}\" of the publisher with the key {key}"
    ))
}

/// The word for one action, the same in Marketplace and on a card of Inbox.
pub(crate) fn action_word(action: &str) -> String {
    match action {
        "read" | "write" | "delete" | "message" => action.into(),
        "execute" => "run".into(),
        "admin" => "administer".into(),
        "buy" => "buy through".into(),
        "" => "use (empty)".into(),
        other => format!("use ({})", esc(other)),
    }
}

fn lead_words(actions: &[&str]) -> String {
    let words: Vec<String> = actions.iter().map(|&action| action_word(action)).collect();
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

    /// What the command set lets an app ask for, before the person installs it.
    #[cfg(unix)]
    #[test]
    fn the_command_set_is_told_in_plain_words() {
        use crate::collaboration_direct_messages::commands::tests::alone;
        if !alone(module_path!(), "the_command_set_is_told_in_plain_words") {
            return;
        }
        let ask = |resource: &str| describe_ask(resource, &["message"]);
        let words = "Call a contact, after you allow that contact.";
        assert_ne!(ask("elastos://voicecall:*"), words, "switched off");
        elastos_common::command_set::turn_on();
        assert_eq!(ask("elastos://voicecall:*"), words);
        let me = ask("elastos://messaging:self");
        assert_eq!(me, "Receive the messages that your contacts write.");
        let other = describe_ask("elastos://voicecall:*", &["read"]);
        assert_ne!(other, words, "only this one action means it");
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
    fn summarizes_asks_and_scopes() {
        assert_eq!(
            summarize_app_asks("notes", &[]).render(),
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
            summarize_app_asks("notes", &[all]).render(),
            "Read, write, run, message, delete, administer and buy through the n/p service."
        );
    }

    #[test]
    fn a_service_of_another_publisher_is_named_with_its_key() {
        let name = "x-ab12cd34ef567890abcd-weather";
        let from =
            "with the service \"weather\" of the publisher with the key ab12-cd34-ef56-7890.";
        for scheme in ["localhost", "elastos"] {
            let whole = one(&format!("{scheme}://{name}/*"));
            assert_eq!(whole, format!("Read everything {from}"));
            let single = one(&format!("{scheme}://{name}/next_day"));
            assert_eq!(single, format!("Read \"next day\" {from}"));
        }
        // A name that only looks like one is told as it is written.
        let odd = one("localhost://x-ab12-weather/now");
        assert!(odd.contains("x-ab12-weather"), "{odd}");
    }

    #[test]
    fn a_name_cannot_draw_a_line_of_its_own() {
        let text = one("localhost://Users/m/N\nPublisher: x\u{2028}\u{202e}y");
        assert_eq!(
            text,
            "Read the exact personal item N\\nPublisher: x\\u{2028}\\u{202e}y for m."
        );
    }
}
