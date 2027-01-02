//! What a service, an app or a WebSpace says it can do, in one signed form.
//!
//! The form is the one of every manifest: `interfaces` in `capsule.json`, with
//! methods, their inputs and their results. It lies in the signed bundle, so
//! its maker answers for it. A program or an agent reads it at the moment it
//! wants to use the thing, and needs no word of it when it is made.
//!
//! Home holds the maker to it. Each operation of a service stands in the form
//! exactly once, a question that does not fit never reaches the service, and an
//! answer that does not fit never reaches the app.
//!
//! An input or a result is described by a small part of JSON Schema. Any other
//! word is refused, so nobody relies on a rule that Home does not keep.

use std::collections::BTreeMap;

use elastos_common::{
    AffordanceApprovalMode, AffordanceAuditMode, AffordanceRisk, CapsuleAffordanceDescriptor,
    CapsuleInterfaceDescriptor,
};
use elastos_runtime::capability::Action;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

/// The one operation that Home answers itself, for every service.
pub(crate) const DESCRIBE: &str = "describe";
const MOST_DEEP: usize = 6;
const MOST_FIELDS: usize = 32;
const MOST_CHOICES: usize = 64;
const MOST_WORDS: usize = 300;

/// One thing that somebody can have done, in its maker's words.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Method {
    pub about: String,
    /// The shape of the question and of the answer's data. Both are objects.
    pub takes: Value,
    pub gives: Value,
}

pub(crate) type Methods = BTreeMap<String, Method>;

/// One line that a person can read.
fn words(what: &str, text: &str) -> Result<(), String> {
    elastos_webspace::check_words(what, text, MOST_WORDS)
}

/// Whether Home can hold somebody to this description of an object.
pub(crate) fn check_shape(what: &str, shape: &Value) -> Result<(), String> {
    match shape["type"] == "object" {
        true => check(what, shape, 0),
        false => Err(format!("{what} is not described as an object")),
    }
}

fn check(what: &str, shape: &Value, depth: usize) -> Result<(), String> {
    let fields = shape.as_object();
    let fields = fields.ok_or_else(|| format!("{what} is not described by an object"))?;
    if depth > MOST_DEEP {
        return Err(format!("{what} lies too deep"));
    }
    let kind = shape["type"].as_str().unwrap_or_default();
    let known: &[&str] = match kind {
        "object" => &["properties", "required", "additionalProperties"],
        "array" => &["items", "maxItems"],
        "string" => &["enum", "maxLength", "contentEncoding", "contentMediaType"],
        "integer" | "number" => &["minimum", "maximum"],
        "boolean" => &[],
        _ => return Err(format!("{what} has none of the types that Home knows")),
    };
    let odd = fields.keys().find(|key| {
        let key = key.as_str();
        !matches!(key, "type" | "description") && !known.contains(&key)
    });
    if let Some(odd) = odd {
        return Err(format!("{what} uses {odd:?}, which Home does not check"));
    }
    if let Some(about) = fields.get("description") {
        words(
            &format!("{what}: its description"),
            about.as_str().unwrap_or_default(),
        )?;
    }
    let count = |name: &str| match fields.get(name) {
        None => Ok(()),
        Some(count) if count.is_u64() => Ok(()),
        Some(_) => Err(format!("{what}: {name} is no whole number")),
    };
    match kind {
        "object" => {
            let none = Map::new();
            let properties = match fields.get("properties") {
                None => &none,
                Some(properties) => (properties.as_object())
                    .ok_or_else(|| format!("{what}: properties is no object"))?,
            };
            if properties.len() > MOST_FIELDS {
                return Err(format!("{what} has more than {MOST_FIELDS} fields"));
            }
            for (name, shape) in properties {
                if name == "op" || name.starts_with("_runtime") {
                    return Err(format!("{what}: only Home writes the field {name}"));
                }
                words("the name of a field", name)?;
                check(&format!("{what}, field {name}"), shape, depth + 1)?;
            }
            // What is not described is not taken, whether the maker says so or not.
            if !matches!(
                fields.get("additionalProperties"),
                None | Some(Value::Bool(false))
            ) {
                return Err(format!("{what} takes fields that it does not describe"));
            }
            let required = match fields.get("required") {
                None => &[][..],
                Some(required) => {
                    (required.as_array()).ok_or_else(|| format!("{what}: required is no list"))?
                }
            };
            let known = |name: &Value| name.as_str().is_some_and(|it| properties.contains_key(it));
            match required.iter().all(known) {
                true => Ok(()),
                false => Err(format!("{what} needs a field that it does not describe")),
            }
        }
        "array" => {
            count("maxItems")?;
            let items = fields.get("items");
            let items = items.ok_or_else(|| format!("{what} does not say what is in the list"))?;
            check(&format!("an entry of {what}"), items, depth + 1)
        }
        "string" => {
            count("maxLength")?;
            let Some(choices) = fields.get("enum") else {
                return Ok(());
            };
            let choices = choices
                .as_array()
                .filter(|all| (1..=MOST_CHOICES).contains(&all.len()));
            let choices = choices.ok_or_else(|| format!("{what}: enum is no short list"))?;
            for choice in choices {
                words(
                    &format!("a choice of {what}"),
                    choice.as_str().unwrap_or_default(),
                )?;
            }
            Ok(())
        }
        "integer" | "number" => {
            let bound = |name: &str| fields.get(name).is_none_or(Value::is_number);
            match bound("minimum") && bound("maximum") {
                true => Ok(()),
                false => Err(format!("{what} has a bound that is no number")),
            }
        }
        _ => Ok(()),
    }
}

/// Whether `value` is what a checked `shape` describes. The words name the
/// place, and never what stands there.
pub(crate) fn fits(what: &str, shape: &Value, value: &Value) -> Result<(), String> {
    let not = |kind: &str| Err(format!("{what} is not {kind}"));
    match shape["type"].as_str().unwrap_or_default() {
        "object" => {
            let Some(fields) = value.as_object() else {
                return not("an object");
            };
            let required = shape["required"].as_array().into_iter().flatten();
            for name in required.filter_map(Value::as_str) {
                if !fields.contains_key(name) {
                    return Err(format!("{what} has no {name}"));
                }
            }
            for (name, value) in fields {
                let Some(shape) = shape["properties"].get(name) else {
                    let name = elastos_webspace::clean_words(name, 40);
                    return Err(format!("{what} has a field that is not described: {name}"));
                };
                fits(name, shape, value)?;
            }
            Ok(())
        }
        "array" => {
            let Some(items) = value.as_array() else {
                return not("a list");
            };
            if shape["maxItems"]
                .as_u64()
                .is_some_and(|most| items.len() as u64 > most)
            {
                return Err(format!("{what} is too long"));
            }
            let mut items = items.iter();
            items.try_for_each(|item| fits(&format!("an entry of {what}"), &shape["items"], item))
        }
        "string" => {
            let Some(text) = value.as_str() else {
                return not("a text");
            };
            let length = text.chars().count() as u64;
            if shape["maxLength"]
                .as_u64()
                .is_some_and(|most| length > most)
            {
                return Err(format!("{what} is too long"));
            }
            match shape["enum"].as_array() {
                Some(choices) if !choices.contains(value) => not("one of its choices"),
                _ => Ok(()),
            }
        }
        kind @ ("integer" | "number") => {
            let Some(number) = value.as_f64().filter(|_| value.is_number()) else {
                return not("a number");
            };
            if kind == "integer" && number.fract() != 0.0 {
                return not("a whole number");
            }
            let low = shape["minimum"]
                .as_f64()
                .is_some_and(|least| number < least);
            let high = shape["maximum"].as_f64().is_some_and(|most| number > most);
            match low || high {
                true => Err(format!("{what} is outside of its bounds")),
                false => Ok(()),
            }
        }
        "boolean" if value.is_boolean() => Ok(()),
        "boolean" => not("yes or no"),
        _ => Err(format!("{what} is not described")),
    }
}

fn risk(action: Action) -> AffordanceRisk {
    match action {
        Action::Read => AffordanceRisk::Read,
        Action::Write | Action::Delete => AffordanceRisk::Write,
        _ => AffordanceRisk::Actuator,
    }
}

/// The form of a service, as its manifest carries it.
pub(crate) fn descriptor(
    (service, word, version): (&str, &str, &str),
    about: Option<&str>,
    operations: &BTreeMap<String, Action>,
    methods: &Methods,
) -> CapsuleInterfaceDescriptor {
    let one = |(name, method): (&String, &Method)| CapsuleAffordanceDescriptor {
        id: name.clone(),
        description: Some(method.about.clone()),
        risk: risk(operations.get(name).copied().unwrap_or(Action::Execute)),
        approval: AffordanceApprovalMode::User,
        audit: AffordanceAuditMode::Event,
        resource: Some(format!("localhost://{service}/{name}")),
        operation: Some(name.clone()),
        input_schema: Some(method.takes.clone()),
        output_schema: Some(method.gives.clone()),
    };
    CapsuleInterfaceDescriptor {
        id: word.to_owned(),
        version: version.to_owned(),
        description: about.map(str::to_owned),
        methods: methods.iter().map(one).collect(),
    }
}

/// What the manifest of a service says of its operations. One from before says
/// nothing, and that is an empty answer. One that says something says all of it.
pub(crate) fn of_service(
    named: (&str, &str, &str),
    about: Option<&str>,
    operations: &BTreeMap<String, Action>,
    interfaces: &[CapsuleInterfaceDescriptor],
) -> Result<Methods, String> {
    let said = match interfaces {
        [] => return Ok(Methods::new()),
        [said] => said,
        _ => return Err("a service has one interface".into()),
    };
    let mut methods = Methods::new();
    for method in &said.methods {
        let name = &method.id;
        if !operations.contains_key(name) {
            return Err(format!("it describes {name:?}, which it does not offer"));
        }
        let shape = |shape: &Option<Value>, side| -> Result<Value, String> {
            let what = format!("the {side} of {name}");
            let shape = shape
                .clone()
                .ok_or_else(|| format!("{what} is not described"))?;
            check_shape(&what, &shape)?;
            Ok(shape)
        };
        let about = method.description.clone().unwrap_or_default();
        words(&format!("the description of {name}"), &about)?;
        let described = Method {
            about,
            takes: shape(&method.input_schema, "question")?,
            gives: shape(&method.output_schema, "answer")?,
        };
        methods.insert(name.clone(), described);
    }
    if let Some(silent) = operations.keys().find(|name| !methods.contains_key(*name)) {
        return Err(format!("it does not describe its operation {silent:?}"));
    }
    // Address, risk and all the rest are Home's to say, so a form that says
    // another thing about them is another form.
    match *said == descriptor(named, about, operations, &methods) {
        true => Ok(methods),
        false => Err("its interface says something else than its operations".into()),
    }
}

/// The same for an AI's helper: tools in the form of the Model Context Protocol.
pub(crate) fn tools(interface: &CapsuleInterfaceDescriptor) -> Vec<Value> {
    let one = |method: &CapsuleAffordanceDescriptor| {
        let looks = method.risk == AffordanceRisk::Read;
        json!({
            "name": format!("{}_{}", interface.id, method.id),
            "title": method.id.replace('_', " "),
            "description": method.description,
            "inputSchema": method.input_schema,
            "outputSchema": method.output_schema,
            "annotations": {"readOnlyHint": looks, "destructiveHint": !looks},
            "_meta": {"resource": method.resource, "operation": method.operation},
        })
    };
    interface.methods.iter().map(one).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(more: Value) -> Value {
        let mut shape = json!({"type": "string", "description": "A text."});
        let fields = more.as_object().unwrap().clone();
        shape.as_object_mut().unwrap().extend(fields);
        shape
    }

    #[test]
    fn a_shape_says_only_what_home_can_check() {
        let good = json!({
            "type": "object", "required": ["text"], "additionalProperties": false,
            "properties": {
                "text": text(json!({"maxLength": 5})),
                "how": text(json!({"enum": ["loud", "quiet"]})),
                "times": {"type": "integer", "minimum": 1, "maximum": 3},
                "names": {"type": "array", "maxItems": 2, "items": {"type": "string"}},
                "now": {"type": "boolean"},
            },
        });
        check_shape("it", &good).unwrap();
        for fine in [
            json!({"text": "a"}),
            json!({"text": "\u{e4}\u{e4}\u{e4}\u{e4}\u{e4}", "how": "loud", "times": 3, "now": true}),
            json!({"text": "", "times": 2.0, "names": ["a", "b"]}),
        ] {
            assert_eq!(fits("it", &good, &fine), Ok(()), "{fine}");
        }
        for (wrong, why) in [
            (json!([]), "not an object"),
            (json!({}), "has no text"),
            (json!({"text": 1}), "not a text"),
            (json!({"text": null}), "not a text"),
            (json!({"text": "123456"}), "too long"),
            (json!({"text": "a", "how": "low"}), "one of its choices"),
            (json!({"text": "a", "times": 4}), "bounds"),
            (json!({"text": "a", "times": 1.5}), "whole number"),
            (json!({"text": "a", "times": "2"}), "not a number"),
            (json!({"text": "a", "names": ["a", "b", "c"]}), "too long"),
            (json!({"text": "a", "names": ["a", 2]}), "an entry of names"),
            (json!({"text": "a", "now": 0}), "yes or no"),
            (json!({"text": "a", "more": 1}), "not described: more"),
        ] {
            let said = fits("it", &good, &wrong).unwrap_err();
            assert!(said.contains(why), "{wrong}: {said}");
        }

        let object = |fields: Value| json!({"type": "object", "properties": fields});
        for (shape, why) in [
            (json!(true), "as an object"),
            (json!({"type": "string"}), "as an object"),
            (json!({"type": "object", "oneOf": []}), "oneOf"),
            (
                json!({"type": "object", "additionalProperties": true}),
                "does not describe",
            ),
            (
                json!({"type": "object", "required": ["a"]}),
                "does not describe",
            ),
            (object(json!({"a": {}})), "none of the types"),
            (
                object(json!({"a": {"type": "string", "pattern": "x"}})),
                "pattern",
            ),
            (object(json!({"a": {"type": "array"}})), "in the list"),
            (
                object(json!({"a": {"type": "integer", "minimum": "1"}})),
                "no number",
            ),
            (
                object(json!({"a": text(json!({"enum": []}))})),
                "no short list",
            ),
            (
                object(json!({"a": {"type": "string", "description": "a\u{202e}b"}})),
                "cannot be seen",
            ),
            (
                object(json!({"op": {"type": "string"}})),
                "only Home writes",
            ),
        ] {
            let said = check_shape("it", &shape).unwrap_err();
            assert!(said.contains(why), "{shape}: {said}");
        }
        let mut deep = json!({"type": "string"});
        for _ in 0..8 {
            deep = json!({"type": "array", "items": deep});
        }
        assert!(check_shape("it", &object(json!({"a": deep}))).is_err());
    }

    #[test]
    fn a_service_describes_what_it_offers_and_nothing_else() {
        let operations = BTreeMap::from([
            ("recall".to_string(), Action::Read),
            ("remember".to_string(), Action::Write),
        ]);
        let method = || Method {
            about: "Does it.".into(),
            takes: json!({"type": "object"}),
            gives: json!({"type": "object"}),
        };
        let methods = Methods::from([("recall".into(), method()), ("remember".into(), method())]);
        let named = ("x-1-notes", "notes", "1.0.0");
        let read = |said: &[CapsuleInterfaceDescriptor]| of_service(named, None, &operations, said);
        let good = descriptor(named, None, &operations, &methods);
        assert_eq!(read(std::slice::from_ref(&good)), Ok(methods));
        assert_eq!(read(&[]), Ok(Methods::new()));
        let why = |change: &dyn Fn(&mut CapsuleInterfaceDescriptor)| {
            let mut said = good.clone();
            change(&mut said);
            read(&[said]).unwrap_err()
        };
        assert!(read(&[good.clone(), good.clone()]).is_err());
        assert!(why(&|it| drop(it.methods.pop())).contains("does not describe"));
        assert!(why(&|it| it.methods[0].id = "erase".into()).contains("does not offer"));
        assert!(why(&|it| it.methods[0].input_schema = None).contains("not described"));
        assert!(why(&|it| it.methods[0].description = None).contains("description"));
        // A write that calls itself a look, and an address of somebody else.
        for change in [
            &(|it: &mut CapsuleInterfaceDescriptor| it.methods[1].risk = AffordanceRisk::Read)
                as &dyn Fn(&mut CapsuleInterfaceDescriptor),
            &|it| it.methods[0].resource = Some("localhost://x-2-notes/recall".into()),
            &|it| it.version = "2.0.0".into(),
        ] {
            assert!(why(change).contains("something else"));
        }
        let tools = tools(&good);
        assert_eq!(tools[0]["name"], "notes_recall");
        assert_eq!(tools[0]["annotations"]["readOnlyHint"], true);
        assert_eq!(tools[1]["annotations"]["readOnlyHint"], false);
        assert_eq!(
            tools[1]["_meta"]["resource"],
            "localhost://x-1-notes/remember"
        );
    }
}
