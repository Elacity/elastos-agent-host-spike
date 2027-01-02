//! The screens. Home shows at most 8 controls and 32 blocks at a time, so each
//! screen does one thing and has a way back.

use elastos_capsule_os::ui::{Block, Confirmation, Control, Item, Span, Table};
use elastos_capsule_os::{Choice, Document};

use crate::summary::{key, theirs, Contact, Contacts, Public, Summary, Visible};

/// Contacts that have a button of their own. With more, a table lists them and
/// the person types a name.
const CONTACT_BUTTONS: usize = 5;
/// The same for the contacts that a typed name found. The field and the way back
/// to all of them need two places. More than these turn pages, so that everybody
/// can be opened, also Ann beside Anna and Anne.
const FOUND_BUTTONS: usize = 6;
pub const TABLE_ROWS: usize = 24;
pub const PUBLIC_BUTTONS: usize = 4;
const PUBLIC_LINES: usize = 20;

/// Why nobody can be added now. Home offers Public and invites only with a
/// Profile, so a missing one comes first. Until there is one, Home does not say
/// whether it reaches other Homes, so nothing is promised.
fn nobody_to_add(summary: &Summary) -> &'static str {
    let state = summary.profile.as_ref().map_or("", |it| it.state.as_str());
    match (summary.id.as_str(), state) {
        ("", "setup") => say!("people.create_your_profile_first"),
        ("", _) => PROFILE_UNREADABLE,
        _ => say!("people.this_home_has_no_way_to_other_peoples_homes"),
    }
}

const PROFILE_UNREADABLE: &str = say!("people.profile_could_not_be_verified_use_recovery_in");

#[derive(Clone, Debug, Default, PartialEq)]
pub enum View {
    #[default]
    Contacts,
    /// One contact, by its id.
    Contact(String),
    Add,
    Profile,
    Public,
}

/// Everything a screen depends on.
#[derive(Default)]
pub struct State {
    pub view: View,
    /// The line about what the person did last.
    pub told: String,
    /// The last picture is still on the screen after Home did not answer.
    pub stale: bool,
    pub summary: Option<Summary>,
    /// Why there is nothing to show.
    pub trouble: String,
    pub page: usize,
    /// An ID that the person typed or another app handed over, to be added only
    /// on a press.
    pub wanted: Option<String>,
    /// What Home knows about that ID, in its words.
    pub who: String,
    /// Home's name for the person whom it named behind a number. A request is
    /// for them and for nobody who has the number later.
    pub person: String,
    /// What the person typed to add somebody, or as their name, while Home could
    /// not use it.
    pub typed: String,
    pub name: String,
}

type Drawn = Result<(), String>;

/// Marks that turn the direction of the words after them. A name shows them as
/// a sign, as in every question of Home, so it cannot turn the words around it.
const MARKS: [char; 12] = [
    '\u{061c}', '\u{200e}', '\u{200f}', '\u{202a}', '\u{202b}', '\u{202c}', '\u{202d}', '\u{202e}',
    '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
];

/// The bytes that Home allows in one text.
const TEXT_BYTES: usize = 1000;

/// Home refuses a text with other control characters and one over its size, and
/// a refused screen ends the app. Names come from other people, and a mark
/// that changes the direction of writing could turn the words around a name. As
/// in Home's pages it becomes a visible sign. The stored name is unchanged. Only
/// the two marks of [`theirs`] around a whole text stay.
pub fn clean(text: &str) -> String {
    let marked = text.strip_prefix('\u{2068}');
    if let Some(name) = marked.and_then(|text| text.strip_suffix('\u{2069}')) {
        return theirs(&plain(name).take(160).collect::<String>());
    }
    plain(text).take(160).collect()
}

/// What Home says, whole: its last words can be the ones that count.
fn sentence(text: &str) -> String {
    let mut bytes = 0;
    plain(text)
        .take_while(|ch| {
            bytes += ch.len_utf8();
            bytes <= TEXT_BYTES
        })
        .collect()
}

fn plain(text: &str) -> impl Iterator<Item = char> + '_ {
    text.chars().map(|ch| match ch {
        ch if ch.is_control() => ' ',
        ch if MARKS.contains(&ch) => '\u{fffd}',
        ch => ch,
    })
}

fn spans(name: &str, more: &str) -> Vec<Span> {
    let mut spans = vec![Span::Strong(clean(name))];
    if !more.is_empty() {
        spans.push(Span::Plain(format!(" · {}", clean(more))));
    }
    spans
}

/// A button's text is one piece, so it wraps as one on a phone.
fn label(name: &str, more: &str) -> String {
    match more {
        "" => clean(name),
        more => format!("{} · {}", clean(name), clean(more)),
    }
}

/// What a person sends to a friend. Home's page draws the ID in it as a picture
/// and copies the whole message. The friend's People finds the ID in it.
pub fn invite(name: &str, id: &str) -> String {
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
/// two different ones names nobody. The ID of somebody who exchanged their key
/// has a second part after a `#`.
pub fn invited(text: &str) -> Option<&str> {
    let mut ids = text
        .split(|ch: char| !ch.is_ascii_alphanumeric() && ch != ':' && ch != '#')
        .map(|word| word.trim_matches('#'))
        .filter(|word| word.len() > 9 && word.starts_with("did:key:z"));
    let first = ids.next()?;
    ids.all(|other| other == first).then_some(first)
}

/// A field that comes with what the person typed before, when Home could not use
/// it. Home's page puts a text that it sent back into the field when it stands
/// right above it.
fn field(page: &mut Document, action: &str, label: &str, typed: &str) -> Drawn {
    if !typed.is_empty() {
        let text = sentence(typed);
        page.push(Block::Code { text })?;
    }
    page.text_field(action, label)
}

impl State {
    pub fn screen(&self) -> Result<Document, String> {
        let mut page = Document::new();
        let Some(summary) = &self.summary else {
            match self.trouble.as_str() {
                "" => page.paragraph(say!("people.opening_your_contacts"))?,
                why => {
                    page.paragraph(&sentence(why))?;
                    page.button("again", say!("people.try_again"))?;
                }
            }
            return Ok(page);
        };
        match &self.view {
            View::Contacts => self.contacts(&mut page, summary)?,
            View::Contact(id) => match contact(summary, id) {
                Some(contact) => self.contact(&mut page, contact)?,
                None => self.contacts(&mut page, summary)?,
            },
            View::Add => self.add(&mut page, summary)?,
            View::Profile => self.profile(&mut page, summary)?,
            View::Public => self.public(&mut page, summary)?,
        }
        Ok(page)
    }

    fn tell(&self, page: &mut Document) -> Drawn {
        match self.told.as_str() {
            "" => {}
            told => page.push(Block::Paragraph {
                spans: vec![Span::Strong(sentence(told))],
            })?,
        }
        if self.stale {
            page.push(Block::Paragraph {
                spans: vec![Span::Strong(clean(say!(
                    "people.home_did_not_answer_what_you_see_may_be_old"
                )))],
            })?;
        }
        Ok(())
    }

    fn requests(page: &mut Document, summary: &Summary, show_button: bool) -> Drawn {
        if summary.requests > 0 {
            let many = if summary.requests == 1 { "" } else { "s" };
            page.paragraph(&format!(
                say!("people.requests_contact_request_many_waiting_in"),
                requests = summary.requests,
                many = many
            ))?;
            if show_button {
                page.button("open.inbox", say!("people.open_inbox"))?;
            }
        }
        Ok(())
    }

    fn contacts(&self, page: &mut Document, summary: &Summary) -> Drawn {
        let contacts = &summary.contacts;
        let (_, blocked) = summary.asked();
        let (title, many) = match blocked {
            true => (say!("people.blocked"), contacts.all),
            false => (say!("people.contacts"), contacts.connected),
        };
        page.heading(1, &format!("{title} ({many})"))?;
        self.tell(page)?;
        let searching = !summary.find.is_empty();
        let others = !blocked && summary.blocked.all > 0;
        if !blocked {
            Self::requests(page, summary, !searching)?;
        }
        if contacts.undelivered {
            page.paragraph(say!("people.some_requests_cant_be_delivered_yet_ask_them"))?;
        }
        if contacts.all == 0 {
            page.paragraph(match blocked {
                true => say!("people.you_have_blocked_nobody"),
                false => say!("people.no_contacts_yet"),
            })?;
        }
        let room = match searching {
            true => FOUND_BUTTONS,
            false => CONTACT_BUTTONS - usize::from(summary.requests > 0) - usize::from(others),
        };
        if searching {
            page.paragraph(&match contacts.found {
                0 => format!(
                    say!("people.nobody_here_has_find_in_their_name"),
                    find = clean(&theirs(&summary.find))
                ),
                found => format!(
                    say!("people.found_with_find_in_their_name"),
                    found = found,
                    find = clean(&theirs(&summary.find))
                ),
            })?;
        }
        if searching || contacts.found <= room {
            let turns = contacts.rows.len() > room;
            let shown = if turns { room - 1 } else { room };
            let pages = contacts.rows.len().div_ceil(shown).max(1);
            let first = self.page % pages * shown;
            for contact in contacts.rows.iter().skip(first).take(shown) {
                let status = if contact.name.trim().is_empty() {
                    String::new()
                } else {
                    contact.status()
                };
                let label = label(&contact.title(), &status);
                page.button(&format!("person.{}", key(&contact.id)), &label)?;
            }
            if turns {
                page.button("more.people", say!("people.more_people"))?;
            }
            self.not_listed(page, contacts)?;
        } else {
            self.table(page, summary)?;
        }
        if searching || contacts.all > room {
            page.text_field("find", say!("people.open_somebody_type_their_name"))?;
        }
        if searching {
            // The other parts of People are there again with everybody.
            return page.button("find.all", say!("people.show_everybody"));
        }
        page.push(Block::Rule)?;
        if blocked {
            return page.button("view.contacts", say!("people.back_to_your_contacts"));
        }
        if others && !searching {
            let label = format!(say!("people.blocked_all"), all = summary.blocked.all);
            page.button("view.blocked", &label)?;
        }
        if summary.public.configured {
            page.button("view.add", say!("people.invite_someone"))?;
        } else {
            page.paragraph(nobody_to_add(summary))?;
        }
        page.button("view.profile", say!("people.your_profile"))?;
        page.button("view.public", say!("people.public"))
    }

    fn table(&self, page: &mut Document, summary: &Summary) -> Drawn {
        let contacts = &summary.contacts;
        let pages = contacts.rows.len().div_ceil(TABLE_ROWS).max(1);
        let shown = contacts.rows.iter().skip(self.page % pages * TABLE_ROWS);
        let rows: Vec<_> = shown
            .take(TABLE_ROWS)
            .map(|contact| {
                let name = match contact.name.trim() {
                    "" => String::new(),
                    name => clean(&theirs(name)),
                };
                vec![name, clean(&contact.status())]
            })
            .collect();
        page.push(Block::Table(Table(
            vec![say!("people.name").into(), say!("people.status").into()],
            rows,
        )))?;
        self.not_listed(page, contacts)?;
        if pages > 1 {
            page.button("more.people", say!("people.more_people"))?;
        }
        Ok(())
    }

    fn not_listed(&self, page: &mut Document, contacts: &Contacts) -> Drawn {
        match contacts.found.saturating_sub(contacts.rows.len()) {
            0 => Ok(()),
            more => page.paragraph(&format!(
                say!("people.more_more_are_not_in_this_list_type_a_name_to"),
                more = more
            )),
        }
    }

    fn contact(&self, page: &mut Document, contact: &Contact) -> Drawn {
        page.heading(1, &clean(&contact.title()))?;
        self.tell(page)?;
        let status = contact.status();
        if !status.is_empty() && !contact.name.trim().is_empty() {
            page.paragraph(&clean(&status))?;
        }
        let key = key(&contact.id);
        if contact.can_message {
            page.button(&format!("open.chat-room.{key}"), say!("people.message"))?;
        }
        if contact.relationship == "on_hold" {
            page.paragraph(say!("people.there_is_a_new_key_for_them_perhaps_somebody"))?;
            page.paragraph(say!("people.call_them_or_meet_them_and_do_not_ask_in_chat"))?;
            page.text_field(
                &format!("digits.{key}"),
                say!("people.the_24_digits_they_tell_you"),
            )?;
        }
        // Remove ends an accepted relationship. The other states have nothing
        // to end, and stay until a fresh request reopens them.
        if contact.relationship == "connected" {
            // Home copies the complete address from the code block.
            if let Some(id) = contact
                .public_id
                .strip_prefix("did:key:")
                .filter(|id| id.starts_with('z'))
            {
                page.paragraph(&clean(&theirs(id)))?;
                page.push(Block::Code {
                    text: clean(&contact.public_id),
                })?;
            }
        }
        if ["connected", "on_hold"].contains(&contact.relationship.as_str()) {
            // The name is a piece of its own, and Home keeps each piece in place.
            page.push(Block::ModalConfirm(Confirmation(
                Control::new(&format!("remove.{key}"), say!("people.remove")),
                vec![
                    Span::Plain(say!("people.remove_2").into()),
                    Span::Plain(clean(&contact.title())),
                    Span::Plain(say!("people.from_people").into()),
                ],
            )))?;
        }
        if contact.relationship == "blocked" {
            page.paragraph(say!("people.they_cannot_write_to_you_or_ask_to_be_your"))?;
            page.button(&format!("unblock.{key}"), say!("people.unblock"))?;
            return page.button("view.blocked", say!("people.back_to_blocked_people"));
        }
        page.button("view.contacts", say!("people.back_to_your_contacts"))
    }

    fn add(&self, page: &mut Document, summary: &Summary) -> Drawn {
        page.heading(
            1,
            match self.wanted {
                None if summary.public.configured => say!("people.invite_someone_you_know"),
                _ => say!("people.add_somebody"),
            },
        )?;
        self.tell(page)?;
        if summary.id.is_empty() {
            page.paragraph(nobody_to_add(summary))?;
            page.button("view.profile", say!("people.your_profile"))?;
        } else if !summary.public.configured {
            page.paragraph(nobody_to_add(summary))?;
        } else if let Some(wanted) = &self.wanted {
            page.paragraph(say!("people.send_a_contact_request_to_this_person"))?;
            page.push(Block::Code {
                text: clean(wanted),
            })?;
            if !self.who.is_empty() {
                page.paragraph(&sentence(&self.who))?;
            }
            page.button("add.wanted", say!("people.send_request"))?;
            page.button("add.other", say!("people.somebody_else"))?;
        } else {
            page.paragraph(say!("people.let_them_scan_this_or_send_it_to_them_then"))?;
            let name = summary.profile.as_ref().map_or("", |it| it.name.as_str());
            page.push(Block::Code {
                text: invite(name, &summary.id),
            })?;
            if !summary.number.is_empty() {
                page.paragraph(say!("people.people_you_know_can_also_reach_you_by_your"))?;
                page.push(Block::Code {
                    text: clean(&summary.number),
                })?;
            }
            field(
                page,
                "add",
                match summary.numbers {
                    true => say!("people.paste_an_invite_here_or_type_an_elastos"),
                    false => say!("people.did_you_get_an_invite_paste_it_here"),
                },
                &self.typed,
            )?;
            // While Home does not know whether there is a number, nobody can say
            // that only the invite leads here.
            if !summary.public.enabled && !summary.in_community && !summary.number_unknown {
                page.paragraph(match summary.number.is_empty() {
                    true => say!("people.only_people_with_your_invite_can_find_you"),
                    false => say!("people.only_people_with_your_invite_or_your_number"),
                })?;
            }
        }
        Self::requests(page, summary, true)?;
        page.button(
            "view.contacts",
            match summary.contacts.all {
                0 => say!("people.your_contacts"),
                _ => say!("people.back_to_your_contacts"),
            },
        )
    }

    fn profile(&self, page: &mut Document, summary: &Summary) -> Drawn {
        let profile = summary.profile.clone().unwrap_or_default();
        match profile.state.as_str() {
            "ready" => {
                page.heading(1, say!("people.your_profile"))?;
                self.tell(page)?;
                page.push(Block::Paragraph {
                    spans: vec![
                        Span::Plain(say!("people.your_name").into()),
                        Span::Strong(clean(&theirs(&profile.name))),
                    ],
                })?;
                field(page, "name", say!("people.change_your_name"), &self.name)?;
            }
            "setup" => {
                page.heading(1, say!("people.create_your_profile"))?;
                self.tell(page)?;
                page.paragraph(say!("people.choose_the_name_people_see_public_stays_off"))?;
                if !profile.suggested.is_empty() {
                    let label = format!(
                        say!("people.use_suggested"),
                        suggested = clean(&theirs(&profile.suggested))
                    );
                    page.button("name.suggested", &label)?;
                }
                field(page, "name", say!("people.your_name_2"), &self.name)?;
            }
            _ => {
                page.heading(1, say!("people.profile_unavailable"))?;
                self.tell(page)?;
                page.paragraph(PROFILE_UNREADABLE)?;
            }
        }
        if !summary.id.is_empty() {
            page.paragraph(match summary.public.configured {
                true => say!("people.your_id_give_it_to_somebody_who_wants_to_add"),
                false => say!("people.your_id"),
            })?;
            page.push(Block::Code {
                text: clean(&summary.id),
            })?;
        }
        if !summary.number.is_empty() {
            page.paragraph(say!("people.your_elastos_number_it_is_shorter_and_it"))?;
            page.push(Block::Code {
                text: clean(&summary.number),
            })?;
        }
        page.button("view.contacts", say!("people.back_to_your_contacts"))
    }

    fn public(&self, page: &mut Document, summary: &Summary) -> Drawn {
        let public = &summary.public;
        page.heading(1, say!("people.public"))?;
        self.tell(page)?;
        match summary.id.is_empty() {
            true => page.paragraph(nobody_to_add(summary))?,
            false => page.paragraph(&sentence(&public.message))?,
        }
        if public.enabled && matches!(public.status.as_str(), "visible" | "connecting") {
            page.paragraph(say!("people.people_can_find_you_while_you_are_signed_in"))?;
        }
        if public.configured && public.status != "community_left" {
            page.push(Block::Choice {
                control: Control::new("public", say!("people.let_people_find_me")),
                state: Choice::Toggle(public.enabled),
            })?;
            page.button("refresh", say!("people.refresh"))?;
        }
        // The list shows while the person is public; otherwise the line above
        // says why there is nobody to show.
        if !public.rows.is_empty() || public.status == "visible" {
            page.heading(2, &format!(say!("people.public_now_all"), all = public.all))?;
            if public.rows.is_empty() {
                page.paragraph(say!("people.no_one_else_is_public_right_now"))?;
            }
            self.visible(page, public)?;
        }
        page.button("view.contacts", say!("people.back_to_your_contacts"))
    }

    fn visible(&self, page: &mut Document, public: &Public) -> Drawn {
        let addable: Vec<&Visible> = public.rows.iter().filter(|row| row.addable()).collect();
        let pages = addable.len().div_ceil(PUBLIC_BUTTONS).max(1);
        for person in addable
            .iter()
            .skip(self.page % pages * PUBLIC_BUTTONS)
            .take(PUBLIC_BUTTONS)
        {
            let label = format!(say!("people.add_name"), name = clean(&theirs(&person.name)));
            page.button(&format!("visible.{}", key(&person.id)), &label)?;
        }
        if pages > 1 {
            page.button("more.public", say!("people.more_people"))?;
        }
        let known: Vec<&Visible> = public.rows.iter().filter(|row| !row.addable()).collect();
        if !known.is_empty() {
            let lines = known.iter().take(PUBLIC_LINES);
            page.push(Block::List {
                ordered: false,
                items: lines
                    .map(|person| Item::Spans(spans(&theirs(&person.name), person.relationship())))
                    .collect(),
            })?;
        }
        Ok(())
    }
}

/// The contact with this key among those that Home sent.
pub fn contact<'a>(summary: &'a Summary, wanted: &str) -> Option<&'a Contact> {
    summary
        .contacts
        .rows
        .iter()
        .find(|contact| key(&contact.id) == wanted)
}
