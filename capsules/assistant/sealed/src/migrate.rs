//! Conversations from before 0.8: Assistant's own record, the one of Home
//! Agent, and the one that Home kept in its window state. Home hands all three
//! over until the first save. Every conversation, project and draft comes
//! along under a name of its own, and each old record stays whole beside them.
//!
//! The former page provided the same names. Its output in `tests/legacy.json`
//! keeps this importer compatible with work saved before the change.

use std::collections::{HashMap, HashSet};

use serde_json::{json, Value};

use crate::data::{self, Fields};
use crate::workspace::{Chat, Document, Project, Raw};

const SOURCES: [&str; 3] = ["homeAgent", "assistant", "homeSessionAgent"];

fn list(value: Option<&Value>) -> &[Value] {
    value.and_then(Value::as_array).map_or(&[], Vec::as_slice)
}

fn scoped(source: &str, kind: &str, id: &Value, occurrence: usize) -> String {
    let name = json!([kind, id, occurrence]).to_string();
    format!("{source}:{}", data::escaped(&name))
}

/// The new names of a list of records. Two records with the same old name get
/// two new ones.
struct Names<'a> {
    source: &'a str,
    kind: &'a str,
    ids: Vec<String>,
    first: HashMap<String, String>,
}

impl<'a> Names<'a> {
    fn of(records: &[Value], source: &'a str, kind: &'a str) -> Self {
        let mut first = HashMap::new();
        let mut counts: HashMap<String, usize> = HashMap::new();
        let ids = records
            .iter()
            .enumerate()
            .map(|(index, record)| {
                let old = match record.get("id") {
                    None | Some(Value::Null) => json!(index),
                    Some(id) => id.clone(),
                };
                let count = counts.entry(old.to_string()).or_default();
                let id = scoped(source, kind, &old, *count);
                *count += 1;
                first.entry(old.to_string()).or_insert_with(|| id.clone());
                id
            })
            .collect();
        Self {
            source,
            kind,
            ids,
            first,
        }
    }

    fn new_name(&self, old: &Value) -> String {
        let known = self.first.get(&old.to_string()).cloned();
        known.unwrap_or_else(|| scoped(self.source, self.kind, old, 0))
    }
}

fn there<'a>(fields: &'a Fields, key: &str) -> Option<&'a Value> {
    fields.get(key).filter(|value| !value.is_null())
}

fn or(fields: &mut Fields, key: &str, instead: Value) {
    if there(fields, key).is_none() {
        fields.insert(key.into(), instead);
    }
}

fn rename(fields: &mut Fields, key: &str, name: impl FnOnce(&Value) -> String) {
    if let Some(old) = there(fields, key) {
        let new = name(old);
        fields.insert(key.into(), new.into());
    }
}

/// Nobody can say any more how an unfinished answer of an old version ended.
fn turn(fields: &mut Fields, key: &str, source: &str) {
    let Some(Value::Object(turn)) = fields.get_mut(key) else {
        return;
    };
    let state = data::words(turn, "state");
    let open = [
        "pending",
        "queued",
        "submitted",
        "starting",
        "running",
        "streaming",
        "cancel_pending",
        "settlement_unknown",
    ]
    .contains(&state)
        && data::number(turn.get("completedAt")) == 0;
    let actor = if source == "assistant" {
        "assistant"
    } else {
        "home-agent"
    };
    turn.insert("actorCapsule".into(), actor.into());
    if open {
        turn.insert("state".into(), "settlement_unknown".into());
    }
}

fn fields_of(record: &Value) -> Fields {
    record.as_object().cloned().unwrap_or_default()
}

fn origin(fields: &Fields, source: &str) -> Fields {
    let mut origin = Fields::new();
    origin.insert("source".into(), source.into());
    if let Some(id) = fields.get("id") {
        origin.insert("id".into(), id.clone());
    }
    origin
}

fn message(old: &Value, id: &str, names: &Names, source: &str) -> Value {
    let mut fields = fields_of(old);
    let mut from = origin(&fields, source);
    if let Some(role) = fields.get("role") {
        from.insert("role".into(), role.clone());
    }
    fields.insert("id".into(), id.into());
    if data::words(&fields, "role") == "assistant" {
        fields.insert("role".into(), "agent".into());
    }
    let text = ["text", "content", "summary"]
        .iter()
        .find_map(|key| there(&fields, key).cloned())
        .unwrap_or_else(|| "".into());
    fields.insert("text".into(), text);
    rename(&mut fields, "parentId", |old| names.new_name(old));
    rename(&mut fields, "branchId", |old| {
        scoped(source, "branch", old, 0)
    });
    fields.insert("legacyOrigin".into(), Value::Object(from));
    turn(&mut fields, "turn", source);
    Value::Object(fields)
}

struct Taken {
    document: Fields,
    chats: Vec<Fields>,
    projects: Vec<Fields>,
    open: Option<String>,
    choice: Value,
}

fn take(source: &str, raw: &Value) -> Result<Taken, String> {
    let document = if source == "homeAgent" {
        raw.get("document")
    } else {
        Some(raw)
    };
    let document = document
        .and_then(Value::as_object)
        .ok_or("an old record of conversations is not as this app knows it")?;
    let sessions = list(document.get("sessions"));
    let projects = list(document.get("projects"));
    let chat_names = Names::of(sessions, source, "session");
    let project_names = Names::of(projects, source, "project");
    let mut chats: Vec<Fields> = Vec::new();
    for (index, record) in sessions.iter().enumerate() {
        let mut fields = fields_of(record);
        let from = origin(&fields, source);
        let place = format!("{source}/session/{index}");
        let old = list(record.get("messages"));
        let names = Names::of(old, &place, "message");
        let messages: Vec<Value> = std::iter::zip(old, &names.ids)
            .map(|(old, id)| message(old, id, &names, source))
            .collect();
        fields.insert("id".into(), chat_names.ids[index].clone().into());
        or(&mut fields, "title", "Imported conversation".into());
        or(&mut fields, "group", "Earlier".into());
        or(&mut fields, "mode", "chat".into());
        rename(&mut fields, "projectId", |old| project_names.new_name(old));
        rename(&mut fields, "forkedFrom", |old| chat_names.new_name(old));
        rename(&mut fields, "branchId", |old| {
            scoped(source, "branch", old, 0)
        });
        fields.insert("legacyOrigin".into(), Value::Object(from));
        turn(&mut fields, "lastTurn", source);
        fields.insert("messages".into(), messages.into());
        chats.push(fields);
    }
    let text = |key: &str| {
        document
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
    };
    let written = |text: &str| (!text.is_empty()).then(|| json!({ "text": text, "parts": [] }));
    let composer = document.get("composerDraft").filter(|draft| {
        let text = draft
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or_default();
        !text.is_empty() || !list(draft.get("parts")).is_empty()
    });
    let drafts = [
        ("draft", written(text("draft"))),
        ("composerDraft", composer.cloned()),
        ("studioDraft", written(text("studioDraft"))),
    ];
    let who = match source {
        "assistant" => "Assistant",
        "homeAgent" => "Home Agent",
        _ => "Home",
    };
    for (field, draft) in drafts {
        let Some(draft) = draft else { continue };
        let studio = field == "studioDraft";
        let title = format!("{who} saved {}draft", if studio { "Studio " } else { "" });
        // What was written and not sent, never a question that was asked.
        let mut chat = json!({
            "id": scoped(source, "draft", &field.into(), 0), "title": title,
            "group": "Earlier", "mode": if studio { "studio" } else { "chat" },
            "pinned": true, "archived": false, "composerDraft": draft,
            "legacyOrigin": { "source": source, "field": field }, "messages": [],
        });
        if studio {
            chat["studio"] = json!({ "studioDraft": text(field) });
        }
        chats.push(fields_of(&chat));
    }
    let projects = std::iter::zip(projects, &project_names.ids)
        .map(|(record, id)| {
            let mut fields = fields_of(record);
            let from = origin(&fields, source);
            fields.insert("id".into(), id.clone().into());
            fields.insert("legacyOrigin".into(), Value::Object(from));
            fields
        })
        .collect();
    let first = chats
        .first()
        .map(|chat| data::words(chat, "id").to_string());
    let open = there(document, "activeSessionId")
        .map(|old| chat_names.new_name(old))
        .or(first);
    let [offer, model] = match source {
        "assistant" => ["selected_offer_id", "selected_model_cid"],
        _ => ["liveOfferId", "selectedModelCid"],
    };
    let choice = json!({
        "liveOfferId": there(document, offer).cloned().unwrap_or_else(|| "".into()),
        "selectedModelCid": document.get(model).cloned(),
    });
    Ok(Taken {
        document: document.clone(),
        chats,
        projects,
        open,
        choice,
    })
}

/// The first document of this person, from what older versions left.
pub fn take_over(legacy: &Value) -> Result<Document, String> {
    let mut top = Fields::new();
    top.insert("v".into(), 1.into());
    let mut document = Document::default();
    let mut names = HashSet::new();
    let mut imports = Fields::new();
    for source in SOURCES {
        let Some(raw) = legacy.get(source).filter(|raw| !raw.is_null()) else {
            continue;
        };
        let taken = take(source, raw)?;
        for record in taken.chats.iter().chain(&taken.projects) {
            if !names.insert(data::words(record, "id").to_string()) {
                return Err("two old conversations have the same name".into());
            }
        }
        if imports.is_empty() {
            // The settings of the first record go on; those of the others stay
            // in what is kept of them.
            for (key, value) in &taken.document {
                let own = ["sessions", "projects", "activeSessionId", "legacyImports"];
                if !own.contains(&key.as_str()) && !top.contains_key(key) {
                    top.insert(key.clone(), value.clone());
                }
            }
            if let Some(open) = taken.open {
                top.insert("activeSessionId".into(), open.into());
            }
            top.extend(fields_of(&taken.choice));
        }
        for chat in &taken.chats {
            document.chats.push(Chat::from_fields(chat)?);
        }
        for project in taken.projects {
            document
                .projects
                .push(Project::of(raw_of(&Value::Object(project)))?);
        }
        let kept = json!({ "snapshot": raw, "selection": taken.choice });
        imports.insert(source.into(), kept);
    }
    if imports.is_empty() {
        return Ok(Document::default());
    }
    top.insert("legacyImports".into(), Value::Object(imports));
    // An old record can say anything about its version; this document is a new
    // one.
    top.insert("v".into(), 1.into());
    document.top = top
        .iter()
        .map(|(key, value)| (key.clone(), raw_of(value)))
        .collect();
    Ok(document)
}

fn raw_of(value: &Value) -> Raw {
    data::text_of(value).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `tests/legacy.json` is what the former page made of the same records.
    #[test]
    fn old_records_come_along_as_todays_page_brings_them() {
        let cases = data::parse(include_str!("../tests/legacy.json")).unwrap();
        for case in list(Some(&cases)) {
            let mut wanted = case["document"].clone();
            if wanted["legacyImports"] == json!({}) {
                wanted = json!({ "v": 1, "sessions": [], "projects": [] });
            }
            let mut made = String::new();
            take_over(&case["legacy"]).unwrap().write(&mut made);
            assert_eq!(data::parse(&made).unwrap(), wanted);
        }
    }

    #[test]
    fn a_record_of_another_kind_is_refused_whole() {
        let error = take_over(&json!({ "homeAgent": { "document": 5 } })).unwrap_err();
        assert!(error.contains("old record"), "{error}");
    }
}
