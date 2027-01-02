//! For which screen an input was made. The person acts on what stands in front
//! of them, and the app may have put something else there meanwhile. Home asks
//! this when an input arrives, and the app library once more when the app gets
//! to it.

use std::collections::{HashMap, HashSet};

use super::*;

/// What an element says to a person before they use it. Left out is what the
/// person sets by their own hand, what counts on by itself, and whether it can
/// be used just now, which has a check of its own.
pub fn meaning(element: &Element) -> Element {
    let mut it = element.clone();
    match &mut it.body {
        Body::Button(button) => (button.badge, button.enabled) = (None, true),
        Body::FileButton(button) => button.enabled = true,
        Body::Toggle(toggle) => (toggle.on, toggle.enabled) = (false, true),
        Body::Choice(choice) => {
            choice.chosen.clear();
            choice.enabled = true;
        }
        Body::Field(field) => {
            field.value.clear();
            field.problem.clear();
            field.enabled = true;
        }
        Body::Slider(slider) => (slider.value, slider.enabled) = (slider.least, true),
        Body::Split(split) => split.main_shown = false,
        // What the button says has a name of its own: see send_of.
        Body::Form(form) => {
            form.send_label.clear();
            form.enabled = true;
        }
        Body::Dialog(dialog) => dialog.enabled = true,
        Body::Tabs(tabs) => tabs.chosen.clear(),
        Body::Page(page) => page.badge = None,
        Body::Menu(menu) => {
            for item in &mut menu.items {
                (item.enabled, item.checked) = (true, None);
            }
        }
        // A row is named by its own key, and Home looks at the row as well.
        Body::Rows(rows) => {
            rows.version = 0;
            rows.total = 0;
            rows.chosen.clear();
            (rows.sort, rows.show) = (None, None);
        }
        Body::Progress(progress) => (progress.done, progress.of) = (0, 0),
        Body::Group(_)
        | Body::Text(_)
        | Body::Image(_)
        | Body::Badge(_)
        | Body::Rule
        | Body::Editor(_)
        | Body::Status(_)
        | Body::Surface(_) => {}
    }
    it
}

/// One item of a menu, beside the names of the elements. No name has a line break.
fn item_of(menu: &str, item: &str) -> String {
    format!("{menu}\n{item}")
}

/// What the button of a form says. It counts for whoever sends the form, and not
/// for the next words that a person writes while it says "Sending".
fn send_of(form: &str) -> String {
    format!("{form}\nsend")
}

/// Whether two menus say the same with this item. What stands beside it in the
/// menu may come and go: whoever pressed "Delete" has read "Delete".
fn same_item(before: &Element, menu: &Menu, item: &MenuItem) -> bool {
    let Body::Menu(before) = &before.body else {
        return false;
    };
    let says = |item: &MenuItem| MenuItem {
        enabled: true,
        checked: None,
        ..item.clone()
    };
    let known = before.items.iter().find(|known| known.id == item.id);
    before.label == menu.label && known.is_some_and(|known| says(known) == says(item))
}

/// How many items that left a window's menus are remembered.
const MOST_GONE: usize = 256;

/// Since when the things of a window say what they say now.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Meant {
    /// Each element, and each item of a menu, with that revision.
    since: HashMap<String, u64>,
    /// Items that stood in a menu and stand in none now, with the first
    /// revision without them. A row may have a button of its own, which
    /// stands in no menu either, and nobody took that away.
    gone: HashMap<String, u64>,
}

impl Meant {
    /// The window shows `after` from `revision` on, and showed `before` until now.
    pub fn renew(&mut self, before: &[Element], after: &[Element], revision: u64) {
        let known: HashMap<&str, &Element> = before.iter().map(|it| (it.id.as_str(), it)).collect();
        let mut next = HashMap::new();
        let mut keep = |name: String, same: bool| {
            let since = self.since.get(&name).copied().filter(|_| same);
            next.insert(name, since.unwrap_or(revision));
        };
        for it in after {
            let known = known.get(it.id.as_str()).copied();
            if let Body::Menu(menu) = &it.body {
                for item in &menu.items {
                    let same = known.is_some_and(|known| same_item(known, menu, item));
                    keep(item_of(&it.id, &item.id), same);
                }
            }
            if let Body::Form(form) = &it.body {
                let same = matches!(known.map(|known| &known.body),
                    Some(Body::Form(known)) if known.send_label == form.send_label);
                keep(send_of(&it.id), same);
            }
            let same = known.is_some_and(|known| known == it || meaning(known) == meaning(it));
            keep(it.id.clone(), same);
        }
        self.since = next;
        let here = items_of(after);
        self.gone.retain(|item, _| !here.contains(item.as_str()));
        for item in items_of(before).difference(&here) {
            self.gone.insert((*item).to_owned(), revision);
        }
        while self.gone.len() > MOST_GONE {
            let first = self.gone.iter().min_by_key(|(_, at)| **at);
            let first = first.map(|(item, _)| item.clone());
            self.gone.remove(&first.expect("an item"));
        }
    }

    /// Whether a person who had `seen` in front of them meant what stands there
    /// now: the element they used, what it stands in, and in a dialog or a form
    /// also all that it says, unless they only left the dialog. An input that is
    /// about nothing on the screen always fits.
    pub fn fits(&self, elements: &[Element], what: &Happening, seen: u64) -> bool {
        if let Happening::RowPressed(_, _, item) = what {
            if self.gone.get(item).is_some_and(|since| *since > seen) {
                return false;
            }
        }
        looked_at(elements, what)
            .iter()
            .all(|name| self.since.get(name).is_some_and(|since| *since <= seen))
    }
}

/// The items of all menus.
fn items_of(elements: &[Element]) -> HashSet<&str> {
    let menus = elements.iter().filter_map(|it| match &it.body {
        Body::Menu(menu) => Some(&menu.items),
        _ => None,
    });
    menus.flatten().map(|item| item.id.as_str()).collect()
}

/// The item of a menu that a person chose for a row, and those that led to it.
/// Nothing for a button of the row itself: the row says that one, and Home
/// looks at the row.
fn read_for_row(elements: &[Element], menu: &str, item: &str) -> Vec<String> {
    let menus = || {
        elements.iter().filter_map(|it| match &it.body {
            Body::Menu(menu) => Some((it.id.as_str(), menu)),
            _ => None,
        })
    };
    let mut found = Vec::new();
    let mut want = item;
    // Menus stand in each other a few times at most.
    for _ in 0..8 {
        let holds = |(_, menu): &(&str, &Menu)| menu.items.iter().any(|item| item.id == want);
        let first = menus().find(|it| it.0 == menu && holds(it));
        let Some((id, _)) = first.or_else(|| menus().find(holds)) else {
            break;
        };
        found.push(item_of(id, want));
        if id == menu {
            return found;
        }
        let mut leads = menus().flat_map(|(_, menu)| &menu.items);
        let Some(lead) = leads.find(|item| item.menu.as_deref() == Some(id)) else {
            break;
        };
        want = &lead.id;
    }
    // No way leads from the menu of the list to it.
    Vec::new()
}

/// Whether this element opens the menu of that name, and with which item.
fn opens<'a>(element: &'a Element, menu: &str) -> Option<Option<&'a str>> {
    match &element.body {
        Body::Button(button) => (button.menu.as_deref() == Some(menu)).then_some(None),
        Body::Menu(all) => {
            let mut items = all.items.iter();
            let leads = items.find(|item| item.menu.as_deref() == Some(menu))?;
            Some(Some(leads.id.as_str()))
        }
        _ => None,
    }
}

/// The elements that a person had to read before they did this. Of a menu it is
/// the item.
fn looked_at(elements: &[Element], what: &Happening) -> Vec<String> {
    let own = match what {
        Happening::Pressed(id)
        | Happening::RowPressed(id, ..)
        | Happening::RowOpened(id, ..)
        | Happening::RowUnfolded(id, ..)
        | Happening::Toggled(id, ..)
        | Happening::Chosen(id, ..)
        | Happening::Typed(id, ..)
        | Happening::Slid(id, ..)
        | Happening::FormSent(id, ..)
        | Happening::PageShown(id, ..)
        | Happening::Confirmed(id)
        | Happening::Left(id)
        | Happening::DroppedOn(id, ..)
        | Happening::FilesChosen(id, ..) => id.as_str(),
        Happening::RowsChosen(..)
        | Happening::Sorted(..)
        | Happening::Edited(..)
        | Happening::Selected(..)
        | Happening::FilesRefused(..)
        | Happening::Key(..)
        | Happening::Pointer(..)
        | Happening::Pad(..)
        | Happening::RowsWanted(..)
        | Happening::WindowShown(..)
        | Happening::WindowHidden
        | Happening::WindowClosed
        | Happening::SurfaceActive(..)
        | Happening::Moved(..)
        | Happening::Ended(..)
        | Happening::ServiceChanged(..) => return Vec::new(),
    };
    let by_id: HashMap<&str, &Element> = elements.iter().map(|it| (it.id.as_str(), it)).collect();
    // Each with the item that was used of it.
    let mut used: Vec<(&Element, Option<&str>)> = match by_id.get(own) {
        Some(element) => vec![(*element, None)],
        // An item of a menu: the menu says it.
        None => {
            let holds = |it: &&Element| match &it.body {
                Body::Menu(menu) => menu.items.iter().any(|item| item.id == *own),
                _ => false,
            };
            let menus = elements.iter().filter(holds);
            menus.map(|menu| (menu, Some(own))).collect()
        }
    };
    if used.is_empty() {
        // It is gone, and nothing says any more what it was.
        return vec![own.into()];
    }
    // A menu stands where the button or the menu stands that opens it.
    let mut next = 0;
    while let Some((Element { id, body, .. }, _)) = used.get(next).copied() {
        next += 1;
        if let Body::Menu(_) = body {
            let known: HashSet<&str> = used.iter().map(|it| it.0.id.as_str()).collect();
            let more = elements.iter().filter(|it| !known.contains(it.id.as_str()));
            let more: Vec<_> = more.filter_map(|it| Some((it, opens(it, id)?))).collect();
            used.extend(more);
        }
    }
    let mut found: Vec<String> = Vec::new();
    for (element, item) in &used {
        found.push(match item {
            Some(item) => item_of(&element.id, item),
            None => element.id.clone(),
        });
    }
    if let Happening::RowPressed(_, _, item) = what {
        if let Some(Body::Rows(Rows {
            menu: Some(menu), ..
        })) = by_id.get(own).map(|it| &it.body)
        {
            found.extend(read_for_row(elements, menu, item));
        }
    }
    // Upwards. A screen that was checked has no circle. What was typed belongs to
    // its field, and what is set in a form counts when somebody sends it.
    let press = matches!(
        what,
        Happening::Pressed(..)
            | Happening::RowPressed(..)
            | Happening::RowOpened(..)
            | Happening::FormSent(..)
            | Happening::DroppedOn(..)
    );
    // Whoever leaves a dialog agrees to nothing, so what it says inside may have
    // changed: "Loading…" that goes away takes no "Close" with it.
    let left = |it: &Element| matches!(what, Happening::Left(id) if *id == it.id);
    let mut wholes = HashSet::new();
    let parent = |it: &Element| it.parent.as_deref().and_then(|id| by_id.get(id)).copied();
    for (one, _) in used {
        let mut at = Some(one);
        while let Some(element) = at {
            let asks = match element.body {
                Body::Dialog(_) => !matches!(what, Happening::Typed(..)) && !left(element),
                Body::Form(_) => press,
                _ => false,
            };
            if asks {
                wholes.insert(element.id.as_str());
            }
            at = parent(element);
            found.extend(at.map(|parent| parent.id.clone()));
        }
    }
    let inside = |it: &&Element| {
        let mut at = Some(*it);
        while let Some(element) = at {
            if wholes.contains(element.id.as_str()) {
                return true;
            }
            at = parent(element);
        }
        false
    };
    if !wholes.is_empty() {
        for it in elements.iter().filter(inside) {
            if let Body::Form(_) = it.body {
                found.push(send_of(&it.id));
            }
            found.push(it.id.clone());
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(id: &str, parent: Option<&str>, body: Body) -> Element {
        Element {
            id: id.into(),
            parent: parent.map(Into::into),
            shown_on: ShownOn::EveryWidth,
            body,
        }
    }

    fn button(label: &str) -> Body {
        Body::Button(Button {
            label: label.into(),
            icon: None,
            look: Look::Plain,
            enabled: true,
            menu: None,
            copies: None,
            badge: None,
        })
    }

    fn text(words: &str) -> Body {
        Body::Text(Text {
            role: TextRole::Paragraph,
            spans: vec![Span::plain(words)],
        })
    }

    fn question(words: &str) -> Vec<Element> {
        let dialog = Dialog {
            title: "Are you sure?".into(),
            confirm: "Yes".into(),
            cancel: "No".into(),
            danger: false,
            enabled: true,
        };
        vec![
            at("ask", None, Body::Dialog(dialog)),
            at("about", Some("ask"), text(words)),
            at("more", Some("ask"), button("More")),
        ]
    }

    /// Shows one screen after the other, and says whether an input made on the
    /// first one fits the last.
    fn still_fits(screens: &[Vec<Element>], what: &Happening) -> bool {
        let (mut meant, mut before): (Meant, &[Element]) = (Meant::default(), &[]);
        for (revision, screen) in (1..).zip(screens) {
            meant.renew(before, screen, revision);
            before = screen;
        }
        meant.fits(before, what, 1)
    }

    #[test]
    fn an_input_fits_only_what_the_person_had_in_front_of_them() {
        let press = Happening::Pressed("go".into());
        let one = |label: &str| vec![at("go", None, button(label))];
        assert!(still_fits(&[one("Buy"), one("Buy")], &press));
        assert!(!still_fits(&[one("Keep"), one("Delete")], &press));
        assert!(!still_fits(&[one("Buy"), vec![]], &press));
        // It was away in between, so this is another button of the same name.
        assert!(!still_fits(&[one("Buy"), vec![], one("Buy")], &press));

        let yes = Happening::Confirmed("ask".into());
        let more = Happening::Pressed("more".into());
        for input in [&yes, &more] {
            assert!(still_fits(&[question("A?"), question("A?")], input));
            assert!(!still_fits(&[question("A?"), question("B?")], input));
        }
    }

    #[test]
    fn the_next_words_stay_while_the_button_of_the_form_says_sending() {
        let form = |label: &str, send_label: &str| {
            let form = Form {
                label: label.into(),
                send_label: send_label.into(),
                enabled: true,
            };
            let field = Field {
                label: "Message".into(),
                kind: FieldKind::Lines,
                value: String::new(),
                hint: String::new(),
                max_bytes: 256,
                enabled: true,
                required: false,
                problem: String::new(),
                tells: Tells::WhileTyping,
            };
            vec![
                at("write", None, Body::Form(form)),
                at("text", Some("write"), Body::Field(field)),
            ]
        };
        let typed = Happening::Typed("text".into(), "two".into());
        let sent = Happening::FormSent("write".into(), Vec::new());
        let sending = [form("Ann", "Send"), form("Ann", "Sending")];
        assert!(still_fits(&sending, &typed));
        assert!(!still_fits(&sending, &sent), "they pressed another word");
        let other = [form("Ann", "Send"), form("Bob", "Send")];
        assert!(!still_fits(&other, &typed), "this goes to somebody else");
    }

    #[test]
    fn whoever_leaves_a_dialog_leaves_it_also_when_its_words_change() {
        let left = Happening::Left("ask".into());
        assert!(still_fits(&[question("Loading…"), question("")], &left));
        // Another dialog in its place was not the one that they left.
        let mut other = question("Loading…");
        if let Body::Dialog(dialog) = &mut other[0].body {
            dialog.title = "Delete it?".into();
        }
        assert!(!still_fits(&[question("Loading…"), other], &left));
        assert!(!still_fits(
            &[question("A?"), vec![], question("A?")],
            &left
        ));
        // Something in the dialog that is stopped is still read with it.
        let bar = Progress {
            label: "Copying".into(),
            done: 1,
            of: 10,
            cancel: true,
        };
        let with_bar = |words: &str| {
            let mut screen = question(words);
            screen.push(at("bar", Some("ask"), Body::Progress(bar.clone())));
            screen
        };
        let stopped = Happening::Left("bar".into());
        assert!(!still_fits(&[with_bar("A?"), with_bar("B?")], &stopped));
    }

    #[test]
    fn whoever_sends_a_form_meant_all_that_it_says() {
        let field = |label: &str| {
            Body::Field(Field {
                label: label.into(),
                kind: FieldKind::Line,
                value: String::new(),
                hint: String::new(),
                max_bytes: 100,
                enabled: true,
                required: false,
                problem: String::new(),
                tells: Tells::WhileTyping,
            })
        };
        let toggle = Toggle {
            label: "At once".into(),
            on: false,
            enabled: true,
        };
        let pay = |outer: Body, words: &str, label: &str| {
            vec![
                at("pay", None, outer),
                at("summary", Some("pay"), text(words)),
                at("amount", Some("pay"), field(label)),
                at("fast", Some("pay"), Body::Toggle(toggle.clone())),
                at("go", Some("pay"), button("Pay")),
            ]
        };
        let form = || {
            Body::Form(Form {
                label: "Pay".into(),
                send_label: "Send".into(),
                enabled: true,
            })
        };
        let sent = Happening::FormSent("pay".into(), Vec::new());
        let press = Happening::Pressed("go".into());
        let five = || pay(form(), "Send 5 ELA", "Amount in ELA");
        for input in [&sent, &press] {
            assert!(still_fits(&[five(), five()], input));
            for changed in [
                pay(form(), "Send 500 ELA", "Amount in ELA"),
                pay(form(), "Send 5 ELA", "Amount in EUR"),
            ] {
                assert!(!still_fits(&[five(), changed], input));
            }
        }
        // It is sent only later, and what was typed is not lost.
        let typed = Happening::Typed("amount".into(), "7".into());
        let set = Happening::Toggled("fast".into(), true);
        let other = || pay(form(), "Send 500 ELA", "Amount in ELA");
        assert!(still_fits(&[five(), other()], &typed));
        assert!(still_fits(&[five(), other()], &set));

        // In a dialog too, where a switch may do something at once.
        let ask = |label: &str, words: &str| {
            let dialog = question("A?").remove(0).body;
            pay(dialog, words, label)
        };
        let yes = Happening::Confirmed("pay".into());
        assert!(!still_fits(&[ask("ELA", "A?"), ask("EUR", "A?")], &yes));
        let screens = [ask("ELA", "A?"), ask("ELA", "B?")];
        assert!(still_fits(&screens, &typed));
        assert!(!still_fits(&screens, &set));
    }

    #[test]
    fn what_moves_by_itself_costs_nobody_a_press() {
        let press = Happening::Pressed("go".into());
        let bar = |done| {
            let label = "Copying".into();
            let (of, cancel) = (10, true);
            Body::Progress(Progress {
                label,
                done,
                of,
                cancel,
            })
        };
        let screen = |done, clock: &str| {
            vec![
                at("clock", None, text(clock)),
                at("bar", None, bar(done)),
                at("go", None, button("Buy")),
            ]
        };
        let screens = [screen(1, "10:00"), screen(2, "10:01")];
        assert!(still_fits(&screens, &press));
        assert!(still_fits(&screens, &Happening::Left("bar".into())));
    }

    #[test]
    fn an_item_of_a_menu_and_the_place_of_an_element_count_too() {
        let menu = |label: &str| {
            let item = MenuItem {
                id: "drop".into(),
                label: label.into(),
                icon: None,
                enabled: true,
                checked: None,
                danger: false,
                copies: None,
                menu: None,
            };
            let label = "More".into();
            vec![at(
                "menu",
                None,
                Body::Menu(Menu {
                    label,
                    items: vec![item],
                }),
            )]
        };
        let drop = Happening::Pressed("drop".into());
        assert!(still_fits(&[menu("Drop A"), menu("Drop A")], &drop));
        assert!(!still_fits(&[menu("Drop A"), menu("Drop B")], &drop));
        // Another item comes, for example when a folder has loaded. Who pressed this
        // one had read it.
        let item = |id: &str, label: &str, below: Option<&str>| MenuItem {
            id: id.into(),
            label: label.into(),
            icon: None,
            enabled: true,
            checked: None,
            danger: false,
            copies: None,
            menu: below.map(Into::into),
        };
        let of = |name: &str, label: &str, items: &[MenuItem]| {
            let label = label.into();
            let items = items.to_vec();
            at(name, None, Body::Menu(Menu { label, items }))
        };
        let plain = item("drop", "Drop A", None);
        let more = [item("new", "Copy", None), plain.clone()];
        let small = vec![of("menu", "More", &more[1..])];
        assert!(still_fits(
            &[small.clone(), vec![of("menu", "More", &more)]],
            &drop
        ));
        // The menu is about something else, or the item came later than the look.
        assert!(!still_fits(
            &[small.clone(), vec![of("menu", "Gold", &more)]],
            &drop
        ));
        let new = Happening::Pressed("new".into());
        assert!(!still_fits(
            &[small.clone(), vec![of("menu", "More", &more)]],
            &new
        ));

        // The same for the menu of a row, and for one that an item of it opens.
        let list = |menu: Vec<Element>| {
            let rows = Body::Rows(Rows {
                label: "Files".into(),
                look: RowsLook::List,
                columns: Vec::new(),
                version: 1,
                total: 1,
                choose: Choose::One,
                chosen: Vec::new(),
                sort: None,
                opens: true,
                drags: false,
                accepts: Drops::default(),
                menu: Some("menu".into()),
                empty: String::new(),
                show: None,
            });
            let mut screen = vec![at("files", None, rows)];
            screen.extend(menu);
            screen
        };
        let on_row = |item: &str| Happening::RowPressed("files".into(), "a".into(), item.into());
        let grown = list(vec![of("menu", "More", &more)]);
        assert!(still_fits(
            &[list(small.clone()), grown.clone()],
            &on_row("drop")
        ));
        assert!(!still_fits(
            &[list(small.clone()), grown.clone()],
            &on_row("new")
        ));
        // A button of the row itself stands in no menu, and the row says it. An
        // item that has left the menu is not such a button.
        assert!(still_fits(
            &[list(small.clone()), grown.clone()],
            &on_row("add")
        ));
        assert!(!still_fits(
            &[grown.clone(), list(small.clone())],
            &on_row("new")
        ));
        assert!(!still_fits(&[grown, list(Vec::new())], &on_row("drop")));
        let deep = |lead: &str, last: &str| {
            list(vec![
                of("menu", "More", &[item("with", lead, Some("with-menu"))]),
                of("with-menu", "Open with", &[item("a-0", last, None)]),
            ])
        };
        let inner = on_row("a-0");
        assert!(still_fits(
            &[deep("With", "One"), deep("With", "One")],
            &inner
        ));
        assert!(!still_fits(
            &[deep("With", "One"), deep("With", "Two")],
            &inner
        ));
        assert!(!still_fits(
            &[deep("With", "One"), deep("From", "One")],
            &inner
        ));

        // The menu of a button in a dialog belongs to what the dialog says.
        let asked = |words: &str| {
            let mut screen = question(words);
            let Body::Button(more) = &mut screen[2].body else {
                unreachable!()
            };
            more.menu = Some("menu".into());
            screen.extend(menu("Drop"));
            screen
        };
        assert!(still_fits(&[asked("A?"), asked("A?")], &drop));
        assert!(!still_fits(&[asked("A?"), asked("B?")], &drop));

        let group = |label: &str| {
            Body::Group(Group {
                label: label.into(),
                arrangement: Arrangement::Card,
                accepts: Drops::default(),
                scrolls: false,
            })
        };
        let card = |label: &str| {
            vec![
                at("card", None, group(label)),
                at("go", Some("card"), button("Buy")),
            ]
        };
        let press = Happening::Pressed("go".into());
        assert!(still_fits(&[card("Pears"), card("Pears")], &press));
        assert!(!still_fits(&[card("Pears"), card("Gold")], &press));
    }
}
