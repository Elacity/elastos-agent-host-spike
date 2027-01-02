//! What stands on the screen. Home draws it; nothing here changes anything.

use crate::app::{Ended, Inbox, Phase, Said};
use crate::requests::{clean, shorten, split, Fact, Filter, Request, Weight, Words};
use crate::ui::elements as el;
use crate::ui::types::{Badge, Moment, MomentLook, Span, Style, Tone};
use crate::{Element, Row, RowsPart};

pub const LIST: &str = "requests";
pub const PANES: &str = "panes";
pub const FILTER: &str = "filter";
pub const REFRESH: &str = "refresh";
pub const RETRY: &str = "retry";
pub const DETAILS: &str = "details";
pub const THEN: &str = "then";

/// A label has at most 200 bytes, a status 1,000.
const LABEL: usize = 200;
const STATUS: usize = 1_000;
/// One element has at most 64 KiB of text. A direction mark of two bytes
/// becomes a sign of three, so a piece is smaller.
const PIECE: usize = 40_000;
/// One screen has at most 512 KiB, and 2,000 elements. What a request says
/// takes less than half of both.
const REQUEST_BYTES: usize = 200_000;
const REQUEST_FACTS: usize = 600;
/// 200 rows of these stay under the 256 KiB of one part.
const ROW_TITLE: usize = 240;
const ROW_LINE: usize = 480;
const TITLE: usize = 4_000;
/// A list has at most this many rows. Home's Inbox has far fewer.
const ROWS: u32 = 200_000;
/// So many requests stand with their buttons where the list stands alone. The
/// others are in the list of all.
const CARDS: usize = 20;
/// What a card shows of a request. It has its answers only when this is all.
const CARD_BYTES: usize = 1_200;
const CARD_LABEL: usize = 120;
const CARD_FACTS: usize = 8;

const CUT: &str = say!("inbox.this_request_is_longer_than_this_screen_you");
/// Home's own question has no limit, and a yes goes through it. A no that Home
/// does not ask about goes without it.
const CUT_BEFORE_A_YES: &str = say!("inbox.this_request_is_longer_than_this_screen_home");

pub struct Page {
    elements: Vec<Element>,
}

fn plain(text: impl Into<String>) -> Span {
    Span {
        text: text.into(),
        style: Style::empty(),
        link: None,
        when: None,
    }
}

fn styled(text: impl Into<String>, style: Style) -> Span {
    Span {
        style,
        ..plain(text)
    }
}

fn time(at_ms: u64, look: MomentLook) -> Span {
    Span {
        when: Some(Moment { at_ms, look }),
        ..plain("")
    }
}

/// The words from outside are spans of their own, so Home keeps them in a
/// direction of their own, and marked, so it does not translate them.
fn words(text: &str, outside: &[String]) -> Vec<Span> {
    let parts = split(text, outside).into_iter();
    parts
        .map(|part| match part {
            Words::Homes(text) => plain(text),
            Words::Outside(text) => plain(theirs(&text)),
        })
        .collect()
}

/// A text that somebody else chose, for Home's page: it stays as it is in every
/// language, and the marks go. Such a text has no marks of its own any more.
pub fn theirs(text: &str) -> String {
    format!("\u{2068}{text}\u{2069}")
}

/// The same as [`words`] in one text, for a label.
pub fn marked(text: &str, outside: &[String]) -> String {
    let parts = words(text, outside).into_iter();
    parts.map(|span| span.text).collect()
}

/// Home's word on a button can end with the first name of a person: "Add Nora".
fn label_of(label: &str, outside: &[String]) -> String {
    let label = clean(label);
    let first = |words: &String| Some(clean(words.split_whitespace().next()?));
    for name in outside.iter().filter_map(first) {
        if let Some(verb) = label.strip_suffix(&name).filter(|verb| verb.ends_with(' ')) {
            return format!("{verb}{}", theirs(&name));
        }
    }
    label
}

/// A long text in pieces that one element can hold.
fn pieces(text: &str) -> Vec<&str> {
    let (mut rest, mut pieces) = (text, Vec::new());
    while rest.len() > PIECE {
        let mut end = PIECE;
        while !rest.is_char_boundary(end) {
            end -= 1;
        }
        let (piece, after) = rest.split_at(end);
        pieces.push(piece);
        rest = after;
    }
    pieces.push(rest);
    pieces
}

impl Page {
    fn add(&mut self, parent: Option<&str>, id: &str, body: el::Body<'static>) {
        self.elements.push(Element {
            id: id.into(),
            parent: parent.map(Into::into),
            shown_on: el::ShownOn::EveryWidth,
            body,
        });
    }

    /// The last element stands only where the list is not beside it.
    fn on_a_phone(&mut self) {
        if let Some(last) = self.elements.last_mut() {
            last.shown_on = el::ShownOn::PhoneOnly;
        }
    }

    fn group(
        &mut self,
        parent: &str,
        id: &str,
        label: &str,
        arrangement: el::Arrangement,
        scrolls: bool,
    ) {
        let group = el::Group {
            label: label.into(),
            arrangement,
            accepts: el::Drops::empty(),
            scrolls,
        };
        self.add(Some(parent), id, el::Body::Group(group));
    }

    fn text(&mut self, parent: &str, id: &str, role: el::TextRole, spans: Vec<Span>) {
        self.add(Some(parent), id, el::Body::Text(el::Text { role, spans }));
    }

    fn badge(&mut self, parent: &str, id: &str, label: &str, tone: Tone) {
        let label = label.into();
        self.add(Some(parent), id, el::Body::Badge(Badge { label, tone }));
    }

    /// What Home says about something.
    fn status(&mut self, parent: &str, id: &str, text: &str, tone: Tone) {
        self.told(parent, id, &clean(text), tone);
    }

    /// The same, when the names in it are marked already.
    fn told(&mut self, parent: &str, id: &str, text: &str, tone: Tone) {
        let text = shorten(text, STATUS);
        self.add(
            Some(parent),
            id,
            el::Body::Status(el::Status { text, tone }),
        );
    }

    fn button(&mut self, parent: &str, id: &str, label: &str, look: el::Look, enabled: bool) {
        let icon = (id == REFRESH).then(|| "refresh".to_string());
        let button = el::Button {
            label: shorten(label, LABEL),
            icon,
            look,
            enabled,
            menu: None,
            copies: None,
            badge: None,
        };
        self.add(Some(parent), id, el::Body::Button(button));
    }
}

/// The whole screen for the state of now.
pub fn screen(inbox: &Inbox) -> Vec<Element> {
    let mut page = Page {
        elements: Vec::new(),
    };
    match &inbox.phase {
        Phase::Starting => {
            page.add(
                None,
                "start",
                el::Body::Status(el::Status {
                    text: say!("inbox.loading_your_inbox").into(),
                    tone: Tone::Neutral,
                }),
            );
        }
        Phase::Refused(why) => refused(&mut page, why),
        Phase::Ready => ready(&mut page, inbox),
    }
    page.elements
}

fn refused(page: &mut Page, why: &str) {
    let card = el::Group {
        label: say!("inbox.inbox").into(),
        arrangement: el::Arrangement::Card,
        accepts: el::Drops::empty(),
        scrolls: false,
    };
    page.add(None, "refused", el::Body::Group(card));
    let heading = el::TextRole::Heading(1);
    page.text(
        "refused",
        "refused.title",
        heading,
        vec![plain(say!("inbox.inbox_cannot_show_your_requests"))],
    );
    page.status("refused", "refused.why", why, Tone::Bad);
    page.button(
        "refused",
        RETRY,
        say!("inbox.try_again"),
        el::Look::Primary,
        true,
    );
}

fn ready(page: &mut Page, inbox: &Inbox) {
    let panes = el::Split {
        side_label: say!("inbox.requests").into(),
        main_label: say!("inbox.the_open_request").into(),
        main_shown: inbox.main_shown,
    };
    page.add(None, PANES, el::Body::Split(panes));
    list(page, inbox);
    page.group(
        PANES,
        "request",
        say!("inbox.the_open_request"),
        el::Arrangement::Column,
        false,
    );
    if let Some((text, tone)) = &notice(inbox) {
        // It stands over the list, which a phone does not show now.
        page.told("request", "request.other", text, *tone);
        page.on_a_phone();
    }
    if let Some(ended) = &inbox.ended {
        answered(page, ended);
    } else if let Some(missing) = &inbox.missing {
        page.status("request", "request.none", missing.text, Tone::Warning);
    } else if let Some(request) = inbox.requests.opened() {
        opened(page, inbox, request);
    } else {
        let nothing = match inbox.requests.total() {
            0 => empty(inbox),
            _ => say!("inbox.select_a_request"),
        };
        page.text(
            "request",
            "request.none",
            el::TextRole::Caption,
            vec![plain(nothing)],
        );
    }
}

/// Not to know comes before what became of something.
fn notice(inbox: &Inbox) -> Option<(String, Tone)> {
    let unread = inbox.unread.clone().map(|why| (why, Tone::Bad));
    unread.or_else(|| inbox.notice.clone())
}

fn empty(inbox: &Inbox) -> &'static str {
    match inbox.requests.filter {
        // Not to know is not the same as to have none.
        _ if !inbox.known => say!("inbox.inbox_could_not_read_your_requests"),
        Filter::Review if !inbox.requests.is_empty() => say!("inbox.no_requests_need_review"),
        _ => say!("inbox.no_requests"),
    }
}

fn list(page: &mut Page, inbox: &Inbox) {
    let requests = &inbox.requests;
    page.group(
        PANES,
        "side",
        say!("inbox.requests"),
        el::Arrangement::Column,
        false,
    );
    page.group(
        "side",
        "bar",
        say!("inbox.inbox"),
        el::Arrangement::Toolbar,
        false,
    );
    let option = |key: &str, label: &str, count: u64| el::OptionRow {
        key: key.into(),
        label: match inbox.known {
            true => format!("{label} ({count})"),
            false => label.into(),
        },
        detail: String::new(),
        icon: None,
    };
    let chosen = match requests.filter {
        Filter::All => "all",
        Filter::Review => "review",
    };
    let filter = el::Choice {
        label: say!("inbox.which_requests").into(),
        look: el::ChoiceLook::Segments,
        options: vec![
            option("all", say!("inbox.all"), requests.all_count() as u64),
            option(
                "review",
                say!("inbox.needs_review_2"),
                requests.counts.attention,
            ),
        ],
        chosen: vec![chosen.into()],
        many: false,
        enabled: true,
    };
    page.add(Some("bar"), FILTER, el::Body::Choice(filter));
    page.button(
        "bar",
        REFRESH,
        say!("inbox.refresh"),
        el::Look::Quiet,
        !inbox.loading,
    );
    let (text, tone) = match (notice(inbox), requests.counts.pending) {
        (Some(notice), _) => notice,
        (None, _) if inbox.phone && inbox.known => (waiting(inbox), Tone::Neutral),
        (None, 0) => (String::new(), Tone::Neutral),
        (None, pending) => (
            format!(say!("inbox.pending_pending"), pending = pending),
            Tone::Neutral,
        ),
    };
    page.told("side", "side.status", &text, tone);
    if inbox.phone && requests.filter == Filter::Review && !requests.is_empty() {
        page.group(
            "side",
            "cards",
            say!("inbox.requests"),
            el::Arrangement::Column,
            false,
        );
        for request in cards(inbox) {
            card(page, inbox, request);
        }
        if requests.total() > CARDS {
            let more = vec![plain(say!(
                "inbox.there_are_more_all_of_them_stand_under_all"
            ))];
            page.text("cards", "cards.more", el::TextRole::Caption, more);
        }
        return;
    }
    let open = requests.opened().map(Request::key);
    let rows = el::Rows {
        label: say!("inbox.inbox_entries").into(),
        look: el::RowsLook::List,
        columns: Vec::new(),
        version: requests.version,
        total: u32::try_from(requests.total()).unwrap_or(ROWS).min(ROWS),
        choose: el::Choose::One,
        chosen: open.into_iter().collect(),
        sort: None,
        opens: true,
        drags: false,
        accepts: el::Drops::empty(),
        menu: None,
        empty: empty(inbox).into(),
        show: inbox
            .reveal
            .filter(|(version, _)| *version == requests.version)
            .map(|(_, place)| place),
    };
    page.add(Some("side"), LIST, el::Body::Rows(rows));
}

/// What a person wants to know first, where the list stands alone.
fn waiting(inbox: &Inbox) -> String {
    match inbox.requests.counts.attention {
        0 => say!("inbox.nothing_needs_your_answer").into(),
        1 => say!("inbox.one_thing_needs_your_answer").into(),
        count => format!(say!("inbox.count_things_need_your_answer"), count = count),
    }
}

/// The requests that stand with their buttons where the list stands alone.
pub fn cards(inbox: &Inbox) -> impl Iterator<Item = &Request> {
    let most = match inbox.requests.filter {
        Filter::Review => CARDS,
        Filter::All => 0,
    };
    inbox.requests.part(0, most)
}

/// One request with its answers. A long one shows its beginning and opens: a
/// person answers what they could read.
fn card(page: &mut Page, inbox: &Inbox, request: &Request) {
    let tag = request.tag();
    let id = |part: &str| format!("card.{tag}.{part}");
    let of = format!("card.{tag}");
    let label = marked(&shorten(&request.title, CARD_LABEL), &request.outside);
    page.group("cards", &of, &label, el::Arrangement::Card, false);
    let title = words(&shorten(&request.title, ROW_TITLE), &request.outside);
    page.text(&of, &id("title"), el::TextRole::Heading(2), title);
    if request.at > 0 {
        let at = vec![time(request.at, moment(request))];
        page.text(&of, &id("at"), el::TextRole::Caption, at);
    }
    let mut whole = !request.cut && request.title.len() <= ROW_TITLE;
    if request.facts.is_empty() {
        whole &= request.body.len() <= CARD_BYTES;
        let spans = body_spans(&shorten(&request.body, CARD_BYTES), request, true);
        page.text(&of, &id("body"), el::TextRole::Paragraph, spans);
    } else {
        let mut bytes = 0;
        for (place, fact) in request.facts.iter().enumerate() {
            bytes += fact.label.len() + fact.value.len();
            if fact.more || place >= CARD_FACTS || bytes > CARD_BYTES {
                whole = false;
                break;
            }
            let spans = fact_spans(fact, &fact.value, true, &request.outside);
            let name = id(&format!("fact.{place}"));
            page.text(&of, &name, el::TextRole::Paragraph, spans);
        }
    }
    if !request.site.is_empty() {
        page.text(&of, &id("site"), el::TextRole::Paragraph, site(request));
    }
    page.group(
        &of,
        &id("answers"),
        say!("inbox.answers"),
        el::Arrangement::Row,
        false,
    );
    if whole {
        buttons(page, inbox, request, &id("answers"), "card.");
    } else {
        let all = format!("card.all.{tag}");
        page.button(
            &id("answers"),
            &all,
            say!("inbox.show_all"),
            el::Look::Plain,
            true,
        );
    }
    match said_now(inbox, request) {
        Some(Now::Asked) => page.status(&of, &id("said"), ASKED, Tone::Accent),
        Some(Now::Said(said)) => page.status(&of, &id("said"), &said.text, said.tone),
        None => {}
    }
}

/// The date of a new version is a fact about it. Of anything else a person
/// wants to know how long ago it was.
fn moment(request: &Request) -> MomentLook {
    match request.kind.as_str() {
        "home_update_available" => MomentLook::DayAndClock,
        _ => MomentLook::Ago,
    }
}

/// The rows that Home asked for.
pub fn rows(inbox: &Inbox, version: u64, first: u32, count: u32) -> Option<RowsPart> {
    if version != inbox.requests.version {
        return None;
    }
    let row = |request: &Request| {
        let title = shorten(&clean(&request.title), ROW_TITLE);
        let line = shorten(&clean(&request.body).replace('\n', " · "), ROW_LINE);
        let sign = |label: &str, tone: Tone| Badge {
            label: label.into(),
            tone,
        };
        // Beside an open request the list has room for the title and its age.
        let badge = if inbox.phone && request.attention {
            Some(sign(say!("inbox.review"), Tone::Warning))
        } else if inbox.requests.is_new(request) {
            Some(sign(say!("inbox.new"), Tone::Accent))
        } else if inbox.phone && request.settled {
            Some(sign(say!("inbox.done"), Tone::Neutral))
        } else {
            None
        };
        // The list is narrow and the title says the most, so the time stands
        // in the second line.
        let mut second = Vec::new();
        if request.at != 0 {
            second.push(time(request.at, moment(request)));
        }
        if request.at != 0 && !line.is_empty() {
            second.push(plain(" · "));
        }
        second.extend(words(&line, &request.outside));
        Row {
            key: request.key(),
            cells: vec![words(&title, &request.outside), second],
            picture: None,
            picture_alt: String::new(),
            icon: None,
            badges: badge.into_iter().collect(),
            buttons: Vec::new(),
            own: false,
            level: 0,
            unfolded: None,
            enabled: true,
        }
    };
    let part = inbox.requests.part(first as usize, count.min(200) as usize);
    Some(RowsPart {
        id: LIST.into(),
        version,
        first,
        rows: part.map(row).collect(),
    })
}

/// A request that is no longer in the list, with what became of it.
fn answered(page: &mut Page, ended: &Ended) {
    let title = words(&shorten(&ended.title, TITLE), &ended.outside);
    page.text("request", "request.title", el::TextRole::Heading(1), title);
    said(page, &ended.said);
}

fn said(page: &mut Page, said: &Said) {
    page.status("request", "request.said", &said.text, said.tone);
    if let Some(then) = &said.then {
        page.button(
            "request",
            THEN,
            &clean(&then.label),
            el::Look::Primary,
            true,
        );
    }
}

fn opened(page: &mut Page, inbox: &Inbox, request: &Request) {
    let title = words(&shorten(&request.title, TITLE), &request.outside);
    page.text("request", "request.title", el::TextRole::Heading(1), title);
    page.group("request", "request.signs", "", el::Arrangement::Row, false);
    if request.attention {
        page.badge(
            "request.signs",
            "request.review",
            say!("inbox.review"),
            Tone::Warning,
        );
    }
    if inbox.requests.is_new(request) {
        page.badge(
            "request.signs",
            "request.new",
            say!("inbox.new"),
            Tone::Accent,
        );
    }
    if request.at > 0 {
        let at = vec![time(request.at, moment(request))];
        page.text("request.signs", "request.at", el::TextRole::Caption, at);
    }
    let whole = if request.facts.is_empty() {
        body(page, request)
    } else {
        facts(page, request, inbox.details)
    };
    if !whole || request.cut || request.title.len() > TITLE {
        let asks = request.answers.iter().any(|answer| answer.asks);
        let cut = if asks { CUT_BEFORE_A_YES } else { CUT };
        page.status("request", "request.cut", cut, Tone::Warning);
    }
    if !request.site.is_empty() {
        let site = site(request);
        page.text("request", "request.site", el::TextRole::Paragraph, site);
    }
    answers(page, inbox, request);
    match said_now(inbox, request) {
        Some(Now::Asked) => page.status("request", "request.said", ASKED, Tone::Accent),
        Some(Now::Said(known)) => said(page, known),
        None => {}
    }
}

const ASKED: &str = say!("inbox.home_asks_you_now");

enum Now<'a> {
    Asked,
    Said(&'a Said),
}

/// What stands under the buttons of a request.
fn said_now<'a>(inbox: &'a Inbox, request: &Request) -> Option<Now<'a>> {
    let waits = inbox.waiting.as_ref();
    match waits.is_some_and(|waiting| waiting.id == request.id) {
        true => Some(Now::Asked),
        false => inbox.said.get(&request.id).map(|(_, said)| Now::Said(said)),
    }
}

fn site(request: &Request) -> Vec<Span> {
    vec![
        styled(say!("inbox.site_in_browser_2"), Style::STRONG),
        plain(theirs(&clean(&request.site))),
    ]
}

fn body_spans(piece: &str, request: &Request, first: bool) -> Vec<Span> {
    let mut spans = words(piece, &request.outside);
    if let (true, Some(on)) = (first, request.on) {
        // Home writes the time out in the person's own zone.
        spans.push(plain(" · "));
        spans.push(time(on, MomentLook::DayAndClock));
    }
    spans
}

fn fact_spans(fact: &Fact, piece: &str, first: bool, outside: &[String]) -> Vec<Span> {
    if fact.label.is_empty() && fact.at.is_none() {
        return words(piece, outside);
    }
    let mut spans = Vec::new();
    if first && !fact.label.is_empty() {
        spans.push(styled(format!("{}: ", clean(&fact.label)), Style::STRONG));
    }
    spans.push(match fact.at {
        Some(at) => time(at, MomentLook::DayAndClock),
        // What stands behind a label comes from an app, a site or a person.
        None => plain(theirs(&clean(piece))),
    });
    spans
}

/// Whether all of the body stands on the screen.
fn body(page: &mut Page, request: &Request) -> bool {
    let whole = request.body.len() <= REQUEST_BYTES;
    let text = shorten(&request.body, REQUEST_BYTES);
    for (place, piece) in pieces(&text).into_iter().enumerate() {
        let spans = body_spans(piece, request, place == 0);
        page.text(
            "request",
            &format!("request.body.{place}"),
            el::TextRole::Paragraph,
            spans,
        );
    }
    whole
}

/// Whether all facts stand on the screen, or can be shown with "Details".
fn facts(page: &mut Page, request: &Request, details: bool) -> bool {
    page.group(
        "request",
        "request.facts",
        say!("inbox.what_is_asked"),
        el::Arrangement::Section,
        false,
    );
    let (mut bytes, mut count, mut whole) = (0, 0, true);
    let (more, facts): (Vec<&Fact>, Vec<&Fact>) = request.facts.iter().partition(|fact| fact.more);
    let mut fact = |page: &mut Page, fact: &Fact| {
        bytes += fact.label.len() + fact.value.len();
        count += 1;
        if bytes > REQUEST_BYTES || count > REQUEST_FACTS {
            whole = false;
            return;
        }
        for (place, piece) in pieces(&fact.value).into_iter().enumerate() {
            let spans = fact_spans(fact, piece, place == 0, &request.outside);
            let id = format!("request.fact.{count}.{place}");
            page.text("request.facts", &id, el::TextRole::Paragraph, spans);
        }
    };
    for known in facts {
        fact(page, known);
    }
    if !more.is_empty() && details {
        for known in &more {
            fact(page, known);
        }
    }
    if !more.is_empty() {
        let label = if details {
            say!("inbox.show_less")
        } else {
            say!("inbox.details")
        };
        page.button("request.facts", DETAILS, label, el::Look::Quiet, true);
    }
    whole
}

/// Every button names the content it belongs to, so a press for a request
/// that changed meanwhile is known as such.
fn answers(page: &mut Page, inbox: &Inbox, request: &Request) {
    if request.answers.is_empty() && request.opens.is_empty() && !request.dismiss {
        return;
    }
    page.group(
        "request",
        "answers",
        say!("inbox.answers"),
        el::Arrangement::Toolbar,
        false,
    );
    buttons(page, inbox, request, "answers", "");
}

fn buttons(page: &mut Page, inbox: &Inbox, request: &Request, parent: &str, place: &str) {
    let free = inbox.waiting.is_none();
    let tag = request.tag();
    let before = place;
    for (place, open) in request.opens.iter().enumerate() {
        // Where only another app can answer, that is the first thing to do.
        let look = match open.start.get("wallet_request") {
            Some(_) => el::Look::Primary,
            None => el::Look::Plain,
        };
        page.button(
            parent,
            &format!("{before}open.{tag}.{place}"),
            &clean(&open.label),
            look,
            free,
        );
    }
    for answer in &request.answers {
        let look = match answer.weight {
            Weight::Plain => el::Look::Plain,
            Weight::Primary => el::Look::Primary,
            Weight::Danger => el::Look::Danger,
        };
        page.button(
            parent,
            &format!("{before}answer.{tag}.{}", answer.id),
            &if answer.id.starts_with("person-") {
                theirs(&clean(&answer.label))
            } else {
                label_of(&answer.label, &request.outside)
            },
            look,
            free,
        );
    }
    if request.dismiss {
        page.button(
            parent,
            &format!("{before}dismiss.{tag}"),
            say!("inbox.dismiss"),
            el::Look::Plain,
            free,
        );
    }
}
