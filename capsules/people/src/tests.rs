use super::*;
use crate::view::{invite, invited};
use elastos_capsule_os::fake::{drive, FakeHost};
use elastos_capsule_os::{Block, Choice, Item, Span};

const ME: &str = "did:key:z6MkMe";
const ANNA: &str = "contact:aaaaaaaaaaaaaaaaaaaaaaaa";
const ANNA_ID: &str = "did:key:z6MkpTHR8VNsBxYAAWHut2Geadd9jSwuBV8xRoAnwWsdvktH";
const BO: &str = "This is Bo. Their ID ends in z6MkBo. If that is right, send the request.";

fn contact(id: &str, name: &str, relationship: &str) -> Value {
    json!({ "id": id, "name": name, "relationship": relationship,
            "can_message": relationship == "connected", "reachable": true })
}

fn numbered(count: usize) -> Vec<Value> {
    let one = |n: usize| {
        contact(
            &format!("contact:{n:024x}"),
            &format!("Person {n}"),
            "connected",
        )
    };
    (0..count).map(one).collect()
}

/// Home's answer with these contacts, as Home counts them.
fn picture(seen: &str, contacts: Vec<Value>) -> Value {
    let connected =
        |it: &&Value| it["relationship"] == "connected" || it["relationship"] == "conversation";
    json!({
        "seen": seen, "find": "", "id": ME, "requests": 0,
        "profile": { "state": "ready", "name": "Owner" },
        "contacts": { "all": contacts.len(), "connected": contacts.iter().filter(connected).count(), "found": contacts.len(), "rows": contacts },
        "public": { "configured": true, "enabled": false, "status": "off", "message": "Public is off." },
    })
}

fn ok(data: Value) -> Result<Vec<u8>, HostError> {
    Ok(json!({ "status": "ok", "data": data })
        .to_string()
        .into_bytes())
}

fn refused(message: &str) -> Result<Vec<u8>, HostError> {
    Ok(
        json!({ "status": "error", "code": "refused", "message": message })
            .to_string()
            .into_bytes(),
    )
}

/// The session that opened the app is over.
fn over() -> Result<Vec<u8>, HostError> {
    let told = json!({ "status": "error", "code": "denied", "message": "this app was not opened from Home" });
    Ok(told.to_string().into_bytes())
}

struct Shown {
    app: People,
    home: FakeHost,
}

impl Shown {
    /// The app after Home answered its first question with `first`.
    fn new(first: Value) -> Self {
        let mut it = Self {
            app: People::default(),
            home: FakeHost::new(),
        };
        it.will("summary", ok(first));
        it.does(Event::Opened);
        it
    }

    fn will(&mut self, operation: &str, answer: Result<Vec<u8>, HostError>) {
        self.home
            .answers
            .entry(operation.into())
            .or_default()
            .push_back(answer);
    }

    fn does(&mut self, event: Event) {
        drive(self.app.on_event(event, &mut self.home)).unwrap();
        self.page();
    }

    /// The person sends this, and Home shows `after` when the app looks again.
    fn does_and_sees(&mut self, event: Event, after: Value) {
        self.will("summary", ok(after));
        self.does(event);
    }

    fn press(&mut self, action: &str) {
        assert!(
            self.actions().iter().any(|it| it == action),
            "no button {action}: {:?}",
            self.actions()
        );
        self.does(Event::Pressed(action.into()));
    }

    fn types(&mut self, action: &str, text: &str) -> Event {
        assert!(
            self.actions().iter().any(|it| it == action),
            "no field {action}"
        );
        Event::TextSubmitted {
            action: action.into(),
            text: text.into(),
        }
    }

    /// Every screen of every test has to be one that Home accepts.
    fn page(&self) -> Document {
        self.app.screen().expect("a screen inside Home's limits")
    }

    fn actions(&self) -> Vec<String> {
        let page = self.page();
        page.blocks().iter().filter_map(action).collect()
    }

    fn text(&self) -> String {
        self.page()
            .blocks()
            .iter()
            .map(words)
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn asked(&self, operation: &str) -> Vec<Value> {
        let calls = self
            .home
            .calls
            .iter()
            .filter(|call| call.operation == operation);
        calls
            .map(|call| serde_json::from_slice(&call.params).unwrap())
            .collect()
    }
}

fn action(block: &Block) -> Option<String> {
    match block {
        Block::Button(control) | Block::Composer(control) | Block::Choice { control, .. } => {
            Some(control.0.clone())
        }
        Block::ModalConfirm(confirm) => Some(confirm.0 .0.clone()),
        _ => None,
    }
}

fn joined(spans: &[Span]) -> String {
    let text = |span: &Span| match span {
        Span::Plain(text) | Span::Strong(text) | Span::Emphasis(text) | Span::Code(text) => {
            text.clone()
        }
    };
    read(&spans.iter().map(text).collect::<String>())
}

/// Home's page takes the marks around a name away.
fn read(text: &str) -> String {
    text.replace(['\u{2068}', '\u{2069}'], "")
}

fn words(block: &Block) -> String {
    match block {
        Block::Heading { spans, .. } | Block::Paragraph { spans } => joined(spans),
        Block::Button(control) | Block::Composer(control) => format!("[{}]", joined(&control.1)),
        Block::Choice { control, state } => format!("[{} {state:?}]", joined(&control.1)),
        Block::ModalConfirm(confirm) => {
            format!("[{} ? {}]", joined(&confirm.0 .1), joined(&confirm.1))
        }
        Block::Code { text } => text.clone(),
        Block::Table(table) => table
            .1
            .iter()
            .map(|row| read(&row.join(" | ")))
            .collect::<Vec<_>>()
            .join("\n"),
        Block::List { items, .. } => {
            let line = |item: &Item| match item {
                Item::Spans(spans) => joined(spans),
                Item::Blocks(_) => String::new(),
            };
            items.iter().map(line).collect::<Vec<_>>().join("\n")
        }
        _ => String::new(),
    }
}

#[test]
fn it_shows_a_screen_before_home_answers_and_asks_for_exactly_two_rights() {
    let app = People::default();
    assert!(!app.screen().unwrap().blocks().is_empty());
    let it = Shown::new(picture("1", vec![contact(ANNA, "Anna", "connected")]));
    let grants: Vec<_> = it
        .home
        .grants()
        .iter()
        .map(|it| (it.resource.as_str(), it.actions[0].as_str()))
        .collect();
    assert_eq!(grants, [(EVERYTHING, "read"), (EVERYTHING, "write")]);
    assert_eq!(it.asked("summary"), [json!({ "find": "" })]);
    let text = it.text();
    for wanted in [
        "Contacts (1)",
        "[Anna · Online now]",
        "[Invite someone]",
        "[Your Profile]",
        "[Public]",
    ] {
        assert!(text.contains(wanted), "{wanted}: {text}");
    }
}

#[test]
fn no_screen_names_a_technical_word_or_says_more_than_home_can_show() {
    let mut picture = picture("1", vec![contact(ANNA, "Anna", "connected")]);
    picture["requests"] = json!(3);
    picture["public"] = json!({ "configured": true, "enabled": true, "status": "visible",
        "message": "Public is on.", "all": 1, "rows": [{ "id": "0123456789abcdef0123456789abcdef", "name": "Bo", "status": "visible" }] });
    let mut it = Shown::new(picture);
    let mut seen = it.text();
    for (go, back) in [
        ("view.add", "view.contacts"),
        ("view.profile", "view.contacts"),
        ("view.public", "view.contacts"),
    ] {
        it.press(go);
        seen += &it.text();
        it.press(back);
    }
    it.press("person.aaaaaaaaaaaaaaaaaaaaaaaa");
    seen += &it.text();
    for word in [
        "Internet", "internet", "network", "Carrier", "DID", "peer", "Runtime",
    ] {
        assert!(!seen.contains(word), "{word}: {seen}");
    }
}

#[test]
fn a_new_person_starts_with_their_profile() {
    let mut first = picture("1", vec![]);
    first["id"] = json!("");
    first["profile"] = json!({ "state": "setup", "suggested": "Owner" });
    let mut it = Shown::new(first.clone());
    assert!(it.text().contains("Create your Profile"), "{}", it.text());
    it.will("profile", ok(json!({ "message": "Profile created." })));
    it.will("summary", ok(picture("2", vec![])));
    it.press("name.suggested");
    assert_eq!(it.asked("profile"), [json!({ "name": "Owner" })]);
    for wanted in ["Profile created.", "Your name: Owner", ME] {
        assert!(it.text().contains(wanted), "{wanted}: {}", it.text());
    }
    // Where the person went themselves, the app leaves them.
    let mut it = Shown::new(first.clone());
    it.press("view.contacts");
    it.does(Event::News(ok(first)));
    assert!(it.text().contains("No contacts yet."), "{}", it.text());
}

#[test]
fn a_profile_that_cannot_be_read_offers_no_change() {
    let mut broken = picture("1", vec![]);
    broken["profile"] = json!({ "state": "unavailable" });
    broken["id"] = json!("");
    let it = Shown::new(broken);
    assert!(
        it.text().contains("Profile could not be verified."),
        "{}",
        it.text()
    );
    assert_eq!(it.actions(), ["view.contacts"]);
}

#[test]
fn a_refused_name_is_told_in_homes_words_and_the_old_one_stays() {
    let mut it = Shown::new(picture("1", vec![]));
    it.press("view.contacts");
    it.press("view.profile");
    it.will("profile", refused("Choose a shorter name."));
    let typed = it.types("name", "  far too long  ");
    it.does_and_sees(typed, picture("1", vec![]));
    assert_eq!(it.asked("profile"), [json!({ "name": "far too long" })]);
    assert!(it.text().contains("Choose a shorter name."));
    assert!(it.text().contains("Your name: Owner"));
}

#[test]
fn only_a_connected_friend_has_a_profile_id_to_copy() {
    for relationship in ["connected", "requested", "removed"] {
        let mut row = contact(ANNA, "Anna", relationship);
        row["public_id"] = json!(ANNA_ID);
        let mut it = Shown::new(picture("1", vec![row]));
        assert!(!it.text().contains(ANNA_ID));
        it.press("person.aaaaaaaaaaaaaaaaaaaaaaaa");
        let page = it.page();
        let ids: Vec<_> = page
            .blocks()
            .iter()
            .filter_map(|block| match block {
                Block::Code { text } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        if relationship == "connected" {
            assert_eq!(ids, [ANNA_ID]);
        } else {
            assert!(ids.is_empty());
        }
    }
}

#[test]
fn a_friends_id_needs_a_key_and_is_clean_in_both_blocks() {
    let show = |id: &str| {
        let mut row = contact(ANNA, "Anna", "connected");
        row["public_id"] = json!(id);
        let mut it = Shown::new(picture("1", vec![row]));
        it.press("person.aaaaaaaaaaaaaaaaaaaaaaaa");
        it.page()
    };
    for id in ["did:key:", "did:key:other"] {
        assert!(!show(id)
            .blocks()
            .iter()
            .any(|b| matches!(b, Block::Code { .. })));
    }
    let page = show("did:key:z6Mk\u{202e}Bo");
    assert!(page.blocks().iter().any(|block| {
        matches!(block, Block::Paragraph { spans } if joined(spans) == "z6Mk\u{fffd}Bo")
    }));
    assert!(page.blocks().iter().any(|block| {
        matches!(block, Block::Code { text } if text == "did:key:z6Mk\u{fffd}Bo")
    }));
}

#[test]
fn each_relationship_has_one_status_and_only_a_contact_can_be_removed() {
    let mut late = contact("contact:b", "Bo", "requested");
    late["undelivered"] = json!(true);
    let mut offline = contact("contact:c", "Cy", "connected");
    offline["reachable"] = json!(false);
    let mut unsaid = contact("contact:d", "Di", "connected");
    unsaid["reachable"] = Value::Null;
    let rows = [
        (contact(ANNA, "Anna", "connected"), "Online now", true),
        (offline, "", true),
        (unsaid, "", true),
        (late, "Not delivered", false),
        (
            contact("contact:e", "Ed", "requested"),
            "Request sent",
            false,
        ),
        (contact("contact:f", "Fe", "declined"), "Declined", false),
        (contact("contact:g", "Gu", "removed"), "Removed", false),
        (
            contact("contact:h", "Ha", "removed_you"),
            "No longer connected",
            false,
        ),
        (
            contact("contact:i", "Io", "conversation"),
            "In conversation",
            false,
        ),
        (
            contact("contact:j", "Jo", "adopted"),
            "Unknown state (adopted)",
            false,
        ),
        (contact("contact:k", "Ka", ""), "Unknown state", false),
    ];
    for (row, status, connected) in rows {
        let (id, name) = (
            row["id"].as_str().unwrap().to_string(),
            row["name"].as_str().unwrap().to_string(),
        );
        let mut it = Shown::new(picture("1", vec![row]));
        let label = if status.is_empty() {
            format!("[{name}]")
        } else {
            format!("[{name} · {status}]")
        };
        assert!(it.text().contains(&label), "{label}: {}", it.text());
        it.press(&format!("person.{}", key(&id)));
        assert!(it.text().contains(status) && it.text().contains(&name));
        let remove = format!("remove.{}", key(&id));
        let message = format!("open.chat-room.{}", key(&id));
        assert_eq!(it.actions().contains(&remove), connected, "{name}");
        assert_eq!(it.actions().contains(&message), connected, "{name}");
    }
}

/// A contact with a new key: the page says why nothing goes out, whom to ask
/// and what to type, and sends just that contact's digits.
#[test]
fn a_contact_with_a_new_key_waits_for_the_digits() {
    let anna = contact(ANNA, "Anna", "on_hold");
    let bo = contact("contact:bbbbbbbbbbbbbbbbbbbbbbbb", "Bo", "connected");
    let mut it = Shown::new(picture("1", vec![anna.clone(), bo.clone()]));
    assert!(it.text().contains("[Anna · New key: confirm it]"));
    it.press("person.bbbbbbbbbbbbbbbbbbbbbbbb");
    assert!(!it.actions().iter().any(|it| it.starts_with("digits.")));
    it.does(Event::Pressed("view.contacts".into()));
    it.press("person.aaaaaaaaaaaaaaaaaaaaaaaa");
    let actions = it.actions();
    assert!(!actions.iter().any(|it| it.starts_with("open.")));
    assert!(actions.contains(&"remove.aaaaaaaaaaaaaaaaaaaaaaaa".into()));
    assert!(it.text().contains("do not ask in Chat"), "{}", it.text());

    let field = "digits.aaaaaaaaaaaaaaaaaaaaaaaa";
    it.will("confirm", refused("Type all 24 digits."));
    let typed = it.types(field, "1234");
    it.does_and_sees(typed, picture("1", vec![anna, bo.clone()]));
    assert!(it.text().contains("Type all 24 digits."), "{}", it.text());
    it.will("confirm", ok(json!({ "message": "That is Anna's key." })));
    let typed = it.types(field, " 1111 2222 3333 4444 5555 6666 ");
    let after = vec![contact(ANNA, "Anna", "connected"), bo];
    it.does_and_sees(typed, picture("2", after));
    assert_eq!(
        it.asked("confirm"),
        [
            json!({ "contact": ANNA, "digits": "1234" }),
            json!({ "contact": ANNA, "digits": "1111 2222 3333 4444 5555 6666" }),
        ]
    );
    assert!(it.text().contains("That is Anna's key."), "{}", it.text());
    assert!(!it.actions().contains(&field.into()));
}

/// Whoever exchanged their key hands out an ID in two parts. Both have to reach
/// Home: the first part names the key, and no thief has it.
#[test]
fn an_id_in_two_parts_stays_whole() {
    let id = "did:key:z6MkNew#z6MkBo";
    for text in [id.to_string(), invite("Bo", id), format!("({id})")] {
        assert_eq!(invited(&text), Some(id), "{text}");
    }
    assert_eq!(invited("did:key:z6MkNew#z6MkBo did:key:z6MkBo"), None);
    let handed = |id: &str| wanted(json!({ "did": id }).to_string().as_bytes());
    assert_eq!(handed(id).as_deref(), Some(id));
    for bad in [
        "did:key:z6MkNew#",
        "did:key:z#z6MkBo",
        "did:key:z6MkNew#z6#z7",
    ] {
        assert_eq!(handed(bad), None, "{bad}");
    }
}

/// What Home says about a contact's new ID ends with what the person has to
/// compare, so nothing of it is cut off, however long the name is.
#[test]
fn a_long_answer_of_home_is_shown_to_its_end() {
    let name = "N".repeat(64);
    let says = |what: &str| {
        format!("{name} {what} Their ID ends in ta2doK, and the key in it ends in z6MkBo. If both are right, send the request.")
    };
    for who in [
        says("is already a contact, but not with this key. Call them and ask whether it is theirs. You cannot write to each other until their Home shows it."),
        says("is on hold until their new key is confirmed. Call them and ask whether it is the one in this ID."),
        says("already asked to connect, but not with this key. Call them and ask which one is theirs."),
    ] {
        for new in [true, false] {
            let mut it = Shown::new(picture("1", vec![]));
            it.will("look", ok(json!({ "message": who, "new": new })));
            let pasted = it.types("add", "did:key:z6MkNew#z6MkBo");
            it.does(pasted);
            assert!(it.text().contains(&who), "{}", it.text());
        }
    }
    // More than Home allows in one text would end the app.
    let mut it = Shown::new(picture("1", vec![]));
    it.will("look", refused(&"\u{202e}é".repeat(400)));
    let pasted = it.types("add", "did:key:z6MkNew#z6MkBo");
    it.does(pasted);
    assert!(
        it.text().contains(&"\u{fffd}é".repeat(200)),
        "{}",
        it.text()
    );
}

/// A request sent by ID, before this Home has their Profile.
#[test]
fn a_request_without_a_name_shows_its_status_once() {
    let it = Shown::new(picture("1", vec![contact(ANNA, " ", "requested")]));
    assert!(it.text().contains("[Request sent]"), "{}", it.text());
    assert_eq!(it.text().matches("Request sent").count(), 1);
    // A request is not a contact yet.
    assert!(it.text().contains("Contacts (0)"), "{}", it.text());

    let mut rows = numbered(6);
    rows.push(contact(ANNA, " ", "requested"));
    let it = Shown::new(picture("2", rows));
    assert!(it.text().contains("Contacts (6)"));
    assert!(it.text().contains("Person 0 | Online now"), "{}", it.text());
    assert!(it.text().contains("\n | Request sent"), "{}", it.text());
    assert_eq!(
        it.text().matches("Request sent").count(),
        1,
        "{}",
        it.text()
    );
}

/// A name that holds a mark for the direction of writing turns no words around:
/// the mark is shown as a sign, and the name is a piece of its own in the question.
#[test]
fn a_name_from_outside_stays_in_its_place() {
    let spoof = "invoice_\u{202e}fdp.exe";
    let mut it = Shown::new(picture("1", vec![contact(ANNA, spoof, "connected")]));
    assert!(
        it.text().contains("invoice_\u{fffd}fdp.exe"),
        "{}",
        it.text()
    );
    it.press("person.aaaaaaaaaaaaaaaaaaaaaaaa");
    assert!(!it.text().contains('\u{202e}'), "{}", it.text());
    let screen = it.app.screen().unwrap();
    let asked = screen.blocks().iter().find_map(|block| match block {
        Block::ModalConfirm(asked) => Some(asked.1.clone()),
        _ => None,
    });
    let pieces = [
        "Remove ",
        "\u{2068}invoice_\u{fffd}fdp.exe\u{2069}",
        " from People?",
    ];
    assert_eq!(asked.unwrap(), pieces.map(|text| Span::Plain(text.into())));
}

#[test]
fn removing_asks_first_and_removes_that_contact_only() {
    let anna = contact(ANNA, "Anna", "connected");
    let bo = contact("contact:bbbbbbbbbbbbbbbbbbbbbbbb", "Bo", "connected");
    let mut it = Shown::new(picture("1", vec![anna, bo.clone()]));
    it.press("person.aaaaaaaaaaaaaaaaaaaaaaaa");
    assert!(
        it.text().contains("[Remove ? Remove Anna from People?]"),
        "{}",
        it.text()
    );
    // A press is not the answer to the question.
    it.does(Event::Pressed("remove.aaaaaaaaaaaaaaaaaaaaaaaa".into()));
    assert!(it.asked("remove").is_empty());
    it.will("remove", ok(json!({ "message": "Removed from People." })));
    it.does_and_sees(
        Event::Confirmed("remove.aaaaaaaaaaaaaaaaaaaaaaaa".into()),
        picture("2", vec![bo]),
    );
    assert_eq!(it.asked("remove"), [json!({ "contact": ANNA })]);
    assert!(
        it.text().contains("Removed from People.") && !it.text().contains("Anna"),
        "{}",
        it.text()
    );
    // Somebody who is gone already.
    it.does(Event::Confirmed("remove.aaaaaaaaaaaaaaaaaaaaaaaa".into()));
    assert_eq!(it.asked("remove").len(), 1);
    assert!(it.text().contains("no longer in your contacts"));
}

#[test]
fn a_change_that_succeeds_keeps_its_words_when_the_refresh_fails() {
    let anna = contact(ANNA, "Anna", "connected");
    let bo = contact("contact:bbbbbbbbbbbbbbbbbbbbbbbb", "Bo", "connected");
    let mut it = Shown::new(picture("1", vec![anna, bo]));
    it.press("person.aaaaaaaaaaaaaaaaaaaaaaaa");
    it.will("remove", ok(json!({ "message": "Removed from People." })));
    it.will("summary", Err(HostError::Timeout("deadline".into())));
    it.does(Event::Confirmed("remove.aaaaaaaaaaaaaaaaaaaaaaaa".into()));
    assert!(it.text().contains("Removed from People."), "{}", it.text());
    assert!(
        it.text().contains("What you see may be old."),
        "{}",
        it.text()
    );
    assert!(
        it.text().contains("Anna"),
        "the last picture stays: {}",
        it.text()
    );
    for _ in 0..FAILURES {
        it.does(Event::News(Err(HostError::Timeout("deadline".into()))));
    }
    assert!(it.text().contains("Removed from People."));
    assert_eq!(it.text().matches(OLD).count(), 1);
    it.does(Event::News(ok(picture("2", vec![]))));
    assert!(!it.text().contains(OLD));
}

/// Whoever is blocked is no contact. They have a list, and a way out of it.
#[test]
fn blocked_people_stand_apart_and_are_let_in_again() {
    const BO: &str = "contact:bbbbbbbbbbbbbbbbbbbbbbbb";
    let anna = || contact(ANNA, "Anna", "connected");
    let with = |seen: &str, contacts: Vec<Value>, all: usize, shown: bool| {
        let mut picture = picture(seen, contacts);
        picture["blocked"] = json!({ "all": all, "shown": shown });
        picture
    };
    let blocked = || with("2", vec![contact(BO, "Bo", "blocked")], 1, true);
    let mut it = Shown::new(with("1", vec![anna()], 1, false));
    assert!(it.text().contains("Contacts (1)"), "{}", it.text());
    assert!(!it.text().contains("Bo"), "{}", it.text());

    it.will("summary", ok(blocked()));
    it.press("view.blocked");
    let asked = json!({ "find": "", "blocked": true });
    assert_eq!(it.asked("summary").pop(), Some(asked));
    assert!(it.text().contains("Blocked (1)"), "{}", it.text());
    let person = "person.bbbbbbbbbbbbbbbbbbbbbbbb";
    assert_eq!(it.actions(), [person, "view.contacts"]);
    let known: Value = serde_json::from_slice(&it.app.news().unwrap().call.params).unwrap();
    assert_eq!(known, json!({ "seen": "2", "find": "", "blocked": true }));
    // The answer to a question from before.
    it.does(Event::News(ok(with("1", vec![anna()], 1, false))));
    assert_eq!(it.actions(), [person, "view.contacts"]);

    it.press(person);
    let unblock = "unblock.bbbbbbbbbbbbbbbbbbbbbbbb";
    assert_eq!(it.actions(), [unblock, "view.blocked"]);
    it.will("unblock", refused("Could not complete that. Try again."));
    it.will("summary", ok(blocked()));
    it.press(unblock);
    assert!(it.text().contains("Could not complete"), "{}", it.text());
    it.will("unblock", ok(json!({ "message": "You unblocked Bo." })));
    it.will("summary", ok(with("3", vec![], 0, true)));
    it.press(unblock);
    assert_eq!(it.asked("unblock"), vec![json!({ "contact": BO }); 2]);
    for told in ["You unblocked Bo.", "You have blocked nobody."] {
        assert!(it.text().contains(told), "{told}: {}", it.text());
    }
    it.does(Event::Pressed(unblock.into()));
    assert!(it.text().contains("not blocked") && it.asked("unblock").len() == 2);

    let both = vec![anna(), contact(BO, "Bo", "connected")];
    it.will("summary", ok(with("4", both, 0, false)));
    it.press("view.contacts");
    assert_eq!(it.asked("summary").pop(), Some(json!({ "find": "" })));
    assert!(it.text().contains("Contacts (2)"), "{}", it.text());
    assert!(!it.actions().contains(&"view.blocked".to_string()));
}

#[test]
fn adding_by_id_shows_homes_answer_and_sends_one_request() {
    let mut it = Shown::new(picture("1", vec![]));
    for (answer, told) in [
        (ok(json!({ "message": "Request sent." })), "Request sent."),
        (refused("That's your own ID."), "That's your own ID."),
        (Err(HostError::Timeout("deadline".into())), SILENT),
    ] {
        // Who it is comes first, and nothing is sent before the person says so.
        it.will("look", ok(json!({ "message": BO, "new": true })));
        let typed = it.types("add", " did:key:z6MkBo ");
        let sent = it.asked("add").len();
        it.does(typed);
        assert!(it.text().contains(BO), "{}", it.text());
        assert_eq!(it.asked("add").len(), sent);
        it.will("add", answer);
        it.will("summary", ok(picture("1", vec![])));
        it.press("add.wanted");
        assert!(it.text().contains(told), "{told}: {}", it.text());
        assert!(!it.text().contains("deadline"));
    }
    assert_eq!(it.asked("add"), vec![json!({ "id": "did:key:z6MkBo" }); 3]);
    assert_eq!(it.asked("look"), vec![json!({ "id": "did:key:z6MkBo" }); 3]);
}

/// With numbers on, the same field takes a number, and the person's own one is
/// beside their ID. Falsifiers: show the number without `number`; keep the old
/// words of the field.
#[test]
fn a_number_adds_somebody_and_the_own_one_is_shown() {
    let mut it = Shown::new(picture("1", vec![]));
    assert!(!it.text().contains("Number"), "{}", it.text());
    let mut on = picture("2", vec![]);
    on["numbers"] = json!(true);
    it.does(Event::News(ok(on.clone())));
    assert!(it.text().contains("type an Elastos Number"));
    assert!(!it.text().contains("reach you by"), "{}", it.text());
    on["number"] = json!("2718-2814");
    on["seen"] = json!("3");
    it.does(Event::News(ok(on)));
    assert!(it.text().contains("2718-2814"), "{}", it.text());

    // The end of the ID stands last, also after a long warning.
    let who = "3141-5927 belongs to somebody who calls themselves Bo. Take care: it is nearly 3141-5972, the number of Somebody With A Long Name Of Sixty Letters Which Is As Long As It Gets. Their ID ends in aBcDeF. If that is right, send the request.";
    let seen = json!({ "message": who, "new": true, "person": "ab12" });
    it.will("look", ok(seen));
    let typed = it.types("add", "3141 5927");
    it.does(typed);
    assert!(it.text().contains(who), "{}", it.text());
    it.will("add", ok(json!({ "message": "Request sent." })));
    it.will("summary", ok(picture("4", vec![])));
    it.press("add.wanted");
    // Home asks nobody by a number without the one who was seen.
    assert_eq!(it.asked("look"), [json!({ "id": "3141 5927" })]);
    let sent = json!({ "id": "3141 5927", "person": "ab12" });
    assert_eq!(it.asked("add"), [sent]);
}

/// What a person typed is there to be mended, whatever Home could not do with
/// it. Falsifiers: keep nothing in `text`, in `pressed` or in `rename`; keep it
/// after it was used; ask for somebody whom Home did not name.
#[test]
fn what_home_could_not_use_stands_above_its_field() {
    let mut on = picture("1", vec![]);
    on["numbers"] = json!(true);
    let mut it = Shown::new(on.clone());
    // Home's page looks for the text right above the field.
    let above = |it: &Shown, field: &str| {
        let page = it.page();
        let at = page
            .blocks()
            .iter()
            .position(|it| action(it).as_deref() == Some(field));
        match &page.blocks()[at.expect("the field") - 1] {
            Block::Code { text } => Some(text.clone()),
            _ => None,
        }
    };
    let silent = || Err(HostError::Timeout("deadline".into()));
    for (typed, answer) in [
        ("1234 5687", refused("This number has a typing mistake.")),
        ("1234-5678", refused("Nobody has this number.")),
        ("3141 5927", silent()),
    ] {
        it.will("look", answer);
        let event = it.types("add", typed);
        it.does(event);
        assert_eq!(above(&it, "add").as_deref(), Some(typed));
        assert!(!it.actions().contains(&"add.wanted".to_string()));
    }
    // The person behind the number was seen, and it is another one by now.
    let who = json!({ "message": BO, "new": true, "person": "ab12" });
    it.will("look", ok(who.clone()));
    let event = it.types("add", "3141 5927");
    it.does(event);
    it.will("add", refused("This number has changed since. Look again."));
    it.will("summary", ok(on.clone()));
    it.press("add.wanted");
    let sent = json!({ "id": "3141 5927", "person": "ab12" });
    assert_eq!(it.asked("add"), std::slice::from_ref(&sent));
    assert!(it.text().contains("has changed since"), "{}", it.text());
    assert_eq!(above(&it, "add").as_deref(), Some("3141 5927"));
    // Another app names somebody. That uses nothing that the person typed.
    it.will("look", ok(json!({ "message": BO, "new": true })));
    it.does(Event::Message(
        json!({ "did": "did:key:z6MkCy" }).to_string().into_bytes(),
    ));
    it.press("add.other");
    assert_eq!(above(&it, "add").as_deref(), Some("3141 5927"));
    // Used, it is gone, and so is the one who was seen.
    it.will("look", ok(who));
    let event = it.types("add", "3141 5927");
    it.does(event);
    it.will("add", ok(json!({ "message": "Request sent." })));
    it.will("summary", ok(on.clone()));
    it.press("add.wanted");
    assert_ne!(above(&it, "add").as_deref(), Some("3141 5927"));
    it.will("look", ok(json!({ "message": BO, "new": true })));
    let event = it.types("add", "did:key:z6MkBo");
    it.does(event);
    it.will("add", ok(json!({ "message": "Request sent." })));
    it.will("summary", ok(on.clone()));
    it.press("add.wanted");
    assert_eq!(
        it.asked("add")[1..],
        [sent, json!({ "id": "did:key:z6MkBo" })]
    );

    it.press("view.contacts");
    it.press("view.profile");
    for (answer, kept) in [
        (refused("Choose another name."), Some("Me/You")),
        (ok(json!({ "message": "Profile saved." })), None),
    ] {
        it.will("profile", answer);
        it.will("summary", ok(on.clone()));
        let event = it.types("name", "Me/You");
        it.does(event);
        assert_eq!(above(&it, "name").as_deref(), kept);
    }
    // A long one is all there, with a sign for what no screen takes.
    let long = "Bo ".repeat(60);
    let long = long.trim();
    for (typed, shown) in [(long, long), ("Bo\nCy\u{202e}", "Bo Cy\u{fffd}")] {
        // What Home says is all there too.
        let why = format!("{}Choose another name.", "Not this one. ".repeat(20));
        it.will("profile", refused(&why));
        it.will("summary", ok(on.clone()));
        let event = it.types("name", typed);
        it.does(event);
        assert_eq!(above(&it, "name").as_deref(), Some(shown));
        assert!(it.text().contains(&why), "{}", it.text());
    }
}

/// A friend with the same keeper finds somebody by the number alone. Falsifiers:
/// leave the number out of the sentence; say it while Home does not know.
#[test]
fn nobody_is_told_that_only_the_invite_leads_to_them_when_a_number_does() {
    let mut on = picture("1", vec![]);
    on["numbers"] = json!(true);
    for (number, unknown, told) in [
        (
            "",
            false,
            Some("Only people with your invite can find you."),
        ),
        (
            "2718-2814",
            false,
            Some("Only people with your invite or your number can find you."),
        ),
        ("", true, None),
    ] {
        on["number"] = json!(number);
        on["number_unknown"] = json!(unknown);
        let text = Shown::new(on.clone()).text();
        let said = text.lines().find(|line| line.starts_with("Only people"));
        assert_eq!(said, told, "{text}");
    }
}

/// Home knows of some IDs at once that there is nobody to ask.
#[test]
fn an_id_that_needs_no_request_offers_none() {
    let mut it = Shown::new(picture("1", vec![]));
    for (answer, told, offered) in [
        (refused("That isn't a person's ID."), "a person's ID", false),
        (
            ok(json!({ "message": "That's your own ID.", "new": false })),
            "That's your own ID.",
            false,
        ),
        // Home may still know who it is, so the person can go on.
        (Err(HostError::Timeout("deadline".into())), SILENT, true),
        (ok(json!({ "message": BO, "new": true })), BO, true),
    ] {
        it.will("look", answer);
        let typed = it.types("add", "did:key:z6MkBo");
        it.does(typed);
        assert!(it.text().contains(told), "{told}: {}", it.text());
        let actions = it.actions();
        assert_eq!(actions.contains(&"add.wanted".to_string()), offered);
        assert_eq!(actions.contains(&"add".to_string()), !offered);
        // What was said about one ID is never beside another.
        if offered {
            it.press("add.other");
            assert!(!it.text().contains(BO), "{}", it.text());
        }
    }
    assert!(it.asked("add").is_empty());
}

#[test]
fn nobody_can_be_added_before_there_is_a_profile() {
    let mut first = picture("1", vec![]);
    first["id"] = json!("");
    let it = Shown::new(first);
    assert_eq!(it.actions(), ["view.profile", "view.contacts"]);
}

/// A Home without a network has nobody to write to. It promises no invite.
#[test]
fn a_home_without_other_homes_offers_no_invite() {
    let mut alone = picture("1", vec![]);
    alone["public"] =
        json!({ "configured": false, "message": "Public isn’t available on this Home." });
    let it = Shown::new(alone.clone());
    let text = it.text();
    assert!(text.contains("no way to other people's Homes"), "{text}");
    // The Profile and the contacts are there all the same.
    assert!(text.contains("Contacts (0)"), "{text}");
    assert_eq!(it.actions(), ["view.profile", "view.public"]);
    alone["contacts"] = picture("1", numbered(1))["contacts"].clone();
    let some = Shown::new(alone);
    assert!(some.text().contains("Person 0"), "{}", some.text());
    assert!(!some.actions().contains(&"view.add".to_string()));
    for promise in [
        "Invite",
        "Let them scan this",
        "invites you",
        "Paste it here",
        "did:key:",
    ] {
        assert!(!text.contains(promise), "{promise}: {text}");
    }
}

/// A connected Home offers no invite either before there is a Profile, and
/// then it is the Profile that is missing, not the way to other Homes. Whether
/// there is such a way is not known yet, so nothing is promised.
#[test]
fn a_missing_profile_is_not_told_as_a_home_without_other_homes() {
    for (state, wanted) in [
        ("setup", "Create your Profile first."),
        ("unavailable", "Profile could not be verified."),
    ] {
        let mut first = picture("1", vec![]);
        first["id"] = json!("");
        first["profile"] = json!({ "state": state, "suggested": "Owner" });
        first["public"] =
            json!({ "configured": false, "message": "Public isn’t available on this Home." });
        let mut it = Shown::new(first);
        for page in ["view.contacts", "view.public"] {
            it.press(page);
            let text = it.text();
            assert!(text.contains(wanted), "{state} {page}: {text}");
            for wrong in [
                "no way to other people's Homes",
                "isn’t available",
                "you can add",
            ] {
                assert!(!text.contains(wrong), "{state} {page}: {text}");
            }
        }
    }
}

/// The first thing a person without contacts sees is what brings the first one.
#[test]
fn the_invite_is_there_at_once_and_holds_the_id_in_a_message() {
    let it = Shown::new(picture("1", vec![]));
    let text = it.text();
    for wanted in [
        "Invite someone you know",
        "Let them scan this, or send it. Accept their request in Inbox, then you can write.",
        "Owner invites you to write to each other on Home.",
        "Open People on your Home and paste this message:\ndid:key:z6MkMe",
        "Did you get an invite?",
        "Only people with your invite can find you.",
    ] {
        assert!(text.contains(wanted), "{wanted}: {text}");
    }
    // Whoever has contacts sees them first, and a request is not hidden.
    let some = Shown::new(picture("1", vec![contact(ANNA, "Anna", "connected")]));
    assert!(some.text().contains("Contacts (1)"), "{}", some.text());
    let mut asked = picture("1", vec![]);
    asked["requests"] = json!(1);
    let asked = Shown::new(asked);
    assert!(asked.text().contains("1 contact request waiting in Inbox."));
    // Nobody is told that they are hidden when others can see them.
    for (part, on) in [
        ("public", json!({ "configured": true, "enabled": true })),
        ("in_community", json!(true)),
    ] {
        let mut seen = picture("1", vec![]);
        seen[part] = on;
        let text = Shown::new(seen).text();
        assert!(text.contains("Invite someone you know"), "{part}: {text}");
        assert!(
            !text.contains("Only people with your invite"),
            "{part}: {text}"
        );
    }
}

#[test]
fn dismissing_an_invite_leaves_the_field_ready_for_somebody_else() {
    for action in ["add.other", "view.contacts"] {
        let mut it = Shown::new(picture("1", vec![]));
        it.will("look", ok(json!({ "message": BO, "new": true })));
        let event = it.types("add", &invite("Bo", "did:key:z6MkBo"));
        it.does(event);
        it.press(action);
        if action == "view.contacts" {
            it.press("view.add");
        }
        assert!(it.actions().contains(&"add".to_string()));
        assert!(
            !it.text().contains("did:key:z6MkBo"),
            "{action}: {}",
            it.text()
        );
        assert!(it.asked("add").is_empty());
        if action == "add.other" {
            it.does(Event::News(ok(picture("2", numbered(1)))));
            assert!(it.actions().contains(&"view.add".to_string()));
        }
    }
}

#[test]
fn a_failed_request_from_another_app_returns_its_id_instead_of_an_old_draft() {
    let first = picture("1", vec![]);
    let mut it = Shown::new(first.clone());
    it.will("look", refused("This number has a typing mistake."));
    let event = it.types("add", "1234 5687");
    it.does(event);
    let cy = "did:key:z6MkCy";
    it.will("look", ok(json!({ "message": "This is Cy.", "new": true })));
    it.does(Event::Message(
        json!({ "did": cy }).to_string().into_bytes(),
    ));
    it.will("add", refused("Try again."));
    it.will("summary", ok(first));
    it.press("add.wanted");
    assert_eq!(it.asked("add"), [json!({ "id": cy })]);
    assert!(
        it.page().blocks().windows(2).any(|pair| {
            matches!(&pair[0], Block::Code { text } if text == cy)
                && action(&pair[1]).as_deref() == Some("add")
        }),
        "{}",
        it.text()
    );
}

#[test]
fn a_failed_request_returns_the_whole_invite_to_its_field() {
    let mut it = Shown::new(picture("1", vec![]));
    let pasted = invite("Bo", "did:key:z6MkBo");
    it.will("look", ok(json!({ "message": BO, "new": true })));
    let event = it.types("add", &pasted);
    it.does(event);
    it.will("add", refused("Try again."));
    let after = picture("2", vec![contact(ANNA, "Anna", "connected")]);
    it.will("summary", ok(after.clone()));
    it.press("add.wanted");
    assert!(it.actions().contains(&"add".to_string()));
    it.does(Event::News(ok(after)));
    let page = it.page();
    let pair = page
        .blocks()
        .windows(2)
        .find(|pair| action(&pair[1]).as_deref() == Some("add"))
        .unwrap();
    assert!(
        matches!(&pair[0], Block::Code { text } if *text == pasted.replace('\n', " ")),
        "{}",
        it.text()
    );
}

#[test]
fn a_new_contact_does_not_close_the_request_being_checked() {
    let mut it = Shown::new(picture("1", vec![]));
    it.will("look", ok(json!({ "message": BO, "new": true })));
    let event = it.types("add", "did:key:z6MkBo");
    it.does(event);
    let after = picture("2", vec![contact(ANNA, "Anna", "connected")]);
    it.does(Event::News(ok(after.clone())));
    assert!(it.text().contains(BO), "{}", it.text());
    assert!(it.asked("add").is_empty());
    it.will("add", ok(json!({ "message": "Request sent." })));
    it.will("summary", ok(after));
    it.press("add.wanted");
    assert_eq!(it.asked("add"), [json!({ "id": "did:key:z6MkBo" })]);
    assert!(it.text().contains("Anna"));
}

#[test]
fn the_invite_screen_says_what_arrived_in_inbox() {
    let mut it = Shown::new(picture("1", vec![]));
    let mut after = picture("2", vec![]);
    after["requests"] = json!(1);
    it.does(Event::News(ok(after)));
    assert!(
        it.text().contains("1 contact request waiting in Inbox."),
        "{}",
        it.text()
    );
    assert!(it.actions().contains(&"open.inbox".to_string()));
}

#[test]
fn a_pasted_invite_is_read_as_the_id_in_it() {
    let bo = "did:key:z6MkBo";
    let mut it = Shown::new(picture("1", vec![]));
    let message = view::invite("Bo \u{202e}Berg", bo);
    assert!(!message.contains('\u{202e}'), "{message}");
    // As it was sent, quoted in another mail, and twice in one text.
    let pasted = [
        message.clone(),
        format!("> {}\n> Bo", message.replace('\n', "\n> ")),
        format!("{message}\n\n{message}"),
        format!("({bo})."),
    ];
    for text in &pasted {
        // Home says who it is, and the request goes out on a press.
        it.will("look", ok(json!({ "message": BO, "new": true })));
        let typed = it.types("add", text);
        it.does(typed);
        assert!(it.text().contains(&format!("{bo}\n{BO}")), "{}", it.text());
        it.will("add", ok(json!({ "message": "Request sent." })));
        it.will("summary", ok(picture("1", vec![])));
        it.press("add.wanted");
    }
    for asked in ["look", "add"] {
        assert_eq!(it.asked(asked), vec![json!({ "id": bo }); pasted.len()]);
    }
    // Two people in one text, or nobody: Home gets the words and refuses them.
    for text in [
        format!("{bo} did:key:z6MkCy"),
        "Bo".to_string(),
        "did:key:z".into(),
    ] {
        assert_eq!(view::invited(&text), None, "{text}");
        it.will("look", refused("This is not an ID."));
        let typed = it.types("add", &text);
        it.does(typed);
        assert_eq!(it.asked("look").last(), Some(&json!({ "id": text })));
        assert_eq!(it.asked("add").len(), pasted.len());
        assert!(it.text().contains("This is not an ID."));
    }
}

/// Chat hands over an ID. It is shown, and added only when the person says so.
#[test]
fn an_id_from_another_app_waits_for_the_persons_press() {
    let mut app = People::default();
    let mut home = FakeHost::new();
    let start = |id: &str| Event::Message(json!({ "did": id }).to_string().into_bytes());
    drive(app.on_event(start("did:key:z6MkBo"), &mut home)).unwrap();
    home.answers
        .insert("summary".into(), [ok(picture("1", vec![]))].into());
    let who = || ok(json!({ "message": BO, "new": true }));
    home.answers.insert("look".into(), [who(), who()].into());
    drive(app.on_event(Event::Opened, &mut home)).unwrap();
    let mut it = Shown { app, home };
    assert!(
        it.text().contains(&format!("did:key:z6MkBo\n{BO}")) && it.asked("add").is_empty(),
        "{}",
        it.text()
    );
    it.will("add", ok(json!({ "message": "Request sent." })));
    it.will("summary", ok(picture("1", vec![])));
    it.press("add.wanted");
    assert_eq!(it.asked("add"), [json!({ "id": "did:key:z6MkBo" })]);
    // The next one, and the way out of it.
    it.does(start("did:key:z6MkCy"));
    it.press("add.other");
    assert!(it.actions().contains(&"add".to_string()));
    for odd in [
        "did:key:",
        "did:key:z",
        "did:web:x",
        " did:key:z6Mk",
        "did:key:z6 Mk",
        "did:key:z<b>",
    ] {
        it.does(start(odd));
        assert!(it.app.state.wanted.is_none(), "{odd}");
    }
}

#[test]
fn public_is_switched_and_people_are_added_from_it() {
    let bo = "0123456789abcdef0123456789abcdef";
    let public = |status: &str| {
        let mut picture = picture("2", vec![]);
        picture["public"] = json!({ "configured": true, "enabled": true, "status": "visible",
            "message": "Public is on.", "all": 2, "rows": [
                { "id": bo, "name": "Bo", "status": status },
                { "id": "ffff", "name": "Cy", "status": "contact" }] });
        picture
    };
    let mut it = Shown::new(picture("1", vec![]));
    it.press("view.contacts");
    it.press("view.public");
    assert!(
        it.text().contains("Public is off.") && it.text().contains("Toggle(false)"),
        "{}",
        it.text()
    );
    it.will("public", ok(json!({})));
    it.does_and_sees(
        Event::ToggleChanged {
            action: "public".into(),
            on: true,
        },
        public("visible"),
    );
    assert_eq!(it.asked("public"), [json!({ "enabled": true })]);
    for wanted in [
        "Toggle(true)",
        "[Add Bo]",
        "Cy · Contact",
        "Public now (2)",
        "while you are signed in",
    ] {
        assert!(it.text().contains(wanted), "{wanted}: {}", it.text());
    }
    it.will("request", ok(json!({ "message": "Request sent." })));
    it.will("summary", ok(public("requested")));
    it.press(&format!("visible.{}", &bo[..24]));
    assert_eq!(it.asked("request"), [json!({ "visible": bo })]);
    assert!(
        it.text().contains("Bo · Request sent") && !it.text().contains("[Add Bo]"),
        "{}",
        it.text()
    );
    it.does(Event::Pressed(format!("visible.{}", &"9".repeat(24))));
    assert!(it.text().contains("no longer public") && it.asked("request").len() == 1);
}

#[test]
fn a_home_without_public_offers_no_switch() {
    let mut first = picture("1", vec![]);
    first["public"] =
        json!({ "configured": false, "message": "Public isn’t available on this Home." });
    let mut it = Shown::new(first);
    it.press("view.public");
    assert!(it.text().contains("isn’t available"));
    assert_eq!(it.actions(), ["view.contacts"]);
    let mut left = picture("1", vec![]);
    left["public"] = json!({ "configured": true, "status": "community_left", "message": "This Home left Community." });
    let mut it = Shown::new(left);
    it.press("view.contacts");
    it.press("view.public");
    assert!(it.actions() == ["view.contacts"] && it.text().contains("left Community"));
}

/// However many contacts and requests there are, a screen has room.
#[test]
fn every_number_of_contacts_fits_and_everybody_can_be_opened() {
    for (requests, blocked, shown) in [
        (0, 0, false),
        (2, 0, false),
        (0, 3, false),
        (2, 3, false),
        (2, 3, true),
    ] {
        for count in [0, 1, 3, 4, 5, 6, 24, 25, 200] {
            let mut first = picture("1", numbered(count));
            first["requests"] = json!(requests);
            first["blocked"] = json!({ "all": blocked, "shown": shown });
            let mut it = Shown::new(first);
            assert!(it.actions().len() <= 8, "{count}: {:?}", it.actions());
            // Who has no contact yet begins with the invitation. The list is one press away.
            if it.text().starts_with("Invite someone you know") {
                assert!(count == 0 && requests == 0, "{}", it.text());
                it.press("view.contacts");
            }
            let (inbox, others) = (requests > 0 && !shown, blocked > 0 && !shown);
            assert_eq!(it.text().contains("[Open Inbox]"), inbox);
            assert_eq!(it.text().contains("[Blocked (3)]"), others);
            if count > 0 && !it.actions().iter().any(|it| it.starts_with("person.")) {
                assert!(it.text().contains("Person 0 | Online now"), "{}", it.text());
                let query = format!("Person {}", count - 1);
                let rows = numbered(count)
                    .into_iter()
                    .filter(|row| row["name"].as_str().unwrap().contains(&query))
                    .collect();
                let mut found = picture("1", rows);
                found["find"] = json!(query);
                found["contacts"]["all"] = json!(count);
                found["contacts"]["connected"] = json!(count);
                found["requests"] = json!(requests);
                found["blocked"] = json!({ "all": blocked, "shown": shown });
                let typed = it.types("find", &format!(" {query} "));
                it.does_and_sees(typed, found);
                assert_eq!(it.asked("summary").pop().unwrap(), wish((&query, shown)));
                assert!(it.actions().len() <= 8, "{:?}", it.actions());
                it.press(&format!("person.{:024x}", count - 1));
                assert_eq!(it.text().lines().next(), Some(query.as_str()));
                assert!(it.actions().contains(&format!("remove.{:024x}", count - 1)));
            }
        }
    }
}

/// Ann, Anna, Anne and many more: the whole name of the first is a part of all.
#[test]
fn a_name_that_finds_many_opens_each_of_them() {
    for count in [4, 6, 7, 11, 23] {
        let mut all = numbered(30);
        for row in &mut all[count..] {
            row["name"] = json!("Other");
        }
        let mut it = Shown::new(picture("1", all.clone()));
        let rows = all
            .into_iter()
            .filter(|row| {
                let name = row["name"].as_str().unwrap();
                name.to_lowercase().contains("person")
            })
            .collect();
        let mut found = picture("2", rows);
        found["find"] = json!("person");
        found["contacts"]["all"] = json!(30);
        found["contacts"]["connected"] = json!(30);
        found["requests"] = json!(1);
        let typed = it.types("find", "person");
        it.does_and_sees(typed, found);
        assert_eq!(it.asked("summary").pop().unwrap(), wish(("person", false)));
        let mut opened = std::collections::BTreeSet::new();
        for page in 0..count {
            let actions = it.actions();
            assert!(actions.len() <= 8, "{count}: {actions:?}");
            assert!(it.text().contains("Show everybody"));
            for action in actions.iter().filter(|a| a.starts_with("person.")) {
                let key = &action["person.".len()..];
                let number = usize::from_str_radix(key, 16).unwrap();
                assert!(number < count && opened.insert(number));
                it.press(action);
                let title = format!("Person {number}");
                assert_eq!(it.text().lines().next(), Some(title.as_str()));
                assert!(it.actions().contains(&format!("open.chat-room.{key}")));
                assert!(it.actions().contains(&format!("remove.{key}")));
                it.press("view.contacts");
                for _ in 0..page {
                    it.press("more.people");
                }
            }
            if !actions.iter().any(|action| action == "more.people") {
                assert!(count <= 6, "{count}: {actions:?}");
                break;
            }
            if opened.len() == count {
                break;
            }
            it.press("more.people");
        }
        assert_eq!(opened.len(), count, "{opened:?}");
    }
}

#[test]
fn a_long_list_turns_its_pages_and_says_who_is_left_out() {
    let mut first = picture("1", numbered(30));
    first["contacts"]["all"] = json!(300);
    first["contacts"]["found"] = json!(300);
    let mut it = Shown::new(first);
    assert!(it.text().contains("Person 23") && !it.text().contains("Person 24"));
    assert!(
        it.text().contains("270 more are not in this list"),
        "{}",
        it.text()
    );
    it.press("more.people");
    assert!(it.text().contains("Person 24") && !it.text().contains("Person 23"));
    it.press("more.people");
    assert!(it.text().contains("Person 0"));
}

#[test]
fn a_name_from_outside_cannot_break_the_screen() {
    let odd = format!("A\u{0}\u{7}\n{}", "ß".repeat(3000));
    let mut rows = vec![contact(ANNA, &odd, "connected")];
    rows.extend(numbered(200));
    let mut first = picture("1", rows);
    first["public"] = json!({ "configured": true, "enabled": true, "status": "visible", "message": odd,
        "all": 60, "rows": (0..60).map(|n| json!({ "id": format!("{n:024x}"), "name": odd,
            "status": if n % 2 == 0 { "visible" } else { "contact" } })).collect::<Vec<_>>() });
    let mut it = Shown::new(first);
    it.press("view.public");
    assert!(it.actions().len() <= 8);
}

#[test]
fn a_name_cannot_turn_the_words_of_the_question_around() {
    let mut it = Shown::new(picture(
        "1",
        vec![contact(ANNA, "invoice_\u{202e}fdp.exe", "connected")],
    ));
    it.press(&format!("person.{}", &ANNA[8..]));
    let asked = it.text();
    assert!(
        asked.contains("Remove invoice_\u{fffd}fdp.exe from People?"),
        "{asked}"
    );
    assert!(!asked.contains('\u{202e}'), "{asked}");
}

#[test]
fn news_replace_the_picture_and_old_news_do_not() {
    let mut it = Shown::new(picture("1", vec![contact(ANNA, "Anna", "connected")]));
    let known: Value = serde_json::from_slice(&it.app.news().unwrap().call.params).unwrap();
    assert_eq!(known, json!({ "seen": "1", "find": "" }));
    let before = it.text();
    // Home waited, and nothing changed.
    it.does(Event::News(ok(json!({ "seen": "1" }))));
    assert_eq!(it.text(), before);
    it.does(Event::News(ok(picture("2", vec![]))));
    assert!(it.text().contains("Contacts (0)"));
    let mut searched = picture("3", vec![]);
    searched["find"] = json!("bo");
    it.does(Event::News(ok(searched)));
    assert!(
        it.text().contains("No contacts yet."),
        "an answer to another question: {}",
        it.text()
    );
}

/// Home was locked, or the person signed out and in again.
#[test]
fn an_app_that_home_does_not_answer_asks_less_often_and_recovers_by_itself() {
    let mut it = Shown::new(picture("1", vec![]));
    let mut pauses = Vec::new();
    for _ in 0..300 {
        pauses.push(it.app.news().unwrap().after_ms);
        it.does(Event::News(Err(HostError::Unavailable("gone".into()))));
    }
    assert_eq!(pauses[..6], [0, 1000, 2000, 4000, 8000, 10_000]);
    assert_eq!(pauses.last(), Some(&10_000));
    assert!(it.text().contains("may be old"), "{}", it.text());
    it.does(Event::News(ok(picture(
        "1",
        vec![contact(ANNA, "Anna", "connected")],
    ))));
    assert!(it.text().contains("Anna") && !it.text().contains("may be old"));
    assert_eq!(it.app.news().unwrap().after_ms, 0);
}

/// The person signed out on another device, and this screen is still there.
#[test]
fn an_app_whose_session_is_over_says_what_to_do() {
    let mut it = Shown::new(picture("1", vec![]));
    it.will("look", ok(json!({ "message": BO, "new": true })));
    let typed = it.types("add", "did:key:z6MkAnna");
    it.does(typed.clone());
    it.will("add", over());
    it.will("summary", over());
    it.press("add.wanted");
    assert!(it.text().contains("Close People and open it again."));
    it.will("look", over());
    it.does(typed);
    assert!(
        it.text().contains("Close People and open it again."),
        "{}",
        it.text()
    );
    assert!(!it.text().contains("not opened"));
    // The answer to the waiting question says it too, and a new opening ends it.
    it.press("view.contacts");
    it.does(Event::News(over()));
    assert!(it.text().contains("Close People and open it again."));
    it.does(Event::News(ok(picture(
        "2",
        vec![contact(ANNA, "Anna", "connected")],
    ))));
    assert!(!it.text().contains("open it again"));
    assert!(it.text().contains("Anna"));
}

/// Close leaves the app running, and opening it again tells it nothing. So it
/// asks soon, and for a whole picture: Home would wait for another one.
#[test]
fn an_app_that_is_opened_again_stops_saying_so() {
    let same = || ok(picture("1", vec![contact(ANNA, "Anna", "connected")]));
    // The session ended while People was open, and before its first picture.
    for first in [same(), over()] {
        let mut it = Shown {
            app: People::default(),
            home: FakeHost::new(),
        };
        it.will("summary", first);
        it.does(Event::Opened);
        for _ in 0..30 {
            it.does(Event::News(over()));
            assert!(it.text().contains("Close People and open it again."));
            let news = it.app.news().expect("the app goes on asking");
            let asked: Value = serde_json::from_slice(&news.call.params).unwrap();
            assert_eq!(asked, json!({ "seen": null, "find": "" }));
            assert_eq!(news.after_ms, 1000);
        }
        it.does(Event::News(same()));
        let text = it.text();
        assert!(!text.contains("again") && text.contains("Anna"), "{text}");
        assert_eq!(it.app.news().unwrap().after_ms, 0);
    }
}

/// Home gives somebody who only visits the right to look, and no other.
#[test]
fn a_visitor_looks_at_people_and_asks_for_no_change() {
    let mut public = picture("1", vec![contact(ANNA, "Anna", "connected")]);
    public["public"]["enabled"] = json!(true);
    public["public"]["rows"] = json!([{ "id": "ad:bo", "name": "Bo", "status": "visible" }]);
    let mut it = Shown::new(public);
    it.app.write.clear();
    let text = |action: &str, text: &str| Event::TextSubmitted {
        action: action.into(),
        text: text.into(),
    };
    for change in [
        text("name", "New"),
        text("add", "did:key:z6MkBo"),
        Event::ToggleChanged {
            action: "public".into(),
            on: false,
        },
        Event::Pressed("refresh".into()),
        Event::Pressed(format!("visible.{}", key("ad:bo"))),
        Event::Confirmed(format!("remove.{}", key(ANNA))),
        Event::Pressed(format!("unblock.{}", key(ANNA))),
    ] {
        it.app.state.told.clear();
        it.does(change.clone());
        assert!(it.text().contains("not change anything"), "{change:?}");
    }
    let asked = it.home.calls.iter().map(|call| call.operation.as_str());
    assert_eq!(asked.collect::<Vec<_>>(), ["summary"]);
}

#[test]
fn a_refused_right_is_told_and_can_be_asked_for_again() {
    let mut it = Shown {
        app: People::default(),
        home: FakeHost::new(),
    };
    it.home.deny_grants = true;
    it.does(Event::Opened);
    assert!(
        it.text().contains("did not let People") && it.app.news().is_none(),
        "{}",
        it.text()
    );
    it.home.deny_grants = false;
    it.will("summary", ok(picture("1", vec![])));
    it.press("again");
    assert!(it.text().contains("Invite someone you know"));
}

#[test]
fn choices_of_the_library_are_what_the_test_reads() {
    // `Toggle(..)` in these tests is the library's own word for the switch.
    assert_eq!(format!("{:?}", Choice::Toggle(true)), "Toggle(true)");
}

/// A block as Home sends it to its page (`elastos-compute`, `bus2_ui.rs`).
fn node(block: &Block) -> Value {
    let spans = |spans: &[Span]| -> Value {
        let one = |span: &Span| match span {
            Span::Plain(text) => json!({ "style": "plain", "text": text }),
            Span::Strong(text) => json!({ "style": "strong", "text": text }),
            Span::Emphasis(text) => json!({ "style": "emphasis", "text": text }),
            Span::Code(text) => json!({ "style": "code", "text": text }),
        };
        spans.iter().map(one).collect()
    };
    let control = |kind: &str, action: &str, label: &[Span]| json!({ "kind": kind, "action": action, "spans": spans(label), "disabled": false });
    match block {
        Block::Heading { level, spans: text } => {
            json!({ "kind": "heading", "level": level, "spans": spans(text) })
        }
        Block::Paragraph { spans: text } => json!({ "kind": "paragraph", "spans": spans(text) }),
        Block::Code { text } => json!({ "kind": "code", "text": text }),
        Block::Rule => json!({ "kind": "rule" }),
        Block::Button(it) => control("button", &it.0, &it.1),
        Block::Composer(it) => control("composer", &it.0, &it.1),
        Block::Choice {
            control: it,
            state: Choice::Toggle(on),
        } => {
            let mut node = control("toggle", &it.0, &it.1);
            node["checked"] = json!(on);
            node
        }
        Block::ModalConfirm(it) => {
            let mut node = control("modal-confirm", &it.0 .0, &it.0 .1);
            node["prompt"] = spans(&it.1);
            node
        }
        Block::Table(it) => json!({ "kind": "table", "headers": it.0, "rows": it.1 }),
        Block::List { ordered, items } => {
            let item = |item: &Item| match item {
                Item::Spans(text) => json!({ "spans": spans(text) }),
                Item::Blocks(_) => panic!("a list of texts only"),
            };
            let items: Vec<_> = items.iter().map(item).collect();
            json!({ "kind": "list", "ordered": ordered, "items": items })
        }
        other => panic!("People draws no {other:?}"),
    }
}

/// `scripts/people-product-layout-smoke.mjs` measures these screens in a real
/// browser. They are this app's own: a changed screen fails here first. To take
/// the new ones: `UPDATE_PEOPLE_SCREENS=1 cargo test screens -- --nocapture`.
#[test]
fn the_screens_of_the_layout_test_are_this_apps_own() {
    let mut screens = serde_json::Map::new();
    let mut keep = |name: &str, it: &Shown| {
        let nodes: Vec<_> = it.page().blocks().iter().map(node).collect();
        screens.insert(name.into(), nodes.into());
    };
    let long = "Bartholomew-Maximilian Featherst";
    let mut some = picture(
        "1",
        vec![
            contact(ANNA, "Anna", "connected"),
            contact("contact:bbbbbbbbbbbbbbbbbbbbbbbb", long, "requested"),
            contact("contact:cccccccccccccccccccccccc", "", "requested"),
            contact("contact:dddddddddddddddddddddddd", "李小龙", "removed_you"),
        ],
    );
    some["id"] = json!("did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK");
    some["contacts"]["rows"][0]["public_id"] = json!(ANNA_ID);
    some["requests"] = json!(1);
    some["contacts"]["undelivered"] = json!(true);
    some["public"] = json!({ "configured": true, "enabled": true, "status": "visible",
        "message": "Public is on.", "all": 9, "rows": (0..9).map(|n| json!({
            "id": format!("{n:024x}"), "name": format!("{long} {n}"),
            "status": if n < 6 { "visible" } else { "contact" } })).collect::<Vec<_>>() });
    let mut it = Shown::new(some.clone());
    keep("contacts", &it);
    it.press("person.aaaaaaaaaaaaaaaaaaaaaaaa");
    keep("contact", &it);
    it.press("view.contacts");
    it.press("view.add");
    keep("add", &it);
    let who = "This is Bartholomew-Maximilian Featherst. Their ID ends in ta2doK. If that is right, send the request.";
    it.will("look", ok(json!({ "message": who, "new": true })));
    it.does(Event::Message(
        json!({ "did": some["id"] }).to_string().into_bytes(),
    ));
    keep("add-this-person", &it);
    it.press("view.contacts");
    it.press("view.public");
    keep("public", &it);
    it.press("view.contacts");
    it.press("view.profile");
    keep("profile", &it);
    let mut new = picture("1", vec![]);
    new["id"] = json!("");
    new["profile"] = json!({ "state": "setup", "suggested": long });
    keep("first-run", &Shown::new(new));
    let mut nobody = picture("1", vec![]);
    nobody["id"] = some["id"].clone();
    nobody["profile"]["name"] = json!(long);
    keep("invite", &Shown::new(nobody));
    keep("many", &Shown::new(picture("1", numbered(40))));
    let mut blocked = picture(
        "1",
        vec![
            contact(ANNA, long, "blocked"),
            contact(
                "contact:bbbbbbbbbbbbbbbbbbbbbbbb",
                "ID ending in Gta2do",
                "blocked",
            ),
        ],
    );
    blocked["blocked"] = json!({ "all": 2, "shown": true });
    let mut it = Shown::new(blocked);
    keep("blocked", &it);
    it.press("person.aaaaaaaaaaaaaaaaaaaaaaaa");
    keep("blocked-person", &it);
    let screens = Value::Object(screens);
    if std::env::var_os("UPDATE_PEOPLE_SCREENS").is_some() {
        println!("SCREENS {}", serde_json::to_string(&screens).unwrap());
        return;
    }
    let kept: Value = serde_json::from_str(include_str!("../tests/screens.json")).unwrap();
    assert!(kept == screens, "the kept screens are older than the app");
}

#[test]
fn friends_a_removed_contacts_old_card_stays_marked_until_people_refreshes() {
    let anna = contact(ANNA, "Anna", "connected");
    let mut it = Shown::new(picture("1", vec![anna]));
    it.press("person.aaaaaaaaaaaaaaaaaaaaaaaa");
    it.will("remove", ok(json!({"message": "Removed from People."})));
    it.will("summary", Err(HostError::Timeout("deadline".into())));
    it.does(Event::Confirmed("remove.aaaaaaaaaaaaaaaaaaaaaaaa".into()));
    assert!(it.text().contains(OLD));
    it.press("person.aaaaaaaaaaaaaaaaaaaaaaaa");
    assert!(it.text().contains(OLD));
    it.does(Event::News(ok(picture("2", vec![]))));
    assert!(!it.text().contains(OLD));
    assert!(!it.text().contains("Anna"));
}
