use super::*;

/// Read when the test runs: no part of a build depends on a page of docs.
fn the_contract() -> String {
    let page = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../docs/UI_V03.md");
    std::fs::read_to_string(page).unwrap()
}

fn element(id: &str, parent: Option<&str>, body: Body) -> Element {
    Element {
        id: id.into(),
        parent: parent.map(Into::into),
        shown_on: ShownOn::EveryWidth,
        body,
    }
}

fn group() -> Body {
    Body::Group(Group {
        label: String::new(),
        arrangement: Arrangement::Column,
        accepts: Drops::default(),
        scrolls: false,
    })
}

fn words(text: &str) -> Body {
    Body::Text(Text {
        role: TextRole::Paragraph,
        spans: vec![Span::plain(text)],
    })
}

fn button(label: &str) -> Button {
    Button {
        label: label.into(),
        icon: None,
        look: Look::Plain,
        enabled: true,
        menu: None,
        copies: None,
        badge: None,
    }
}

fn field(kind: FieldKind, value: &str, max_bytes: usize) -> Field {
    Field {
        label: "Name".into(),
        kind,
        value: value.into(),
        hint: String::new(),
        max_bytes: max_bytes as u32,
        enabled: true,
        required: false,
        problem: String::new(),
        tells: Tells::OnSend,
    }
}

fn menu(id: &str, items: usize, below: Option<&str>) -> Element {
    let item = |n: usize| MenuItem {
        id: format!("{id}-{n}"),
        label: "Item".into(),
        icon: None,
        enabled: true,
        checked: None,
        danger: false,
        copies: None,
        menu: below.filter(|_| n == 0).map(Into::into),
    };
    let items = (0..items).map(item).collect();
    let label = "Menu".into();
    element(id, None, Body::Menu(Menu { label, items }))
}

fn choice(options: usize, chosen: &[&str], many: bool) -> Body {
    let option = |n: usize| OptionRow {
        key: format!("o{n}"),
        label: "An option".into(),
        detail: String::new(),
        icon: None,
    };
    Body::Choice(Choice {
        label: "Choose".into(),
        look: ChoiceLook::Menu,
        options: (0..options).map(option).collect(),
        chosen: chosen.iter().map(|key| key.to_string()).collect(),
        many,
        enabled: true,
    })
}

fn rows() -> Rows {
    Rows {
        label: "Files".into(),
        look: RowsLook::Table,
        columns: vec![Column {
            key: "name".into(),
            label: "Name".into(),
            width: ColumnWidth::Wide,
            sorts: true,
            at_end: false,
            on_phone: true,
        }],
        version: 1,
        total: 10,
        choose: Choose::Many,
        chosen: Vec::new(),
        sort: None,
        opens: true,
        drags: false,
        accepts: Drops::default(),
        menu: None,
        empty: String::new(),
        show: None,
    }
}

fn editor() -> Body {
    Body::Editor(Editor {
        label: "Text".into(),
        read_only: false,
        wraps: true,
        fixed_width: false,
    })
}

fn surface(width: u32, height: u32) -> Surface {
    Surface {
        label: "Game".into(),
        width,
        height,
        inputs: Inputs::KEYS,
        sound: true,
        shows: None,
    }
}

fn row(key: &str) -> Row {
    Row {
        key: key.into(),
        cells: vec![vec![Span::plain("A row")]],
        enabled: true,
        ..Row::default()
    }
}

fn one(body: Body) -> Checked {
    check_screen(&[element("it", None, body)])
}

/// `at` is accepted and `over` refused with these words in the reason.
fn limit(at: Checked, over: Checked, says: &str) {
    assert_eq!(at, Ok(()), "{says}");
    let why = over.expect_err(says);
    assert!(why.contains(says), "{why} does not say {says}");
}

#[test]
fn a_screen_keeps_each_limit_and_refuses_one_more() {
    let many = |count: usize| {
        let each = |n: usize| element(&format!("e{n}"), None, Body::Rule);
        check_screen(&(0..count).map(each).collect::<Vec<_>>())
    };
    limit(many(MAX_ELEMENTS), many(MAX_ELEMENTS + 1), "2000 elements");

    let deep = |depth: usize| {
        let each = |n: usize| {
            let parent = n.checked_sub(1).map(|n| format!("e{n}"));
            element(&format!("e{n}"), parent.as_deref(), group())
        };
        check_screen(&(0..depth).map(each).collect::<Vec<_>>())
    };
    limit(deep(MAX_DEPTH), deep(MAX_DEPTH + 1), "deeper than 12");

    let long = |bytes: usize| one(words(&"a".repeat(bytes)));
    limit(
        long(MAX_ELEMENT_TEXT),
        long(MAX_ELEMENT_TEXT + 1),
        "65536 bytes",
    );
    let spans = |count: usize| {
        one(Body::Text(Text {
            role: TextRole::Code,
            spans: vec![Span::plain("a"); count],
        }))
    };
    limit(spans(MAX_SPANS), spans(MAX_SPANS + 1), "1000 spans");
    let whole = |texts: usize| {
        let each = |n: usize| element(&format!("e{n}"), None, words(&"a".repeat(60 * 1024)));
        check_screen(&(0..texts).map(each).collect::<Vec<_>>())
    };
    limit(whole(8), whole(9), "a screen has at most 524288 bytes");

    let label = |bytes: usize| one(Body::Button(button(&"a".repeat(bytes))));
    limit(label(MAX_LABEL), label(MAX_LABEL + 1), "200 bytes");
    let options = |count: usize| one(choice(count, &["o0"], false));
    limit(
        options(MAX_OPTIONS),
        options(MAX_OPTIONS + 1),
        "500 options",
    );
    let items = |count: usize| check_screen(&[menu("m", count, None)]);
    limit(items(MAX_MENU_ITEMS), items(MAX_MENU_ITEMS + 1), "64 items");
    let line = |bytes: usize| {
        one(Body::Field(field(
            FieldKind::Line,
            &"a".repeat(bytes),
            MAX_LINE,
        )))
    };
    limit(line(MAX_LINE), line(MAX_LINE + 1), "4096 bytes");
    let lines = |bytes: usize| {
        one(Body::Field(field(
            FieldKind::Lines,
            &"a".repeat(bytes),
            MAX_LINES,
        )))
    };
    limit(lines(MAX_LINES), lines(MAX_LINES + 1), "65536 bytes");
    let editors = |count: usize| {
        let each = |n: usize| element(&format!("e{n}"), None, editor());
        check_screen(&(0..count).map(each).collect::<Vec<_>>())
    };
    limit(editors(MAX_EDITORS), editors(MAX_EDITORS + 1), "4 editors");
    let surfaces = |count: usize| {
        let each = |n: usize| element(&format!("e{n}"), None, Body::Surface(surface(8, 8)));
        check_screen(&(0..count).map(each).collect::<Vec<_>>())
    };
    limit(
        surfaces(MAX_SURFACES),
        surfaces(MAX_SURFACES + 1),
        "2 surfaces",
    );
    limit(
        one(Body::Surface(surface(
            MAX_SURFACE_WIDTH,
            MAX_SURFACE_HEIGHT,
        ))),
        one(Body::Surface(surface(MAX_SURFACE_WIDTH + 1, 1))),
        "1920 by 1080",
    );
    let fields = |count: usize| {
        let form = Body::Form(Form {
            label: "Form".into(),
            send_label: "Send".into(),
            enabled: true,
        });
        let mut all = vec![element("form", None, form)];
        all.extend((0..count).map(|n| {
            let body = Body::Field(field(FieldKind::Line, "", 10));
            element(&format!("f{n}"), Some("form"), body)
        }));
        check_screen(&all)
    };
    limit(
        fields(MAX_FORM_FIELDS),
        fields(MAX_FORM_FIELDS + 1),
        "200 fields",
    );
    let pages = |count: usize| {
        let tabs = Tabs {
            label: "Tabs".into(),
            chosen: "p0".into(),
        };
        let mut all = vec![element("tabs", None, Body::Tabs(tabs))];
        all.extend((0..count).map(|n| {
            let page = Page {
                label: "Page".into(),
                icon: None,
                badge: None,
            };
            element(&format!("p{n}"), Some("tabs"), Body::Page(page))
        }));
        check_screen(&all)
    };
    limit(pages(MAX_PAGES), pages(MAX_PAGES + 1), "32 pages");
    assert!(pages(0).is_err());
}

#[test]
fn rows_keep_each_limit_and_refuse_one_more() {
    let total = |total: u32| one(Body::Rows(Rows { total, ..rows() }));
    limit(total(MAX_ROWS), total(MAX_ROWS + 1), "200000 rows");
    let columns = |count: usize| {
        let mut table = rows();
        let column = table.columns[0].clone();
        table.columns = (0..count)
            .map(|n| Column {
                key: format!("c{n}"),
                ..column.clone()
            })
            .collect();
        one(Body::Rows(table))
    };
    limit(columns(MAX_COLUMNS), columns(MAX_COLUMNS + 1), "16 columns");
    let chosen = |count: usize, choose: Choose| {
        let chosen = (0..count).map(|n| format!("k{n}")).collect();
        one(Body::Rows(Rows {
            chosen,
            choose,
            ..rows()
        }))
    };
    limit(
        chosen(MAX_CHOSEN, Choose::Many),
        chosen(MAX_CHOSEN + 1, Choose::Many),
        "1000 chosen",
    );
    limit(chosen(1, Choose::One), chosen(2, Choose::One), "1 chosen");
    assert!(chosen(1, Choose::None).is_err());

    let part = |rows: Vec<Row>| {
        check_part(&RowsPart {
            id: "files".into(),
            version: 1,
            first: 0,
            rows,
        })
    };
    let count = |count: usize| part((0..count).map(|n| row(&format!("k{n}"))).collect());
    limit(count(MAX_PART_ROWS), count(MAX_PART_ROWS + 1), "200 rows");
    let cell = |bytes: usize| {
        let mut one = row("k");
        one.cells[0][0].text = "a".repeat(bytes);
        part(vec![one])
    };
    limit(cell(MAX_CELL), cell(MAX_CELL + 1), "65536 bytes");
    let heavy = |rows: usize| {
        let each = |n: usize| {
            let mut one = row(&format!("k{n}"));
            one.cells[0][0].text = "a".repeat(64_000);
            one
        };
        part((0..rows).map(each).collect())
    };
    limit(heavy(4), heavy(5), "a part has at most 262144 bytes");
    let level = |level: u8| part(vec![Row { level, ..row("k") }]);
    limit(level(MAX_LEVEL - 1), level(MAX_LEVEL), "16 levels");
    let buttons = |count: usize| {
        let each = |n: usize| RowButton {
            id: format!("b{n}"),
            label: "Do".into(),
            icon: None,
        };
        part(vec![Row {
            buttons: (0..count).map(each).collect(),
            ..row("k")
        }])
    };
    limit(
        buttons(MAX_ROW_BUTTONS),
        buttons(MAX_ROW_BUTTONS + 1),
        "4 buttons",
    );
    assert!(
        part(vec![row("k"), row("k")]).is_err(),
        "the same key twice"
    );
    assert!(part(vec![Row {
        cells: vec![vec![]],
        ..row("k")
    }])
    .is_err());
}

#[test]
fn what_a_person_could_not_use_or_hear_is_refused() {
    let bad: Vec<(&str, Vec<Element>)> = vec![
        (
            "an empty label",
            vec![element("it", None, Body::Button(button(" ")))],
        ),
        ("a wrong id", vec![element("It", None, Body::Rule)]),
        (
            "an id twice",
            vec![
                element("it", None, Body::Rule),
                element("it", None, Body::Rule),
            ],
        ),
        ("no parent", vec![element("it", Some("gone"), Body::Rule)]),
        (
            "a parent that stands later",
            vec![
                element("it", Some("box"), Body::Rule),
                element("box", None, group()),
            ],
        ),
        (
            "a child of a leaf",
            vec![
                element("box", None, Body::Rule),
                element("it", Some("box"), Body::Rule),
            ],
        ),
        (
            "an icon that is not drawn",
            vec![element(
                "it",
                None,
                Body::Button(Button {
                    icon: Some("dragon".into()),
                    ..button("Go")
                }),
            )],
        ),
        (
            "a menu that is not there",
            vec![element(
                "it",
                None,
                Body::Button(Button {
                    menu: Some("m".into()),
                    ..button("Go")
                }),
            )],
        ),
        (
            "a menu two levels deep",
            vec![
                menu("a", 1, Some("b")),
                menu("b", 1, Some("c")),
                menu("c", 1, None),
            ],
        ),
        (
            "an item with the id of an element",
            vec![menu("a", 1, None), element("a-0", None, Body::Rule)],
        ),
        (
            "an option that is not there",
            vec![element("it", None, choice(2, &["o7"], false))],
        ),
        (
            "two of one",
            vec![element("it", None, choice(2, &["o0", "o1"], false))],
        ),
        (
            "a line with a break",
            vec![element(
                "it",
                None,
                Body::Field(field(FieldKind::Line, "a\nb", 10)),
            )],
        ),
        (
            "a bell in a text",
            vec![element("it", None, words("a\u{7}"))],
        ),
        (
            "a page outside tabs",
            vec![element(
                "it",
                None,
                Body::Page(Page {
                    label: "Page".into(),
                    icon: None,
                    badge: None,
                }),
            )],
        ),
        (
            "a picture without words",
            vec![element(
                "it",
                None,
                Body::Image(Image {
                    source: Picture::Own("a".into()),
                    alt: String::new(),
                    size: Size::Small,
                }),
            )],
        ),
        (
            "a drop place without a name",
            vec![element(
                "it",
                None,
                Body::Group(Group {
                    label: String::new(),
                    arrangement: Arrangement::Column,
                    accepts: Drops::FILES,
                    scrolls: false,
                }),
            )],
        ),
        (
            "a sort by nothing",
            vec![element(
                "it",
                None,
                Body::Rows(Rows {
                    sort: Some(Sort {
                        column: "size".into(),
                        down: false,
                    }),
                    ..rows()
                }),
            )],
        ),
    ];
    for (what, screen) in bad {
        assert!(check_screen(&screen).is_err(), "{what}");
    }
    let split = |panes: usize| {
        let split = Body::Split(Split {
            side_label: "Side".into(),
            main_label: "Main".into(),
            main_shown: false,
        });
        let mut all = vec![element("split", None, split)];
        all.extend((0..panes).map(|n| element(&format!("p{n}"), Some("split"), group())));
        check_screen(&all)
    };
    assert_eq!(
        [split(1).is_ok(), split(2).is_ok(), split(3).is_ok()],
        [false, true, false]
    );
}

#[test]
fn a_link_is_a_web_address_and_shows_where_it_leads() {
    for good in ["https://ela.city", "http://a.b/c?d#e"] {
        assert_eq!(check_link(good), Ok(()), "{good}");
    }
    let long = format!("https://a/{}", "b".repeat(MAX_LINK));
    for bad in [
        "javascript:alert(1)",
        "data:text/html,x",
        "https://",
        "https://user@evil.example/",
        "https://a b",
        "ftp://a",
        "",
        &long,
    ] {
        assert!(check_link(bad).is_err(), "{bad}");
    }
}

#[test]
fn names_of_files_and_kinds_hold_no_place() {
    for good in ["a", "Notes.md", ".profile", "日本.txt"] {
        assert_eq!(check_file_name(good), Ok(()));
    }
    for bad in ["", ".", "..", "a/b", "a\\b", "a\nb"] {
        assert!(check_file_name(bad).is_err(), "{bad:?}");
    }
    assert!(check_media_type("text/plain").is_ok());
    assert!(check_media_type("text").is_err());
    assert!(check_accepted("image/*").is_ok());
    assert!(check_accepted(".tar.gz").is_ok());
    assert!(check_accepted("../x").is_err());
}

#[test]
fn a_frame_and_its_sound_have_the_size_they_say() {
    let game = surface(4, 2);
    let area = |x, y, width, height| Area {
        x,
        y,
        width,
        height,
    };
    let whole = area(0, 0, 4, 2);
    assert!(check_frame(&game, Pixels::Rgba8, whole, &[0; 32]).is_ok());
    assert!(check_frame(&game, Pixels::Rgb565, area(1, 1, 3, 1), &[0; 6]).is_ok());
    for (pixels, area, bytes) in [
        (Pixels::Rgba8, whole, 31),
        (Pixels::Rgb565, whole, 32),
        (Pixels::Rgba8, area(1, 0, 4, 2), 32),
        (Pixels::Rgba8, area(u32::MAX, 0, 2, 1), 8),
        (Pixels::Rgba8, area(0, 0, 0, 2), 0),
        (Pixels::Png, whole, 32),
    ] {
        assert!(
            check_frame(&game, pixels, area, &vec![0; bytes]).is_err(),
            "{area:?}"
        );
    }
    let quarter = 48_000 * 4 / 4;
    assert!(check_sound(48_000, 2, quarter).is_ok());
    assert!(check_sound(48_000, 2, quarter + 4).is_err());
    assert!(check_sound(48_000, 2, 6).is_err());
    assert!(check_sound(7_999, 1, 2).is_err());
    assert!(check_sound(48_000, 3, 6).is_err());
}

#[test]
fn a_gif_may_move_and_stays_inside_its_size() {
    let gif = |width: u8| {
        let mut file = b"GIF89a\x04\x00\x02\x00\x00\x00\x00".to_vec();
        for _ in 0..2 {
            file.extend([0x2C, 0, 0, 0, 0, width, 0, 2, 0, 0, 2, 1, 0, 0]);
        }
        file.push(0x3B);
        file
    };
    assert_eq!(check_picture_bytes("image/gif", &gif(4)), Ok(()));
    assert!(check_picture_bytes("image/gif", &gif(5)).is_err());
    assert!(check_picture_bytes("image/png", &gif(4)).is_err());
    assert!(check_picture_bytes("image/svg+xml", b"<svg/>").is_err());
}

#[test]
fn places_in_a_text_stand_between_characters() {
    assert!(check_places("aé", 1, 3).is_ok());
    assert!(check_places("aé", 2, 3).is_err());
    assert!(check_places("aé", 3, 1).is_err());
    assert!(check_places("aé", 0, 4).is_err());
}

/// A small generator, so that a failure is the same each time.
struct Dice(u64);

impl Dice {
    fn roll(&mut self, sides: usize) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33) as usize % sides
    }
}

fn any_screen(dice: &mut Dice) -> Vec<Element> {
    let mut screen: Vec<Element> = Vec::new();
    for _ in 0..dice.roll(14) {
        let id = format!("e{}", dice.roll(16));
        if screen.iter().any(|known| known.id == id) {
            continue;
        }
        let holders: Vec<_> = screen
            .iter()
            .filter(|known| known.body.holds())
            .map(|known| known.id.clone())
            .collect();
        let parent = (!holders.is_empty() && dice.roll(3) > 0)
            .then(|| holders[dice.roll(holders.len())].clone());
        let body = match dice.roll(2) {
            0 => group(),
            _ => words(&format!("text {}", dice.roll(3))),
        };
        screen.push(element(&id, parent.as_deref(), body));
    }
    arranged(screen)
}

#[test]
fn the_difference_of_two_screens_leads_from_one_to_the_other() {
    let mut dice = Dice(7);
    let mut said = 0;
    for _ in 0..4_000 {
        let (old, new) = (any_screen(&mut dice), any_screen(&mut dice));
        check_screen(&old).unwrap();
        if let Some(edits) = difference(&old, &new) {
            said += 1;
            assert_eq!(edited(old, edits).unwrap(), new);
        }
        assert_eq!(difference(&new, &new), Some(vec![]));
    }
    assert!(said > 200, "only {said} differences");
}

#[test]
fn an_edit_that_fits_nowhere_is_refused() {
    let screen = vec![
        element("a", None, group()),
        element("b", Some("a"), Body::Rule),
        element("c", None, Body::Rule),
    ];
    let edit = |edit: Edit| edited(screen.clone(), vec![edit]);
    assert!(edit(Edit::Remove("z".into())).is_err());
    assert!(edit(Edit::Put(element("b", None, Body::Rule))).is_err());
    assert!(edit(Edit::Put(element("d", Some("z"), Body::Rule))).is_err());
    assert!(edit(Edit::PutBefore(element("d", None, Body::Rule), "b".into())).is_err());
    let left = edit(Edit::Remove("a".into())).unwrap();
    assert_eq!(left.len(), 1, "what it holds goes with it");
    let one = Edit::Put(element("c", None, Body::Rule));
    assert!(edited(screen.clone(), vec![one.clone(); MAX_EDITS]).is_ok());
    assert!(edited(screen, vec![one; MAX_EDITS + 1]).is_err());
}

#[test]
fn a_full_screen_fits_into_one_message_to_home() {
    let texts = 4;
    let mut screen: Vec<_> = (0..MAX_ELEMENTS - texts)
        .map(|n| {
            element(
                &format!("element-{n:04}"),
                None,
                Body::Button(button("Label")),
            )
        })
        .collect();
    // Quotes take two bytes each in JSON.
    let long = "\"".repeat(60 * 1024);
    screen.extend((0..texts).map(|n| element(&format!("t{n}"), None, words(&long))));
    assert_eq!(check_screen(&screen), Ok(()));
    let call = Call::Present {
        window: 7,
        elements: screen,
    };
    let json = serde_json::to_vec(&call).unwrap();
    assert!(json.len() < 1024 * 1024, "{}", json.len());
    assert_eq!(serde_json::from_slice::<Call>(&json).unwrap(), call);
}

#[test]
fn the_names_and_numbers_of_the_contract_are_the_ones_used_here() {
    let page = the_contract();
    let icons = page.split("another is refused:\n`").nth(1).unwrap();
    let icons: Vec<_> = icons
        .split('`')
        .next()
        .unwrap()
        .split_whitespace()
        .collect();
    assert_eq!(icons, ICONS);
    for service in Service::ALL {
        assert!(page.contains(&format!("### `{}`\n", service.name())));
        // The name in a manifest and the name on the wire are one.
        let wire = serde_json::to_value(service).unwrap();
        assert_eq!(wire, service.name());
    }
    let number = |n: usize| {
        let digits = n.to_string();
        let parts: Vec<_> = digits.as_bytes().rchunks(3).rev().collect();
        let parts: Vec<_> = parts
            .iter()
            .map(|it| std::str::from_utf8(it).unwrap())
            .collect();
        parts.join(",")
    };
    let row = |what: &str, value: String| {
        let line = page
            .lines()
            .find(|line| line.starts_with(&format!("| {what} |")));
        let line = line.unwrap_or_else(|| panic!("no row {what}"));
        let cell = line.split(" | ").nth(1).unwrap();
        assert!(cell.contains(&value), "{what}: {cell} does not say {value}");
    };
    row("Windows of one app", number(MAX_WINDOWS));
    row("Elements in a window", number(MAX_ELEMENTS));
    row("Depth", number(MAX_DEPTH));
    row("Options of a `choice`", number(MAX_OPTIONS));
    row("Items of a `menu`", number(MAX_MENU_ITEMS));
    row("Pages of `tabs`", number(MAX_PAGES));
    row("Edits in one `change`", number(MAX_EDITS));
    row("Fields of one `form`", number(MAX_FORM_FIELDS));
    row("Rows of one list", number(MAX_ROWS as usize));
    row("Rows that Home keeps of one list", number(MAX_KEPT_ROWS));
    row("Columns", number(MAX_COLUMNS));
    row("Chosen rows", number(MAX_CHOSEN));
    row("Levels of a tree", number(MAX_LEVEL as usize));
    row("Marks of an editor", number(MAX_MARKS));
    row("Any picture", number(MAX_PICTURE_SIDE as usize));
    row("Files chosen at once", number(MAX_FILES));
    row(
        "... a file for the person's device, and what `library.pack` makes",
        number((MAX_DEVICE_FILE >> 20) as usize),
    );
    row("Saves under way", number(MAX_SAVES));
    row("Service calls", number(CALLS_PER_MINUTE));
    row("The badge", number(MAX_BADGE as usize));
    row("Pictures a second", number(FRAMES_PER_SECOND as usize));
    row("Events that wait for the app", number(MAX_WAITING_EVENTS));
}

#[test]
fn the_services_have_exactly_the_operations_of_the_contract() {
    let page = the_contract();
    for service in Service::ALL {
        let start = format!("### `{}`\n", service.name());
        let section = page.split(&start).nth(1).unwrap();
        let section = section.split("\n## ").next().unwrap();
        let section = section.split("\n### ").next().unwrap();
        let mut written = Vec::new();
        for line in section.lines().filter(|line| line.starts_with("| `")) {
            let cells: Vec<_> = line.split(" | ").collect();
            let kind = match cells[1] {
                "read" => Kind::Read,
                "change" => Kind::Change,
                "Home asks" => Kind::HomeAsks,
                other => panic!("{other}"),
            };
            let names = cells[0].trim_start_matches("| ").split(", ");
            written.extend(names.map(|name| (name.trim_matches('`').to_string(), kind)));
        }
        let known: Vec<_> = operations(service)
            .iter()
            .map(|(name, kind)| (name.to_string(), *kind))
            .collect();
        assert_eq!(written, known, "{}", service.name());
        for (name, kind) in known {
            assert_eq!(operation(service, &name), Ok(kind));
        }
        let gone = operation(service, "sign").unwrap_err();
        assert_eq!(gone.why, Why::NotFound);
        assert!(gone.said.contains("no operation named sign"));
    }
}

#[test]
fn what_a_person_did_stands_on_the_screen() {
    let mut screen = vec![
        element("name", None, Body::Field(field(FieldKind::Line, "", 10))),
        element("pick", None, choice(3, &["o0"], false)),
    ];
    follow(&mut screen, &Happening::Typed("name".into(), "Ada".into()));
    follow(
        &mut screen,
        &Happening::Chosen("pick".into(), vec!["o2".into()]),
    );
    follow(&mut screen, &Happening::Typed("gone".into(), "x".into()));
    let expected = Field {
        value: "Ada".into(),
        ..field(FieldKind::Line, "", 10)
    };
    assert_eq!(screen[0].body, Body::Field(expected));
    assert_eq!(screen[1].body, choice(3, &["o2"], false));
}

#[test]
fn a_surface_shows_only_what_a_service_of_home_named() {
    let showing = |name: &str| Surface {
        shows: Some(name.into()),
        ..surface(1280, 720)
    };
    let check = |name: &str| check_screen(&[element("page", None, Body::Surface(showing(name)))]);
    let named = format!("browser:{}", "a".repeat(MAX_ID));
    for right in ["browser:0123abcd", "library:a-b_c", named.as_str()] {
        assert_eq!(check(right), Ok(()), "{right}");
    }
    let long = format!("{named}a");
    let wrong = [
        "",
        "browser",
        "browser:",
        "nobody:01",
        "Browser:01",
        "browser:a/b",
        "browser:a b",
        "https://ela.city",
        "browser:a:b",
        long.as_str(),
    ];
    for wrong in wrong {
        assert!(check(wrong).is_err(), "{wrong}");
    }
    // Home draws it, so nothing of the app goes on top of it.
    let area = Area {
        x: 0,
        y: 0,
        width: 1,
        height: 1,
    };
    let page = showing("browser:01");
    assert!(check_frame(&page, Pixels::Rgba8, area, &[0; 4]).is_err());
    assert!(check_own(&page).is_err() && check_own(&surface(1, 1)).is_ok());
}

/// Every screen that the sealed Browser says is one that Home takes. The app's
/// own tests write these down.
#[test]
fn home_takes_every_screen_of_browser() {
    let screens = include_str!("../../../../../capsules/browser/sealed/src/screens.json");
    let screens: std::collections::BTreeMap<String, Vec<Element>> =
        serde_json::from_str(screens).unwrap();
    assert!(screens.len() > 10);
    for (name, elements) in screens {
        assert_eq!(check_screen(&elements), Ok(()), "{name}");
    }
}
