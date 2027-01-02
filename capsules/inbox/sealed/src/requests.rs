//! What Home told this app about the person's Inbox: every request with its
//! answers, which of them are listed, and which one is open.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;

/// What Home gives in one part, and the app asks for in one `seen`.
pub const PART: usize = 500;

/// One line of a request. Without a label it is a sentence, and `at` stands
/// for a point in time that Home writes out.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Fact {
    pub label: String,
    pub value: String,
    pub at: Option<u64>,
    pub more: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Weight {
    #[default]
    Plain,
    Primary,
    Danger,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Answer {
    pub id: String,
    pub label: String,
    /// Home puts its own question first, with the passkey when it needs one.
    pub asks: bool,
    pub weight: Weight,
}

/// Another app that shows the thing itself.
#[derive(Clone, Debug, PartialEq)]
pub struct Open {
    pub label: String,
    pub app: String,
    pub start: Value,
}

/// A name that can stand in the name of a button.
fn is_name(name: &str) -> bool {
    let plain = |ch: u8| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == b'-';
    (1..=32).contains(&name.len()) && name.bytes().all(plain)
}

impl Open {
    pub fn read(open: &Value) -> Option<Self> {
        let known = Self {
            label: text(open, "label"),
            app: text(open, "app"),
            start: open["start"].clone(),
        };
        (!known.app.is_empty() && !known.label.is_empty()).then_some(known)
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Request {
    pub id: String,
    pub kind: String,
    pub title: String,
    pub body: String,
    /// What somebody else wrote in the title and the body.
    pub outside: Vec<String>,
    pub facts: Vec<Fact>,
    /// The body ends with this point in time.
    pub on: Option<u64>,
    pub site: String,
    pub attention: bool,
    /// The person has decided it already, and it stays for them to look at.
    pub settled: bool,
    pub read: bool,
    /// Being shown is all it needs to be read.
    pub reads: bool,
    pub dismiss: bool,
    pub at: u64,
    pub answers: Vec<Answer>,
    pub opens: Vec<Open>,
    /// Home has more of this request than it tells an app.
    pub cut: bool,
    /// Names exactly this content.
    pub mark: String,
}

fn text(value: &Value, name: &str) -> String {
    value[name].as_str().unwrap_or_default().to_string()
}

fn each<'a>(value: &'a Value, name: &str) -> impl Iterator<Item = &'a Value> {
    value[name].as_array().into_iter().flatten()
}

impl Request {
    /// `None` for an entry without a name: nothing could be done with it.
    fn read(entry: &Value) -> Option<Self> {
        let id = text(entry, "id");
        if id.is_empty() {
            return None;
        }
        let weight = |value: &Value| match value["look"].as_str() {
            Some("primary") => Weight::Primary,
            Some("danger") => Weight::Danger,
            _ => Weight::Plain,
        };
        Some(Self {
            kind: text(entry, "kind"),
            title: text(entry, "title"),
            body: text(entry, "body"),
            outside: each(entry, "outside")
                .filter_map(|words| words.as_str().map(Into::into))
                .collect(),
            facts: each(entry, "facts")
                .map(|fact| Fact {
                    label: text(fact, "label"),
                    value: text(fact, "value"),
                    at: fact["at"].as_u64(),
                    more: fact["more"] == true,
                })
                .collect(),
            on: entry["on"].as_u64(),
            site: text(entry, "site"),
            attention: entry["severity"] == "attention",
            settled: entry["settled"] == true,
            read: entry["read"] == true,
            reads: entry["reads"] == true,
            dismiss: entry["dismiss"] == true,
            at: entry["at"].as_u64().unwrap_or_default(),
            answers: each(entry, "answers")
                .map(|answer| Answer {
                    id: text(answer, "id"),
                    label: text(answer, "label"),
                    // Only a no that Home marked goes without its question.
                    asks: answer["asks"] != false,
                    weight: weight(answer),
                })
                .filter(|answer| is_name(&answer.id) && !answer.label.is_empty())
                .collect(),
            opens: each(entry, "opens").filter_map(Open::read).collect(),
            cut: entry["cut"] == true,
            mark: text(entry, "mark"),
            id,
        })
    }

    /// The name of its row. A row's name has at most 128 bytes, and a request
    /// can have a longer one.
    pub fn key(&self) -> String {
        const MOST: usize = 128;
        if self.id.len() <= MOST && !self.id.chars().any(char::is_control) {
            return self.id.clone();
        }
        let hash = self
            .id
            .bytes()
            .fold(0xcbf2_9ce4_8422_2325u64, |hash, byte| {
                (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
            });
        let start: String = self
            .id
            .chars()
            .filter(|ch| ch.is_ascii_graphic())
            .take(100)
            .collect();
        format!("{start}~{hash:016x}")
    }

    /// The start of its mark, for the names of its buttons.
    pub fn tag(&self) -> String {
        let plain = self.mark.chars().filter(char::is_ascii_alphanumeric);
        let plain = plain.map(|ch| ch.to_ascii_lowercase());
        plain.take(12).collect()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    pub pending: u64,
    pub attention: u64,
}

/// One part of `list`.
pub struct Part {
    pub at: String,
    pub next: Option<u64>,
    pub counts: Counts,
    pub requests: Vec<Request>,
    /// Questions that Home still asks although nothing can come of them: the
    /// request and the answer of each.
    pub over: Vec<(String, String)>,
}

impl Part {
    pub fn read(answer: &Value) -> Self {
        Self {
            at: text(answer, "at"),
            next: answer["next"].as_u64(),
            counts: Counts {
                pending: answer["pending"].as_u64().unwrap_or_default(),
                attention: answer["attention"].as_u64().unwrap_or_default(),
            },
            requests: each(answer, "entries").filter_map(Request::read).collect(),
            over: each(answer, "over")
                .map(|question| (text(question, "id"), text(question, "answer")))
                .collect(),
        }
    }
}

/// The two lists of today's page.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Filter {
    #[default]
    All,
    Review,
}

#[derive(Default)]
pub struct Requests {
    all: Vec<Request>,
    /// Places in `all` of what is listed.
    listed: Vec<usize>,
    pub counts: Counts,
    pub filter: Filter,
    /// What waits for an answer stands first, then news, then what is settled.
    /// Beside an open request the list is in the order of time.
    by_need: bool,
    /// Changes with everything that the list shows.
    pub version: u64,
    open: Option<String>,
    /// What was new when this window came to the person. It keeps its sign
    /// although Home already counts it as read.
    new: BTreeMap<String, String>,
    /// Wallet can still list a request for a moment after a no.
    gone: BTreeSet<String>,
}

impl Requests {
    /// Takes a whole new look at the Inbox.
    pub fn take(&mut self, all: Vec<Request>, counts: Counts) {
        self.counts = counts;
        self.all = all;
        self.leave_out(|gone, request| gone.contains(&request.id));
        for request in &self.all {
            if !request.read {
                self.new.insert(request.id.clone(), request.mark.clone());
            }
        }
        self.list();
    }

    /// The person looks anew, so only what is new now has the sign.
    pub fn forget_new(&mut self) {
        self.new.clear();
    }

    pub fn is_new(&self, request: &Request) -> bool {
        !request.read || self.new.get(&request.id) == Some(&request.mark)
    }

    fn list(&mut self) {
        let all = self.all.iter().enumerate();
        let listed = all.filter(|(_, request)| self.filter == Filter::All || request.attention);
        self.listed = listed.map(|(place, _)| place).collect();
        if self.by_need {
            let all = &self.all;
            self.listed.sort_by_key(|place| {
                let request = &all[*place];
                (!request.attention, request.settled)
            });
        }
        self.version += 1;
    }

    pub fn by_need(&mut self, by_need: bool) {
        if std::mem::replace(&mut self.by_need, by_need) != by_need {
            self.list();
        }
    }

    /// The other list opens its first request, unless the open one is in it.
    pub fn show(&mut self, filter: Filter) {
        self.filter = filter;
        self.list();
        if self.opened().is_none() {
            self.open_first();
        }
    }

    pub fn is_empty(&self) -> bool {
        self.all.is_empty()
    }

    pub fn total(&self) -> usize {
        self.listed.len()
    }

    pub fn all_count(&self) -> usize {
        self.all.len()
    }

    /// The listed requests from this place on.
    pub fn part(&self, first: usize, count: usize) -> impl Iterator<Item = &Request> {
        let places = self.listed.iter().skip(first).take(count);
        places.map(|place| &self.all[*place])
    }

    pub fn find(&self, id: &str) -> Option<&Request> {
        self.all.iter().find(|request| request.id == id)
    }

    pub fn by_key(&self, key: &str) -> Option<&Request> {
        self.part(0, usize::MAX)
            .find(|request| request.key() == key)
    }

    /// The request with exactly this content.
    pub fn by_tag(&self, tag: &str) -> Option<&Request> {
        self.all.iter().find(|request| request.tag() == tag)
    }

    /// The request that is open, when it is in the list.
    pub fn opened(&self) -> Option<&Request> {
        let open = self.open.as_deref()?;
        self.part(0, usize::MAX).find(|request| request.id == open)
    }

    pub fn open_id(&self) -> Option<&str> {
        self.open.as_deref()
    }

    pub fn place_of_open(&self) -> Option<usize> {
        let open = self.open.as_deref()?;
        self.part(0, usize::MAX)
            .position(|request| request.id == open)
    }

    pub fn open(&mut self, id: &str) {
        self.open = Some(id.into());
    }

    pub fn open_first(&mut self) {
        let first = self.listed.first();
        self.open = first.map(|place| self.all[*place].id.clone());
    }

    pub fn close(&mut self) {
        self.open = None;
    }

    /// News in the list that stands there now: showing it is all it needs. What
    /// the other list has was not seen, and neither was the list behind the one
    /// request that a phone shows. Each with the name of its content.
    pub fn to_mark_read(&self, only_open: bool) -> Vec<(String, String)> {
        let shown = self.part(0, usize::MAX);
        let shown = shown.filter(|it| !only_open || self.open_id() == Some(&it.id));
        Self::unread_news(shown)
    }

    pub fn unread_news<'a>(shown: impl Iterator<Item = &'a Request>) -> Vec<(String, String)> {
        let new = shown.filter(|request| request.reads && !request.read);
        new.map(|request| (request.id.clone(), request.mark.clone()))
            .collect()
    }

    /// Home counts these as read now.
    pub fn were_read<'a>(&mut self, ids: impl Iterator<Item = &'a str>) {
        let ids: BTreeSet<_> = ids.collect();
        for request in &mut self.all {
            if ids.contains(request.id.as_str()) {
                request.read = true;
                request.reads = false;
            }
        }
    }

    /// It has its answer and does not come back.
    pub fn is_gone(&mut self, id: &str) {
        self.gone.insert(id.into());
        self.leave_out(|_, request| request.id == id);
        self.list();
    }

    /// Home still counts what has its answer, and the person does not.
    fn leave_out(&mut self, is_out: impl Fn(&BTreeSet<String>, &Request) -> bool) {
        let (gone, counts) = (&self.gone, &mut self.counts);
        self.all.retain(|request| {
            let out = is_out(gone, request);
            if out {
                counts.pending = counts.pending.saturating_sub(1);
                let waits = u64::from(request.attention);
                counts.attention = counts.attention.saturating_sub(waits);
            }
            !out
        });
    }
}

/// Parts of a text that Home wrote, and the words between them from outside.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Words {
    Homes(String),
    Outside(String),
}

/// One text of a screen has at most 1,000 parts.
const PLACES: usize = 400;

/// Splits a text at the words that somebody else wrote. The first and longest
/// match wins, and direction marks become visible signs in both, so an outside
/// name cannot turn round the words beside it.
pub fn split(text: &str, outside: &[String]) -> Vec<Words> {
    let mut found: Vec<(usize, usize)> = Vec::new();
    for words in outside.iter().filter(|words| !words.is_empty()) {
        found.extend(
            text.match_indices(words.as_str())
                .map(|(at, _)| (at, at + words.len())),
        );
    }
    found.sort_by_key(|(start, end)| (*start, std::cmp::Reverse(*end)));
    let (mut parts, mut cursor) = (Vec::new(), 0);
    for (start, end) in found.into_iter().take(PLACES) {
        if start < cursor {
            continue;
        }
        if start > cursor {
            parts.push(Words::Homes(clean(&text[cursor..start])));
        }
        parts.push(Words::Outside(clean(&text[start..end])));
        cursor = end;
    }
    if cursor < text.len() || parts.is_empty() {
        parts.push(Words::Homes(clean(&text[cursor..])));
    }
    parts
}

/// Direction marks become visible signs, and control characters go.
pub fn clean(text: &str) -> String {
    text.chars()
        .filter(|ch| !ch.is_control() || *ch == '\n' || *ch == '\t')
        .map(|ch| match ch {
            '\u{061C}'
            | '\u{200E}'
            | '\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2066}'..='\u{2069}' => '\u{FFFD}',
            ch => ch,
        })
        .collect()
}

/// The start of a text, at most so many bytes long.
pub fn shorten(text: &str, most: usize) -> String {
    if text.len() <= most {
        return text.into();
    }
    let mut end = most - '…'.len_utf8();
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", text[..end].trim_end())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn part(entries: Value) -> Part {
        Part::read(&json!({ "at": "a", "pending": 2, "attention": 1, "entries": entries }))
    }

    fn entry(id: &str, attention: bool) -> Value {
        let severity = if attention { "attention" } else { "info" };
        json!({ "id": id, "title": id, "body": "x", "severity": severity, "reads": !attention, "mark": "m" })
    }

    fn some(ids: &[(&str, bool)]) -> Requests {
        let mut requests = Requests::default();
        let entries: Vec<_> = ids
            .iter()
            .map(|(id, attention)| entry(id, *attention))
            .collect();
        let part = part(entries.into());
        requests.take(part.requests, part.counts);
        requests
    }

    fn ids(requests: &Requests) -> Vec<&str> {
        requests
            .part(0, usize::MAX)
            .map(|request| request.id.as_str())
            .collect()
    }

    #[test]
    fn an_entry_is_read_with_everything_home_says() {
        let entry = json!({
            "id": "r1", "kind": "contact_request", "title": "Ann wants to add you", "body": "B.",
            "outside": ["Ann"], "severity": "attention", "read": false, "at": 5, "on": 7,
            "site": "https://a.example", "mark": "0123456789abcdef", "dismiss": true,
            "facts": [{ "label": "Owner", "value": "Ann" }, { "label": "Expires", "value": "", "at": 9, "more": true }],
            "answers": [
                { "id": "accept", "label": "Accept", "says": "yes", "asks": true, "look": "primary" },
                { "id": "decline", "label": "Decline", "says": "no", "asks": false, "look": "danger" },
                { "id": "new", "label": "New" }, { "id": "", "label": "No name" }, { "id": "A b", "label": "Odd" },
            ],
            "opens": [{ "label": "Open People", "app": "people", "start": { "did": "x" } }, { "label": "Nothing" }],
            "something": "that this app does not know",
        });
        let request = Request::read(&entry).unwrap();
        assert_eq!(request.outside, ["Ann"]);
        assert!(request.attention && request.dismiss && !request.read && !request.reads);
        assert_eq!(
            (request.at, request.on, request.tag()),
            (5, Some(7), "0123456789ab".to_string())
        );
        assert_eq!(
            request.facts[1],
            Fact {
                label: "Expires".into(),
                at: Some(9),
                more: true,
                ..Fact::default()
            }
        );
        let weights: Vec<_> = request
            .answers
            .iter()
            .map(|answer| (answer.asks, answer.weight))
            .collect();
        // An answer that Home did not mark goes through Home's question.
        assert_eq!(
            weights,
            [
                (true, Weight::Primary),
                (false, Weight::Danger),
                (true, Weight::Plain)
            ]
        );
        assert_eq!(request.opens.len(), 1);
        assert_eq!(request.opens[0].start, json!({ "did": "x" }));
        assert_eq!(Request::read(&json!({ "title": "no id" })), None);
        assert!(part(Value::Null).requests.is_empty());
    }

    #[test]
    fn the_second_list_has_only_what_needs_an_answer() {
        let mut requests = some(&[("a", false), ("b", true), ("c", false), ("d", true)]);
        requests.open("a");
        let version = requests.version;
        requests.show(Filter::Review);
        assert_eq!(ids(&requests), ["b", "d"]);
        assert!(requests.version > version);
        assert_eq!(requests.opened().unwrap().id, "b", "its first one opens");
        requests.open("d");
        requests.show(Filter::All);
        assert_eq!(
            requests.opened().unwrap().id,
            "d",
            "the open one is there too"
        );
        assert_eq!(requests.place_of_open(), Some(3));
    }

    /// Where the list stands alone, what waits for an answer is on top, and what
    /// is settled at the end. Each of the three keeps the order of Home.
    #[test]
    fn what_waits_stands_first_where_the_list_stands_alone() {
        let mut requests = some(&[("done", false), ("a", false), ("b", true), ("c", true)]);
        requests.all[0].settled = true;
        let version = requests.version;
        requests.by_need(true);
        assert_eq!(ids(&requests), ["b", "c", "a", "done"]);
        assert!(requests.version > version);
        requests.by_need(false);
        assert_eq!(ids(&requests), ["done", "a", "b", "c"]);
    }

    /// When the open request ends, no other one takes its place under the
    /// person's hand.
    #[test]
    fn nothing_opens_by_itself_when_the_open_request_ends() {
        let mut requests = some(&[("a", true), ("b", true)]);
        requests.open_first();
        let part = part(json!([entry("b", true)]));
        requests.take(part.requests, part.counts);
        assert!(requests.opened().is_none());
        let one = Counts {
            pending: 1,
            attention: 1,
        };
        requests.counts = one;
        requests.is_gone("b");
        assert_eq!(requests.total(), 0);
        assert_eq!(requests.counts, Counts::default());
        let again = some(&[("b", true)]).all;
        requests.take(again, one);
        assert_eq!(
            requests.counts,
            Counts::default(),
            "nor is it counted, although Home still lists it"
        );
        assert_eq!(
            requests.total(),
            0,
            "a request that has its answer does not come back"
        );
    }

    #[test]
    fn news_is_read_once_it_was_shown_and_keeps_its_sign_until_the_next_look() {
        let mut requests = some(&[("a", false), ("b", true)]);
        assert_eq!(
            requests.to_mark_read(false),
            [("a".to_string(), "m".to_string())],
            "a request that waits is not read by being shown"
        );
        requests.show(Filter::Review);
        assert!(
            requests.to_mark_read(false).is_empty(),
            "what the other list has was not seen"
        );
        requests.show(Filter::All);
        requests.were_read(["a"].into_iter());
        assert!(requests.to_mark_read(false).is_empty());
        let a = requests.find("a").unwrap();
        assert!(a.read && requests.is_new(a));
        requests.forget_new();
        let a = requests.find("a").unwrap();
        assert!(!requests.is_new(a));
        assert!(requests.is_new(requests.find("b").unwrap()));
    }

    #[test]
    fn a_long_name_gets_a_short_key_of_its_own() {
        let long = |end: &str| Request {
            id: format!("{}{end}", "x".repeat(200)),
            ..Request::default()
        };
        let (a, b) = (long("a"), long("b"));
        assert!(a.key().len() <= 128 && a.key() != b.key() && a.key() == long("a").key());
        let short = Request {
            id: "contact-request:h1".into(),
            ..Request::default()
        };
        assert_eq!(short.key(), "contact-request:h1");
    }

    #[test]
    fn words_from_outside_stand_by_themselves() {
        let (home, outside) = (
            |text: &str| Words::Homes(text.into()),
            |text: &str| Words::Outside(text.into()),
        );
        let of = |text: &str, names: &[&str]| {
            split(
                text,
                &names
                    .iter()
                    .map(|name| name.to_string())
                    .collect::<Vec<_>>(),
            )
        };
        assert_eq!(
            of("Ann wants to add you", &["Ann"]),
            [outside("Ann"), home(" wants to add you")]
        );
        assert_eq!(
            of("A asks Ann", &["Ann", "A"]),
            [outside("A"), home(" asks "), outside("Ann")]
        );
        assert_eq!(of("nothing", &["Ann", ""]), [home("nothing")]);
        assert_eq!(of("", &["Ann"]), [home("")]);
        assert_eq!(of("\u{202e}evil\u{7}", &[]), [home("\u{fffd}evil")]);
        assert!(of(&"a b".repeat(5_000), &["a"]).len() <= 1_000);
    }

    #[test]
    fn a_long_text_is_cut_at_a_letter() {
        assert_eq!(shorten("short", 10), "short");
        assert_eq!(shorten("ééééé", 8), "éé…");
        assert!(shorten(&"é".repeat(500), 240).len() <= 240);
    }

    /// Thousands of requests stay quick to list and to page through.
    #[test]
    fn thousands_of_requests_are_listed_in_parts() {
        let entries: Vec<_> = (0..10_000)
            .map(|at| entry(&format!("r{at}"), at % 10 == 0))
            .collect();
        let part = part(entries.into());
        let mut requests = Requests::default();
        requests.take(part.requests, part.counts);
        assert_eq!(requests.total(), 10_000);
        let some: Vec<_> = requests
            .part(9_990, 200)
            .map(|request| request.id.as_str())
            .collect();
        assert_eq!((some.len(), some[0]), (10, "r9990"));
        requests.show(Filter::Review);
        assert_eq!(requests.total(), 1_000);
        assert_eq!(requests.part(999, 5).next().unwrap().id, "r9990");
    }
}
