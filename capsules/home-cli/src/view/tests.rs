use super::*;
use elastos_capsule_os::fake::{drive, FakeHost};

const PEOPLE: usize = 40;

fn told(change: impl FnOnce(&mut serde_json::Value)) -> Event {
    let app = |n: usize| serde_json::json!({ "id": format!("app-{n}"), "title": format!("App {n}"), "about": "Does things" });
    let mut apps: Vec<_> = (1..=11).map(app).collect();
    apps.push(serde_json::json!({ "id": "inbox", "title": "Inbox", "about": "News and requests" }));
    apps.push(serde_json::json!({ "id": "system", "title": "System", "about": "Settings" }));
    let mut home = serde_json::json!({
        "version": "3.0.0", "person": "Ada", "unread": 2, "apps": apps,
        "news": [{ "title": "Files wants to read a folder", "text": "Documents", "unread": true }],
        "people": (0..PEOPLE).map(|n| format!("Person {n}")).collect::<Vec<_>>(),
    });
    change(&mut home);
    Event::Message(serde_json::to_vec(&serde_json::json!({ "home_view": home })).unwrap())
}

fn terminal() -> Terminal {
    let mut terminal = Terminal::default();
    tell(&mut terminal, told(|_| {}));
    terminal
}

fn tell(terminal: &mut Terminal, event: Event) {
    drive(terminal.on_event(event, &mut FakeHost::new())).unwrap();
}

fn type_in(terminal: &mut Terminal, text: &str) -> String {
    tell(terminal, Event::text_submitted(COMMAND.into(), text.into()));
    shown(terminal)
}

fn shown(terminal: &Terminal) -> String {
    format!("{:?}", terminal.screen().unwrap().blocks())
}

/// The names of the buttons and confirmations on the screen.
fn presses(terminal: &Terminal) -> Vec<String> {
    let page = terminal.screen().unwrap();
    let names = page.blocks().iter().filter_map(|block| match block {
        Block::Button(control) | Block::ModalConfirm(Confirmation(control, _)) => {
            Some(control.0.clone())
        }
        _ => None,
    });
    names.collect()
}

#[test]
fn every_page_fits_on_a_screen_and_keeps_the_field_and_the_choice() {
    assert!(shown(&Terminal::default()).contains("Waiting for Home"));
    for (name, page) in PAGES {
        let mut terminal = terminal();
        let option = name.to_string();
        tell(
            &mut terminal,
            Event::SelectChanged {
                action: SHOW.into(),
                option,
            },
        );
        assert!(terminal.page == page, "{name}");
        let blocks = format!("{:?}", terminal.screen().unwrap().blocks());
        assert!(blocks.contains("Composer") && blocks.contains(&format!("selected: \"{name}\"")));
    }
}

#[test]
fn every_page_uses_plain_words() {
    let mut terminal = terminal();
    let mut pages: Vec<_> = PAGES.map(|(name, _)| type_in(&mut terminal, name)).into();
    for line in ["open system", "open the-moon", "sign out", "desktop"] {
        pages.push(type_in(&mut terminal, line));
    }
    tell(&mut terminal, Event::Pressed(DESKTOP.into()));
    pages.push(shown(&terminal));
    for page in pages {
        let page = page.to_lowercase();
        for word in [
            "internet", "network", "carrier", "did:", "token", "capsule", "runtime", "error",
        ] {
            assert!(!page.contains(word), "{word}: {page}");
        }
    }
}

#[test]
fn the_longest_words_home_can_send_still_fit() {
    let long = "\u{1F600}\n\u{7}".repeat(400);
    for (name, _) in PAGES {
        let mut terminal = terminal();
        tell(
            &mut terminal,
            told(|home| {
                // Every app comes twice, and only one of the two can have a button.
                let app = |n: usize| serde_json::json!({ "id": format!("app-{}", n / 2), "title": long, "about": long });
                let news = serde_json::json!({ "title": long, "text": long, "unread": true });
                home["version"] = long.clone().into();
                home["person"] = long.clone().into();
                home["apps"] = (0..60).map(app).collect::<Vec<_>>().into();
                home["news"] = vec![news; 60].into();
                home["people"] = vec![long.clone(); 300].into();
            }),
        );
        type_in(&mut terminal, name);
        let page = terminal.screen().unwrap();
        assert!(page.blocks().len() > 2, "{name}");
    }
}

#[test]
fn a_command_finds_an_app_and_only_a_press_opens_it() {
    let mut terminal = terminal();
    for name in ["open app 3", "app-3", "open 3", "OPEN  App 3"] {
        type_in(&mut terminal, name);
        assert_eq!(presses(&terminal), ["home.open.app-3"], "{name}");
    }
    type_in(&mut terminal, "syst");
    assert_eq!(presses(&terminal), ["home.open.system"]);
    // Several apps have these letters, so none is chosen.
    let page = type_in(&mut terminal, "open app");
    assert!(page.contains("Nothing here is called “app”"), "{page}");
    assert!(type_in(&mut terminal, "launch-the-moon").contains("Type help"));
}

/// The names of `elastos home` in the computer's own terminal window.
#[test]
fn a_command_that_people_know_from_elastos_home_has_an_answer() {
    let commands: serde_json::Value =
        serde_json::from_str(include_str!("../commands.json")).unwrap();
    for command in commands["commands"].as_array().unwrap() {
        let name = std::iter::once(&command["name"]);
        for name in name.chain(command["aliases"].as_array().unwrap()) {
            let mut terminal = terminal();
            let page = type_in(&mut terminal, name.as_str().unwrap());
            // This Home has no app called Wallet.
            let missing = page.contains("Nothing here is called");
            assert_eq!(missing, command["name"] == "wallet", "{name}: {page}");
        }
    }
    let mut terminal = terminal();
    let page = type_in(&mut terminal, "invoke list");
    assert!(page.contains("Type elastos home there."), "{page}");
}

#[test]
fn the_apps_come_five_at_a_time_and_start_again() {
    let mut terminal = terminal();
    let mut seen = Vec::new();
    type_in(&mut terminal, "apps");
    for _ in 0..3 {
        let names = presses(&terminal);
        assert_eq!(names.last().unwrap(), MORE_APPS);
        assert!(names.len() <= APPS_AT_ONCE + 1);
        seen.extend(names.into_iter().filter(|name| name != MORE_APPS));
        tell(&mut terminal, Event::Pressed(MORE_APPS.into()));
    }
    assert_eq!(seen.len(), 13);
    assert_eq!(presses(&terminal)[0], "home.open.app-1");
    // The number before a name is the one that `open` takes.
    tell(&mut terminal, Event::Pressed(MORE_APPS.into()));
    let sixth = presses(&terminal)[0].clone();
    assert!(shown(&terminal).contains("6. App 6"));
    type_in(&mut terminal, "open 6");
    assert_eq!(presses(&terminal), [sixth]);
}

#[test]
fn an_app_that_home_cannot_name_in_a_button_is_shown_without_one() {
    let mut terminal = terminal();
    tell(
        &mut terminal,
        told(|home| {
            home["apps"] = serde_json::json!([
                { "id": "Big Name", "title": "Big", "about": "" },
                { "id": "a".repeat(80), "title": "Long", "about": "" },
            ]);
        }),
    );
    let page = type_in(&mut terminal, "apps");
    assert!(page.contains("Big") && page.contains("Long"));
    assert!(presses(&terminal).is_empty());
    assert!(type_in(&mut terminal, "open big").contains("Open it on the Desktop."));
}

#[test]
fn leaving_is_offered_by_name_and_sign_out_asks_first() {
    let mut terminal = terminal();
    for name in ["desktop", "sign out", "signout", "exit"] {
        type_in(&mut terminal, name);
        assert_eq!(
            presses(&terminal),
            ["home.open.system", DESKTOP, SIGN_OUT],
            "{name}"
        );
    }
    let page = terminal.screen().unwrap();
    let asks = |block: &Block| matches!(block, Block::ModalConfirm(body) if body.0 .0 == SIGN_OUT);
    assert!(page.blocks().iter().any(asks));
}

#[test]
fn new_words_from_home_keep_the_page_and_words_it_cannot_read_change_nothing() {
    let mut terminal = terminal();
    type_in(&mut terminal, "inbox");
    tell(
        &mut terminal,
        told(|home| home["news"][0]["title"] = "Another request".into()),
    );
    let page = shown(&terminal);
    assert!(page.contains("Inbox") && page.contains("Another request"));
    tell(&mut terminal, Event::Message(b"{\"did\":\"x\"}".to_vec()));
    assert_eq!(shown(&terminal), page);
}

#[test]
fn people_beyond_the_screen_are_counted() {
    let mut terminal = terminal();
    let page = type_in(&mut terminal, "people");
    assert!(page.contains("Person 29") && !page.contains("Person 30"));
    assert!(
        page.contains(&format!("And {} more.", PEOPLE - PEOPLE_AT_ONCE)),
        "{page}"
    );
}

#[test]
fn a_home_without_people_offers_no_contacts() {
    let alone = || told(|home| home["people"] = serde_json::json!([]));
    let options = |terminal: &Terminal| {
        let page = terminal.screen().unwrap();
        let found = page.blocks().iter().find_map(|block| match block {
            Block::Choice {
                state: Choice::Select { options, .. },
                ..
            } => Some(options.clone()),
            _ => None,
        });
        found.unwrap()
    };
    let mut terminal = terminal();
    assert!(options(&terminal).contains(&"people".to_string()));
    assert!(type_in(&mut terminal, "help").contains("Your contacts"));
    type_in(&mut terminal, "people");
    // The page was open when Home told that it has no People.
    tell(&mut terminal, alone());
    assert!(shown(&terminal).contains("Hello, Ada"));
    assert_eq!(
        options(&terminal),
        ["home", "apps", "inbox", "system", "help"]
    );
    assert!(!type_in(&mut terminal, "help").contains("Your contacts"));
    for line in ["people", "contacts"] {
        let page = type_in(&mut terminal, line);
        assert!(page.contains("Nothing here is called") && !page.contains("contacts yet"));
    }
    // A new Home of the official release has People, and no contacts yet.
    let people = serde_json::json!({ "id": "people", "title": "People", "about": "Contacts" });
    tell(
        &mut terminal,
        told(|home| {
            home["people"] = serde_json::json!([]);
            home["apps"].as_array_mut().unwrap().push(people);
        }),
    );
    assert!(type_in(&mut terminal, "people").contains("You have no contacts yet"));
}
