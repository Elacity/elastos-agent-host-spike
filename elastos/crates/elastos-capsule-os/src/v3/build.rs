//! A screen, said step by step.

use std::marker::PhantomData;
use std::ops::RangeInclusive;

use elastos_frame_rules::v3::*;

/// What an app shows in one window. Each function adds one element; the
/// element it answers takes the details.
#[derive(Default)]
pub struct Screen {
    title: String,
    elements: Vec<Element>,
    inside: Vec<String>,
}

/// The element that was just added, for its details.
pub struct Made<'a, T> {
    element: &'a mut Element,
    kind: PhantomData<T>,
}

/// The words of one kind of element.
pub trait Kind {
    fn of(body: &mut Body) -> Option<&mut Self>;
}

macro_rules! kinds {
    ($($kind:ident),*) => { $(
        impl Kind for $kind {
            fn of(body: &mut Body) -> Option<&mut Self> {
                match body {
                    Body::$kind(it) => Some(it),
                    _ => None,
                }
            }
        }
    )* };
}

kinds!(
    Group, Split, Form, Text, Image, Badge, Button, Toggle, Choice, Field, Editor, Slider, Tabs,
    Page, Menu, Dialog, Rows, Progress, Status, FileButton, Surface
);

/// A line between two things. It has no details.
pub struct Rule;

impl<T> Made<'_, T> {
    /// Not on a phone.
    pub fn wide_only(self) -> Self {
        self.element.shown_on = ShownOn::WideOnly;
        self
    }

    /// Only on a phone.
    pub fn phone_only(self) -> Self {
        self.element.shown_on = ShownOn::PhoneOnly;
        self
    }
}

impl<T: Kind> Made<'_, T> {
    /// Sets any detail that has no function of its own.
    pub fn with(self, change: impl FnOnce(&mut T)) -> Self {
        if let Some(it) = T::of(&mut self.element.body) {
            change(it);
        }
        self
    }
}

/// The functions that only set one detail.
macro_rules! details {
    ($kind:ident { $( $(#[$doc:meta])* $name:ident($($arg:ident: $type:ty),*) = |$it:ident| $set:expr; )* }) => {
        impl Made<'_, $kind> {
            $( $(#[$doc])* pub fn $name(self $(, $arg: $type)*) -> Self {
                self.with(|$it| $set)
            } )*
        }
    };
}

details!(Group {
    label(label: &str) = |it| it.label = label.into();
    /// Rows of the same window may be dropped here. It needs a label then.
    accepts_rows() = |it| it.accepts = it.accepts | Drops::ROWS;
    accepts_files() = |it| it.accepts = it.accepts | Drops::FILES;
    /// It has a height of its own and scrolls inside. It needs a label then.
    scrolls() = |it| it.scrolls = true;
});
details!(Form { enabled(enabled: bool) = |it| it.enabled = enabled; });
details!(Image { size(size: Size) = |it| it.size = size; });
details!(Button {
    icon(icon: &str) = |it| it.icon = Some(icon.into());
    primary() = |it| it.look = Look::Primary;
    quiet() = |it| it.look = Look::Quiet;
    danger() = |it| it.look = Look::Danger;
    enabled(enabled: bool) = |it| it.enabled = enabled;
    /// It opens this menu instead of being pressed.
    menu(menu: &str) = |it| it.menu = Some(menu.into());
    /// Home copies this text when the person presses.
    copies(text: &str) = |it| it.copies = Some(text.into());
    badge(label: &str, tone: Tone) = |it| it.badge = Some(Badge { label: label.into(), tone });
});
details!(Toggle { enabled(enabled: bool) = |it| it.enabled = enabled; });
details!(Choice {
    option(key: &str, label: &str) = |it| it.options.push(OptionRow {
        key: key.into(), label: label.into(), detail: String::new(), icon: None,
    });
    option_row(option: OptionRow) = |it| it.options.push(option);
    chosen(key: &str) = |it| it.chosen.push(key.into());
    many() = |it| it.many = true;
    radio() = |it| it.look = ChoiceLook::Radio;
    segments() = |it| it.look = ChoiceLook::Segments;
    enabled(enabled: bool) = |it| it.enabled = enabled;
});
details!(Field {
    value(value: &str) = |it| it.value = value.into();
    hint(hint: &str) = |it| it.hint = hint.into();
    /// A field of many lines, up to 64 KiB.
    lines() = |it| {
        it.kind = FieldKind::Lines;
        it.max_bytes = MAX_LINES as u32;
    };
    search() = |it| {
        it.kind = FieldKind::Search;
        it.tells = Tells::WhileTyping;
    };
    number() = |it| it.kind = FieldKind::Number;
    date() = |it| it.kind = FieldKind::Date;
    email() = |it| it.kind = FieldKind::Email;
    web_address() = |it| it.kind = FieldKind::WebAddress;
    max_bytes(bytes: usize) = |it| it.max_bytes = bytes as u32;
    required() = |it| it.required = true;
    problem(problem: &str) = |it| it.problem = problem.into();
    while_typing() = |it| it.tells = Tells::WhileTyping;
    enabled(enabled: bool) = |it| it.enabled = enabled;
});
details!(Editor {
    read_only(read_only: bool) = |it| it.read_only = read_only;
    wraps(wraps: bool) = |it| it.wraps = wraps;
    fixed_width() = |it| it.fixed_width = true;
});
details!(Slider {
    step(step: i64) = |it| it.step = step;
    enabled(enabled: bool) = |it| it.enabled = enabled;
});
details!(Page {
    icon(icon: &str) = |it| it.icon = Some(icon.into());
    badge(label: &str, tone: Tone) = |it| it.badge = Some(Badge { label: label.into(), tone });
});
details!(Menu {
    item(id: &str, label: &str) = |it| it.items.push(menu_item(id, label));
    /// An item with an icon.
    icon_item(id: &str, label: &str, icon: &str) = |it| it.items.push(MenuItem {
        icon: Some(icon.into()), ..menu_item(id, label)
    });
    /// An item that takes something away.
    danger_item(id: &str, label: &str, icon: &str) = |it| it.items.push(MenuItem {
        icon: Some(icon.into()), danger: true, ..menu_item(id, label)
    });
    checked_item(id: &str, label: &str, checked: bool) = |it| it.items.push(MenuItem {
        checked: Some(checked), ..menu_item(id, label)
    });
    /// An item that opens another menu.
    below(id: &str, label: &str, menu: &str) = |it| it.items.push(MenuItem {
        menu: Some(menu.into()), ..menu_item(id, label)
    });
    /// Any other item.
    menu_item(item: MenuItem) = |it| it.items.push(item);
});
details!(Dialog {
    /// The button that does it. Without one there is only the way out.
    confirm(label: &str) = |it| it.confirm = label.into();
    cancel(label: &str) = |it| it.cancel = label.into();
    danger() = |it| it.danger = true;
    enabled(enabled: bool) = |it| it.enabled = enabled;
});
details!(Rows {
    column(key: &str, label: &str, width: ColumnWidth) = |it| it.columns.push(Column {
        key: key.into(), label: label.into(), width, sorts: false, at_end: false, on_phone: false,
    });
    column_row(column: Column) = |it| it.columns.push(column);
    /// The column added last can be sorted by.
    sorts() = |it| if let Some(last) = it.columns.last_mut() { last.sorts = true };
    /// The column added last stands at the end, as numbers do.
    at_end() = |it| if let Some(last) = it.columns.last_mut() { last.at_end = true };
    /// The column added last is on a phone too.
    on_phone() = |it| if let Some(last) = it.columns.last_mut() { last.on_phone = true };
    sorted(column: &str, down: bool) = |it| it.sort = Some(Sort { column: column.into(), down });
    choose_one(chosen: Option<&str>) = |it| {
        it.choose = Choose::One;
        it.chosen = chosen.map(Into::into).into_iter().collect();
    };
    choose_many(chosen: &[String]) = |it| {
        it.choose = Choose::Many;
        it.chosen = chosen.to_vec();
    };
    opens() = |it| it.opens = true;
    drags() = |it| it.drags = true;
    accepts_rows() = |it| it.accepts = it.accepts | Drops::ROWS;
    accepts_files() = |it| it.accepts = it.accepts | Drops::FILES;
    /// The menu of each row.
    menu(menu: &str) = |it| it.menu = Some(menu.into());
    empty(text: &str) = |it| it.empty = text.into();
    /// Brings this row into view, once for each version.
    show(row: Option<u32>) = |it| it.show = row;
});
details!(Progress { can_stop() = |it| it.cancel = true; });
details!(Status { tone(tone: Tone) = |it| it.tone = tone; });
details!(FileButton {
    icon(icon: &str) = |it| it.icon = Some(icon.into());
    many() = |it| it.pick = Pick::ManyFiles;
    /// `image/*`, `text/plain` or `.zip`. Without any it takes every file.
    accepts(kind: &str) = |it| it.accepts.push(kind.into());
    /// Asks for the right to save over the file too.
    may_change() = |it| it.may_change = true;
    enabled(enabled: bool) = |it| it.enabled = enabled;
});
details!(Surface {
    hears(inputs: Inputs) = |it| it.inputs = it.inputs | inputs;
    sound() = |it| it.sound = true;
    /// The picture that one of Home's services named. Home draws it, and the
    /// app sends none.
    shows(name: &str) = |it| it.shows = Some(name.into());
});

fn menu_item(id: &str, label: &str) -> MenuItem {
    MenuItem {
        id: id.into(),
        label: label.into(),
        icon: None,
        enabled: true,
        checked: None,
        danger: false,
        copies: None,
        menu: None,
    }
}

impl Screen {
    /// The name of the window.
    pub fn title(&mut self, title: &str) {
        self.title = title.into();
    }

    pub(super) fn finished(self) -> (String, Vec<Element>) {
        (self.title, self.elements)
    }

    /// The elements as they stand, for a test.
    pub fn elements(&self) -> &[Element] {
        &self.elements
    }

    /// Any element, with everything said.
    pub fn put(&mut self, id: &str, body: Body) -> &mut Element {
        let parent = self.inside.last().cloned();
        // Menus and dialogs belong to the window, wherever they are said.
        let parent = parent.filter(|_| !matches!(body, Body::Menu(_) | Body::Dialog(_)));
        self.elements.push(Element {
            id: id.into(),
            parent,
            shown_on: ShownOn::EveryWidth,
            body,
        });
        self.elements.last_mut().expect("an element")
    }

    fn made<T>(&mut self, id: &str, body: Body) -> Made<'_, T> {
        let element = self.put(id, body);
        let kind = PhantomData;
        Made { element, kind }
    }

    fn holding<T>(&mut self, id: &str, body: Body, fill: impl FnOnce(&mut Self)) -> Made<'_, T> {
        self.put(id, body);
        let at = self.elements.len() - 1;
        self.inside.push(id.into());
        fill(self);
        self.inside.pop();
        let element = &mut self.elements[at];
        let kind = PhantomData;
        Made { element, kind }
    }

    // -- boxes ---------------------------------------------------------------

    pub fn group(
        &mut self,
        id: &str,
        arrangement: Arrangement,
        label: &str,
        fill: impl FnOnce(&mut Self),
    ) -> Made<'_, Group> {
        let group = Group {
            label: label.into(),
            arrangement,
            accepts: Drops::default(),
            scrolls: false,
        };
        self.holding(id, Body::Group(group), fill)
    }

    /// One below the other.
    pub fn column(&mut self, id: &str, fill: impl FnOnce(&mut Self)) -> Made<'_, Group> {
        self.group(id, Arrangement::Column, "", fill)
    }

    /// Side by side.
    pub fn row(&mut self, id: &str, fill: impl FnOnce(&mut Self)) -> Made<'_, Group> {
        self.group(id, Arrangement::Row, "", fill)
    }

    pub fn grid(&mut self, id: &str, fill: impl FnOnce(&mut Self)) -> Made<'_, Group> {
        self.group(id, Arrangement::Grid, "", fill)
    }

    pub fn card(&mut self, id: &str, fill: impl FnOnce(&mut Self)) -> Made<'_, Group> {
        self.group(id, Arrangement::Card, "", fill)
    }

    pub fn toolbar(
        &mut self,
        id: &str,
        label: &str,
        fill: impl FnOnce(&mut Self),
    ) -> Made<'_, Group> {
        self.group(id, Arrangement::Toolbar, label, fill)
    }

    /// A region with a name of its own.
    pub fn section(
        &mut self,
        id: &str,
        label: &str,
        fill: impl FnOnce(&mut Self),
    ) -> Made<'_, Group> {
        self.group(id, Arrangement::Section, label, fill)
    }

    /// Two panes. A phone shows the side, or the main one with a way back that
    /// gives `left`.
    pub fn split(
        &mut self,
        id: &str,
        (side_label, main_label): (&str, &str),
        main_shown: bool,
        side: impl FnOnce(&mut Self),
        main: impl FnOnce(&mut Self),
    ) -> Made<'_, Split> {
        let pane = format!("{id}.main");
        self.split_about(id, (side_label, main_label), main_shown, side, &pane, main)
    }

    /// The same, when the main pane is about one thing at a time and two of them
    /// can have the same name: a folder, a person. `pane` is another id for each,
    /// so a press that was meant for the one before does not reach the next one.
    pub fn split_about(
        &mut self,
        id: &str,
        (side_label, main_label): (&str, &str),
        main_shown: bool,
        side: impl FnOnce(&mut Self),
        pane: &str,
        main: impl FnOnce(&mut Self),
    ) -> Made<'_, Split> {
        let split = Split {
            side_label: side_label.into(),
            main_label: main_label.into(),
            main_shown,
        };
        self.holding(id, Body::Split(split), |page| {
            page.column(&format!("{id}.side"), side);
            page.column(pane, main);
        })
    }

    /// Fields that are sent together.
    pub fn form(
        &mut self,
        id: &str,
        label: &str,
        send_label: &str,
        fill: impl FnOnce(&mut Self),
    ) -> Made<'_, Form> {
        let form = Form {
            label: label.into(),
            send_label: send_label.into(),
            enabled: true,
        };
        self.holding(id, Body::Form(form), fill)
    }

    /// Fill it with [`Screen::page`].
    pub fn tabs(
        &mut self,
        id: &str,
        label: &str,
        chosen: &str,
        fill: impl FnOnce(&mut Self),
    ) -> Made<'_, Tabs> {
        let tabs = Tabs {
            label: label.into(),
            chosen: chosen.into(),
        };
        self.holding(id, Body::Tabs(tabs), fill)
    }

    pub fn page(&mut self, id: &str, label: &str, fill: impl FnOnce(&mut Self)) -> Made<'_, Page> {
        let page = Page {
            label: label.into(),
            icon: None,
            badge: None,
        };
        self.holding(id, Body::Page(page), fill)
    }

    /// In front of the window for as long as the screen holds it.
    pub fn dialog(
        &mut self,
        id: &str,
        title: &str,
        fill: impl FnOnce(&mut Self),
    ) -> Made<'_, Dialog> {
        let dialog = Dialog {
            title: title.into(),
            confirm: String::new(),
            cancel: "Cancel".into(),
            danger: false,
            enabled: true,
        };
        self.holding(id, Body::Dialog(dialog), fill)
    }

    // -- to read -------------------------------------------------------------

    pub fn heading(&mut self, id: &str, level: u8, text: &str) -> Made<'_, Text> {
        self.rich(id, TextRole::Heading(level), vec![Span::plain(text)])
    }

    pub fn text(&mut self, id: &str, text: &str) -> Made<'_, Text> {
        self.rich(id, TextRole::Paragraph, vec![Span::plain(text)])
    }

    pub fn caption(&mut self, id: &str, text: &str) -> Made<'_, Text> {
        self.rich(id, TextRole::Caption, vec![Span::plain(text)])
    }

    pub fn code(&mut self, id: &str, text: &str) -> Made<'_, Text> {
        self.rich(id, TextRole::Code, vec![Span::plain(text)])
    }

    pub fn rich(&mut self, id: &str, role: TextRole, spans: Vec<Span>) -> Made<'_, Text> {
        self.made(id, Body::Text(Text { role, spans }))
    }

    pub fn image(&mut self, id: &str, source: Picture, alt: &str) -> Made<'_, Image> {
        let image = Image {
            source,
            alt: alt.into(),
            size: Size::Medium,
        };
        self.made(id, Body::Image(image))
    }

    pub fn badge(&mut self, id: &str, label: &str, tone: Tone) -> Made<'_, Badge> {
        let label = label.into();
        self.made(id, Body::Badge(Badge { label, tone }))
    }

    pub fn rule(&mut self, id: &str) -> Made<'_, Rule> {
        self.made(id, Body::Rule)
    }

    /// `of` is 0 while nobody knows how much there is.
    pub fn progress(&mut self, id: &str, label: &str, done: u64, of: u64) -> Made<'_, Progress> {
        let progress = Progress {
            label: label.into(),
            done,
            of,
            cancel: false,
        };
        self.made(id, Body::Progress(progress))
    }

    /// Said by a screen reader when it changes.
    pub fn status(&mut self, id: &str, text: &str) -> Made<'_, Status> {
        let status = Status {
            text: text.into(),
            tone: Tone::Neutral,
        };
        self.made(id, Body::Status(status))
    }

    // -- to use --------------------------------------------------------------

    pub fn button(&mut self, id: &str, label: &str) -> Made<'_, Button> {
        let button = Button {
            label: label.into(),
            icon: None,
            look: Look::Plain,
            enabled: true,
            menu: None,
            copies: None,
            badge: None,
        };
        self.made(id, Body::Button(button))
    }

    pub fn toggle(&mut self, id: &str, label: &str, on: bool) -> Made<'_, Toggle> {
        let toggle = Toggle {
            label: label.into(),
            on,
            enabled: true,
        };
        self.made(id, Body::Toggle(toggle))
    }

    pub fn choice(&mut self, id: &str, label: &str) -> Made<'_, Choice> {
        let choice = Choice {
            label: label.into(),
            look: ChoiceLook::Menu,
            options: Vec::new(),
            chosen: Vec::new(),
            many: false,
            enabled: true,
        };
        self.made(id, Body::Choice(choice))
    }

    pub fn field(&mut self, id: &str, label: &str) -> Made<'_, Field> {
        let field = Field {
            label: label.into(),
            kind: FieldKind::Line,
            value: String::new(),
            hint: String::new(),
            max_bytes: MAX_LINE as u32,
            enabled: true,
            required: false,
            problem: String::new(),
            tells: Tells::OnSend,
        };
        self.made(id, Body::Field(field))
    }

    /// Long text. Home holds it; see [`Home::read_text`](super::Home::read_text).
    pub fn editor(&mut self, id: &str, label: &str) -> Made<'_, Editor> {
        let editor = Editor {
            label: label.into(),
            read_only: false,
            wraps: true,
            fixed_width: false,
        };
        self.made(id, Body::Editor(editor))
    }

    pub fn slider(
        &mut self,
        id: &str,
        label: &str,
        range: RangeInclusive<i64>,
        value: i64,
    ) -> Made<'_, Slider> {
        let slider = Slider {
            label: label.into(),
            value,
            least: *range.start(),
            most: *range.end(),
            step: 1,
            enabled: true,
        };
        self.made(id, Body::Slider(slider))
    }

    pub fn menu(&mut self, id: &str, label: &str) -> Made<'_, Menu> {
        let menu = Menu {
            label: label.into(),
            items: Vec::new(),
        };
        self.made(id, Body::Menu(menu))
    }

    pub fn file_button(&mut self, id: &str, label: &str) -> Made<'_, FileButton> {
        let button = FileButton {
            label: label.into(),
            icon: None,
            pick: Pick::OneFile,
            accepts: Vec::new(),
            may_change: false,
            enabled: true,
        };
        self.made(id, Body::FileButton(button))
    }

    /// A moving picture. Its pictures go to [`Home::show`](super::Home::show).
    pub fn surface(
        &mut self,
        id: &str,
        label: &str,
        (width, height): (u32, u32),
    ) -> Made<'_, Surface> {
        let surface = Surface {
            label: label.into(),
            width,
            height,
            inputs: Inputs::default(),
            sound: false,
            shows: None,
        };
        self.made(id, Body::Surface(surface))
    }

    // -- rows ----------------------------------------------------------------

    /// Rows of any look. [`App::rows`](super::App::rows) brings them. Another
    /// `version` makes Home ask for them again.
    pub fn rows(
        &mut self,
        id: &str,
        look: RowsLook,
        label: &str,
        version: u64,
        total: usize,
    ) -> Made<'_, Rows> {
        let rows = Rows {
            label: label.into(),
            look,
            columns: Vec::new(),
            version,
            total: u32::try_from(total).unwrap_or(u32::MAX),
            choose: Choose::None,
            chosen: Vec::new(),
            sort: None,
            opens: false,
            drags: false,
            accepts: Drops::default(),
            menu: None,
            empty: String::new(),
            show: None,
        };
        self.made(id, Body::Rows(rows))
    }

    /// Cells: title, second line, note at the end.
    pub fn list(&mut self, id: &str, label: &str, version: u64, total: usize) -> Made<'_, Rows> {
        self.rows(id, RowsLook::List, label, version, total)
    }

    pub fn table(&mut self, id: &str, label: &str, version: u64, total: usize) -> Made<'_, Rows> {
        self.rows(id, RowsLook::Table, label, version, total)
    }

    pub fn tiles(&mut self, id: &str, label: &str, version: u64, total: usize) -> Made<'_, Rows> {
        self.rows(id, RowsLook::Tiles, label, version, total)
    }

    /// Cells: the text, who wrote it, when.
    pub fn messages(
        &mut self,
        id: &str,
        label: &str,
        version: u64,
        total: usize,
    ) -> Made<'_, Rows> {
        self.rows(id, RowsLook::Messages, label, version, total)
    }
}
