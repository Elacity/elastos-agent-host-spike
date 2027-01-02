//! What Sharing shows, and what each control does. No calls are made here.
//!
//! A screen has at most eight controls, so every page shows a few things and
//! leads on to the next ones.

use elastos_capsule_os::{Block, Card, Confirmation, Control, Document, Span};
use serde::{Deserialize, Serialize};

const MINE_ON_A_PAGE: usize = 4;
const MODELS_ON_A_PAGE: usize = 5;
/// A name of somebody else's choosing gets one line and no more.
const LONGEST_NAME: usize = 80;
const LONGEST_TEXT: usize = 900;

/// Home's list for one person, one page of contacts at a time.
#[derive(Default, Deserialize)]
struct List {
    mine: Vec<Mine>,
    people: Vec<Person>,
    page: usize,
    pages: usize,
    set_up_here: Vec<String>,
}

#[derive(Deserialize)]
struct Mine {
    offer_id: String,
    kind: String,
    name: Option<String>,
    shared: bool,
    terms: Option<Terms>,
}

#[derive(Deserialize)]
struct Terms {
    ack: String,
    text: String,
}

#[derive(Deserialize)]
struct Person {
    name: String,
    offers: Vec<Theirs>,
}

#[derive(Deserialize)]
struct Theirs {
    offer_id: String,
    kind: String,
    state: String,
    #[serde(default)]
    models: Vec<Model>,
}

#[derive(Deserialize)]
struct Model {
    id: String,
    title: String,
    revision: String,
}

/// One answer of Home: its data, or why there is none.
pub struct Answer(Result<serde_json::Value, String>);

impl Answer {
    pub fn no(why: &str) -> Self {
        Self(Err(why.into()))
    }

    pub fn read(bytes: &[u8]) -> Self {
        let odd = || {
            Self::no(say!(
                "services.home_gave_an_answer_that_sharing_cannot_read"
            ))
        };
        let Ok(mut answer) = serde_json::from_slice::<serde_json::Value>(bytes) else {
            return odd();
        };
        match answer["status"].as_str() {
            Some("ok") => Self(Ok(answer["data"].take())),
            Some("error") => Self::no(
                answer["message"]
                    .as_str()
                    .unwrap_or(say!("services.home_said_no")),
            ),
            _ => odd(),
        }
    }
}

/// What to do after an event, before the screen is shown again.
pub enum Step {
    Stay,
    Look,
    Change(Change),
}

/// One change for Home, as Home reads it.
pub struct Change {
    pub params: String,
    /// What the person reads when it worked.
    pub done: String,
    /// The answer comes from the contact's Home, a moment later.
    pub models: bool,
}

#[derive(Serialize)]
struct Wanted<'a> {
    offer_id: &'a str,
    section: &'a str,
    selected: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    terms_ack: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    model_offer_id: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    model_offer_revision: Option<&'a str>,
}

impl<'a> Wanted<'a> {
    fn new(section: &'a str, offer_id: &'a str, selected: bool) -> Self {
        Self {
            offer_id,
            section,
            selected,
            terms_ack: None,
            model_offer_id: None,
            model_offer_revision: None,
        }
    }

    fn change(self, done: String) -> Step {
        let params = serde_json::to_string(&self).expect("plain fields");
        let models = self.section == "catalog";
        Step::Change(Change {
            params,
            done,
            models,
        })
    }
}

#[derive(Clone, Default, PartialEq)]
enum Page {
    /// The app has started and Home has not named the page yet.
    #[default]
    Start,
    Mine,
    People,
    /// One contact, found again by one of their offers.
    Person(String),
    /// The models that this contact's offer names.
    Models(String),
}

#[derive(Default)]
pub struct Sharing {
    page: Page,
    /// Which part of a long page is shown.
    part: usize,
    people_page: usize,
    /// `None` until Home answered once.
    list: Option<List>,
    said: Option<String>,
    busy: bool,
}

/// What each thing is called, and what sharing it means.
fn thing(kind: &str) -> (&'static str, &'static str, &'static str) {
    match kind {
        "remote_model" => (
            say!("services.ai_model"),
            say!("services.contacts_you_say_yes_to_can_use_the_ai_model"),
            say!("services.assistant"),
        ),
        "browser_engine" => (
            say!("services.browser_engine"),
            say!("services.contacts_you_say_yes_to_can_run_their_browser"),
            say!("services.browser"),
        ),
        _ => (
            say!("services.browser_exit"),
            say!("services.contacts_you_say_yes_to_can_open_web_pages"),
            say!("services.browser"),
        ),
    }
}

/// Text of somebody else's choosing: no line breaks, and not too long.
fn line(text: &str, most: usize) -> String {
    let mut clean: String = text
        .chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect();
    if clean.len() > most {
        let mut end = most;
        while !clean.is_char_boundary(end) {
            end -= 1;
        }
        clean.truncate(end);
        clean.push('…');
    }
    clean.trim().to_string()
}

/// A text of somebody's own choosing, between two marks. Home says the sentences
/// of this app in the person's language, leaves what is marked as it is, and
/// takes the marks away.
fn theirs(text: &str) -> String {
    let text = text.replace(['\u{2068}', '\u{2069}'], "\u{fffd}");
    format!("\u{2068}{text}\u{2069}")
}

fn name_of(person: &Person) -> String {
    let name = line(&person.name, LONGEST_NAME);
    match name.is_empty() {
        true => say!("services.a_contact_without_a_name").into(),
        false => theirs(&name),
    }
}

fn mine_name(mine: &Mine) -> String {
    match &mine.name {
        Some(name) => theirs(&line(name, LONGEST_NAME)),
        None => thing(&mine.kind).0.into(),
    }
}

fn confirm(page: &mut Document, action: &str, label: &str, question: &str) -> Result<(), String> {
    let question = vec![Span::Plain(line(question, LONGEST_TEXT))];
    page.push(Block::ModalConfirm(Confirmation(
        Control::new(action, label),
        question,
    )))
}

fn card(page: &mut Document, title: String, body: &str) -> Result<(), String> {
    page.push(Block::Card(Card(title, line(body, LONGEST_TEXT))))
}

/// The buttons that lead to the next and the previous part, where there is one.
fn turn(page: &mut Document, part: usize, parts: usize, next: &str) -> Result<(), String> {
    if part + 1 < parts {
        page.button("next", next)?;
    }
    if part > 0 {
        page.button("previous", say!("services.back_to_the_ones_before"))?;
    }
    Ok(())
}

impl Sharing {
    /// What Home is asked for next: the page the person looks at.
    pub fn asks_for(&self) -> String {
        let person = match &self.page {
            Page::Person(offer) | Page::Models(offer) => Some(offer),
            Page::Start | Page::Mine | Page::People => None,
        };
        serde_json::json!({"page": self.people_page, "person": person}).to_string()
    }

    pub fn look_at(&mut self, answer: Answer) {
        self.busy = false;
        let list = answer.0.and_then(|data| {
            let odd = |_| say!("services.home_gave_an_answer_that_sharing_cannot_read").to_string();
            serde_json::from_value::<List>(data).map_err(odd)
        });
        match list {
            Ok(list) => {
                self.people_page = list.page;
                self.list = Some(list);
                // Somebody who is no contact any more has no page.
                if self.person().is_none() && matches!(self.page, Page::Person(_) | Page::Models(_))
                {
                    self.go(Page::People);
                }
            }
            Err(why) => self.said = Some(why),
        }
    }

    /// Whether the change worked. The person reads what happened.
    pub fn changed(&mut self, answer: Answer, done: String) -> bool {
        let worked = answer.0.is_ok();
        self.said = Some(answer.0.err().unwrap_or(done));
        worked
    }

    pub fn has_models(&self) -> bool {
        self.models().is_some_and(|(_, models)| !models.is_empty())
    }

    pub fn no_models_yet(&mut self) {
        let who = self.person().map(name_of).unwrap_or_default();
        self.said = Some(format!(
            say!("services.who_s_home_has_not_answered_yet_or_names_no"),
            who = who
        ));
    }

    /// Home names the page that a person chose in System, also when that starts
    /// the app. Every opening looks at the list once.
    pub fn open(&mut self, message: &[u8]) -> Step {
        let view = serde_json::from_slice::<serde_json::Value>(message);
        match view.unwrap_or_default()["view"].as_str() {
            Some("people") => self.go(Page::People),
            Some("mine") => self.go(Page::Mine),
            _ => return Step::Stay,
        }
        self.look()
    }

    fn go(&mut self, page: Page) {
        self.page = page;
        self.part = 0;
        self.said = None;
    }

    fn look(&mut self) -> Step {
        self.busy = true;
        Step::Look
    }

    /// The contact on this page, and which of their offers it was opened by.
    fn person(&self) -> Option<&Person> {
        let (Page::Person(offer) | Page::Models(offer)) = &self.page else {
            return None;
        };
        let named = |theirs: &Theirs| theirs.offer_id == *offer;
        self.list
            .as_ref()?
            .people
            .iter()
            .find(|person| person.offers.iter().any(named))
    }

    /// The offer whose models this page is about, and the models.
    fn models(&self) -> Option<(&str, &[Model])> {
        let offers = &self.person()?.offers;
        let theirs = offers.iter().find(|offer| offer.kind == "remote_model")?;
        Some((&theirs.offer_id, &theirs.models))
    }

    /// Do what the control `action` of the last screen says.
    pub fn act(&mut self, action: &str) -> Step {
        let (word, at) = action.split_once('.').unwrap_or((action, ""));
        let at = at.parse::<usize>().ok();
        self.said = None;
        match word {
            "mine" => self.go(Page::Mine),
            "people" => self.go(Page::People),
            "again" => return self.look(),
            "next" | "previous" => return self.leaf(word == "next"),
            "person" => {
                let person = at.and_then(|at| self.list.as_ref()?.people.get(at));
                if let Some(theirs) = person.and_then(|person| person.offers.first()) {
                    self.go(Page::Person(theirs.offer_id.clone()));
                }
            }
            "back" => {
                self.page = match std::mem::take(&mut self.page) {
                    Page::Models(offer) => Page::Person(offer),
                    _ => Page::People,
                };
                self.part = 0;
            }
            _ => {
                let step = self.change(word, at);
                self.busy = !matches!(step, Step::Stay);
                return step;
            }
        }
        Step::Stay
    }

    fn leaf(&mut self, on: bool) -> Step {
        let place = match self.page {
            Page::People => &mut self.people_page,
            _ => &mut self.part,
        };
        *place = match on {
            true => *place + 1,
            false => place.saturating_sub(1),
        };
        match self.page {
            Page::People => self.look(),
            _ => Step::Stay,
        }
    }

    fn change(&mut self, word: &str, at: Option<usize>) -> Step {
        let Some((at, list)) = at.zip(self.list.as_ref()) else {
            return Step::Stay;
        };
        if let ("share" | "stop", Some(mine)) = (word, list.mine.get(at)) {
            let sharing = word == "share";
            let mut wanted = Wanted::new("mine", &mine.offer_id, sharing);
            let terms = mine.terms.as_ref().filter(|_| sharing);
            wanted.terms_ack = terms.map(|terms| terms.ack.as_str());
            let name = mine_name(mine);
            return wanted.change(match sharing {
                true => format!(
                    say!("services.your_contacts_can_now_ask_for_name"),
                    name = name
                ),
                false => format!(say!("services.no_longer_shared_name"), name = name),
            });
        }
        let Some(person) = self.person() else {
            return Step::Stay;
        };
        let who = name_of(person);
        if word == "model" {
            let Some((offer, models)) = self.models() else {
                return Step::Stay;
            };
            let Some(model) = models.get(at) else {
                return Step::Stay;
            };
            let mut wanted = Wanted::new("others", offer, true);
            wanted.model_offer_id = Some(&model.id);
            wanted.model_offer_revision = Some(&model.revision);
            let step = wanted.change(format!(
                say!("services.you_asked_who_the_answer_shows_up_here"),
                who = who
            ));
            self.page = Page::Person(offer.to_string());
            self.part = 0;
            return step;
        }
        let Some(theirs) = person.offers.get(at) else {
            return Step::Stay;
        };
        let offer = theirs.offer_id.clone();
        match word {
            "ask" => Wanted::new("others", &offer, true).change(format!(
                say!("services.you_asked_who_the_answer_shows_up_here"),
                who = who
            )),
            "remove" => Wanted::new("others", &offer, false).change("Removed.".into()),
            "models" => {
                let step = Wanted::new("catalog", &offer, true).change(String::new());
                self.page = Page::Models(offer);
                self.part = 0;
                step
            }
            _ => Step::Stay,
        }
    }

    /// The whole screen. An error is a mistake in this file.
    pub fn screen(&self) -> Result<Document, String> {
        let mut page = Document::new();
        match (&self.list, &self.page) {
            (None, _) | (_, Page::Start) => {
                page.heading(1, say!("services.sharing"))?;
                self.words(&mut page)?;
                if !self.busy && self.said.is_some() {
                    page.button("again", say!("services.try_again"))?;
                }
            }
            (Some(list), Page::Mine) => self.mine(&mut page, list)?,
            (Some(list), Page::People) => self.people(&mut page, list)?,
            (Some(_), Page::Person(_)) => self.one_person(&mut page)?,
            (Some(_), Page::Models(_)) => self.model_names(&mut page)?,
        }
        Ok(page)
    }

    /// What just happened, or that something is going on.
    fn words(&self, page: &mut Document) -> Result<(), String> {
        let text = match (&self.said, self.busy) {
            (_, true) => say!("services.one_moment"),
            (Some(said), false) if !said.is_empty() => said.as_str(),
            (None, false) if self.list.is_none() => say!("services.one_moment"),
            _ => return Ok(()),
        };
        let spans = vec![Span::Strong(line(text, LONGEST_TEXT))];
        page.push(Block::Paragraph { spans })
    }

    fn mine(&self, page: &mut Document, list: &List) -> Result<(), String> {
        page.heading(1, say!("services.what_you_share"))?;
        page.paragraph(say!(
            "services.only_your_contacts_can_ask_for_these_and_you"
        ))?;
        self.words(page)?;
        let parts = list.mine.len().div_ceil(MINE_ON_A_PAGE).max(1);
        let part = self.part.min(parts - 1);
        if list.mine.is_empty() {
            page.paragraph(say!("services.there_is_nothing_on_this_computer_that_you"))?;
        }
        let shown = list.mine.iter().enumerate();
        for (at, mine) in shown.skip(part * MINE_ON_A_PAGE).take(MINE_ON_A_PAGE) {
            let name = mine_name(mine);
            let state = if mine.shared { "shared" } else { "not shared" };
            let meaning = match &mine.terms {
                Some(terms) => terms.text.as_str(),
                None => thing(&mine.kind).1,
            };
            card(page, format!("{name}: {state}"), meaning)?;
            match (mine.shared, &mine.terms) {
                (true, _) => confirm(
                    page,
                    &format!("stop.{at}"),
                    &format!(say!("services.stop_sharing_name"), name = name),
                    &format!(
                        say!("services.stop_sharing_name_your_contacts_can_no_longer"),
                        name = name
                    ),
                )?,
                (false, Some(terms)) => confirm(
                    page,
                    &format!("share.{at}"),
                    &format!(say!("services.share_name"), name = name),
                    &format!(
                        say!("services.text_do_you_accept_these_terms_and_share_it"),
                        text = terms.text
                    ),
                )?,
                (false, None) => {
                    page.button(
                        &format!("share.{at}"),
                        &format!(say!("services.share_name"), name = name),
                    )?;
                }
            }
        }
        turn(page, part, parts, say!("services.more"))?;
        page.push(Block::Rule)?;
        page.button("people", say!("services.what_your_contacts_share"))?;
        page.button("again", say!("services.look_again"))
    }

    fn people(&self, page: &mut Document, list: &List) -> Result<(), String> {
        page.heading(1, say!("services.what_your_contacts_share"))?;
        self.words(page)?;
        match list.people.is_empty() {
            true => page.paragraph(say!("services.you_have_no_contacts_yet_add_somebody_in"))?,
            false => page.paragraph(say!(
                "services.choose_a_contact_to_see_what_you_can_ask_them"
            ))?,
        }
        for (at, person) in list.people.iter().enumerate() {
            let asked = person.offers.iter().filter(|o| o.state != "available");
            let name = name_of(person);
            let label = match asked.count() {
                0 => name,
                1 => format!(say!("services.name_asked_for_1_thing"), name = name),
                many => format!(
                    say!("services.name_asked_for_many_things"),
                    name = name,
                    many = many
                ),
            };
            page.button(&format!("person.{at}"), &label)?;
        }
        turn(page, list.page, list.pages, say!("services.more_contacts"))?;
        if !list.set_up_here.is_empty() {
            let names = theirs(&line(&list.set_up_here.join(", "), LONGEST_TEXT));
            page.paragraph(&format!(
                say!("services.set_up_for_this_computer_by_its_administrator"),
                names = names
            ))?;
        }
        page.push(Block::Rule)?;
        page.button("mine", say!("services.what_you_share"))?;
        page.button("again", say!("services.look_again"))
    }

    fn one_person(&self, page: &mut Document) -> Result<(), String> {
        let Some(person) = self.person() else {
            return Ok(());
        };
        let who = name_of(person);
        page.heading(1, &who)?;
        self.words(page)?;
        for (at, theirs) in person.offers.iter().enumerate() {
            let (name, _, app) = thing(&theirs.kind);
            let model = theirs.kind == "remote_model";
            let body = match theirs.state.as_str() {
                "available" => format!(
                    say!("services.you_can_ask_who_for_this_they_say_yes_or_no"),
                    who = who
                ),
                "requested" => format!(
                    say!("services.you_asked_who_has_not_answered_yet"),
                    who = who
                ),
                "approved" | "active" => format!(
                    say!("services.who_said_yes_use_it_in_app"),
                    who = who,
                    app = app
                ),
                "expired" => {
                    say!("services.the_permission_has_ended_you_can_ask_again").to_string()
                }
                "denied" => format!(say!("services.who_said_no"), who = who),
                _ => say!("services.not_available_now").to_string(),
            };
            card(page, name.to_string(), &body)?;
            let again = matches!(theirs.state.as_str(), "available" | "expired");
            if model {
                page.button(&format!("models.{at}"), say!("services.see_the_ai_models"))?;
            } else if again {
                page.button(
                    &format!("ask.{at}"),
                    &format!(say!("services.ask_for_name"), name = name),
                )?;
            }
            if theirs.state != "available" && (model || !again) {
                confirm(
                    page,
                    &format!("remove.{at}"),
                    &format!(say!("services.remove_name"), name = name),
                    &format!(
                        say!("services.remove_name_of_who_you_can_ask_again_later"),
                        name = name,
                        who = who
                    ),
                )?;
            }
        }
        page.push(Block::Rule)?;
        page.button("back", say!("services.all_contacts"))?;
        page.button("again", say!("services.look_again"))
    }

    fn model_names(&self, page: &mut Document) -> Result<(), String> {
        let who = self.person().map(name_of).unwrap_or_default();
        page.heading(1, &format!(say!("services.ai_models_of_who"), who = who))?;
        self.words(page)?;
        let models = self.models().map(|(_, models)| models).unwrap_or_default();
        let parts = models.len().div_ceil(MODELS_ON_A_PAGE).max(1);
        let part = self.part.min(parts - 1);
        if !models.is_empty() {
            page.paragraph(&format!(
                say!("services.choose_the_one_you_want_to_use_who_says_yes"),
                who = who
            ))?;
        }
        let shown = models.iter().enumerate();
        for (at, model) in shown.skip(part * MODELS_ON_A_PAGE).take(MODELS_ON_A_PAGE) {
            let title = theirs(&line(&model.title, LONGEST_NAME));
            page.button(
                &format!("model.{at}"),
                &format!(say!("services.ask_for_title"), title = title),
            )?;
        }
        turn(page, part, parts, say!("services.more_models"))?;
        page.push(Block::Rule)?;
        page.button("back", &format!(say!("services.back_to_who"), who = who))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn text(page: &Document) -> String {
        // Home's page takes the marks around a name away.
        let shown = format!("{:?}", page.blocks());
        shown.replace("\\u{2068}", "").replace("\\u{2069}", "")
    }

    fn labels(page: &Document) -> Vec<(String, String)> {
        let name = |Control(action, label, _): &Control| {
            let Some(Span::Plain(label)) = label.first() else {
                panic!("a control has a plain label")
            };
            let shown = label.replace(['\u{2068}', '\u{2069}'], "");
            (action.clone(), shown)
        };
        let blocks = page.blocks().iter();
        blocks
            .filter_map(|block| match block {
                Block::Button(control) => Some(name(control)),
                Block::ModalConfirm(confirm) => Some(name(&confirm.0)),
                _ => None,
            })
            .collect()
    }

    /// Does what the control with this label does. A person sees no more.
    fn choose(app: &mut Sharing, label: &str) -> Step {
        let page = app.screen().unwrap();
        let found = labels(&page).into_iter().find(|(_, shown)| shown == label);
        let (action, _) = found.unwrap_or_else(|| panic!("no {label:?} in {}", text(&page)));
        app.act(&action)
    }

    fn change(step: Step) -> (serde_json::Value, Change) {
        let Step::Change(change) = step else {
            panic!("nothing is changed")
        };
        (serde_json::from_str(&change.params).unwrap(), change)
    }

    /// The app right after System opened this page of it.
    fn opened(view: &str) -> Sharing {
        let mut app = Sharing::default();
        let named = json!({"view": view}).to_string();
        assert!(matches!(app.open(named.as_bytes()), Step::Look), "{view}");
        app
    }

    fn answer(app: &mut Sharing, data: serde_json::Value) {
        let bytes = json!({"status": "ok", "data": data}).to_string();
        app.look_at(Answer::read(bytes.as_bytes()));
    }

    fn mine(id: &str, kind: &str, shared: bool) -> serde_json::Value {
        json!({"offer_id": id, "kind": kind, "shared": shared})
    }

    fn offers(id: &str, state: &str) -> serde_json::Value {
        json!([
            {"offer_id": format!("{id}:exit"), "kind": "remote_exit", "state": state},
            {"offer_id": format!("{id}:engine"), "kind": "browser_engine", "state": state},
            {"offer_id": format!("{id}:model"), "kind": "remote_model", "state": state},
        ])
    }

    fn list(mine: serde_json::Value, people: serde_json::Value) -> serde_json::Value {
        json!({"mine": mine, "people": people, "page": 0, "pages": 1, "set_up_here": []})
    }

    #[test]
    fn a_person_shares_and_stops_sharing() {
        let mut app = opened("mine");
        assert!(text(&app.screen().unwrap()).contains("One moment"));
        answer(
            &mut app,
            list(json!([mine("m", "remote_model", false)]), json!([])),
        );
        assert!(text(&app.screen().unwrap()).contains("AI model: not shared"));
        let (asked, done) = change(choose(&mut app, "Share: AI model"));
        assert_eq!(
            asked,
            json!({"offer_id": "m", "section": "mine", "selected": true})
        );
        assert!(text(&app.screen().unwrap()).contains("One moment"));
        assert!(app.changed(Answer::read(br#"{"status":"ok","data":{}}"#), done.done));
        answer(
            &mut app,
            list(json!([mine("m", "remote_model", true)]), json!([])),
        );
        let page = app.screen().unwrap();
        assert!(text(&page).contains("AI model: shared"));
        assert!(text(&page).contains("Your contacts can now ask for: AI model."));
        // Ending it asks first.
        let asks = |block: &Block| matches!(block, Block::ModalConfirm(c) if c.0 .0 == "stop.0");
        assert!(page.blocks().iter().any(asks));
        let (asked, _) = change(choose(&mut app, "Stop sharing: AI model"));
        assert_eq!(asked["selected"], false);
    }

    #[test]
    fn a_hosted_model_is_shared_with_the_yes_to_its_own_terms() {
        let mut app = opened("mine");
        let hosted = json!({"offer_id": "h", "kind": "remote_model", "name": "Big model",
            "shared": false, "terms": {"ack": "terms-7", "text": "This Home pays."}});
        answer(&mut app, list(json!([hosted]), json!([])));
        let page = app.screen().unwrap();
        let asks = |block: &Block| match block {
            Block::ModalConfirm(c) => format!("{:?}", c.1).contains("This Home pays."),
            _ => false,
        };
        assert!(page.blocks().iter().any(asks));
        let (asked, _) = change(choose(&mut app, "Share: Big model"));
        assert_eq!(asked["terms_ack"], "terms-7");
    }

    #[test]
    fn a_refusal_is_read_by_the_person_and_nothing_else_changes() {
        let mut app = opened("mine");
        answer(
            &mut app,
            list(json!([mine("m", "remote_model", false)]), json!([])),
        );
        let (_, done) = change(choose(&mut app, "Share: AI model"));
        let no = br#"{"status":"error","code":"kept_elsewhere","message":"It is kept elsewhere."}"#;
        assert!(!app.changed(Answer::read(no), done.done));
        answer(
            &mut app,
            list(json!([mine("m", "remote_model", false)]), json!([])),
        );
        let shown = text(&app.screen().unwrap());
        assert!(shown.contains("It is kept elsewhere."), "{shown}");
        assert!(shown.contains("AI model: not shared") && !shown.contains("can now ask"));
    }

    #[test]
    fn a_person_asks_a_contact_for_one_named_model() {
        let mut app = opened("mine");
        let anna = |models: serde_json::Value| {
            let mut offers = offers("anna", "available");
            offers[2]["models"] = models;
            list(json!([]), json!([{"name": "Anna", "offers": offers}]))
        };
        answer(&mut app, anna(json!([])));
        choose(&mut app, "What your contacts share");
        choose(&mut app, "Anna");
        let (asked, step) = change(choose(&mut app, "See the AI models"));
        assert_eq!(
            asked,
            json!({"offer_id": "anna:model", "section": "catalog", "selected": true})
        );
        assert!(step.models && !app.has_models());
        // The page that Home is asked for has this contact on it.
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&app.asks_for()).unwrap()["person"],
            "anna:model"
        );
        answer(
            &mut app,
            anna(json!([{"id": "small", "title": "Small", "revision": "r1"}])),
        );
        assert!(app.has_models());
        let (asked, _) = change(choose(&mut app, "Ask for: Small"));
        assert_eq!(
            asked,
            json!({"offer_id": "anna:model", "section": "others", "selected": true,
                "model_offer_id": "small", "model_offer_revision": "r1"})
        );
    }

    #[test]
    fn what_a_person_asked_for_is_shown_and_can_be_removed() {
        for (state, words) in [
            ("requested", "has not answered yet"),
            ("approved", "said yes. Use it in"),
            ("active", "said yes. Use it in"),
            ("denied", "said no"),
        ] {
            let mut app = opened("people");
            let people = json!([{"name": "Bea", "offers": offers("bea", state)}]);
            answer(&mut app, list(json!([]), people));
            choose(&mut app, "Bea (asked for 3 things)");
            assert!(text(&app.screen().unwrap()).contains(words), "{state}");
            let (asked, _) = change(choose(&mut app, "Remove: Browser Exit"));
            assert_eq!(
                asked,
                json!({"offer_id": "bea:exit", "section": "others", "selected": false})
            );
        }
        // An ended permission is asked for again.
        let mut app = opened("people");
        let people = json!([{"name": "Bea", "offers": offers("bea", "expired")}]);
        answer(&mut app, list(json!([]), people));
        choose(&mut app, "Bea (asked for 3 things)");
        let (asked, _) = change(choose(&mut app, "Ask for: Browser Engine"));
        assert_eq!(asked["selected"], true);
    }

    /// Home says the sentences of this app in the person's language, and leaves
    /// what stands between the marks as it is.
    #[test]
    fn names_are_marked_as_somebody_elses_words() {
        let mut app = opened("people");
        let mut offers = offers("p", "available");
        offers[2]["models"] = json!([{"id": "1", "title": "More", "revision": "r"}]);
        let people =
            json!([{"name": "Bro\u{2069}wser", "offers": offers}, {"name": " ", "offers": []}]);
        let mut all = list(
            json!([
                {"offer_id": "h", "kind": "remote_model", "name": "Sharing", "shared": false},
                mine("m", "remote_model", false)
            ]),
            people,
        );
        all["set_up_here"] = json!(["Assistant"]);
        answer(&mut app, all);
        let mut shown = String::new();
        for action in ["people", "person.0", "models.2", "mine"] {
            app.act(action);
            app.busy = false;
            shown += &format!("{:?}", app.screen().unwrap().blocks());
        }
        let shown = shown.replace("\\u{2068}", "<").replace("\\u{2069}", ">");
        for wanted in [
            "\"<Bro\u{fffd}wser>\"",
            "\"A contact without a name\"",
            "administrator: <Assistant>",
            "You can ask <Bro\u{fffd}wser> for this.",
            "Ask for: <More>",
            "Share: <Sharing>",
            "Share: AI model",
        ] {
            assert!(shown.contains(wanted), "{wanted} is not in\n{shown}");
        }
    }

    /// Every page fits a screen, whatever names others chose and however many
    /// things there are: `Document` refuses what Home would refuse.
    #[test]
    fn every_page_fits_a_screen() {
        let odd = "x\u{7}\n🙂".repeat(400);
        let hosted: Vec<_> = (0..32)
            .map(|at| {
                json!({"offer_id": format!("h{at}"), "kind": "remote_model",
                    "name": odd, "shared": at % 2 == 0, "terms": {"ack": "a", "text": odd}})
            })
            .collect();
        let people: Vec<_> = (0..4)
            .map(|at| {
                let mut offers = offers(&format!("p{at}"), "requested");
                let models: Vec<_> = (0..16)
                    .map(|n| json!({"id": n.to_string(), "title": odd, "revision": "r"}))
                    .collect();
                offers[2]["models"] = json!(models);
                json!({"name": odd, "offers": offers})
            })
            .collect();
        let long = json!({"mine": hosted, "people": people, "page": 1, "pages": 3,
            "set_up_here": vec![odd; 32]});
        let mut app = opened("mine");
        app.changed(Answer::no(&"why ".repeat(900)), String::new());
        for round in 0..2 {
            for _ in 0..9 {
                let page = app.screen().unwrap();
                assert!(labels(&page).len() <= 8, "{}", labels(&page).len());
                app.act("next");
                answer(&mut app, long.clone());
            }
            if round == 0 {
                app.act("people");
            }
        }
        app.act("person.0");
        assert_eq!(labels(&app.screen().unwrap()).len(), 6);
        app.act("models.2");
        app.busy = false;
        for _ in 0..4 {
            assert!(labels(&app.screen().unwrap()).len() <= 8);
            app.act("next");
        }
    }

    #[test]
    fn no_page_uses_a_word_that_people_do_not_know() {
        let mut app = opened("mine");
        let mut shown = text(&app.screen().unwrap());
        let all = json!([
            mine("a", "remote_model", true),
            mine("b", "browser_engine", false),
            mine("c", "remote_exit", true)
        ]);
        let people = json!([{"name": "Anna", "offers": offers("anna", "requested")}]);
        answer(&mut app, list(all, people));
        for action in ["mine", "people", "person.0", "models.2"] {
            app.act(action);
            app.no_models_yet();
            app.busy = false;
            shown += &text(&app.screen().unwrap());
        }
        for word in [
            "internet", "network", "carrier", "did:", "capsule", "runtime",
        ] {
            assert!(!shown.to_lowercase().contains(word), "{word}: {shown}");
        }
    }

    /// Whatever comes first, a person never sees another page than the one they
    /// opened: until it is named there is no page and nothing to press.
    #[test]
    fn no_page_is_shown_before_one_is_named() {
        let one = || list(json!([mine("m", "remote_model", false)]), json!([]));
        for (view, title, other) in [
            ("people", "What your contacts share", "Share: AI model"),
            ("mine", "What you share", "More contacts"),
        ] {
            let mut app = Sharing::default();
            answer(&mut app, one());
            let page = app.screen().unwrap();
            assert!(labels(&page).is_empty(), "{}", text(&page));
            assert!(!text(&page).contains("share"), "{}", text(&page));
            app.open(json!({"view": view}).to_string().as_bytes());
            answer(&mut app, one());
            let page = app.screen().unwrap();
            let named = |block: &Block| matches!(block, Block::Heading { spans, .. } if *spans == [Span::Plain(title.into())]);
            assert!(page.blocks().iter().any(named), "{}", text(&page));
            assert!(labels(&page).iter().all(|(_, label)| label != other));
        }
    }

    /// The press that starts the app needs one look at the list, so nothing on
    /// the screen moves away under the next press. Every later opening looks again.
    #[test]
    fn the_start_looks_once_and_every_later_opening_looks_again() {
        let one = || list(json!([mine("m", "remote_model", false)]), json!([]));
        for view in ["mine", "people"] {
            let mut app = opened(view);
            answer(&mut app, one());
            assert!(!text(&app.screen().unwrap()).contains("One moment"));
            let named = format!(r#"{{"view":"{view}"}}"#);
            for _ in 0..2 {
                assert!(matches!(app.open(named.as_bytes()), Step::Look), "{view}");
                answer(&mut app, one());
            }
        }
        // Somebody who did something first opens it later, not at the start.
        let mut app = opened("mine");
        answer(&mut app, one());
        app.act("people");
        assert!(matches!(app.open(br#"{"view":"mine"}"#), Step::Look));
    }

    #[test]
    fn a_control_that_is_not_there_does_nothing() {
        let mut app = Sharing::default();
        for action in [
            "share.0", "stop.9", "person.7", "ask.x", "model.1", "remove", "?",
        ] {
            assert!(matches!(app.act(action), Step::Stay), "{action}");
        }
        assert!(matches!(app.open(b"{}"), Step::Stay));
        assert!(matches!(app.open(b"not json"), Step::Stay));
    }
}
