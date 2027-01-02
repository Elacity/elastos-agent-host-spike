//! Whom a number led to when a person of this Home last looked. An issuer that
//! later says something else is not believed without the word of the one who had
//! the number, until the person decides (`elastos_number::Found::follows`).
use super::*;
use elastos_number::Known;

const SCHEMA: &str = "elastos.number.known/v1";

// After an Undo from a later version this Home still reads what is kept.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Seen {
    pub(super) known: Known,
    /// The name that this person had, for the words about a change.
    pub(super) name: Option<String>,
    /// [`Found::order`] of the newest Profile that spoke for them.
    #[serde(default)]
    order: elastos_number::Order,
}

type Numbers = BTreeMap<ElastosNumber, Seen>;

/// By person, and then by [`Desk::book`].
#[derive(Serialize, Deserialize)]
struct File {
    schema: String,
    people: BTreeMap<String, BTreeMap<String, Numbers>>,
}

fn path(data: &Path) -> PathBuf {
    folder(data).join("known.json")
}

fn read(data: &Path) -> anyhow::Result<File> {
    let file = read_file::<File>(&path(data))?.unwrap_or_else(|| File {
        schema: SCHEMA.into(),
        people: BTreeMap::new(),
    });
    anyhow::ensure!(file.schema == SCHEMA, "known numbers have another form");
    Ok(file)
}

/// Everything that this person knows of the numbers of one book.
pub(super) fn all(data: &Path, person: &str, book: &str) -> anyhow::Result<Numbers> {
    let _one = files();
    let mut file = read(data)?;
    let books = file.people.remove(person);
    Ok(books
        .and_then(|mut books| books.remove(book))
        .unwrap_or_default())
}

/// Holds an answer against what is known, and keeps what it adds. `decided`: the
/// person was told of the change and takes it. That is a yes to the other person
/// and not to an older card. An answer with an older Profile than one that this
/// Home saw of the person, by whatever number, does not say where they are now.
pub(super) fn settle(
    data: &Path,
    (person, book): (&str, &str),
    mut found: Found,
    decided: bool,
) -> anyhow::Result<Result<Found, Refused>> {
    let _one = files();
    let mut file = read(data)?;
    let books = file.people.entry(person.to_string()).or_default();
    let seen = books.values().flat_map(BTreeMap::values);
    let theirs = seen.filter(|seen| seen.known.person == found.person);
    let newest = theirs.map(|seen| seen.order).max().unwrap_or_default();
    if newest > found.order {
        found.devices.clear();
        found.name = None;
    }
    let numbers = books.entry(book.to_string()).or_default();
    let before = numbers.get(&found.number);
    let known = before.map(|seen| &seen.known);
    if known.is_some_and(|known| found.turn < known.turn) {
        return Ok(Err(Refused::Older));
    }
    let known = known.filter(|_| !decided);
    let known = match found.follows(known) {
        Ok(known) => known,
        Err(why) => return Ok(Err(why)),
    };
    // Without a word of the person the answer has no name. The old one stays.
    let same = before.filter(|seen| seen.known.person == known.person);
    let old_name = same.and_then(|seen| seen.name.clone());
    found.name = found.name.or(old_name);
    let now = Seen {
        known,
        name: found.name.clone(),
        order: newest.max(found.order),
    };
    if before != Some(&now) {
        numbers.insert(found.number.clone(), now);
        write_file(data, &path(data), &file)?;
    }
    Ok(Ok(found))
}

#[cfg(test)]
#[test]
fn what_is_known_of_numbers_is_known_after_an_undo() {
    let number = "1234-5678";
    let seen = serde_json::json!({
        "known": { "person": "did:key:zBob", "turn": 3 }, "name": "Bob", "order": [0, 1, 2],
    });
    let kept =
        serde_json::json!({ "schema": SCHEMA, "people": { "me": { "book": { number: seen } } } });
    let seen = format!("/people/me/book/{number}");
    let parts = ["", &seen, &format!("{seen}/known")];
    let later = crate::home_secrets::of_a_later_version(&kept, &parts);
    let file: File = serde_json::from_value(later).unwrap();
    let number: ElastosNumber = serde_json::from_value(serde_json::json!(number)).unwrap();
    assert_eq!(
        file.people["me"]["book"][&number].name.as_deref(),
        Some("Bob")
    );
}
