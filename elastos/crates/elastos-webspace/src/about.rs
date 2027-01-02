//! The description that a WebSpace carries about itself.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::words::check_words;
use crate::May;

pub const SCHEMA: &str = "elastos.webspace/v1";
/// Largest description, checked before it is read.
pub const MAX_ABOUT_BYTES: usize = 16 * 1024;
/// Largest row of a table.
pub const MAX_ROW_BYTES: usize = 4 * 1024;
const MAX_PLACES: usize = 32;
const MAX_COLUMNS: usize = 12;

/// Names that no WebSpace takes. The first three are reserved. The others
/// already mean something, or would sound like Home itself.
pub const KEPT_NAMES: [&str; 12] = [
    "localhost",
    "elastos",
    "https",
    "http",
    "did",
    "dns",
    "webspaces",
    "file",
    "home",
    "library",
    "system",
    "inbox",
];

/// One row of a table, by column.
pub type Row = BTreeMap<String, Value>;

/// Who made it is not in here. That is the signature's to say.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct About {
    pub schema: String,
    /// What stands before `://`.
    pub name: String,
    pub title: String,
    #[serde(default)]
    pub about: String,
    /// What everybody may do here on a Home that let it in, without a key of
    /// their own: `read`, or `read` and `add`. It counts in every place. Without
    /// it only people with a key come in.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub everybody: Vec<May>,
    pub places: Vec<Place>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Place {
    pub name: String,
    pub kind: Kind,
    pub title: String,
    /// What holds for everybody here, in words.
    #[serde(default)]
    pub rules: String,
    /// Only for a table.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub columns: Vec<Column>,
    /// Only for a group.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub places: Vec<Place>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// Files, also in folders.
    Folder,
    /// Messages, one after the other.
    Channel,
    /// Rows with the columns that the description names.
    Table,
    /// Other places under one name.
    Group,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Column {
    pub name: String,
    pub kind: ColumnKind,
    #[serde(default)]
    pub optional: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ColumnKind {
    Text,
    Number,
    YesNo,
}

impl About {
    /// The description in `bytes`, or why Home does not take it.
    pub fn read(bytes: &[u8]) -> Result<Self, String> {
        if bytes.len() > MAX_ABOUT_BYTES {
            return Err(format!("a description has at most {MAX_ABOUT_BYTES} bytes"));
        }
        let about: Self = serde_json::from_slice(bytes)
            .map_err(|error| format!("the description cannot be read: {error}"))?;
        about.check()?;
        Ok(about)
    }

    fn check(&self) -> Result<(), String> {
        if self.schema != SCHEMA {
            return Err(format!("the description is not of the kind {SCHEMA}"));
        }
        check_space_name(&self.name)?;
        check_words("the title", &self.title, 60)?;
        if !self.about.is_empty() {
            check_words("the text about it", &self.about, 300)?;
        }
        if !matches!(self.everybody[..], [] | [May::Read] | [May::Read, May::Add]) {
            return Err("everybody may read, or read and add, and nothing else".into());
        }
        if self.places.is_empty() {
            return Err("a WebSpace has at least one place".into());
        }
        let mut count = 0;
        check_places(&self.places, false, &mut count)
    }

    /// The place with exactly this address, such as `circle/talk`.
    pub fn place(&self, address: &str) -> Option<&Place> {
        let (place, rest) = self.split(address)?;
        rest.is_empty().then_some(place)
    }

    /// The place that `text` starts with, and what comes after it.
    pub fn split<'a>(&self, text: &'a str) -> Option<(&Place, &'a str)> {
        let mut places = &self.places;
        let mut found = None;
        let mut rest = text;
        while !rest.is_empty() {
            let (name, after) = rest.split_once('/').unwrap_or((rest, ""));
            let Some(place) = places.iter().find(|place| place.name == name) else {
                break;
            };
            found = Some((place, after));
            places = &place.places;
            rest = after;
        }
        found
    }

    /// Every place with its address, from the outside in.
    pub fn all_places(&self) -> Vec<(String, &Place)> {
        fn walk<'a>(above: &str, places: &'a [Place], all: &mut Vec<(String, &'a Place)>) {
            for place in places {
                let address = match above {
                    "" => place.name.clone(),
                    above => format!("{above}/{}", place.name),
                };
                all.push((address.clone(), place));
                walk(&address, &place.places, all);
            }
        }
        let mut all = Vec::new();
        walk("", &self.places, &mut all);
        all
    }
}

impl Place {
    /// The row in `bytes`, if it has exactly this table's columns.
    pub fn row(&self, bytes: &[u8]) -> Result<Row, String> {
        if bytes.len() > MAX_ROW_BYTES {
            return Err(format!("a row has at most {MAX_ROW_BYTES} bytes"));
        }
        let row: Row = serde_json::from_slice(bytes)
            .map_err(|_| "a row is a JSON object with a value for each column".to_string())?;
        if let Some(name) = row
            .keys()
            .find(|name| !self.columns.iter().any(|column| column.name == **name))
        {
            let name = crate::clean_words(name, 40);
            return Err(format!("this table has no column {name}"));
        }
        for column in &self.columns {
            let name = &column.name;
            let fits = match (row.get(name), column.kind) {
                (None, _) if column.optional => true,
                (None, _) => return Err(format!("the row has no {name}")),
                (Some(Value::String(text)), ColumnKind::Text) => {
                    check_words(name, text, 300)?;
                    true
                }
                (Some(Value::Number(_)), ColumnKind::Number) => true,
                (Some(Value::Bool(_)), ColumnKind::YesNo) => true,
                _ => false,
            };
            if !fits {
                return Err(format!("the value of {name} is of another kind"));
            }
        }
        Ok(row)
    }
}

fn check_space_name(name: &str) -> Result<(), String> {
    let part_fits = |part: &str| {
        (1..=32).contains(&part.len())
            && !part.starts_with('-')
            && !part.ends_with('-')
            && part
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    };
    if !(3..=48).contains(&name.len()) || !name.split('.').all(part_fits) {
        return Err("a WebSpace's name has 3 to 48 small letters, digits, dots and dashes".into());
    }
    if KEPT_NAMES.contains(&name) {
        return Err(format!("the name {name} is not free"));
    }
    Ok(())
}

fn check_places(places: &[Place], inside: bool, count: &mut usize) -> Result<(), String> {
    for (at, place) in places.iter().enumerate() {
        *count += 1;
        if *count > MAX_PLACES {
            return Err(format!("a WebSpace has at most {MAX_PLACES} places"));
        }
        check_short_name("a place", &place.name)?;
        let name = &place.name;
        if places[..at].iter().any(|other| other.name == *name) {
            return Err(format!("two places are called {name}"));
        }
        check_words("the title of a place", &place.title, 60)?;
        if !place.rules.is_empty() {
            check_words("the rules of a place", &place.rules, 300)?;
        }
        if (place.kind == Kind::Table) == place.columns.is_empty() {
            return Err(format!("a table has columns and nothing else has: {name}"));
        }
        if (place.kind == Kind::Group) == place.places.is_empty() {
            return Err(format!(
                "a group holds places and nothing else does: {name}"
            ));
        }
        if inside && place.kind == Kind::Group {
            return Err(format!("a group holds no other group: {name}"));
        }
        if place.columns.len() > MAX_COLUMNS {
            return Err(format!("a table has at most {MAX_COLUMNS} columns"));
        }
        for (at, column) in place.columns.iter().enumerate() {
            check_short_name("a column", &column.name)?;
            if place.columns[..at].iter().any(|c| c.name == column.name) {
                return Err(format!("two columns are called {}", column.name));
            }
        }
        check_places(&place.places, true, count)?;
    }
    Ok(())
}

fn check_short_name(what: &str, name: &str) -> Result<(), String> {
    let fits = (1..=32).contains(&name.len())
        && !name.starts_with('-')
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    match fits {
        true => Ok(()),
        false => Err(format!(
            "the name of {what} has 1 to 32 small letters, digits and dashes"
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn club() -> Value {
        json!({
            "schema": SCHEMA, "name": "readers.club", "title": "Readers' Club",
            "places": [
                {"name": "shelf", "kind": "folder", "title": "Shelf"},
                {"name": "circle", "kind": "group", "title": "Circle", "places": [
                    {"name": "talk", "kind": "channel", "title": "Talk"},
                ]},
                {"name": "lent", "kind": "table", "title": "Lent", "columns": [
                    {"name": "book", "kind": "text"},
                    {"name": "days", "kind": "number", "optional": true},
                ]},
            ],
        })
    }

    fn read(about: &Value) -> Result<About, String> {
        About::read(about.to_string().as_bytes())
    }

    #[test]
    fn an_address_names_a_place_and_the_rest() {
        let club = read(&club()).unwrap();
        let split = |text| club.split(text).map(|(place, rest)| (&*place.name, rest));
        assert_eq!(split("shelf/Poems/a.txt"), Some(("shelf", "Poems/a.txt")));
        assert_eq!(split("circle/talk/x"), Some(("talk", "x")));
        assert_eq!(split("circle/other"), Some(("circle", "other")));
        assert_eq!(split("shelf2/a"), None);
        assert_eq!(split(""), None);
        assert!(club.place("circle/talk").is_some());
        assert!(club.place("shelf/a").is_none());
        let all: Vec<_> = club.all_places().into_iter().map(|(at, _)| at).collect();
        assert_eq!(all, ["shelf", "circle", "circle/talk", "lent"]);
    }

    #[test]
    fn a_description_that_misleads_is_refused() {
        let change = |path: &str, value: Value| {
            let mut about = club();
            *about.pointer_mut(path).unwrap() = value;
            read(&about).unwrap_err()
        };
        for name in KEPT_NAMES {
            assert!(change("/name", json!(name)).contains("not free"), "{name}");
        }
        for name in ["Club", "a", "club/x", "club://", "-club", "club..x", "clüb"] {
            assert!(change("/name", json!(name)).contains("small letters"));
        }
        change("/schema", json!("elastos.webspace/v2"));
        change("/title", json!("Your \u{202e}Home"));
        change("/places", json!([]));
        change("/places/0/name", json!("_about"));
        change("/places/0/name", json!("circle"));
        change("/places/0/kind", json!("group"));
        change("/places/1/places/0/kind", json!("group"));
        change("/places/2/columns", json!([]));
        change("/places/2/columns/1/name", json!("book"));
        let mut more = club();
        more["operator"] = json!("did:key:somebody");
        assert!(read(&more).unwrap_err().contains("unknown field"));
        assert!(About::read(&vec![b' '; MAX_ABOUT_BYTES + 1]).is_err());
    }

    #[test]
    fn a_row_has_the_columns_of_its_table() {
        let club = read(&club()).unwrap();
        let lent = club.place("lent").unwrap();
        let row = |value: Value| lent.row(value.to_string().as_bytes());
        assert!(row(json!({"book": "Lenz", "days": 14})).is_ok());
        assert!(row(json!({"book": "Lenz"})).is_ok());
        for bad in [
            json!({"days": 14}),
            json!({"book": 7}),
            json!({"book": "Lenz", "days": "14"}),
            json!({"book": "Lenz", "owner": "me"}),
            json!({"book": "two\nlines"}),
            json!(["Lenz"]),
        ] {
            assert!(row(bad.clone()).is_err(), "{bad}");
        }
    }
}
