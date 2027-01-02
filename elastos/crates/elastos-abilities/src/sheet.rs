//! What a part says about itself, in the form that Home keeps, compares and
//! shows. The fingerprint of an ability covers its name, its version and every
//! word of it, so two parts with one fingerprint can take each other's place.

use std::collections::BTreeSet;

use base64::{engine::general_purpose::STANDARD, Engine as _};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value as Json};
use sha2::{Digest, Sha256};

pub const MAX_ABILITIES: usize = 8;
pub const MAX_ACTIONS: usize = 16;
pub const MAX_FIELDS: usize = 16;
const MAX_CHOICES: usize = 32;
const MAX_NAME: usize = 40;
const MAX_WORDS: usize = 300;
/// The most one text value may hold.
const MAX_TEXT: usize = 64 * 1024;
/// The most bytes one call may take, and the most it may give.
pub const MAX_CARRIED: usize = 2 * 1024 * 1024;
/// Whole numbers that every reader of JSON keeps exactly.
const MAX_WHOLE: i64 = (1 << 53) - 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    Truth,
    Whole,
    Decimal,
    Text,
    Picture,
    Data,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Field {
    pub name: String,
    pub about: String,
    pub kind: Kind,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub optional: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub least: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub most: Option<f64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub choices: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Effect {
    Looks,
    Changes,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Action {
    pub name: String,
    pub about: String,
    pub effect: Effect,
    pub takes: Vec<Field>,
    pub gives: Vec<Field>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Ability {
    pub name: String,
    pub version: u32,
    pub about: String,
    pub actions: Vec<Action>,
}

/// Where the maker says that the results come from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Source {
    MadeUp,
    ThisComputer,
    OtherParts,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Portrait {
    pub name: String,
    pub about: String,
    pub source: Source,
    pub abilities: Vec<Ability>,
}

/// On the way to and from the closed process. Everywhere else a value goes as
/// [`to_json`] writes it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Value {
    Truth(bool),
    Whole(i64),
    Decimal(f64),
    Text(String),
    Picture(#[serde(with = "carried")] Vec<u8>),
    Data(#[serde(with = "carried")] Vec<u8>),
}

/// Bytes in JSON.
pub(crate) mod carried {
    use super::*;

    pub fn serialize<S: serde::Serializer>(bytes: &[u8], to: S) -> Result<S::Ok, S::Error> {
        to.serialize_str(&STANDARD.encode(bytes))
    }

    pub fn deserialize<'de, D: serde::Deserializer<'de>>(from: D) -> Result<Vec<u8>, D::Error> {
        let text = String::deserialize(from)?;
        STANDARD.decode(text).map_err(serde::de::Error::custom)
    }

    pub mod maybe {
        use super::*;

        pub fn serialize<S: serde::Serializer>(
            bytes: &Option<Vec<u8>>,
            to: S,
        ) -> Result<S::Ok, S::Error> {
            bytes
                .as_ref()
                .map(|bytes| STANDARD.encode(bytes))
                .serialize(to)
        }

        pub fn deserialize<'de, D: serde::Deserializer<'de>>(
            from: D,
        ) -> Result<Option<Vec<u8>>, D::Error> {
            let text = Option::<String>::deserialize(from)?;
            let read = text.map(|text| STANDARD.decode(text)).transpose();
            read.map_err(serde::de::Error::custom)
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    pub name: String,
    pub value: Value,
}

fn check_name(what: &str, name: &str) -> Result<(), String> {
    let plain = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-';
    if name.len() <= MAX_NAME
        && name.starts_with(|c: char| c.is_ascii_lowercase())
        && !name.ends_with('-')
        && name.chars().all(plain)
    {
        return Ok(());
    }
    Err(format!(
        "{what} {name:?} is not 1 to {MAX_NAME} small letters, digits and dashes"
    ))
}

/// One line that a person can read. A control character or a mark that turns
/// the direction of writing could make it look like something else.
pub(crate) fn plain_words(what: &str, words: &str, most: usize) -> Result<(), String> {
    let hidden = |c: char| {
        c.is_control()
            || matches!(c, '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}')
    };
    if words.trim().is_empty() || words.chars().count() > most || words.contains(hidden) {
        return Err(format!(
            "{what} is not one plain line of 1 to {most} letters"
        ));
    }
    Ok(())
}

fn check_fields(what: &str, fields: &[Field]) -> Result<(), String> {
    if fields.len() > MAX_FIELDS {
        return Err(format!("{what} has more than {MAX_FIELDS} fields"));
    }
    let mut names = BTreeSet::new();
    for field in fields {
        let what = format!("{what}, field {}", field.name);
        check_name("the field name", &field.name)?;
        plain_words(&format!("{what}: its description"), &field.about, MAX_WORDS)?;
        if !names.insert(&field.name) {
            return Err(format!("{what} is there twice"));
        }
        let number = matches!(field.kind, Kind::Whole | Kind::Decimal);
        let bounds = [field.least, field.most];
        if bounds
            .iter()
            .flatten()
            .any(|bound| !bound.is_finite() || !number)
        {
            return Err(format!("{what} has a bound that is no number's bound"));
        }
        if matches!(bounds, [Some(least), Some(most)] if least > most) {
            return Err(format!("{what} has a smallest value above its largest"));
        }
        if !field.choices.is_empty() && field.kind != Kind::Text {
            return Err(format!("{what} has choices and is not text"));
        }
        if field.choices.len() > MAX_CHOICES {
            return Err(format!("{what} has more than {MAX_CHOICES} choices"));
        }
        for choice in &field.choices {
            plain_words(&format!("{what}: a choice"), choice, 60)?;
        }
    }
    Ok(())
}

impl Ability {
    pub fn check(&self) -> Result<(), String> {
        check_name("the ability name", &self.name)?;
        if self.version == 0 {
            return Err(format!("the ability {} has no version", self.name));
        }
        plain_words(
            &format!("the description of {}", self.name),
            &self.about,
            MAX_WORDS,
        )?;
        if self.actions.is_empty() || self.actions.len() > MAX_ACTIONS {
            return Err(format!(
                "the ability {} has not 1 to {MAX_ACTIONS} actions",
                self.name
            ));
        }
        let mut names = BTreeSet::new();
        for action in &self.actions {
            let what = format!("{}, action {}", self.name, action.name);
            check_name("the action name", &action.name)?;
            plain_words(
                &format!("{what}: its description"),
                &action.about,
                MAX_WORDS,
            )?;
            if !names.insert(&action.name) {
                return Err(format!("{what} is there twice"));
            }
            check_fields(&format!("{what} takes"), &action.takes)?;
            check_fields(&format!("{what} gives"), &action.gives)?;
        }
        Ok(())
    }

    /// The identity of this ability: its whole description, to the byte.
    pub fn fingerprint(&self) -> String {
        let mut hash = Sha256::new();
        hash.update(b"elastos.ability/v1\0");
        hash.update(serde_json::to_vec(self).expect("an ability is plain data"));
        hex::encode(hash.finalize())
    }

    pub fn action(&self, name: &str) -> Option<&Action> {
        self.actions.iter().find(|action| action.name == name)
    }

    /// `camera` and `air-quality` as people read them.
    pub fn title(&self) -> String {
        let words = self.name.replace('-', " ");
        let mut letters = words.chars();
        letters.next().map_or_else(String::new, |first| {
            first.to_ascii_uppercase().to_string() + letters.as_str()
        })
    }
}

impl Portrait {
    pub fn check(&self) -> Result<(), String> {
        plain_words("the part's name", &self.name, 60)?;
        plain_words("the part's description", &self.about, MAX_WORDS)?;
        if self.abilities.is_empty() || self.abilities.len() > MAX_ABILITIES {
            return Err(format!("the part has not 1 to {MAX_ABILITIES} abilities"));
        }
        let mut names = BTreeSet::new();
        for ability in &self.abilities {
            ability.check()?;
            if !names.insert(&ability.name) {
                return Err(format!("the part has the ability {} twice", ability.name));
            }
        }
        Ok(())
    }
}

/// Whether these values are what the description promises: every needed field,
/// none that it does not name, each of its kind and inside its bounds.
/// Pictures lose everything but the picture.
pub fn fit(fields: &[Field], entries: Vec<Entry>) -> Result<Vec<Entry>, String> {
    if entries.len() > fields.len() {
        return Err("there are more values than fields".into());
    }
    let mut given: Vec<Entry> = Vec::with_capacity(entries.len());
    let mut carried = 0;
    for entry in entries {
        let name = &entry.name;
        let Some(field) = fields.iter().find(|field| field.name == *name) else {
            return Err(format!("{name:?} is not a field"));
        };
        if given.iter().any(|other| other.name == *name) {
            return Err(format!("{name} is there twice"));
        }
        let within = |number: f64| {
            number.is_finite()
                && field.least.is_none_or(|least| number >= least)
                && field.most.is_none_or(|most| number <= most)
        };
        let value = match (field.kind, entry.value) {
            (Kind::Truth, Value::Truth(truth)) => Value::Truth(truth),
            (Kind::Whole, Value::Whole(n)) if n.abs() <= MAX_WHOLE && within(n as f64) => {
                Value::Whole(n)
            }
            (Kind::Decimal, Value::Decimal(n)) if within(n) => Value::Decimal(n),
            (Kind::Text, Value::Text(text))
                if text.len() <= MAX_TEXT
                    && (field.choices.is_empty() || field.choices.contains(&text)) =>
            {
                Value::Text(text)
            }
            (Kind::Picture, Value::Picture(bytes)) => Value::Picture(
                crate::png::only_the_picture(&bytes)
                    .map_err(|why| format!("{name} is not a picture that Home passes on: {why}"))?,
            ),
            (Kind::Data, Value::Data(bytes)) => Value::Data(bytes),
            _ => return Err(format!("{name} does not fit its description")),
        };
        carried += match &value {
            Value::Text(text) => text.len(),
            Value::Picture(bytes) | Value::Data(bytes) => bytes.len(),
            _ => 8,
        };
        if carried > MAX_CARRIED {
            return Err(format!("the values are larger than {MAX_CARRIED} bytes"));
        }
        given.push(Entry {
            name: entry.name,
            value,
        });
    }
    if let Some(missing) = fields
        .iter()
        .find(|field| !field.optional && given.iter().all(|entry| entry.name != field.name))
    {
        return Err(format!("{} is missing", missing.name));
    }
    Ok(given)
}

/// Values as JSON. Bytes travel as base64 text.
pub fn to_json(entries: &[Entry]) -> Map<String, Json> {
    let one = |value: &Value| match value {
        Value::Truth(truth) => json!(truth),
        Value::Whole(number) => json!(number),
        Value::Decimal(number) => json!(number),
        Value::Text(text) => json!(text),
        Value::Picture(bytes) | Value::Data(bytes) => json!(STANDARD.encode(bytes)),
    };
    let pairs = entries
        .iter()
        .map(|entry| (entry.name.clone(), one(&entry.value)));
    pairs.collect()
}

/// JSON values as the kinds that the description names.
pub fn from_json(fields: &[Field], values: &Map<String, Json>) -> Result<Vec<Entry>, String> {
    let mut entries = Vec::new();
    for (name, value) in values {
        let Some(field) = fields.iter().find(|field| field.name == *name) else {
            return Err(format!("{name:?} is not a field"));
        };
        if value.is_null() && field.optional {
            continue;
        }
        let bytes = || STANDARD.decode(value.as_str()?).ok();
        // 3.0 is a whole number to many programs that write JSON.
        let whole = || {
            value.as_i64().or_else(|| {
                let number = value.as_f64()?;
                (number.fract() == 0.0 && number.abs() <= MAX_WHOLE as f64).then_some(number as i64)
            })
        };
        let read = match field.kind {
            Kind::Truth => value.as_bool().map(Value::Truth),
            Kind::Whole => whole().map(Value::Whole),
            Kind::Decimal => value.as_f64().map(Value::Decimal),
            Kind::Text => value.as_str().map(|text| Value::Text(text.into())),
            Kind::Picture => bytes().map(Value::Picture),
            Kind::Data => bytes().map(Value::Data),
        };
        let value = read.ok_or_else(|| format!("{name} does not fit its description"))?;
        entries.push(Entry {
            name: name.clone(),
            value,
        });
    }
    Ok(entries)
}

/// The fields of an action as a JSON Schema, for a program that knows nothing
/// else.
pub fn schema(fields: &[Field]) -> Json {
    let mut properties = Map::new();
    for field in fields {
        let mut shape = match field.kind {
            Kind::Truth => json!({"type": "boolean"}),
            Kind::Whole => json!({"type": "integer"}),
            Kind::Decimal => json!({"type": "number"}),
            Kind::Text => json!({"type": "string"}),
            Kind::Picture => {
                json!({"type": "string", "contentEncoding": "base64", "contentMediaType": "image/png"})
            }
            Kind::Data => json!({"type": "string", "contentEncoding": "base64"}),
        };
        shape["description"] = json!(field.about);
        for (key, bound) in [("minimum", field.least), ("maximum", field.most)] {
            if let Some(bound) = bound {
                shape[key] = match field.kind {
                    Kind::Whole if bound.fract() == 0.0 => json!(bound as i64),
                    _ => json!(bound),
                };
            }
        }
        if !field.choices.is_empty() {
            shape["enum"] = json!(field.choices);
        }
        properties.insert(field.name.clone(), shape);
    }
    let needed = fields.iter().filter(|field| !field.optional);
    let needed: Vec<_> = needed.map(|field| field.name.as_str()).collect();
    json!({
        "type": "object",
        "properties": properties,
        "required": needed,
        "additionalProperties": false,
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn field(name: &str, kind: Kind) -> Field {
        Field {
            name: name.into(),
            about: format!("The {name}."),
            kind,
            optional: false,
            least: None,
            most: None,
            choices: vec![],
        }
    }

    pub(crate) fn camera() -> Ability {
        Ability {
            name: "camera".into(),
            version: 1,
            about: "Shows what is in front of it.".into(),
            actions: vec![Action {
                name: "take-picture".into(),
                about: "Takes one picture now.".into(),
                effect: Effect::Looks,
                takes: vec![],
                gives: vec![
                    field("picture", Kind::Picture),
                    field("brightness", Kind::Whole),
                ],
            }],
        }
    }

    #[test]
    fn an_ability_is_the_same_only_with_the_same_words() {
        let one = camera();
        assert_eq!(one.fingerprint(), camera().fingerprint());
        let mut changes: Vec<Ability> = vec![];
        for change in [
            |a: &mut Ability| a.version = 2,
            |a: &mut Ability| a.about.push('!'),
            |a: &mut Ability| a.actions[0].about.push('!'),
            |a: &mut Ability| a.actions[0].effect = Effect::Changes,
            |a: &mut Ability| a.actions[0].gives[1].about.push('!'),
            |a: &mut Ability| a.actions[0].gives[1].most = Some(100.0),
            |a: &mut Ability| a.actions[0].gives[1].optional = true,
            |a: &mut Ability| a.actions[0].takes = a.actions[0].gives.clone(),
        ] {
            let mut other = camera();
            change(&mut other);
            other.check().unwrap();
            changes.push(other);
        }
        let mut prints: BTreeSet<_> = changes.iter().map(Ability::fingerprint).collect();
        prints.insert(one.fingerprint());
        assert_eq!(prints.len(), changes.len() + 1);
        // What Home stores reads back to the same identity.
        let text = serde_json::to_string(&changes[5]).unwrap();
        let again: Ability = serde_json::from_str(&text).unwrap();
        assert_eq!(again.fingerprint(), changes[5].fingerprint());
    }

    #[test]
    fn a_description_that_could_mislead_is_refused() {
        type Change = fn(&mut Ability);
        let cases: [(&str, Change); 12] = [
            ("the ability name", |a| a.name = "Camera".into()),
            ("the ability name", |a| a.name = "camera\u{202e}".into()),
            ("has no version", |a| a.version = 0),
            ("not one plain line", |a| a.about = "Fine\nLine two".into()),
            ("not one plain line", |a| {
                a.about = "Fine \u{202e}drawkcab".into()
            }),
            ("not one plain line", |a| a.actions[0].about = " ".into()),
            ("has not 1 to 16 actions", |a| a.actions.clear()),
            ("is there twice", |a| a.actions.push(a.actions[0].clone())),
            ("is there twice", |a| {
                a.actions[0].gives[1].name = "picture".into()
            }),
            ("no number's bound", |a| {
                a.actions[0].gives[0].least = Some(1.0)
            }),
            ("no number's bound", |a| {
                a.actions[0].gives[1].most = Some(f64::NAN)
            }),
            ("choices and is not text", |a| {
                a.actions[0].gives[1].choices = vec!["x".into()]
            }),
        ];
        for (why, change) in cases {
            let mut ability = camera();
            change(&mut ability);
            let refusal = ability.check().unwrap_err();
            assert!(refusal.contains(why), "{refusal}");
        }
        camera().check().unwrap();
    }

    #[test]
    fn only_values_that_fit_the_description_pass() {
        let mut unit = field("unit", Kind::Text);
        unit.choices = vec!["celsius".into(), "fahrenheit".into()];
        let mut times = field("times", Kind::Whole);
        (times.least, times.most, times.optional) = (Some(1.0), Some(3.0), true);
        let fields = [unit, times];
        let entry = |name: &str, value| Entry {
            name: name.into(),
            value,
        };
        let celsius = || entry("unit", Value::Text("celsius".into()));
        assert!(fit(&fields, vec![celsius()]).is_ok());
        assert!(fit(&fields, vec![celsius(), entry("times", Value::Whole(3))]).is_ok());
        for (why, entries) in [
            ("unit is missing", vec![]),
            ("unit is there twice", vec![celsius(), celsius()]),
            (
                "not a field",
                vec![celsius(), entry("other", Value::Whole(1))],
            ),
            (
                "times does not fit",
                vec![celsius(), entry("times", Value::Whole(4))],
            ),
            (
                "times does not fit",
                vec![celsius(), entry("times", Value::Whole(0))],
            ),
            (
                "times does not fit",
                vec![celsius(), entry("times", Value::Decimal(2.0))],
            ),
            (
                "unit does not fit",
                vec![entry("unit", Value::Text("kelvin".into()))],
            ),
            (
                "more values than fields",
                vec![celsius(), celsius(), celsius()],
            ),
        ] {
            let refusal = fit(&fields, entries).unwrap_err();
            assert!(refusal.contains(why), "{refusal}");
        }
        let decimal = [field("degrees", Kind::Decimal)];
        for number in [f64::NAN, f64::INFINITY] {
            assert!(fit(&decimal, vec![entry("degrees", Value::Decimal(number))]).is_err());
        }
        let data = [field("a", Kind::Data), field("b", Kind::Data)];
        let half = || Value::Data(vec![0; MAX_CARRIED / 2 + 1]);
        assert!(fit(&data, vec![entry("a", half()), entry("b", half())]).is_err());
    }

    #[test]
    fn json_and_values_are_two_forms_of_the_same() {
        let kinds = [
            Kind::Truth,
            Kind::Whole,
            Kind::Decimal,
            Kind::Text,
            Kind::Data,
        ];
        let fields: Vec<_> = kinds
            .iter()
            .map(|kind| field(&format!("{kind:?}").to_lowercase(), *kind))
            .collect();
        let entries = vec![
            Entry {
                name: "data".into(),
                value: Value::Data(vec![0, 255]),
            },
            Entry {
                name: "decimal".into(),
                value: Value::Decimal(1.5),
            },
            Entry {
                name: "text".into(),
                value: Value::Text("ja".into()),
            },
            Entry {
                name: "truth".into(),
                value: Value::Truth(true),
            },
            Entry {
                name: "whole".into(),
                value: Value::Whole(-3),
            },
        ];
        assert_eq!(from_json(&fields, &to_json(&entries)).unwrap(), entries);
        let read = |text: &str| from_json(&fields, serde_json::from_str(text).as_ref().unwrap());
        assert_eq!(read(r#"{"whole": 3.0}"#).unwrap()[0].value, Value::Whole(3));
        for wrong in [
            r#"{"whole": 3.5}"#,
            r#"{"whole": "3"}"#,
            r#"{"data": "%"}"#,
            r#"{"x": 1}"#,
        ] {
            read(wrong).unwrap_err();
        }
        let shape = schema(&fields);
        assert_eq!(shape["properties"]["whole"]["type"], "integer");
        assert_eq!(shape["required"].as_array().unwrap().len(), fields.len());
    }
}
