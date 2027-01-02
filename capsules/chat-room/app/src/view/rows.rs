//! The rows and cards of the screens of Chat.

use super::*;

pub(super) fn row(key: String, cells: Vec<Vec<Span>>, icon: &str) -> Row {
    Row {
        key,
        cells,
        icon: (!icon.is_empty()).then(|| icon.into()),
        enabled: true,
        ..Row::default()
    }
}

pub(super) fn row_button(id: &str, words: &str, icon: &str) -> RowButton {
    RowButton {
        id: id.into(),
        label: words.into(),
        // Without one its words stand on it.
        icon: (!icon.is_empty()).then(|| icon.into()),
    }
}

pub(super) fn guest_row(
    guest: &facts::Guest,
    does: impl Fn(&str) -> String,
    buttons: Vec<RowButton>,
) -> Row {
    let device = label(&guest.device, "A browser");
    let mut about = quiet(does(&device));
    about.when = when(guest.at, MomentLook::DayAndClock);
    let name = Span::plain(label(&guest.name, "Guest"));
    let mut row = row(guest.id.clone(), vec![vec![name], vec![about]], "person");
    row.buttons = buttons;
    row
}

/// What a message says: its text with links, a file, or what happened.
pub(super) fn body(message: &Message) -> Vec<Span> {
    let who = message.who.as_deref().unwrap_or_default();
    let words = clean(message.text.as_deref().unwrap_or_default());
    if message.kind.as_deref() == Some("system") {
        let who = label(who, "Someone");
        return vec![quiet(match words.trim() {
            "joined the room" => format!("{who} joined the room"),
            "left the room" => format!("{who} left the room"),
            words => format!("{who} {}", theirs(words)),
        })];
    }
    // The row says the name and the size of a file.
    if message.file.is_some() {
        return Vec::new();
    }
    if let Some(emoji) = &message.emoji {
        return vec![Span::plain(theirs(&clean(emoji)))];
    }
    // An address that is the whole message says less than what is there.
    let alone = |url: &str| words.trim().is_empty() || words.trim() == url;
    if let Some(link) = message.link.as_ref().filter(|link| alone(&link.url)) {
        let mut title = Span::plain(label(&link.title, "Link"));
        title.link = web_address(&link.url);
        // Home shows the whole address before it opens one.
        let place = match link.host.trim().is_empty() {
            true => &link.url,
            false => &link.host,
        };
        return vec![title, quiet(format!("\n{}", theirs(&clean(place))))];
    }
    let mut spans = Vec::new();
    for part in split_text_links(&words) {
        spans.push(match part {
            TextSegment::Text(text) => Span::plain(theirs(text)),
            TextSegment::Link(link) if is_shared_file_uri(link) => {
                // The whole message is the post of one file: its name and size
                // say more than its address.
                if shared_file_post_name(&words, link).is_some() {
                    let known = words.len() - link.len();
                    let about = words[..known].trim_end_matches(" · ");
                    let (name, size) = about.rsplit_once(" · ").unwrap_or((about, ""));
                    return vec![Span::plain(named_size(name, size))];
                }
                quiet(theirs(link))
            }
            TextSegment::Link(link) => {
                let mut span = Span::plain(theirs(link));
                span.link = web_address(link);
                span
            }
        });
    }
    // More links than a text may have runs: the rest stands there as words.
    if spans.len() > 2 * LINKS {
        let rest: String = spans.drain(2 * LINKS..).map(|span| span.text).collect();
        spans.push(Span::plain(theirs(&rest)));
    }
    spans
}

/// The address as Home takes it, with a scheme in small letters.
pub(super) fn web_address(link: &str) -> Option<String> {
    let (scheme, rest) = link.split_once("://")?;
    let link = format!("{}://{rest}", scheme.to_ascii_lowercase());
    (link.len() <= MAX_LINK && check_link(&link).is_ok()).then_some(link)
}

/// Nothing goes out, and trying again changes nothing.
pub(super) fn stopped_at_home(message: &Message) -> bool {
    message.issue.as_deref() == Some("chat_notes_unreadable")
}

/// Why a message still waits. This app cannot know whether the other Home has
/// it and only the receipt is missing.
pub(super) fn waiting_note(message: &Message, contact: bool) -> String {
    if stopped_at_home(message) {
        return "Not sent yet. Your Home cannot read its notes for Chat, which say what you deleted, so \
            it sends nothing that waits. Your words stay here. Restart ElastOS on the computer that runs \
            your Home. If this stays, bring the data of your Home back from a backup."
            .into();
    }
    let mut note = String::from("Delivery unconfirmed.");
    note.push_str(match message.issue.as_deref() {
        // Home says this too when a contact answers only the computer that
        // had this Profile before.
        Some("peer_unreachable") => {
            " Check that both Homes are on and connected. If your Profile is now on another \
            computer, send from there."
        }
        Some("system_dns_unavailable") => " Check the connection of the computer that runs Home.",
        Some("receipt_wait_passed") => " Your Home did not receive a delivery receipt in time.",
        _ => "",
    });
    if contact {
        note.push_str(" Your Home keeps trying while it is on, until it arrives.");
    }
    note
}

pub(super) fn person_row(person: &Person) -> Row {
    let known = person.person.is_some();
    let detail = if person.you {
        quiet("Active now")
    } else if person.online {
        quiet("Home online")
    } else if known && person.seen > 0 {
        let mut last = quiet("Last message ");
        last.when = when(person.seen, MomentLook::DayAndClock);
        last
    } else if person.sessions > 1 {
        quiet(format!("{} browsers", person.sessions))
    } else if person.role.is_some() {
        quiet("Active now")
    } else if person.sessions > 0 {
        quiet("Web guest")
    } else {
        quiet(label(&person.device, "Here"))
    };
    let name = Span::plain(label(&person.name, "Someone"));
    let mut row = row(person.key.clone(), vec![vec![name], vec![detail]], "person");
    let badge = match (person.you, person.role.as_deref(), person.sessions) {
        (true, ..) => Some("You"),
        (_, Some("owner" | "admin" | "member"), _) => Some("Has a Home"),
        (_, None, 1..) if !known => Some("Guest"),
        _ => None,
    };
    row.badges = badge
        .map(|words| Badge {
            label: words.into(),
            tone: Tone::Neutral,
        })
        .into_iter()
        .collect();
    row
}

pub(super) fn person_card(
    screen: &mut Screen,
    person: &Person,
    asked: u64,
    busy: bool,
    said: &str,
    may_write: bool,
) {
    let relationship = person.relationship.as_deref();
    let (words, action) = match relationship {
        Some("you") => ("This is you.", ""),
        _ if person.you => ("This is you.", ""),
        Some("contact") if person.chat.is_some() => ("Contact", "Message"),
        Some("contact") => ("Contact", ""),
        Some("requested") => ("Request sent", ""),
        Some("pending") => ("Wants to add you", "Open Inbox"),
        _ if person.can_add => ("In Community", "Add contact"),
        _ if person.person.is_some() => ("In Community", ""),
        _ => ("Here in this conversation", ""),
    };
    let action = if may_write { action } else { "" };
    let name = label(&person.name, "Someone");
    screen.dialog("person", &name, action, "Close", !busy);
    let id = format!("person-state-{asked}");
    screen.text("person", &id, TextRole::Paragraph, words);
    if person.person.is_some() {
        let words = match person.you || relationship == Some("you") {
            true => "Copy your ID",
            false => "Copy ID",
        };
        screen.button("person", "copy-id", words, Look::Plain, "copy");
    }
    let said = if busy { "Sending the request…" } else { said };
    if !said.is_empty() {
        screen.status("person", "person-said", said, Tone::Neutral);
    }
}

pub(super) fn shared_card(screen: &mut Screen, shared: &Shared) {
    let sender = label(&shared.sender, "The sender");
    let from = match shared.sender.is_empty() {
        true => "Get this file?".to_string(),
        false => format!("Get this file from {sender}?"),
    };
    let state = shared.state.as_str();
    let title = match state {
        "local" => "Open this file?".into(),
        "not_contact" => "Only contacts can send you files".into(),
        "checking" => "Looking for this file…".into(),
        _ => from,
    };
    let (confirm, enabled) = match state {
        "local" => ("Open in Library", true),
        "available" => ("Get", true),
        "getting" => ("Getting…", false),
        "checking" => ("Checking…", false),
        // They may answer all the same.
        "sender_offline" if shared.look.is_some() => ("Get", true),
        "sender_offline" | "timeout" | "check_failed" | "get_failed" => ("Try again", true),
        _ => ("", true),
    };
    let cancel = if confirm.is_empty() { "OK" } else { "Cancel" };
    screen.dialog("shared", &title, confirm, cancel, enabled);
    let name = shared.name.as_deref().unwrap_or_default();
    let about = named_size(name, &size_words(shared.size));
    if !about.is_empty() {
        screen.text("shared", "shared-name", TextRole::Paragraph, &about);
    }
    let link = theirs(&shared.link);
    screen.text("shared", "shared-link", TextRole::Caption, &link);
    let mut copy = button("Copy the address", Look::Quiet, "copy");
    copy.copies = Some(shared.link.clone());
    screen.put(Some("shared"), "shared-copy", Body::Button(copy));
    let words = match state {
        "sender_offline" => match shared.look.is_some() {
            true => format!("{sender} seems to be offline. You can try to get it all the same."),
            false => format!("{sender} is offline. Try again later."),
        },
        "not_contact" => {
            let who = label(&shared.sender, "this person");
            format!("Add {who} as a contact to get this file.")
        }
        "not_here" => "This file isn't on your Home.".into(),
        "not_shared" => format!("{sender} no longer shares this file."),
        "too_large" => "This file is too large to get.".into(),
        "mismatch" => "This file didn't match its link, so Home discarded it.".into(),
        "timeout" => "This took too long. Try again.".into(),
        "check_failed" => "Home could not check this file. Try again.".into(),
        "get_failed" => "Home could not get this file. Try again.".into(),
        "getting" => "This can take a few minutes.".into(),
        _ => String::new(),
    };
    if !words.is_empty() {
        screen.status("shared", "shared-state", &words, Tone::Neutral);
    }
}

/// A file's kind in a word or two, when its type says one.
pub(super) fn kind_words(media_type: &str) -> Option<String> {
    let (group, kind) = media_type.split_once('/')?;
    let kind = kind.split([';', '+']).next().unwrap_or_default();
    let kind = kind.trim_start_matches("x-").to_uppercase();
    let short = kind.len() <= 5 && kind.bytes().all(|byte| byte.is_ascii_alphanumeric());
    let kind = theirs(&kind);
    Some(match (group, short) {
        ("image", true) => format!("{kind} picture"),
        ("image", false) => "picture".into(),
        ("audio", true) => format!("{kind} sound"),
        ("audio", false) => "sound".into(),
        ("video", true) => format!("{kind} video"),
        ("video", false) => "video".into(),
        ("text", _) => "text".into(),
        (_, true) => kind,
        (_, false) => return None,
    })
}

/// The same row with nothing in it that Home could refuse.
pub(super) fn plainer(row: &mut Row) {
    let words = |cell: &Vec<Span>| -> String {
        let words: String = cell.iter().map(|span| span.text.as_str()).collect();
        let words = clean(&words);
        cut(words.trim(), 16 * 1024)
    };
    for (at, cell) in row.cells.iter_mut().enumerate() {
        let moment = cell.iter().find_map(|span| span.when);
        let text = words(cell);
        let text = match text.is_empty() && at == 0 {
            true => "Message".into(),
            false => text,
        };
        let empty = cell.is_empty();
        *cell = vec![Span {
            when: moment,
            ..Span::plain(text)
        }];
        if empty {
            cell.clear();
        }
    }
    let mut seen = std::collections::BTreeSet::new();
    row.buttons.retain(|button| seen.insert(button.id.clone()));
    row.buttons.truncate(MAX_ROW_BUTTONS);
    row.badges.truncate(4);
}

/// Finds words in the open conversation.
pub(super) fn search_bar(screen: &mut Screen, parent: &str, search: &Found) {
    screen.group(Some(parent), "search-bar", "", Arrangement::Row);
    let field = Field {
        label: "Search in this conversation".into(),
        kind: FieldKind::Search,
        value: search.words.clone(),
        hint: String::new(),
        max_bytes: 400,
        enabled: true,
        required: false,
        problem: String::new(),
        tells: Tells::WhileTyping,
    };
    screen.put(Some("search-bar"), "search", Body::Field(field));
    let words = "Close the search";
    screen.button("search-bar", "search-close", words, Look::Quiet, "close");
    found_messages(screen, parent, Which::Hits, "search-again", search);
}

/// The messages that have the words somebody looks for.
pub(super) fn found_messages(
    screen: &mut Screen,
    parent: &str,
    which: Which,
    again: &str,
    found: &Found,
) {
    let count = found.hits.len();
    let words = match found.state {
        Looks::Nothing => return,
        Looks::Looking => "Looking in your messages…".into(),
        Looks::Failed => "Chat could not look for this now.".into(),
        Looks::Done if count == 0 => {
            let words = label(&found.words, "these words");
            format!("No message has “{words}”.")
        }
        Looks::Done if found.all as usize > count => {
            let all = found.all;
            format!("The newest {count} of {all}. More words find fewer.")
        }
        Looks::Done if count == 1 => "1 message".into(),
        Looks::Done => format!("{count} messages"),
    };
    let id = format!("{}-about", which.id());
    screen.status(parent, &id, &words, Tone::Neutral);
    if found.state == Looks::Failed {
        screen.button(parent, again, "Look again", Look::Plain, "refresh");
    }
    if count > 0 {
        let name = "Messages found";
        let mut rows = list(name, RowsLook::List, found.version, count as u32, "");
        rows.opens = true;
        screen.list(parent, which, rows);
    }
}

pub(super) fn hit_rows(found: &Found, everywhere: bool) -> Vec<Row> {
    let rows = found.hits.iter().enumerate().map(|(at, hit)| {
        let from = match (hit.mine, hit.from.is_empty() || hit.from == hit.chat) {
            (true, _) => vec![Span::plain("You"), Span::plain(": ")],
            (false, true) => Vec::new(),
            (false, false) => vec![Span::plain(label(&hit.from, "Someone")), Span::plain(": ")],
        };
        let said = marked(&hit.text.replace('\n', " "), &found.words);
        let text = from.into_iter().chain(said).collect();
        let cells = match everywhere {
            true => {
                let chat = Span::plain(label(&hit.chat, "Chat"));
                let title = [chat].into_iter().chain(ago(hit.at));
                vec![title.collect(), text]
            }
            false => {
                let mut at = quiet("");
                at.when = when(hit.at, MomentLook::DayAndClock);
                vec![text, vec![at]]
            }
        };
        row(Hit::row(at), cells, "")
    });
    rows.collect()
}

/// A text with the words that were looked for in strong letters.
pub(super) fn marked(text: &str, words: &str) -> Vec<Span> {
    let text = clean(text);
    let text = text.trim();
    let (small, wanted) = (text.to_lowercase(), words.to_lowercase());
    // A letter can get longer in small letters; then nothing is marked.
    let place = small.find(&wanted).filter(|_| small.len() == text.len());
    let place = place.filter(|at| {
        let end = at + wanted.len();
        !wanted.is_empty() && text.is_char_boundary(*at) && text.is_char_boundary(end)
    });
    let Some(at) = place else {
        return vec![Span::plain(theirs(text))];
    };
    let end = at + wanted.len();
    let piece = |piece: &str| Span::plain(theirs(piece));
    let mut found = piece(&text[at..end]);
    found.style = Style::STRONG;
    let spans = vec![piece(&text[..at]), found, piece(&text[end..])];
    let filled = spans.into_iter().filter(|span| !span.text.is_empty());
    filled.collect()
}

/// Everything that a message leads to, when it is more than two things.
pub(super) fn leads_card(screen: &mut Screen, message: &Message) {
    let title = "Files and IDs in this message";
    screen.dialog("leads", title, "", "Close", true);
    for (at, one) in leads(message).into_iter().enumerate() {
        let row = format!("led-{at}");
        screen.group(Some("leads"), &row, "", Arrangement::Row);
        let (words, does, icon) = match &one {
            Leads::File(link, name) => {
                let name = name.clone().unwrap_or_else(|| link.clone());
                (name, "Open the file", "file")
            }
            Leads::Person(id) => (id.clone(), "Add this ID", "person"),
        };
        let words = label(&words, "File");
        screen.text(&row, &format!("led-{at}-name"), TextRole::Paragraph, &words);
        screen.button(&row, &format!("lead-{at}"), does, Look::Plain, icon);
    }
}

pub(super) fn quiet_card(screen: &mut Screen, hours: &Hours, on: bool) {
    let confirm = if on { "Save" } else { "Turn on" };
    screen.dialog("quiet-hours", "Quiet hours", confirm, "Cancel", !hours.busy);
    let words = "Home shows no notice and makes no sound when a contact writes in these hours. \
        The messages arrive all the same, and are counted here.";
    screen.text("quiet-hours", "quiet-about", TextRole::Paragraph, words);
    for (id, words, chosen) in [
        ("quiet-from", "From", hours.from),
        ("quiet-to", "Until", hours.to),
    ] {
        // Every quarter of an hour, and the minute that is set now.
        let quarters = (0..96).map(|quarter| quarter * 15);
        let mut minutes: Vec<u16> = quarters.collect();
        if !minutes.contains(&chosen) {
            minutes.push(chosen);
            minutes.sort_unstable();
        }
        let options = minutes.into_iter().map(|minute| OptionRow {
            key: minute.to_string(),
            label: clock(minute),
            detail: String::new(),
            icon: None,
        });
        let choice = Choice {
            label: words.into(),
            look: ChoiceLook::Menu,
            options: options.collect(),
            chosen: vec![chosen.to_string()],
            many: false,
            enabled: !hours.busy,
        };
        screen.put(Some("quiet-hours"), id, Body::Choice(choice));
    }
    if on {
        let (words, look) = ("Turn quiet hours off", Look::Plain);
        screen.button("quiet-hours", "quiet-off", words, look, "sun");
    }
    if !hours.said.is_empty() {
        screen.status("quiet-hours", "quiet-said", &hours.said, Tone::Warning);
    }
}
