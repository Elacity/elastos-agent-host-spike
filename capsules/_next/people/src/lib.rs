//! People: your contacts, your Profile, whether people can find you, and whom
//! you have blocked.
//!
//! This app holds no contact and no key. It asks Home's services `contacts` and
//! `profile` for what it shows, and Home makes every change, for the person who
//! opened the app.

#[macro_use]
mod words_en;

mod answers;
mod book;
mod square;
mod view;
mod words;

use elastos_capsule_os::v3::{
    text_in, Answer, App, Ending, Event, FormValue, Happening, Home, Refused, Row, Screen, Service,
    Target, Tone, Why,
};
use serde::de::DeserializeOwned;
use serde_json::{json, Value};

use answers::{Asking, Contact, Contacts, Done, Me, Nearby, Visible};
use book::{Book, Look, PART};
use square::Square;
use view::short;
use words::clean;

const SILENT: &str = say!("people.home_did_not_answer_try_again");
const OLD: &str = say!("people.home_did_not_answer_what_you_see_may_be_old");
const NOT_ALLOWED: &str = say!("people.home_did_not_let_people_show_your_contacts_2");
const ONLY_LOOK: &str = say!("people.you_can_look_at_people_here_and_not_change");
const GONE: &str = say!("people.this_person_is_no_longer_here");
const NOT_PUBLIC: &str = say!("people.this_person_is_no_longer_public");
const NOT_KEPT: &str = say!("people.the_picture_could_not_be_saved_try_again");
/// The person's own ID as a square code, for Home and as a file.
const MY_ID: &str = "my-id";
const PNG: &str = "image/png";
const PICTURE_FILE: &str = say!("people.my_id_png");
/// The two lists of the screen.
const PEOPLE: &str = "people.rows";
const PUBLIC: &str = "public.rows";
/// The field for the digits of a new key, before the number of the pane.
const DIGITS: &str = "confirm.digits.";

/// Where the person looks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tab {
    #[default]
    People,
    Public,
    Profile,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Show {
    #[default]
    Everybody,
    Blocked,
}

/// What waits for the person's yes.
#[derive(Clone, Debug, PartialEq)]
pub enum Asks {
    Remove(Contact),
    Block { id: String, name: String },
}

/// A line for the person, and how it is meant.
type Line = (String, Tone);

#[derive(Default)]
pub struct People {
    tab: Tab,
    /// The person has chosen where to look.
    moved: bool,
    /// The app was opened with a start value and nobody has seen it yet.
    fresh: bool,
    /// What the person did last, and what became of it.
    told: Line,
    /// Why there is nothing to show.
    trouble: String,
    may_change: bool,

    me: Option<Me>,
    contacts: Book<Contact>,
    show: Show,
    /// Requests that wait in Inbox, how many, and how many people are blocked.
    asking: Vec<Asking>,
    requests: usize,
    blocked: usize,
    /// Those of the list who are contacts.
    connected: usize,
    nearby: Book<Visible>,
    /// The person whose pane is open.
    person: Option<Contact>,
    /// Whose pane was opened last, and how many there were before it.
    last_pane: (String, u64),
    asks: Option<Asks>,
    /// Another number for each question. Two can have the same words, and a yes is
    /// for the one that stood there.
    asked: u64,

    /// What stands in the fields: an ID, the own name, and the parts of names
    /// that are looked for, with the spaces a person is just writing.
    add: String,
    name: Option<String>,
    find: String,
    find_public: String,
    /// Who the ID in the field belongs to, as far as Home knows.
    who: Line,
    /// Home's name for the person whom it named behind the number in the field.
    /// The button that asks them has it too, so a press is for whoever stood there.
    behind: String,
    /// They asked first, so the answer is given in Inbox.
    answer_in_inbox: bool,
    /// The digits of a contact with a new key, as far as they are typed, and
    /// whose they are.
    digits: (String, String),
    /// The ID that Home has the square code of, and the save of its picture.
    pictured: String,
    saving: Option<u64>,
}

/// One question to Home's services. The answer is what was asked for, or why
/// not, in words for the person.
async fn ask<T: DeserializeOwned>(
    home: &impl Home,
    service: Service,
    operation: &str,
    params: Value,
) -> Answer<T> {
    let answer = home.ask(service, operation, &params.to_string()).await?;
    serde_json::from_str(&answer).map_err(|_| Refused::unavailable(SILENT))
}

fn said(refused: &Refused) -> String {
    match refused.said.trim() {
        "" => SILENT.into(),
        said => said.into(),
    }
}

/// A whole Elastos Number, as people type it. Home says what is wrong with it.
fn is_number(text: &str) -> bool {
    let digits = text.chars().filter(|c| !matches!(c, ' ' | '-'));
    let (mut count, mut others) = (0, 0);
    digits.for_each(|c| match c.is_ascii_digit() {
        true => count += 1,
        false => others += 1,
    });
    others == 0 && matches!(count, 8 | 12)
}

/// Whether this looks like a whole ID. Home decides what it is. Somebody who
/// exchanged their key has a second part after a `#`.
fn is_id(text: &str) -> bool {
    let digits = text.strip_prefix("did:key:z").unwrap_or_default();
    let mut parts = digits.splitn(2, '#');
    let plain =
        parts.all(|part| part.len() >= 4 && part.bytes().all(|ch| ch.is_ascii_alphanumeric()));
    plain && text.len() <= 512
}

/// What a person sends to a friend. The friend's People finds the ID in it.
fn invite(name: &str, id: &str) -> String {
    let name = clean(name);
    let who = match name.trim() {
        "" => say!("people.somebody"),
        name => name,
    };
    format!(
        say!("people.who_invites_you_to_write_to_each_other_on"),
        who = who,
        id = id
    )
}

/// The one ID in what somebody pasted: an invite, or an ID alone. A text with
/// two different ones names nobody.
fn invited(text: &str) -> Option<&str> {
    let mut ids = text
        .split(|ch: char| !ch.is_ascii_alphanumeric() && ch != ':' && ch != '#')
        .map(|word| word.trim_matches('#'))
        // Some fields join the lines of an invite without a space.
        .filter_map(|word| Some(&word[word.find("did:key:z")?..]))
        .filter(|word| is_id(word));
    let first = ids.next()?;
    ids.all(|other| other == first).then_some(first)
}

/// The ID in a start value, such as `{"did":"did:key:z6Mk…"}`.
fn wanted(start: &[u8]) -> Option<String> {
    let value: Value = serde_json::from_slice(start).ok()?;
    let id = value.get("did")?.as_str()?;
    is_id(id).then(|| id.into())
}

impl People {
    // -- what Home knows -----------------------------------------------------

    /// The Profile and the contacts have come. Before that there is nothing to
    /// show: no answer is not the same as no contacts.
    fn opened(&self) -> bool {
        self.me.is_some() && self.contacts.came()
    }

    /// The person has the app in front of them. Opened without a start value,
    /// this is the first that it hears. A window that comes back may have
    /// missed what changed meanwhile.
    async fn seen<H: Home>(&mut self, home: &mut H) {
        if std::mem::take(&mut self.fresh) {
            return;
        }
        match self.opened() {
            true => self.renew(home).await,
            false => self.open(home).await,
        }
    }

    /// The app is opened for somebody, also while it runs.
    async fn started<H: Home>(&mut self, home: &mut H, start: &[u8]) {
        let first = !self.opened();
        self.seen(home).await;
        self.fresh = first;
        if let Some(id) = wanted(start) {
            self.go(Tab::People);
            self.person = None;
            // What was said was about somebody else.
            if self.told.0 != OLD {
                self.quiet();
            }
            self.look_up(home, id).await;
        }
    }

    async fn open<H: Home>(&mut self, home: &mut H) {
        self.trouble.clear();
        self.may_change = true;
        for (service, why) in [
            (Service::Contacts, "show your contacts"),
            (Service::Profile, "show your Profile"),
        ] {
            let resource = service.resource();
            if home.allow(&resource, "read", why).await.is_err() {
                self.trouble = NOT_ALLOWED.into();
                return;
            }
            // A visitor of this Home may look and not change.
            let changes = home.allow(&resource, "write", "make the changes you ask for");
            self.may_change &= changes.await.is_ok();
        }
        if let Err(refused) = self.load_me(home).await {
            self.trouble = said(&refused);
            return;
        }
        self.look_again(home).await;
    }

    async fn renew<H: Home>(&mut self, home: &mut H) {
        match self.load_me(home).await {
            Ok(()) => self.look_again(home).await,
            Err(_) => self.tell(OLD, Tone::Warning),
        }
    }

    async fn load_me<H: Home>(&mut self, home: &mut H) -> Answer {
        let me: Me = ask(home, Service::Profile, "read", json!({})).await?;
        // Without a Profile there is nothing to do with contacts yet.
        if !self.moved && self.me.is_none() && me.state != "ready" {
            self.tab = Tab::Profile;
        }
        if me.id != self.pictured {
            // Without the picture the ID is still there, to copy.
            self.pictured.clear();
            if let Some(code) = Square::of(&me.id).filter(|_| !me.id.is_empty()) {
                if home.put_picture(MY_ID, PNG, &code.png(8)).await.is_ok() {
                    self.pictured.clone_from(&me.id);
                }
            }
        }
        self.me = Some(me);
        Ok(())
    }

    async fn load_contacts(
        &mut self,
        home: &impl Home,
        find: &str,
        first: usize,
    ) -> Answer<Look<Contact>> {
        let params = json!({ "show": self.show.key(), "find": find, "from": first, "max": PART });
        let answer: Contacts = ask(home, Service::Contacts, "list", params).await?;
        self.asking = answer.asking;
        self.requests = answer.requests;
        self.blocked = answer.blocked;
        self.connected = answer.connected;
        Ok(Look {
            at: answer.at,
            total: answer.total,
            found: answer.found,
            first,
            rows: answer.contacts,
        })
    }

    async fn load_nearby(
        &self,
        home: &impl Home,
        find: &str,
        first: usize,
    ) -> Answer<Look<Visible>> {
        let params = json!({ "find": find, "from": first, "max": PART });
        let answer: Nearby = ask(home, Service::Contacts, "nearby", params).await?;
        Ok(Look {
            at: answer.at,
            total: answer.total,
            found: answer.found,
            first,
            rows: answer.nearby,
        })
    }

    async fn turn_contacts<H: Home>(&mut self, home: &mut H, find: &str) -> Answer {
        let look = self.load_contacts(home, find, 0).await?;
        self.contacts.turn(find, look);
        self.renew_person(home).await
    }

    async fn turn_nearby<H: Home>(&mut self, home: &mut H, find: &str) -> Answer {
        let look = self.load_nearby(home, find, 0).await?;
        self.nearby.turn(find, look);
        Ok(())
    }

    /// The open pane shows the person as they are now, wherever they stand in
    /// the list, and closes when they are in it no more.
    async fn renew_person<H: Home>(&mut self, home: &mut H) -> Answer {
        let Some(old) = self.person.take() else {
            return Ok(());
        };
        let held = self.contacts.rows().find(|it| it.id == old.id);
        if let Some(now) = held {
            self.person = Some(now.clone());
            return Ok(());
        }
        // Somebody who was blocked or let go a moment ago is in the other list.
        for show in [Show::Everybody, Show::Blocked] {
            let find: String = old.name.chars().take(40).collect();
            let params = json!({ "show": show.key(), "find": find, "max": PART });
            let answer: Contacts = ask(home, Service::Contacts, "list", params).await?;
            if let Some(now) = answer.contacts.into_iter().find(|it| it.id == old.id) {
                self.person = Some(now);
                break;
            }
        }
        Ok(())
    }

    /// Everything about people, as it is now.
    async fn look_again<H: Home>(&mut self, home: &mut H) {
        let (contacts, nearby) = (self.contacts.find.clone(), self.nearby.find.clone());
        let first = self.turn_contacts(home, &contacts).await;
        let second = self.turn_nearby(home, &nearby).await;
        match first.and(second) {
            Ok(()) if self.told.0 == OLD => self.quiet(),
            Ok(()) => {}
            Err(refused) if !self.opened() => self.trouble = said(&refused),
            Err(_) => self.tell(OLD, Tone::Warning),
        }
    }

    /// Rows that this app did not hold when Home asked for them.
    async fn bring<H: Home>(
        &mut self,
        home: &mut H,
        (list, version, first, count): (&str, u64, u32, u32),
    ) -> Answer {
        let from = first as usize;
        if list == PUBLIC {
            if version != self.nearby.version || self.nearby.whole(from, count as usize) {
                return Ok(());
            }
            let find = self.nearby.find.clone();
            let look = self.load_nearby(home, &find, from).await?;
            // The list moved on: a new number, and Home asks again.
            if !self.nearby.add(look) {
                return self.turn_nearby(home, &find).await;
            }
        } else {
            if version != self.contacts.version || self.contacts.whole(from, count as usize) {
                return Ok(());
            }
            let find = self.contacts.find.clone();
            let look = self.load_contacts(home, &find, from).await?;
            if !self.contacts.add(look) {
                return self.turn_contacts(home, &find).await;
            }
        }
        let rows = self.rows(0, list, first, count);
        home.put_rows(0, list, version, first, rows).await
    }

    // -- what the person hears -----------------------------------------------

    fn tell(&mut self, words: impl Into<String>, tone: Tone) {
        self.told = (words.into(), tone);
    }

    fn quiet(&mut self) {
        self.told = Line::default();
    }

    /// The line about what was done belongs to the place where it was done.
    fn go(&mut self, tab: Tab) {
        self.moved = true;
        if self.tab != tab {
            self.quiet();
        }
        self.tab = tab;
    }

    // -- changes -------------------------------------------------------------

    /// Have Home make one change, tell the person, and look again.
    async fn change<H: Home>(
        &mut self,
        home: &mut H,
        service: Service,
        operation: &str,
        params: Value,
    ) -> Option<Done> {
        if !self.may_change {
            self.tell(ONLY_LOOK, Tone::Warning);
            return None;
        }
        let removing = operation == "remove";
        let id = removing.then(|| params["id"].clone());
        let done = ask::<Done>(home, service, operation, params).await;
        // Removal is known even if the next list cannot be read. Update both
        // copies first. A successful refresh supplies the exact time and count.
        if let Some(id) = id.filter(|_| done.is_ok()) {
            let rows = self.contacts.changed_rows().chain(self.person.iter_mut());
            let mut connected = false;
            for person in rows.filter(|person| id == person.id) {
                connected |= person.is_contact();
                person.status = "removed".into();
                person.can_message = false;
                person.online = None;
                person.at = 0;
                person.note = None;
            }
            self.connected = self.connected.saturating_sub(usize::from(connected));
        }
        if service == Service::Profile {
            self.renew(home).await;
        } else {
            self.look_again(home).await;
        }
        match done {
            Ok(done) => {
                if !removing || self.told.0 != OLD {
                    self.tell(done.message.clone(), Tone::Good);
                }
                Some(done)
            }
            Err(refused) => {
                self.tell(said(&refused), Tone::Bad);
                None
            }
        }
    }

    /// What stands in the field for an ID, and who that is. Nothing is sent.
    async fn look_up<H: Home>(&mut self, home: &mut H, text: String) {
        let typed = text.trim();
        let number = is_number(typed).then_some(typed);
        let id = invited(&text).or(number).map(str::to_string);
        self.add = text;
        self.who = Line::default();
        // "Request sent." was about somebody else. Why something was refused
        // stays while the person mends it.
        if self.told.1 == Tone::Good {
            self.quiet();
        }
        self.behind.clear();
        self.answer_in_inbox = false;
        let Some(id) = id else {
            return;
        };
        match ask::<Done>(home, Service::Contacts, "who", json!({ "id": id })).await {
            Ok(found) => {
                self.answer_in_inbox = found.status == "pending_from_them";
                // To a contact, or to oneself, no request goes out.
                if found.status == "new" {
                    self.behind = found.person;
                }
                self.who = (found.message, Tone::Neutral);
            }
            // Sending meets the same refusal. Without an answer it is tried, but
            // not by a number: nobody has seen yet who is behind it.
            Err(refused)
                if matches!(refused.why, Why::Unavailable | Why::Timeout) && !is_number(&id) => {}
            Err(refused) => self.who = (said(&refused), Tone::Bad),
        }
    }

    /// The person behind the number, as the button to ask them has it.
    fn asks_behind(&self) -> Option<&str> {
        Some(short(&self.behind)).filter(|name| !name.is_empty())
    }

    /// Asks somebody by their public ID to be a contact, or by their number, once
    /// Home has said who is behind it.
    async fn add<H: Home>(&mut self, home: &mut H, id: &str) -> bool {
        self.answer_in_inbox = false;
        self.who = Line::default();
        // An invite is a message with the ID in it. Anything else goes to Home
        // as it is, and Home says what is wrong with it.
        let id = invited(id).unwrap_or(id.trim());
        if id.is_empty() {
            self.tell(
                say!("people.paste_their_invite_or_their_id_first"),
                Tone::Warning,
            );
            return false;
        }
        let mut params = json!({ "id": id });
        if is_number(id) {
            params["person"] = json!(std::mem::take(&mut self.behind));
        }
        let sent = self.change(home, Service::Contacts, "add", params).await;
        self.answer_in_inbox = sent
            .as_ref()
            .is_some_and(|done| done.status == "pending_from_them");
        sent.is_some()
    }

    async fn add_typed<H: Home>(&mut self, home: &mut H) {
        if self.add(home, &self.add.clone()).await {
            self.add.clear();
        }
    }

    async fn unblock<H: Home>(&mut self, home: &mut H, id: &str) {
        let params = json!({ "id": id });
        self.change(home, Service::Contacts, "unblock", params)
            .await;
    }

    /// The question is about what the person pressed last.
    fn ask(&mut self, asks: Asks) {
        if self.asks.as_ref() != Some(&asks) {
            self.asked += 1;
            self.asks = Some(asks);
        }
    }

    /// The person said yes to the question on the screen.
    async fn confirmed<H: Home>(&mut self, home: &mut H) {
        let (operation, id) = match self.asks.take() {
            None => return,
            Some(Asks::Remove(person)) => ("remove", person.id),
            Some(Asks::Block { id, .. }) => ("block", id),
        };
        let params = json!({ "id": id });
        self.change(home, Service::Contacts, operation, params)
            .await;
    }

    /// Opens another app of Home, which needs the press that asked for it.
    async fn open_app<H: Home>(&mut self, home: &H, press: Option<u64>, app: &str, start: Value) {
        if let Err(refused) = home.open_app(press, app, &start.to_string()).await {
            self.tell(said(&refused), Tone::Bad);
        }
    }

    async fn save_picture<H: Home>(&mut self, home: &H, press: Option<u64>) {
        let Some(code) = Square::of(&self.pictured) else {
            return;
        };
        let bytes = code.png(8);
        match home
            .save(press, PICTURE_FILE, PNG, Target::Device, &bytes)
            .await
        {
            Ok(save) => self.saving = Some(save),
            Err(refused) => self.tell(said(&refused), Tone::Bad),
        }
    }

    // -- what the person does ------------------------------------------------

    async fn pressed<H: Home>(&mut self, home: &mut H, press: Option<u64>, id: &str) {
        let person = self.person.clone().unwrap_or_default();
        match id {
            "again" if self.opened() => self.renew(home).await,
            "again" => self.open(home).await,
            "go.profile" => self.go(Tab::Profile),
            "add.inbox" | "asking.inbox" => self.open_app(home, press, "inbox", json!({})).await,
            "profile.system" => {
                let start = json!({ "settings": "security" });
                self.open_app(home, press, "system", start).await;
            }
            "me.id.save" => self.save_picture(home, press).await,
            "person.chat" => match person.chat() {
                Some(start) => self.open_app(home, press, "chat-room", start).await,
                None => self.tell(GONE, Tone::Warning),
            },
            "person.ask" => {
                self.add(home, &person.public_id).await;
            }
            "person.remove" if person.can_be_removed() => self.ask(Asks::Remove(person)),
            "person.block" if !person.id.is_empty() => {
                let (id, name) = (person.id, person.name);
                self.ask(Asks::Block { id, name });
            }
            "person.unblock" => self.unblock(home, &person.id).await,
            "public.refresh" => {
                self.change(home, Service::Contacts, "refresh", json!({}))
                    .await;
            }
            // It is for the one who stood beside the button, and for nobody else.
            _ if id.starts_with("add.ask.") => {
                if id.strip_prefix("add.ask.") == self.asks_behind() {
                    self.add_typed(home).await;
                }
            }
            _ => {
                // Somebody in the menu beside the requests.
                let Some(wanted) = id.strip_prefix("asking.") else {
                    return;
                };
                let asked = self.asking.iter().find(|it| short(&it.id) == wanted);
                match asked.cloned() {
                    Some(Asking { id, name, .. }) => self.ask(Asks::Block { id, name }),
                    None => self.tell(GONE, Tone::Warning),
                }
            }
        }
    }

    async fn public_pressed<H: Home>(&mut self, home: &mut H, key: &str, id: &str) {
        let Some(person) = self.nearby.rows().find(|it| it.id == key).cloned() else {
            return self.tell(NOT_PUBLIC, Tone::Warning);
        };
        match id {
            "add" => {
                self.change(home, Service::Contacts, "ask", json!({ "id": key }))
                    .await;
            }
            "public.block" => {
                let (id, name) = (person.id, person.name);
                self.ask(Asks::Block { id, name });
            }
            _ => {}
        }
    }

    async fn contact_pressed<H: Home>(
        &mut self,
        home: &mut H,
        press: Option<u64>,
        (key, id): (&str, &str),
    ) {
        let Some(person) = self.contacts.rows().find(|it| it.id == key).cloned() else {
            return self.tell(GONE, Tone::Warning);
        };
        match (id, person.chat()) {
            ("chat", Some(start)) => self.open_app(home, press, "chat-room", start).await,
            ("unblock", _) => self.unblock(home, key).await,
            _ => {}
        }
    }

    /// The field for the digits of the person whose pane is open. Beside another one
    /// it is another field, so nothing half written stands there.
    fn digits_field(&self) -> String {
        format!("{DIGITS}{}", self.last_pane.1)
    }

    fn open_person(&mut self, key: &str) {
        let person = self.contacts.rows().find(|it| it.id == key).cloned();
        match person {
            Some(person) => {
                if self.last_pane.0 != person.id {
                    self.last_pane = (person.id.clone(), self.last_pane.1 + 1);
                }
                self.person = Some(person);
                self.quiet();
            }
            None => self.tell(GONE, Tone::Warning),
        }
    }

    async fn typed<H: Home>(&mut self, home: &mut H, id: &str, text: String) {
        let find = text.trim();
        let found = match id {
            "add.id" => {
                if find != self.add.trim() {
                    self.look_up(home, text).await;
                }
                return;
            }
            "me.name" => {
                self.name = Some(text);
                return;
            }
            _ if id.starts_with(DIGITS) => {
                if let Some(person) = &self.person {
                    self.digits = (person.id.clone(), text);
                }
                return;
            }
            "people.find" => {
                self.find.clone_from(&text);
                match find == self.contacts.find {
                    true => return,
                    false => self.turn_contacts(home, find).await,
                }
            }
            "public.find" => {
                self.find_public.clone_from(&text);
                match find == self.nearby.find {
                    true => return,
                    false => self.turn_nearby(home, find).await,
                }
            }
            _ => return,
        };
        if let Err(refused) = found {
            self.tell(said(&refused), Tone::Warning);
        }
    }

    async fn sent<H: Home>(&mut self, home: &mut H, form: &str, values: &[FormValue]) {
        let text = |id: &str| text_in(values, id).map(str::to_string);
        match form {
            "add" => {
                let typed = text("add.id").unwrap_or_else(|| self.add.clone());
                if is_number(typed.trim()) {
                    if !self.behind.is_empty() && typed.trim() == self.add.trim() {
                        return;
                    }
                    self.quiet();
                    return self.look_up(home, typed).await;
                }
                self.add = typed;
                self.add_typed(home).await;
            }
            "confirm" => {
                let Some(person) = self.person.clone().filter(Contact::is_on_hold) else {
                    return self.tell(GONE, Tone::Warning);
                };
                let digits = text(&self.digits_field());
                let (whose, typed) = &self.digits;
                let digits = digits.unwrap_or_else(|| match *whose == person.id {
                    true => typed.clone(),
                    false => String::new(),
                });
                let params = json!({ "id": person.id, "digits": digits.trim() });
                // What was typed stays in the field until Home took it.
                self.digits = (person.id, digits);
                let taken = self.change(home, Service::Contacts, "confirm", params);
                if taken.await.is_some() {
                    self.digits = Default::default();
                }
            }
            "me" => {
                let name = text("me.name").or_else(|| self.name.clone());
                let name = name.unwrap_or_default();
                let params = json!({ "name": name.trim() });
                // What was written stays in the field until Home kept it.
                self.name = Some(name);
                let kept = self.change(home, Service::Profile, "rename", params).await;
                if kept.is_some() {
                    self.name = None;
                }
            }
            _ => {}
        }
    }

    async fn changed<H: Home>(&mut self, home: &mut H, service: &str) {
        if !self.opened() {
            self.open(home).await;
        } else if service == Service::Contacts.name() {
            self.look_again(home).await;
        } else if service == Service::Profile.name() && self.load_me(home).await.is_err() {
            self.tell(OLD, Tone::Warning);
        }
    }

    async fn happened<H: Home>(&mut self, home: &mut H, press: Option<u64>, what: Happening) {
        match what {
            Happening::WindowShown(_) => self.seen(home).await,
            Happening::Pressed(id) => self.pressed(home, press, &id).await,
            Happening::RowPressed(list, key, id) if list == PUBLIC => {
                self.public_pressed(home, &key, &id).await;
            }
            Happening::RowPressed(_, key, id) => {
                self.contact_pressed(home, press, (&key, &id)).await;
            }
            Happening::RowOpened(list, key) if list == PEOPLE => self.open_person(&key),
            Happening::RowsChosen(list, keys) if list == PEOPLE => match keys.first() {
                Some(key) => self.open_person(key),
                None => self.person = None,
            },
            Happening::RowsWanted(list, version, first, count) => {
                let wanted = (list.as_str(), version, first, count);
                match self.bring(home, wanted).await {
                    // A list that has left the screen meanwhile needs no rows.
                    Err(refused) if refused.why != Why::NotFound => self.tell(OLD, Tone::Warning),
                    _ => {}
                }
            }
            Happening::Typed(id, text) => self.typed(home, &id, text).await,
            Happening::FormSent(id, values) => self.sent(home, &id, &values).await,
            Happening::Toggled(id, on) if id == "public.on" => {
                self.change(home, Service::Profile, "public", json!({ "on": on }))
                    .await;
            }
            Happening::Chosen(id, keys) if id == "people.show" => {
                let blocked = keys.iter().any(|key| key == Show::Blocked.key());
                let show = match blocked {
                    true => Show::Blocked,
                    false => Show::Everybody,
                };
                let old = std::mem::replace(&mut self.show, show);
                self.person = None;
                match self.turn_contacts(home, "").await {
                    Ok(()) => {
                        self.find.clear();
                        self.quiet();
                    }
                    // The list that is here keeps its own name.
                    Err(refused) => {
                        self.show = old;
                        self.tell(said(&refused), Tone::Warning);
                    }
                }
            }
            Happening::PageShown(_, page) => {
                if let Some(tab) = Tab::of(&page) {
                    self.go(tab);
                }
            }
            Happening::Confirmed(id) if id == "question" => self.confirmed(home).await,
            Happening::Left(id) if id == "question" => self.asks = None,
            Happening::Left(id) if id == "people.split" => self.person = None,
            Happening::Ended(save, ending) if self.saving == Some(save) => {
                self.saving = None;
                match ending {
                    Ending::Done(_) => self.tell(say!("people.the_picture_is_saved"), Tone::Good),
                    Ending::Failed(_) => self.tell(NOT_KEPT, Tone::Bad),
                    Ending::Cancelled => {}
                }
            }
            Happening::ServiceChanged(service) => self.changed(home, &service).await,
            _ => {}
        }
    }
}

impl App for People {
    fn screen(&self, _window: u32, page: &mut Screen) {
        self.draw(page);
    }

    async fn on_event<H: Home>(&mut self, event: Event, home: &mut H) -> Answer {
        match event {
            Event::Started(start) => self.started(home, &start).await,
            Event::Did(did) => self.happened(home, did.press, did.what).await,
            // The next change is refused, and says so.
            Event::GrantEnded(_) => {}
        }
        Ok(())
    }

    fn rows(&self, _window: u32, list: &str, first: u32, count: u32) -> Vec<Row> {
        let (first, count) = (first as usize, count as usize);
        match list {
            PUBLIC => {
                let held = self.nearby.part(first, count);
                held.map(|it| self.nearby_row(it)).collect()
            }
            _ => {
                let held = self.contacts.part(first, count);
                held.map(|it| self.contact_row(it)).collect()
            }
        }
    }
}

#[cfg(target_arch = "wasm32")]
elastos_capsule_os::export_screen_app!(People);

#[cfg(test)]
mod tests;
