//! The screens. Home shows at most 8 controls and 32 blocks at a time, so each
//! screen does one thing and has a way back.

use elastos_capsule_os::ui::{Block, Confirmation, Control, Item, Span, Table};
use elastos_capsule_os::{Choice, Document};

use crate::summary::{key, Contact, Contacts, Public, Summary, Visible};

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
        ("", "setup") => "Create your Profile first.",
        ("", _) => PROFILE_UNREADABLE,
        _ => "This Home has no way to other people's Homes, so nobody can be added here.",
    }
}

const PROFILE_UNREADABLE: &str =
    "Profile could not be verified. Use Recovery in System before continuing.";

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
    pub summary: Option<Summary>,
    /// Why there is nothing to show.
    pub trouble: String,
    pub page: usize,
    /// An ID that the person typed or another app handed over, to be added only
    /// on a press.
    pub wanted: Option<String>,
    /// What Home knows about that ID, in its words.
    pub who: String,
}

type Drawn = Result<(), String>;

/// Home refuses a text with other control characters and one over 1000 bytes,
/// and a refused screen ends the app. Names come from other people, and a mark
/// that changes the direction of writing could turn the words around a name. As
/// in Home's pages it becomes a visible sign. The stored name is unchanged.
fn clean(text: &str) -> String {
    text.chars()
        .map(|ch| match ch {
            '\u{61c}'
            | '\u{200e}'
            | '\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2066}'..='\u{2069}' => '\u{fffd}',
            ch if ch.is_control() => ' ',
            ch => ch,
        })
        .take(160)
        .collect()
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
        "" => "Somebody",
        name => name,
    };
    format!(
        "{who} invites you to write to each other on Home.\n\
         Open People on your Home and paste this message:\n{id}"
    )
}

/// The one ID in what somebody pasted: an invite, or an ID alone. A text with
/// two different ones names nobody.
pub fn invited(text: &str) -> Option<&str> {
    let mut ids = text
        .split(|ch: char| !ch.is_ascii_alphanumeric() && ch != ':')
        .filter(|word| word.len() > 9 && word.starts_with("did:key:z"));
    let first = ids.next()?;
    ids.all(|other| other == first).then_some(first)
}

impl State {
    pub fn screen(&self) -> Result<Document, String> {
        let mut page = Document::new();
        let Some(summary) = &self.summary else {
            match self.trouble.as_str() {
                "" => page.paragraph("Opening your contacts…")?,
                why => {
                    page.paragraph(&clean(why))?;
                    page.button("again", "Try again")?;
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
            "" => Ok(()),
            told => page.push(Block::Paragraph {
                spans: vec![Span::Strong(clean(told))],
            }),
        }
    }

    fn contacts(&self, page: &mut Document, summary: &Summary) -> Drawn {
        let contacts = &summary.contacts;
        page.heading(1, &format!("Contacts ({})", contacts.connected))?;
        self.tell(page)?;
        let searching = !summary.find.is_empty();
        if summary.requests > 0 {
            let many = if summary.requests == 1 { "" } else { "s" };
            page.paragraph(&format!(
                "{} contact request{many} waiting in Inbox.",
                summary.requests
            ))?;
            if !searching {
                page.button("open.inbox", "Open Inbox")?;
            }
        }
        if contacts.undelivered {
            page.paragraph(
                "Some requests can't be delivered yet. Ask them to update, or turn on Public on both Homes.",
            )?;
        }
        if contacts.all == 0 {
            page.paragraph("No contacts yet.")?;
        }
        let room = match searching {
            true => FOUND_BUTTONS,
            false => CONTACT_BUTTONS - usize::from(summary.requests > 0),
        };
        if searching {
            page.paragraph(&match contacts.found {
                0 => format!("Nobody here has “{}” in their name.", clean(&summary.find)),
                found => format!("{found} with “{}” in their name:", clean(&summary.find)),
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
                page.button("more.people", "More people")?;
            }
            self.not_listed(page, contacts)?;
        } else {
            self.table(page, summary)?;
        }
        if searching || contacts.all > room {
            page.text_field("find", "Open somebody: type their name")?;
        }
        if searching {
            // The other parts of People are there again with everybody.
            return page.button("find.all", "Show everybody");
        }
        page.push(Block::Rule)?;
        if summary.public.configured {
            page.button("view.add", "Invite someone")?;
        } else {
            page.paragraph(nobody_to_add(summary))?;
        }
        page.button("view.profile", "Your Profile")?;
        page.button("view.public", "Public")
    }

    fn table(&self, page: &mut Document, summary: &Summary) -> Drawn {
        let contacts = &summary.contacts;
        let pages = contacts.rows.len().div_ceil(TABLE_ROWS).max(1);
        let shown = contacts.rows.iter().skip(self.page % pages * TABLE_ROWS);
        let rows: Vec<_> = shown
            .take(TABLE_ROWS)
            .map(|contact| vec![clean(&contact.title()), clean(&contact.status())])
            .collect();
        page.push(Block::Table(Table(
            vec!["Name".into(), "Status".into()],
            rows,
        )))?;
        self.not_listed(page, contacts)?;
        if pages > 1 {
            page.button("more.people", "More people")?;
        }
        Ok(())
    }

    fn not_listed(&self, page: &mut Document, contacts: &Contacts) -> Drawn {
        match contacts.found.saturating_sub(contacts.rows.len()) {
            0 => Ok(()),
            more => page.paragraph(&format!(
                "{more} more are not in this list. Type a name to find them."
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
            page.button(&format!("open.chat-room.{key}"), "Message")?;
        }
        // Remove ends an accepted relationship. The other states have nothing
        // to end, and stay until a fresh request reopens them.
        if contact.relationship == "connected" {
            // The name is a piece of its own, and Home keeps each piece in place.
            page.push(Block::ModalConfirm(Confirmation(
                Control::new(&format!("remove.{key}"), "Remove"),
                vec![
                    Span::Plain("Remove ".into()),
                    Span::Plain(clean(&contact.title())),
                    Span::Plain(" from People?".into()),
                ],
            )))?;
        }
        page.button("view.contacts", "Back to your contacts")
    }

    fn add(&self, page: &mut Document, summary: &Summary) -> Drawn {
        page.heading(
            1,
            match self.wanted {
                None if summary.public.configured => "Invite someone you know",
                _ => "Add somebody",
            },
        )?;
        self.tell(page)?;
        if summary.id.is_empty() {
            page.paragraph(nobody_to_add(summary))?;
            page.button("view.profile", "Your Profile")?;
        } else if !summary.public.configured {
            page.paragraph(nobody_to_add(summary))?;
        } else if let Some(wanted) = &self.wanted {
            page.paragraph("Send a contact request to this person?")?;
            page.push(Block::Code {
                text: clean(wanted),
            })?;
            if !self.who.is_empty() {
                page.paragraph(&clean(&self.who))?;
            }
            page.button("add.wanted", "Send request")?;
            page.button("add.other", "Somebody else")?;
        } else {
            page.paragraph(
                "Let them scan this, or send it to them. Then you can write to each other.",
            )?;
            let name = summary.profile.as_ref().map_or("", |it| it.name.as_str());
            page.push(Block::Code {
                text: invite(name, &summary.id),
            })?;
            page.text_field("add", "Did you get an invite? Paste it here")?;
            if !summary.public.enabled && !summary.in_community {
                page.paragraph("Only people with your invite can find you.")?;
            }
        }
        if summary.requests > 0 {
            page.button("open.inbox", "Open Inbox")?;
        }
        page.button(
            "view.contacts",
            match summary.contacts.all {
                0 => "Your contacts",
                _ => "Back to your contacts",
            },
        )
    }

    fn profile(&self, page: &mut Document, summary: &Summary) -> Drawn {
        let profile = summary.profile.clone().unwrap_or_default();
        match profile.state.as_str() {
            "ready" => {
                page.heading(1, "Your Profile")?;
                self.tell(page)?;
                page.push(Block::Paragraph {
                    spans: vec![
                        Span::Plain("Your name: ".into()),
                        Span::Strong(clean(&profile.name)),
                    ],
                })?;
                page.text_field("name", "Change your name")?;
            }
            "setup" => {
                page.heading(1, "Create your Profile")?;
                self.tell(page)?;
                page.paragraph(
                    "Choose the name people see. Public stays off until you turn it on.",
                )?;
                if !profile.suggested.is_empty() {
                    let label = format!("Use “{}”", clean(&profile.suggested));
                    page.button("name.suggested", &label)?;
                }
                page.text_field("name", "Your name")?;
            }
            _ => {
                page.heading(1, "Profile unavailable")?;
                self.tell(page)?;
                page.paragraph(PROFILE_UNREADABLE)?;
            }
        }
        if !summary.id.is_empty() {
            page.paragraph(match summary.public.configured {
                true => "Your ID. Give it to somebody who wants to add you.",
                false => "Your ID.",
            })?;
            page.push(Block::Code {
                text: clean(&summary.id),
            })?;
        }
        page.button("view.contacts", "Back to your contacts")
    }

    fn public(&self, page: &mut Document, summary: &Summary) -> Drawn {
        let public = &summary.public;
        page.heading(1, "Public")?;
        self.tell(page)?;
        match summary.id.is_empty() {
            true => page.paragraph(nobody_to_add(summary))?,
            false => page.paragraph(&clean(&public.message))?,
        }
        if public.enabled && matches!(public.status.as_str(), "visible" | "connecting") {
            page.paragraph("People can find you while you are signed in to Home.")?;
        }
        if public.configured && public.status != "community_left" {
            page.push(Block::Choice {
                control: Control::new("public", "Let people find me"),
                state: Choice::Toggle(public.enabled),
            })?;
            page.button("refresh", "Refresh")?;
        }
        // The list shows while the person is public; otherwise the line above
        // says why there is nobody to show.
        if !public.rows.is_empty() || public.status == "visible" {
            page.heading(2, &format!("Public now ({})", public.all))?;
            if public.rows.is_empty() {
                page.paragraph("No one else is public right now.")?;
            }
            self.visible(page, public)?;
        }
        page.button("view.contacts", "Back to your contacts")
    }

    fn visible(&self, page: &mut Document, public: &Public) -> Drawn {
        let addable: Vec<&Visible> = public.rows.iter().filter(|row| row.addable()).collect();
        let pages = addable.len().div_ceil(PUBLIC_BUTTONS).max(1);
        for person in addable
            .iter()
            .skip(self.page % pages * PUBLIC_BUTTONS)
            .take(PUBLIC_BUTTONS)
        {
            let label = format!("Add {}", clean(&person.name));
            page.button(&format!("visible.{}", key(&person.id)), &label)?;
        }
        if pages > 1 {
            page.button("more.public", "More people")?;
        }
        let known: Vec<&Visible> = public.rows.iter().filter(|row| !row.addable()).collect();
        if !known.is_empty() {
            let lines = known.iter().take(PUBLIC_LINES);
            page.push(Block::List {
                ordered: false,
                items: lines
                    .map(|person| Item::Spans(spans(&person.name, person.relationship())))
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
