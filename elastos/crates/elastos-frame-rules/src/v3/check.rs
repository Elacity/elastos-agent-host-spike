//! The checks of a screen, its rows and what goes with them, and the way from
//! one screen to the next.

use std::collections::{HashMap, HashSet};

use super::*;
use crate::{action_refusal, control_refusal};

type Checked = Result<(), String>;

/// The elements of a screen by their place in the tree.
pub struct Tree<'a> {
    pub elements: &'a [Element],
    pub at: HashMap<&'a str, usize>,
    /// The children of each element, in order. The last entry holds the
    /// elements of the window itself.
    pub children: Vec<Vec<usize>>,
}

impl<'a> Tree<'a> {
    pub fn of(elements: &'a [Element]) -> Result<Self, String> {
        let mut at = HashMap::with_capacity(elements.len());
        let mut children = vec![Vec::new(); elements.len() + 1];
        for (index, element) in elements.iter().enumerate() {
            let id = element.id.as_str();
            let place = match &element.parent {
                None => elements.len(),
                Some(parent) => *at
                    .get(parent.as_str())
                    .ok_or_else(|| format!("{id}: its parent {parent} does not stand before it"))?,
            };
            if at.insert(id, index).is_some() {
                return Err(format!("{id} is used twice"));
            }
            children[place].push(index);
        }
        Ok(Self {
            elements,
            at,
            children,
        })
    }

    pub fn get(&self, id: &str) -> Option<&'a Element> {
        self.at.get(id).map(|index| &self.elements[*index])
    }

    pub fn roots(&self) -> &[usize] {
        &self.children[self.elements.len()]
    }

    /// The element and everything in it, each parent before its children.
    pub fn below(&self, top: usize) -> Vec<usize> {
        let mut found = Vec::new();
        let mut open = vec![top];
        while let Some(index) = open.pop() {
            found.push(index);
            open.extend(self.children[index].iter().rev());
        }
        found
    }
}

pub fn check_id(id: &str) -> Checked {
    match action_refusal(id) {
        Some(_) => Err(format!(
            "an id has 1 to {MAX_ID} bytes from [a-z0-9._-], not {id:?}"
        )),
        None => Ok(()),
    }
}

pub fn check_key(key: &str) -> Checked {
    if key.is_empty() || key.len() > MAX_KEY || key.chars().any(char::is_control) {
        return Err(format!(
            "a key has 1 to {MAX_KEY} bytes and no control characters"
        ));
    }
    Ok(())
}

pub fn check_words(words: &str, max: usize, what: &str) -> Checked {
    if let Some(why) = control_refusal(words) {
        return Err(format!("{what}: {why}"));
    }
    if words.len() > max {
        return Err(format!("{what} has at most {max} bytes"));
    }
    Ok(())
}

/// The name of something for a person who hears the screen.
pub fn check_label(label: &str, what: &str) -> Checked {
    if label.trim().is_empty() {
        return Err(format!("{what} is empty; it is the name a person hears"));
    }
    check_words(label, MAX_LABEL, what)
}

fn check_icon(icon: &Option<String>) -> Checked {
    match icon {
        Some(name) if !ICONS.contains(&name.as_str()) => Err(format!("there is no icon {name:?}")),
        _ => Ok(()),
    }
}

fn check_badge(badge: &Badge) -> Checked {
    check_label(&badge.label, "the label of a badge")
}

fn check_copies(copies: &Option<String>) -> Checked {
    match copies {
        Some(text) => check_words(text, MAX_ELEMENT_TEXT, "the text to copy"),
        None => Ok(()),
    }
}

/// `http` or `https`, a host, and nothing that hides where it leads. Home
/// checks the address once more before it opens it.
pub fn check_link(link: &str) -> Checked {
    let rest = link
        .strip_prefix("https://")
        .or_else(|| link.strip_prefix("http://"));
    let host = rest
        .map(|rest| rest.split(['/', '?', '#']).next().unwrap_or_default())
        .unwrap_or_default();
    if link.len() > MAX_LINK
        || host.is_empty()
        || host.contains('@')
        || link.chars().any(|ch| ch.is_whitespace() || ch.is_control())
    {
        return Err(format!(
            "a link is a web address of at most {MAX_LINK} bytes"
        ));
    }
    Ok(())
}

pub fn check_spans(spans: &[Span], max: usize) -> Checked {
    if spans.len() > MAX_SPANS {
        return Err(format!("a text has at most {MAX_SPANS} spans"));
    }
    let mut all = 0;
    for span in spans {
        if span.style.0 & !Style::ALL != 0 {
            return Err("a span has a style that is not known".into());
        }
        check_words(&span.text, max, "a text")?;
        all += span.text.len();
        if let Some(link) = &span.link {
            check_link(link)?;
        }
    }
    if all > max {
        return Err(format!("a text has at most {max} bytes"));
    }
    Ok(())
}

/// A name the app gave a picture, or Home did.
pub fn check_picture(picture: &Picture) -> Checked {
    match picture {
        Picture::File(grant) if grant.is_empty() || grant.len() > 4096 => {
            Err("a picture names a file this app may read".into())
        }
        Picture::File(_) => Ok(()),
        Picture::Own(name) => check_key(name),
        Picture::Home(name) => check_words(name, 4096, "the name of a picture"),
    }
}

pub fn check_media_type(kind: &str) -> Checked {
    let part = |part: &str| {
        !part.is_empty()
            && part
                .bytes()
                .all(|ch| ch.is_ascii_alphanumeric() || b".+-_".contains(&ch))
    };
    match kind.split_once('/') {
        Some((group, name)) if kind.len() <= MAX_KEY && part(group) && part(name) => Ok(()),
        _ => Err(format!("{kind:?} is no media type")),
    }
}

/// `image/png`, `image/*` or an ending such as `.zip`.
fn check_accepted(kind: &str) -> Checked {
    if let Some(ending) = kind.strip_prefix('.') {
        let ok = (1..=16).contains(&ending.len())
            && ending
                .bytes()
                .all(|ch| ch.is_ascii_alphanumeric() || ch == b'.');
        return ok
            .then_some(())
            .ok_or_else(|| format!("{kind:?} is no ending of a file"));
    }
    match kind.strip_suffix("/*") {
        Some(group) => check_media_type(&format!("{group}/x")),
        None => check_media_type(kind),
    }
}

/// The last part of a file's name: what a person reads, and no place.
pub fn check_file_name(name: &str) -> Checked {
    if name.is_empty()
        || name.len() > 255
        || matches!(name, "." | "..")
        || name
            .chars()
            .any(|ch| ch.is_control() || matches!(ch, '/' | '\\'))
    {
        return Err("a file name has 1 to 255 bytes and no slash or control character".to_string());
    }
    Ok(())
}

fn check_keys<'a>(keys: impl Iterator<Item = &'a String>, what: &str) -> Checked {
    let mut seen = HashSet::new();
    for key in keys {
        check_key(key)?;
        if !seen.insert(key) {
            return Err(format!("{what} {key:?} is there twice"));
        }
    }
    Ok(())
}

fn check_choice(choice: &Choice) -> Checked {
    check_label(&choice.label, "the label")?;
    if choice.options.len() > MAX_OPTIONS {
        return Err(format!("a choice has at most {MAX_OPTIONS} options"));
    }
    check_keys(choice.options.iter().map(|option| &option.key), "an option")?;
    for option in &choice.options {
        check_label(&option.label, "the label of an option")?;
        check_words(&option.detail, MAX_NOTE, "the detail of an option")?;
        check_icon(&option.icon)?;
    }
    check_keys(choice.chosen.iter(), "a chosen option")?;
    if !choice.many && choice.chosen.len() > 1 {
        return Err("only one option can be chosen here".into());
    }
    let known: HashSet<_> = choice.options.iter().map(|option| &option.key).collect();
    match choice.chosen.iter().find(|key| !known.contains(key)) {
        Some(key) => Err(format!("the chosen option {key:?} is not there")),
        None => Ok(()),
    }
}

/// Whether a field may hold this, whoever wrote it.
pub fn check_field_value(field: &Field, value: &str) -> Checked {
    let most = match field.kind {
        FieldKind::Lines => MAX_LINES,
        _ => MAX_LINE,
    };
    check_words(value, most.min(field.max_bytes as usize), "the text")?;
    if !matches!(field.kind, FieldKind::Lines) && value.contains('\n') {
        return Err("this field has one line".into());
    }
    Ok(())
}

fn check_field(field: &Field) -> Checked {
    check_label(&field.label, "the label")?;
    check_words(&field.hint, MAX_NOTE, "the hint")?;
    check_words(&field.problem, MAX_NOTE, "the problem")?;
    let most = match field.kind {
        FieldKind::Lines => MAX_LINES,
        _ => MAX_LINE,
    };
    if field.max_bytes == 0 || field.max_bytes as usize > most {
        return Err(format!("this field holds 1 to {most} bytes"));
    }
    check_field_value(field, &field.value)
}

fn check_slider(slider: &Slider) -> Checked {
    check_label(&slider.label, "the label")?;
    // A browser counts in doubles, which are exact up to here.
    const EXACT: i64 = 1 << 53;
    if slider.least >= slider.most
        || slider.step <= 0
        || slider.least < -EXACT
        || slider.most > EXACT
        || !(slider.least..=slider.most).contains(&slider.value)
    {
        return Err(
            "a slider goes from its least to its most in steps, with its value between".into(),
        );
    }
    Ok(())
}

fn check_menu(menu: &Menu) -> Checked {
    check_label(&menu.label, "the label")?;
    if menu.items.is_empty() || menu.items.len() > MAX_MENU_ITEMS {
        return Err(format!("a menu has 1 to {MAX_MENU_ITEMS} items"));
    }
    for item in &menu.items {
        check_id(&item.id)?;
        check_label(&item.label, "the label of an item")?;
        check_icon(&item.icon)?;
        check_copies(&item.copies)?;
    }
    Ok(())
}

fn check_rows(rows: &Rows) -> Checked {
    check_label(&rows.label, "the label")?;
    check_words(&rows.empty, MAX_NOTE, "the text for no rows")?;
    if rows.total > MAX_ROWS {
        return Err(format!("a list has at most {MAX_ROWS} rows"));
    }
    if rows.columns.len() > MAX_COLUMNS {
        return Err(format!("a table has at most {MAX_COLUMNS} columns"));
    }
    if matches!(rows.look, RowsLook::Table) && rows.columns.is_empty() {
        return Err("a table has columns".into());
    }
    check_keys(rows.columns.iter().map(|column| &column.key), "a column")?;
    for column in &rows.columns {
        check_label(&column.label, "the label of a column")?;
    }
    if let Some(sort) = &rows.sort {
        if !rows
            .columns
            .iter()
            .any(|column| column.key == sort.column && column.sorts)
        {
            return Err(format!("no column {:?} sorts", sort.column));
        }
    }
    let most = match rows.choose {
        Choose::None => 0,
        Choose::One => 1,
        Choose::Many => MAX_CHOSEN,
    };
    if rows.chosen.len() > most {
        return Err(format!("this list has at most {most} chosen rows"));
    }
    check_keys(rows.chosen.iter(), "a chosen row")?;
    check_drops(rows.accepts)?;
    if rows.show.is_some_and(|row| row >= rows.total) {
        return Err("the row to show is not there".into());
    }
    Ok(())
}

fn check_drops(drops: Drops) -> Checked {
    (drops.0 & !Drops::ALL == 0)
        .then_some(())
        .ok_or_else(|| "it accepts something that is not known".to_string())
}

fn check_body(body: &Body) -> Checked {
    match body {
        Body::Group(group) => {
            check_drops(group.accepts)?;
            // A region and a place for drops have a name to be found by.
            let named = matches!(
                group.arrangement,
                Arrangement::Section | Arrangement::Toolbar
            ) || group.accepts != Drops::default()
                || group.scrolls;
            if named || !group.label.is_empty() {
                check_label(&group.label, "the label")?;
            }
            Ok(())
        }
        Body::Split(split) => {
            check_label(&split.side_label, "the label of the side")?;
            check_label(&split.main_label, "the label of the main pane")
        }
        Body::Form(form) => {
            check_label(&form.label, "the label")?;
            check_label(&form.send_label, "the label of the send button")
        }
        Body::Text(text) => {
            if let TextRole::Heading(level) = text.role {
                if !(1..=6).contains(&level) {
                    return Err("a heading level is 1 to 6".into());
                }
            }
            check_spans(&text.spans, MAX_ELEMENT_TEXT)
        }
        Body::Image(image) => {
            check_picture(&image.source)?;
            if image.alt.trim().is_empty() {
                return Err("a picture says in its alt text what it shows".into());
            }
            check_words(&image.alt, MAX_NOTE, "the alt text")
        }
        Body::Badge(badge) => check_badge(badge),
        Body::Rule => Ok(()),
        Body::Button(button) => {
            check_label(&button.label, "the label")?;
            check_icon(&button.icon)?;
            check_copies(&button.copies)?;
            if button.menu.is_some() && button.copies.is_some() {
                return Err("a button opens a menu or copies, not both".into());
            }
            button.badge.as_ref().map_or(Ok(()), check_badge)
        }
        Body::Toggle(toggle) => check_label(&toggle.label, "the label"),
        Body::Choice(choice) => check_choice(choice),
        Body::Field(field) => check_field(field),
        Body::Editor(editor) => check_label(&editor.label, "the label"),
        Body::Slider(slider) => check_slider(slider),
        Body::Tabs(tabs) => check_label(&tabs.label, "the label"),
        Body::Page(page) => {
            check_label(&page.label, "the label")?;
            check_icon(&page.icon)?;
            page.badge.as_ref().map_or(Ok(()), check_badge)
        }
        Body::Menu(menu) => check_menu(menu),
        Body::Dialog(dialog) => {
            check_label(&dialog.title, "the title")?;
            check_label(&dialog.cancel, "the label of the way out")?;
            check_words(
                &dialog.confirm,
                MAX_LABEL,
                "the label of the confirm button",
            )
        }
        Body::Rows(rows) => check_rows(rows),
        Body::Progress(progress) => check_label(&progress.label, "the label"),
        Body::Status(status) => check_words(&status.text, MAX_NOTE, "the text"),
        Body::FileButton(button) => {
            check_label(&button.label, "the label")?;
            check_icon(&button.icon)?;
            if button.accepts.len() > MAX_PAGES {
                return Err(format!("a file button names at most {MAX_PAGES} kinds"));
            }
            button
                .accepts
                .iter()
                .try_for_each(|kind| check_accepted(kind))
        }
        Body::Surface(surface) => {
            check_label(&surface.label, "the label")?;
            if surface.width == 0
                || surface.height == 0
                || surface.width > MAX_SURFACE_WIDTH
                || surface.height > MAX_SURFACE_HEIGHT
            {
                return Err(format!(
                    "a surface measures at most {MAX_SURFACE_WIDTH} by {MAX_SURFACE_HEIGHT}"
                ));
            }
            if surface.inputs.0 & !Inputs::ALL != 0 {
                return Err("it asks for an input that is not known".into());
            }
            surface.shows.as_deref().map_or(Ok(()), check_shown)
        }
    }
}

/// The bytes of all words in it, for the size of a screen.
fn weight(body: &Body) -> usize {
    let spans = |spans: &[Span]| -> usize {
        spans
            .iter()
            .map(|span| span.text.len() + span.link.as_ref().map_or(0, String::len) + 32)
            .sum()
    };
    match body {
        Body::Text(text) => spans(&text.spans),
        Body::Image(image) => image.alt.len(),
        Body::Button(button) => button.copies.as_ref().map_or(0, String::len),
        Body::Choice(choice) => choice
            .options
            .iter()
            .map(|option| option.key.len() + option.label.len() + option.detail.len() + 32)
            .sum(),
        Body::Field(field) => field.value.len() + field.hint.len() + field.problem.len(),
        Body::Menu(menu) => menu
            .items
            .iter()
            .map(|item| 96 + item.label.len() + item.copies.as_ref().map_or(0, String::len))
            .sum(),
        Body::Rows(rows) => {
            rows.chosen.iter().map(|key| key.len() + 4).sum::<usize>()
                + rows.columns.len() * 96
                + rows.empty.len()
        }
        Body::Status(status) => status.text.len(),
        _ => 0,
    }
}

/// The size limit also applies when a person changes a control on a checked screen.
pub fn check_screen_bytes(elements: &[Element]) -> Checked {
    let size: usize = elements
        .iter()
        .map(|element| ELEMENT_WEIGHT + weight(&element.body))
        .sum();
    if size > MAX_SCREEN_BYTES {
        return Err(format!("a screen has at most {MAX_SCREEN_BYTES} bytes"));
    }
    Ok(())
}

/// Everything about one screen that does not need Home's own knowledge.
pub fn check_screen(elements: &[Element]) -> Checked {
    if elements.len() > MAX_ELEMENTS {
        return Err(format!("a window has at most {MAX_ELEMENTS} elements"));
    }
    for element in elements {
        check_id(&element.id)?;
        check_body(&element.body).map_err(|why| format!("{}: {why}", element.id))?;
    }
    check_screen_bytes(elements)?;
    let tree = Tree::of(elements)?;
    let mut depth = vec![1; elements.len()];
    let (mut editors, mut surfaces) = (0, 0);
    let mut items = HashSet::new();
    for (index, element) in elements.iter().enumerate() {
        let id = &element.id;
        let parent = element.parent.as_deref().and_then(|id| tree.at.get(id));
        if let Some(parent) = parent {
            depth[index] = depth[*parent] + 1;
            if depth[index] > MAX_DEPTH {
                return Err(format!("{id} stands deeper than {MAX_DEPTH}"));
            }
            if !elements[*parent].body.holds() {
                return Err(format!(
                    "{id} stands in {}, which holds nothing",
                    elements[*parent].id
                ));
            }
        }
        let in_tabs = parent.is_some_and(|at| matches!(elements[*at].body, Body::Tabs(_)));
        if matches!(element.body, Body::Page(_)) != in_tabs {
            return Err(format!("{id}: pages stand in tabs, and nothing else does"));
        }
        if matches!(element.body, Body::Menu(_) | Body::Dialog(_)) && parent.is_some() {
            return Err(format!(
                "{id} belongs to the window, not to another element"
            ));
        }
        let children = &tree.children[index];
        check_links(&tree, element, children).map_err(|why| format!("{id}: {why}"))?;
        match &element.body {
            Body::Editor(_) => editors += 1,
            Body::Surface(_) => surfaces += 1,
            Body::Menu(menu) => {
                for item in &menu.items {
                    if tree.at.contains_key(item.id.as_str()) || !items.insert(&item.id) {
                        return Err(format!("{} is used twice", item.id));
                    }
                }
            }
            _ => {}
        }
    }
    if editors > MAX_EDITORS {
        return Err(format!("a window has at most {MAX_EDITORS} editors"));
    }
    if surfaces > MAX_SURFACES {
        return Err(format!("a window has at most {MAX_SURFACES} surfaces"));
    }
    Ok(())
}

/// What an element says about others: its menu, its pages, its two panes.
fn check_links(tree: &Tree<'_>, element: &Element, children: &[usize]) -> Checked {
    let menu = |id: &str| match tree.get(id).map(|it| &it.body) {
        Some(Body::Menu(menu)) => Ok(menu),
        _ => Err(format!("the menu {id} is not on this screen")),
    };
    match &element.body {
        Body::Button(button) => button
            .menu
            .as_deref()
            .map_or(Ok(()), |id| menu(id).map(|_| ())),
        Body::Rows(rows) => rows
            .menu
            .as_deref()
            .map_or(Ok(()), |id| menu(id).map(|_| ())),
        Body::Menu(own) => {
            for below in own.items.iter().filter_map(|item| item.menu.as_deref()) {
                if menu(below)?.items.iter().any(|item| item.menu.is_some()) {
                    return Err("a menu has one level below it".into());
                }
            }
            Ok(())
        }
        Body::Split(_) if children.len() != 2 => {
            Err("a split has two children, the side and the main pane".into())
        }
        Body::Tabs(tabs) => {
            if children.is_empty() || children.len() > MAX_PAGES {
                return Err(format!("tabs have 1 to {MAX_PAGES} pages"));
            }
            children
                .iter()
                .any(|child| tree.elements[*child].id == tabs.chosen)
                .then_some(())
                .ok_or_else(|| format!("the chosen page {} is not there", tabs.chosen))
        }
        Body::Form(_) => {
            let at = tree.at[element.id.as_str()];
            let below = tree.below(at);
            let count = |wanted: fn(&Body) -> bool| {
                below[1..]
                    .iter()
                    .filter(|index| wanted(&tree.elements[**index].body))
                    .count()
            };
            if count(is_input) > MAX_FORM_FIELDS {
                return Err(format!("a form has at most {MAX_FORM_FIELDS} fields"));
            }
            if count(|body| matches!(body, Body::Form(_))) > 0 {
                return Err("a form holds no other form".into());
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

/// An element whose value a form sends.
pub fn is_input(body: &Body) -> bool {
    matches!(
        body,
        Body::Field(_) | Body::Toggle(_) | Body::Choice(_) | Body::Slider(_)
    )
}

pub fn check_part(part: &RowsPart) -> Checked {
    check_id(&part.id)?;
    if part.rows.len() > MAX_PART_ROWS {
        return Err(format!("a part has at most {MAX_PART_ROWS} rows"));
    }
    if part.first > MAX_ROWS {
        return Err(format!("a list has at most {MAX_ROWS} rows"));
    }
    check_keys(part.rows.iter().map(|row| &row.key), "a row")?;
    let mut size = 0;
    for row in &part.rows {
        check_row(row).map_err(|why| format!("the row {:?}: {why}", row.key))?;
        size += ROW_WEIGHT;
        for span in row.cells.iter().flatten() {
            size += span.text.len() + span.link.as_ref().map_or(0, String::len) + 32;
        }
    }
    if size > MAX_PART_BYTES {
        return Err(format!("a part has at most {MAX_PART_BYTES} bytes"));
    }
    Ok(())
}

fn check_row(row: &Row) -> Checked {
    if row.cells.is_empty() || row.cells.len() > MAX_COLUMNS {
        return Err(format!("a row has 1 to {MAX_COLUMNS} cells"));
    }
    for cell in &row.cells {
        check_spans(cell, MAX_CELL)?;
    }
    if row.cells[0]
        .iter()
        .all(|span| span.text.trim().is_empty() && span.when.is_none())
        && row.picture.is_none()
    {
        return Err("the first cell is empty; it is the name a person hears".into());
    }
    if let Some(picture) = &row.picture {
        check_picture(picture)?;
    }
    check_words(&row.picture_alt, MAX_NOTE, "the alt text")?;
    check_icon(&row.icon)?;
    if row.badges.len() > MAX_ROW_BADGES || row.buttons.len() > MAX_ROW_BUTTONS {
        return Err(format!(
            "a row has at most {MAX_ROW_BADGES} badges and {MAX_ROW_BUTTONS} buttons"
        ));
    }
    row.badges.iter().try_for_each(check_badge)?;
    let mut seen = HashSet::new();
    for button in &row.buttons {
        check_id(&button.id)?;
        check_label(&button.label, "the label of a button")?;
        check_icon(&button.icon)?;
        if !seen.insert(&button.id) {
            return Err(format!("{} is used twice", button.id));
        }
    }
    (row.level < MAX_LEVEL)
        .then_some(())
        .ok_or_else(|| format!("a tree has at most {MAX_LEVEL} levels"))
}

pub fn check_marks(marks: &[Mark], text: &str) -> Checked {
    if marks.len() > MAX_MARKS {
        return Err(format!("a text has at most {MAX_MARKS} marks"));
    }
    marks
        .iter()
        .try_for_each(|mark| check_places(text, mark.from, mark.to))
}

/// Two places in a text, in order and between whole characters.
pub fn check_places(text: &str, from: u32, to: u32) -> Checked {
    let (from, to) = (from as usize, to as usize);
    if from > to || !text.is_char_boundary(from) || !text.is_char_boundary(to) {
        return Err("these places are not in the text, or split a character".into());
    }
    Ok(())
}

/// The name of a picture that one of Home's services gave: `browser:…`.
fn check_shown(name: &str) -> Checked {
    let letters = |rest: &str| {
        let known = |byte: u8| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_');
        !rest.is_empty() && rest.len() <= MAX_ID && rest.bytes().all(known)
    };
    let known = name.split_once(':').is_some_and(|(service, rest)| {
        Service::ALL.iter().any(|known| known.name() == service) && letters(rest)
    });
    match known {
        true => Ok(()),
        false => Err("a surface shows a picture that a service of Home named".into()),
    }
}

/// Home draws the picture of a service. Nothing of an app goes on top of it.
pub fn check_own(surface: &Surface) -> Checked {
    match surface.shows {
        Some(_) => Err("Home draws this surface by itself".into()),
        None => Ok(()),
    }
}

pub fn check_frame(surface: &Surface, pixels: Pixels, area: Area, data: &[u8]) -> Checked {
    check_own(surface)?;
    let inside = |from: u32, long: u32, whole: u32| {
        long > 0 && from.checked_add(long).is_some_and(|end| end <= whole)
    };
    if !inside(area.x, area.width, surface.width) || !inside(area.y, area.height, surface.height) {
        return Err("the picture is larger than its surface".into());
    }
    if data.len() > MAX_FRAME {
        return Err(format!("one picture has at most {MAX_FRAME} bytes"));
    }
    let points = area.width as usize * area.height as usize;
    let right = match pixels {
        Pixels::Rgba8 => data.len() == points * 4,
        Pixels::Rgb565 => data.len() == points * 2,
        Pixels::Jpeg | Pixels::Webp | Pixels::Png => {
            crate::picture_size(data) == Some((area.width, area.height))
        }
    };
    right
        .then_some(())
        .ok_or_else(|| "the data of the picture does not have its size".to_string())
}

/// Whether Home shows this picture: of a kind it draws, and not so large that
/// it fills the memory of the person's browser.
pub fn check_picture_bytes(media_type: &str, bytes: &[u8]) -> Checked {
    if !PICTURE_TYPES.contains(&media_type) {
        return Err("a picture is a PNG, JPEG, WebP or GIF file".into());
    }
    let size = match media_type {
        "image/png" if bytes.starts_with(b"\x89PNG") => crate::picture_size(bytes),
        "image/jpeg" if bytes.starts_with(b"\xFF\xD8") => crate::picture_size(bytes),
        "image/webp" if bytes.starts_with(b"RIFF") => crate::picture_size(bytes),
        "image/gif" => crate::gif_size(bytes),
        _ => None,
    };
    let (width, height) = size.ok_or("this file does not say how large its picture is")?;
    let fits = |side| (1..=MAX_PICTURE_SIDE).contains(&side);
    if !fits(width) || !fits(height) || u64::from(width) * u64::from(height) > MAX_PICTURE_PIXELS {
        return Err(format!(
            "a picture measures at most {MAX_PICTURE_SIDE} on a side and {} megapixels",
            MAX_PICTURE_PIXELS / 1_000_000
        ));
    }
    Ok(())
}

/// The kind of picture these bytes are, by how they start.
pub fn picture_type(bytes: &[u8]) -> Option<&'static str> {
    match bytes {
        [0x89, b'P', b'N', b'G', ..] => Some("image/png"),
        [0xFF, 0xD8, 0xFF, ..] => Some("image/jpeg"),
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => Some("image/webp"),
        [b'G', b'I', b'F', b'8', ..] => Some("image/gif"),
        _ => None,
    }
}

pub fn check_sound(rate: u32, channels: u8, samples: usize) -> Checked {
    if !(MIN_RATE..=MAX_RATE).contains(&rate) || !(1..=2).contains(&channels) {
        return Err(format!(
            "sound has {MIN_RATE} to {MAX_RATE} samples a second and 1 or 2 channels"
        ));
    }
    let frame = 2 * usize::from(channels);
    let most = rate as usize * frame * MAX_WAITING_SOUND_MS as usize / 1000;
    if samples == 0 || !samples.is_multiple_of(frame) || samples > most {
        return Err(format!(
            "sound comes in whole samples of at most {MAX_WAITING_SOUND_MS} milliseconds"
        ));
    }
    Ok(())
}

/// The same tree, each parent directly before what it holds.
pub fn arranged(elements: Vec<Element>) -> Vec<Element> {
    let order = {
        let Ok(tree) = Tree::of(&elements) else {
            return elements;
        };
        let roots = tree.roots().iter();
        roots.flat_map(|root| tree.below(*root)).collect::<Vec<_>>()
    };
    let mut slots: Vec<_> = elements.into_iter().map(Some).collect();
    order
        .iter()
        .filter_map(|index| slots[*index].take())
        .collect()
}

/// `elements` after `edits`. The caller checks the result as a whole.
pub fn edited(mut elements: Vec<Element>, edits: Vec<Edit>) -> Result<Vec<Element>, String> {
    if edits.len() > MAX_EDITS {
        return Err(format!("a change has at most {MAX_EDITS} edits"));
    }
    let find = |list: &[Element], id: &str| list.iter().position(|element| element.id == id);
    // Elements are arranged, so whatever an element holds follows it directly.
    let end_of = |list: &[Element], at: usize| {
        let mut inside = HashSet::from([list[at].id.clone()]);
        let mut end = at + 1;
        while let Some(next) = list.get(end) {
            if !next.parent.as_ref().is_some_and(|id| inside.contains(id)) {
                break;
            }
            inside.insert(next.id.clone());
            end += 1;
        }
        end
    };
    for edit in edits {
        match edit {
            Edit::Remove(id) => {
                let at = find(&elements, &id).ok_or_else(|| format!("{id} is not there"))?;
                let end = end_of(&elements, at);
                elements.drain(at..end);
            }
            Edit::Put(element) => match find(&elements, &element.id) {
                Some(at) if elements[at].parent == element.parent => elements[at] = element,
                Some(_) => return Err(format!("{} already stands elsewhere", element.id)),
                None => {
                    let at = match &element.parent {
                        None => elements.len(),
                        Some(parent) => {
                            let at = find(&elements, parent)
                                .ok_or_else(|| format!("{parent} is not there"))?;
                            end_of(&elements, at)
                        }
                    };
                    elements.insert(at, element);
                }
            },
            Edit::PutBefore(element, sibling) => {
                if find(&elements, &element.id).is_some() {
                    return Err(format!("{} already stands elsewhere", element.id));
                }
                let at = find(&elements, &sibling)
                    .filter(|at| elements[*at].parent == element.parent)
                    .ok_or_else(|| format!("{sibling} is no sibling of {}", element.id))?;
                elements.insert(at, element);
            }
        }
        if elements.len() > MAX_ELEMENTS {
            return Err(format!("a window has at most {MAX_ELEMENTS} elements"));
        }
    }
    Ok(elements)
}

/// The edits that lead from one arranged screen to the next, or none when it
/// is simpler to say the whole screen.
pub fn difference(old: &[Element], new: &[Element]) -> Option<Vec<Edit>> {
    let (before, after) = (Tree::of(old).ok()?, Tree::of(new).ok()?);
    let stays = |element: &Element| {
        before
            .get(&element.id)
            .is_some_and(|known| known.parent == element.parent)
    };
    let mut edits = Vec::new();
    for element in old {
        let kept = after
            .get(&element.id)
            .is_some_and(|next| next.parent == element.parent);
        // What an element holds goes with it.
        let with_parent = element.parent.as_deref().is_some_and(|parent| {
            let known = before.get(parent).expect("a parent");
            after
                .get(parent)
                .is_none_or(|next| next.parent != known.parent)
        });
        if !kept && !with_parent {
            edits.push(Edit::Remove(element.id.clone()));
        } else if kept && with_parent {
            return None;
        }
    }
    for (place, children) in after.children.iter().enumerate() {
        let kept: Vec<_> = children.iter().filter(|at| stays(&new[**at])).collect();
        if place < new.len() && !stays(&new[place]) && !kept.is_empty() {
            return None;
        }
        if !kept
            .windows(2)
            .all(|pair| before.at[new[*pair[0]].id.as_str()] < before.at[new[*pair[1]].id.as_str()])
        {
            return None;
        }
    }
    for (index, element) in new.iter().enumerate() {
        if stays(element) {
            if before.get(&element.id) != Some(element) {
                edits.push(Edit::Put(element.clone()));
            }
            continue;
        }
        let place = element
            .parent
            .as_deref()
            .map_or(new.len(), |id| after.at[id]);
        let siblings = &after.children[place];
        let own = siblings
            .iter()
            .position(|at| *at == index)
            .expect("a child");
        let next = siblings[own + 1..].iter().find(|at| stays(&new[**at]));
        edits.push(match next {
            Some(at) => Edit::PutBefore(element.clone(), new[*at].id.clone()),
            None => Edit::Put(element.clone()),
        });
    }
    (edits.len() <= MAX_EDITS && edits.len() <= new.len()).then_some(edits)
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
