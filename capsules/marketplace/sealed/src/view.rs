//! The screens. Each one is a list of elements that Home draws; nothing here
//! changes anything.

use elastos_capsule_os::v3::words::*;
use elastos_capsule_os::v3::Screen;

use crate::copies::{self, Copy, State as CopyState, ANYBODY};
use crate::market::{shared_key, Market, Order, Outside, Place, Right, Sheet, Tab};
use crate::media::{self, Access, Channel, Group as Shelf, Item, Listing, Opens, Terms, KEYS_AWAY};
use crate::pass::{self, Pass};
use crate::store::{
    App, Kind, Maker, Model, Need, Offer, OfferState, Phase, Service, Shared, Webspace,
};
use crate::watch::Standing;
use crate::words::{self, bytes, bytes_of, count, cut, outside, percent, price, short_address};

fn label(text: &str) -> String {
    cut(&outside(text), MAX_LABEL)
}

fn note(text: &str) -> String {
    cut(&outside(text), MAX_NOTE)
}

fn span(text: impl Into<String>) -> Span {
    Span::plain(text)
}

fn quiet(text: impl Into<String>) -> Span {
    Span {
        style: Style::QUIET,
        ..Span::plain(text)
    }
}

fn strong(text: impl Into<String>) -> Span {
    Span {
        style: Style::STRONG,
        ..Span::plain(text)
    }
}

fn badge(text: &str, tone: Tone) -> Badge {
    Badge {
        label: label(text),
        tone,
    }
}

/// The few ways in which this app says something. Words from outside go
/// through [`outside`] on every one of them.
pub(crate) trait Say {
    fn head(&mut self, id: impl AsRef<str>, level: u8, text: &str);
    fn say(&mut self, id: impl AsRef<str>, text: &str);
    fn small(&mut self, id: impl AsRef<str>, text: &str);
    fn tells(&mut self, id: &str, text: &str, tone: Tone);
    fn press(
        &mut self,
        id: impl AsRef<str>,
        name: &str,
        icon: Option<&str>,
        look: Look,
        enabled: bool,
    );
    fn bullets(&mut self, id: &str, name: &str, lines: &[String]);
    fn part(&mut self, id: &str, title: &str, lines: &[String]);
    fn shown(&mut self, market: &Market, id: &'static str, name: &str, look: RowsLook, empty: &str);
    fn sheet(&mut self, title: &str, confirm: &str, enabled: bool, fill: impl FnOnce(&mut Self));
}

impl Say for Screen {
    fn head(&mut self, id: impl AsRef<str>, level: u8, text: &str) {
        self.heading(id.as_ref(), level, &outside(text));
    }

    fn say(&mut self, id: impl AsRef<str>, text: &str) {
        self.text(id.as_ref(), &outside(text));
    }

    fn small(&mut self, id: impl AsRef<str>, text: &str) {
        self.caption(id.as_ref(), &outside(text));
    }

    fn tells(&mut self, id: &str, text: &str, tone: Tone) {
        self.status(id, &note(text)).tone(tone);
    }

    fn press(
        &mut self,
        id: impl AsRef<str>,
        name: &str,
        icon: Option<&str>,
        look: Look,
        enabled: bool,
    ) {
        self.button(id.as_ref(), &label(name))
            .with(|button: &mut Button| {
                button.icon = icon.map(str::to_owned);
                button.look = look;
                button.enabled = enabled;
            });
    }

    /// Facts, one below the other, for a person who reads or hears them.
    fn bullets(&mut self, id: &str, name: &str, lines: &[String]) {
        self.group(id, Arrangement::Bullets, name, |page| {
            for (index, line) in lines.iter().enumerate() {
                page.say(format!("{id}.{index}"), line);
            }
        });
    }

    fn part(&mut self, id: &str, title: &str, lines: &[String]) {
        if !lines.is_empty() {
            self.head(format!("{id}-title"), 3, title);
            self.bullets(id, title, lines);
        }
    }

    fn shown(
        &mut self,
        market: &Market,
        id: &'static str,
        name: &str,
        look: RowsLook,
        empty: &str,
    ) {
        let Some(list) = market.lists.get(id) else {
            return;
        };
        let total = list.keys.len().min(MAX_ROWS as usize);
        let rows = self
            .rows(id, look, name, list.version, total)
            .empty(&note(empty));
        if id != "channels" {
            rows.opens();
        }
    }

    fn sheet(&mut self, title: &str, confirm: &str, enabled: bool, fill: impl FnOnce(&mut Self)) {
        let sheet = self.dialog("sheet", &label(title), fill);
        sheet.confirm(confirm).cancel("Close").enabled(enabled);
    }
}

/// The whole screen for what is true now.
pub fn screen(market: &Market, page: &mut Screen) {
    page.title("Marketplace");
    let panes = ("Marketplace", market.place.title());
    page.split(
        "split",
        panes,
        market.in_main,
        |page| side(page, market),
        |page| main(page, market),
    );
    if let Some(open) = &market.sheet {
        sheet(page, market, open);
    }
}

/// The places on the left, in the order of the page.
pub fn places(market: &Market) -> Vec<Place> {
    let here = |place: &Place| match place {
        Place::Media => market.protected,
        Place::Copies => market.numbered,
        _ => true,
    };
    Place::ALL.into_iter().filter(here).collect()
}

/// "Media" and "Your copies" come and go, and then the list is another one.
pub fn places_version(market: &Market) -> u64 {
    1 + u64::from(market.protected) + 2 * u64::from(market.numbered)
}

fn side(page: &mut Screen, market: &Market) {
    page.head("title", 1, "Marketplace");
    page.small("tagline", "Apps on this Home and protected content");
    page.field("search", "Search")
        .search()
        .max_bytes(200)
        .value(&market.search_text);
    let count = places(market).len();
    let rows = page.rows(
        "places",
        RowsLook::List,
        "Places",
        places_version(market),
        count,
    );
    rows.choose_one(Some(market.place.id())).opens();
    if market.apps.here.is_some() && !market.protected {
        page.small(
            "media-off",
            "Media is hidden, because protected content is turned off on this Home.",
        );
    }
}

fn main(page: &mut Screen, market: &Market) {
    page.group("head", Arrangement::Row, "", |page| {
        page.head("place", 2, market.place.title());
        let ready = market.right == Right::Yes;
        page.press("refresh", "Refresh", Some("refresh"), Look::Quiet, ready);
    });
    let status = market.status.as_ref();
    let tone = if status.is_some_and(|status| status.bad) {
        Tone::Bad
    } else {
        Tone::Neutral
    };
    page.tells("status", status.map_or("", |status| &status.text), tone);
    match market.right {
        Right::Asking => {
            page.say(
                "wait",
                "Home asks if Marketplace may show the apps of this Home.",
            );
            return;
        }
        Right::No => {
            page.head(
                "no-right",
                3,
                "Marketplace may not see the apps of this Home",
            );
            page.say("no-right-why", "Nothing is shown until you allow it. Home asks you again when you press the button.");
            page.press("ask-again", "Ask again", None, Look::Primary, true);
            return;
        }
        Right::Yes => {}
    }
    if market.place == Place::Media {
        return media(page, market);
    }
    if market.place == Place::Copies {
        return copies_page(page, market);
    }
    if market.place != Place::Models {
        if market.apps.is_first() {
            page.say("loading", "Loading apps…");
            return;
        }
        if let Some(problem) = &market.apps.problem {
            page.tells("apps-problem", problem, Tone::Bad);
        }
    }
    if market.unread > 0 {
        let one = "One app could not be read and is hidden.".to_string();
        let many = format!("{} apps could not be read and are hidden.", market.unread);
        page.small("unread", if market.unread == 1 { &one } else { &many });
    }
    match market.place {
        Place::Discover => discover(page, market),
        Place::Models => models(page, market),
        Place::Installed => {
            page.shown(
                market,
                "installed",
                "Installed apps",
                RowsLook::Tiles,
                &empty(market, "No apps installed. Installed apps appear here."),
            );
            shelf(page, market, "services", "Services for your apps");
            shelf(page, market, "webspaces", "WebSpaces of other people");
        }
        place => {
            let words = empty(market, "No apps in this category. Choose another one.");
            let id = place.id();
            page.shown(market, id, place.title(), RowsLook::Tiles, &words);
        }
    }
}

fn empty(market: &Market, otherwise: &str) -> String {
    let apps = !matches!(market.place, Place::Models | Place::Media);
    match market.search.is_empty() {
        _ if apps && market.apps.problem.is_some() => String::new(),
        true => otherwise.into(),
        false => "No results. Try a different search.".into(),
    }
}

/// The owner's yes to an address outside, with its button.
fn needed(page: &mut Screen, market: &Market) {
    if matches!(market.sheet, Some(Sheet::Paid)) {
        return;
    }
    let Some(needed) = &market.needed else { return };
    page.group("access", Arrangement::Card, "Permission", |page| {
        page.say("access-why", &needed.text);
        if needed.can_allow {
            let name = if market.allowing {
                "Home asks you…"
            } else {
                "Allow"
            };
            page.press(
                "allow",
                name,
                Some("unlock"),
                Look::Primary,
                !market.allowing,
            );
        }
    });
}

fn shelf(page: &mut Screen, market: &Market, id: &'static str, title: &str) {
    let Some(list) = market.lists.get(id).filter(|list| !list.keys.is_empty()) else {
        return;
    };
    // A section would write its name a second time above this heading, which has a button beside it.
    page.group(&format!("{id}-shelf"), Arrangement::Column, title, |page| {
        page.group(&format!("{id}-head"), Arrangement::Row, "", |page| {
            page.head(format!("{id}-title"), 3, title);
            if list.of > list.keys.len() {
                let name = format!("See all {} of {title}", list.of);
                page.press(format!("all-{id}"), &name, None, Look::Quiet, true);
            }
        });
        page.shown(market, id, title, RowsLook::Tiles, "");
    });
}

fn discover(page: &mut Screen, market: &Market) {
    if market.owner {
        page.press(
            "paid-apps",
            crate::market::sale::TITLE,
            None,
            Look::Plain,
            true,
        );
    }
    needed(page, market);
    for (id, title) in [
        ("installed", "Installed"),
        ("services", "Services for your apps"),
        ("webspaces", "WebSpaces of other people"),
        ("published", "Published by other people"),
        ("apps", "Apps"),
        ("viewers", "Viewers"),
        ("models", "Models"),
        ("content", "Content"),
    ] {
        shelf(page, market, id, title);
        if id != "published" {
            continue;
        }
        let none = market.lists.get(id).is_none_or(|list| list.keys.is_empty());
        if let Some(problem) = &market.looking.problem {
            // A background check leaves the last usable results in peace.
            if none || market.refresh_requested {
                page.tells("offers-problem", problem, Tone::Bad);
            }
        } else if none && market.looking.here != Some(false) {
            page.head("looking-title", 3, title);
            if market.looking.is_first() {
                page.say("looking", "Loading apps from other people…");
            } else {
                page.say("looking", "Looking for apps. This can take 15 minutes.");
            }
        }
    }
    if market.looking.here == Some(false)
        && market.looking.problem.is_none()
        && market.apps.problem.is_none()
        && market.lists.values().all(|list| list.keys.is_empty())
    {
        page.say(
            "nothing",
            &empty(
                market,
                "No apps to show. Apps on this Home will appear here.",
            ),
        );
    }
}

fn models(page: &mut Screen, market: &Market) {
    if market.models.is_first() {
        page.say("loading", "Loading models…");
    } else if let Some(problem) = &market.models.problem {
        page.tells("models-problem", problem, Tone::Bad);
    } else {
        let none = match market.models_state.as_str() {
            "unavailable" => "Models are not available right now.",
            "unconfigured" => "No models to show. This version of Home offers none that run on it. Online models work with a key of your own: open System, then Models.",
            _ => "No models to show. Choose another category.",
        };
        page.shown(
            market,
            "models",
            "Models for this Home",
            RowsLook::Tiles,
            &empty(market, none),
        );
    }
    let shared = market
        .lists
        .get("shared")
        .is_some_and(|list| !list.keys.is_empty());
    if market.shared.loading && !shared {
        page.small(
            "shared-loading",
            "Looking for models that others share with you…",
        );
    }
    if let Some(problem) = &market.shared.problem {
        page.tells("shared-problem", problem, Tone::Bad);
    }
    if shared {
        shelf(page, market, "shared", "Shared with you");
    }
    if market.unreachable > 0 && !market.shared.loading {
        let one = "1 approved service is not reachable right now.".to_string();
        let many = format!(
            "{} approved services are not reachable right now.",
            market.unreachable
        );
        page.small(
            "unreachable",
            if market.unreachable == 1 { &one } else { &many },
        );
    }
}

// -- protected items --------------------------------------------------------

fn media(page: &mut Screen, market: &Market) {
    let chosen = format!("tab-{}", market.tab.id());
    page.tabs("tabs", "Media views", &chosen, |page| {
        for tab in Tab::ALL {
            page.page(
                &format!("tab-{}", tab.id()),
                tab.title(),
                |page| match tab {
                    tab if tab != market.tab => {}
                    Tab::Shops => shops(page, market),
                    _ => items(page, market),
                },
            );
        }
    });
}

fn add_form(page: &mut Screen, market: &Market) {
    let send = if market.adding {
        "Adding…"
    } else {
        "Add listing"
    };
    let form = page.form("add", "Add a listing", send, |page| {
        let field = page
            .field("link", "Listing link")
            .required()
            .enabled(!market.adding);
        field
            .value(&market.link)
            .hint("Paste the link the creator gave you. It starts with elastos://, ipfs:// or https://base.ela.city/.")
            .problem(&market.link_problem);
    });
    form.enabled(!market.adding);
}

fn items(page: &mut Screen, market: &Market) {
    add_form(page, market);
    let counts = market.group_counts();
    let all: usize = counts.values().sum();
    let option = |key: &str, name: &str, count: usize| OptionRow {
        key: key.into(),
        label: name.into(),
        detail: count.to_string(),
        icon: None,
    };
    let mut kinds = vec![option("all", "All", all)];
    for group in Shelf::ALL {
        let count = counts.get(&group).copied().unwrap_or_default();
        if group != Shelf::Other || count > 0 || market.group == Some(group) {
            kinds.push(option(group.id(), group.title(), count));
        }
    }
    page.group("filter", Arrangement::Row, "Filter and order", |page| {
        let kind = market.group.map_or("all", Shelf::id);
        page.put(
            "kind",
            Body::Choice(Choice {
                label: "Filter by type".into(),
                look: ChoiceLook::Segments,
                options: kinds,
                chosen: vec![kind.into()],
                many: false,
                enabled: true,
            }),
        );
        let orders = Order::ALL.map(|(key, name, _)| OptionRow {
            key: key.into(),
            label: name.into(),
            detail: String::new(),
            icon: None,
        });
        let order = Order::ALL
            .into_iter()
            .find(|(.., order)| *order == market.order);
        page.put(
            "order",
            Body::Choice(Choice {
                label: "Order".into(),
                look: ChoiceLook::Menu,
                options: orders.into(),
                chosen: order.map(|(key, ..)| key.into()).into_iter().collect(),
                many: false,
                enabled: true,
            }),
        );
    });
    let explore = market.tab == Tab::Explore;
    // The market comes before this Home's own items: standing alone here they
    // would look like all that there is.
    if explore && market.items.here.is_none() {
        return no_market(page, market);
    }
    if explore {
        needed(page, market);
        if market.items_state == Outside::NeedsYes {
            page.group("market-yes", Arrangement::Card, "Permission", |page| {
                page.say("market-yes-why", "Other people’s items need your approval. Approve “Marketplace requests the channel list” in your Inbox, then press Refresh.");
                page.press("inbox", "Open Inbox", Some("bell"), Look::Plain, true);
            });
        }
        if let Some(problem) = &market.items.problem {
            page.tells("market-old", problem, Tone::Warning);
        }
    }
    if market.mine.is_first() {
        page.say("loading", "Loading your items…");
    }
    if let Some(problem) = &market.mine.problem {
        page.tells("mine-problem", problem, Tone::Bad);
    }
    if market.mine_cut {
        page.small(
            "cut",
            &format!("Showing the first {} items of this Home.", media::MOST_HELD),
        );
    }
    if market.mine_unread > 0 {
        let one = "One item could not be read and is hidden.".to_string();
        let many = format!(
            "{} items could not be read and are hidden.",
            market.mine_unread
        );
        page.small(
            "items-unread",
            if market.mine_unread == 1 { &one } else { &many },
        );
    }
    if market.tab == Tab::Mine {
        match market.creator() {
            Some(_) => page.press(
                "creator",
                "Add a new one in Creator",
                Some("plus"),
                Look::Plain,
                true,
            ),
            None => page.small(
                "creator-away",
                "Creator is not installed on this Home, so nothing new can be listed here.",
            ),
        }
    }
    match market.group {
        Some(group) => {
            page.group("group-head", Arrangement::Row, "", |page| {
                page.head("group-title", 3, group.title());
                page.press("whole-shelf", "All items", Some("back"), Look::Quiet, true);
            });
            let none = empty(market, "This shelf holds nothing of the kind you picked.");
            page.shown(market, group.id(), group.title(), RowsLook::Tiles, &none);
        }
        None => {
            for group in Shelf::ALL {
                shelf(page, market, group.id(), group.title());
            }
            if all == 0 && !market.mine.is_first() {
                page.say(
                    "nothing",
                    &empty(
                        market,
                        "No protected items yet. Items listed on this Home appear here.",
                    ),
                );
            }
        }
    }
}

/// Until the market is here: how it stands, and then what this Home holds under
/// a name of its own.
fn no_market(page: &mut Screen, market: &Market) {
    market_away(page, market);
    if let Some(problem) = &market.mine.problem {
        page.tells("mine-problem", problem, Tone::Bad);
    }
    shelf(page, market, "local", "Listings on this Home");
}

fn market_away(page: &mut Screen, market: &Market) {
    if market.items.problem.is_none() {
        page.say("loading", "Loading the market…");
        return;
    }
    needed(page, market);
    if market.needed.as_ref().is_some_and(|needed| needed.items) {
        page.say(
            "no-market",
            "Other people’s items are not shown yet. Your own items are in My listings.",
        );
        return;
    }
    page.tells("no-market", "The market could not be reached. Other people’s items could not be read just now. Your own items are in My listings.", Tone::Warning);
    page.press(
        "market-again",
        "Try again",
        Some("refresh"),
        Look::Plain,
        !market.items.loading,
    );
}

fn shops(page: &mut Screen, market: &Market) {
    if market.channels.is_first() {
        page.say("loading", "Loading channels…");
        return;
    }
    needed(page, market);
    let away = market.channels.problem.is_some() || market.channels_state == Outside::Unreachable;
    if market.channels_state == Outside::NeedsYes {
        page.head("shops-title", 3, "Channels need your approval");
        page.say("shops-why", "Marketplace can list the channels that publish protected items by reading a public index. Buying and opening work without it. Approve “Marketplace requests the channel list” in your Inbox, then press Check again.");
        page.group("shops-do", Arrangement::Row, "", |page| {
            page.press("inbox", "Open Inbox", Some("bell"), Look::Primary, true);
            page.press(
                "channels-again",
                "Check again",
                Some("refresh"),
                Look::Plain,
                !market.channels.loading,
            );
        });
        return;
    }
    if away {
        if market.needed.as_ref().is_some_and(|needed| needed.items) {
            page.say("shops-none", "Channels are not shown yet.");
            return;
        }
        page.tells(
            "shops-away",
            "The list of channels could not be reached. Nothing else is affected.",
            Tone::Warning,
        );
        page.press(
            "channels-again",
            "Try again",
            Some("refresh"),
            Look::Plain,
            !market.channels.loading,
        );
        return;
    }
    page.small(
        "shops-later",
        "Subscribing to a channel is not possible on this Home yet.",
    );
    page.shown(
        market,
        "channels",
        "Channels",
        RowsLook::List,
        &empty(market, "No channels listed."),
    );
}

// -- rows --------------------------------------------------------------------
//
// The picture of a row shows what its name says already. It has no words of its
// own, so nobody hears the name twice.

/// The rows of a list from `first` on, as Home asked for them.
pub fn rows(market: &Market, list: &str, first: u32, count: u32) -> Vec<Row> {
    if list == "places" {
        let places = places(market).into_iter();
        let rows = places.skip(first as usize).take(count as usize);
        return rows.map(|place| place_row(market, place)).collect();
    }
    let Some(shown) = market.lists.get(list) else {
        return Vec::new();
    };
    let keys = shown.keys.iter().skip(first as usize).take(count as usize);
    keys.map(|key| row(market, list, key)).collect()
}

fn row(market: &Market, list: &str, key: &str) -> Row {
    let row = match list {
        "published" => market.offer(key).map(|offer| offer_row(market, offer)),
        "services" => market
            .service(key)
            .map(|service| service_row(market, service)),
        "webspaces" => market
            .webspace(key)
            .map(|space| webspace_row(market, space)),
        "models" => market.model(key).map(model_row),
        "shared" => market.shared_model(key).map(shared_row),
        "channels" => market
            .channel(key)
            .map(|channel| channel_row(market, channel)),
        _ if market.place == Place::Copies => market.copy_at(key).map(|copy| copy_row(key, copy)),
        _ if market.place == Place::Media => market.item(key).map(|item| card(market, item)),
        _ => market.app(key).map(|app| app_row(market, app)),
    };
    // A row that went away while Home asked for it keeps its place.
    row.unwrap_or_else(|| Row {
        key: key.into(),
        cells: vec![vec![span("No longer there")], Vec::new(), Vec::new()],
        ..Row::default()
    })
}

fn place_row(market: &Market, place: Place) -> Row {
    let icon = match place {
        Place::Discover => "star",
        Place::Installed => "download",
        Place::Copies => "card",
        Place::Media => "video",
        Place::Apps => "grid",
        Place::Viewers => "eye",
        Place::Models => "chat",
        Place::Content => "document",
    };
    let installed = market.installed_count();
    let count = (place == Place::Installed && installed > 0).then(|| Badge {
        label: installed.to_string(),
        tone: Tone::Neutral,
    });
    Row {
        key: place.id().into(),
        cells: vec![vec![span(place.title())], Vec::new(), Vec::new()],
        icon: Some(icon.into()),
        badges: count.into_iter().collect(),
        enabled: true,
        ..Row::default()
    }
}

fn kind_icon(kind: Kind) -> &'static str {
    match kind {
        Kind::App => "grid",
        Kind::Viewer => "eye",
        Kind::Content => "document",
    }
}

fn press(id: &str, name: &str, icon: Option<&str>) -> RowButton {
    RowButton {
        id: id.into(),
        label: label(name),
        icon: icon.map(str::to_owned),
    }
}

fn app_row(market: &Market, app: &App) -> Row {
    let removing = market.removing.as_deref() == Some(app.id.as_str());
    let mut badges = Vec::new();
    if app.withdrawn() {
        badges.push(badge("Withdrawn", Tone::Bad));
    }
    if app.next.is_some() {
        badges.push(badge("Update waits for you", Tone::Accent));
    } else if app.available_version.is_some() {
        badges.push(badge("Update available", Tone::Accent));
    }
    if removing {
        badges.push(badge("Removing…", Tone::Neutral));
    }
    if market.asking_publisher.as_deref() == Some(app.id.as_str()) {
        badges.push(badge("Home asks you…", Tone::Accent));
    }
    let opens = app.opens.is_some() && !removing;
    let line = if app.waiting_for_service {
        app.about.clone()
    } else {
        app.line()
    };
    Row {
        key: app.id.clone(),
        cells: vec![vec![span(app.name.clone())], vec![quiet(line)], Vec::new()],
        picture: app.picture.clone().map(Picture::Home),
        icon: Some(kind_icon(app.kind).into()),
        badges,
        buttons: opens
            .then(|| press("open", "Open", None))
            .into_iter()
            .collect(),
        enabled: true,
        ..Row::default()
    }
}

fn offer_row(market: &Market, offer: &Offer) -> Row {
    let busy = market.installing.as_deref() == Some(offer.id.as_str());
    let mut badges = Vec::new();
    if busy {
        badges.push(badge("Installing…", Tone::Accent));
    }
    if offer.service {
        badges.push(badge("Service", Tone::Neutral));
    }
    if offer.paid {
        badges.push(badge("Paid app", Tone::Neutral));
    }
    if offer.state == OfferState::Waiting {
        badges.push(badge("Waiting in Inbox", Tone::Accent));
    }
    if !offer.approved {
        badges.push(badge("New publisher", Tone::Neutral));
    }
    let buying = market.presses.get(&offer.id);
    if buying.is_some_and(|(_, press)| !press.over) {
        badges.push(badge("Buying…", Tone::Accent));
    }
    // A paid app shows its price first.
    let button = match offer.sells() {
        true => Some(press("view", "View", None)),
        false => offer
            .verb()
            .filter(|_| market.installing.is_none() && offer.can_come())
            .map(|verb| press("install", verb, None)),
    };
    Row {
        key: offer.id.clone(),
        cells: vec![
            vec![span(offer.name.clone())],
            vec![quiet(offer.line(&market.offers))],
            offer
                .price
                .iter()
                .map(|price| span(price.clone()))
                .collect(),
        ],
        picture: offer.picture.clone().map(Picture::Home),
        icon: Some("grid".into()),
        badges,
        buttons: button.into_iter().collect(),
        enabled: true,
        ..Row::default()
    }
}

fn service_row(market: &Market, service: &Service) -> Row {
    let busy = market
        .removing_service
        .then(|| badge("Removing…", Tone::Neutral));
    Row {
        key: service.id.clone(),
        cells: vec![
            vec![span(service.word.clone())],
            vec![quiet(service.says())],
            Vec::new(),
        ],
        icon: Some("grid".into()),
        badges: busy.into_iter().collect(),
        enabled: true,
        ..Row::default()
    }
}

fn webspace_row(market: &Market, space: &Webspace) -> Row {
    let busy = market.ending_stay.then(|| badge("Ending…", Tone::Neutral));
    let state = match space.state.is_empty() {
        true => &space.about,
        false => &space.state,
    };
    Row {
        key: space.id.clone(),
        cells: vec![
            vec![span(space.title.clone())],
            vec![quiet(cut(state, 300))],
            Vec::new(),
        ],
        icon: Some("grid".into()),
        badges: busy.into_iter().collect(),
        enabled: true,
        ..Row::default()
    }
}

fn copy_row(key: &str, copy: &Copy) -> Row {
    let mut says = vec![quiet(copy.says())];
    if let Some(until) = copy.until() {
        says.push(moment(" · until ", until));
    }
    let (id, name) = copy.button();
    Row {
        key: key.into(),
        cells: vec![vec![span(copy.title.clone())], says, Vec::new()],
        icon: Some("card".into()),
        buttons: vec![press(&id, &name, None)],
        enabled: true,
        ..Row::default()
    }
}

/// A time of the day in seconds, as the person's device writes it.
fn moment(before: &str, seconds: u64) -> Span {
    let when = Moment {
        at_ms: seconds.saturating_mul(1_000),
        look: MomentLook::DayAndClock,
    };
    Span {
        when: Some(when),
        ..span(before)
    }
}

fn model_row(model: &Model) -> Row {
    let state = match model.runtime.phase(false) {
        Phase::Ready => Some(("On this Home", Tone::Good)),
        Phase::Absent | Phase::Removed | Phase::Cancelled | Phase::Expired => None,
        Phase::Failed | Phase::NoService => Some(("Needs a look", Tone::Warning)),
        _ => Some(("Getting it…", Tone::Accent)),
    };
    Row {
        key: model.id.clone(),
        cells: vec![
            vec![span(model.name.clone())],
            vec![quiet(model.line())],
            Vec::new(),
        ],
        icon: Some("chat".into()),
        badges: state
            .map(|(text, tone)| badge(text, tone))
            .into_iter()
            .collect(),
        enabled: true,
        ..Row::default()
    }
}

fn shared_row(shared: &Shared) -> Row {
    Row {
        key: shared_key(shared),
        cells: vec![
            vec![span(shared.name.clone())],
            vec![quiet(format!("Shared by {}", shared.owner))],
            Vec::new(),
        ],
        icon: Some("chat".into()),
        buttons: vec![press("open", "Open", None)],
        enabled: true,
        ..Row::default()
    }
}

/// A channel says what this person has there. Only "none" could offer a
/// subscription, and a chain that did not answer is not a "none".
fn channel_row(market: &Market, channel: &Channel) -> Row {
    let access = market.channel_access.get(&channel.id).map(String::as_str);
    let state = match access {
        Some("administrator") => ("Yours", Tone::Accent),
        Some("subscribed") => ("Subscribed", Tone::Good),
        Some("none") => ("Not subscribed", Tone::Neutral),
        Some(_) => ("Access unknown", Tone::Neutral),
        None => ("Checking…", Tone::Neutral),
    };
    let kinds: Vec<_> = channel
        .kinds
        .iter()
        .map(|kind| words::title_case(kind))
        .collect();
    let mut facts = vec![count(channel.items, "item", "items")];
    facts.extend(kinds);
    Row {
        key: channel.id.clone(),
        cells: vec![
            vec![span(channel.name.clone())],
            vec![quiet(channel.about.clone())],
            vec![quiet(facts.join(" · "))],
        ],
        picture: channel.picture.clone().map(Picture::Home),
        icon: Some("people".into()),
        badges: vec![badge(state.0, state.1)],
        enabled: true,
        ..Row::default()
    }
}

fn group_icon(group: Shelf) -> &'static str {
    match group {
        Shelf::Videos => "video",
        Shelf::Audio => "music",
        Shelf::Documents => "document",
        Shelf::Images => "picture",
        Shelf::Other => "file",
    }
}

/// What this person has of an item that they bought.
fn owned(item: &Item) -> &'static str {
    // "In your Library" is a promise that Library shows it.
    match item.mint {
        Some(_) => "In your Library",
        None => "Purchased",
    }
}

/// What the row of an item offers: its state in a word, a line that says why,
/// and its buttons with the main one first.
struct Offered {
    state: Option<(&'static str, Tone)>,
    says: Option<String>,
    buttons: Vec<RowButton>,
}

fn offered(market: &Market, item: &Item) -> Offered {
    let none = || Offered {
        state: None,
        says: None,
        buttons: Vec::new(),
    };
    let state = |text: &'static str, tone: Tone| Offered {
        state: Some((text, tone)),
        ..none()
    };
    let with = |buttons: Vec<RowButton>| Offered { buttons, ..none() };
    let open = || press("open", "Open", None);
    let buy = || press("buy", "Buy", None);
    let details = || press("details", "Details", Some("info"));
    let asset = item.asset();
    let copying = market.copying.contains(&item.key()) || market.copying.contains(&asset);
    if let (Some(_), true) = (&item.mint, item.access != Access::Available) {
        let mut buttons = vec![open()];
        if !copying {
            buttons.push(press("download", "Download", Some("download")));
        }
        return Offered {
            says: copying.then(|| "Building your copy…".into()),
            ..with(buttons)
        };
    }
    if let Some(buying) = item.mint.as_ref().and_then(|mint| market.buying.get(mint)) {
        let Some(wait) = &buying.wait else {
            let again = (!item.sold_out()).then(|| press("buy", "Buy again", None));
            return Offered {
                says: Some(media::DECLINED.into()),
                ..with(again.into_iter().collect())
            };
        };
        if buying.lost {
            return Offered {
                says: Some(media::LOST_ITEM.into()),
                ..with(vec![press("check", "Look again", None)])
            };
        }
        let mut buttons = Vec::new();
        if wait.person {
            buttons.push(press("wallet", "Approve in wallet", None));
        }
        if buying.paused {
            buttons.push(press("check", "Check status", None));
        }
        if wait.fee.is_some() {
            buttons.push(press("fee", "Replacement hash", None));
        }
        let quiet = !wait.person && !buying.paused;
        return Offered {
            state: quiet.then(|| (wait.label(), Tone::Accent)),
            says: Some(wait.note()),
            buttons,
        };
    }
    if item.mint.is_some() && item.buying {
        return Offered {
            says: Some("A purchase of this is already under way.".into()),
            ..with(vec![press("continue", "Continue", None)])
        };
    }
    let mine = item.access != Access::Available;
    if item.sold_out() && !mine {
        return none();
    }
    // The same ledger and number on another chain is another item, whatever the
    // market says about its own.
    let listing = market.watch.listing(&asset);
    let elsewhere = item.chain.as_ref().zip(listing);
    let standing = match elsewhere.is_some_and(|(chain, listing)| listing.name.chain != *chain) {
        true => Standing::Available,
        false => market.watch.standing(&asset),
    };
    if let Some(waits) = market.watch.pending_says(&asset, market.now) {
        let mut offered = Offered {
            says: Some(waits),
            ..none()
        };
        if standing == Standing::NoAccount && !mine {
            offered
                .buttons
                .push(press("wallet", "Create an address", None));
        }
        return offered;
    }
    if market.reading.contains(&asset) {
        return state("Loading…", Tone::Neutral);
    }
    let connect = || {
        let name = match market.connecting {
            true => "Home asks you…",
            false => "Connect default hosting pool",
        };
        market.owner.then(|| press("connect", name, None))
    };
    let away = || Offered {
        says: Some(KEYS_AWAY.into()),
        buttons: connect().into_iter().collect(),
        ..state("Pool not reachable", Tone::Warning)
    };
    if mine {
        let bought = item.access == Access::Purchased;
        let more = || if bought { vec![details()] } else { Vec::new() };
        if standing == Standing::KeysAway {
            let away = away();
            return Offered {
                buttons: [away.buttons, more()].concat(),
                ..away
            };
        }
        return match market.watch.opens(&asset) {
            Opens::Elsewhere => Offered {
                buttons: more(),
                ..state("Opens on ela.city", Tone::Neutral)
            },
            // As long as nobody could look, a bought item has the button that
            // it has afterwards: there is no copy here to open.
            Opens::Unknown if !bought || listing.is_some() => with([vec![open()], more()].concat()),
            _ if !bought => none(),
            _ if copying => Offered {
                says: Some("Building your copy…".into()),
                buttons: more(),
                ..none()
            },
            _ => with(vec![
                press("download", "Download copy", Some("download")),
                details(),
            ]),
        };
    }
    if standing != Standing::Held {
        if !item.priced() {
            // Nobody buys at a price that nobody knows. The offers may say it.
            let offers =
                (standing == Standing::Available).then(|| press("offers", "View offers", None));
            return Offered {
                state: Some(("Buy unavailable", Tone::Neutral)),
                ..with(offers.into_iter().collect())
            };
        }
        if item.of_channel() && standing != Standing::KeysAway {
            return of_channel(market, item);
        }
    }
    match standing {
        Standing::Checking => state("Checking…", Tone::Neutral),
        Standing::KeysAway => away(),
        Standing::Available if !item.price.is_empty() => with(vec![buy()]),
        Standing::Available => state("Price unavailable", Tone::Neutral),
        Standing::NoAccount => with(vec![press("wallet", "Create an address", None)]),
        Standing::Unknown => with(vec![press("view", "View", None)]),
        Standing::Failed => with(vec![press("again", "Try again", None)]),
        Standing::Unavailable => state("Unavailable", Tone::Neutral),
        Standing::Held if listing.is_some_and(|listing| listing.no_holder) => Offered {
            says: Some("No copy is available from a reachable Home.".into()),
            ..state("Unavailable", Tone::Neutral)
        },
        Standing::Held if listing.is_some_and(|listing| listing.opens == Opens::Elsewhere) => {
            state("Opens on ela.city", Tone::Neutral)
        }
        Standing::Held if copying => state("Opening…", Tone::Accent),
        Standing::Held => with(vec![open()]),
    }
}

/// An item that nobody sells: it comes with a channel.
fn of_channel(market: &Market, item: &Item) -> Offered {
    let access = market.channel_access.get(&item.ledger).map(String::as_str);
    let mine = matches!(access, Some("subscribed" | "administrator"));
    let mut buttons = Vec::new();
    // The copy is made from what Home learned of the item.
    if mine && (item.mint.is_some() || market.watch.listing(&item.asset()).is_some()) {
        buttons.push(press("open", "Open", None));
    }
    let says = match access {
        None | Some("asked") => "Home looks whether you have this channel.",
        _ if !buttons.is_empty() => "Included with your channel.",
        _ if mine => "Included with your channel. Add its listing link to open it on this Home.",
        _ => "Included with a channel subscription.",
    };
    Offered {
        state: Some(("Channel access", Tone::Neutral)),
        says: Some(says.into()),
        buttons,
    }
}

/// One item as a tile: its cover, its title, who sells it and for how much,
/// and what the person can do with it now.
pub fn card(market: &Market, item: &Item) -> Row {
    let title = market.title(item);
    let price = price(&item.price, &item.coin, &market.coins);
    let offered = offered(market, item);
    let mut badges = vec![badge(&words::format_badge(&item.mime), Tone::Neutral)];
    match item.access {
        Access::Creator => badges.push(badge("Listed by you", Tone::Accent)),
        Access::Purchased => badges.push(badge(owned(item), Tone::Good)),
        Access::Available if item.sold_out() => badges.push(badge("Sold out", Tone::Neutral)),
        Access::Available => {}
    }
    if let Some((text, tone)) = offered.state {
        badges.push(badge(text, tone));
    }
    // The name of the file says which copy it is. A title is never said twice.
    let left = match item.of_channel() {
        true => String::new(),
        false => format!("{} available", item.quantity),
    };
    let mut line = match (item.name != title, item.access) {
        (true, _) if item.codecs.is_empty() => vec![item.name.clone()],
        (true, _) => vec![item.name.clone(), item.codecs.clone()],
        (false, Access::Purchased) => vec![item.by()],
        (false, _) => vec![left.clone(), item.by()],
    };
    line.retain(|part| !part.is_empty());
    let mut second = vec![quiet(line.join(" · "))];
    if let Some(says) = offered.says {
        second.push(span(format!(" {says}")));
    }
    let last = match item.access {
        Access::Purchased => Vec::new(),
        _ if item.of_channel() => vec![strong("Free")],
        _ => vec![strong(price.short)],
    };
    let mut buttons = offered.buttons;
    if item.access == Access::Creator && item.link.is_some() {
        buttons.push(press("share", "Share", Some("share")));
    }
    buttons.truncate(MAX_ROW_BUTTONS);
    Row {
        key: item.key(),
        cells: vec![vec![span(cut(&title, 300))], second, last],
        picture: market.cover(item).map(Picture::Home),
        icon: Some(group_icon(item.group()).into()),
        badges,
        buttons,
        enabled: true,
        ..Row::default()
    }
}

mod sheets;
use sheets::*;
