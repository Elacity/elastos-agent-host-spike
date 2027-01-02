//! The closed list of what an app may ask Home's own services, and the way a
//! person's input changes what a screen says.

use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Needs the right to read.
    Read,
    /// Needs the right to write.
    Change,
    /// Needs the right to write, and Home asks the person each time.
    HomeAsks,
}

impl Kind {
    pub fn action(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Change | Self::HomeAsks => "write",
        }
    }
}

use Kind::{Change as C, HomeAsks as H, Read as R};

/// Every operation of every service. What is not here does not exist.
pub const OPERATIONS: &[(Service, &[(&str, Kind)])] = &[
    (
        Service::Contacts,
        &[
            ("list", R),
            ("nearby", R),
            ("who", R),
            ("add", C),
            ("ask", C),
            ("remove", C),
            ("confirm", C),
            ("refresh", C),
            ("block", C),
            ("unblock", C),
        ],
    ),
    (
        Service::Profile,
        &[("read", R), ("rename", C), ("public", C)],
    ),
    (
        Service::Inbox,
        &[
            ("list", R),
            ("seen", C),
            ("dismiss", C),
            ("refuse", C),
            ("answer", H),
        ],
    ),
    (
        Service::Library,
        &[
            ("places", R),
            ("list", R),
            ("look", R),
            ("open", R),
            ("pack", R),
            ("show", R),
            ("status", R),
            ("changes", R),
            ("photo-months", R),
            ("photos", R),
            ("turn-photo", C),
            ("share-with", C),
            ("make-folder", C),
            ("make-file", C),
            ("keep", C),
            ("rename", C),
            ("move", C),
            ("copy", C),
            ("compress", C),
            ("extract", C),
            ("trash", C),
            ("restore", C),
            ("repair", C),
            ("delete", H),
            ("empty-trash", H),
            ("publish", H),
            ("unpublish", H),
            ("share", H),
        ],
    ),
    (
        Service::Catalog,
        &[
            ("installed", R),
            ("offers", R),
            ("models", R),
            ("model", R),
            ("shared-models", R),
            ("access", R),
            ("channels", R),
            ("channel-access", R),
            ("items", R),
            ("mine", R),
            ("prices", R),
            ("item", R),
            ("facts", R),
            ("pass", R),
            ("passes", R),
            ("paid-apps", C),
            ("pass-channels", C),
            ("sell-pass", C),
            ("copies", R),
            ("get-model", C),
            ("stop-model", C),
            ("keep-model", C),
            ("add-item", C),
            ("buy", C),
            ("copy", C),
            ("buy-pass", C),
            ("replace-fee", C),
            ("ask-publisher", C),
            ("copy-step", C),
            ("install", H),
            ("remove", H),
            ("remove-service", H),
            ("remove-webspace", H),
            ("connect-pool", H),
            ("allow-access", H),
        ],
    ),
    (
        Service::Assistant,
        &[
            ("models", R),
            ("begin", C),
            ("follow", R),
            ("line", R),
            ("end", C),
            ("keep", C),
            ("agents", R),
            ("stop-agent", C),
            ("ask", C),
            ("read", R),
            ("write", C),
        ],
    ),
    (
        Service::Settings,
        &[
            ("read", R),
            ("appearance", C),
            ("channel", H),
            ("guests", H),
            ("open", C),
        ],
    ),
    (
        Service::Wallet,
        &[
            ("read", R),
            ("balances", R),
            ("prices", R),
            ("requests", R),
            ("request", R),
            ("receive", R),
            ("access", R),
            ("view", C),
            ("create", C),
            ("rename", C),
            ("default", C),
            ("reject", C),
            ("check-activity", C),
            ("prepare", C),
            ("send", H),
            ("approve", H),
            ("connect", H),
            ("hand-over", H),
            ("remove", H),
            ("show-key", H),
            ("import-key", H),
            ("allow-access", H),
            ("phone-state", R),
            ("phone-connect", C),
            ("phone-disconnect", C),
            ("phone-link", C),
            ("phone-review", H),
            ("phone-permission", H),
        ],
    ),
    (
        Service::Browser,
        &[
            ("state", R),
            ("choices", R),
            ("ask-permission", C),
            ("open", C),
            ("back", C),
            ("forward", C),
            ("reload", C),
            ("stop", C),
            ("new-tab", C),
            ("show-tab", C),
            ("close-tab", C),
            ("choose", C),
            ("close", C),
            ("seen", C),
            ("give-file", C),
            ("refuse-file", C),
            ("answer-page", C),
            ("download-read", R),
            ("download-drop", C),
            ("forget-everything", H),
        ],
    ),
];

pub fn operations(service: Service) -> &'static [(&'static str, Kind)] {
    let found = OPERATIONS.iter().find(|(named, _)| *named == service);
    found.map_or(&[], |(_, operations)| operations)
}

/// What kind of operation this is, or the refusal of one that is not there.
pub fn operation(service: Service, name: &str) -> Result<Kind, Refused> {
    let found = operations(service).iter().find(|(known, _)| *known == name);
    found.map(|(_, kind)| *kind).ok_or_else(|| {
        // A name of any length may come from an app.
        let name: String = name.chars().take(MAX_ID).collect();
        Refused::not_found(format!("{} has no operation named {name}", service.name()))
    })
}

/// Whether Home may need longer for this than one call of an app may take: it
/// asks other Homes or a chain, moves files, or waits for the person once more. An app
/// starts these as a task. What a person allowed in Inbox can be the plan of an
/// agent, and Home answers when that has run.
pub fn takes_long(service: Service, name: &str) -> bool {
    const LONG: &[&str] = &[
        "shared-models",
        "channels",
        "items",
        "item",
        "facts",
        "add-item",
        "buy",
        "copy",
        "install",
        "remove",
        "remove-service",
        "remove-webspace",
        "connect-pool",
        "allow-access",
        "pass",
        "buy-pass",
        "passes",
        "paid-apps",
        "pass-channels",
        "sell-pass",
        "replace-fee",
        "ask-publisher",
    ];
    match service {
        Service::Catalog => LONG.contains(&name),
        Service::Inbox => name == "answer",
        Service::Wallet => matches!(name, "balances" | "prices" | "prepare"),
        _ => false,
    }
}

/// A person's input is on the screen at once. Whoever keeps a copy of the
/// screen, Home or the app library, keeps it so.
pub fn follow(elements: &mut [Element], what: &Happening) {
    follow_changes(elements, what, |_| {});
}

/// Home and the app library advance their copies one delivered event at a time.
/// An input that needs more room still reaches the app for its next draw.
pub fn follow_if_fits(elements: &mut Vec<Element>, what: &Happening) {
    if changes_controls(what) {
        let mut next = elements.clone();
        follow(&mut next, what);
        if check_screen_bytes(&next).is_ok() {
            *elements = next;
        }
    }
}

/// Whether a waiting event can change the controls in a draw.
pub fn changes_controls(what: &Happening) -> bool {
    visit_control_changes(what, |_, _| {})
}

/// The enabled flag of a form or one of its inputs. Other changes, such as
/// selecting rows, have no such flag.
pub fn control_enabled(body: &Body) -> bool {
    match body {
        Body::Form(it) => it.enabled,
        Body::Field(it) => it.enabled,
        Body::Toggle(it) => it.enabled,
        Body::Choice(it) => it.enabled,
        Body::Slider(it) => it.enabled,
        _ => true,
    }
}

/// Home replays a whole submission only while its inputs still belong to the
/// form. A selected page must still belong to the same tabs, and a list must
/// still allow the selection or sort. A control that the app has switched off
/// since still takes what the person did before.
pub fn still_has_its_controls(elements: &[Element], what: &Happening) -> bool {
    let find = |id: &str| elements.iter().find(|it| it.id == id);
    if let Happening::FormSent(form, values) = what {
        return find(form).is_some()
            && values.iter().all(|sent| {
                std::iter::successors(find(&sent.id), |it| it.parent.as_deref().and_then(find))
                    .take(MAX_DEPTH)
                    .any(|it| it.id == *form)
            });
    }
    if let Happening::PageShown(tabs, page) = what {
        return find(tabs).is_some()
            && find(page).is_some_and(|it| it.parent.as_ref() == Some(tabs));
    }
    let list = |id: &str| match &find(id)?.body {
        Body::Rows(rows) => Some(rows),
        _ => None,
    };
    if let Happening::RowsChosen(id, keys) = what {
        return list(id).is_some_and(|rows| match rows.choose {
            Choose::None => false,
            Choose::One => keys.len() <= 1,
            Choose::Many => keys.len() <= MAX_CHOSEN,
        });
    }
    if let Happening::Sorted(id, column, _) = what {
        return list(id)
            .is_some_and(|rows| rows.columns.iter().any(|c| c.key == *column && c.sorts));
    }
    let mut all = true;
    let changes = visit_control_changes(what, |id, _| all = all && find(id).is_some());
    changes && all
}

/// Bring just this input's controls up to date from Home's copy. A draw
/// between two inputs can replace only some of the fields of a form.
pub fn follow_shown<'a>(
    elements: &mut Vec<Element>,
    shown: &[Element],
    what: &Happening,
    waiting: impl Iterator<Item = &'a Happening>,
) {
    let mut due = std::collections::HashSet::new();
    visit_control_changes(what, |id, _| {
        due.insert(id);
    });
    if due.is_empty() {
        return;
    }
    // When two edits of the same control arrive together, accepting the
    // first must leave the second on screen. Compare with Home on its turn.
    let count = due.len();
    for next in waiting {
        visit_control_changes(next, |id, _| {
            due.remove(id);
        });
        if due.is_empty() {
            break;
        }
    }
    if due.len() < count {
        follow_if_fits(elements, what);
    }
    for id in due {
        let Some(current) = shown.iter().find(|it| it.id == id) else {
            continue;
        };
        if let Some(old) = elements.iter_mut().find(|it| it.id == id) {
            old.clone_from(current);
        }
    }
}

/// Report only the controls that actually changed. Home gives all changes of
/// one event the same revision. The app library follows the same values.
pub fn follow_changes(elements: &mut [Element], what: &Happening, mut changed: impl FnMut(&str)) {
    visit_control_changes(what, |id, with| {
        let Some(element) = elements.iter_mut().find(|element| element.id == id) else {
            return;
        };
        if with(&mut element.body) {
            changed(id);
        }
    });
}

fn visit_control_changes<'a>(
    what: &'a Happening,
    mut set: impl FnMut(&'a str, &dyn Fn(&mut Body) -> bool),
) -> bool {
    fn update<T: PartialEq + Clone>(old: &mut T, new: &T) -> bool {
        if old == new {
            return false;
        }
        old.clone_from(new);
        true
    }

    let value = |body: &mut Body, value: &Value| match (body, value) {
        (Body::Field(field), Value::Text(text)) => update(&mut field.value, text),
        (Body::Toggle(toggle), Value::On(on)) => update(&mut toggle.on, on),
        (Body::Choice(choice), Value::Chosen(keys)) => update(&mut choice.chosen, keys),
        (Body::Slider(slider), Value::Number(number)) => update(&mut slider.value, number),
        _ => false,
    };
    match what {
        Happening::Typed(id, text) => set(id, &|body| value(body, &Value::Text(text.clone()))),
        Happening::Toggled(id, on) => set(id, &|body| value(body, &Value::On(*on))),
        Happening::Chosen(id, keys) => set(id, &|body| value(body, &Value::Chosen(keys.clone()))),
        Happening::Slid(id, number) => set(id, &|body| value(body, &Value::Number(*number))),
        Happening::FormSent(_, values) => {
            for sent in values {
                set(&sent.id, &|body| value(body, &sent.value));
            }
        }
        Happening::PageShown(id, page) => set(id, &|body| match body {
            Body::Tabs(tabs) => update(&mut tabs.chosen, page),
            _ => false,
        }),
        Happening::RowsChosen(id, keys) => set(id, &|body| match body {
            Body::Rows(rows) => update(&mut rows.chosen, keys),
            _ => false,
        }),
        Happening::Sorted(id, column, down) => set(id, &|body| {
            let sort = Sort {
                column: column.clone(),
                down: *down,
            };
            match body {
                Body::Rows(rows) => update(&mut rows.sort, &Some(sort)),
                _ => false,
            }
        }),
        Happening::Left(id) => set(id, &|body| match body {
            Body::Split(split) => update(&mut split.main_shown, &false),
            _ => false,
        }),
        _ => return false,
    }
    true
}
