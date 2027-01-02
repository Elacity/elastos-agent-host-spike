//! Marketplace against a Home that answers what each test says. Every screen
//! on the way is checked with the rules that Home itself uses.

use std::collections::{BTreeMap, VecDeque};

use elastos_capsule_os::v3::words::*;
use elastos_capsule_os::v3::Screen;
use serde_json::{json, Value as Json};

use crate::market::{Ask, Market, Place, Right, Sheet, Tab, Want};
use crate::media::tests as items;
use crate::view;

/// What is bought, for whom and at which price; links, pools, services and
/// numbered copies.
mod goods;

/// A Home for one test: an answer for each operation, taken in order, and the
/// last one stays.
struct Home {
    answers: BTreeMap<String, VecDeque<Result<Json, Refused>>>,
    asked: Vec<(String, Json)>,
    opened: Vec<(Option<u64>, String, Json)>,
    /// Questions that wait until the test lets them go.
    held: Vec<(Want, String, Json)>,
    hold: Vec<&'static str>,
    gives_right: bool,
    press: u64,
}

fn away() -> Refused {
    Refused::unavailable("Home did not answer. Try again.")
}

impl Home {
    fn new() -> Self {
        let mut home = Self {
            answers: BTreeMap::new(),
            asked: Vec::new(),
            opened: Vec::new(),
            held: Vec::new(),
            hold: Vec::new(),
            gives_right: true,
            press: 0,
        };
        home.is(
            "installed",
            json!({"apps": [], "protected_items": false, "owner": true}),
        );
        home.is("offers", json!({"items": []}));
        home.is("models", json!({"state": "unconfigured", "models": []}));
        home.is("shared-models", json!({"models": [], "unreachable": 0}));
        home.is("access", json!({"needs": [], "can_allow": true}));
        home.is(
            "prices",
            json!({"coins": [{"address": items::COIN, "symbol": "USDC", "decimals": 6}]}),
        );
        home.is("mine", json!({"listings": [], "truncated": false}));
        home.is(
            "items",
            json!({"state": "ok", "items": [], "at": 1_800_000_000u64}),
        );
        home.is("channels", json!({"state": "ok", "channels": []}));
        home.is("channel-access", json!({"channels": []}));
        home.is("facts", json!({"facts": []}));
        home
    }

    fn is(&mut self, operation: &str, answer: Json) {
        self.answers
            .insert(operation.into(), VecDeque::from([Ok(answer)]));
    }

    fn then(&mut self, operation: &str, answers: impl IntoIterator<Item = Result<Json, Refused>>) {
        self.answers
            .insert(operation.into(), answers.into_iter().collect());
    }

    fn refuses(&mut self, operation: &str, refused: Refused) {
        self.then(operation, [Err(refused)]);
    }

    fn count(&self, operation: &str) -> usize {
        self.asked
            .iter()
            .filter(|(asked, _)| asked == operation)
            .count()
    }

    fn last(&self, operation: &str) -> &Json {
        &self
            .asked
            .iter()
            .rfind(|(asked, _)| asked == operation)
            .unwrap()
            .1
    }

    fn answer(&mut self, operation: &str) -> Result<Json, Refused> {
        if operation == "model" && !self.answers.contains_key(operation) {
            // Nobody said more about it than the list does.
            let row = &self.answers["models"][0].as_ref().unwrap()["models"][0];
            return Ok(json!({"id": row["id"], "runtime": row["runtime"]}));
        }
        let answers = self.answers.get_mut(operation);
        let answers = answers.unwrap_or_else(|| panic!("nobody said what {operation} answers"));
        match answers.len() {
            0 => Err(away()),
            1 => answers[0].clone(),
            _ => answers.pop_front().unwrap(),
        }
    }

    /// Answers everything that the app asks, until it asks nothing more.
    fn settle(&mut self, market: &mut Market) {
        loop {
            shown(market);
            market.tick(market.now);
            let Some(ask) = market.asks.pop_front() else {
                break;
            };
            match ask {
                Ask::Right => market.right_answered(self.gives_right),
                Ask::OpenApp { press, app, start } => self.opened.push((press, app, start)),
                Ask::Catalog {
                    want,
                    operation,
                    params,
                } => {
                    self.asked.push((operation.into(), params.clone()));
                    if self.hold.contains(&operation) {
                        self.held.push((want, operation.into(), params));
                        continue;
                    }
                    let answer = self.answer(operation);
                    market.answered(want, answer);
                }
            }
        }
    }

    fn let_go(&mut self, market: &mut Market) {
        self.hold.clear();
        for (want, operation, _) in std::mem::take(&mut self.held) {
            let answer = self.answer(&operation);
            market.answered(want, answer);
        }
        self.settle(market);
    }

    fn start(&mut self) -> Market {
        let mut market = Market::new(1_000);
        self.settle(&mut market);
        market
    }

    /// Something the person did with a press.
    fn does(&mut self, market: &mut Market, what: Happening) {
        self.press += 1;
        market.happened(Some(self.press), what);
        self.settle(market);
    }

    fn goes(&mut self, market: &mut Market, place: Place) {
        self.does(
            market,
            Happening::RowsChosen("places".into(), vec![place.id().into()]),
        );
        self.sees(market);
    }

    /// Home draws every list that is on the screen, from its first row on.
    fn sees(&mut self, market: &mut Market) {
        loop {
            let wanted: Vec<_> = market
                .lists
                .iter()
                .filter(|(id, list)| !list.keys.is_empty() && !market.in_view.contains_key(*id))
                .map(|(id, list)| (id.to_string(), list.version, list.keys.len().min(50) as u32))
                .collect();
            if wanted.is_empty() {
                return;
            }
            for (id, version, count) in wanted {
                market.happened(None, Happening::RowsWanted(id, version, 0, count));
            }
            self.settle(market);
        }
    }

    fn waits(&mut self, market: &mut Market, ms: u64) {
        let until = market.now + ms;
        while let Some(due) = market.next_due().filter(|due| *due <= until) {
            let due = due.max(market.now + 1);
            market.tick(due);
            self.settle(market);
        }
        market.tick(until);
        self.settle(market);
    }
}

fn press(id: &str) -> Happening {
    Happening::Pressed(id.into())
}

fn row(list: &str, key: &str, button: &str) -> Happening {
    Happening::RowPressed(list.into(), key.into(), button.into())
}

fn opens(list: &str, key: &str) -> Happening {
    Happening::RowOpened(list.into(), key.into())
}

fn yes() -> Happening {
    Happening::Confirmed("sheet".into())
}

/// The screen as Home would take it, with the first rows of every list.
fn shown(market: &Market) -> Vec<Element> {
    let mut page = Screen::default();
    view::screen(market, &mut page);
    let screen = page.elements().to_vec();
    check_screen(&screen).unwrap_or_else(|why| panic!("Home refuses this screen: {why}"));
    for element in &screen {
        if let Body::Rows(rows) = &element.body {
            let count = rows.total.min(60);
            let part = RowsPart {
                id: element.id.clone(),
                version: rows.version,
                first: 0,
                rows: view::rows(market, &element.id, 0, count),
            };
            assert_eq!(part.rows.len(), count as usize, "{}", element.id);
            check_part(&part).unwrap_or_else(|why| panic!("Home refuses these rows: {why}"));
        }
    }
    screen
}

/// Everything a person can read now, one line for each text.
fn words(market: &Market) -> String {
    let mut words = Vec::new();
    let line = |spans: &[Span]| {
        spans
            .iter()
            .map(|span| span.text.as_str())
            .collect::<String>()
    };
    for element in shown(market) {
        match element.body {
            Body::Text(text) => words.push(line(&text.spans)),
            Body::Status(status) => words.push(status.text),
            Body::Button(button) => words.push(format!("[{}]", button.label)),
            Body::Badge(badge) => words.push(badge.label),
            Body::Dialog(dialog) => {
                words.push(format!("<{}>", dialog.title));
                if !dialog.confirm.is_empty() {
                    let open = if dialog.enabled { "" } else { " (off)" };
                    words.push(format!("[{}{open}]", dialog.confirm));
                }
            }
            Body::Field(field) => words.push(field.problem),
            Body::Progress(progress) => words.push(progress.label),
            Body::Choice(choice) => {
                words.extend(
                    choice
                        .options
                        .iter()
                        .map(|one| format!("{} {}", one.label, one.detail)),
                );
            }
            Body::Rows(rows) => {
                if rows.total == 0 {
                    words.push(rows.empty);
                }
                for row in view::rows(market, &element.id, 0, rows.total.min(60)) {
                    let mut parts: Vec<_> = row.cells.iter().map(|cell| line(cell)).collect();
                    parts.extend(row.badges.iter().map(|badge| badge.label.clone()));
                    parts.extend(
                        row.buttons
                            .iter()
                            .map(|button| format!("[{}]", button.label)),
                    );
                    words.push(parts.join(" | "));
                }
            }
            _ => {}
        }
    }
    words.join("\n")
}

#[track_caller]
fn says(market: &Market, text: &str) {
    let words = words(market);
    assert!(words.contains(text), "{text:?} is not in:\n{words}");
}

#[track_caller]
fn says_not(market: &Market, text: &str) {
    let words = words(market);
    assert!(!words.contains(text), "{text:?} is in:\n{words}");
}

fn app(id: &str, name: &str, kind: &str) -> Json {
    json!({
        "id": id, "name": name, "about": format!("{name} helps you."), "version": "1.0.0",
        "kind": kind, "installed": true, "removable": false,
        "opens": {"app": id, "start": {}}, "maker": {"home": true},
        "trust": "local-dev", "signed": "no-manifest-signature", "can": ["Open"],
        "takes": [".md files"], "needs": ["Storage"], "pays": false, "protected": false,
        "shared_content": false, "type": "wasm", "picture": format!("catalog/icon/{id}"),
    })
}

fn others_app(number: u32) -> Json {
    let mut app = app(&format!("app:{number:032x}:1"), "Notes", "app");
    app["removable"] = json!(true);
    app["maker"] = json!({"key": "aaaa-bbbb-cccc-dddd", "approved": true});
    app["trust"] = json!("verified-at-install");
    app["signed"] = json!("verified-at-install");
    app["asks"] = json!(["Read the picture you choose."]);
    app
}

fn offer(number: u32, approved: bool, state: &str) -> Json {
    json!({
        "id": format!("offer:{number:032x}"), "name": "Notes", "about": "Writes notes.",
        "version": "1.0.0", "maker": {"key": "aaaa-bbbb-cccc-dddd", "approved": approved, "asked": false},
        "asks": ["Read the picture you choose.", "Save its own data."],
        "state": state, "installed": state != "available",
    })
}

const MODEL: &str = "bafybeigdyrzt5sfp7udm7hu76uh7y26nf3efuylqabf3oclgtqy55fbzdi";

fn runtime(state: Option<&str>, done: u64) -> Json {
    let work = state.map(|state| {
        json!({"state": state, "done": done, "of": 4_000_000_000u64, "stopping": false,
            "finishing": false, "failed": null})
    });
    json!({"here": state == Some("admitted"), "kept": false, "ready": false, "work": work})
}

fn model(runtime: Json) -> Json {
    json!({"id": MODEL, "name": "Qwen 3", "about": "Language model for Assistant.", "version": "1.0.0",
        "size": 4_000_000_000u64, "fits": "fits", "maker": {"key": "eeee-ffff", "checked": true},
        "runtime": runtime})
}

fn home_with_apps() -> Home {
    let mut home = Home::new();
    let apps = [
        app("library", "Library", "app"),
        app("documents", "Documents", "viewer"),
        app("handbook", "Handbook", "content"),
        others_app(7),
    ];
    home.is(
        "installed",
        json!({"apps": apps, "protected_items": false, "owner": true}),
    );
    home.is("offers", json!({"items": [offer(1, false, "available")]}));
    home.is(
        "models",
        json!({"state": "verified", "models": [model(runtime(None, 0))]}),
    );
    home
}

// -- the right, an empty Home, a Home that does not answer --------------------

#[test]
fn nothing_is_asked_or_shown_before_the_person_said_yes() {
    let mut home = home_with_apps();
    home.gives_right = false;
    let mut market = Market::new(0);
    says(
        &market,
        "Home asks if Marketplace may show the apps of this Home.",
    );
    home.settle(&mut market);
    assert_eq!(market.right, Right::No);
    assert!(home.asked.is_empty() && market.next_due().is_none());
    says(&market, "Marketplace may not see the apps of this Home");
    home.gives_right = true;
    home.does(&mut market, press("ask-again"));
    says(&market, "Library");
}

#[test]
fn an_empty_home_has_a_sentence_on_every_place() {
    let mut home = Home::new();
    home.is(
        "installed",
        json!({"apps": [], "protected_items": true, "owner": true}),
    );
    let mut market = home.start();
    says(
        &market,
        "No apps to show. Apps on this Home will appear here.",
    );
    for (place, sentence) in [
        (
            Place::Installed,
            "No apps installed. Installed apps appear here.",
        ),
        (Place::Apps, "No apps in this category."),
        (Place::Viewers, "No apps in this category."),
        (Place::Content, "No apps in this category."),
        (Place::Models, "No models to show."),
        (Place::Media, "No protected items yet."),
    ] {
        home.goes(&mut market, place);
        says(&market, sentence);
    }
    home.does(
        &mut market,
        Happening::PageShown("tabs".into(), "tab-shops".into()),
    );
    says(&market, "No channels listed.");
    home.does(
        &mut market,
        Happening::PageShown("tabs".into(), "tab-mine".into()),
    );
    says(&market, "No protected items yet.");
    says(&market, "Creator is not installed on this Home");
}

#[test]
fn a_home_that_does_not_answer_says_so_and_a_refresh_brings_everything_back() {
    let mut home = Home::new();
    for operation in ["installed", "offers", "models", "access", "shared-models"] {
        home.refuses(operation, away());
    }
    let mut market = home.start();
    says(&market, "Home did not answer. Try again.");
    home.goes(&mut market, Place::Models);
    says(&market, "Home did not answer. Try again.");
    let good = home_with_apps();
    home.answers = good.answers;
    home.does(&mut market, press("refresh"));
    says(&market, "Qwen 3");
    home.goes(&mut market, Place::Discover);
    says(&market, "Handbook");
    says_not(&market, "did not answer");
    // What was there stays when a later look fails.
    home.refuses("installed", away());
    home.does(&mut market, press("refresh"));
    says(&market, "Handbook");
    says(&market, "did not answer");
}

#[test]
fn a_right_that_is_taken_back_empties_the_window() {
    let mut home = home_with_apps();
    let mut market = home.start();
    home.refuses("installed", Refused::denied("the person said no"));
    home.does(&mut market, press("refresh"));
    assert_eq!(market.right, Right::No);
    says_not(&market, "Library");
    says(&market, "[Ask again]");
}

// -- apps ----------------------------------------------------------------------

#[test]
fn search_keeps_the_letters_and_space_between_words_on_the_phone() {
    let mut home = home_with_apps();
    let mut market = home.start();
    home.does(&mut market, Happening::WindowShown(WindowWidth::Compact));
    home.does(&mut market, Happening::Left("split".into()));
    for typed in ["HANDbook ".to_string(), "İ".repeat(100)] {
        home.does(
            &mut market,
            Happening::Typed("search".into(), typed.clone()),
        );
        let screen = shown(&market);
        assert!(screen.iter().any(|item| item.id == "search"
            && matches!(&item.body, Body::Field(field) if field.value == typed)));
        if typed == "HANDbook " {
            says(&market, "Handbook");
            says_not(&market, "Library");
        }
    }
}

#[test]
fn discover_shows_every_kind_and_search_finds_what_a_person_sees() {
    let mut home = home_with_apps();
    let mut market = home.start();
    for text in [
        "Installed",
        "Published by other people",
        "Apps",
        "Viewers",
        "Models",
        "Content",
    ] {
        says(&market, text);
    }
    says(&market, "Publisher you approved · aaaa-bbbb-cccc-dddd");
    says(&market, "4.00 GB · Fits this Home");
    home.does(
        &mut market,
        Happening::Typed("search".into(), "  HANDbook ".into()),
    );
    says(&market, "Handbook");
    says_not(&market, "Library");
    home.does(&mut market, Happening::Typed("search".into(), "zzz".into()));
    says(&market, "No results. Try a different search.");
    home.goes(&mut market, Place::Installed);
    says(&market, "No results. Try a different search.");
}

#[test]
fn an_app_opens_with_the_persons_press_and_a_wallet_connector_through_wallet() {
    let mut home = home_with_apps();
    let mut connector = app("wallet-walletconnect", "WalletConnect", "app");
    connector["opens"] = json!({"app": "wallet", "start": {"connect": "wallet-walletconnect"}});
    let apps = [app("library", "Library", "app"), connector];
    home.is(
        "installed",
        json!({"apps": apps, "protected_items": false, "owner": true}),
    );
    let mut market = home.start();
    home.does(&mut market, row("installed", "library", "open"));
    assert_eq!(
        home.opened.pop().unwrap(),
        (Some(1), "library".into(), json!({}))
    );
    home.does(&mut market, opens("installed", "wallet-walletconnect"));
    says(&market, "Opens through Wallet");
    home.does(&mut market, yes());
    let start = json!({"connect": "wallet-walletconnect"});
    assert_eq!(
        home.opened.pop().unwrap(),
        (Some(3), "wallet".into(), start)
    );
    assert_eq!(market.sheet, None);
    market.not_opened(&Refused::denied("this needs a press of the person"));
    says(&market, "Press again to open it.");
}

#[test]
fn the_sheet_of_an_app_says_who_made_it_what_it_asks_and_what_it_does() {
    let mut home = home_with_apps();
    let mut market = home.start();
    home.does(&mut market, opens("installed", "library"));
    for text in [
        "<Library>",
        "[Open]",
        "Verified publisher",
        "Version 1.0.0",
        "Library helps you.",
        "Trust: Local app",
        "Installed on this Home",
        "Accepts .md files",
        "Needs Storage",
        "Release signature verified",
    ] {
        says(&market, text);
    }
    says_not(&market, "Remove this app");
    home.does(&mut market, Happening::Left("sheet".into()));
    assert_eq!(market.sheet, None);
    home.does(
        &mut market,
        opens("installed", &format!("app:{:032x}:1", 7)),
    );
    for text in [
        "What it may ask for",
        "Read the picture you choose.",
        "Signed by its publisher",
        "Trust: Signature checked when it was installed",
        "[Remove this app]",
    ] {
        says(&market, text);
    }
}

#[test]
fn a_paid_app_is_marked_before_installing() {
    let mut home = home_with_apps();
    let mut paid = offer(1, true, "available");
    paid["paid"] = json!(true);
    home.is("offers", json!({"items": [paid]}));
    home.is(
        "pass",
        json!({"state": "refused", "code": "pass_not_sold", "started": false}),
    );
    let mut market = home.start();
    says(&market, "Paid app");
    says(&market, "[View]");
    says_not(&market, "[Install]");
    home.does(
        &mut market,
        opens("published", &format!("offer:{:032x}", 1)),
    );
    says(&market, "Paid app");
    says(&market, "Nobody sells the pass for this app right now.");
    says_not(&market, "[Install]");
    home.does(&mut market, yes());
    assert_eq!(home.count("install"), 0);
}

#[test]
fn install_waits_for_every_required_service_offer() {
    let mut home = home_with_apps();
    let mut app = offer(1, true, "available");
    let id = app["id"].as_str().unwrap().to_owned();
    app["needs"] = json!([{"word": "words", "here": true}, {"word": "notes", "offered": false}]);
    home.is("offers", json!({"items": [app]}));
    let mut market = home.start();
    says_not(&market, "[Install]");
    home.does(&mut market, row("published", &id, "install"));
    home.does(&mut market, opens("published", &id));
    says(&market, "[Install (off)]");
    home.does(&mut market, yes());
    assert_eq!(home.count("install"), 0);

    app["needs"][1]["offered"] = json!(true);
    home.is("offers", json!({"items": [app]}));
    home.does(&mut market, press("refresh"));
    says(&market, "[Install]");
    home.hold = vec!["install"];
    home.does(&mut market, yes());
    assert_eq!(home.count("install"), 1);
}

#[test]
fn a_service_waiting_in_inbox_cannot_be_installed_twice() {
    let mut home = home_with_apps();
    let mut service = offer(1, true, "available");
    service["service"] = json!(true);
    home.is("offers", json!({"items": [service]}));
    let mut market = home.start();
    let id = format!("offer:{:032x}", 1);
    says(&market, "Service");
    service["state"] = json!("waiting");
    home.is("offers", json!({"items": [service]}));
    home.is("install", json!({"done": false, "waiting": true}));
    home.hold = vec!["offers"];
    home.does(&mut market, row("published", &id, "install"));
    says(&market, "Review the service in Inbox.");
    says(&market, "Waiting in Inbox");
    says_not(&market, "[Install]");
    home.does(&mut market, row("published", &id, "install"));
    home.let_go(&mut market);
    says(&market, "Waiting in Inbox");
    home.does(&mut market, row("published", &id, "install"));
    home.does(&mut market, opens("published", &id));
    says(&market, "This service is waiting in Inbox.");
    says_not(&market, "[Install]");
    assert_eq!(home.count("install"), 1);
}

#[test]
fn a_webspace_of_somebody_else_says_what_is_in_it_and_where_it_is() {
    let mut home = home_with_apps();
    let mut club = offer(1, true, "available");
    club["webspace"] = json!(true);
    home.is("offers", json!({"items": [club.clone()]}));
    let mut market = home.start();
    let id = format!("offer:{:032x}", 1);
    home.does(&mut market, opens("published", &id));
    says(&market, "What is in it, and who may come");
    says_not(&market, "What it asks for");

    club["state"] = json!("installed");
    club["installed"] = json!(true);
    home.is("offers", json!({"items": [club]}));
    let mut market = home.start();
    home.does(&mut market, opens("published", &id));
    says(&market, "Open it in Library, under Spaces.");
}

#[test]
fn a_new_app_says_what_it_asks_before_anything_happens() {
    let mut home = home_with_apps();
    let mut market = home.start();
    let id = format!("offer:{:032x}", 1);
    home.does(&mut market, opens("published", &id));
    for text in [
        "<Notes>",
        "[Install]",
        "Publisher key aaaa-bbbb-cccc-dddd",
        "New publisher",
        "What it asks for",
        "Save its own data.",
        "Check that the key matches",
    ] {
        says(&market, text);
    }
    assert_eq!(home.count("install"), 0);
    home.hold = vec!["install"];
    home.does(&mut market, yes());
    says(&market, "Installing…");
    says(&market, "Home asks you about Notes.");
    // One installation at a time, and nobody presses twice.
    home.does(&mut market, row("published", &id, "install"));
    assert_eq!(home.count("install"), 1);
    assert_eq!(home.last("install"), &json!({"id": id}));

    home.is(
        "install",
        json!({"done": true, "said": "Notes is installed."}),
    );
    home.is("offers", json!({"items": [offer(1, true, "installed")]}));
    home.let_go(&mut market);
    says(&market, "Notes is installed.");
    says_not(&market, "Published by other people");
    assert_eq!(
        (home.count("installed"), market.installing.as_ref()),
        (2, None)
    );
}

#[test]
fn every_refusal_of_an_installation_is_told_in_homes_words() {
    for said in [
        "The publisher was not approved. The app was not installed.",
        "This app is no longer offered.",
        "This Home has no room for another app. Remove one first.",
        "Only the owner of this Home can install apps.",
    ] {
        let mut home = home_with_apps();
        let mut market = home.start();
        home.refuses("install", Refused::denied(said));
        home.does(
            &mut market,
            row("published", &format!("offer:{:032x}", 1), "install"),
        );
        says(&market, said);
        says(&market, "[Install]");
        assert_eq!(market.right, Right::Yes);
    }
}

#[test]
fn a_no_to_home_is_no_fault_and_changes_nothing() {
    let offered = format!("offer:{:032x}", 1);
    for (said, told) in [
        ("the person said no", "You said no."),
        (
            "the person did not answer",
            "Home asked you and got no answer.",
        ),
    ] {
        let mut home = home_with_apps();
        let mut market = home.start();
        for operation in ["install", "remove"] {
            home.refuses(operation, Refused::denied(said));
        }
        home.does(&mut market, row("published", &offered, "install"));
        says(&market, &format!("{told} Nothing was installed."));
        assert!(!market.status.as_ref().unwrap().bad);
        says(&market, "[Install]");

        let app = format!("app:{:032x}:1", 7);
        home.does(&mut market, opens("installed", &app));
        home.does(&mut market, press("remove"));
        says(&market, &format!("{told} The app stays."));
        assert!(market.app(&app).is_some());
        assert_eq!((market.right, market.removing.as_ref()), (Right::Yes, None));
        says_not(&market, said);
    }
}

#[test]
fn installed_shows_a_catalog_update_without_an_offer_and_opens_inbox() {
    let mut home = Home::new();
    let mut notes = others_app(7);
    let id = notes["id"].as_str().unwrap().to_owned();
    notes["available_version"] = json!("1.1.0");
    let start = json!({"notification_id": "app-update-available:notes"});
    notes["notification_id"] = start["notification_id"].clone();
    home.is("installed", json!({"apps": [notes], "owner": true}));
    let mut market = home.start();
    home.goes(&mut market, Place::Installed);
    says(&market, "Update available");
    home.does(&mut market, opens("installed", &id));
    says(&market, "Version 1.0.0");
    says(&market, "Version 1.1.0 is available");
    says_not(&market, "asks for more");
    says(&market, "[Open Inbox]");
    home.does(&mut market, press("update-inbox"));
    let (_, app, opened) = home.opened.pop().unwrap();
    assert_eq!(app, "inbox");
    assert_eq!(opened, start);
}

#[test]
fn an_update_keeps_the_app_and_one_that_asks_for_more_leads_to_inbox() {
    let mut home = home_with_apps();
    home.is("offers", json!({"items": [offer(1, true, "update")]}));
    let mut market = home.start();
    let id = format!("offer:{:032x}", 1);
    home.does(&mut market, opens("published", &id));
    says(&market, "[Update]");
    says(&market, "Your saved data stays.");
    let mut waits = others_app(7);
    waits["next"] = json!({"version": "2.0.0", "asks": ["Read all your notes."]});
    home.is(
        "installed",
        json!({"apps": [waits], "protected_items": false, "owner": true}),
    );
    let said = "This version asks for more. Review it in Inbox. The version you have stays.";
    home.is(
        "install",
        json!({"done": false, "review": true, "said": said}),
    );
    home.does(&mut market, yes());
    says(&market, said);
    says(&market, "Update waits for you");
    home.does(
        &mut market,
        opens("installed", &format!("app:{:032x}:1", 7)),
    );
    says(&market, "Version 2.0.0 asks for more.");
    says(&market, "Read all your notes.");
    home.does(&mut market, press("inbox"));
    assert_eq!(home.opened.pop().unwrap().1, "inbox");
}

#[test]
fn an_installed_app_shows_the_next_step_until_its_service_runs() {
    let mut home = Home::new();
    let mut app = others_app(7);
    let id = app["id"].as_str().unwrap().to_owned();
    app["service_state"] = json!("service_waiting");
    home.is("installed", json!({"apps": [app], "owner": true}));
    let mut market = home.start();
    says(&market, "Review the service in Inbox.");
    says_not(&market, "[Open]");
    home.does(&mut market, row("installed", &id, "open"));
    home.does(&mut market, opens("installed", &id));
    home.does(&mut market, yes());
    assert!(home.opened.is_empty());

    app["service_state"] = json!("service_missing");
    home.is(
        "installed",
        json!({"apps": [app], "owner": true, "lists": "2"}),
    );
    home.is("offers", json!({"items": [], "lists": "2"}));
    home.waits(&mut market, 21_000);
    says(&market, "Install the missing service in Marketplace.");
    says_not(&market, "Review the service in Inbox.");
    says_not(&market, "[Open]");

    app["service_state"] = json!("service_withdrawn");
    home.is("installed", json!({"apps": [app], "owner": true}));
    home.does(&mut market, press("refresh"));
    says(&market, "Service withdrawn. Wait for a new version.");
    says_not(&market, "[Open]");

    app["service_state"] = json!("service_not_running");
    home.is("installed", json!({"apps": [app], "owner": true}));
    home.does(&mut market, press("refresh"));
    says(&market, "Wait for the service to start. Then refresh.");
    says_not(&market, "[Open]");
    home.is("installed", json!({"apps": [others_app(7)], "owner": true}));
    home.does(&mut market, press("refresh"));
    says(&market, "[Open]");
    home.does(&mut market, yes());
    assert_eq!(home.opened.pop().unwrap().1, id);
}

#[test]
fn the_withdrawal_reason_is_shown_once_even_when_about_is_generic() {
    let mut home = Home::new();
    let mut notes = others_app(7);
    let id = notes["id"].as_str().unwrap().to_owned();
    notes["trust"] = json!("revoked");
    notes["opens"] = Json::Null;
    notes["about"] = json!("Notes app.");
    notes["withdrawal_reason"] = json!("It did lose my notes");
    home.is("installed", json!({"apps": [notes], "owner": true}));
    let mut market = home.start();
    home.does(&mut market, opens("installed", &id));
    says(&market, "It did lose my notes");
    assert_eq!(words(&market).matches("It did lose my notes").count(), 1);
}

#[test]
fn a_withdrawn_app_with_an_update_points_to_its_inbox_card_instead_of_reinstallation() {
    let mut home = Home::new();
    let mut notes = others_app(7);
    let id = notes["id"].as_str().unwrap().to_owned();
    notes["trust"] = json!("revoked");
    notes["opens"] = Json::Null;
    notes["available_version"] = json!("1.1.0");
    notes["notification_id"] = json!("app-update-available:notes");
    home.is("installed", json!({"apps": [notes], "owner": false}));
    let mut market = home.start();
    home.goes(&mut market, Place::Installed);
    says(&market, "Update available");
    home.does(&mut market, opens("installed", &id));
    says(&market, "Its publisher withdrew this app.");
    says_not(&market, "remove this one and install that one");
    says(&market, "[Open Inbox]");
    home.does(&mut market, press("update-inbox"));
    let (_, app, start) = home.opened.pop().unwrap();
    assert_eq!(app, "inbox");
    assert_eq!(
        start,
        json!({"notification_id": "app-update-available:notes"})
    );
}

#[test]
fn a_withdrawn_app_does_not_open_and_can_be_removed() {
    let mut home = home_with_apps();
    let mut withdrawn = others_app(7);
    withdrawn["trust"] = json!("revoked");
    withdrawn["opens"] = Json::Null;
    withdrawn["about"] = json!("Revoked by publisher: it had a fault");
    home.is(
        "installed",
        json!({"apps": [withdrawn], "protected_items": false, "owner": true}),
    );
    let mut market = home.start();
    let id = format!("app:{:032x}:1", 7);
    says(&market, "Withdrawn by its publisher");
    says_not(&market, "[Open]");
    home.does(&mut market, row("installed", &id, "open"));
    assert!(home.opened.is_empty());
    home.does(&mut market, opens("installed", &id));
    says(
        &market,
        "Its publisher withdrew this app. It does not open any more.",
    );
    says(&market, "it had a fault");
    says(&market, "remove this one and install that one");
    home.hold = vec!["remove"];
    home.does(&mut market, press("remove"));
    says(&market, "Removing…");
    assert_eq!(home.last("remove"), &json!({"id": id}));
    home.is(
        "remove",
        json!({"said": "The app is removed. Your saved data stays on this computer."}),
    );
    home.is(
        "installed",
        json!({"apps": [], "protected_items": false, "owner": true}),
    );
    home.let_go(&mut market);
    says(&market, "Your saved data stays on this computer.");
    says_not(&market, "Withdrawn");
}

#[test]
fn who_is_not_the_owner_reads_why_nothing_can_be_installed_or_removed() {
    let mut home = home_with_apps();
    home.is(
        "installed",
        json!({"apps": [others_app(7)], "protected_items": false, "owner": false}),
    );
    let mut market = home.start();
    home.does(
        &mut market,
        opens("published", &format!("offer:{:032x}", 1)),
    );
    says(&market, "[Install (off)]");
    says(&market, "Only the owner of this Home can install apps.");
    home.does(
        &mut market,
        opens("installed", &format!("app:{:032x}:1", 7)),
    );
    says(&market, "Only the owner of this Home can remove apps.");
}

#[test]
fn a_catalog_change_refreshes_the_open_list_and_address_question() {
    let mut home = Home::new();
    home.is(
        "installed",
        json!({"apps": [], "protected_items": true, "owner": true}),
    );
    let mut market = home.start();
    home.goes(&mut market, Place::Media);
    let items = home.count("items");
    let prices = home.count("prices");
    home.is(
        "access",
        json!({"needs": [{"host": "index.example", "purpose": "items"}], "can_allow": true}),
    );
    home.does(&mut market, Happening::ServiceChanged("catalog".into()));
    assert_eq!(home.count("items"), items + 1);
    assert_eq!(home.last("items")["kept"], false);
    assert_eq!(home.count("prices"), prices + 1);
    says(&market, "index.example");
    home.is("access", json!({"needs": [], "can_allow": true}));
    home.does(&mut market, Happening::ServiceChanged("catalog".into()));
    says_not(&market, "index.example");
}

#[test]
fn removing_the_index_clears_explore_even_while_shops_is_open() {
    let mut home = home_with_items();
    let listed = home.answer("items").unwrap();
    let mut market = home.start();
    home.goes(&mut market, Place::Media);
    says(&market, "Item 4");
    let tab = |name: &str| Happening::PageShown("tabs".into(), name.into());
    home.does(&mut market, tab("tab-shops"));
    home.is(
        "access",
        json!({"needs": [{"host": "index.example", "purpose": "items"}], "can_allow": true}),
    );
    home.is("items", json!({"state": "unreachable", "items": []}));
    home.does(&mut market, Happening::ServiceChanged("catalog".into()));
    home.does(&mut market, tab("tab-explore"));
    says_not(&market, "Item 4");
    says(&market, "index.example");
    says(&market, "film-2.mp4");
    home.is("access", json!({"needs": [], "can_allow": true}));
    home.is("items", listed);
    home.does(&mut market, Happening::ServiceChanged("catalog".into()));
    says(&market, "Item 4");
    says_not(&market, "index.example");
    home.is("items", json!({"state": "unreachable", "items": []}));
    home.is(
        "access",
        json!({"needs": [{"host": "index.example", "purpose": "items"}], "can_allow": true}),
    );
    home.does(&mut market, Happening::ServiceChanged("catalog".into()));
    says_not(&market, "Item 4");
    says(&market, "index.example");
}

/// Marketplace goes on while its window is closed, and nobody tells it then what
/// the owner decides in System. When the window opens again, items that Home may
/// not ask for any more are gone, and Allow is there. The other way round too.
#[test]
fn a_yes_that_was_taken_back_while_nobody_looked_is_seen_at_the_next_look() {
    let mut home = home_with_items();
    let listed = home.answer("items").unwrap();
    let mut market = home.start();
    home.goes(&mut market, Place::Media);
    says(&market, "Item 4");
    let looks = |home: &Home| ["items", "mine", "prices"].map(|asked| home.count(asked));
    let before = looks(&home);
    home.does(&mut market, Happening::WindowHidden);
    home.does(&mut market, Happening::WindowShown(WindowWidth::Wide));
    assert_eq!(looks(&home), before, "nothing changed");

    home.does(&mut market, Happening::WindowHidden);
    let needs = json!([{"host": "index.example", "purpose": "items"}]);
    home.is("access", json!({"needs": needs, "can_allow": true}));
    home.is("items", json!({"state": "unreachable", "items": []}));
    home.does(&mut market, Happening::WindowShown(WindowWidth::Wide));
    says_not(&market, "Item 4");
    says(&market, "index.example");
    says(&market, "film-2.mp4");

    home.does(&mut market, Happening::WindowHidden);
    home.is("access", json!({"needs": [], "can_allow": true}));
    home.is("items", listed);
    let before = home.count("items");
    home.does(&mut market, Happening::WindowShown(WindowWidth::Wide));
    says(&market, "Item 4");
    says_not(&market, "index.example");
    assert_eq!(home.count("items"), before + 1);
}

#[test]
fn shops_discards_a_list_started_before_the_index_was_removed() {
    let mut home = home_with_items();
    let mut market = home.start();
    home.goes(&mut market, Place::Media);
    home.hold.push("channels");
    home.does(
        &mut market,
        Happening::PageShown("tabs".into(), "tab-shops".into()),
    );
    home.is(
        "access",
        json!({"needs": [{"host": "index.example", "purpose": "items"}], "can_allow": true}),
    );
    home.does(&mut market, Happening::ServiceChanged("catalog".into()));
    let listed = json!({"state": "ok", "channels": [{"id": items::ledger(1), "name": "Old shop"}]});
    home.then(
        "channels",
        [
            Ok(listed.clone()),
            Ok(json!({"state": "unreachable", "channels": []})),
        ],
    );
    home.let_go(&mut market);
    says_not(&market, "Old shop");
    says(&market, "index.example");
    assert_eq!(home.count("channels"), 2);
    home.is("access", json!({"needs": [], "can_allow": true}));
    home.is("channels", listed);
    home.does(&mut market, Happening::ServiceChanged("catalog".into()));
    says(&market, "Old shop");
}

#[test]
fn a_catalog_change_only_reloads_media_while_it_is_visible() {
    let mut home = home_with_items();
    let mut market = home.start();
    for place in [Place::Discover, Place::Media] {
        home.goes(&mut market, place);
        if place == Place::Media {
            home.does(&mut market, Happening::WindowHidden);
            home.waits(&mut market, 5 * 60_000);
        }
        let before = (home.count("items"), home.count("prices"));
        home.does(&mut market, Happening::ServiceChanged("catalog".into()));
        assert_eq!((home.count("items"), home.count("prices")), before);
    }
    let before = home.count("items");
    home.does(&mut market, Happening::WindowShown(WindowWidth::Compact));
    assert_eq!(home.count("items"), before + 1);
}

#[test]
fn a_catalog_change_while_hidden_retries_media_as_soon_as_it_is_shown() {
    let mut home = home_with_items();
    let items = home.answer("items").unwrap();
    home.is("items", json!({"state": "unreachable", "items": []}));
    let mut market = home.start();
    home.goes(&mut market, Place::Media);
    home.waits(&mut market, 2_000);
    says(&market, "The market could not be reached.");

    home.does(&mut market, Happening::WindowHidden);
    home.is("items", items);
    let counts = |home: &Home| ["items", "prices", "mine"].map(|op| home.count(op));
    home.does(&mut market, Happening::ServiceChanged("catalog".into()));
    assert_eq!(counts(&home), [2, 1, 1]);
    home.does(&mut market, Happening::WindowShown(WindowWidth::Compact));
    assert_eq!(counts(&home), [3, 2, 2]);
    assert_eq!(home.last("items")["kept"], false);
    says_not(&market, "The market could not be reached.");
    says(&market, "film-1.mp4");
    home.does(&mut market, Happening::WindowShown(WindowWidth::Compact));
    assert_eq!(counts(&home), [3, 2, 2]);
}

#[test]
fn a_catalog_change_in_discover_retries_shops_on_return() {
    let mut home = home_with_items();
    home.refuses("channels", away());
    let mut market = home.start();
    home.goes(&mut market, Place::Media);
    home.does(
        &mut market,
        Happening::PageShown("tabs".into(), "tab-shops".into()),
    );
    says(&market, "The list of channels could not be reached.");
    home.goes(&mut market, Place::Discover);
    home.is("channels", json!({"state": "ok", "channels": []}));
    home.does(&mut market, Happening::ServiceChanged("catalog".into()));
    assert_eq!(home.count("channels"), 1);
    home.goes(&mut market, Place::Media);
    assert_eq!(home.count("channels"), 2);
    says_not(&market, "The list of channels could not be reached.");
}

#[test]
fn a_sheet_whose_app_went_away_says_so() {
    let mut home = home_with_apps();
    let mut market = home.start();
    home.does(&mut market, opens("installed", "library"));
    home.is(
        "installed",
        json!({"apps": [], "protected_items": false, "owner": true}),
    );
    home.does(&mut market, Happening::ServiceChanged("catalog".into()));
    says(&market, "This is no longer on the list.");
}

#[test]
fn new_apps_of_others_appear_by_themselves_and_not_while_nobody_looks() {
    let mut home = home_with_apps();
    home.is("offers", json!({"items": []}));
    let mut market = home.start();
    says_not(&market, "Published by other people");
    home.is("offers", json!({"items": [offer(2, true, "available")]}));
    home.waits(&mut market, 21_000);
    says(&market, "Published by other people");
    let before = home.count("offers");
    home.does(&mut market, Happening::WindowHidden);
    home.waits(&mut market, 10 * 60_000);
    assert_eq!(home.count("offers"), before);
    home.does(&mut market, Happening::WindowShown(WindowWidth::Compact));
    home.waits(&mut market, 1);
    assert_eq!(home.count("offers"), before + 1);
    // A Home that cannot look keeps what it found.
    let why = "Apps of other people could not be loaded. Try again.";
    home.refuses("offers", Refused::unavailable(why));
    home.waits(&mut market, 21_000);
    says(&market, "Published by other people");
    says_not(&market, why);
    // Nor does a press on Install make it an app that went away.
    home.refuses("install", Refused::unavailable(why));
    let offered = format!("offer:{:032x}", 2);
    home.does(&mut market, row("published", &offered, "install"));
    says(&market, why);
    says(&market, "Published by other people");
    says(&market, "[Install]");
}

#[test]
fn an_app_that_changed_elsewhere_in_home_is_shown_as_it_is_now() {
    let told = |apps: Json, lists: &str| json!({"apps": apps, "protected_items": false, "owner": true, "lists": lists});
    let mut home = home_with_apps();
    let mut old = others_app(7);
    home.is("installed", told(json!([old]), "1"));
    home.is("offers", json!({"items": [], "lists": "1"}));
    let mut market = home.start();
    let asked = home.count("installed");
    home.waits(&mut market, 21_000);
    assert_eq!(home.count("installed"), asked);
    // Its publisher withdraws it, and the owner removes another one in System.
    old["trust"] = json!("revoked");
    home.is("installed", told(json!([old]), "2"));
    home.is("offers", json!({"items": [], "lists": "2"}));
    says_not(&market, "Withdrawn");
    home.waits(&mut market, 21_000);
    says(&market, "Withdrawn");
    assert_eq!(home.count("installed"), asked + 1);
    home.waits(&mut market, 21_000);
    assert_eq!(home.count("installed"), asked + 1);
}

/// The answer about the offers says if the installed apps changed. Without it
/// the app asks for them, and a look that failed is made good by the next one.
#[test]
fn installed_apps_are_the_ones_of_now_while_home_cannot_look_for_offers() {
    let told = |apps: Json, lists: &str| json!({"apps": apps, "protected_items": false, "owner": true, "lists": lists});
    let mut home = Home::new();
    home.is("installed", told(json!([others_app(7)]), "1"));
    home.refuses("offers", away());
    let mut market = home.start();
    says(&market, "Notes");
    home.is("installed", told(json!([]), "2"));
    home.waits(&mut market, 21_000);
    says_not(&market, "Notes");

    home.refuses("installed", away());
    home.waits(&mut market, 21_000);
    says(&market, "did not answer");
    home.is("installed", told(json!([]), "2"));
    home.is("offers", json!({"items": [], "lists": "2"}));
    home.waits(&mut market, 21_000);
    says_not(&market, "did not answer");
    let asked = home.count("installed");
    home.waits(&mut market, 21_000);
    assert_eq!(home.count("installed"), asked);
}

#[test]
fn thousands_of_apps_and_items_come_in_parts() {
    let mut home = Home::new();
    let apps: Vec<_> = (0..6_000)
        .map(|number| app(&format!("app-{number}"), &format!("App {number:05}"), "app"))
        .collect();
    let offers: Vec<_> = (0..500)
        .map(|number| offer(number, true, "available"))
        .collect();
    home.is(
        "installed",
        json!({"apps": apps, "protected_items": true, "owner": true}),
    );
    home.is("offers", json!({"items": offers}));
    let market_items: Vec<_> = (0..5_000)
        .map(|number| items::listed(number, "video"))
        .collect();
    home.is(
        "items",
        json!({"state": "ok", "items": market_items, "at": 1_800_000_000u64}),
    );
    home.is("item", json!({"listing": items::listing(1, "available")}));
    let mut market = home.start();
    says(&market, "[See all 6000 of Installed]");
    assert!(shown(&market).len() < 100);
    home.does(&mut market, press("all-installed"));
    assert_eq!(
        (market.place, market.lists["installed"].keys.len()),
        (Place::Installed, 6_000)
    );
    let rows = view::rows(&market, "installed", 5_900, 200);
    assert_eq!((rows.len(), rows[99].key.as_str()), (100, "app-5999"));
    let version = market.lists["installed"].version;
    home.does(
        &mut market,
        Happening::Typed("search".into(), "app 0599".into()),
    );
    assert_eq!(market.lists["installed"].keys.len(), 10);
    assert!(market.lists["installed"].version > version);
    home.does(
        &mut market,
        Happening::Typed("search".into(), String::new()),
    );

    market.place = Place::Discover;
    home.goes(&mut market, Place::Media);
    says(&market, "[See all 5000 of Videos]");
    home.does(&mut market, press("all-videos"));
    home.sees(&mut market);
    assert_eq!(market.lists["videos"].keys.len(), 5_000);
    // Only what is in view is asked about, and only a few at a time.
    assert!(home.count("item") <= 60, "{}", home.count("item"));
}

#[test]
fn a_list_keeps_its_version_while_its_rows_stay_the_same() {
    let mut home = home_with_apps();
    let mut market = home.start();
    let version = market.lists["installed"].version;
    home.does(&mut market, press("refresh"));
    assert_eq!(market.lists["installed"].version, version);
    // An old request of Home for rows of another version changes nothing.
    home.does(
        &mut market,
        Happening::RowsWanted("installed".into(), version + 5, 0, 10),
    );
    assert!(market.in_view.is_empty());
}

// -- the start value -------------------------------------------------------------

#[test]
fn another_app_leads_to_the_models_or_to_one_of_them() {
    let mut home = home_with_apps();
    let mut market = home.start();
    market.started(br#"{"category":"models"}"#);
    home.settle(&mut market);
    assert_eq!((market.place, &market.sheet), (Place::Models, &None));
    let start = json!({"category": "models", "model_cid": MODEL}).to_string();
    market.started(start.as_bytes());
    assert_eq!(market.sheet, Some(Sheet::Model(MODEL.into())));
    // The same, before the list is here.
    let mut early = Market::new(0);
    early.started(start.as_bytes());
    home.settle(&mut early);
    assert_eq!(early.sheet, Some(Sheet::Model(MODEL.into())));
    for wrong in [
        "",
        "{}",
        "[]",
        r#"{"category":"apps"}"#,
        r#"{"category":"models","model_cid":"x"}"#,
        r#"{"category":"models","other":1}"#,
    ] {
        let mut market = home.start();
        market.started(wrong.as_bytes());
        assert_eq!(
            (market.place, &market.sheet),
            (Place::Discover, &None),
            "{wrong}"
        );
    }
}

// -- models ----------------------------------------------------------------------

#[test]
fn a_model_is_got_watched_and_opened_in_assistant() {
    let mut home = home_with_apps();
    let mut market = home.start();
    home.goes(&mut market, Place::Models);
    home.does(&mut market, opens("models", MODEL));
    for text in [
        "<Qwen 3>",
        "[Get]",
        "Not on this Home yet",
        "Download size: 4.00 GB",
        "Fits the memory of the computer that runs Home.",
    ] {
        says(&market, text);
    }
    let getting = |done: u64| json!({"id": MODEL, "runtime": runtime(Some("preparing"), done)});
    home.is("get-model", getting(0));
    home.then(
        "model",
        [Ok(getting(1_000_000_000)), Ok(getting(3_999_999_999))],
    );
    home.does(&mut market, yes());
    says(&market, "Getting the model…");
    says(&market, "0.00 GB of 4.00 GB · 0%");
    says_not(&market, "[Get]");
    home.waits(&mut market, 1_500);
    says(&market, "1.00 GB of 4.00 GB · 25%");
    home.waits(&mut market, 1_500);
    says(&market, "3.99 GB of 4.00 GB · 99%");
    let mut ready = runtime(Some("admitted"), 4_000_000_000);
    ready["ready"] = json!(true);
    ready["offer"] = json!(format!("model:{}", "a".repeat(64)));
    home.is("model", json!({"id": MODEL, "runtime": ready.clone()}));
    home.waits(&mut market, 1_500);
    says(&market, "Available on this Home");
    says(&market, "[Open in Assistant]");
    // Nothing moves any more, so nobody looks again.
    let looks = home.count("model");
    home.waits(&mut market, 60_000);
    assert_eq!(home.count("model"), looks);
    ready["kept"] = json!(true);
    home.is("keep-model", json!({"id": MODEL, "runtime": ready.clone()}));
    home.does(&mut market, yes());
    assert_eq!(home.last("keep-model"), &json!({"id": MODEL, "keep": true}));
    let (press, app, start) = home.opened.pop().unwrap();
    assert_eq!((press, app.as_str()), (Some(home.press), "assistant"));
    assert_eq!(
        start,
        json!({"model_cid": MODEL, "offer_id": format!("model:{}", "a".repeat(64))})
    );
    // A model that is kept opens at once.
    home.is("model", json!({"id": MODEL, "runtime": ready}));
    home.does(&mut market, opens("models", MODEL));
    home.does(&mut market, yes());
    assert_eq!((home.count("keep-model"), home.opened.len()), (1, 1));
}

/// The owner removes a model in System while Marketplace stands beside it or behind it.
#[test]
fn a_model_that_was_removed_elsewhere_can_be_got_again() {
    let mut home = home_with_apps();
    let list = |runtime| json!({"state": "verified", "models": [model(runtime)]});
    let one = |runtime| json!({"id": MODEL, "runtime": runtime});
    let mut here = runtime(Some("admitted"), 4_000_000_000);
    here["ready"] = json!(true);
    here["offer"] = json!(format!("model:{}", "a".repeat(64)));
    home.is("models", list(here.clone()));
    home.is("model", one(here.clone()));
    let mut market = home.start();
    home.goes(&mut market, Place::Models);
    home.does(&mut market, opens("models", MODEL));
    says(&market, "[Open in Assistant]");
    home.does(&mut market, Happening::Left("sheet".into()));
    // It opens again: Home is asked how the model is now.
    home.is("model", one(runtime(None, 0)));
    home.does(&mut market, opens("models", MODEL));
    says_not(&market, "Available on this Home");
    says(&market, "[Get]");
    home.does(&mut market, Happening::Left("sheet".into()));
    // The person comes back to the window: the rows say it too, without a press.
    home.is("models", list(here));
    home.does(&mut market, Happening::WindowHidden);
    home.does(&mut market, Happening::WindowShown(WindowWidth::Wide));
    says(&market, "On this Home");
    home.is("models", list(runtime(None, 0)));
    home.does(&mut market, Happening::WindowHidden);
    home.does(&mut market, Happening::WindowShown(WindowWidth::Wide));
    says_not(&market, "On this Home");
    // A look that Home does not answer is made again, and its answer counts.
    home.refuses("model", Refused::unavailable("Home is busy"));
    home.does(&mut market, opens("models", MODEL));
    let looks = home.count("model");
    home.is("model", one(runtime(Some("preparing"), 1_000_000_000)));
    home.waits(&mut market, 3_000);
    assert!(home.count("model") > looks);
    says(&market, "1.00 GB of 4.00 GB · 25%");
}

/// The list was asked for before the press and answers after it.
#[test]
fn a_late_list_does_not_take_back_what_a_press_did() {
    let mut home = home_with_apps();
    let one = |state, done| json!({"id": MODEL, "runtime": runtime(state, done)});
    let old = json!({"state": "verified", "models": [model(runtime(None, 0))]});
    home.is("models", old.clone());
    home.is("model", one(None, 0));
    let mut market = home.start();
    home.goes(&mut market, Place::Models);
    home.does(&mut market, opens("models", MODEL));
    market.happened(None, Happening::ServiceChanged("catalog".into()));
    let asked = |ask: &Ask| {
        matches!(
            ask,
            Ask::Catalog {
                want: Want::Models,
                ..
            }
        )
    };
    let place = market.asks.iter().position(asked).unwrap();
    market.asks.remove(place);
    home.is("get-model", one(Some("preparing"), 0));
    home.does(&mut market, yes());
    says(&market, "Getting the model…");
    market.answered(Want::Models, Ok(old));
    says(&market, "Getting the model…");
}

#[test]
fn a_model_can_be_stopped_and_every_refusal_is_told() {
    let mut home = home_with_apps();
    home.is(
        "models",
        json!({"state": "verified", "models": [model(runtime(Some("preparing"), 5))]}),
    );
    home.is(
        "model",
        json!({"id": MODEL, "runtime": runtime(Some("preparing"), 6)}),
    );
    let mut market = home.start();
    home.goes(&mut market, Place::Models);
    says(&market, "Getting it…");
    home.does(&mut market, opens("models", MODEL));
    home.is(
        "stop-model",
        json!({"id": MODEL, "runtime": runtime(Some("cancelled"), 6)}),
    );
    home.does(&mut market, Happening::Left("getting".into()));
    says(&market, "Stopped before finishing");
    says(&market, "[Try again]");
    let said = "Not enough free disk space on this Home: this needs 4.0 GB plus 2 GB kept free. Free some space, then select Get again.";
    home.refuses("get-model", Refused::conflict(said));
    home.does(&mut market, yes());
    says(&market, said);
    says(&market, "[Refresh]");
    home.does(&mut market, Happening::ServiceChanged("catalog".into()));
    says(&market, said);
    says(&market, "[Refresh]");
    home.does(&mut market, press("look"));
    says_not(&market, said);
}

#[test]
fn a_model_that_does_not_fit_cannot_be_got() {
    let mut home = home_with_apps();
    let mut large = model(runtime(None, 0));
    large["fits"] = json!("insufficient");
    home.is("models", json!({"state": "verified", "models": [large]}));
    let mut market = home.start();
    home.goes(&mut market, Place::Models);
    says(&market, "Needs more memory");
    home.does(&mut market, opens("models", MODEL));
    says(&market, "[Get (off)]");
    home.does(&mut market, yes());
    assert_eq!(home.count("get-model"), 0);
}

#[test]
fn a_model_that_is_looked_at_in_vain_waits_for_the_person() {
    let mut home = home_with_apps();
    home.is(
        "models",
        json!({"state": "verified", "models": [model(runtime(Some("preparing"), 5))]}),
    );
    home.refuses("model", away());
    let mut market = home.start();
    home.goes(&mut market, Place::Models);
    home.does(&mut market, opens("models", MODEL));
    home.waits(&mut market, 3 * 60_000);
    says(&market, "The state of this model is not known right now.");
    let looks = home.count("model");
    assert!((5..=12).contains(&looks), "{looks}");
    home.waits(&mut market, 3 * 60_000);
    assert_eq!(home.count("model"), looks);
    home.is(
        "model",
        json!({"id": MODEL, "runtime": runtime(Some("verifying"), 5)}),
    );
    home.does(&mut market, press("look"));
    says(&market, "Checking model files…");
}

#[test]
fn finishing_that_never_ends_offers_another_try() {
    let mut home = home_with_apps();
    let mut finishing = runtime(Some("admitted"), 4_000_000_000);
    finishing["work"]["finishing"] = json!(true);
    home.is(
        "models",
        json!({"state": "verified", "models": [model(finishing.clone())]}),
    );
    home.is("model", json!({"id": MODEL, "runtime": finishing}));
    let mut market = home.start();
    home.goes(&mut market, Place::Models);
    home.does(&mut market, opens("models", MODEL));
    says(&market, "Finishing setup…");
    says_not(&market, "[Try again]");
    home.waits(&mut market, 130_000);
    says(&market, "The model service is not available.");
    says(&market, "[Try again]");
}

#[test]
fn a_shared_model_says_where_words_go_before_it_opens() {
    let mut home = home_with_apps();
    let id = "remote:grant1:model:1";
    home.is("shared-models", json!({"models": [{"id": id, "name": "Large", "owner": "Ana",
        "ends_at": 1_800_000_000u64, "facts": [{"term": "What you write goes to", "value": "Ana"}]}],
        "unreachable": 1}));
    let mut market = home.start();
    assert_eq!(home.count("shared-models"), 0);
    home.goes(&mut market, Place::Models);
    says(&market, "Shared by Ana");
    says(&market, "1 approved service is not reachable right now.");
    home.does(&mut market, opens("shared", id));
    says(&market, "What you write goes to: Ana");
    says(&market, "Access ends ");
    home.does(&mut market, yes());
    assert_eq!(home.opened.pop().unwrap().2, json!({"offer_id": id}));
    home.does(&mut market, row("shared", id, "open"));
    assert_eq!(home.opened.pop().unwrap().1, "assistant");
}

#[test]
fn a_list_of_models_that_home_does_not_trust_is_not_shown() {
    let mut home = home_with_apps();
    home.is("models", json!({"state": "unavailable", "models": []}));
    let mut market = home.start();
    home.goes(&mut market, Place::Models);
    says(&market, "Models are not available right now.");
}

// -- the owner's yes to an address -------------------------------------------------

#[test]
fn an_address_is_allowed_by_the_owner_and_never_by_the_app() {
    let mut home = home_with_apps();
    home.is("access", json!({"needs": [
        {"host": "index.example", "purpose": "items"}, {"host": "rpc.example", "purpose": "purchases"},
        {"host": "rpc2.example", "purpose": "purchases"}, {"host": "apps.example", "purpose": "apps"}],
        "can_allow": true}));
    let mut market = home.start();
    says(&market, "Marketplace needs your permission to show other people's items from index.example, and to check prices and purchases at rpc.example and rpc2.example, and to get apps from apps.example.");
    home.refuses(
        "allow-access",
        Refused::denied("Nothing was changed. Confirm with an owner's passkey to allow this."),
    );
    home.does(&mut market, press("allow"));
    says(&market, "Nothing was changed.");
    says(&market, "[Allow]");
    assert_eq!(home.last("allow-access"), &json!({}));
    home.refuses("allow-access", Refused::denied("the person said no"));
    home.does(&mut market, press("allow"));
    says(&market, "You said no. Nothing was allowed.");
    says(&market, "[Allow]");
    home.is("allow-access", json!({}));
    home.is("access", json!({"needs": [], "can_allow": true}));
    home.does(&mut market, press("allow"));
    says_not(&market, "needs your permission");
}

#[test]
fn who_cannot_allow_an_address_gets_no_button() {
    let mut home = home_with_apps();
    home.is(
        "access",
        json!({"needs": [{"host": "index.example", "purpose": "items"}], "can_allow": false}),
    );
    let mut market = home.start();
    says(
        &market,
        "An owner of this Home can allow it in Marketplace.",
    );
    says_not(&market, "[Allow]");
    home.does(&mut market, press("allow"));
    assert_eq!(home.count("allow-access"), 0);
}

// -- protected items ----------------------------------------------------------------

fn home_with_items() -> Home {
    let mut home = Home::new();
    let mut apps = vec![app("creator", "Creator", "app")];
    apps.push(app("library", "Library", "app"));
    home.is(
        "installed",
        json!({"apps": apps, "protected_items": true, "owner": true}),
    );
    let mine = [
        items::held(1, "creator"),
        items::held(2, "purchased"),
        items::held(3, "available"),
    ];
    home.is("mine", json!({"listings": mine, "truncated": false}));
    let market = [
        items::listed(4, "video"),
        items::listed(5, "document"),
        items::listed(1, "video"),
    ];
    home.is(
        "items",
        json!({"state": "ok", "items": market, "at": 1_800_000_000u64}),
    );
    home.is(
        "item",
        json!({"listing": items::listing(4, "available"), "at": 1_800_000_000u64}),
    );
    home
}

fn key(number: u32) -> String {
    crate::media::asset(&items::ledger(number), &format!("0x{:x}", number + 1))
}

fn mint(number: u32) -> String {
    format!("{number:064x}")
}

#[test]
fn media_is_there_only_when_home_has_it_turned_on() {
    let mut home = home_with_apps();
    let mut market = home.start();
    assert!(!view::places(&market).contains(&Place::Media));
    home.goes(&mut market, Place::Media);
    assert_eq!(market.place, Place::Discover);
    assert_eq!((home.count("items"), home.count("mine")), (0, 0));
    let mut home = home_with_items();
    let mut market = home.start();
    home.goes(&mut market, Place::Media);
    assert_eq!((home.count("items"), home.count("channels")), (1, 0));
    home.is(
        "installed",
        json!({"apps": [], "protected_items": false, "owner": true}),
    );
    home.does(&mut market, press("refresh"));
    assert_eq!(market.place, Place::Discover);
}

#[test]
fn a_card_says_what_it_is_what_it_costs_and_what_can_be_done() {
    let mut home = home_with_items();
    home.is("facts", json!({"facts": [{"id": items::FOLDER, "name": "The real title", "picture": "catalog/cover/x"}]}));
    let mut market = home.start();
    home.goes(&mut market, Place::Media);
    says(&market, "Listed by you");
    says(&market, "In your Library");
    says(&market, "The real title");
    says(&market, "$1");
    says(&market, "[Share]");
    // This Home's own item is there once, though the market lists it too... by
    // another name, because the market does not know the copy.
    home.does(&mut market, row("videos", &mint(2), "open"));
    let (_, app, start) = home.opened.pop().unwrap();
    assert_eq!(
        (app.as_str(), start),
        ("elacity-player", json!({"mint_id": mint(2)}))
    );
    home.is("copy", json!({"done": {"mint_id": mint(2)}}));
    home.does(&mut market, row("videos", &mint(2), "download"));
    says(&market, "Saved to your Library");
    home.does(&mut market, row("videos", &mint(1), "share"));
    says(
        &market,
        "Anyone with this link can add your listing and buy a copy.",
    );
    says(&market, &format!("elastos://{}", items::FOLDER));
    let copies = shown(&market)
        .into_iter()
        .find_map(|element| match element.body {
            Body::Button(button) => button.copies,
            _ => None,
        });
    assert_eq!(copies, Some(format!("elastos://{}", items::FOLDER)));
}

#[test]
fn a_price_stays_readable_when_a_later_look_at_the_coins_fails() {
    let mut home = home_with_items();
    let mut market = home.start();
    home.goes(&mut market, Place::Media);
    says(&market, "$1");
    says_not(&market, "units");
    let asked = home.count("prices");
    home.refuses("prices", away());
    home.does(&mut market, press("refresh"));
    assert_eq!(home.count("prices"), asked + 1);
    says(&market, "$1");
    says_not(&market, "units");
}

#[test]
fn an_item_of_this_home_is_bought_after_its_price_was_shown() {
    let mut home = home_with_items();
    home.is(
        "item",
        json!({"listing": items::listing(3, "available"), "at": 1_800_000_000u64}),
    );
    let mut market = home.start();
    home.goes(&mut market, Place::Media);
    home.does(&mut market, row("videos", &mint(3), "buy"));
    for text in [
        "[Buy]",
        "What you pay",
        "$1 (1 USDC)",
        "One copy, of 5 still listed",
        "Sold by 0x111111...111111",
    ] {
        says(&market, text);
    }
    assert_eq!(home.count("buy"), 0);
    let wait = |stage: &str, person: bool| {
        Ok(
            json!({"refused": {"buy_progress": {"schema": "elastos.protected-content.buy-progress/v1",
            "stage": stage, "resumable": true, "awaits_person": person, "connector_id": "MetaMask"}}}),
        )
    };
    home.then(
        "buy",
        [
            wait("purchase_approval", true),
            wait("chain_settlement", false),
            Ok(json!({"done": {"mint_id": mint(3)}})),
        ],
    );
    home.does(&mut market, yes());
    assert_eq!(home.last("buy"), &json!({"mint_id": mint(3)}));
    says(&market, "Approve this purchase in MetaMask.");
    home.does(&mut market, row("videos", &mint(3), "wallet"));
    assert_eq!(home.opened.pop().unwrap().1, "wallet");
    // The purchase goes on while nobody looks.
    home.does(&mut market, Happening::WindowHidden);
    home.waits(&mut market, 4_000);
    says(&market, "Your purchase is being confirmed.");
    home.waits(&mut market, 4_000);
    says(&market, "Bought. The item is in your Library.");
    assert_eq!((home.count("buy"), market.buying.len()), (3, 0));
}

#[test]
fn a_purchase_ends_with_what_is_true() {
    let progress = |stage: &str| {
        json!({"refused": {"buy_progress": {
        "schema": "elastos.protected-content.buy-progress/v1", "stage": stage, "resumable": false,
        "awaits_person": false}}})
    };
    let start = |answer: Json| {
        let mut home = home_with_items();
        home.is(
            "item",
            json!({"listing": items::listing(3, "available"), "at": 1_800_000_000u64}),
        );
        let mut market = home.start();
        home.goes(&mut market, Place::Media);
        home.is("buy", answer);
        home.does(&mut market, row("videos", &mint(3), "buy"));
        home.does(&mut market, yes());
        (home, market)
    };
    let (mut home, mut market) = start(progress("declined"));
    says(&market, "You declined this in your wallet.");
    says(&market, "[Buy again]");
    home.is(
        "mine",
        json!({"listings": [items::held(3, "purchased")], "truncated": false}),
    );
    home.does(&mut market, press("refresh"));
    home.sees(&mut market);
    assert!(!market.buying.contains_key(&mint(3)));
    says_not(&market, "You declined this in your wallet.");
    says_not(&market, "[Buy again]");
    says(&market, "[Open]");
    says(&market, "[Download]");
    assert_eq!(home.count("buy"), 1);

    let (mut home, mut market) = start(progress("declined"));
    home.waits(&mut market, 60_000);
    assert_eq!(home.count("buy"), 1);
    home.does(&mut market, row("videos", &mint(3), "buy"));
    home.does(&mut market, yes());
    assert_eq!(home.count("buy"), 2);
    let (_, market) = start(progress("chain_settlement"));
    says(&market, "The purchase did not finish.");
    let (_, market) = start(json!({"refused": {"code": "custody_elsewhere"}}));
    says(
        &market,
        "Nothing was paid. This item’s pool cannot be reached",
    );
}

#[test]
fn a_purchase_that_takes_too_long_is_still_homes() {
    let mut home = home_with_items();
    home.is(
        "item",
        json!({"listing": items::listing(3, "available"), "at": 1_800_000_000u64}),
    );
    let mut market = home.start();
    home.goes(&mut market, Place::Media);
    home.is(
        "buy",
        json!({"refused": {"buy_progress": {"schema": "elastos.protected-content.buy-progress/v1",
        "stage": "chain_settlement", "resumable": true, "awaits_person": false}}}),
    );
    home.does(&mut market, row("videos", &mint(3), "buy"));
    home.does(&mut market, yes());
    home.waits(&mut market, 16 * 60_000);
    says(
        &market,
        "This purchase is still settling. Press Check status to look at it again.",
    );
    // It keeps its place: nobody can press Buy beside it.
    assert_eq!(market.buying.len(), 1);
    says(&market, "[Check status]");
    let card = view::card(&market, market.item(&mint(3)).unwrap());
    let buttons: Vec<_> = card.buttons.iter().map(|button| &button.id).collect();
    assert_eq!(buttons, ["check"]);
    let asked = home.count("buy");
    assert!((200..=230).contains(&asked), "{asked}");
    home.waits(&mut market, 16 * 60_000);
    assert_eq!(home.count("buy"), asked);
    home.does(&mut market, row("videos", &mint(3), "check"));
    assert_eq!(home.count("buy"), asked + 1);
    says(&market, "Your purchase is being confirmed.");
    market = home.start();
    home.goes(&mut market, Place::Media);
    // After a new start Home says that one is under way, and a press goes on.
    let mut going = items::held(3, "available");
    going["purchase_in_flight"] = json!(true);
    home.is("mine", json!({"listings": [going], "truncated": false}));
    home.is("buy", json!({"done": {}}));
    home.does(&mut market, press("refresh"));
    home.sees(&mut market);
    says(&market, "A purchase of this is already under way.");
    home.does(&mut market, row("videos", &mint(3), "continue"));
    says(&market, "Bought. The item is in your Library.");
}

#[test]
fn an_item_of_the_market_is_bought_from_the_seller_and_on_the_terms_shown() {
    let mut home = home_with_items();
    let mut listing = items::listing(4, "available");
    let other = items::ledger(99);
    listing["offers"] = json!([
        items::offer(items::SELLER, "0xf4240"),
        items::offer(&other, "0x1e8480")
    ]);
    home.is("item", json!({"listing": listing, "at": 1_800_000_000u64}));
    let mut market = home.start();
    home.goes(&mut market, Place::Media);
    says(&market, "[Buy]");
    home.does(&mut market, row("videos", &key(4), "buy"));
    says(&market, "[Buy from 0x111111...111111 for $1]");
    says(&market, "[Buy from 0x000000...000063 for $2]");
    // The seller changes the price: nothing is bought, the new one is shown.
    home.is(
        "buy",
        json!({"refused": {"code": "terms_changed", "current": items::offer(&other, "0x2dc6c0")}}),
    );
    home.does(&mut market, press(&format!("buy-{other}")));
    assert_eq!(home.last("buy")["agreed"]["price"], "0x1e8480");
    assert_eq!(home.last("buy")["seller"], other);
    says(&market, "The seller changed the terms. Review and confirm.");
    says(&market, "new terms");
    // Another purchase is recorded: only that one can go on, on its own terms.
    home.is("buy", json!({"refused": {"code": "attempt_in_progress", "current": items::offer(items::SELLER, "0x5")}}));
    home.does(&mut market, press(&format!("buy-{other}")));
    assert_eq!(home.last("buy")["agreed"]["price"], "0x2dc6c0");
    says(&market, "Another purchase of this item is in progress");
    says(&market, "[Continue the purchase from 0x111111...111111]");
    let before = home.count("buy");
    home.does(&mut market, press(&format!("buy-{other}")));
    assert_eq!(home.count("buy"), before);
    let done = json!({"done": {"schema": "elastos.marketplace.buy-offer-complete/v1", "item": items::item(4),
        "asset_uri": format!("elastos://{}", items::FOLDER), "adoption": "pending"}});
    home.is("buy", done);
    home.does(&mut market, press(&format!("buy-{}", items::SELLER)));
    assert_eq!(home.last("buy")["agreed"]["price"], "0x5");
    says(
        &market,
        "Bought. Use Download copy to add it to your Library here.",
    );
    // The button that this names is there, and nothing more to buy.
    says(&market, "You own this.");
    says(&market, "[Download copy]");
    says_not(&market, "[Buy from");
    // An offer that ended stays readable, without a button.
    home.does(&mut market, row("videos", &key(4), "buy"));
    home.is(
        "buy",
        json!({"refused": {"code": "terms_changed", "current": null}}),
    );
    home.does(&mut market, press(&format!("buy-{other}")));
    says(&market, "This offer is no longer available");
    says_not(&market, "[Buy from 0x000000...000063");
}

#[test]
fn each_answer_about_an_item_gives_its_row_one_thing_to_do() {
    let see = |answer: Json| {
        let mut home = home_with_items();
        home.is("mine", json!({"listings": [], "truncated": false}));
        home.is(
            "items",
            json!({"state": "ok", "items": [items::listed(4, "video")], "at": 1_800_000_000u64}),
        );
        home.is("item", answer);
        let mut market = home.start();
        home.goes(&mut market, Place::Media);
        (home, market)
    };
    let with = |change: &dyn Fn(&mut Json)| {
        let mut listing = items::listing(4, "available");
        change(&mut listing);
        json!({"listing": listing, "at": 1_800_000_000u64})
    };
    let (_, market) = see(with(&|_| {}));
    says(&market, "[Buy]");
    let (mut home, mut market) = see(with(&|listing| {
        listing["access_state"] = json!("purchased")
    }));
    says_not(&market, "[Buy]");
    home.is(
        "copy",
        json!({"done": {"mint_id": mint(4), "content_kind": "object"}}),
    );
    home.does(&mut market, row("videos", &key(4), "open"));
    assert_eq!(home.last("copy")["item"]["ledger"], items::ledger(4));
    assert_eq!(home.opened.pop().unwrap().1, "elacity-reader");
    let (_, market) = see(with(&|listing| {
        listing["access_state"] = json!("purchased");
        listing["asset"]["readability"] = json!("foreign");
    }));
    says(&market, "Opens on ela.city");
    let (_, market) = see(with(&|listing| {
        listing["access_state"] = json!("purchased");
        listing["no_reachable_holder"] = json!(true);
    }));
    says(&market, "No copy is available from a reachable Home.");
    let (mut home, mut market) = see(with(&|listing| {
        listing["access_unknown"] = json!(true);
        listing["access_subject"] = Json::Null;
    }));
    says(&market, "[Create an address]");
    home.does(&mut market, row("videos", &key(4), "wallet"));
    assert_eq!(home.opened.pop().unwrap().1, "wallet");
    let (mut home, mut market) = see(with(&|listing| listing["access_unknown"] = json!(true)));
    says(&market, "[View]");
    home.does(&mut market, row("videos", &key(4), "view"));
    says(&market, "Offers");
    let (_, market) = see(with(&|listing| {
        listing["custody_route"] = json!("unresolved")
    }));
    says(&market, "Add the pool in Custody.");
    says_not(&market, "[Buy]");
    let (_, market) = see(json!({"code": "no_holder"}));
    says(&market, "Unavailable");
    let (mut home, mut market) = see(json!({"code": "unavailable"}));
    says(&market, "[Try again]");
    home.is("item", with(&|_| {}));
    home.does(&mut market, row("videos", &key(4), "again"));
    says(&market, "[Buy]");
}

#[test]
fn an_item_that_is_not_final_says_when_it_will_be() {
    let day = 1_800_000_000u64;
    let mut home = home_with_items();
    let mut new = items::listed(4, "video");
    new["publishedAt"] = json!(day - 300);
    home.is("mine", json!({"listings": [], "truncated": false}));
    home.is(
        "items",
        json!({"state": "ok", "items": [new], "at": day, "wait": 1_200}),
    );
    home.is(
        "item",
        json!({"code": "pending_finality", "ready_at": day + 1_000, "at": day}),
    );
    let mut market = home.start();
    home.goes(&mut market, Place::Media);
    says(&market, "Confirming on Base · ready in about 15 min");
    says_not(&market, "[Buy]");
    home.is(
        "item",
        json!({"listing": items::listing(4, "available"), "at": day + 900}),
    );
    home.waits(&mut market, 16 * 60_000);
    says(&market, "[Buy]");
}

#[test]
fn a_link_leads_to_the_offers_or_adds_an_older_listing() {
    let mut home = home_with_items();
    let mut market = home.start();
    home.goes(&mut market, Place::Media);
    let send = |text: &str| {
        let value = Value::Text(text.into());
        Happening::FormSent(
            "add".into(),
            vec![FormValue {
                id: "link".into(),
                value,
            }],
        )
    };
    home.does(&mut market, send("https://example.com"));
    says(&market, "That does not look like a listing link.");
    let asked = home.count("item");
    let link = format!("ipfs://{}/metadata.json", items::FOLDER);
    home.does(&mut market, send(&link));
    assert_eq!(home.count("item"), asked + 1);
    assert_eq!(
        home.last("item"),
        &json!({"start": {"token_uri": format!("ipfs://{}", items::FOLDER)}})
    );
    says(&market, "<Item 4>");
    home.does(&mut market, Happening::Left("sheet".into()));
    home.is("item", json!({"code": "legacy_listing"}));
    home.is("add-item", json!({"done": {}}));
    home.does(&mut market, send(&link));
    assert_eq!(
        home.last("add-item"),
        &json!({"link": format!("elastos://{}", items::FOLDER)})
    );
    says(&market, "Listing added.");
    home.is("item", json!({"code": "not_a_listing"}));
    home.does(&mut market, send(&link));
    says(&market, "That link isn’t a listing.");
}

#[test]
fn a_market_nobody_reaches_is_not_an_empty_one() {
    let mut home = home_with_items();
    home.is(
        "items",
        json!({"state": "unreachable", "items": [], "at": 1_800_000_000u64}),
    );
    let mut market = home.start();
    home.goes(&mut market, Place::Media);
    says(&market, "Loading the market…");
    home.waits(&mut market, 2_000);
    assert_eq!(home.count("items"), 2);
    says(&market, "The market could not be reached.");
    says_not(&market, "film-1.mp4");
    home.does(
        &mut market,
        Happening::PageShown("tabs".into(), "tab-mine".into()),
    );
    says(&market, "film-1.mp4");
    says_not(&market, "film-2.mp4");
    home.does(&mut market, press("creator"));
    assert_eq!(home.opened.pop().unwrap().1, "creator");
    home.does(
        &mut market,
        Happening::PageShown("tabs".into(), "tab-explore".into()),
    );
    home.is(
        "items",
        json!({"state": "needs-yes", "items": [], "at": 1_800_000_000u64}),
    );
    home.does(&mut market, press("market-again"));
    says(&market, "Other people’s items need your approval.");
    says(&market, "film-1.mp4");
}

#[test]
fn filter_and_order_show_what_the_person_picked() {
    let mut home = home_with_items();
    let mut cheap = items::listed(6, "video");
    cheap["price"] = json!("9");
    cheap["displayName"] = json!("A first one");
    let market_items = [
        items::listed(4, "video"),
        cheap,
        items::listed(5, "document"),
    ];
    home.is(
        "items",
        json!({"state": "ok", "items": market_items, "at": 1_800_000_000u64}),
    );
    let mut market = home.start();
    home.goes(&mut market, Place::Media);
    says(&market, "All 6");
    says(&market, "Videos 5");
    home.does(
        &mut market,
        Happening::Chosen("order".into(), vec!["price-up".into()]),
    );
    assert_eq!(market.lists["videos"].keys[0], key(6));
    home.does(
        &mut market,
        Happening::Chosen("order".into(), vec!["price-down".into()]),
    );
    assert_eq!(market.lists["videos"].keys.last().unwrap(), &key(6));
    home.does(
        &mut market,
        Happening::Chosen("order".into(), vec!["title".into()]),
    );
    assert_eq!(market.lists["videos"].keys[0], key(6));
    home.does(
        &mut market,
        Happening::Chosen("kind".into(), vec!["documents".into()]),
    );
    assert_eq!(market.lists.keys().collect::<Vec<_>>(), [&"documents"]);
    home.does(
        &mut market,
        Happening::Chosen("kind".into(), vec!["images".into()]),
    );
    says(&market, "This shelf holds nothing of the kind you picked.");
    home.does(&mut market, press("whole-shelf"));
    says(&market, "Videos");
}

#[test]
fn channels_say_what_the_person_has_there() {
    let mut home = home_with_items();
    let channel = |number: u32, name: &str| {
        json!({"id": items::ledger(number), "name": name, "about": "Films",
        "kinds": ["music-video"], "items": number, "picture": null})
    };
    home.is("channels", json!({"state": "ok", "channels": [channel(1, "One"), channel(2, ""), channel(3, "Three"), {"id": "x"}]}));
    home.is(
        "channel-access",
        json!({"channels": [{"id": items::ledger(1), "state": "administrator"},
        {"id": items::ledger(2), "state": "subscribed"}]}),
    );
    let mut market = home.start();
    home.goes(&mut market, Place::Media);
    home.does(
        &mut market,
        Happening::PageShown("tabs".into(), "tab-shops".into()),
    );
    assert_eq!(market.tab, Tab::Shops);
    says(&market, "One | Films | 1 item · Music Video | Yours");
    says(&market, "0x000000...000002");
    says(&market, "Subscribed");
    // Home had no answer about the third one. It does not say "Checking…" for ever.
    says(&market, "Access unknown");
    says_not(&market, "Checking…");
    home.hold = vec!["channel-access"];
    home.does(&mut market, press("refresh"));
    says(&market, "Checking…");
    home.let_go(&mut market);
    says(&market, "Access unknown");
    home.is("channels", json!({"state": "needs-yes", "channels": []}));
    home.does(&mut market, press("refresh"));
    says(&market, "Channels need your approval");
    home.is("channels", json!({"state": "unreachable", "channels": []}));
    home.does(&mut market, press("channels-again"));
    says(&market, "The list of channels could not be reached.");
}

#[test]
fn no_word_on_any_screen_is_one_of_the_trade() {
    let home = |mut home: Home| {
        let mut all = String::new();
        let mut market = home.start();
        for place in Place::ALL {
            home.goes(&mut market, place);
            all += &words(&market);
            let keys: Vec<_> = market
                .lists
                .iter()
                .flat_map(|(id, list)| {
                    list.keys
                        .iter()
                        .map(|key| (id.to_string(), key.clone()))
                        .collect::<Vec<_>>()
                })
                .collect();
            for (list, key) in keys {
                home.does(&mut market, opens(&list, &key));
                all += &words(&market);
                home.does(&mut market, Happening::Left("sheet".into()));
            }
        }
        all.to_lowercase()
    };
    let mut items = home_with_items();
    items.is("copy", json!({"refused": {}}));
    for words in [home(home_with_apps()), home(items)] {
        for word in [
            "internet", "network", "carrier", " did ", "did:", "capsule", "runtime", "provider",
        ] {
            assert!(!words.contains(word), "{word:?} is in:\n{words}");
        }
    }
}

/// The screens that `scripts/sealed-marketplace-screens.test.mjs` draws in
/// Home's own page. When this fails the screens have changed: run it with
/// `ELASTOS_SCREENS=print` and `--nocapture`, and keep the line it prints as
/// `screens.json`.
#[test]
fn the_screens_that_the_page_test_draws_are_the_ones_of_now() {
    let mut told = serde_json::Map::new();
    let mut keep = |name: &str, market: &Market| {
        let elements = shown(market);
        let rows: serde_json::Map<_, _> = elements
            .iter()
            .filter_map(|element| match &element.body {
                Body::Rows(rows) if rows.total > 0 => {
                    let rows = view::rows(market, &element.id, 0, rows.total.min(60));
                    Some((element.id.clone(), json!(rows)))
                }
                _ => None,
            })
            .collect();
        told.insert(name.into(), json!({"elements": elements, "rows": rows}));
    };
    let mut home = home_with_apps();
    let mut withdrawn = others_app(8);
    withdrawn["name"] = json!("Old notes");
    withdrawn["trust"] = json!("revoked");
    withdrawn["opens"] = Json::Null;
    let mut apps = vec![
        app("library", "Library", "app"),
        app("wallet", "Wallet", "app"),
        app("documents", "Documents", "viewer"),
        others_app(7),
        withdrawn,
    ];
    apps.extend(
        (0..12).map(|number| app(&format!("tool-{number}"), &format!("Tool {number}"), "app")),
    );
    home.is(
        "installed",
        json!({"apps": apps, "protected_items": false, "owner": true}),
    );
    let needs = json!([{"host": "index.example", "purpose": "items"}]);
    home.is("access", json!({"needs": needs, "can_allow": true}));
    home.is(
        "model",
        json!({"id": MODEL, "runtime": runtime(Some("preparing"), 1_000_000_000)}),
    );
    home.is(
        "models",
        json!({"state": "verified", "models": [model(runtime(Some("preparing"), 5))]}),
    );
    let mut market = home.start();
    keep("discover", &market);
    home.does(
        &mut market,
        opens("published", &format!("offer:{:032x}", 1)),
    );
    keep("offer", &market);
    home.does(
        &mut market,
        opens("installed", &format!("app:{:032x}:1", 7)),
    );
    keep("app", &market);
    home.goes(&mut market, Place::Models);
    home.does(&mut market, opens("models", MODEL));
    home.waits(&mut market, 1_500);
    keep("model", &market);

    let mut home = home_with_items();
    home.is(
        "facts",
        json!({"facts": [{"id": items::FOLDER, "name": "", "picture": "catalog/cover/one"}]}),
    );
    let mut market = home.start();
    home.goes(&mut market, Place::Media);
    keep("media", &market);
    home.does(&mut market, row("videos", &key(4), "buy"));
    keep("listing", &market);
    goods::more_screens(&mut keep);
    let mut nobody = Home::new();
    nobody.gives_right = false;
    let mut market = Market::new(0);
    nobody.settle(&mut market);
    keep("no-right", &market);

    let told = Json::Object(told);
    if std::env::var("ELASTOS_SCREENS").is_ok_and(|how| how == "print") {
        println!("SCREENS {told}");
        return;
    }
    let kept: Json = serde_json::from_str(include_str!("../screens.json")).unwrap();
    assert!(
        kept == told,
        "the screens have changed; keep the new ones in screens.json"
    );
}

#[test]
fn a_market_that_opens_takes_the_list_of_home_and_knows_its_age() {
    let mut home = home_with_items();
    let mut list = home.answer("items").unwrap();
    list["age"] = json!(240);
    home.is("items", list);
    let mut market = home.start();
    home.goes(&mut market, Place::Media);
    assert_eq!(home.last("items"), &json!({"kept": true}));
    // The list was four minutes old: it gets one minute more here, not five.
    home.goes(&mut market, Place::Discover);
    home.waits(&mut market, 59_000);
    home.goes(&mut market, Place::Media);
    assert_eq!(home.count("items"), 1);
    home.goes(&mut market, Place::Discover);
    home.waits(&mut market, 1_000);
    home.goes(&mut market, Place::Media);
    assert_eq!(home.last("items"), &json!({"kept": false}));
    // Whoever refreshes gets a new one.
    let before = home.count("items");
    home.does(&mut market, press("refresh"));
    assert_eq!(home.count("items"), before + 1);
    assert_eq!(home.last("items"), &json!({"kept": false}));
}

#[test]
fn another_computers_service_cannot_be_installed_with_or_without_an_app() {
    let mut home = home_with_apps();
    let mut app = offer(1, true, "available");
    let mut helper = offer(2, true, "available");
    helper["service"] = json!(true);
    helper["incompatible"] = json!("This service runs only on Linux.");
    app["needs"] = json!([{"word": "weather", "key": "aaaa-bbbb", "here": false, "offered": false, "incompatible": helper["incompatible"]}]);
    home.is("offers", json!({"items": [app, helper]}));
    for item in [app, helper] {
        let mut market = home.start();
        let id = item["id"].as_str().unwrap();
        home.does(&mut market, opens("published", id));
        says(&market, "This service runs only on Linux.");
        says_not(&market, "[Install]");
        home.does(&mut market, row("published", id, "install"));
    }
    assert_eq!(home.count("install"), 0);
}

#[test]
fn the_owner_ends_the_stay_of_somebody_elses_webspace() {
    let mut home = home_with_apps();
    let club = json!({"id": "webspace:1", "title": "The club", "version": "1.0.0", "key": "aaaa-bbbb",
        "about": "Pictures of the club.", "state": "", "says": ["Everybody may read it."]});
    home.is("offers", json!({"items": [], "webspaces": [club]}));
    let mut market = home.start();
    says(&market, "WebSpaces of other people");
    says(&market, "Pictures of the club.");
    home.does(&mut market, opens("webspaces", "webspace:1"));
    says(&market, "Everybody may read it.");
    says(&market, "Everybody keeps what they put into it.");
    home.refuses("remove-webspace", away());
    home.does(&mut market, press("end-stay"));
    says(&market, "Home did not answer. Try again.");
    home.does(&mut market, opens("webspaces", "webspace:1"));
    home.is(
        "remove-webspace",
        json!({"said": "The stay of club is over."}),
    );
    home.is("offers", json!({"items": [], "webspaces": []}));
    home.does(&mut market, press("end-stay"));
    assert_eq!(home.last("remove-webspace"), &json!({"id": "webspace:1"}));
    says(&market, "The stay of club is over.");
    says_not(&market, "WebSpaces of other people");
}

#[test]
fn an_unknown_price_is_not_zero_and_cannot_be_bought() {
    let mut missing = items::listed(6, "video");
    missing.as_object_mut().unwrap().remove("price");
    missing["displayName"] = json!("Unknown price");
    missing["accessState"] = json!("price_unavailable");
    assert_eq!(
        crate::media::Item::listed(&missing).unwrap().price,
        "",
        "a missing price must stay missing"
    );
    let mut home = home_with_items();
    home.is(
        "items",
        json!({"state": "ok", "items": [items::listed(4, "video"), missing], "at": 1_800_000_000u64}),
    );
    let mut market = home.start();
    home.goes(&mut market, Place::Media);
    says(&market, "Price unavailable");
    says_not(&market, "$0");
    let unknown = view::rows(&market, "videos", 0, 10)
        .into_iter()
        .find(|row| row.key == key(6))
        .expect("unknown price row");
    assert!(
        unknown.buttons.iter().all(|button| button.id != "buy"),
        "an unpriced item must not offer Buy: {:?}",
        unknown.buttons
    );
    home.does(&mut market, row("videos", &key(6), "buy"));
    assert_eq!(home.count("buy"), 0, "Buy on an unpriced item goes nowhere");
    home.does(
        &mut market,
        Happening::Chosen("order".into(), vec!["price-up".into()]),
    );
    assert_eq!(
        market.lists["videos"].keys.last().unwrap(),
        &key(6),
        "a missing price sorts last when cheapest first"
    );
    home.does(
        &mut market,
        Happening::Chosen("order".into(), vec!["price-down".into()]),
    );
    assert_eq!(
        market.lists["videos"].keys.last().unwrap(),
        &key(6),
        "a missing price sorts last when dearest first"
    );
}

/// A listing of this Home without a price opens no sheet to pay in, whatever
/// is pressed. With its price it does.
#[test]
fn an_unpriced_listing_of_this_home_opens_no_sheet_to_pay_in() {
    for price in [None, Some("1000000")] {
        let mut row_of = items::listed(6, "video");
        row_of["mintId"] = json!("ab".repeat(32));
        row_of.as_object_mut().unwrap().remove("price");
        if let Some(price) = price {
            row_of["price"] = json!(price);
        }
        let mut home = home_with_items();
        home.is(
            "items",
            json!({"state": "ok", "items": [row_of], "at": 1_800_000_000u64}),
        );
        let mut market = home.start();
        home.goes(&mut market, Place::Media);
        home.does(&mut market, row("videos", &"ab".repeat(32), "buy"));
        assert_eq!(
            matches!(market.sheet, Some(Sheet::Buy { .. })),
            price.is_some(),
            "price {price:?}"
        );
    }
}

#[test]
fn an_unanswered_app_list_cannot_say_that_it_is_empty() {
    let mut home = Home::new();
    home.refuses("installed", away());
    let mut market = home.start();
    says(&market, "Home did not answer");
    says_not(&market, "No apps to show");
    for place in [Place::Installed, Place::Apps] {
        home.goes(&mut market, place);
        says(&market, "Home did not answer");
        says_not(&market, "No apps");
        home.does(
            &mut market,
            Happening::Typed("search".into(), "Notes".into()),
        );
        says_not(&market, "No results");
        home.does(
            &mut market,
            Happening::Typed("search".into(), String::new()),
        );
    }
    home.is("installed", json!({"apps": []}));
    home.does(&mut market, press("refresh"));
    says(&market, "No apps in this category");
}

#[test]
fn a_completed_update_stays_done_while_the_offers_are_away() {
    let mut home = home_with_apps();
    let mut update = offer(1, true, "update");
    update["version"] = json!("2.0.0");
    let mut other = offer(2, true, "available");
    other["name"] = json!("Paint");
    home.is("offers", json!({"items": [update, other]}));
    let mut market = home.start();
    let id = market.lists["published"].keys[0].clone();
    home.is(
        "install",
        json!({"done": true, "said": "Notes is installed."}),
    );
    let mut notes = others_app(7);
    notes["version"] = json!("2.0.0");
    home.is("installed", json!({"apps": [notes], "owner": true}));
    home.refuses("offers", away());
    home.does(&mut market, row("published", &id, "install"));
    says(&market, "Notes is installed.");
    says_not(&market, "[Update]");
    says(&market, "[Install]");
    home.does(&mut market, row("published", &id, "install"));
    assert_eq!(home.count("install"), 1);
}

#[test]
fn a_removed_app_cannot_still_open_while_the_list_is_away() {
    let mut home = home_with_apps();
    let mut market = home.start();
    let id = format!("app:{:032x}:1", 7);
    home.goes(&mut market, Place::Installed);
    home.does(&mut market, opens("installed", &id));
    home.is(
        "remove",
        json!({"said":"The app is removed. Your saved data stays."}),
    );
    home.refuses("installed", away());
    home.does(&mut market, press("remove"));
    says(&market, "Your saved data stays.");
    says(&market, "Library");
    says_not(&market, "Notes");
    home.does(&mut market, row("installed", &id, "open"));
    assert!(home.opened.is_empty());

    let mut back = others_app(7);
    back["id"] = json!(format!("app:{:032x}:2", 7));
    home.is("installed", json!({"apps":[back],"owner":true}));
    home.does(&mut market, press("refresh"));
    says(&market, "Notes");
    home.does(&mut market, opens("installed", &id));
    home.does(&mut market, press("remove"));
    assert_eq!(home.count("remove"), 1);
    assert_eq!(market.installed_count(), 1);
}

#[test]
fn two_versions_of_one_name_can_be_told_apart_before_install() {
    let mut home = Home::new();
    let first = offer(1, false, "available");
    let mut other = offer(2, false, "available");
    other["maker"]["key"] = json!("1111-2222-3333-4444");
    other["version"] = json!("2.0.0");
    home.is("offers", json!({"items": [first, other]}));
    let mut market = home.start();
    says(&market, "Version 1.0.0");
    says(&market, "Version 2.0.0");
    home.does(
        &mut market,
        Happening::Typed("search".into(), "2.0.0".into()),
    );
    let second = format!("offer:{:032x}", 2);
    assert_eq!(market.lists["published"].keys, [second.as_str()]);
    home.hold = vec!["install"];
    home.does(&mut market, row("published", &second, "install"));
    assert_eq!(home.last("install")["id"], second);
}

#[test]
fn an_unknown_publisher_is_visible_before_opening_an_app() {
    let mut home = Home::new();
    let mut app = app("notes", "Notes", "app");
    app["maker"] = Json::Null;
    home.is("installed", json!({"apps":[app]}));
    let mut market = home.start();
    home.goes(&mut market, Place::Installed);
    says(&market, "Publisher verification unavailable");
    says_not(&market, "Verified publisher");
    home.does(&mut market, opens("installed", "notes"));
    says(&market, "Publisher verification unavailable");
}

#[test]
fn a_failed_update_names_the_app_even_if_its_offer_left_the_list() {
    let mut home = Home::new();
    let mut apps: Vec<_> = (1..=30).map(others_app).collect();
    let mut updates = Vec::new();
    for (number, app) in apps.iter_mut().enumerate() {
        app["name"] = json!(format!("Tool {}", number + 1));
        let mut update = offer(number as u32 + 1, true, "update");
        update["name"] = app["name"].clone();
        update["version"] = json!("2.0.0");
        updates.push(update);
    }
    home.is("installed", json!({"apps":apps,"owner":true}));
    home.is("offers", json!({"items":updates}));
    let mut market = home.start();
    assert_eq!(market.installed_count(), 30);
    let keys = market.lists["published"].keys.clone();
    for index in [13, 14, 15] {
        home.hold = vec!["install"];
        home.does(&mut market, row("published", &keys[index], "install"));
        assert_eq!(home.last("install")["id"], keys[index]);
        if index == 14 {
            let mut rest = updates.clone();
            rest.remove(index);
            home.is("offers", json!({"items":rest}));
            home.does(&mut market, Happening::ServiceChanged("catalog".into()));
            home.refuses(
                "install",
                Refused::conflict("The app did not arrive completely."),
            );
        } else {
            apps[index]["version"] = json!("2.0.0");
            updates[index]["state"] = json!("installed");
            home.is("installed", json!({"apps":apps,"owner":true}));
            home.is(
                "install",
                json!({"done":true,"said":"The app is installed."}),
            );
        }
        home.is("offers", json!({"items":updates}));
        home.let_go(&mut market);
        if index == 14 {
            let status = market.status.as_ref().unwrap();
            assert!(status.bad && status.text.contains("Tool 15") && status.text.contains("2.0.0"));
            says(&market, "The app did not arrive completely.");
        }
    }
    assert_eq!(home.count("install"), 3);
    home.goes(&mut market, Place::Installed);
    assert_eq!(market.lists["installed"].keys.len(), 30);
    for (number, version) in [(14, "2.0.0"), (15, "1.0.0"), (16, "2.0.0")] {
        let id = format!("app:{number:032x}:1");
        home.does(&mut market, opens("installed", &id));
        says(&market, &format!("Version {version}"));
    }
}

#[test]
fn a_withdrawn_app_can_have_a_direct_update_without_an_inbox_card() {
    let mut home = Home::new();
    let mut withdrawn = others_app(7);
    withdrawn["trust"] = json!("revoked");
    withdrawn["opens"] = Json::Null;
    home.is("installed", json!({"apps":[withdrawn],"owner":true}));
    let mut next = offer(1, true, "update");
    next["version"] = json!("2.0.0");
    home.is("offers", json!({"items":[next]}));
    let mut market = home.start();
    home.goes(&mut market, Place::Installed);
    home.does(
        &mut market,
        opens("installed", &format!("app:{:032x}:1", 7)),
    );
    says(&market, "Update in Discover");
    says_not(&market, "[Open]");
    home.goes(&mut market, Place::Discover);
    says(&market, "[Update]");
    assert_eq!(home.count("remove"), 0);
}
