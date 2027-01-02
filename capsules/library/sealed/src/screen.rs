//! The screen of each window, and the rows Home asks for.

use elastos_capsule_os::v3::words::{
    check_words, Moment, Progress, RowsLook, MAX_ELEMENT_TEXT, MAX_NOTE,
};
use elastos_capsule_os::v3::{
    Arrangement, Badge, Column, ColumnWidth, MenuItem, MomentLook, Picture, Row, Screen, Size,
    Span, Style, TextRole, Tone,
};

use crate::app::{only_documents, App, Right};
use crate::folder::{fingerprint, row_key, SortBy, MOST_SHOWN};
use crate::names::{self, count, cut, quoted, shown};
use crate::object::{
    in_spaces, in_trash, is_trash, path, place_of, steps, Can, Kind, Object, Place, PlaceKind,
    Sharing,
};
use crate::window::{Dialog, Naming, Shows, Window};
use crate::work::{Job, Upload, Waits, Work};

/// More works at once are counted, not drawn.
const WORKS_SHOWN: usize = 12;
/// The endings too: a browser does not know the type of every photo.
const PHOTO_KINDS: [&str; 9] = [
    "image/jpeg",
    "image/png",
    "image/webp",
    "image/gif",
    ".jpg",
    ".jpeg",
    ".png",
    ".webp",
    ".gif",
];
/// An iPhone gives its photos as JPEG where these are not named. So a Home that
/// cannot draw them gets photos that it can draw.
const IPHONE_KINDS: [&str; 4] = ["image/heic", "image/heif", ".heic", ".heif"];
/// Who chose so many of a longer list may well want all of it.
const MANY_CHOSEN: usize = 100;
/// Steps of the path beside each other; the others are in a menu.
const STEPS_SHOWN: usize = 4;

fn item(id: impl Into<String>, label: &str, icon: &str) -> MenuItem {
    MenuItem {
        id: id.into(),
        label: cut(label, 200),
        icon: (!icon.is_empty()).then(|| icon.to_string()),
        enabled: true,
        checked: None,
        danger: false,
        copies: None,
        menu: None,
    }
}

fn plain(text: impl Into<String>) -> Span {
    Span::plain(text)
}

/// A name from outside, on its own, so nothing in it turns the words beside it.
fn name(name: &str) -> Span {
    Span {
        text: shown(name),
        style: Style::STRONG,
        ..Span::default()
    }
}

fn when(at_ms: u64) -> Vec<Span> {
    moment(at_ms, MomentLook::DayAndClock)
}

fn moment(at_ms: u64, look: MomentLook) -> Vec<Span> {
    match at_ms {
        0 => Vec::new(),
        at_ms => vec![Span {
            when: Some(Moment { at_ms, look }),
            ..Span::default()
        }],
    }
}

// -- a window ------------------------------------------------------------------

pub fn screen(app: &App, number: u32, page: &mut Screen) {
    let Some(window) = app.windows.get(&number) else {
        return;
    };
    page.title(if window.title.is_empty() {
        "Library"
    } else {
        &window.title
    });
    match &app.right {
        Right::Asking => {
            page.heading("title", 1, "Library");
            page.status(
                "said",
                "Library shows your folders and files here as soon as you allow it.",
            );
        }
        Right::Refused(why) => {
            page.heading("title", 1, "Library");
            page.text("why", &cut(why, MAX_NOTE));
            page.button("again", "Ask again").icon("refresh").primary();
        }
        Right::Given { .. } => folder_screen(page, app, window, number),
    }
}

fn folder_screen(page: &mut Screen, app: &App, window: &Window, number: u32) {
    // Home refuses a press on "Places" when this name came while the person pressed.
    // A window that nobody gave a folder opens Documents, so it says so from the first
    // moment on. Whether an address is in one of the places, only Home can say.
    let title = match window.title.as_str() {
        "" if window.here.is_empty() => "Documents",
        "" => "Library",
        title => title,
    };
    let chosen = window.chosen();
    let way = way(app, window);
    let side = |page: &mut Screen| places_list(page, app, window);
    let main = |page: &mut Screen| {
        toolbar(page, app, window, &chosen);
        path_line(page, &way);
        if window.searching {
            let words = cut(&window.view.search.replace('\n', " "), 500);
            let label = match window.photos() {
                true => "Search in your photos",
                false => "Search in all places",
            };
            let field = page.field("search", label).search().max_bytes(500);
            field
                .value(&words)
                .hint("A name, a type, or words in a text");
        }
        // It stands there also without words: a reader of the screen only
        // hears a line that was there before it changed.
        match &window.said {
            Some(said) => page
                .status("said", &cut(&said.text, MAX_NOTE))
                .tone(said.tone),
            None => page.status("said", ""),
        };
        if !window.did_not_go.is_empty() {
            page.button("said-all", "Show every one").quiet();
        }
        works(page, app, window, number);
        if let Some(trouble) = &window.trouble {
            page.status("trouble", &cut(trouble, MAX_NOTE))
                .tone(Tone::Bad);
            page.button("retry", "Try again").icon("refresh");
        }
        if window.unsure || window.found_unsure() {
            let unsure = "Library could not check which documents are still published. Refresh to try again.";
            page.status("unsure", unsure).tone(Tone::Warning);
        }
        page.caption("count", &counted(window, chosen.len()));
        if starts_empty(app, window) {
            page.row("start", |page| {
                page.file_button("start-add", "Add photos and files")
                    .icon("plus")
                    .many();
                page.button("start-folder", "New folder").icon("folder");
            });
        }
        // The last one gets the rest of the window.
        files_list(page, app, window);
    };
    // Two folders can have the same name.
    let pane = format!("split.main-{}", window.visit);
    page.split_about(
        "split",
        ("Places", title),
        !window.places_in_front,
        side,
        &pane,
        main,
    );
    menus(page, app, window, &chosen, &way);
    if let Some(dialog) = &window.dialog {
        dialog_screen(page, app, window, dialog);
    }
}

/// A folder that takes files and has none yet begins with the way to bring some.
fn starts_empty(app: &App, window: &Window) -> bool {
    app.takes_files(window)
        && !window.photos()
        && window.folder.known() == 0
        && window.loading.is_none()
        && window.trouble.is_none()
        && !window.title.is_empty()
        && window.view.search.trim().is_empty()
}

fn toolbar(page: &mut Screen, app: &App, window: &Window, chosen: &[Object]) {
    let steps = steps(&app.places, &window.here).len();
    let tools = page.toolbar("bar", "Folder tools", |page| {
        page.button("back", "Back")
            .icon("back")
            .quiet()
            .enabled(!window.back.is_empty());
        page.button("forward", "Forward")
            .icon("forward")
            .quiet()
            .enabled(!window.ahead.is_empty())
            .wide_only();
        page.button("up", "Up")
            .icon("up")
            .quiet()
            .enabled(steps > 1);
        let find = if window.searching {
            "Hide search"
        } else {
            "Search"
        };
        page.button("find", find).icon("search").quiet();
        if app.takes_files(window) {
            if !window.photos() {
                page.button("new", "New")
                    .icon("folder")
                    .quiet()
                    .menu("new-menu");
            }
            // Of photos the kinds are said, so a phone offers its photos.
            let photos = window.photos();
            let add = if photos { "Add photos" } else { "Add" };
            let iphone = IPHONE_KINDS.iter().filter(|_| app.draws_heic);
            let kinds = PHOTO_KINDS.iter().chain(iphone).filter(|_| photos);
            let kinds = kinds.map(|kind| kind.to_string()).collect();
            page.file_button("upload", add)
                .icon("plus")
                .many()
                .with(|button| button.accepts = kinds);
        }
        if is_trash(&window.here) && window.folder.known() > 0 && app.may_change() {
            page.button("empty", "Empty Trash").icon("trash").danger();
        }
        let (other, icon) = match window.tiles {
            true => ("Details", "list"),
            false => ("Icons", "grid"),
        };
        if !window.photos() {
            page.button("view", other).icon(icon).quiet().wide_only();
        }
        if !chosen.is_empty() {
            // When Library itself chose something else, a press that was meant for the
            // choice before does not reach it.
            page.row(&format!("choice-{}", window.choice), |page| {
                // What a person does most with one file is one press away.
                if let [one] = chosen {
                    let usable = !one.blocked() && one.kind != Kind::Link && !in_trash(&one.id);
                    if usable {
                        page.button("one-open", "Open").icon("open").wide_only();
                    }
                    let share = app.may_change() && !app.lacks.contains("publish");
                    if usable && share && one.shares() {
                        page.button("one-share", "Share with contacts")
                            .icon("share")
                            .wide_only();
                    }
                }
                page.button("picked", &format!("{} selected", chosen.len()))
                    .icon("check")
                    .menu("item-menu");
            });
        }
        // Home's keys for all rows reach only the rows that it holds.
        let all = window.folder.len();
        if chosen.len() >= MANY_CHOSEN && chosen.len() < all {
            page.button("all", &format!("Select all {all}")).quiet();
        }
        page.button("more", "More")
            .icon("more")
            .quiet()
            .menu("more-menu");
    });
    // Who misses the list with a file still means this folder.
    if app.takes_files(window) {
        tools.accepts_files();
    }
}

/// One step of the way to this folder: its place in the way, its name, and
/// whether it stands in the menu for the steps between.
type Step = (usize, String, bool);

fn way(app: &App, window: &Window) -> Vec<Step> {
    let steps = steps(&app.places, &window.here);
    let long = steps.len() > STEPS_SHOWN;
    // The first one, and the last ones beside the button for the menu.
    let last = steps.len().saturating_sub(STEPS_SHOWN - 2);
    let hidden = |at: usize| long && at > 0 && at < last;
    let steps = steps.iter().enumerate();
    steps
        .map(|(at, (step, _))| (at, cut(&shown(step), 200), hidden(at)))
        .collect()
}

fn path_line(page: &mut Screen, way: &[Step]) {
    if way.is_empty() {
        return;
    }
    page.row("way", |page| {
        for (at, label, hidden) in way {
            if !hidden {
                page.button(&format!("way-{at}"), label)
                    .quiet()
                    .enabled(at + 1 != way.len());
            } else if *at == 1 {
                page.button("way-more", "Folders between")
                    .icon("more")
                    .quiet()
                    .menu("way-menu");
            }
        }
    });
}

fn counted(window: &Window, chosen: usize) -> String {
    let mut words = String::new();
    if chosen > 0 {
        words = format!("{chosen} selected · ");
    }
    let one = if window.photos() { "photo" } else { "item" };
    words += &count(window.folder.len(), one);
    let sought = window.view.search.trim();
    if !sought.is_empty() && window.found.words == sought {
        let matches = &window.found.objects;
        let shown = matches
            .iter()
            .filter(|item| window.folder.row_of(&item.id).is_some())
            .count();
        if shown < matches.len() {
            let all = window.found.more.map_or(matches.len(), |(_, all)| all);
            words += &format!(" · Found {all} across Library. Showing {shown}/{all}.");
        } else if let Some((shown, all)) = window.found.more {
            words += &format!(
                " · Found {all} across Library. Showing the first {shown}; narrow the search to see others."
            );
        }
    }
    if let Some(all) = window.more_than_shown {
        words += &format!(" · This folder has {all}. Library shows the first {MOST_SHOWN}.");
    }
    words
}

/// What goes on in this window, each with its stop.
fn works(page: &mut Screen, app: &App, window: &Window, number: u32) {
    let mut lines = Vec::new();
    if let Some((here, all)) = window.loading.filter(|(here, all)| all > here) {
        let label = format!("Loading {here} of {all}");
        lines.push((
            "loading".to_string(),
            Progress {
                label,
                done: here as u64,
                of: all as u64,
                cancel: false,
            },
        ));
    }
    let mut asks = Vec::new();
    let mut rooms = Vec::new();
    let mut files = Vec::new();
    for job in app.jobs.iter().filter(|job| job.window == number) {
        match &job.work {
            // Its question stands in front.
            Work::Upload(_) if window.asks_names_for(job.id) => {}
            Work::Upload(upload) if upload.no_room.is_some() && !job.stop => {
                rooms.push((job.id, upload))
            }
            Work::Save(save) if job.waits == Waits::Person => asks.push((job.id, save)),
            Work::Upload(upload) if upload.files.len() > 1 => {
                files.push(job.id);
                lines.extend(progress(job).map(|line| (format!("work-{}", job.id), line)));
            }
            _ => lines.extend(progress(job).map(|line| (format!("work-{}", job.id), line))),
        }
    }
    if lines.is_empty() && asks.is_empty() && rooms.is_empty() {
        return;
    }
    let ends = |work: &Work| work.changes_files() || matches!(work, Work::Pack(_) | Work::Save(_));
    let mut here = app.jobs.iter().filter(|job| job.window == number);
    let ends = here.any(|job| ends(&job.work));
    let more = lines.len().saturating_sub(WORKS_SHOWN) + asks.len().saturating_sub(WORKS_SHOWN);
    page.section("works", "Under way", |page| {
        for (id, upload) in rooms {
            waits_for_room(page, id, upload);
        }
        for (id, line) in lines.into_iter().take(WORKS_SHOWN) {
            page.progress(&id, "", 0, 0)
                .with(|progress| *progress = line);
        }
        for id in files.into_iter().take(WORKS_SHOWN) {
            page.button(&format!("files-{id}"), "Show the files")
                .quiet();
        }
        for (id, save) in asks.into_iter().take(WORKS_SHOWN) {
            page.row(&format!("ask-{id}"), |page| {
                let ready = vec![name(save.name()), plain(" is ready.")];
                page.rich(&format!("ask-{id}-name"), TextRole::Paragraph, ready);
                let label = if save.to_device {
                    "Save to this device"
                } else {
                    "Choose a place in Library"
                };
                page.button(&format!("save-{id}"), label)
                    .icon("save")
                    .primary();
                page.button(&format!("stop-{id}"), "Do not save")
                    .icon("close")
                    .quiet();
            });
        }
        if more > 0 {
            page.caption("works-more", &format!("And {more} more."));
        }
        if ends {
            page.caption("works-stay", "Keep Library open until this is done.");
        }
    });
}

/// The disk is full. The file waits with Home until the person has made room,
/// and nobody chooses it a second time.
fn waits_for_room(page: &mut Screen, id: u32, upload: &Upload) {
    let (new, _) = &upload.plan[upload.at];
    page.group(&format!("full-{id}"), Arrangement::Column, "", |page| {
        let words = vec![
            name(new),
            plain(" is not saved yet. There is not enough free space on the computer of this Home. Open Storage in System to make room, then choose Save again."),
            plain(upload.whereabouts()),
        ];
        page.rich(&format!("full-{id}-text"), TextRole::Paragraph, words);
        page.row(&format!("full-{id}-buttons"), |page| {
            page.button(&format!("room-{id}"), "Save again")
                .icon("save")
                .primary();
            if upload.at + 1 < upload.files.len() {
                page.button(&format!("skip-{id}"), "Go on without it").quiet();
            }
            page.button(&format!("stop-{id}"), "Stop")
                .icon("close")
                .quiet();
        });
    });
}

fn progress(job: &Job) -> Option<Progress> {
    let (moved, of) = job
        .moved
        .map_or((0, 0), |(done, of)| (done, of.unwrap_or(0)));
    let (label, done, of) = match &job.work {
        Work::Batch(batch) if batch.asked == 1 && batch.items.len() > 1 => {
            (batch.line(), batch.at as u64, batch.items.len() as u64)
        }
        Work::Batch(batch) => (batch.line(), moved, of),
        Work::Upload(upload) => {
            let (done, all) = upload.bytes();
            (upload.line(), (done + moved).min(all), all)
        }
        Work::Preview(preview) => (format!("Opening {}", quoted(&preview.object.name)), 0, 0),
        Work::Pack(pack) => (
            format!("Packing {}", count(pack.items.len(), "item")),
            moved,
            of,
        ),
        Work::Save(save) => {
            let size = save.file.as_ref().map_or(0, |file| file.size);
            let doing = if save.to_device {
                "Downloading"
            } else {
                "Keeping"
            };
            (format!("{doing} {}", quoted(save.name())), save.at, size)
        }
        _ => return None,
    };
    let label = match (job.stop, job.waits) {
        (true, _) => format!("{label}. Stopping"),
        (_, Waits::Rest) => format!("{label}. Home is busy, this goes on in a moment"),
        _ => label,
    };
    Some(Progress {
        label: cut(&label, 200),
        done,
        of,
        cancel: !job.stop,
    })
}

// -- lists ---------------------------------------------------------------------

fn shown_places<'a>(app: &'a App, window: &'a Window) -> impl Iterator<Item = &'a Place> {
    app.places
        .iter()
        .filter(|place| !place.hidden(&window.here))
}

fn places_list(page: &mut Screen, app: &App, window: &Window) {
    let here = place_of(&app.places, &window.here).map(|place| row_key(fingerprint(&place.id)));
    // Another number when other places show, too.
    let hidden = app.places.iter().any(|place| place.hidden(&window.here));
    let version = app.places_version * 2 + u64::from(hidden);
    let mut list = page.list(
        "places",
        "Places",
        version,
        shown_places(app, window).count(),
    );
    list = list
        .choose_one(here.as_deref())
        .opens()
        .drags()
        .accepts_rows();
    list = list.empty("Home shows your folders here.");
    if app.may_change() {
        list = list.accepts_files();
    }
    if !app.places.is_empty() {
        list.menu("place-menu");
    }
}

fn files_list(page: &mut Screen, app: &App, window: &Window) {
    let look = if window.as_tiles() {
        RowsLook::Tiles
    } else {
        RowsLook::Table
    };
    let label = match window.photos() {
        true => "Photos, the newest first".to_string(),
        false => cut(&format!("Items in {}", window.title), 200),
    };
    let version = window.folder.version;
    let chosen: Vec<_> = window.named().map(row_key).collect();
    let mut list = page.rows("files", look, &label, version, window.folder.len());
    for (sort, key, label) in SortBy::ALL {
        list = list.column_row(Column {
            key: key.into(),
            label: label.into(),
            width: match sort {
                SortBy::Name => ColumnWidth::Wide,
                SortBy::Modified => ColumnWidth::Medium,
                SortBy::Size | SortBy::Type => ColumnWidth::Narrow,
            },
            sorts: true,
            at_end: sort == SortBy::Size,
            on_phone: sort == SortBy::Size,
        });
    }
    let (sort, down) = match window.photos() {
        true => (SortBy::Modified, true),
        false => (window.view.sort, window.view.down),
    };
    list = list
        .sorted(sort.key(), down)
        .choose_many(&chosen)
        .opens()
        .menu("item-menu");
    list = list.show(
        window
            .show
            .filter(|(of, _)| *of == version)
            .map(|(_, row)| row),
    );
    list = list.empty(empty(app, window));
    if app.may_change() && !is_trash(&window.here) {
        list.drags().accepts_rows().accepts_files();
    }
}

const EMPTY_SPACE: &str =
    "This Space is empty. Everybody on this Home sees what is in a Space. It is not encrypted.";

fn empty(app: &App, window: &Window) -> &'static str {
    match window {
        _ if window.trouble.is_some() => "Nothing to show.",
        _ if window.loading.is_some() || window.title.is_empty() => "Loading…",
        _ if window.photos() && window.looking => "Home looks for your photos…",
        _ if !window.view.search.trim().is_empty() => {
            if window.found.looks || window.found.reads {
                "Library looks in all places, by name and in your text files…"
            } else if window.found.failed {
                "No matching items here. Library could not look in the other places."
            } else if window.folder.len() == 0
                && window.found.words == window.view.search.trim()
                && !window.found.objects.is_empty()
            {
                "Nothing to show."
            } else {
                "No matching items. Try another search."
            }
        }
        _ if is_trash(&window.here) => "Trash is empty.",
        _ if window.photos() => {
            "No photos yet. Bring in photos from this device. They stand here by time."
        }
        _ if in_spaces(&window.here) && app.takes_files(window) => {
            "This Space is empty. Everybody on this Home sees what is in a Space. It is not encrypted. Press Add, or drag files here."
        }
        _ if app.takes_files(window) => {
            "Bring in your photos and files: drag them here, or press Add. They stay in your Home."
        }
        _ if in_spaces(&window.here) => EMPTY_SPACE,
        _ => "This folder is empty.",
    }
}

/// The rows of a list that Home asks for.
pub fn rows(app: &App, number: u32, list: &str, first: u32, many: u32) -> Vec<Row> {
    let Some(window) = app.windows.get(&number) else {
        return Vec::new();
    };
    let (first, many) = (first as usize, many as usize);
    match list {
        "places" => shown_places(app, window)
            .skip(first)
            .take(many)
            .map(place_row)
            .collect(),
        "files" => {
            let unnamed = window.unnamed();
            let part = window.folder.part(first, many);
            part.map(|(row, object)| {
                let mut line = file_row(app, window, row, object);
                if unnamed.contains(&row) {
                    let label = "Selected".into();
                    let tone = Tone::Accent;
                    line.badges.insert(0, Badge { label, tone });
                }
                line
            })
            .collect()
        }
        "lines" => {
            let lines = line_rows(app, window).into_iter().enumerate();
            let part = lines.skip(first).take(many);
            part.map(|(at, (name, text))| Row {
                key: format!("line-{at}"),
                cells: vec![
                    vec![plain(cut(&shown(&name), 1_000))],
                    vec![plain(cut(&text, 1_000))],
                    Vec::new(),
                ],
                enabled: true,
                ..Row::default()
            })
            .collect()
        }
        _ => Vec::new(),
    }
}

fn place_row(place: &Place) -> Row {
    let full = place.kind == PlaceKind::Trash && place.empty == Some(false);
    Row {
        key: row_key(fingerprint(&place.id)),
        cells: vec![
            vec![plain(shown(&place.name))],
            Vec::new(),
            if full {
                vec![plain("not empty")]
            } else {
                Vec::new()
            },
        ],
        icon: Some(place.icon().into()),
        enabled: true,
        ..Row::default()
    }
}

fn file_row(app: &App, window: &Window, row: u64, object: &Object) -> Row {
    let size = match object.kind {
        Kind::File => vec![plain(names::size(object.size))],
        _ => Vec::new(),
    };
    let type_name = vec![plain(object.kind_word())];
    let first = vec![plain(shown(&object.name))];
    let cells = match window.as_tiles() {
        true if window.photos() => {
            vec![
                first,
                vec![plain(names::day(object.modified_ms))],
                Vec::new(),
            ]
        }
        true => vec![
            first,
            if object.kind == Kind::File {
                size
            } else {
                type_name
            },
            Vec::new(),
        ],
        // The exact time stands under Properties.
        false => vec![
            first,
            moment(object.modified_ms, MomentLook::Ago),
            size,
            type_name,
        ],
    };
    let picture = object
        .more()
        .picture
        .clone()
        .filter(|_| !object.blocked())
        .map(Picture::Home);
    Row {
        key: row_key(row),
        cells,
        picture_alt: if picture.is_some() {
            cut(&shown(&object.name), MAX_NOTE)
        } else {
            String::new()
        },
        picture,
        icon: Some(object.icon().into()),
        badges: badges(app, window, object),
        enabled: true,
        ..Row::default()
    }
}

fn badges(app: &App, window: &Window, object: &Object) -> Vec<Badge> {
    let badge = |label: &str, tone| Badge {
        label: label.into(),
        tone,
    };
    let public =
        place_of(&app.places, &object.id).is_some_and(|place| place.kind == PlaceKind::Public);
    let sharing = match object.sharing {
        Sharing::Shared => Some(badge("Shared", Tone::Good)),
        Sharing::Broken => Some(badge(broken_share(object), Tone::Warning)),
        Sharing::Protected | Sharing::Document => Some(badge("Published", Tone::Good)),
        Sharing::No if public => Some(badge("Public folder", Tone::Neutral)),
        Sharing::No | Sharing::Unknown => None,
    };
    let unfinished = object.more().unfinished;
    let unfinished = unfinished.then(|| badge("Maybe not whole", Tone::Warning));
    let blocked = object.blocked().then(|| badge("Blocked", Tone::Bad));
    let people = match &object.more().people[..] {
        [] => None,
        [one] => Some(badge(&cut(&shown(one), 100), Tone::Neutral)),
        [one, others @ ..] => {
            let label = format!("{} and {} more", cut(&shown(one), 100), others.len());
            Some(badge(&label, Tone::Neutral))
        }
    };
    // A row has at most four, and one of them says that it is chosen.
    let place = match window.folder.is_guest(&object.id) {
        true => Some(format!("in {}", app.place_name(names::parent(&object.id)))),
        false => in_trash(&object.id).then(|| "Trash".to_string()),
    };
    let place = place.map(|place| badge(&cut(&place, 200), Tone::Neutral));
    let all = place
        .into_iter()
        .chain(blocked)
        .chain(unfinished)
        .chain(sharing)
        .chain(people);
    all.take(3).collect()
}

fn broken_share(object: &Object) -> &'static str {
    if object.more().people.is_empty() {
        "Not shared right now"
    } else {
        "Sharing with contacts needs repair"
    }
}

// -- menus ---------------------------------------------------------------------

fn menus(page: &mut Screen, app: &App, window: &Window, chosen: &[Object], way: &[Step]) {
    let mut menu = |id: &str, label: &str, items: Vec<MenuItem>| {
        page.menu(id, label).with(|menu| menu.items = items);
    };
    let (items, with) = item_menu(app, window, chosen);
    menu("item-menu", "Actions for the selected items", items);
    if !with.is_empty() {
        menu("with-menu", "Open with", with);
    }
    if !app.places.is_empty() {
        let mut items = vec![
            item("p-open", "Open", "open"),
            item("p-window", "Open in new window", "plus"),
        ];
        let full = |place: &Place| place.kind == PlaceKind::Trash && place.empty == Some(false);
        if app.may_change() && app.places.iter().any(full) {
            items.push(MenuItem {
                danger: true,
                ..item("p-empty", "Empty Trash", "trash")
            });
        }
        menu("place-menu", "Actions for the place", items);
    }
    if app.takes_files(window) && !window.photos() {
        let mut items = vec![item("n-folder", "Folder", "folder")];
        if !app.lacks.contains("make-file") {
            items.push(item("n-text", "Text document", "document"));
        }
        menu("new-menu", "New", items);
    }
    let between = way.iter().filter(|(.., hidden)| *hidden);
    let mut between: Vec<_> = between
        .map(|(at, label, _)| item(format!("go-{at}"), label, "folder"))
        .collect();
    if !between.is_empty() {
        // A menu has 64 items. The nearest ones count.
        menu(
            "way-menu",
            "Folders between",
            between.split_off(between.len().saturating_sub(64)),
        );
    }
    let checked = |id: &str, label: &str, on: bool| MenuItem {
        checked: Some(on),
        ..item(id, label, "")
    };
    let below = |id: &str, label: &str, icon: &str, menu: &str| MenuItem {
        menu: Some(menu.into()),
        ..item(id, label, icon)
    };
    // Photos have their own order and look.
    let mut more = match window.photos() {
        true => Vec::new(),
        false => vec![
            below("m-sort", "Sort by", "sort", "sort-menu"),
            below("m-view", "View", "grid", "view-menu"),
        ],
    };
    more.push(item("m-refresh", "Refresh", "refresh"));
    more.push(checked("m-hidden", "Show hidden", window.view.hidden));
    if app.can_paste(&window.here) {
        more.push(item("m-paste", "Paste", "paste"));
    }
    if window.folder.len() > 0 {
        more.push(item(
            "m-all",
            &format!("Select all {}", window.folder.len()),
            "check",
        ));
    }
    if !window.photos() {
        if window.here.starts_with("localhost://")
            && check_words(&window.here, MAX_ELEMENT_TEXT, "folder address").is_ok()
        {
            // It is there from the first moment. A menu that gets one more item when the folder
            // is here is another menu, and a press on one of the others would be lost.
            more.push(MenuItem {
                copies: Some(window.here.clone()),
                enabled: window.listed,
                ..item("m-address", "Copy folder address", "copy")
            });
        }
        more.push(item("m-properties", "Properties", "info"));
    } else if window.months.len() > 1 && window.view.search.trim().is_empty() {
        more.push(below("m-month", "Go to a month", "calendar", "month-menu"));
        let months = window.months.iter().enumerate().take(64);
        let months = months.map(|(at, (name, _))| item(format!("month-{at}"), name, "calendar"));
        menu("month-menu", "Go to a month", months.collect());
    }
    menu("more-menu", "More", more);
    if window.photos() {
        return;
    }
    let sorts = SortBy::ALL.iter();
    let mut sorts: Vec<_> = sorts
        .map(|(sort, key, label)| checked(&format!("s-{key}"), label, window.view.sort == *sort))
        .collect();
    sorts.push(checked("s-up", "Ascending", !window.view.down));
    sorts.push(checked("s-down", "Descending", window.view.down));
    menu("sort-menu", "Sort by", sorts);
    menu(
        "view-menu",
        "View",
        vec![
            checked("v-icons", "Icons", window.tiles),
            checked("v-details", "Details", !window.tiles),
        ],
    );
}

/// What goes for these objects. Without any, Home opens the menu for a row that
/// is not chosen yet: then everything stands there that goes for something in
/// this folder, and Library says so when it does not go for that row.
pub fn item_menu(app: &App, window: &Window, objects: &[Object]) -> (Vec<MenuItem>, Vec<MenuItem>) {
    let any = objects.is_empty();
    let one = match objects {
        [one] => Some(one),
        _ => None,
    };
    let all: &[Object] = if any { window.folder.all() } else { objects };
    let change = app.may_change();
    let some = |test: &dyn Fn(&Object) -> bool| all.iter().any(test);
    let may = |what: Can, operation: &str| {
        change && !app.lacks.contains(operation) && some(&|it| it.may(what))
    };
    let single = any || one.is_some();
    let mut items = Vec::new();
    let mut with = Vec::new();
    if one.is_some_and(|object| object.blocked()) {
        return (vec![item("i-properties", "Properties", "info")], with);
    }
    if single && some(&|it| it.kind != Kind::Link) {
        items.push(item("i-open", "Open", "open"));
    }
    let trash = is_trash(&window.here);
    if single && !trash && some(&Object::is_folder) {
        items.push(item("i-window", "Open in new window", "plus"));
    }
    if let Some(object) = one.filter(|object| !object.more().viewers.is_empty()) {
        for (at, viewer) in object.more().viewers.iter().take(64).enumerate() {
            with.push(item(format!("w-{at}"), &shown(&viewer.name), "open"));
        }
        items.push(MenuItem {
            menu: Some("with-menu".into()),
            ..item("i-with", "Open with", "open")
        });
    }
    let loads = |test: &dyn Fn(&Object) -> bool| some(&|it| it.may(Can::DOWNLOAD) && test(it));
    if single && loads(&|it| it.kind == Kind::File) {
        items.push(item("i-download", "Download", "download"));
    }
    let packs = |it: &Object| !in_spaces(&it.id);
    let beside = |it: &Object| {
        all.first()
            .is_some_and(|first| names::parent(&it.id) == names::parent(&first.id))
    };
    // Several come as one file only when each of them can, from one folder.
    let all_load = any
        || all
            .iter()
            .all(|it| it.may(Can::DOWNLOAD) && packs(it) && beside(it));
    if one.is_none_or(Object::is_folder) && loads(&packs) && all_load {
        items.push(item("i-zip", "Download as ZIP", "download"));
        if !app.lacks.contains("pack") {
            items.push(item("i-tar", "Download as TAR.GZ", "download"));
        }
    }
    let all_pack = any || all.iter().all(|it| it.may(Can::COMPRESS) && beside(it));
    if may(Can::COMPRESS, "compress") && all_pack {
        items.push(item("i-compress", "Compress to ZIP", "archive"));
    }
    if single && may(Can::EXTRACT, "extract") {
        items.push(item("i-extract", "Extract here", "archive"));
    }
    let foreign = |it: &Object| {
        it.kind == Kind::File && names::is_archive(&it.name) && !names::extracts(&it.name)
    };
    if one.is_some_and(foreign) && !trash {
        items.push(item("i-archive", "Archive support", "archive"));
    }
    if one.is_some_and(|it| it.sharing == Sharing::Protected) {
        if !app.lacks.contains("status") {
            items.push(item("i-status", "Status", "info"));
        }
        if may(Can::REPAIR, "repair") {
            items.push(item("i-repair", "Repair", "refresh"));
        }
    }
    if single
        && change
        && !app.lacks.contains("repair")
        && some(&|it| it.sharing == Sharing::Broken && it.may(Can::REPAIR))
    {
        items.push(item("i-repair", "Share again", "share"));
    }
    if one.is_some_and(|it| it.more().link.is_some()) {
        items.push(item("i-link", "Copy link", "link"));
    }
    let whole = |it: &Object| {
        it.kind == Kind::File && !it.blocked() && !in_trash(&it.id) && !in_spaces(&it.id)
    };
    let to_one = |it: &Object| whole(it) && it.sharing != Sharing::Protected;
    if single && change && !app.lacks.contains("share-with") && some(&to_one) {
        items.push(item("i-one", "Share with one person", "person"));
    }
    if change && !app.lacks.contains("publish") && some(&Object::shares) {
        items.push(item("i-share", "Share with contacts", "share"));
    }
    if may(Can::UNPUBLISH, "unpublish") {
        let gives_back = all.iter().filter(|it| it.may(Can::UNPUBLISH));
        let label = match only_documents(gives_back) {
            true => "Unpublish",
            false => "Stop sharing",
        };
        items.push(item("i-unshare", label, "close"));
    }
    if one.is_some_and(|it| it.may(Can::PROTECT)) && change {
        items.push(item("i-protect", "Protect and list…", "shield"));
    }
    if may(Can::MOVE, "move") {
        items.push(item("i-cut", "Cut", "cut"));
    }
    if may(Can::COPY, "copy") {
        items.push(item("i-copy", "Copy", "copy"));
    }
    if one.is_some_and(|it| it.is_folder() && app.can_paste(&it.id)) {
        items.push(item("i-paste", "Paste into folder", "paste"));
    }
    if single && may(Can::RENAME, "rename") {
        items.push(item("i-rename", "Rename", "edit"));
    }
    if may(Can::RESTORE, "restore") {
        items.push(item("i-restore", "Restore", "restore"));
    }
    if may(Can::TRASH, "trash") {
        items.push(MenuItem {
            danger: true,
            ..item("i-trash", "Delete", "trash")
        });
    }
    if may(Can::DELETE, "delete") {
        items.push(MenuItem {
            danger: true,
            ..item("i-delete", "Delete permanently", "trash")
        });
    }
    if single {
        items.push(item("i-properties", "Properties", "info"));
    }
    if items.is_empty() {
        items.push(MenuItem {
            enabled: false,
            ..item("i-none", "Nothing goes for these items together", "")
        });
    }
    (items, with)
}

// -- dialogs -------------------------------------------------------------------

fn dialog_screen(page: &mut Screen, app: &App, window: &Window, dialog: &Dialog) {
    match dialog {
        Dialog::Name {
            what,
            value,
            problem,
            busy,
        } => {
            let (title, send, hint) = match what {
                Naming::Folder(_) => (
                    "New folder".to_string(),
                    "Make folder",
                    "The name of the new folder",
                ),
                Naming::Text(_) => (
                    "New text document".to_string(),
                    "Make document",
                    "The name of the new document",
                ),
                Naming::Rename(item) => (
                    format!("Rename {}", quoted(&item.name)),
                    "Rename",
                    "The new name",
                ),
            };
            let folder = match what {
                Naming::Folder(folder) | Naming::Text(folder) => folder.as_str(),
                Naming::Rename(item) => names::parent(&item.id),
            };
            let place = format!("In {}", app.place_name(folder));
            page.dialog("dialog", &title, |page| {
                let id = format!("d-where-{}", window.asked);
                page.caption(&id, &cut(&place, MAX_NOTE));
                if matches!(what, Naming::Text(_)) {
                    page.text(
                        "d-blank",
                        "This makes an empty file. To write a document, close this box. Write and save a .txt file on your device. Then choose Add and From this device.",
                    );
                }
                let form = page.form("d-form", &title, send, |page| {
                    let field = page
                        .field("d-name", "Name")
                        .value(&value.replace('\n', " "))
                        .hint(hint);
                    field
                        .max_bytes(1_024)
                        .required()
                        .enabled(busy.is_none())
                        .problem(&cut(problem, MAX_NOTE));
                });
                form.enabled(busy.is_none());
            });
        }
        Dialog::SameName {
            names,
            replace,
            why,
            ..
        } => same_name_screen(page, names, *replace, why),
        Dialog::Download { object, why } => {
            page.dialog("dialog", &title(&object.name), |page| {
                let place = format!("In {}", app.place_name(names::parent(&object.id)));
                let id = format!("d-where-{}", window.asked);
                page.caption(&id, &cut(&place, MAX_NOTE));
                page.text("d-text", why);
                page.button("d-download", "Download")
                    .icon("download")
                    .primary();
            });
        }
        Dialog::Protect(object) => {
            page.dialog("dialog", &format!("Protect and list {}", quoted(&object.name)), |page| {
                page.text(
                    "d-text",
                    "Creator protects this file and lists it for sale. You set the channel, the price and the copies there.",
                );
                page.text(
                    &format!("d-keep-kit-{}", window.asked),
                    "Save your Recovery Kit to back up your identity, your keys and what you made as a creator. Keep copies of your files somewhere else too.",
                );
                page.button("d-creator", "Open Creator").icon("shield").primary();
            });
        }
        Dialog::Files(job) => {
            let upload = app.jobs.iter().find_map(|other| match &other.work {
                Work::Upload(upload) if other.id == *job => Some(upload),
                _ => None,
            });
            let lines = upload.map_or(Vec::new(), |upload| upload.each(false));
            lines_screen(page, "Files on their way", &lines);
        }
        Dialog::Lines { title, lines } => lines_screen(page, title, lines),
        Dialog::Properties { object, details } => {
            page.dialog("dialog", &title(&object.name), |page| {
                for (at, (label, value)) in
                    properties(app, object, *details).into_iter().enumerate()
                {
                    line(page, at, &label, value);
                }
                page.row("d-buttons", |page| {
                    let label = if *details { "Hide details" } else { "Details" };
                    page.button("d-details", label).icon("info").quiet();
                    page.button("d-address", "Copy address")
                        .icon("copy")
                        .quiet()
                        .copies(&object.id);
                    if let Some(link) = &object.more().link {
                        page.button("d-link", "Copy link")
                            .icon("link")
                            .quiet()
                            .copies(link);
                    }
                    if let Some(content) = &object.more().content_id {
                        page.button("d-content", "Copy content ID")
                            .icon("copy")
                            .quiet()
                            .copies(content);
                    }
                });
            })
            .cancel("Close");
        }
        Dialog::Preview { object, shows } => {
            page.dialog("dialog", &title(&object.name), |page| {
                match shows {
                    Shows::Picture(grant) => {
                        let alt = cut(&shown(&object.name), MAX_NOTE);
                        page.image("d-picture", Picture::File(grant.clone()), &alt)
                            .size(Size::Large);
                    }
                    Shows::Photo => {
                        let alt = cut(&shown(&object.name), MAX_NOTE);
                        let large = Picture::Home(object.large_picture());
                        page.image("d-picture", large, &alt).size(Size::Large);
                    }
                    Shows::Text { whole } => {
                        let label = cut(&format!("The text of {}", shown(&object.name)), 200);
                        page.editor("d-text", &label).read_only(true).fixed_width();
                        page.status("d-loading", if *whole { "" } else { "Loading the text…" });
                    }
                }
                let photo = *shows == Shows::Photo;
                let first = match photo {
                    true => names::day(object.modified_ms),
                    false => cut(&shown(object.type_name()), 200),
                };
                let about = format!("{first} · {}", names::size(object.size));
                page.caption("d-about", &about);
                page.row("d-buttons", |page| {
                    if photo {
                        let beside = |later| window.beside(&object.id, later).is_some();
                        page.button("d-before", "Newer")
                            .icon("back")
                            .quiet()
                            .enabled(beside(false));
                        page.button("d-after", "Older")
                            .icon("forward")
                            .quiet()
                            .enabled(beside(true));
                        let turns = object.more().turns && !app.lacks.contains("turn-photo");
                        if app.may_change() && turns {
                            page.button("d-turn", "Turn right").icon("refresh").quiet();
                        }
                        if app.may_change() && object.may(Can::TRASH) {
                            page.button("d-trash", "Move to Trash")
                                .icon("trash")
                                .quiet();
                        }
                    }
                    page.button("d-properties", "Properties")
                        .icon("info")
                        .quiet();
                    if object.may(Can::DOWNLOAD) {
                        page.button("d-download", "Download").icon("download");
                    }
                });
            })
            .cancel("Close");
        }
        Dialog::Status { name, lines } => {
            page.dialog("dialog", &title(name), |page| {
                if lines.is_empty() {
                    page.text("d-text", "Home has nothing to tell about it.");
                }
                for (at, told) in lines.iter().enumerate() {
                    let value = match told.at_ms {
                        0 => vec![plain(cut(&shown(&told.value), MAX_NOTE))],
                        at_ms => when(at_ms),
                    };
                    line(page, at, &told.label, value);
                }
            })
            .cancel("Close");
        }
        Dialog::Shared { name, size, link } => {
            page.dialog("dialog", &title(name), |page| {
                if let Some(size) = size {
                    line(page, 0, "Size", vec![plain(names::size(*size))]);
                }
                line(page, 1, "Address", vec![plain(cut(link, MAX_NOTE))]);
                page.text(
                    "d-text",
                    "Somebody shared this file with you. It is in your Home.",
                );
                page.row("d-buttons", |page| {
                    page.button("d-download", "Download")
                        .icon("download")
                        .primary();
                    if app.may_change() {
                        page.button("d-keep", "Keep in Library").icon("save");
                    }
                    page.button("d-link", "Copy link")
                        .icon("link")
                        .quiet()
                        .copies(link);
                });
            })
            .cancel("Close");
        }
    }
}

/// Each file with what became of it. The list may be long, so Home asks for its
/// rows as for those of a folder.
fn lines_screen(page: &mut Screen, title: &str, lines: &[(String, String)]) {
    page.dialog("dialog", title, |page| {
        let words = lines.iter().map(|(name, text)| format!("{name}\n{text}\n"));
        let version = fingerprint(&words.collect::<String>());
        page.list("lines", title, version, lines.len());
    })
    .cancel("Close");
}

/// The rows of [`lines_screen`].
fn line_rows(app: &App, window: &Window) -> Vec<(String, String)> {
    match &window.dialog {
        Some(Dialog::Lines { lines, .. }) => lines.clone(),
        Some(Dialog::Files(job)) => {
            let mut jobs = app.jobs.iter();
            let upload = jobs.find_map(|other| match &other.work {
                Work::Upload(upload) if other.id == *job => Some(upload.each(false)),
                _ => None,
            });
            upload.unwrap_or_default()
        }
        _ => Vec::new(),
    }
}

/// New files would take names that are there: replace the old ones, keep both,
/// or neither.
fn same_name_screen(page: &mut Screen, names: &[String], replace: bool, why: &str) {
    let one = names.len() == 1;
    let title = match one {
        true => format!("{} is there already", quoted(&names[0])),
        false => format!("{} of these names are there already", names.len()),
    };
    page.dialog("dialog", &title, |page| {
        if !one {
            let mut spans = Vec::new();
            for (at, one) in names.iter().take(5).enumerate() {
                spans.push(plain(if at == 0 { "" } else { ", " }));
                spans.push(name(one));
            }
            if names.len() > 5 {
                spans.push(plain(format!(" and {} more", names.len() - 5)));
            }
            page.rich("d-names", TextRole::Paragraph, spans);
        }
        let s = if one { "" } else { "s" };
        let old = if replace {
            format!("Replace moves the old file{s} to Trash. ")
        } else if why.is_empty() {
            String::new()
        } else {
            format!("{why} ")
        };
        page.text(
            "d-text",
            &format!("{old}Keep both gives the new file{s} another name."),
        );
        page.row("d-buttons", |page| {
            page.button("d-both", "Keep both").primary();
            if replace {
                page.button("d-replace", "Replace");
            }
        });
    });
}

fn title(name: &str) -> String {
    cut(&shown(name), 200)
}

fn line(page: &mut Screen, at: usize, label: &str, value: Vec<Span>) {
    let id = format!("d-line-{at}");
    page.group(&id, Arrangement::Row, "", |page| {
        page.caption(&format!("{id}-label"), &cut(&shown(label), 200));
        page.rich(&format!("{id}-value"), TextRole::Paragraph, value);
    });
}

/// What a person can read or act on. A line that says nothing is left out.
fn properties(app: &App, object: &Object, details: bool) -> Vec<(String, Vec<Span>)> {
    let mut lines = Vec::new();
    let mut say = |label: &str, value: Vec<Span>| {
        if !value.is_empty() {
            lines.push((label.to_string(), value));
        }
    };
    let words = |text: &str| vec![plain(cut(text, MAX_NOTE))];
    let place = steps(&app.places, &object.id);
    let file = object.kind == Kind::File;
    let trashed = crate::object::in_trash(&object.id);
    say("Name", vec![name(&object.name)]);
    if place.len() > 1 {
        say(
            "Location",
            words(&path(&app.places, names::parent(&object.id))),
        );
    }
    say("Type", words(&shown(object.type_name())));
    if file {
        let viewers: Vec<_> = object
            .more()
            .viewers
            .iter()
            .map(|viewer| shown(&viewer.name))
            .collect();
        say(
            "Opens with",
            words(
                if viewers.is_empty() {
                    "No installed app".into()
                } else {
                    viewers.join(", ")
                }
                .as_str(),
            ),
        );
        say("Size", words(&names::size(object.size)));
    }
    say("Modified", when(object.modified_ms));
    say("Created", when(object.created_ms));
    if file && !trashed && !object.blocked() && !in_spaces(&object.id) {
        let public =
            place_of(&app.places, &object.id).is_some_and(|place| place.kind == PlaceKind::Public);
        let people: Vec<_> = object.more().people.iter().map(|it| shown(it)).collect();
        let sharing = match object.sharing {
            Sharing::Protected | Sharing::Document if object.may(Can::UNPUBLISH) => {
                "Published. To end that, choose Unpublish in its menu.".to_string()
            }
            Sharing::Protected | Sharing::Document => "Published".into(),
            Sharing::Broken => broken_share(object).into(),
            Sharing::Shared => "Shared with your contacts".into(),
            Sharing::Unknown => {
                "Library could not check whether it is published. Try again later.".into()
            }
            Sharing::No if people.is_empty() && public => {
                "Private. Items here stay private.".into()
            }
            Sharing::No if people.is_empty() => "Private".into(),
            Sharing::No => format!("Shared with {}", people.join(", ")),
        };
        say("Sharing", words(&sharing));
        if object.sharing != Sharing::No && !people.is_empty() {
            say("Shared with", words(&people.join(", ")));
        }
    }
    if in_spaces(&object.id) {
        let seen = "Everybody on this Home. What is in a Space is not encrypted.";
        say("Seen by", words(seen));
    }
    if in_spaces(&object.id) && object.can.reads_only() {
        say("Access", words("Read-only"));
    }
    if file && names::is_archive(&object.name) {
        let ending = object
            .name
            .rsplit('.')
            .next()
            .unwrap_or_default()
            .to_lowercase();
        let text = match names::extracts(&object.name) {
            true => "Can be extracted".to_string(),
            false => format!("Library cannot extract {} archives yet", shown(&ending)),
        };
        say("Archive", words(&text));
    }
    if let Some(from) = &object.more().was_in {
        say("Original location", words(&app.place_name(from)));
    }
    if let Some(blocked) = &object.more().blocked {
        say("Problem", words(&shown(blocked)));
    }
    if let Some(source) = &object.more().source {
        say("Source", words(&shown(source)));
    }
    if details {
        say("Address", words(&shown(&object.id)));
        if let Some(content) = &object.more().content_id {
            say("Content ID", words(&shown(content)));
        }
    }
    lines
}
