//! Check first-party input readers and success replies without starting an app.
use serde_json::{json, Value};

fn sample(shape: &Value, full: bool) -> Value {
    if let Some(value) = shape["examples"].as_array().and_then(|a| a.first()) {
        return value.clone();
    }
    if let Some(value) = shape["enum"].as_array().and_then(|a| a.first()) {
        return value.clone();
    }
    let kind = shape["type"].as_str().or_else(|| shape["type"][0].as_str());
    match kind {
        Some("string") => json!("example"),
        Some("integer") => json!(shape["minimum"].as_u64().unwrap_or(1)),
        Some("boolean") => json!(true),
        Some("array") if full => json!([sample(&shape["items"], true)]),
        Some("array") => json!([]),
        Some("object") => {
            let mut input = json!({});
            if let Some(fields) = shape["properties"].as_object() {
                for (key, field) in fields {
                    if full || required(shape, key) {
                        // Nested records such as a catalog announcement have optional
                        // variants. Build their required fields without inventing them.
                        input[key] = sample(field, full && field["type"] != "object");
                    }
                }
            }
            input
        }
        _ => panic!("missing input type or example: {shape}"),
    }
}

fn required(shape: &Value, field: &str) -> bool {
    shape["required"]
        .as_array()
        .is_some_and(|keys| keys.iter().any(|key| key == field))
}

pub(crate) fn descriptor(app: &str, method: &str) -> Value {
    // The native providers run this same check in their own test crates.
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let capsules = if dir.ends_with("elastos-server") {
        dir.join("../../../capsules")
    } else {
        dir.join("..")
    };
    let path = capsules.join(app).join("capsule.json");
    let manifest: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    let mut record = manifest["interfaces"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|i| i["methods"].as_array().unwrap())
        .find(|m| m["id"] == method)
        .unwrap()
        .clone();

    // Test inputs only. Older manifests already sign their method fields.
    static EXAMPLES: std::sync::LazyLock<Value> = std::sync::LazyLock::new(|| {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let root = if dir.ends_with("elastos-server") {
            dir.join("../../..")
        } else {
            dir.join("../..")
        };
        let path = root.join("docs/legacy-capsule-methods.json");
        serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
    });
    if let Some(example) = EXAMPLES.get(format!("{app}/{method}")) {
        record["description"] = example["description"].clone();
        for field in ["input_schema", "output_schema"] {
            let Some(fields) = example.get(field) else {
                continue;
            };
            for (name, value) in fields.as_object().unwrap() {
                assert!(record[field].get(name).is_none(), "{app}/{method} {name}");
                record[field][name] = value.clone();
            }
        }
    }
    record
}

pub(crate) fn check(app: &str, method: &str, reads: impl Fn(Value) -> bool) {
    let input = &descriptor(app, method)["input_schema"];
    let shapes = input["oneOf"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_else(|| std::slice::from_ref(input));
    for shape in shapes {
        let name = format!("{app}/{method}");
        if shape["minProperties"] == 1 && shape["maxProperties"] == 1 {
            assert!(!reads(json!({})), "{name} accepted an empty change");
            assert!(
                !reads(sample(shape, true)),
                "{name} accepted several changes"
            );
            for (key, field) in shape["properties"].as_object().unwrap() {
                let mut change = json!({(key): sample(field, true)});
                assert!(reads(change.clone()), "{name} rejected {key}");
                assert!(!reads(json!({(key): {}})), "{name} accepted invalid {key}");
                if shape["additionalProperties"] == false {
                    change["unknown_field"] = json!(true);
                    assert!(!reads(change), "{name} accepted an extra field with {key}");
                }
            }
            continue;
        }
        let full = sample(shape, true);
        assert!(reads(full.clone()), "{name} rejected {full}");
        let short = sample(shape, false);
        assert!(reads(short.clone()), "{name} rejected {short}");
        if let Some(fields) = full.as_object() {
            for (field, value) in fields {
                let mut missing = full.clone();
                missing.as_object_mut().unwrap().remove(field);
                assert_eq!(
                    reads(missing),
                    !required(shape, field),
                    "{name} required {field}"
                );
                let mut wrong = full.clone();
                wrong[field] = if value.is_object() {
                    json!(false)
                } else {
                    json!({})
                };
                assert!(!reads(wrong.clone()), "{name} accepted {wrong}");
            }
            if shape["additionalProperties"] == false {
                let mut extra = full.clone();
                extra["unknown_field"] = json!(true);
                assert!(!reads(extra), "{name} accepted an extra field");
            }
        } else {
            assert!(
                !reads(json!("unknown_choice")),
                "{name} accepted an unknown choice"
            );
        }
    }
}

// The subset of JSON Schema used by the covered success replies.
fn matches_output(shape: &Value, reply: &Value) -> bool {
    if let Some(choices) = shape["oneOf"].as_array() {
        return choices.iter().filter(|s| matches_output(s, reply)).count() == 1;
    }
    let kind = match reply {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::String(_) => "string",
        Value::Number(n) if n.is_i64() || n.is_u64() => "integer",
        Value::Number(_) => "number",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    };
    let types = &shape["type"];
    if types != kind
        && !types
            .as_array()
            .is_some_and(|a| a.iter().any(|t| t == kind))
    {
        return false;
    }
    if shape["enum"]
        .as_array()
        .is_some_and(|choices| !choices.contains(reply))
    {
        return false;
    }
    if reply.is_number()
        && shape["minimum"]
            .as_u64()
            .is_some_and(|min| reply.as_u64().is_none_or(|n| n < min))
    {
        return false;
    }
    if let Some(items) = reply.as_array() {
        return items.iter().all(|v| matches_output(&shape["items"], v));
    }
    if let Some(fields) = reply.as_object() {
        if shape["required"].as_array().is_some_and(|keys| {
            keys.iter()
                .any(|k| !fields.contains_key(k.as_str().unwrap()))
        }) {
            return false;
        }
        return fields
            .iter()
            .all(|(key, value)| match shape["properties"].get(key) {
                // The model contract permits any JSON value for event data.
                Some(field) if key == "data" && field == &json!({}) => true,
                Some(field) => matches_output(field, value),
                None => shape["additionalProperties"] != false,
            });
    }
    true
}

pub(crate) fn check_output(key: &str, replies: &[Value]) {
    let (app, method) = key.rsplit_once('/').unwrap();
    let output = &descriptor(app, method)["output_schema"];
    assert!(!replies.is_empty(), "{key} needs a reply");
    for reply in replies {
        assert!(matches_output(output, reply), "{key} rejected {reply}");
    }
}

#[test]
fn method_examples_replies() {
    #[derive(serde::Deserialize)]
    struct Group {
        methods: Vec<String>,
        replies: Vec<Value>,
    }
    let groups: Vec<Group> = serde_json::from_str(include_str!("method_replies.json")).unwrap();
    for group in groups {
        for key in group.methods {
            check_output(&key, &group.replies);
        }
    }
}

#[test]
fn method_examples_nullable_count() {
    let shape = json!({"type": ["integer", "null"], "minimum": 0});
    for valid in [Value::Null, json!(0), json!(18)] {
        assert!(matches_output(&shape, &valid));
    }
    for invalid in [json!(-1), json!(1.25), json!("0")] {
        assert!(!matches_output(&shape, &invalid));
    }
    assert!(!matches_output(
        &json!({"type":"integer","minimum":0}),
        &Value::Null
    ));
}
