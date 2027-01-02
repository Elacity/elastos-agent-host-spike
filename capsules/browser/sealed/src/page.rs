//! The screens of Browser. Home draws them; the picture of a website goes from
//! the Engine to Home's own page and never through here.

use crate::app::{Browser, Saving, Sheet, MAX_GIVEN};
use crate::state::{Download, Got, Notice, Permission, Said, Stage, Tab};
use elastos_capsule_os::v3::words::{
    Arrangement, Badge, Body, Button, Choice, ChoiceLook, Choose, Dialog, Drops, Element, Field,
    FieldKind, FileButton, Form, Group, Inputs, Look, Menu, MenuItem, OptionRow, Page, Pick,
    Progress, Row, RowButton, Rows, RowsLook, ShownOn, Span, Status, Style, Surface, Tabs, Tells,
    Text, TextRole, Tone,
};

pub const ADDRESS_FORM: &str = "address-form";
pub const ADDRESS: &str = "address";
pub const PICTURE: &str = "picture";
pub const START: &str = "start-progress";
pub const SETTINGS: &str = "settings";
pub const CHANGE: &str = "change-services";
pub const TABS_SHEET: &str = "tabs-sheet";
pub const TAB_LIST: &str = "tab-list";
pub const DOWNLOADS_SHEET: &str = "downloads-sheet";
pub const DOWNLOAD_LIST: &str = "download-list";
pub const FILE_SHEET: &str = "file-sheet";
pub const FILE: &str = "file";
/// Before the page of the tab that a press closes.
pub const CLOSE: &str = "close-";
pub const OPEN_OFFER: &str = "unopened-open-";
pub const DROP_OFFER: &str = "unopened-drop-";
/// The key of the option that leaves the choice to Browser. No Engine has it:
/// their names begin with a letter or a digit.
pub const BY_ITSELF: &str = "~";
const MORE: &str = "more-menu";
const BAR: &str = "bar";
const START_SECTION: &str = "start";
const LABEL: usize = 200;
const ADDRESS_BYTES: u32 = 4_096;

/// The words that fit, and "…" when it had more.
pub fn cut(text: &str, most: usize) -> String {
    if text.len() <= most {
        return text.to_string();
    }
    let end = text
        .char_indices()
        .map(|(at, _)| at)
        .take_while(|at| *at <= most - '…'.len_utf8())
        .last();
    format!("{}…", &text[..end.unwrap_or(0)])
}

/// A website chooses these words. They become one line without signs that turn
/// or hide what stands beside them.
fn visible_line(text: &str) -> String {
    let hides = |ch: char| {
        ch.is_control()
            || matches!(ch, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}' | '\u{fff9}'..='\u{fffb}')
    };
    text.chars()
        .map(|ch| if hides(ch) { ' ' } else { ch })
        .collect()
}

pub fn line(text: &str) -> String {
    visible_line(text)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// A text that a website or a person chose. Home's page leaves it as it is in
/// every language and takes the marks away.
pub fn theirs(text: &str) -> String {
    let text = homes(text);
    if text.is_empty() {
        return text;
    }
    format!("\u{2068}{text}\u{2069}")
}

/// A text without marks of its own.
pub fn homes(text: &str) -> String {
    text.replace(['\u{2068}', '\u{2069}'], "")
}

/// The website of an address, as a person knows it.
pub fn site(address: &str) -> &str {
    let rest = address.split_once("://").map_or(address, |(_, rest)| rest);
    let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let host = host.rsplit_once('@').map_or(host, |(_, host)| host);
    let short = host.strip_prefix("www.").filter(|short| !short.is_empty());
    short.unwrap_or(host)
}

fn tab_name(tab: &Tab) -> String {
    let name = line(&tab.title);
    match (name.is_empty(), site(&tab.address)) {
        (true, "") => say!("browser-app.new_tab").into(),
        (true, site) => theirs(&cut(&line(site), 80)),
        (false, _) => theirs(&cut(&name, 80)),
    }
}

/// A tab's place in the bar. Names of elements have no colon.
pub fn page_id(tab: &str) -> String {
    let safe = |ch: char| {
        if ch.is_ascii_lowercase() || ch.is_ascii_digit() {
            ch
        } else {
            '-'
        }
    };
    format!(
        "page-{}",
        tab.chars().take(50).map(safe).collect::<String>()
    )
}

pub fn title(app: &Browser) -> String {
    match app.facts.front_tab() {
        Some(tab)
            if app.facts.stage == Stage::Open
                && !(tab.title.is_empty() && tab.address.is_empty()) =>
        {
            tab_name(tab)
        }
        _ => say!("browser-app.browser").into(),
    }
}

/// The name for a file that leaves Browser: its last part, nothing else.
pub fn file_name(name: &str) -> String {
    let last = name.rsplit(['/', '\\']).next().unwrap_or_default();
    let last = line(last);
    match last.trim_matches('.') {
        "" => "Download".into(),
        _ if last.len() <= 200 => last,
        _ => {
            // The ending says what it is, so it stays.
            let (stem, ending) = last.rsplit_once('.').unwrap_or((&last, ""));
            let ending = if ending.len() <= 16 { ending } else { "" };
            let stem = cut(stem, 180);
            if ending.is_empty() {
                stem
            } else {
                format!("{stem}.{ending}")
            }
        }
    }
}

pub fn media_type(name: &str) -> &'static str {
    let ending = name
        .rsplit_once('.')
        .map_or("", |(_, ending)| ending)
        .to_ascii_lowercase();
    match ending.as_str() {
        "pdf" => "application/pdf",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "mp3" => "audio/mpeg",
        "mp4" => "video/mp4",
        "webm" => "video/webm",
        "txt" => "text/plain",
        "md" => "text/markdown",
        "csv" => "text/csv",
        "json" => "application/json",
        "zip" => "application/zip",
        "gz" | "tgz" => "application/gzip",
        "tar" => "application/x-tar",
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "pptx" => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        "epub" => "application/epub+zip",
        _ => "application/octet-stream",
    }
}

pub fn bytes(count: u64) -> String {
    match count {
        0..1_000 => format!(say!("browser-app.count_bytes"), count = count),
        1_000..1_000_000 => format!(say!("browser-app.count_kb"), count = count / 1_000),
        _ => format!(
            say!("browser-app.whole_part_mb"),
            whole = count / 1_000_000,
            part = count % 1_000_000 / 100_000
        ),
    }
}

// -- the pieces ----------------------------------------------------------------

#[derive(Default)]
struct Screen(Vec<Element>);

impl Screen {
    fn put(&mut self, parent: Option<&str>, id: &str, body: Body) -> &mut Element {
        self.0.push(Element {
            id: id.into(),
            parent: parent.map(Into::into),
            shown_on: ShownOn::EveryWidth,
            body,
        });
        let last = self.0.len() - 1;
        &mut self.0[last]
    }

    fn group(&mut self, parent: Option<&str>, id: &str, label: &str, arrangement: Arrangement) {
        let accepts = Drops::default();
        let body = Group {
            label: label.into(),
            arrangement,
            accepts,
            scrolls: false,
        };
        self.put(parent, id, Body::Group(body));
    }

    fn text(&mut self, parent: Option<&str>, id: &str, role: TextRole, text: &str) {
        let span = Span {
            text: text.into(),
            style: Style::default(),
            link: None,
            when: None,
        };
        self.put(
            parent,
            id,
            Body::Text(Text {
                role,
                spans: vec![span],
            }),
        );
    }

    fn button(
        &mut self,
        parent: Option<&str>,
        id: &str,
        label: &str,
        icon: Option<&str>,
        look: Look,
    ) -> &mut Button {
        let button = Button {
            label: cut(label, LABEL),
            icon: icon.map(Into::into),
            look,
            enabled: true,
            menu: None,
            copies: None,
            badge: None,
        };
        match &mut self.put(parent, id, Body::Button(button)).body {
            Body::Button(button) => button,
            _ => unreachable!("a button was put here"),
        }
    }

    /// A button of the bar.
    fn tool(&mut self, id: &str, label: &str, icon: &str, shown_on: ShownOn) -> &mut Button {
        self.button(Some(BAR), id, label, Some(icon), Look::Quiet);
        let last = self.0.len() - 1;
        self.0[last].shown_on = shown_on;
        match &mut self.0[last].body {
            Body::Button(button) => button,
            _ => unreachable!("a button was put here"),
        }
    }

    fn status(&mut self, parent: Option<&str>, id: &str, text: &str, tone: Tone) {
        self.put(
            parent,
            id,
            Body::Status(Status {
                text: cut(text, 1_000),
                tone,
            }),
        );
    }

    fn sheet(&mut self, id: &str, title: &str, way_out: &str) {
        self.put(
            None,
            id,
            Body::Dialog(Dialog {
                title: cut(title, LABEL),
                confirm: String::new(),
                cancel: way_out.into(),
                danger: false,
                enabled: true,
            }),
        );
    }

    fn list(
        &mut self,
        parent: &str,
        id: &str,
        label: &str,
        app: &Browser,
        total: usize,
        empty: &str,
    ) {
        self.put(
            Some(parent),
            id,
            Body::Rows(Rows {
                label: label.into(),
                look: RowsLook::List,
                columns: Vec::new(),
                version: app.list_version(),
                total: u32::try_from(total).unwrap_or(u32::MAX),
                choose: Choose::None,
                chosen: Vec::new(),
                sort: None,
                // A tab comes to the front when its row is opened. A download has buttons.
                opens: id == TAB_LIST,
                drags: false,
                accepts: Drops::default(),
                menu: None,
                empty: empty.into(),
                show: None,
            }),
        );
    }
}

/// The whole window.
pub fn screen(app: &Browser) -> Vec<Element> {
    let mut page = Screen::default();
    let facts = &app.facts;
    bar(&mut page, app);
    if facts.stage == Stage::Open && facts.many_tabs && facts.tabs.len() > 1 {
        tab_strip(&mut page, app);
    }
    words(&mut page, app);
    unopened(&mut page, app);
    match facts.stage {
        Stage::Open => picture(&mut page, app),
        Stage::Opening => {
            page.group(None, START_SECTION, "", Arrangement::Column);
            let label = match (site(&facts.opening), facts.seconds) {
                ("", 0..5) => say!("browser-app.browser_starts").to_string(),
                ("", seconds) => format!(
                    say!("browser-app.browser_starts_seconds_seconds"),
                    seconds = seconds
                ),
                (site, 0..5) => format!(
                    say!("browser-app.opening_site"),
                    site = theirs(&cut(&line(site), 120))
                ),
                (site, seconds) => format!(
                    say!("browser-app.opening_site_seconds_seconds"),
                    site = theirs(&cut(&line(site), 120)),
                    seconds = seconds
                ),
            };
            page.put(
                Some(START_SECTION),
                START,
                Body::Progress(Progress {
                    label: cut(&label, LABEL),
                    done: 0,
                    of: 0,
                    cancel: true,
                }),
            );
            if let Some(waits) = facts.waits_for {
                page.status(Some(START_SECTION), "waits-for", waits, Tone::Neutral);
            }
        }
        Stage::Closing => {
            page.group(None, START_SECTION, "", Arrangement::Column);
            page.status(
                Some(START_SECTION),
                "closing",
                say!("browser-app.browser_closes_and_keeps_your_sign_ins"),
                Tone::Neutral,
            );
        }
        Stage::Closed => nothing_open(&mut page, app),
    }
    more_menu(&mut page, app);
    if let Some(question) = &facts.question {
        page_question(&mut page, question);
    } else if let Some(sheet) = facts.file_control(FILE_SHEET) {
        file_sheet(&mut page, app, &sheet);
    } else {
        match app.sheet {
            Some(Sheet::Settings) if app.change.is_some() => {
                page.put(
                    None,
                    CHANGE,
                    Body::Dialog(Dialog {
                        title: say!("browser-app.change_services").into(),
                        confirm: say!("browser-app.close_tabs").into(),
                        cancel: say!("browser-app.cancel").into(),
                        danger: true,
                        enabled: true,
                    }),
                );
                page.text(
                    Some(CHANGE),
                    "change-warning",
                    TextRole::Paragraph,
                    say!("browser-app.change_warning"),
                );
            }
            Some(Sheet::Settings) => settings(&mut page, app),
            Some(Sheet::Tabs) => {
                page.sheet(
                    TABS_SHEET,
                    say!("browser-app.tabs"),
                    say!("browser-app.close"),
                );
                page.button(
                    Some(TABS_SHEET),
                    "tabs-new",
                    say!("browser-app.new_tab"),
                    Some("plus"),
                    Look::Plain,
                );
                page.list(
                    TABS_SHEET,
                    TAB_LIST,
                    say!("browser-app.tabs"),
                    app,
                    facts.tabs.len(),
                    say!("browser-app.no_tab_is_open"),
                );
            }
            Some(Sheet::Downloads) => {
                page.sheet(
                    DOWNLOADS_SHEET,
                    say!("browser-app.downloads"),
                    say!("browser-app.close"),
                );
                if let Some(word) = app.word.as_ref().or(app.refresh_error.as_ref()) {
                    page.status(Some(DOWNLOADS_SHEET), "save-error", &word.text, word.tone);
                }
                if facts.notice == Some(Notice::Downloads) {
                    page.status(
                        Some(DOWNLOADS_SHEET),
                        "full",
                        say!("browser-app.downloads_full"),
                        Tone::Warning,
                    );
                }
                if !facts.downloads.is_empty() {
                    page.text(
                        Some(DOWNLOADS_SHEET),
                        "downloads-note",
                        TextRole::Caption,
                        say!("browser-app.downloads_stay_here_until_browser_closes_save_wh"),
                    );
                }
                page.list(
                    DOWNLOADS_SHEET,
                    DOWNLOAD_LIST,
                    say!("browser-app.downloads"),
                    app,
                    facts.downloads.len(),
                    say!("browser-app.nothing_was_downloaded_since_browser_opened"),
                );
            }
            None => {}
        }
    }
    page.0
}

/// On a phone the bar has Back, the address and the tabs. The rest is in the menu.
fn bar(page: &mut Screen, app: &Browser) {
    let facts = &app.facts;
    let open = facts.stage == Stage::Open;
    let tab = facts.front_tab().cloned().unwrap_or_default();
    page.group(None, BAR, say!("browser-app.browser"), Arrangement::Toolbar);
    let (back, forward) = (open && tab.back, open && tab.forward);
    page.tool(
        "back",
        say!("browser-app.back"),
        "back",
        ShownOn::EveryWidth,
    )
    .enabled = back;
    page.tool(
        "forward",
        say!("browser-app.forward"),
        "forward",
        ShownOn::WideOnly,
    )
    .enabled = forward;
    if open && tab.loading && facts.many_tabs {
        page.tool("stop", say!("browser-app.stop"), "close", ShownOn::WideOnly);
    } else {
        let again = open && !tab.address.is_empty();
        page.tool(
            "reload",
            say!("browser-app.load_again"),
            "refresh",
            ShownOn::WideOnly,
        )
        .enabled = again;
    }
    page.put(
        Some(BAR),
        ADDRESS_FORM,
        Body::Form(Form {
            label: say!("browser-app.website_address").into(),
            send_label: say!("browser-app.open").into(),
            enabled: facts.stage != Stage::Closing,
        }),
    );
    let address = app
        .draft()
        .map_or_else(|| line(facts.address()), visible_line);
    page.put(
        Some(ADDRESS_FORM),
        ADDRESS,
        Body::Field(Field {
            label: say!("browser-app.website_address").into(),
            kind: FieldKind::WebAddress,
            // One that is too long for the field is not shown in part.
            value: Some(address)
                .filter(|it| it.len() <= ADDRESS_BYTES as usize)
                .unwrap_or_default(),
            hint: String::new(),
            max_bytes: ADDRESS_BYTES,
            enabled: true,
            required: false,
            problem: String::new(),
            tells: Tells::OnSend,
        }),
    );
    let number = |count: usize, tone| Badge {
        label: count.to_string(),
        tone,
    };
    if open && facts.many_tabs {
        page.tool(
            "new-tab",
            say!("browser-app.new_tab"),
            "plus",
            ShownOn::WideOnly,
        );
        let count = number(facts.tabs.len(), Tone::Neutral);
        page.tool(
            "all-tabs",
            say!("browser-app.all_tabs"),
            "grid",
            ShownOn::EveryWidth,
        )
        .badge = Some(count);
    }
    if !facts.downloads.is_empty() {
        let new = |it: &&Download| {
            it.state == Got::Ready && matches!(app.savings.get(&it.id), None | Some(Saving::Sent))
        };
        let new = facts.downloads.iter().filter(new).count();
        page.tool(
            "downloads",
            say!("browser-app.downloads"),
            "download",
            ShownOn::WideOnly,
        )
        .badge = (new > 0).then(|| number(new, Tone::Accent));
    }
    page.tool(
        "more",
        say!("browser-app.more"),
        "more",
        ShownOn::EveryWidth,
    )
    .menu = Some(MORE.into());
}

fn tab_strip(page: &mut Screen, app: &Browser) {
    let facts = &app.facts;
    let tabs = Tabs {
        label: say!("browser-app.tabs").into(),
        chosen: page_id(&facts.front),
    };
    page.put(None, "tabs", Body::Tabs(tabs)).shown_on = ShownOn::WideOnly;
    for tab in &facts.tabs {
        let badge = tab.failed.then(|| Badge {
            label: say!("browser-app.did_not_open").into(),
            tone: Tone::Warning,
        });
        page.put(
            Some("tabs"),
            &page_id(&tab.id),
            Body::Page(Page {
                label: tab_name(tab),
                icon: tab.loading.then(|| "refresh".into()),
                badge,
            }),
        );
    }
}

/// One line at most: what went wrong last, or what is new.
fn words(page: &mut Screen, app: &Browser) {
    let facts = &app.facts;
    let tab = facts.front_tab().filter(|_| facts.stage == Stage::Open);
    let neutral = |text: String| Said {
        text,
        tone: Tone::Neutral,
    };
    let choices_error = app
        .choices_error
        .as_ref()
        .filter(|_| app.sheet == Some(Sheet::Settings));
    let word = app
        .word
        .as_ref()
        .or(choices_error)
        .or(app.refresh_error.as_ref())
        .or(facts.said.as_ref())
        .cloned();
    let word = word.or_else(|| {
        facts.notice.map(|notice| Said {
            text: match notice {
                Notice::Tabs => say!("browser-app.browser_has_at_most_20_tabs_close_one_then_open"),
                Notice::Downloads => say!("browser-app.downloads_full"),
                Notice::FileWithoutName => {
                    say!("browser-app.browser_cannot_tell_which_website_gets_the_file")
                }
                Notice::FileOlderHome => {
                    say!("browser-app.home_on_the_computer_that_runs_browser_is_older")
                }
            }
            .into(),
            tone: Tone::Warning,
        })
    });
    let word = word.or_else(|| {
        let (id, text) = facts.wallet_lacks.as_ref()?;
        (*id != app.wallet_word).then(|| Said {
            text: text.clone(),
            tone: Tone::Neutral,
        })
    });
    let news = app.news.as_ref().map(|name| {
        neutral(format!(
            say!("browser-app.name_is_ready_to_save"),
            name = theirs(&cut(&line(name), 120))
        ))
    });
    let is_news = word.is_none() && news.is_some();
    if let Some(word) = word.or(news) {
        page.group(None, "word", "", Arrangement::Row);
        page.status(Some("word"), "word-text", &word.text, word.tone);
        if is_news {
            page.button(
                Some("word"),
                "news",
                say!("browser-app.show_downloads"),
                Some("download"),
                Look::Plain,
            );
        }
        if facts.choose_again {
            page.button(
                Some("word"),
                "word-settings",
                say!("browser-app.settings"),
                Some("settings"),
                Look::Plain,
            );
        }
        // What Home says about the choice stays until the person chose again.
        if app.word.is_some()
            || (choices_error.is_none()
                && !app.retrying_refresh()
                && (app.refresh_error.is_some() || !facts.choose_again))
        {
            page.button(
                Some("word"),
                "dismiss",
                say!("browser-app.ok"),
                None,
                Look::Quiet,
            );
        }
        return;
    }
    if let Some(tab) = tab.filter(|tab| tab.failed) {
        page.status(
            None,
            "failed",
            &format!(
                say!("browser-app.site_did_not_open"),
                site = theirs(&cut(&line(site(&tab.address)), 200))
            ),
            Tone::Warning,
        );
    } else if tab.is_some_and(|tab| tab.address.is_empty() && !tab.loading) {
        page.status(
            None,
            "empty-tab",
            say!("browser-app.type_a_website_address_to_open_it"),
            Tone::Neutral,
        );
    }
}

/// An address that was written before another page came.
fn unopened(page: &mut Screen, app: &Browser) {
    let Some((address, number)) = app.unopened() else {
        return;
    };
    let row = Some("unopened");
    page.group(None, "unopened", "", Arrangement::Row);
    let said = format!(
        say!("browser-app.you_wrote_address_and_did_not_open_it"),
        address = theirs(&cut(&line(address), 200))
    );
    page.status(row, "unopened-text", &said, Tone::Neutral);
    let open = say!("browser-app.open");
    let id = format!("{OPEN_OFFER}{number}");
    page.button(row, &id, open, None, Look::Plain);
    let drop = say!("browser-app.ok");
    let id = format!("{DROP_OFFER}{number}");
    page.button(row, &id, drop, None, Look::Quiet);
}

fn picture(page: &mut Screen, app: &Browser) {
    let label = match app.facts.front_tab() {
        Some(tab) => format!(say!("browser-app.website_name"), name = tab_name(tab)),
        None => say!("browser-app.website").into(),
    };
    // Home sizes the picture to the window. This is only its shape at the start.
    page.put(
        None,
        PICTURE,
        Body::Surface(Surface {
            label,
            width: 1_280,
            height: 720,
            inputs: Inputs::KEYS | Inputs::TEXT | Inputs::POINTER,
            sound: true,
            shows: app.facts.picture.clone(),
        }),
    );
}

fn nothing_open(page: &mut Screen, app: &Browser) {
    page.group(None, START_SECTION, "", Arrangement::Column);
    let part = Some(START_SECTION);
    match app.facts.permission {
        Permission::Asked => {
            page.text(
                part,
                "start-title",
                TextRole::Heading(2),
                say!("browser-app.waiting_for_your_answer_in_inbox"),
            );
            page.text(
                part,
                "start-text",
                TextRole::Paragraph,
                say!("browser-app.home_asks_there_whether_browser_may_open_website"),
            );
            page.button(
                part,
                "inbox",
                say!("browser-app.show_the_question"),
                Some("bell"),
                Look::Primary,
            );
        }
        Permission::Off => {
            page.text(
                part,
                "start-title",
                TextRole::Heading(2),
                say!("browser-app.browser_may_not_open_websites"),
            );
            page.text(
                part,
                "start-text",
                TextRole::Paragraph,
                say!("browser-app.this_was_turned_off_in_inbox_type_an_address_or"),
            );
            page.button(
                part,
                "ask",
                say!("browser-app.ask_again"),
                Some("refresh"),
                Look::Primary,
            );
            page.button(
                part,
                "inbox",
                say!("browser-app.open_inbox"),
                Some("bell"),
                Look::Plain,
            );
        }
        Permission::Never | Permission::Unknown => {
            page.text(
                part,
                "start-title",
                TextRole::Heading(2),
                say!("browser-app.browser_asks_before_it_opens_the_first_website"),
            );
            page.text(
                part,
                "start-text",
                TextRole::Paragraph,
                say!("browser-app.type_a_website_address_home_then_asks_you_in_inb"),
            );
        }
        Permission::On => {
            page.text(
                part,
                "start-title",
                TextRole::Heading(2),
                say!("browser-app.no_page_is_open"),
            );
            page.text(
                part,
                "start-text",
                TextRole::Paragraph,
                say!("browser-app.type_a_website_address_to_open_it"),
            );
        }
    }
}

fn more_menu(page: &mut Screen, app: &Browser) {
    let facts = &app.facts;
    let open = facts.stage == Stage::Open;
    let item = |id: &str, label: &str, icon: &str, enabled: bool| MenuItem {
        id: id.into(),
        label: label.into(),
        icon: Some(icon.into()),
        enabled,
        checked: None,
        danger: false,
        copies: None,
        menu: None,
    };
    let mut items = Vec::new();
    if open {
        let tab = facts.front_tab();
        let forward = tab.is_some_and(|tab| tab.forward);
        let again = tab.is_some_and(|tab| !tab.address.is_empty());
        items.push(item(
            "menu-forward",
            say!("browser-app.forward"),
            "forward",
            forward,
        ));
        items.push(item(
            "menu-reload",
            say!("browser-app.load_again"),
            "refresh",
            again,
        ));
    }
    if open && facts.many_tabs {
        items.push(item(
            "menu-new-tab",
            say!("browser-app.new_tab"),
            "plus",
            true,
        ));
        // It names its tab: another one can come to the front just now.
        let close = format!("{CLOSE}{}", page_id(&facts.front));
        items.push(item(
            &close,
            say!("browser-app.close_this_tab"),
            "close",
            true,
        ));
        items.push(item(
            "menu-all-tabs",
            say!("browser-app.all_tabs"),
            "grid",
            true,
        ));
    }
    let address = facts.address();
    if open && !address.is_empty() {
        let mut copy = item(
            "menu-copy",
            say!("browser-app.copy_the_address"),
            "copy",
            true,
        );
        copy.copies = Some(address.into());
        items.push(copy);
    }
    items.push(item(
        "menu-downloads",
        say!("browser-app.downloads"),
        "download",
        true,
    ));
    items.push(item(
        "menu-settings",
        say!("browser-app.settings"),
        "settings",
        true,
    ));
    if open {
        items.push(item(
            "menu-end",
            say!("browser-app.close_all_pages"),
            "stop",
            true,
        ));
    }
    page.put(
        None,
        MORE,
        Body::Menu(Menu {
            label: say!("browser-app.more").into(),
            items,
        }),
    );
}

fn settings(page: &mut Screen, app: &Browser) {
    let part = Some(SETTINGS);
    page.sheet(
        SETTINGS,
        say!("browser-app.browser_settings"),
        say!("browser-app.close"),
    );
    if let Some(word) = &app.word {
        page.status(part, "settings-error", &word.text, word.tone);
    }
    let may = match app.facts.permission {
        Permission::On => say!("browser-app.browser_may_open_websites"),
        Permission::Asked => say!("browser-app.home_asks_you_in_inbox_whether_browser_may_open"),
        Permission::Off => say!("browser-app.browser_may_not_open_websites_2"),
        Permission::Never | Permission::Unknown => {
            say!("browser-app.home_did_not_ask_you_yet_whether_browser_may_ope")
        }
    };
    page.text(part, "may", TextRole::Paragraph, may);
    page.button(
        part,
        "manage",
        say!("browser-app.change_this_in_inbox"),
        Some("bell"),
        Look::Plain,
    );
    let Some(choices) = &app.choices else {
        page.status(
            part,
            "choices-error",
            say!("browser-app.choices_failed"),
            Tone::Bad,
        );
        page.button(
            part,
            "retry-choices",
            say!("browser-app.load_again"),
            Some("refresh"),
            Look::Plain,
        );
        return reset(page);
    };
    if choices.unread() {
        page.status(
            part,
            "choose-again",
            say!("browser-app.what_you_chose_before_could_not_be_read_choose_b"),
            Tone::Warning,
        );
    }
    let mut missing = 0;
    let mut choice = |id: &str,
                      label: &str,
                      by_itself: &str,
                      gone: &str,
                      ways: &[crate::state::Way],
                      taken: &Option<String>| {
        let option = |key: &str, label: &str| OptionRow {
            key: key.into(),
            label: cut(&line(label), LABEL),
            detail: String::new(),
            icon: None,
        };
        let mut options = vec![option(BY_ITSELF, by_itself)];
        options.extend(ways.iter().map(|way| OptionRow {
            label: way_name(&way.name),
            ..option(&way.id, "")
        }));
        // What the person took stays taken until they take another one.
        let there = |taken: &str| taken.is_empty() || ways.iter().any(|way| way.id == taken);
        if let Some(taken) = taken.as_deref().filter(|taken| !there(taken)) {
            options.push(option(taken, gone));
            missing += 1;
        }
        let chosen = taken.as_deref().map(|taken| match taken {
            "" => BY_ITSELF.to_string(),
            taken => taken.to_string(),
        });
        page.put(
            part,
            id,
            Body::Choice(Choice {
                label: label.into(),
                look: ChoiceLook::Menu,
                options,
                chosen: chosen.into_iter().collect(),
                many: false,
                enabled: true,
            }),
        );
    };
    if choices.show_displays {
        choice(
            "display",
            say!("browser-app.pages_are_shown_by"),
            say!("browser-app.automatic"),
            say!("browser-app.the_chosen_display_not_available"),
            &choices.displays,
            &choices.display,
        );
    }
    choice(
        "way-out",
        say!("browser-app.pages_go_out_through"),
        say!("browser-app.this_computer"),
        say!("browser-app.the_chosen_connection_not_available"),
        &choices.ways_out,
        &choices.way_out,
    );
    if missing == 2 {
        page.button(
            part,
            "reset-services",
            say!("browser-app.use_automatic_display_and_connect_through_this_c"),
            None,
            Look::Plain,
        );
    }
    if let Some(way_out) = &choices.way_out {
        let seen = if way_out.is_empty() {
            say!("browser-app.websites_see_the_address_of_this_computer")
        } else {
            say!("browser-app.websites_see_the_address_of_the_connection_that")
        };
        page.text(part, "way-out-note", TextRole::Caption, seen);
    }
    reset(page);
}

/// The name of a display or a connection. Home's own names for one without a
/// name are said again, and every other one stays as it is.
fn way_name(name: &str) -> String {
    let name = cut(&line(name), LABEL - 6);
    let homes = [
        say!("browser-app.another_computer"),
        say!("browser-app.this_computer"),
        say!("browser-app.page_display"),
        say!("browser-app.another_connection"),
    ];
    if homes.contains(&name.as_str()) {
        name
    } else {
        theirs(&name)
    }
}

fn reset(page: &mut Screen) {
    let part = Some(SETTINGS);
    page.put(part, "reset-line", Body::Rule);
    page.text(
        part,
        "reset-note",
        TextRole::Caption,
        say!("browser-app.a_reset_signs_you_out_of_every_website_and_delet"),
    );
    page.button(
        part,
        "reset",
        say!("browser-app.reset_browser"),
        Some("trash"),
        Look::Danger,
    );
}

fn page_question(page: &mut Screen, question: &crate::state::Question) {
    let sheet = question.control("ask");
    let site = theirs(&cut(&line(&question.site), 160));
    let asks = || match site.is_empty() {
        true => say!("browser-app.this_website_asks").to_string(),
        false => format!(say!("browser-app.site_asks"), site = site),
    };
    let says = || match site.is_empty() {
        true => say!("browser-app.this_website_says").to_string(),
        false => format!(say!("browser-app.site_says"), site = site),
    };
    let (title, confirm, cancel) = match question.kind.as_str() {
        "beforeunload" => (
            say!("browser-app.leave_this_page").into(),
            say!("browser-app.leave"),
            say!("browser-app.stay"),
        ),
        "prompt" => (asks(), "", say!("browser-app.cancel")),
        "confirm" => (asks(), say!("browser-app.ok"), say!("browser-app.cancel")),
        _ => (says(), "", say!("browser-app.ok")),
    };
    page.put(
        None,
        &sheet,
        Body::Dialog(Dialog {
            title: cut(&title, LABEL),
            confirm: confirm.into(),
            cancel: cancel.into(),
            danger: question.kind == "beforeunload",
            enabled: true,
        }),
    );
    let message = if question.kind == "beforeunload" {
        say!("browser-app.you_may_lose_what_you_typed_on_this_page").into()
    } else {
        theirs(&line(&question.message))
    };
    if !message.is_empty() {
        page.text(Some(&sheet), "question-text", TextRole::Paragraph, &message);
    }
    if question.kind == "prompt" {
        let form = question.control("send");
        page.put(
            Some(&sheet),
            &form,
            Body::Form(Form {
                label: say!("browser-app.your_answer").into(),
                send_label: say!("browser-app.ok").into(),
                enabled: true,
            }),
        );
        page.put(
            Some(&form),
            &question.control("reply"),
            Body::Field(Field {
                label: say!("browser-app.your_answer").into(),
                kind: FieldKind::Line,
                value: cut(&visible_line(&question.default_text), 4096),
                hint: String::new(),
                max_bytes: 4096,
                enabled: true,
                required: false,
                problem: String::new(),
                tells: Tells::OnSend,
            }),
        );
    }
}

fn file_sheet(page: &mut Screen, app: &Browser, sheet: &str) {
    let part = Some(sheet);
    let who = line(site(&app.facts.file_address));
    let title = match who.as_str() {
        "" => say!("browser-app.the_website_asks_for_a_file").into(),
        site => format!(
            say!("browser-app.site_asks_for_a_file"),
            site = theirs(&cut(site, 120))
        ),
    };
    page.sheet(sheet, &title, say!("browser-app.give_no_file"));
    if let Some(giving) = &app.giving {
        page.put(
            part,
            "file-progress",
            Body::Progress(Progress {
                label: cut(
                    &format!(
                        say!("browser-app.name_goes_to_the_website"),
                        name = theirs(&cut(&line(&giving.name), 150))
                    ),
                    LABEL,
                ),
                done: giving.from,
                of: giving.size,
                cancel: false,
            }),
        );
        return;
    }
    page.text(
        part,
        "note-of-file",
        TextRole::Paragraph,
        &format!(
            say!("browser-app.the_website_gets_only_the_file_that_you_choose_h"),
            count = MAX_GIVEN >> 20
        ),
    );
    page.put(
        part,
        &app.facts.file_control(FILE).unwrap_or_default(),
        Body::FileButton(FileButton {
            label: say!("browser-app.choose_a_file").into(),
            icon: Some("file".into()),
            pick: Pick::OneFile,
            accepts: Vec::new(),
            may_change: false,
            enabled: true,
        }),
    );
}

// -- the rows of the two lists --------------------------------------------------

fn words_of(text: String) -> Vec<Span> {
    vec![Span {
        text,
        style: Style::default(),
        link: None,
        when: None,
    }]
}

fn row(key: &str, title: String, second: String, note: String) -> Row {
    Row {
        key: key.into(),
        cells: vec![words_of(title), words_of(second), words_of(note)],
        picture: None,
        picture_alt: String::new(),
        icon: None,
        badges: Vec::new(),
        buttons: Vec::new(),
        own: false,
        level: 0,
        unfolded: None,
        enabled: true,
    }
}

fn row_button(id: &str, label: &str, icon: &str) -> RowButton {
    RowButton {
        id: id.into(),
        label: label.into(),
        icon: Some(icon.into()),
    }
}

pub fn tab_rows(app: &Browser) -> Vec<Row> {
    let tab = |tab: &Tab| {
        let note = match (tab.id == app.facts.front, tab.loading, tab.failed) {
            (_, _, true) => say!("browser-app.did_not_open_2"),
            (_, true, _) => say!("browser-app.loading"),
            (true, ..) => say!("browser-app.in_front"),
            _ => "",
        };
        let mut row = row(
            &tab.id,
            tab_name(tab),
            theirs(&cut(&line(site(&tab.address)), 200)),
            note.into(),
        );
        row.icon = Some("globe".into());
        row.buttons = vec![row_button(
            "close",
            say!("browser-app.close_this_tab"),
            "close",
        )];
        row
    };
    app.facts.tabs.iter().map(tab).collect()
}

pub fn download_rows(app: &Browser) -> Vec<Row> {
    let percent = |done: u64, of: u64| done.min(of) * 100 / of.max(1);
    let download = |it: &Download| {
        let saving = app.savings.get(&it.id);
        let second = match (it.state, saving) {
            (Got::Failed, _) => match it.why.as_str() {
                "too_large" => say!("browser-app.browser_keeps_downloads_of_at_most_100_mb").into(),
                "no_room" | "too_many" => say!("browser-app.downloads_full").into(),
                "stopped" => say!("browser-app.stopped").into(),
                _ => say!("browser-app.it_was_interrupted_download_it_again").into(),
            },
            (Got::Running, _) => match it.size {
                Some(size) => format!(
                    say!("browser-app.got_of_size"),
                    got = bytes(it.got),
                    size = bytes(size)
                ),
                None => format!(say!("browser-app.got_so_far"), got = bytes(it.got)),
            },
            (Got::Ready, Some(Saving::Under { from, size, .. })) => {
                format!(
                    say!("browser-app.saving_percent"),
                    percent = percent(*from, *size)
                )
            }
            (Got::Ready, Some(Saving::Ending { .. })) => {
                format!(say!("browser-app.saving_percent"), percent = 100)
            }
            (Got::Ready, Some(Saving::Sent)) => say!("browser-app.check_device").into(),
            (Got::Ready, _) => bytes(it.size.unwrap_or(it.got)),
        };
        let mut row = row(
            &it.id,
            theirs(&cut(&file_name(&it.name), 200)),
            second,
            String::new(),
        );
        row.icon = Some(
            if it.state == Got::Failed {
                "warning"
            } else {
                "file"
            }
            .into(),
        );
        if saving == Some(&Saving::Saved) {
            row.badges = vec![Badge {
                label: say!("browser-app.saved").into(),
                tone: Tone::Good,
            }];
        }
        row.buttons = match it.state {
            _ if matches!(saving, Some(Saving::Ending { device: false, .. })) => Vec::new(),
            Got::Ready if matches!(saving, None | Some(Saving::Sent | Saving::Saved)) => vec![
                row_button(
                    "device",
                    say!("browser-app.save_on_this_device"),
                    "download",
                ),
                row_button("library", say!("browser-app.save_in_library"), "folder"),
                row_button("delete", say!("browser-app.delete"), "trash"),
            ],
            Got::Failed => vec![row_button(
                "delete",
                say!("browser-app.remove_from_the_list"),
                "trash",
            )],
            _ => vec![row_button("end", say!("browser-app.stop"), "close")],
        };
        row
    };
    app.facts.downloads.iter().map(download).collect()
}
