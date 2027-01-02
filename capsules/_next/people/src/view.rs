//! The screen: People, Public and Profile side by side as tabs, one person in
//! a pane of their own, and the question before something ends.

use elastos_capsule_os::v3::words::RowButton;
use elastos_capsule_os::v3::{Picture, Row, Screen, Span, TextRole, Tone};

use crate::answers::{Contact, Me, Visible};
use crate::words::{clean, day, fits, strong, theirs, told};
use crate::{invite, is_number, Asks, People, Show, Tab, MY_ID, PEOPLE, PUBLIC, SILENT};

/// From this many people on there is a field to look for a name.
const SEARCH_FROM: usize = 8;
/// So many names stand in the line about requests.
const NAMES: usize = 3;
/// And so many in the menu beside it, which holds 64.
const MENU_NAMES: usize = 40;
/// What the fields take, in bytes: an ID or a name, and a part of a name.
const FIELD: usize = 512;
const FIND: usize = 200;

impl Tab {
    pub fn page(self) -> &'static str {
        match self {
            Self::People => "page.people",
            Self::Public => "page.public",
            Self::Profile => "page.profile",
        }
    }

    pub fn of(page: &str) -> Option<Self> {
        let all = [Self::People, Self::Public, Self::Profile];
        all.into_iter().find(|tab| tab.page() == page)
    }
}

impl Show {
    pub fn key(self) -> &'static str {
        match self {
            Self::Everybody => "everybody",
            Self::Blocked => "blocked",
        }
    }
}

/// "Anna", "Anna and Bo", "Anna, Bo, Cleo and 4 others".
fn names(all: &[String], count: usize) -> String {
    let mut shown: Vec<_> = all.iter().take(NAMES).cloned().collect();
    match count.saturating_sub(shown.len()) {
        0 => {}
        1 => shown.push(say!("people.one_other").into()),
        others => shown.push(format!(say!("people.others_others"), others = others)),
    }
    let last = shown.pop().unwrap_or_default();
    match shown.is_empty() {
        true => last,
        false => format!(
            say!("people.shown_and_last"),
            shown = shown.join(", "),
            last = last
        ),
    }
}

/// The end of a request's name, for the id of a menu item: 48 hex digits.
pub fn short(id: &str) -> &str {
    let hex = id.rsplit(':').next().unwrap_or_default();
    hex.get(hex.len().saturating_sub(48)..).unwrap_or(hex)
}

impl People {
    pub fn draw(&self, page: &mut Screen) {
        page.title(say!("people.people"));
        page.status("told", &told(&self.told.0)).tone(self.told.1);
        let Some(me) = self.me.as_ref().filter(|_| self.opened()) else {
            match self.trouble.as_str() {
                "" => page.text("opening", say!("people.opening_your_contacts")),
                why => {
                    page.button("again", say!("people.try_again"))
                        .icon("refresh")
                        .primary();
                    page.text("trouble", &told(why))
                }
            };
            return;
        };
        page.tabs(
            "where",
            say!("people.pages_of_people"),
            self.tab.page(),
            |page| {
                let people = page
                    .page("page.people", say!("people.people"), |page| {
                        self.people(page, me)
                    })
                    .icon("people");
                if self.requests > 0 {
                    // Only the number: three tabs fit a phone then.
                    people.badge(&self.requests.to_string(), Tone::Accent);
                }
                let public = page
                    .page("page.public", say!("people.public"), |page| {
                        self.public(page, me)
                    })
                    .icon("eye");
                if me.public.on {
                    public.badge(say!("people.on"), Tone::Good);
                }
                page.page("page.profile", say!("people.profile"), |page| {
                    self.profile(page, me)
                })
                .icon("person");
            },
        );
        self.question(page);
    }

    // -- people --------------------------------------------------------------

    fn people(&self, page: &mut Screen, me: &Me) {
        let labels = (say!("people.contacts"), say!("people.person"));
        let shown = self.person.is_some();
        let list = |page: &mut Screen| {
            self.adding(page, me);
            self.requests(page);
            self.contacts(page);
        };
        let pane = |page: &mut Screen| match &self.person {
            Some(person) => self.person(page, person),
            None => {
                page.text("person.none", say!("people.choose_somebody_to_see_more"))
                    .wide_only();
            }
        };
        // "Block" stands beside everybody. A press that was meant for one person
        // does not reach the next one.
        let whose = format!("people.split.main-{}", self.last_pane.1);
        page.split_about("people.split", labels, shown, list, &whose, pane);
    }

    fn adding(&self, page: &mut Screen, me: &Me) {
        if me.id.is_empty() {
            page.text(
                "add.first",
                say!("people.create_your_profile_first_then_you_can_add"),
            );
            page.button("go.profile", say!("people.your_profile"))
                .icon("person")
                .primary();
            return;
        }
        if !self.may_change {
            return;
        }
        if !me.public.configured() {
            let what = say!("people.this_home_has_no_way_to_other_peoples_homes");
            page.text("add.none", what);
            return;
        }
        // Whoever has no contact yet sees first how to get one.
        if self.contacts.total == 0 && self.show == Show::Everybody && self.requests == 0 {
            self.invite(page, me);
        }
        // By a number nobody is asked before the person has read who has it.
        let send = match is_number(self.add.trim()) {
            true => say!("people.look_up"),
            false => say!("people.send_request"),
        };
        page.form("add", say!("people.add_somebody"), send, |page| {
            page.field("add.id", say!("people.their_invite_or_their_id"))
                .value(&fits(&self.add, FIELD))
                .hint(match me.number.is_some() {
                    true => say!("people.paste_an_invite_here_or_type_an_elastos"),
                    false => say!("people.paste_the_message_that_they_sent_you_or_their"),
                })
                .max_bytes(FIELD)
                .required()
                .while_typing();
        });
        if !self.who.0.is_empty() {
            page.status("add.who", &told(&self.who.0)).tone(self.who.1);
        }
        if let Some(behind) = self.asks_behind() {
            page.button(&format!("add.ask.{behind}"), say!("people.send_request"))
                .primary();
        }
        if self.answer_in_inbox {
            page.button("add.inbox", say!("people.open_inbox"))
                .icon("mail");
        }
    }

    /// What brings two people together: the picture to scan, and the message to
    /// send.
    fn invite(&self, page: &mut Screen, me: &Me) {
        page.card("invite", |page| {
            page.heading("invite.title", 2, say!("people.invite_someone_you_know"));
            let what = say!("people.let_them_scan_this_or_send_it_to_them_then");
            page.text("invite.what", what);
            if self.pictured == me.id {
                let alt = say!("people.your_id_as_a_square_code_that_a_friend_can");
                page.image("invite.picture", Picture::Own(MY_ID.into()), alt);
            }
            page.button("invite.copy", say!("people.copy_the_invite"))
                .icon("copy")
                .primary()
                .copies(&invite(&me.name, &me.id));
            let number = me.own_number();
            if let Some(number) = number {
                let what = say!("people.people_you_know_can_also_reach_you_by_your");
                own_number(page, "invite", what, number);
            }
            // Wait until Home knows which ways to reach this person.
            let known = me.number.as_ref().is_none_or(|number| number.known);
            if !me.public.on && !me.public.in_community && known {
                let note = match number {
                    None => say!("people.anyone_with_your_invite_or_id"),
                    Some(_) => say!("people.anyone_with_your_invite_or_id_or_number"),
                };
                page.text("invite.note", note);
            }
        })
        .label(say!("people.invite_someone"));
    }

    /// Requests are answered in Inbox. Here they are only named.
    fn requests(&self, page: &mut Screen) {
        if self.requests == 0 {
            return;
        }
        let known: Vec<_> = self.asking.iter().map(|it| theirs(&it.name)).collect();
        let who = match known.is_empty() {
            true if self.requests == 1 => say!("people.somebody").to_string(),
            true => format!(say!("people.requests_people"), requests = self.requests),
            false => names(&known, self.requests),
        };
        let rest = match self.requests {
            1 => say!("people.wants_to_be_your_contact"),
            _ => say!("people.want_to_be_your_contact"),
        };
        let block = self.may_change && !self.asking.is_empty();
        page.card("asking", |page| {
            let rest = Span::plain(rest);
            page.rich("asking.who", TextRole::Paragraph, vec![strong(who), rest]);
            page.row("asking.does", |page| {
                page.button("asking.inbox", say!("people.answer_in_inbox"))
                    .icon("mail")
                    .primary();
                if block {
                    page.button("asking.more", say!("people.block_somebody"))
                        .icon("shield")
                        .quiet()
                        .menu("asking.menu");
                }
            });
        })
        .label(say!("people.contact_requests"));
        if block {
            let mut menu = page.menu("asking.menu", say!("people.who_should_not_ask_again"));
            for it in self.asking.iter().take(MENU_NAMES) {
                let id = format!("asking.{}", short(&it.id));
                menu = menu.icon_item(
                    &id,
                    &format!(say!("people.block_name"), name = theirs(&it.name)),
                    "shield",
                );
            }
        }
    }

    fn contacts(&self, page: &mut Screen) {
        let blocked = self.show == Show::Blocked;
        let (title, many) = match blocked {
            true => (say!("people.blocked"), self.contacts.total),
            false => (say!("people.contacts"), self.connected),
        };
        let title = format!("{title} ({many})");
        page.heading("people.title", 2, &title);
        let searching = !self.find.is_empty();
        if self.contacts.total >= SEARCH_FROM || searching {
            page.field("people.find", say!("people.look_for_a_name"))
                .search()
                .max_bytes(FIND)
                .value(&fits(&self.find, FIND));
        }
        if self.blocked > 0 || blocked {
            page.choice("people.show", say!("people.show"))
                .segments()
                .option(Show::Everybody.key(), say!("people.contacts"))
                .option(
                    Show::Blocked.key(),
                    &format!(say!("people.blocked_blocked"), blocked = self.blocked),
                )
                .chosen(self.show.key());
        }
        if self.contacts.rows().any(|contact| contact.note.is_some()) {
            page.text(
                "people.late",
                say!("people.some_requests_cant_be_delivered_yet_ask_them"),
            );
        }
        let empty = match (searching, blocked) {
            (true, _) => {
                let find = theirs(&self.contacts.find);
                format!(
                    say!("people.nobody_here_has_find_in_their_name"),
                    find = find
                )
            }
            (false, true) => say!("people.you_have_blocked_nobody").into(),
            (false, false) => say!("people.no_contacts_yet").into(),
        };
        let label = if blocked {
            say!("people.blocked_people")
        } else {
            say!("people.contacts")
        };
        let open = self.person.as_ref().map(|person| person.id.as_str());
        page.list(PEOPLE, label, self.contacts.version, self.contacts.found)
            .opens()
            .choose_one(open)
            .empty(&empty);
    }

    fn person(&self, page: &mut Screen, person: &Contact) {
        page.heading("person.name", 2, &person.title());
        let status = person.says();
        if !status.is_empty() && person.named() {
            let tone = match person.online {
                Some(true) if person.is_contact() => Tone::Good,
                _ => Tone::Neutral,
            };
            page.badge("person.status", &clean(&status), tone);
        }
        let mut line = Vec::new();
        if let Some(handle) = person.handle.as_ref().filter(|it| !it.trim().is_empty()) {
            line.push(Span::plain(theirs(&format!("@{}  ", handle.trim()))));
        }
        let since = match person.status.as_str() {
            "connected" => say!("people.contact_since"),
            "requested" => say!("people.asked_on"),
            "declined" => say!("people.declined_on"),
            "removed" | "removed_you" => say!("people.ended_on"),
            "blocked" => say!("people.blocked_on"),
            _ => "",
        };
        if person.at > 0 && !since.is_empty() {
            line.push(day(since, person.at));
        }
        if !line.is_empty() {
            page.rich("person.since", TextRole::Caption, line);
        }
        if person.is_blocked() {
            let what = say!("people.they_cannot_write_to_you_or_ask_to_be_your");
            page.text("person.what", what);
        }
        if person.is_on_hold() {
            self.new_key(page, person);
        }
        page.row("person.does", |page| self.person_does(page, person));
    }

    /// Why nothing goes out to a contact with a new key, whom to ask, and what
    /// to type.
    fn new_key(&self, page: &mut Screen, person: &Contact) {
        page.text(
            "person.key",
            say!("people.there_is_a_new_key_for_them_perhaps_somebody"),
        );
        if !self.may_change {
            return;
        }
        page.text(
            "person.call",
            say!("people.call_them_or_meet_them_and_do_not_ask_in_chat"),
        );
        let label = say!("people.confirm_the_new_key");
        page.form("confirm", label, say!("people.confirm"), |page| {
            let typed = match self.digits.0 == person.id {
                true => fits(&self.digits.1, FIELD),
                false => String::new(),
            };
            let field = self.digits_field();
            page.field(&field, say!("people.the_24_digits_they_tell_you"))
                .value(&typed)
                .max_bytes(FIELD)
                .required();
        });
    }

    fn person_does(&self, page: &mut Screen, person: &Contact) {
        if person.chat().is_some() {
            page.button("person.chat", say!("people.message"))
                .icon("chat")
                .primary();
        }
        page.button("person.id", say!("people.copy_their_id"))
            .icon("copy")
            .quiet()
            .copies(&person.public_id);
        if !self.may_change {
            return;
        }
        if person.can_be_asked_again() {
            page.button("person.ask", say!("people.ask_again"))
                .icon("send");
        }
        // Remove ends an accepted relationship. The other states have nothing
        // to end, and stay until a fresh request reopens them.
        if person.can_be_removed() {
            page.button("person.remove", say!("people.remove"))
                .icon("trash")
                .danger();
        }
        if person.is_blocked() {
            page.button("person.unblock", say!("people.unblock"))
                .icon("unlock");
        } else {
            page.button("person.block", say!("people.block"))
                .icon("shield")
                .danger();
        }
    }

    // -- public --------------------------------------------------------------

    fn public(&self, page: &mut Screen, me: &Me) {
        page.text("public.says", &told(&me.public.message));
        let on = me.public.on;
        if on && matches!(me.public.status.as_str(), "visible" | "connecting") {
            let note = say!("people.people_can_find_you_while_you_are_signed_in");
            page.text("public.note", note);
        }
        if me.public.can {
            page.row("public.tools", |page| {
                page.toggle("public.on", say!("people.let_people_find_me"), on)
                    .enabled(self.may_change);
                if self.may_change {
                    page.button("public.refresh", say!("people.look_again"))
                        .icon("refresh")
                        .quiet();
                }
            });
        }
        // The list shows while the person is public. Otherwise the line above
        // says why there is nobody to show.
        let searching = !self.find_public.is_empty();
        if self.nearby.total == 0 && !searching && me.public.status != "visible" {
            return;
        }
        if !self.nearby.came() {
            page.text("public.none", SILENT);
            page.button("again", say!("people.try_again"))
                .icon("refresh")
                .primary();
            return;
        }
        let title = format!(say!("people.public_now_total"), total = self.nearby.total);
        page.heading("public.title", 2, &title);
        if self.nearby.total >= SEARCH_FROM || searching {
            page.field("public.find", say!("people.look_for_a_name"))
                .search()
                .max_bytes(FIND)
                .value(&fits(&self.find_public, FIND));
        }
        let empty = match searching {
            true => format!(
                say!("people.nobody_has_find_in_their_name"),
                find = theirs(&self.nearby.find)
            ),
            false => say!("people.no_one_else_is_public_right_now").into(),
        };
        let label = say!("people.people_who_are_public_now");
        let list = page
            .list(PUBLIC, label, self.nearby.version, self.nearby.found)
            .empty(&empty);
        if self.may_change {
            list.menu("public.menu");
            page.menu("public.menu", say!("people.this_person"))
                .danger_item("public.block", say!("people.block"), "shield");
        }
    }

    // -- profile -------------------------------------------------------------

    fn profile(&self, page: &mut Screen, me: &Me) {
        let (known, send) = match me.state.as_str() {
            "ready" => (&me.name, say!("people.save")),
            "new" => {
                page.heading("profile.title", 2, say!("people.create_your_profile"));
                let what = say!("people.choose_the_name_people_see_public_stays_off");
                page.text("profile.what", what);
                (&me.suggested, say!("people.create_profile"))
            }
            _ => {
                page.heading("profile.title", 2, say!("people.profile_unavailable"));
                let what = say!("people.profile_could_not_be_verified_use_recovery_in_2");
                page.text("profile.what", what);
                page.button("profile.system", say!("people.open_system"))
                    .icon("settings")
                    .primary();
                (&me.name, "")
            }
        };
        if !send.is_empty() && self.may_change {
            let name = self.name.as_ref().unwrap_or(known);
            page.form("me", say!("people.your_profile"), send, |page| {
                page.field("me.name", say!("people.your_name_2"))
                    .value(&fits(name, FIELD))
                    .hint(say!("people.people_see_this_name"))
                    .max_bytes(FIELD)
                    .required();
            });
        } else if !send.is_empty() {
            let line = vec![Span::plain(say!("people.your_name")), strong(theirs(known))];
            page.rich("me.shown", TextRole::Paragraph, line);
        }
        if me.id.is_empty() {
            return;
        }
        page.heading("me.id.title", 2, say!("people.your_id_2"));
        if me.public.configured() {
            page.text(
                "me.id.what",
                say!("people.give_it_to_somebody_who_wants_to_add_you"),
            );
        }
        page.row("me.id.does", |page| {
            page.button("me.id.copy", say!("people.copy_my_id"))
                .icon("copy")
                .primary()
                .copies(&me.id);
            if me.public.configured() {
                page.button("me.id.invite", say!("people.copy_an_invite"))
                    .icon("mail")
                    .copies(&invite(&me.name, &me.id));
            }
        });
        if self.pictured == me.id {
            let alt = say!("people.your_id_as_a_square_code_that_a_friend_can");
            page.image("me.id.picture", Picture::Own(MY_ID.into()), alt);
            page.button("me.id.save", say!("people.save_the_picture"))
                .icon("download")
                .quiet();
        }
        if let Some(number) = me.own_number() {
            let what = say!("people.your_elastos_number_it_is_shorter_and_it");
            own_number(page, "me", what, number);
        }
    }

    // -- before something ends -----------------------------------------------

    fn question(&self, page: &mut Screen) {
        let (title, confirm, what) = match &self.asks {
            None => return,
            Some(Asks::Remove(person)) => (
                format!(
                    say!("people.remove_title_from_people"),
                    title = person.title()
                ),
                say!("people.remove"),
                say!("people.you_are_then_no_longer_connected_and_they_see"),
            ),
            Some(Asks::Block { name, .. }) => (
                match name.trim().is_empty() {
                    true => say!("people.block_this_person").into(),
                    false => format!(say!("people.block_name_2"), name = theirs(name)),
                },
                say!("people.block"),
                say!("people.they_can_no_longer_write_to_you_or_ask_to_be"),
            ),
        };
        page.dialog("question", &title, |page| {
            page.text(&format!("question.what.{}", self.asked), what);
        })
        .confirm(confirm)
        .danger();
    }

    // -- rows ----------------------------------------------------------------

    pub fn contact_row(&self, person: &Contact) -> Row {
        let mut buttons = Vec::new();
        if person.chat().is_some() {
            buttons.push(button("chat", say!("people.message"), "chat"));
        }
        if person.is_blocked() && self.may_change {
            buttons.push(button("unblock", say!("people.unblock"), "unlock"));
        }
        // The status stands in the name's place when there is no name, once.
        let second = match person.named() {
            true => clean(&person.says()),
            false => String::new(),
        };
        row(&person.id, person.title(), second, buttons)
    }

    pub fn nearby_row(&self, person: &Visible) -> Row {
        let mut buttons = Vec::new();
        if person.can_be_added() && self.may_change {
            buttons.push(button("add", say!("people.add_contact"), "plus"));
        }
        let status = person.says().to_string();
        row(&person.id, theirs(&person.name), status, buttons)
    }
}

/// The person's own number, to read out and to copy.
fn own_number(page: &mut Screen, place: &str, what: &str, number: &str) {
    page.text(&format!("{place}.number.what"), what);
    page.row(&format!("{place}.number"), |page| {
        let line = vec![strong(clean(number))];
        page.rich(&format!("{place}.number.is"), TextRole::Paragraph, line);
        page.button(
            &format!("{place}.number.copy"),
            say!("people.copy_my_number"),
        )
        .icon("copy")
        .quiet()
        .copies(number);
    });
}

fn button(id: &str, label: &str, icon: &str) -> RowButton {
    RowButton {
        id: id.into(),
        label: label.into(),
        icon: Some(icon.into()),
    }
}

fn row(key: &str, title: String, second: String, buttons: Vec<RowButton>) -> Row {
    let title = match title.is_empty() {
        true => say!("people.unknown_state").to_string(),
        false => title,
    };
    Row {
        key: key.into(),
        cells: vec![vec![Span::plain(title)], vec![Span::plain(second)]],
        icon: Some("person".into()),
        buttons,
        enabled: true,
        ..Row::default()
    }
}
