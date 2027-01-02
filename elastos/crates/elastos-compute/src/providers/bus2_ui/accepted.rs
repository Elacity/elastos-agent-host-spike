//! Accepting a frame and cleaning what it holds.

use super::*;

pub(super) struct Caps {
    pub(super) blocks: usize,
    pub(super) spans: usize,
    pub(super) items: usize,
    pub(super) paragraphs: usize,
    pub(super) text: usize,
    pub(super) actions: HashSet<String>,
    pub(super) media: bool,
}

pub(super) fn take(used: &mut usize, add: usize, max: usize) -> bool {
    match used.checked_add(add) {
        Some(next) if next <= max => {
            *used = next;
            true
        }
        _ => false,
    }
}

pub(super) fn take_text(text: &str, caps: &mut Caps) -> bool {
    elastos_frame_rules::control_refusal(text).is_none()
        && text.len() <= MAX_TEXT_BYTES
        && take(&mut caps.text, text.len(), MAX_DOCUMENT_BYTES)
}

/// The validated wire frame, including the revision needed for a later press.
#[derive(Debug, PartialEq, Eq)]
pub struct AcceptedFrame {
    pub revision: u64,
    pub nodes: Vec<Value>,
}

/// A Home answer. One bad node, or a count past the document caps, refuses the
/// whole answer. Grant ids are not a field.
pub fn accept_frame(bytes: &[u8], max: usize) -> Option<AcceptedFrame> {
    if bytes.len() > max {
        return None;
    }
    let value = serde_json::from_slice::<Value>(bytes).ok()?;
    let object = value.as_object()?;
    if object.len() != 2 {
        return None;
    }
    let revision = object.get("revision")?.as_u64()?;
    let nodes = object.get("nodes")?.as_array()?;
    let mut caps = Caps {
        blocks: 0,
        spans: 0,
        items: 0,
        paragraphs: 0,
        text: 0,
        actions: HashSet::new(),
        media: false,
    };
    let mut out = Vec::new();
    for node in nodes {
        out.push(clean_block(node, 1, &mut caps)?);
    }
    Some(AcceptedFrame {
        revision,
        nodes: out,
    })
}

pub(super) fn clean_block(value: &Value, depth: usize, caps: &mut Caps) -> Option<Value> {
    if depth > MAX_DEPTH || !take(&mut caps.blocks, 1, MAX_BLOCKS) {
        return None;
    }
    let object = value.as_object()?;
    let kind = object.get("kind")?.as_str()?;
    match kind {
        "heading" if object.len() == 3 => {
            let level = object.get("level")?.as_u64()?;
            if !(1..=6).contains(&level) {
                return None;
            }
            Some(json!({
                "kind": "heading",
                "level": level,
                "spans": clean_spans(object.get("spans")?, caps)?,
            }))
        }
        "paragraph" if object.len() == 2 => Some(json!({
            "kind": "paragraph",
            "spans": clean_spans(object.get("spans")?, caps)?,
        })),
        "code" if object.len() == 2 => {
            let text = object.get("text")?.as_str()?;
            take_text(text, caps).then_some(json!({ "kind": "code", "text": text }))
        }
        "quote" if object.len() == 2 => {
            let paragraphs = object.get("paragraphs")?.as_array()?;
            let mut clean = Vec::new();
            for paragraph in paragraphs {
                if !take(&mut caps.paragraphs, 1, MAX_QUOTE_PARAGRAPHS) {
                    return None;
                }
                clean.push(clean_spans(paragraph, caps)?);
            }
            Some(json!({ "kind": "quote", "paragraphs": clean }))
        }
        "list" if object.len() == 3 => {
            if !object.get("ordered")?.is_boolean() {
                return None;
            }
            let items = object.get("items")?.as_array()?;
            let mut clean = Vec::new();
            for item in items {
                clean.push(clean_item(item, depth, caps)?);
            }
            Some(json!({
                "kind": "list",
                "ordered": object.get("ordered")?.as_bool()?,
                "items": clean,
            }))
        }
        "button" | "composer" | "modal-confirm" | "toggle" | "select" | "file-picker-intent" => {
            let (action, disabled) = clean_action(value, caps)?;
            let mut clean = json!({ "kind": kind, "action": action, "disabled": disabled,
                "spans": clean_spans(object.get("spans")?, caps)? });
            match kind {
                "modal-confirm" if object.len() == 5 => {
                    clean["prompt"] = json!(clean_spans(object.get("prompt")?, caps)?);
                }
                "toggle" if object.len() == 5 => {
                    clean["checked"] = json!(object.get("checked")?.as_bool()?);
                }
                "select" if object.len() == 6 => {
                    let options = object.get("options")?.as_array()?;
                    let selected = object.get("selected")?.as_str()?;
                    if options.len() > MAX_OPTIONS {
                        return None;
                    }
                    let ids = options
                        .iter()
                        .map(Value::as_str)
                        .collect::<Option<Vec<_>>>()?;
                    if !valid_options(ids.iter(), selected)
                        || !ids.iter().all(|id| take_text(id, caps))
                        || !take_text(selected, caps)
                    {
                        return None;
                    }
                    clean["options"] = json!(ids);
                    clean["selected"] = json!(selected);
                }
                "button" | "composer" | "file-picker-intent" if object.len() == 4 => {}
                _ => return None,
            }
            Some(clean)
        }
        "tabs" if object.len() == 2 => {
            let tabs = object.get("tabs")?.as_array()?;
            if tabs.is_empty() || !take(&mut caps.items, tabs.len(), MAX_ITEMS) {
                return None;
            }
            let mut clean = Vec::new();
            for tab in tabs {
                let mut value = json!({ "spans": clean_spans(tab.get("spans")?, caps)?,
                    "content": clean_spans(tab.get("content")?, caps)? });
                match tab.as_object()?.len() {
                    2 => {}
                    4 => {
                        let (action, disabled) = clean_action(tab, caps)?;
                        value["action"] = json!(action);
                        value["disabled"] = json!(disabled);
                    }
                    _ => return None,
                }
                clean.push(value);
            }
            Some(json!({ "kind": "tabs", "tabs": clean }))
        }
        "table" if depth == 1 && object.len() == 3 => {
            let headers = object.get("headers")?.as_array()?;
            let rows = object.get("rows")?.as_array()?;
            table_size(headers.len(), rows.len()).ok()?;
            for cells in std::iter::once(Some(headers)).chain(rows.iter().map(Value::as_array)) {
                let cells = cells?;
                (cells.len() == headers.len()).then_some(())?;
                for cell in cells {
                    take_text(cell.as_str()?, caps).then_some(())?;
                }
            }
            Some(value.clone())
        }
        "card" if depth == 1 && object.len() == 3 => {
            let title = object.get("title")?.as_str()?;
            let body = object.get("body")?.as_str()?;
            (take_text(title, caps) && take_text(body, caps)).then(|| value.clone())
        }
        "status_badge" if depth == 1 && object.len() == 3 => {
            let label = object.get("label")?.as_str()?;
            let state = object.get("state")?.as_str()?;
            let named = !label.is_empty() && !state.is_empty();
            (named && take_text(label, caps) && take_text(state, caps)).then(|| value.clone())
        }
        "rule" if object.len() == 1 => Some(json!({ "kind": "rule" })),
        "media-surface" if depth == 1 && object.len() == 5 => {
            if std::mem::replace(&mut caps.media, true) {
                return None;
            }
            let alt = object.get("alt")?.as_str()?;
            if !take_text(alt, caps) {
                return None;
            }
            match (
                object.get("mime")?,
                object.get("bytes")?,
                object.get("size")?,
            ) {
                (Value::Null, Value::Null, Value::Null) => {}
                (Value::String(mime), Value::String(encoded), size) => {
                    if encoded.len() > MAX_MEDIA_BYTES / 3 * 4 {
                        return None;
                    }
                    let bytes = decode_b64(encoded)?;
                    let (width, height) = elastos_frame_rules::picture_size(&bytes)?;
                    if media_type(&bytes)? != mime
                        || !elastos_frame_rules::picture_measures_ok(&bytes)
                        || *size != json!([width, height])
                    {
                        return None;
                    }
                }
                _ => return None,
            }
            Some(value.clone())
        }
        "image" if object.len() == 4 => {
            if !object.get("empty")?.is_boolean() {
                return None;
            }
            let resource = object.get("resource")?.as_str()?;
            let alt = object.get("alt")?.as_str()?;
            if !take_text(resource, caps) || !take_text(alt, caps) {
                return None;
            }
            Some(json!({
                "kind": "image",
                "resource": resource,
                "alt": alt,
                "empty": object.get("empty")?.as_bool()?,
            }))
        }
        _ => None,
    }
}

pub(super) fn clean_action<'a>(value: &'a Value, caps: &mut Caps) -> Option<(&'a str, bool)> {
    let action = value.get("action")?.as_str()?;
    let disabled = value.get("disabled")?.as_bool()?;
    (elastos_frame_rules::action_refusal(action).is_none()
        && caps.actions.insert(action.to_owned())
        && caps.actions.len() <= MAX_BUTTONS
        && take_text(action, caps))
    .then_some((action, disabled))
}

pub(super) fn clean_spans(value: &Value, caps: &mut Caps) -> Option<Vec<Value>> {
    let spans = value.as_array()?;
    let mut out = Vec::new();
    for span in spans {
        let object = span.as_object()?;
        if object.len() != 2 || !take(&mut caps.spans, 1, MAX_SPANS) {
            return None;
        }
        let style = object.get("style")?.as_str()?;
        if !matches!(style, "plain" | "strong" | "emphasis" | "code") {
            return None;
        }
        let text = object.get("text")?.as_str()?;
        if !take_text(text, caps) {
            return None;
        }
        out.push(json!({ "style": style, "text": text }));
    }
    Some(out)
}

pub(super) fn clean_item(value: &Value, depth: usize, caps: &mut Caps) -> Option<Value> {
    if !take(&mut caps.items, 1, MAX_ITEMS) {
        return None;
    }
    let object = value.as_object()?;
    if object.len() != 1 {
        return None;
    }
    if let Some(spans) = object.get("spans") {
        return Some(json!({ "spans": clean_spans(spans, caps)? }));
    }
    // `present_blocks` refuses a list item's blocks at the depth cap even
    // when the list is empty, so the cleaned route refuses them too.
    if depth == MAX_DEPTH {
        return None;
    }
    let blocks = object.get("blocks")?.as_array()?;
    let mut nested = Vec::new();
    for block in blocks {
        nested.push(clean_block(block, depth + 1, caps)?);
    }
    Some(json!({ "blocks": nested }))
}
