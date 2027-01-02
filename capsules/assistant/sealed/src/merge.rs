//! Two windows wrote. What only one of them changed is taken as it is. Where
//! both changed the same thing, the other window's version stays under its
//! name and this window's version stands beside it as a recovered copy: a
//! person decides, and nothing is lost.

use std::collections::BTreeMap;

use serde_json::{json, Map, Value};

use crate::data::{self, Fields};
use crate::person::too_long;
use crate::workspace::{Chat, Document, Project, Raw};

pub struct Merged {
    pub document: Document,
    pub both_kept: bool,
    pub copies: BTreeMap<String, String>,
}

/// One place where both changed something.
struct Dispute {
    path: Vec<String>,
    mine: Option<Value>,
    theirs: Option<Value>,
}

fn same(a: Option<&Raw>, b: Option<&Raw>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => data::same(a, b),
        _ => false,
    }
}

fn value(
    base: Option<&Value>,
    mine: Option<&Value>,
    theirs: Option<&Value>,
    path: &mut Vec<String>,
    disputes: &mut Vec<Dispute>,
) -> Option<Value> {
    if mine == theirs || theirs == base {
        return mine.cloned();
    }
    if mine == base {
        return theirs.cloned();
    }
    let base_fields = base.and_then(Value::as_object);
    if let (Some(Value::Object(mine)), Some(Value::Object(theirs)), true) =
        (mine, theirs, base.is_none() || base_fields.is_some())
    {
        let mut keys: Vec<&String> = mine.keys().collect();
        keys.extend(theirs.keys().filter(|key| !mine.contains_key(*key)));
        let mut merged = Map::new();
        for key in keys {
            path.push(key.clone());
            let base = base_fields.and_then(|base| base.get(key));
            if let Some(value) = value(base, mine.get(key), theirs.get(key), path, disputes) {
                merged.insert(key.clone(), value);
            }
            path.pop();
        }
        return Some(Value::Object(merged));
    }
    disputes.push(Dispute {
        path: path.clone(),
        mine: mine.cloned(),
        theirs: theirs.cloned(),
    });
    mine.cloned()
}

/// What a recovered copy was made from. The versions themselves are there as
/// records, so two short names are enough to know the same copy again.
fn identity(kind: &str, id: &str, mine: &str, theirs: Option<&str>) -> Value {
    let mark = |raw: &str| match data::parse(raw) {
        Ok(value) => data::content_mark(&value.to_string()),
        Err(_) => data::content_mark(raw),
    };
    json!({
        "kind": kind, "id": id,
        "localMark": mark(mine), "remoteMark": theirs.map(mark),
    })
}

/// The id of a recovered copy: the same copy gets the same id again, so two
/// windows that both save do not make a new one each time.
fn copy_id(identity: &Value, taken: &dyn Fn(&str) -> Option<Option<Value>>) -> Option<String> {
    let name = format!("recovered:{}", data::content_mark(&identity.to_string()));
    let ids = std::iter::once(name.clone()).chain((1..).map(|n| format!("{name}:{n}")));
    for id in ids {
        match taken(&id) {
            None => return Some(id),
            Some(Some(of)) if of == *identity => return None,
            Some(_) => {}
        }
    }
    None
}

struct Joined<'a> {
    kind: &'static str,
    base: BTreeMap<&'a str, &'a Raw>,
    mine: Vec<(&'a str, &'a Raw)>,
    theirs: Vec<(&'a str, &'a Raw)>,
}

/// A record that both windows changed, and what a copy of it was made from.
type Changed = (Fields, Value);

/// The records in this window's order, then those that only the other has, and
/// the copies that a person looks through.
fn records(all: Joined, both_kept: &mut bool) -> Result<(Vec<Raw>, Vec<Changed>), String> {
    let theirs: BTreeMap<&str, &Raw> = all.theirs.iter().copied().collect();
    let mine: BTreeMap<&str, &Raw> = all.mine.iter().copied().collect();
    let new = all.theirs.iter().filter(|(id, _)| !mine.contains_key(id));
    let mut kept = Vec::new();
    let mut copies = Vec::new();
    for (id, _) in all.mine.iter().chain(new) {
        let [b, m, t] = [&all.base, &mine, &theirs].map(|records| records.get(id).copied());
        if same(m, t) || same(t, b) {
            kept.extend(m.cloned());
            continue;
        }
        if same(m, b) {
            kept.extend(t.cloned());
            continue;
        }
        let parsed = [b, m, t].map(|raw| raw.map(|raw| data::parse(raw)).transpose());
        let [base, own, other] = parsed;
        let (base, own, other) = (base?, own?, other?);
        let mut disputes = Vec::new();
        let merged = value(
            base.as_ref(),
            own.as_ref(),
            other.as_ref(),
            &mut Vec::new(),
            &mut disputes,
        );
        if disputes.is_empty() {
            kept.extend(merged.map(|merged| Raw::from(data::text_of(&merged))));
            continue;
        }
        *both_kept = true;
        kept.extend(t.cloned());
        if let (Some(raw), Some(Value::Object(fields))) = (m, own) {
            let of = identity(all.kind, id, raw, t.map(|raw| &**raw));
            copies.push((fields, of));
        }
    }
    Ok((kept, copies))
}

fn recovered_title(fields: &mut Fields) {
    let title = data::words(fields, "title");
    let title = if title.is_empty() { "Untitled" } else { title };
    let title = format!("{title} (recovered changes)");
    fields.insert("title".into(), title.into());
}

/// The texts of the settings that can be too long to be used.
const LONG_WORDS: [&str; 2] = ["agentNotes", "systemPrompt"];

/// Such a text: the one in use, and the one that is too long for that.
type Written = (Option<Value>, Option<Value>);

/// Both are one thing that a person wrote. Taken apart, the long text of one
/// window would stand before the words of the other, and nobody would see them.
fn written(document: &Document, key: &str) -> Written {
    let used = document.get(key).filter(|value| !value.is_null());
    (used, document.get(&too_long(key)).filter(Value::is_string))
}

/// Whether the draft of the whole record stands in the conversation that was
/// open there, too.
fn in_its_chat(document: &Document) -> bool {
    let (Some(draft), Some(open)) = (
        document.get("composerDraft"),
        document.get("activeSessionId"),
    ) else {
        return false;
    };
    let chat = open.as_str().and_then(|id| document.chat(id));
    let Some(fields) = chat.and_then(|chat| chat.fields().ok()) else {
        return false;
    };
    ["chatComposerDraft", "composerDraft"]
        .iter()
        .any(|key| fields.get(*key) == Some(&draft))
}

pub fn join(base: &Document, mine: &Document, theirs: &Document) -> Result<Merged, String> {
    let mut both_kept = false;
    let mut fields = Vec::new();
    let mut document = Document::default();

    let keys = mine
        .top
        .keys()
        .chain(theirs.top.keys().filter(|key| !mine.top.contains_key(*key)));
    for key in keys {
        let [b, m, t] = [base, mine, theirs].map(|document| document.top.get(key));
        // Each window has its own conversation open, and its own words in it.
        // The words of the other one stand in the conversation they belong to.
        let own = match key.as_str() {
            "activeSessionId" => m.is_some(),
            "composerDraft" => m.is_some() && in_its_chat(theirs),
            _ => false,
        };
        let long = LONG_WORDS
            .iter()
            .find(|it| *key == **it || *key == too_long(it));
        let taken = if let Some(long) = long {
            let [was, here] = [base, mine].map(|document| written(document, long));
            // What models get is the last text that fits. Whoever wrote one that
            // is too long here has not changed it, so a change or a reset in the
            // other window counts.
            let theirs = here == was || *key == **long && here.0 == was.0;
            if theirs { t } else { m }.cloned()
        } else if same(m, t) || same(t, b) {
            m.cloned()
        } else if same(m, b) {
            t.cloned()
        } else if own {
            m.cloned()
        } else {
            let [b, m, t] = [b, m, t].map(|raw| raw.and_then(|raw| data::parse(raw).ok()));
            let mut path = vec![key.clone()];
            value(b.as_ref(), m.as_ref(), t.as_ref(), &mut path, &mut fields)
                .map(|value| Raw::from(data::text_of(&value)))
        };
        if let Some(raw) = taken {
            document.top.insert(key.clone(), raw);
        }
    }

    for key in LONG_WORDS {
        let all = [base, mine, theirs].map(|document| written(document, key));
        let [b, m, t] = &all;
        // Whoever wrote a text that fits, and then one that is too long, wrote
        // both. The first one is what models got, and it stands nowhere else.
        let words = |(used, long): &Written| match (used, long) {
            (Some(used), Some(long)) if Some(used) != b.0.as_ref() => Some(json!([used, long])),
            _ => long.clone().or_else(|| used.clone()),
        };
        if m != b && t != b && words(m) != words(t) {
            fields.push(Dispute {
                path: vec![key.into()],
                mine: words(m),
                theirs: words(t),
            });
        }
    }

    fn chats(document: &Document) -> Vec<(&str, &Raw)> {
        document
            .chats
            .iter()
            .map(|chat| (chat.id.as_str(), &chat.raw))
            .collect()
    }
    fn projects(document: &Document) -> Vec<(&str, &Raw)> {
        document
            .projects
            .iter()
            .map(|project| (project.id.as_str(), &project.raw))
            .collect()
    }
    let all = Joined {
        kind: "projects",
        base: projects(base).into_iter().collect(),
        mine: projects(mine),
        theirs: projects(theirs),
    };
    let (kept, copies) = records(all, &mut both_kept)?;
    document.projects = kept
        .into_iter()
        .map(Project::of)
        .collect::<Result<_, _>>()?;
    for (mut copy, of) in copies {
        let taken = |id: &str| {
            let found = document.projects.iter().find(|project| project.id == id)?;
            Some(
                data::parse(&found.raw)
                    .ok()
                    .and_then(|raw| raw.get("recoveryIdentity").cloned()),
            )
        };
        let Some(id) = copy_id(&of, &taken) else {
            continue;
        };
        copy.insert("id".into(), id.into());
        recovered_title(&mut copy);
        copy.insert("recoveryIdentity".into(), of);
        document
            .projects
            .push(Project::of(data::text_of(&Value::Object(copy)).into())?);
    }

    let all = Joined {
        kind: "sessions",
        base: chats(base).into_iter().collect(),
        mine: chats(mine),
        theirs: chats(theirs),
    };
    let (kept, copies) = records(all, &mut both_kept)?;
    document.chats = kept.into_iter().map(Chat::of).collect::<Result<_, _>>()?;

    let open = mine.get("activeSessionId");
    let mut recovered = BTreeMap::new();
    for (mut copy, of) in copies {
        let from = copy.get("id").cloned();
        // Only a new request unique to this copy can move with its question.
        // A shared run stays with the original conversation.
        let unique = |turn: &Fields| {
            let request = data::words(turn, "createRequestId");
            let run = data::words(turn, "providerRunId");
            let id = data::words(&copy, "id");
            data::words(turn, "actorCapsule") == "assistant"
                && !request.is_empty()
                && crate::workspace::open_turn(turn)
                && [base, theirs].iter().all(|document| {
                    let Some(chat) = document.chat(id) else {
                        return true;
                    };
                    chat.fields().is_ok_and(|fields| {
                        crate::turn::turn(&fields).is_none_or(|other| {
                            data::words(other, "createRequestId") != request
                                && (run.is_empty() || data::words(other, "providerRunId") != run)
                        })
                    })
                })
        };
        let follows = crate::turn::turn(&copy).is_some_and(unique);
        let id = put_copy(&mut document, of, |id| {
            copy.insert("id".into(), id.into());
            recovered_title(&mut copy);
            copy.insert("archived".into(), false.into());
            copy.insert("projectId".into(), Value::Null);
            copy.insert("forkedFrom".into(), from.clone().unwrap_or_default());
            let turn = copy.get_mut("lastTurn").and_then(Value::as_object_mut);
            if let Some(turn) = turn.filter(|_| !follows) {
                turn.insert("attachmentAllowed".into(), false.into());
            }
            copy
        })?;
        if let (Some(Value::String(from)), Some(id)) = (from, id) {
            recovered.insert(from, id);
        }
    }
    for dispute in fields {
        both_kept = true;
        let raw = |value: &Option<Value>| value.as_ref().map(data::text_of);
        let mine = raw(&dispute.mine).unwrap_or_default();
        let of = identity(
            "workspace-field",
            &dispute.path.join("/"),
            &mine,
            raw(&dispute.theirs).as_deref(),
        );
        let note = json!({ "path": dispute.path, "local": dispute.mine, "remote": dispute.theirs });
        put_copy(&mut document, of, |id| {
            let mut fields = Fields::new();
            let title = format!("Recovered changes: {}", dispute.path.join(" / "));
            fields.insert("title".into(), title.into());
            fields.insert("group".into(), "Today".into());
            fields.insert("pinned".into(), true.into());
            fields.insert("archived".into(), false.into());
            fields.insert("mode".into(), "chat".into());
            let draft = theirs
                .get("composerDraft")
                .filter(|draft| draft.is_object());
            if let (Some("composerDraft"), Some(draft)) =
                (dispute.path.first().map(String::as_str), draft)
            {
                fields.insert("composerDraft".into(), draft);
            }
            let text = serde_json::to_string_pretty(&note).unwrap_or_default();
            let message = json!({ "id": format!("note:{id}"), "role": "system", "text": text });
            fields.insert("messages".into(), json!([message]));
            fields.insert("id".into(), id.into());
            fields
        })?;
    }
    if let Some(id) = open
        .as_ref()
        .and_then(Value::as_str)
        .and_then(|id| recovered.get(id))
    {
        document.set("activeSessionId", id.clone().into());
    } else {
        let there = document
            .get("activeSessionId")
            .and_then(|id| Some(document.place(id.as_str()?).is_some()));
        if there != Some(true) && document.top.contains_key("activeSessionId") {
            let first = document.chats.first().map(|chat| chat.id.clone());
            document.set("activeSessionId", first.into());
        }
    }
    Ok(Merged {
        document,
        both_kept,
        copies: recovered,
    })
}

/// Puts a recovered copy at the end of the list, once. The answer is its id,
/// also when it was there.
fn put_copy(
    document: &mut Document,
    of: Value,
    make: impl FnOnce(String) -> Fields,
) -> Result<Option<String>, String> {
    let known = |chat: &Chat| {
        if !chat.head.recovered {
            return None;
        }
        chat.fields().ok()?.get("recoveryIdentity").cloned()
    };
    let taken = |id: &str| document.chat(id).map(known);
    let Some(id) = copy_id(&of, &taken) else {
        let same = document
            .chats
            .iter()
            .find(|chat| known(chat).as_ref() == Some(&of));
        return Ok(same.map(|chat| chat.id.clone()));
    };
    let mut fields = make(id.clone());
    fields.insert("recoveryIdentity".into(), of);
    document.chats.push(Chat::from_fields(&fields)?);
    Ok(Some(id))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn document(value: Value) -> Document {
        Document::of(Some(&value.to_string())).unwrap()
    }

    fn chat(id: &str, title: &str, words: &[&str]) -> Value {
        let messages: Vec<Value> = words
            .iter()
            .map(|text| json!({ "id": text, "role": "user", "text": text }))
            .collect();
        json!({ "id": id, "title": title, "messages": messages })
    }

    fn titles(document: &Document) -> Vec<&str> {
        document
            .chats
            .iter()
            .map(|chat| chat.head.title.as_str())
            .collect()
    }

    #[test]
    fn changes_in_two_places_come_together() {
        let start = [chat("a", "A", &["1"]), chat("b", "B", &["2"])];
        let base = document(json!({ "v": 1, "agentNotes": "n", "sessions": start }));
        let mine = document(json!({ "v": 1, "agentNotes": "n", "maxTokens": 64,
            "sessions": [chat("c", "New", &["3"]), chat("a", "A", &["1", "4"]), chat("b", "B", &["2"])] }));
        let theirs = document(json!({ "v": 1, "agentNotes": "other",
            "sessions": [chat("a", "A", &["1"]), chat("b", "Renamed", &["2"]), chat("d", "D", &[])] }));
        let merged = join(&base, &mine, &theirs).unwrap();
        assert!(!merged.both_kept);
        assert_eq!(titles(&merged.document), ["New", "A", "Renamed", "D"]);
        assert_eq!(merged.document.get("agentNotes"), Some(json!("other")));
        assert_eq!(merged.document.get("maxTokens"), Some(json!(64)));
        assert!(merged.document.chat("a").unwrap().raw.contains("\"4\""));
    }

    #[test]
    fn fields_of_one_conversation_come_together_when_they_differ() {
        let base = document(
            json!({ "v": 1, "sessions": [{ "id": "a", "title": "A", "x": { "p": 1, "q": 1 } }] }),
        );
        let mine = document(
            json!({ "v": 1, "sessions": [{ "id": "a", "title": "Mine", "x": { "p": 1, "q": 1 } }] }),
        );
        let theirs = document(
            json!({ "v": 1, "sessions": [{ "id": "a", "title": "A", "pinned": true, "x": { "p": 2, "q": 1 } }] }),
        );
        let merged = join(&base, &mine, &theirs).unwrap();
        assert!(!merged.both_kept);
        let fields = merged.document.chats[0].fields().unwrap();
        assert_eq!(
            Value::Object(fields),
            json!({ "id": "a", "title": "Mine", "pinned": true, "x": { "p": 2, "q": 1 } })
        );
    }

    #[test]
    fn both_versions_stay_when_both_wrote_in_one_conversation() {
        let base = document(
            json!({ "v": 1, "activeSessionId": "a", "sessions": [chat("a", "A", &["1"])] }),
        );
        let mut own = chat("a", "A", &["1", "mine"]);
        own["lastTurn"] = json!({ "state": "streaming", "providerRunId": "r" });
        let mine = document(json!({ "v": 1, "activeSessionId": "a", "sessions": [own] }));
        let theirs = document(
            json!({ "v": 1, "activeSessionId": "a", "sessions": [chat("a", "A", &["1", "theirs"])] }),
        );
        let merged = join(&base, &mine, &theirs).unwrap();
        assert!(merged.both_kept);
        let document = merged.document;
        assert_eq!(titles(&document), ["A", "A (recovered changes)"]);
        assert!(document.chats[0].raw.contains("theirs"));
        let copy = document.chats[1].fields().unwrap();
        assert!(document.chats[1].raw.contains("mine"));
        assert_eq!(copy["lastTurn"]["attachmentAllowed"], json!(false));
        assert_eq!(document.get("activeSessionId"), Some(copy["id"].clone()));
        // The next save meets the same state again and makes no third one.
        let again = join(&base, &mine, &document).unwrap().document;
        assert_eq!(again.chats.len(), 2, "{:?}", titles(&again));
    }

    #[test]
    fn a_shared_or_excluded_run_stays_out_of_the_recovered_copy() {
        let base = document(json!({"v": 1, "sessions": [chat("a", "A", &["1"])]}));
        for excluded in [false, true] {
            let mut own = chat("a", "A", &["1", "mine"]);
            let mut other = chat("a", "A", &["1", "theirs"]);
            own["lastTurn"] = json!({
                "state": "streaming", "actorCapsule": "assistant",
                "providerRunId": "r", "createRequestId": "q"
            });
            if excluded {
                own["lastTurn"]["attachmentAllowed"] = json!(false);
            } else {
                other["lastTurn"] = own["lastTurn"].clone();
            }
            let mine = document(json!({"v": 1, "sessions": [own]}));
            let theirs = document(json!({"v": 1, "sessions": [other]}));
            let merged = join(&base, &mine, &theirs).unwrap();
            let copy = merged.document.chats[1].fields().unwrap();
            assert_eq!(copy["lastTurn"]["attachmentAllowed"], json!(false));
        }
    }

    #[test]
    fn a_conversation_that_one_deleted_and_the_other_wrote_in_stays() {
        let base =
            document(json!({ "v": 1, "sessions": [chat("a", "A", &["1"]), chat("b", "B", &[])] }));
        let gone = document(json!({ "v": 1, "sessions": [chat("b", "B", &[])] }));
        let wrote = document(
            json!({ "v": 1, "sessions": [chat("a", "A", &["1", "2"]), chat("b", "B", &[])] }),
        );
        let theirs = join(&base, &gone, &wrote).unwrap().document;
        assert_eq!(titles(&theirs), ["B", "A"]);
        let mine = join(&base, &wrote, &gone).unwrap().document;
        assert_eq!(titles(&mine), ["B", "A (recovered changes)"]);
        // Nobody wrote in it: it goes.
        let both = join(&base, &gone, &base).unwrap().document;
        assert_eq!(titles(&both), ["B"]);
    }

    #[test]
    fn a_setting_that_both_changed_is_shown_to_the_person() {
        let base = document(json!({ "v": 1, "agentNotes": "n" }));
        let mine = document(json!({ "v": 1, "agentNotes": "mine" }));
        let theirs = document(json!({ "v": 1, "agentNotes": "theirs" }));
        let merged = join(&base, &mine, &theirs).unwrap();
        assert!(merged.both_kept);
        assert_eq!(merged.document.get("agentNotes"), Some(json!("mine")));
        assert_eq!(titles(&merged.document), ["Recovered changes: agentNotes"]);
        assert!(merged.document.chats[0].raw.contains("theirs"));
    }

    /// What is too long stands beside what is in use. The two are one text of
    /// the person, so one window's long text never hides the other's words.
    #[test]
    fn a_long_text_of_one_window_does_not_hide_the_words_of_the_other() {
        for key in LONG_WORDS {
            let long = too_long(key);
            let base = document(json!({ "v": 1, key: "before" }));
            let wrote = document(json!({ "v": 1, key: "before", &long: "the long one" }));
            let fits = document(json!({ "v": 1, key: "a newer one", "maxTokens": 64 }));
            for (mine, theirs) in [(&wrote, &fits), (&fits, &wrote)] {
                let merged = join(&base, mine, theirs).unwrap();
                assert!(merged.both_kept, "{key}: a person is told");
                let document = merged.document;
                // Models get what was saved last and fits, whoever saved it.
                let long = document.get(&long);
                assert_eq!(document.get(key), Some(json!("a newer one")));
                assert_eq!(long, written(mine, key).1);
                assert_eq!(document.get("maxTokens"), Some(json!(64)));
                assert_eq!(titles(&document), [format!("Recovered changes: {key}")]);
                for words in ["the long one", "a newer one"] {
                    assert!(document.chats[0].raw.contains(words), "{key}: {words}");
                }
                // The next look finds the same and makes no second copy.
                let again = join(theirs, &document, theirs).unwrap();
                assert!(!again.both_kept);
                assert!(again.document.equals(&document));
            }
            // Only one wrote: that one counts, also when it made the text shorter.
            let short = document(json!({ "v": 1, key: "short", &long: null }));
            for (before, after) in [(&base, &wrote), (&wrote, &short)] {
                for (mine, theirs) in [(before, after), (after, before)] {
                    let merged = join(before, mine, theirs).unwrap();
                    assert!(!merged.both_kept && merged.document.chats.is_empty());
                    assert_eq!(written(&merged.document, key), written(after, key));
                }
            }
            // Both wrote the same.
            assert!(!join(&base, &wrote, &wrote).unwrap().both_kept);
            // One window took the text away, and the other one wrote too much:
            // models do not get the old text again, whoever saves last.
            for reset in [json!({ "v": 1 }), json!({ "v": 1, key: null })] {
                let reset = document(reset);
                for (mine, theirs) in [(&wrote, &reset), (&reset, &wrote)] {
                    let merged = join(&base, mine, theirs).unwrap();
                    assert_eq!(written(&merged.document, key).0, None, "{key}");
                    assert!(merged.both_kept, "{key}: a person is told");
                    assert!(merged.document.chats[0].raw.contains("the long one"));
                }
            }
            // One saved new words first, and then wrote what is too long: both
            // of its texts stay, also when the long ones are the same.
            let twice = document(json!({ "v": 1, key: "saved since", &long: "the long one" }));
            for (mine, used) in [(&fits, "a newer one"), (&wrote, "saved since")] {
                let merged = join(&base, mine, &twice).unwrap();
                assert!(merged.both_kept, "{key}: a person is told");
                assert_eq!(merged.document.get(key), Some(json!(used)));
                assert_eq!(written(&merged.document, key).1, written(mine, key).1);
                for words in ["the long one", "saved since"] {
                    assert!(
                        merged.document.chats[0].raw.contains(words),
                        "{key}: {words}"
                    );
                }
            }
        }
    }
}
